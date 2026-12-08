//! Starting processes in another session with a given token, and the supervisor's pipes
//! to its helpers (protocol.md sections 10.1 and 10.4).
//!
//! A helper gets exactly two handles: its end of a pipe for records from the supervisor
//! (its standard input) and its end of a pipe for records to the supervisor (its standard
//! output). Inheritance is limited to those two with `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`.

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::ptr::null_mut;
use std::thread;

use hive_desktop_pipe::{CONTROL_FRAME_MAX, Deframer, Frame};
use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, SecurityIdentification, SetTokenInformation, TOKEN_ALL_ACCESS, TokenPrimary,
    TokenSessionId,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

use super::sys::{last_error, owned, wide};

/// What to start.
pub struct Spawn<'a> {
    /// The token the process runs with: a primary token.
    pub token: HANDLE,
    /// The program, a full path.
    pub program: &'a str,
    /// The whole command line, program first.
    pub command_line: String,
    /// Standard input and output for the process, or none.
    pub stdio: Option<(HANDLE, HANDLE)>,
    /// An environment block from CreateEnvironmentBlock, or null for none.
    pub environment: *const c_void,
    /// Extra creation flags.
    pub flags: PROCESS_CREATION_FLAGS,
}

/// Starts a process on the interactive window station's default desktop.
pub fn create_process(spawn: Spawn<'_>) -> io::Result<OwnedHandle> {
    let program = wide(spawn.program);
    let mut command_line = wide(&spawn.command_line);
    let mut desktop = wide(r"winsta0\default");
    let handles: Vec<HANDLE> = spawn.stdio.iter().flat_map(|(i, o)| [*i, *o]).collect();

    // The attribute list naming the only handles the process inherits.
    let mut list_size = 0usize;
    // SAFETY: a null list with a size pointer asks only for the size needed; the call is
    // documented to fail with ERROR_INSUFFICIENT_BUFFER here.
    unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut list_size) };
    let mut list_buffer = vec![0usize; list_size.div_ceil(size_of::<usize>())];
    let list = list_buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    // SAFETY: the buffer is at least `list_size` bytes, pointer-aligned, and outlives the
    // list, which is deleted below before the buffer is dropped.
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut list_size) } == 0 {
        return Err(last_error());
    }
    struct List(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: the list was initialised and is deleted once, before its buffer goes.
            unsafe { DeleteProcThreadAttributeList(self.0) };
        }
    }
    let list = List(list);
    let inherit = !handles.is_empty();
    if inherit {
        // SAFETY: `handles` outlives the process creation below, which is where Windows
        // reads it; its size is given exactly.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.0,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr() as *const c_void,
                size_of_val(handles.as_slice()),
                null_mut(),
                std::ptr::null(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
    }

    // SAFETY: STARTUPINFOEXW is plain data; all zeroes is its documented empty value.
    let mut info: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    info.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    info.StartupInfo.lpDesktop = desktop.as_mut_ptr();
    info.lpAttributeList = list.0;
    if let Some((input, output)) = spawn.stdio {
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.StartupInfo.hStdInput = input;
        info.StartupInfo.hStdOutput = output;
    }
    // SAFETY: PROCESS_INFORMATION is plain data that Windows fills in.
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let flags = spawn.flags
        | EXTENDED_STARTUPINFO_PRESENT
        | if spawn.environment.is_null() {
            0
        } else {
            CREATE_UNICODE_ENVIRONMENT
        };
    // SAFETY: every pointer is valid and NUL-terminated where a string is expected, and
    // outlives the call; the command line buffer is writable as the call requires; the
    // token is a primary token the caller holds open; `info` is a STARTUPINFOEXW, as
    // EXTENDED_STARTUPINFO_PRESENT says.
    let ok = unsafe {
        CreateProcessAsUserW(
            spawn.token,
            program.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            i32::from(inherit),
            flags,
            spawn.environment,
            std::ptr::null(),
            &info.StartupInfo,
            &mut process,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    drop(owned(process.hThread));
    owned(process.hProcess)
}

/// A primary copy of this process's own token (LocalSystem), moved to `session`.
fn system_token_in(session: u32) -> io::Result<OwnedHandle> {
    let mut own: HANDLE = null_mut();
    // SAFETY: the current-process pseudo-handle needs no closing; `own` is an out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own) } == 0 {
        return Err(last_error());
    }
    let own = owned(own)?;
    let mut copy: HANDLE = null_mut();
    // SAFETY: `own` is an open token with duplicate access; `copy` is an out pointer.
    let ok = unsafe {
        DuplicateTokenEx(
            own.as_raw_handle(),
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityIdentification,
            TokenPrimary,
            &mut copy,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let copy = owned(copy)?;
    // SAFETY: the token is ours and open; the value is a u32 of the size given. Moving a
    // token to another session needs SeTcbPrivilege, which LocalSystem holds.
    let ok = unsafe {
        SetTokenInformation(
            copy.as_raw_handle(),
            TokenSessionId,
            &session as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(copy)
}

/// A pipe whose `child` end is inheritable and whose other end is not.
fn pipe(child_reads: bool) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: both out pointers are valid; null attributes give non-inheritable handles
    // with the default access rule (this process's token: LocalSystem).
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(last_error());
    }
    let (read, write) = (owned(read)?, owned(write)?);
    let (child, parent) = if child_reads {
        (read, write)
    } else {
        (write, read)
    };
    // SAFETY: the handle is open and ours; this only sets its inherit flag.
    if unsafe {
        SetHandleInformation(
            child.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    } == 0
    {
        return Err(last_error());
    }
    Ok((child, parent))
}

/// A running helper: its process, and the pipe the supervisor writes records to.
pub struct Child {
    /// Which start of the helper this is; records and exits from older starts are ignored.
    pub generation: u64,
    process: OwnedHandle,
    input: Option<File>,
}

impl Child {
    /// Writes one record's bytes. False when the helper is gone.
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        self.input
            .as_mut()
            .is_some_and(|i| i.write_all(bytes).and_then(|()| i.flush()).is_ok())
    }

    /// Closes the pipe to the helper (it sees the supervisor gone), waits up to `ms` for
    /// it to exit, then ends it.
    pub fn stop(mut self, ms: u32) {
        self.input = None;
        // SAFETY: the process handle is open and has SYNCHRONIZE and TERMINATE access, as
        // CreateProcessAsUserW returns it.
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), ms) != WAIT_OBJECT_0 {
                TerminateProcess(self.process.as_raw_handle(), 1);
            }
        }
    }
}

