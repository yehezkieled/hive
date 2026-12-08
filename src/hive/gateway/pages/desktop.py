# ruff: noqa: E501  (inline HTML and CSS)
"""The Desktop tab of the Machine page: the six tiles, and the PC's real screen they open.

The page holds no data from the PC. The tiles post the two taps to ``/act/desktop``; once
the pass comes back, the page's own script (``desktop_protocol.js`` and
``desktop_client.js``, pinned by hash in the page's CSP) does everything else over WebRTC,
straight to the PC's agent (``docs/desktop/protocol.md``). The agent's status here comes
from the desk's reading of ``status.json``; the banners for the lock screen, admin prompts
and closed input during a session come only from the agent's sealed messages.
"""

from __future__ import annotations

import base64
import hashlib
from dataclasses import dataclass
from pathlib import Path

from hive.gateway.pages.shell import Ctx, _machine_tabs, _page, esc

_HERE = Path(__file__).parent
DESKTOP_PROTOCOL_JS = (_HERE / "desktop_protocol.js").read_text()
DESKTOP_CLIENT_JS = (_HERE / "desktop_client.js").read_text()
# One inline script: the protocol module, then the page driver. Pinned by its hash.
DESKTOP_SCRIPT = DESKTOP_PROTOCOL_JS + "\n" + DESKTOP_CLIENT_JS
DESKTOP_SCRIPT_CSP_HASH = (
    "sha256-" + base64.b64encode(hashlib.sha256(DESKTOP_SCRIPT.encode()).digest()).decode()
)

# (tile, what it opens); the order is the order on the page and the tile's number.
TILES = (
    ("Unlock the PC", "The lock screen, to sign in."),
    ("Admin PowerShell", "A Windows prompt with administrator rights."),
    ("WSL terminal", "A prompt inside the Linux side of the PC."),
    ("Firstmate’s window", "The window firstmate is working in."),
    ("An app", "One app from the PC’s list."),
    ("Whole screen", "The PC’s whole screen."),
)

FAULTS = {
    "tailscale": "Tailscale is not running or not connected on the PC.",
    "no-device": "No set-up device is known to Tailscale.",
    "port": "The PC could not open its network port.",
    "helper": "A helper on the PC would not start or kept stopping.",
    "screen": "No session owns the PC’s screen, or capture failed.",
    "encoder": "The PC could not start its video encoder.",
    "settings": "The PC could not read its settings or its device list.",
}


@dataclass(frozen=True)
class DesktopView:
    """What the desk knows when it draws the page (``desktop.Status.word`` and friends)."""

    state: str
    identity: str = ""
    dev: bool = False
    since: int = 0
    ends: int = 0
    fault: str = ""


def _status(view: DesktopView) -> tuple[str, str, bool]:
    """(banner kind, banner text, tiles open) for the agent's state."""
    s = view.state
    if not view.identity and s not in ("not-installed", "stopped", "off"):
        return (
            "warn",
            "The desk cannot read the PC agent’s identity key "
            "(<code>public/identity.pub</code>), so this page could not check it is "
            "talking to your PC. Nothing can be opened until it can.",
            False,
        )
    words = {
        "not-installed": ("warn", "The PC’s desktop agent is not installed.", False),
        "stopped": ("warn", "The PC’s desktop agent is not running.", False),
        "off": (
            "warn",
            "The desktop is turned off at the PC. Only the PC can turn it on "
            "again: <code>hive-desktop.exe on</code>, in an administrator console.",
            False,
        ),
        "enrol": (
            "ok",
            "The PC is waiting to set up a device. Tap <b>Set up this device</b> "
            "on the device you want to use.",
            False,
        ),
        "unknown": (
            "warn",
            "The desk could not read the PC’s desktop agent just now. A tile "
            "checks again when tapped.",
            True,
        ),
        "live": ("ok", "Someone is on the desktop now. Opening a tile here takes it over.", True),
        "ending": ("", "The last session is closing; the PC locks itself.", True),
        "armed": ("", "The PC is waiting for a device to connect.", True),
        "fault": (
            "warn",
            "The PC’s agent reported a fault: "
            + esc(FAULTS.get(view.fault, "an unknown one."))
            + " A tile tries again.",
            True,
        ),
    }
    return words.get(s, ("", "", True))


