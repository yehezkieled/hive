//! The session helper's picture on Windows: desktop duplication of the input desktop,
//! NVENC or the software encoder, `VIDEO` and `RATES` to the net helper and `FEEDBACK`
//! from it (protocol.md sections 9 and 10.4). What to do when is `crate::picture`'s; this
//! only carries it out.
//!
//! Three threads:
//!
//! - **The manager** holds the [`Driver`] and, while a connection is attached, starts one
//!   worker after another.
//! - **A worker** attaches itself to the desktop that receives input now (the user's
//!   desktop, or Winlogon's for the lock screen, the sign-in screen and admin prompts),
//!   opens the capture and the encoder there and steps them until the capture is lost or
//!   the input desktop changes, then ends. Each worker is a new thread because Windows
//!   moves a thread to another desktop only while it has no windows or hooks, and one that
//!   has used the graphics card cannot be sure of that.
//! - **The feedback reader** turns `FEEDBACK` records (the net helper's, relayed by the supervisor) into commands.
//!   Anything else on that pipe breaks its contract: the pipe is not read again and no
//!   picture is sent until the session helper is started again.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use hive_desktop_media::Feedback;
use hive_desktop_media_win::{Opened, Options, Profile, open};
use hive_desktop_pipe::Deframer;
use hive_desktop_pipe::media::Feedback as FeedbackRecord;
use windows_sys::Win32::Foundation::{GENERIC_ALL, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, HDESK, OpenInputDesktop, SetThreadDesktop,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

use super::log::Log;
use super::session::desktop_name;
use super::sys::last_error;
use crate::picture::{Action, Command, Driver, Engine, Flow, Report, Stream, worst};

/// The longest one step waits for the screen, so commands are read between steps.
const LONGEST: Duration = Duration::from_millis(20);
/// How often a worker checks that the input desktop is still the one it captures.
/// Windows reports a desktop switch to the duplication as a lost capture; this catches
/// a switch it does not report.
const CHECK_DESKTOP: Duration = Duration::from_millis(250);
/// Constrained Baseline: every H.264 decoder takes it whatever profile the net helper
/// agreed in the SDP (it is a subset of Main and High), and the software encoder makes
/// nothing else. Protocol v1 has no record that tells the session helper which profile
/// was agreed.
const PROFILE: Profile = Profile::ConstrainedBaseline;

/// The session helper's ends of the media pipe.
pub struct Media {
    video: File,
    feedback: File,
}

impl Media {
    /// Takes the handles named on the command line, after checking each is a pipe and
    /// neither is the supervisor's pipe on standard input or output.
    pub fn from_handles((video, feedback): (u64, u64)) -> Result<Media, String> {
        let take = |value: u64, what: &str| -> Result<File, String> {
            let raw = usize::try_from(value).map_err(|_| format!("{what} handle out of range"))?
                as HANDLE;
            // SAFETY: no pointers; the standard handles are only read.
            let (stdin, stdout) = unsafe {
                (
                    GetStdHandle(STD_INPUT_HANDLE),
                    GetStdHandle(STD_OUTPUT_HANDLE),
                )
            };
            if raw == stdin || raw == stdout {
                return Err(format!("the {what} handle is the supervisor's pipe"));
            }
            // SAFETY: GetFileType only asks about the handle; a value that is no open
            // handle makes it fail with FILE_TYPE_UNKNOWN.
            if unsafe { GetFileType(raw) } != FILE_TYPE_PIPE {
                return Err(format!("the {what} handle is not a pipe"));
            }
            // SAFETY: the supervisor started this process with exactly this handle
            // inherited for the media pipe and named it on the command line; it is open
            // (checked above), it is not a standard handle (checked above), and nothing
            // else in this process takes ownership of it.
            Ok(File::from(unsafe { OwnedHandle::from_raw_handle(raw) }))
        };
        Ok(Media {
            video: take(video, "video")?,
            feedback: take(feedback, "feedback")?,
        })
    }
}

/// Where a worker's actions go.
struct Sinks {
    video: File,
    report: Box<dyn Fn(u64, Report) + Send + Sync>,
    log: Arc<Log>,
}

impl Sinks {
    /// Carries out what the driver asked; on a write error to the net helper, the error.
    fn flush(&self, driver: &mut Driver) -> Option<String> {
        let mut broken = None;
        while let Some(action) = driver.pop() {
            match action {
                Action::Video(bytes) => {
                    if broken.is_none()
                        && let Err(e) = (&self.video).write_all(&bytes)
                    {
                        broken = Some(format!("writing VIDEO: {e}"));
                    }
                }
                Action::Rates(bytes) => {
                    if broken.is_none()
                        && let Err(e) = (&self.video).write_all(&bytes)
                    {
                        broken = Some(format!("writing RATES: {e}"));
                    }
                }
                Action::Report(epoch, report) => (self.report)(epoch, report),
                Action::Log(line) => self.log.line(&line),
            }
        }
        broken
    }

    /// [`Sinks::flush`], and a broken pipe told to the driver.
    fn flush_all(&self, driver: &mut Driver, engine: Option<&mut dyn Engine>) -> Flow {
        match self.flush(driver) {
            None => Flow::Continue,
            Some(why) => {
                let flow = driver.command(Instant::now(), Command::MediaBroken(why), engine);
                self.flush(driver);
                flow
            }
        }
    }
}

/// The main thread's handle on the picture.
pub struct PictureThread {
    commands: Sender<Command>,
}

impl PictureThread {
    /// Starts the manager and the feedback reader. Reports go to `report` with their
    /// connection's epoch.
    pub fn start(
        media: Media,
        report: impl Fn(u64, Report) + Send + Sync + 'static,
        log: Arc<Log>,
    ) -> PictureThread {
        let (commands, inbox) = mpsc::channel();
        let feedback = commands.clone();
        let Media {
            video,
            feedback: from_net,
        } = media;
        thread::spawn(move || read_feedback(from_net, feedback));
        let sinks = Arc::new(Sinks {
            video,
            report: Box::new(report),
            log,
        });
        thread::spawn(move || manage(inbox, sinks));
        PictureThread { commands }
    }

    /// Tells the picture something; dropped when the picture has stopped for good.
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

/// What a worker hands back to the manager.
enum Next {
    /// Start another worker when one is wanted, after this long.
    Again(Duration),
    /// The main thread is gone.
    Stop,
}

fn manage(mut commands: Receiver<Command>, sinks: Arc<Sinks>) {
    let mut driver = Driver::new(Instant::now());
    let mut delay = Duration::ZERO;
    loop {
        // No connection: nothing is captured.
        while !driver.wants_engine() {
            let Ok(command) = commands.recv() else { return };
            driver.command(Instant::now(), command, None);
            sinks.flush_all(&mut driver, None);
            delay = Duration::ZERO;
        }
        // A retry's wait, still taking commands.
        let until = Instant::now() + delay;
        while driver.wants_engine() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match commands.recv_timeout(left) {
                Ok(command) => {
                    driver.command(Instant::now(), command, None);
                    sinks.flush_all(&mut driver, None);
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if !driver.wants_engine() {
            continue;
        }
        let (epoch, on) = (driver.epoch(), driver.is_on());
        let worker_sinks = Arc::clone(&sinks);
        let job = thread::spawn(move || {
            let next = work(&mut driver, &commands, &worker_sinks);
            (driver, commands, next)
        });
        match job.join() {
            Ok((d, c, next)) => {
                driver = d;
                commands = c;
                match next {
                    Next::Again(d) => delay = d,
                    Next::Stop => return,
                }
            }
            Err(_) => {
                // The driver went with the worker. Without a picture the session cannot
                // go on, so it ends; a new session starts a new helper.
                sinks.log.line("the picture worker failed: fault `encoder`");
                if on {
                    (sinks.report)(epoch, Report::Fault(hive_desktop_audit::FaultWord::Encoder));
                }
                return;
            }
        }
    }
}

/// One worker: one input desktop, one capture and encoder.
fn work(driver: &mut Driver, commands: &Receiver<Command>, sinks: &Sinks) -> Next {
    let desk = match InputDesktop::attach() {
        Ok(desk) => desk,
        Err(e) => {
            let wait = driver.open_failed(Instant::now(), &e);
            sinks.flush_all(driver, None);
            return Next::Again(wait);
        }
    };
    let options = Options {
        profile: PROFILE,
        force_software: driver.force_software(),
    };
    let opened = open(options);
    let now = Instant::now();
    let (mut engine, about): (Box<dyn Engine>, String) = match opened {
        Ok(Opened::Nvenc(capture, encoder)) => (
            Box::new(Stream::new(capture, encoder, now)),
            format!("desktop {}", desk.name),
        ),
        Ok(Opened::Software {
            capture,
            encoder,
            why,
        }) => (
            Box::new(Stream::new(capture, encoder, now)),
            match why {
                Some(why) => format!("desktop {}; NVENC not used: {why}", desk.name),
                None => format!("desktop {}; software encoder asked for", desk.name),
            },
        ),
        Err(fault) => {
            let wait = driver.open_failed(now, &format!("desktop {}: {fault:?}", desk.name));
            sinks.flush_all(driver, None);
            return Next::Again(wait);
        }
    };
    driver.install(now, &mut *engine, &about);
    if sinks.flush_all(driver, Some(&mut *engine)) != Flow::Continue {
        return Next::Again(Duration::ZERO);
    }
    let mut clock = Instant::now;
    let mut checked = Instant::now();
    loop {
        loop {
            match commands.try_recv() {
                Ok(command) => {
                    let flow = driver.command(Instant::now(), command, Some(&mut *engine));
                    let flow = worst(flow, sinks.flush_all(driver, Some(&mut *engine)));
                    if let Some(next) = next(flow) {
                        return next;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Next::Stop,
            }
        }
        let result = engine.step(&mut clock, LONGEST);
        let now = Instant::now();
        let mut flow = driver.after_step(now, result, &mut *engine);
        driver.tick(now, &mut *engine);
        flow = worst(flow, sinks.flush_all(driver, Some(&mut *engine)));
        if flow == Flow::Continue && now >= checked + CHECK_DESKTOP {
            checked = now;
            if let Some(other) = desk.moved() {
                sinks.log.line(&format!(
                    "input desktop is now {other}, not {}: reopening",
                    desk.name
                ));
                flow = Flow::Reopen(Duration::ZERO);
            }
        }
        if let Some(next) = next(flow) {
            // The engine goes before the desktop it was opened on.
            drop(engine);
            drop(desk);
            return next;
        }
    }
}

fn next(flow: Flow) -> Option<Next> {
    match flow {
        Flow::Continue => None,
        Flow::Reopen(wait) => Some(Next::Again(wait)),
        // The manager opens nothing until a connection wants it.
        Flow::Close => Some(Next::Again(Duration::ZERO)),
    }
}

/// This thread, attached to the desktop that receives input.
struct InputDesktop {
    desk: HDESK,
    before: HDESK,
    name: String,
}

impl InputDesktop {
    fn attach() -> Result<InputDesktop, String> {
        // SAFETY: no pointers; the returned handle is closed on every path below or kept
        // and closed on drop.
        let desk = unsafe { OpenInputDesktop(0, 0, GENERIC_ALL) };
        if desk.is_null() {
            return Err(format!("OpenInputDesktop: {}", last_error()));
        }
        let name = desktop_name(desk);
        // SAFETY: no pointers; a thread's desktop handle needs no closing.
        let before = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        // SAFETY: `desk` is open; this thread is new and owns no windows or hooks.
        if unsafe { SetThreadDesktop(desk) } == 0 {
            let e = last_error();
            // SAFETY: the handle is ours and not the thread's.
            unsafe { CloseDesktop(desk) };
            return Err(format!("SetThreadDesktop({name}): {e}"));
        }
        Ok(InputDesktop { desk, before, name })
    }

    /// The input desktop's name when it is no longer this one.
    fn moved(&self) -> Option<String> {
        // SAFETY: no pointers; the handle is closed below.
        let now = unsafe { OpenInputDesktop(0, 0, GENERIC_ALL) };
        if now.is_null() {
            // Cannot tell; the capture reports a switch it sees.
            return None;
        }
        let name = desktop_name(now);
        // SAFETY: the handle was just opened here and is not the thread's.
        unsafe { CloseDesktop(now) };
        (!name.is_empty() && !name.eq_ignore_ascii_case(&self.name)).then_some(name)
    }
}

impl Drop for InputDesktop {
    fn drop(&mut self) {
        // SAFETY: both handles are desktops of this window station; the thread goes back
        // to the one it started on so the handle it held can be closed. Should Windows
        // refuse (the thread has a window after all), the close fails harmlessly and the
        // handle is freed when the process ends.
        unsafe {
            if !self.before.is_null() {
                SetThreadDesktop(self.before);
            }
            CloseDesktop(self.desk);
        }
    }
}

/// Reads `FEEDBACK` records until the pipe ends or breaks its contract.
fn read_feedback(mut pipe: File, commands: Sender<Command>) {
    // A pipe that only ever carries FEEDBACK: no frame is longer than one.
    let longest = FeedbackRecord {
        kbps: 0,
        rtt_ms: 0,
        loss_permille: 0,
        queued_ms: 0,
        keyframe: false,
        padding: false,
    }
    .encode()
    .len()
        - 4;
    let mut deframer = Deframer::new(longest);
    let mut buffer = [0u8; 512];
    let why = loop {
        let n = match pipe.read(&mut buffer) {
            Ok(0) => break "the net helper closed the FEEDBACK pipe".to_string(),
            Ok(n) => n,
            Err(e) => break format!("reading FEEDBACK: {e}"),
        };
        deframer.push(&buffer[..n]);
        let bad = loop {
            match deframer.next_frame() {
                Ok(Some(frame)) => match FeedbackRecord::decode(&frame) {
                    Ok(f) => {
                        let feedback = Feedback {
                            kbps: f.kbps,
                            rtt_ms: f.rtt_ms,
                            loss_permille: f.loss_permille,
                            queue_ms: f.queued_ms,
                            keyframe: f.keyframe,
                            padding: f.padding,
                        };
                        if commands.send(Command::Feedback(feedback)).is_err() {
                            return;
                        }
                    }
                    Err(e) => break Some(format!("a record that is not FEEDBACK: {e}")),
                },
                Ok(None) => break None,
                Err(e) => break Some(format!("a frame that breaks the pipe's contract: {e}")),
            }
        };
        if let Some(bad) = bad {
            break bad;
        }
    };
    let _ = commands.send(Command::MediaBroken(why));
}
