"""Advance alerts before a sign-in runs out, sent with no page open.

A background task in the desk reads the same three states the Sign-ins page shows (the
Claude sign-in's end date, GitHub's state word, this PC's Tailscale state and key expiry)
every ``CHECK_EVERY_S``, and pushes one alert through the desk's existing alert channel,
Web Push to every device that turned Alerts on:

- about 7 days, and about 1 day, before a dated sign-in (Claude, this PC's Tailscale key)
  runs out: once, when the time left first drops under the threshold. A desk that was down
  past both sends only the more urgent one and counts the other as covered;
- once when a sign-in is found expired or signed out (Claude's credentials file gone,
  GitHub "Not signed in" or "Not working", Tailscale's key expired or the PC signed out),
  until it reads valid again.

What was sent is kept in ``signin-alerts.json`` under the desk's data directory, keyed by
the sign-in **and its end date**: a renewal gives a new end date and so re-arms every
threshold, and a desk restart resends nothing. Each alert has its own notification key, so
a later one notifies on its own instead of replacing an earlier one still shown. A
signed-out episode is recorded beside the end date, not in place of it: a sign-in that
comes back with the same end date is sent no threshold a second time. The file holds only
sign-in names, end dates and threshold and state words. Each alert is recorded before it
is sent and the record is dropped again only if no device took it, so a restart mid-send
can skip an alert, never double it.

A reading that fails (no answer, not understood, a credentials file that is there but
cannot be read or holds no end date) sends nothing and changes nothing. Only a credentials
file that does not exist counts as Claude signed out. With no device subscribed nothing is
read or recorded, so the first device to turn Alerts on hears about a threshold already
crossed.

An alert carries the sign-in's name, its end date in the desk's time zone, and the Sign-ins
page's address. Nothing else from a reading, and nothing from a credential file but the end
date the page already shows (or that the file is gone), is ever put in one.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from zoneinfo import ZoneInfo

from hive.gateway import machine
from hive.gateway.files import write_private
from hive.gateway.push import Alert
from hive.gateway.signins import GitHub, States

log = logging.getLogger("hive.gateway.signinalerts")

STATE_NAME = "signin-alerts.json"
CHECK_EVERY_S = 900.0  # one round of readings every 15 minutes
FIRST_CHECK_S = 60.0  # the first round, a minute after the desk starts
DAY_S = 86400.0
WEEK, DAY, EXPIRED = "7d", "1d", "expired"  # a dated sign-in's thresholds, least urgent first
THRESHOLDS = ((DAY, DAY_S), (WEEK, 7 * DAY_S))  # most urgent first
CHANNEL = "Web Push"  # the desk's one alert channel: the Alerts button on each device
SIGNINS_PATH = "/signins"
NAMES = {"claude": "Claude", "github": "GitHub", "tailscale": "Tailscale (this PC)"}


def local_date(epoch: float, tz: str) -> str:
    """The date as the Sign-ins page shows it ("1 Jan 2027, 11:00 AM"), in ``tz``."""
    at = datetime.fromtimestamp(epoch, UTC)
    try:
        at = at.astimezone(ZoneInfo(tz))
    except Exception:  # unknown zone name or no tz database
        pass
    return f"{at.day} {at:%b %Y}, {at.hour % 12 or 12}:{at:%M} {at:%p}"


@dataclass(frozen=True)
class Seen:
    """One sign-in as one round read it: dated (``end``), down with no date (``down``),
    valid with no date (neither), or unreadable (``None`` in place of a ``Seen``)."""

    end: float | None = None
    down: str = ""  # the state word for a sign-in found signed out or expired with no date


def observe(states: States) -> dict[str, Seen | None]:
    """What each sign-in's reading means for alerts. ``None``: nothing to act on."""
    out: dict[str, Seen | None] = {}
    claude = states.claude.value
    if not isinstance(claude, machine.Unknown):
        out["claude"] = Seen(end=claude)
    elif claude.why == machine.NOT_FOUND:
        out["claude"] = Seen(down="signed-out")  # no credentials file: signed out
    else:
        out["claude"] = None  # there but unreadable or undated: a reading failure
    gh = states.github.value
    if isinstance(gh, GitHub) and gh.state in ("none", "error"):
        out["github"] = Seen(down=gh.state)
    elif isinstance(gh, GitHub) and gh.state == "success":
        out["github"] = Seen()
    else:
        out["github"] = None
    ts = states.tailscale.value
    if isinstance(ts, machine.Unknown):
        out["tailscale"] = None
    elif ts.key_expiry is not None and (ts.key_expired or ts.backend == "Running"):
        out["tailscale"] = Seen(end=ts.key_expiry)
    elif ts.key_expired:
        out["tailscale"] = Seen(down="expired")
    elif ts.backend == "NeedsLogin":
        out["tailscale"] = Seen(down="signed-out")
    elif ts.backend == "Running":
        out["tailscale"] = Seen()  # key does not expire
    else:
        out["tailscale"] = None  # stopped or starting: not a sign-in state
    return out


