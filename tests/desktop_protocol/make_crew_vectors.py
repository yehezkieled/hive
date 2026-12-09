"""Builds ``docs/desktop/vectors/crew-v1.json`` from the crew channel's reference.

Run from the repository root after a deliberate change to ``docs/desktop/crew.md``:

    uv run python -m tests.desktop_protocol.make_crew_vectors

The crew channel's vectors live in their own file so that ``v1.json``, which the Rust crates
and the desk's page are tested against, stays byte for byte what it was. Every input is fixed
(keys and nonces are SHA-256 of a readable label, signatures are deterministic), so the
output is the same on every run. The keys are test keys: they protect nothing. The card
numbers are the card networks' published test numbers: they are nobody's card.
"""

from __future__ import annotations

import json
from pathlib import Path

from tests.desktop_protocol import crew_reference as crew
from tests.desktop_protocol import make_vectors as base
from tests.desktop_protocol import reference as ref

VECTORS = Path(__file__).resolve().parents[2] / "docs" / "desktop" / "vectors" / "crew-v1.json"

TASK = "hive-docs-fix.2"


def _fixed(label: str, size: int = 32) -> bytes:
    return ref.sha256(b"hive-desktop crew test value: " + label.encode())[:size]


def _key(label: str):
    return ref.private_key_from_seed(b"hive-desktop crew test key: " + label.encode())


def _key_entry(label: str) -> dict[str, str]:
    key = _key(label)
    return {
        "seed": "hive-desktop crew test key: " + label,
        "private": key.private_numbers().private_value.to_bytes(32, "big").hex(),
        "public": ref.point_of(key).hex(),
    }


def _grant() -> crew.Grant:
    return crew.Grant(
        tier=3,
        app=2,
        handover=False,
        minutes=30,
        task=TASK,
        crew_key=ref.point_of(_key("grant key")),
    )


def _grant_fields(g: crew.Grant) -> dict:
    return {
        "tier": g.tier,
        "app": g.app,
        "handover": g.handover,
        "minutes": g.minutes,
        "task": g.task,
        "crew_key": g.crew_key.hex(),
    }


def _grant_section(th: bytes) -> dict:
    body = crew.encode_grant_body(_grant())
    nonce = _fixed("grant nonce")
    challenge = crew.grant_challenge(th, nonce, body)
    assertion = base._assertion(challenge)
    return {
        "note": "th is the sign-off hash of v1.json's sign-off: the captain's own session",
        "th": th.hex(),
        "fields": _grant_fields(_grant()),
        "body": body.hex(),
        "grant_nonce": nonce.hex(),
        "challenge": challenge.hex(),
        "webauthn_challenge": ref.b64url(challenge),
        "assertion": base._assertion_entry(assertion),
        "grant_req": crew.encode_grant_req(body).hex(),
        "grant_challenge": crew.encode_grant_challenge(nonce).hex(),
        "grant_assert": crew.encode_grant_assert(assertion).hex(),
    }


def _refused_bodies() -> list[dict]:
    """Grant bodies the supervisor must refuse before it asks for a touch, each with the
    audit word of crew.md section 5.4."""
    good = crew.encode_grant_body(_grant())

    def bend(at: int, value: bytes) -> bytes:
        return good[:at] + value + good[at + len(value) :]

    cases = [
        ("an unknown version", "version", bend(0, b"\x02")),
        ("tier 0 is the absence of a grant", "tier", bend(1, b"\x00")),
        ("tier 5 is never granted through the desk", "tier", bend(1, b"\x05")),
        ("a one-app tier without an app", "app", bend(2, b"\xff")),
        ("a one-app tier with a place past the list", "app", bend(2, b"\x10")),
        ("a whole-desktop tier that names an app", "app", bend(1, b"\x04")),
        ("a flag nobody defined", "flags", bend(3, b"\x02")),
        ("no minutes", "minutes", bend(4, b"\x00\x00")),
        ("longer than the tier's cap", "minutes", bend(4, b"\x00\x3d")),
        ("longer than a whole-desktop tier's cap", "minutes", bend(1, b"\x04\xff\x00\x00\x1f")),
        ("an empty task label", "label", bend(6, bytes(32))),
        ("a space in the task label", "label", bend(6, b"hive docs")),
        ("a label that goes on after its padding", "label", bend(6, b"hive\x00docs")),
        ("a crew key that is not on the curve", "crew-key", good[:38] + b"\x04" + bytes(64)),
        ("cut short", "length", good[:-1]),
    ]
    return [{"name": name, "why": why, "body": body.hex()} for name, why, body in cases]