_ICON = {
    "lock": "<svg viewBox='0 0 24 24' aria-hidden=true><rect x=4 y=11 width=16 height=10 rx=2 />"
    "<path d='M8 11V7a4 4 0 0 1 8 0v4'/></svg>",
    "key": "<svg viewBox='0 0 24 24' aria-hidden=true><circle cx=8 cy=15 r=4 /><path d='M11 12l9-9M16 7l3 3'/></svg>",
    "clock": "<svg viewBox='0 0 24 24' aria-hidden=true><circle cx=12 cy=12 r=9 />"
    "<path d='M12 7v5l3 2'/></svg>",
    "eye": "<svg viewBox='0 0 24 24' aria-hidden=true><path d='M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 "
    "12 2 12z'/><circle cx=12 cy=12 r=3 /></svg>",
}

# (data attribute, value, label, aria-label)
_KEYS = (
    ("mod", "ctrl", "Ctrl", ""),
    ("mod", "alt", "Alt", ""),
    ("mod", "shift", "Shift", ""),
    ("mod", "win", "Win", "Windows key"),
    ("key", "Escape", "Esc", "Escape"),
    ("key", "Tab", "Tab", ""),
    ("key", "ArrowLeft", "←", "Left"),
    ("key", "ArrowUp", "↑", "Up"),
    ("key", "ArrowDown", "↓", "Down"),
    ("key", "ArrowRight", "→", "Right"),
    ("key", "Backspace", "⌫", "Backspace"),
    ("key", "Delete", "Del", "Delete"),
    ("key", "Enter", "Enter", ""),
)

