# ruff: noqa: E501  (inline HTML)
"""The Remote Desktop door's page, under the Machine page's Desktop tab: the door to the PC's
own Remote Desktop, the checks around it and the last door events. It shows no screen
itself: the PC's desktop opens in Microsoft's Windows App, from a link. The Desktop tab
itself carries a card that links here (``rdp_card``)."""

from __future__ import annotations

from html import escape as esc

from hive.gateway import machine, rdp
from hive.gateway.actions import new_request_id
from hive.gateway.pages.machine import _MCHIP, _mrow
from hive.gateway.pages.shell import Ctx, _clock_hm, _iso, _machine_tabs, _page, _sc, _tabs

RDP_REFRESH_MS = 10000  # an open door page re-reads this often; each read may start a round

_EVENT = {
    "open": ("run", "Opened"),
    "close": ("ok", "Closed"),
    "expired": ("ok", "Expired"),
    "refused": ("warn", "Refused"),
}
_WHO = {rdp.DESK: "the desk", rdp.TIMER: "the shut timer"}


def _until(epoch: float, ctx: Ctx) -> str:
    """A clock time the page script rewrites in the viewer's zone ("10:30 am")."""
    return f"<time class=reset datetime='{esc(_iso(epoch))}'>{esc(_clock_hm(epoch, ctx.tz))}</time>"


def _chip(view: rdp.RdpView, ctx: Ctx) -> str:
    """The door's state as a chip with its word: Off, Shut, Open until HH:MM, Connected or
    Unknown."""
    if view.state == rdp.OFF:
        return _sc("q", "Off")
    if view.state == rdp.SHUT:
        return _sc("ok", "Shut")
    if view.state == rdp.CONNECTED:
        return _sc("you", "Connected")
    if view.state == rdp.OPEN and view.until is not None:
        return f"<span class='sc sc--run'><i></i><span>Open until {_until(view.until, ctx)}</span></span>"
    if view.state == rdp.OPEN:
        return _sc("warn", "Open")
    return _sc("unk", "Unknown")


def _event_row(e: rdp.Event, owner: str, ctx: Ctx) -> str:
    kind, word = _EVENT[e.event]
    who = "you" if e.who == owner else _WHO.get(e.who, machine.redact(e.who, 40))
    line = " · ".join((f"by {esc(who)}", ctx.time(_iso(e.at))))
    return (
        f"<li class=runrow>{_sc(kind, word)}<b>{esc(rdp.REASONS[e.why])}</b>"
        f"<span class=d>{line}</span></li>"
    )


def _door(view: rdp.RdpView, ctx: Ctx) -> str:
    """The door panel: what state it is in, in a sentence, and the buttons that fit it."""
    if not view.switched_on:
        return (
            "<div class=banner role=status><strong>The Remote Desktop door is switched off on "
            f"this desk.</strong> The setting <code>{rdp.SWITCH}</code> is not <code>on</code>, so "
            "the desk cannot open the door and runs no Tailscale command for it. The trip backup "
            "does not need it: Remote Desktop with its tailnet-only rule "
            f"(<code>{rdp.SITTING}</code>). To use the door, see <code>{rdp.DOC}</code>.</div>"
        )
    usable = view.until is not None or view.by_hand  # a door the Windows App can go through
    is_open = usable or view.due
    where = f"<code>{esc(view.address)}</code>" if view.address else "this PC"
    if view.state == rdp.CONNECTED:
        head, lead = (
            "A remote session is connected",
            "The PC is being used over Remote Desktop. End the session in the Windows App; "
            "Close shuts the door behind it.",
        )
        if view.until is not None:
            head += f" · door open until {_until(view.until, ctx)}"
    elif view.until is not None:
        head, lead = (
            f"The door is open until {_until(view.until, ctx)}",
            "It shuts by itself then. Windows still asks for your Windows password.",
        )
    elif view.due:
        head, lead = (
            "The door's 30 minutes are up",
            "The desk is shutting it. Close shuts it now.",
        )
    elif view.by_hand:
        head, lead = (
            "The door is open, but this desk did not open it",
            "It has no time limit. Close it here, then open it from this page.",
        )
    elif view.state == rdp.SHUT:
        head, lead = (
            "The door is shut",
            "Open it to use this PC's screen from the Windows App. Windows still asks for "
            "your Windows password.",
        )
    else:
        head, lead = (
            "The door could not be read",
            "Tailscale did not answer. Close runs the shut command again.",
        )
    buttons = ""
    if usable and view.link:
        buttons += (
            f"<a class='btn btn--p' data-launch href='{esc(view.link)}'>Open in Windows App</a>"
        )
    if not is_open:
        buttons += ctx.form(
            "rdp",
            "<button class='btn btn--p' type=submit>Open desktop</button>",
            always=True,
            rid=new_request_id(),
            do="open",
        )
    if is_open or view.state in (rdp.CONNECTED, rdp.UNKNOWN):
        buttons += ctx.form(
            "rdp",
            "<button class='btn btn--s' type=submit>Close</button>",
            always=True,
            rid=new_request_id(),
            do="close",
        )
    hint = (
        "<p class='rdp__hint' id=rdp-hint role=status hidden><b>Open the Windows App.</b> The link "
        f"did nothing here. Open the app yourself and tap the PC named {where}.</p>"
        if usable
        else ""
    )
    return (
        f"<div class='rdp__now rdp__now--{esc(view.state)}'><h3>{head}</h3><p>{esc(lead)}</p>"
        f"<div class=rdp__act>{buttons}</div>{hint}</div>"
        "<ul class=rdp__how>"
        f"<li><b>In the Windows App</b><span>Through the door the PC is {where}, an entry of its "
        "own beside the trip backup’s (which has no port). Sign in with your Windows password, "
        "not the PIN.</span></li>"
        "<li><b>30 minutes</b><span>The door shuts by itself, on Close, and whenever the desk "
        "starts. A timer shuts it even if the desk has stopped.</span></li>"
        "<li><b>Tailnet only</b><span>Only your own devices on Tailscale reach the door. "
        "Nothing is opened to Wi-Fi or the internet.</span></li>"
        "<li><b>To end a session</b><span>Close it in the Windows App. Do not use Start &gt; "
        "Sign out: that stops the desk.</span></li></ul>"
    )


