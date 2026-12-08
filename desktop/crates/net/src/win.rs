//! The Windows half: the checks that the helper was started the way the service starts
//! it, and the media pipe's handles. Kernel and security calls only; nothing here loads
//! `user32.dll` (protocol.md 10.7).

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::ptr::null_mut;

use hive_desktop_net::{Media, Platform};
use windows_sys::Win32::Foundation::{CloseHandle, GetHandleInformation, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, IsWellKnownSid, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation,
    TokenUser, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Refuses to run as SYSTEM, elevated, or without a pipe for standard input.
pub fn may_run() -> Result<(), &'static str> {
    let mut token: HANDLE = null_mut();
    // SAFETY: the pseudo-handle needs no closing; `token` is an out pointer, closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err("its token cannot be read");
    }
    let result = check_token(token);
    // SAFETY: the handle was opened above and is closed once.
    unsafe { CloseHandle(token) };
    result?;
    // SAFETY: no pointers; the returned handle is borrowed, not owned.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    // SAFETY: GetFileType takes any handle value and fails safely on a bad one.
    if input.is_null() || unsafe { GetFileType(input) } != FILE_TYPE_PIPE {
        return Err("its standard input is not a pipe");
    }
    Ok(())
}

fn check_token(token: HANDLE) -> Result<(), &'static str> {
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut size = 0u32;
    // SAFETY: the buffer is a TOKEN_ELEVATION and its size is given.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut c_void,
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    if ok == 0 {
        return Err("its token cannot be read");
    }
    if elevation.TokenIsElevated != 0 {
        return Err("it must not run elevated");
    }
    // TOKEN_USER is followed by its SID; 256 bytes is ample for any SID.
    let mut buffer = [0u64; 32];
    // SAFETY: the buffer is 256 bytes, 8-byte aligned, and its size is given.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr() as *mut c_void,
            size_of_val(&buffer) as u32,
            &mut size,
        )
    };
    if ok == 0 {
        return Err("its token cannot be read");
    }
    // SAFETY: Windows wrote a TOKEN_USER at the start of the buffer, whose SID pointer
    // points into the same buffer, which is still alive.
    let system = unsafe {
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        IsWellKnownSid(user.User.Sid, WinLocalSystemSid) != 0
    };
    if system {
        return Err("it must not run as SYSTEM");
    }
    Ok(())
}

/// The media pipe's handles, as the supervisor duplicated them into this process.
pub struct Handles;

impl Platform for Handles {
    fn media(&mut self, video: u64, feedback: u64) -> Option<Media> {
        let held = |h: u64| {
            let mut flags = 0u32;
            // SAFETY: only asks about a handle value; fails for one this process does not
            // hold.
            h != 0 && unsafe { GetHandleInformation(h as usize as HANDLE, &mut flags) } != 0
        };
        if video == feedback || !held(video) || !held(feedback) {
            return None;
        }
        // SAFETY: both are open handles of this process that the supervisor gave it for
        // this purpose alone, and nothing else in the process owns them; each becomes
        // one File, which closes it once.
        let (video, feedback) = unsafe {
            (
                File::from_raw_handle(video as usize as RawHandle),
                File::from_raw_handle(feedback as usize as RawHandle),
            )
        };
        Some(Media {
            video: Box::new(video),
            feedback: Box::new(feedback),
        })
    }
}
