//! The cryptography of sign-off that both ends share, and the desk link's proof.
//!
//! - The transcript `T` and its hash `th` (protocol.md section 6.2).
//! - The fresh key pairs, the ECDH agreement and the five session keys (section 6.5).
//! - The agent identity key's signature over `T`, and its check (section 6.4).
//! - The challenges of a later touch (6.7) and of a new passkey's proof (6.8), and the
//!   passkey fingerprint `ENROL_WAIT` carries.
//! - The desk link's proof and ack (section 5.3).
//!
//! The passkey check itself (section 6.6) is not here: it is the auth lane's crate, and
//! it builds on [`sha256`] and the challenges below.
//!
//! Every value is byte-exact against `docs/desktop/vectors/v1.json`.

#![forbid(unsafe_code)]

use hive_desktop_seal::{Key, SessionKeys};
use hive_desktop_wire::VERSION;
use hive_desktop_wire::limits::{FINGERPRINT_LEN, NONCE_LEN, POINT_LEN, RAW_SIGNATURE_LEN};
use hive_desktop_wire::signoff::Intent;
use hmac::{Hmac, KeyInit, Mac};
use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// The labels of section 6.2. Every hash, signature and key starts from one, so a value
/// made for one purpose is never valid for another.
pub mod labels {
    /// The transcript `T`.
    pub const SIGNOFF: &[u8] = b"hive-desktop/1 signoff\x00";
    /// A later touch's challenge.
    pub const TOUCH: &[u8] = b"hive-desktop/1 touch\x00";
    /// The proving challenge of a new passkey.
    pub const ENROL_PROVE: &[u8] = b"hive-desktop/1 enrol-prove\x00";
    /// A session key's HKDF info, followed by the key's name.
    pub const KEY_PREFIX: &[u8] = b"hive-desktop/1 key ";
    /// The desk link's proof.
    pub const LINK: &[u8] = b"hive-desktop/1 link\x00";
    /// The desk link's ack.
    pub const LINK_ACK: &[u8] = b"hive-desktop/1 link-ack\x00";
}

/// The session keys' names, in the order of section 6.5.
pub const KEY_NAMES: [&str; 5] = ["auth c2s", "auth s2c", "ctl c2s", "ctl s2c", "ptr c2s"];

/// The transcript's size.
pub const TRANSCRIPT_LEN: usize = 316;

/// A failure in this crate: a point that is not a valid uncompressed P-256 point, a key
/// that is out of range, or no randomness from the operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not 65 bytes starting `04`, or not on the curve.
    Point,
    /// A private key's bytes are not a valid scalar.
    Scalar,
    /// The operating system gave no random bytes.
    Random,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Point => f.write_str("not a valid uncompressed P-256 point"),
            Error::Scalar => f.write_str("not a valid P-256 private key"),
            Error::Random => f.write_str("no random bytes from the operating system"),
        }
    }
}

impl std::error::Error for Error {}

/// SHA-256.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// `N` random bytes from the operating system.
pub fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|_| Error::Random)?;
    Ok(out)
}

/// The public key of an uncompressed point, refusing anything else (section 6.4 step 1):
/// it must be 65 bytes, start `04`, and lie on the curve; the identity is refused too.
pub fn public_key(point: &[u8]) -> Result<PublicKey, Error> {
    if point.len() != POINT_LEN || point[0] != 0x04 {
        return Err(Error::Point);
    }
    PublicKey::from_sec1_bytes(point).map_err(|_| Error::Point)
}

fn point_of(key: &PublicKey) -> [u8; POINT_LEN] {
    let encoded = key.to_sec1_point(false);
    let mut out = [0u8; POINT_LEN];
    out.copy_from_slice(encoded.as_bytes());
    out
}

// ---- the transcript (6.2) ----------------------------------------------------------------

/// The sign-off transcript `T`: 316 bytes of fixed-length fields, so it has one reading.
#[derive(Clone, PartialEq, Eq)]
pub struct Transcript([u8; TRANSCRIPT_LEN]);

impl Transcript {
    /// Builds `T` from both sides' values, the agent's identity and the page's origin.
    pub fn new(
        intent: Intent,
        client_nonce: &[u8; NONCE_LEN],
        client_eph: &[u8; POINT_LEN],
        server_nonce: &[u8; NONCE_LEN],
        server_eph: &[u8; POINT_LEN],
        agent_identity: &[u8; POINT_LEN],
        origin: &str,
    ) -> Transcript {
        let mut t = [0u8; TRANSCRIPT_LEN];
        let mut at = 0;
        for part in [
            labels::SIGNOFF,
            &[VERSION, intent as u8],
            client_nonce,
            client_eph,
            server_nonce,
            server_eph,
            agent_identity,
            &sha256(origin.as_bytes()),
        ] {
            t[at..at + part.len()].copy_from_slice(part);
            at += part.len();
        }
        debug_assert_eq!(at, TRANSCRIPT_LEN);
        Transcript(t)
    }

