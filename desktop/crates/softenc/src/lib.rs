//! The fallback encoder: OpenH264 on the processor, for a PC whose graphics card has no
//! encoder the agent can use, and for checkpoint 5.5 ("with the fallback encoder forced").
//!
//! It takes the desktop as [`Bgra`] pixels in memory, cuts out the view, scales it to the
//! rung's size and converts it to BT.709 limited range with
//! [`hive_desktop_media::convert`], then encodes. OpenH264 is compiled into the program
//! from source, so nothing is loaded from outside the install folder (threat-model.md S24).
//!
//! The stream (protocol.md section 9): no B-frames (OpenH264 makes none); parameter sets
//! before every key frame (OpenH264 writes them with each IDR); BT.709 limited range said
//! in the stream; no key frames on a timer or at scene changes; frames are never skipped
//! by the encoder's rate control, because the picture loop decides which frames to send.
//!
//! A change of bitrate or frame rate goes to the running encoder; only a change of size
//! starts a new one, and that frame is a key frame either way.
//!
//! OpenH264 writes the Constrained Baseline profile. Which profile the transport answers
//! the client's offer with is the transport's; protocol v1 does not say what happens when
//! that is High and the encoder in use is this one.

use hive_desktop_media::convert::{I420, Scaler};
use hive_desktop_media::encode::annexb;
use hive_desktop_media::{Bgra, EncodeError, EncodeRequest, Encoded, Encoder};
use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, Encoder as H264, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode,
    UsageType, VuiConfig,
};
use openh264::formats::YUVSource;

/// The planes of an [`I420`] as OpenH264 reads them.
struct Planes<'a>(&'a I420);

impl YUVSource for Planes<'_> {
    fn dimensions(&self) -> (usize, usize) {
        let (w, h) = self.0.size();
        (usize::from(w), usize::from(h))
    }

    fn strides(&self) -> (usize, usize, usize) {
        let w = usize::from(self.0.size().0);
        (w, w / 2, w / 2)
    }

    fn y(&self) -> &[u8] {
        self.0.y()
    }

    fn u(&self) -> &[u8] {
        self.0.u()
    }

    fn v(&self) -> &[u8] {
        self.0.v()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Running {
    size: (u16, u16),
    kbps: u32,
    fps: u8,
}

/// OpenH264, with the crop, scale and colour conversion in front of it.
pub struct SoftEncoder {
    scaler: Scaler,
    yuv: I420,
    current: Option<(H264, Running)>,
}

impl std::fmt::Debug for SoftEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoftEncoder")
            .field("running", &self.current.as_ref().map(|(_, r)| r))
            .finish_non_exhaustive()
    }
}

impl Default for SoftEncoder {
    fn default() -> SoftEncoder {
        SoftEncoder::new()
    }
}

fn failed(e: impl std::fmt::Display) -> EncodeError {
    EncodeError::Failed(e.to_string())
}

impl SoftEncoder {
    /// An encoder that starts on the first frame.
    pub fn new() -> SoftEncoder {
        SoftEncoder {
            scaler: Scaler::new(),
            yuv: I420::new(),
            current: None,
        }
    }

