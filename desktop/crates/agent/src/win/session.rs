//! `hive-desktop.exe session-helper`: LocalSystem, in the session that owns the screen,
//! started by the supervisor with two pipes as standard input and output (protocol.md
//! sections 4.6, 8.6, 10.1 and 10.6).
//!
//! It follows the input desktop (the user's desktop, the lock and sign-in screen, the
//! secure desktop of admin prompts), injects input there, starts tile actions with the
//! signed-in user's token, and locks the PC at the end. Which input applies, what the
//! client is told and when to lock are decided by `hive-desktop-session`.
//!
//! The picture runs on its own threads (`super::picture`) while a connection is attached:
//! it captures the primary display of the input desktop, sends `VIDEO` to the net helper
//! over the media pipe named on the command line, and hands back `SCREEN`'s picture
//! figures and the pointer's messages, which go out from here. Without a media pipe the
//! helper runs without a picture. Positions, sizes and input all refer to the primary
//! display, the one captured.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hive_desktop_pipe::session::{Command, FromSession, ToSession};
use hive_desktop_pipe::{CONTROL_FRAME_MAX, Deframer};
use hive_desktop_session::{Desk, Launch, Next, Op, Picture, Platform, SessionHelper, TouchOp};
use hive_desktop_wire::msg::{Button, Desktop, Path, caps};
use windows_sys::Win32::Foundation::{GENERIC_ALL, HANDLE, POINT};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::Power::{ES_DISPLAY_REQUIRED, SetThreadExecutionState};
use windows_sys::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSQueryUserToken};
use windows_sys::Win32::System::Shutdown::LockWorkStation;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, GetCurrentProcessId};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
};
use windows_sys::Win32::UI::Input::Pointer::{
    InitializeTouchInjection, InjectTouchInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
    POINTER_FLAGS, POINTER_TOUCH_INFO, TOUCH_FEEDBACK_DEFAULT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetSystemMetrics, IsIconic, PT_TOUCH, SM_CXSCREEN, SM_CYSCREEN, SW_RESTORE,
    SetForegroundWindow, ShowWindow, XBUTTON1, XBUTTON2,
};

use super::helper::{Spawn, create_process};
use super::log::Log;
use super::picture::{Media, PictureThread};
use super::sys::{owned, running_as_system, wide};
use crate::elevate::runas_arguments;
use crate::picture::{Command as PictureCommand, Report};

/// Touch contacts Windows is asked to accept at once.
const TOUCH_CONTACTS: u32 = 10;
/// How often the input desktop is checked.
const FOLLOW_EVERY: Duration = Duration::from_millis(250);

enum In {
    Record(ToSession),
    Bad,
    Gone,
    /// From the picture: something for the connection of this epoch.
    Picture(u64, Report),
}

