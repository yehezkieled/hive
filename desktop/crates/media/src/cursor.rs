//! The pointer the client draws itself (protocol.md section 8.5).
//!
//! The pointer is not in the picture. Windows hands over its shape in one of three
//! formats; [`convert`] turns each into RGBA that is not premultiplied, at most 64 × 64,
//! and [`Cursors`] gives every distinct shape an id, sends each shape once per connection
//! (`CURSOR_SHAPE`) and says which one is in use and whether it is visible (`CURSOR_USE`).
//!
//! Two things Windows' formats can say that RGBA cannot: "invert the screen here" and
//! "XOR with the screen". Such pixels are drawn black, and every clear pixel next to one
//! is drawn white, so an inverting pointer (the text I-beam) shows on light and dark
//! backgrounds alike.

use std::collections::{HashMap, HashSet};
use std::fmt;

use hive_desktop_wire::msg::{CtlS2c, CursorShape};

use crate::convert::taps;
use crate::frame::PointerUpdate;

/// The largest side the client is sent (protocol.md section 11).
pub const MAX_SIDE: u32 = 64;

/// The largest side accepted from Windows; anything larger is refused, not scaled.
pub const MAX_RAW_SIDE: u32 = 1024;

/// Windows' pointer formats (`DXGI_OUTDUPL_POINTER_SHAPE_TYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShapeKind {
    /// 1 bit a pixel: an AND mask above an XOR mask, each `height / 2` rows.
    Monochrome,
    /// 32 bits a pixel, B, G, R, A, alpha not premultiplied `[UNSURE]`.
    Color,
    /// 32 bits a pixel, B, G, R and a mask byte: 0 shows the colour, 0xFF XORs it with
    /// the screen.
    MaskedColor,
}

/// A pointer shape as Windows gave it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RawShape {
    /// The format.
    pub kind: ShapeKind,
    /// Width in pixels.
    pub width: u32,
    /// Height of the bitmap in rows; for [`ShapeKind::Monochrome`] twice the pointer's.
    pub height: u32,
    /// Bytes from one row to the next.
    pub pitch: u32,
    /// The hot spot.
    pub hot: (u32, u32),
    /// The rows.
    pub data: Vec<u8>,
}

impl fmt::Debug for RawShape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawShape")
            .field("kind", &self.kind)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pitch", &self.pitch)
            .field("hot", &self.hot)
            .finish_non_exhaustive()
    }
}

/// Why a shape was not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeError {
    /// Zero, too large or, for a monochrome shape, an odd height.
    Size,
    /// The pitch is shorter than a row.
    Pitch,
    /// The data is shorter than the rows.
    Short,
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ShapeError::Size => "pointer size",
            ShapeError::Pitch => "pointer pitch",
            ShapeError::Short => "pointer data short",
        })
    }
}

impl std::error::Error for ShapeError {}

/// A pointer ready to send: what `CURSOR_SHAPE` carries, without its id.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Image {
    /// 1 to 64.
    pub width: u8,
    /// 1 to 64.
    pub height: u8,
    /// Inside the image.
    pub hot_x: u8,
    /// Inside the image.
    pub hot_y: u8,
    /// `width * height * 4` bytes of RGBA, not premultiplied.
    pub rgba: Vec<u8>,
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("hot_x", &self.hot_x)
            .field("hot_y", &self.hot_y)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Px {
    Clear,
    Rgba([u8; 4]),
    Invert,
}

