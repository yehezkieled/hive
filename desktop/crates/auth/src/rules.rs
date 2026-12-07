//! The replay and rate-limit rules that guard sign-off and touches (protocol.md
//! sections 6.4, 6.7 and 11). All are the supervisor's, compiled in; nothing the desk or
//! the client sends can change them (threat-model.md S20).
//!
//! Time is passed in, never read here, so every rule is tested in virtual time.

use std::collections::VecDeque;
use std::time::Instant;

/// The numbers of section 11 that these rules keep.
pub mod limits {
    use std::time::Duration;

    /// The arm window: from arming to a successful sign-off.
    pub const ARM_WINDOW: Duration = Duration::from_secs(120);
    /// `HELLO`s answered per arm window, and per [`HELLO_LIVE_WINDOW`] while live.
    pub const HELLOS: usize = 3;
    /// The window `HELLOS` is counted over while live.
    pub const HELLO_LIVE_WINDOW: Duration = Duration::from_secs(60);
    /// A pending challenge, a touch nonce: good for this long, and for one answer.
    pub const CHALLENGE: Duration = Duration::from_secs(60);
    /// Failed touches in one session; the last ends it with reason 9.
    pub const FAILED_TOUCHES: u8 = 3;
    /// The enrolment window, opened at the PC.
    pub const ENROL_WINDOW: Duration = Duration::from_secs(10 * 60);
    /// How long the console waits for the captain to type its code.
    pub const CONSOLE_ANSWER: Duration = Duration::from_secs(2 * 60);
}

/// Which window the `HELLO` limit counts in (section 6.4 step 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelloWindow {
    /// `armed`: at most 3 `HELLO`s answered since the arm at this instant.
    Armed {
        /// When the supervisor armed.
        since: Instant,
    },
    /// `live`: at most 3 `HELLO`s answered in any 60 s.
    Live,
}

/// The `HELLO` limit: "at most 3 `HELLO`s are answered per arm window, and per 60 s while
/// live". A `HELLO` that is refused for this is answered `REFUSE 2` and is not counted.
///
/// That "a connection is answered one `HELLO`" is the caller's to keep, per connection.
#[derive(Debug, Clone, Default)]
pub struct HelloLimit {
    answered: VecDeque<Instant>,
}

impl HelloLimit {
    /// An empty limit.
    pub fn new() -> HelloLimit {
        HelloLimit::default()
    }

    /// Whether a `HELLO` may be answered now. It is not counted: [`HelloLimit::count`]
    /// does that, once the `HELLO` is answered with a `CHALLENGE`.
    pub fn allows(&mut self, now: Instant, window: HelloWindow) -> bool {
        // Nothing older than the longest window can count again.
        let keep = limits::ARM_WINDOW.max(limits::HELLO_LIVE_WINDOW);
        while self
            .answered
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= keep)
        {
            self.answered.pop_front();
        }
        let counted = match window {
            HelloWindow::Armed { since } => self.answered.iter().filter(|t| **t >= since).count(),
            HelloWindow::Live => self
                .answered
                .iter()
                .filter(|t| now.saturating_duration_since(**t) < limits::HELLO_LIVE_WINDOW)
                .count(),
        };
        counted < limits::HELLOS
    }

    /// Counts a `HELLO` answered now with a `CHALLENGE`.
    pub fn count(&mut self, now: Instant) {
        self.answered.push_back(now);
    }
}

/// A value good for one answer before a deadline: the pending challenge of section 6.4
/// (one per connection), a touch nonce (6.7) or a new passkey's prove nonce (6.8).
///
/// [`Pending::take`] uses it up whatever the outcome: "a challenge is answered once".
#[derive(Debug, Clone)]
pub struct Pending<T> {
    slot: Option<(T, Instant)>,
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Pending { slot: None }
    }
}

impl<T> Pending<T> {
    /// Nothing pending.
    pub fn new() -> Pending<T> {
        Pending::default()
    }

    /// Holds `value` for [`limits::CHALLENGE`] from `now`, replacing anything held.
    pub fn set(&mut self, now: Instant, value: T) {
        self.slot = Some((value, now + limits::CHALLENGE));
    }

    /// The value, if it is still good; it is gone afterwards either way.
    pub fn take(&mut self, now: Instant) -> Option<T> {
        self.slot
            .take()
            .and_then(|(value, expires)| (now < expires).then_some(value))
    }

    /// Whether a value is held and still good.
    pub fn is_pending(&self, now: Instant) -> bool {
        self.slot
            .as_ref()
            .is_some_and(|(_, expires)| now < *expires)
    }

