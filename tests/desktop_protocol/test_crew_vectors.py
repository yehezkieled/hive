"""The crew channel's test vectors agree with its reference implementation.

``docs/desktop/vectors/crew-v1.json`` is what the supervisor, the crew tool and the desk's
page will be tested against for the byte-exact parts of ``docs/desktop/crew.md``. These tests
rebuild the file from ``crew_reference.py`` and check the published values the way a second
implementation would: by verifying signatures, opening sealed frames and running the
refusals. They also prove that the crew channel left the captain's own vectors alone.
"""

from __future__ import annotations

import json
import random

import pytest

from tests.desktop_protocol import crew_reference as crew
from tests.desktop_protocol import make_crew_vectors, make_vectors
from tests.desktop_protocol import reference as ref


@pytest.fixture(scope="module")
def vectors() -> dict:
    return json.loads(make_crew_vectors.VECTORS.read_text(encoding="utf-8"))


@pytest.fixture(scope="module")
def captain() -> dict:
    return json.loads(make_vectors.VECTORS.read_text(encoding="utf-8"))


# The times used in the message vectors, as the eight bytes they travel as.
NOW = (1796600000000).to_bytes(8, "big").hex()
TAKEN = (1796600012345).to_bytes(8, "big").hex()
GRANT_END = (1796601800000).to_bytes(8, "big").hex()
SESSION_END = (1796603600000).to_bytes(8, "big").hex()
SECURE_END = (1796600300000).to_bytes(8, "big").hex()


def _assertion(entry: dict) -> ref.Assertion:
    return ref.Assertion(
        bytes.fromhex(entry["credential_id"]),
        bytes.fromhex(entry["authenticator_data"]),
        entry["client_data_json"].encode("utf-8"),
        bytes.fromhex(entry["signature"]),
    )


def _credential(vectors: dict) -> ref.Credential:
    return ref.Credential(
        bytes.fromhex(vectors["grant"]["assertion"]["credential_id"]),
        bytes.fromhex(vectors["keys"]["passkey"]["public"]),
    )


def test_committed_file_is_what_the_reference_builds() -> None:
    assert make_crew_vectors.VECTORS.read_text(encoding="utf-8") == make_crew_vectors.render(), (
        "docs/desktop/vectors/crew-v1.json is out of step with "
        "tests/desktop_protocol/crew_reference.py; rebuild it with: "
        "uv run python -m tests.desktop_protocol.make_crew_vectors"
    )


def test_the_captains_own_protocol_is_untouched(vectors: dict, captain: dict) -> None:
    """The crew channel adds numbers; it takes none that the captain's path uses."""
    used = {
        getattr(ref, name)
        for name in (
            "HELLO CHALLENGE ASSERT REFUSE ENROL_KEY ENROL_PROVE DEV_ASSERT KEEPALIVE TOUCH_REQ "
            "TOUCH_ASSERT CLOSE LINK_REPORT SAS READY TOUCH_CHALLENGE TOUCH_RESULT NOTICE END "
            "OFF_DONE ENROL_WAIT ENROL_DONE KEY BUTTON WHEEL TOUCH TILE VIEW TEXT RELEASE MOVE "
            "TOUCH_MOVE SCREEN CURSOR_SHAPE CURSOR_USE TILE_RESULT APPS"
        ).split()
    }
    assert len(used) == 36
    new = {
        value
        for name, value in vars(crew).items()
        if name.startswith(("GRANT_", "CREW_"))
        and isinstance(value, int)
        and name != "GRANT_BODY_LEN"
    }
    assert len(new) == 30 and not new & used
    assert new == {0x16, 0x17, 0x18, 0x28, 0x29, 0x2A, 0x55} | set(range(0x60, 0x6F)) | set(
        range(0x70, 0x78)
    )
    # The same identity key and passkey as v1.json, and its sign-off hash as the session.
    assert vectors["keys"]["agent_identity"] == captain["keys"]["agent_identity"]
    assert vectors["keys"]["passkey"] == captain["keys"]["passkey"]
    assert vectors["grant"]["th"] == captain["signoff"]["th"]
    # No label of the crew channel is, or begins, a label of the captain's protocol.
    old = (ref.LABEL_SIGNOFF, ref.LABEL_TOUCH, ref.LABEL_PROVE, ref.LABEL_LINK, ref.LABEL_LINK_ACK)
    for label in (crew.LABEL_GRANT, crew.LABEL_CREW, crew.LABEL_CREW_PROOF):
        assert label.endswith(b"\x00") and label.count(b"\x00") == 1
        assert not any(label.startswith(o) or o.startswith(label) for o in old)
    assert not set(crew.CREW_KEY_NAMES) & set(ref.KEY_NAMES)
    # The capability bit is the next free one of SCREEN (bits 0 to 3 are taken).
    screen = next(m for m in captain["messages"] if m["name"] == "SCREEN")
    assert crew.CAP_CREW == 0x0010 and not screen["fields"]["caps"] & crew.CAP_CREW


