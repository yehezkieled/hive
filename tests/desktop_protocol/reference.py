"""Reference implementation of the byte-exact parts of ``docs/desktop/protocol.md``.

The Desktop agent is written in Rust and its client in JavaScript; neither lives here. This
module exists so the protocol's test vectors (``docs/desktop/vectors/v1.json``) are produced
and checked by code that follows the specification section by section. It is test code: it
is not imported by the desk, and it favours being easy to compare with the document over
being fast.

Every multi-byte integer is big-endian. Section numbers refer to ``protocol.md``.
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import struct
from dataclasses import dataclass

from cryptography.exceptions import InvalidSignature, InvalidTag
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.utils import (
    decode_dss_signature,
    encode_dss_signature,
)
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

VERSION = 1

# ---- labels (section 6.2) ----------------------------------------------------------------
LABEL_SIGNOFF = b"hive-desktop/1 signoff\x00"
LABEL_TOUCH = b"hive-desktop/1 touch\x00"
LABEL_PROVE = b"hive-desktop/1 enrol-prove\x00"
LABEL_LINK = b"hive-desktop/1 link\x00"
LABEL_LINK_ACK = b"hive-desktop/1 link-ack\x00"
KEY_INFO_PREFIX = b"hive-desktop/1 key "
KEY_NAMES = ("auth c2s", "auth s2c", "ctl c2s", "ctl s2c", "ptr c2s")

# ---- intents (section 6.3) ---------------------------------------------------------------
INTENT_OPEN, INTENT_OFF, INTENT_ENROL = 1, 2, 3

# ---- message types -----------------------------------------------------------------------
# Sign-off, in the clear on the auth channel (section 6.3).
HELLO, CHALLENGE, ASSERT, REFUSE, ENROL_KEY, ENROL_PROVE = 0x01, 0x02, 0x03, 0x04, 0x05, 0x06
# Development profiles only, never in the service build (section 13).
DEV_ASSERT = 0x07
# auth channel, client to agent, sealed (section 8.1).
KEEPALIVE, TOUCH_REQ, TOUCH_ASSERT, CLOSE, LINK_REPORT, SAS = 0x10, 0x11, 0x12, 0x13, 0x14, 0x15
# auth channel, agent to client, sealed (section 8.2).
READY, TOUCH_CHALLENGE, TOUCH_RESULT, NOTICE, END = 0x20, 0x21, 0x22, 0x23, 0x24
OFF_DONE, ENROL_WAIT, ENROL_DONE = 0x25, 0x26, 0x27
# ctl channel, client to agent, sealed (section 8.3).
KEY, BUTTON, WHEEL, TOUCH = 0x30, 0x31, 0x32, 0x33
TILE, VIEW, TEXT, RELEASE = 0x34, 0x35, 0x36, 0x37
# ptr channel, client to agent, sealed (section 8.4).
MOVE, TOUCH_MOVE = 0x40, 0x41
# ctl channel, agent to client, sealed (section 8.5).
SCREEN, CURSOR_SHAPE, CURSOR_USE, TILE_RESULT, APPS = 0x50, 0x51, 0x52, 0x53, 0x54

# ---- limits (section 11) -----------------------------------------------------------------
MAX_CREDENTIAL_ID = 255
MAX_CREDENTIALS = 8
MAX_AUTHENTICATOR_DATA = 256
MAX_CLIENT_DATA = 1024
MAX_SIGNATURE = 72
MAX_TEXT = 4096
MAX_CURSOR_SIDE = 64
MAX_LABEL = 32
MAX_APPS = 16

# Authenticator data flags (WebAuthn Level 3, section 6.1).
FLAG_UP, FLAG_UV, FLAG_BE, FLAG_BS = 0x01, 0x04, 0x08, 0x10

POINT_LEN = 65  # an uncompressed P-256 point: 0x04, X, Y
NONCE_LEN = 32
CURVE = ec.SECP256R1()


class ProtocolError(ValueError):
    """A message that the specification says to refuse."""


def sha256(data: bytes) -> bytes:
    return hashlib.sha256(data).digest()


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


# ---- keys --------------------------------------------------------------------------------


def private_key_from_seed(seed: bytes) -> ec.EllipticCurvePrivateKey:
    """A fixed test key: the scalar is SHA-256(seed) reduced into the curve's range.

    Test keys are derived from a readable label so the vectors hold no random secrets.
    """
    order = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
    scalar = int.from_bytes(sha256(seed), "big") % (order - 1) + 1
    return ec.derive_private_key(scalar, CURVE)


def point_of(key: ec.EllipticCurvePrivateKey | ec.EllipticCurvePublicKey) -> bytes:
    public = key.public_key() if isinstance(key, ec.EllipticCurvePrivateKey) else key
    numbers = public.public_numbers()
    return b"\x04" + numbers.x.to_bytes(32, "big") + numbers.y.to_bytes(32, "big")


def public_key_from_point(point: bytes) -> ec.EllipticCurvePublicKey:
    """Section 6.4 step 1: a point is refused unless it is 65 bytes, uncompressed and on the
    curve. ``from_encoded_point`` checks the curve equation and rejects the identity."""
    if len(point) != POINT_LEN or point[0] != 0x04:
        raise ProtocolError("point")
    try:
        return ec.EllipticCurvePublicKey.from_encoded_point(CURVE, point)
    except ValueError as exc:
        raise ProtocolError("point") from exc


def sign_raw(key: ec.EllipticCurvePrivateKey, message: bytes) -> bytes:
    """ECDSA P-256 over SHA-256(message), as 64 bytes r || s (what WebCrypto verifies)."""
    der = key.sign(message, ec.ECDSA(hashes.SHA256(), deterministic_signing=True))
    r, s = decode_dss_signature(der)
    return r.to_bytes(32, "big") + s.to_bytes(32, "big")


def verify_raw(point: bytes, message: bytes, signature: bytes) -> bool:
    if len(signature) != 64:
        return False
    der = encode_dss_signature(
        int.from_bytes(signature[:32], "big"), int.from_bytes(signature[32:], "big")
    )
    return verify_der(point, message, der)


def sign_der(key: ec.EllipticCurvePrivateKey, message: bytes) -> bytes:
    """ECDSA P-256 over SHA-256(message), ASN.1 DER (what an authenticator returns)."""
    return key.sign(message, ec.ECDSA(hashes.SHA256(), deterministic_signing=True))


def verify_der(point: bytes, message: bytes, signature: bytes) -> bool:
    try:
        public_key_from_point(point).verify(signature, message, ec.ECDSA(hashes.SHA256()))
    except (InvalidSignature, ProtocolError, ValueError):
        return False
    return True


# ---- sign-off transcript and keys (sections 6.2 and 6.5) ---------------------------------


def transcript(
    intent: int,
    client_nonce: bytes,
    client_eph: bytes,
    server_nonce: bytes,
    server_eph: bytes,
    agent_identity: bytes,
    origin: str,
) -> bytes:
    """``T``: every field is fixed length, so the concatenation has one reading."""
    for value, size in (
        (client_nonce, NONCE_LEN),
        (server_nonce, NONCE_LEN),
        (client_eph, POINT_LEN),
        (server_eph, POINT_LEN),
        (agent_identity, POINT_LEN),
    ):
        if len(value) != size:
            raise ProtocolError("transcript field length")
    return b"".join(
        (
            LABEL_SIGNOFF,
            bytes((VERSION, intent)),
            client_nonce,
            client_eph,
            server_nonce,
            server_eph,
            agent_identity,
            sha256(origin.encode("utf-8")),
        )
    )


def touch_challenge(th: bytes, purpose: int, touch_nonce: bytes) -> bytes:
    """Section 6.7: a later passkey touch is tied to the sign-off it belongs to."""
    return sha256(LABEL_TOUCH + th + bytes((purpose,)) + touch_nonce)


def prove_challenge(th: bytes, prove_nonce: bytes) -> bytes:
    """Section 6.8: the proving assertion of a newly made passkey."""
    return sha256(LABEL_PROVE + th + prove_nonce)


def shared_secret(own: ec.EllipticCurvePrivateKey, peer_point: bytes) -> bytes:
    return own.exchange(ec.ECDH(), public_key_from_point(peer_point))


def derive_keys(shared: bytes, th: bytes) -> dict[str, bytes]:
    """Section 6.5: one HKDF-SHA-256 per key, salt ``th``, info naming the key."""
    return {
        name: HKDF(
            algorithm=hashes.SHA256(), length=32, salt=th, info=KEY_INFO_PREFIX + name.encode()
        ).derive(shared)
        for name in KEY_NAMES
    }


# ---- sealing (section 7) -----------------------------------------------------------------


def seal(key: bytes, counter: int, plaintext: bytes) -> bytes:
    """``counter`` (8 bytes) then AES-256-GCM ciphertext and tag; nonce is 4 zero bytes then
    the counter; no associated data (each key serves one channel in one direction)."""
    head = counter.to_bytes(8, "big")
    return head + AESGCM(key).encrypt(b"\x00\x00\x00\x00" + head, plaintext, None)


def open_sealed(key: bytes, frame: bytes) -> tuple[int, bytes]:
    if len(frame) < 8 + 16 + 1:
        raise ProtocolError("sealed frame too short")
    head = frame[:8]
    try:
        plaintext = AESGCM(key).decrypt(b"\x00\x00\x00\x00" + head, frame[8:], None)
    except InvalidTag as exc:
        raise ProtocolError("seal") from exc
    return int.from_bytes(head, "big"), plaintext


class OrderedReceiver:
    """Section 7.2, the reliable channels: the counter must be exactly the next one."""

    def __init__(self, key: bytes) -> None:
        self._key, self._next = key, 0

    def accept(self, frame: bytes) -> bytes:
        counter, plaintext = open_sealed(self._key, frame)
        if counter != self._next:
            raise ProtocolError("counter")
        self._next += 1
        return plaintext


class LatestReceiver:
    """Section 7.2, the ``ptr`` channel: a frame not newer than the last accepted is dropped."""

    def __init__(self, key: bytes) -> None:
        self._key, self._last = key, -1

    def accept(self, frame: bytes) -> bytes | None:
        counter, plaintext = open_sealed(self._key, frame)
        if counter <= self._last:
            return None
        self._last = counter
        return plaintext


# ---- sign-off messages (section 6.3) -----------------------------------------------------


def _short(value: bytes, limit: int) -> bytes:
    """One length byte, then the bytes."""
    if not 0 < len(value) <= min(limit, 255):
        raise ProtocolError("length")
    return bytes((len(value),)) + value


def _long(value: bytes, limit: int) -> bytes:
    """Two length bytes, then the bytes."""
    if not 0 < len(value) <= limit:
        raise ProtocolError("length")
    return struct.pack(">H", len(value)) + value


class _Reader:
    def __init__(self, data: bytes) -> None:
        self._data, self._at = data, 0

    def take(self, count: int) -> bytes:
        if count < 0 or self._at + count > len(self._data):
            raise ProtocolError("truncated")
        chunk = self._data[self._at : self._at + count]
        self._at += count
        return chunk

    def u8(self) -> int:
        return self.take(1)[0]

    def u16(self) -> int:
        return struct.unpack(">H", self.take(2))[0]

    def short(self, limit: int) -> bytes:
        size = self.u8()
        if not 0 < size <= limit:
            raise ProtocolError("length")
        return self.take(size)

    def long(self, limit: int) -> bytes:
        size = self.u16()
        if not 0 < size <= limit:
            raise ProtocolError("length")
        return self.take(size)

    def end(self) -> None:
        if self._at != len(self._data):
            raise ProtocolError("trailing bytes")


def encode_hello(intent: int, client_nonce: bytes, client_eph: bytes) -> bytes:
    if len(client_nonce) != NONCE_LEN or len(client_eph) != POINT_LEN:
        raise ProtocolError("length")
    return bytes((HELLO, VERSION, intent)) + client_nonce + client_eph


def decode_hello(message: bytes) -> tuple[int, bytes, bytes]:
    if len(message) != 3 + NONCE_LEN + POINT_LEN or message[0] != HELLO:
        raise ProtocolError("hello")
    if message[1] != VERSION:
        raise ProtocolError("version")
    if message[2] not in (INTENT_OPEN, INTENT_OFF, INTENT_ENROL):
        raise ProtocolError("intent")
    return message[2], message[3 : 3 + NONCE_LEN], message[3 + NONCE_LEN :]


def encode_challenge(
    server_nonce: bytes, server_eph: bytes, identity_sig: bytes, credentials: list[bytes]
) -> bytes:
    if len(server_nonce) != NONCE_LEN or len(server_eph) != POINT_LEN or len(identity_sig) != 64:
        raise ProtocolError("length")
    if len(credentials) > MAX_CREDENTIALS:
        raise ProtocolError("too many credentials")
    listed = b"".join(_short(c, MAX_CREDENTIAL_ID) for c in credentials)
    head = bytes((CHALLENGE, VERSION)) + server_nonce + server_eph + identity_sig
    return head + bytes((len(credentials),)) + listed


def decode_challenge(message: bytes) -> tuple[bytes, bytes, bytes, list[bytes]]:
    r = _Reader(message)
    if r.u8() != CHALLENGE:
        raise ProtocolError("challenge")
    if r.u8() != VERSION:
        raise ProtocolError("version")
    server_nonce, server_eph, identity_sig = r.take(NONCE_LEN), r.take(POINT_LEN), r.take(64)
    count = r.u8()
    if count > MAX_CREDENTIALS:
        raise ProtocolError("too many credentials")
    credentials = [r.short(MAX_CREDENTIAL_ID) for _ in range(count)]
    r.end()
    return server_nonce, server_eph, identity_sig, credentials


@dataclass(frozen=True)
class Assertion:
    credential_id: bytes
    authenticator_data: bytes
    client_data_json: bytes
    signature: bytes  # ASN.1 DER, as the authenticator returned it


def assertion_body(a: Assertion) -> bytes:
    return (
        _short(a.credential_id, MAX_CREDENTIAL_ID)
        + _long(a.authenticator_data, MAX_AUTHENTICATOR_DATA)
        + _long(a.client_data_json, MAX_CLIENT_DATA)
        + _short(a.signature, MAX_SIGNATURE)
    )


def parse_assertion_body(body: bytes) -> Assertion:
    r = _Reader(body)
    out = Assertion(
        r.short(MAX_CREDENTIAL_ID),
        r.long(MAX_AUTHENTICATOR_DATA),
        r.long(MAX_CLIENT_DATA),
        r.short(MAX_SIGNATURE),
    )
    r.end()
    return out


def encode_assert(a: Assertion) -> bytes:
    return bytes((ASSERT,)) + assertion_body(a)


def decode_assert(message: bytes) -> Assertion:
    if not message or message[0] != ASSERT:
        raise ProtocolError("assert")
    return parse_assertion_body(message[1:])


def encode_enrol_key(credential_id: bytes, public_point: bytes) -> bytes:
    public_key_from_point(public_point)
    return bytes((ENROL_KEY,)) + _short(credential_id, MAX_CREDENTIAL_ID) + public_point


def encode_enrol_prove(prove_nonce: bytes) -> bytes:
    if len(prove_nonce) != NONCE_LEN:
        raise ProtocolError("length")
    return bytes((ENROL_PROVE,)) + prove_nonce


def encode_refuse(reason: int) -> bytes:
    return bytes((REFUSE, reason))


# ---- the passkey check (section 6.6) -----------------------------------------------------


def _ccd_string(value: str) -> bytes:
    """WebAuthn Level 3, section 5.8.1.1, ``CCDToString``."""
    out = bytearray(b'"')
    for ch in value:
        code = ord(ch)
        if ch == '"':
            out += b'\\"'
        elif ch == "\\":
            out += b"\\\\"
        elif code >= 0x20:
            out += ch.encode("utf-8")
        else:
            out += b"\\u%04x" % code
    out += b'"'
    return bytes(out)


def expected_client_data_prefix(kind: str, challenge: bytes, origin: str) -> bytes:
    """WebAuthn Level 3, section 5.8.1.2, with no ``topOrigin``: the desk page is never
    framed, so ``crossOrigin`` must be false."""
    return b"".join(
        (
            b'{"type":',
            _ccd_string(kind),
            b',"challenge":',
            _ccd_string(b64url(challenge)),
            b',"origin":',
            _ccd_string(origin),
            b',"crossOrigin":false',
        )
    )


def client_data_ok(client_data_json: bytes, kind: str, challenge: bytes, origin: str) -> bool:
    expected = expected_client_data_prefix(kind, challenge, origin)
    if not client_data_json.startswith(expected) or len(client_data_json) <= len(expected):
        return False
    return client_data_json[len(expected)] in (0x7D, 0x2C)  # "}" or ","


@dataclass
class Credential:
    credential_id: bytes
    public_point: bytes
    sign_count: int = 0


def check_assertion(
    a: Assertion, challenge: bytes, origin: str, rp_id: str, credential: Credential
) -> str:
    """The checks of section 6.6 in order. Returns ``"ok"`` or the audit word for the first
    check that failed; the client is only ever told "refused"."""
    if not hmac.compare_digest(a.credential_id, credential.credential_id):
        return "credential"
    if not client_data_ok(a.client_data_json, "webauthn.get", challenge, origin):
        return "client-data"
    data = a.authenticator_data
    if len(data) < 37:
        return "authenticator-data"
    if not hmac.compare_digest(data[:32], sha256(rp_id.encode("utf-8"))):
        return "rp-id"
    flags = data[32]
    if not flags & FLAG_UP:
        return "not-present"
    if not flags & FLAG_UV:
        return "not-verified"
    if flags & FLAG_BS and not flags & FLAG_BE:
        return "backup-flags"
    if not verify_der(credential.public_point, data + sha256(a.client_data_json), a.signature):
        return "signature"
    count = int.from_bytes(data[33:37], "big")
    if (count or credential.sign_count) and count <= credential.sign_count:
        return "counter"
    credential.sign_count = count
    return "ok"


def make_authenticator_data(rp_id: str, flags: int, sign_count: int) -> bytes:
    return sha256(rp_id.encode("utf-8")) + bytes((flags,)) + sign_count.to_bytes(4, "big")


def make_client_data(kind: str, challenge: bytes, origin: str, tail: bytes = b"}") -> bytes:
    return expected_client_data_prefix(kind, challenge, origin) + tail


def fingerprint(public_point: bytes) -> str:
    """Section 6.8: what the PC's console and the page both show at enrolment."""
    digest = sha256(public_point)[:10].hex().upper()
    return "-".join(digest[i : i + 4] for i in range(0, 20, 4))


