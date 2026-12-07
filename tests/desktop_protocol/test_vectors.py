"""The Desktop protocol's test vectors agree with its reference implementation.

``docs/desktop/vectors/v1.json`` is what the Rust agent and the JavaScript client are tested
against, so it must not drift from ``docs/desktop/protocol.md``. These tests rebuild the file
from ``reference.py`` and also check the published values the way a second implementation
would: by verifying signatures, opening sealed frames and running the refusals.
"""

from __future__ import annotations

import json

import pytest

from tests.desktop_protocol import make_vectors
from tests.desktop_protocol import reference as ref


@pytest.fixture(scope="module")
def vectors() -> dict:
    return json.loads(make_vectors.VECTORS.read_text(encoding="utf-8"))


def _assertion(entry: dict) -> ref.Assertion:
    return ref.Assertion(
        bytes.fromhex(entry["credential_id"]),
        bytes.fromhex(entry["authenticator_data"]),
        entry["client_data_json"].encode("utf-8"),
        bytes.fromhex(entry["signature"]),
    )


def _credential(vectors: dict, sign_count: int = 0) -> ref.Credential:
    return ref.Credential(
        bytes.fromhex(vectors["signoff"]["assertion"]["credential_id"]),
        bytes.fromhex(vectors["keys"]["passkey"]["public"]),
        sign_count,
    )


def test_committed_file_is_what_the_reference_builds() -> None:
    assert make_vectors.VECTORS.read_text(encoding="utf-8") == make_vectors.render(), (
        "docs/desktop/vectors/v1.json is out of step with tests/desktop_protocol/reference.py; "
        "rebuild it with: uv run python -m tests.desktop_protocol.make_vectors"
    )


def test_transcript_layout_is_fixed(vectors: dict) -> None:
    s, keys = vectors["signoff"], vectors["keys"]
    t = bytes.fromhex(s["transcript"])
    # label, version, intent, then five fixed-length fields and the origin's hash
    assert len(t) == 23 + 2 + 32 + 65 + 32 + 65 + 65 + 32 == 316
    assert t[:23] == b"hive-desktop/1 signoff\x00"
    assert t[23:25] == bytes((1, s["intent"]))
    assert t[25:57].hex() == s["client_nonce"]
    assert t[57:122].hex() == keys["client_ephemeral"]["public"]
    assert t[122:154].hex() == s["server_nonce"]
    assert t[154:219].hex() == keys["server_ephemeral"]["public"]
    assert t[219:284].hex() == keys["agent_identity"]["public"]
    assert t[284:] == ref.sha256(vectors["config"]["origin"].encode())
    assert ref.sha256(t).hex() == s["th"]


def test_agent_identity_signature_verifies(vectors: dict) -> None:
    s = vectors["signoff"]
    identity = bytes.fromhex(vectors["keys"]["agent_identity"]["public"])
    t, sig = bytes.fromhex(s["transcript"]), bytes.fromhex(s["identity_sig"])
    assert ref.verify_raw(identity, t, sig)
    assert not ref.verify_raw(identity, t[:-1] + bytes((t[-1] ^ 1,)), sig)
    other = bytes.fromhex(vectors["keys"]["passkey"]["public"])
    assert not ref.verify_raw(other, t, sig)


def test_sign_off_messages_decode_to_their_fields(vectors: dict) -> None:
    s, keys = vectors["signoff"], vectors["keys"]
    intent, client_nonce, client_eph = ref.decode_hello(bytes.fromhex(s["hello"]))
    assert (intent, client_nonce.hex(), client_eph.hex()) == (
        s["intent"],
        s["client_nonce"],
        keys["client_ephemeral"]["public"],
    )
    assert len(bytes.fromhex(s["hello"])) == 100
    server_nonce, server_eph, sig, creds = ref.decode_challenge(bytes.fromhex(s["challenge"]))
    assert server_nonce.hex() == s["server_nonce"]
    assert server_eph.hex() == keys["server_ephemeral"]["public"]
    assert sig.hex() == s["identity_sig"]
    assert [c.hex() for c in creds] == [s["assertion"]["credential_id"]]
    assert ref.decode_assert(bytes.fromhex(s["assert"])) == _assertion(s["assertion"])


def test_both_sides_reach_the_same_keys(vectors: dict) -> None:
    s, keys = vectors["signoff"], vectors["keys"]

    def private(name: str):
        return ref.ec.derive_private_key(int(keys[name]["private"], 16), ref.CURVE)

    from_agent = ref.shared_secret(
        private("server_ephemeral"), bytes.fromhex(keys["client_ephemeral"]["public"])
    )
    from_client = ref.shared_secret(
        private("client_ephemeral"), bytes.fromhex(keys["server_ephemeral"]["public"])
    )
    assert from_agent == from_client == bytes.fromhex(s["shared_secret"])
    derived = ref.derive_keys(from_client, bytes.fromhex(s["th"]))
    assert {name: key.hex() for name, key in derived.items()} == s["keys"]
    assert len(set(s["keys"].values())) == 5  # one key per channel and direction


