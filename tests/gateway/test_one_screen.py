"""Every desk page is one screen, filled with realistic data, at phone, iPad and PC sizes.

Neither the page nor its main area scrolls, and nothing pushes it sideways: a long list scrolls
inside its own panel. On a phone the same holds for every tab under the title.
"""

from __future__ import annotations

from collections.abc import Callable
from pathlib import Path

import pytest

from hive.gateway import fmconfig, links, pages, runqueue
from hive.gateway.chat import ChatView, Receipt
from tests.gateway.test_stack_home import _busy_desk, _in_chrome, needs_chrome

SIZES = {
    "phone": (390, 844),
    "small-phone": (375, 667),
    "ipad-portrait": (820, 1180),
    "ipad-landscape": (1180, 820),
    "pc": (1440, 900),
}


def _chat() -> str:
    receipts = [
        Receipt(
            f"n{i}",
            f"2030-01-02T{i // 6:02d}:{i % 6 * 10:02d}:00Z",
            ("chat", "delegate", "merge", "ticket")[i % 4],
            f"Note {i}: where are we with the energy plans snapshot and the runner?",
            "replied",
            "Built and merged. The daily snapshot is set; it needs the self-hosted runner. " * 2,
            f"2030-01-02T{i // 6:02d}:{i % 6 * 10 + 5:02d}:00Z",
            "",
        )
        for i in range(30)
    ]
    return pages.render_chat(ChatView(True, True, receipts, []), pages.Ctx("t"))


def _config() -> str:
    postures = {
        f"project-{i:02d}": fmconfig.Posture(
            ("no-mistakes-prod-only", "local-only")[i % 2], i % 3 > 0
        )
        for i in range(30)
    }
    rules = tuple(
        fmconfig.Rule(
            f"Rule {i}: the task is genuinely hard or ambiguous planning, research, architecture, "
            "product design, or a diagnosis whose cause is unknown.",
            (fmconfig.Profile("claude", "claude-opus-5-5", "xhigh"),),
        )
        for i in range(12)
    )
    cfg = fmconfig.FmConfig(
        fmconfig.Projects(postures),
        fmconfig.Dispatch(rules, (fmconfig.Profile("claude", "claude-opus-5-5", "medium"),)),
        fmconfig.Value("codex"),
        fmconfig.Value("bypass", absent=True),
    )
    return pages.render_config(cfg, pages.Ctx("t"))


def _machine() -> str:
    from tests.gateway import test_machine as tm

    return pages.render_machine(tm._busy_view(), pages.Ctx("t", terminal=True))


def _run() -> str:
    keys = list(runqueue.ACTIONS)
    runs = tuple(
        runqueue.Run(
            f"r{i}",
            keys[i % len(keys)],
            "owner@example.test",
            1_900_000_000 - i * 3600,
            result=(runqueue.OK, runqueue.FAILED, runqueue.REFUSED)[i % 3],
            duration_s=12.5,
            detail="fleet-up exited 1 after starting the desk, the clip desk and the bot",
        )
        for i in range(runqueue.SHOWN_RUNS)
    )
    cards = tuple(runqueue.Card(a, "") for a in runqueue.ACTIONS.values())
    view = runqueue.RunView(cards, runqueue.READY, runs, "owner@example.test")
    return pages.render_run(view, pages.Ctx("t"))


def _signins(tmp_path: Path) -> str:
    from tests.gateway import test_signins as ts

    flow = ts._view(note="That code was not accepted. Paste the whole code again.")
    return pages.render_signins(ts._panel(flow, tmp_path), pages.Ctx("t"))


def _links() -> str:
    found = tuple(
        links.Link(
            f"Private page number {i} with a long plain name",
            f"https://desktop-lfme032.tailfb3900.ts.net:{8440 + i}/some/longer/path?view={i}",
            "A note that runs to the end of the line it is given on a phone." if i % 2 else "",
        )
        for i in range(links.MAX_LINKS)
    )
    skipped = tuple(links.Skipped(n, "it has no address after the name") for n in (4, 9))
    listed = links.LinkList(found, True, "~/.config/hive/links.conf", skipped=skipped)
    return pages.render_links(listed, pages.Ctx("t"))


def _rdp() -> str:
    from tests.gateway import test_rdp as tr

    return tr._page("connected")  # the longest heading, every check and twenty events


def _project() -> str:
    from hive.gateway.desk import Crew, NeedsYou, Project, Row
    from hive.gateway.snapshot import Snapshot

    long = "Desk vault approve and deny buttons, then remove the typed vault commands. " * 2
    needs = [NeedsYou("hive", "hold", f"t{i}", long, title=f"Ticket {i}") for i in range(6)]
    rows = [
        Row(f"t{i}", long, ("queued", "in_progress", "done")[i % 3], [], None, None)
        for i in range(25)
    ]
    crews = [Crew(f"c{i}", "crew", "claude", "working", "busy", f"Crew {i}") for i in range(3)]
    snap = Snapshot({}, "fm-fleet-snapshot.v1", None)
    return pages.render_project("hive", snap, Project("hive", needs, rows, crews), pages.Ctx("t"))


def _watch() -> str:
    from hive.gateway.desk import Crew

    crew = Crew("hive-ship", "crew", "claude", "working", "Building the desk", "Ship the desk")
    return pages.render_watch(crew, pages.Ctx("t"))


PAGES: dict[str, Callable[[Path], str]] = {
    "desk": lambda _: _busy_desk(),
    "chat": lambda _: _chat(),
    "config": lambda _: _config(),
    "machine": lambda _: _machine(),
    "run": lambda _: _run(),
    "signins": _signins,  # mid-flow: the sign-in steps above the three cards
    "links": lambda _: _links(),  # a full list under a skipped-lines notice
    "terminal": lambda _: pages.render_terminal(pages.Ctx("t"), True),  # the gate: no list
    "rdp": lambda _: _rdp(),  # the Desktop tab's Remote Desktop door
    "project": lambda _: _project(),
    "watch": lambda _: _watch(),  # its output scrolls in its panel; empty here
}

DRIVER = """
function st(){var m=q('main'),de=document.documentElement;
var bodies=[].filter.call(document.querySelectorAll('.pn__b,.sgb,.lkb'),
function(b){return b.getClientRects().length;});
return {page:de.scrollHeight>innerHeight+1,side:de.scrollWidth>innerWidth+1,
main:m.scrollHeight>m.clientHeight+1,
over:bodies.filter(function(b){return b.scrollHeight>b.clientHeight+1;}).length,
stuck:bodies.filter(function(b){return b.scrollHeight>b.clientHeight+1&&
getComputedStyle(b).overflowY!=='auto';}).length};}
R.views=[st()];
var tabs=[].filter.call(document.querySelectorAll('.tabs--p [data-tab]'),
function(t){return t.getClientRects().length;});
tabs.forEach(function(t){click(t);R.views.push(st());});
"""


@needs_chrome
@pytest.mark.parametrize("size", list(SIZES), ids=list(SIZES))
@pytest.mark.parametrize("page", list(PAGES))
def test_page_is_one_screen(tmp_path: Path, page: str, size: str) -> None:
    r = _in_chrome(tmp_path, PAGES[page](tmp_path), DRIVER, SIZES[size])
    assert "error" not in r, r
    for v in r["views"]:
        assert not v["page"] and not v["main"] and not v["side"], v
        assert v["stuck"] == 0, v  # a panel too long for its space scrolls on its own
    if size.endswith("phone") and page not in ("terminal", "watch"):  # the data was too long
        assert any(v["over"] for v in r["views"])
