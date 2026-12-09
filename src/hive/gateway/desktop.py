"""The Desktop tab's desk side: the set-up path of ``docs/desktop/protocol.md`` section 5.

The desk serves the page, is the outer two taps, and carries one offer and one answer
between the page and the agent's net helper. It decides nothing about who may connect: the
agent checks the device and the passkey itself (``docs/desktop/threat-model.md`` section 3).
It never reads or changes an offer or an answer, and it holds no key that opens anything on
the PC: the pairing key only tells it "this link is the agent".

What it reads from the agent: ``public/status.json`` and ``public/identity.pub`` in the
agent's data folder (section 5.5), and ``sc.exe query HiveDesktop``. What it sends: the arm
code (``sc.exe control HiveDesktop 200``, run without a shell) and the page's offer, over
the link the agent opens to it while armed.

Rules this module keeps:

- Every answer to ``POST /act/desktop`` is ready within the desk's one second: the arm runs
  behind the answer, and the page waits for the agent on the websocket.
- A pass lets one page websocket at a time use the set-up path, until the agent leaves
  ``armed``, ``enrol`` and ``live``, and for 12 hours at most. A desk restart forgets every
  pass.
- Nothing the page or the agent sends is ever logged: the audit lines hold fixed words,
  numbers and random ids only.
"""

from __future__ import annotations

import asyncio
import contextlib
import hashlib
import hmac
import json
import os
import re
import secrets
import signal
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from pathlib import Path

from starlette.requests import HTTPConnection
from starlette.websockets import WebSocket, WebSocketDisconnect

from hive.gateway import actions
from hive.gateway.auth import LOGIN_HEADER
from hive.gateway.files import append_private, claim_slot, write_private
from hive.gateway.push import Alert
from hive.gateway.settings import GatewaySettings

SERVICE = "HiveDesktop"
ARM_CODE = "200"
STATES = ("off", "idle", "armed", "enrol", "live", "ending", "fault")
FAULT_WORDS = ("tailscale", "no-device", "port", "helper", "screen", "encoder", "settings")
# Each fault word (protocol.md 12.3) in plain words, for the Desktop tab and the Machine page.
FAULT_TEXT = {
    "tailscale": "Tailscale is not running or not connected on the PC.",
    "no-device": "No set-up device is known to Tailscale.",
    "port": "The PC could not open its network port.",
    "helper": "A helper on the PC would not start or kept stopping.",
    "screen": "No session owns the PC’s screen, or capture failed.",
    "encoder": "The PC could not start its video encoder.",
    "settings": "The PC could not read its settings or its device list.",
}
POLL_STATES = frozenset({"armed", "enrol", "live", "ending"})  # re-read every 5 s
UP_STATES = frozenset({"armed", "enrol", "live"})  # a pass lives while the agent is in one
OPEN_STATES = frozenset({"idle", "fault", "armed", "live", "ending"})  # open and off may start
ARM_STATES = frozenset({"idle", "fault"})  # the second tap sends the arm code

STATUS_MAX = 1024
STATUS_EVERY_S = 5.0
SC_TTL_S = 10.0  # an ``sc query`` this fresh is used as it is
SC_WAIT_S = 0.6  # how long a tap waits for a fresh one (inside the desk's 1 s)
SC_TIMEOUT_S = 10.0
ENDING_WAIT_S = 5.0
PASS_MAX_S = 12 * 3600.0
PASS_UNUSED_S = 180.0  # a pass whose agent never came up (the arm window is 120 s)
ATTACH_WAIT_S = 5.0
LINK_WAIT_S = 8.0
ANSWER_WAIT_S = 8.0
OFFER_WAIT_S = 60.0
CLOSE_AFTER_S = 30.0
HELLO_WAIT_S = 5.0
MAX_MESSAGE = 32 * 1024
MAX_SDP = 16 * 1024
OPEN_LIMIT = 6
OPEN_WINDOW_S = 900.0
APPS = 16  # places in the agent's app list (tile 5's arg is 0 to 15)