DESKTOP_CSS = """
body.dskpage{position:fixed;top:0;left:0;width:100%}
.dskpage main{overflow:hidden}
.dsk{display:flex;flex-direction:column;gap:10px}
.dsk .banner{flex:none}
.dsk .banner code{font-size:13px}
.dbar{flex:none;display:flex;flex-wrap:wrap;align-items:center;gap:8px 12px;min-height:60px;
padding:8px 10px 8px 14px;border:1px solid var(--line2);border-radius:var(--r3);background:var(--card)}
.dbar[data-s=live]{border-color:var(--ok)}
.dbar[data-s=lock],.dbar[data-s=down]{border-color:var(--warn);box-shadow:0 0 0 3px var(--warn-t)}
.dstate{flex:none;display:inline-flex;align-items:center;gap:6px;height:26px;padding:0 10px;border-radius:999px;
background:var(--unk-t);font:500 13px var(--ft);color:var(--ink);white-space:nowrap}
.dstate::before{content:"";flex:none;width:8px;height:9px;clip-path:var(--hex);background:var(--unk)}
.dstate--closed{background:none;box-shadow:inset 0 0 0 1px var(--line2)}.dstate--closed::before{background:var(--line2)}
.dstate--live{background:var(--ok-t)}.dstate--live::before{background:var(--ok)}
.dstate--lock,.dstate--down{background:var(--warn-t)}.dstate--lock::before,.dstate--down::before{background:var(--warn)}
.dstate--wait{background:var(--run-t)}.dstate--wait::before{background:var(--run)}
.dbar__who{flex:1 1 240px;min-width:0;font-size:15px;line-height:1.35;overflow-wrap:anywhere}
.dbar__btns{flex:none;display:flex;flex-wrap:wrap;gap:8px;margin-left:auto}
.dbar button[hidden]{display:none}
.dskpage:not(.dsk-on) .dbar__btns{display:none}
.dskpage.dsk-on .ph{display:none}
.dskpage.dsk-on .dsk{padding-top:12px}
.dgate__more .tile__go{margin:0;font:inherit;color:inherit}
.dgate{flex:1;min-height:0;overflow:auto;display:flex;flex-direction:column;gap:12px;padding:2px}
.dgate[hidden],.dlive[hidden]{display:none}
.tiles{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:12px;margin:0;padding:0;list-style:none}
.tile{position:relative;width:100%;text-align:left;font:inherit;color:inherit;display:flex;flex-direction:column;gap:4px;
min-height:96px;padding:14px 16px;border:1px solid var(--line2);border-radius:var(--r2);background:var(--card);cursor:pointer;
transition:transform .12s var(--e),border-color .12s}
.tile:hover:not(:disabled){transform:translateY(-1px);border-color:var(--action)}
.tile:disabled{opacity:.5;cursor:not-allowed}
.tile b{font-size:16px;font-weight:600}
.tile small{font-size:13px;color:var(--muted)}
.tile__go{margin-top:auto;font:600 13px var(--ft);color:var(--action)}
.tile.is-armed small,.tile.is-armed .tile__go{color:inherit!important}
.dgate.is-sending .tile{pointer-events:none}
.dfacts{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:10px;margin:0;padding:0;list-style:none}
.dfacts li{display:flex;align-items:center;gap:10px;min-height:52px;padding:8px 12px;border-radius:var(--r2);background:var(--surface);
font-size:13px;line-height:1.3}
.dfacts svg{flex:none;width:20px;height:20px;fill:none;stroke:currentColor;stroke-width:1.6;stroke-linecap:round;stroke-linejoin:round}
.dgate__more{display:flex;flex-wrap:wrap;gap:10px;align-items:center}
.dnote{flex:none;margin:0;min-height:1.3em;font:600 14px/1.4 var(--ft);color:var(--down)}
.dnote:empty{min-height:0}
.dwarn{margin:0;padding:10px 14px;border-radius:var(--r2);background:var(--warn-t);font-weight:500}
.dwarn[hidden]{display:none}
.ddev{flex:none;margin:0;padding:8px 14px;border-radius:var(--r2);background:var(--down);color:#fff;font:700 14px var(--fm);
letter-spacing:.04em;text-align:center}
.ddev[hidden]{display:none}
.dlive{flex:1;min-height:0;display:flex;flex-direction:column;gap:8px}
.dlive:fullscreen{padding:8px;background:var(--bg)}
.dwrap{position:relative;flex:1;min-height:160px;overflow:hidden;border:1px solid var(--line2);border-radius:var(--r3);
background:#000;touch-action:none;user-select:none;-webkit-user-select:none;-webkit-touch-callout:none;outline:none}
.dstage{position:absolute;inset:0;transform-origin:0 0}
.dstage video{width:100%;height:100%;object-fit:contain;display:block;pointer-events:none}
.dcur{position:absolute;left:0;top:0;pointer-events:none;image-rendering:pixelated}
.dcur[hidden]{display:none}
.dtap{position:absolute;left:0;top:0;margin:-22px 0 0 -22px;width:44px;height:44px;border:2px solid #fff;border-radius:50%;
box-shadow:0 0 0 1px rgba(0,0,0,.55);pointer-events:none;opacity:0}
.dtap[hidden]{display:none}
.dtap.is-on{animation:dtap .4s ease-out}
@keyframes dtap{from{opacity:1;scale:.35}to{opacity:0;scale:1}}
@media (prefers-reduced-motion:reduce){.dtap.is-on{animation:none;opacity:.8;scale:.5}}
.decho{position:absolute;left:10px;bottom:10px;max-width:calc(100% - 20px);margin:0;padding:6px 10px;border-radius:var(--r2);
background:rgba(10,8,6,.78);color:#f3ead8;font:500 16px/1.3 var(--fm);white-space:pre;overflow:hidden;pointer-events:none}
.decho[hidden]{display:none}
.dmsg{position:absolute;inset:0;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:14px;margin:0;
padding:24px;background:rgba(10,8,6,.82);color:#f3ead8;font:600 15px/1.5 var(--ft);text-align:center}
.dmsg[hidden],.dmsg button[hidden]{display:none}
.dlock{position:absolute;left:10px;right:10px;top:10px;display:flex;flex-wrap:wrap;align-items:center;gap:6px 12px;
padding:10px 12px;border-radius:var(--r2);background:var(--warn);color:var(--armed-ink);font-size:14px;line-height:1.35}
.dlock[hidden],.dlock button[hidden]{display:none}
.dlock span{flex:1 1 200px}
.dlock button{min-height:36px}
.dtype{position:absolute;left:0;bottom:0;width:1px;height:1px;opacity:0;border:0;padding:0;font-size:16px}
.dmeter{flex:none;margin:0;font:13px var(--fm);color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.dmeter[data-path='2']{color:var(--warn)}
.dkeys{flex:none;display:flex;gap:6px;overflow-x:auto;-webkit-overflow-scrolling:touch;scrollbar-width:none;padding:1px}
.dkeys::-webkit-scrollbar{display:none}
.dkeys button{flex:none;min-width:50px;height:46px;padding:0 10px;border:1px solid var(--line2);border-radius:var(--r2);
background:var(--card);color:var(--ink);font:500 15px var(--fm);cursor:pointer;white-space:nowrap}
.dkeys button[aria-pressed=true]{background:var(--ink);border-color:var(--ink);color:var(--card)}
.dkeys button[hidden]{display:none}
.dkeys__gap{flex:1 0 8px}
.dstrip{flex:none;display:flex;gap:6px;overflow-x:auto;scrollbar-width:none;padding:1px}
.dstrip::-webkit-scrollbar{display:none}
.dstrip button{flex:none;height:36px;padding:0 12px;border:1px solid var(--line);border-radius:999px;background:var(--card);
color:var(--ink);font:500 13px var(--ft);cursor:pointer;white-space:nowrap}
.dstrip button.is-armed{background:var(--warn);border-color:var(--warn);color:var(--armed-ink)}
.dpaste{position:fixed;inset:auto 0 0 0;z-index:30;display:flex;flex-direction:column;gap:10px;padding:16px max(var(--gut),50% - 640px)
calc(16px + env(safe-area-inset-bottom));background:var(--card);border-top:1px solid var(--line2);box-shadow:0 -8px 24px var(--shadow)}
.dpaste[hidden],.dapps[hidden]{display:none}
.dpaste textarea{width:100%;min-height:96px;max-height:40vh;resize:vertical;font:15px/1.4 var(--fm)}
.dpaste div,.dapps div{display:flex;gap:8px;justify-content:flex-end}
.dapps{position:fixed;inset:auto 0 0 0;z-index:30;padding:16px max(var(--gut),50% - 640px) calc(16px + env(safe-area-inset-bottom));
background:var(--card);border-top:1px solid var(--line2);box-shadow:0 -8px 24px var(--shadow)}
.dapps ul{display:grid;grid-template-columns:repeat(auto-fill,minmax(180px,1fr));gap:8px;margin:12px 0;padding:0;list-style:none}
.dapps ul .btn{width:100%;justify-content:flex-start}
.dnote2{flex:none;margin:0;min-height:1.3em;font:500 14px/1.4 var(--ft)}
@media (max-width:1023px){.dfacts{grid-template-columns:repeat(2,minmax(0,1fr))}.dkeys{gap:4px}.dkeys button{min-width:44px;padding:0 8px}}
@media (max-width:860px){.tiles{grid-template-columns:repeat(2,minmax(0,1fr))}}
@media (max-width:640px){.dskpage .ph .sub{display:none}.dskpage.dsk-on :is(.ph,.mtabs){display:none}
.dskpage.dsk-on .dsk{padding-top:10px}.dbar{padding:8px}.dbar__who{flex-basis:100%;order:3;font-size:14px}
.tiles{gap:8px}.tile{min-height:84px;padding:12px}.dfacts li{min-height:44px}
.dsk-on .dbar__btns{flex:1 1 100%;margin:0;justify-content:space-between;gap:6px}
.dsk-on .dbar__btns .btn{flex:1 1 auto;min-height:40px;padding:0 8px;font-size:13px}
.dmeter{font-size:12px}}
@media (max-width:400px){.dfacts{grid-template-columns:minmax(0,1fr)}}
"""