RDP_PATH = "/machine/desktop/rdp"


def _backup_chip(row: machine.Row | None) -> str:
    """Windows' own Remote Desktop in the Machine page's words, or Unknown with no reading."""
    if row is None or row.state == machine.UNKNOWN:
        return _sc("unk", "Unknown")
    return _sc(_MCHIP[row.state], row.headline)


def _extra_door(view: rdp.RdpView, ctx: Ctx) -> str:
    """The optional door's state, labelled as the extra door: off, shut, open or unknown."""
    if view.state == rdp.OPEN and view.until is not None:
        word = f"open until {_until(view.until, ctx)}"
    else:
        word = {rdp.OFF: "off", rdp.SHUT: "shut", rdp.OPEN: "open"}.get(view.state, "unknown")
    return f"<span class=rdpcard__door>Extra door: {word}</span>"


def rdp_card(row: machine.Row | None, door: rdp.RdpView, ctx: Ctx) -> str:
    """The Desktop tab's card for the backup: Windows' own Remote Desktop as the Machine page
    reads it, and a link to the optional door's page with the door's state beside it."""
    return (
        "<section class=rdpcard aria-label='Backup: Windows Remote Desktop'>"
        "<div class=rdpcard__h><h2>Backup: Windows Remote Desktop</h2>"
        f"{_backup_chip(row)}</div>"
        "<p>If this tab does not work, Microsoft’s Windows App on the iPad reaches the PC’s own "
        f"Remote Desktop over your tailnet, set up at the PC (<code>{rdp.SITTING}</code>). "
        "The door is an optional extra: the desk opens it for 30 minutes.</p>"
        "<div class=rdpcard__h>"
        f"<a class='btn btn--s' href='{RDP_PATH}'>Remote Desktop door</a>"
        f"{_extra_door(door, ctx)}</div></section>"
    )


def render_rdp(view: rdp.RdpView, ctx: Ctx) -> str:
    """The door's page. The page itself holds nothing of the PC's screen: it opens and shuts
    the door, and links to the Windows App."""
    rows = "".join(
        _mrow(
            c.state,
            False,
            c.label,
            c.headline,
            [
                esc(c.detail),
                f"shuts {_until(view.until, ctx)}"
                if c.key == "door" and view.until is not None
                else "",
            ],
        )
        for c in view.checks
    )
    checks = (
        f"<ol class='chain chain--one'>{rows}</ol>"
        if rows
        # a grid: the sentence goes in one paragraph, so its link stays in the line
        else "<div class=empty><p>Nothing is read while the door is switched off. Remote "
        "Desktop’s own state is on the <a href='/machine'>Machine page</a>.</p></div>"
    )
    warn = sum(c.state == machine.WARN for c in view.checks)
    unknown = sum(c.state == machine.UNKNOWN for c in view.checks)
    worst = "Warning" if warn else "Unknown" if unknown else None
    lines = "".join(_event_row(e, view.owner, ctx) for e in view.events)
    events = f"<ol class=runs>{lines}</ol>" if lines else "<p class=empty>No door events yet.</p>"
    tabs = _tabs(
        "p",
        [
            ("door", "The door", None),
            ("checks", "Checks", worst),
            ("events", "Events", len(view.events) or None),
        ],
        "door",
    )
    body = (
        f"{_machine_tabs('desktop', ctx.terminal)}"
        f"<div class=ph><h1>Remote Desktop door</h1>{_chip(view, ctx)}<span class=sub>Optional: "
        "opens Windows’ Remote Desktop to your tailnet for 30 minutes, for the Windows App."
        "</span></div>"
        f"<div class='pgb rdp' data-tabs>{tabs}"
        "<section class='pn is-on' data-tp=door><div class=pn__h><h2>The door</h2>"
        "<span class=meta>tailnet only · 30 minutes</span></div>"
        f"<div class=pn__b>{_door(view, ctx)}</div></section>"
        "<section class=pn data-tp=checks><div class=pn__h><h2>Checks</h2>"
        + (_sc(_MCHIP[machine.WARN], f"{warn} Warning") if warn else "")
        + "<span class=meta>Read-only</span></div>"
        f"<div class=pn__b>{checks}</div></section>"
        f"<section class=pn data-tp=events><div class=pn__h><h2>Last {rdp.SHOWN_EVENTS} door "
        "events</h2>"
        + (f"<span class='hexn hexn--q'>{len(view.events)}</span>" if view.events else "")
        + f"</div><div class=pn__b>{events}</div></section></div>"
    )
    return _page(
        "Remote Desktop door · Machine · Hive desk",
        body,
        "rdp",
        f" data-refresh={RDP_REFRESH_MS} data-rdp",
        ctx,
    )
