//! The Windows half of the agent's picture (protocol.md section 9): the screen captured by
//! desktop duplication on the graphics card, with the pointer's shape and visibility;
//! cropped, scaled and turned into BT.709 limited-range NV12 by the card's video
//! processor; and encoded by NVENC. When NVENC cannot be opened, the same capture is read
//! back into memory for the software encoder of `hive-desktop-softenc`.
//!
//! Everything that decides anything lives in `hive-desktop-media` and is tested on Linux;
//! this crate only implements its [`Capture`](hive_desktop_media::Capture) and
//! [`Encoder`](hive_desktop_media::Encoder) traits with Windows calls. On every other
//! target it is empty.
//!
//! - `DesktopCapture`: desktop duplication of the primary display, frames kept on the
//!   card (`GpuFrame`).
//! - `CpuCapture`: the same, frames copied into memory ([`Bgra`](hive_desktop_media::Bgra)).
//! - `Nvenc`: NVENC's H.264 encoder, loaded by full path from the system folder.
//! - `open`: NVENC when it opens, the software encoder when it does not or when asked.

// These four call Windows and NVENC, where every call is `unsafe`. Each block says why it
// is sound (clippy's `undocumented_unsafe_blocks` is an error); the crate denies `unsafe`
// everywhere else.
#[cfg(windows)]
#[allow(unsafe_code)]
mod capture;
#[cfg(windows)]
#[allow(unsafe_code)]
mod d3d;
#[cfg(windows)]
#[allow(unsafe_code)]
mod nvenc;
#[cfg(windows)]
mod open;
#[cfg(windows)]
#[allow(unsafe_code)]
mod scale;

#[cfg(windows)]
pub use capture::{CpuCapture, DesktopCapture, GpuFrame};
#[cfg(windows)]
pub use nvenc::{Nvenc, Profile};
#[cfg(windows)]
pub use open::{Opened, Options, open};