# ---- sealed messages (section 8) ---------------------------------------------------------


def encode_key(gen: int, scancode: int, down: bool, extended: bool) -> bytes:
    if not 0x01 <= scancode <= 0x7F:
        raise ProtocolError("scancode")
    return struct.pack(">BHBB", KEY, gen, (1 if down else 0) | (2 if extended else 0), scancode)


def encode_button(gen: int, button: int, down: bool, x: int, y: int) -> bytes:
    if not 0 <= button <= 4:
        raise ProtocolError("button")
    return struct.pack(">BHBBHH", BUTTON, gen, button, 1 if down else 0, x, y)


def encode_wheel(gen: int, dx: int, dy: int, x: int, y: int) -> bytes:
    return struct.pack(">BHhhHH", WHEEL, gen, dx, dy, x, y)


def encode_touch(gen: int, phase: int, contact: int, x: int, y: int) -> bytes:
    if phase not in (0, 1, 2) or not 0 <= contact <= 9:
        raise ProtocolError("touch")
    return struct.pack(">BHBBHH", TOUCH, gen, phase, contact, x, y)


def encode_tile(tile: int, arg: int) -> bytes:
    if not 1 <= tile <= 6:
        raise ProtocolError("tile")
    return bytes((TILE, tile, arg))


def encode_view(mode: int) -> bytes:
    if mode not in (0, 1):
        raise ProtocolError("view")
    return bytes((VIEW, mode))


