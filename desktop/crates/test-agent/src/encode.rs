//! Encoders for the test picture.
//!
//! - [`Synthetic`] stands in for an encoder in the simulator: frames of the size the
//!   bitrate allows, carrying the picture's state as text, so the client can read what a
//!   frame shows without decoding H.264. It is fast enough to run minutes of virtual time.
//! - `OpenH264` (feature `h264`) is a real encoder, for a real browser.

use crate::pattern::{BLOCKS, Pattern, State};

/// What an encoder is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// The encoded size.
    pub size: (u16, u16),
    /// A key frame (IDR), with parameter sets.
    pub keyframe: bool,
    /// The bitrate, kbit/s.
    pub kbps: u32,
    /// The frame rate.
    pub fps: u8,
}

/// Turns the picture into one H.264 access unit, Annex B.
pub trait Encoder {
    /// Encodes the picture now.
    fn encode(&mut self, pattern: &Pattern, request: Request) -> Result<Vec<u8>, String>;
}

/// The simulator's encoder: no pixels, only sizes and the picture's state.
#[derive(Debug, Clone)]
pub struct Synthetic {
    /// How much larger a key frame is than an ordinary one.
    pub keyframe_factor: u32,
}

impl Default for Synthetic {
    fn default() -> Synthetic {
        Synthetic { keyframe_factor: 3 }
    }
}

const MAGIC: &[u8] = b"HVSY";

impl Encoder for Synthetic {
    fn encode(&mut self, pattern: &Pattern, r: Request) -> Result<Vec<u8>, String> {
        let per_frame = (u64::from(r.kbps) * 1000 / 8 / u64::from(r.fps.max(1))) as usize;
        let size = if r.keyframe {
            per_frame * self.keyframe_factor as usize
        } else {
            per_frame
        };
        let state = pattern.state();
        // NAL type 5 (IDR) or 1, then text only, so no start code can appear inside.
        let mut out = vec![0, 0, 0, 1, if r.keyframe { 0x65 } else { 0x41 }];
        out.extend_from_slice(MAGIC);
        for b in state.blocks {
            out.push(b"0123456789abcdef"[usize::from(b & 0xf)]);
        }
        out.extend_from_slice(format!("{:016x}", state.frame).as_bytes());
        let size = size.max(out.len() + 1);
        out.resize(size, b'x');
        Ok(out)
    }
}

/// Reads the picture's state back from a [`Synthetic`] frame.
pub fn read_synthetic(frame: &[u8]) -> Option<State> {
    let body = frame
        .strip_prefix(&[0, 0, 0, 1][..])?
        .get(1..)?
        .strip_prefix(MAGIC)?;
    let hex = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    let mut state = State::default();
    for (i, c) in body.get(..BLOCKS)?.iter().enumerate() {
        state.blocks[i] = hex(*c)?;
    }
    let frame = std::str::from_utf8(body.get(BLOCKS..BLOCKS + 16)?).ok()?;
    state.frame = u64::from_str_radix(frame, 16).ok()?;
    Some(state)
}

#[cfg(feature = "h264")]
pub use real::OpenH264;

#[cfg(feature = "h264")]
mod real {
    use super::{Encoder, Request};
    use crate::pattern::Pattern;
    use openh264::OpenH264API;
    use openh264::encoder::{
        BitRate, Encoder as H264, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode,
        UsageType, VuiConfig,
    };
    use openh264::formats::{RgbSliceU8, YUVBuffer};

    /// openh264, built from source. It is rebuilt when the size, bitrate or frame rate
    /// changes (its safe API cannot change them in place), which starts with a key frame.
    #[derive(Default)]
    pub struct OpenH264 {
        current: Option<(H264, Request)>,
    }

    impl OpenH264 {
        /// An encoder that starts on the first frame.
        pub fn new() -> OpenH264 {
            OpenH264::default()
        }
    }

