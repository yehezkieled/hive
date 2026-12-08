//! The diagnostic log's rules (protocol.md 10.3 and 10.7): what a line may hold and how
//! many may be written. Portable; the Windows layer writes the file.
//!
//! `diag.log` says what failed and the Windows error code, for the first runs on the PC.
//! A helper's standard error reaches it too, and the net helper is untrusted, so every
//! line is cut to printable ASCII and a fixed length, and each source is held to a rate.

/// The longest line kept, in characters, after the source's name.
pub const MAX_LINE: usize = 200;
/// Lines one source may write in a minute.
pub const PER_MINUTE: usize = 30;
/// The size past which the log is started again at the next open.
pub const MAX_BYTES: u64 = 1024 * 1024;

/// `text` as it may be written: printable ASCII, anything else as `?`, at most
/// [`MAX_LINE`] characters, no line breaks.
pub fn clean(text: &str) -> String {
    text.chars()
        .take(MAX_LINE)
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect()
}

/// What to do with one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Write it.
    Write,
    /// Drop it, and write once that lines are being dropped.
    FirstDropped,
    /// Drop it.
    Drop,
}

/// One source's rate: at most [`PER_MINUTE`] lines in any minute.
#[derive(Debug, Default)]
pub struct Rate {
    times: std::collections::VecDeque<u64>,
    dropping: bool,
}

impl Rate {
    /// Whether a line at `now_ms` may be written.
    pub fn allow(&mut self, now_ms: u64) -> Verdict {
        while self
            .times
            .front()
            .is_some_and(|t| now_ms.saturating_sub(*t) >= 60_000)
        {
            self.times.pop_front();
        }
        if self.times.len() < PER_MINUTE {
            self.times.push_back(now_ms);
            self.dropping = false;
            Verdict::Write
        } else if self.dropping {
            Verdict::Drop
        } else {
            self.dropping = true;
            Verdict::FirstDropped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_printable_ascii_and_short() {
        assert_eq!(
            clean("binding udp 100.64.0.1:48446: os error 10049"),
            "binding udp 100.64.0.1:48446: os error 10049"
        );
        assert_eq!(clean("a\r\nb\x1b[31mc\u{e9}"), "a??b?[31mc?");
        assert_eq!(clean(&"x".repeat(500)).len(), MAX_LINE);
    }

    #[test]
    fn a_noisy_source_is_held_to_its_rate() {
        let mut rate = Rate::default();
        for i in 0..PER_MINUTE as u64 {
            assert_eq!(rate.allow(i), Verdict::Write);
        }
        assert_eq!(rate.allow(100), Verdict::FirstDropped);
        assert_eq!(rate.allow(200), Verdict::Drop);
        // A minute after the first line, one more fits.
        assert_eq!(rate.allow(60_000), Verdict::Write);
        assert_eq!(rate.allow(60_000), Verdict::FirstDropped);
    }
}
