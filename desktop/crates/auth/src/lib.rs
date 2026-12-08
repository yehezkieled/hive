//! The agent's side of the captain's credentials (protocol.md section 6): what the
//! supervisor needs to decide that the person connecting is the captain, on an enrolled
//! device, holding his passkey.
//!
//! - [`passkey`]: the passkey check of section 6.6, its nine checks in order, each with
//!   the audit log's word. No JSON or CBOR parser.
//! - [`enrol`]: one device's enrolment (section 6.8), from `CHALLENGE` to `ENROL_DONE`,
//!   with the confirmation at the PC behind the [`enrol::Confirm`] trait.
//! - [`devices`]: the enrolled device list, its file, and `devices` and `revoke`.
//! - [`device_check`]: the decisions of the device check (section 6.9) over what
//!   Tailscale reports, without the Tailscale calls themselves.
//! - [`rules`]: the replay and rate-limit rules of sections 6.4, 6.7 and 11 that guard
//!   sign-off and touches.
//!
//! Everything here is portable and tested on Linux against `docs/desktop/vectors/v1.json`.
//! The thin Windows layer that asks the captain at the PC is `hive-desktop-auth-console`.
//! Nothing here does I/O except reading and writing the device list's file.

#![forbid(unsafe_code)]

pub mod device_check;
pub mod devices;
pub mod enrol;
pub mod passkey;
pub mod rules;
#[cfg(feature = "soft-passkey")]
pub mod soft;

pub use devices::{DeviceList, Label, NodeId, Record};
pub use enrol::{Confirm, ConfirmCode, Decision, Enrolment, Prompt};
pub use passkey::{Accepted, Answer, Refusal, Site, Verified, check};

/// Base64url without padding, as WebAuthn writes a challenge into the client data.
pub fn base64url(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..=chunk.len() {
            out.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64url;

    #[test]
    fn base64url_matches_rfc_4648() {
        // RFC 4648 section 10, without padding, and the URL-safe alphabet.
        for (input, output) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64url(input.as_bytes()), output);
        }
        assert_eq!(base64url(&[0xfb, 0xff, 0xbf]), "-_-_");
    }
}
