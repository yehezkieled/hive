//! The agent's picture, in portable code (protocol.md sections 8.5 and 9, ladder.md).
//!
//! The session helper captures the screen, encodes it and sends it. Everything about that
//! which is not a Windows call lives here, so it is tested on Linux:
//!
//! - [`Capture`] and [`Encoder`]: the two traits a platform implements. The Windows crate
//!   (`hive-desktop-media-win`) implements them with desktop duplication and NVENC; the
//!   software fallback (`hive-desktop-softenc`) implements [`Encoder`] for [`Bgra`]
//!   pictures; [`fake`] has stand-ins for tests.
//! - [`Picture`]: the rules between them, as a state machine with no clock and no thread:
//!   the ladder's tick, when to encode, when a key frame is due, which frame is dropped,
//!   the view and its `gen`, `SCREEN`, and the pointer's `CURSOR_SHAPE` and `CURSOR_USE`.
//! - [`Pump`]: the capture loop, one capture source and one encoder driving a [`Picture`].
//! - [`convert`]: cropping, scaling and BT.709 conversion for encoders that take pixels in
//!   memory.
//! - [`cursor`]: Windows' three pointer formats turned into the RGBA the client draws.
//! - [`view`]: the view rectangle and the `gen` counter.

#![forbid(unsafe_code)]

pub mod convert;
pub mod cursor;
pub mod encode;
pub mod fake;
pub mod frame;
pub mod picture;
pub mod pump;
pub mod view;

pub use encode::{EncodeError, EncodeRequest, Encoded, Encoder};
pub use frame::{Bgra, Capture, CaptureError, Captured, FrameError, PointerUpdate};
pub use picture::{Config, Fault, Feedback, Out, Picture};
pub use pump::Pump;