def _refused_touches(th: bytes) -> list[dict]:
    """Passkey answers that are sound in themselves but were made for something else."""
    body = crew.encode_grant_body(_grant())
    nonce = _fixed("grant nonce")
    wider = crew.encode_grant_body(
        crew.Grant(4, crew.APP_NONE, True, 30, TASK, ref.point_of(_key("grant key")))
    )
    other_key = crew.encode_grant_body(
        crew.Grant(3, 2, False, 30, TASK, ref.point_of(_key("another worker")))
    )
    cases = [
        ("a touch made for a narrower grant", crew.grant_challenge(th, nonce, body), wider),
        ("a touch made for another worker's key", crew.grant_challenge(th, nonce, body), other_key),
        ("an extend touch offered as a grant", ref.touch_challenge(th, 2, nonce), body),
        (
            "a touch from another session",
            crew.grant_challenge(ref.sha256(b"another sign-off"), nonce, body),
            body,
        ),
    ]
    return [
        {
            "name": name,
            "why": "client-data",
            "body": claimed.hex(),
            "grant_nonce": nonce.hex(),
            **base._assertion_entry(base._assertion(signed)),
        }
        for name, signed, claimed in cases
    ]


def _signon() -> tuple[dict, dict[str, bytes]]:
    agent = base._key("agent identity")  # the same identity key as v1.json
    grant_key, crew_eph, server_eph = _key("grant key"), _key("crew ephemeral"), _key("server eph")
    grant_id = _fixed("grant id", 16)
    crew_nonce, server_nonce = _fixed("crew nonce"), _fixed("server nonce")
    tc = crew.crew_transcript(
        grant_id,
        crew_nonce,
        ref.point_of(crew_eph),
        server_nonce,
        ref.point_of(server_eph),
        ref.point_of(agent),
        ref.point_of(grant_key),
    )
    tch = ref.sha256(tc)
    identity_sig = ref.sign_raw(agent, tc)
    grant_sig = ref.sign_raw(grant_key, crew.crew_proof_message(tch))
    shared = ref.shared_secret(server_eph, ref.point_of(crew_eph))
    keys = crew.derive_crew_keys(shared, tch)
    other_tc = crew.crew_transcript(
        _fixed("another grant id", 16),
        crew_nonce,
        ref.point_of(crew_eph),
        server_nonce,
        ref.point_of(server_eph),
        ref.point_of(agent),
        ref.point_of(grant_key),
    )
    entry = {
        "grant_id": grant_id.hex(),
        "crew_nonce": crew_nonce.hex(),
        "server_nonce": server_nonce.hex(),
        "transcript": tc.hex(),
        "tch": tch.hex(),
        "identity_sig": identity_sig.hex(),
        "proof_message": crew.crew_proof_message(tch).hex(),
        "grant_sig": grant_sig.hex(),
        "crew_hello": crew.encode_crew_hello(crew_nonce, ref.point_of(crew_eph)).hex(),
        "crew_challenge": crew.encode_crew_challenge(
            grant_id, server_nonce, ref.point_of(server_eph), identity_sig
        ).hex(),
        "crew_proof": crew.encode_crew_proof(grant_sig).hex(),
        "shared_secret": shared.hex(),
        "keys": {name: value.hex() for name, value in keys.items()},
        "refused_proofs": [
            {
                "name": "signed by a key the grant does not name",
                "grant_sig": ref.sign_raw(
                    _key("another worker"), crew.crew_proof_message(tch)
                ).hex(),
            },
            {
                "name": "a proof made for another grant",
                "grant_sig": ref.sign_raw(
                    grant_key, crew.crew_proof_message(ref.sha256(other_tc))
                ).hex(),
            },
            {
                "name": "the bare transcript signed, without the proof label",
                "grant_sig": ref.sign_raw(grant_key, tc).hex(),
            },
        ],
    }
    return entry, keys