def test_grant_body_layout_is_fixed(vectors: dict) -> None:
    g = vectors["grant"]
    body = bytes.fromhex(g["body"])
    assert len(body) == 1 + 1 + 1 + 1 + 2 + 32 + 65 == crew.GRANT_BODY_LEN == 103
    assert body[:6] == bytes.fromhex("01 03 02 00 001e")
    assert body[6:38] == b"hive-docs-fix.2" + bytes(17)
    assert body[38:].hex() == vectors["keys"]["grant_key"]["public"] == g["fields"]["crew_key"]
    decoded = crew.decode_grant_body(body)
    assert (decoded.tier, decoded.app, decoded.handover, decoded.minutes, decoded.task) == (
        g["fields"]["tier"],
        g["fields"]["app"],
        g["fields"]["handover"],
        g["fields"]["minutes"],
        g["fields"]["task"],
    )
    assert crew.encode_grant_body(decoded) == body


def test_grant_touch_is_accepted_and_covers_every_byte(vectors: dict) -> None:
    g, cfg = vectors["grant"], vectors["config"]
    th, nonce, body = (bytes.fromhex(g[k]) for k in ("th", "grant_nonce", "body"))
    challenge = crew.grant_challenge(th, nonce, body)
    assert challenge.hex() == g["challenge"]
    assert challenge == ref.sha256(b"hive-desktop/1 grant\x00" + th + nonce + body)
    assert g["webauthn_challenge"] == ref.b64url(challenge)
    assert (
        ref.check_assertion(
            _assertion(g["assertion"]), challenge, cfg["origin"], cfg["rp_id"], _credential(vectors)
        )
        == "ok"
    )
    # A grant touch is not an extend or a secure touch, whatever the nonce.
    for purpose in (1, 2, 3):
        assert challenge != ref.touch_challenge(th, purpose, nonce)
    # Changing any one byte of the grant gives another challenge.
    for at in range(len(body)):
        bent = body[:at] + bytes((body[at] ^ 1,)) + body[at + 1 :]
        assert crew.grant_challenge(th, nonce, bent) != challenge
    assert bytes.fromhex(g["grant_req"]) == bytes((0x16,)) + body
    assert bytes.fromhex(g["grant_challenge"]) == bytes((0x28,)) + nonce
    wire = bytes.fromhex(g["grant_assert"])
    assert wire[0] == 0x17 and ref.parse_assertion_body(wire[1:]) == _assertion(g["assertion"])


def test_every_refused_grant_body_is_refused_for_its_reason(vectors: dict) -> None:
    seen = set()
    for case in vectors["refused_grant_bodies"]:
        body = bytes.fromhex(case["body"])
        assert crew.grant_body_verdict(body) == case["why"], case["name"]
        with pytest.raises(ref.ProtocolError):
            crew.decode_grant_body(body)
        seen.add(case["why"])
    assert seen == {"version", "tier", "app", "flags", "minutes", "label", "crew-key", "length"}


def test_a_touch_made_for_something_else_grants_nothing(vectors: dict) -> None:
    g, cfg = vectors["grant"], vectors["config"]
    th = bytes.fromhex(g["th"])
    for case in vectors["refused_grant_touches"]:
        body, nonce = bytes.fromhex(case["body"]), bytes.fromhex(case["grant_nonce"])
        assert crew.grant_body_verdict(body) == "ok", case["name"]
        verdict = ref.check_assertion(
            _assertion(case),
            crew.grant_challenge(th, nonce, body),
            cfg["origin"],
            cfg["rp_id"],
            _credential(vectors),
        )
        assert verdict == case["why"] == "client-data", case["name"]


