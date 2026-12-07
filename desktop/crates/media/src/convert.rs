//! Cropping, scaling and colour conversion for encoders that take pixels in memory.
//!
//! The view is cut out of the desktop's [`Bgra`] picture, scaled to the rung's size by
//! averaging the area each output pixel covers (so text stays readable when shrunk), and
//! converted to I420 with BT.709 limited-range coefficients, which is what the stream says
//! it carries (protocol.md section 9).

use std::fmt;

use hive_desktop_wire::msg::Rect;

use crate::frame::Bgra;
use crate::view::fits;

/// Fixed-point unit of a resampling weight.
const ONE: u32 = 1 << 14;

/// How one output sample is made: the first input sample and the weights of it and the
/// ones after it, summing to [`ONE`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tap {
    pub(crate) first: usize,
    pub(crate) weights: Vec<u32>,
}

/// The taps that shrink (or grow) `from` samples to `to` by area: output sample `i`
/// covers input `[i * from / to, (i + 1) * from / to)`.
pub(crate) fn taps(from: usize, to: usize) -> Vec<Tap> {
    let (n, m) = (from as u64, to as u64);
    (0..m)
        .map(|i| {
            // In units of 1/m input sample: output i covers [i*n, (i+1)*n), input j
            // covers [j*m, (j+1)*m).
            let (lo, hi) = (i * n, (i + 1) * n);
            let first = lo / m;
            let last = (hi - 1) / m;
            let mut weights: Vec<u32> = (first..=last)
                .map(|j| {
                    let overlap = hi.min((j + 1) * m) - lo.max(j * m);
                    (overlap * u64::from(ONE) / n) as u32
                })
                .collect();
            // Rounding leaves the sum a little short; give the rest to the largest.
            let short = ONE - weights.iter().sum::<u32>();
            if let Some(w) = weights.iter_mut().max() {
                *w += short;
            }
            Tap {
                first: first as usize,
                weights,
            }
        })
        .collect()
}

/// A picture in I420: full-size Y, then U and V at half width and half height.
#[derive(Clone, PartialEq, Eq)]
pub struct I420 {
    width: u16,
    height: u16,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl I420 {
    /// An empty picture; [`Scaler::convert`] sizes it.
    pub fn new() -> I420 {
        I420 {
            width: 0,
            height: 0,
            y: Vec::new(),
            u: Vec::new(),
            v: Vec::new(),
        }
    }

    fn resize(&mut self, width: u16, height: u16) {
        let (w, h) = (usize::from(width), usize::from(height));
        self.width = width;
        self.height = height;
        self.y.resize(w * h, 0);
        self.u.resize(w / 2 * (h / 2), 0);
        self.v.resize(w / 2 * (h / 2), 0);
    }

    /// Width and height.
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// The Y plane; its stride is the width.
    pub fn y(&self) -> &[u8] {
        &self.y
    }

    /// The U plane; its stride is half the width.
    pub fn u(&self) -> &[u8] {
        &self.u
    }

    /// The V plane; its stride is half the width.
    pub fn v(&self) -> &[u8] {
        &self.v
    }
}

impl Default for I420 {
    fn default() -> I420 {
        I420::new()
    }
}

impl fmt::Debug for I420 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("I420")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// Why a conversion was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertError {
    /// The view is empty or not inside the picture.
    View,
    /// The output size is zero or odd.
    Size,
}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConvertError::View => "view outside the picture",
            ConvertError::Size => "output size zero or odd",
        })
    }
}

impl std::error::Error for ConvertError {}

/// BT.709, limited range, in 16-bit fixed point: rows for Y, U and V over R, G, B.
const Y: [i32; 3] = [11966, 40254, 4064];
const U: [i32; 3] = [-6597, -22187, 28784];
const V: [i32; 3] = [28784, -26147, -2637];

fn luma(r: i32, g: i32, b: i32) -> u8 {
    (16 + ((Y[0] * r + Y[1] * g + Y[2] * b + (1 << 15)) >> 16)) as u8
}

fn chroma(row: [i32; 3], r: i32, g: i32, b: i32) -> u8 {
    (128 + ((row[0] * r + row[1] * g + row[2] * b + (1 << 15)) >> 16)).clamp(16, 240) as u8
}

/// Crops, scales and converts; keeps its buffers and taps from one frame to the next.
#[derive(Debug, Default)]
pub struct Scaler {
    columns: Option<((usize, usize), Vec<Tap>)>,
    rows: Option<((usize, usize), Vec<Tap>)>,
    /// Rows scaled across, 3 channels each, value * 128.
    across: Vec<u16>,
    /// The scaled picture, RGB.
    rgb: Vec<u8>,
}