def _messages() -> list[dict]:
    """One example of every new message, with the fields that made it."""
    grant_id = _fixed("grant id", 16).hex()
    png = bytes(range(40))  # stands in for a picture: the layout does not look inside it
    rows = [
        (
            "GRANT_RESULT",
            "auth s2c",
            {
                "status": 1,
                "grant_id": grant_id,
                "grant_ends_ms": 1796601800000,
                "ends_ms": 1796603600000,
                "secure_until_ms": 1796600300000,
            },
        ),
        (
            "GRANT_RESULT",
            "auth s2c",
            {
                "status": 6,
                "grant_id": bytes(16).hex(),
                "grant_ends_ms": 0,
                "ends_ms": 1796603600000,
                "secure_until_ms": 1796600300000,
            },
        ),
        ("CREW_CTL", "auth c2s", {"verb": 1, "grant_id": grant_id}),
        ("CREW_CTL", "auth c2s", {"verb": 4, "grant_id": grant_id}),
        (
            "GRANT_STATE",
            "auth s2c",
            {
                "grant_id": grant_id,
                "state": 2,
                "reason": 0,
                "tier": 3,
                "app": 2,
                "flags": 0b0100,
                "grant_ends_ms": 1796601800000,
                "actions": 47,
                "blocks": 1,
                "task": TASK,
            },
        ),
        (
            "CREW_POINTER",
            "ctl s2c",
            {"gen": 7, "x": 32768, "y": 16384, "shown": True, "pressed": False},
        ),
        ("CREW_REFUSE", "crew clear", {"reason": 2}),
        ("CREW_KEEPALIVE", "crew c2s", {}),
        ("CREW_LOOK", "crew c2s", {"scale": 2}),
        ("CREW_KEY", "crew c2s", {"gen": 9, "scancode": 0x1E, "down": True, "extended": False}),
        ("CREW_BUTTON", "crew c2s", {"gen": 9, "button": 0, "down": True, "x": 32768, "y": 16384}),
        ("CREW_WHEEL", "crew c2s", {"gen": 9, "dx": 0, "dy": -120, "x": 100, "y": 65535}),
        ("CREW_MOVE", "crew c2s", {"gen": 9, "x": 65535, "y": 0}),
        ("CREW_TEXT", "crew c2s", {"gen": 9, "text": "héllo\n"}),
        ("CREW_RELEASE", "crew c2s", {}),
        ("CREW_APP", "crew c2s", {"entry": 2}),
        ("CREW_ADMIN", "crew c2s", {"entry": 0}),
        ("CREW_CLOSE", "crew c2s", {}),
        (
            "CREW_READY",
            "crew s2c",
            {
                "grant_id": grant_id,
                "tier": 3,
                "app": 2,
                "flags": 0,
                "now_ms": 1796600000000,
                "grant_ends_ms": 1796601800000,
                "idle_s": 900,
                "silence_s": 60,
                "attach": 1,
            },
        ),
        (
            "CREW_SCREEN",
            "crew s2c",
            {
                "gen": 9,
                "desktop": 0,
                "input_open": True,
                "hold": 0,
                "source": [3440, 1440],
                "view": [760, 0, 1920, 1440],
                "layout": 0x04090409,
            },
        ),
        (
            "CREW_STILL_HEAD",
            "crew s2c",
            {
                "still": 12,
                "gen": 9,
                "taken_ms": 1796600012345,
                "width": 960,
                "height": 720,
                "scale": 2,
                "length": len(png),
                "sha": ref.sha256(png).hex(),
            },
        ),
        ("CREW_STILL_DATA", "crew s2c", {"still": 12, "offset": 0, "data": png.hex()}),
        ("CREW_STILL_NONE", "crew s2c", {"gen": 9, "reason": 3}),
        ("CREW_RESULT", "crew s2c", {"what": 1, "arg": 2, "result": 0}),
        ("CREW_END", "crew s2c", {"reason": 7}),
        ("CREW_APPS", "crew s2c", {"labels": ["Notepad", "Visual Studio Code"]}),
    ]
    return [
        {"name": name, "channel": channel, "fields": fields, "bytes": _encode(name, fields).hex()}
        for name, channel, fields in rows
    ]


def _encode(name: str, fields: dict) -> bytes:
    f = dict(fields)
    for key in ("grant_id", "sha", "data"):
        if key in f:
            f[key] = bytes.fromhex(f[key])
    for key in ("source", "view"):
        if key in f:
            f[key] = tuple(f[key])
    return getattr(crew, "encode_" + name.lower())(**f)


def _sealed(keys: dict[str, bytes]) -> list[dict]:
    rows = [
        ("crew c2s", 0, crew.encode_crew_look(2)),
        ("crew c2s", 1, crew.encode_crew_key(9, 0x1E, True, False)),
        ("crew s2c", 0, crew.encode_crew_still_none(9, 3)),
        ("crew s2c", 41, crew.encode_crew_end(7)),
    ]
    out = []
    for name, counter, plaintext in rows:
        frame = crew.seal_crew(keys[name], counter, plaintext)
        out.append(
            {
                "key": name,
                "counter": counter,
                "plaintext": plaintext.hex(),
                "frame": frame.hex(),
                "desk_link": crew.desk_link_message(frame),
            }
        )
    return out


