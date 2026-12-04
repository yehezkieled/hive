"""Advance alerts before a sign-in runs out: thresholds, once only, restarts, re-arming."""

from __future__ import annotations

import asyncio
import json
from dataclasses import dataclass, field
from pathlib import Path

import pytest

from hive.gateway import machine, pages, signinalerts, signins
from hive.gateway.machine import Reading, Unknown
from hive.gateway.push import Alert
from hive.gateway.settings import GatewaySettings
from hive.gateway.signinalerts import SignInAlerts
from tests.gateway.test_actions import CSRF, GOOD, home  # noqa: F401
from tests.gateway.test_machine import DAY, LOGIN, NOW, SECRET, _client, credentials, tailscale_json
from tests.gateway.test_signins import Fakes, fakes  # noqa: F401

ORIGIN = "https://desk.example.ts.net:8446"
TZ = "Australia/Sydney"
FAR = NOW + 60 * DAY


def ts(expiry: str | None = "2027-04-20T11:58:33Z", **changes: object) -> machine.Tailscale:
    data = json.loads(tailscale_json())
    data["Self"]["KeyExpiry"] = expiry
    data.update(changes)
    got = machine.parse_tailscale(json.dumps(data))
    assert isinstance(got, machine.Tailscale)
    return got


TS_FAR = ts()  # 20 Apr 2027: far off from NOW (11 Nov 2026)


@dataclass
class Rig:
    """A fake clock, fake readings and a fake Web Push channel around one data directory."""

    data_dir: Path
    now: float = NOW
    claude: object = FAR
    github: object = field(default_factory=lambda: signins.GitHub("success", False))
    tailscale: object = TS_FAR
    devices: int = 1
    took: int = 1  # how many devices take each push
    pushed: list[Alert] = field(default_factory=list)

    def alerts(self) -> SignInAlerts:
        """A fresh instance each time, as after a desk restart."""
        return SignInAlerts(
            self._read, self._notify, lambda: self.devices, self.data_dir, TZ, ORIGIN, self.clock
        )

    def clock(self) -> float:
        return self.now

    async def _read(self) -> signins.States:
        at = self.now
        return signins.States(
            Reading(self.claude, at), Reading(self.github, at), Reading(self.tailscale, at), at
        )

    async def _notify(self, alert: Alert) -> int:
        self.pushed.append(alert)
        return self.took

    def run(self) -> list[Alert]:
        return asyncio.run(self.alerts().check_once())


@pytest.fixture
def rig(tmp_path: Path) -> Rig:
    return Rig(tmp_path / "data")


def titles(alerts: list[Alert]) -> list[str]:
    return [a.title for a in alerts]


def test_nothing_is_sent_while_every_sign_in_is_far_off(rig: Rig) -> None:
    assert rig.run() == []
    assert rig.pushed == []


def test_seven_days_then_one_day_each_once(rig: Rig) -> None:
    end = NOW + 10 * DAY
    rig.claude = end
    assert rig.run() == []
    rig.now = end - 7 * DAY + 60  # just under 7 days left
    assert titles(rig.run()) == ["Claude sign-in runs out in under 7 days"]
    rig.now += 3600
    assert rig.run() == []  # once per threshold
    rig.now = end - DAY + 60
    assert titles(rig.run()) == ["Claude sign-in runs out in under 1 day"]
    assert rig.run() == []
    rig.now = end + 60
    assert titles(rig.run()) == ["Claude sign-in has run out"]
    assert rig.run() == []
    assert len(rig.pushed) == 3


def test_both_thresholds_missed_sends_only_the_urgent_one(rig: Rig) -> None:
    rig.claude = NOW + 12 * 3600  # the desk was down past both
    assert titles(rig.run()) == ["Claude sign-in runs out in under 1 day"]
    rig.now += 3600
    assert rig.run() == []  # the 7-day one counts as covered


def test_found_expired_sends_one_alert_not_three(rig: Rig) -> None:
    rig.claude = NOW - DAY
    assert titles(rig.run()) == ["Claude sign-in has run out"]
    assert rig.run() == []


def test_a_restart_resends_nothing(rig: Rig) -> None:
    rig.claude = NOW + 3 * DAY
    assert len(rig.run()) == 1
    rig.now += 600
    assert asyncio.run(rig.alerts().check_once()) == []  # a new instance: a restarted desk
    assert len(rig.pushed) == 1
    saved = json.loads((rig.data_dir / signinalerts.STATE_NAME).read_text())
    assert saved["signins"]["claude"] == {"end": NOW + 3 * DAY, "sent": ["7d"], "down": []}
    assert (rig.data_dir / signinalerts.STATE_NAME).stat().st_mode & 0o777 == 0o600