def test_tier_caps_and_app_rules() -> None:
    key = ref.point_of(ref.private_key_from_seed(b"any key"))
    for tier, cap in crew.TIER_CAP_MINUTES.items():
        app = 0 if tier in crew.ONE_APP_TIERS else crew.APP_NONE
        crew.encode_grant_body(crew.Grant(tier, app, True, cap, "t", key))
        with pytest.raises(ref.ProtocolError):
            crew.encode_grant_body(crew.Grant(tier, app, True, cap + 1, "t", key))
    assert crew.TIER_CAP_MINUTES == {1: 60, 2: 30, 3: 60, 4: 30}
    assert 5 not in crew.TIER_CAP_MINUTES  # tier 5 is a permit at the PC, never a grant
    for label in ("", "has space", "x" * 33, "tab\t", "né"):
        with pytest.raises((ref.ProtocolError, UnicodeEncodeError)):
            crew.encode_grant_body(crew.Grant(1, 0, False, 1, label, key))


def test_crew_transcript_layout_is_fixed(vectors: dict) -> None:
    s, keys = vectors["signon"], vectors["keys"]
    tc = bytes.fromhex(s["transcript"])
    assert len(tc) == 20 + 1 + 16 + 32 + 65 + 32 + 65 + 65 + 65 == crew.TRANSCRIPT_LEN == 361
    assert tc[:20] == b"hive-desktop/1 crew\x00"
    assert tc[20] == 1
    assert tc[21:37].hex() == s["grant_id"]
    assert tc[37:69].hex() == s["crew_nonce"]
    assert tc[69:134].hex() == keys["crew_ephemeral"]["public"]
    assert tc[134:166].hex() == s["server_nonce"]
    assert tc[166:231].hex() == keys["server_ephemeral"]["public"]
    assert tc[231:296].hex() == keys["agent_identity"]["public"]
    assert tc[296:].hex() == keys["grant_key"]["public"]
    assert ref.sha256(tc).hex() == s["tch"]


def test_both_signatures_of_the_sign_on(vectors: dict) -> None:
    s, keys = vectors["signon"], vectors["keys"]
    tc, tch = bytes.fromhex(s["transcript"]), bytes.fromhex(s["tch"])
    identity = bytes.fromhex(keys["agent_identity"]["public"])
    grant_key = bytes.fromhex(keys["grant_key"]["public"])
    # The agent proves itself to the crew tool with the key the page also pins.
    assert ref.verify_raw(identity, tc, bytes.fromhex(s["identity_sig"]))
    assert not ref.verify_raw(grant_key, tc, bytes.fromhex(s["identity_sig"]))
    # The crew tool proves it holds the key the captain's touch named.
    assert bytes.fromhex(s["proof_message"]) == b"hive-desktop/1 crew-proof\x00" + tch
    assert crew.crew_proof_ok(grant_key, tch, bytes.fromhex(s["grant_sig"]))
    for case in s["refused_proofs"]:
        assert not crew.crew_proof_ok(grant_key, tch, bytes.fromhex(case["grant_sig"])), case[
            "name"
        ]
    # Neither signature can stand in for the other.
    assert not crew.crew_proof_ok(identity, tch, bytes.fromhex(s["identity_sig"]))
    assert not ref.verify_raw(grant_key, tc, bytes.fromhex(s["grant_sig"]))


def test_sign_on_messages_decode_to_their_fields(vectors: dict) -> None:
    s, keys = vectors["signon"], vectors["keys"]
    hello = bytes.fromhex(s["crew_hello"])
    assert len(hello) == 99 and hello[:2] == b"\x60\x01"
    crew_nonce, crew_eph = crew.decode_crew_hello(hello)
    assert (crew_nonce.hex(), crew_eph.hex()) == (s["crew_nonce"], keys["crew_ephemeral"]["public"])
    challenge = bytes.fromhex(s["crew_challenge"])
    assert len(challenge) == 179 and challenge[:2] == b"\x61\x01"
    grant_id, server_nonce, server_eph, sig = crew.decode_crew_challenge(challenge)
    assert (grant_id.hex(), server_nonce.hex()) == (s["grant_id"], s["server_nonce"])
    assert server_eph.hex() == keys["server_ephemeral"]["public"]
    assert sig.hex() == s["identity_sig"]
    proof = bytes.fromhex(s["crew_proof"])
    assert len(proof) == 65 and proof[0] == 0x62
    assert crew.decode_crew_proof(proof).hex() == s["grant_sig"]


