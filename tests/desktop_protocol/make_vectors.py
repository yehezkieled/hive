"""Builds ``docs/desktop/vectors/v1.json`` from the reference implementation.

Run from the repository root after a deliberate change to the protocol:

    uv run python -m tests.desktop_protocol.make_vectors

Every input is fixed (keys and nonces are SHA-256 of a readable label, signatures are
deterministic), so the output is the same on every run and ``test_vectors.py`` can compare
the committed file with a fresh build. The keys are test keys: they protect nothing.
"""

from __future__ import annotations

import json
from pathlib import Path

from tests.desktop_protocol import reference as ref

VECTORS = Path(__file__).resolve().parents[2] / "docs" / "desktop" / "vectors" / "v1.json"

ORIGIN = "https://desk.example.ts.net:8446"
RP_ID = "desk.example.ts.net"
APPLE_PASSKEY_FLAGS = ref.FLAG_UP | ref.FLAG_UV | ref.FLAG_BE | ref.FLAG_BS  # 0x1d


def _fixed(label: str, size: int = 32) -> bytes:
    return ref.sha256(b"hive-desktop test value: " + label.encode())[:size]


def _key(label: str):
    return ref.private_key_from_seed(b"hive-desktop test key: " + label.encode())


def _key_entry(label: str) -> dict[str, str]:
    key = _key(label)
    return {
        "seed": "hive-desktop test key: " + label,
        "private": key.private_numbers().private_value.to_bytes(32, "big").hex(),
        "public": ref.point_of(key).hex(),
    }


def _assertion(challenge: bytes, flags: int = APPLE_PASSKEY_FLAGS, **changes) -> ref.Assertion:
    """A passkey's answer to ``challenge``; ``changes`` bend one part for a refused case."""
    data = changes.get("authenticator_data") or ref.make_authenticator_data(
        changes.get("rp_id", RP_ID), flags, changes.get("sign_count", 0)
    )
    client = changes.get("client_data_json") or ref.make_client_data(
        changes.get("kind", "webauthn.get"),
        changes.get("signed_challenge", challenge),
        changes.get("origin", ORIGIN),
        changes.get("tail", b"}"),
    )
    signer = _key(changes.get("signer", "passkey"))
    signature = ref.sign_der(signer, data + ref.sha256(client))
    return ref.Assertion(_fixed("credential id", 20), data, client, signature)


def _assertion_entry(a: ref.Assertion) -> dict[str, str]:
    return {
        "credential_id": a.credential_id.hex(),
        "authenticator_data": a.authenticator_data.hex(),
        "client_data_json": a.client_data_json.decode("utf-8"),
        "signature": a.signature.hex(),
    }


def _signoff() -> tuple[dict, bytes, dict[str, bytes]]:
    agent, client, server = _key("agent identity"), _key("client ephemeral"), _key("server eph")
    client_nonce, server_nonce = _fixed("client nonce"), _fixed("server nonce")
    t = ref.transcript(
        ref.INTENT_OPEN,
        client_nonce,
        ref.point_of(client),
        server_nonce,
        ref.point_of(server),
        ref.point_of(agent),
        ORIGIN,
    )
    th = ref.sha256(t)
    identity_sig = ref.sign_raw(agent, t)
    assertion = _assertion(th)
    shared = ref.shared_secret(server, ref.point_of(client))
    keys = ref.derive_keys(shared, th)
    entry = {
        "intent": ref.INTENT_OPEN,
        "client_nonce": client_nonce.hex(),
        "server_nonce": server_nonce.hex(),
        "origin_hash": ref.sha256(ORIGIN.encode()).hex(),
        "transcript": t.hex(),
        "th": th.hex(),
        "identity_sig": identity_sig.hex(),
        "webauthn_challenge": ref.b64url(th),
        "hello": ref.encode_hello(ref.INTENT_OPEN, client_nonce, ref.point_of(client)).hex(),
        "challenge": ref.encode_challenge(
            server_nonce, ref.point_of(server), identity_sig, [assertion.credential_id]
        ).hex(),
        "assertion": _assertion_entry(assertion),
        "assert": ref.encode_assert(assertion).hex(),
        "shared_secret": shared.hex(),
        "keys": {name: value.hex() for name, value in keys.items()},
    }
    return entry, th, keys


