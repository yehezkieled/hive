//! The raised console at the PC that confirms an enrolment (protocol.md section 6.8,
//! steps 6 and 7).
//!
//! `hive-desktop.exe enrol` runs in a console the captain raised at the PC. When a device
//! has proved its passkey, the supervisor gives the console the [`Prompt`]: the device's
//! Tailscale name, its owner, the passkey's fingerprint and whether it is new. The
//! console shows it with a fresh [`ConfirmCode`] and waits up to 2 minutes for him to type
//! that code back. Nothing in WSL and nothing in his unraised Windows session can answer
//! it, and nothing typed before the code was shown can either.
//!
//! The right code is only his answer: the device is enrolled when the supervisor has
//! stored it. So the console says "Enrolled." only when the caller reports that, with
//! [`LineConsole::report`] after `Enrolment::decide` and `DeviceList::save`; a store that
//! failed is reported the same way and shown as not enrolled, with the reason.
//!
//! - [`LineConsole`] is the portable part: it shows the prompt and a fresh code, throws
//!   away the lines typed before it, and reads one line with a deadline. Tested on Linux.
//! - `RaisedConsole` (Windows only) wraps it with the checks only Windows can make: the
//!   process is elevated, its input is a real console and not a pipe or a file, and the
//!   console's input buffer is flushed before each question.
//!
//! How the console and the supervisor talk (the administrators-only pipe of section 10.2)
//! is the session lane's; this crate is what runs at the console's end of it.

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

pub use hive_desktop_auth::enrol::{Confirm, ConfirmCode, Decision, Prompt};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{NotRaised, RaisedConsole};

/// A console that reads lines on its own thread, so a question can time out.
///
/// The reader thread lives as long as the input does. A line typed while no question is
/// open is thrown away when the next question opens, and each question is answered only
/// by its own fresh [`ConfirmCode`], so typing ahead cannot answer it: not a whole line,
/// and not the start of one that Enter ends after the question is shown.
#[derive(Debug)]
pub struct LineConsole<W: Write> {
    lines: Receiver<String>,
    out: W,
}

impl<W: Write> LineConsole<W> {
    /// A console reading lines from `input` and writing to `out`.
    pub fn new<R: BufRead + Send + 'static>(input: R, out: W) -> LineConsole<W> {
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            let mut input = input;
            loop {
                let mut line = String::new();
                match input.read_line(&mut line) {
                    // The end of the input, or an error: the channel closes.
                    Ok(0) | Err(_) => return,
                    Ok(_) => {
                        if send.send(line).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        LineConsole { lines, out }
    }

    /// Throws away every line typed so far.
    fn discard_typed_ahead(&mut self) {
        while let Ok(_line) = self.lines.try_recv() {}
    }

    /// Asks: shows the prompt with a fresh code and returns the answer to it.
    fn ask(&mut self, prompt: &Prompt, within: Duration) -> Decision {
        let Ok(code) = ConfirmCode::draw() else {
            // Without a fresh code there is nothing only this question's answer can hold.
            return Decision::No;
        };
        let decision = match self.show_and_read(prompt, &code, within) {
            Ok(line) if code.is_typed(&line) => Decision::Yes,
            Ok(_) => Decision::No,
            Err(decision) => decision,
        };
        let said = match decision {
            Decision::Yes => "Code accepted; storing the device.",
            Decision::No => "Not enrolled.",
            Decision::TimedOut => "\nNo answer in time: not enrolled.",
        };
        let _ = writeln!(self.out, "{said}");
        decision
    }

    /// Asks with a code drawn elsewhere (the supervisor's, which also judges the answer):
    /// shows the prompt and `code`, and returns the one line typed after them. Lines typed
    /// before are thrown away. [`Decision::TimedOut`] after `within`, [`Decision::No`] if
    /// the question could not be shown or the input ended.
    pub fn ask_with_code(
        &mut self,
        prompt: &Prompt,
        code: &ConfirmCode,
        within: Duration,
    ) -> Result<String, Decision> {
        self.show_and_read(prompt, code, within)
    }

    fn show_and_read(
        &mut self,
        prompt: &Prompt,
        code: &ConfirmCode,
        within: Duration,
    ) -> Result<String, Decision> {
        self.discard_typed_ahead();
        let shown = prompt
            .lines()
            .iter()
            .chain([&code.instruction()])
            .try_for_each(|line| writeln!(self.out, "{line}"))
            .and_then(|()| write!(self.out, "> "))
            .and_then(|()| self.out.flush());
        if shown.is_err() {
            // A question the captain cannot see cannot be answered yes.
            return Err(Decision::No);
        }
        match self.lines.recv_timeout(within) {
            Ok(line) => Ok(line),
            Err(RecvTimeoutError::Disconnected) => Err(Decision::No),
            Err(RecvTimeoutError::Timeout) => Err(Decision::TimedOut),
        }
    }

    /// Says how storing the device went, after the captain typed the code: "Enrolled."
    /// once it is stored, or that it is not enrolled and why.
    pub fn report<E: std::fmt::Display>(&mut self, stored: Result<(), E>) {
        let said = match stored {
            Ok(()) => "Enrolled.".to_string(),
            Err(why) => {
                let why: String = why
                    .to_string()
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect();
                format!("Not enrolled: {why}.")
            }
        };
        let _ = writeln!(self.out, "{said}").and_then(|()| self.out.flush());
    }
}

impl<W: Write> Confirm for LineConsole<W> {
    fn confirm(&mut self, prompt: &Prompt, within: Duration) -> Decision {
        self.ask(prompt, within)
    }
}