LABEL_LINK = b"hive-desktop/1 link\x00"
LABEL_LINK_ACK = b"hive-desktop/1 link-ack\x00"
_HEX64 = re.compile(r"^[0-9a-f]{64}$")
_HEX64_ANY = re.compile(r"[0-9a-fA-F]{64}")
_ID16 = re.compile(r"^[0-9a-f]{16}$")
_IDENTITY = re.compile(r"^04[0-9a-fA-F]{128}\r?\n$")
_VERSION = re.compile(r"^[0-9A-Za-z.+-]{1,32}$")
_SC_STATE = re.compile(r"STATE\s*:\s*(\d+)")

# Close codes the page reads. 4401: confirm again. 4409: the pass is in use elsewhere.
CLOSE_STEP_UP, CLOSE_IN_USE, CLOSE_END = 4401, 4409, 4000

# The fixed sentences the desk answers with, by word. Nothing the page or the agent sent is
# ever part of one.
WORDS = {
    "switched-off": "The Desktop is switched off on this desk.",
    "no-script": "The desktop needs the page script. Open it from the Desktop tab.",
    "bad-request": "That is not something the Desktop tab can open.",
    "not-installed": "The PC’s desktop agent is not installed.",
    "stopped": "The PC’s desktop agent is not running.",
    "unknown": "The desk could not read the PC’s desktop agent, so nothing was opened.",
    "off": (
        "The desktop is turned off at the PC. Only the PC can turn it on again: "
        "hive-desktop.exe on, in an administrator console."
    ),
    "enrol": "The PC is setting up a device. Finish that first, or wait until it ends.",
    "not-enrol": (
        "Setting up a device starts at the PC: run hive-desktop.exe enrol in an "
        "administrator console, then tap Set up this device."
    ),
    "no-identity": (
        "The desk cannot read the PC agent’s identity key, so the page could not check "
        "that it is your PC. Nothing was opened."
    ),
    "unrecorded": "The desk could not record the attempt, so nothing was opened.",
    "attach": "The page did not present its confirmation. Tap the tile again.",
    "step-up": "Confirm again: tap the tile, then tap again.",
    "expired": "The confirmation ran out. Tap the tile again.",
    "in-use": "This confirmation is in use in another tab. Tap the tile again here.",
    "rate-limited": "Too many attempts. Wait a few minutes, then try again.",
    "agent-timeout": "The PC’s desktop agent did not answer in time. Nothing was opened.",
    "busy": "The PC is signing off another device. Try again in a moment.",
    "offer": "The PC’s agent could not use this browser’s offer.",
    "agent-off": "The desktop is turned off at the PC.",
    "link-lost": "The desk lost its link to the PC’s agent. Nothing was opened.",
    "protocol": "The page sent something the desk does not accept.",
    "shutdown": "The desk restarted. Tap the tile again.",
}
_REFUSALS = {"busy": "busy", "offer": "offer", "off": "agent-off"}


@dataclass(frozen=True)
class Status:
    """What the desk knows about the agent. ``service`` is from ``sc.exe query`` (running,
    stopped, missing or unknown); the rest from ``status.json``, believed only while the
    service is running. ``state`` is one of ``STATES`` or ``unknown``."""

    service: str
    state: str = "unknown"
    since: int = 0
    ends: int = 0
    fault: str = ""
    version: str = ""

    @property
    def word(self) -> str:
        """The Health word: not-installed, stopped, unknown, or the agent's state."""
        if self.service == "missing":
            return "not-installed"
        if self.service == "stopped":
            return "stopped"
        return self.state if self.service == "running" else "unknown"