    /// The transcript's bytes.
    pub fn bytes(&self) -> &[u8; TRANSCRIPT_LEN] {
        &self.0
    }

    /// `th = SHA-256(T)`: the passkey's challenge, and the salt of every session key.
    pub fn hash(&self) -> [u8; 32] {
        sha256(&self.0)
    }
}

impl std::fmt::Debug for Transcript {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Transcript(th={:02x?})", &self.hash()[..4])
    }
}

// ---- fresh keys and the session keys (6.5) -----------------------------------------------

/// A fresh P-256 key pair for one sign-off. It is consumed by [`Ephemeral::agree`], so
/// its private half is forgotten as soon as the keys are derived.
pub struct Ephemeral {
    secret: SecretKey,
}

impl Ephemeral {
    /// A new random key pair.
    pub fn generate() -> Result<Ephemeral, Error> {
        loop {
            let bytes = Zeroizing::new(random::<32>()?);
            // Out of range only with probability about 2^-32; draw again.
            if let Ok(secret) = SecretKey::from_slice(bytes.as_slice()) {
                return Ok(Ephemeral { secret });
            }
        }
    }

    /// A key pair from fixed bytes: for test vectors only.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Ephemeral, Error> {
        SecretKey::from_slice(bytes)
            .map(|secret| Ephemeral { secret })
            .map_err(|_| Error::Scalar)
    }

    /// The public half, uncompressed.
    pub fn public(&self) -> [u8; POINT_LEN] {
        point_of(&self.secret.public_key())
    }

    /// The ECDH shared secret with the other side's public key: the X coordinate.
    pub fn shared_secret(&self, peer: &[u8; POINT_LEN]) -> Result<Zeroizing<[u8; 32]>, Error> {
        let peer = public_key(peer)?;
        let shared = p256::ecdh::diffie_hellman(self.secret.to_nonzero_scalar(), peer.as_affine());
        let mut out = Zeroizing::new([0u8; 32]);
        out.copy_from_slice(shared.raw_secret_bytes());
        Ok(out)
    }

    /// Agrees with the other side and derives the session keys; the key pair is dropped.
    pub fn agree(self, peer: &[u8; POINT_LEN], th: &[u8; 32]) -> Result<SessionKeys, Error> {
        let shared = self.shared_secret(peer)?;
        Ok(derive_keys(&shared, th))
    }
}

impl std::fmt::Debug for Ephemeral {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ephemeral").finish_non_exhaustive()
    }
}

/// One session key: `HKDF-SHA-256(input = shared, salt = th, info = "hive-desktop/1 key "
/// || name)`, 32 bytes.
pub fn derive_key(shared: &[u8; 32], th: &[u8; 32], name: &str) -> Key {
    let hk = hkdf::Hkdf::<Sha256>::new(Some(th), shared);
    let mut info = labels::KEY_PREFIX.to_vec();
    info.extend_from_slice(name.as_bytes());
    let mut okm = Zeroizing::new([0u8; 32]);
    // 32 bytes is far below HKDF-SHA-256's limit of 8160, so expand cannot fail.
    hk.expand(&info, okm.as_mut_slice())
        .unwrap_or_else(|_| unreachable!("32 <= 8160"));
    Key::new(*okm)
}

/// The five session keys.
pub fn derive_keys(shared: &[u8; 32], th: &[u8; 32]) -> SessionKeys {
    SessionKeys {
        auth_c2s: derive_key(shared, th, KEY_NAMES[0]),
        auth_s2c: derive_key(shared, th, KEY_NAMES[1]),
        ctl_c2s: derive_key(shared, th, KEY_NAMES[2]),
        ctl_s2c: derive_key(shared, th, KEY_NAMES[3]),
        ptr_c2s: derive_key(shared, th, KEY_NAMES[4]),
    }
}

// ---- the agent identity (6.4) ------------------------------------------------------------

/// The agent identity key. In the service only SYSTEM and administrators can read it; the
/// test agent reads it from its own file.
pub struct IdentityKey {
    key: SigningKey,
}