    fn open(r: Running) -> Result<H264, EncodeError> {
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(r.kbps.saturating_mul(1000)))
            .max_frame_rate(FrameRate::from_hz(f32::from(r.fps.max(1))))
            .skip_frames(false)
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .scene_change_detect(false)
            .vui(VuiConfig::bt709());
        H264::with_api_config(OpenH264API::from_source(), config).map_err(failed)
    }

    /// Sets one bitrate option for one layer, bit/s.
    #[allow(unsafe_code)]
    fn set_bitrate(
        encoder: &mut H264,
        option: openh264_sys2::ENCODER_OPTION,
        layer: openh264_sys2::LAYER_NUM,
        kbps: u32,
    ) -> Result<(), EncodeError> {
        let mut info = openh264_sys2::SBitrateInfo {
            iLayer: layer,
            iBitrate: i32::try_from(kbps.saturating_mul(1000)).unwrap_or(i32::MAX),
        };
        // SAFETY: the encoder is initialised (it has encoded a frame at this size). Both
        // bitrate options take a pointer to an SBitrateInfo, which `info` is, alive for
        // the call; OpenH264 copies the values and keeps no pointer. The `openh264`
        // crate's own state depends on the bitrate only when it reinitialises for a new
        // size, and a new size makes a new encoder here instead.
        let rc = unsafe { encoder.raw_api().set_option(option, (&raw mut info).cast()) };
        if rc == 0 {
            Ok(())
        } else {
            Err(failed(format!("set bitrate option {option}: {rc}")))
        }
    }

    /// Changes the bitrate and frame rate of the running encoder.
    #[allow(unsafe_code)]
    fn retune(encoder: &mut H264, from: Running, to: Running) -> Result<(), EncodeError> {
        use openh264_sys2::{
            ENCODER_OPTION_BITRATE, ENCODER_OPTION_FRAME_RATE, ENCODER_OPTION_MAX_BITRATE,
            SPATIAL_LAYER_0, SPATIAL_LAYER_ALL,
        };
        if to.kbps != from.kbps {
            // OpenH264 refuses a target above the layer's maximum, so the maximum moves
            // first on the way up and last on the way down.
            let max = |e: &mut H264| -> Result<(), EncodeError> {
                Self::set_bitrate(e, ENCODER_OPTION_MAX_BITRATE, SPATIAL_LAYER_ALL, to.kbps)?;
                Self::set_bitrate(e, ENCODER_OPTION_MAX_BITRATE, SPATIAL_LAYER_0, to.kbps)
            };
            if to.kbps > from.kbps {
                max(encoder)?;
            }
            Self::set_bitrate(encoder, ENCODER_OPTION_BITRATE, SPATIAL_LAYER_ALL, to.kbps)?;
            if to.kbps < from.kbps {
                max(encoder)?;
            }
        }
        if to.fps != from.fps {
            let mut fps = f32::from(to.fps.max(1));
            // SAFETY: as in `set_bitrate`; ENCODER_OPTION_FRAME_RATE takes a pointer to a
            // float, which `fps` is, alive for the call and copied by OpenH264.
            let rc = unsafe {
                encoder
                    .raw_api()
                    .set_option(ENCODER_OPTION_FRAME_RATE, (&raw mut fps).cast())
            };
            if rc != 0 {
                return Err(failed(format!("set frame rate: {rc}")));
            }
        }
        Ok(())
    }
}

impl Encoder<Bgra> for SoftEncoder {
    fn encode(&mut self, frame: &Bgra, request: &EncodeRequest) -> Result<Encoded, EncodeError> {
        self.scaler
            .convert(frame, request.view, request.encoded, &mut self.yuv)
            .map_err(failed)?;
        let want = Running {
            size: request.encoded,
            kbps: request.kbps.max(1),
            fps: request.fps.max(1),
        };
        match self.current.as_mut() {
            Some((encoder, running)) if running.size == want.size => {
                Self::retune(encoder, *running, want)?;
                *running = want;
                if request.keyframe {
                    encoder.force_intra_frame();
                }
            }
            _ => {
                // A new size: a new encoder, whose first frame is a key frame.
                self.current = Some((Self::open(want)?, want));
            }
        }
        let (encoder, _) = self.current.as_mut().ok_or_else(|| failed("no encoder"))?;
        let data = encoder.encode(&Planes(&self.yuv)).map_err(failed)?.to_vec();
        if data.is_empty() {
            return Err(failed("no output"));
        }
        Ok(Encoded {
            keyframe: annexb::is_keyframe(&data),
            data,
        })
    }

    fn name(&self) -> &'static str {
        "openh264"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hive_desktop_media::view::whole;
    use hive_desktop_wire::msg::Rect;
    use openh264::decoder::Decoder;

    fn request(view: Rect, encoded: (u16, u16), keyframe: bool, kbps: u32) -> EncodeRequest {
        EncodeRequest {
            view,
            encoded,
            kbps,
            fps: 30,
            keyframe,
            max_keyframe_bytes: EncodeRequest::keyframe_budget(kbps),
        }
    }