def _refused(th: bytes) -> list[dict]:
    """Assertions the agent must refuse, each with the audit word of section 6.6."""
    other_th = ref.sha256(b"another sign-off")
    cases = [
        ("wrong challenge", "client-data", {"signed_challenge": other_th}),
        ("wrong origin", "client-data", {"origin": "https://desk.example.ts.net:9999"}),
        ("registration, not sign-in", "client-data", {"kind": "webauthn.create"}),
        (
            "cross-origin frame",
            "client-data",
            {
                "client_data_json": ref.expected_client_data_prefix("webauthn.get", th, ORIGIN)[
                    : -len(b"false")
                ]
                + b"true}"
            },
        ),
        (
            "prefix that stops mid-word",
            "client-data",
            {
                "client_data_json": ref.expected_client_data_prefix("webauthn.get", th, ORIGIN)
                + b'x"}'
            },
        ),
        ("another site's passkey", "rp-id", {"rp_id": "evil.example"}),
        ("user not present", "not-present", {"flags": ref.FLAG_UV}),
        ("no Face ID, Touch ID or passcode", "not-verified", {"flags": ref.FLAG_UP}),
        (
            "backed up but not backup-eligible",
            "backup-flags",
            {"flags": ref.FLAG_UP | ref.FLAG_UV | ref.FLAG_BS},
        ),
        ("signed by another key", "signature", {"signer": "someone else"}),
        ("authenticator data cut short", "authenticator-data", {"authenticator_data": bytes(36)}),
    ]
    out = []
    for name, why, changes in cases:
        flags = changes.pop("flags", APPLE_PASSKEY_FLAGS)
        out.append({"name": name, "why": why, **_assertion_entry(_assertion(th, flags, **changes))})
    extra = _assertion(th, sign_count=5)
    out.append(
        {
            "name": "counter did not move forward",
            "why": "counter",
            "stored_sign_count": 5,
            **_assertion_entry(extra),
        }
    )
    return out


def _touch(th: bytes) -> dict:
    nonce = _fixed("touch nonce")
    challenge = ref.touch_challenge(th, 2, nonce)
    assertion = _assertion(challenge)
    return {
        "purpose": 2,
        "touch_nonce": nonce.hex(),
        "challenge": challenge.hex(),
        "assertion": _assertion_entry(assertion),
        "touch_assert": ref.encode_touch_assert(assertion).hex(),
    }


def _enrol(th: bytes) -> dict:
    nonce = _fixed("prove nonce")
    challenge = ref.prove_challenge(th, nonce)
    point = ref.point_of(_key("passkey"))
    return {
        "note": "th is reused from the sign-off above only to keep the file short",
        "enrol_key": ref.encode_enrol_key(_fixed("credential id", 20), point).hex(),
        "prove_nonce": nonce.hex(),
        "enrol_prove": ref.encode_enrol_prove(nonce).hex(),
        "prove_challenge": challenge.hex(),
        "assertion": _assertion_entry(_assertion(challenge)),
        "fingerprint": ref.fingerprint(point),
        "enrol_wait": ref.encode_enrol_wait(point).hex(),
    }


def _messages() -> list[dict]:
    """One example of every message of section 8, with the fields that made it."""
    cursor = bytes(range(16))  # a 2 x 2 cursor
    rows = [
        ("KEY", "ctl c2s", {"gen": 7, "scancode": 0x1E, "down": True, "extended": False}),
        ("KEY", "ctl c2s", {"gen": 7, "scancode": 0x4B, "down": False, "extended": True}),
        ("BUTTON", "ctl c2s", {"gen": 7, "button": 0, "down": True, "x": 32768, "y": 16384}),
        ("WHEEL", "ctl c2s", {"gen": 7, "dx": 0, "dy": -120, "x": 100, "y": 65535}),
        ("TOUCH", "ctl c2s", {"gen": 7, "phase": 0, "contact": 1, "x": 0, "y": 65535}),
        ("TILE", "ctl c2s", {"tile": 5, "arg": 2}),
        ("VIEW", "ctl c2s", {"mode": 1}),
        ("TEXT", "ctl c2s", {"gen": 7, "text": "héllo\n"}),
        ("RELEASE", "ctl c2s", {}),
        ("MOVE", "ptr c2s", {"gen": 7, "x": 65535, "y": 0}),
        ("TOUCH_MOVE", "ptr c2s", {"gen": 7, "contact": 1, "x": 1, "y": 2}),
        ("KEEPALIVE", "auth c2s", {}),
        ("TOUCH_REQ", "auth c2s", {"purpose": 1}),
        ("CLOSE", "auth c2s", {}),
        ("SAS", "auth c2s", {}),
        (
            "LINK_REPORT",
            "auth c2s",
            {
                "seconds": 30,
                "rtt_p50": 148,
                "rtt_p95": 212,
                "loss_permille": 12,
                "kbps": 6200,
                "fps": 30,
                "rung": 3,
            },
        ),
        (
            "READY",
            "auth s2c",
            {
                "session_id": _fixed("session id", 16).hex(),
                "state": 1,
                "now_ms": 1796600000000,
                "ends_ms": 1796603600000,
                "secure_until_ms": 1796600300000,
                "idle_s": 900,
                "silence_s": 60,
                "path": 1,
                "label": "iPad Pro",
            },
        ),
        ("TOUCH_CHALLENGE", "auth s2c", {"purpose": 2, "touch_nonce": _fixed("touch nonce").hex()}),
        (
            "TOUCH_RESULT",
            "auth s2c",
            {"purpose": 2, "ok": True, "ends_ms": 1796607200000, "secure_until_ms": 1796603900000},
        ),
        ("NOTICE", "auth s2c", {"kind": 1, "value": 300}),
        ("END", "auth s2c", {"reason": 3}),
        ("OFF_DONE", "auth s2c", {}),
        ("ENROL_DONE", "auth s2c", {"ok": True}),
        (
            "SCREEN",
            "ctl s2c",
            {
                "gen": 7,
                "desktop": 0,
                "input_open": True,
                "mode": 1,
                "source": [3440, 1440],
                "view": [760, 0, 1920, 1440],
                "encoded": [1440, 1080],
                "rung": 3,
                "fps": 30,
                "caps": 0b1101,
                "layout": 0x04090409,
            },
        ),
        (
            "CURSOR_SHAPE",
            "ctl s2c",
            {"shape": 3, "hot_x": 0, "hot_y": 1, "width": 2, "height": 2, "rgba": cursor.hex()},
        ),
        ("CURSOR_USE", "ctl s2c", {"shape": 3, "visible": True}),
        ("TILE_RESULT", "ctl s2c", {"tile": 5, "arg": 2, "result": 0}),
        ("APPS", "ctl s2c", {"labels": ["Notepad", "Visual Studio Code"]}),
    ]
    return [
        {"name": name, "channel": channel, "fields": fields, "bytes": _encode(name, fields).hex()}
        for name, channel, fields in rows
    ]


