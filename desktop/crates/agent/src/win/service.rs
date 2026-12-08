//! The `HiveDesktop` service (protocol.md section 10.5): LocalSystem, session 0. It reads
//! the files, builds the supervisor, and feeds it Windows' events one at a time on one
//! thread: service controls, session changes, the raised console's requests, the session
//! helper's records and exits, and a tick.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hive_desktop_audit::{AuditLog, Event, FaultWord};
use hive_desktop_keys::IdentityKey;
use hive_desktop_pipe::console::{Reply, Request};
use hive_desktop_pipe::net::FromNet;
use hive_desktop_pipe::session::FromSession;
use hive_desktop_supervisor::files::{Settings, devices_from_json, status_json};
use hive_desktop_supervisor::{Boot, Now, State, Supervisor, WebAuthnCheck};
use windows_sys::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR};
use windows_sys::Win32::System::RemoteDesktop::WTSSESSION_NOTIFICATION;
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SESSIONCHANGE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{WTS_SESSION_LOCK, WTS_SESSION_UNLOCK};

use super::eventlog::{Coarse, EventLog};
use super::files::{open_audit_log, write_atomic};
use super::host::WinHost;
use super::sys::{console_session, session_locked, wide};
use crate::paths;

/// What happens, in the order it happens.
pub enum Ev {
    /// A user-defined service control code, 128 to 255.
    Control(u32),
    /// Stop or shutdown.
    Stop,
    /// A session-change notification: its event and session.
    SessionChange(u32, u32),
    /// A raised-console request, whether it came from the PC's own console, and where the
    /// reply goes.
    Console(Request, bool, Sender<Reply>),
    /// A record from the session helper of this generation.
    Session(u64, FromSession),
    /// The session helper of this generation exited or misbehaved.
    SessionExit(u64),
    /// A record from the net helper of this generation.
    Net(u64, FromNet),
    /// The net helper of this generation exited or misbehaved.
    NetExit(u64),
}

static EVENTS: OnceLock<Sender<Ev>> = OnceLock::new();

/// How long a stop waits for a session's lock to be confirmed before it gives up.
const STOP_WAIT: Duration = Duration::from_secs(12);
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// `hive-desktop.exe service`: hands the thread to the service control manager, which
/// refuses unless Windows started the program as the service.
pub fn run() -> i32 {
    let mut name = wide(paths::SERVICE);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the table ends with the null entry the call requires; `name` outlives the
    // call, which returns only when the service has stopped.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        eprintln!("hive-desktop: `service` is started by Windows as the HiveDesktop service only");
        return 1;
    }
    0
}

/// Windows' control handler: posts what came and returns at once.
unsafe extern "system" fn handler(
    control: u32,
    event_type: u32,
    event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    let Some(events) = EVENTS.get() else {
        return ERROR_CALL_NOT_IMPLEMENTED;
    };
    let event = match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => Ev::Stop,
        SERVICE_CONTROL_INTERROGATE => return NO_ERROR,
        SERVICE_CONTROL_SESSIONCHANGE => {
            let session = if event_data.is_null() {
                u32::MAX
            } else {
                // SAFETY: for SERVICE_CONTROL_SESSIONCHANGE Windows passes a
                // WTSSESSION_NOTIFICATION, valid for the duration of this call.
                unsafe { (*(event_data as *const WTSSESSION_NOTIFICATION)).dwSessionId }
            };
            Ev::SessionChange(event_type, session)
        }
        128..=255 => Ev::Control(control),
        _ => return ERROR_CALL_NOT_IMPLEMENTED,
    };
    let _ = events.send(event);
    NO_ERROR
}

struct Reporter {
    handle: SERVICE_STATUS_HANDLE,
    checkpoint: u32,
}