def test_passkey_assertion_is_accepted(vectors: dict) -> None:
    s, cfg = vectors["signoff"], vectors["config"]
    assert s["webauthn_challenge"] == ref.b64url(bytes.fromhex(s["th"]))
    assert s["webauthn_challenge"] in s["assertion"]["client_data_json"]
    verdict = ref.check_assertion(
        _assertion(s["assertion"]),
        bytes.fromhex(s["th"]),
        cfg["origin"],
        cfg["rp_id"],
        _credential(vectors),
    )
    assert verdict == "ok"


def test_passkey_counter_is_stored_and_zero_counter_remains_accepted(vectors: dict) -> None:
    signoff, cfg = vectors["signoff"], vectors["config"]
    challenge = bytes.fromhex(signoff["th"])
    credential = _credential(vectors)
    client_data = ref.make_client_data("webauthn.get", challenge, cfg["origin"])
    private = ref.ec.derive_private_key(
        int(vectors["keys"]["passkey"]["private"], 16), ref.CURVE
    )

    def assertion(sign_count: int) -> ref.Assertion:
        authenticator_data = ref.make_authenticator_data(
            cfg["rp_id"], ref.FLAG_UP | ref.FLAG_UV | ref.FLAG_BE | ref.FLAG_BS, sign_count
        )
        signature = ref.sign_der(private, authenticator_data + ref.sha256(client_data))
        return ref.Assertion(
            credential.credential_id, authenticator_data, client_data, signature
        )

    incremented = assertion(1)
    assert (
        ref.check_assertion(incremented, challenge, cfg["origin"], cfg["rp_id"], credential)
        == "ok"
    )
    assert credential.sign_count == 1
    assert (
        ref.check_assertion(incremented, challenge, cfg["origin"], cfg["rp_id"], credential)
        == "counter"
    )

    zero_counter_credential = _credential(vectors)
    zero_counter = assertion(0)
    for _ in range(2):
        assert (
            ref.check_assertion(
                zero_counter,
                challenge,
                cfg["origin"],
                cfg["rp_id"],
                zero_counter_credential,
            )
            == "ok"
        )
        assert zero_counter_credential.sign_count == 0


def test_every_refused_assertion_is_refused_for_its_reason(vectors: dict) -> None:
    th, cfg = bytes.fromhex(vectors["signoff"]["th"]), vectors["config"]
    seen = set()
    for case in vectors["refused_assertions"]:
        credential = _credential(vectors, case.get("stored_sign_count", 0))
        verdict = ref.check_assertion(_assertion(case), th, cfg["origin"], cfg["rp_id"], credential)
        assert verdict == case["why"], case["name"]
        seen.add(verdict)
    assert seen == {
        "client-data",
        "rp-id",
        "not-present",
        "not-verified",
        "backup-flags",
        "signature",
        "authenticator-data",
        "counter",
    }


def test_an_assertion_cannot_be_moved_to_another_sign_off(vectors: dict) -> None:
    cfg = vectors["config"]
    good = _assertion(vectors["signoff"]["assertion"])
    other = ref.sha256(b"a different sign-off")
    assert (
        ref.check_assertion(good, other, cfg["origin"], cfg["rp_id"], _credential(vectors))
        == "client-data"
    )
    unknown = ref.Credential(b"\x01" * 20, _credential(vectors).public_point)
    th = bytes.fromhex(vectors["signoff"]["th"])
    assert ref.check_assertion(good, th, cfg["origin"], cfg["rp_id"], unknown) == "credential"


def test_client_data_check_needs_no_json_parser() -> None:
    challenge, origin = b"\x01" * 32, "https://desk.example.ts.net:8446"
    prefix = ref.expected_client_data_prefix("webauthn.get", challenge, origin)
    assert prefix.startswith(b'{"type":"webauthn.get","challenge":"')
    assert ref.client_data_ok(prefix + b"}", "webauthn.get", challenge, origin)
    assert ref.client_data_ok(prefix + b',"other":1}', "webauthn.get", challenge, origin)
    assert not ref.client_data_ok(prefix, "webauthn.get", challenge, origin)  # cut short
    assert not ref.client_data_ok(prefix + b" }", "webauthn.get", challenge, origin)
    assert not ref.client_data_ok(b" " + prefix + b"}", "webauthn.get", challenge, origin)


