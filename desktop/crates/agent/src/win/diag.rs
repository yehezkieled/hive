//! `diag.log` (protocol.md 10.3, 10.8): one line per thing that failed, with the Windows
//! error code, for the first runs on the PC. SYSTEM and administrators only. Never a key,
//! a message's bytes or anything a client sent; the net helper's own lines are untrusted
//! text and are cleaned and rate-held like every other source's ([`crate::diag`]).

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::diag::{MAX_BYTES, Rate, Verdict, clean};
use crate::paths;

struct Log {
    file: Option<File>,
    /// The log's size as far as this process knows: its length at open plus what it wrote.
    size: u64,
    rates: HashMap<&'static str, Rate>,
    started: Instant,
}

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();

fn open() -> Option<File> {
    if std::fs::metadata(paths::DIAG_LOG).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::remove_file(paths::DIAG_LOG);
    }
    super::files::open_admin_log(Path::new(paths::DIAG_LOG)).ok()
}

/// Writes one line from `source` (`service`, `net`, `session`). Failing to write is not
/// an error anyone hears of: this log is a help, the audit log is the record.
pub fn line(source: &'static str, text: &str) {
    let log = LOG.get_or_init(|| {
        Mutex::new(Log {
            file: None,
            size: 0,
            rates: HashMap::new(),
            started: Instant::now(),
        })
    });
    let Ok(mut log) = log.lock() else {
        return;
    };
    let now_ms = log.started.elapsed().as_millis() as u64;
    let text = match log.rates.entry(source).or_default().allow(now_ms) {
        Verdict::Write => clean(text),
        Verdict::FirstDropped => "more lines this minute were dropped".to_string(),
        Verdict::Drop => return,
    };
    if log.file.is_none() {
        log.file = open();
        log.size = log
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.len());
    }
    let unix_s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let entry = format!("{} {source}: {text}\r\n", hive_desktop_audit::utc(unix_s));
    let written = log
        .file
        .as_mut()
        .is_some_and(|f| f.write_all(entry.as_bytes()).is_ok());
    log.size += entry.len() as u64;
    // A service that runs for weeks keeps its log near MAX_BYTES: past it, the log is
    // started again with the next line.
    if !written || log.size > MAX_BYTES {
        log.file = None;
        if written {
            let _ = std::fs::remove_file(paths::DIAG_LOG);
        }
    }
}

/// Reads a helper's standard error until it closes, a line at a time, into the log. Bytes
/// that are not text and over-long lines are cut by [`line`]; a line is read at most
/// 4 KiB at a time so a helper cannot make the service hold an endless one.
pub fn drain(source: &'static str, from: File) {
    let mut reader = BufReader::new(from);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match (&mut reader).take(4096).read_until(b'\n', &mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let text = String::from_utf8_lossy(&buffer);
                let text = text.trim_end_matches(['\r', '\n']);
                if !text.is_empty() {
                    line(source, text);
                }
            }
        }
    }
}
