"""Reference implementation of the byte-exact parts of ``docs/desktop/crew.md``.

The crew channel is the separate, captain-granted way for firstmate's AI agents to act on
the PC's desktop. Like ``reference.py`` this is test code: it produces the crew channel's
test vectors (``docs/desktop/vectors/crew-v1.json``) and is written to be compared with the
document section by section. It builds on ``reference.py`` and changes nothing in it, so the
captain's own protocol and its vectors stay byte for byte what they were.

Every multi-byte integer is big-endian. Section numbers refer to ``crew.md``.
"""

from __future__ import annotations

import struct
from dataclasses import dataclass

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

from tests.desktop_protocol import reference as ref
from tests.desktop_protocol.reference import ProtocolError

VERSION = 1

# ---- labels (section 5.1) ----------------------------------------------------------------
LABEL_GRANT = b"hive-desktop/1 grant\x00"
LABEL_CREW = b"hive-desktop/1 crew\x00"
LABEL_CREW_PROOF = b"hive-desktop/1 crew-proof\x00"
CREW_KEY_NAMES = ("crew c2s", "crew s2c")

# ---- message types -----------------------------------------------------------------------
# The captain's session, auth channel, client to agent, sealed (section 5.3).
GRANT_REQ, GRANT_ASSERT, CREW_CTL = 0x16, 0x17, 0x18
# The captain's session, auth channel, agent to client, sealed (section 5.3).
GRANT_CHALLENGE, GRANT_RESULT, GRANT_STATE = 0x28, 0x29, 0x2A
# The captain's session, ctl channel, agent to client, sealed (section 9.3).
CREW_POINTER = 0x55
# The crew link, in the clear until both sides have keys (section 6.2).
CREW_HELLO, CREW_CHALLENGE, CREW_PROOF, CREW_REFUSE = 0x60, 0x61, 0x62, 0x63
# The crew link, crew tool to agent, sealed (section 7.1).
CREW_KEEPALIVE, CREW_LOOK, CREW_KEY, CREW_BUTTON = 0x64, 0x65, 0x66, 0x67
CREW_WHEEL, CREW_MOVE, CREW_TEXT, CREW_RELEASE = 0x68, 0x69, 0x6A, 0x6B
CREW_APP, CREW_ADMIN, CREW_CLOSE = 0x6C, 0x6D, 0x6E
# The crew link, agent to crew tool, sealed (section 7.2).
CREW_READY, CREW_SCREEN, CREW_STILL_HEAD, CREW_STILL_DATA = 0x70, 0x71, 0x72, 0x73
CREW_STILL_NONE, CREW_RESULT, CREW_END, CREW_APPS = 0x74, 0x75, 0x76, 0x77

# ---- the SCREEN capability bit that announces the crew channel (section 5.3) -------------
CAP_CREW = 0x0010  # bit 4