def test_a_renewal_with_a_new_end_date_re_arms(rig: Rig) -> None:
    rig.claude = NOW + 3 * DAY
    assert len(rig.run()) == 1
    rig.claude = NOW + 90 * DAY  # renewed
    assert rig.run() == []
    rig.now = NOW + 84 * DAY  # 6 days left on the new date
    assert titles(rig.run()) == ["Claude sign-in runs out in under 7 days"]


def test_a_reading_failure_sends_nothing_and_forgets_nothing(rig: Rig) -> None:
    rig.claude = NOW + 3 * DAY
    assert len(rig.run()) == 1
    rig.claude = Unknown("no sign-in expiry date was found")
    rig.github = Unknown(machine.TIMED_OUT)
    rig.tailscale = Unknown(machine.NOT_UNDERSTOOD)
    rig.now += 600
    assert rig.run() == []
    rig.claude = NOW + 3 * DAY  # read again: still the same date, still sent
    assert rig.run() == []


def test_each_threshold_has_its_own_notification_key(rig: Rig) -> None:
    """A shared key would make the later alert replace the earlier one without notifying."""
    end = NOW + 6 * DAY
    rig.claude = end
    rig.run()
    rig.now = end - 3600
    rig.run()
    rig.now = end + 60
    rig.run()
    assert titles(rig.pushed) == [
        "Claude sign-in runs out in under 7 days",
        "Claude sign-in runs out in under 1 day",
        "Claude sign-in has run out",
    ]
    assert len({a.key for a in rig.pushed}) == 3
    rig.tailscale = ts("2026-11-16T05:00:00Z")
    rig.run()
    rig.tailscale = ts(None, BackendState="NeedsLogin")
    rig.run()
    rig.github = signins.GitHub("none", False)
    rig.run()
    assert len(rig.pushed) == 6 and len({a.key for a in rig.pushed}) == 6


def _claude_alerts(rig: Rig, fakes: Fakes, home: Path, tmp_path: Path) -> tuple[Path, SignInAlerts]:  # noqa: F811
    """The alerts over the real Sign-ins readings and a real credentials file."""
    settings = fakes.settings(tmp_path, home)
    assert settings.claude_credentials is not None
    service = signins.SignInService(settings)
    return settings.claude_credentials, SignInAlerts(
        service.read, rig._notify, lambda: 1, rig.data_dir, TZ, ORIGIN, rig.clock
    )


def test_a_missing_claude_credentials_file_alerts_once_and_re_arms(
    rig: Rig,
    fakes: Fakes,  # noqa: F811
    home: Path,  # noqa: F811
    tmp_path: Path,
) -> None:
    creds, alerts = _claude_alerts(rig, fakes, home, tmp_path)

    def claude() -> list[str]:
        sent = asyncio.run(alerts.check_once())
        return [a.title for a in sent if a.key.startswith("signin-claude")]

    creds.write_text(credentials(int(FAR * 1000)))
    assert claude() == []
    creds.unlink()
    assert claude() == ["Claude sign-in is signed out"]
    assert claude() == []  # once per episode
    creds.write_text(credentials(int(FAR * 1000)))  # signed in again
    assert claude() == []
    creds.unlink()  # a new episode
    assert claude() == ["Claude sign-in is signed out"]
    assert (
        rig.pushed[-1].body
        == f"The Claude sign-in on the PC is signed out. Sign-ins: {ORIGIN}/signins"
    )


def test_a_claude_credentials_file_that_cannot_be_read_sends_nothing(
    rig: Rig,
    fakes: Fakes,  # noqa: F811
    home: Path,  # noqa: F811
    tmp_path: Path,
) -> None:
    creds, alerts = _claude_alerts(rig, fakes, home, tmp_path)

    def claude() -> list[Alert]:
        return [a for a in asyncio.run(alerts.check_once()) if a.key.startswith("signin-claude")]

    creds.write_text(json.dumps({"claudeAiOauth": {"accessToken": SECRET}}))  # no end date
    assert claude() == []
    creds.write_text("{ not json")
    assert claude() == []
    creds.unlink()
    creds.mkdir()  # there, but not a file that can be read
    assert claude() == []
    assert [a for a in rig.pushed if a.key.startswith("signin-claude")] == []


