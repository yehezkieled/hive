"""The Links page: the owner's private pages, each a plain name over its address.

Plain links that open in a new tab. Nothing on the page fetches, pings or previews an
address, and the page asks the desk for nothing after it loads."""

from __future__ import annotations

from html import escape as esc

from hive.gateway import links
from hive.gateway.pages.shell import Ctx, _page

SHOWN_SKIPS = 3  # the skipped lines named on the page; the rest are counted
SHIPPED = "deploy/links/links.conf"  # the shipped list, as the page names it


def _lkrow(link: links.Link) -> str:
    """One page as a card that is a link all over: its name, its address, its note."""
    host, rest = link.shown
    note = f"<span class=lk__d>{esc(link.note)}</span>" if link.note else ""
    return (
        f'<li><a class=lk__a href="{esc(link.url)}" target=_blank rel="noopener noreferrer">'
        f"<span class=lk__h><b class=lk__n>{esc(link.name)}</b>"
        "<span class=lk__go aria-hidden=true>↗</span></span>"
        f"<span class=lk__u>{esc(host)}<b>{esc(rest)}</b></span>{note}</a></li>"
    )


def _skips(skipped: tuple[links.Skipped, ...]) -> str:
    """ "Line 4: it has no address." for the first few skipped lines, then how many more."""
    said = " ".join(f"Line {s.line}: {s.why}." for s in skipped[:SHOWN_SKIPS])
    more = len(skipped) - SHOWN_SKIPS
    return said + (f" And {more} more." if more > 0 else "")


def _notices(listed: links.LinkList) -> str:
    """What went wrong with a list, in plain words; nothing when nothing did."""
    out = []
    own = f"Your list at {listed.own_path}"
    if listed.problem:
        out.append(f"{own} was not used: {listed.problem}. This is the shipped list instead.")
    if listed.shipped_problem:
        out.append(f"The shipped list could not be read: {listed.shipped_problem}.")
    if listed.skipped:
        n = len(listed.skipped)
        which = own if listed.own else "The shipped list"
        lines = "1 line" if n == 1 else f"{n} lines"
        out.append(f"{which} has {lines} that could not be used. {_skips(listed.skipped)}")
    return "".join(f"<p class=banner role=status>{esc(text)}</p>" for text in out)


def _source(listed: links.LinkList) -> str:
    """One quiet line: which list this is, and where a change goes."""
    shipped = f"This is the shipped list ({SHIPPED})."
    if listed.own:
        text = f"From your list at {listed.own_path}. To change an address, edit its line there."
    elif listed.problem:
        text = f"{shipped} To use your own again, fix {listed.own_path} or copy that file over it."
    elif listed.own_path:
        text = (
            f"{shipped} To change an address on this PC, copy that file to "
            f"{listed.own_path} and edit its line there."
        )
    else:
        text = shipped
    return f"<p class=lk__src>{esc(text)}</p>"


def render_links(listed: links.LinkList, ctx: Ctx) -> str:
    """Every private page by name. Read-only: no forms, no script of its own."""
    rows = "".join(_lkrow(link) for link in listed.links)
    body = (
        f"<ul class=lk>{rows}</ul>" if rows else "<div class=empty><p>No links to show.</p></div>"
    )
    return _page(
        "Links · Hive desk",
        "<div class=ph><h1>Links</h1>"
        "<span class=sub>Your private pages. Each opens in a new tab.</span></div>"
        f"<div class='pgb lkb'>{_notices(listed)}{body}{_source(listed)}</div>",
        "links",
        "",
        ctx,
    )
