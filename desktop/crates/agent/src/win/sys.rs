//! Small safe wrappers over the Win32 calls more than one role uses.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree, WIN32_ERROR,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT,
    SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser, WinLocalSystemSid,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSGetActiveConsoleSessionId,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// A string as a NUL-terminated UTF-16 buffer.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The calling thread's last Win32 error.
pub fn last_error() -> io::Error {
    io::Error::last_os_error()
}

/// The last error's code.
pub fn last_code() -> WIN32_ERROR {
    // SAFETY: GetLastError only reads the calling thread's error slot.
    unsafe { GetLastError() }
}

/// Takes ownership of a handle a Win32 call returned, or fails with the last error when
/// the call returned no handle.
pub fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    // SAFETY: the handle is valid (checked above), was just returned to us by Windows, and
    // nothing else owns it: the caller hands it over here and keeps no copy.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// A security descriptor made from SDDL, freed when dropped.
pub struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    /// Parses SDDL.
    pub fn from_sddl(sddl: &str) -> io::Result<SecurityDescriptor> {
        let text = wide(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `text` is NUL-terminated and outlives the call; `sd` is a valid out
        // pointer; the size out pointer may be null.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(SecurityDescriptor(sd))
    }

    /// Attributes pointing at this descriptor; valid while `self` lives.
    pub fn attributes(&self, inherit: bool) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: i32::from(inherit),
        }
    }

    /// Replaces the access list of the open file `file` with this descriptor's, protected
    /// so that it takes nothing from the folder. The handle must have been opened with
    /// `WRITE_DAC` and `READ_CONTROL`: Windows reads the list it replaces.
    pub fn protect(&self, file: &impl AsRawHandle) -> io::Result<()> {
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = null_mut();
        // SAFETY: `self.0` is a valid descriptor until `self` is dropped, and the three
        // out pointers are valid; on success `dacl` points inside the descriptor.
        let ok =
            unsafe { GetSecurityDescriptorDacl(self.0, &mut present, &mut dacl, &mut defaulted) };
        if ok == 0 {
            return Err(last_error());
        }
        if present == 0 || dacl.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the descriptor has no access list",
            ));
        }
        // SAFETY: the handle is open for as long as `file` is borrowed; `dacl` points
        // inside `self.0`, which outlives the call; the owner, group and audit-list
        // pointers may be null because their information bits are not set.
        let code = unsafe {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                dacl,
                null_mut(),
            )
        };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        Ok(())
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: the descriptor was allocated by
        // ConvertStringSecurityDescriptorToSecurityDescriptorW, which says to free it with
        // LocalFree, and it is freed once, here.
        unsafe { LocalFree(self.0) };
    }
}

/// The session that owns the physical screen, keyboard and mouse, if any.
pub fn console_session() -> Option<u32> {
    // SAFETY: no arguments; it only reads the console's session id.
    let id = unsafe { WTSGetActiveConsoleSessionId() };
    (id != u32::MAX).then_some(id)
}

/// Whether Windows says the session is locked. An answer Windows cannot give counts as
/// unlocked: the end of a session then waits for the lock notification (and logs
/// `lock-unconfirmed` when none comes) rather than assume a lock.
pub fn session_locked(session: u32) -> bool {
    let mut buffer: *mut u16 = null_mut();
    let mut bytes = 0u32;
    // SAFETY: the out pointers are valid; on success Windows allocates `buffer`, which is
    // freed below with WTSFreeMemory.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 || buffer.is_null() {
        return false;
    }
    let locked = if bytes as usize >= size_of::<WTSINFOEXW>() {
        // SAFETY: for WTSSessionInfoEx the buffer holds a WTSINFOEXW (its size is checked
        // above); level 1 is the only level Windows defines, and is checked before the
        // union is read.
        unsafe {
            let info = &*(buffer as *const WTSINFOEXW);
            info.Level == 1
                && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32
        }
    } else {
        false
    };
    // SAFETY: `buffer` was allocated by WTSQuerySessionInformationW and is freed once.
    unsafe { WTSFreeMemory(buffer as *mut c_void) };
    locked
}

/// Whether this process runs as LocalSystem.
pub fn running_as_system() -> bool {
    // SAFETY: no arguments; the pseudo-handle of the current process is always valid and
    // needs no closing.
    let process = unsafe { GetCurrentProcess() };
    runs_as_system(process)
}

/// Whether the process with this id runs as LocalSystem. A process that cannot be opened
/// or asked counts as not.
pub fn process_is_system(pid: u32) -> bool {
    // SAFETY: no pointers are passed; the handle returned, if any, is owned below and
    // closed when dropped.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    owned(process).is_ok_and(|process| runs_as_system(process.as_raw_handle()))
}

/// Whether the user of `process`'s token is LocalSystem. The handle must be open with the
/// right to query the process.
fn runs_as_system(process: HANDLE) -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: the caller's handle is open for the duration of the call; `token` is a
    // valid out pointer.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let Ok(token) = owned(token) else {
        return false;
    };
    let mut buffer = vec![0u64; 64];
    let mut needed = 0u32;
    // SAFETY: the buffer is 512 bytes and 8-byte aligned, enough for TOKEN_USER and its
    // SID; Windows writes at most the length given.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr() as *mut c_void,
            (buffer.len() * 8) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return false;
    }
    // SAFETY: on success the buffer starts with a TOKEN_USER whose SID points inside it.
    unsafe {
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        IsWellKnownSid(user.User.Sid, WinLocalSystemSid) != 0
    }
}