def _encode(name: str, fields: dict) -> bytes:
    f = dict(fields)
    for key in ("session_id", "touch_nonce", "rgba"):
        if key in f:
            f[key] = bytes.fromhex(f[key])
    for key in ("source", "view", "encoded"):
        if key in f:
            f[key] = tuple(f[key])
    return getattr(ref, "encode_" + name.lower())(**f)


def _sealed(keys: dict[str, bytes]) -> list[dict]:
    rows = [
        ("auth c2s", 0, ref.encode_keepalive()),
        ("auth s2c", 0, ref.encode_end(3)),
        ("ctl c2s", 0, ref.encode_key(7, 0x1E, True, False)),
        ("ctl c2s", 1, ref.encode_key(7, 0x1E, False, False)),
        ("ctl s2c", 41, ref.encode_cursor_use(3, True)),
        ("ptr c2s", 300, ref.encode_move(7, 65535, 0)),
    ]
    return [
        {
            "key": name,
            "counter": counter,
            "plaintext": plaintext.hex(),
            "frame": ref.seal(keys[name], counter, plaintext).hex(),
        }
        for name, counter, plaintext in rows
    ]


def _positions() -> list[dict]:
    views = ([0, 0, 3440, 1440], [760, 0, 1920, 1440])
    points = ((0, 0), (65535, 65535), (32768, 32768), (1, 65534))
    return [
        {"x": x, "y": y, "view": view, "pixel": list(ref.map_to_view(x, y, tuple(view)))}
        for view in views
        for x, y in points
    ]


def _link() -> dict:
    key, desk, agent = _fixed("pairing key"), _fixed("desk nonce"), _fixed("agent nonce")
    return {
        "pairing_key": key.hex(),
        "desk_nonce": desk.hex(),
        "agent_nonce": agent.hex(),
        "proof": ref.link_proof(key, desk, agent).hex(),
        "ack": ref.link_ack(key, desk, agent).hex(),
    }


def build() -> dict:
    signoff, th, keys = _signoff()
    return {
        "about": (
            "Test vectors for docs/desktop/protocol.md, version 1. Built by "
            "tests/desktop_protocol/make_vectors.py; do not edit by hand. All binary values "
            "are hex. The keys are test keys derived from the seeds shown: never use them."
        ),
        "version": ref.VERSION,
        "config": {"origin": ORIGIN, "rp_id": RP_ID},
        "keys": {
            "agent_identity": _key_entry("agent identity"),
            "client_ephemeral": _key_entry("client ephemeral"),
            "server_ephemeral": _key_entry("server eph"),
            "passkey": _key_entry("passkey"),
        },
        "signoff": signoff,
        "refused_assertions": _refused(th),
        "touch": _touch(th),
        "enrol": _enrol(th),
        "sealed": _sealed(keys),
        "messages": _messages(),
        "positions": _positions(),
        "link": _link(),
    }


def render() -> str:
    return json.dumps(build(), indent=2, ensure_ascii=False) + "\n"


def main() -> None:
    VECTORS.parent.mkdir(parents=True, exist_ok=True)
    VECTORS.write_text(render(), encoding="utf-8")
    print(f"wrote {VECTORS}")


if __name__ == "__main__":
    main()
