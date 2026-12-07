//! The encoder trait and the checks on what an encoder hands back.

use std::fmt;

use hive_desktop_wire::msg::Rect;

/// What one frame is to be encoded as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeRequest {
    /// The part of the desktop to send, in desktop pixels. The encoder crops to it.
    pub view: Rect,
    /// The encoded width and height: the view scaled by the rung, each side even. The
    /// encoder scales to it.
    pub encoded: (u16, u16),
    /// The bitrate, kbit/s. It changes without restarting the encoder (ladder.md section
    /// 4, "Changing the encoder").
    pub kbps: u32,
    /// The frame rate ceiling.
    pub fps: u8,
    /// This frame must be a key frame (IDR) with its parameter sets in front. A change of
    /// `encoded` always comes with `keyframe`.
    pub keyframe: bool,
    /// The most a key frame should take: what the link carries in 300 ms at `kbps`
    /// (ladder.md section 5, rule 3). An encoder honours it where it can.
    pub max_keyframe_bytes: u32,
}

impl EncodeRequest {
    /// What the link carries in 300 ms at `kbps`, in bytes.
    pub fn keyframe_budget(kbps: u32) -> u32 {
        // kbps * 1000 / 8 * 0.3 = kbps * 37.5
        (u64::from(kbps) * 75 / 2).min(u64::from(u32::MAX)) as u32
    }
}

/// One encoded frame: an H.264 access unit, Annex B.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    /// The bytes, start codes included.
    pub data: Vec<u8>,
    /// Whether it is a key frame (IDR).
    pub keyframe: bool,
}

/// Why a frame could not be encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// This frame failed; the encoder may work for the next.
    Failed(String),
    /// The encoder is gone (its device was removed or reset). Open another; when none can
    /// be opened the fault word is `encoder` (protocol.md section 12.3).
    Lost(String),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::Failed(e) => write!(f, "encode failed: {e}"),
            EncodeError::Lost(e) => write!(f, "encoder lost: {e}"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// Turns pictures of type `F` into H.264 (protocol.md section 9): no B-frames, parameter
/// sets before every key frame, BT.709 limited range said in the stream, no key frames on
/// a timer or at scene changes.
pub trait Encoder<F> {
    /// Encodes one frame by `request`.
    fn encode(&mut self, frame: &F, request: &EncodeRequest) -> Result<Encoded, EncodeError>;

    /// A short name for logs: `nvenc`, `openh264`.
    fn name(&self) -> &'static str;
}

impl<F, E: Encoder<F> + ?Sized> Encoder<F> for Box<E> {
    fn encode(&mut self, frame: &F, request: &EncodeRequest) -> Result<Encoded, EncodeError> {
        (**self).encode(frame, request)
    }

    fn name(&self) -> &'static str {
        (**self).name()
    }
}

/// Reading Annex B streams: enough to check what an encoder produced.
pub mod annexb {
    /// NAL unit type of an IDR slice.
    pub const IDR: u8 = 5;
    /// NAL unit type of a sequence parameter set.
    pub const SPS: u8 = 7;
    /// NAL unit type of a picture parameter set.
    pub const PPS: u8 = 8;

    /// The NAL units in `data`, without their start codes.
    pub fn nal_units(data: &[u8]) -> Vec<&[u8]> {
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 3 <= data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
            } else {
                i += 1;
            }
        }
        let mut units = Vec::with_capacity(starts.len());
        for (n, &(_, body)) in starts.iter().enumerate() {
            let mut end = starts.get(n + 1).map_or(data.len(), |&(code, _)| code);
            // A four-byte start code's leading zero, and trailing zeros, belong to no unit.
            while end > body && data[end - 1] == 0 {
                end -= 1;
            }
            if end > body {
                units.push(&data[body..end]);
            }
        }
        units
    }

    /// A NAL unit's type, from its first byte.
    pub fn nal_type(unit: &[u8]) -> Option<u8> {
        unit.first().map(|b| b & 0x1f)
    }

    /// Whether the access unit holds an IDR slice.
    pub fn is_keyframe(data: &[u8]) -> bool {
        nal_units(data).iter().any(|u| nal_type(u) == Some(IDR))
    }

    /// Whether a sequence and a picture parameter set come before the first IDR slice.
    /// True for an access unit with no IDR slice.
    pub fn parameter_sets_lead(data: &[u8]) -> bool {
        let (mut sps, mut pps) = (false, false);
        for u in nal_units(data) {
            match nal_type(u) {
                Some(SPS) => sps = true,
                Some(PPS) => pps = true,
                Some(IDR) => return sps && pps,
                _ => {}
            }
        }
        true
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn units_split_on_three_and_four_byte_start_codes() {
            let data = [
                0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5,
            ];
            let units = nal_units(&data);
            assert_eq!(
                units,
                vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4, 5][..]]
            );
            assert!(is_keyframe(&data));
            assert!(parameter_sets_lead(&data));
            assert!(!parameter_sets_lead(&[0, 0, 1, 0x65, 0, 0, 1, 0x67]));
            assert!(parameter_sets_lead(&[0, 0, 1, 0x41, 9]));
            assert!(!is_keyframe(&[0, 0, 1, 0x41, 9]));
            assert!(nal_units(&[1, 2, 3]).is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyframe_budget_is_300_ms_of_the_bitrate() {
        // 4000 kbit/s for 0.3 s is 1200 kbit, 150,000 bytes.
        assert_eq!(EncodeRequest::keyframe_budget(4000), 150_000);
        assert_eq!(EncodeRequest::keyframe_budget(0), 0);
        assert_eq!(EncodeRequest::keyframe_budget(u32::MAX), u32::MAX);
    }
}
