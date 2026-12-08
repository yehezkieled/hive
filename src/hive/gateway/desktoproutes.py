"""The Desktop tab over HTTP: the page, its set-up websocket, the agent's link, and what
``POST /act/desktop`` does (``docs/desktop/protocol.md`` section 5).

The status, the passes and the link belong to ``desktop.py``; the page's HTML and script to
``pages/desktop.py``. With ``HIVE_GATEWAY_DESKTOP`` off (the default) the page says so and
everything else here refuses.
"""

from __future__ import annotations

import asyncio
import re
import time
from urllib.parse import urlsplit

from fastapi import FastAPI
from starlette.responses import HTMLResponse, JSONResponse, Response
from starlette.websockets import WebSocket

from hive.gateway import actions, machine, pages, rdp
from hive.gateway.actions import Tokens
from hive.gateway.auth import is_owner_websocket
from hive.gateway.desktop import APPS, WORDS, DesktopService, is_agent_link
from hive.gateway.responses import refused
from hive.gateway.routes import Services

DESKTOP_PATH = "/machine/desktop"
OPS = ("open", "off", "enrol")
_STATUS = {
    "not-installed": 409,
    "stopped": 409,
    "off": 409,
    "enrol": 409,
    "not-enrol": 409,
    "unknown": 503,
    "no-identity": 503,
}


def desktop_csp(origin: str) -> str:
    """The Desktop page's policy: its own pinned scripts, the set-up websocket back to this
    desk only, and never inside a frame (threat-model.md S23). The picture and the sealed
    messages travel over WebRTC, straight to the PC; ``connect-src`` does not govern that."""
    host = urlsplit(origin).netloc
    socket = f" wss://{host}" if re.fullmatch(r"[A-Za-z0-9.-]+(:[0-9]{1,5})?", host) else ""
    return (
        "default-src 'none'; style-src 'unsafe-inline'; "
        f"script-src '{pages.SCRIPT_CSP_HASH}' '{pages.DESKTOP_SCRIPT_CSP_HASH}'; "
        f"connect-src 'self'{socket}; "
        "manifest-src 'self'; img-src 'self'; media-src 'self'; worker-src 'self'; "
        "font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
    )


def add_desktop_routes(app: FastAPI, s: Services, desk: DesktopService | None) -> None:
    @app.get(DESKTOP_PATH, response_class=HTMLResponse)
    async def desktop_page() -> HTMLResponse:
        """The six tiles and, once one is opened, the PC's screen. Nothing from the PC is in
        this page: the picture only ever arrives over WebRTC, after the agent's own checks."""
        snap = await s.provider.get()
        ctx = await s.ctx_for(snap, DESKTOP_PATH)
        # the backup's card, from the Machine page's and the door's last readings (never waits)
        now = time.time()
        readings = s.monitor.peek()
        until = s.door.until if s.door is not None else None
        row = machine.remote_desktop_row(
            readings.remote_desktop if readings is not None else None,
            door_until=until if until is not None and until > now else None,
        )
        door = s.door.peek() if s.door is not None else None
        backup = pages.rdp_card(row, rdp.build_view(door, None, now, s.settings), ctx)
        if desk is None:
            return HTMLResponse(pages.render_desktop(ctx, None, backup))
        st = await desk.status()
        identity = await asyncio.to_thread(desk.identity)
        view = pages.DesktopView(
            state=st.word,
            identity=identity or "",
            dev=s.settings.desktop_dev,
            since=st.since,
            ends=st.ends,
            fault=st.fault,
        )
        return HTMLResponse(pages.render_desktop(ctx, view, backup))

    @app.websocket("/machine/desktop/ws")
    async def desktop_socket(ws: WebSocket) -> None:
        # The HTTP middleware never sees a websocket: the owner check happens here, before
        # the upgrade is accepted. Refused, the browser gets a bare 403.
        if desk is None or not is_owner_websocket(ws, s.settings):
            await ws.close(code=1008)
            return
        await ws.accept()
        await desk.page_session(ws, s.settings.owner_login)

    @app.websocket("/machine/desktop/agent")
    async def desktop_agent(ws: WebSocket) -> None:
        if desk is None or not is_agent_link(ws, s.settings):
            await ws.close(code=1008)
            return
        await desk.agent_session(ws)