def encode_text(gen: int, text: str) -> bytes:
    raw = text.encode("utf-8")
    if not 0 < len(raw) <= MAX_TEXT:
        raise ProtocolError("text")
    return struct.pack(">BHH", TEXT, gen, len(raw)) + raw


def encode_release() -> bytes:
    return bytes((RELEASE,))


def encode_move(gen: int, x: int, y: int) -> bytes:
    return struct.pack(">BHHH", MOVE, gen, x, y)


def encode_touch_move(gen: int, contact: int, x: int, y: int) -> bytes:
    if not 0 <= contact <= 9:
        raise ProtocolError("touch")
    return struct.pack(">BHBHH", TOUCH_MOVE, gen, contact, x, y)


def encode_keepalive() -> bytes:
    return bytes((KEEPALIVE,))


def encode_touch_req(purpose: int) -> bytes:
    if purpose not in (1, 2):
        raise ProtocolError("purpose")
    return bytes((TOUCH_REQ, purpose))


def encode_touch_assert(a: Assertion) -> bytes:
    return bytes((TOUCH_ASSERT,)) + assertion_body(a)


def encode_close() -> bytes:
    return bytes((CLOSE,))


def encode_sas() -> bytes:
    return bytes((SAS,))


def encode_link_report(
    seconds: int, rtt_p50: int, rtt_p95: int, loss_permille: int, kbps: int, fps: int, rung: int
) -> bytes:
    return struct.pack(
        ">BBHHHIBB", LINK_REPORT, seconds, rtt_p50, rtt_p95, loss_permille, kbps, fps, rung
    )


