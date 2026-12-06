"""The Links page: every private page by name, built from one small list.

The shipped list is ``deploy/links/links.conf``; the owner's own copy replaces it whole. A
line that is not a link is skipped, a list that cannot be used falls back to the shipped
one, and the page says which. The page only lists addresses: it never opens one.
"""

from __future__ import annotations

import re
import socket
import stat
from html import unescape
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from hive.gateway import links, pages
from hive.gateway.app import _safe_next, create_app
from hive.gateway.settings import DEFAULT_LINKS, GatewaySettings

FIXTURE = Path(__file__).parent.parent / "fixtures" / "gateway" / "fleet-snapshot.v1.json"
OWNER = "owner@example.test"
HOST = "desk.example.ts.net"
GOOD = {"tailscale-user-login": OWNER, "host": HOST}
PC = "https://desktop-lfme032.tailfb3900.ts.net"
# What the captain asked for, in his order: each page's plain name and how it is reached.
SHIPPED = [
    ("Hive desk", f"{PC}/"),
    ("Broke No More", f"{PC}:8444/"),
    ("Review boards", f"{PC}:8445/"),
    ("Rumble Arena play copy", f"{PC}:8447/"),
    ("Clip desk", f"{PC}:8448/"),
    ("Previews", f"{PC}:8443/"),
]


def _client(tmp_path: Path, own: Path | None = None, shipped: Path = DEFAULT_LINKS) -> TestClient:
    home = tmp_path / "fm"
    (home / "bin").mkdir(parents=True)
    script = home / "bin" / "fm-fleet-snapshot.sh"
    script.write_text(f"#!/usr/bin/env bash\ncat '{FIXTURE}'\n")
    script.chmod(script.stat().st_mode | stat.S_IXUSR)
    settings = GatewaySettings(
        owner_login=OWNER,
        allowed_hosts=(HOST,),
        fm_home=home,
        data_dir=home / "data",
        snapshot_ttl_s=0,
        fleet_up=None,
        live=False,
        links_shipped=shipped,
        links_own=own,
    )
    return TestClient(create_app(settings), client=("127.0.0.1", 5000))


def _page(client: TestClient) -> str:
    res = client.get("/links", headers=GOOD)
    assert res.status_code == 200
    return res.text


def _cards(html: str) -> list[tuple[str, str]]:
    """Each card on the page as (name, address it links to)."""
    found = re.findall(
        r'<li><a class=lk__a href="([^"]*)" target=_blank rel="noopener noreferrer">'
        r"<span class=lk__h><b class=lk__n>(.*?)</b>",
        html,
    )
    return [(unescape(name), unescape(url)) for url, name in found]


def _notices(html: str) -> list[str]:
    return [unescape(n) for n in re.findall(r"<p class=banner role=status>(.*?)</p>", html)]


# ---- the shipped list ------------------------------------------------------------------------


def test_the_shipped_list_is_the_six_private_pages() -> None:
    listed = links.load(DEFAULT_LINKS, None)
    assert [(link.name, link.url) for link in listed.links] == SHIPPED
    assert not listed.skipped and not listed.problem and not listed.shipped_problem
    assert not listed.own
    assert "8449" not in DEFAULT_LINKS.read_text()  # the church mic page was scrapped


def test_the_page_lists_every_shipped_page_as_a_new_tab_link(tmp_path: Path) -> None:
    html = _page(_client(tmp_path))
    assert _cards(html) == SHIPPED
    assert not _notices(html)
    assert "<h1>Links</h1>" in html
    assert "<a href='/links' aria-current=page>Links</a>" in html
    # the address is on the card in words too, the port standing out
    assert "desktop-lfme032.tailfb3900.ts.net<b>:8444</b>" in html
    assert "This desk. Port 8446 still works." in html
    assert "This is the shipped list (deploy/links/links.conf)." in html


def test_the_page_is_behind_the_same_sign_in_as_every_page(tmp_path: Path) -> None:
    client = _client(tmp_path)
    assert client.get("/links", headers={"host": HOST}).status_code == 403
    stranger = {"tailscale-user-login": "someone@example.test", "host": HOST}
    assert client.get("/links", headers=stranger).status_code == 403
    assert client.post("/links", headers={**GOOD, "origin": f"https://{HOST}"}).status_code == 405


def test_a_wake_from_the_links_page_comes_back_to_it() -> None:
    assert _safe_next("/links") == "/links"


