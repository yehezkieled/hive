//! The passkey check (protocol.md section 6.6).
//!
//! The supervisor checks one passkey answer against a challenge it made itself, the
//! configured origin and host name, and the credentials it would accept. It runs the
//! nine checks of section 6.6 in their order and stops at the first that fails; the
//! [`Refusal`]'s word is what the audit log records. The client is only ever told
//! "refused" (`REFUSE 3`, or `TOUCH_RESULT` with 0).
//!
//! No JSON and no CBOR parser runs here. The client data is compared byte for byte with
//! a prefix built from the supervisor's own values (the "limited verification algorithm"
//! of the Web Authentication specification, Level 3, section 5.8.1.2), and the signature
//! arrives already in the fixed 64-byte `r || s` form the net helper converts it to
//! (sections 6.4 and 10.4).

use hive_desktop_wire::limits::{
    MAX_AUTHENTICATOR_DATA, MAX_CLIENT_DATA, MAX_CREDENTIAL_ID, POINT_LEN, RAW_SIGNATURE_LEN,
};
use hive_desktop_wire::signoff::Assertion;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};

use crate::base64url;

/// The authenticator data's user-present flag.
pub const FLAG_UP: u8 = 0x01;
/// The authenticator data's user-verified flag: Face ID, Touch ID or the passcode.
pub const FLAG_UV: u8 = 0x04;
/// The authenticator data's backup-eligible flag.
pub const FLAG_BE: u8 = 0x08;
/// The authenticator data's backed-up flag.
pub const FLAG_BS: u8 = 0x10;

/// The shortest authenticator data: the RP ID hash, the flags and the counter.
pub const MIN_AUTHENTICATOR_DATA: usize = 37;

/// Why a passkey answer was refused: one per check of section 6.6, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// 1. The credential id is not one this check accepts.
    Credential,
    /// 2. The client data does not begin with the expected prefix.
    ClientData,
    /// 3. The authenticator data is shorter than 37 bytes.
    AuthenticatorData,
    /// 4. The authenticator data is for another host name.
    RpId,
    /// 5. The user-present flag is not set.
    NotPresent,
    /// 6. The user-verified flag is not set.
    NotVerified,
    /// 7. Backed up without being backup-eligible.
    BackupFlags,
    /// 8. The signature does not verify with the enrolled public key.
    Signature,
    /// 9. The counter did not move forward.
    Counter,
}

impl Refusal {
    /// The audit log's word for this refusal (section 6.6).
    pub const fn word(self) -> &'static str {
        match self {
            Refusal::Credential => "credential",
            Refusal::ClientData => "client-data",
            Refusal::AuthenticatorData => "authenticator-data",
            Refusal::RpId => "rp-id",
            Refusal::NotPresent => "not-present",
            Refusal::NotVerified => "not-verified",
            Refusal::BackupFlags => "backup-flags",
            Refusal::Signature => "signature",
            Refusal::Counter => "counter",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.word())
    }
}

impl std::error::Error for Refusal {}

/// A configured origin and host name that do not belong together, or that the
/// supervisor cannot put into a client data prefix as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadSite(pub &'static str);

impl std::fmt::Display for BadSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the origin and host name are not usable: {}", self.0)
    }
}

impl std::error::Error for BadSite {}

/// The desk's origin and host name, from the settings (protocol.md section 10.3).
///
/// The host name is the passkey's RP ID. The origin is what the page's
/// `location.origin` gives: `https://`, the same host name, and a port unless it is 443.
/// Both are checked here once, so a prefix built from them is plain ASCII with nothing a
/// JSON string would escape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    origin: String,
    rp_id: String,
    rp_id_hash: [u8; 32],
}

impl Site {
    /// The site for an origin and its host name.
    pub fn new(origin: &str, rp_id: &str) -> Result<Site, BadSite> {
        if rp_id.is_empty() || rp_id.len() > 253 {
            return Err(BadSite("host name length"));
        }
        let host_ok = rp_id.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
        if !host_ok {
            return Err(BadSite(
                "host name: lower-case letters, digits, '-' and '.' only",
            ));
        }
        let rest = origin
            .strip_prefix("https://")
            .and_then(|r| r.strip_prefix(rp_id))
            .ok_or(BadSite("origin is not https:// and the host name"))?;
        if !rest.is_empty() {
            let port = rest
                .strip_prefix(':')
                .ok_or(BadSite("origin has more than a port after the host name"))?;
            let canonical = port.parse::<u16>().ok().filter(|p| *p != 0 && *p != 443);
            if canonical.map(|p| p.to_string()).as_deref() != Some(port) {
                return Err(BadSite("origin's port is not as a browser writes it"));
            }
        }
        Ok(Site {
            origin: origin.to_string(),
            rp_id: rp_id.to_string(),
            rp_id_hash: hive_desktop_keys::sha256(rp_id.as_bytes()),
        })
    }