impl IdentityKey {
    /// A new random identity.
    pub fn generate() -> Result<IdentityKey, Error> {
        let e = Ephemeral::generate()?;
        Ok(IdentityKey {
            key: SigningKey::from(e.secret),
        })
    }

    /// The identity from its 32 private bytes.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<IdentityKey, Error> {
        SigningKey::from_slice(bytes)
            .map(|key| IdentityKey { key })
            .map_err(|_| Error::Scalar)
    }

    /// The 32 private bytes, for writing the key file.
    pub fn to_bytes(&self) -> Zeroizing<[u8; 32]> {
        let mut out = Zeroizing::new([0u8; 32]);
        out.copy_from_slice(&self.key.to_bytes());
        out
    }

    /// The public key the page pins (`identity.pub`).
    pub fn public(&self) -> [u8; POINT_LEN] {
        let encoded = self.key.verifying_key().to_sec1_point(false);
        let mut out = [0u8; POINT_LEN];
        out.copy_from_slice(encoded.as_bytes());
        out
    }

    /// ECDSA P-256 with SHA-256 over `T`, deterministic (RFC 6979), as `r || s`.
    pub fn sign(&self, transcript: &Transcript) -> [u8; RAW_SIGNATURE_LEN] {
        let signature: Signature = self.key.sign(transcript.bytes());
        signature.to_bytes().into()
    }
}

impl std::fmt::Debug for IdentityKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentityKey").finish_non_exhaustive()
    }
}

/// The client's check of `identity_sig` against the pinned key (section 6.4 step 5).
pub fn verify_identity(
    agent_identity: &[u8; POINT_LEN],
    transcript: &Transcript,
    signature: &[u8; RAW_SIGNATURE_LEN],
) -> bool {
    let Ok(key) = public_key(agent_identity) else {
        return false;
    };
    let Ok(signature) = Signature::from_slice(signature) else {
        return false;
    };
    VerifyingKey::from(key)
        .verify(transcript.bytes(), &signature)
        .is_ok()
}

// ---- later touches and enrolment (6.7, 6.8) ----------------------------------------------

/// What the passkey signs for a later touch:
/// `SHA-256("hive-desktop/1 touch" 00 || th || purpose || touch_nonce)`.
pub fn touch_challenge(th: &[u8; 32], purpose: u8, touch_nonce: &[u8; NONCE_LEN]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(labels::TOUCH);
    h.update(th);
    h.update([purpose]);
    h.update(touch_nonce);
    h.finalize().into()
}

/// What a new passkey signs to prove it holds its key:
/// `SHA-256("hive-desktop/1 enrol-prove" 00 || th || prove_nonce)`.
pub fn prove_challenge(th: &[u8; 32], prove_nonce: &[u8; NONCE_LEN]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(labels::ENROL_PROVE);
    h.update(th);
    h.update(prove_nonce);
    h.finalize().into()
}

/// A passkey's fingerprint: the first 10 bytes of SHA-256 of its 65-byte public key.
pub fn fingerprint(public_point: &[u8; POINT_LEN]) -> [u8; FINGERPRINT_LEN] {
    let mut out = [0u8; FINGERPRINT_LEN];
    out.copy_from_slice(&sha256(public_point)[..FINGERPRINT_LEN]);
    out
}

// ---- the desk link (5.3) -----------------------------------------------------------------

fn hmac(key: &[u8; 32], parts: [&[u8]; 3]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

/// The agent's proof to the desk:
/// `HMAC-SHA-256(pairing_key, "hive-desktop/1 link" 00 || desk_nonce || agent_nonce)`.
pub fn link_proof(
    pairing_key: &[u8; 32],
    desk_nonce: &[u8; 32],
    agent_nonce: &[u8; 32],
) -> [u8; 32] {
    hmac(pairing_key, [labels::LINK, desk_nonce, agent_nonce])
}

/// The desk's ack:
/// `HMAC-SHA-256(pairing_key, "hive-desktop/1 link-ack" 00 || agent_nonce || desk_nonce)`.
pub fn link_ack(pairing_key: &[u8; 32], desk_nonce: &[u8; 32], agent_nonce: &[u8; 32]) -> [u8; 32] {
    hmac(pairing_key, [labels::LINK_ACK, agent_nonce, desk_nonce])
}

/// Checks the desk's ack in constant time.
pub fn link_ack_ok(
    pairing_key: &[u8; 32],
    desk_nonce: &[u8; 32],
    agent_nonce: &[u8; 32],
    ack: &[u8; 32],
) -> bool {
    link_ack(pairing_key, desk_nonce, agent_nonce)
        .ct_eq(ack)
        .into()
}
