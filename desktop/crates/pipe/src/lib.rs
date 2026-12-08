//! The pipes between the agent's three roles (protocol.md section 10.4).
//!
//! The supervisor makes three anonymous pipes and hands each helper its ends as inherited
//! handles. Every pipe carries frames: a `u32` length, then a `u8` type, then the body. The
//! length counts the type byte and the body. A frame longer than its pipe's limit, or of
//! length zero, breaks the contract and the reader stops.
//!
//! - [`net`]: supervisor and net helper. Every record from the net helper has one fixed
//!   total size for its type, with variable fields in zero-padded slots at their section 6
//!   or 7 maximum, so no record's size depends on network input. [`net::translate`] is
//!   the net helper's side: it turns one data-channel message into such a record.
//! - [`session`]: supervisor and session helper.
//! - [`media`]: session helper and net helper (the picture and its feedback).
//! - [`console`]: the raised console's requests to the supervisor over the
//!   administrators-only pipe (section 10.2).
//!
//! No record holds DER, JSON, CBOR or any other self-describing network value. This crate
//! depends on no crate that holds a key, so the net helper, which links it, cannot reach
//! one (threat-model.md S3).

#![forbid(unsafe_code)]

pub mod console;
pub mod media;
pub mod net;
pub mod session;

mod bytes;

use std::fmt;

/// The largest frame between the supervisor and either helper (section 10.4).
pub const CONTROL_FRAME_MAX: usize = 64 * 1024;
/// The largest frame between the session helper and the net helper (section 10.4).
pub const MEDIA_FRAME_MAX: usize = 4 * 1024 * 1024;
/// The largest frame on the raised console's pipe.
pub const CONSOLE_FRAME_MAX: usize = 16 * 1024;

/// A frame or record that breaks the pipe contract. The receiver treats the peer as
/// broken: the supervisor stops a helper that sends one; a helper exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeError {
    /// A frame's length is zero or over the pipe's limit.
    FrameLength,
    /// The type byte is not one this pipe and direction carry.
    UnknownType(u8),
    /// The body is not the size its type has.
    Size,
    /// A field is outside its range; the name says which.
    Range(&'static str),
    /// Bytes in a slot past its length are not zero.
    Padding,
}

impl fmt::Display for PipeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PipeError::FrameLength => f.write_str("frame length out of bounds"),
            PipeError::UnknownType(t) => write!(f, "unknown record type {t:#04x}"),
            PipeError::Size => f.write_str("record body has the wrong size"),
            PipeError::Range(field) => write!(f, "{field} is out of range"),
            PipeError::Padding => f.write_str("slot padding is not zero"),
        }
    }
}

impl std::error::Error for PipeError {}

/// One frame: its type and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The record type.
    pub kind: u8,
    /// The body.
    pub body: Vec<u8>,
}

/// A frame's bytes: the `u32` length of type and body, the type, the body.
pub fn encode_frame(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + body.len());
    out.extend_from_slice(&((body.len() + 1) as u32).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(body);
    out
}

/// Reads frames from a byte stream, however it arrives.
#[derive(Debug)]
pub struct Deframer {
    buf: Vec<u8>,
    max: usize,
    broken: bool,
}

impl Deframer {
    /// A reader for a pipe whose frames are at most `max` bytes (type and body).
    pub fn new(max: usize) -> Deframer {
        Deframer {
            buf: Vec::new(),
            max,
            broken: false,
        }
    }

    /// Adds bytes read from the pipe.
    pub fn push(&mut self, bytes: &[u8]) {
        if !self.broken {
            self.buf.extend_from_slice(bytes);
        }
    }

    /// The next whole frame, if one has arrived. After an error every later call fails
    /// too: a pipe that broke the contract is not read again.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, PipeError> {
        if self.broken {
            return Err(PipeError::FrameLength);
        }
        let Some(head) = self.buf.get(..4) else {
            return Ok(None);
        };
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if len == 0 || len > self.max {
            self.broken = true;
            self.buf.clear();
            return Err(PipeError::FrameLength);
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let kind = self.buf[4];
        let body = self.buf[5..4 + len].to_vec();
        self.buf.drain(..4 + len);
        Ok(Some(Frame { kind, body }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_survive_any_split() {
        let mut stream = encode_frame(1, b"hello");
        stream.extend(encode_frame(2, b""));
        stream.extend(encode_frame(3, &[9; 300]));
        for cut in 0..stream.len() {
            let mut d = Deframer::new(1024);
            d.push(&stream[..cut]);
            let mut got = Vec::new();
            while let Some(f) = d.next_frame().unwrap() {
                got.push(f);
            }
            d.push(&stream[cut..]);
            while let Some(f) = d.next_frame().unwrap() {
                got.push(f);
            }
            assert_eq!(got.len(), 3, "cut at {cut}");
            assert_eq!(got[0].body, b"hello");
            assert_eq!(got[1].kind, 2);
            assert!(got[1].body.is_empty());
            assert_eq!(got[2].body.len(), 300);
        }
    }

    #[test]
    fn an_oversize_or_empty_frame_breaks_the_pipe() {
        let mut d = Deframer::new(16);
        d.push(&encode_frame(1, &[0; 16]));
        assert_eq!(d.next_frame(), Err(PipeError::FrameLength));
        d.push(&encode_frame(1, b""));
        assert_eq!(d.next_frame(), Err(PipeError::FrameLength));

        let mut d = Deframer::new(16);
        d.push(&[0, 0, 0, 0]);
        assert_eq!(d.next_frame(), Err(PipeError::FrameLength));
    }

    /// S3: the net helper links this crate, so it must not be able to reach a key type.
    /// Asked of cargo itself: every package this crate is built with, on every target,
    /// through any chain of dependencies.
    #[test]
    fn this_crate_depends_on_no_crate_that_holds_keys() {
        let tree = std::process::Command::new(env!("CARGO"))
            .args(["tree", "--offline", "--package", env!("CARGO_PKG_NAME")])
            .args(["--edges", "normal,build", "--target", "all"])
            .args(["--prefix", "none", "--format", "{lib}"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(
            tree.status.success(),
            "{}",
            String::from_utf8_lossy(&tree.stderr)
        );
        let packages: std::collections::BTreeSet<&str> = std::str::from_utf8(&tree.stdout)
            .unwrap()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        assert!(packages.contains("hive_desktop_pipe"), "{packages:?}");
        assert!(packages.contains("hive_desktop_wire"), "{packages:?}");
        for forbidden in [
            "hive_desktop_keys",
            "hive_desktop_seal",
            "hive_desktop_supervisor",
            "p256",
            "aes_gcm",
            "hkdf",
            "hmac",
        ] {
            assert!(
                !packages.contains(forbidden),
                "the pipe crate must not be built with {forbidden}: {packages:?}"
            );
        }
    }
}