def encode_ready(
    session_id: bytes,
    state: int,
    now_ms: int,
    ends_ms: int,
    secure_until_ms: int,
    idle_s: int,
    silence_s: int,
    path: int,
    label: str,
) -> bytes:
    if len(session_id) != 16 or state not in (1, 2) or path not in (0, 1, 2, 3):
        raise ProtocolError("ready")
    raw = label.encode("ascii")
    return (
        bytes((READY,))
        + session_id
        + struct.pack(">BQQQHHB", state, now_ms, ends_ms, secure_until_ms, idle_s, silence_s, path)
        + _short(raw, MAX_LABEL)
    )


def encode_touch_challenge(purpose: int, touch_nonce: bytes) -> bytes:
    if len(touch_nonce) != NONCE_LEN:
        raise ProtocolError("length")
    return bytes((TOUCH_CHALLENGE, purpose)) + touch_nonce


def encode_touch_result(purpose: int, ok: bool, ends_ms: int, secure_until_ms: int) -> bytes:
    return struct.pack(">BBBQQ", TOUCH_RESULT, purpose, 1 if ok else 0, ends_ms, secure_until_ms)


def encode_notice(kind: int, value: int) -> bytes:
    return struct.pack(">BBQ", NOTICE, kind, value)


def encode_end(reason: int) -> bytes:
    return bytes((END, reason))


