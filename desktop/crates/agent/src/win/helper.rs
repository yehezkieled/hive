//! Starting processes in another session with a given token, and the supervisor's pipes
//! to its helpers (protocol.md sections 10.1 and 10.4).
//!
//! A helper gets only its pipe ends: one for records from the supervisor (its standard
//! input), one for records to the supervisor (its standard output), the two of its media
//! pipe (named on its command line), and for the net helper one for its log (its standard
//! error). Inheritance is limited to those with `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`.
//!
//! The session helper runs with a copy of the service's own token, moved to the session
//! that owns the screen. The net helper runs with a cut-down `LOCAL SERVICE` token at Low
//! integrity, from its own program (section 10.8).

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
    CreateRestrictedToken, CreateWellKnownSid, DISABLE_MAX_PRIVILEGE, DuplicateTokenEx,
    LOGON32_LOGON_SERVICE, LOGON32_PROVIDER_DEFAULT, LogonUserW, SECURITY_MAX_SID_SIZE,
    SID_AND_ATTRIBUTES, SecurityIdentification, SetTokenInformation, TOKEN_ALL_ACCESS,
    TOKEN_MANDATORY_LABEL, TokenIntegrityLevel, TokenPrimary, TokenSessionId, WinLowLabelSid,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, DETACHED_PROCESS,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::sys::{last_error, owned, wide};
use crate::queued::{QueuedWriter, Sent};

/// How many records the net helper may leave unread, beyond what its pipe holds, before
/// the supervisor ends it. It reads its standard input on a thread of its own, so an
/// honest helper keeps this near empty; one that stops reading is ended, not waited for.
const NET_QUEUE: usize = 256;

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

/// What a process may get beyond a [`Spawn`].
pub struct Extra<'a> {
    /// Its standard error, when it has standard input and output.
    pub stderr: Option<HANDLE>,
    /// More handles it inherits.
    pub inherit: Vec<HANDLE>,
    /// The desktop it is put on, or `None` to name none (for a program without window
    /// code, which then never opens one).
    pub desktop: Option<&'a str>,
    /// The job it starts in, or none. It is in the job from its first instruction.
    pub job: Option<HANDLE>,
}

/// Starts a process on the interactive window station's default desktop.
pub fn create_process(spawn: Spawn<'_>) -> io::Result<OwnedHandle> {
    create_process_with(
        spawn,
        Extra {
            stderr: None,
            inherit: Vec::new(),
            desktop: Some(r"winsta0\default"),
            job: None,
        },
    )
}