def parse_status(raw: bytes) -> Status | None:
    """``status.json`` (section 5.5), or None for anything that is not exactly it: a missing
    key, an unknown key or an unknown value is unknown, never fine."""
    if len(raw) > STATUS_MAX:
        return None
    try:
        data = json.loads(raw.decode("utf-8"), object_pairs_hook=_no_duplicates)
    except (UnicodeDecodeError, ValueError):
        return None
    if not isinstance(data, dict):
        return None
    required = {"v", "state", "since", "fault", "version"}
    state = data.get("state")
    keys = required | ({"ends"} if state in ("live", "ending") else set())
    if set(data) != keys or data["v"] != 1 or type(data["v"]) is not int:
        return None
    if state not in STATES or not _uint(data["since"]):
        return None
    if data["fault"] not in ("", *FAULT_WORDS) or not isinstance(data["version"], str):
        return None
    if not _VERSION.fullmatch(data["version"]):
        return None
    ends = data.get("ends", 0)
    if not _uint(ends):
        return None
    return Status("running", state, data["since"], ends, data["fault"], data["version"])


def parse_sc_query(output: str) -> str:
    """The service's state from ``sc.exe query``: running, stopped, missing or unknown.

    ``1060`` is Windows' "the specified service does not exist as an installed service"."""
    if re.search(r"\b1060\b", output):
        return "missing"
    m = _SC_STATE.search(output)
    if m is None:
        return "unknown"
    return {"4": "running", "1": "stopped"}.get(m[1], "unknown")


def parse_identity(text: str) -> str | None:
    """``identity.pub``: 130 hex characters (an uncompressed P-256 point) and a line end."""
    return text[:130].lower() if _IDENTITY.fullmatch(text) else None


def parse_pairing_key(raw: bytes) -> bytes | None:
    """The pairing key file (section 5.3, 10.3): 64 hex digits, surrounding white space
    allowed, read the same way the agent reads it. The key is the 32 bytes they spell."""
    try:
        text = raw.decode("ascii").strip()
    except UnicodeDecodeError:
        return None
    return bytes.fromhex(text) if _HEX64_ANY.fullmatch(text) else None


def link_proof(key: bytes, desk_nonce: bytes, agent_nonce: bytes) -> bytes:
    return hmac.new(key, LABEL_LINK + desk_nonce + agent_nonce, hashlib.sha256).digest()


def link_ack(key: bytes, desk_nonce: bytes, agent_nonce: bytes) -> bytes:
    return hmac.new(key, LABEL_LINK_ACK + agent_nonce + desk_nonce, hashlib.sha256).digest()


def is_agent_link(conn: HTTPConnection, settings: GatewaySettings) -> bool:
    """The agent's link (section 5.3): a trusted loopback peer, no ``Origin`` (a browser always
    sends one), no owner login header (``tailscale serve`` adds one for a tailnet user's
    device), and the desk's own loopback ``Host``. These shut out browsers and signed-in
    tailnet users; the proof is what shuts out everything without the pairing key."""
    peer = conn.client.host if conn.client else ""
    if peer not in settings.trusted_peers:
        return False
    if "origin" in conn.headers or LOGIN_HEADER in conn.headers:
        return False
    host = conn.headers.get("host", "")
    return host in (f"127.0.0.1:{settings.port}", f"localhost:{settings.port}")


class EndError(Exception):
    """The set-up path ends with a fixed word."""

    def __init__(self, word: str, code: int = CLOSE_END) -> None:
        super().__init__(word)
        self.word = word
        self.code = code


@dataclass
class Pass:
    token: str
    who: str
    op: str
    created: float
    ends: float
    seen_up: bool = False
    conn: str | None = None


@dataclass
class _Link:
    ws: WebSocket
    id: str
    pending: dict[str, asyncio.Future[tuple[str, str]]] = field(default_factory=dict)
    lock: asyncio.Lock = field(default_factory=asyncio.Lock)

    async def send(self, msg: dict) -> None:
        async with self.lock:
            await self.ws.send_text(json.dumps(msg, separators=(",", ":")))


def _no_duplicates(pairs: list[tuple[str, object]]) -> dict:
    out: dict = {}
    for k, v in pairs:
        if k in out:
            raise ValueError("duplicate key")
        out[k] = v
    return out


