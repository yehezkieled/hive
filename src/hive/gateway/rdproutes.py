"""The Remote Desktop door over HTTP: its page under the Desktop tab and what
``POST /act/rdp`` does.

The door itself (the fixed Tailscale commands, the 30 minute limit, the open limit and the
audit log) belongs to ``rdp.py``; the page's HTML to ``pages/rdp.py``. This module is the part
between them. While the door is switched off (``HIVE_GATEWAY_RDP``, the default) there is no
door service: the page says so and every action is refused.
"""

from __future__ import annotations

import time

from fastapi import FastAPI
from starlette.responses import HTMLResponse, Response

from hive.gateway import actions, pages, rdp
from hive.gateway.actions import ActionError, Outcome, RunOnce, Tokens
from hive.gateway.responses import Confirm, confirm_response, outcome_response, refused
from hive.gateway.routes import Services
from hive.gateway.settings import GatewaySettings

PAGE = pages.RDP_PATH
# What the armed button says before the second tap opens the door.
OPEN_DETAIL = (
    "This opens a door from your tailnet to this PC's Remote Desktop. "
    "It shuts by itself after 30 minutes."
)
OPEN_PENDING = "Opening the door. This page shows it when it is open."
CLOSE_PENDING = "Shutting the door. This page shows it when it is shut."


def add_rdp_routes(app: FastAPI, s: Services, door: rdp.DoorService | None) -> None:
    @app.get(PAGE, response_class=HTMLResponse)
    async def rdp_page() -> HTMLResponse:
        """The door's state and the checks around it. Renders what is in memory at once; an
        old reading starts a new one behind this response. Only a door that was never read
        is waited for, and no longer than any action waits."""
        snap = await s.provider.get()
        ctx = await s.ctx_for(snap, PAGE)
        # switched off: nothing is read for this page, not even the Machine page's readings
        seen = await door.settled(actions.ACT_WAIT_S) if door is not None else None
        readings = s.monitor.peek() if door is not None else None
        view = rdp.build_view(seen, readings, time.time(), s.settings)
        return HTMLResponse(pages.render_rdp(view, ctx))


async def _rdp(
    form: dict[str, str],
    door: rdp.DoorService | None,
    settings: GatewaySettings,
    tokens: Tokens,
    runs: RunOnce,
    wants_json: bool,
) -> Response:
    """Open (two taps: the first arms, the second opens) or Close (one tap) the door.

    The confirm is bound to one request id, and one request id runs once: a repeat of the
    confirmed request gets the first run's answer, never a second open. Neither tap waits for
    Tailscale beyond the action deadline: a slow command answers "pending" and carries on.
    """
    who = settings.owner_login

    def refuse(message: str, status: int) -> Response:
        return refused("Remote Desktop door", message, PAGE, status, wants_json)

    if door is None:
        rdp.audit(settings.data_dir, who, "refused", "off")
        return refuse("The Remote Desktop door is switched off on this desk.", 404)
    do = form.get("do", "open")
    if do not in ("open", "close"):
        return refuse("Choose open or close.", 400)

    async def shut() -> Outcome:
        await door.close(who)
        return Outcome("rdp", "close", "The door is shut.")

    async def opened() -> Outcome:
        await door.open(who)
        return Outcome("rdp", "open", "The door is open for 30 minutes.")

    rid = form.get("rid", "")
    try:
        if do == "close":  # the safe direction: no second tap
            if not actions.REQUEST_ID_RE.fullmatch(rid):
                rid = actions.new_request_id()
            # its own key: a close never answers with an earlier open's result
            result = await runs.run(
                f"{rid}:close",
                shut,
                actions.ACT_WAIT_S,
                ("rdp", "close"),
                summary=CLOSE_PENDING,
            )
            return outcome_response(result, PAGE, wants_json)
        if not actions.REQUEST_ID_RE.fullmatch(rid) or not tokens.check_step_up(
            form.get("step", ""), "rdp", f"open:{rid}"
        ):
            rid = actions.new_request_id()
            step = tokens.step_up("rdp", f"open:{rid}")
            confirm = Confirm(
                "Open desktop",
                OPEN_DETAIL,
                "rdp",
                {"rid": rid, "step": step, "do": "open"},
                "Tap again to open",
                warn=True,
            )
            return confirm_response(confirm, PAGE, tokens, wants_json)
        result = await runs.run(
            rid, opened, actions.ACT_WAIT_S, ("rdp", "open"), summary=OPEN_PENDING
        )
        return outcome_response(result, PAGE, wants_json)
    except ActionError as exc:
        return refuse(str(exc), exc.status)
