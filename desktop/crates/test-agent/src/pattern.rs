//! The test picture: twelve blocks that change colour when clicked, the last keys and
//! characters received, and a bar that moves every frame while the picture is set to move.
//! A still picture changes only on input.
//!
//! The state is small on purpose: a frame carries it, so the simulator's client can tell
//! from a frame alone whether a click has reached the screen.

use std::collections::VecDeque;

/// Blocks across and down.
pub const GRID: (u32, u32) = (4, 3);

/// How many blocks.
pub const BLOCKS: usize = (GRID.0 * GRID.1) as usize;

/// The colours a block steps through, RGB.
pub const PALETTE: [[u8; 3]; 8] = [
    [0x30, 0x30, 0x38],
    [0xe0, 0x40, 0x40],
    [0x40, 0xc0, 0x50],
    [0x40, 0x70, 0xe0],
    [0xe0, 0xc0, 0x30],
    [0xc0, 0x50, 0xd0],
    [0x40, 0xc8, 0xd0],
    [0xf0, 0xf0, 0xf0],
];

/// What the picture shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct State {
    /// Each block's colour, an index into [`PALETTE`].
    pub blocks: [u8; BLOCKS],
    /// Frames drawn so far: the moving bar's position.
    pub frame: u64,
}

/// The test picture at desktop size.
#[derive(Debug, Clone)]
pub struct Pattern {
    size: (u16, u16),
    state: State,
    keys: VecDeque<u8>,
    text: VecDeque<char>,
    changed: bool,
}

impl Pattern {
    /// A picture of `size` desktop pixels.
    pub fn new(size: (u16, u16)) -> Pattern {
        Pattern {
            size,
            state: State::default(),
            keys: VecDeque::new(),
            text: VecDeque::new(),
            changed: true,
        }
    }

    /// The desktop size.
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// The state now.
    pub fn state(&self) -> State {
        self.state
    }

    /// The block under a desktop pixel, if any: blocks fill the top three quarters.
    pub fn block_at(&self, x: u32, y: u32) -> Option<usize> {
        let (w, h) = (u32::from(self.size.0), u32::from(self.size.1));
        let grid_h = h * 3 / 4;
        if x >= w || y >= grid_h {
            return None;
        }
        let col = x * GRID.0 / w;
        let row = y * GRID.1 / grid_h;
        Some((row * GRID.0 + col) as usize)
    }

    /// The middle of a block, in desktop pixels.
    pub fn block_centre(&self, block: usize) -> (u32, u32) {
        let (w, h) = (u32::from(self.size.0), u32::from(self.size.1));
        let grid_h = h * 3 / 4;
        let (col, row) = (block as u32 % GRID.0, block as u32 / GRID.0);
        (
            (2 * col + 1) * w / (2 * GRID.0),
            (2 * row + 1) * grid_h / (2 * GRID.1),
        )
    }

    /// A press at a desktop pixel: the block under it takes the next colour.
    pub fn click(&mut self, x: u32, y: u32) -> Option<usize> {
        let block = self.block_at(x, y)?;
        self.state.blocks[block] = (self.state.blocks[block] + 1) % PALETTE.len() as u8;
        self.changed = true;
        Some(block)
    }

    /// A key went down: its scancode is shown, the last 16 of them.
    pub fn key(&mut self, scancode: u8) {
        if self.keys.len() == 16 {
            self.keys.pop_front();
        }
        self.keys.push_back(scancode);
        self.changed = true;
    }

    /// Characters typed: the last 32 printable ASCII ones are shown.
    pub fn text(&mut self, text: &str) {
        for c in text.chars().filter(|c| c.is_ascii_graphic() || *c == ' ') {
            if self.text.len() == 32 {
                self.text.pop_front();
            }
            self.text.push_back(c);
            self.changed = true;
        }
    }

    /// The scancodes shown, oldest first.
    pub fn keys(&self) -> Vec<u8> {
        self.keys.iter().copied().collect()
    }

    /// The characters shown, oldest first.
    pub fn typed(&self) -> String {
        self.text.iter().collect()
    }

    /// The next frame: the bar moves.
    pub fn advance(&mut self) {
        self.state.frame += 1;
        self.changed = true;
    }

    /// Whether the picture changed since the last [`Pattern::take_changed`].
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Whether the picture changed since the last call, and starts counting again.
    pub fn take_changed(&mut self) -> bool {
        std::mem::replace(&mut self.changed, false)
    }