/// Converts a shape from Windows into an [`Image`].
pub fn convert(raw: &RawShape) -> Result<Image, ShapeError> {
    let w = raw.width;
    let rows = raw.height;
    let h = if raw.kind == ShapeKind::Monochrome {
        if rows % 2 == 1 {
            return Err(ShapeError::Size);
        }
        rows / 2
    } else {
        rows
    };
    if w == 0 || h == 0 || w > MAX_RAW_SIDE || h > MAX_RAW_SIDE {
        return Err(ShapeError::Size);
    }
    let row_bytes = match raw.kind {
        ShapeKind::Monochrome => w.div_ceil(8),
        ShapeKind::Color | ShapeKind::MaskedColor => w * 4,
    };
    if raw.pitch < row_bytes {
        return Err(ShapeError::Pitch);
    }
    let need = u64::from(raw.pitch) * u64::from(rows - 1) + u64::from(row_bytes);
    if (raw.data.len() as u64) < need {
        return Err(ShapeError::Short);
    }

    let (wu, hu, pitch) = (w as usize, h as usize, raw.pitch as usize);
    let mut px = vec![Px::Clear; wu * hu];
    for y in 0..hu {
        for x in 0..wu {
            px[y * wu + x] = match raw.kind {
                ShapeKind::Monochrome => {
                    let bit = |row: usize| raw.data[row * pitch + x / 8] & (0x80 >> (x % 8)) != 0;
                    match (bit(y), bit(y + hu)) {
                        (false, false) => Px::Rgba([0, 0, 0, 255]),
                        (false, true) => Px::Rgba([255, 255, 255, 255]),
                        (true, false) => Px::Clear,
                        (true, true) => Px::Invert,
                    }
                }
                ShapeKind::Color => {
                    let p = &raw.data[y * pitch + x * 4..][..4];
                    Px::Rgba([p[2], p[1], p[0], p[3]])
                }
                ShapeKind::MaskedColor => {
                    let p = &raw.data[y * pitch + x * 4..][..4];
                    match (p[3], [p[0], p[1], p[2]]) {
                        (0, _) => Px::Rgba([p[2], p[1], p[0], 255]),
                        (_, [0, 0, 0]) => Px::Clear,
                        _ => Px::Invert,
                    }
                }
            };
        }
    }

    // Inverting pixels: black, with a white edge on the clear pixels around them.
    let mut rgba = vec![0u8; wu * hu * 4];
    for y in 0..hu {
        for x in 0..wu {
            let out = match px[y * wu + x] {
                Px::Rgba(c) => c,
                Px::Invert => [0, 0, 0, 255],
                Px::Clear => {
                    let near_invert = (y.saturating_sub(1)..=(y + 1).min(hu - 1)).any(|ny| {
                        (x.saturating_sub(1)..=(x + 1).min(wu - 1))
                            .any(|nx| px[ny * wu + nx] == Px::Invert)
                    });
                    if near_invert {
                        [255, 255, 255, 255]
                    } else {
                        [0, 0, 0, 0]
                    }
                }
            };
            rgba[(y * wu + x) * 4..][..4].copy_from_slice(&out);
        }
    }

    let hot = (raw.hot.0.min(w - 1), raw.hot.1.min(h - 1));
    let (rgba, (ow, oh), hot) = if w > MAX_SIDE || h > MAX_SIDE {
        shrink(&rgba, (w, h), hot)
    } else {
        (rgba, (w, h), hot)
    };
    Ok(Image {
        width: ow as u8,
        height: oh as u8,
        hot_x: hot.0 as u8,
        hot_y: hot.1 as u8,
        rgba,
    })
}

/// Scales an RGBA image down to fit 64 × 64, keeping its proportions, by averaging the
/// area in premultiplied form so clear pixels do not darken the edges.
fn shrink(rgba: &[u8], (w, h): (u32, u32), hot: (u32, u32)) -> (Vec<u8>, (u32, u32), (u32, u32)) {
    let side = w.max(h);
    let ow = (w * MAX_SIDE / side).max(1);
    let oh = (h * MAX_SIDE / side).max(1);
    let (cols, rows) = (taps(w as usize, ow as usize), taps(h as usize, oh as usize));
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    for (oy, ty) in rows.iter().enumerate() {
        for (ox, tx) in cols.iter().enumerate() {
            // Sums of weight * value, weights from both axes (2^28 in all).
            let mut sum = [0u64; 4];
            for (ky, wy) in ty.weights.iter().enumerate() {
                for (kx, wx) in tx.weights.iter().enumerate() {
                    let i = ((ty.first + ky) * w as usize + tx.first + kx) * 4;
                    let weight = u64::from(*wy) * u64::from(*wx);
                    let a = u64::from(rgba[i + 3]);
                    for c in 0..3 {
                        sum[c] += weight * u64::from(rgba[i + c]) * a;
                    }
                    sum[3] += weight * a;
                }
            }
            let o = (oy * ow as usize + ox) * 4;
            let alpha = (sum[3] + (1 << 27)) >> 28;
            out[o + 3] = alpha as u8;
            for c in 0..3 {
                // A wholly clear pixel keeps colour 0.
                if let Some(v) = (sum[c] + sum[3] / 2).checked_div(sum[3]) {
                    out[o + c] = v.min(255) as u8;
                }
            }
        }
    }
    let hot = ((hot.0 * ow / w).min(ow - 1), (hot.1 * oh / h).min(oh - 1));
    (out, (ow, oh), hot)
}