def test_both_sides_reach_the_same_crew_keys(vectors: dict, captain: dict) -> None:
    s, keys = vectors["signon"], vectors["keys"]

    def private(name: str):
        return ref.ec.derive_private_key(int(keys[name]["private"], 16), ref.CURVE)

    from_agent = ref.shared_secret(
        private("server_ephemeral"), bytes.fromhex(keys["crew_ephemeral"]["public"])
    )
    from_crew = ref.shared_secret(
        private("crew_ephemeral"), bytes.fromhex(keys["server_ephemeral"]["public"])
    )
    assert from_agent == from_crew == bytes.fromhex(s["shared_secret"])
    derived = crew.derive_crew_keys(from_crew, bytes.fromhex(s["tch"]))
    assert {name: key.hex() for name, key in derived.items()} == s["keys"]
    assert set(s["keys"]) == {"crew c2s", "crew s2c"} and len(set(s["keys"].values())) == 2
    # A crew key is never one of the captain's keys, even from the same secret and salt.
    as_captain = ref.derive_keys(from_crew, bytes.fromhex(s["tch"]))
    assert not set(as_captain.values()) & set(derived.values())
    assert not set(captain["signoff"]["keys"].values()) & set(s["keys"].values())


def test_sealed_crew_frames_open_and_resist_change(vectors: dict) -> None:
    keys = {name: bytes.fromhex(value) for name, value in vectors["signon"]["keys"].items()}
    for row in vectors["sealed"]:
        frame, key = bytes.fromhex(row["frame"]), keys[row["key"]]
        assert crew.open_crew(key, frame) == (row["counter"], bytes.fromhex(row["plaintext"]))
        assert row["desk_link"] == '{"t":"crew","d":"' + row["frame"] + '"}'
        assert json.loads(row["desk_link"]) == {"t": "crew", "d": row["frame"]}
        with pytest.raises(ref.ProtocolError):
            crew.open_crew(key, frame[:-1] + bytes((frame[-1] ^ 1,)))
        wrong = next(k for name, k in keys.items() if name != row["key"])
        with pytest.raises(ref.ProtocolError):  # a frame is tied to its direction
            crew.open_crew(wrong, frame)
    # The reliable link's rule: the next counter and nothing else.
    key = keys["crew c2s"]
    receiver = ref.OrderedReceiver(key)
    first, second = (bytes.fromhex(r["frame"]) for r in vectors["sealed"][:2])
    assert receiver.accept(first) == crew.encode_crew_look(2)
    with pytest.raises(ref.ProtocolError):
        receiver.accept(first)
    assert ref.OrderedReceiver(key).accept(first) and receiver.accept(second)


def test_the_net_helper_tells_crew_frames_apart_without_a_key(vectors: dict) -> None:
    s = vectors["signon"]
    assert crew.frame_kind(bytes.fromhex(s["crew_hello"])) == "hello"
    assert crew.frame_kind(bytes.fromhex(s["crew_proof"])) == "proof"
    for row in vectors["sealed"]:
        frame = bytes.fromhex(row["frame"])
        assert frame[0] == 0 and crew.frame_kind(frame) == "sealed"
    # The agent's own messages never arrive from the desk, and nothing else is a crew frame.
    for bad in (
        bytes.fromhex(s["crew_challenge"]),
        bytes.fromhex(s["crew_hello"])[:-1],
        bytes.fromhex(s["crew_proof"]) + b"\x00",
        b"\x60",
        b"\x00" * 24,
        b"\x01" + bytes(40),
        b"",
    ):
        assert crew.frame_kind(bad) == "bad"
    # A counter that would make a sealed frame begin with anything but zero is never used.
    key = bytes(range(32))
    assert crew.seal_crew(key, 2**56 - 1, b"\x64")[0] == 0
    with pytest.raises(ref.ProtocolError):
        crew.seal_crew(key, 2**56, b"\x64")
    with pytest.raises(ref.ProtocolError):
        crew.open_crew(key, ref.seal(key, 2**56, b"\x64"))


