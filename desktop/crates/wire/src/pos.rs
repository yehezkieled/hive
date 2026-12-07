//! Positions (protocol.md section 8.6). `x` and `y` run from 0 to 65535 across the view;
//! the encoded size never enters, so a change of rung never moves a click.

use crate::msg::Rect;

/// The desktop pixel a position names:
/// `left + (x * (width - 1) + 32767) / 65535`, and the same for `y`.
///
/// A view of zero width or height has no pixels; it maps to its own corner.
pub fn to_pixel(x: u16, y: u16, view: Rect) -> (u32, u32) {
    (
        axis(x, view.left, view.width),
        axis(y, view.top, view.height),
    )
}

fn axis(position: u16, origin: u16, extent: u16) -> u32 {
    let span = u64::from(extent.saturating_sub(1));
    let offset = (u64::from(position) * span + 32_767) / 65_535;
    // offset <= span < 65536, so the sum fits in u32.
    u32::from(origin) + offset as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_land_on_the_views_own_corners() {
        let view = Rect {
            left: 760,
            top: 0,
            width: 1920,
            height: 1440,
        };
        assert_eq!(to_pixel(0, 0, view), (760, 0));
        assert_eq!(to_pixel(65535, 65535, view), (760 + 1919, 1439));
    }

    #[test]
    fn an_empty_view_maps_to_its_corner() {
        let view = Rect {
            left: 5,
            top: 6,
            width: 0,
            height: 0,
        };
        assert_eq!(to_pixel(65535, 65535, view), (5, 6));
    }
}
