"""The Desktop tab's Remote Desktop door: an optional, short-lived, tailnet-only way to the
PC's own Remote Desktop, opened from the desk (``docs/rdp.md``).

The trip backup (``docs/anywhere-sitting.md``) needs none of this: Remote Desktop with one
firewall rule that lets only tailnet addresses in. The door is an extra for an owner who
keeps that rule off: then Windows' Remote Desktop listens on port 3389 with no firewall rule
letting a network in, and the door is one ``tailscale serve`` TCP forward from tailnet port
3390 to ``localhost:3389``. The desk adds it after the owner's two taps and removes it at 30
minutes, on Close, on every desk start and on a clean desk stop. A systemd user timer
(``python -m hive.gateway.rdp``, below) removes it too, so it shuts even when the desk has
died.

- **Fixed commands only.** The three argument lists below are the only ``tailscale serve``
  commands this module can run. Nothing a page sends reaches a command line, and nothing is
  ever started through a shell.
- **Off unless switched on.** ``HIVE_GATEWAY_RDP`` is off by default. The desk then builds
  no ``DoorService``, so it cannot run any of those commands. It is independent of
  ``HIVE_GATEWAY_DESKTOP``, the Desktop tab's own remote desktop.
- **One door, a few opens.** At most one door at a time, 6 opens in 15 minutes counted
  across restarts, and an open is refused unless the shut timer is running.
- **A record first.** The door's end time is written to ``rdp-door.json`` before the open
  command runs, so the timer and the next desk start shut whatever a crash left.
- **Audit.** Who, one of four fixed events (open, close, expired, refused), one fixed
  reason word and when, to ``rdp-audit.log`` (mode 0600) and the journal. Nothing else.
- **Nothing on the Windows side is changed.** Remote Desktop, its firewall rules and
  accounts are the owner's to set (``docs/anywhere-sitting.md``); Hive only reads them.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import os
import re
import sys
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from urllib.parse import quote, urlsplit

from hive.gateway import actions
from hive.gateway.actions import ActionError
from hive.gateway.files import append_private, claim_slot, write_private
from hive.gateway.machine import (
    FAILED,
    NOT_UNDERSTOOD,
    OK,
    STALE_S,
    UNKNOWN,
    WARN,
    Readings,
    Unknown,
    run,
)
from hive.gateway.settings import GatewaySettings

PORT = 3390  # the door: a tailnet-only port on this PC's Tailscale name
RDP_PORT = 3389  # Windows' own Remote Desktop, on the PC itself
# The only ``tailscale serve`` commands this module runs: open, shut and read.
OPEN_ARGS = ("serve", "--bg", f"--tcp={PORT}", f"tcp://localhost:{RDP_PORT}")
SHUT_ARGS = ("serve", f"--tcp={PORT}", "off")
STATUS_ARGS = ("serve", "status", "--json")
# The systemd user timer that shuts a door the desk left open, and how it is read.
SHUT_TIMER = "hive-rdp-shut.timer"
TIMER_ARGS = ("--user", "is-active", SHUT_TIMER)

DOOR_MAX_S = 30 * 60.0  # the door's hard limit
OPEN_LIMIT = 6  # opens (finished step-ups) allowed ...
OPEN_WINDOW_S = 900.0  # ... inside this many seconds, across desk restarts
COMMAND_TIMEOUT_S = 6.0  # open and shut; the request itself answers within a second
READ_TIMEOUT_S = 2.5
READ_TTL_S = 5.0  # how old the door reading may get before a page view reads it again
SHOWN_EVENTS = 20
AUDIT_TAIL_BYTES = 8192

DOOR_FILE = "rdp-door.json"
AUDIT_FILE = "rdp-audit.log"
OPENS_FILE = "rdp-opens"

# The audit log's whole vocabulary: four events, and one reason word each.
EVENTS = ("open", "close", "expired", "refused")
REASONS = {
    "owner": "From this page",
    "restart": "The desk started and shut it",
    "stop": "The desk stopped and shut it",
    "gone": "It was already shut outside the desk",
    "desk": "The 30 minutes ended",
    "timer": "The 30 minutes ended; the shut timer closed it",
    "off": "The Remote Desktop door is switched off on this desk",
    "limit": "Too many opens in 15 minutes",
    "already-open": "The door was already open",
    "no-timer": "The shut timer is not running",
    "no-tailscale": "Tailscale's command was not found",
    "unrecorded": "The desk could not record the attempt",
    "failed": "Tailscale did not open the door",
    "not-shut": "Tailscale did not shut the door",
}
# Who an automatic event is recorded under.
DESK, TIMER = "desk", "timer"

log = logging.getLogger("hive.gateway.rdp")


@dataclass(frozen=True)
class Door:
    """The open door, as recorded before it was opened."""

    opened: float
    ends: float
    who: str


@dataclass(frozen=True)
class Event:
    at: float
    who: str
    event: str  # one of EVENTS
    why: str  # a key of REASONS


@dataclass(frozen=True)
class DoorView:
    """What the page shows about the door. Never raises to build."""

    door: Door | None  # the door the desk opened and has not shut
    served: bool | Unknown | None  # Tailscale's own answer for the port; None: not read yet
    timer: bool | None  # the shut timer is running; None: could not be read
    events: tuple[Event, ...]  # newest first

    @property
    def until(self) -> float | None:
        return self.door.ends if self.door is not None else None


# ---- the record, the audit log and the reading: plain functions, shared with the timer -----


def _who(who: str) -> str:
    return "".join(c for c in who if c.isprintable() and not c.isspace())[:80] or "-"


def audit(data_dir: Path, who: str, event: str, why: str) -> None:
    """One line: who, what and when, in fixed words. An unknown word is never written."""
    if event not in EVENTS or why not in REASONS:
        raise ValueError("not an audit word")
    name = _who(who)
    actions.audit("rdp", name, event, why=why)
    stamp = datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
    try:
        append_private(data_dir / AUDIT_FILE, f"{stamp} who={name} event={event} why={why}\n")
    except OSError:
        pass  # an unwritable log must not break the page; the journal line still went out


_LINE_RE = re.compile(
    r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ) who=(\S{1,80}) event=([a-z]{1,12}) why=([a-z-]{1,24})"
)


def read_events(data_dir: Path, limit: int = SHOWN_EVENTS) -> tuple[Event, ...]:
    """The newest ``limit`` door events, newest first. Lines not in the log's own words are
    skipped; an unreadable log is no events."""
    try:
        with open(data_dir / AUDIT_FILE, "rb") as fh:
            size = fh.seek(0, os.SEEK_END)
            fh.seek(max(0, size - AUDIT_TAIL_BYTES))
            text = fh.read().decode("utf-8", "replace")
    except OSError:
        return ()
    events: list[Event] = []
    for line in reversed(text.splitlines()):
        m = _LINE_RE.fullmatch(line)
        if m is None or m.group(3) not in EVENTS or m.group(4) not in REASONS:
            continue
        try:
            at = datetime.strptime(m.group(1), "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=UTC)
        except ValueError:
            continue
        events.append(Event(at.timestamp(), m.group(2), m.group(3), m.group(4)))
        if len(events) >= limit:
            break
    return tuple(events)


def read_door(data_dir: Path) -> Door | None:
    """The recorded door, or None when there is none. A record that cannot be read is a
    door that ended long ago: it gets shut, never trusted."""
    try:
        text = (data_dir / DOOR_FILE).read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    except OSError:
        return Door(0.0, 0.0, "-")
    try:
        data = json.loads(text)
        opened, ends = float(data["opened"]), float(data["ends"])
        if not (0 <= opened <= ends <= opened + DOOR_MAX_S):
            raise ValueError("not a door")
        return Door(opened, ends, _who(str(data["who"])))
    except (ValueError, TypeError, KeyError):
        return Door(0.0, 0.0, "-")


def write_door(data_dir: Path, door: Door) -> None:
    write_private(
        data_dir / DOOR_FILE,
        json.dumps({"opened": door.opened, "ends": door.ends, "who": door.who}),
    )


def clear_door(data_dir: Path) -> bool:
    """Drop the record. True when this call removed it (so only one closer audits it)."""
    try:
        (data_dir / DOOR_FILE).unlink()
    except FileNotFoundError:
        return False
    except OSError:
        return False
    return True


def parse_served(out: str) -> bool | Unknown:
    """Whether ``tailscale serve status --json`` lists the door's port. No serve config at
    all prints ``{}``: nothing is served."""
    try:
        data = json.loads(out.lstrip("\ufeff").strip() or "{}")
    except ValueError:
        return Unknown(NOT_UNDERSTOOD)
    if not isinstance(data, dict):
        return Unknown(NOT_UNDERSTOOD)
    tcp = data.get("TCP")
    if tcp is None:
        return False
    if not isinstance(tcp, dict):
        return Unknown(NOT_UNDERSTOOD)
    return str(PORT) in tcp


async def read_served(tailscale: Path | None) -> bool | Unknown:
    """Tailscale's own answer: is the door's port served? Bounded, never raises."""
    if tailscale is None:
        return Unknown("Tailscale's command was not found")
    out = await run([str(tailscale), *STATUS_ARGS], READ_TIMEOUT_S)
    return out if isinstance(out, Unknown) else parse_served(out)


async def shut_door(tailscale: Path) -> bool:
    """Run the fixed shut command. True once the door is known to be shut.

    Tailscale's own reading decides when it can be had; the command's exit code only when it
    cannot (shutting a door that is already shut may exit with an error)."""
    out = await run([str(tailscale), *SHUT_ARGS], COMMAND_TIMEOUT_S)
    served = await read_served(tailscale)
    if isinstance(served, Unknown):
        return not isinstance(out, Unknown)
    return not served


async def read_timer(systemctl: Path | None) -> bool | None:
    """Whether the shut timer is running: True, False, or None when it cannot be read."""
    if systemctl is None:
        return None
    out = await run([str(systemctl), *TIMER_ARGS], READ_TIMEOUT_S)
    if isinstance(out, Unknown):
        # ``is-active`` exits non-zero for a timer that is not running
        return False if out.why == FAILED else None
    return out.strip() == "active"


# ---- the service the desk holds while the door is switched on ------------------------------


class DoorService:
    """Opens, shuts and reads the one door. Built only when ``settings.rdp`` is on."""

    def __init__(
        self,
        settings: GatewaySettings,
        on_change: Callable[[], None] | None = None,
        clock: Callable[[], float] = time.time,
        door_max_s: float = DOOR_MAX_S,
        open_limit: int = OPEN_LIMIT,
        sleep: Callable[[float], Awaitable[object]] = asyncio.sleep,
    ) -> None:
        if not settings.rdp:
            raise ValueError("The Remote Desktop door is switched off")
        self.settings = settings
        self.on_change = on_change
        self._clock = clock
        self._sleep = sleep
        self._door_max_s = min(door_max_s, DOOR_MAX_S)
        self._open_limit = open_limit
        self._lock = asyncio.Lock()
        self._door: Door | None = read_door(settings.data_dir)
        self._expiry: asyncio.Task[None] | None = None
        self._served: bool | Unknown | None = None
        self._timer: bool | None = None
        self._read_at = 0.0
        self._reading: asyncio.Task[None] | None = None
        self._gen = 0  # goes up whenever an open or a shut starts or ends

    # ---- small pieces ---------------------------------------------------------------------

    @property
    def data_dir(self) -> Path:
        return self.settings.data_dir

    @property
    def door(self) -> Door | None:
        return self._door

    @property
    def until(self) -> float | None:
        """When the open door shuts, or None while it is shut."""
        return self._door.ends if self._door is not None else None

    def _changed(self) -> None:
        if self.on_change is not None:
            with contextlib.suppress(Exception):
                self.on_change()

    def _audit(self, who: str, event: str, why: str) -> None:
        audit(self.data_dir, who, event, why)

    def _refuse(self, who: str, why: str, message: str, status: int) -> ActionError:
        self._audit(who, "refused", why)
        self._changed()
        return ActionError(message, status)

    # ---- reading --------------------------------------------------------------------------

    async def _read(self) -> None:
        gen = self._gen
        served, timer = await asyncio.gather(
            read_served(self.settings.tailscale), read_timer(self.settings.systemctl)
        )
        before = (self._served, self._timer, self._door)
        # A reading taken while an open or a shut ran, or before one, is thrown away: it
        # may say "shut" about a door that has since opened.
        if gen == self._gen and not self._lock.locked():
            self._served, self._timer, self._read_at = served, timer, self._clock()
            door = self._door
            if served is False and door is not None:
                # shut outside the desk (by hand at the PC, or by the timer): the record is
                # dropped only after the shut command ran and Tailscale confirmed it
                async with self._lock:
                    if self._door == door:
                        await self._shut(DESK, "close", "gone")
        if before != (self._served, self._timer, self._door):
            self._changed()

    def peek(self) -> DoorView:
        """The door as last read; never waits. An old reading starts a new one behind it."""
        stale = self._clock() - self._read_at > READ_TTL_S
        if stale and (self._reading is None or self._reading.done()):
            with contextlib.suppress(RuntimeError):  # no running loop: caller is not async
                self._reading = asyncio.get_running_loop().create_task(self._read())
        return self.view()

    def view(self) -> DoorView:
        return DoorView(self._door, self._served, self._timer, read_events(self.data_dir))

    async def fresh(self) -> DoorView:
        """The door after a reading that finishes after this call."""
        await self._read()
        return self.view()

    async def settled(self, wait_s: float) -> DoorView:
        """The door for a page view: what is in memory, at once. Only when the door was
        never read does it wait, at most ``wait_s``, for the first reading."""
        view = self.peek()
        if self._read_at == 0.0 and self._reading is not None:
            await asyncio.wait({self._reading}, timeout=wait_s)
            view = self.view()
        return view

    # ---- shutting -------------------------------------------------------------------------

    def _forget(self, who: str, event: str, why: str, always: bool = False) -> None:
        """The door is shut: drop the record and its expiry, and say who shut it.

        Whoever removes the record writes the line, so the desk and the shut timer never
        both report one door. ``always``: write it even when there was no record."""
        self._door = None
        task, self._expiry = self._expiry, None
        if task is not None and task is not asyncio.current_task():
            task.cancel()
        if clear_door(self.data_dir) or always:
            self._audit(who, event, why)

    async def _shut(self, who: str, event: str, why: str, always: bool = False) -> bool:
        """Run the shut command under the lock. True when the door is known to be shut."""
        tailscale = self.settings.tailscale
        if tailscale is None:
            return False
        self._gen += 1
        try:
            shut = await shut_door(tailscale)
            if shut:
                self._served, self._read_at = False, self._clock()
                self._forget(who, event, why, always)
        finally:
            self._gen += 1
        return shut

    async def start(self) -> None:
        """Shut the door on every desk start, whatever the last run left."""
        async with self._lock:
            served, self._timer = await asyncio.gather(
                read_served(self.settings.tailscale), read_timer(self.settings.systemctl)
            )
            # a door opened by hand has no record: it is shut too, and reported
            found = served is True
            shut = await self._shut(DESK, "close", "restart", always=found)
        old = self._door
        if not shut and (old is not None or found):
            # not known to be shut: a record that is due now keeps the desk and the timer
            # trying until Tailscale says it is shut
            now = self._clock()
            opened = min(old.opened, now) if old is not None else now
            due = Door(opened, max(opened, min(old.ends, now) if old is not None else now), DESK)
            with contextlib.suppress(OSError):
                write_door(self.data_dir, due)
            self._door = due
            self._arm(due)
        self._changed()

    async def stop(self) -> None:
        """A clean desk stop shuts an open door; a failed one is left to the timer."""
        for task in (self._expiry, self._reading):
            if task is not None:
                task.cancel()
        self._expiry = self._reading = None
        if self._door is None:
            return
        with contextlib.suppress(Exception):
            async with self._lock:
                await asyncio.wait_for(
                    self._shut(DESK, "close", "stop"), COMMAND_TIMEOUT_S + READ_TIMEOUT_S + 1
                )

    def _arm(self, door: Door) -> None:
        if self._expiry is not None:
            self._expiry.cancel()
        self._expiry = asyncio.get_running_loop().create_task(self._expire(door))

    async def _expire(self, door: Door) -> None:
        """Shut ``door`` when its time is up, and keep trying until it is shut."""
        while self._door == door:
            wait = door.ends - self._clock()
            if wait > 0:
                await self._sleep(min(wait, 60.0))
                continue
            async with self._lock:
                if self._door != door:
                    return
                shut = await self._shut(DESK, "expired", "desk")
            self._changed()
            if shut:
                return
            await self._sleep(15.0)

    async def close(self, who: str) -> None:
        """The owner's Close: shut the door now. Raises ``ActionError`` when it stays open."""
        if self.settings.tailscale is None:
            raise self._refuse(who, "no-tailscale", "Tailscale's command was not found.", 503)
        async with self._lock:
            shut = await self._shut(who, "close", "owner", always=True)
        self._changed()
        if not shut:
            self._audit(who, "refused", "not-shut")
            raise ActionError(
                "Tailscale did not shut the door. It shuts by itself when its time is up; "
                f"to shut it now, run `tailscale serve --tcp={PORT} off` at the PC.",
                502,
            )

    # ---- opening --------------------------------------------------------------------------

    async def open(self, who: str) -> Door:
        """A finished step-up: open the door for 30 minutes. Raises ``ActionError`` with
        plain words when it stays shut."""
        async with self._lock:  # one at a time: a second open waits, then finds the door open
            self._gen += 1
            try:
                door = await self._open(who)
            finally:
                self._gen += 1
        self._changed()
        return door

    async def _open(self, who: str) -> Door:
        s, now = self.settings, self._clock()
        if s.tailscale is None:
            raise self._refuse(who, "no-tailscale", "Tailscale's command was not found.", 503)
        if self._door is not None and self._door.ends > now:
            raise self._refuse(
                who, "already-open", "The door is already open. Close it first.", 409
            )
        if await read_timer(s.systemctl) is not True:
            self._timer = False
            raise self._refuse(
                who,
                "no-timer",
                f"The shut timer ({SHUT_TIMER}) is not running, so the door stays shut. "
                "Set it up first: docs/rdp.md.",
                503,
            )
        self._timer = True
        try:
            wait = await asyncio.to_thread(
                claim_slot, self.data_dir / OPENS_FILE, now, self._open_limit, OPEN_WINDOW_S
            )
        except OSError as exc:
            raise self._refuse(
                who,
                "unrecorded",
                "The desk could not record the attempt, so the door was not opened.",
                503,
            ) from exc
        if wait > 0:
            minutes = max(1, int((wait + 59) // 60))
            message = f"Too many attempts to open the door. Try again in {minutes} min."
            raise self._refuse(who, "limit", message, 429)
        door = Door(now, now + self._door_max_s, _who(who))
        try:
            write_door(self.data_dir, door)  # before the command: a crash cannot hide a door
        except OSError as exc:
            raise self._refuse(
                who,
                "unrecorded",
                "The desk could not record the door, so it was not opened.",
                503,
            ) from exc
        self._door = door
        self._arm(door)
        out = await run([str(s.tailscale), *OPEN_ARGS], COMMAND_TIMEOUT_S)
        served = await read_served(s.tailscale)
        opened = not isinstance(out, Unknown) if isinstance(served, Unknown) else served
        if not opened:
            # make sure nothing is left half open, then say so
            if await shut_door(s.tailscale):
                self._served, self._read_at = False, self._clock()
                self._forget(who, "refused", "failed", always=True)
                self._changed()
                raise ActionError("Tailscale did not open the door. Nothing was opened.", 502)
            # not known to be shut: the record is due now, so the desk and the timer keep
            # shutting it until Tailscale says it is shut
            due = Door(door.opened, door.opened, door.who)
            with contextlib.suppress(OSError):
                write_door(self.data_dir, due)
            self._door = due
            self._arm(due)
            raise self._refuse(
                who,
                "failed",
                "Tailscale did not open the door, and it could not be checked. "
                "The desk keeps shutting it.",
                502,
            )
        self._served, self._read_at = True, self._clock()
        self._audit(who, "open", "owner")
        return door


# ---- what the page shows ------------------------------------------------------------------

OFF, SHUT, OPEN, CONNECTED = "off", "shut", "open", "connected"
SITTING = "docs/anywhere-sitting.md"
DOC = "docs/rdp.md"
SWITCH = "HIVE_GATEWAY_RDP"
_HOST_RE = re.compile(r"[A-Za-z0-9](?:[A-Za-z0-9.-]{0,251}[A-Za-z0-9])?")
_USER_RE = re.compile(r"[A-Za-z0-9._@\\-]{1,64}")


@dataclass(frozen=True)
class Check:
    """One reading on the page: a label, a state word and what it means."""

    key: str
    label: str
    state: str  # ok, warn or unknown
    headline: str
    detail: str


@dataclass(frozen=True)
class RdpView:
    switched_on: bool
    state: str  # OFF, SHUT, OPEN, CONNECTED or UNKNOWN
    until: float | None  # when the desk's open door shuts
    by_hand: bool  # the port is served, but the desk did not open it
    due: bool  # the desk's door is past its 30 minutes and still served: being shut
    checks: tuple[Check, ...]
    events: tuple[Event, ...]
    address: str  # what to type in the Windows App: host:port; "" when the host is not known
    link: str  # the rdp:// link that opens the Windows App on this PC; "" when not known
    owner: str


def address(settings: GatewaySettings) -> str:
    """This PC's tailnet name and the door's port, from the desk's own public origin."""
    host = urlsplit(settings.origin).hostname or ""
    return f"{host}:{PORT}" if _HOST_RE.fullmatch(host) else ""


def launch_link(settings: GatewaySettings) -> str:
    """The ``rdp://`` link Microsoft's clients take: the PC's address and, when the desk
    knows it, the Windows user name. Built from settings only, never from a request."""
    where = address(settings)
    if not where:
        return ""
    user = settings.rdp_user
    name = f"&username=s:{quote(user, safe='')}" if _USER_RE.fullmatch(user) else ""
    return f"rdp://full%20address=s:{where}{name}"


def _windows_checks(readings: Readings | None, now: float) -> list[Check]:
    """Remote Desktop, its firewall rules and a remote session, from the Machine page's own
    unelevated reads."""
    labels = (
        ("remote-desktop", "Remote Desktop on the PC"),
        ("firewall", "Its firewall"),
        ("session", "Remote session"),
    )
    if readings is None or now - readings.at > STALE_S:
        why = "Reading it again now" if readings is not None else "Not checked yet"
        return [Check(key, label, UNKNOWN, "Unknown", why) for key, label in labels]
    out: list[Check] = []
    rd = readings.remote_desktop.value if readings.remote_desktop is not None else None
    if rd is None or isinstance(rd, Unknown):
        why = _sentence(rd.why) if isinstance(rd, Unknown) else "Not checked yet"
        out += [Check(key, label, UNKNOWN, "Unknown", why) for key, label in labels[:2]]
    else:
        if rd.on:
            detail = "Windows accepts Remote Desktop, with your Windows password"
            out.append(Check(*labels[0], OK, "On", detail))
        else:
            detail = f"The door leads nowhere until it is switched on at the PC: {SITTING}"
            out.append(Check(*labels[0], WARN, "Off", detail))
        if rd.open_rules is None:
            out.append(Check(*labels[1], UNKNOWN, "Unknown", "The rules could not be read"))
        elif rd.open_rules:
            n = len(rd.open_rules)
            detail = (
                f"{n} of Windows' own rules on: more than the tailnet reaches port {RDP_PORT}. "
                f"Switch them off at the PC: {SITTING}, step 4"
            )
            out.append(Check(*labels[1], WARN, "Open", detail))
        elif rd.wide_rules:
            detail = f"A rule lets more than the tailnet reach port {RDP_PORT}: {SITTING}"
            out.append(Check(*labels[1], WARN, "Open", detail))
        elif rd.tailnet_rules:
            detail = (
                f"Every tailnet device reaches port {RDP_PORT} directly, without the door, "
                f"behind your Windows password. Undo it after the trip: {SITTING}"
            )
            out.append(Check(*labels[1], OK, "Tailnet only, for the trip", detail))
        else:
            detail = (
                f"No firewall rule the desk reads lets Wi-Fi or the tailnet reach port "
                f"{RDP_PORT}; only the door does"
            )
            out.append(Check(*labels[1], OK, "Shut", detail))
    session = readings.session.value
    remote = None if isinstance(session, Unknown) else session.remote
    if remote is None:
        why = _sentence(session.why) if isinstance(session, Unknown) else "It could not be read"
        out.append(Check(*labels[2], UNKNOWN, "Unknown", why))
    elif remote:
        detail = "The PC is being used over Remote Desktop right now"
        out.append(Check(*labels[2], OK, "Connected", detail))
    else:
        out.append(Check(*labels[2], OK, "None", "Nobody is connected over Remote Desktop"))
    return out


def _sentence(why: str) -> str:
    return why[:1].upper() + why[1:]


def build_view(
    door: DoorView | None,
    readings: Readings | None,
    now: float,
    settings: GatewaySettings,
) -> RdpView:
    """The page's state from the door and the Windows reads. ``door`` None: the door is
    switched off, and then nothing is read at all: no checks, only the past door events."""
    on = door is not None
    checks = _windows_checks(readings, now) if on else []
    remote = next((c.headline == "Connected" for c in checks if c.key == "session"), False)
    until = door.until if door is not None and (door.until or 0) > now else None
    by_hand = due = False
    if door is None:
        state = OFF
    else:
        served = door.served
        # the desk's own door whose 30 minutes are up and that is still served: it is being
        # shut (the expiry retries until Tailscale shuts it), not a door opened by hand
        due = served is True and until is None and door.door is not None
        by_hand = served is True and door.door is None
        label = f"The door (tailnet port {PORT})"
        if until is not None:
            state = OPEN
            detail = "Your own devices on Tailscale reach Remote Desktop through it"
            checks.append(Check("door", label, OK, "Open", detail))
        elif due:
            state = OPEN
            detail = "Its 30 minutes are up and the desk is shutting it. Close shuts it now."
            checks.append(Check("door", label, WARN, "Shutting", detail))
        elif served is True:
            state = OPEN
            detail = "It is open, but this desk did not open it. Close it."
            checks.append(Check("door", label, WARN, "Open", detail))
        elif served is False:
            state = SHUT
            checks.append(Check("door", label, OK, "Shut", f"Nothing answers on port {PORT}"))
        else:
            state = UNKNOWN
            why = _sentence(served.why) if isinstance(served, Unknown) else "Not checked yet"
            checks.append(Check("door", label, UNKNOWN, "Unknown", why))
        if remote:
            state = CONNECTED
        if door.timer is True:
            detail = "It shuts an open door even if the desk has stopped"
            checks.append(Check("timer", "Shut timer", OK, "Running", detail))
        elif door.timer is False:
            detail = f"The door will not open until {SHUT_TIMER} runs: {DOC}"
            checks.append(Check("timer", "Shut timer", WARN, "Not running", detail))
        else:
            detail = f"It could not be read, so the door will not open: {DOC}"
            checks.append(Check("timer", "Shut timer", UNKNOWN, "Unknown", detail))
    return RdpView(
        switched_on=on,
        state=state,
        until=until,
        by_hand=by_hand,
        due=due,
        checks=tuple(checks),
        events=door.events if door is not None else read_events(settings.data_dir),
        address=address(settings),
        link=launch_link(settings),
        owner=settings.owner_login,
    )


# ---- the shut timer's command: ``python -m hive.gateway.rdp`` ------------------------------


async def shut_if_due(settings: GatewaySettings, now: float) -> int:
    """Shut a recorded door whose time is up. No record: nothing runs, not even Tailscale.

    Exit code 0: nothing to do, or shut. 1: a door is due and could not be shut (the timer
    runs this again in a minute)."""
    door = read_door(settings.data_dir)
    if door is None or door.ends > now:
        return 0
    if settings.tailscale is None:
        log.error("Remote Desktop door: due, but Tailscale's command was not found")
        return 1
    if not await shut_door(settings.tailscale):
        log.error("Remote Desktop door: due, and Tailscale did not shut it")
        return 1
    if clear_door(settings.data_dir):
        audit(settings.data_dir, TIMER, "expired", "timer")
    return 0


def main() -> int:
    handler = logging.StreamHandler()
    handler.setFormatter(logging.Formatter("%(message)s"))
    for name in ("hive.gateway.audit", "hive.gateway.rdp"):
        logger = logging.getLogger(name)
        logger.addHandler(handler)
        logger.setLevel(logging.INFO)
    return asyncio.run(shut_if_due(GatewaySettings.from_env(), time.time()))


if __name__ == "__main__":
    sys.exit(main())