def test_later_touch_and_enrolment_challenges(vectors: dict) -> None:
    th, cfg = bytes.fromhex(vectors["signoff"]["th"]), vectors["config"]
    touch = vectors["touch"]
    challenge = ref.touch_challenge(th, touch["purpose"], bytes.fromhex(touch["touch_nonce"]))
    assert challenge.hex() == touch["challenge"]
    assert challenge != ref.touch_challenge(th, 1, bytes.fromhex(touch["touch_nonce"]))
    assert (
        ref.check_assertion(
            _assertion(touch["assertion"]),
            challenge,
            cfg["origin"],
            cfg["rp_id"],
            _credential(vectors),
        )
        == "ok"
    )
    body = bytes.fromhex(touch["touch_assert"])
    assert body[0] == ref.TOUCH_ASSERT
    assert ref.parse_assertion_body(body[1:]) == _assertion(touch["assertion"])

    enrol = vectors["enrol"]
    prove = ref.prove_challenge(th, bytes.fromhex(enrol["prove_nonce"]))
    assert prove.hex() == enrol["prove_challenge"]
    assert prove != challenge
    point = bytes.fromhex(vectors["keys"]["passkey"]["public"])
    assert bytes.fromhex(enrol["enrol_key"])[-65:] == point
    assert enrol["fingerprint"] == ref.fingerprint(point)
    assert len(enrol["fingerprint"]) == 24 and enrol["fingerprint"].count("-") == 4
    assert bytes.fromhex(enrol["enrol_wait"])[1:].hex().upper() == enrol["fingerprint"].replace(
        "-", ""
    )
    assert (
        ref.check_assertion(
            _assertion(enrol["assertion"]), prove, cfg["origin"], cfg["rp_id"], _credential(vectors)
        )
        == "ok"
    )


def test_sealed_frames_open_and_resist_change(vectors: dict) -> None:
    keys = {name: bytes.fromhex(value) for name, value in vectors["signoff"]["keys"].items()}
    for row in vectors["sealed"]:
        frame, key = bytes.fromhex(row["frame"]), keys[row["key"]]
        assert ref.open_sealed(key, frame) == (row["counter"], bytes.fromhex(row["plaintext"]))
        assert len(frame) == 8 + len(row["plaintext"]) // 2 + 16
        with pytest.raises(ref.ProtocolError):
            ref.open_sealed(key, frame[:-1] + bytes((frame[-1] ^ 1,)))
        with pytest.raises(ref.ProtocolError):  # the counter is part of what is sealed
            ref.open_sealed(key, bytes((frame[0] ^ 1,)) + frame[1:])
        wrong = next(k for name, k in keys.items() if name != row["key"])
        with pytest.raises(ref.ProtocolError):  # a frame is tied to its channel and direction
            ref.open_sealed(wrong, frame)


def test_counter_rules() -> None:
    key = bytes(range(32))
    frames = [ref.seal(key, n, ref.encode_keepalive()) for n in range(4)]

    ordered = ref.OrderedReceiver(key)
    assert ordered.accept(frames[0]) == ref.encode_keepalive()
    with pytest.raises(ref.ProtocolError):
        ordered.accept(frames[0])  # a replay
    ordered = ref.OrderedReceiver(key)
    ordered.accept(frames[0])
    with pytest.raises(ref.ProtocolError):
        ordered.accept(frames[2])  # a gap

    latest = ref.LatestReceiver(key)
    assert latest.accept(frames[1]) is not None
    assert latest.accept(frames[3]) is not None  # loss is expected on this channel
    assert latest.accept(frames[2]) is None  # late: dropped, not an error
    assert latest.accept(frames[3]) is None  # a replay


