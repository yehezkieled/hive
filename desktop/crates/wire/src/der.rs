//! The fixed form of a passkey signature.
//!
//! An authenticator returns ECDSA P-256 signatures as ASN.1 DER. The net helper converts
//! each to the fixed 64-byte `r || s` before passing it on, and refuses a malformed one
//! (protocol.md sections 6.4 and 10.1), so no DER reaches the supervisor. This parser
//! accepts only strict DER: one `SEQUENCE` of two minimal, positive `INTEGER`s of at
//! most 32 bytes of value, and nothing after it.

use crate::limits::{MAX_SIGNATURE, RAW_SIGNATURE_LEN};

/// Why a DER signature was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("malformed DER signature")
    }
}

impl std::error::Error for Malformed {}

/// `r || s`, each left-padded to 32 bytes.
pub fn to_raw(der: &[u8]) -> Result<[u8; RAW_SIGNATURE_LEN], Malformed> {
    if der.len() > MAX_SIGNATURE {
        return Err(Malformed);
    }
    // SEQUENCE, short-form length covering the rest exactly (at most 70 bytes of body).
    let (&tag, rest) = der.split_first().ok_or(Malformed)?;
    let (&len, body) = rest.split_first().ok_or(Malformed)?;
    if tag != 0x30 || len >= 0x80 || usize::from(len) != body.len() {
        return Err(Malformed);
    }
    let (r, body) = integer(body)?;
    let (s, body) = integer(body)?;
    if !body.is_empty() {
        return Err(Malformed);
    }
    let mut out = [0u8; RAW_SIGNATURE_LEN];
    out[32 - r.len()..32].copy_from_slice(r);
    out[64 - s.len()..].copy_from_slice(s);
    Ok(out)
}

/// One DER `INTEGER`: returns its value without the sign byte, and what follows it.
fn integer(data: &[u8]) -> Result<(&[u8], &[u8]), Malformed> {
    let (&tag, rest) = data.split_first().ok_or(Malformed)?;
    let (&len, rest) = rest.split_first().ok_or(Malformed)?;
    let len = usize::from(len);
    if tag != 0x02 || len == 0 || len > 33 || rest.len() < len {
        return Err(Malformed);
    }
    let (value, rest) = rest.split_at(len);
    // Negative numbers are not signatures.
    if value[0] & 0x80 != 0 {
        return Err(Malformed);
    }
    // Minimal encoding: a leading zero only to clear the sign bit of the next byte.
    let value = if value[0] == 0 && len > 1 {
        if value[1] & 0x80 == 0 {
            return Err(Malformed);
        }
        &value[1..]
    } else {
        value
    };
    if value.len() > 32 || value.iter().all(|&b| b == 0) {
        return Err(Malformed);
    }
    Ok((value, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn der(r: &[u8], s: &[u8]) -> Vec<u8> {
        let mut body = vec![0x02, r.len() as u8];
        body.extend_from_slice(r);
        body.extend_from_slice(&[0x02, s.len() as u8]);
        body.extend_from_slice(s);
        let mut out = vec![0x30, body.len() as u8];
        out.extend(body);
        out
    }

    #[test]
    fn pads_short_values_and_strips_the_sign_byte() {
        let mut r = vec![0x00, 0x80];
        r.extend([0x11; 31]);
        let raw = to_raw(&der(&r, &[0x05])).unwrap();
        assert_eq!(raw[0], 0x80);
        assert_eq!(&raw[1..32], &[0x11; 31]);
        assert_eq!(&raw[32..63], &[0; 31]);
        assert_eq!(raw[63], 0x05);
    }

    #[test]
    fn refuses_anything_not_strict() {
        let good = der(&[0x01], &[0x02]);
        assert!(to_raw(&good).is_ok());
        // Trailing byte after the sequence.
        let mut long = good.clone();
        long.push(0);
        assert_eq!(to_raw(&long), Err(Malformed));
        // A needless leading zero.
        assert_eq!(to_raw(&der(&[0x00, 0x01], &[0x02])), Err(Malformed));
        // Negative.
        assert_eq!(to_raw(&der(&[0x81], &[0x02])), Err(Malformed));
        // Zero.
        assert_eq!(to_raw(&der(&[0x00], &[0x02])), Err(Malformed));
        // Too long a value.
        assert_eq!(to_raw(&der(&[0x01; 33], &[0x02])), Err(Malformed));
        // Wrong tags, empty, truncated.
        assert_eq!(to_raw(&[0x31, 0x00]), Err(Malformed));
        assert_eq!(to_raw(&[]), Err(Malformed));
        assert_eq!(to_raw(&good[..good.len() - 1]), Err(Malformed));
    }
}