    /// The site for an origin, taking the host name from it.
    pub fn from_origin(origin: &str) -> Result<Site, BadSite> {
        let host = origin
            .strip_prefix("https://")
            .ok_or(BadSite("origin is not https://"))?;
        let host = host.split_once(':').map_or(host, |(h, _)| h);
        Site::new(origin, host)
    }

    /// The origin, as the page's `location.origin` gives it.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The host name: the passkey's RP ID.
    pub fn rp_id(&self) -> &str {
        &self.rp_id
    }

    /// The prefix a sign-in's client data must begin with, for challenge `c` (check 2).
    pub fn client_data_prefix(&self, challenge: &[u8; 32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(128 + self.origin.len());
        out.extend_from_slice(br#"{"type":"webauthn.get","challenge":""#);
        out.extend_from_slice(base64url(challenge).as_bytes());
        out.extend_from_slice(br#"","origin":""#);
        out.extend_from_slice(self.origin.as_bytes());
        out.extend_from_slice(br#"","crossOrigin":false"#);
        out
    }
}

/// A passkey answer as the supervisor receives it from the net helper (section 10.4,
/// `RX_ASSERT`): the three variable fields within their bounds, and the signature already
/// in the fixed `r || s` form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The credential id, 1 to 255 bytes.
    pub credential_id: Vec<u8>,
    /// The authenticator data, 1 to 256 bytes.
    pub authenticator_data: Vec<u8>,
    /// The client data JSON, 1 to 1024 bytes.
    pub client_data_json: Vec<u8>,
    /// ECDSA P-256 `r || s`.
    pub signature: [u8; RAW_SIGNATURE_LEN],
}

/// A field of an answer outside its bound, or a signature that is not strict DER.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("malformed passkey answer")
    }
}

impl std::error::Error for Malformed {}

impl Answer {
    /// The typed answer, after checking every bound again (section 6.4: the supervisor
    /// repeats the net helper's checks).
    pub fn new(
        credential_id: &[u8],
        authenticator_data: &[u8],
        client_data_json: &[u8],
        signature: [u8; RAW_SIGNATURE_LEN],
    ) -> Result<Answer, Malformed> {
        let within = |field: &[u8], max: usize| !field.is_empty() && field.len() <= max;
        if !within(credential_id, MAX_CREDENTIAL_ID)
            || !within(authenticator_data, MAX_AUTHENTICATOR_DATA)
            || !within(client_data_json, MAX_CLIENT_DATA)
        {
            return Err(Malformed);
        }
        Ok(Answer {
            credential_id: credential_id.to_vec(),
            authenticator_data: authenticator_data.to_vec(),
            client_data_json: client_data_json.to_vec(),
            signature,
        })
    }

    /// The net helper's conversion of a wire `ASSERT` (or `TOUCH_ASSERT`) into the typed
    /// answer: the DER signature becomes `r || s`, and a malformed one is refused. In the
    /// service this runs in the net helper; the test agent, which is one process, calls
    /// it itself.
    pub fn from_wire(assertion: &Assertion) -> Result<Answer, Malformed> {
        let signature =
            hive_desktop_wire::der::to_raw(&assertion.signature).map_err(|_| Malformed)?;
        Answer::new(
            &assertion.credential_id,
            &assertion.authenticator_data,
            &assertion.client_data_json,
            signature,
        )
    }

