//! The coarse Event Log mirror (protocol.md section 12.1): one fixed word and id per
//! event, never a key. Registering the source's message file is the installer's.

use std::ptr::null_mut;

use hive_desktop_audit::{Mirror, MirrorWord};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::EventLog::{
    DeregisterEventSource, EVENTLOG_INFORMATION_TYPE, RegisterEventSourceW, ReportEventW,
};

use super::sys::wide;
use crate::paths;

/// The Application log, under the agent's source.
pub struct EventLog(HANDLE);

impl EventLog {
    /// Opens the source; `None` when Windows refuses, and then nothing is mirrored.
    pub fn open() -> Option<EventLog> {
        let source = wide(paths::EVENT_SOURCE);
        // SAFETY: a null server name means this PC; `source` is NUL-terminated and
        // outlives the call.
        let handle = unsafe { RegisterEventSourceW(std::ptr::null(), source.as_ptr()) };
        (!handle.is_null()).then_some(EventLog(handle))
    }
}

impl Drop for EventLog {
    fn drop(&mut self) {
        // SAFETY: the handle came from RegisterEventSourceW and is closed once, here.
        unsafe { DeregisterEventSource(self.0) };
    }
}

/// The mirror the audit log writes through: the Event Log when it opened.
pub struct Coarse(pub Option<EventLog>);

impl Mirror for Coarse {
    fn report(&mut self, word: MirrorWord) {
        let Some(log) = &self.0 else { return };
        let text = wide(word.word());
        let strings = [text.as_ptr()];
        // SAFETY: the handle is open; `strings` holds one NUL-terminated string that
        // outlives the call; there is no user SID and no raw data.
        unsafe {
            ReportEventW(
                log.0,
                EVENTLOG_INFORMATION_TYPE,
                0,
                word.event_id(),
                null_mut(),
                1,
                0,
                strings.as_ptr(),
                std::ptr::null(),
            )
        };
    }
}