/// Runs the session helper until the supervisor ends it or goes away. `media` holds the
/// inherited handles of its media pipe (protocol.md 10.4): `VIDEO` and `RATES` are
/// written to the first, `FEEDBACK` read from the second.
pub fn run(media: Option<(u64, u64)>) -> i32 {
    // 10.2: a role refuses to run when started any other way than by its starter.
    if !running_as_system() {
        eprintln!("hive-desktop: `session-helper` is started by the HiveDesktop service only");
        return 1;
    }
    // SAFETY: no pointers; sizes and positions are then in physical pixels, as desktop
    // duplication gives them.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let log = Arc::new(Log::open());
    log.line(&format!(
        "session helper {} started",
        env!("CARGO_PKG_VERSION")
    ));

    let (records, inbox) = mpsc::channel();
    let picture = match media.map(Media::from_handles) {
        Some(Ok(media)) => {
            let reports = records.clone();
            Some(PictureThread::start(
                media,
                move |epoch, report| {
                    let _ = reports.send(In::Picture(epoch, report));
                },
                Arc::clone(&log),
            ))
        }
        Some(Err(e)) => {
            log.line(&format!("media pipe not usable: {e}; no picture"));
            None
        }
        None => {
            log.line("no media pipe on the command line; no picture");
            None
        }
    };
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut deframer = Deframer::new(CONTROL_FRAME_MAX);
        let mut buffer = vec![0u8; 16 * 1024];
        while let Ok(n) = input.read(&mut buffer) {
            if n == 0 {
                break;
            }
            deframer.push(&buffer[..n]);
            loop {
                let item = match deframer.next_frame() {
                    Ok(Some(frame)) => match ToSession::decode(&frame) {
                        Ok(record) => In::Record(record),
                        Err(_) => In::Bad,
                    },
                    Ok(None) => break,
                    Err(_) => {
                        // A broken length: nothing after it can be trusted.
                        let _ = records.send(In::Bad);
                        let _ = records.send(In::Gone);
                        return;
                    }
                };
                if records.send(item).is_err() {
                    return;
                }
            }
        }
        let _ = records.send(In::Gone);
    });

    let mut desk = WinDesk::new(picture, log);
    let (desktop, size) = desk.follow(true).unwrap_or((Desktop::Lock, desk.size));
    let mut helper = SessionHelper::new(Platform {
        desktop,
        size,
        caps: caps::TOUCH | caps::TEXT,
        layout: keyboard_layout(),
    });
    let mut last_follow = Instant::now();
    loop {
        let now = unix_ms();
        match inbox.recv_timeout(Duration::from_millis(50)) {
            Ok(In::Record(record)) => {
                desk.note(&record);
                let locked = match record {
                    ToSession::Locked(l) => Some(l),
                    _ => None,
                };
                if helper.on_record(now, record, &mut desk) == Next::Exit {
                    return 0;
                }
                if let Some(l) = locked {
                    desk.locked = l;
                    if let Some((d, s)) = desk.follow(true) {
                        helper.screen_changed(now, d, s, &mut desk);
                    }
                }
            }
            Ok(In::Bad) => {
                desk.log
                    .line("a record from the supervisor did not decode: REJECT");
                desk.send(FromSession::Reject);
            }
            Ok(In::Picture(epoch, report)) => {
                if desk.picture_on && epoch == desk.epoch {
                    match report {
                        Report::Figures { encoded, rung, fps } => {
                            helper.set_picture(now, Picture { encoded, rung, fps }, &mut desk)
                        }
                        Report::Ctl(message) => {
                            if let Ok(bytes) = message.encode() {
                                desk.send(FromSession::Out(bytes));
                            }
                        }
                        Report::Fault(word) => desk.send(FromSession::Fault(word)),
                    }
                }
            }
            Ok(In::Gone) | Err(RecvTimeoutError::Disconnected) => {
                desk.log
                    .line("the supervisor's pipe closed: letting go and locking");
                helper.supervisor_gone(&mut desk);
                return 0;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if last_follow.elapsed() >= FOLLOW_EVERY {
            last_follow = Instant::now();
            if let Some((d, s)) = desk.follow(false) {
                helper.screen_changed(unix_ms(), d, s, &mut desk);
            }
        }
        helper.tick(unix_ms(), &mut desk);
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn keyboard_layout() -> u32 {
    // SAFETY: thread id 0 means the calling thread; no pointers.
    unsafe { GetKeyboardLayout(0) as usize as u32 }
}

/// The primary display's size in physical pixels: the display the picture shows (its
/// top-left corner is the desktop's origin), so input lands where the picture says.
fn primary_display() -> (u16, u16) {
    // SAFETY: GetSystemMetrics takes an index and returns a number.
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let clamp = |v: i32| v.clamp(0, i32::from(u16::MAX)) as u16;
    (clamp(w), clamp(h))
}

/// Windows, as the session helper's core needs it.
struct WinDesk {
    desk: HDESK,
    name: String,
    /// What the supervisor last said of the lock (from Windows' own notification).
    locked: bool,
    /// The primary display's size.
    size: (u16, u16),
    shown: Option<(Desktop, (u16, u16))>,
    touch_ready: bool,
    /// Held touch contacts: the client's contact number, its Windows pointer id, where.
    contacts: BTreeMap<u8, (u32, POINT)>,
    /// The picture's threads, when there is a media pipe.
    picture: Option<PictureThread>,
    /// Whether the picture is on (a connection is attached).
    picture_on: bool,
    /// Counts the picture's starts, as the picture counts its connections: a report for
    /// an earlier one is dropped.
    epoch: u64,
    log: Arc<Log>,
}

impl WinDesk {
    fn new(picture: Option<PictureThread>, log: Arc<Log>) -> WinDesk {
        WinDesk {
            desk: null_mut(),
            name: String::new(),
            locked: false,
            size: primary_display(),
            shown: None,
            touch_ready: false,
            contacts: BTreeMap::new(),
            picture,
            picture_on: false,
            epoch: 0,
            log,
        }
    }

    /// A log line for the supervisor's records that change what happens; never for
    /// input, which is not logged.
    fn note(&self, record: &ToSession) {
        let line = match record {
            ToSession::Start(s) => format!("START: first gen {}", s.first_gen),
            ToSession::Attached => "ATTACHED".into(),
            ToSession::Detached => "DETACHED".into(),
            ToSession::Path(p) => format!("PATH {p}"),
            ToSession::Locked(l) => format!("LOCKED {}", u8::from(*l)),
            ToSession::Sas => "SAS".into(),
            ToSession::End(reason) => format!("END ({reason:?}): letting go and locking"),
            ToSession::Input { .. } | ToSession::SecureUntil(_) => return,
        };
        self.log.line(&line);
    }

    fn tell_picture(&self, command: PictureCommand) {
        if let Some(p) = &self.picture {
            p.send(command);
        }
    }

    /// Moves this thread to the desktop that receives input now, and says what it shows
    /// when that changed (or always, with `force`).
    fn follow(&mut self, force: bool) -> Option<(Desktop, (u16, u16))> {
        // SAFETY: no pointers; the returned handle is closed below or kept in `self.desk`
        // and closed when replaced or dropped.
        let desk = unsafe { OpenInputDesktop(0, 0, GENERIC_ALL) };
        if !desk.is_null() {
            let name = desktop_name(desk);
            if name != self.name {
                // SAFETY: `desk` is open; the thread owns no windows or hooks, so it may
                // change desktop.
                if unsafe { SetThreadDesktop(desk) } != 0 {
                    if !self.desk.is_null() {
                        // SAFETY: the old handle was ours and is no longer the thread's.
                        unsafe { CloseDesktop(self.desk) };
                    }
                    self.desk = desk;
                    self.name = name;
                } else {
                    // SAFETY: the handle is ours and was not kept.
                    unsafe { CloseDesktop(desk) };
                }
            } else {
                // SAFETY: the same desktop as the one held; this copy is not needed.
                unsafe { CloseDesktop(desk) };
            }
        }
        self.size = primary_display();
        let desktop = if self.name.eq_ignore_ascii_case("Default") && !self.locked {
            Desktop::User
        } else if self.locked {
            Desktop::Lock
        } else {
            // Winlogon's desktop while unlocked: an admin prompt or Ctrl+Alt+Del.
            Desktop::Secure
        };
        let now = (desktop, self.size);
        if force || self.shown != Some(now) {
            if self.shown.is_none_or(|(d, _)| d != desktop) {
                self.tell_picture(PictureCommand::Desktop(desktop));
            }
            if self.shown != Some(now) {
                self.log.line(&format!(
                    "input desktop {} ({desktop:?}), {}x{}",
                    self.name, self.size.0, self.size.1
                ));
            }
            self.shown = Some(now);
            return Some(now);
        }
        None
    }

    fn send_input(&self, inputs: &[INPUT]) {
        if inputs.is_empty() {
            return;
        }
        // SAFETY: `inputs` is a valid slice of INPUT, its length and element size given.
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<INPUT>() as i32,
            )
        };
    }

    fn absolute(&self, x: u32, y: u32) -> INPUT {
        let w = u64::from(self.size.0.max(2) - 1);
        let h = u64::from(self.size.1.max(2) - 1);
        let nx = (u64::from(x).min(w) * 65_535 / w) as i32;
        let ny = (u64::from(y).min(h) * 65_535 / h) as i32;
        // Without MOUSEEVENTF_VIRTUALDESK, 0 to 65535 spans the primary display.
        mouse(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE)
    }

    fn touch(&mut self, contact: u8, op: TouchOp, x: u32, y: u32) {
        if !self.touch_ready {
            // SAFETY: no pointers.
            self.touch_ready =
                unsafe { InitializeTouchInjection(TOUCH_CONTACTS, TOUCH_FEEDBACK_DEFAULT) } != 0;
            if !self.touch_ready {
                return;
            }
        }
        // The primary display's top-left corner is the desktop's origin.
        let at = POINT {
            x: x.min(i32::MAX as u32) as i32,
            y: y.min(i32::MAX as u32) as i32,
        };
        let flags: POINTER_FLAGS = match op {
            TouchOp::Down => {
                if self.contacts.contains_key(&contact) {
                    return;
                }
                let used: Vec<u32> = self.contacts.values().map(|c| c.0).collect();
                let Some(id) = (0..TOUCH_CONTACTS).find(|i| !used.contains(i)) else {
                    return;
                };
                self.contacts.insert(contact, (id, at));
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT
            }
            TouchOp::Move => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            TouchOp::Up => POINTER_FLAG_UP,
            TouchOp::Cancel => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
        };
        let Some(&(id, _)) = self.contacts.get(&contact) else {
            return;
        };
        if matches!(op, TouchOp::Move) {
            self.contacts.insert(contact, (id, at));
        }
        // Every held contact goes in each frame: this one with its change, the others
        // where they are.
        let frame: Vec<POINTER_TOUCH_INFO> = self
            .contacts
            .iter()
            .map(|(c, (pid, p))| {
                let (f, p) = if *c == contact {
                    (flags, at)
                } else {
                    (
                        POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                        *p,
                    )
                };
                let mut info = POINTER_TOUCH_INFO::default();
                info.pointerInfo.pointerType = PT_TOUCH;
                info.pointerInfo.pointerId = *pid;
                info.pointerInfo.pointerFlags = f;
                info.pointerInfo.ptPixelLocation = p;
                info
            })
            .collect();
        // SAFETY: `frame` is a valid slice of POINTER_TOUCH_INFO whose length is given.
        unsafe { InjectTouchInput(frame.len() as u32, frame.as_ptr()) };
        if matches!(op, TouchOp::Up | TouchOp::Cancel) {
            self.contacts.remove(&contact);
        }
    }

    fn user_token(&self) -> Option<std::os::windows::io::OwnedHandle> {
        let mut session = 0u32;
        // SAFETY: `session` is an out pointer.
        if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
            return None;
        }
        let mut token: HANDLE = null_mut();
        // SAFETY: `token` is an out pointer; LocalSystem holds SeTcbPrivilege, which the
        // call needs. It fails when no one is signed in to the session.
        if unsafe { WTSQueryUserToken(session, &mut token) } == 0 {
            return None;
        }
        owned(token).ok()
    }
}