    /// Drops a value whose time has passed.
    pub fn expire(&mut self, now: Instant) {
        if !self.is_pending(now) {
            self.slot = None;
        }
    }
}

/// Failed touches in one session (section 6.7): "three failed touches in a session end
/// it with reason 9". A failed touch otherwise changes nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TouchFailures(u8);

impl TouchFailures {
    /// None yet.
    pub fn new() -> TouchFailures {
        TouchFailures(0)
    }

    /// Counts a failed touch; true when the session must now end with reason 9.
    pub fn fail(&mut self) -> bool {
        self.0 = self.0.saturating_add(1);
        self.0 >= limits::FAILED_TOUCHES
    }

    /// How many have failed.
    pub fn count(self) -> u8 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const S: Duration = Duration::from_secs(1);

    /// A `HELLO` at `now`: answered and counted if the limit allows it.
    fn hello(limit: &mut HelloLimit, now: Instant, window: HelloWindow) -> bool {
        let allowed = limit.allows(now, window);
        if allowed {
            limit.count(now);
        }
        allowed
    }

    #[test]
    fn only_a_counted_hello_uses_the_limit() {
        let t0 = Instant::now();
        let mut limit = HelloLimit::new();
        // Asking does not count, however often: a HELLO refused later for another reason
        // leaves the limit as it was.
        for _ in 0..10 {
            assert!(limit.allows(t0, HelloWindow::Live));
        }
        for _ in 0..3 {
            limit.count(t0);
        }
        assert!(!limit.allows(t0, HelloWindow::Live));
        assert!(!limit.allows(t0, HelloWindow::Armed { since: t0 }));
    }

    #[test]
    fn three_hellos_per_arm_window() {
        let t0 = Instant::now();
        let mut limit = HelloLimit::new();
        let armed = HelloWindow::Armed { since: t0 };
        assert!(hello(&mut limit, t0, armed));
        assert!(hello(&mut limit, t0 + 50 * S, armed));
        assert!(hello(&mut limit, t0 + 100 * S, armed));
        // Not reset by time inside the arm window: the window is the arm.
        assert!(!hello(&mut limit, t0 + 119 * S, armed));
        // A new arm is a new window.
        let rearmed = HelloWindow::Armed {
            since: t0 + 200 * S,
        };
        assert!(hello(&mut limit, t0 + 200 * S, rearmed));
    }

    #[test]
    fn three_hellos_per_60_s_while_live() {
        let t0 = Instant::now();
        let mut limit = HelloLimit::new();
        for i in 0..3 {
            assert!(hello(&mut limit, t0 + i * S, HelloWindow::Live));
        }
        assert!(!hello(&mut limit, t0 + 59 * S, HelloWindow::Live));
        // A refusal is not counted: once the first ages out, one more is answered.
        assert!(hello(&mut limit, t0 + 60 * S, HelloWindow::Live));
        assert!(!hello(&mut limit, t0 + 60 * S, HelloWindow::Live));
    }

    #[test]
    fn hellos_before_the_session_count_while_live() {
        // Sign-off at 10 s took the armed window's HELLOs into the live window.
        let t0 = Instant::now();
        let mut limit = HelloLimit::new();
        let armed = HelloWindow::Armed { since: t0 };
        assert!(hello(&mut limit, t0, armed));
        assert!(hello(&mut limit, t0 + 5 * S, armed));
        assert!(hello(&mut limit, t0 + 10 * S, HelloWindow::Live));
        assert!(!hello(&mut limit, t0 + 20 * S, HelloWindow::Live));
    }

    #[test]
    fn a_pending_value_is_answered_once_and_expires() {
        let t0 = Instant::now();
        let mut p = Pending::new();
        p.set(t0, 7u8);
        assert!(p.is_pending(t0 + 59 * S));
        assert_eq!(p.take(t0 + 59 * S), Some(7));
        assert_eq!(p.take(t0 + 59 * S), None, "used up");

        p.set(t0, 8u8);
        assert!(!p.is_pending(t0 + 60 * S));
        assert_eq!(p.take(t0 + 60 * S), None, "expired at 60 s");
        assert!(!p.is_pending(t0), "and gone");

        p.set(t0, 9u8);
        p.expire(t0 + 61 * S);
        assert_eq!(p.take(t0), None);
    }

    #[test]
    fn third_failed_touch_ends_the_session() {
        let mut f = TouchFailures::new();
        assert!(!f.fail());
        assert!(!f.fail());
        assert!(f.fail());
        assert_eq!(f.count(), 3);
    }
}