def due(seen: Seen, now: float) -> tuple[str, tuple[str, ...]]:
    """(the alert to send now, every threshold it covers); ("", ()) for none."""
    if seen.down:
        return f"down:{seen.down}", (f"down:{seen.down}",)
    if seen.end is None:
        return "", ()
    left = seen.end - now
    if left <= 0:
        return EXPIRED, (WEEK, DAY, EXPIRED)
    for i, (word, span) in enumerate(THRESHOLDS):
        if left < span:
            return word, tuple(w for w, _ in THRESHOLDS[i:])
    return "", ()


def message(key: str, word: str, seen: Seen, tz: str, origin: str) -> Alert:
    """The alert: the sign-in's name, its end date and the Sign-ins page. Nothing else."""
    name, link = NAMES[key], f"{origin}{SIGNINS_PATH}"
    if word.startswith("down:"):
        state = {
            "down:none": "is not signed in",
            "down:error": "is not working",
            "down:expired": "has run out",
            "down:signed-out": "is signed out",
        }[word]
        title, body = f"{name} sign-in {state}", f"The {name} sign-in on the PC {state}."
    else:
        end = local_date(seen.end or 0.0, tz)
        if word == EXPIRED:
            title, body = f"{name} sign-in has run out", f"The {name} sign-in ran out on {end}."
        else:
            span = "7 days" if word == WEEK else "1 day"
            title = f"{name} sign-in runs out in under {span}"
            body = f"The {name} sign-in runs out on {end}."
    return Alert(
        f"signin-{key}-{word.replace(':', '-')}", title, f"{body} Sign-ins: {link}", SIGNINS_PATH
    )


class SignInAlerts:
    """The loop: read, compare with what was already sent, record, push."""

    def __init__(
        self,
        read: Callable[[], Awaitable[States]],
        notify: Callable[[Alert], Awaitable[int]],
        channels: Callable[[], int],
        data_dir: Path,
        tz: str,
        origin: str,
        clock: Callable[[], float] = time.time,
    ) -> None:
        self._read = read
        self._notify = notify
        self._channels = channels  # how many devices would receive an alert
        self._path = data_dir / STATE_NAME
        self._tz = tz
        self._origin = origin.rstrip("/")
        self._clock = clock
        self._task: asyncio.Task[None] | None = None

    # ---- the record of what was sent ----------------------------------------------------

    def _load(self) -> dict[str, dict]:
        try:
            raw = json.loads(self._path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return {}
        except (OSError, ValueError):
            log.warning("sign-in alert record unreadable; starting it again")
            return {}
        out: dict[str, dict] = {}
        for key, entry in (raw.get("signins", {}) if isinstance(raw, dict) else {}).items():
            if key in NAMES and isinstance(entry, dict):
                end = entry.get("end")
                sent = entry.get("sent")
                down = entry.get("down")
                out[key] = {
                    "end": float(end) if isinstance(end, int | float) else None,
                    "sent": [str(w) for w in sent] if isinstance(sent, list) else [],
                    "down": [str(w) for w in down] if isinstance(down, list) else [],
                }
        return out

    def _save(self, record: dict[str, dict]) -> None:
        write_private(self._path, json.dumps({"v": 1, "signins": record}, sort_keys=True))

    # ---- one round ----------------------------------------------------------------------

    async def check_once(self) -> list[Alert]:
        """Read every sign-in once and send what is due. Returns the alerts that went out."""
        if await asyncio.to_thread(self._channels) == 0:
            return []  # nothing could hear it: read nothing, record nothing
        states = await self._read()
        now = self._clock()
        record = await asyncio.to_thread(self._load)
        sent: list[Alert] = []
        for key, seen in observe(states).items():
            if seen is None:
                continue  # a reading failure never alerts and never re-arms
            entry = record.setdefault(key, {"end": None, "sent": [], "down": []})
            if seen.down:
                field = "down"  # the end date and its thresholds stay as they were
            else:
                field = "sent"
                entry["down"] = []  # reads valid: the next sign-out is a new episode
                if entry["end"] != seen.end:
                    entry["end"], entry["sent"] = seen.end, []  # a new end date: re-arm
            word, covers = due(seen, now)
            if not word or word in entry[field]:
                continue
            before = list(entry[field])
            entry[field] = sorted(set(before) | set(covers))
            await asyncio.to_thread(self._save, record)  # recorded first: never sent twice
            alert = message(key, word, seen, self._tz, self._origin)
            try:
                took = await self._notify(alert)
            except Exception:
                log.exception("sign-in alert push failed")
                took = 0
            if took:
                sent.append(alert)
            else:
                entry[field] = before  # no device took it: try again next round
                await asyncio.to_thread(self._save, record)
        await asyncio.to_thread(self._save, record)
        return sent

    # ---- the background task ------------------------------------------------------------

    def start(self, first_s: float = FIRST_CHECK_S, every_s: float = CHECK_EVERY_S) -> None:
        if self._task is None:
            self._task = asyncio.get_running_loop().create_task(self._run(first_s, every_s))

    async def stop(self) -> None:
        if self._task is not None:
            self._task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._task
            self._task = None

    async def _run(self, first_s: float, every_s: float) -> None:
        await asyncio.sleep(first_s)
        while True:
            try:
                await self.check_once()
            except asyncio.CancelledError:
                raise
            except Exception:  # a failed round must never stop the next one
                log.exception("sign-in alert round failed")
            await asyncio.sleep(every_s)