def test_the_largest_frame_fits_one_desk_link_message() -> None:
    key = bytes(range(32))
    chunk = crew.encode_crew_still_data(1, 0, bytes(crew.MAX_STILL_CHUNK))
    frame = crew.seal_crew(key, 0, chunk)
    assert len(frame) == 8 + 11 + crew.MAX_STILL_CHUNK + 16 <= crew.MAX_CREW_FRAME
    assert len(crew.desk_link_message(frame).encode()) <= 32 * 1024  # protocol.md section 11
    text = crew.seal_crew(key, 1, crew.encode_crew_text(1, "x" * ref.MAX_TEXT))
    assert len(text) <= crew.MAX_CREW_FRAME
    with pytest.raises(ref.ProtocolError):
        crew.seal_crew(key, 2, bytes(crew.MAX_CREW_FRAME))
    with pytest.raises(ref.ProtocolError):
        crew.desk_link_message(b"")


def test_a_still_is_a_head_and_its_bytes_in_order() -> None:
    png = bytes(n % 251 for n in range(2 * crew.MAX_STILL_CHUNK + 5))
    chunks = crew.still_chunks(7, png)
    assert len(chunks) == 3
    rebuilt = b""
    for chunk in chunks:
        kind, still, offset, length = chunk[0], *_unpack_chunk(chunk)
        assert (kind, still, offset) == (crew.CREW_STILL_DATA, 7, len(rebuilt))
        rebuilt += chunk[11 : 11 + length]
    assert rebuilt == png
    head = crew.encode_crew_still_head(7, 9, 1, 100, 50, 1, len(png), ref.sha256(png))
    assert len(head) == 56 and head[-32:] == ref.sha256(rebuilt)


def _unpack_chunk(chunk: bytes) -> tuple[int, int, int]:
    return (
        int.from_bytes(chunk[1:5], "big"),
        int.from_bytes(chunk[5:9], "big"),
        int.from_bytes(chunk[9:11], "big"),
    )


def test_messages_match_their_layout(vectors: dict) -> None:
    by_name: dict[str, list[dict]] = {}
    for row in vectors["messages"]:
        by_name.setdefault(row["name"], []).append(row)
        assert make_crew_vectors._encode(row["name"], row["fields"]).hex() == row["bytes"]
    grant_id = vectors["signon"]["grant_id"]
    # Layouts written out by hand, field by field, so a slip in the encoder cannot hide in
    # the generator. ``bytes.fromhex`` skips the spaces.
    by_hand = {
        # status, grant id, the grant's end, the session's end, the secure window's end
        ("GRANT_RESULT", 0): f"29 01 {grant_id} {GRANT_END} {SESSION_END} {SECURE_END}",
        ("GRANT_RESULT", 1): f"29 06 {'00' * 16} {'00' * 8} {SESSION_END} {SECURE_END}",
        ("CREW_CTL", 0): f"18 01 {grant_id}",
        ("CREW_CTL", 1): f"18 04 {grant_id}",
        ("CREW_POINTER", 0): "55 0007 8000 4000 01",
        ("CREW_REFUSE", 0): "63 02",
        ("CREW_KEEPALIVE", 0): "64",
        ("CREW_LOOK", 0): "65 02",
        ("CREW_KEY", 0): "66 0009 01 1e",
        ("CREW_BUTTON", 0): "67 0009 00 01 8000 4000",
        ("CREW_WHEEL", 0): "68 0009 0000 ff88 0064 ffff",
        ("CREW_MOVE", 0): "69 0009 ffff 0000",
        ("CREW_TEXT", 0): "6a 0009 0007 68 c3a9 6c 6c 6f 0a",
        ("CREW_RELEASE", 0): "6b",
        ("CREW_APP", 0): "6c 02",
        ("CREW_ADMIN", 0): "6d 00",
        ("CREW_CLOSE", 0): "6e",
        # grant id; tier, app, flags; now; the grant's end; idle and silence limits; attach
        ("CREW_READY", 0): f"70 {grant_id} 03 02 00 {NOW} {GRANT_END} 0384 003c 01",
        # gen, desktop, input, hold; the desktop 3440 x 1440; the view; keyboard layout
        ("CREW_SCREEN", 0): "71 0009 00 01 00 0d70 05a0 02f8 0000 0780 05a0 04090409",
        ("CREW_STILL_NONE", 0): "74 0009 03",
        ("CREW_RESULT", 0): "75 01 02 00",
        ("CREW_END", 0): "76 07",
    }
    for (name, index), layout in by_hand.items():
        assert bytes.fromhex(by_name[name][index]["bytes"]) == bytes.fromhex(layout), name
    state = bytes.fromhex(by_name["GRANT_STATE"][0]["bytes"])
    assert len(state) == 1 + 16 + 5 + 8 + 4 + 2 + 32 == 68
    assert state[:17] == bytes((0x2A,)) + bytes.fromhex(grant_id)
    assert state[17:22] == bytes.fromhex("02 00 03 02 04")
    assert state[22:36] == bytes.fromhex(f"{GRANT_END} 0000002f 0001")
    assert state[36:] == b"hive-docs-fix.2" + bytes(17)
    head = bytes.fromhex(by_name["CREW_STILL_HEAD"][0]["bytes"])
    assert len(head) == 56
    assert head[:24] == bytes.fromhex(f"72 0000000c 0009 {TAKEN} 03c0 02d0 02 00000028")
    data = bytes.fromhex(by_name["CREW_STILL_DATA"][0]["bytes"])
    assert data == bytes.fromhex("73 0000000c 00000000 0028") + bytes(range(40))
    assert head[24:] == ref.sha256(data[11:])
    apps = bytes.fromhex(by_name["CREW_APPS"][0]["bytes"])
    assert apps == b"\x77\x02\x07Notepad\x12Visual Studio Code"
    assert len(bytes.fromhex(by_name["CREW_READY"][0]["bytes"])) == 41
    assert len(bytes.fromhex(by_name["CREW_SCREEN"][0]["bytes"])) == 22
    assert len(bytes.fromhex(by_name["GRANT_RESULT"][0]["bytes"])) == 42
    # The crew's input messages are the captain's, under the crew's own type numbers.
    for crew_name, captain_message in (
        ("CREW_KEY", ref.encode_key(9, 0x1E, True, False)),
        ("CREW_BUTTON", ref.encode_button(9, 0, True, 32768, 16384)),
        ("CREW_WHEEL", ref.encode_wheel(9, 0, -120, 100, 65535)),
        ("CREW_MOVE", ref.encode_move(9, 65535, 0)),
        ("CREW_TEXT", ref.encode_text(9, "héllo\n")),
    ):
        assert bytes.fromhex(by_name[crew_name][0]["bytes"])[1:] == captain_message[1:]


