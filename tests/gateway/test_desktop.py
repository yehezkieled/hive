"""The Desktop tab's desk side: the page, the two taps, the set-up websocket and the agent's
link (``docs/desktop/protocol.md`` section 5).

Everything here runs against a fake ``sc.exe`` (a script that answers from a file and records
every call), a fake agent data folder and a mock agent that speaks the link protocol over the
desk's own websocket. No real agent, service or PC is touched.
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import json
import re
import stat
import sys
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import urlencode

import pytest
from fastapi.testclient import TestClient
from starlette.websockets import WebSocketDisconnect

from hive.gateway import desktop, pages
from hive.gateway.actions import Tokens
from hive.gateway.app import create_app
from hive.gateway.desktop import (
    DesktopService,
    Status,
    link_ack,
    link_proof,
    parse_identity,
    parse_pairing_key,
    parse_sc_query,
    parse_status,
)
from hive.gateway.desktoproutes import desktop_csp
from hive.gateway.push import Alert
from hive.gateway.settings import DEFAULT_PORT, GatewaySettings

FIXTURE = Path(__file__).parent.parent / "fixtures" / "gateway" / "fleet-snapshot.v1.json"
VECTORS = Path(__file__).parents[2] / "docs" / "desktop" / "vectors" / "v1.json"
OWNER = "owner@example.test"
HOST = "desk.example.ts.net"
ORIGIN = f"https://{HOST}"
GOOD = {"tailscale-user-login": OWNER, "host": HOST}
WS = {**GOOD, "origin": ORIGIN}
POST = {
    **GOOD,
    "origin": ORIGIN,
    "content-type": "application/x-www-form-urlencoded",
    "accept": "application/json",
}
AGENT = {"host": f"127.0.0.1:{DEFAULT_PORT}"}
CSRF = Tokens(b"d" * 32)
KEY = bytes(range(32))
IDENTITY = "04" + "5a" * 64
# An offer and an answer. Neither may reach a log or a file.
CANARY = "CANARY-4be1"
OFFER = f"v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\ns={CANARY}\r\n"
ANSWER = f"v=0\r\no=- 2 2 IN IP4 100.100.1.2\r\ns={CANARY}-answer\r\n"

FAKE_SC = """#!{python} -I
import json, sys
from pathlib import Path
S = Path({state!r})
with open(S / "sc.log", "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
service = (S / "service").read_text().strip()
if service == "missing":
    print("[SC] EnumQueryServicesStatus:OpenService FAILED 1060:")
    print("The specified service does not exist as an installed service.")
    sys.exit(1060)
if sys.argv[1] == "control" and (S / "arms").exists():
    # the agent goes armed when it hears the arm code
    status = json.loads((S / "status.json").read_text())
    status["state"] = "armed"
    (S / "status.json").write_text(json.dumps(status))
print("SERVICE_NAME: HiveDesktop")
print("        TYPE               : 10  WIN32_OWN_PROCESS")
STATES = {{"running": "4  RUNNING", "stopped": "1  STOPPED"}}
print("        STATE              : " + STATES[service])
"""


@dataclass
class World:
    """A fake agent data folder and a fake ``sc.exe``."""

    root: Path
    state: Path
    sc: Path
    data: Path
    home: Path

    def service(self, word: str) -> None:
        (self.state / "service").write_text(word)

    def status(self, state: str, since: int = 1, fault: str = "", ends: int | None = None) -> None:
        body: dict[str, object] = {"v": 1, "state": state, "since": since, "fault": fault}
        body["version"] = "0.1.0"
        if state in ("live", "ending"):
            body["ends"] = ends if ends is not None else since + 3600
        raw = json.dumps(body)
        (self.root / "public" / "status.json").write_text(raw)
        (self.state / "status.json").write_text(raw)

    def sc_calls(self) -> list[list[str]]:
        log = self.state / "sc.log"
        return [json.loads(ln) for ln in log.read_text().splitlines()] if log.exists() else []

    def audit(self) -> str:
        path = self.data / "desktop-audit.log"
        return path.read_text() if path.exists() else ""

    def settings(self, **kw: object) -> GatewaySettings:
        base: dict[str, object] = {
            "owner_login": OWNER,
            "allowed_hosts": (HOST,),
            "origin": ORIGIN,
            "fm_home": self.home,
            "snapshot_ttl_s": 0,
            "data_dir": self.data,
            "live": False,
            "fleet_up": None,
            "powershell": None,
            "tailscale": None,
            "systemctl": None,
            "quota_axi": None,
            "rate_limits": None,
            "lavish_state": None,
            "lavish_axi": None,
            "herdr": None,
            "desktop": True,
            "desktop_root": self.root,
            "desktop_sc": self.sc,
        }
        base.update(kw)
        return GatewaySettings(**base)  # type: ignore[arg-type]


@pytest.fixture
def world(tmp_path: Path) -> World:
    home = tmp_path / "firstmate"
    (home / "bin").mkdir(parents=True)
    snap = home / "bin" / "fm-fleet-snapshot.sh"
    snap.write_text(f"#!/usr/bin/env bash\ncat '{FIXTURE}'\n")
    snap.chmod(snap.stat().st_mode | stat.S_IXUSR)
    root = tmp_path / "HiveDesktop"
    (root / "public").mkdir(parents=True)
    (root / "pairing").mkdir()
    (root / "pairing" / "pairing.key").write_text(KEY.hex() + "\n")
    (root / "public" / "identity.pub").write_text(IDENTITY + "\n")
    state = tmp_path / "sc-state"
    state.mkdir()
    sc = tmp_path / "sc"
    sc.write_text(FAKE_SC.format(python=sys.executable, state=str(state)))
    sc.chmod(sc.stat().st_mode | stat.S_IXUSR)
    w = World(root, state, sc, tmp_path / "data", home)
    w.service("running")
    w.status("idle")
    (state / "arms").write_text("")
    return w


@pytest.fixture
def make(world: World) -> Iterator[Callable[..., object]]:
    @contextmanager
    def _make(settings: GatewaySettings | None = None, **svc: object) -> Iterator[TestClient]:
        s = settings or world.settings()
        desk = DesktopService(s, **svc) if s.desktop else None  # type: ignore[arg-type]
        app = create_app(s, tokens=CSRF, desk=desk)
        with TestClient(app, client=("127.0.0.1", 5000)) as c:
            c.desk = desk  # type: ignore[attr-defined]
            yield c

    yield _make


@pytest.fixture
def client(make: Callable[..., object]) -> Iterator[TestClient]:
    with make() as c:  # type: ignore[attr-defined]
        yield c


def act(c: TestClient, headers: dict[str, str] = POST, **fields: str):
    data = {"csrf": CSRF.csrf(), "next": "/machine/desktop", **fields}
    return c.post("/act/desktop", content=urlencode(data), headers=headers)


def open_pass(c: TestClient, **fields: str) -> str:
    fields = fields or {"op": "open", "tile": "6"}
    first = act(c, **fields)
    assert first.status_code == 200, first.text
    body = first.json()
    assert body["confirm"] is True and "pass" not in body
    second = act(c, **fields, step=body["step"], rid=body["rid"])
    assert second.status_code == 200, second.text
    return second.json()["pass"]


def wait_for(pred: Callable[[], bool], timeout: float = 5.0) -> None:
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if pred():
            return
        time.sleep(0.05)
    raise AssertionError("condition never held")


@contextmanager
def agent(c: TestClient, key: bytes = KEY) -> Iterator[object]:
    """The mock agent's net helper: the link, proved with the pairing key."""
    with c.websocket_connect("/machine/desktop/agent", headers=AGENT) as ws:
        challenge = ws.receive_json()
        assert set(challenge) == {"t", "nonce"} and challenge["t"] == "challenge"
        desk_nonce = bytes.fromhex(challenge["nonce"])
        mine = bytes(range(100, 132))
        proof = link_proof(key, desk_nonce, mine)
        ws.send_text(json.dumps({"t": "hello", "v": 1, "nonce": mine.hex(), "proof": proof.hex()}))
        ok = ws.receive_json()
        assert ok == {"t": "ok", "ack": link_ack(key, desk_nonce, mine).hex()}
        yield ws


def until(ws, pred: Callable[[dict], bool], limit: int = 20) -> dict:
    for _ in range(limit):
        msg = ws.receive_json()
        if pred(msg):
            return msg
    raise AssertionError("message never came")


# ---- what the desk reads -------------------------------------------------------------------


def test_status_json_is_read_strictly() -> None:
    good = b'{"v":1,"state":"idle","since":5,"fault":"","version":"0.1.0"}'
    assert parse_status(good) == Status("running", "idle", 5, 0, "", "0.1.0")
    live = b'{"v":1,"state":"live","since":5,"ends":99,"fault":"","version":"0.1.0"}'
    assert parse_status(live) == Status("running", "live", 5, 99, "", "0.1.0")
    fault = b'{"v":1,"state":"fault","since":5,"fault":"encoder","version":"1"}'
    assert parse_status(fault).fault == "encoder"  # type: ignore[union-attr]
    for bad in (
        b"",
        b"[]",
        b'{"v":2,"state":"idle","since":5,"fault":"","version":"0.1.0"}',
        b'{"v":true,"state":"idle","since":5,"fault":"","version":"0.1.0"}',
        b'{"v":1,"state":"asleep","since":5,"fault":"","version":"0.1.0"}',
        b'{"v":1,"state":"idle","since":-1,"fault":"","version":"0.1.0"}',
        b'{"v":1,"state":"idle","since":5,"fault":"gremlins","version":"0.1.0"}',
        b'{"v":1,"state":"idle","since":5,"fault":"","version":"0.1.0","x":1}',
        b'{"v":1,"state":"idle","since":5,"fault":""}',
        b'{"v":1,"state":"live","since":5,"fault":"","version":"0.1.0"}',  # live needs ends
        b'{"v":1,"state":"idle","since":5,"ends":9,"fault":"","version":"0.1.0"}',
        b'{"v":1,"v":1,"state":"idle","since":5,"fault":"","version":"0.1.0"}',
        b'{"v":1,"state":"idle","since":5,"fault":"","version":"<b>"}',
        b'{"v":1,"state":"idle","since":5,"fault":"","version":"' + b"1" * 1100 + b'"}',
    ):
        assert parse_status(bad) is None, bad


def test_sc_query_and_the_keys_are_read_strictly() -> None:
    assert parse_sc_query("        STATE              : 4  RUNNING") == "running"
    assert parse_sc_query("        STATE              : 1  STOPPED") == "stopped"
    assert parse_sc_query("        STATE              : 3  STOP_PENDING") == "unknown"
    assert parse_sc_query("[SC] OpenService FAILED 1060:") == "missing"
    assert parse_sc_query("") == "unknown"
    assert parse_identity(IDENTITY + "\n") == IDENTITY
    assert parse_identity(IDENTITY.upper().replace("X", "x") + "\r\n") == IDENTITY
    assert parse_identity(IDENTITY) is None  # the line end is part of the format
    assert parse_identity("03" + "5a" * 64 + "\n") is None
    # 64 hex digits, as the agent writes and reads it (key_from_text in the Rust crates)
    assert parse_pairing_key(KEY.hex().encode()) == KEY
    assert parse_pairing_key(KEY.hex().upper().encode() + b"\r\n") == KEY
    assert parse_pairing_key(b"  " + KEY.hex().encode() + b"\n") == KEY
    assert parse_pairing_key(KEY) is None  # 32 raw bytes is not the file's format
    assert parse_pairing_key(KEY.hex()[:62].encode()) is None
    assert parse_pairing_key(KEY.hex().encode() + b"00") is None
    assert parse_pairing_key(b"short") is None
    assert parse_pairing_key("é".encode() * 32) is None


def test_the_link_proof_matches_the_vectors() -> None:
    v = json.loads(VECTORS.read_text())["link"]
    key, desk_nonce, agent_nonce = (
        bytes.fromhex(v[k]) for k in ("pairing_key", "desk_nonce", "agent_nonce")
    )
    assert link_proof(key, desk_nonce, agent_nonce).hex() == v["proof"]
    assert link_ack(key, desk_nonce, agent_nonce).hex() == v["ack"]


# ---- switched off --------------------------------------------------------------------------


def test_switched_off_offers_nothing(make: Callable[..., object], world: World) -> None:
    with make(world.settings(desktop=False)) as c:  # type: ignore[attr-defined]
        page = c.get("/machine/desktop", headers=GOOD)
        assert page.status_code == 200 and "switched off" in page.text
        main = page.text.split("<main>", 1)[1].split("</main>", 1)[0]
        assert "data-op" not in main and "HiveDesktopProto" not in page.text
        assert act(c, op="open", tile="6").status_code == 404
        for path, headers in (("/machine/desktop/ws", WS), ("/machine/desktop/agent", AGENT)):
            with pytest.raises(WebSocketDisconnect):
                with c.websocket_connect(path, headers=headers) as ws:
                    ws.receive_text()
    # the Machine page may still read the service's state (`sc query`); nothing may signal it
    assert not [call for call in world.sc_calls() if call[0] != "query"]


def test_the_switch_is_off_by_default(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in ("DESKTOP", "DESKTOP_AUTH", "DESKTOP_ROOT"):
        monkeypatch.delenv(f"HIVE_GATEWAY_{name}", raising=False)
    monkeypatch.setenv("HIVE_GATEWAY_DESKTOP_PAIRING", "/tmp/elsewhere.key")
    assert GatewaySettings.from_env().desktop is False
    monkeypatch.setenv("HIVE_GATEWAY_DESKTOP", "on")
    s = GatewaySettings.from_env()
    assert s.desktop is True and s.desktop_dev is False
    assert s.desktop_pairing_key == Path("/mnt/c/ProgramData/HiveDesktop/pairing/pairing.key")


def test_the_no_passkey_profile_never_runs_on_the_desk_port(world: World) -> None:
    with pytest.raises(ValueError, match="dev-none"):
        create_app(world.settings(desktop_dev=True))
    create_app(world.settings(desktop_dev=True, port=18480))


# ---- the page ------------------------------------------------------------------------------


def test_the_page_is_owner_only_never_framed_and_runs_only_its_pinned_script(
    client: TestClient,
) -> None:
    assert client.get("/machine/desktop").status_code == 403
    assert (
        client.get("/machine/desktop", headers={**GOOD, "host": "evil.example"}).status_code == 403
    )
    res = client.get("/machine/desktop", headers=GOOD)
    assert res.status_code == 200
    csp = res.headers["content-security-policy"]
    assert csp == desktop_csp(ORIGIN)
    assert "frame-ancestors 'none'" in csp and res.headers["x-frame-options"] == "DENY"
    assert (
        f"connect-src 'self' wss://{HOST};" in csp
        and "'self';" not in csp.split("script-src")[1].split(";")[0]
    )
    # every inline script on the page is one the policy names by hash
    scripts = re.findall(r"<script>(.*?)</script>", res.text, re.S)
    assert len(scripts) == 2
    for body in scripts:
        digest = base64.b64encode(hashlib.sha256(body.encode()).digest()).decode()
        assert f"'sha256-{digest}'" in csp
    assert "<script src" not in res.text  # nothing vendored, nothing from outside
    # other pages keep the desk's own policy
    other = client.get("/machine", headers=GOOD).headers["content-security-policy"]
    assert (
        pages.DESKTOP_SCRIPT_CSP_HASH not in other
        and "x-frame-options" not in client.get("/machine", headers=GOOD).headers
    )


def test_the_page_draws_six_tiles_and_the_pinned_identity(client: TestClient) -> None:
    html = client.get("/machine/desktop", headers=GOOD).text
    main = html.split("<main>", 1)[1].split("</main>", 1)[0]
    assert main.count("<button class=tile ") == 6 and " disabled>" not in main
    assert f"data-identity='{IDENTITY}'" in main and "data-dev=0" in main
    assert "data-ranges" not in main
    assert "DEV: no passkey" in main and "id=dsk-dev hidden" in main
    assert "Turn the desktop off" in main and "Set up this device" not in main


@pytest.mark.parametrize(
    ("service", "state", "says", "tiles"),
    [
        ("missing", "idle", "not installed", False),
        ("stopped", "idle", "not running", False),
        ("running", "off", "turned off at the PC", False),
        ("running", "enrol", "Set up this device", False),
        ("running", "live", "Someone is on the desktop now", True),
        ("running", "fault", "could not start its video encoder", True),
    ],
)
def test_the_page_says_what_the_agent_is_doing(
    make: Callable[..., object], world: World, service: str, state: str, says: str, tiles: bool
) -> None:
    world.service(service)
    world.status(state, fault="encoder" if state == "fault" else "")
    with make() as c:  # type: ignore[attr-defined]
        main = c.get("/machine/desktop", headers=GOOD).text.split("<main>", 1)[1]
    assert says in main
    assert (main.count(" disabled>") == 0) is tiles


def test_without_the_identity_key_nothing_opens(client: TestClient, world: World) -> None:
    (world.root / "public" / "identity.pub").unlink()
    main = client.get("/machine/desktop", headers=GOOD).text.split("<main>", 1)[1]
    assert "identity key" in main and main.count(" disabled>") == 6
    res = act(client, op="open", tile="6")
    assert res.status_code == 503 and "identity key" in res.json()["message"]


def test_the_dev_profile_says_so(make: Callable[..., object], world: World) -> None:
    with make(world.settings(desktop_dev=True, port=18480)) as c:  # type: ignore[attr-defined]
        main = c.get("/machine/desktop", headers=GOOD).text.split("<main>", 1)[1]
    assert "data-dev=1" in main and "id=dsk-dev>DEV: no passkey" in main


def test_an_sc_that_cannot_start_reads_as_unknown(
    make: Callable[..., object], world: World
) -> None:
    assert asyncio.run(desktop.run_command([str(world.state / "no-such-sc")], 1.0)) == (-1, "")
    broken = world.state / "sc-broken"
    broken.write_text("not a program")
    broken.chmod(0o700)
    with make(world.settings(desktop_sc=broken)) as c:  # type: ignore[attr-defined]
        page = c.get("/machine/desktop", headers=GOOD)
        assert page.status_code == 200 and "data-state='unknown'" in page.text
        res = act(c, op="open", tile="6")
        assert res.status_code != 500 and "could not read" in res.json()["message"]


# ---- the two taps ----------------------------------------------------------------------------


def test_two_taps_give_a_pass_and_arm_the_agent(client: TestClient, world: World) -> None:
    first = act(client, op="open", tile="2")
    body = first.json()
    assert first.status_code == 200 and body["confirm"] is True
    assert re.fullmatch(r"web-[0-9a-f]{16}", body["rid"]) and "passkey" in body["detail"]
    assert ["control", "HiveDesktop", "200"] not in world.sc_calls()  # a first tap arms nothing
    second = act(client, op="open", tile="2", step=body["step"], rid=body["rid"])
    assert second.status_code == 200
    token = second.json()["pass"]
    assert len(token) >= 40
    # the arm is audited once sc has exited, after sc.log is written: wait on the audit
    wait_for(lambda: "event=arm" in world.audit())
    assert ["control", "HiveDesktop", "200"] in world.sc_calls()
    audit = world.audit()
    assert "event=confirm" in audit and "event=grant" in audit and "tile=admin-powershell" in audit
    assert "event=arm result=sent" in audit
    assert token not in audit and body["step"] not in audit
    assert (world.data / "desktop-audit.log").stat().st_mode & 0o777 == 0o600


def test_a_confirm_is_bound_to_its_tile_and_used_once(client: TestClient, world: World) -> None:
    body = act(client, op="open", tile="2").json()
    # the step for Admin PowerShell does not open the whole screen
    other = act(client, op="open", tile="6", step=body["step"], rid=body["rid"])
    assert other.json().get("confirm") is True and "pass" not in other.json()
    ok = act(client, op="open", tile="2", step=body["step"], rid=body["rid"])
    assert "pass" in ok.json()
    again = act(client, op="open", tile="2", step=body["step"], rid=body["rid"])
    assert again.json().get("confirm") is True and "pass" not in again.json()


def test_the_app_tile_carries_its_place_in_the_list(client: TestClient) -> None:
    body = act(client, op="open", tile="5", arg="3").json()
    # the confirm for the fourth app does not open the fifth
    wrong = act(client, op="open", tile="5", arg="4", step=body["step"], rid=body["rid"])
    assert wrong.json().get("confirm") is True and "pass" not in wrong.json()
    assert "pass" in open_pass_json(client, op="open", tile="5", arg="3")
    assert "pass" in open_pass_json(client, op="open", tile="5", arg="15")


def open_pass_json(c: TestClient, **fields: str) -> dict:
    body = act(c, **fields).json()
    return act(c, **fields, step=body["step"], rid=body["rid"]).json()


@pytest.mark.parametrize(
    "fields",
    [
        {},
        {"op": "launch", "tile": "6"},
        {"op": "open"},
        {"op": "open", "tile": "7"},
        {"op": "open", "tile": "0"},
        {"op": "open", "tile": "6", "arg": "1"},
        {"op": "open", "tile": "5"},
        {"op": "open", "tile": "5", "arg": "16"},
        {"op": "open", "tile": "5", "arg": "-1"},
        {"op": "off", "tile": "6"},
        {"op": "enrol", "arg": "0"},
    ],
)
def test_anything_else_is_refused(client: TestClient, world: World, fields: dict) -> None:
    res = act(client, **fields)
    assert res.status_code == 400 and res.json()["ok"] is False
    assert ["control", "HiveDesktop", "200"] not in world.sc_calls()


def test_a_tap_needs_the_page_script_and_the_csrf_token(client: TestClient) -> None:
    plain = {k: v for k, v in POST.items() if k != "accept"}
    res = act(client, headers=plain, op="open", tile="6")
    assert res.status_code == 400 and "page script" in res.text
    bad = client.post(
        "/act/desktop",
        content=urlencode({"csrf": "nope", "op": "open", "tile": "6"}),
        headers=POST,
    )
    assert bad.status_code == 403


@pytest.mark.parametrize(
    ("service", "state", "op", "code", "word"),
    [
        ("missing", "idle", "open", 409, "not installed"),
        ("stopped", "idle", "open", 409, "not running"),
        ("running", "off", "open", 409, "Only the PC can turn it on"),
        ("running", "enrol", "open", 409, "setting up a device"),
        ("running", "idle", "enrol", 409, "hive-desktop.exe enrol"),
        ("running", "off", "enrol", 409, "Only the PC can turn it on"),
    ],
)
def test_the_agents_state_refuses_what_it_cannot_do(
    make: Callable[..., object],
    world: World,
    service: str,
    state: str,
    op: str,
    code: int,
    word: str,
) -> None:
    world.service(service)
    world.status(state)
    with make() as c:  # type: ignore[attr-defined]
        fields = {"op": op, "tile": "6"} if op == "open" else {"op": op}
        res = act(c, **fields)
    assert res.status_code == code and word in res.json()["message"]
    assert ["control", "HiveDesktop", "200"] not in world.sc_calls()


def test_enrolment_starts_at_the_pc_and_is_not_armed_by_the_desk(
    make: Callable[..., object], world: World
) -> None:
    world.status("enrol")
    with make() as c:  # type: ignore[attr-defined]
        token = open_pass(c, op="enrol")
        assert token
        time.sleep(0.3)
    assert ["control", "HiveDesktop", "200"] not in world.sc_calls()


def test_an_unreadable_status_while_running_is_unknown_and_opens_nothing(
    client: TestClient, world: World
) -> None:
    (world.root / "public" / "status.json").write_text("{not json")
    res = act(client, op="open", tile="6")
    assert res.status_code == 503 and "could not read" in res.json()["message"]


def test_opens_are_limited_across_restarts(make: Callable[..., object], world: World) -> None:
    s = world.settings()
    with make(s, open_limit=2) as c:  # type: ignore[attr-defined]
        open_pass(c)
        open_pass(c)
    with make(s, open_limit=2) as c:  # type: ignore[attr-defined]
        body = act(c, op="open", tile="6").json()
        res = act(c, op="open", tile="6", step=body["step"], rid=body["rid"])
    assert res.status_code == 429 and "Try again in" in res.json()["message"]


# ---- the page's websocket and the agent's link --------------------------------------------------


def test_the_offer_reaches_the_agent_and_the_answer_reaches_the_page(
    client: TestClient, world: World
) -> None:
    token = open_pass(client)
    with agent(client) as net, client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
        ws.send_json({"t": "attach", "pass": token})
        assert ws.receive_json() == {"t": "go"}
        ws.send_json({"t": "offer", "sdp": OFFER})
        offer = net.receive_json()
        assert set(offer) == {"t", "id", "sdp"} and offer["sdp"] == OFFER
        assert re.fullmatch(r"[0-9a-f]{16}", offer["id"])
        net.send_json({"t": "answer", "id": offer["id"], "sdp": ANSWER})
        assert ws.receive_json() == {"t": "answer", "sdp": ANSWER}
    audit = world.audit()
    assert "event=offer" in audit and "result=up" in audit
    assert CANARY not in audit and token not in audit


def test_the_page_waits_for_the_agent_to_link(client: TestClient) -> None:
    token = open_pass(client)
    with client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
        ws.send_json({"t": "attach", "pass": token})
        assert ws.receive_json() == {"t": "wait"}
        with agent(client) as net:
            assert ws.receive_json() == {"t": "go"}
            ws.send_json({"t": "offer", "sdp": OFFER})
            offer = net.receive_json()
            net.send_json({"t": "refuse", "id": offer["id"], "reason": "busy"})
            end = ws.receive_json()
    assert end["t"] == "end" and end["reason"] == "busy" and "signing off" in end["text"]


def test_no_agent_means_agent_timeout(client: TestClient, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(desktop, "LINK_WAIT_S", 0.3)
    token = open_pass(client)
    with client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
        ws.send_json({"t": "attach", "pass": token})
        assert ws.receive_json() == {"t": "wait"}
        end = ws.receive_json()
        assert end["reason"] == "agent-timeout"
        with pytest.raises(WebSocketDisconnect) as closed:
            ws.receive_json()
    assert closed.value.code == 4000


def test_a_silent_agent_means_agent_timeout(
    client: TestClient, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(desktop, "ANSWER_WAIT_S", 0.3)
    token = open_pass(client)
    with agent(client) as net, client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
        ws.send_json({"t": "attach", "pass": token})
        ws.receive_json()
        ws.send_json({"t": "offer", "sdp": OFFER})
        offer = net.receive_json()
        assert ws.receive_json()["reason"] == "agent-timeout"
        # a late answer is dropped, and the link stays up
        net.send_json({"t": "answer", "id": offer["id"], "sdp": ANSWER})
        net.send_json({"t": "poke"})


@pytest.mark.parametrize(
    "hello",
    [
        None,
        "not json",
        {"t": "attach"},
        {"t": "attach", "pass": "nope"},
        {"t": "attach", "pass": "x", "extra": 1},
        {"t": "offer", "sdp": OFFER},
    ],
)
def test_a_page_without_its_pass_gets_nothing(client: TestClient, hello: object) -> None:
    with client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
        if hello is not None:
            ws.send_text(hello if isinstance(hello, str) else json.dumps(hello))
        else:
            ws.send_text("")
        end = ws.receive_json()
        assert end["t"] == "end" and end["reason"] in ("attach", "step-up")
        with pytest.raises(WebSocketDisconnect) as closed:
            ws.receive_json()
    assert closed.value.code == 4401


def test_one_page_at_a_time_holds_a_pass(client: TestClient) -> None:
    token = open_pass(client)
    with agent(client), client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
        ws.send_json({"t": "attach", "pass": token})
        assert ws.receive_json() == {"t": "go"}
        with client.websocket_connect("/machine/desktop/ws", headers=WS) as other:
            other.send_json({"t": "attach", "pass": token})
            assert other.receive_json()["reason"] == "in-use"
            with pytest.raises(WebSocketDisconnect) as closed:
                other.receive_json()
        assert closed.value.code == 4409


def test_only_the_owners_desk_page_may_open_the_websocket(client: TestClient) -> None:
    for headers in (
        GOOD,  # no Origin: not a browser page
        {**WS, "origin": "https://evil.example"},
        {**WS, "tailscale-user-login": "someone@else.test"},
        {"origin": ORIGIN, "host": HOST},
    ):
        with pytest.raises(WebSocketDisconnect):
            with client.websocket_connect("/machine/desktop/ws", headers=headers) as ws:
                ws.receive_text()


@pytest.mark.parametrize(
    "headers",
    [
        {**AGENT, "origin": "http://127.0.0.1:8446"},
        {**AGENT, "tailscale-user-login": OWNER},
        {"host": HOST},
        {"host": "127.0.0.1:9999"},
    ],
)
def test_the_agents_link_is_loopback_only_and_never_a_browser(
    client: TestClient, headers: dict
) -> None:
    with pytest.raises(WebSocketDisconnect):
        with client.websocket_connect("/machine/desktop/agent", headers=headers) as ws:
            ws.receive_text()


def test_the_agents_link_from_another_peer_is_refused(
    make: Callable[..., object], world: World
) -> None:
    s = world.settings()
    desk = DesktopService(s)
    app = create_app(s, tokens=CSRF, desk=desk)
    with TestClient(app, client=("100.100.9.9", 5000)) as c:
        with pytest.raises(WebSocketDisconnect):
            with c.websocket_connect("/machine/desktop/agent", headers=AGENT) as ws:
                ws.receive_text()


def test_a_wrong_proof_never_links(client: TestClient, world: World) -> None:
    with pytest.raises((WebSocketDisconnect, AssertionError)):
        with agent(client, key=b"\x01" * 32):
            pass
    assert "result=refused" in world.audit()
    assert client.desk._link is None  # type: ignore[attr-defined]


@pytest.mark.parametrize(
    "msg",
    [
        {"t": "hello", "v": 1, "nonce": "00" * 32},
        {"t": "hello", "v": 2, "nonce": "00" * 32, "proof": "00" * 32},
        {"t": "hello", "v": 1, "nonce": "00" * 31, "proof": "00" * 32},
        {"t": "hello", "v": 1, "nonce": "00" * 32, "proof": "00" * 32, "x": 1},
    ],
)
def test_a_malformed_hello_never_links(client: TestClient, msg: dict) -> None:
    with client.websocket_connect("/machine/desktop/agent", headers=AGENT) as ws:
        ws.receive_json()
        ws.send_text(json.dumps(msg))
        with pytest.raises(WebSocketDisconnect):
            ws.receive_text()


@pytest.mark.parametrize(
    "bad",
    [
        {"t": "hi"},
        {"t": "poke", "x": 1},
        {"t": "answer", "id": "00" * 8},
        {"t": "answer", "id": "xyz", "sdp": "v=0"},
        {"t": "refuse", "id": "00" * 8, "reason": "tired"},
        "[]",
        {"t": "answer", "id": "00" * 8, "sdp": "a" * (40 * 1024)},
    ],
)
def test_the_link_closes_on_anything_unknown(client: TestClient, bad: object) -> None:
    with agent(client) as net:
        net.send_text(bad if isinstance(bad, str) else json.dumps(bad))
        with pytest.raises(WebSocketDisconnect):
            net.receive_text()
    assert client.desk._link is None  # type: ignore[attr-defined]


def test_a_newer_link_replaces_the_older(client: TestClient) -> None:
    with agent(client) as old:
        first = client.desk._link  # type: ignore[attr-defined]
        with agent(client):
            assert client.desk._link is not first  # type: ignore[attr-defined]
            with pytest.raises(WebSocketDisconnect):
                old.receive_text()


def test_a_poke_rereads_the_status(client: TestClient, world: World) -> None:
    with agent(client) as net:
        world.status("armed")
        net.send_json({"t": "poke"})
        wait_for(lambda: client.desk.peek().state == "armed")  # type: ignore[attr-defined]


def test_a_slow_reread_after_a_poke_does_not_hold_the_answer(
    make: Callable[..., object], world: World
) -> None:
    slow = False

    async def runner(argv: list[str], timeout: float) -> tuple[int, str]:
        if slow and argv[1] == "query":
            await asyncio.sleep(3)
        return await desktop.run_command(argv, timeout)

    with make(runner=runner) as c:  # type: ignore[attr-defined]
        token = open_pass(c)
        with agent(c) as net, c.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
            ws.send_json({"t": "attach", "pass": token})
            assert ws.receive_json() == {"t": "go"}
            ws.send_json({"t": "offer", "sdp": OFFER})
            offer = net.receive_json()
            slow = True
            began = time.monotonic()
            net.send_json({"t": "poke"})
            net.send_json({"t": "answer", "id": offer["id"], "sdp": ANSWER})
            assert ws.receive_json() == {"t": "answer", "sdp": ANSWER}
            assert time.monotonic() - began < 2


def test_many_attaches_with_one_pass_are_not_counted(client: TestClient) -> None:
    token = open_pass(client)
    with agent(client):
        for _ in range(40):
            with client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
                ws.send_json({"t": "attach", "pass": token})
                assert ws.receive_json() == {"t": "go"}


# ---- the pass's life -----------------------------------------------------------------------------


def test_a_pass_ends_when_the_agent_leaves_its_session(client: TestClient, world: World) -> None:
    token = open_pass(client)
    desk = client.desk  # type: ignore[attr-defined]
    wait_for(lambda: ["control", "HiveDesktop", "200"] in world.sc_calls())
    world.status("live", since=50)
    client.get("/machine/desktop", headers=GOOD)  # a read; the desk re-reads every 5 s too
    wait_for(lambda: desk.peek().state == "live")
    assert desk._passes[token].seen_up
    world.status("idle", since=60)
    desk._service_at = 0  # the sc cache is not what is under test
    client.get("/machine/desktop", headers=GOOD)
    wait_for(lambda: token not in desk._passes)
    with client.websocket_connect("/machine/desktop/ws", headers=WS) as ws:
        ws.send_json({"t": "attach", "pass": token})
        assert ws.receive_json()["reason"] == "step-up"


def test_an_unknown_status_keeps_the_pass(client: TestClient, world: World) -> None:
    token = open_pass(client)
    (world.root / "public" / "status.json").write_text("{")
    client.get("/machine/desktop", headers=GOOD)
    assert token in client.desk._passes  # type: ignore[attr-defined]


# ---- alerts --------------------------------------------------------------------------------------


def test_going_live_and_leaving_live_each_push_once(
    make: Callable[..., object], world: World
) -> None:
    sent: list[Alert] = []

    async def notify(alert: Alert) -> int:
        sent.append(alert)
        return 1

    with make(notify=notify) as c:  # type: ignore[attr-defined]
        desk = c.desk  # type: ignore[attr-defined]
        world.status("live", since=77)
        c.get("/machine/desktop", headers=GOOD)
        wait_for(lambda: len(sent) == 1)
        desk._service_at = 0
        c.get("/machine/desktop", headers=GOOD)  # the same session: no second alert
        world.status("idle", since=90)
        desk._service_at = 0
        c.get("/machine/desktop", headers=GOOD)
        wait_for(lambda: len(sent) == 2)
    assert [a.title for a in sent] == ["Desktop opened", "Desktop closed"]
    assert all(a.url == "/machine/desktop" for a in sent)
    # a desk restart does not alert again for a session it already alerted for
    world.status("live", since=77)
    with make(notify=notify) as c:  # type: ignore[attr-defined]
        c.get("/machine/desktop", headers=GOOD)
        time.sleep(0.2)
    assert len(sent) == 2


def test_one_unreadable_read_does_not_stop_the_desk_following_a_session(
    make: Callable[..., object], world: World, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(desktop, "STATUS_EVERY_S", 0.05)
    sent: list[Alert] = []

    async def notify(alert: Alert) -> int:
        sent.append(alert)
        return 1

    with make(notify=notify) as c:  # type: ignore[attr-defined]
        world.status("live", since=77)
        c.get("/machine/desktop", headers=GOOD)
        wait_for(lambda: len(sent) == 1)
        calls = len(world.sc_calls())
        (world.root / "public" / "status.json").write_text("{")
        wait_for(lambda: len(world.sc_calls()) >= calls + 3)  # read as unknown, more than once
        world.status("idle", since=90)
        wait_for(lambda: len(sent) == 2)  # nobody loaded the page: the poller saw it
        calls = len(world.sc_calls())
        time.sleep(0.4)
        assert len(world.sc_calls()) <= calls + 1  # and stopped once the agent was idle
    assert [a.title for a in sent] == ["Desktop opened", "Desktop closed"]
