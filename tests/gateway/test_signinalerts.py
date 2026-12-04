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
    assert saved["signins"]["claude"] == {"end": NOW + 3 * DAY, "sent": ["7d"]}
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
    claude = [a for a in sent if a.key == "signin-claude"]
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
