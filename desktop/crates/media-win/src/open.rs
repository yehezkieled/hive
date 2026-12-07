//! Choosing the encoder: NVENC on the card when it opens, the software encoder otherwise.

use hive_desktop_media::Fault;
use hive_desktop_softenc::SoftEncoder;

use crate::capture::{CpuCapture, DesktopCapture};
use crate::nvenc::{Nvenc, Profile};

/// How to open the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// The profile the agent picked from the client's offer.
    pub profile: Profile,
    /// Use the software encoder even when NVENC is there (checkpoint 5.5 compares them).
    pub force_software: bool,
}

/// A capture source and an encoder that fit each other. On the card they share one
/// device: when the capture is lost, both are dropped and [`open`] is called again.
#[derive(Debug)]
pub enum Opened {
    /// Frames stay on the card and NVENC encodes them.
    Nvenc(DesktopCapture, Nvenc),
    /// Frames are read into memory and OpenH264 encodes them (always Constrained
    /// Baseline).
    Software {
        /// The capture.
        capture: CpuCapture,
        /// The encoder (boxed: it is large, and `Box<E>` is an encoder too).
        encoder: Box<SoftEncoder>,
        /// Why NVENC was not used, for the log; `None` when software was asked for.
        why: Option<String>,
    },
}

impl Opened {
    /// `nvenc` or `openh264`.
    pub fn encoder_name(&self) -> &'static str {
        match self {
            Opened::Nvenc(..) => "nvenc",
            Opened::Software { .. } => "openh264",
        }
    }
}

/// Opens the capture of the primary display and the best encoder for it.
///
/// A capture that cannot be opened is the `screen` fault; [`hive_desktop_media::CaptureError::Lost`]
/// (the secure desktop, a device reset) is reported the same way, and the caller retries.
/// The software encoder always opens, so there is no `encoder` fault here.
///
/// NVENC is chosen only after it has encoded a picture of a nominal size here, so a card
/// or driver that cannot encode with these settings gets the software encoder. An NVENC
/// that fails later, at another size or mid-session, reports it per frame
/// ([`hive_desktop_media::Out::EncodeFailed`]); falling back then is the session lane's
/// (lane E), which calls this again with [`Options::force_software`].
pub fn open(options: Options) -> Result<Opened, Fault> {
    let capture = DesktopCapture::open().map_err(|e| Fault::Screen(format!("{e:?}")))?;
    if options.force_software {
        return Ok(Opened::Software {
            capture: CpuCapture::from(capture),
            encoder: Box::new(SoftEncoder::new()),
            why: None,
        });
    }
    match Nvenc::open(&capture, options.profile) {
        Ok(nvenc) => Ok(Opened::Nvenc(capture, nvenc)),
        Err(why) => Ok(Opened::Software {
            capture: CpuCapture::from(capture),
            encoder: Box::new(SoftEncoder::new()),
            why: Some(why),
        }),
    }
}
