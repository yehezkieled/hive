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

/// One `VIDEO` record as the net helper reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Video {
    /// Capture time, µs.
    pub capture_us: u64,
    /// A key frame.
    pub keyframe: bool,
    /// The Annex B frame.
    pub annex_b: Vec<u8>,
}

/// Reads a `VIDEO` record (the net helper's side).
pub fn decode_video(frame: &Frame) -> Result<Video, PipeError> {
    if frame.kind != VIDEO {
        return Err(PipeError::UnknownType(frame.kind));
    }
    let mut r = In::new(&frame.body);
    let capture_us = r.u64()?;
    let keyframe = match r.u8()? {
        0 => false,
        1 => true,
        _ => return Err(PipeError::Range("keyframe")),
    };
    let annex_b = r.rest().to_vec();
    if annex_b.is_empty() {
        return Err(PipeError::Range("frame"));
    }
    Ok(Video {
        capture_us,
        keyframe,
        annex_b,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Deframer, MEDIA_FRAME_MAX};

    fn frame(bytes: &[u8]) -> Frame {
        let mut d = Deframer::new(MEDIA_FRAME_MAX);
        d.push(bytes);
        d.next_frame().unwrap().unwrap()
    }

    #[test]
    fn video_and_feedback_go_through() {
        let v = decode_video(&frame(&encode_video(42, true, &[0, 0, 0, 1, 0x65]))).unwrap();
        assert_eq!(
            v,
            Video {
                capture_us: 42,
                keyframe: true,
                annex_b: vec![0, 0, 0, 1, 0x65]
            }
        );
        assert!(decode_video(&frame(&encode_video(1, false, &[]))).is_err());
        let f = Feedback {
            kbps: 900,
            rtt_ms: 180,
            loss_permille: 3,
            queued_ms: 20,
            keyframe: true,
        };
        assert_eq!(Feedback::decode(&frame(&f.encode())).unwrap(), f);
        assert!(Feedback::decode(&frame(&encode_video(1, false, &[1]))).is_err());
    }
}