TILE_WORDS = {
    "1": "unlock",
    "2": "admin-powershell",
    "3": "wsl-terminal",
    "4": "firstmate-window",
    "5": "app",
    "6": "whole-screen",
}
DETAIL = {
    "open": (
        "Opens the PC’s real screen here, with full control. Your passkey is asked for next; "
        "the PC locks when the desktop closes."
    ),
    "off": (
        "Turns the desktop off at the PC until it is turned on there again. Your passkey is "
        "asked for next."
    ),
    "enrol": (
        "Sets this device up for the desktop. The PC shows a fingerprint: check it matches "
        "the one here, then type the code shown in the console at the PC."
    ),
}
LABEL = {
    "open": "Tap again to open",
    "off": "Tap again to turn off",
    "enrol": "Tap again to set up",
}


def _fields(form: dict[str, str]) -> tuple[str, str, str] | None:
    """``op``, ``tile`` and ``arg`` as section 5.1 allows them, or None."""
    op, tile, arg = form.get("op", ""), form.get("tile", ""), form.get("arg", "")
    if op not in OPS:
        return None
    if op != "open":
        return (op, "0", "0") if tile == "" and arg == "" else None
    if tile not in TILE_WORDS:
        return None
    if tile == "5":
        return (op, tile, arg) if re.fullmatch(r"[0-9]{1,2}", arg) and int(arg) < APPS else None
    return (op, tile, "0") if arg == "" else None


async def desktop_act(
    form: dict[str, str],
    desk: DesktopService | None,
    tokens: Tokens,
    who: str,
    wants_json: bool,
) -> Response:
    """Two taps (section 5.1): the first reads the agent's status and arms the step-up; the
    second counts the open, sends the arm code behind the answer and hands the page its
    pass. Answers within the desk's second: nothing here waits on the PC for long."""
    fields = _fields(form)
    op = fields[0] if fields else "-"

    def refuse(word: str, status: int, message: str = "") -> Response:
        if desk is not None:
            desk.audit("refused", who, op=op, reason=word)
        else:
            actions.audit("desktop", op, "refused", reason=word)
        return refused("Desktop", message or WORDS[word], DESKTOP_PATH, status, wants_json)

    if desk is None:
        return refuse("switched-off", 404)
    if not wants_json:
        return refuse("no-script", 400)
    if fields is None:
        return refuse("bad-request", 400)
    op, tile, arg = fields
    step, rid = form.get("step", ""), form.get("rid", "")
    subject = f"{op}:{tile}:{arg}:{rid}"
    if (
        step
        and actions.REQUEST_ID_RE.fullmatch(rid)
        and tokens.check_step_up(step, "desktop", subject)
        and desk.spend_step(step)
    ):
        try:
            wait = await asyncio.to_thread(desk.claim_open)
        except OSError:
            return refuse("unrecorded", 503)
        if wait > 0:
            minutes = max(1, int((wait + 59) // 60))
            return refuse("rate-limited", 429, f"Too many attempts. Try again in {minutes} min.")
        st = await desk.status()
        word = await asyncio.to_thread(desk.refusal, st, op)
        if word is not None:
            return refuse(word, _STATUS[word])
        grant = desk.grant(who, op)
        desk.audit("grant", who, op=op, tile=TILE_WORDS.get(tile, "-"), state=st.word)
        if op != "enrol":
            desk.arm_later(st)
        return JSONResponse({"ok": True, "pass": grant.token})
    st = await desk.status()
    word = await asyncio.to_thread(desk.refusal, st, op)
    if word is not None:
        return refuse(word, _STATUS[word])
    rid = actions.new_request_id()
    desk.audit("confirm", who, op=op, tile=TILE_WORDS.get(tile, "-"))
    return JSONResponse(
        {
            "ok": True,
            "confirm": True,
            "rid": rid,
            "step": tokens.step_up("desktop", f"{op}:{tile}:{arg}:{rid}"),
            "label": LABEL[op],
            "detail": DETAIL[op],
        }
    )