def encode_off_done() -> bytes:
    return bytes((OFF_DONE,))


def encode_enrol_wait(public_point: bytes) -> bytes:
    return bytes((ENROL_WAIT,)) + sha256(public_point)[:10]


def encode_enrol_done(ok: bool) -> bytes:
    return bytes((ENROL_DONE, 1 if ok else 0))


def encode_screen(
    gen: int,
    desktop: int,
    input_open: bool,
    mode: int,
    source: tuple[int, int],
    view: tuple[int, int, int, int],
    encoded: tuple[int, int],
    rung: int,
    fps: int,
    caps: int,
    layout: int,
) -> bytes:
    if desktop not in (0, 1, 2) or mode not in (0, 1):
        raise ProtocolError("screen")
    return struct.pack(
        ">BHBBB8HBBHI",
        SCREEN,
        gen,
        desktop,
        1 if input_open else 0,
        mode,
        *source,
        *view,
        *encoded,
        rung,
        fps,
        caps,
        layout,
    )


def encode_cursor_shape(
    shape: int, hot_x: int, hot_y: int, width: int, height: int, rgba: bytes
) -> bytes:
    if not (0 < width <= MAX_CURSOR_SIDE and 0 < height <= MAX_CURSOR_SIDE):
        raise ProtocolError("cursor size")
    if len(rgba) != width * height * 4 or hot_x >= width or hot_y >= height:
        raise ProtocolError("cursor")
    return struct.pack(">BHBBBB", CURSOR_SHAPE, shape, hot_x, hot_y, width, height) + rgba