impl Drop for WinDesk {
    fn drop(&mut self) {
        if !self.desk.is_null() {
            // SAFETY: the handle is ours; closing it while it is the thread's desktop is
            // refused by Windows and harmless.
            unsafe { CloseDesktop(self.desk) };
        }
    }
}

/// A desktop's name: `Default` for the user's, `Winlogon` for the lock screen, the
/// sign-in screen and admin prompts.
pub(super) fn desktop_name(desk: HDESK) -> String {
    let mut name = [0u16; 128];
    let mut needed = 0u32;
    // SAFETY: the buffer is 256 bytes and its size is given; Windows writes at most that.
    let ok = unsafe {
        GetUserObjectInformationW(
            desk,
            UOI_NAME,
            name.as_mut_ptr() as *mut c_void,
            size_of_val(&name) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..end])
}

fn key(scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

impl Desk for WinDesk {
    fn inject(&mut self, op: Op) {
        match op {
            Op::Key {
                scancode,
                extended,
                down,
            } => {
                let mut flags = KEYEVENTF_SCANCODE;
                if extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                self.send_input(&[key(u16::from(scancode), flags)]);
            }
            Op::Char(c) => {
                let mut units = [0u16; 2];
                let inputs: Vec<INPUT> = c
                    .encode_utf16(&mut units)
                    .iter()
                    .flat_map(|u| {
                        [
                            key(*u, KEYEVENTF_UNICODE),
                            key(*u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
                        ]
                    })
                    .collect();
                self.send_input(&inputs);
            }
            Op::Move { x, y } => self.send_input(&[self.absolute(x, y)]),
            Op::Button { button, down, at } => {
                let (flags, data) = match (button, down) {
                    (Button::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (Button::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (Button::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (Button::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (Button::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (Button::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (Button::Back, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
                    (Button::Back, false) => (MOUSEEVENTF_XUP, XBUTTON1),
                    (Button::Forward, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
                    (Button::Forward, false) => (MOUSEEVENTF_XUP, XBUTTON2),
                };
                let mut inputs = Vec::with_capacity(2);
                if let Some((x, y)) = at {
                    inputs.push(self.absolute(x, y));
                }
                inputs.push(mouse(0, 0, u32::from(data), flags));
                self.send_input(&inputs);
            }
            Op::Wheel { dx, dy, x, y } => {
                let mut inputs = vec![self.absolute(x, y)];
                if dy != 0 {
                    inputs.push(mouse(0, 0, i32::from(dy) as u32, MOUSEEVENTF_WHEEL));
                }
                if dx != 0 {
                    inputs.push(mouse(0, 0, i32::from(dx) as u32, MOUSEEVENTF_HWHEEL));
                }
                self.send_input(&inputs);
            }
            Op::Touch { contact, op, x, y } => self.touch(contact, op, x, y),
        }
    }

    fn lock(&mut self) {
        // SAFETY: no arguments. Windows locks the session this process runs in.
        unsafe { LockWorkStation() };
    }

    fn wake_display(&mut self) {
        // SAFETY: no pointers. A display-required request and a mouse move of nothing
        // wake a sleeping display without moving the pointer.
        unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) };
        self.send_input(&[mouse(0, 0, 0, MOUSEEVENTF_MOVE)]);
    }

    fn launch(&mut self, command: &Command) -> Launch {
        let Some(token) = self.user_token() else {
            return Launch::Failed;
        };
        let (program, command_line) = if command.elevate {
            // Windows' own "run as administrator" verb, so Windows shows its own prompt.
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let shell = format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe");
            let line = format!(
                "\"{shell}\" {}",
                runas_arguments(&command.program, &command.args)
            );
            (shell, line)
        } else {
            let line = if command.args.is_empty() {
                format!("\"{}\"", command.program)
            } else {
                format!("\"{}\" {}", command.program, command.args)
            };
            (command.program.clone(), line)
        };
        let mut environment: *mut c_void = null_mut();
        // SAFETY: the token is the signed-in user's and open; `environment` is an out
        // pointer, freed below with DestroyEnvironmentBlock.
        let made = unsafe { CreateEnvironmentBlock(&mut environment, token.as_raw_handle(), 0) };
        let started = create_process(Spawn {
            token: token.as_raw_handle(),
            program: &program,
            command_line,
            stdio: None,
            environment: if made != 0 {
                environment
            } else {
                std::ptr::null()
            },
            flags: if command.elevate { CREATE_NO_WINDOW } else { 0 },
        });
        if made != 0 {
            // SAFETY: the block came from CreateEnvironmentBlock and is freed once.
            unsafe { DestroyEnvironmentBlock(environment) };
        }
        match started {
            Ok(_) => Launch::Started,
            Err(_) => Launch::Failed,
        }
    }

    fn bring_to_front(&mut self, title: &str) -> bool {
        let title = wide(title);
        // SAFETY: a null class matches any; `title` is NUL-terminated and outlives the
        // call.
        let window = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if window.is_null() {
            return false;
        }
        // SAFETY: `window` is a window handle Windows just returned; these calls only
        // change its show state and the foreground.
        unsafe {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            }
            SetForegroundWindow(window) != 0
        }
    }

    fn sas(&mut self) {
        // Ctrl+Alt+Del is open point 14: nothing is sent. The SAS capability bit is not
        // set, so the client does not offer it.
    }

    fn picture(&mut self, on: bool) {
        if on == self.picture_on {
            return;
        }
        self.picture_on = on;
        if on {
            self.epoch += 1;
            self.tell_picture(PictureCommand::On);
        } else {
            self.tell_picture(PictureCommand::Off);
        }
    }

    fn path(&mut self, path: u8) {
        self.tell_picture(PictureCommand::Path(
            Path::from_u8(path).unwrap_or(Path::Unknown),
        ));
    }

    fn send(&mut self, record: FromSession) {
        match &record {
            FromSession::TileDone { tile, arg, result } => self
                .log
                .line(&format!("tile {tile} (arg {arg}): result {result}")),
            FromSession::Fault(word) => self.log.line(&format!("FAULT {}", word.word())),
            FromSession::Reject => self.log.line("REJECT: a message broke a rule of section 8"),
            FromSession::LockDone => self.log.line("lock asked of Windows"),
            _ => {}
        }
        if let Ok(bytes) = record.encode() {
            let mut out = io::stdout().lock();
            let _ = out.write_all(&bytes).and_then(|()| out.flush());
        }
    }
}