def test_messages_outside_their_limits_are_refused() -> None:
    grant_id = bytes(16)
    for build in (
        lambda: crew.encode_crew_look(3),
        lambda: crew.encode_crew_key(0, 0x80, True, False),
        lambda: crew.encode_crew_button(0, 5, True, 0, 0),
        lambda: crew.encode_crew_text(0, ""),
        lambda: crew.encode_crew_text(0, "x" * (ref.MAX_TEXT + 1)),
        lambda: crew.encode_crew_app(crew.MAX_CREW_APPS),
        lambda: crew.encode_crew_admin(crew.MAX_ADMIN_ENTRIES),
        lambda: crew.encode_crew_ctl(0, grant_id),
        lambda: crew.encode_crew_ctl(6, grant_id),
        lambda: crew.encode_grant_result(0, grant_id, 0, 0, 0),
        lambda: crew.encode_grant_result(9, grant_id, 0, 0, 0),
        lambda: crew.encode_grant_result(6, b"\x01" * 16, 0, 0, 0),  # a refusal names no grant
        lambda: crew.encode_crew_ready(grant_id, 5, 0, 0, 0, 0, 0, 0, 1),
        lambda: crew.encode_crew_ready(grant_id, 3, 0, 0, 0, 0, 0, 0, 4),  # a fourth attach
        lambda: crew.encode_crew_screen(1, 3, True, 0, (1, 1), (0, 0, 1, 1), 0),
        lambda: crew.encode_crew_still_head(1, 1, 0, 1, 1, 3, 1, bytes(32)),
        lambda: crew.encode_crew_still_head(1, 1, 0, 1, 1, 1, crew.MAX_STILL_BYTES + 1, bytes(32)),
        lambda: crew.encode_crew_still_data(1, 0, b""),
        lambda: crew.encode_crew_still_data(1, 0, bytes(crew.MAX_STILL_CHUNK + 1)),
        lambda: crew.encode_crew_still_none(1, 0),
        lambda: crew.encode_crew_end(0),
        lambda: crew.encode_crew_end(14),
        lambda: crew.encode_crew_refuse(4),
        lambda: crew.encode_crew_apps(["a"] * (ref.MAX_APPS + 1)),
        lambda: crew.decode_crew_hello(b"\x60\x02" + bytes(97)),  # an unknown version
        lambda: crew.decode_crew_hello(b"\x60\x01" + bytes(32) + b"\x04" + bytes(64)),
        lambda: crew.decode_crew_proof(b"\x62" + bytes(63)),
        lambda: crew.decode_crew_challenge(b"\x61\x01" + bytes(176)),
    ):
        with pytest.raises(ref.ProtocolError):
            build()