impl Reporter {
    fn report(&mut self, state: SERVICE_STATUS_CURRENT_STATE, accepts: u32, wait_ms: u32) {
        let pending = state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING;
        self.checkpoint = if pending { self.checkpoint + 1 } else { 0 };
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: accepts,
            dwWin32ExitCode: NO_ERROR,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: self.checkpoint,
            dwWaitHint: wait_ms,
        };
        // SAFETY: the handle came from RegisterServiceCtrlHandlerExW and stays valid until
        // SERVICE_STOPPED is reported; `status` is read during the call only.
        unsafe { SetServiceStatus(self.handle, &status) };
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut windows_sys::core::PWSTR) {
    let (sender, events) = mpsc::channel();
    if EVENTS.set(sender.clone()).is_err() {
        return;
    }
    let name = wide(paths::SERVICE);
    // SAFETY: `name` is NUL-terminated; the handler is a plain function that touches only
    // the channel in EVENTS; no context is passed.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(handler), std::ptr::null()) };
    if handle.is_null() {
        return;
    }
    let mut reporter = Reporter {
        handle,
        checkpoint: 0,
    };
    reporter.report(SERVICE_START_PENDING, 0, 5_000);
    serve(&mut reporter, sender, events);
    reporter.report(SERVICE_STOPPED, 0, 0);
}

struct Clock(Instant);

impl Clock {
    fn now(&self) -> Now {
        Now {
            mono_ms: self.0.elapsed().as_millis() as u64,
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        }
    }
}

fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

/// Reads everything the supervisor starts from. Any error is a `settings` fault: the
/// agent does not run on a guess.
fn boot(locked: bool, console: bool) -> Result<Boot<WebAuthnCheck>, String> {
    let settings = Settings::from_json(&read(paths::SETTINGS)?).map_err(|e| e.to_string())?;
    let devices = match std::fs::read_to_string(paths::DEVICES) {
        Ok(text) => devices_from_json(&text).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("{}: {e}", paths::DEVICES)),
    };
    let identity = crate::paths::key_from_text(&read(paths::IDENTITY_KEY)?)?;
    let identity = IdentityKey::from_bytes(&identity).map_err(|e| e.to_string())?;
    let pairing = crate::paths::key_from_text(&read(paths::PAIRING_KEY)?)?;
    Ok(Boot {
        settings,
        identity,
        pairing,
        passkeys: WebAuthnCheck,
        devices,
        // Only a marker that is known to be absent means "not off": one that cannot be
        // looked at is taken as set (4.1).
        off: !matches!(
            std::path::Path::new(paths::OFF_MARKER).try_exists(),
            Ok(false)
        ),
        locked,
        console,
        version: VERSION,
    })
}

