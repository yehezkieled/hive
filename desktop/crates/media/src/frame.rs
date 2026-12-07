//! What a capture source hands over: the screen's picture, its size and the pointer.

use std::fmt;
use std::time::Duration;

use crate::cursor::RawShape;

/// A picture in memory: 32-bit pixels with the bytes in B, G, R, A order, as Windows'
/// desktop duplication delivers them. Alpha is ignored.
#[derive(Clone, PartialEq, Eq)]
pub struct Bgra {
    width: u16,
    height: u16,
    stride: usize,
    data: Vec<u8>,
}

/// Why a [`Bgra`] could not be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Width or height is zero.
    Empty,
    /// The stride is shorter than a row.
    Stride,
    /// The buffer is shorter than the rows it should hold.
    Short,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FrameError::Empty => "empty picture",
            FrameError::Stride => "stride shorter than a row",
            FrameError::Short => "buffer shorter than the picture",
        })
    }
}

impl std::error::Error for FrameError {}

impl Bgra {
    /// A picture from rows `stride` bytes apart. The last row may stop at its last pixel.
    pub fn new(width: u16, height: u16, stride: usize, data: Vec<u8>) -> Result<Bgra, FrameError> {
        if width == 0 || height == 0 {
            return Err(FrameError::Empty);
        }
        let row = usize::from(width) * 4;
        if stride < row {
            return Err(FrameError::Stride);
        }
        if data.len() < stride * (usize::from(height) - 1) + row {
            return Err(FrameError::Short);
        }
        Ok(Bgra {
            width,
            height,
            stride,
            data,
        })
    }

    /// A picture of one colour, given as `[b, g, r]`.
    pub fn filled(width: u16, height: u16, bgr: [u8; 3]) -> Bgra {
        let w = usize::from(width.max(1));
        let h = usize::from(height.max(1));
        let mut data = Vec::with_capacity(w * h * 4);
        for _ in 0..w * h {
            data.extend_from_slice(&[bgr[0], bgr[1], bgr[2], 255]);
        }
        Bgra {
            width: width.max(1),
            height: height.max(1),
            stride: w * 4,
            data,
        }
    }

    /// Width in pixels.
    pub fn width(&self) -> u16 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u16 {
        self.height
    }

    /// Width and height.
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Bytes from one row to the next.
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// Row `y`'s pixels, `width * 4` bytes.
    ///
    /// # Panics
    ///
    /// If `y` is not below the height.
    pub fn row(&self, y: u16) -> &[u8] {
        assert!(y < self.height, "row {y} of {}", self.height);
        let start = usize::from(y) * self.stride;
        &self.data[start..start + usize::from(self.width) * 4]
    }

    /// The pixel at `x`, `y` as `[b, g, r, a]`, if inside.
    pub fn pixel(&self, x: u16, y: u16) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = usize::from(y) * self.stride + usize::from(x) * 4;
        Some([
            self.data[i],
            self.data[i + 1],
            self.data[i + 2],
            self.data[i + 3],
        ])
    }

    /// Paints a rectangle, clipped to the picture, with `[b, g, r]`.
    pub fn fill(&mut self, left: u16, top: u16, width: u16, height: u16, bgr: [u8; 3]) {
        let right = left.saturating_add(width).min(self.width);
        let bottom = top.saturating_add(height).min(self.height);
        for y in top..bottom {
            for x in left..right {
                let i = usize::from(y) * self.stride + usize::from(x) * 4;
                self.data[i..i + 4].copy_from_slice(&[bgr[0], bgr[1], bgr[2], 255]);
            }
        }
    }
}

impl fmt::Debug for Bgra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bgra")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("stride", &self.stride)
            .finish_non_exhaustive()
    }
}

/// What changed about the pointer since the last capture. The protocol sends only the
/// shape and whether it is visible (protocol.md section 8.5); the client draws it at its
/// own pointer or finger position.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PointerUpdate {
    /// Shown or hidden, if that is known to have changed or is reported again.
    pub visible: Option<bool>,
    /// A new shape, as Windows gave it.
    pub shape: Option<RawShape>,
}

/// One result of [`Capture::next`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured<F> {
    /// A new picture of the whole desktop, when the screen changed. `None` when only the
    /// pointer changed or the wait ran out: a still screen sends nothing.
    pub frame: Option<F>,
    /// The desktop's width and height now.
    pub desktop_size: (u16, u16),
    /// The pointer.
    pub pointer: PointerUpdate,
}

/// Why a capture failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    /// The capture is no longer valid: the desktop switched (lock screen, admin prompt),
    /// the display mode changed or the device was lost. Open the capture again.
    Lost,
    /// Anything else; the fault word is `screen` (protocol.md section 12.3).
    Failed(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::Lost => f.write_str("capture lost"),
            CaptureError::Failed(e) => write!(f, "capture failed: {e}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// A source of pictures of the screen.
pub trait Capture {
    /// What one picture is: pixels in memory ([`Bgra`]) or a texture on the graphics card.
    type Frame;

    /// Waits at most `wait` for the screen or the pointer to change.
    fn next(&mut self, wait: Duration) -> Result<Captured<Self::Frame>, CaptureError>;
}