def test_a_reading_that_raises_never_stops_the_loop(rig: Rig) -> None:
    calls = []

    async def boom() -> signins.States:
        calls.append(1)
        raise RuntimeError("probe broke")

    async def go() -> None:
        alerts = SignInAlerts(boom, rig._notify, lambda: 1, rig.data_dir, TZ, ORIGIN)
        alerts.start(first_s=0, every_s=0.01)
        await asyncio.sleep(0.1)
        await alerts.stop()

    asyncio.run(go())
    assert len(calls) > 1 and rig.pushed == []


def test_github_signed_out_alerts_once_per_episode(rig: Rig) -> None:
    rig.github = signins.GitHub("none", False)
    assert titles(rig.run()) == ["GitHub sign-in is not signed in"]
    assert rig.run() == []
    rig.github = signins.GitHub("success", False)
    assert rig.run() == []
    rig.github = signins.GitHub("none", False)  # a new episode
    assert titles(rig.run()) == ["GitHub sign-in is not signed in"]
    rig.github = signins.GitHub("timeout", False)  # an unknown word: nothing
    assert rig.run() == []


def test_tailscale_key_thresholds_and_sign_out(rig: Rig) -> None:
    rig.tailscale = ts("2026-11-16T05:00:00Z")  # 5 days from NOW
    assert titles(rig.run()) == ["Tailscale (this PC) sign-in runs out in under 7 days"]
    rig.tailscale = ts(None, BackendState="NeedsLogin")
    assert titles(rig.run()) == ["Tailscale (this PC) sign-in is signed out"]
    assert rig.run() == []
    rig.tailscale = ts(None)  # signed in again, key does not expire
    assert rig.run() == []
    rig.tailscale = ts(None, BackendState="Stopped")  # not a sign-in state
    assert rig.run() == []


def test_a_sign_out_keeps_the_thresholds_sent_for_the_same_end_date(rig: Rig) -> None:
    soon = "2026-11-16T05:00:00Z"  # 5 days from NOW
    rig.claude = NOW + 400 * DAY
    rig.tailscale = ts(soon)
    assert titles(rig.run()) == ["Tailscale (this PC) sign-in runs out in under 7 days"]
    rig.tailscale = ts(soon, BackendState="NeedsLogin")
    assert titles(rig.run()) == ["Tailscale (this PC) sign-in is signed out"]
    assert rig.run() == []
    rig.tailscale = ts(soon)  # back, with the same end date
    assert rig.run() == []
    rig.tailscale = ts(soon, BackendState="NeedsLogin")  # a new episode
    assert titles(rig.run()) == ["Tailscale (this PC) sign-in is signed out"]
    rig.tailscale = ts("2027-04-20T11:58:33Z")  # renewed: a new end date re-arms
    assert rig.run() == []
    rig.now = TS_FAR.key_expiry - 6 * DAY
    assert titles(rig.run()) == ["Tailscale (this PC) sign-in runs out in under 7 days"]
    saved = json.loads((rig.data_dir / signinalerts.STATE_NAME).read_text())
    assert saved["signins"]["tailscale"] == {"end": TS_FAR.key_expiry, "sent": ["7d"], "down": []}


def test_a_missing_claude_file_keeps_the_thresholds_sent_for_the_same_end_date(
    rig: Rig,
    fakes: Fakes,  # noqa: F811
    home: Path,  # noqa: F811
    tmp_path: Path,
) -> None:
    creds, alerts = _claude_alerts(rig, fakes, home, tmp_path)

    def claude() -> list[str]:
        sent = asyncio.run(alerts.check_once())
        return [a.title for a in sent if a.key.startswith("signin-claude")]

    end_ms = int((NOW + 3 * DAY) * 1000)
    creds.write_text(credentials(end_ms))
    assert claude() == ["Claude sign-in runs out in under 7 days"]
    creds.unlink()
    assert claude() == ["Claude sign-in is signed out"]
    creds.write_text(credentials(end_ms))  # back, with the same end date
    assert claude() == []
    creds.write_text("{ not json")  # an unreadable round forgets nothing either
    assert claude() == []
    creds.write_text(credentials(end_ms))
    assert claude() == []


def test_no_device_means_nothing_read_nothing_recorded(rig: Rig) -> None:
    rig.devices = 0
    rig.claude = NOW + 3 * DAY
    assert rig.run() == [] and rig.pushed == []
    assert not (rig.data_dir / signinalerts.STATE_NAME).exists()
    rig.devices = 1  # the first device to turn Alerts on hears about it
    assert len(rig.run()) == 1