fn serve(reporter: &mut Reporter, sender: Sender<Ev>, events: Receiver<Ev>) {
    let clock = Clock(Instant::now());
    let mut console = console_session();
    let locked = console.is_some_and(session_locked);
    // Without its files or its audit log the agent does not run (12.4). The log's access
    // rule names the captain's account, which the settings give.
    // The raised console's pipe is made before anything else is decided: an agent that
    // cannot be turned off at the PC faults and does not arm (10.2).
    let pipe = super::console::create().ok();
    let boot = boot(locked, pipe.is_some()).ok();
    let audit = boot
        .as_ref()
        .and_then(|boot| open_audit_log(&boot.settings.owner_sid).ok())
        .map(|file| AuditLog::new(file, Coarse(EventLog::open()), VERSION));
    let (boot, audit) = match (boot, audit) {
        (Some(boot), Some(audit)) => (boot, audit),
        (_, audit) => return serve_broken(reporter, &clock, audit, &events),
    };
    let mut host = WinHost::new(sender.clone(), audit, boot.settings.desk);
    let mut sup = Supervisor::new(clock.now(), boot, &mut host);
    if console.is_none() {
        sup.screen_owner(clock.now(), false, &mut host);
    }
    if let Some(pipe) = pipe {
        super::console::serve(pipe, sender);
    }
    reporter.report(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE,
        0,
    );

    let tick = Duration::from_millis(500);
    loop {
        match events.recv_timeout(tick) {
            Ok(Ev::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(event) => handle(event, &clock, &mut sup, &mut host, &mut console),
            Err(RecvTimeoutError::Timeout) => {}
        }
        sup.tick(clock.now(), &mut host);
    }

    // Stopping: a live session ends with reason 8 and its lock is awaited.
    reporter.report(SERVICE_STOP_PENDING, 0, STOP_WAIT.as_millis() as u32);
    sup.stopping(clock.now(), &mut host);
    let deadline = Instant::now() + STOP_WAIT;
    while !sup.settled() && Instant::now() < deadline {
        if let Ok(event) = events.recv_timeout(tick)
            && matches!(
                event,
                Ev::SessionChange(..) | Ev::Session(..) | Ev::SessionExit(_)
            )
        {
            handle(event, &clock, &mut sup, &mut host, &mut console);
        }
        sup.tick(clock.now(), &mut host);
        reporter.report(SERVICE_STOP_PENDING, 0, STOP_WAIT.as_millis() as u32);
    }
    sup.stopped(clock.now(), &mut host);
}

fn handle(
    event: Ev,
    clock: &Clock,
    sup: &mut Supervisor<WebAuthnCheck>,
    host: &mut WinHost,
    console: &mut Option<u32>,
) {
    let now = clock.now();
    match event {
        Ev::Stop => {}
        Ev::Control(code) => sup.control(now, code, host),
        Ev::SessionChange(change, session) => {
            if !screen_changed_hands(now, sup, host, console) && Some(session) == *console {
                match change {
                    WTS_SESSION_LOCK => sup.locked(now, true, host),
                    WTS_SESSION_UNLOCK => sup.locked(now, false, host),
                    _ => {}
                }
            }
        }
        Ev::Console(request, at_console, reply) => {
            let _ = reply.send(sup.console(now, request, at_console, host));
        }
        Ev::Session(generation, record) => {
            if host.is_session(generation) {
                sup.from_session(now, record, host);
            }
        }
        Ev::SessionExit(generation) => {
            // Windows ends the helper with its session, and may say so before it says
            // the screen changed hands: the supervisor hears of the screen first (4.6).
            screen_changed_hands(now, sup, host, console);
            if host.is_session(generation) {
                host.forget_session();
                sup.session_helper_exited(now, host);
            }
        }
        Ev::Net(generation, record) => {
            if host.is_net(generation) {
                sup.from_net(now, record, host);
            }
        }
        Ev::NetExit(generation) => {
            if host.is_net(generation) {
                super::diag::line("service", "net helper exited");
                host.forget_net();
                sup.net_helper_exited(now, host);
            }
        }
    }
}

/// Tells the supervisor when the session that owns the screen is not the one it was:
/// first that no one owns it, then, if someone does now, whether that session is locked
/// and that it owns it. Whether it changed.
fn screen_changed_hands(
    now: Now,
    sup: &mut Supervisor<WebAuthnCheck>,
    host: &mut WinHost,
    console: &mut Option<u32>,
) -> bool {
    let current = console_session();
    if current == *console {
        return false;
    }
    *console = current;
    sup.screen_owner(now, false, host);
    if let Some(owner) = current {
        sup.locked(now, session_locked(owner), host);
        sup.screen_owner(now, true, host);
    }
    true
}

/// The files could not be read, or the audit log could not be opened: say `fault` with the word `settings`, log it, and do
/// nothing else until stopped. Arming, the console and everything else are ignored.
fn serve_broken(
    reporter: &mut Reporter,
    clock: &Clock,
    mut audit: Option<AuditLog<std::fs::File, Coarse>>,
    events: &Receiver<Ev>,
) {
    let now = clock.now();
    let status = status_json(
        State::Fault,
        now.unix_ms / 1000,
        None,
        FaultWord::Settings.word(),
        VERSION,
    );
    let _ = write_atomic(
        paths::STATUS,
        status.as_bytes(),
        hive_desktop_audit::acl::PUBLIC,
    );
    if let Some(log) = &mut audit {
        let _ = log.write(now.unix_ms, &Event::ServiceStart);
        let _ = log.write(now.unix_ms, &Event::Fault(FaultWord::Settings));
    }
    reporter.report(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        0,
    );
    while !matches!(events.recv(), Ok(Ev::Stop) | Err(_)) {}
    if let Some(log) = &mut audit {
        let _ = log.write(clock.now().unix_ms, &Event::ServiceStop);
    }
}
