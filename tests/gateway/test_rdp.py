"""The Desktop tab's Remote Desktop door: a door to the PC's own Remote Desktop, open for 30
minutes at most.

Everything here runs against a fake Tailscale and a fake systemctl: scripts that answer from
files and record every call. No real ``tailscale serve`` command runs, and nothing on the
Windows side is read, switched on or changed.
"""

from __future__ import annotations

import asyncio
import configparser
import importlib
import json
import logging
import os
import re
import shlex
import stat
import subprocess
import sys
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass, replace
from pathlib import Path
from urllib.parse import urlencode

import pytest
from fastapi.testclient import TestClient

from hive.gateway import machine, pages, rdp
from hive.gateway.actions import ActionError, Tokens
from hive.gateway.app import ACT_NAMES, SECURITY_HEADERS, create_app
from hive.gateway.rdp import Door, DoorService, DoorView, Event
from hive.gateway.settings import GatewaySettings
from tests.gateway.test_stack_home import _in_chrome, needs_chrome

FIXTURE = Path(__file__).parent.parent / "fixtures" / "gateway" / "fleet-snapshot.v1.json"
OWNER = "owner@example.test"
HOST = "desk.example.ts.net"
ORIGIN = f"https://{HOST}"
GOOD = {"tailscale-user-login": OWNER, "host": HOST}
POST = {
    **GOOD,
    "origin": ORIGIN,
    "content-type": "application/x-www-form-urlencoded",
    "accept": "application/json",
}
CSRF = Tokens(b"d" * 32)
NOW = 1_900_000_000.0
# Text a page could send. It must never reach a command line, the audit log or the journal.
CANARY = "CANARY-5d1e"

OPEN = ["serve", "--bg", "--tcp=3390", "tcp://localhost:3389"]
SHUT = ["serve", "--tcp=3390", "off"]
STATUS = ["serve", "status", "--json"]
TIMER = ["--user", "is-active", "hive-rdp-shut.timer"]
# The Machine page's own read of Tailscale, older than this page and not a serve command.
MACHINE_READ = ["status", "--json"]

# Tailscale as the door sees it: a "served" file is the open door. Every call is logged
# first, so a test can prove which commands ran, and that none ran at all.
FAKE_TAILSCALE = """#!__PYTHON__ -I
import json, sys, time
from pathlib import Path
S = Path(__STATE__)
args = sys.argv[1:]
with open(S / "tailscale.log", "a") as fh:
    fh.write(json.dumps(args) + "\\n")
served = S / "served"
was = served.exists()
if (S / "slow").exists():
    time.sleep(__SLOW__)
if args == ["serve", "status", "--json"]:
    try:
        (S / "slow_status").unlink()
        time.sleep(0.6)  # this one answer is old by the time it arrives
    except FileNotFoundError:
        was = served.exists()
if (S / "down").exists():
    sys.exit(1)
if args == ["serve", "status", "--json"]:
    if (S / "garbage").exists():
        sys.stdout.write("\\x00<html>not json")
        sys.exit(0)
    tcp = {"443": {"HTTPS": True}, "8443": {"HTTPS": True}}
    if was:
        tcp["3390"] = {"TCPForward": "localhost:3389"}
    sys.stdout.write(json.dumps({"TCP": tcp, "Web": {}}))
elif args == ["serve", "--bg", "--tcp=3390", "tcp://localhost:3389"]:
    (S / "record_at_open").write_text(str(Path(__RECORD__).exists()))
    if (S / "fail_open").exists():
        sys.exit(1)
    served.write_text("")
elif args == ["serve", "--tcp=3390", "off"]:
    if (S / "fail_shut").exists():
        sys.exit(1)
    if not served.exists():
        sys.exit(1)  # nothing to remove: an error, like the real one may give
    served.unlink()
else:
    sys.exit(2)
"""

FAKE_SYSTEMCTL = """#!__PYTHON__ -I
import json, sys
from pathlib import Path
S = Path(__STATE__)
args = sys.argv[1:]
with open(S / "systemctl.log", "a") as fh:
    fh.write(json.dumps(args) + "\\n")
if args == ["--user", "is-active", "hive-rdp-shut.timer"]:
    if (S / "no_timer").exists():
        print("inactive")
        sys.exit(3)
    print("active")
else:
    sys.exit(1)
"""
SLOW_S = 1.4


def _lines(path: Path) -> list[list[str]]:
    return [json.loads(ln) for ln in path.read_text().splitlines()] if path.exists() else []


@dataclass
class Rig:
    """A fake firstmate home, the two fake commands and where they keep their files."""

    home: Path
    state: Path
    data: Path

    def flag(self, name: str, on: bool = True) -> None:
        path = self.state / name
        if on:
            path.write_text("")
        else:
            path.unlink(missing_ok=True)

    @property
    def served(self) -> bool:
        return (self.state / "served").exists()

    def calls(self) -> list[list[str]]:
        """Every Tailscale command that ran, in order."""
        return _lines(self.state / "tailscale.log")

    def serve(self, argv: list[str]) -> int:
        return self.calls().count(argv)

    def systemctl_calls(self) -> list[list[str]]:
        return _lines(self.state / "systemctl.log")

    def audit(self) -> list[str]:
        path = self.data / rdp.AUDIT_FILE
        return path.read_text().splitlines() if path.exists() else []

    def words(self) -> list[tuple[str, str, str]]:
        """The audit log as (who, event, why), oldest first."""
        return [
            tuple(part.split("=", 1)[1] for part in line.split(" ")[1:])  # type: ignore[misc]
            for line in self.audit()
        ]

    @property
    def record(self) -> Path:
        return self.data / rdp.DOOR_FILE

    def settings(self, **kw: object) -> GatewaySettings:
        base: dict[str, object] = {
            "owner_login": OWNER,
            "allowed_hosts": (HOST,),
            "origin": ORIGIN,
            "fm_home": self.home,
            "snapshot_ttl_s": 0,
            "data_dir": self.data,
            "live": False,
            "fleet_up": None,
            "powershell": None,
            "tailscale": self.state / "tailscale",
            "systemctl": self.state / "systemctl",
            "quota_axi": None,
            "rate_limits": None,
            "lavish_state": None,
            "lavish_axi": None,
            "rdp": True,
            "rdp_user": "hezki",
        }
        base.update(kw)
        return GatewaySettings(**base)  # type: ignore[arg-type]


@pytest.fixture
def rig(tmp_path: Path) -> Rig:
    home = tmp_path / "firstmate"
    (home / "bin").mkdir(parents=True)
    snap = home / "bin" / "fm-fleet-snapshot.sh"
    snap.write_text(f"#!/usr/bin/env bash\ncat '{FIXTURE}'\n")
    snap.chmod(snap.stat().st_mode | stat.S_IXUSR)
    state, data = tmp_path / "state", tmp_path / "data"
    state.mkdir()
    for name, body in (("tailscale", FAKE_TAILSCALE), ("systemctl", FAKE_SYSTEMCTL)):
        script = state / name
        script.write_text(
            body.replace("__PYTHON__", sys.executable)
            .replace("__STATE__", repr(str(state)))
            .replace("__RECORD__", repr(str(data / rdp.DOOR_FILE)))
            .replace("__SLOW__", str(SLOW_S))
        )
        script.chmod(script.stat().st_mode | stat.S_IXUSR)
    return Rig(home, state, data)


class Time:
    """A clock the test moves by hand. ``sleep`` returns once the clock has passed its end."""

    def __init__(self, now: float = NOW) -> None:
        self.now = now

    def clock(self) -> float:
        return self.now

    async def sleep(self, seconds: float) -> None:
        end = self.now + seconds
        while self.now < end:
            await asyncio.sleep(0.005)


async def until(done: Callable[[], bool], timeout_s: float = 8.0) -> None:
    deadline = time.monotonic() + timeout_s
    while not done():
        assert time.monotonic() < deadline, "timed out waiting"
        await asyncio.sleep(0.01)


def service(rig: Rig, at: Time | None = None, **kw: object) -> tuple[DoorService, Time]:
    at = at or Time()
    door = DoorService(rig.settings(**kw), clock=at.clock, sleep=at.sleep)
    return door, at


async def refused(coro: object) -> ActionError:
    with pytest.raises(ActionError) as caught:
        await coro  # type: ignore[misc]
    return caught.value


# ---- the three fixed commands ---------------------------------------------------------------