def test_a_push_no_device_took_is_tried_again(rig: Rig) -> None:
    rig.claude = NOW + 3 * DAY
    rig.took = 0
    assert rig.run() == []
    rig.took = 1
    assert len(rig.run()) == 1
    assert rig.run() == []


def test_the_alert_holds_the_name_end_date_and_link_and_nothing_else(
    rig: Rig,
    fakes: Fakes,  # noqa: F811
    home: Path,  # noqa: F811
    tmp_path: Path,
) -> None:
    """Read through the real Sign-ins readings, from a credentials file full of tokens."""
    settings = fakes.settings(tmp_path, home)
    end_ms = int((NOW + 3 * DAY) * 1000)
    assert settings.claude_credentials is not None
    settings.claude_credentials.write_text(credentials(end_ms))
    service = signins.SignInService(settings)
    alerts = SignInAlerts(service.read, rig._notify, lambda: 1, rig.data_dir, TZ, ORIGIN, rig.clock)
    sent = asyncio.run(alerts.check_once())
    claude = [a for a in sent if a.key == "signin-claude-7d"]
    assert len(claude) == 1
    a = claude[0]
    assert a.title == "Claude sign-in runs out in under 7 days"
    assert a.body == (
        f"The Claude sign-in runs out on 14 Nov 2026, 4:00 PM. Sign-ins: {ORIGIN}/signins"
    )
    assert a.url == "/signins"
    record = (rig.data_dir / signinalerts.STATE_NAME).read_text()
    for text in (repr(sent), record):
        assert SECRET not in text and LOGIN not in text and "PLANTED" not in text


def test_the_date_matches_the_page(tmp_path: Path) -> None:
    ctx = pages.Ctx("t", tz=TZ)
    shown = signinalerts.local_date(NOW + 3 * DAY, TZ)
    assert f">{shown}</time>" in ctx.date(NOW + 3 * DAY)


def _panel(tmp_path: Path) -> signins.Panel:
    at = NOW
    states = signins.States(
        Reading(FAR, at), Reading(signins.GitHub("success", False), at), Reading(TS_FAR, at), at
    )
    settings = GatewaySettings(data_dir=tmp_path, claude=Path("/bin/true"), gh=Path("/bin/true"))
    return signins.Panel(signins.build_rows(states, NOW, settings), signins.FlowView(), NOW)


def test_the_page_says_plainly_when_no_channel_is_set_up(tmp_path: Path) -> None:
    page = pages.render_signins(_panel(tmp_path), pages.Ctx("t"), devices=0)
    assert "No alert channel is set up, so nothing will warn you before a sign-in runs out" in page
    assert "Alerts armed" not in page


def test_the_page_says_when_alerts_do_not_run_on_this_desk(tmp_path: Path) -> None:
    page = pages.render_signins(_panel(tmp_path), pages.Ctx("t"), devices=2, live=False)
    assert "Alerts are not running on this desk because live updates are off" in page
    assert "Tapping Alerts will not arm anything" in page
    assert "No alert channel is set up" not in page and "Alerts armed" not in page


def test_the_page_names_the_channel_when_armed(tmp_path: Path) -> None:
    page = pages.render_signins(_panel(tmp_path), pages.Ctx("t"), devices=2)
    assert "Alerts armed through Web Push on 2 devices" in page
    assert "No alert channel" not in page


def test_the_desk_page_reads_the_subscriptions(
    fakes: Fakes,  # noqa: F811
    home: Path,  # noqa: F811
    tmp_path: Path,
) -> None:
    from hive.gateway.app import create_app

    settings = fakes.settings(tmp_path, home, live=True)
    with _client(create_app(settings, tokens=CSRF)) as c:
        assert "No alert channel is set up" in c.get("/signins", headers=GOOD).text
    sub = {"endpoint": "https://push.example/x", "keys": {"p256dh": "a" * 20, "auth": "b" * 20}}
    (settings.data_dir / "subscriptions.json").write_text(json.dumps([sub]))
    with _client(create_app(settings, tokens=CSRF)) as c:
        assert "Alerts armed through Web Push on 1 device:" in c.get("/signins", headers=GOOD).text
    off = fakes.settings(tmp_path, home, live=False)  # the same subscribed device, no alert loop
    with _client(create_app(off, tokens=CSRF)) as c:
        page = c.get("/signins", headers=GOOD).text
    assert "Alerts are not running on this desk because live updates are off" in page
    assert "Alerts armed" not in page and "No alert channel is set up" not in page