# ---- the owner's own list --------------------------------------------------------------------


def test_one_edited_line_changes_an_address(tmp_path: Path) -> None:
    own = tmp_path / "links.conf"
    own.write_text(DEFAULT_LINKS.read_text().replace(":8444/", ":9444/"))
    html = _page(_client(tmp_path, own))
    assert _cards(html) == [SHIPPED[0], ("Broke No More", f"{PC}:9444/")] + SHIPPED[2:]
    assert ":8444" not in html
    assert not _notices(html)
    assert f"From your list at {own}." in html


def test_an_edit_shows_on_the_next_view_without_a_restart(tmp_path: Path) -> None:
    own = tmp_path / "links.conf"
    own.write_text("Notes | https://pc.example.ts.net:9001/\n")
    client = _client(tmp_path, own)
    assert _cards(_page(client)) == [("Notes", "https://pc.example.ts.net:9001/")]
    own.write_text("Notes | https://pc.example.ts.net:9002/ | moved\n")
    html = _page(client)
    assert _cards(html) == [("Notes", "https://pc.example.ts.net:9002/")]
    assert "<span class=lk__d>moved</span>" in html


def test_no_own_list_is_the_shipped_one_and_says_where_a_change_goes(tmp_path: Path) -> None:
    own = tmp_path / "absent" / "links.conf"
    html = _page(_client(tmp_path, own))
    assert _cards(html) == SHIPPED
    assert not _notices(html)  # a missing own list is the usual case, not a fault
    assert f"copy that file to {own} and edit its line there." in html