def _uint(value: object) -> bool:
    return type(value) is int and 0 <= value < 2**53


def _message(raw: object, keys: set[str]) -> dict | None:
    """One JSON object of at most 32 KiB holding exactly ``keys``, or None."""
    if not isinstance(raw, str) or len(raw.encode("utf-8")) > MAX_MESSAGE:
        return None
    try:
        data = json.loads(raw, object_pairs_hook=_no_duplicates)
    except ValueError:
        return None
    return data if isinstance(data, dict) and set(data) == keys else None


Runner = Callable[[list[str], float], Awaitable[tuple[int, str]]]


async def run_command(argv: list[str], timeout: float) -> tuple[int, str]:
    """Run ``argv`` with no shell; its exit code and output, or (-1, "") when it cannot start
    or hangs."""
    try:
        proc = await asyncio.create_subprocess_exec(
            *argv,
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
            start_new_session=True,
        )
    except OSError:
        return -1, ""
    try:
        out, _ = await asyncio.wait_for(proc.communicate(), timeout)
    except (TimeoutError, asyncio.CancelledError) as exc:
        # Hung, or the desk is stopping: end the command and anything it started, then read
        # its pipe to the end so nothing (not even the pipe's transport) is left behind.
        with contextlib.suppress(ProcessLookupError, PermissionError):
            os.killpg(proc.pid, signal.SIGKILL)
        with contextlib.suppress(Exception):
            await asyncio.wait_for(proc.communicate(), 2)
        if isinstance(exc, asyncio.CancelledError):
            raise
        return -1, ""
    return proc.returncode or 0, out[:8192].decode("utf-8", "replace")