/// How many shapes keep their ids; past this the table starts again.
const TABLE: usize = 64;

/// The pointer for one session helper: shape ids, what each connection has been sent,
/// and the shape and visibility now.
#[derive(Debug, Default)]
pub struct Cursors {
    ids: HashMap<Image, u16>,
    last_id: u16,
    current: Option<(u16, Image)>,
    visible: bool,
    /// Ids whose shape this connection has; `None` while no connection is attached.
    sent: Option<HashSet<u16>>,
}

impl Cursors {
    /// No shape yet, hidden, no connection.
    pub fn new() -> Cursors {
        Cursors::default()
    }

    /// The id and image in use, if any.
    pub fn current(&self) -> Option<(u16, &Image)> {
        self.current.as_ref().map(|(id, image)| (*id, image))
    }

    /// Whether the pointer is visible.
    pub fn visible(&self) -> bool {
        self.visible
    }

    /// A connection is attached: what it needs to draw the pointer now.
    pub fn attach(&mut self) -> Vec<CtlS2c> {
        self.sent = Some(HashSet::new());
        self.announce()
    }

    /// The connection is gone.
    pub fn detach(&mut self) {
        self.sent = None;
    }

    /// Takes in what changed; returns the messages for the attached connection. A shape
    /// that cannot be converted is ignored and the old one stays.
    pub fn update(&mut self, update: PointerUpdate) -> Vec<CtlS2c> {
        let mut changed = false;
        if let Some(shape) = update.shape.as_ref().and_then(|s| convert(s).ok()) {
            let id = self.id_for(shape.clone());
            if self.current.as_ref().is_none_or(|(c, _)| *c != id) {
                self.current = Some((id, shape));
                changed = true;
            }
        }
        if let Some(visible) = update.visible
            && visible != self.visible
        {
            self.visible = visible;
            changed = true;
        }
        if changed { self.announce() } else { Vec::new() }
    }

    fn id_for(&mut self, image: Image) -> u16 {
        if let Some(id) = self.ids.get(&image) {
            return *id;
        }
        if self.ids.len() >= TABLE {
            // Start again. Ids keep counting, so a connection never sees one id for two
            // shapes; an id that does come round again is sent again before use.
            self.ids.clear();
            if let Some(sent) = self.sent.as_mut() {
                sent.clear();
            }
        }
        self.last_id = if self.last_id == u16::MAX {
            1
        } else {
            self.last_id + 1
        };
        if let Some(sent) = self.sent.as_mut() {
            sent.remove(&self.last_id);
        }
        self.ids.insert(image, self.last_id);
        self.last_id
    }

