//! The agent's files on Windows (protocol.md section 10.3): written whole and replaced in
//! one step, each created with an explicit access rule rather than whatever the folder
//! would pass down.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
    FILE_SHARE_READ, OPEN_ALWAYS,
};

use super::sys::{SecurityDescriptor, owned, wide};
use crate::paths;

fn create(path: &Path, sddl: &str, access: u32, disposition: u32) -> io::Result<File> {
    let sd = SecurityDescriptor::from_sddl(sddl)?;
    let attributes = sd.attributes(false);
    let name = wide(&path.to_string_lossy());
    // SAFETY: `name` is NUL-terminated and `attributes` points at `sd`; both outlive the
    // call. The template handle may be null.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            FILE_SHARE_READ,
            &attributes,
            disposition,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    Ok(File::from(owned(handle)?))
}

/// Replaces `path` with `bytes`: written to a new file beside it with the access rule
/// `sddl`, flushed, then moved over the old one. Windows applies the rule only to a file
/// it makes, so a file left under the new name is removed first and never reused.
pub fn write_atomic(path: &str, bytes: &[u8], sddl: &str) -> io::Result<()> {
    let path = Path::new(path);
    let temp = path.with_extension("new");
    match std::fs::remove_file(&temp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = create(&temp, sddl, FILE_GENERIC_WRITE, CREATE_NEW)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    // MoveFileExW with MOVEFILE_REPLACE_EXISTING: the new file keeps its own access rule.
    std::fs::rename(&temp, path)
}

/// The audit log, opened to append. Made with the administrators-only rule when it does
/// not exist yet; the installer gives the captain's account read access (10.3). A log
/// that exists keeps the installer's rule: it names the captain's account, which the
/// service does not know, so the service cannot write that rule again.
pub fn open_audit_log() -> io::Result<File> {
    create(
        Path::new(paths::AUDIT_LOG),
        hive_desktop_audit::acl::ADMIN_ONLY,
        FILE_APPEND_DATA,
        OPEN_ALWAYS,
    )
}

/// `hive-desktop.exe status`: prints the public status file.
pub fn print_status() -> i32 {
    match std::fs::read_to_string(paths::STATUS) {
        Ok(text) => {
            println!("{}", text.trim_end());
            0
        }
        Err(e) => {
            eprintln!("hive-desktop: {}: {e}", paths::STATUS);
            1
        }
    }
}
