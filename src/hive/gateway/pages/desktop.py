# ruff: noqa: E501  (inline HTML)
"""The Desktop tab of the Machine page: a place held for the remote desktop.

Nothing here reaches the PC. The six launch tiles are drawn so the tab's shape is settled,
but each is disabled until the desktop itself is built; the page holds no form and no script.
"""

from __future__ import annotations

from hive.gateway.pages.shell import Ctx, _machine_tabs, _page

# (tile, what it will open); the order is the order on the page.
TILES = (
    ("Unlock the PC", "Wake the lock screen and sign in."),
    ("Admin PowerShell", "A Windows prompt with administrator rights."),
    ("WSL terminal", "A prompt inside the Linux side of the PC."),
    ("Firstmate’s window", "The window firstmate is working in."),
    ("An app", "Pick any open app on the PC."),
    ("Whole screen", "The PC’s whole screen."),
)

DESKTOP_CSS = """
.dsk{align-content:start;overflow:auto}
.dsk .banner{margin:0 0 16px}
.tiles{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:12px;margin:0;padding:0;list-style:none}
.tile{width:100%;box-sizing:border-box;text-align:left;font:inherit;color:inherit;display:flex;flex-direction:column;gap:4px;min-height:84px;padding:14px 16px;border:1px solid var(--line);
border-radius:var(--r2);background:var(--card);opacity:.6}
.tile b{font-size:16px;font-weight:600}
.tile small{font-size:13px;color:var(--muted)}
@media (max-width:860px){.tiles{grid-template-columns:repeat(2,minmax(0,1fr))}}
@media (max-width:480px){.tiles{grid-template-columns:minmax(0,1fr)}.tile{min-height:0}}
"""


def render_desktop(ctx: Ctx) -> str:
    """The Desktop tab: the six launch tiles, all disabled, under a plain notice."""
    tiles = "".join(
        f"<li><button class=tile type=button disabled aria-disabled=true><b>{name}</b>"
        f"<small>{what}</small></button></li>"
        for name, what in TILES
    )
    return _page(
        "Desktop · Machine · Hive desk",
        f"{_machine_tabs('desktop', ctx.terminal)}"
        "<div class=ph><h1>Desktop</h1>"
        "<span class=sub>Touch and type on the PC’s real screen, from here.</span></div>"
        "<div class='pgb dsk'><div><div class=banner role=status><strong>Not available yet.</strong> "
        "The remote desktop is still being built. Nothing on this tab reaches the PC; the "
        "Terminal tab is the way in today.</div>"
        f"<ul class=tiles aria-label='What the desktop will open'>{tiles}</ul></div></div>",
        "desktop",
        "",
        ctx,
        css=DESKTOP_CSS,
    )