/// Starts `hive-desktop.exe <role>` from the program's own folder, as LocalSystem, in
/// `session`. `on_frame` gets each record it sends and returns false to stop reading (a
/// record that does not decode); `on_exit` runs once when its output ends.
pub fn start_role(
    session: u32,
    role: &str,
    generation: u64,
    mut on_frame: impl FnMut(Frame) -> bool + Send + 'static,
    on_exit: impl FnOnce() + Send + 'static,
) -> io::Result<Child> {
    let program = std::env::current_exe()?;
    let program = program.to_string_lossy().into_owned();
    // Helpers start only from the program's own folder (10.1).
    let folder = format!("{}\\", crate::paths::PROGRAM_DIR).to_lowercase();
    if !program.to_lowercase().starts_with(&folder) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the program is not in its install folder",
        ));
    }
    let token = system_token_in(session)?;
    let (child_in, parent_in) = pipe(true)?;
    let (child_out, parent_out) = pipe(false)?;
    let process = create_process(Spawn {
        token: token.as_raw_handle(),
        program: &program,
        command_line: format!("\"{program}\" {role}"),
        stdio: Some((child_in.as_raw_handle(), child_out.as_raw_handle())),
        environment: std::ptr::null(),
        flags: CREATE_NO_WINDOW,
    })?;
    // The helper holds its own copies now.
    drop((child_in, child_out));
    let mut output = File::from(parent_out);
    thread::spawn(move || {
        let mut deframer = Deframer::new(CONTROL_FRAME_MAX);
        let mut buffer = vec![0u8; 16 * 1024];
        'read: while let Ok(n) = output.read(&mut buffer) {
            if n == 0 {
                break;
            }
            deframer.push(&buffer[..n]);
            loop {
                match deframer.next_frame() {
                    Ok(Some(frame)) => {
                        if !on_frame(frame) {
                            break 'read;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => break 'read,
                }
            }
        }
        on_exit();
    });
    Ok(Child {
        generation,
        process,
        input: Some(File::from(parent_in)),
    })
}