def _card_scan() -> list[dict]:
    """The guard's card-number rule on text: what the crew types and what the picture scan
    reads. The numbers are the card networks' published test numbers."""
    rows = [
        ("a test Visa, grouped by spaces", "4242 4242 4242 4242", True),
        ("the same, grouped by hyphens", "4242-4242-4242-4242", True),
        ("the same, not grouped", "pay with 4242424242424242 now", True),
        ("with an expiry after it", "4242 4242 4242 4242 12/29", True),
        ("with a security code after it", "4242424242424242 123", True),
        ("a test Mastercard", "5555 5555 5555 4444", True),
        ("a test Mastercard of the 2-series", "2223003122003222", True),
        ("a test American Express", "3782 822463 10005", True),
        ("a test UnionPay of 19 digits", "6205 5000 0000 0000 004", True),
        ("full-width digits", "４２４２４２４２４２４２４２４２", True),
        ("a first digit no card network is known to use", "7242 4242 4242 4245", True),
        ("a plus sign in front does not excuse it", "+4242 4242 4242 4242", True),
        ("a short group before the number is left out of it", "12 4242 4242 4242 4242", True),
        ("a short last group, as a 13-digit number is written", "4222 2222 2222 2", True),
        ("cut by a line break", "4242 4242\n4242 4242", True),
        ("cut by a carriage return and a line break", "4242 4242\r\n4242 4242", True),
        ("two spaces between the groups", "4242  4242  4242  4242", True),
        ("tabs between the groups", "4242\t4242\t4242\t4242", True),
        ("no-break spaces between the groups", "4242\u00a04242\u00a04242\u00a04242", True),
        ("full stops between the groups", "4242.4242.4242.4242", True),
        ("a full stop and a space between the groups", "4242. 4242. 4242. 4242", True),
        ("sixteen digits that fail the Luhn check", "4242 4242 4242 4241", False),
        ("nothing but zeros", "0000 0000 0000 0000", False),
        ("a row of prices that are all zero", "0.00 0.00 0.00 0.00 0.00", False),
        ("groups of two and three digits, as a phone number", "+62 812-3456-7899", False),
        ("a card number in pairs of digits", "42 42 42 42 42 42 42 42", False),
        ("a card number digit by digit", "4 2 4 2 4 2 4 2 4 2 4 2 4 2 4 2", False),
        ("a version beside a build number", "v1.2.3 10.0.19045.3803", False),
        ("a time in milliseconds that fails the Luhn check", "1796600000000", False),
        ("a phone number that fails the Luhn check", "+62 812-3456-7890", False),
        ("a longer number that only contains one", "94242424242424242", False),
        ("a hyphen with spaces round it", "4242 - 4242 - 4242 - 4242", False),
        ("slashes between the groups", "4242/4242/4242/4242", False),
        ("no digits at all", "open the settings page", False),
    ]
    for name, text, card in rows:
        assert crew.has_card_number(text) is card, name
    return [{"name": name, "text": text, "card": card} for name, text, card in rows]


def build() -> dict:
    _, th, _ = base._signoff()
    signon, keys = _signon()
    return {
        "about": (
            "Test vectors for docs/desktop/crew.md, version 1: the crew channel. Built by "
            "tests/desktop_protocol/make_crew_vectors.py; do not edit by hand. All binary "
            "values are hex. The keys are test keys derived from the seeds shown: never use "
            "them. v1.json is not changed by anything here."
        ),
        "version": crew.VERSION,
        "config": {"origin": base.ORIGIN, "rp_id": base.RP_ID},
        "keys": {
            "agent_identity": base._key_entry("agent identity"),
            "passkey": base._key_entry("passkey"),
            "grant_key": _key_entry("grant key"),
            "crew_ephemeral": _key_entry("crew ephemeral"),
            "server_ephemeral": _key_entry("server eph"),
        },
        "grant": _grant_section(th),
        "refused_grant_bodies": _refused_bodies(),
        "refused_grant_touches": _refused_touches(th),
        "signon": signon,
        "sealed": _sealed(keys),
        "messages": _messages(),
        "card_scan": _card_scan(),
    }


def render() -> str:
    return json.dumps(build(), indent=2, ensure_ascii=False) + "\n"


def main() -> None:
    VECTORS.parent.mkdir(parents=True, exist_ok=True)
    VECTORS.write_text(render(), encoding="utf-8")
    print(f"wrote {VECTORS}")


if __name__ == "__main__":
    main()