/// Starts a process with what `extra` adds.
pub fn create_process_with(spawn: Spawn<'_>, extra: Extra<'_>) -> io::Result<OwnedHandle> {
    let program = wide(spawn.program);
    let mut command_line = wide(&spawn.command_line);
    let mut desktop = extra.desktop.map(wide);
    let mut handles: Vec<HANDLE> = spawn.stdio.iter().flat_map(|(i, o)| [*i, *o]).collect();
    if spawn.stdio.is_some() {
        handles.extend(extra.stderr);
    }
    handles.extend(&extra.inherit);

    // The attribute list naming the only handles the process inherits, and its job.
    let attributes = 1 + u32::from(extra.job.is_some());
    let mut list_size = 0usize;
    // SAFETY: a null list with a size pointer asks only for the size needed; the call is
    // documented to fail with ERROR_INSUFFICIENT_BUFFER here.
    unsafe { InitializeProcThreadAttributeList(null_mut(), attributes, 0, &mut list_size) };
    let mut list_buffer = vec![0usize; list_size.div_ceil(size_of::<usize>())];
    let list = list_buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    // SAFETY: the buffer is at least `list_size` bytes, pointer-aligned, and outlives the
    // list, which is deleted below before the buffer is dropped.
    if unsafe { InitializeProcThreadAttributeList(list, attributes, 0, &mut list_size) } == 0 {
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

    let jobs: Vec<HANDLE> = extra.job.into_iter().collect();
    if !jobs.is_empty() {
        // SAFETY: `jobs` outlives the process creation below, which is where Windows reads
        // it; its size is given exactly; the job handle is open and the caller's.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.0,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                jobs.as_ptr() as *const c_void,
                size_of_val(jobs.as_slice()),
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
    info.StartupInfo.lpDesktop = desktop.as_mut().map_or(null_mut(), |d| d.as_mut_ptr());
    info.lpAttributeList = list.0;
    if let Some((input, output)) = spawn.stdio {
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.StartupInfo.hStdInput = input;
        info.StartupInfo.hStdOutput = output;
        info.StartupInfo.hStdError = extra.stderr.unwrap_or(null_mut());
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
    input: Option<Input>,
    /// The net helper's job (10.8), which ends whatever is in it when this handle closes.
    _job: Option<OwnedHandle>,
}

/// The pipe to a helper.
enum Input {
    /// Written in place: the session helper, which runs as SYSTEM like the service.
    Direct(File),
    /// Written by a thread of its own: the net helper, which is not trusted (10.8).
    Queued(QueuedWriter),
}

impl Child {
    /// Writes one record's bytes, or for the net helper queues them. False when the
    /// helper is gone. A net helper that has stopped reading is ended here, and its queue
    /// has by then said so ([`start_net`]'s `on_stalled`).
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        match &mut self.input {
            None => false,
            Some(Input::Direct(input)) => {
                input.write_all(bytes).and_then(|()| input.flush()).is_ok()
            }
            Some(Input::Queued(input)) => match input.send(bytes) {
                Sent::Queued => true,
                Sent::Closed => false,
                Sent::Full => {
                    self.input = None;
                    // SAFETY: the process handle is open and has TERMINATE access, as
                    // CreateProcessAsUserW returns it.
                    unsafe { TerminateProcess(self.process.as_raw_handle(), 1) };
                    false
                }
            },
        }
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

/// This program's full path, which must be directly in its install folder: helpers start
/// only from there (10.1).
fn installed() -> io::Result<String> {
    let me = std::env::current_exe()?;
    let me = me.to_string_lossy().into_owned();
    let folder = format!("{}\\", crate::paths::PROGRAM_DIR).to_lowercase();
    if !me.to_lowercase().starts_with(&folder) || me[folder.len()..].contains('\\') {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the program is not in its install folder",
        ));
    }
    Ok(me)
}

/// Reads records from a helper's standard output on a thread of their own: `on_frame` gets
/// each one and returns false to stop reading; `on_exit` runs once when it ends.
fn read_records(
    output: OwnedHandle,
    mut on_frame: impl FnMut(Frame) -> bool + Send + 'static,
    on_exit: impl FnOnce() + Send + 'static,
) {
    let mut output = File::from(output);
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
}

/// A helper's ends of its media pipe (10.4), which it inherits.
pub struct ChildMedia {
    video: OwnedHandle,
    feedback: OwnedHandle,
}

/// The supervisor's ends of a helper's media pipe, which the relay uses.
pub struct Media {
    /// The end that carries `VIDEO` and `RATES`.
    pub video: File,
    /// The end that carries `FEEDBACK`.
    pub feedback: File,
}

/// A media pipe for the session helper (it writes `VIDEO` and `RATES`, reads `FEEDBACK`)
/// or the net helper (it reads `VIDEO` and `RATES`, writes `FEEDBACK`).
pub fn media_pipe(for_net: bool) -> io::Result<(ChildMedia, Media)> {
    let (child_video, video) = pipe(for_net)?;
    let (child_feedback, feedback) = pipe(!for_net)?;
    Ok((
        ChildMedia {
            video: child_video,
            feedback: child_feedback,
        },
        Media {
            video: File::from(video),
            feedback: File::from(feedback),
        },
    ))
}

impl ChildMedia {
    /// `--media <video> <feedback>`: the values the helper inherits them under.
    fn args(&self) -> String {
        format!(
            "--media {} {}",
            self.video.as_raw_handle() as usize,
            self.feedback.as_raw_handle() as usize
        )
    }

    fn handles(&self) -> Vec<HANDLE> {
        vec![self.video.as_raw_handle(), self.feedback.as_raw_handle()]
    }
}

/// Starts `hive-desktop.exe <role> --media <video> <feedback>` from the program's own
/// folder, as LocalSystem, in `session`. `on_frame` gets each record it sends and returns
/// false to stop reading (a record that does not decode); `on_exit` runs once when its
/// output ends.
pub fn start_role(
    session: u32,
    role: &str,
    generation: u64,
    media: ChildMedia,
    on_frame: impl FnMut(Frame) -> bool + Send + 'static,
    on_exit: impl FnOnce() + Send + 'static,
) -> io::Result<Child> {
    let program = installed()?;
    let token = system_token_in(session)?;
    let (child_in, parent_in) = pipe(true)?;
    let (child_out, parent_out) = pipe(false)?;
    let process = create_process_with(
        Spawn {
            token: token.as_raw_handle(),
            program: &program,
            command_line: format!("\"{program}\" {role} {}", media.args()),
            stdio: Some((child_in.as_raw_handle(), child_out.as_raw_handle())),
            environment: std::ptr::null(),
            flags: CREATE_NO_WINDOW,
        },
        Extra {
            stderr: None,
            inherit: media.handles(),
            desktop: Some(r"winsta0\default"),
            job: None,
        },
    )?;
    // The helper holds its own copies now.
    drop((child_in, child_out, media));
    read_records(parent_out, on_frame, on_exit);
    Ok(Child {
        generation,
        process,
        input: Some(Input::Direct(File::from(parent_in))),
        _job: None,
    })
}

/// The net helper's token (10.8): `LOCAL SERVICE` from a service logon, every privilege
/// removed, integrity lowered to Low. Each step that fails says which.
fn net_token() -> Result<OwnedHandle, String> {
    let step = |what: &str| format!("{what}: {}", last_error());
    let user = wide("LocalService");
    let domain = wide("NT AUTHORITY");
    let mut logon: HANDLE = null_mut();
    // SAFETY: both names are NUL-terminated and outlive the call; a null password is what
    // the service accounts take; `logon` is an out pointer. LocalSystem may log on the
    // built-in service accounts.
    let ok = unsafe {
        LogonUserW(
            user.as_ptr(),
            domain.as_ptr(),
            std::ptr::null(),
            LOGON32_LOGON_SERVICE,
            LOGON32_PROVIDER_DEFAULT,
            &mut logon,
        )
    };
    if ok == 0 {
        return Err(step("logging on LOCAL SERVICE"));
    }
    let logon = owned(logon).map_err(|e| format!("logging on LOCAL SERVICE: {e}"))?;
    let mut cut: HANDLE = null_mut();
    // SAFETY: `logon` is an open token; no SIDs or privileges are listed (null with zero
    // counts); `cut` is an out pointer.
    let ok = unsafe {
        CreateRestrictedToken(
            logon.as_raw_handle(),
            DISABLE_MAX_PRIVILEGE,
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut cut,
        )
    };
    if ok == 0 {
        return Err(step("removing its privileges"));
    }
    let cut = owned(cut).map_err(|e| format!("removing its privileges: {e}"))?;
    let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut sid_size = sid.len() as u32;
    // SAFETY: the buffer holds any SID and its size is given; no domain SID is needed for
    // a label.
    if unsafe {
        CreateWellKnownSid(
            WinLowLabelSid,
            null_mut(),
            sid.as_mut_ptr() as *mut c_void,
            &mut sid_size,
        )
    } == 0
    {
        return Err(step("making the Low label"));
    }
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid.as_mut_ptr() as *mut c_void,
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    // SAFETY: the token is ours and open; `label` points at `sid`, which outlives the call;
    // the size counts the label and its SID. Lowering a token's integrity needs no
    // privilege.
    let ok = unsafe {
        SetTokenInformation(
            cut.as_raw_handle(),
            TokenIntegrityLevel,
            &label as *const TOKEN_MANDATORY_LABEL as *const c_void,
            size_of::<TOKEN_MANDATORY_LABEL>() as u32 + sid_size,
        )
    };
    if ok == 0 {
        return Err(step("lowering its integrity"));
    }
    Ok(cut)
}

/// A job for the net helper (10.8): it may hold one process, so the helper can start no
/// other, and closing the job's last handle ends whatever is in it. So when the helper is
/// ended, or the service dies, nothing of it is left holding its pipes open.
fn net_job() -> io::Result<OwnedHandle> {
    // SAFETY: null attributes and a null name give an unnamed job that is not inherited,
    // with the default access rule (this process's token: LocalSystem).
    let job = owned(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    // SAFETY: the job is open and ours; `limits` is the structure this information class
    // takes, and its size is given exactly.
    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            &limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(job)
}

/// Starts the net helper, `hive-desktop-net.exe --media <video> <feedback>`, from the
/// program's own folder with its low-rights token (10.8), in a job of its own, in session
/// 0 with no console and no desktop. Its standard error goes to `on_log` a line at a time.
/// Records and its exit go to `on_frame` and `on_exit` as in [`start_role`]. `on_stalled`
/// runs once, on the thread that sends to it, if it stops reading its records: it is ended
/// then, whether or not its pipes ever close. A failure says which step failed and the
/// Windows error, never more.
pub fn start_net(
    generation: u64,
    media: ChildMedia,
    on_frame: impl FnMut(Frame) -> bool + Send + 'static,
    on_exit: impl FnOnce() + Send + 'static,
    on_stalled: impl FnOnce() + Send + 'static,
    on_log: impl FnOnce(File) + Send + 'static,
) -> Result<Child, String> {
    installed().map_err(|e| format!("checking the install folder: {e}"))?;
    let program = crate::paths::NET_PROGRAM;
    let token = net_token()?;
    let job = net_job().map_err(|e| format!("making its job: {e}"))?;
    let pipes = || -> io::Result<_> { Ok((pipe(true)?, pipe(false)?, pipe(false)?)) };
    let ((child_in, parent_in), (child_out, parent_out), (child_err, parent_err)) =
        pipes().map_err(|e| format!("making its pipes: {e}"))?;
    let process = create_process_with(
        Spawn {
            token: token.as_raw_handle(),
            program,
            command_line: format!("\"{program}\" {}", media.args()),
            stdio: Some((child_in.as_raw_handle(), child_out.as_raw_handle())),
            environment: std::ptr::null(),
            // No console: nothing is made for it in session 0, so nothing can fail to be.
            flags: DETACHED_PROCESS,
        },
        Extra {
            stderr: Some(child_err.as_raw_handle()),
            inherit: media.handles(),
            desktop: None,
            job: Some(job.as_raw_handle()),
        },
    )
    .map_err(|e| format!("starting the net helper: {e}"))?;
    drop((child_in, child_out, child_err, media));
    let log = File::from(parent_err);
    thread::spawn(move || on_log(log));
    read_records(parent_out, on_frame, on_exit);
    Ok(Child {
        generation,
        process,
        input: Some(Input::Queued(QueuedWriter::new(
            File::from(parent_in),
            NET_QUEUE,
            on_stalled,
        ))),
        _job: Some(job),
    })
}

#[cfg(test)]
mod tests {
    //! The net helper as the service starts it, on a real Windows: only the install
    //! rehearsal (deploy/windows/tests/Invoke-HiveDesktopRehearsal.ps1) runs this, as
    //! LocalSystem in session 0, from a copy of this test program in the install folder,
    //! after `HiveDesktop.ps1 install`. Without Tailscale and an enrolled device the
    //! service itself never gets as far as starting it, so this calls the same
    //! [`start_net`] the service's arming calls. The net helper makes its DTLS certificate
    //! only when it answers an offer, which comes over the desk link; so a second test
    //! starts this test program with the net helper's own token and job, and answers an
    //! offer there (docs/desktop/f1-key-test.md).

    use std::sync::mpsc;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{LUID, WAIT_TIMEOUT};
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsWellKnownSid,
        LookupPrivilegeNameW, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
        TokenElevation, TokenPrivileges, TokenUser, WinLocalServiceSid,
    };
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JobObjectBasicAccountingInformation, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::SystemServices::SECURITY_MANDATORY_LOW_RID;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessId};

    use super::*;
    use crate::win::sys::running_as_system;

    /// One class of a token's information, in an 8-byte aligned buffer: for the classes
    /// whose length varies (a fixed-length class must be asked for at its exact size).
    fn token_info(token: &OwnedHandle, class: i32) -> Vec<u64> {
        let mut buffer = vec![0u64; 512];
        let mut needed = 0u32;
        // SAFETY: the token is open with TOKEN_QUERY; the buffer is 4 KiB, 8-byte aligned,
        // and its size is given; Windows writes at most that.
        let ok = unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                class,
                buffer.as_mut_ptr() as *mut c_void,
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        };
        assert!(ok != 0, "token information {class}: {}", last_error());
        buffer
    }

    /// Whether a token's user is `LOCAL SERVICE`.
    fn is_local_service(token: &OwnedHandle) -> bool {
        let user = token_info(token, TokenUser);
        // SAFETY: Windows wrote a TOKEN_USER whose SID points into the same live buffer.
        unsafe {
            let user = &*(user.as_ptr() as *const TOKEN_USER);
            IsWellKnownSid(user.User.Sid, WinLocalServiceSid) != 0
        }
    }

    /// A token's integrity level, as its label's last sub-authority.
    fn integrity(token: &OwnedHandle) -> u32 {
        let label = token_info(token, TokenIntegrityLevel);
        // SAFETY: Windows wrote a TOKEN_MANDATORY_LABEL whose SID points into the same
        // live buffer and has at least one sub-authority, the last being the level.
        unsafe {
            let sid = (*(label.as_ptr() as *const TOKEN_MANDATORY_LABEL))
                .Label
                .Sid;
            *GetSidSubAuthority(sid, u32::from(*GetSidSubAuthorityCount(sid)) - 1)
        }
    }

    /// The names of the privileges a token holds, enabled or not.
    fn privileges(token: &OwnedHandle) -> Vec<String> {
        let buffer = token_info(token, TokenPrivileges);
        // SAFETY: Windows wrote a TOKEN_PRIVILEGES with `PrivilegeCount` entries at the
        // start of the buffer, which is still alive; the array is read through a raw
        // pointer because it runs past the struct's declared length of one.
        let entries = unsafe {
            let p = &*(buffer.as_ptr() as *const TOKEN_PRIVILEGES);
            std::slice::from_raw_parts(p.Privileges.as_ptr(), p.PrivilegeCount as usize)
        };
        entries
            .iter()
            .map(|e| {
                let luid: LUID = e.Luid;
                let mut name = [0u16; 128];
                let mut len = name.len() as u32;
                // SAFETY: the LUID is a privilege's; the name buffer and its length in
                // characters are given; a null system name means this machine.
                let ok = unsafe {
                    LookupPrivilegeNameW(std::ptr::null(), &luid, name.as_mut_ptr(), &mut len)
                };
                assert!(ok != 0, "privilege name: {}", last_error());
                String::from_utf16_lossy(&name[..len as usize])
            })
            .collect()
    }

    #[test]
    #[ignore = "needs LocalSystem and the installed net helper: run by the install rehearsal"]
    fn the_net_helper_starts_as_low_local_service_in_its_job() {
        assert!(running_as_system(), "run this as LocalSystem");
        let (child_media, _media) = media_pipe(true).expect("its media pipe");
        let (exited, exit) = mpsc::channel();
        let (logged, log) = mpsc::channel();
        let mut child = start_net(
            1,
            child_media,
            |_| true,
            move || {
                let _ = exited.send(());
            },
            || {},
            move |mut from: File| {
                let mut text = String::new();
                let _ = from.read_to_string(&mut text);
                let _ = logged.send(text);
            },
        )
        .expect("the net helper starts");

        // It checks its own token and standard input first, and ends at once if it was not
        // started as the service starts it. Still running after two seconds: it accepted.
        let alive = exit.recv_timeout(Duration::from_secs(2)).is_err();
        let process = child.process.as_raw_handle();
        // SAFETY: the process handle is open, with every access, as CreateProcessAsUserW
        // returns it.
        let pid = unsafe { GetProcessId(process) };
        if !alive {
            let said = log.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
            panic!("the net helper (pid {pid}) ended at once; it said: {said}");
        }

        let mut token: HANDLE = null_mut();
        // SAFETY: the process handle is open with every access; `token` is an out pointer,
        // owned below.
        let ok = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
        assert!(ok != 0, "its token: {}", last_error());
        let token = crate::win::sys::owned(token).expect("its token");

        assert!(is_local_service(&token), "it runs as LOCAL SERVICE");
        assert_eq!(
            integrity(&token),
            SECURITY_MANDATORY_LOW_RID as u32,
            "it runs at Low integrity"
        );

        // Not through `token_info`: Windows refuses this class unless the length given is
        // exactly the structure's.
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut needed = 0u32;
        // SAFETY: the token is open with TOKEN_QUERY; the buffer is a TOKEN_ELEVATION and
        // its exact size is given.
        let ok = unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenElevation,
                &mut elevation as *mut TOKEN_ELEVATION as *mut c_void,
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut needed,
            )
        };
        assert!(ok != 0, "its elevation: {}", last_error());
        assert_eq!(elevation.TokenIsElevated, 0, "it is not elevated");

        let held = privileges(&token);
        assert!(
            held.iter().all(|p| p == "SeChangeNotifyPrivilege"),
            "it holds no privilege but SeChangeNotifyPrivilege: {held:?}"
        );

        let mut session = u32::MAX;
        // SAFETY: `session` is an out pointer.
        let ok = unsafe { ProcessIdToSessionId(pid, &mut session) };
        assert!(ok != 0, "its session: {}", last_error());
        assert_eq!(session, 0, "it runs in session 0");

        let job = child._job.take().expect("it has a job");
        let mut in_job = 0;
        // SAFETY: both handles are open; `in_job` is an out pointer.
        let ok = unsafe { IsProcessInJob(process, job.as_raw_handle(), &mut in_job) };
        assert!(ok != 0 && in_job != 0, "it is in its job");
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: the job is open and ours; the structure is this class's and its size is
        // given exactly.
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                &mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *mut c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                null_mut(),
            )
        };
        assert!(ok != 0, "its job's limits: {}", last_error());
        let flags = limits.BasicLimitInformation.LimitFlags;
        assert_eq!(
            flags & (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS),
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            "its job ends it on close and holds one process"
        );
        assert_eq!(limits.BasicLimitInformation.ActiveProcessLimit, 1);
        let mut count = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: as above, for the accounting class.
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                &mut count as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION as *mut c_void,
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        };
        assert!(ok != 0, "its job's count: {}", last_error());
        assert_eq!(count.ActiveProcesses, 1, "its job holds it alone");

        // The service dying closes the job: the helper must end with it, pipes open or not.
        drop(job);
        // SAFETY: the process handle is still open, with SYNCHRONIZE.
        let waited = unsafe { WaitForSingleObject(process, 5000) };
        assert_ne!(waited, WAIT_TIMEOUT, "closing its job ends it");
        assert_eq!(waited, WAIT_OBJECT_0);

        println!(
            "net helper: pid {pid}, LOCAL SERVICE, integrity Low, not elevated, \
             privileges {held:?}, session 0, alone in its job (kill on close, at most 1 \
             process); it ended when its job closed"
        );
    }

    /// The name the next test starts this program with.
    const ANSWER_HERE: &str = "win::helper::tests::answer_an_offer_here";

    #[test]
    #[ignore = "needs LocalSystem and the install folder: run by the install rehearsal"]
    fn the_net_helpers_rights_can_answer_an_offer() {
        assert!(running_as_system(), "run this as LocalSystem");
        let program = installed().expect("this test program is in the install folder");
        let token = net_token().expect("the net helper's token");
        let job = net_job().expect("its job");
        let (child_in, parent_in) = pipe(true).expect("its input");
        let (child_out, parent_out) = pipe(false).expect("its output");
        let (child_err, parent_err) = pipe(false).expect("its error output");
        let process = create_process_with(
            Spawn {
                token: token.as_raw_handle(),
                program: &program,
                command_line: format!(
                    "\"{program}\" --ignored --exact {ANSWER_HERE} --nocapture --test-threads=1"
                ),
                stdio: Some((child_in.as_raw_handle(), child_out.as_raw_handle())),
                environment: std::ptr::null(),
                flags: DETACHED_PROCESS,
            },
            Extra {
                stderr: Some(child_err.as_raw_handle()),
                inherit: Vec::new(),
                desktop: None,
                job: Some(job.as_raw_handle()),
            },
        )
        .expect("it starts with the net helper's token, in its job");
        drop((child_in, child_out, child_err, parent_in));
        let read = |from: OwnedHandle| {
            thread::spawn(move || {
                let mut text = String::new();
                let _ = File::from(from).read_to_string(&mut text);
                text
            })
        };
        let (out, err) = (read(parent_out), read(parent_err));

        // SAFETY: the process handle is open, with SYNCHRONIZE, as CreateProcessAsUserW
        // returns it.
        let waited = unsafe { WaitForSingleObject(process.as_raw_handle(), 60_000) };
        assert_eq!(waited, WAIT_OBJECT_0, "it ends within a minute");
        let mut code = u32::MAX;
        // SAFETY: the process handle is open with PROCESS_QUERY_INFORMATION; `code` is an
        // out pointer.
        let ok = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) };
        assert!(ok != 0, "its exit code: {}", last_error());
        let (out, err) = (out.join().unwrap(), err.join().unwrap());
        assert!(
            code == 0 && out.contains("test result: ok. 1 passed"),
            "with the net helper's rights, answering an offer failed (exit {code}):\n{out}\n{err}"
        );
        let said = out
            .lines()
            .find_map(|l| l.split_once("offer answered: ").map(|(_, rest)| rest))
            .unwrap_or("?");
        println!("net helper's rights: offer answered: {said}");
    }

    /// Started by the test above: as the net helper answers an offer, which makes the DTLS
    /// certificate that str0m's Windows crypto backend could not make at Low integrity.
    #[test]
    #[ignore = "started by the_net_helpers_rights_can_answer_an_offer"]
    fn answer_an_offer_here() {
        let mut token: HANDLE = null_mut();
        // SAFETY: the pseudo-handle needs no closing; `token` is an out pointer, owned
        // below.
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        assert!(ok != 0, "my token: {}", last_error());
        let token = crate::win::sys::owned(token).expect("my token");
        assert!(is_local_service(&token), "I run as LOCAL SERVICE");
        assert_eq!(
            integrity(&token),
            SECURITY_MANDATORY_LOW_RID as u32,
            "I run at Low integrity"
        );

        let now = std::time::Instant::now();
        let (_client, offer) =
            hive_desktop_rtc::Client::new(now, "127.0.0.1:48447".parse().unwrap())
                .expect("an offer");
        let mut agent = hive_desktop_rtc::Agent::new(hive_desktop_rtc::AgentConfig::new(
            "127.0.0.1:48446".parse().unwrap(),
            Vec::new(),
        ));
        let (_conn, answer) = agent.accept_offer(now, &offer).expect("an answer");
        assert!(
            answer.contains("a=fingerprint:"),
            "the answer names its certificate"
        );
        println!("offer answered: LOCAL SERVICE, integrity Low, DTLS certificate made");
    }
}