class DesktopService:
    """The set-up path's state: the agent's status, the passes, the agent's link."""

    def __init__(
        self,
        settings: GatewaySettings,
        notify: Callable[[Alert], Awaitable[object]] | None = None,
        runner: Runner = run_command,
        open_limit: int = OPEN_LIMIT,
    ) -> None:
        self.settings = settings
        self._notify = notify
        self._run = runner
        self._open_limit = open_limit
        self._passes: dict[str, Pass] = {}
        self._spent: dict[str, float] = {}
        self._link: _Link | None = None
        self._link_changed = asyncio.Event()
        self._service = "unknown"
        self._service_at = 0.0
        self._sc_task: asyncio.Task[str] | None = None
        self._poller: asyncio.Task[None] | None = None
        self._tasks: set[asyncio.Task] = set()
        self._last: Status | None = None
        self._alerted = self._read_alerted()

    # ---- files ---------------------------------------------------------------------------

    @property
    def audit_path(self) -> Path:
        return self.settings.data_dir / "desktop-audit.log"

    @property
    def _opens_path(self) -> Path:
        return self.settings.data_dir / "desktop-opens"

    @property
    def _alerted_path(self) -> Path:
        return self.settings.data_dir / "desktop-alerted"

    def _read_alerted(self) -> int:
        try:
            return int(self._alerted_path.read_text().strip() or 0)
        except (OSError, ValueError):
            return 0

    def identity(self) -> str | None:
        """The agent's identity public key as 130 hex characters, or None."""
        try:
            raw = (self.settings.desktop_root / "public" / "identity.pub").read_bytes()[:256]
            return parse_identity(raw.decode("ascii"))
        except (OSError, UnicodeDecodeError):
            return None

    def _pairing_key(self) -> bytes | None:
        try:
            return parse_pairing_key(self.settings.desktop_pairing_key.read_bytes()[:256])
        except OSError:
            return None

    def audit(self, event: str, who: str = "", **fields: object) -> None:
        """One line per event, of fixed words, numbers and random ids only (section 12.2)."""
        actions.audit("desktop", str(fields.get("op", "-")), event, **fields)
        name = "".join(c for c in who if c.isprintable() and not c.isspace())[:80] or "-"
        stamp = time.strftime("%Y-%m-%dT%H:%M:%S%z")
        rest = " ".join(f"{k}={v}" for k, v in fields.items())
        line = f"{stamp} who={name} event={event} {rest}"
        with contextlib.suppress(OSError):
            append_private(self.audit_path, line.rstrip() + "\n")

    # ---- the agent's status ------------------------------------------------------------------

    async def _query_service(self) -> str:
        sc = self.settings.desktop_sc
        if sc is None:
            return "unknown"
        code, out = await self._run([str(sc), "query", SERVICE], SC_TIMEOUT_S)
        state = parse_sc_query(out) if code != -1 else "unknown"
        self._service, self._service_at = state, time.monotonic()
        return state

    async def _service_state(self, fresh: bool, wait: float) -> str:
        if not fresh and time.monotonic() - self._service_at < SC_TTL_S:
            return self._service
        if self._sc_task is None or self._sc_task.done():
            self._sc_task = asyncio.create_task(self._query_service())
        try:
            # shield: a slow query keeps going behind the answer and warms the cache
            return await asyncio.wait_for(asyncio.shield(self._sc_task), wait)
        except TimeoutError:
            fresh_enough = time.monotonic() - self._service_at < 60
            return self._service if fresh_enough else "unknown"

    async def status(self, fresh: bool = False, wait: float = SC_WAIT_S) -> Status:
        """The agent's status now: ``sc.exe query`` (cached for a few seconds) and, while the
        service runs, ``status.json``."""
        service = await self._service_state(fresh, wait)
        st = Status(service)
        if service == "running":
            st = await read_running_status(self.settings.desktop_root)
        self._observe(st)
        return st

    def peek(self) -> Status:
        """The last status read, without reading."""
        return self._last or Status("unknown")

    def _observe(self, st: Status) -> None:
        now = time.time()
        definite = st.service in ("missing", "stopped") or (
            st.service == "running" and st.state != "unknown"
        )
        if definite:
            for p in list(self._passes.values()):
                if st.state in UP_STATES and st.service == "running":
                    p.seen_up = True
                elif p.seen_up or now - p.created > PASS_UNUSED_S:
                    self._passes.pop(p.token, None)
            self._alerts(self._last, st)
            self._last = st
        if st.state in POLL_STATES and (self._poller is None or self._poller.done()):
            self._poller = asyncio.create_task(self._poll())

    async def _poll(self) -> None:
        """Every 5 s while the agent is armed, in enrolment, live or ending (section 5.5)."""
        while True:
            await asyncio.sleep(STATUS_EVERY_S)
            await self.status(fresh=True, wait=SC_TIMEOUT_S)
            if self.peek().state not in POLL_STATES:
                return

    def _alerts(self, before: Status | None, now: Status) -> None:
        """A push when the agent goes live with a ``since`` not alerted for, and when it
        leaves ``live`` (section 5.5)."""
        if self._notify is None:
            return
        if now.state == "live" and now.since and now.since != self._alerted:
            self._alerted = now.since
            with contextlib.suppress(OSError):
                write_private(self._alerted_path, str(now.since))
            self._spawn(
                self._push("Desktop opened", "Someone is on the PC’s desktop now.", "opened")
            )
        elif before is not None and before.state == "live" and now.state != "live":
            self._spawn(self._push("Desktop closed", "The PC’s desktop session ended.", "closed"))

    async def _push(self, title: str, body: str, word: str) -> None:
        assert self._notify is not None
        try:
            await self._notify(Alert(f"desktop-{word}", title, body, "/machine/desktop"))
            self.audit("alert", sent=word)
        except Exception:
            self.audit("alert", failed=word)

    def _spawn(self, coro: Awaitable[object]) -> None:
        task = asyncio.ensure_future(coro)
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)

    # ---- taps ----------------------------------------------------------------------------

    def refusal(self, st: Status, op: str) -> str | None:
        """Why ``op`` cannot start with the agent in ``st``, as a word; None when it can."""
        word = st.word
        if word in ("not-installed", "stopped", "unknown", "off"):
            return word
        if op == "enrol":
            return None if word == "enrol" else "not-enrol"
        if word == "enrol":
            return "enrol"
        if word not in OPEN_STATES:
            return "unknown"
        return None if self.identity() else "no-identity"

    def spend_step(self, step: str) -> bool:
        """Use a step token once: a confirmed open cannot be replayed for a second pass."""
        now = time.time()
        self._spent = {k: t for k, t in self._spent.items() if t > now}
        if step in self._spent:
            return False
        self._spent[step] = now + actions.STEP_UP_TTL_S + 1
        return True

    def claim_open(self) -> float:
        """Count one open, across restarts: 0 when allowed, else seconds to wait."""
        return claim_slot(self._opens_path, time.time(), self._open_limit, OPEN_WINDOW_S)

    def grant(self, who: str, op: str) -> Pass:
        now = time.time()
        self._passes = {k: p for k, p in self._passes.items() if p.ends > now}
        p = Pass(secrets.token_urlsafe(32), who, op, now, now + PASS_MAX_S)
        self._passes[p.token] = p
        return p

    def arm_later(self, st: Status) -> None:
        """Send the arm code behind the answer: at once from ``idle`` or ``fault``, or once an
        ``ending`` has finished (waiting up to 5 s for it)."""
        if st.state in ARM_STATES or st.state == "ending":
            self._spawn(self._arm())

    async def _arm(self) -> None:
        deadline = time.monotonic() + ENDING_WAIT_S
        st = await self.status(fresh=True, wait=SC_TIMEOUT_S)
        while st.state == "ending" and time.monotonic() < deadline:
            await asyncio.sleep(0.5)
            st = await self.status(fresh=True, wait=SC_TIMEOUT_S)
        if st.state not in ARM_STATES or self.settings.desktop_sc is None:
            self.audit("arm", result="skipped", state=st.word)
            return
        code, _ = await self._run(
            [str(self.settings.desktop_sc), "control", SERVICE, ARM_CODE], SC_TIMEOUT_S
        )
        self.audit("arm", result="sent" if code == 0 else "failed", code=code)
        await self.status(fresh=True, wait=SC_TIMEOUT_S)

    # ---- the page's websocket (section 5.2) --------------------------------------------------

    def _attach(self, token: object, who: str) -> Pass:
        now = time.time()
        p = self._passes.get(token) if isinstance(token, str) and len(token) < 200 else None
        if p is None or not hmac.compare_digest(p.who, who):
            raise EndError("step-up", CLOSE_STEP_UP)
        if p.ends <= now:
            raise EndError("expired", CLOSE_STEP_UP)
        if p.conn is not None:
            raise EndError("in-use", CLOSE_IN_USE)
        p.conn = secrets.token_hex(4)
        return p

    async def page_session(self, ws: WebSocket, who: str) -> None:
        """One page's set-up: its pass, ``wait``/``go``, one offer, the agent's answer."""
        grant: Pass | None = None
        try:
            try:
                raw = await asyncio.wait_for(ws.receive_text(), ATTACH_WAIT_S)
            except (TimeoutError, KeyError, RuntimeError):
                raise EndError("attach", CLOSE_STEP_UP) from None
            hello = _message(raw, {"t", "pass"})
            if hello is None or hello["t"] != "attach":
                raise EndError("attach", CLOSE_STEP_UP)
            grant = self._attach(hello["pass"], who)
            self.audit("attach", who, op=grant.op, tab=grant.conn)
            if self._link is None:
                await ws.send_text('{"t":"wait"}')
                await self.status(fresh=True, wait=SC_WAIT_S)
                await self._wait_link(LINK_WAIT_S)
            await ws.send_text('{"t":"go"}')
            try:
                raw = await asyncio.wait_for(ws.receive_text(), OFFER_WAIT_S)
            except (TimeoutError, KeyError, RuntimeError):
                raise EndError("protocol") from None
            offer = _message(raw, {"t", "sdp"})
            if offer is None or offer["t"] != "offer" or not _sdp(offer["sdp"]):
                raise EndError("protocol")
            answer = await self._relay(offer["sdp"], grant)
            await ws.send_text(json.dumps({"t": "answer", "sdp": answer}, separators=(",", ":")))
            # The page closes once it has the answer; the desk closes 30 s later at most.
            with contextlib.suppress(TimeoutError):
                extra = await asyncio.wait_for(ws.receive(), CLOSE_AFTER_S)
                if extra.get("type") != "websocket.disconnect":
                    raise EndError("protocol")
            with contextlib.suppress(Exception):
                await ws.close(code=1000)
        except EndError as exc:
            self.audit("end", who, reason=exc.word, tab=grant.conn if grant else "-")
            with contextlib.suppress(Exception):
                await ws.send_text(
                    json.dumps({"t": "end", "reason": exc.word, "text": WORDS[exc.word]})
                )
                await ws.close(code=exc.code)
        except WebSocketDisconnect:
            pass
        finally:
            if grant is not None:
                grant.conn = None

    async def _wait_link(self, timeout: float) -> None:
        deadline = time.monotonic() + timeout
        while self._link is None:
            left = deadline - time.monotonic()
            if left <= 0:
                raise EndError("agent-timeout")
            self._link_changed.clear()
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self._link_changed.wait(), left)

    async def _relay(self, sdp: str, grant: Pass) -> str:
        link = self._link
        if link is None:
            raise EndError("link-lost")
        oid = secrets.token_hex(8)
        waiter: asyncio.Future[tuple[str, str]] = asyncio.get_running_loop().create_future()
        link.pending[oid] = waiter
        try:
            await link.send({"t": "offer", "id": oid, "sdp": sdp})
            self.audit("offer", grant.who, op=grant.op, tab=grant.conn, link=link.id)
            kind, value = await asyncio.wait_for(waiter, ANSWER_WAIT_S)
        except TimeoutError:
            raise EndError("agent-timeout") from None
        except (WebSocketDisconnect, RuntimeError):
            raise EndError("link-lost") from None
        finally:
            link.pending.pop(oid, None)
        if kind == "refuse":
            raise EndError(_REFUSALS[value])
        return value

    # ---- the agent's link (section 5.3) ------------------------------------------------------

    async def agent_session(self, ws: WebSocket) -> None:
        """The net helper's link: prove, then carry offers and answers until it drops."""
        key = await asyncio.to_thread(self._pairing_key)
        if key is None:
            self.audit("link", result="no-pairing-key")
            await ws.close(code=1008)
            return
        await ws.accept()
        desk_nonce = secrets.token_bytes(32)
        try:
            await ws.send_text(json.dumps({"t": "challenge", "nonce": desk_nonce.hex()}))
            raw = await asyncio.wait_for(ws.receive_text(), HELLO_WAIT_S)
        except (TimeoutError, KeyError, RuntimeError, WebSocketDisconnect):
            self.audit("link", result="no-hello")
            with contextlib.suppress(Exception):
                await ws.close(code=1008)
            return
        hello = _message(raw, {"t", "v", "nonce", "proof"})
        agent_nonce = b""
        ok = (
            hello is not None
            and hello["t"] == "hello"
            and type(hello["v"]) is int
            and hello["v"] == 1
            and isinstance(hello["nonce"], str)
            and isinstance(hello["proof"], str)
            and bool(_HEX64.fullmatch(hello["nonce"]))
            and bool(_HEX64.fullmatch(hello["proof"]))
        )
        if ok:
            assert hello is not None
            agent_nonce = bytes.fromhex(hello["nonce"])
            ok = hmac.compare_digest(
                bytes.fromhex(hello["proof"]), link_proof(key, desk_nonce, agent_nonce)
            )
        if not ok:
            self.audit("link", result="refused")
            with contextlib.suppress(Exception):
                await ws.close(code=1008)
            return
        link = _Link(ws, secrets.token_hex(4))
        try:
            await link.send({"t": "ok", "ack": link_ack(key, desk_nonce, agent_nonce).hex()})
        except (WebSocketDisconnect, RuntimeError):
            return
        old, self._link = self._link, link
        self._link_changed.set()
        self.audit("link", result="up", link=link.id)
        if old is not None:
            self._drop(old, "replaced")
            with contextlib.suppress(Exception):
                await old.ws.close(code=1000)
        reason = "closed"
        try:
            while True:
                event = await ws.receive()
                if event["type"] == "websocket.disconnect":
                    break
                if not await self._from_agent(link, event.get("text")):
                    reason = "protocol"
                    break
        except (WebSocketDisconnect, RuntimeError):
            pass
        finally:
            if self._link is link:
                self._link = None
                self._link_changed.set()
                self._drop(link, reason)
            if reason == "protocol":
                with contextlib.suppress(Exception):
                    await ws.close(code=1008)

    def _drop(self, link: _Link, reason: str) -> None:
        for waiter in link.pending.values():
            if not waiter.done():
                waiter.set_exception(RuntimeError("link down"))
        link.pending.clear()
        self.audit("link", result="down", link=link.id, reason=reason)

    async def _from_agent(self, link: _Link, raw: object) -> bool:
        """One message on the link; False closes it (an unknown ``t``, an extra key, too big)."""
        if not isinstance(raw, str):
            return False
        try:
            msg = json.loads(raw, object_pairs_hook=_no_duplicates)
        except ValueError:
            return False
        if not isinstance(msg, dict) or len(raw.encode("utf-8")) > MAX_MESSAGE:
            return False
        t = msg.get("t")
        if t == "poke" and set(msg) == {"t"}:
            self._spawn(self.status(fresh=True, wait=SC_TIMEOUT_S))
            return True
        if t == "answer" and set(msg) == {"t", "id", "sdp"} and _sdp(msg["sdp"]):
            result = ("answer", msg["sdp"])
        elif t == "refuse" and set(msg) == {"t", "id", "reason"} and msg["reason"] in _REFUSALS:
            result = ("refuse", msg["reason"])
        else:
            return False
        oid = msg["id"]
        if not isinstance(oid, str) or not _ID16.fullmatch(oid):
            return False
        waiter = link.pending.get(oid)
        if waiter is not None and not waiter.done():
            waiter.set_result(result)
        return True  # an answer to an offer that already timed out is dropped

    # ---- lifecycle -------------------------------------------------------------------------

    def start(self) -> None:
        """At desk start: one look, so a session that outlived a desk restart is followed."""
        self._spawn(self.status(fresh=True, wait=SC_TIMEOUT_S))

    async def stop(self) -> None:
        self._passes.clear()
        tasks = [t for t in (self._poller, self._sc_task, *self._tasks) if t is not None]
        for t in tasks:
            t.cancel()
        for t in tasks:
            with contextlib.suppress(asyncio.CancelledError, Exception):
                await t
        link, self._link = self._link, None
        if link is not None:
            self._drop(link, "shutdown")
            with contextlib.suppress(Exception):
                await link.ws.close(code=1001)


def _sdp(value: object) -> bool:
    return isinstance(value, str) and 0 < len(value.encode("utf-8")) <= MAX_SDP


def _read_bounded(path: Path) -> bytes:
    with path.open("rb") as fh:
        return fh.read(STATUS_MAX + 1)


async def read_running_status(root: Path) -> Status:
    """A running agent's ``public/status.json`` under ``root``, read bounded; a plain
    running status when it cannot be read or parsed. The desk's Desktop tab and the Machine
    page both read it through here."""
    try:
        raw = await asyncio.to_thread(_read_bounded, root / "public" / "status.json")
    except OSError:
        return Status("running")
    return parse_status(raw) or Status("running")
