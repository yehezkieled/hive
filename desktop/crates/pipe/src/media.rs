//! Session helper and net helper (protocol.md section 10.4). Frames of at most 4 MiB.

use crate::bytes::{In, Out};
use crate::{Frame, PipeError, encode_frame};

/// `VIDEO`, session helper to net helper.
pub const VIDEO: u8 = 0x01;
/// `FEEDBACK`, net helper to session helper.
pub const FEEDBACK: u8 = 0x81;

/// `FEEDBACK`: the only thing the session helper takes from the net helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Feedback {
    /// Estimated kbit/s.
    pub kbps: u32,
    /// Round trip, ms.
    pub rtt_ms: u16,
    /// Loss per thousand.
    pub loss_permille: u16,
    /// Milliseconds of picture waiting to be sent.
    pub queued_ms: u16,
    /// A key frame was asked for.
    pub keyframe: bool,
}

impl Feedback {
    /// The record's frame bytes.
    pub fn encode(&self) -> Vec<u8> {
        let body = Out::new()
            .u32(self.kbps)
            .u16(self.rtt_ms)
            .u16(self.loss_permille)
            .u16(self.queued_ms)
            .u8(u8::from(self.keyframe))
            .0;
        encode_frame(FEEDBACK, &body)
    }

    /// Reads one.
    pub fn decode(frame: &Frame) -> Result<Feedback, PipeError> {
        if frame.kind != FEEDBACK {
            return Err(PipeError::UnknownType(frame.kind));
        }
        let mut r = In::new(&frame.body);
        let out = Feedback {
            kbps: r.u32()?,
            rtt_ms: r.u16()?,
            loss_permille: r.u16()?,
            queued_ms: r.u16()?,
            keyframe: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(PipeError::Range("keyframe")),
            },
        };
        r.end()?;
        Ok(out)
    }
}

/// `VIDEO`'s frame bytes: capture time in µs, key frame flag, the Annex B frame.
pub fn encode_video(capture_us: u64, keyframe: bool, annex_b: &[u8]) -> Vec<u8> {
    let body = Out::new()
        .u64(capture_us)
        .u8(u8::from(keyframe))
        .bytes(annex_b)
        .0;
    encode_frame(VIDEO, &body)
}
