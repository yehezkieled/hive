//! The raised console's pipe (protocol.md section 10.2): only SYSTEM and administrators
//! with a raised token can open it, and only from this PC. The service makes the pipe as
//! the first of its name or not at all, and serves one connection at a time; a command
//! opens a connection for each request and closes it after the reply, so a command that
//! waits (for a device, or for the captain to type the question's code) never keeps another
//! out. The service
//! tells the supervisor whether the client sits in the session that owns the PC's own
//! screen; the client talks only to a pipe whose server runs as LocalSystem.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use hive_desktop_auth_console::{ConfirmCode, Decision, Prompt, RaisedConsole};
use hive_desktop_pipe::console::{Reply, Request};
use hive_desktop_pipe::{CONSOLE_FRAME_MAX, Deframer};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientSessionId,
    GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};

use super::service::Ev;
use super::sys::{SecurityDescriptor, console_session, last_code, owned, process_is_system, wide};
use crate::cli::{self, Captain, Command, Link};
use crate::paths;

/// Full access for LocalSystem and the Administrators group; nobody else. A medium
/// (unraised) token carries Administrators for deny only, so it cannot open the pipe.
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)";

/// How long a request waits for the supervisor.
const REPLY_WAIT: Duration = Duration::from_secs(30);

/// Starts the server thread of the pipe [`create`] made.
pub fn serve(pipe: OwnedHandle, events: Sender<Ev>) {
    thread::spawn(move || {
        let mut pipe = File::from(pipe);
        loop {
            // SAFETY: the pipe handle is open and in blocking mode; no overlapped I/O.
            let connected = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), std::ptr::null_mut()) };
            if connected != 0 || last_code() == ERROR_PIPE_CONNECTED {
                let at_console =
                    client_session(&pipe).is_some_and(|s| Some(s) == console_session());
                let _ = serve_client(&mut pipe, at_console, &events);
            }
            let _ = pipe.flush();
            // SAFETY: the pipe handle is open; this ends the client's connection only.
            unsafe { DisconnectNamedPipe(pipe.as_raw_handle()) };
        }
    });
}

/// Makes the pipe. Fails when it cannot be made, which includes another process already
/// holding the name: the service then has no console, and the supervisor is told so.
pub fn create() -> io::Result<OwnedHandle> {
    let sd = SecurityDescriptor::from_sddl(PIPE_SDDL)?;
    let attributes = sd.attributes(false);
    let name = wide(paths::CONSOLE_PIPE);
    // SAFETY: `name` is NUL-terminated and `attributes` points at `sd`; both outlive the
    // call. FILE_FLAG_FIRST_PIPE_INSTANCE makes the call fail if any other process made a
    // pipe of this name first, so the service never serves on a squatter's pipe.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            &attributes,
        )
    };
    owned(handle)
}

fn client_session(pipe: &File) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: the pipe handle is open with a connected client; `session` is an out pointer.
    let ok = unsafe { GetNamedPipeClientSessionId(pipe.as_raw_handle(), &mut session) };
    (ok != 0).then_some(session)
}

fn serve_client(pipe: &mut File, at_console: bool, events: &Sender<Ev>) -> io::Result<()> {
    let mut deframer = Deframer::new(CONSOLE_FRAME_MAX);
    let mut buffer = [0u8; 4096];
    loop {
        let n = pipe.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        deframer.push(&buffer[..n]);
        while let Some(frame) = deframer.next_frame().map_err(io::Error::other)? {
            let request = Request::decode(&frame).map_err(io::Error::other)?;
            let (reply_to, reply) = mpsc::channel();
            events
                .send(Ev::Console(request, at_console, reply_to))
                .map_err(io::Error::other)?;
            let reply = reply.recv_timeout(REPLY_WAIT).map_err(io::Error::other)?;
            pipe.write_all(&reply.encode())?;
        }
    }
}

/// The command's side of the pipe: one connection for each request.
struct PipeLink;

impl Link for PipeLink {
    fn ask(&mut self, request: Request) -> Result<Reply, String> {
        let mut pipe = open()?;
        let lost = |e: io::Error| format!("the service closed the pipe: {e}");
        pipe.write_all(&request.encode()).map_err(lost)?;
        let mut deframer = Deframer::new(CONSOLE_FRAME_MAX);
        let mut buffer = [0u8; 4096];
        loop {
            if let Some(frame) = deframer.next_frame().map_err(|e| format!("{e:?}"))? {
                return Reply::decode(&frame).map_err(|e| format!("{e:?}"));
            }
            let n = pipe.read(&mut buffer).map_err(lost)?;
            if n == 0 {
                return Err("the service closed the pipe".into());
            }
            deframer.push(&buffer[..n]);
        }
    }
}

/// Opens the pipe, waiting up to 5 s while another command's request is being served, and
/// checks who serves it before anything is sent.
fn open() -> Result<File, String> {
    let mut tries = 0;
    let pipe = loop {
        // Identification only: the service may learn who connected but cannot act as
        // that administrator.
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(paths::CONSOLE_PIPE);
        match opened {
            Ok(pipe) => break pipe,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 50 => {
                tries += 1;
                thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                return Err(match e.raw_os_error().map(|c| c as u32) {
                    Some(ERROR_ACCESS_DENIED) => {
                        "this command needs a raised console: run it as administrator".into()
                    }
                    Some(ERROR_FILE_NOT_FOUND) => "the HiveDesktop service is not running".into(),
                    Some(ERROR_PIPE_BUSY) => "another console command is running".into(),
                    _ => e.to_string(),
                });
            }
        }
    };
    if !served_by_system(&pipe) {
        return Err(
            "the console pipe is not served by the HiveDesktop service; nothing was sent \
             and nothing changed"
                .into(),
        );
    }
    Ok(pipe)
}

/// Whether the process that made the pipe runs as LocalSystem. Any program can make a
/// pipe of this name while the service is stopped; only the service is believed.
fn served_by_system(pipe: &File) -> bool {
    let mut pid = 0u32;
    // SAFETY: the pipe handle is open; `pid` is a valid out pointer.
    let ok = unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) };
    ok != 0 && process_is_system(pid)
}

/// The enrolment question is asked only in an elevated process reading a real console,
/// whose input is flushed before the question.
impl Captain for RaisedConsole {
    fn ask(
        &mut self,
        prompt: &Prompt,
        code: &ConfirmCode,
        within: Duration,
    ) -> Result<String, Decision> {
        self.ask_with_code(prompt, code, within)
    }

    fn report(&mut self, stored: Result<(), &str>) {
        RaisedConsole::report(self, stored);
    }
}

/// Runs a raised console command against the service.
pub fn client(command: Command) -> i32 {
    cli::console(
        command,
        &mut PipeLink,
        || RaisedConsole::open().map_err(|e| e.to_string()),
        &mut io::stdout(),
        &mut || thread::sleep(Duration::from_secs(1)),
    )
}
