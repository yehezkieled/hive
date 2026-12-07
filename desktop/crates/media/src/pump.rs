//! The capture loop: one capture source and one encoder driving a [`Picture`].

use std::time::{Duration, Instant};

use crate::encode::Encoder;
use crate::frame::{Capture, CaptureError};
use crate::picture::{Out, Picture};

/// A capture source, an encoder and the picture between them.
///
/// Each [`Pump::step`] waits for the screen (no longer than the picture's next wake), takes
/// in what changed, and polls the picture. What the picture produced is then read with
/// [`Pump::pop`]. The session helper calls `step` in a loop on its picture thread and
/// feeds the picture what arrives on its pipes between steps.
///
/// The capture and the encoder are a pair: on the graphics card they share one device.
/// After [`CaptureError::Lost`] the caller opens both again and replaces both.
#[derive(Debug)]
pub struct Pump<C: Capture, E> {
    /// The capture source.
    pub capture: C,
    /// The encoder.
    pub encoder: E,
    /// The picture.
    pub picture: Picture<C::Frame>,
}

impl<C: Capture, E: Encoder<C::Frame>> Pump<C, E> {
    /// Joins the three.
    pub fn new(capture: C, encoder: E, picture: Picture<C::Frame>) -> Pump<C, E> {
        Pump {
            capture,
            encoder,
            picture,
        }
    }

    /// One turn of the loop. `clock` says what time it is (it is read after the wait);
    /// `longest` bounds the wait, so the caller gets control back to read its pipes.
    ///
    /// A [`CaptureError`] is handed back as it came: [`CaptureError::Lost`] means the
    /// capture has to be opened again (the desktop switched), which is the caller's to do.
    /// The picture drops its held frame then, so nothing of the lost capture is encoded.
    pub fn step(
        &mut self,
        clock: &mut dyn FnMut() -> Instant,
        longest: Duration,
    ) -> Result<(), CaptureError> {
        let before = clock();
        let wait = self
            .picture
            .next_wake()
            .map_or(longest, |at| at.saturating_duration_since(before))
            .min(longest);
        let captured = self.capture.next(wait);
        let now = clock();
        let result = match captured {
            Ok(captured) => {
                self.picture.on_capture(now, captured);
                Ok(())
            }
            Err(e) => {
                if e == CaptureError::Lost {
                    self.picture.capture_lost();
                }
                Err(e)
            }
        };
        self.picture.poll(now, &mut self.encoder);
        result
    }

    /// The next item the picture produced.
    pub fn pop(&mut self) -> Option<Out> {
        self.picture.pop()
    }
}