impl Scaler {
    /// A scaler with empty buffers.
    pub fn new() -> Scaler {
        Scaler::default()
    }

    /// Writes `view` of `frame`, scaled to `size`, into `out`.
    pub fn convert(
        &mut self,
        frame: &Bgra,
        view: Rect,
        size: (u16, u16),
        out: &mut I420,
    ) -> Result<(), ConvertError> {
        if !fits(view, frame.size()) {
            return Err(ConvertError::View);
        }
        if size.0 == 0 || size.1 == 0 || size.0 % 2 == 1 || size.1 % 2 == 1 {
            return Err(ConvertError::Size);
        }
        self.scale(frame, view, size);
        out.resize(size.0, size.1);
        self.to_i420(out);
        Ok(())
    }

    /// The scaled picture as RGB, for tests and for encoders that take RGB.
    pub fn rgb(&self) -> &[u8] {
        &self.rgb
    }

    fn scale(&mut self, frame: &Bgra, view: Rect, size: (u16, u16)) {
        let (vw, vh) = (usize::from(view.width), usize::from(view.height));
        let (ow, oh) = (usize::from(size.0), usize::from(size.1));
        if self.columns.as_ref().is_none_or(|(k, _)| *k != (vw, ow)) {
            self.columns = Some(((vw, ow), taps(vw, ow)));
        }
        if self.rows.as_ref().is_none_or(|(k, _)| *k != (vh, oh)) {
            self.rows = Some(((vh, oh), taps(vh, oh)));
        }
        let (Some((_, columns)), Some((_, rows))) = (&self.columns, &self.rows) else {
            return;
        };

        // Across: each source row of the view to `ow` pixels, kept at 7 extra bits.
        self.across.resize(ow * vh * 3, 0);
        let left = usize::from(view.left) * 4;
        for y in 0..vh {
            let src = &frame.row(view.top + y as u16)[left..left + vw * 4];
            let dst = &mut self.across[y * ow * 3..(y + 1) * ow * 3];
            for (x, tap) in columns.iter().enumerate() {
                let mut sum = [0u32; 3];
                for (k, w) in tap.weights.iter().enumerate() {
                    let p = &src[(tap.first + k) * 4..];
                    // B, G, R in memory; kept as R, G, B.
                    sum[0] += u32::from(p[2]) * w;
                    sum[1] += u32::from(p[1]) * w;
                    sum[2] += u32::from(p[0]) * w;
                }
                for c in 0..3 {
                    dst[x * 3 + c] = ((sum[c] + (1 << 6)) >> 7) as u16;
                }
            }
        }

        // Down: each output row from the rows it covers.
        self.rgb.resize(ow * oh * 3, 0);
        for (y, tap) in rows.iter().enumerate() {
            let dst = &mut self.rgb[y * ow * 3..(y + 1) * ow * 3];
            for (i, d) in dst.iter_mut().enumerate() {
                let mut sum = 0u32;
                for (k, w) in tap.weights.iter().enumerate() {
                    sum += u32::from(self.across[(tap.first + k) * ow * 3 + i]) * w;
                }
                *d = ((sum + (1 << 20)) >> 21).min(255) as u8;
            }
        }
    }