    fn announce(&mut self) -> Vec<CtlS2c> {
        let (Some(sent), Some((id, image))) = (self.sent.as_mut(), self.current.as_ref()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if sent.insert(*id) {
            out.push(CtlS2c::CursorShape(CursorShape {
                shape: *id,
                hot_x: image.hot_x,
                hot_y: image.hot_y,
                width: image.width,
                height: image.height,
                rgba: image.rgba.clone(),
            }));
        }
        out.push(CtlS2c::CursorUse {
            shape: *id,
            visible: self.visible,
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(w: u32, h: u32, bgra: [u8; 4]) -> RawShape {
        RawShape {
            kind: ShapeKind::Color,
            width: w,
            height: h,
            pitch: w * 4,
            hot: (0, 0),
            data: bgra.repeat((w * h) as usize),
        }
    }

    fn pixel(image: &Image, x: usize, y: usize) -> [u8; 4] {
        let i = (y * usize::from(image.width) + x) * 4;
        image.rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn color_shapes_become_rgba() {
        let mut raw = color(2, 1, [10, 20, 30, 128]);
        raw.hot = (1, 0);
        let image = convert(&raw).unwrap();
        assert_eq!(
            (image.width, image.height, image.hot_x, image.hot_y),
            (2, 1, 1, 0)
        );
        assert_eq!(pixel(&image, 0, 0), [30, 20, 10, 128]);
    }

    #[test]
    fn monochrome_masks_map_to_black_white_clear_and_invert() {
        // 4 × 1 pointer: AND row then XOR row, one byte each, padded to a pitch of 2.
        // Pixels: AND 0 XOR 0, AND 0 XOR 1, AND 1 XOR 0, AND 1 XOR 1.
        let raw = RawShape {
            kind: ShapeKind::Monochrome,
            width: 4,
            height: 2,
            pitch: 2,
            hot: (0, 0),
            data: vec![0b0011_0000, 0, 0b0101_0000, 0],
        };
        let image = convert(&raw).unwrap();
        assert_eq!((image.width, image.height), (4, 1));
        assert_eq!(pixel(&image, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&image, 1, 0), [255, 255, 255, 255]);
        // Clear, but next to the inverting pixel: the white edge.
        assert_eq!(pixel(&image, 2, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&image, 3, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn an_inverting_pointer_gets_a_white_edge_and_stays_clear_elsewhere() {
        // 5 × 5, only the centre pixel inverts.
        let mut and = [0xF8u8; 5];
        let mut xor = [0u8; 5];
        and[2] = 0xF8;
        xor[2] = 0x20;
        let raw = RawShape {
            kind: ShapeKind::Monochrome,
            width: 5,
            height: 10,
            pitch: 1,
            hot: (2, 2),
            data: [and, xor].concat(),
        };
        let image = convert(&raw).unwrap();
        assert_eq!(pixel(&image, 2, 2), [0, 0, 0, 255]);
        for (x, y) in [(1, 1), (3, 3), (2, 1), (1, 2)] {
            assert_eq!(pixel(&image, x, y), [255, 255, 255, 255]);
        }
        for (x, y) in [(0, 0), (4, 4), (0, 2)] {
            assert_eq!(pixel(&image, x, y)[3], 0);
        }
    }

    #[test]
    fn masked_color_shows_xors_and_clears() {
        let raw = RawShape {
            kind: ShapeKind::MaskedColor,
            width: 3,
            height: 1,
            pitch: 12,
            hot: (0, 0),
            data: vec![1, 2, 3, 0, 0, 0, 0, 0xFF, 9, 9, 9, 0xFF],
        };
        let image = convert(&raw).unwrap();
        assert_eq!(pixel(&image, 0, 0), [3, 2, 1, 255]);
        // Clear but beside the XOR pixel at 2: white edge.
        assert_eq!(pixel(&image, 1, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&image, 2, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn large_shapes_shrink_to_64_keeping_proportions() {
        let mut raw = color(128, 64, [0, 0, 255, 255]);
        raw.hot = (127, 63);
        let image = convert(&raw).unwrap();
        assert_eq!((image.width, image.height), (64, 32));
        assert_eq!((image.hot_x, image.hot_y), (63, 31));
        assert!(image.rgba.chunks(4).all(|p| p == [255, 0, 0, 255]));
        // Half clear, half opaque red: the edges stay red, not darkened.
        let mut half = color(128, 128, [0, 0, 0, 0]);
        for y in 0..128 {
            for x in 0..65 {
                let i = (y * 128 + x) * 4;
                half.data[i..i + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        let image = convert(&half).unwrap();
        let edge = pixel(&image, 32, 10);
        assert_eq!(&edge[..3], &[255, 0, 0]);
        assert!(edge[3] > 100 && edge[3] < 160, "{edge:?}");
    }

    #[test]
    fn bad_shapes_are_refused() {
        assert_eq!(convert(&color(0, 1, [0; 4])), Err(ShapeError::Size));
        assert_eq!(convert(&color(2000, 1, [0; 4])), Err(ShapeError::Size));
        let mut short = color(4, 4, [0; 4]);
        short.data.pop();
        assert_eq!(convert(&short), Err(ShapeError::Short));
        let mut pitch = color(4, 4, [0; 4]);
        pitch.pitch = 15;
        assert_eq!(convert(&pitch), Err(ShapeError::Pitch));
        let odd = RawShape {
            kind: ShapeKind::Monochrome,
            width: 8,
            height: 3,
            pitch: 1,
            hot: (0, 0),
            data: vec![0; 3],
        };
        assert_eq!(convert(&odd), Err(ShapeError::Size));
    }

    #[test]
    fn a_hot_spot_outside_is_brought_inside() {
        let mut raw = color(4, 4, [0; 4]);
        raw.hot = (9, 9);
        let image = convert(&raw).unwrap();
        assert_eq!((image.hot_x, image.hot_y), (3, 3));
    }

    fn update(shape: Option<RawShape>, visible: Option<bool>) -> PointerUpdate {
        PointerUpdate { visible, shape }
    }

    #[test]
    fn each_shape_is_sent_once_per_connection_then_used_by_id() {
        let mut c = Cursors::new();
        let arrow = color(2, 2, [0, 0, 0, 255]);
        let hand = color(2, 2, [255, 255, 255, 255]);
        // Before a connection, nothing is sent but the state is kept.
        assert!(c.update(update(Some(arrow.clone()), Some(true))).is_empty());
        let first = c.attach();
        assert!(matches!(
            first[0],
            CtlS2c::CursorShape(CursorShape { shape: 1, .. })
        ));
        assert_eq!(
            first[1],
            CtlS2c::CursorUse {
                shape: 1,
                visible: true
            }
        );

        let to_hand = c.update(update(Some(hand.clone()), None));
        assert_eq!(to_hand.len(), 2);
        assert!(matches!(
            to_hand[0],
            CtlS2c::CursorShape(CursorShape { shape: 2, .. })
        ));
        // Back to the arrow: only CURSOR_USE, the client has it cached.
        assert_eq!(
            c.update(update(Some(arrow.clone()), None)),
            vec![CtlS2c::CursorUse {
                shape: 1,
                visible: true
            }]
        );
        // The same shape again changes nothing.
        assert!(c.update(update(Some(arrow), Some(true))).is_empty());
        assert_eq!(
            c.update(update(None, Some(false))),
            vec![CtlS2c::CursorUse {
                shape: 1,
                visible: false
            }]
        );
        // A new connection gets the current shape again.
        c.detach();
        let again = c.attach();
        assert!(matches!(
            again[0],
            CtlS2c::CursorShape(CursorShape { shape: 1, .. })
        ));
        assert_eq!(
            again[1],
            CtlS2c::CursorUse {
                shape: 1,
                visible: false
            }
        );
        // A shape that cannot be read leaves the old one in place.
        let mut bad = hand;
        bad.width = 0;
        assert!(c.update(update(Some(bad), None)).is_empty());
        assert_eq!(c.current().map(|(id, _)| id), Some(1));
    }

    #[test]
    fn the_table_starts_again_without_reusing_a_live_id() {
        let mut c = Cursors::new();
        c.attach();
        let mut ids = HashSet::new();
        for n in 0..(TABLE as u8 + 5) {
            let out = c.update(update(Some(color(1, 1, [n, 0, 0, 255])), Some(true)));
            let CtlS2c::CursorShape(s) = &out[0] else {
                panic!("shape first: {out:?}")
            };
            assert!(ids.insert(s.shape), "id {} used twice", s.shape);
        }
        // An early shape comes back with a new id, and is sent again.
        let out = c.update(update(Some(color(1, 1, [0, 0, 0, 255])), None));
        assert!(matches!(out[0], CtlS2c::CursorShape(_)));
    }
}