    /// A 320 × 240 desktop: dark left half, a red square at the right.
    fn desktop() -> Bgra {
        let mut f = Bgra::filled(320, 240, [40, 40, 40]);
        f.fill(200, 80, 80, 80, [0, 0, 255]);
        f
    }

    fn decode(d: &mut Decoder, data: &[u8], size: (usize, usize)) -> Vec<u8> {
        let yuv = d.decode(data).unwrap().expect("a picture");
        assert_eq!(yuv.dimensions(), size);
        let mut rgb = vec![0; size.0 * size.1 * 3];
        yuv.write_rgb8(&mut rgb);
        rgb
    }

    #[test]
    fn frames_decode_to_the_view_scaled() {
        let mut e = SoftEncoder::new();
        let mut d = Decoder::new().unwrap();
        let f = desktop();
        // Rung 3: half size.
        let out = e
            .encode(&f, &request(whole((320, 240)), (160, 120), true, 1500))
            .unwrap();
        assert!(out.keyframe);
        assert!(annexb::parameter_sets_lead(&out.data));
        let rgb = decode(&mut d, &out.data, (160, 120));
        let px = |x: usize, y: usize| &rgb[(y * 160 + x) * 3..][..3];
        // The square's centre (240, 120) is (120, 60) at half size.
        let red = px(120, 60);
        assert!(red[0] > 200 && red[1] < 50 && red[2] < 50, "{red:?}");
        let dark = px(20, 20);
        assert!(dark.iter().all(|c| c.abs_diff(40) < 12), "{dark:?}");
    }

    #[test]
    fn the_view_is_what_is_sent() {
        let mut e = SoftEncoder::new();
        let mut d = Decoder::new().unwrap();
        let square = Rect {
            left: 200,
            top: 80,
            width: 80,
            height: 80,
        };
        let out = e
            .encode(&desktop(), &request(square, (80, 80), true, 1000))
            .unwrap();
        let rgb = decode(&mut d, &out.data, (80, 80));
        let mean_red = rgb.chunks(3).map(|p| u32::from(p[0])).sum::<u32>() / (80 * 80);
        assert!(mean_red > 200, "{mean_red}");
    }

    #[test]
    fn bitrate_and_frame_rate_change_without_a_key_frame_and_size_with_one() {
        let mut e = SoftEncoder::new();
        let mut f = desktop();
        let view = whole((320, 240));
        assert!(
            e.encode(&f, &request(view, (160, 120), true, 1500))
                .unwrap()
                .keyframe
        );
        f.fill(0, 0, 20, 20, [200, 200, 200]);
        let mut r = request(view, (160, 120), false, 3000);
        r.fps = 15;
        let next = e.encode(&f, &r).unwrap();
        assert!(!next.keyframe, "a new bitrate keeps the stream going");
        let lower = e
            .encode(&f, &request(view, (160, 120), false, 600))
            .unwrap();
        assert!(!lower.keyframe, "and so does a lower one");
        // Asked for: a key frame.
        let key = e
            .encode(&f, &request(view, (160, 120), true, 3000))
            .unwrap();
        assert!(key.keyframe && annexb::parameter_sets_lead(&key.data));
        // A new size: a key frame at the new size, even unasked.
        let mut d = Decoder::new().unwrap();
        let resized = e
            .encode(&f, &request(view, (240, 180), false, 3000))
            .unwrap();
        assert!(resized.keyframe);
        decode(&mut d, &resized.data, (240, 180));
    }

    #[test]
    fn a_still_frame_encodes_small_and_bad_requests_fail() {
        let mut e = SoftEncoder::new();
        let f = desktop();
        let view = whole((320, 240));
        let key = e
            .encode(&f, &request(view, (160, 120), true, 1500))
            .unwrap();
        let same = e
            .encode(&f, &request(view, (160, 120), false, 1500))
            .unwrap();
        assert!(
            same.data.len() * 4 < key.data.len(),
            "{} vs {}",
            same.data.len(),
            key.data.len()
        );
        let outside = Rect { left: 300, ..view };
        assert!(matches!(
            e.encode(&f, &request(outside, (160, 120), false, 1500)),
            Err(EncodeError::Failed(_))
        ));
    }
}
