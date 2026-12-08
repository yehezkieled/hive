//! A software passkey for tests (feature `soft-passkey`): it answers the way a browser and
//! a platform authenticator do, so the agent's check and the scripted client can be
//! tested end to end without an iPad. It signs; it checks nothing. Never part of the
//! service.

use hive_desktop_wire::limits::POINT_LEN;
use hive_desktop_wire::signoff::Assertion;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};

use crate::passkey::{FLAG_BE, FLAG_BS, FLAG_UP, FLAG_UV, Site};

/// A passkey held in software.
pub struct SoftPasskey {
    key: SigningKey,
    id: Vec<u8>,
    site: Site,
    /// The flags byte it reports: by default present, verified, backup-eligible and
    /// backed up, as a passkey kept in iCloud Keychain does.
    pub flags: u8,
    /// The counter it reports; 0 by default, as iCloud Keychain's always is. When it is
    /// not 0 it goes up by one before each answer, as a security key's does.
    pub counter: u32,
}

impl SoftPasskey {
    /// A passkey with these 32 private bytes and this credential id, for this site.
    ///
    /// # Panics
    ///
    /// When the bytes are not a valid P-256 private key.
    pub fn new(private: &[u8; 32], id: &[u8], site: Site) -> SoftPasskey {
        SoftPasskey {
            key: SigningKey::from_slice(private).expect("a valid P-256 private key"),
            id: id.to_vec(),
            site,
            flags: FLAG_UP | FLAG_UV | FLAG_BE | FLAG_BS,
            counter: 0,
        }
    }

    /// Its credential id.
    pub fn id(&self) -> &[u8] {
        &self.id
    }

    /// Its public key, uncompressed: what `ENROL_KEY` carries.
    pub fn public(&self) -> [u8; POINT_LEN] {
        let point = self.key.verifying_key().to_sec1_point(false);
        let mut out = [0u8; POINT_LEN];
        out.copy_from_slice(point.as_bytes());
        out
    }

    /// `navigator.credentials.get` with this challenge: the answer `ASSERT` and
    /// `TOUCH_ASSERT` carry.
    pub fn sign(&mut self, challenge: &[u8; 32]) -> Assertion {
        let mut client_data_json = self.site.client_data_prefix(challenge);
        client_data_json.push(b'}');
        self.sign_client_data(client_data_json)
    }

    /// The answer over client data of the caller's choosing, as the passkey gives it
    /// whatever the browser wrote: it signs the bytes and reads none of them.
    pub fn sign_client_data(&mut self, client_data_json: Vec<u8>) -> Assertion {
        if self.counter != 0 {
            self.counter = self.counter.wrapping_add(1);
        }
        let mut authenticator_data =
            hive_desktop_keys::sha256(self.site.rp_id().as_bytes()).to_vec();
        authenticator_data.push(self.flags);
        authenticator_data.extend_from_slice(&self.counter.to_be_bytes());
        let mut signed = authenticator_data.clone();
        signed.extend_from_slice(&hive_desktop_keys::sha256(&client_data_json));
        let signature: Signature = self.key.sign(&signed);
        Assertion {
            credential_id: self.id.clone(),
            authenticator_data,
            client_data_json,
            signature: der(&signature.to_bytes()),
        }
    }
}

impl std::fmt::Debug for SoftPasskey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoftPasskey").finish_non_exhaustive()
    }
}

/// `r || s` as the strict DER an authenticator returns.
fn der(raw: &[u8]) -> Vec<u8> {
    let integer = |value: &[u8]| {
        let start = value
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(value.len() - 1);
        let mut v = value[start..].to_vec();
        if v[0] & 0x80 != 0 {
            v.insert(0, 0);
        }
        let mut out = vec![0x02, v.len() as u8];
        out.extend(v);
        out
    };
    let mut body = integer(&raw[..32]);
    body.extend(integer(&raw[32..]));
    let mut out = vec![0x30, body.len() as u8];
    out.extend(body);
    out
}