def test_the_door_runs_three_fixed_commands_and_no_others() -> None:
    assert list(rdp.OPEN_ARGS) == OPEN
    assert list(rdp.SHUT_ARGS) == SHUT
    assert list(rdp.STATUS_ARGS) == STATUS
    assert list(rdp.TIMER_ARGS) == TIMER
    assert (rdp.PORT, rdp.RDP_PORT) == (3390, 3389)
    assert rdp.DOOR_MAX_S == 30 * 60
    assert (rdp.OPEN_LIMIT, rdp.OPEN_WINDOW_S) == (6, 15 * 60)


# ---- open and close -------------------------------------------------------------------------


async def test_open_runs_the_one_command_and_records_the_door_first(rig: Rig) -> None:
    door, at = service(rig)
    await door.start()
    opened = await door.open(OWNER)
    assert rig.served and rig.serve(OPEN) == 1
    assert (opened.opened, opened.ends, opened.who) == (NOW, NOW + 1800, OWNER)
    assert door.until == NOW + 1800
    # the record was on disk before the command ran, owner-only, and says when the door ends
    assert (rig.state / "record_at_open").read_text() == "True"
    assert stat.S_IMODE(rig.record.stat().st_mode) == 0o600
    assert json.loads(rig.record.read_text()) == {"opened": NOW, "ends": NOW + 1800, "who": OWNER}
    assert rig.words()[-1] == (OWNER, "open", "owner")
    await door.stop()