def _off(ctx: Ctx, head: str, backup: str = "") -> str:
    return _page(
        "Desktop · Machine · Hive desk",
        f"{head}<div class='pgb dsk' id=dsk data-on=0><div class=banner role=status>The Desktop is "
        "switched off on this desk (<code>HIVE_GATEWAY_DESKTOP</code> is not <code>on</code>). "
        "Nothing on this tab reaches the PC; the Terminal tab is the way in today.</div>"
        f"{backup}</div>",
        "desktop",
        "",
        ctx,
        css=DESKTOP_CSS,
    )


def render_desktop(ctx: Ctx, view: DesktopView | None, backup: str = "") -> str:
    """The Desktop tab. ``view`` is None while ``HIVE_GATEWAY_DESKTOP`` is off. ``backup`` is
    the card for Windows' own Remote Desktop (``pages/rdp.py``), shown either way."""
    head = (
        f"{_machine_tabs('desktop', ctx.terminal)}"
        "<div class=ph><h1>Desktop</h1>"
        "<span class=sub>Touch and type on the PC’s real screen, from here.</span></div>"
    )
    if view is None:
        return _off(ctx, head, backup)
    kind, text, open_ = _status(view)
    banner = (
        f"<div class='banner{' ok' if kind == 'ok' else ''}' role=status>{text}</div>"
        if text
        else ""
    )
    tiles = "".join(
        f"<li><button class=tile type=button data-op=open data-tile={i}"
        f"{' id=dsk-tile-5' if i == 5 else ''}{'' if open_ else ' disabled'}>"
        f"<b>{name}</b><small>{what}</small><span class=tile__go>Open</span></button></li>"
        for i, (name, what) in enumerate(TILES, 1)
    )
    more = []
    if view.state == "enrol" and view.identity:
        more.append(
            "<button type=button class='btn btn--p' data-op=enrol>"
            "<span class=tile__go>Set up this device</span></button>"
        )
    if open_ and view.state not in ("not-installed", "stopped", "off", "enrol"):
        more.append(
            "<button type=button class='btn btn--s btn--danger' data-op=off>"
            "<span class=tile__go>Turn the desktop off</span></button>"
        )
    keys = "".join(
        f"<button type=button data-{attr}={value}"
        + (" aria-pressed=false" if attr == "mod" else "")
        + (f" aria-label='{aria}'" if aria else "")
        + f">{label}</button>"
        for attr, value, label, aria in _KEYS
    )
    strip = "".join(
        f"<button type=button data-tile={i}>{name}</button>" for i, (name, _) in enumerate(TILES, 1)
    )
    body = (
        f"{head}<div class='pgb dsk' id=dsk data-on=1 data-identity='{esc(view.identity)}' "
        f"data-dev={'1' if view.dev else '0'} "
        f"data-csrf='{esc(ctx.csrf)}' data-state='{esc(view.state)}'>"
        f"<p class=ddev id=dsk-dev{'' if view.dev else ' hidden'}>DEV: no passkey. "
        "This desk skips the passkey; it is a throwaway test desk.</p>"
        "<div class=dbar id=dsk-bar data-s=closed role=status aria-live=polite>"
        "<span class='dstate dstate--closed' id=dsk-state>Not open</span>"
        "<span class=dbar__who id=dsk-who></span><span class=dbar__btns>"
        "<button type=button class='btn btn--s btn--sm' id=dsk-extend>Extend</button>"
        "<button type=button class='btn btn--s btn--sm' id=dsk-view hidden>Focus view</button>"
        "<button type=button class='btn btn--s btn--sm' id=dsk-full>Full screen</button>"
        "<button type=button class='btn btn--s btn--sm btn--danger' id=dsk-close>Close and lock"
        "</button></span></div>"
        "<section class=dgate id=dsk-gate aria-label='Open the desktop'>"
        f"{banner}"
        f"<ul class=tiles aria-label='What to open'>{tiles}</ul>"
        "<p class=dwarn id=dsk-gate-warn role=alert hidden></p>"
        "<p class=dnote id=dsk-gate-note role=alert></p>"
        + (f"<div class=dgate__more>{''.join(more)}</div>" if more else "")
        + "<ul class=dfacts>"
        f"<li>{_ICON['key']}<span>Each open asks for your passkey on this device.</span></li>"
        f"<li>{_ICON['eye']}<span>Full control: mouse, keys, touch and paste.</span></li>"
        f"<li>{_ICON['clock']}<span>Closes by itself after its time; Extend asks again.</span></li>"
        f"<li>{_ICON['lock']}<span>The PC locks when the desktop closes. Nothing is recorded.</span></li></ul>"
        "<noscript><p class=dnote>The desktop needs the page script.</p></noscript>"
        f"{backup}</section>"
        "<section class=dlive id=dsk-live hidden aria-label='The PC’s screen'>"
        "<div class=dwrap id=dsk-wrap tabindex=0 aria-label='The PC’s screen. Keys typed here go to the PC.'>"
        "<div class=dstage id=dsk-stage><video id=dsk-video autoplay playsinline muted></video></div>"
        "<canvas class=dcur id=dsk-cursor width=1 height=1 hidden></canvas>"
        "<span class=dtap id=dsk-tap hidden></span>"
        # what was typed, shown until the picture catches up; the picture itself is the record
        "<p class=decho id=dsk-echo hidden aria-hidden=true></p>"
        "<div class=dlock id=dsk-lock hidden role=status><b></b><span></span>"
        "<button type=button class='btn btn--s btn--sm'>Touch passkey</button></div>"
        "<div class=dmsg id=dsk-msg role=status><span id=dsk-msg-text></span>"
        "<button type=button class='btn btn--p' id=dsk-msg-btn hidden></button></div>"
        "<textarea class=dtype id=dsk-type aria-label='Type on the PC' autocomplete=off "
        "autocapitalize=off autocorrect=off spellcheck=false rows=1></textarea></div>"
        f"<div class=dstrip id=dsk-strip role=toolbar aria-label='Open on the PC'>{strip}</div>"
        "<div class=dkeys id=dsk-keys role=toolbar aria-label='Keys'>"
        # a phone's row scrolls sideways: the on-screen keyboard and paste come first
        "<button type=button id=dsk-kbd>Keyboard</button>"
        "<button type=button id=dsk-paste-open>Paste</button>"
        f"{keys}<button type=button id=dsk-sas hidden>Ctrl+Alt+Del</button>"
        "<span class=dkeys__gap></span>"
        "<button type=button id=dsk-mode hidden aria-pressed=false>Touch mode</button>"
        "<button type=button id=dsk-zoom aria-label='Zoom in'>Zoom</button>"
        "<button type=button id=dsk-fit aria-pressed=true>Fit</button>"
        "<button type=button id=dsk-test>Link test</button></div>"
        "<p class=dmeter id=dsk-meter aria-label='Link'></p>"
        "<p class=dnote2 id=dsk-note role=status aria-live=polite></p></section>"
        "<div class=dpaste id=dsk-paste hidden role=dialog aria-label='Paste onto the PC'>"
        "<b>Paste onto the PC</b><span class=mute>It is typed as characters where the PC’s "
        "cursor is. Check it before you send it.</span>"
        "<textarea id=dsk-paste-text maxlength=65536 autocomplete=off spellcheck=false></textarea>"
        "<div><button type=button class='btn btn--s' id=dsk-paste-cancel>Cancel</button>"
        "<button type=button class='btn btn--p' id=dsk-paste-send>Type it on the PC</button></div></div>"
        "<div class=dapps id=dsk-apps hidden role=dialog aria-label='Pick an app'>"
        "<b>Pick an app</b><ul></ul><div><button type=button class='btn btn--s' id=dsk-apps-close>"
        "Cancel</button></div></div>"
        "</div>"
    )
    return _page(
        "Desktop · Machine · Hive desk",
        body,
        "desktop",
        "",
        ctx,
        css=DESKTOP_CSS,
        tail=f"<script>{DESKTOP_SCRIPT}</script>",
    )
