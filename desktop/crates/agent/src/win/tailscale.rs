//! Tailscale's answers, read-only, from its local API over tailscaled's named pipe
//! (protocol.md 6.9 and 10.7). The supervisor starts no program for this (10.1): it opens
//! the pipe, checks that the process serving it is LocalSystem running Tailscale's own
//! `tailscaled.exe` from its install folder, sends one fixed `GET`, and reads the answer
//! until tailscaled closes the connection. The bytes are read with
//! `hive_desktop_supervisor::localapi`, strictly and bounded.
//!
//! `[UNSURE]` that tailscaled lets a LocalSystem client read `status` and `whois`
//! through this pipe on the PC's build: the read-only probe settles it. Until it does, a
//! refusal is no answer, and arming faults with `tailscale`.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use hive_desktop_supervisor::localapi::{self, MAX_RESPONSE};
use hive_desktop_supervisor::tailnet::{Peer, Status};
use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::IO::CancelSynchronousIo;
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

use super::sys::{owned, process_is_system};

/// tailscaled's local API pipe. Only administrators and LocalSystem can make a pipe
/// under `ProtectedPrefix\Administrators`, so an unraised program cannot stand in for it.
pub const PIPE: &str = r"\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled";

/// The program that must serve the pipe, compared without regard to case.
pub const TAILSCALED: &str = r"C:\Program Files\Tailscale\tailscaled.exe";

/// How long one request may take, from opening the pipe to the last byte.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Why there is no answer, for the probe and the diagnostic log.
#[derive(Debug)]
pub enum Error {
    /// The pipe could not be opened or used.
    Io(io::Error),
    /// The pipe is served by something other than LocalSystem's `tailscaled.exe`; the
    /// path is what Windows reported, if anything.
    Server(Option<String>),
    /// No answer within the time allowed.
    Timeout,
    /// The response or its JSON did not read.
    Answer(localapi::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "tailscaled's pipe: {e}"),
            Error::Server(Some(path)) => {
                write!(f, "the pipe is served by {path}, not {TAILSCALED}")
            }
            Error::Server(None) => write!(f, "the pipe's server could not be identified"),
            Error::Timeout => write!(f, "tailscaled did not answer within 5 s"),
            Error::Answer(e) => write!(f, "tailscaled's answer did not read: {e:?}"),
        }
    }
}

/// Tailscale's status.
pub fn status() -> Result<Status, Error> {
    let body = get(localapi::status_request())?;
    localapi::status_from_json(&body).map_err(Error::Answer)
}

/// Who owns `addr`, with the path taken from `status` when one is given.
pub fn whois(addr: Ipv4Addr, status: Option<&Status>) -> Result<Peer, Error> {
    let body = get(localapi::whois_request(addr))?;
    localapi::whois_from_json(&body, addr, status).map_err(Error::Answer)
}

/// The raw body of one request, for the probe.
pub fn get(request: Vec<u8>) -> Result<Vec<u8>, Error> {
    let raw = exchange(request)?;
    localapi::body(&raw).map_err(Error::Answer)
}

/// Sends `request` and reads the whole response, on a thread that is cancelled if
/// tailscaled does not finish in time, so the supervisor's loop never waits longer.
fn exchange(request: Vec<u8>) -> Result<Vec<u8>, Error> {
    let (done, result) = mpsc::channel();
    let worker = thread::spawn(move || {
        let _ = done.send(talk(&request));
    });
    match result.recv_timeout(TIMEOUT) {
        Ok(answer) => {
            let _ = worker.join();
            answer
        }
        Err(_) => {
            // SAFETY: the thread handle stays open while `worker` exists; cancelling a
            // thread's pending synchronous I/O only makes its read or write fail.
            unsafe { CancelSynchronousIo(worker.as_raw_handle()) };
            // The thread now ends by itself; it holds nothing the supervisor uses.
            Err(Error::Timeout)
        }
    }
}

fn talk(request: &[u8]) -> Result<Vec<u8>, Error> {
    let mut pipe = open()?;
    check_server(&pipe)?;
    pipe.write_all(request).map_err(Error::Io)?;
    let mut response = Vec::new();
    // One byte more than allowed, so that a response too large is seen as such.
    (&mut pipe)
        .take(MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut response)
        .map_err(Error::Io)?;
    Ok(response)
}

fn open() -> Result<File, Error> {
    let mut tries = 0;
    loop {
        // Identification only: tailscaled may learn who connected but cannot act as
        // LocalSystem.
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(PIPE);
        match opened {
            Ok(pipe) => return Ok(pipe),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 20 => {
                tries += 1;
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(Error::Io(e)),
        }
    }
}

/// The process serving the pipe must run as LocalSystem from [`TAILSCALED`].
fn check_server(pipe: &File) -> Result<(), Error> {
    let mut pid = 0u32;
    // SAFETY: the pipe handle is open; `pid` is a valid out pointer.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
        return Err(Error::Server(None));
    }
    let path = process_path(pid);
    match &path {
        Some(p) if p.eq_ignore_ascii_case(TAILSCALED) && process_is_system(pid) => Ok(()),
        _ => Err(Error::Server(path)),
    }
}

/// The full Win32 path of a process's program.
pub fn process_path(pid: u32) -> Option<String> {
    // SAFETY: no pointers are passed; the handle returned, if any, is owned below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let process = owned(process).ok()?;
    let mut buffer = vec![0u16; 1024];
    let mut size = buffer.len() as u32;
    // SAFETY: the process handle is open; the buffer holds `size` UTF-16 units and
    // Windows writes at most that many, then sets `size` to the length written.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut size,
        )
    };
    if ok == 0 {
        return None;
    }
    buffer.truncate(size as usize);
    String::from_utf16(&buffer).ok()
}
