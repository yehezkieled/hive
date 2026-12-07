//! The view (protocol.md sections 2, 8.6 and 10.6) and the `gen` counter.
//!
//! The view is the rectangle of the desktop that is sent: the whole screen, or the focus
//! region. The lock screen, the sign-in screen and admin prompts are always shown whole.

use hive_desktop_wire::msg::{Desktop, Rect, ViewMode};

/// The `gen` counter: starts at 1, goes up by 1 whenever the desktop, the view or the
/// desktop size changes, and after 65535 comes 1 (protocol.md section 8.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gen(u16);

impl Gen {
    /// The counter at `first`, the value `START` gives; 0 is not a `gen` and reads as 1.
    pub fn new(first: u16) -> Gen {
        Gen(first.max(1))
    }

    /// The value now.
    pub fn get(self) -> u16 {
        self.0
    }

    /// The next value.
    pub fn bump(&mut self) -> u16 {
        self.0 = if self.0 == u16::MAX { 1 } else { self.0 + 1 };
        self.0
    }
}

/// The whole desktop as a rectangle.
pub fn whole(desktop_size: (u16, u16)) -> Rect {
    Rect {
        left: 0,
        top: 0,
        width: desktop_size.0,
        height: desktop_size.1,
    }
}

/// Whether `rect` is a non-empty rectangle inside the desktop.
pub fn fits(rect: Rect, desktop_size: (u16, u16)) -> bool {
    rect.width > 0
        && rect.height > 0
        && u32::from(rect.left) + u32::from(rect.width) <= u32::from(desktop_size.0)
        && u32::from(rect.top) + u32::from(rect.height) <= u32::from(desktop_size.1)
}

/// The view that is sent, and its mode, for what is wanted and what the screen shows.
///
/// - The lock or sign-in screen and secure screens are always whole.
/// - The focus region is used only when it is set and lies inside the desktop; otherwise
///   the whole screen is sent and `SCREEN` says so.
pub fn choose(
    desktop_size: (u16, u16),
    desktop: Desktop,
    wanted: ViewMode,
    focus: Option<Rect>,
) -> (ViewMode, Rect) {
    match (desktop, wanted, focus) {
        (Desktop::User, ViewMode::Focus, Some(f)) if fits(f, desktop_size) => (ViewMode::Focus, f),
        _ => (ViewMode::Whole, whole(desktop_size)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOCUS: Rect = Rect {
        left: 760,
        top: 0,
        width: 1920,
        height: 1440,
    };

    #[test]
    fn gen_starts_at_one_and_wraps_to_one() {
        assert_eq!(Gen::new(0).get(), 1);
        let mut g = Gen::new(65534);
        assert_eq!(g.bump(), 65535);
        assert_eq!(g.bump(), 1);
        assert_eq!(g.bump(), 2);
    }

    #[test]
    fn the_focus_region_is_used_only_on_the_users_desktop() {
        let size = (3440, 1440);
        assert_eq!(
            choose(size, Desktop::User, ViewMode::Focus, Some(FOCUS)),
            (ViewMode::Focus, FOCUS)
        );
        for d in [Desktop::Lock, Desktop::Secure] {
            assert_eq!(
                choose(size, d, ViewMode::Focus, Some(FOCUS)),
                (ViewMode::Whole, whole(size))
            );
        }
        assert_eq!(
            choose(size, Desktop::User, ViewMode::Whole, Some(FOCUS)),
            (ViewMode::Whole, whole(size))
        );
        assert_eq!(
            choose(size, Desktop::User, ViewMode::Focus, None),
            (ViewMode::Whole, whole(size))
        );
    }

    #[test]
    fn a_focus_region_outside_the_desktop_is_not_used() {
        assert!(fits(FOCUS, (3440, 1440)));
        assert!(!fits(FOCUS, (2560, 1440)));
        assert!(!fits(FOCUS, (3440, 1439)));
        let empty = Rect { width: 0, ..FOCUS };
        assert!(!fits(empty, (3440, 1440)));
        assert_eq!(
            choose((1920, 1080), Desktop::User, ViewMode::Focus, Some(FOCUS)),
            (ViewMode::Whole, whole((1920, 1080)))
        );
    }
}