# ---- limits (section 12) -----------------------------------------------------------------
GRANT_BODY_LEN = 103
TASK_LABEL_LEN = 32
TASK_LABEL_CHARS = frozenset(b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._-")
APP_NONE = 255
MAX_CREW_APPS = 16
MAX_ADMIN_ENTRIES = 8
FLAG_HANDOVER = 0x01
# The longest grant for each tier, in minutes. Tier 5 is not a grant (section 3.2).
TIER_CAP_MINUTES = {1: 60, 2: 30, 3: 60, 4: 30}
ONE_APP_TIERS = (1, 3)
MAX_CREW_FRAME = 12288  # counter, ciphertext and tag: what fits a desk-link message as hex
MAX_STILL_CHUNK = 12000
MAX_STILL_BYTES = 8 * 1024 * 1024
STILL_SCALES = (1, 2, 4)
TRANSCRIPT_LEN = 361


# ---- the grant (section 5) ---------------------------------------------------------------


@dataclass(frozen=True)
class Grant:
    """What one passkey touch of the captain's signs (section 5.2)."""

    tier: int
    app: int
    handover: bool
    minutes: int
    task: str
    crew_key: bytes


def encode_grant_body(g: Grant) -> bytes:
    """The 103 bytes the touch covers. Every field has a fixed length."""
    body = (
        bytes((VERSION, g.tier, g.app, FLAG_HANDOVER if g.handover else 0))
        + struct.pack(">H", g.minutes)
        + g.task.encode("ascii").ljust(TASK_LABEL_LEN, b"\x00")
        + g.crew_key
    )
    check_grant_body(body)
    return body


def grant_body_verdict(body: bytes) -> str:
    """The supervisor's checks on a proposed grant, in order. Returns ``"ok"`` or the audit
    word for the first check that failed (section 5.4). These are the checks that need no
    knowledge of the PC; the PC's own policy, the guard and the state come after them."""
    if len(body) != GRANT_BODY_LEN:
        return "length"
    version, tier, app, flags = body[0], body[1], body[2], body[3]
    (minutes,) = struct.unpack(">H", body[4:6])
    label, crew_key = body[6 : 6 + TASK_LABEL_LEN], body[6 + TASK_LABEL_LEN :]
    if version != VERSION:
        return "version"
    if tier not in TIER_CAP_MINUTES:
        return "tier"
    if tier in ONE_APP_TIERS:
        if app >= MAX_CREW_APPS:
            return "app"
    elif app != APP_NONE:
        return "app"
    if flags & ~FLAG_HANDOVER:
        return "flags"
    if not 1 <= minutes <= TIER_CAP_MINUTES[tier]:
        return "minutes"
    text = label.rstrip(b"\x00")
    if not text or b"\x00" in text or not set(text) <= TASK_LABEL_CHARS:
        return "label"
    try:
        ref.public_key_from_point(crew_key)
    except ProtocolError:
        return "crew-key"
    return "ok"


def check_grant_body(body: bytes) -> None:
    verdict = grant_body_verdict(body)
    if verdict != "ok":
        raise ProtocolError(verdict)


def decode_grant_body(body: bytes) -> Grant:
    check_grant_body(body)
    (minutes,) = struct.unpack(">H", body[4:6])
    return Grant(
        tier=body[1],
        app=body[2],
        handover=bool(body[3] & FLAG_HANDOVER),
        minutes=minutes,
        task=body[6 : 6 + TASK_LABEL_LEN].rstrip(b"\x00").decode("ascii"),
        crew_key=body[6 + TASK_LABEL_LEN :],
    )


def grant_challenge(th: bytes, grant_nonce: bytes, body: bytes) -> bytes:
    """Section 5.3: what the passkey signs. It covers the sign-off this session began with,
    a fresh nonce and every byte of the grant, so a touch made for one grant fits no other."""
    if len(th) != 32 or len(grant_nonce) != ref.NONCE_LEN or len(body) != GRANT_BODY_LEN:
        raise ProtocolError("length")
    return ref.sha256(LABEL_GRANT + th + grant_nonce + body)


def encode_grant_req(body: bytes) -> bytes:
    check_grant_body(body)
    return bytes((GRANT_REQ,)) + body


def encode_grant_challenge(grant_nonce: bytes) -> bytes:
    if len(grant_nonce) != ref.NONCE_LEN:
        raise ProtocolError("length")
    return bytes((GRANT_CHALLENGE,)) + grant_nonce


def encode_grant_assert(a: ref.Assertion) -> bytes:
    return bytes((GRANT_ASSERT,)) + ref.assertion_body(a)


def encode_grant_result(
    status: int, grant_id: bytes, grant_ends_ms: int, ends_ms: int, secure_until_ms: int
) -> bytes:
    if not 1 <= status <= 8 or len(grant_id) != 16:
        raise ProtocolError("grant result")
    if status != 1 and (any(grant_id) or grant_ends_ms):
        raise ProtocolError("grant result")
    return (
        bytes((GRANT_RESULT, status))
        + grant_id
        + struct.pack(">QQQ", grant_ends_ms, ends_ms, secure_until_ms)
    )


def encode_crew_ctl(verb: int, grant_id: bytes) -> bytes:
    if not 1 <= verb <= 5 or len(grant_id) != 16:
        raise ProtocolError("crew ctl")
    return bytes((CREW_CTL, verb)) + grant_id


def encode_grant_state(
    grant_id: bytes,
    state: int,
    reason: int,
    tier: int,
    app: int,
    flags: int,
    grant_ends_ms: int,
    actions: int,
    blocks: int,
    task: str,
) -> bytes:
    if len(grant_id) != 16 or not 0 <= state <= 7 or not 0 <= reason <= 13 or flags & ~0x0F:
        raise ProtocolError("grant state")
    label = task.encode("ascii")
    if len(label) > TASK_LABEL_LEN or not set(label) <= TASK_LABEL_CHARS:
        raise ProtocolError("label")
    return (
        bytes((GRANT_STATE,))
        + grant_id
        + struct.pack(">BBBBBQIH", state, reason, tier, app, flags, grant_ends_ms, actions, blocks)
        + label.ljust(TASK_LABEL_LEN, b"\x00")
    )


def encode_crew_pointer(gen: int, x: int, y: int, shown: bool, pressed: bool) -> bytes:
    return struct.pack(
        ">BHHHB", CREW_POINTER, gen, x, y, (1 if shown else 0) | (2 if pressed else 0)
    )


# ---- the crew link's sign-on (section 6) -------------------------------------------------


def crew_transcript(
    grant_id: bytes,
    crew_nonce: bytes,
    crew_eph: bytes,
    server_nonce: bytes,
    server_eph: bytes,
    agent_identity: bytes,
    crew_key: bytes,
) -> bytes:
    """``Tc``: 361 bytes, every field fixed length (section 6.1)."""
    for value, size in (
        (grant_id, 16),
        (crew_nonce, ref.NONCE_LEN),
        (server_nonce, ref.NONCE_LEN),
        (crew_eph, ref.POINT_LEN),
        (server_eph, ref.POINT_LEN),
        (agent_identity, ref.POINT_LEN),
        (crew_key, ref.POINT_LEN),
    ):
        if len(value) != size:
            raise ProtocolError("transcript field length")
    return b"".join(
        (
            LABEL_CREW,
            bytes((VERSION,)),
            grant_id,
            crew_nonce,
            crew_eph,
            server_nonce,
            server_eph,
            agent_identity,
            crew_key,
        )
    )


def crew_proof_message(tch: bytes) -> bytes:
    """What the crew tool signs with the grant's key: never the bare transcript, which the
    agent's identity key signs, so the two signatures cannot stand in for each other."""
    if len(tch) != 32:
        raise ProtocolError("length")
    return LABEL_CREW_PROOF + tch


def derive_crew_keys(shared: bytes, tch: bytes) -> dict[str, bytes]:
    """Section 6.3: the same derivation as the captain's keys, under names of the crew's own."""
    return {
        name: HKDF(
            algorithm=hashes.SHA256(),
            length=32,
            salt=tch,
            info=ref.KEY_INFO_PREFIX + name.encode(),
        ).derive(shared)
        for name in CREW_KEY_NAMES
    }


def encode_crew_hello(crew_nonce: bytes, crew_eph: bytes) -> bytes:
    if len(crew_nonce) != ref.NONCE_LEN or len(crew_eph) != ref.POINT_LEN:
        raise ProtocolError("length")
    return bytes((CREW_HELLO, VERSION)) + crew_nonce + crew_eph


def decode_crew_hello(message: bytes) -> tuple[bytes, bytes]:
    if len(message) != 2 + ref.NONCE_LEN + ref.POINT_LEN or message[0] != CREW_HELLO:
        raise ProtocolError("crew hello")
    if message[1] != VERSION:
        raise ProtocolError("version")
    crew_eph = message[2 + ref.NONCE_LEN :]
    ref.public_key_from_point(crew_eph)
    return message[2 : 2 + ref.NONCE_LEN], crew_eph


def encode_crew_challenge(
    grant_id: bytes, server_nonce: bytes, server_eph: bytes, identity_sig: bytes
) -> bytes:
    if (
        len(grant_id) != 16
        or len(server_nonce) != ref.NONCE_LEN
        or len(server_eph) != ref.POINT_LEN
        or len(identity_sig) != 64
    ):
        raise ProtocolError("length")
    return bytes((CREW_CHALLENGE, VERSION)) + grant_id + server_nonce + server_eph + identity_sig


def decode_crew_challenge(message: bytes) -> tuple[bytes, bytes, bytes, bytes]:
    if len(message) != 2 + 16 + ref.NONCE_LEN + ref.POINT_LEN + 64 or message[0] != CREW_CHALLENGE:
        raise ProtocolError("crew challenge")
    if message[1] != VERSION:
        raise ProtocolError("version")
    r = ref._Reader(message[2:])
    return r.take(16), r.take(ref.NONCE_LEN), r.take(ref.POINT_LEN), r.take(64)


def encode_crew_proof(grant_sig: bytes) -> bytes:
    if len(grant_sig) != 64:
        raise ProtocolError("length")
    return bytes((CREW_PROOF,)) + grant_sig


def decode_crew_proof(message: bytes) -> bytes:
    if len(message) != 65 or message[0] != CREW_PROOF:
        raise ProtocolError("crew proof")
    return message[1:]


def encode_crew_refuse(reason: int) -> bytes:
    if reason not in (1, 2, 3):
        raise ProtocolError("reason")
    return bytes((CREW_REFUSE, reason))


def crew_proof_ok(crew_key: bytes, tch: bytes, grant_sig: bytes) -> bool:
    """The supervisor's one check at sign-on: the grant's own key signed this transcript."""
    return ref.verify_raw(crew_key, crew_proof_message(tch), grant_sig)


# ---- sealed frames on the crew link (section 6.4) ----------------------------------------


MAX_CREW_COUNTER = 2**56  # so that a sealed frame always begins with a zero byte


def seal_crew(key: bytes, counter: int, plaintext: bytes) -> bytes:
    """The frame of protocol.md section 7.1, under a crew key and the crew link's limit."""
    if counter >= MAX_CREW_COUNTER:
        raise ProtocolError("counter")
    frame = ref.seal(key, counter, plaintext)
    if len(frame) > MAX_CREW_FRAME:
        raise ProtocolError("frame too long")
    return frame


def open_crew(key: bytes, frame: bytes) -> tuple[int, bytes]:
    if len(frame) > MAX_CREW_FRAME or frame_kind(frame) != "sealed":
        raise ProtocolError("frame")
    return ref.open_sealed(key, frame)


def frame_kind(frame: bytes) -> str:
    """Section 6.5: how the net helper tells crew frames apart, by the first byte and the
    one exact length of each sign-on message. It needs no key to do it."""
    if len(frame) == 99 and frame[0] == CREW_HELLO:
        return "hello"
    if len(frame) == 65 and frame[0] == CREW_PROOF:
        return "proof"
    if 8 + 1 + 16 <= len(frame) <= MAX_CREW_FRAME and frame[0] == 0:
        return "sealed"
    return "bad"


def desk_link_message(frame: bytes) -> str:
    """Section 6.5: how one crew frame, sealed or not, rides the desk link and the crew
    tool's websocket. Lower-case hex, no spaces, no other key."""
    if not 0 < len(frame) <= MAX_CREW_FRAME:
        raise ProtocolError("frame")
    return '{"t":"crew","d":"' + frame.hex() + '"}'


# ---- crew tool to agent, sealed (section 7.1) --------------------------------------------


def encode_crew_keepalive() -> bytes:
    return bytes((CREW_KEEPALIVE,))


def encode_crew_look(scale: int) -> bytes:
    if scale not in STILL_SCALES:
        raise ProtocolError("scale")
    return bytes((CREW_LOOK, scale))


def encode_crew_key(gen: int, scancode: int, down: bool, extended: bool) -> bytes:
    return bytes((CREW_KEY,)) + ref.encode_key(gen, scancode, down, extended)[1:]


def encode_crew_button(gen: int, button: int, down: bool, x: int, y: int) -> bytes:
    return bytes((CREW_BUTTON,)) + ref.encode_button(gen, button, down, x, y)[1:]


def encode_crew_wheel(gen: int, dx: int, dy: int, x: int, y: int) -> bytes:
    return bytes((CREW_WHEEL,)) + ref.encode_wheel(gen, dx, dy, x, y)[1:]


def encode_crew_move(gen: int, x: int, y: int) -> bytes:
    return bytes((CREW_MOVE,)) + ref.encode_move(gen, x, y)[1:]


def encode_crew_text(gen: int, text: str) -> bytes:
    return bytes((CREW_TEXT,)) + ref.encode_text(gen, text)[1:]


def encode_crew_release() -> bytes:
    return bytes((CREW_RELEASE,))


def encode_crew_app(entry: int) -> bytes:
    if not 0 <= entry < MAX_CREW_APPS:
        raise ProtocolError("entry")
    return bytes((CREW_APP, entry))


def encode_crew_admin(entry: int) -> bytes:
    if not 0 <= entry < MAX_ADMIN_ENTRIES:
        raise ProtocolError("entry")
    return bytes((CREW_ADMIN, entry))


def encode_crew_close() -> bytes:
    return bytes((CREW_CLOSE,))


# ---- agent to crew tool, sealed (section 7.2) --------------------------------------------


def encode_crew_ready(
    grant_id: bytes,
    tier: int,
    app: int,
    flags: int,
    now_ms: int,
    grant_ends_ms: int,
    idle_s: int,
    silence_s: int,
    attach: int,
) -> bytes:
    if len(grant_id) != 16 or tier not in TIER_CAP_MINUTES or not 1 <= attach <= 3:
        raise ProtocolError("crew ready")
    return (
        bytes((CREW_READY,))
        + grant_id
        + struct.pack(
            ">BBBQQHHB", tier, app, flags, now_ms, grant_ends_ms, idle_s, silence_s, attach
        )
    )


def encode_crew_screen(
    gen: int,
    desktop: int,
    input_open: bool,
    hold: int,
    source: tuple[int, int],
    view: tuple[int, int, int, int],
    layout: int,
) -> bytes:
    if desktop not in (0, 1, 2) or not 0 <= hold <= 4:
        raise ProtocolError("crew screen")
    return struct.pack(
        ">BHBBB6HI", CREW_SCREEN, gen, desktop, 1 if input_open else 0, hold, *source, *view, layout
    )


def encode_crew_still_head(
    still: int,
    gen: int,
    taken_ms: int,
    width: int,
    height: int,
    scale: int,
    length: int,
    sha: bytes,
) -> bytes:
    if scale not in STILL_SCALES or not 0 < length <= MAX_STILL_BYTES or len(sha) != 32:
        raise ProtocolError("still head")
    if not width or not height:
        raise ProtocolError("still head")
    return (
        struct.pack(
            ">BIHQHHBI", CREW_STILL_HEAD, still, gen, taken_ms, width, height, scale, length
        )
        + sha
    )


def encode_crew_still_data(still: int, offset: int, data: bytes) -> bytes:
    if not 0 < len(data) <= MAX_STILL_CHUNK or offset + len(data) > MAX_STILL_BYTES:
        raise ProtocolError("still data")
    return struct.pack(">BIIH", CREW_STILL_DATA, still, offset, len(data)) + data


def encode_crew_still_none(gen: int, reason: int) -> bytes:
    if not 1 <= reason <= 5:
        raise ProtocolError("reason")
    return struct.pack(">BHB", CREW_STILL_NONE, gen, reason)


def encode_crew_result(what: int, arg: int, result: int) -> bytes:
    if what not in (1, 2):
        raise ProtocolError("what")
    return bytes((CREW_RESULT, what, arg, result))


def encode_crew_end(reason: int) -> bytes:
    if not 1 <= reason <= 13:
        raise ProtocolError("reason")
    return bytes((CREW_END, reason))


def encode_crew_apps(labels: list[str]) -> bytes:
    return bytes((CREW_APPS,)) + ref.encode_apps(labels)[1:]


def still_chunks(still: int, png: bytes) -> list[bytes]:
    """Section 7.3: one still is a head and then its bytes in order, in pieces."""
    return [
        encode_crew_still_data(still, at, png[at : at + MAX_STILL_CHUNK])
        for at in range(0, len(png), MAX_STILL_CHUNK)
    ]


# ---- the card-number rule of the financial guard (financial-guard.md, section 5) ---------

_FULLWIDTH_ZERO = 0xFF10


def _digit_value(ch: str) -> int | None:
    code = ord(ch)
    if 0x30 <= code <= 0x39:
        return code - 0x30
    if _FULLWIDTH_ZERO <= code <= _FULLWIDTH_ZERO + 9:
        return code - _FULLWIDTH_ZERO
    return None


def luhn_ok(digits: list[int]) -> bool:
    total = 0
    for place, digit in enumerate(reversed(digits)):
        if place % 2:
            digit *= 2
            if digit > 9:
                digit -= 9
        total += digit
    return total % 10 == 0


# The white space of the rule, listed so that every implementation has the same set.
_WHITE_SPACE = frozenset(
    [
        *range(0x09, 0x0E),
        0x20,
        0x85,
        0xA0,
        0x1680,
        *range(0x2000, 0x200B),
        0x2028,
        0x2029,
        0x202F,
        0x205F,
        0x3000,
    ]
)


def _card_shaped(digits: list[int]) -> bool:
    return 13 <= len(digits) <= 19 and any(digits) and luhn_ok(digits)


def has_card_number(text: str) -> bool:
    """True when ``text`` holds what the guard treats as a payment card number.

    Digits are ASCII or full-width. A **group** is digits with nothing between them. A
    **separator** is one hyphen by itself, or any unbroken stretch of white space and full
    stops. A **run** is groups joined by one separator each; anything else ends the run.
    The text has a card number when some stretch of whole, neighbouring groups of one run has
    13 to 19 digits in all, passes the Luhn check, is not all zeros, and has four or more
    digits in every group but its last. So ``4242 4242 4242 4242 12/29`` is caught although an
    expiry follows the number.

    No first digit and no sign before the number excuses it. The last two conditions are the
    captain's choice of the narrower rule: a row of prices or of small numbers is not a card
    number, and neither is a card number written in groups shorter than four digits.

    The rule errs towards "yes": a false alarm costs a new grant, a miss does not come back.
    """
    groups: list[list[int]] = []
    joint = ""  # what has been seen since the last digit: "", "soft" or "hyphen"
    hit = False

    def close() -> None:
        nonlocal hit
        for first in range(len(groups)):
            stretch: list[int] = []
            for group in groups[first:]:
                stretch = stretch + group
                if len(stretch) > 19:
                    break
                if _card_shaped(stretch):
                    hit = True
                if len(group) < 4:
                    break  # a short group may only be the last of a stretch
        groups.clear()

    for ch in text:
        value = _digit_value(ch)
        if value is not None:
            if joint or not groups:
                groups.append([])
            groups[-1].append(value)
            joint = ""
        elif groups and (ord(ch) in _WHITE_SPACE or ch == ".") and joint != "hyphen":
            joint = "soft"
        elif groups and ch == "-" and not joint:
            joint = "hyphen"
        else:
            close()
            joint = ""
    close()
    return hit