def test_card_number_rule(vectors: dict) -> None:
    assert {row["card"] for row in vectors["card_scan"]} == {True, False}
    for row in vectors["card_scan"]:
        assert crew.has_card_number(row["text"]) is row["card"], row["name"]
    # The rule's edges, each on its own.
    assert crew.luhn_ok([int(c) for c in "4242424242424242"])
    assert not crew.luhn_ok([int(c) for c in "4242424242424243"])
    assert crew.has_card_number("4222222222222")  # 13 digits is the shortest
    assert crew.luhn_ok([int(c) for c in "422222222222"])
    assert not crew.has_card_number("422222222222")  # 12 is too short to be one
    assert crew.luhn_ok([int(c) for c in "7242424242424245"])
    assert crew.has_card_number("7242 4242 4242 4245")  # no first digit excuses it
    assert crew.has_card_number("+7242 4242 4242 4245")  # nor does a plus sign
    # The narrower rule: not all zeros, and four or more digits in every group but the last.
    assert crew.luhn_ok([int(c) for c in "6281234567899"])
    assert not crew.has_card_number("62 812-3456-7899")  # short groups before the last
    assert crew.has_card_number("6281-2345-6789-9")  # the same digits in card-like groups
    assert crew.luhn_ok([0] * 16)
    assert not crew.has_card_number("0000000000000000")
    assert crew.has_card_number("0000 0000 0000 0000 4242 4242 4242 4242")  # zeros beside one
    assert crew.has_card_number("7 4242 4242 4242 4242")  # a short group in front is skipped
    assert not crew.has_card_number("4242 4242 42 42 4242")  # a short group in the middle
    assert crew.has_card_number("4242\t4242\u00a04242 . \n4242")  # mixed white space and stops
    assert crew.has_card_number("4242\u30004242\u20094242\u202f4242")  # other spaces
    assert not crew.has_card_number("4242--4242--4242--4242")  # one hyphen joins, two do not
    assert not crew.has_card_number("4242- 4242- 4242- 4242")
    assert crew.has_card_number("card: 4242 4242 4242 4242.")
    assert crew.has_card_number("4242 4242 4242 4242 4242 4242 4242 4242")  # two in one run


def test_card_rule_false_alarm_rates() -> None:
    """The rates financial-guard.md states (section 5, R9) still hold."""
    rng = random.Random(39)

    def row(count: int, low: int, high: int) -> str:
        return " ".join(str(rng.randint(low, high)) for _ in range(count))

    shapes = {
        "six prices": (0, lambda: " ".join(f"{rng.uniform(0, 1000):.2f}" for _ in range(6))),
        "eight numbers of up to five digits": (54, lambda: row(8, 0, 99999)),
        "six numbers of up to four digits": (21, lambda: row(6, 0, 9999)),
        "six four-digit numbers": (27, lambda: row(6, 1000, 9999)),
        "four six-digit numbers": (19, lambda: row(4, 100000, 999999)),
        "one random 16-digit number": (10, lambda: f"{rng.randrange(10**16):016d}"),
        "a date and a time": (
            0,
            lambda: (
                f"{rng.randint(2000, 2030)}-{rng.randint(1, 12):02d}-{rng.randint(1, 28):02d} "
                f"{rng.randint(0, 23):02d}:{rng.randint(0, 59):02d}:{rng.randint(0, 59):02d}"
            ),
        ),
    }
    rows = 4000
    for name, (stated, make) in shapes.items():
        rate = 100 * sum(crew.has_card_number(make()) for _ in range(rows)) / rows
        assert abs(rate - stated) <= 3, (name, rate)
    assert crew.has_card_number("1024 2048 4096 8192 16384")  # a certain hit, not chance
    for spared in ("0.00 0.00 0.00 0.00 0.00", "v1.2.3 10.0.19045.3803"):
        assert not crew.has_card_number(spared), spared
