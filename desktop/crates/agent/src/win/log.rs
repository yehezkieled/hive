//! The session helper's diagnostic log (`paths::SESSION_LOG`): which desktop the screen
//! shows, what the capture and the encoder did, and a summary of the picture every 10 s
//! while a connection is attached. It is for the first runs on the PC, read from a raised
//! console. Administrators and SYSTEM only, like the settings.
//!
//! What goes in is fixed text with numbers, encoder names and Windows' own error text.
//! Never a key, a keystroke, typed or pasted text, a window title, a command line from the
//! settings or anything from the screen.

use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::files::open_admin_log;
use crate::paths;

/// The size past which the log is moved aside and a new one begun.
const MAX_BYTES: u64 = 1024 * 1024;

/// How long a log that could not be opened waits before the next try.
const RETRY: Duration = Duration::from_secs(5);

/// The log, shared by the session helper's threads. Writing never fails the caller: a log
/// that cannot be written is skipped.
pub struct Log {
    file: Mutex<(Option<(File, u64)>, Instant)>,
    pid: u32,
}

impl Log {
    /// Opens the log, moving it aside first when it is full.
    pub fn open() -> Log {
        Log {
            file: Mutex::new((open(), Instant::now())),
            pid: std::process::id(),
        }
    }

    /// Writes one line, stamped with the time and this process.
    pub fn line(&self, text: &str) {
        let Ok(mut guard) = self.file.lock() else {
            return;
        };
        let (file, tried) = &mut *guard;
        if file.as_ref().is_some_and(|(_, size)| *size >= MAX_BYTES) {
            *file = None;
            let _ = std::fs::rename(paths::SESSION_LOG, paths::SESSION_LOG_OLD);
            *file = open();
            *tried = Instant::now();
        } else if file.is_none() && tried.elapsed() >= RETRY {
            *file = open();
            *tried = Instant::now();
        }
        let Some((f, size)) = file.as_mut() else {
            return;
        };
        let line = format!("{} [{}] {}\n", stamp(), self.pid, one_line(text));
        if f.write_all(line.as_bytes()).is_ok() {
            *size += line.len() as u64;
        }
    }
}

fn open() -> Option<(File, u64)> {
    if std::fs::metadata(paths::SESSION_LOG).is_ok_and(|m| m.len() >= MAX_BYTES) {
        let _ = std::fs::rename(paths::SESSION_LOG, paths::SESSION_LOG_OLD);
    }
    let file = open_admin_log(Path::new(paths::SESSION_LOG)).ok()?;
    let size = file.metadata().map_or(0, |m| m.len());
    Some((file, size))
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn stamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = hive_desktop_audit::utc(now.as_secs());
    let seconds = seconds.trim_end_matches('Z');
    format!("{seconds}.{:03}Z", now.subsec_millis())
}

/// Control characters (from Windows' error text, say) never start a line of their own.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
