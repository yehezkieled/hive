//! The raised console's pipe (protocol.md section 10.2): only SYSTEM and administrators
//! with a raised token can open it, and only from this PC. The service serves one client
//! at a time; `off` and `on` are refused unless the client sits in the session that owns
//! the PC's own screen.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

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
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

use super::service::Ev;
use super::sys::{SecurityDescriptor, console_session, last_code, owned, wide};
use crate::cli::{self, Command, Link};
use crate::paths;

/// Full access for LocalSystem and the Administrators group; nobody else. A medium
/// (unraised) token carries Administrators for deny only, so it cannot open the pipe.
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)";

/// How long a request waits for the supervisor.
const REPLY_WAIT: Duration = Duration::from_secs(30);

/// Starts the pipe's server thread. If the pipe cannot be made (another process already
/// holds the name) the console is unavailable and the service runs on without it.
pub fn serve(events: Sender<Ev>) {
    thread::spawn(move || {
        let Ok(pipe) = create() else { return };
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

fn create() -> io::Result<std::os::windows::io::OwnedHandle> {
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

/// The command's side of the pipe.
struct PipeLink {
    pipe: File,
    deframer: Deframer,
}

impl Link for PipeLink {
    fn ask(&mut self, request: Request) -> Result<Reply, String> {
        let lost = |e: io::Error| format!("the service closed the pipe: {e}");
        self.pipe.write_all(&request.encode()).map_err(lost)?;
        let mut buffer = [0u8; 4096];
        loop {
            if let Some(frame) = self.deframer.next_frame().map_err(|e| format!("{e:?}"))? {
                return Reply::decode(&frame).map_err(|e| format!("{e:?}"));
            }
            let n = self.pipe.read(&mut buffer).map_err(lost)?;
            if n == 0 {
                return Err("the service closed the pipe".into());
            }
            self.deframer.push(&buffer[..n]);
        }
    }
}

/// Runs a raised console command against the service.
pub fn client(command: Command) -> i32 {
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
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 10 => {
                tries += 1;
                thread::sleep(Duration::from_millis(500));
            }
            Err(e) => {
                let why = match e.raw_os_error().map(|c| c as u32) {
                    Some(ERROR_ACCESS_DENIED) => {
                        "this command needs a raised console: run it as administrator".into()
                    }
                    Some(ERROR_FILE_NOT_FOUND) => "the HiveDesktop service is not running".into(),
                    Some(ERROR_PIPE_BUSY) => "another console command is running".into(),
                    _ => e.to_string(),
                };
                eprintln!("hive-desktop: {why}");
                return 1;
            }
        }
    };
    let mut link = PipeLink {
        pipe,
        deframer: Deframer::new(CONSOLE_FRAME_MAX),
    };
    let stdin = io::stdin();
    cli::console(
        command,
        &mut link,
        &mut stdin.lock(),
        &mut io::stdout(),
        &mut || thread::sleep(Duration::from_secs(1)),
    )
}