    impl Encoder for OpenH264 {
        fn encode(&mut self, pattern: &Pattern, r: Request) -> Result<Vec<u8>, String> {
            let same = |c: &Request| (c.size, c.kbps, c.fps) == (r.size, r.kbps, r.fps);
            if !self.current.as_ref().is_some_and(|(_, c)| same(c)) {
                let config = EncoderConfig::new()
                    .usage_type(UsageType::ScreenContentRealTime)
                    .rate_control_mode(RateControlMode::Bitrate)
                    .bitrate(BitRate::from_bps(r.kbps.saturating_mul(1000)))
                    .max_frame_rate(FrameRate::from_hz(f32::from(r.fps)))
                    // No key frames on a timer or at scene changes (protocol.md section 9).
                    .intra_frame_period(IntraFramePeriod::from_num_frames(0))
                    .scene_change_detect(false)
                    // BT.709, limited range, said in the stream.
                    .vui(VuiConfig::bt709());
                let encoder = H264::with_api_config(OpenH264API::from_source(), config)
                    .map_err(|e| e.to_string())?;
                self.current = Some((encoder, r));
            } else if r.keyframe
                && let Some((e, _)) = self.current.as_mut()
            {
                e.force_intra_frame();
            }
            let (w, h) = (usize::from(r.size.0), usize::from(r.size.1));
            let rgb = pattern.render(r.size.0, r.size.1);
            let mut yuv = YUVBuffer::new(w, h);
            yuv.read_rgb(RgbSliceU8::new(&rgb, (w, h)));
            let (encoder, _) = self.current.as_mut().ok_or("no encoder")?;
            Ok(encoder.encode(&yuv).map_err(|e| e.to_string())?.to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_frames_carry_the_state_and_their_size() {
        let mut p = Pattern::new((1280, 720));
        let (x, y) = p.block_centre(3);
        p.click(x, y);
        p.advance();
        let mut e = Synthetic::default();
        let r = Request {
            size: (640, 360),
            keyframe: false,
            kbps: 2400,
            fps: 30,
        };
        let f = e.encode(&p, r).unwrap();
        assert_eq!(f.len(), 10_000);
        assert_eq!(read_synthetic(&f), Some(p.state()));
        assert!(
            !f[4..].windows(3).any(|w| w == [0, 0, 1]),
            "no start code inside"
        );
        let k = e
            .encode(
                &p,
                Request {
                    keyframe: true,
                    ..r
                },
            )
            .unwrap();
        assert_eq!((k.len(), k[4]), (30_000, 0x65));
        assert_eq!(read_synthetic(b"\0\0\0\x01\x41nope"), None);
    }

    #[cfg(feature = "h264")]
    #[test]
    fn openh264_frames_decode_to_the_picture() {
        use openh264::decoder::Decoder;
        use openh264::formats::YUVSource;
        let mut p = Pattern::new((320, 240));
        let (x, y) = p.block_centre(0);
        p.click(x, y);
        let mut e = OpenH264::new();
        let r = Request {
            size: (320, 240),
            keyframe: true,
            kbps: 4000,
            fps: 30,
        };
        let frame = e.encode(&p, r).unwrap();
        assert!(
            frame.windows(5).any(|w| w == [0, 0, 0, 1, 0x67]),
            "parameter sets first"
        );
        let mut d = Decoder::new().unwrap();
        let yuv = d.decode(&frame).unwrap().expect("a picture");
        assert_eq!(yuv.dimensions(), (320, 240));
        let mut rgb = vec![0; 320 * 240 * 3];
        yuv.write_rgb8(&mut rgb);
        let px = &rgb[((y as usize) * 320 + x as usize) * 3..][..3];
        let want = crate::pattern::PALETTE[1];
        for c in 0..3 {
            assert!(px[c].abs_diff(want[c]) < 24, "{px:?} vs {want:?}");
        }
        // Ordinary frames follow without a key frame.
        p.advance();
        let next = e
            .encode(
                &p,
                Request {
                    keyframe: false,
                    ..r
                },
            )
            .unwrap();
        assert!(!next.windows(5).any(|w| w == [0, 0, 0, 1, 0x65]));
    }
}