    /// The counter in the authenticator data, bytes 33 to 36, when it is long enough.
    pub fn counter(&self) -> Option<u32> {
        let bytes = self.authenticator_data.get(33..37)?;
        Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

/// One credential the check would accept: its id, its public key and its stored counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted<'a> {
    /// The credential id.
    pub id: &'a [u8],
    /// The passkey's public key, an uncompressed P-256 point.
    pub public: &'a [u8; POINT_LEN],
    /// The counter stored for it: 0 until an answer with a counter is accepted.
    pub counter: u32,
}

/// A verified answer: which credential answered, and the counter to store for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified {
    /// The place of the answering credential in the list the check was given.
    pub index: usize,
    /// The counter to store (check 9: "then it is stored").
    pub counter: u32,
}

/// Checks a passkey answer to `challenge` (section 6.6), against the credentials in
/// `accepted`.
///
/// `accepted` holds the credentials enrolled for the connecting device; for enrolment it
/// holds the one being enrolled (the new key, or the stored key of an existing passkey).
/// The caller stores [`Verified::counter`] for that credential.
pub fn check(
    site: &Site,
    challenge: &[u8; 32],
    accepted: &[Accepted<'_>],
    answer: &Answer,
) -> Result<Verified, Refusal> {
    // 1. The credential.
    let index = accepted
        .iter()
        .position(|c| c.id == answer.credential_id.as_slice())
        .ok_or(Refusal::Credential)?;
    let credential = accepted[index];

    // 2. The client data, against a prefix built here.
    let prefix = site.client_data_prefix(challenge);
    let data = &answer.client_data_json;
    if !data.starts_with(&prefix) || !matches!(data.get(prefix.len()), Some(b'}' | b',')) {
        return Err(Refusal::ClientData);
    }

    // 3 to 7. The authenticator data.
    let auth = &answer.authenticator_data;
    if auth.len() < MIN_AUTHENTICATOR_DATA {
        return Err(Refusal::AuthenticatorData);
    }
    if auth[..32] != site.rp_id_hash {
        return Err(Refusal::RpId);
    }
    let flags = auth[32];
    if flags & FLAG_UP == 0 {
        return Err(Refusal::NotPresent);
    }
    if flags & FLAG_UV == 0 {
        return Err(Refusal::NotVerified);
    }
    if flags & FLAG_BS != 0 && flags & FLAG_BE == 0 {
        return Err(Refusal::BackupFlags);
    }

    // 8. The signature, over the authenticator data and the client data's hash.
    let key = hive_desktop_keys::public_key(credential.public)
        .map(VerifyingKey::from)
        .map_err(|_| Refusal::Signature)?;
    let signature = Signature::from_slice(&answer.signature).map_err(|_| Refusal::Signature)?;
    let mut signed = Vec::with_capacity(auth.len() + 32);
    signed.extend_from_slice(auth);
    signed.extend_from_slice(&hive_desktop_keys::sha256(data));
    key.verify(&signed, &signature)
        .map_err(|_| Refusal::Signature)?;

    // 9. The counter.
    let counter = answer.counter().ok_or(Refusal::AuthenticatorData)?;
    if (credential.counter != 0 || counter != 0) && counter <= credential.counter {
        return Err(Refusal::Counter);
    }
    Ok(Verified { index, counter })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_accepts_only_what_a_browser_writes() {
        assert!(Site::new("https://desk.example.ts.net:8446", "desk.example.ts.net").is_ok());
        assert!(Site::new("https://desk.example.ts.net", "desk.example.ts.net").is_ok());
        for (origin, host) in [
            ("http://desk.example.ts.net", "desk.example.ts.net"),
            ("https://desk.example.ts.net:443", "desk.example.ts.net"),
            ("https://desk.example.ts.net:08446", "desk.example.ts.net"),
            ("https://desk.example.ts.net:0", "desk.example.ts.net"),
            ("https://desk.example.ts.net:8446/", "desk.example.ts.net"),
            ("https://other.ts.net:8446", "desk.example.ts.net"),
            ("https://Desk.example.ts.net", "Desk.example.ts.net"),
            ("https://desk\".ts.net", "desk\".ts.net"),
            ("https://", ""),
            ("https://a..b", "a..b"),
        ] {
            assert!(Site::new(origin, host).is_err(), "{origin} {host}");
        }
        let site = Site::from_origin("https://desk.example.ts.net:8446").unwrap();
        assert_eq!(site.rp_id(), "desk.example.ts.net");
    }

    #[test]
    fn answer_bounds_are_checked_again() {
        let sig = [1u8; 64];
        assert!(Answer::new(b"c", &[0; 37], b"{}", sig).is_ok());
        assert_eq!(Answer::new(b"", &[0; 37], b"{}", sig), Err(Malformed));
        assert_eq!(Answer::new(&[1; 256], &[0; 37], b"{}", sig), Err(Malformed));
        assert_eq!(Answer::new(b"c", &[0; 257], b"{}", sig), Err(Malformed));
        assert_eq!(
            Answer::new(b"c", &[0; 37], &[b'x'; 1025], sig),
            Err(Malformed)
        );
        assert_eq!(Answer::new(b"c", &[], b"{}", sig), Err(Malformed));
        assert_eq!(Answer::new(b"c", &[0; 37], b"", sig), Err(Malformed));
    }
}