def _unusable(tmp_path: Path, kind: str) -> Path:
    own = tmp_path / "links.conf"
    if kind == "a folder":
        own.mkdir()
    elif kind == "not text":
        own.write_bytes(b"\xff\xfe\x00Notes | https://pc.example.ts.net/\n")
    elif kind == "too large":
        own.write_text("# padding\n" * (links.MAX_BYTES // 10 + 1))
    elif kind == "empty":
        own.write_text("")
    elif kind == "comments only":
        own.write_text("# nothing here yet\n\n")
    elif kind == "no line is a link":
        own.write_text("just some words\nNotes | ftp://pc.example.ts.net/\n")
    return own


@pytest.mark.parametrize(
    ("kind", "why"),
    [
        ("a folder", "it is not a file"),
        ("not text", "it is not plain text"),
        ("too large", "it is larger than 64 KB"),
        ("empty", "it has no links in it"),
        ("comments only", "it has no links in it"),
        ("no line is a link", "none of its lines is a link"),
    ],
)
def test_an_unusable_own_list_falls_back_to_the_shipped_one_and_says_so(
    tmp_path: Path, kind: str, why: str
) -> None:
    own = _unusable(tmp_path, kind)
    html = _page(_client(tmp_path, own))
    assert _cards(html) == SHIPPED
    assert _notices(html) == [
        f"Your list at {own} was not used: {why}. This is the shipped list instead."
    ]


def test_an_own_list_that_cannot_be_opened_falls_back(tmp_path: Path) -> None:
    own = tmp_path / "links.conf"
    own.write_text("Notes | https://pc.example.ts.net/\n")
    own.chmod(0)
    try:
        if own.read_bytes():  # running as root: the file opens anyway
            pytest.skip("file modes do not bind this user")
    except PermissionError:
        pass
    try:
        listed = links.load(DEFAULT_LINKS, own)
    finally:
        own.chmod(0o600)
    assert [(link.name, link.url) for link in listed.links] == SHIPPED
    assert listed.problem == "it could not be opened"


def test_a_bad_line_is_skipped_and_named_and_the_rest_still_show(tmp_path: Path) -> None:
    own = tmp_path / "links.conf"
    own.write_text(
        "# my pages\n"
        "Notes | https://pc.example.ts.net:9001/\n"
        "Broken line with no address\n"
        "\n"
        "Photos | https://pc.example.ts.net:9003/ | family\n"
    )
    html = _page(_client(tmp_path, own))
    assert _cards(html) == [
        ("Notes", "https://pc.example.ts.net:9001/"),
        ("Photos", "https://pc.example.ts.net:9003/"),
    ]
    assert _notices(html) == [
        f"Your list at {own} has 1 line that could not be used. "
        "Line 3: it has no address after the name."
    ]


def test_many_bad_lines_are_counted_not_all_spelled_out(tmp_path: Path) -> None:
    own = tmp_path / "links.conf"
    own.write_text("Notes | https://pc.example.ts.net/\n" + "nope\n" * 5)
    (notice,) = _notices(_page(_client(tmp_path, own)))
    assert "has 5 lines that could not be used" in notice
    assert "Line 2:" in notice and "Line 4:" in notice and "Line 5:" not in notice
    assert notice.endswith(" And 2 more.")


def test_a_missing_shipped_list_is_said_plainly_and_nothing_crashes(tmp_path: Path) -> None:
    html = _page(_client(tmp_path, shipped=tmp_path / "gone.conf"))
    assert _cards(html) == []
    assert _notices(html) == ["The shipped list could not be read: it is missing."]
    assert "No links to show." in html


def test_the_own_list_setting(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.delenv("HIVE_GATEWAY_LINKS", raising=False)
    settings = GatewaySettings.from_env()
    assert settings.links_own == tmp_path / ".config/hive/links.conf"
    assert settings.links_shipped == DEFAULT_LINKS
    monkeypatch.setenv("HIVE_GATEWAY_LINKS", "off")
    assert GatewaySettings.from_env().links_own is None
    monkeypatch.setenv("HIVE_GATEWAY_LINKS", str(tmp_path / "mine.conf"))
    assert GatewaySettings.from_env().links_own == tmp_path / "mine.conf"
    assert GatewaySettings().links_own is None  # a test desk never reads the PC's own list


def test_the_own_list_is_named_from_the_home_folder(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path))
    own = tmp_path / ".config" / "hive" / "links.conf"
    assert links.load(DEFAULT_LINKS, own).own_path == "~/.config/hive/links.conf"


# ---- one line of the list --------------------------------------------------------------------


def test_a_line_is_a_name_an_address_and_maybe_a_note() -> None:
    found, skipped = links.parse(
        "  # a comment\n"
        "\n"
        "Notes|https://pc.example.ts.net:9001/\n"
        "  Photos   |   https://pc.example.ts.net:9003/album?year=2026   |  family | friends \n"
        "Old box | http://192.168.1.20:8080/admin\n"
    )
    assert not skipped
    assert found == (
        links.Link("Notes", "https://pc.example.ts.net:9001/"),
        links.Link("Photos", "https://pc.example.ts.net:9003/album?year=2026", "family | friends"),
        links.Link("Old box", "http://192.168.1.20:8080/admin"),
    )


@pytest.mark.parametrize(
    ("line", "why"),
    [
        ("Notes", "it has no address after the name"),
        ("Notes |", "it has no address after the name"),
        ("| https://pc.example.ts.net/", "it has no name"),
        ("Notes | pc.example.ts.net:9001", "the address does not start with https:// or http://"),
        ("Notes | javascript:alert(1)", "the address does not start with https:// or http://"),
        ("Notes | ftp://pc.example.ts.net/", "the address does not start with https:// or http://"),
        ("Notes | https://", "the address has no host name"),
        ("Notes | https://:9001/", "the address has no host name"),
        ("Notes | https://pc.example.ts.net:99999/", "the address is not a web address"),
        ("Notes | https://pc.example.ts.net:port/", "the address is not a web address"),
        ("Notes | https://me:secret@pc.example.ts.net/", "the address has a sign-in name in it"),
        (
            "Notes | https://pc.example.ts.net/a b",
            "the address has a space or an unusual character in it",
        ),
        (
            "Notes | https://pc.example.ts.net/\x7f",
            "the address has a space or an unusual character in it",
        ),
        ("N" * 61 + " | https://pc.example.ts.net/", "the name is longer than 60 characters"),
        (
            "Notes | https://pc.example.ts.net/ | " + "n" * 121,
            "the note is longer than 120 characters",
        ),
        (
            "Notes | https://pc.example.ts.net/" + "a" * 300,
            "the address is longer than 300 characters",
        ),
        ("No\x07tes | https://pc.example.ts.net/", "it has an unusual character in it"),
    ],
)
def test_a_line_that_is_not_a_link_is_skipped_with_a_reason(line: str, why: str) -> None:
    found, skipped = links.parse(f"Good | https://pc.example.ts.net/\n{line}\n")
    assert found == (links.Link("Good", "https://pc.example.ts.net/"),)
    assert skipped == (links.Skipped(2, why),)


def test_a_list_holds_a_bounded_number_of_links() -> None:
    text = "".join(f"Page {i} | https://pc.example.ts.net:{9000 + i}/\n" for i in range(45))
    found, skipped = links.parse(text)
    assert len(found) == links.MAX_LINKS == 40
    assert [s.line for s in skipped] == [41, 42, 43, 44, 45]
    assert skipped[0].why == "the list already holds 40 links"


@pytest.mark.parametrize(
    ("url", "shown"),
    [
        ("https://pc.example.ts.net/", ("pc.example.ts.net", "")),
        ("https://pc.example.ts.net", ("pc.example.ts.net", "")),
        ("https://pc.example.ts.net:8444/", ("pc.example.ts.net", ":8444")),
        ("https://pc.example.ts.net:8444/a/b?c=1#d", ("pc.example.ts.net", ":8444/a/b?c=1#d")),
        ("https://pc.example.ts.net/?c=1", ("pc.example.ts.net", "/?c=1")),
        ("http://192.168.1.20:8080/admin", ("http://192.168.1.20", ":8080/admin")),
        ("https://[fd7a::1]:8444/", ("[fd7a::1]", ":8444")),
        ("https://[fd7a::1]/", ("[fd7a::1]", "")),
    ],
)
def test_the_address_as_shown(url: str, shown: tuple[str, str]) -> None:
    (link,), skipped = links.parse(f"Page | {url}\n")
    assert not skipped
    assert link.shown == shown
    assert link.url == url  # the link itself goes where the line says, unchanged


def test_names_notes_and_addresses_are_escaped_on_the_page() -> None:
    address = "https://pc.example.ts.net/?q=\"'><b>&x=1"
    found, skipped = links.parse(f"<script>alert(1)</script> | {address} | a <i>note</i> & more\n")
    assert not skipped
    html = pages.render_links(links.LinkList(found), pages.Ctx("t"))
    main = html.split("<main>", 1)[1].split("</main>", 1)[0]
    assert "<script" not in main and "<i>" not in main
    assert "&lt;script&gt;alert(1)&lt;/script&gt;" in main
    assert 'href="https://pc.example.ts.net/?q=&quot;&#x27;&gt;&lt;b&gt;&amp;x=1"' in main
    assert "a &lt;i&gt;note&lt;/i&gt; &amp; more" in main


# ---- the page asks for nothing -----------------------------------------------------------------


def test_the_page_makes_no_outbound_request(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Serving the page opens no connection and looks up no name: the addresses are only
    listed. What is served holds nothing a browser would fetch from them either."""
    client = _client(tmp_path)
    assert _cards(_page(client)) == SHIPPED  # warm: the snapshot is read before the guard
    calls: list[str] = []

    def refuse(name: str):
        def guard(*args: object, **_kw: object) -> None:
            calls.append(f"{name}{args[-1:]!r}")
            raise AssertionError(f"the Links page tried to reach the network: {name}")

        return guard

    monkeypatch.setattr(socket.socket, "connect", refuse("connect"))
    monkeypatch.setattr(socket.socket, "connect_ex", refuse("connect_ex"))
    monkeypatch.setattr(socket, "create_connection", refuse("create_connection"))
    monkeypatch.setattr(socket, "getaddrinfo", refuse("getaddrinfo"))
    monkeypatch.setattr(socket, "gethostbyname", refuse("gethostbyname"))
    html = _page(client)
    assert calls == []
    assert _cards(html) == SHIPPED
    main = html.split("<main>", 1)[1].split("</main>", 1)[0]
    # In the page body an address is a link's target or its text, nothing a browser loads.
    assert not re.search(r"<(img|iframe|script|link|form|video|audio|object|embed|source)\b", main)
    assert " src=" not in main and "ping=" not in main and "url(" not in main
    for _name, url in SHIPPED:
        assert html.count(url) == 1  # once, as that card's href
    # The desk's own script never names the page's links (it runs the same on every page).
    assert "lk__a" not in pages.SCRIPT and "tailfb3900" not in pages.SCRIPT


def test_the_list_module_has_no_way_to_reach_the_network() -> None:
    import sys

    banned = {"socket", "ssl", "subprocess", "asyncio", "httpx", "requests", "http", "urllib3"}
    used = {
        name.split(".")[0]
        for name, mod in vars(links).items()
        if isinstance(mod, type(sys)) and mod is not links
    }
    assert not used & banned, used
    source = Path(links.__file__).read_text()
    assert "urlopen" not in source and "import socket" not in source