def encode_cursor_use(shape: int, visible: bool) -> bytes:
    return struct.pack(">BHB", CURSOR_USE, shape, 1 if visible else 0)


def encode_tile_result(tile: int, arg: int, result: int) -> bytes:
    return bytes((TILE_RESULT, tile, arg, result))


def encode_apps(labels: list[str]) -> bytes:
    if len(labels) > MAX_APPS:
        raise ProtocolError("too many apps")
    listed = b"".join(_short(label.encode("utf-8"), MAX_LABEL) for label in labels)
    return bytes((APPS, len(labels))) + listed


def map_to_view(x: int, y: int, view: tuple[int, int, int, int]) -> tuple[int, int]:
    """Section 8.6: a position is 0..65535 across the view; the agent rounds to a pixel."""
    left, top, width, height = view
    return (
        left + (x * (width - 1) + 32767) // 65535,
        top + (y * (height - 1) + 32767) // 65535,
    )


# ---- the desk link (section 5.3) ---------------------------------------------------------


def link_proof(pairing_key: bytes, desk_nonce: bytes, agent_nonce: bytes) -> bytes:
    return hmac.new(pairing_key, LABEL_LINK + desk_nonce + agent_nonce, hashlib.sha256).digest()


def link_ack(pairing_key: bytes, desk_nonce: bytes, agent_nonce: bytes) -> bytes:
    return hmac.new(pairing_key, LABEL_LINK_ACK + agent_nonce + desk_nonce, hashlib.sha256).digest()