    fn to_i420(&self, out: &mut I420) {
        let (w, h) = (usize::from(out.width), usize::from(out.height));
        let rgb = &self.rgb;
        let px = |x: usize, y: usize| {
            let i = (y * w + x) * 3;
            (
                i32::from(rgb[i]),
                i32::from(rgb[i + 1]),
                i32::from(rgb[i + 2]),
            )
        };
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = px(x, y);
                out.y[y * w + x] = luma(r, g, b);
            }
        }
        let cw = w / 2;
        for cy in 0..h / 2 {
            for cx in 0..cw {
                let (mut r, mut g, mut b) = (0, 0, 0);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = px(cx * 2 + dx, cy * 2 + dy);
                    r += p.0;
                    g += p.1;
                    b += p.2;
                }
                let (r, g, b) = ((r + 2) / 4, (g + 2) / 4, (b + 2) / 4);
                out.u[cy * cw + cx] = chroma(U, r, g, b);
                out.v[cy * cw + cx] = chroma(V, r, g, b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_cover_each_input_once() {
        for (from, to) in [
            (3440, 2580),
            (3440, 1720),
            (3440, 1290),
            (1440, 540),
            (7, 7),
        ] {
            let taps = taps(from, to);
            assert_eq!(taps.len(), to);
            let mut coverage = vec![0u64; from];
            for t in &taps {
                assert_eq!(t.weights.iter().sum::<u32>(), ONE);
                for (k, w) in t.weights.iter().enumerate() {
                    coverage[t.first + k] += u64::from(*w);
                }
            }
            // Every input sample is used by the same total weight, to rounding.
            let want = u64::from(ONE) * to as u64 / from as u64;
            for c in coverage {
                assert!(c.abs_diff(want) <= 4, "{from}->{to}: {c} vs {want}");
            }
        }
    }

    #[test]
    fn same_size_taps_are_one_to_one() {
        for (i, t) in taps(5, 5).iter().enumerate() {
            assert_eq!((t.first, t.weights.as_slice()), (i, &[ONE][..]));
        }
    }

    fn convert(frame: &Bgra, view: Rect, size: (u16, u16)) -> (Scaler, I420) {
        let mut s = Scaler::new();
        let mut out = I420::new();
        s.convert(frame, view, size, &mut out).unwrap();
        (s, out)
    }

    #[test]
    fn colours_take_bt709_limited_range_values() {
        // Black, white and the primaries, with values from BT.709's equations.
        let cases = [
            ([0, 0, 0], (16, 128, 128)),
            ([255, 255, 255], (235, 128, 128)),
            ([0, 0, 255], (63, 102, 240)), // red
            ([0, 255, 0], (173, 42, 26)),  // green
            ([255, 0, 0], (32, 240, 118)), // blue
        ];
        for (bgr, (y, u, v)) in cases {
            let frame = Bgra::filled(4, 4, bgr);
            let (_, out) = convert(&frame, crate::view::whole((4, 4)), (4, 4));
            assert_eq!((out.y()[0], out.u()[0], out.v()[0]), (y, u, v), "{bgr:?}");
        }
    }

    #[test]
    fn the_view_is_cropped_before_scaling() {
        let mut frame = Bgra::filled(16, 8, [0, 0, 0]);
        frame.fill(8, 0, 8, 8, [255, 255, 255]);
        let right = Rect {
            left: 8,
            top: 0,
            width: 8,
            height: 8,
        };
        let (_, out) = convert(&frame, right, (4, 4));
        assert!(out.y().iter().all(|&y| y == 235));
        let (_, out) = convert(&frame, crate::view::whole((16, 8)), (8, 4));
        assert_eq!(out.y()[0], 16);
        assert_eq!(out.y()[7], 235);
    }

    #[test]
    fn shrinking_averages_the_area() {
        // A one-pixel checkerboard halves to an even grey.
        let mut frame = Bgra::filled(8, 8, [0, 0, 0]);
        for y in 0..8 {
            for x in 0..8 {
                if (x + y) % 2 == 0 {
                    frame.fill(x, y, 1, 1, [254, 254, 254]);
                }
            }
        }
        let (s, _) = convert(&frame, crate::view::whole((8, 8)), (4, 4));
        assert!(s.rgb().iter().all(|&c| c == 127), "{:?}", s.rgb());
        // Three-eighths, as rung 4 does: each output pixel covers 2⅔ inputs, so it is
        // grey to within the share of one pixel, and grey on average.
        let mut big = Bgra::filled(16, 16, [0, 0, 0]);
        for y in 0..16 {
            for x in 0..16 {
                if (x + y) % 2 == 0 {
                    big.fill(x, y, 1, 1, [254, 254, 254]);
                }
            }
        }
        let (s, _) = convert(&big, crate::view::whole((16, 16)), (6, 6));
        assert!(
            s.rgb().iter().all(|&c| c.abs_diff(127) <= 10),
            "{:?}",
            s.rgb()
        );
        let mean = s.rgb().iter().map(|&c| u32::from(c)).sum::<u32>() / s.rgb().len() as u32;
        assert_eq!(mean, 127);
    }

    #[test]
    fn bad_views_and_sizes_are_refused() {
        let frame = Bgra::filled(8, 8, [0, 0, 0]);
        let mut s = Scaler::new();
        let mut out = I420::new();
        let outside = Rect {
            left: 4,
            top: 0,
            width: 8,
            height: 8,
        };
        assert_eq!(
            s.convert(&frame, outside, (4, 4), &mut out),
            Err(ConvertError::View)
        );
        let whole = crate::view::whole((8, 8));
        for size in [(0, 4), (3, 4), (4, 5)] {
            assert_eq!(
                s.convert(&frame, whole, size, &mut out),
                Err(ConvertError::Size)
            );
        }
    }
}