    /// The picture as RGB, scaled to `w` × `h`.
    pub fn render(&self, w: u16, h: u16) -> Vec<u8> {
        let (w, h) = (usize::from(w), usize::from(h));
        let mut rgb = vec![0u8; w * h * 3];
        let (dw, dh) = (u32::from(self.size.0), u32::from(self.size.1));
        let bar_x = (self.state.frame as usize * 8) % w.max(1);
        for y in 0..h {
            let desk_y = (y as u32 * dh) / h as u32;
            for x in 0..w {
                let desk_x = (x as u32 * dw) / w as u32;
                let colour = match self.block_at(desk_x, desk_y) {
                    // A thin dark border keeps the blocks apart.
                    Some(_) if (x * GRID.0 as usize) % w < GRID.0 as usize * 2 => [0, 0, 0],
                    Some(b) => PALETTE[usize::from(self.state.blocks[b])],
                    None if x.abs_diff(bar_x) < 6 && y > h * 15 / 16 => [0xff, 0x80, 0x00],
                    None => [0x10, 0x10, 0x14],
                };
                rgb[(y * w + x) * 3..][..3].copy_from_slice(&colour);
            }
        }
        // The keys in hex and the text, in a 3 × 5 font, in the bottom quarter.
        let scale = (h / 80).max(1);
        let mut line = String::new();
        for k in &self.keys {
            line.push_str(&format!("{k:02X} "));
        }
        draw_text(&mut rgb, w, h, &line, 4, h * 3 / 4 + 4, scale);
        draw_text(
            &mut rgb,
            w,
            h,
            &self.typed(),
            4,
            h * 3 / 4 + 4 + 7 * scale,
            scale,
        );
        rgb
    }
}

/// A 3 × 5 font: digits, A to Z and a few marks; anything else is a box.
fn glyph(c: char) -> [u8; 5] {
    match c.to_ascii_uppercase() {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        'A' => [7, 5, 7, 5, 5],
        'B' => [6, 5, 6, 5, 6],
        'C' => [7, 4, 4, 4, 7],
        'D' => [6, 5, 5, 5, 6],
        'E' => [7, 4, 6, 4, 7],
        'F' => [7, 4, 6, 4, 4],
        'G' => [7, 4, 5, 5, 7],
        'H' => [5, 5, 7, 5, 5],
        'I' => [7, 2, 2, 2, 7],
        'J' => [1, 1, 1, 5, 7],
        'K' => [5, 5, 6, 5, 5],
        'L' => [4, 4, 4, 4, 7],
        'M' => [5, 7, 7, 5, 5],
        'N' => [6, 5, 5, 5, 5],
        'O' => [7, 5, 5, 5, 7],
        'P' => [7, 5, 7, 4, 4],
        'Q' => [7, 5, 5, 7, 1],
        'R' => [7, 5, 6, 5, 5],
        'S' => [7, 4, 7, 1, 7],
        'T' => [7, 2, 2, 2, 2],
        'U' => [5, 5, 5, 5, 7],
        'V' => [5, 5, 5, 5, 2],
        'W' => [5, 5, 7, 7, 5],
        'X' => [5, 5, 2, 5, 5],
        'Y' => [5, 5, 2, 2, 2],
        'Z' => [7, 1, 2, 4, 7],
        ' ' => [0; 5],
        '.' => [0, 0, 0, 0, 2],
        '-' => [0, 0, 7, 0, 0],
        _ => [7, 5, 5, 5, 7],
    }
}

fn draw_text(rgb: &mut [u8], w: usize, h: usize, text: &str, x0: usize, y0: usize, scale: usize) {
    for (i, c) in text.chars().enumerate() {
        let gx = x0 + i * 4 * scale;
        for (row, bits) in glyph(c).iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let (x, y) = (gx + col * scale + dx, y0 + row * scale + dy);
                        if x < w && y < h {
                            rgb[(y * w + x) * 3..][..3].copy_from_slice(&[0xf0, 0xf0, 0xf0]);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_steps_the_block_under_it() {
        let mut p = Pattern::new((1280, 720));
        for b in 0..BLOCKS {
            let (x, y) = p.block_centre(b);
            assert_eq!(p.block_at(x, y), Some(b));
        }
        let (x, y) = p.block_centre(5);
        assert_eq!(p.click(x, y), Some(5));
        assert_eq!(p.state().blocks[5], 1);
        assert_eq!(p.click(10, 700), None, "below the blocks");
        for _ in 0..7 {
            p.click(x, y);
        }
        assert_eq!(p.state().blocks[5], 0, "the colours go round");
    }

    #[test]
    fn keys_and_text_are_kept_short() {
        let mut p = Pattern::new((640, 360));
        for k in 0..20 {
            p.key(k);
        }
        assert_eq!(p.keys(), (4..20).collect::<Vec<u8>>());
        p.text("héllo\tworld");
        assert_eq!(p.typed(), "hlloworld");
    }

    #[test]
    fn the_picture_shows_the_block_colours() {
        let mut p = Pattern::new((400, 300));
        let (x, y) = p.block_centre(0);
        p.click(x, y);
        let rgb = p.render(200, 150);
        let (sx, sy) = ((x / 2) as usize, (y / 2) as usize);
        assert_eq!(&rgb[(sy * 200 + sx) * 3..][..3], &PALETTE[1]);
        let (x, y) = p.block_centre(1);
        let (sx, sy) = ((x / 2) as usize, (y / 2) as usize);
        assert_eq!(&rgb[(sy * 200 + sx) * 3..][..3], &PALETTE[0]);
    }
}