async def test_close_shuts_the_door_and_forgets_it(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    await door.open(OWNER)
    await door.close(OWNER)
    assert not rig.served and not rig.record.exists() and door.until is None
    assert rig.words()[-2:] == [(OWNER, "open", "owner"), (OWNER, "close", "owner")]
    assert (await door.fresh()).served is False
    await door.stop()


async def test_a_close_that_does_not_shut_says_so_and_keeps_the_record(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    await door.open(OWNER)
    rig.flag("fail_shut")
    err = await refused(door.close(OWNER))
    assert err.status == 502 and "did not shut the door" in str(err)
    assert rig.served and rig.record.exists() and door.until is not None  # still being shut
    assert rig.words()[-1] == (OWNER, "refused", "not-shut")
    rig.flag("fail_shut", False)
    await door.close(OWNER)
    assert not rig.served and not rig.record.exists()
    await door.stop()


# ---- the 30 minute limit ----------------------------------------------------------------------


async def test_the_door_shuts_itself_at_thirty_minutes(rig: Rig) -> None:
    door, at = service(rig)
    await door.start()
    await door.open(OWNER)
    at.now = NOW + 1799
    await asyncio.sleep(0.2)
    assert rig.served and door.until == NOW + 1800  # one second to go: still open
    at.now = NOW + 1800
    await until(lambda: door.until is None)
    assert not rig.served and not rig.record.exists()
    assert rig.words()[-1] == ("desk", "expired", "desk")
    assert rig.serve(SHUT) == 2  # the one at desk start, and this one
    await door.stop()


async def test_a_door_cannot_be_given_more_than_thirty_minutes(rig: Rig) -> None:
    at = Time()
    door = DoorService(rig.settings(), clock=at.clock, sleep=at.sleep, door_max_s=86400.0)
    await door.start()
    assert (await door.open(OWNER)).ends == NOW + 1800
    await door.stop()
    # and a record that claims more is not believed: it is a door that is due now
    rdp.write_private(rig.record, json.dumps({"opened": NOW, "ends": NOW + 7200, "who": "x"}))
    assert rdp.read_door(rig.data) == Door(0.0, 0.0, "-")


async def test_the_expiry_keeps_trying_until_the_door_is_shut(rig: Rig) -> None:
    door, at = service(rig)
    await door.start()
    await door.open(OWNER)
    rig.flag("fail_shut")
    at.now = NOW + 1800
    await until(lambda: rig.serve(SHUT) >= 2)
    await asyncio.sleep(0.2)
    assert rig.served and rig.record.exists()  # not shut: the record stays for the timer
    rig.flag("fail_shut", False)
    at.now += 15
    await until(lambda: door.until is None)
    assert not rig.served and rig.words()[-1] == ("desk", "expired", "desk")
    await door.stop()


# ---- the shut timer: the desk has died ----------------------------------------------------------


async def _left_open(rig: Rig) -> None:
    """A desk opens the door and dies: nothing of it is left to shut the door."""
    door, _ = service(rig)
    await door.open(OWNER)
    for task in (door._expiry, door._reading):  # the process is gone, and its tasks with it
        if task is not None:
            task.cancel()
    assert rig.served and rig.record.exists()


async def test_the_timer_shuts_a_door_the_dead_desk_left_open(rig: Rig) -> None:
    await _left_open(rig)
    settings = rig.settings()
    before = len(rig.calls())
    assert await rdp.shut_if_due(settings, NOW + 1799) == 0
    assert rig.served and len(rig.calls()) == before  # not due yet: nothing ran
    assert await rdp.shut_if_due(settings, NOW + 1800) == 0
    assert not rig.served and not rig.record.exists()
    assert rig.calls()[before:] == [SHUT, STATUS]
    assert rig.words()[-1] == ("timer", "expired", "timer")


async def test_the_timer_does_nothing_without_a_door_record(rig: Rig) -> None:
    assert await rdp.shut_if_due(rig.settings(), NOW) == 0
    assert rig.calls() == [] and rig.audit() == []


async def test_the_timer_tries_again_when_the_door_does_not_shut(rig: Rig) -> None:
    await _left_open(rig)
    rig.flag("fail_shut")
    assert await rdp.shut_if_due(rig.settings(), NOW + 1800) == 1
    assert rig.served and rig.record.exists() and rig.words()[-1][1] == "open"
    rig.flag("fail_shut", False)
    assert await rdp.shut_if_due(rig.settings(), NOW + 1860) == 0
    assert not rig.served and not rig.record.exists()


async def test_the_timer_shuts_a_door_whose_record_cannot_be_read(rig: Rig) -> None:
    await _left_open(rig)
    rig.record.write_text("{not json")
    assert await rdp.shut_if_due(rig.settings(), NOW + 1) == 0  # unreadable: due now
    assert not rig.served and not rig.record.exists()


async def test_the_timer_shuts_a_recorded_door_even_with_the_switch_off(rig: Rig) -> None:
    """Switched off after a door was opened: the door still shuts at its time, and the only
    command that can run is the fixed shut."""
    await _left_open(rig)
    before = len(rig.calls())
    assert await rdp.shut_if_due(rig.settings(rdp=False), NOW + 1800) == 0
    assert not rig.served and rig.calls()[before:] == [SHUT, STATUS]


async def test_the_timer_command_runs_as_a_program(rig: Rig) -> None:
    """``python -m hive.gateway.rdp``, as hive-rdp-shut.service runs it."""
    await _left_open(rig)
    rig.record.write_text(json.dumps({"opened": 1.0, "ends": 2.0, "who": OWNER}))  # long due
    env = {
        **os.environ,
        "HIVE_GATEWAY_DATA_DIR": str(rig.data),
        "HIVE_TAILSCALE_BIN": str(rig.state / "tailscale"),
    }
    env.pop("HIVE_GATEWAY_RDP", None)  # the timer does not read the switch
    out = subprocess.run(
        [sys.executable, "-m", "hive.gateway.rdp"],
        env=env,
        capture_output=True,
        text=True,
        timeout=20,
        check=False,
    )
    assert out.returncode == 0, out.stderr
    assert not rig.served and not rig.record.exists()
    assert "gateway-audit action=rdp subject=timer outcome=expired why=timer" in out.stderr
    assert rig.words()[-1] == ("timer", "expired", "timer")


def _unit(name: str) -> configparser.ConfigParser:
    """A shipped systemd unit, read as its sections and settings (systemd's INI form: keys
    are case-sensitive, ``%h`` is systemd's own specifier, not interpolation)."""
    unit = configparser.ConfigParser(interpolation=None, strict=False)
    unit.optionxform = str  # type: ignore[assignment,method-assign]
    unit.read_string(
        (Path(__file__).resolve().parents[2] / "deploy" / "systemd" / name).read_text()
    )
    return unit


def test_the_timer_units_run_the_command_every_minute() -> None:
    timer = _unit(rdp.SHUT_TIMER)
    assert timer["Timer"]["OnCalendar"] == "minutely"
    assert timer["Timer"]["Unit"] == "hive-rdp-shut.service"
    assert timer["Install"]["WantedBy"] == "timers.target"
    service_unit = _unit(timer["Timer"]["Unit"])["Service"]
    assert service_unit["Type"] == "oneshot"
    python, flag, module = shlex.split(service_unit["ExecStart"])
    assert (python, flag) == ("%h/apps/hive/.venv/bin/python", "-m")
    # the module it runs is the shut timer's command (tested as a program above)
    assert importlib.import_module(module) is rdp and callable(rdp.main)


# ---- the desk starts: the door is shut ----------------------------------------------------------


async def test_a_desk_start_shuts_the_door_the_last_run_left_open(rig: Rig) -> None:
    await _left_open(rig)
    door, _ = service(rig)
    assert door.until == NOW + 1800  # the new desk finds the record ...
    await door.start()
    assert not rig.served and not rig.record.exists() and door.until is None  # ... and shuts it
    assert rig.words()[-1] == ("desk", "close", "restart")


async def test_a_desk_start_shuts_a_door_opened_by_hand(rig: Rig) -> None:
    rig.flag("served")  # `tailscale serve --tcp=3390 ...` typed at the PC: no record
    door, _ = service(rig)
    await door.start()
    assert not rig.served and rig.words() == [("desk", "close", "restart")]


async def test_every_desk_start_runs_the_shut_command(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    assert rig.serve(SHUT) == 1 and rig.serve(OPEN) == 0
    assert rig.audit() == []  # nothing was open: nothing to report
    assert (door.view().served, door.view().timer) == (False, True)


async def test_a_start_that_cannot_shut_keeps_trying(rig: Rig) -> None:
    await _left_open(rig)
    rig.flag("fail_shut")
    door, at = service(rig, Time(NOW + 60))
    await door.start()
    assert rig.served and door.until == NOW + 60  # due now, for the desk and the timer both
    assert json.loads(rig.record.read_text())["ends"] == NOW + 60
    rig.flag("fail_shut", False)
    at.now += 15
    await until(lambda: door.until is None)
    assert not rig.served and not rig.record.exists()
    await door.stop()


async def test_a_clean_desk_stop_shuts_an_open_door(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    await door.open(OWNER)
    await door.stop()
    assert not rig.served and not rig.record.exists()
    assert rig.words()[-1] == ("desk", "close", "stop")


# ---- limits -------------------------------------------------------------------------------------


async def test_six_opens_in_fifteen_minutes_counted_across_restarts(rig: Rig) -> None:
    at = Time()
    for i in range(6):
        door, _ = service(rig, at)  # a new desk each time: the count is on disk
        await door.start()
        await door.open(OWNER)
        await door.close(OWNER)
        at.now += 10
        assert rig.serve(OPEN) == i + 1
    door, _ = service(rig, at)
    await door.start()
    err = await refused(door.open(OWNER))
    assert err.status == 429 and str(err) == (
        "Too many attempts to open the door. Try again in 14 min."
    )
    assert rig.serve(OPEN) == 6 and not rig.served and not rig.record.exists()
    assert rig.words()[-1] == (OWNER, "refused", "limit")
    assert stat.S_IMODE((rig.data / rdp.OPENS_FILE).stat().st_mode) == 0o600
    at.now = NOW + 900  # the first of the six is 15 minutes old
    await door.open(OWNER)
    assert rig.serve(OPEN) == 7
    await door.stop()


async def test_one_door_at_a_time(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    await door.open(OWNER)
    err = await refused(door.open(OWNER))
    assert err.status == 409 and "already open" in str(err)
    assert rig.serve(OPEN) == 1 and rig.words()[-1] == (OWNER, "refused", "already-open")
    await door.stop()


async def test_two_opens_at_once_open_one_door(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    results = await asyncio.gather(door.open(OWNER), door.open(OWNER), return_exceptions=True)
    assert sorted(type(r).__name__ for r in results) == ["ActionError", "Door"]
    assert rig.serve(OPEN) == 1 and rig.served
    await door.stop()


@pytest.mark.parametrize("how", ["stopped", "missing"])
async def test_no_open_without_the_shut_timer(rig: Rig, how: str) -> None:
    if how == "stopped":
        rig.flag("no_timer")
    door, _ = service(rig, **({"systemctl": None} if how == "missing" else {}))
    await door.start()
    err = await refused(door.open(OWNER))
    assert err.status == 503 and "hive-rdp-shut.timer" in str(err)
    assert rig.serve(OPEN) == 0 and not rig.served and not rig.record.exists()
    assert rig.words()[-1] == (OWNER, "refused", "no-timer")


async def test_no_open_without_tailscale(rig: Rig) -> None:
    door, _ = service(rig, tailscale=None)
    await door.start()
    err = await refused(door.open(OWNER))
    assert err.status == 503 and rig.calls() == []
    assert rig.words()[-1] == (OWNER, "refused", "no-tailscale")


async def test_an_open_that_fails_leaves_nothing_open(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    rig.flag("fail_open")
    err = await refused(door.open(OWNER))
    assert err.status == 502 and str(err) == "Tailscale did not open the door. Nothing was opened."
    assert not rig.served and not rig.record.exists() and door.until is None
    assert rig.calls()[-4:] == [OPEN, STATUS, SHUT, STATUS]  # it shut what it may have opened
    assert rig.words()[-1] == (OWNER, "refused", "failed")


async def test_an_open_that_cannot_be_checked_is_shut_until_it_is(rig: Rig) -> None:
    door, at = service(rig)
    await door.start()
    for name in ("fail_open", "fail_shut", "garbage"):
        rig.flag(name)
    err = await refused(door.open(OWNER))
    assert err.status == 502 and "keeps shutting it" in str(err)
    assert json.loads(rig.record.read_text())["ends"] == NOW  # due now: desk and timer shut it
    for name in ("fail_open", "fail_shut", "garbage"):
        rig.flag(name, False)
    await until(lambda: door.until is None)
    assert not rig.served and not rig.record.exists()
    await door.stop()


# ---- readings -----------------------------------------------------------------------------------


async def test_an_old_reading_never_forgets_a_door_that_has_since_opened(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    rig.flag("slow_status")  # the next reading answers "shut", but only after the open below
    reading = asyncio.create_task(door.fresh())
    await asyncio.sleep(0.25)
    await door.open(OWNER)
    view = await reading
    assert rig.served and rig.record.exists() and door.until == NOW + 1800
    assert view.served is True and rig.words()[-1] == (OWNER, "open", "owner")
    await door.stop()


async def test_a_door_shut_at_the_pc_is_noticed_and_reported(rig: Rig) -> None:
    door, _ = service(rig)
    await door.start()
    await door.open(OWNER)
    rig.flag("served", False)  # `tailscale serve --tcp=3390 off` typed at the PC
    view = await door.fresh()
    assert view.door is None and view.served is False and not rig.record.exists()
    assert rig.words()[-1] == ("desk", "close", "gone")
    await door.stop()


@pytest.mark.parametrize(
    "out",
    ["", "{}", "null", "[]", '"x"', "3", "{", "\x00\x01", '{"TCP": 3}', '{"TCP": []}', "<html>"],
)
def test_the_door_reading_never_raises(out: str) -> None:
    got = rdp.parse_served(out)
    assert got is False or isinstance(got, machine.Unknown)
    assert rdp.parse_served('{"TCP": {"3390": {}}}') is True
    assert rdp.parse_served('\ufeff{"TCP": {"443": {"HTTPS": true}}}') is False
    assert rdp.parse_served('{"TCP": {"33900": {}}}') is False


@pytest.mark.parametrize("broken", ["down", "garbage", "missing", "not-a-program"])
async def test_readings_never_raise_whatever_tailscale_and_systemctl_do(
    rig: Rig, broken: str
) -> None:
    kw: dict[str, object] = {}
    if broken == "missing":
        kw = {"tailscale": None, "systemctl": None}
    elif broken == "not-a-program":
        kw = {"tailscale": rig.data / "nothing-here", "systemctl": rig.home}
    else:
        rig.flag(broken)
    door, _ = service(rig, **kw)
    await door.start()
    view = await door.fresh()
    assert isinstance(view.served, machine.Unknown)
    assert view.door is None and view.events == ()
    built = rdp.build_view(view, None, NOW, rig.settings(**kw))
    assert built.state == machine.UNKNOWN
    assert "Unknown" in pages.render_rdp(built, pages.Ctx("t"))
    await door.stop()


def test_the_windows_readings_never_raise() -> None:
    for out in ("", "{", "[]", "null", '{"deny": true}', '{"deny": 0, "rules": true, "fw": 3}'):
        got = machine.parse_remote_desktop(out)
        assert isinstance(got, machine.Unknown | machine.RemoteDesktop)
    got = machine.parse_remote_desktop(
        '{"deny": 1, "rules": true, "fw": [{"n": "RemoteDesktop-UserMode-In-TCP", "on": false},'
        '{"n": "RemoteDesktop-UserMode-In-UDP", "on": true}]}'
    )
    assert got == machine.RemoteDesktop(False, ("RemoteDesktop-UserMode-In-UDP",))
    on = machine.parse_remote_desktop('{"deny": 0, "rules": true, "fw": [{"n": "A", "on": false}]}')
    assert on == machine.RemoteDesktop(True, ())
    unread = machine.parse_remote_desktop('{"deny": 0, "rules": false, "fw": []}')
    assert unread == machine.RemoteDesktop(True, None)
    for bad in (
        '{"deny": 0, "own": [{"ra": 5}]}',
        '{"deny": 0, "own": [3]}',
        '{"deny": 0, "own": [{"lp": [3389]}]}',
        '{"deny": 0, "own": [{"p": 6}]}',
        '{"deny": 0, "own": [{"la": {"x": 1}}]}',
    ):
        assert isinstance(machine.parse_remote_desktop(bad), machine.Unknown)


BUILT_IN_OFF = '"rules": true, "fw": [{"n": "RemoteDesktop-UserMode-In-TCP", "on": false}]'


@pytest.mark.parametrize(
    ("own", "tailnet", "wide"),
    [
        # the trip backup's two rules (TCP and UDP), however Windows writes the address
        ('[{"ra": ["RA4=100.64.0.0/255.192.0.0"]}, {"ra": "RA4=100.64.0.0/10"}]', 2, 0),
        ('{"ra": ["RA4=100.64.0.0-100.127.255.255", "RA6=fd7a:115c:a1e0::/48"]}', 1, 0),
        # no remote address at all: every network
        ('[{"ra": []}]', 0, 1),
        ('[{"ra": ["RA4=LocalSubnet"]}]', 0, 1),
        ('[{"ra": ["RA4=100.64.0.0/10", "RA4=192.168.1.0/255.255.255.0"]}]', 0, 1),
        ('[{"ra": ["RA4=100.64.0.0/10", "RA6=fe80::/64"]}]', 0, 1),
        ('[{"ra": ["RA4=100.64.0.0/10", "RA42=IntErnet"]}]', 0, 1),  # a form not known here
        ('[{"ra": ["RA4=100.0.0.0/8"]}]', 0, 1),  # wider than the tailnet
        ("[]", 0, 0),
        # Tailscale's own "Tailscale-In" rules, as this PC's registry gave them (2026-12-08):
        # every port, but only to the PC's own tailnet addresses, which only the tailnet
        # can send to
        (
            '[{"la":["LA4=100.123.42.65"],"ra":[],"lp":[],"p":""},'
            '{"la":["LA6=fd7a:115c:a1e0::1838:2a41"],"ra":[],"lp":[],"p":""}]',
            2,
            0,
        ),
        ('[{"la": ["LA4=192.168.1.20"]}]', 0, 1),  # a home-network address: Wi-Fi reaches it
        # which rules reach port 3389 at all: no port is every port, a list or a range may
        # hold it; another port, a named port set or another protocol does not
        ('[{"lp": ["3000-4000"], "p": "6"}]', 0, 1),
        ('[{"lp": ["80,3389"], "p": "17"}]', 0, 1),
        ('[{"lp": "3389"}]', 0, 1),
        ('[{"lp": ["80", "443"], "p": "6"}]', 0, 0),
        ('[{"lp": ["RPC"], "p": "6"}]', 0, 0),
        ('[{"lp": ["3390-4000"], "p": "6"}]', 0, 0),
        ('[{"p": "1"}]', 0, 0),  # ICMP
    ],
)
def test_a_rule_counts_as_tailnet_only_only_when_every_address_is_the_tailnet(
    own: str, tailnet: int, wide: int
) -> None:
    got = machine.parse_remote_desktop(f'{{"deny": 0, {BUILT_IN_OFF}, "own": {own}}}')
    assert got == machine.RemoteDesktop(True, (), tailnet, wide)


# ---- the audit log: fixed words only ------------------------------------------------------------

AUDIT_LINE = re.compile(
    r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ who=(\S+) event=(open|close|expired|refused) why=([a-z-]+)"
)


async def test_the_audit_log_holds_fixed_words_only(
    rig: Rig, caplog: pytest.LogCaptureFixture
) -> None:
    caplog.set_level(logging.INFO)
    door, at = service(rig)
    await door.start()
    await door.open(OWNER)
    await refused(door.open(OWNER))
    await door.close(OWNER)
    await door.open(OWNER)
    at.now += 1800
    await until(lambda: door.until is None)
    lines = rig.audit()
    assert len(lines) == 5
    for line in lines:
        m = AUDIT_LINE.fullmatch(line)
        assert m, line
        assert m.group(1) in (OWNER, "desk", "timer") and m.group(3) in rdp.REASONS
    assert [w[1:] for w in rig.words()] == [
        ("open", "owner"),
        ("refused", "already-open"),
        ("close", "owner"),
        ("open", "owner"),
        ("expired", "desk"),
    ]
    assert stat.S_IMODE((rig.data / rdp.AUDIT_FILE).stat().st_mode) == 0o600
    journal = [r.getMessage() for r in caplog.records if r.name == "hive.gateway.audit"]
    assert journal[0] == f"gateway-audit action=rdp subject={OWNER} outcome=open why=owner"
    assert len(journal) == 5
    assert all(
        re.fullmatch(r"gateway-audit action=rdp subject=\S+ outcome=[a-z]+ why=[a-z-]+", j)
        for j in journal
    )
    await door.stop()


def test_the_audit_refuses_a_word_outside_its_vocabulary(rig: Rig) -> None:
    for event, why in (("opened", "owner"), ("open", "because"), ("open", CANARY), (CANARY, "off")):
        with pytest.raises(ValueError, match="not an audit word"):
            rdp.audit(rig.data, OWNER, event, why)
    assert rig.audit() == []
    rdp.audit(rig.data, f"a b\n{CANARY} event=open\twhy=owner", "refused", "off")
    (line,) = rig.audit()  # one line, one name: nothing in a name can add a word or a line
    assert AUDIT_LINE.fullmatch(line) and line.count(" ") == 3


def test_the_page_reads_its_own_log_and_nothing_else(rig: Rig) -> None:
    rig.data.mkdir(parents=True)
    log = rig.data / rdp.AUDIT_FILE
    log.write_text(
        "2030-01-02T03:04:05Z who=owner@example.test event=open why=owner\n"
        "2030-01-02T03:05:05Z who=x event=open why=<script>\n"
        "junk line\n"
        "2030-01-02T03:06:05Z who=x event=launch why=owner\n"
        "2030-01-02T03:07:05Z who=timer event=expired why=timer\n"
    )
    assert [(e.who, e.event, e.why) for e in rdp.read_events(rig.data)] == [
        ("timer", "expired", "timer"),
        (OWNER, "open", "owner"),
    ]
    with log.open("a") as fh:
        for i in range(60):
            fh.write(f"2030-01-03T00:00:{i:02d}Z who=desk event=close why=restart\n")
    events = rdp.read_events(rig.data)
    assert len(events) == rdp.SHOWN_EVENTS == 20
    assert events[0].at > events[-1].at  # newest first


# ---- over HTTP: the two taps --------------------------------------------------------------------


@contextmanager
def desk(rig: Rig, **kw: object) -> Iterator[TestClient]:
    """The desk as it runs: one event loop from start to stop, so the start shuts the door
    and a door left open is shut on the way out."""
    app = create_app(rig.settings(**kw), tokens=CSRF)
    with TestClient(app, client=("127.0.0.1", 5000), follow_redirects=False) as client:
        yield client


def act(client: TestClient, **fields: str):
    data = {"csrf": CSRF.csrf(), "next": "/machine/desktop/rdp", **fields}
    return client.post("/act/rdp", content=urlencode(data), headers=POST)


def arm(client: TestClient) -> dict[str, str]:
    res = act(client, do="open", rid="web-00000000000000aa")
    body = res.json()
    assert res.status_code == 200 and body["ok"] is True and body["confirm"] is True
    return {"rid": body["rid"], "step": body["step"], "do": "open"}


def test_the_first_tap_arms_and_the_second_opens(rig: Rig) -> None:
    with desk(rig) as client:
        res = act(client, do="open")
        body = res.json()
        assert body["label"] == "Tap again to open" and body["extra"] == {"do": "open"}
        assert body["detail"] == (
            "This opens a door from your tailnet to this PC's Remote Desktop. "
            "It shuts by itself after 30 minutes."
        )
        assert re.fullmatch(r"web-[0-9a-f]{16}", body["rid"])
        assert rig.serve(OPEN) == 0 and not rig.served  # armed: nothing has run
        done = act(client, do="open", rid=body["rid"], step=body["step"])
        assert done.status_code == 200, done.text
        assert done.json() == {
            "ok": True,
            "message": "The door is open for 30 minutes.",
            "pending": False,
        }
        assert rig.served and rig.serve(OPEN) == 1
        shut = act(client, do="close", rid="web-00000000000000cc")
        assert shut.status_code == 200 and shut.json()["message"] == "The door is shut."
        assert not rig.served
    assert [w[1:] for w in rig.words()] == [("open", "owner"), ("close", "owner")]


def test_a_confirmed_open_works_for_one_request_only(rig: Rig) -> None:
    with desk(rig) as client:
        armed = arm(client)
        assert act(client, **armed).status_code == 200
        assert act(client, do="close", rid="web-00000000000000c1").status_code == 200
        assert rig.serve(OPEN) == 1 and not rig.served
        # the same confirmed request again: the first run's answer, and no second open
        again = act(client, **armed)
        assert again.status_code == 200 and again.json()["message"].startswith("The door is open")
        assert rig.serve(OPEN) == 1 and not rig.served
        # the confirm under another request id is no confirm: it arms again and opens nothing
        other = act(client, **{**armed, "rid": "web-00000000000000bb"})
        assert other.json().get("confirm") is True
        assert rig.serve(OPEN) == 1 and not rig.served


@pytest.mark.parametrize("how", ["tampered", "other-action", "expired", "none", "bad-rid"])
def test_a_confirm_that_is_not_this_requests_arms_again(rig: Rig, how: str) -> None:
    rid = "web-00000000000000dd"
    fields = {"do": "open", "rid": rid, "step": CSRF.step_up("rdp", f"open:{rid}")}
    if how == "tampered":
        fields["step"] = fields["step"][:-1] + ("0" if fields["step"][-1] != "0" else "1")
    elif how == "other-action":
        fields["step"] = CSRF.step_up("terminal", f"open:{rid}")
    elif how == "expired":
        fields["step"] = CSRF.step_up("rdp", f"open:{rid}", now=time.time() - 3600)
    elif how == "none":
        del fields["step"]
    else:
        fields["rid"] = "web-not-an-id"
        fields["step"] = CSRF.step_up("rdp", "open:web-not-an-id")
    with desk(rig) as client:
        body = act(client, **fields).json()
        assert body["ok"] is True and body["confirm"] is True
        assert rig.serve(OPEN) == 0 and not rig.served


def test_only_the_owner_reaches_the_door(rig: Rig) -> None:
    with desk(rig) as client:
        fields = arm(client)
        body = urlencode({"csrf": CSRF.csrf(), "next": "/machine/desktop/rdp", **fields})
        for headers in (
            {k: v for k, v in POST.items() if k != "tailscale-user-login"},
            {**POST, "tailscale-user-login": "someone@example.test"},
            {**POST, "origin": "https://evil.example"},
            {**POST, "host": "evil.example"},
        ):
            res = client.post("/act/rdp", content=body, headers=headers)
            assert res.status_code == 403, headers
        no_csrf = client.post("/act/rdp", content=urlencode(fields), headers=POST)
        assert no_csrf.status_code == 403
        assert client.get("/machine/desktop/rdp").status_code == 403
        assert client.get("/act/rdp", headers=GOOD).status_code == 405
        assert rig.serve(OPEN) == 0 and not rig.served


def test_nothing_a_page_sends_reaches_a_command_or_the_log(
    rig: Rig, caplog: pytest.LogCaptureFixture
) -> None:
    caplog.set_level(logging.DEBUG)
    with desk(rig) as client:
        junk = {"port": CANARY, "target": CANARY, "who": CANARY, "why": CANARY, "to": CANARY}
        assert act(client, **arm(client), **junk).status_code == 200
        assert act(client, do="close", rid="web-00000000000000c2", **junk).status_code == 200
        bad = act(client, do=CANARY)
        assert bad.status_code == 400 and bad.json()["message"] == "Choose open or close."
        assert client.get(f"/machine/desktop/rdp?x={CANARY}", headers=GOOD).status_code == 200
    serve = [c for c in rig.calls() if c[0] == "serve"]
    assert {tuple(c) for c in serve} == {tuple(OPEN), tuple(SHUT), tuple(STATUS)}
    assert all(c == MACHINE_READ for c in rig.calls() if c[0] != "serve")
    assert {tuple(c) for c in rig.systemctl_calls()} >= {tuple(TIMER)}
    everything = "\n".join(
        [json.dumps(rig.calls()), json.dumps(rig.systemctl_calls()), "\n".join(rig.audit())]
        + [r.getMessage() for r in caplog.records if r.name.startswith("hive")]
        + [p.read_text() for p in rig.data.iterdir() if p.is_file()]
    )
    assert CANARY not in everything


def test_the_desk_starts_shut_and_stops_shut(rig: Rig) -> None:
    rig.flag("served")  # left open by whatever ran before
    with desk(rig) as client:
        assert not rig.served
        assert act(client, **arm(client)).status_code == 200
        assert rig.served
    assert not rig.served and not rig.record.exists()  # the clean stop shut it
    assert [w[1:] for w in rig.words()] == [
        ("close", "restart"),
        ("open", "owner"),
        ("close", "stop"),
    ]


def test_a_refusal_comes_back_in_plain_words(rig: Rig) -> None:
    rig.flag("no_timer")
    with desk(rig) as client:
        res = act(client, **arm(client))
        assert res.status_code == 503
        body = res.json()
        assert body["ok"] is False and "hive-rdp-shut.timer" in body["message"]
        page = client.get("/machine/desktop/rdp", headers=GOOD).text
        assert "Refused" in page and "The shut timer is not running" in page


def test_a_slow_tailscale_answers_pending_then_the_same_request_says_how_it_ended(
    rig: Rig,
) -> None:
    with desk(rig) as client:
        assert client.get("/machine/desktop/rdp", headers=GOOD).status_code == 200
        armed = arm(client)
        rig.flag("slow")
        start = time.monotonic()
        first = act(client, **armed)
        assert time.monotonic() - start < 1.0
        assert first.status_code == 202 and first.json() == {
            "ok": True,
            "message": "Opening the door. This page shows it when it is open.",
            "pending": True,
        }
        start = time.monotonic()
        # the page does not wait for it either
        page = client.get("/machine/desktop/rdp", headers=GOOD)
        assert page.status_code == 200 and time.monotonic() - start < 1.0
        deadline = time.monotonic() + 15
        while (res := act(client, **armed)).status_code == 202:
            assert time.monotonic() < deadline
            time.sleep(0.3)
        rig.flag("slow", False)
        assert res.status_code == 200 and res.json()["message"].startswith("The door is open")
        assert rig.serve(OPEN) == 1 and rig.served


def test_a_first_page_view_does_not_wait_for_a_hanging_tailscale(rig: Rig) -> None:
    rig.flag("slow")
    app = create_app(rig.settings(), tokens=CSRF)
    client = TestClient(app, client=("127.0.0.1", 5000))  # no desk start: never read
    start = time.monotonic()
    res = client.get("/machine/desktop/rdp", headers=GOOD)
    assert res.status_code == 200 and time.monotonic() - start < 1.2
    assert "<span class='sc sc--unk'><i></i>Unknown</span>" in res.text


def test_the_door_is_an_action_the_latency_test_times() -> None:
    assert "rdp" in ACT_NAMES


# ---- switched off (the default) -----------------------------------------------------------------


def test_the_door_is_off_unless_switched_on(monkeypatch: pytest.MonkeyPatch) -> None:
    assert GatewaySettings().rdp is False
    monkeypatch.delenv("HIVE_GATEWAY_RDP", raising=False)
    assert GatewaySettings.from_env().rdp is False
    for value in ("", "off", "1", "true", "yes", "enabled", "0"):
        monkeypatch.setenv("HIVE_GATEWAY_RDP", value)
        assert GatewaySettings.from_env().rdp is False, value
    for value in ("on", "ON", " on "):
        monkeypatch.setenv("HIVE_GATEWAY_RDP", value)
        assert GatewaySettings.from_env().rdp is True, value
    monkeypatch.setenv("HIVE_GATEWAY_RDP_USER", " someone ")
    assert GatewaySettings.from_env().rdp_user == "someone"
    monkeypatch.setenv("HIVE_GATEWAY_RDP_USER", "")
    assert GatewaySettings.from_env().rdp_user == ""


def test_no_door_service_exists_while_the_door_is_off(rig: Rig) -> None:
    with pytest.raises(ValueError, match="switched off"):
        DoorService(rig.settings(rdp=False))


OFF = "The Remote Desktop door is switched off on this desk."


async def test_switched_off_no_tailscale_command_ever_runs(rig: Rig) -> None:
    """The default. The page, both taps, a confirmed open, Close, the desk's start and stop
    and the shut timer: none of them runs Tailscale (or systemctl) at all."""
    settings = rig.settings(rdp=False)
    with desk(rig, rdp=False) as client:
        for _ in range(2):
            page = client.get("/machine/desktop/rdp", headers=GOOD)
            assert page.status_code == 200
        rid = "web-00000000000000ee"
        confirmed = {"do": "open", "rid": rid, "step": CSRF.step_up("rdp", f"open:{rid}")}
        for fields in ({"do": "open"}, confirmed, confirmed, {"do": "close"}, {}):
            res = act(client, **fields)
            assert res.status_code == 404, res.text
            assert res.json() == {"ok": False, "message": OFF}
        html = client.post(
            "/act/rdp",
            content=urlencode({"csrf": CSRF.csrf(), "next": "/machine/desktop/rdp", **confirmed}),
            headers={k: v for k, v in POST.items() if k != "accept"},
        )
        assert html.status_code == 404 and OFF in html.text
    assert await rdp.shut_if_due(settings, time.time() + 86400) == 0
    assert rig.calls() == [] and not (rig.state / "tailscale.log").exists()
    assert rig.systemctl_calls() == []
    assert not rig.served and not rig.record.exists()
    assert {w[1:] for w in rig.words()} == {("refused", "off")}


def test_switched_off_the_page_says_so_and_why(rig: Rig) -> None:
    with desk(rig, rdp=False) as client:
        page = client.get("/machine/desktop/rdp", headers=GOOD).text
    assert "<span class='sc sc--q'><i></i>Off</span>" in page
    assert "The Remote Desktop door is switched off on this desk." in page
    assert "<code>HIVE_GATEWAY_RDP</code> is not <code>on</code>" in page
    assert "docs/anywhere-sitting.md" in page and "docs/rdp.md" in page
    assert "Nothing is read while the door is switched off." in page
    assert "/act/rdp" not in page and "rdp://" not in page  # no button, no link


# ---- the Desktop tab: the backup's card, independent of the tab's own switch -------------------

CARD_RE = re.compile(
    r"<section class=rdpcard aria-label='Backup: Windows Remote Desktop'>.*?</section>"
)


@pytest.mark.parametrize("native", [False, True])
@pytest.mark.parametrize("door", [False, True])
def test_the_desktop_tab_carries_the_backup_whichever_switch_is_on(
    rig: Rig, tmp_path: Path, native: bool, door: bool
) -> None:
    """``HIVE_GATEWAY_DESKTOP`` (the tab's own remote desktop) and ``HIVE_GATEWAY_RDP`` (the
    door) are two switches: the card is on the tab either way, and each switch opens or
    refuses only its own action."""
    from tests.gateway.test_desktop import IDENTITY

    root = tmp_path / "HiveDesktop"
    (root / "public").mkdir(parents=True)
    (root / "public" / "identity.pub").write_text(IDENTITY + "\n")
    with desk(rig, desktop=native, desktop_root=root, desktop_sc=None, rdp=door) as client:
        tab = client.get("/machine/desktop", headers=GOOD).text
        native_act = client.post(
            "/act/desktop",
            content=urlencode(
                {"csrf": CSRF.csrf(), "next": "/machine/desktop", "op": "open", "tile": "6"}
            ),
            headers=POST,
        )
        door_act = act(client, do="open")
    cards = CARD_RE.findall(tab)
    assert len(cards) == 1, tab
    card = cards[0]
    assert "<h2>Backup: Windows Remote Desktop</h2>" in card
    assert "<code>docs/anywhere-sitting.md</code>" in card
    assert "<a class='btn btn--s' href='/machine/desktop/rdp'>Remote Desktop door</a>" in card
    assert "<span class='sc sc--unk'><i></i>Unknown</span>" in card  # no reading yet
    assert ("Extra door: off" in card) is not door
    assert ("Extra door: shut" in card) is door
    assert ("The Desktop is switched off on this desk" in tab) is not native
    assert ("<ul class=tiles" in tab) is native
    assert (native_act.status_code == 404) is not native, native_act.text
    assert (door_act.status_code == 404) is not door, door_act.text
    if not door:  # the door's switch off: no door command, whatever the tab did
        assert not any(c[:1] == ["serve"] for c in rig.calls()), rig.calls()
        assert not any("hive-rdp-shut.timer" in c for c in rig.systemctl_calls())


@pytest.mark.parametrize("door", [False, True])
def test_the_backup_card_shows_windows_remote_desktop_not_the_door(
    rig: Rig, monkeypatch: pytest.MonkeyPatch, door: bool
) -> None:
    """The trip posture (Remote Desktop on behind the tailnet-only rule) reads as on, in the
    Machine page's words, whether the door is switched on or off; the door's state is only
    ever the extra door's."""
    readings = _readings(tailnet=1)
    monkeypatch.setattr(machine.MachineMonitor, "peek", lambda self: readings)
    with desk(rig, rdp=door) as client:
        card = CARD_RE.findall(client.get("/machine/desktop", headers=GOOD).text)[0]
    head = card.split("</div>", 1)[0]
    assert "<span class='sc sc--ok'><i></i>On for the trip, tailnet only</span>" in head
    assert ">Off<" not in head and ">Shut<" not in head and "Extra door" not in head
    assert f"Extra door: {'shut' if door else 'off'}" in card


def test_the_backup_card_warns_when_the_firewall_lets_more_in(
    rig: Rig, monkeypatch: pytest.MonkeyPatch
) -> None:
    readings = _readings(rules=("RemoteDesktop-UserMode-In-TCP",))
    monkeypatch.setattr(machine.MachineMonitor, "peek", lambda self: readings)
    with desk(rig, rdp=False) as client:
        card = CARD_RE.findall(client.get("/machine/desktop", headers=GOOD).text)[0]
    assert "<span class='sc sc--warn'><i></i>On, firewall open</span>" in card


# ---- the page's states --------------------------------------------------------------------------


def _readings(
    on: bool = True,
    rules: tuple[str, ...] | None = (),
    remote: bool | None = False,
    tailnet: int = 0,
) -> machine.Readings:
    from tests.gateway import test_machine as tm

    state = "remote" if remote else "signed-in"
    readings = tm.good(
        remote_desktop=machine.RemoteDesktop(on, rules, tailnet),
        session=machine.Session(state, False, remote),
    )
    return replace(readings, at=NOW)


def _events(n: int = 20) -> tuple[Event, ...]:
    kinds = (
        (OWNER, "open", "owner"),
        (OWNER, "close", "owner"),
        ("desk", "expired", "desk"),
        (OWNER, "refused", "limit"),
        ("timer", "expired", "timer"),
        ("desk", "close", "restart"),
    )
    return tuple(Event(NOW - i * 600, *kinds[i % len(kinds)]) for i in range(n))


SETTINGS = GatewaySettings(owner_login=OWNER, origin=ORIGIN, rdp=True, rdp_user="hezki")


def _view(state: str) -> rdp.RdpView:
    door = Door(NOW - 60, NOW + 1740, OWNER)
    if state == "off":
        return rdp.build_view(None, None, NOW, SETTINGS)
    doors = {
        "shut": (DoorView(None, False, True, _events()), _readings()),
        "open": (DoorView(door, True, True, _events()), _readings()),
        "connected": (DoorView(door, True, True, _events()), _readings(remote=True)),
        "unknown": (DoorView(None, machine.Unknown("it timed out"), None, ()), None),
        "by-hand": (DoorView(None, True, True, _events(3)), _readings()),
        # the desk's own door, past its 30 minutes and not shut yet (a shut is being retried)
        "due": (DoorView(Door(NOW - 1900, NOW - 100, OWNER), True, True, ()), _readings()),
        "not-ready": (DoorView(None, False, False, ()), _readings(False, ("RemoteDesktop-A",))),
    }
    seen, readings = doors[state]
    return rdp.build_view(seen, readings, NOW, SETTINGS)


def _page(state: str) -> str:
    return pages.render_rdp(_view(state), pages.Ctx("t", tz="UTC"))


CHIP = {
    "off": "<span class='sc sc--q'><i></i>Off</span>",
    "shut": "<span class='sc sc--ok'><i></i>Shut</span>",
    "open": "<span class='sc sc--run'><i></i><span>Open until <time class=reset datetime=",
    "connected": "<span class='sc sc--you'><i></i>Connected</span>",
    "unknown": "<span class='sc sc--unk'><i></i>Unknown</span>",
}
LINK = "rdp://full%20address=s:desk.example.ts.net:3390&amp;username=s:hezki"


@pytest.mark.parametrize("state", list(CHIP))
def test_the_status_chip_says_the_state_in_a_word(state: str) -> None:
    page = _page(state)
    assert CHIP[state] in page
    assert _view(state).state == state
    assert page.count("<h1>Remote Desktop door</h1>") == 1
    assert "<a href='/machine/desktop' aria-current=page>Desktop</a>" in page  # its tab


def test_each_state_offers_the_buttons_that_fit_it() -> None:
    opens, closes = ">Open desktop</button>", ">Close</button>"
    launch = f"<a class='btn btn--p' data-launch href='{LINK}'>Open in Windows App</a>"
    shut = _page("shut")
    assert opens in shut and closes not in shut and "rdp://" not in shut
    for state in ("open", "connected", "by-hand"):
        page = _page(state)
        assert launch in page and closes in page and opens not in page, state
        assert "id=rdp-hint role=status hidden><b>Open the Windows App.</b>" in page, state
    unknown = _page("unknown")
    assert opens in unknown and closes in unknown and "rdp://" not in unknown
    off = _page("off")
    assert opens not in off and closes not in off and "rdp://" not in off
    # a door past its time is the desk's own, being shut: only Close, and never "opened by
    # hand" or "no time limit"
    due, view = _page("due"), _view("due")
    assert (view.state, view.until, view.by_hand, view.due) == (rdp.OPEN, None, False, True)
    assert "<h3>The door's 30 minutes are up</h3>" in due
    assert closes in due and opens not in due and launch not in due and "id=rdp-hint" not in due
    assert "did not open it" not in due and "no time limit" not in due
    door_check = next(c for c in view.checks if c.key == "door")
    assert (door_check.state, door_check.headline) == (machine.WARN, "Shutting")
    hand = _view("by-hand")
    assert (hand.by_hand, hand.due) == (True, False)
    until = "Open until <time class=reset datetime='2030-03-17T18:15:40+00:00'>18:15</time>"
    assert until in _page("open")  # the page script rewrites it in the viewer's own zone
    assert "<code>desk.example.ts.net:3390</code>" in shut


def test_the_checks_warn_when_the_pc_is_not_ready() -> None:
    page = _page("not-ready")
    assert "<b>Remote Desktop on the PC</b> · Off</p>" in page
    assert "<b>Its firewall</b> · Open</p>" in page
    assert "more than the tailnet reaches port 3389" in page
    assert "<b>Shut timer</b> · Not running</p>" in page
    assert "<span class='sc sc--warn'><i></i>3 Warning</span>" in page
    good = _page("shut")
    assert "<b>Its firewall</b> · Shut</p>" in good
    assert "<b>Remote session</b> · None</p>" in good and "Warning</span>" not in good
    assert "<b>Remote session</b> · Connected</p>" in _page("connected")


def test_the_page_lists_the_last_twenty_door_events_in_fixed_words() -> None:
    page = _page("shut")
    assert page.count("<li class=runrow>") == 20
    assert "<h2>Last 20 door events</h2>" in page
    assert "<b>From this page</b><span class=d>by you · " in page
    assert (
        "<b>The 30 minutes ended; the shut timer closed it</b><span class=d>by the shut timer"
        in page
    )
    assert "<b>Too many opens in 15 minutes</b>" in page and "Refused</span>" in page
    assert "No door events yet." in _page("unknown")


def test_the_launch_link_is_built_from_settings_only(monkeypatch: pytest.MonkeyPatch) -> None:
    assert rdp.launch_link(SETTINGS) == (
        "rdp://full%20address=s:desk.example.ts.net:3390&username=s:hezki"
    )
    assert rdp.address(SETTINGS) == "desk.example.ts.net:3390"
    no_user = GatewaySettings(origin=ORIGIN, rdp_user="")
    assert rdp.launch_link(no_user) == "rdp://full%20address=s:desk.example.ts.net:3390"
    odd = GatewaySettings(origin=ORIGIN, rdp_user="a b&c=d")
    assert rdp.launch_link(odd) == "rdp://full%20address=s:desk.example.ts.net:3390"
    domain = GatewaySettings(origin=ORIGIN, rdp_user="PC\\me")
    assert rdp.launch_link(domain).endswith("&username=s:PC%5Cme")
    assert rdp.launch_link(GatewaySettings(origin="https://bad host/")) == ""
    # the real desk's link is the one the investigation gave
    for name in ("HIVE_GATEWAY_ORIGIN", "HIVE_GATEWAY_RDP_USER"):
        monkeypatch.delenv(name, raising=False)
    assert rdp.launch_link(GatewaySettings.from_env()) == (
        "rdp://full%20address=s:desktop-lfme032.tailfb3900.ts.net:3390&username=s:hezki"
    )


def test_the_door_page_adds_nothing_to_the_content_security_policy(rig: Rig) -> None:
    with desk(rig) as client:
        res = client.get("/machine/desktop/rdp", headers=GOOD)
    assert res.headers["content-security-policy"] == SECURITY_HEADERS["Content-Security-Policy"]
    assert res.text.count("<script") == 1 and "<iframe" not in res.text
    assert "data-rdp" in res.text and "data-refresh=10000" in res.text


def test_the_machine_page_has_a_remote_desktop_row(rig: Rig) -> None:
    from tests.gateway import test_machine as tm

    def row(**kw: object) -> machine.Row:
        got = machine.remote_desktop_row(*kw.pop("args"), **kw)  # type: ignore[arg-type]
        assert got is not None
        return got

    read = lambda on, rules: machine.Reading(machine.RemoteDesktop(on, rules), NOW)  # noqa: E731
    assert machine.remote_desktop_row(None) is None
    assert (row(args=(read(False, ()),)).state, row(args=(read(False, ()),)).headline) == (
        machine.OK,
        "Off",
    )
    assert row(args=(read(True, ()),)).headline == "On, firewall shut"
    opened = row(args=(read(True, ()), NOW + 600))
    assert (opened.state, opened.headline) == (machine.OK, "On, door open")
    warned = row(args=(read(True, ("RemoteDesktop-UserMode-In-TCP",)),))
    assert (warned.state, warned.headline) == (machine.WARN, "On, firewall open")
    assert "more than the tailnet reaches port 3389" in warned.detail
    assert row(args=(read(False, ("A", "B")),)).headline == "Off, firewall open"
    assert row(args=(read(True, None),)).state == machine.WARN
    # the trip backup: Windows' own rules off, one rule that lets only the tailnet in
    # the captain's approved exposure for the trip: said as such, with its undo, not as a plain
    # healthy default
    trip = machine.Reading(machine.RemoteDesktop(True, (), tailnet_rules=2), NOW)
    assert (row(args=(trip,)).state, row(args=(trip,)).headline) == (
        machine.OK,
        "On for the trip, tailnet only",
    )
    assert row(args=(trip,)).detail == (
        "Every device on your tailnet reaches its sign-in, behind your Windows password. "
        "Undo it after the trip: anywhere-sitting.md"
    )
    wide = machine.Reading(machine.RemoteDesktop(True, (), tailnet_rules=1, wide_rules=1), NOW)
    assert (row(args=(wide,)).state, row(args=(wide,)).headline) == (
        machine.WARN,
        "On, firewall open",
    )
    assert "lets more than the tailnet reach port 3389" in row(args=(wide,)).detail
    unknown = row(args=(machine.Reading(machine.Unknown("it timed out"), NOW),))
    assert (unknown.state, unknown.headline) == (machine.UNKNOWN, "Unknown")
    page = pages.render_machine(
        machine.build_view(tm.good(), tm.NOW, tm.NOW - 60), pages.Ctx("t", terminal=True)
    )
    assert "<p class=sl>Remote Desktop</p>" in page and "<b>Remote Desktop</b> · " in page


def test_a_remote_session_shows_in_the_windows_session_row() -> None:
    out = '{"cbs":false,"shell":[2],"rdp":[2],"quser":true,"wu":false,"logonui":[1]}'
    assert machine.parse_session(out) == machine.Session("remote", False, True)
    console = '{"cbs":false,"shell":[1],"rdp":[],"quser":true,"wu":false,"logonui":[]}'
    assert machine.parse_session(console) == machine.Session("signed-in", False, False)
    other = '{"cbs":false,"shell":[1],"rdp":[3],"quser":true,"wu":false,"logonui":[]}'
    assert machine.parse_session(other).state == "signed-in"  # another session is the remote one
    assert machine.parse_session(other).remote is True
    no_quser = '{"cbs":false,"shell":[1],"rdp":[],"quser":false,"wu":false,"logonui":[]}'
    assert machine.parse_session(no_quser).remote is None  # could not be read: not "none"


# ---- the page in a real browser: three sizes, light and dark ------------------------------------

SIZES = {"phone": (390, 844), "ipad": (820, 1180), "desktop": (1440, 900)}
STATES = ("off", "shut", "open", "connected", "unknown")

LOOK = """
var de=document.documentElement,m=q('main');
function vis(e){return e&&e.getClientRects().length>0;}
function st(){var bodies=[].filter.call(document.querySelectorAll('.pn__b'),vis);
return {page:de.scrollHeight>innerHeight+1,side:de.scrollWidth>innerWidth+1,
main:m.scrollHeight>m.clientHeight+1,
stuck:bodies.filter(function(b){return b.scrollHeight>b.clientHeight+1&&
getComputedStyle(b).overflowY!=='auto';}).length,
cut:[].filter.call(document.querySelectorAll('.rdp__now h3,.rdp__now>p,.rdp__act .btn,.ph .sc'),
function(e){return vis(e)&&(e.getBoundingClientRect().right>innerWidth+0.5||
e.getBoundingClientRect().left<-0.5||e.scrollWidth>e.clientWidth+1);}).length};}
R.views=[st()];
var chip=q('.ph .sc');R.chip=chip.textContent;R.chipBox=box('.ph .sc');R.h1=box('.ph h1');
R.taps=[].filter.call(document.querySelectorAll('.rdp .btn,.tabs--p button'),vis)
.map(function(e){return Math.round(e.getBoundingClientRect().height);});
R.btns=[].filter.call(document.querySelectorAll('.rdp .btn'),vis)
.map(function(e){return e.textContent;});
R.panels=[].filter.call(document.querySelectorAll('.rdp>.pn'),vis).length;
R.bg=getComputedStyle(document.body).backgroundColor;
R.card=getComputedStyle(q('.rdp>.pn')).backgroundColor;
R.ink=getComputedStyle(q('.ph h1')).color;
var now=q('.rdp__now');R.now=now?getComputedStyle(now).backgroundColor:'none';
R.nav=[].map.call(document.querySelectorAll('header.chrome nav a'),function(a){
var r=a.getBoundingClientRect();return [a.textContent,Math.round(r.top),Math.round(r.height),
r.left>=0&&r.right<=innerWidth+0.5];});
[].filter.call(document.querySelectorAll('.tabs--p [data-tab]'),vis)
.forEach(function(t){click(t);R.views.push(st());});
"""


def _dark(page: str) -> str:
    dark = page.replace("@media (prefers-color-scheme:dark){:root{", "@media all{:root{", 1)
    assert dark != page
    return dark


@needs_chrome
@pytest.mark.parametrize("theme", ["light", "dark"])
@pytest.mark.parametrize("size", list(SIZES))
@pytest.mark.parametrize("state", STATES)
def test_each_state_is_one_screen_at_every_size_in_light_and_dark(
    tmp_path: Path, state: str, size: str, theme: str
) -> None:
    page = _page(state)
    r = _in_chrome(tmp_path, _dark(page) if theme == "dark" else page, LOOK, SIZES[size])
    assert "error" not in r, r
    for v in r["views"]:
        assert not v["page"] and not v["side"] and not v["main"], (state, size, v)
        assert v["stuck"] == 0 and v["cut"] == 0, (state, size, v)
    words = {"off": "Off", "shut": "Shut", "connected": "Connected", "unknown": "Unknown"}
    assert r["chip"] == words.get(state) or r["chip"].startswith("Open until "), r["chip"]
    assert r["chipBox"]["width"] > 0 and r["chipBox"]["right"] <= SIZES[size][0]
    assert all(t >= 44 for t in r["taps"]), r["taps"]  # every control is a full touch target
    assert r["taps"] or (state == "off" and size != "phone")  # off: nothing to tap but tabs
    want = {
        "off": [],
        "shut": ["Open desktop"],
        "open": ["Open in Windows App", "Close"],
        "connected": ["Open in Windows App", "Close"],
        "unknown": ["Open desktop", "Close"],
    }[state]
    assert r["btns"] == want
    assert r["panels"] == (1 if size == "phone" else 3)  # a phone shows one tab at a time
    assert r["bg"] == ("rgb(12, 10, 8)" if theme == "dark" else "rgb(244, 239, 229)")
    assert r["card"] != r["bg"] and r["ink"] != r["bg"]
    assert [n[0] for n in r["nav"]][-1] == "Links"
    assert all(n[2] >= 44 and n[3] for n in r["nav"]), r["nav"]  # every menu link, uncut


@needs_chrome
def test_the_colours_turn_with_the_theme(tmp_path: Path) -> None:
    (tmp_path / "light").mkdir()
    (tmp_path / "dark").mkdir()
    page = _page("open")
    lit = _in_chrome(tmp_path / "light", page, LOOK, SIZES["ipad"])
    dim = _in_chrome(tmp_path / "dark", _dark(page), LOOK, SIZES["ipad"])
    for key in ("bg", "card", "ink", "now"):
        assert lit[key] != dim[key], key


ARM = """
window.__posts=[];
window.fetch=function(url,opt){window.__posts.push(String(opt.body));
return Promise.resolve({status:200,json:function(){return Promise.resolve(
{ok:true,confirm:true,step:'STEP',rid:'web-00000000000000ab',extra:{do:'open'},
label:'Tap again to open',detail:'This opens a door on your tailnet.'});}});};
"""
ARM_DRIVER = """
var b=[].filter.call(document.querySelectorAll('.rdp .btn'),function(e){
return e.textContent==='Open desktop';})[0],fm=b.closest('form');
fm.requestSubmit(b);await new Promise(function(r){setTimeout(r,50);});
R.label=b.textContent;R.armed=b.classList.contains('is-armed');
R.warn=(fm.querySelector('.act-warn')||{}).textContent;
R.sent=window.__posts.length;R.first=window.__posts[0];
fm.requestSubmit(b);await new Promise(function(r){setTimeout(r,50);});
R.second=window.__posts[1];
"""


@needs_chrome
def test_the_first_tap_arms_the_button_in_a_real_browser(tmp_path: Path) -> None:
    r = _in_chrome(tmp_path, _page("shut"), ARM_DRIVER, SIZES["ipad"], prelude=ARM)
    assert "error" not in r, r
    assert r["label"] == "Tap again to open" and r["armed"] is True
    assert r["warn"] == "This opens a door on your tailnet." and r["sent"] == 1
    assert "do=open" in r["first"] and "step=" not in r["first"]
    assert "step=STEP" in r["second"] and "rid=web-00000000000000ab" in r["second"]


HINT_DRIVER = """
var a=q('a[data-launch]'),h=q('#rdp-hint');
a.addEventListener('click',function(e){e.preventDefault();});  // the frame must not navigate
R.before=h.hidden;click(a);
await new Promise(function(r){setTimeout(r,2700);});
R.after=h.hidden;R.text=h.textContent;R.hintBox=box('#rdp-hint');
"""


@needs_chrome
def test_a_link_that_does_nothing_says_open_the_windows_app(tmp_path: Path) -> None:
    r = _in_chrome(tmp_path, _page("open"), HINT_DRIVER, SIZES["ipad"])
    assert "error" not in r, r
    assert r["before"] is True and r["after"] is False
    assert r["text"].startswith("Open the Windows App.") and r["hintBox"]["height"] > 0