def test_messages_match_their_layout(vectors: dict) -> None:
    by_name: dict[str, list[dict]] = {}
    for row in vectors["messages"]:
        by_name.setdefault(row["name"], []).append(row)
        assert make_vectors._encode(row["name"], row["fields"]).hex() == row["bytes"]
    # Layouts written out by hand, field by field, so a slip in the encoder cannot hide in
    # the generator. ``bytes.fromhex`` skips the spaces.
    by_hand = {
        ("KEY", 0): "30 0007 01 1e",
        ("KEY", 1): "30 0007 02 4b",
        ("BUTTON", 0): "31 0007 00 01 8000 4000",
        ("WHEEL", 0): "32 0007 0000 ff88 0064 ffff",
        ("TOUCH", 0): "33 0007 00 01 0000 ffff",
        ("TILE", 0): "34 05 02",
        ("VIEW", 0): "35 01",
        ("TEXT", 0): "36 0007 0007 68 c3a9 6c 6c 6f 0a",
        ("RELEASE", 0): "37",
        ("MOVE", 0): "40 0007 ffff 0000",
        ("TOUCH_MOVE", 0): "41 0007 01 0001 0002",
        ("KEEPALIVE", 0): "10",
        ("TOUCH_REQ", 0): "11 01",
        ("CLOSE", 0): "13",
        ("SAS", 0): "15",
        ("LINK_REPORT", 0): "14 1e 0094 00d4 000c 00001838 1e 02",
        ("END", 0): "24 03",
        ("NOTICE", 0): "23 01 000000000000012c",
        ("OFF_DONE", 0): "25",
        ("ENROL_DONE", 0): "27 01",
        ("CURSOR_USE", 0): "52 0003 01",
        ("TILE_RESULT", 0): "53 05 02 00",
        # gen, desktop, input, mode; the whole desktop 3440 x 1440; the view 1920 x 1440 at
        # x = 760; sent as 1440 x 1080; rung, frames a second, capabilities, keyboard layout
        (
            "SCREEN",
            0,
            ): "50 0007 00 01 01 0d70 05a0 02f8 0000 0780 05a0 05a0 0438 02 1e 000d 04090409",
    }
    for (name, index), layout in by_hand.items():
        assert bytes.fromhex(by_name[name][index]["bytes"]) == bytes.fromhex(layout), name
    assert len(bytes.fromhex(by_name["SCREEN"][0]["bytes"])) == 30
    ready = bytes.fromhex(by_name["READY"][0]["bytes"])
    assert ready[0] == 0x20 and len(ready) == 1 + 16 + 1 + 24 + 2 + 2 + 1 + 1 + len("iPad Pro")
    assert ready[-9:] == b"\x08iPad Pro"
    apps = bytes.fromhex(by_name["APPS"][0]["bytes"])
    assert apps == b"\x54\x02\x07Notepad\x12Visual Studio Code"
    shape = bytes.fromhex(by_name["CURSOR_SHAPE"][0]["bytes"])
    assert shape == bytes.fromhex("51 0003 00 01 02 02") + bytes(range(16))


def test_messages_outside_their_limits_are_refused() -> None:
    for build in (
        lambda: ref.encode_key(0, 0x00, True, False),
        lambda: ref.encode_key(0, 0x80, True, False),
        lambda: ref.encode_button(0, 5, True, 0, 0),
        lambda: ref.encode_tile(0, 0),
        lambda: ref.encode_tile(7, 0),
        lambda: ref.encode_view(2),
        lambda: ref.encode_text(0, ""),
        lambda: ref.encode_text(0, "x" * (ref.MAX_TEXT + 1)),
        lambda: ref.encode_touch(0, 3, 0, 0, 0),
        lambda: ref.encode_touch_move(0, 10, 0, 0),
        lambda: ref.encode_touch_req(3),
        lambda: ref.encode_cursor_shape(1, 0, 0, 65, 1, bytes(65 * 4)),
        lambda: ref.encode_cursor_shape(1, 2, 0, 2, 2, bytes(16)),
        lambda: ref.encode_apps(["a"] * (ref.MAX_APPS + 1)),
        lambda: ref.encode_apps(["x" * (ref.MAX_LABEL + 1)]),
        lambda: ref.decode_hello(b"\x01\x02" + bytes(98)),  # an unknown version
        lambda: ref.decode_hello(b"\x01\x01\x09" + bytes(97)),  # an unknown intent
        lambda: ref.decode_assert(b"\x03\x00"),  # an empty credential id
        lambda: ref.public_key_from_point(b"\x04" + bytes(64)),  # not on the curve
        lambda: ref.public_key_from_point(b"\x02" + bytes(32)),  # compressed
    ):
        with pytest.raises(ref.ProtocolError):
            build()


def test_positions_map_to_pixels(vectors: dict) -> None:
    for row in vectors["positions"]:
        left, top, width, height = row["view"]
        px, py = ref.map_to_view(row["x"], row["y"], (left, top, width, height))
        assert [px, py] == row["pixel"]
        assert left <= px < left + width and top <= py < top + height
    assert ref.map_to_view(0, 0, (760, 0, 1920, 1440)) == (760, 0)
    assert ref.map_to_view(65535, 65535, (760, 0, 1920, 1440)) == (2679, 1439)


def test_desk_link_proofs(vectors: dict) -> None:
    link = vectors["link"]
    key, desk, agent = (
        bytes.fromhex(link[name]) for name in ("pairing_key", "desk_nonce", "agent_nonce")
    )
    assert ref.link_proof(key, desk, agent).hex() == link["proof"]
    assert ref.link_ack(key, desk, agent).hex() == link["ack"]
    assert link["proof"] != link["ack"]  # neither side can echo the other's proof back
    assert ref.link_proof(key, agent, desk).hex() != link["proof"]
