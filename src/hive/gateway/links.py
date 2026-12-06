"""The Links page's list: the owner's private pages, each a plain name and its address.

One small file holds the list, one page a line::

    Name | address | optional note

The shipped list is ``deploy/links/links.conf``. A copy at ``~/.config/hive/links.conf``
(``HIVE_GATEWAY_LINKS``) replaces it whole, like ``fleet-up.conf``, so changing an address
is a one-line edit there. The file is read on each page view: no restart.

A line that is not a link is skipped and reported, never fatal. An owner's list that
cannot be read, or that holds no usable line, is set aside for the shipped one, and the
page says so. Nothing here opens, resolves or checks an address: the page only lists them.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlsplit

MAX_BYTES = 64 * 1024  # a list this size is not a list of links
MAX_LINKS = 40
MAX_NAME = 60
MAX_ADDRESS = 300
MAX_NOTE = 120


@dataclass(frozen=True)
class Link:
    name: str
    url: str
    note: str = ""

    @property
    def shown(self) -> tuple[str, str]:
        """The address as the page shows it, in two parts: the host, then the port and the
        rest. ``https://`` and a lone trailing ``/`` are left out; an ``http://`` stays."""
        parts = urlsplit(self.url)
        host, port = parts.netloc, ""
        if parts.port is not None:
            host, _, port = parts.netloc.rpartition(":")
            port = ":" + port
        path = "" if parts.path == "/" and not (parts.query or parts.fragment) else parts.path
        query = "?" + parts.query if parts.query else ""
        fragment = "#" + parts.fragment if parts.fragment else ""
        scheme = "" if parts.scheme == "https" else parts.scheme + "://"
        return scheme + host, port + path + query + fragment


@dataclass(frozen=True)
class Skipped:
    """A line of the list that is not a link: its number in the file, and why."""

    line: int
    why: str


@dataclass(frozen=True)
class LinkList:
    """What the Links page shows: the links, and which list they came from."""

    links: tuple[Link, ...]
    # The owner's own list is the one shown (else the shipped one).
    own: bool = False
    # The owner's list as the page names it ("~/.config/hive/links.conf"); "" when off.
    own_path: str = ""
    # Why the owner's list was set aside for the shipped one; "" when it was not.
    problem: str = ""
    # The lines of the list in use that were skipped.
    skipped: tuple[Skipped, ...] = ()
    # Why the shipped list could not be read; "" when it was not needed or was read.
    shipped_problem: str = ""


def _address(value: str) -> str:
    """Why ``value`` is not an address the page may list; "" when it is one."""
    if len(value) > MAX_ADDRESS:
        return f"the address is longer than {MAX_ADDRESS} characters"
    if not value.isascii() or not value.isprintable() or " " in value:
        return "the address has a space or an unusual character in it"
    if not value.lower().startswith(("https://", "http://")):
        return "the address does not start with https:// or http://"
    try:
        parts = urlsplit(value)
        parts.port  # noqa: B018  (reading it is what checks the port)
    except ValueError:
        return "the address is not a web address"
    if not parts.hostname:
        return "the address has no host name"
    if "@" in parts.netloc:  # a sign-in name or password must never reach the page
        return "the address has a sign-in name in it"
    return ""


def parse(text: str) -> tuple[tuple[Link, ...], tuple[Skipped, ...]]:
    """The links in ``text`` and the lines that are not one. Blank lines and ``#`` comments
    are neither."""
    links: list[Link] = []
    skipped: list[Skipped] = []
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        fields = [f.strip() for f in line.split("|", 2)]
        name = fields[0]
        url = fields[1] if len(fields) > 1 else ""
        note = fields[2] if len(fields) > 2 else ""
        if not name:
            why = "it has no name"
        elif not url:
            why = "it has no address after the name"
        elif len(name) > MAX_NAME:
            why = f"the name is longer than {MAX_NAME} characters"
        elif len(note) > MAX_NOTE:
            why = f"the note is longer than {MAX_NOTE} characters"
        elif not (name + note).isprintable():
            why = "it has an unusual character in it"
        elif len(links) >= MAX_LINKS:
            why = f"the list already holds {MAX_LINKS} links"
        else:
            why = _address(url)
        if why:
            skipped.append(Skipped(number, why))
        else:
            links.append(Link(name, url, note))
    return tuple(links), tuple(skipped)


def _read(path: Path) -> tuple[str | None, str]:
    """The file's text, or None and why it could not be read. A missing file is None, ""."""
    try:
        if not path.exists():
            return None, ""
        if not path.is_file():
            return None, "it is not a file"
        with path.open("rb") as handle:
            raw = handle.read(MAX_BYTES + 1)
    except OSError:
        return None, "it could not be opened"
    if len(raw) > MAX_BYTES:
        return None, f"it is larger than {MAX_BYTES // 1024} KB"
    try:
        return raw.decode("utf-8"), ""
    except UnicodeDecodeError:
        return None, "it is not plain text"


def _display(path: Path) -> str:
    """The path as the page names it: under the home folder it starts with ``~``."""
    try:
        return "~/" + path.relative_to(Path.home()).as_posix()
    except ValueError:
        return str(path)


def load(shipped: Path, own: Path | None) -> LinkList:
    """The owner's list when it has a link in it, else the shipped one and why."""
    own_path = _display(own) if own is not None else ""
    problem = ""
    if own is not None:
        text, problem = _read(own)
        if text is not None:
            links, skipped = parse(text)
            if links:
                return LinkList(links, True, own_path, skipped=skipped)
            problem = "none of its lines is a link" if skipped else "it has no links in it"
    text, why = _read(shipped)
    if text is None:
        return LinkList((), False, own_path, problem, shipped_problem=why or "it is missing")
    links, skipped = parse(text)
    return LinkList(links, False, own_path, problem, skipped)
