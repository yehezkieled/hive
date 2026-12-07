//! The Windows-only part of the raised console: the checks only Windows can make.

#![allow(unsafe_code)]

use std::io::{BufReader, Stdout};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Console::{
    CONSOLE_MODE, FlushConsoleInputBuffer, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::{Confirm, Decision, LineConsole, Prompt};

/// Why the console will not ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRaised {
    /// The process is not elevated: the console was not raised.
    NotElevated,
    /// Standard input is not a console: a pipe or a file could answer for the captain.
    NotAConsole,
}

impl std::fmt::Display for NotRaised {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotRaised::NotElevated => {
                f.write_str("run this from a console opened as administrator")
            }
            NotRaised::NotAConsole => {
                f.write_str("the answer must be typed at the console, not piped in")
            }
        }
    }
}

impl std::error::Error for NotRaised {}

/// The console `hive-desktop.exe enrol` asks in: elevated, reading a real console.
pub struct RaisedConsole {
    input: HANDLE,
    console: LineConsole<Stdout>,
}

impl RaisedConsole {
    /// Opens it, or says why it cannot be the one that confirms.
    pub fn open() -> Result<RaisedConsole, NotRaised> {
        if !elevated() {
            return Err(NotRaised::NotElevated);
        }
        // SAFETY: GetStdHandle takes a constant and returns a handle owned by the process
        // (or null / INVALID_HANDLE_VALUE); it is not closed here.
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if input.is_null() || input == INVALID_HANDLE_VALUE {
            return Err(NotRaised::NotAConsole);
        }
        let mut mode: CONSOLE_MODE = 0;
        // SAFETY: `input` is a valid handle from GetStdHandle and `mode` a valid out
        // pointer for the call; GetConsoleMode fails for a pipe or a file.
        if unsafe { GetConsoleMode(input, &mut mode) } == 0 {
            return Err(NotRaised::NotAConsole);
        }
        let stdin = BufReader::new(std::io::stdin());
        Ok(RaisedConsole {
            input,
            console: LineConsole::new(stdin, std::io::stdout()),
        })
    }

    /// Says how storing the device went, after the captain typed the code: "Enrolled."
    /// once it is stored, or that it is not enrolled and why.
    pub fn report<E: std::fmt::Display>(&mut self, stored: Result<(), E>) {
        self.console.report(stored);
    }
}

impl Confirm for RaisedConsole {
    fn confirm(&mut self, prompt: &Prompt, within: Duration) -> Decision {
        // Keys pressed before the question are thrown away, in the console's buffer and
        // in lines already read.
        // SAFETY: `self.input` is the console input handle checked in `open`, which the
        // process keeps open for its life.
        let flushed = unsafe { FlushConsoleInputBuffer(self.input) };
        if flushed == 0 {
            return Decision::No;
        }
        self.console.confirm(prompt, within)
    }
}

/// Whether this process's token is elevated.
fn elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle that needs no closing; `token` is
    // a valid out pointer for the new token handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0u32;
    // SAFETY: `token` was opened with TOKEN_QUERY above; the buffer is a TOKEN_ELEVATION
    // and its exact size is passed, so the call writes inside it.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    // SAFETY: `token` is the handle OpenProcessToken gave this function, closed once.
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}
