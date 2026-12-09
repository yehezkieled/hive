//! The session helper's picture, without Windows (protocol.md sections 8.5, 9 and 10.4;
//! ladder.md).
//!
//! The rules of the picture itself (the ladder, key frames, the newest frame only, the
//! pointer's shapes) are `hive-desktop-media`'s [`Picture`]. This module is what sits
//! around it in the session helper, and decides what the Windows layer only carries out:
//!
//! - **One capture and encoder at a time** ([`Engine`]). Desktop duplication is lost
//!   whenever Windows switches desktop (the lock screen, the sign-in screen, an admin
//!   prompt) and the graphics device can be reset. The Windows layer then drops the
//!   engine, attaches a fresh thread to the input desktop and opens another; the
//!   [`Driver`] carries what must survive into it: the connection, its last `FEEDBACK`,
//!   its rung (every rung resumes at itself except Sharp, which resumes at Standard), the
//!   path, and a capture clock that never goes back.
//! - **NVENC, then the software encoder.** A hardware encoder that fails three frames in a
//!   row, or is lost three times in a minute, is replaced by the software one for the rest
//!   of this helper's life.
//! - **What goes where.** `SCREEN`'s picture figures (encoded size, rung, frame rate) go to
//!   the session helper's rules, which own `gen` and `SCREEN` itself; the pointer's
//!   `CURSOR_SHAPE` and `CURSOR_USE` go to the supervisor to seal; frames go to the net
//!   helper as `VIDEO` records.
//! - **Faults.** `screen` when no capture could be opened for a minute while a connection
//!   is attached; `encoder` when the software encoder fails ten frames in a row. Either
//!   ends the session (the supervisor's rule), so neither is raised for a passing failure.
//! - **A log line for everything that changes**, and a summary every 10 s while a
//!   connection is attached, for the first runs on the PC. Lines name encoders, sizes,
//!   rates and Windows errors; never a key, a keystroke or anything from the screen.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use hive_desktop_audit::FaultWord;
use hive_desktop_ladder::Rung;
use hive_desktop_media::encode::EncodeError;
use hive_desktop_media::{Capture, CaptureError, Config, Encoder, Feedback, Out, Picture, Pump};
use hive_desktop_pipe::MEDIA_FRAME_MAX;
use hive_desktop_pipe::media::{Rates, encode_video};
use hive_desktop_wire::msg::{CtlS2c, Desktop, Path};

/// How long a connection waits for its first `FEEDBACK` before the picture starts on
/// [`FIRST_FEEDBACK`] instead. Nothing is encoded before the ladder has an estimate.
pub const FEEDBACK_WAIT: Duration = Duration::from_secs(1);
/// The estimate used until the net helper's first `FEEDBACK` arrives: a link a little
/// slower than the one from Indonesia is expected to be. The ladder clamps it like any
/// other.
pub const FIRST_FEEDBACK: Feedback = Feedback {
    kbps: 1_500,
    rtt_ms: 250,
    loss_permille: 0,
    queue_ms: 0,
    keyframe: false,
    padding: false,
};
/// A hardware encoder that fails this many frames in a row is given up for the software
/// one.
pub const HARDWARE_FAILURES: u32 = 3;
/// A hardware encoder lost this many times within [`LOST_WINDOW`] is given up too.
pub const HARDWARE_LOSSES: usize = 3;
/// See [`HARDWARE_LOSSES`].
pub const LOST_WINDOW: Duration = Duration::from_secs(60);
/// The software encoder failing this many frames in a row is the `encoder` fault.
pub const SOFTWARE_FAILURES: u32 = 10;
/// No frame for this long while a connection is attached, because no capture opens or
/// each one is lost at once, is the `screen` fault.
pub const NO_CAPTURE_FAULT: Duration = Duration::from_secs(60);
/// A capture lost sooner than this after it opened is retried like one that did not
/// open: after a wait, and logged sparingly.
pub const QUICK_LOSS: Duration = Duration::from_secs(1);
/// How often the summary line is written while a connection is attached.
pub const STATS_EVERY: Duration = Duration::from_secs(10);
/// The longest Annex B frame a `VIDEO` record carries: the media pipe's frame limit less
/// the type byte, the capture time and the key frame flag.
pub const MAX_VIDEO_BYTES: usize = MEDIA_FRAME_MAX - 1 - 8 - 1;

/// The name an engine's encoder gives itself when it runs on the graphics card.
const HARDWARE: &str = "nvenc";

/// One capture source and one encoder, with the picture between them: what the
/// [`Driver`] drives. [`Stream`] is the one implementation; the trait hides the capture's
/// frame type, which differs between the graphics card's and the software path.
pub trait Engine {
    /// Waits at most `longest` for the screen, takes in what changed and encodes what is
    /// due ([`Pump::step`]).
    fn step(
        &mut self,
        clock: &mut dyn FnMut() -> Instant,
        longest: Duration,
    ) -> Result<(), CaptureError>;
    /// The next thing the picture produced.
    fn pop(&mut self) -> Option<Out>;
    /// A connection is attached, starting from `resume`'s rung when it has one.
    fn attach(&mut self, now: Instant, resume: Option<Rung>);
    /// The connection is gone.
    fn detach(&mut self);
    /// A `FEEDBACK`.
    fn feedback(&mut self, now: Instant, feedback: Feedback);
    /// The path, for the ladder's ceiling.
    fn set_path(&mut self, path: Path);
    /// What the screen shows.
    fn set_desktop(&mut self, desktop: Desktop);
    /// The rung in use, while a connection has a picture.
    fn rung(&self) -> Option<Rung>;
    /// When its picture began: its frames' capture times count from here.
    fn began(&self) -> Instant;
    /// The encoder's name: `nvenc`, `openh264`.
    fn encoder(&self) -> &'static str;
}

/// A [`Pump`] as an [`Engine`].
pub struct Stream<C: Capture, E> {
    pump: Pump<C, E>,
    began: Instant,
}

impl<C: Capture, E: Encoder<C::Frame>> Stream<C, E> {
    /// Joins a capture and an encoder with a new picture that begins `now`.
    pub fn new(capture: C, encoder: E, now: Instant) -> Stream<C, E> {
        Stream {
            pump: Pump::new(capture, encoder, Picture::new(Config::default(), now)),
            began: now,
        }
    }
}

impl<C: Capture, E: Encoder<C::Frame>> Engine for Stream<C, E> {
    fn step(
        &mut self,
        clock: &mut dyn FnMut() -> Instant,
        longest: Duration,
    ) -> Result<(), CaptureError> {
        self.pump.step(clock, longest)
    }

    fn pop(&mut self) -> Option<Out> {
        self.pump.pop()
    }

    fn attach(&mut self, now: Instant, resume: Option<Rung>) {
        self.pump.picture.attach(now, resume);
    }

    fn detach(&mut self) {
        self.pump.picture.detach();
    }

    fn feedback(&mut self, now: Instant, feedback: Feedback) {
        self.pump.picture.on_feedback(now, feedback);
    }

    fn set_path(&mut self, path: Path) {
        self.pump.picture.set_path(path);
    }

    fn set_desktop(&mut self, desktop: Desktop) {
        self.pump.picture.set_desktop(desktop);
    }

    fn rung(&self) -> Option<Rung> {
        self.pump.picture.rung()
    }

    fn began(&self) -> Instant {
        self.began
    }

    fn encoder(&self) -> &'static str {
        self.pump.encoder.name()
    }
}

/// What the session helper's main thread tells the picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `ATTACHED`: start the picture with a key frame.
    On,
    /// `DETACHED`, `END`: stop it.
    Off,
    /// `PATH`.
    Path(Path),
    /// The screen changed hands between the desktops.
    Desktop(Desktop),
    /// A `FEEDBACK` record from the net helper.
    Feedback(Feedback),
    /// The media pipe broke or broke its contract: no picture can be sent any more.
    MediaBroken(String),
}

/// What the picture hands the session helper's main thread. Each is for the connection
/// counted by its epoch ([`Action::Report`]); one that arrives after that connection is
/// gone is dropped there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// `SCREEN`'s picture figures changed.
    Figures {
        /// The encoded width and height.
        encoded: (u16, u16),
        /// The rung, 1 to 4.
        rung: u8,
        /// Frames a second.
        fps: u8,
    },
    /// A `ctl` message for the supervisor to seal (the pointer's).
    Ctl(CtlS2c),
    /// A fault: the supervisor ends the session.
    Fault(FaultWord),
}

/// What the Windows layer does next, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Write these bytes, one `VIDEO` record, to the net helper.
    Video(Vec<u8>),
    /// Write these bytes, one `RATES` record, to the net helper: what the ladder asks
    /// the link for.
    Rates(Vec<u8>),
    /// Hand this to the main thread; the number is the connection's epoch.
    Report(u64, Report),
    /// Write this line to the log.
    Log(String),
}

/// Whether the engine in use goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// Keep stepping it.
    Continue,
    /// Drop it and open another after this long (the capture was lost, or its encoder).
    Reopen(Duration),
    /// Drop it and open none until [`Driver::wants_engine`] says so.
    Close,
}

#[derive(Debug, Default, Clone, Copy)]
struct Stats {
    frames: u64,
    keyframes: u64,
    bytes: u64,
    since: Option<Instant>,
}

/// The picture's state across engines, and the rules above.
#[derive(Debug)]
pub struct Driver {
    t0: Instant,
    on: bool,
    epoch: u64,
    path: Path,
    desktop: Desktop,
    attached_at: Instant,
    feedback: Option<Feedback>,
    real_feedback: bool,
    rung: Option<Rung>,
    base_us: u64,
    last_us: Option<u64>,
    force_software: bool,
    hardware_failures: u32,
    software_failures: u32,
    losses: VecDeque<Instant>,
    no_capture_since: Option<Instant>,
    open_failures: u32,
    installed_at: Option<Instant>,
    quick_losses: u32,
    screen_faulted: bool,
    encoder_faulted: bool,
    media_broken: bool,
    bitrate: Option<(u32, u32)>,
    figures: Option<(u16, u16, u8, u8)>,
    stats: Stats,
    last_stats: Instant,
    actions: VecDeque<Action>,
}

impl Driver {
    /// A picture with no connection; capture times count from `now`.
    pub fn new(now: Instant) -> Driver {
        Driver {
            t0: now,
            on: false,
            epoch: 0,
            path: Path::Unknown,
            desktop: Desktop::User,
            attached_at: now,
            feedback: None,
            real_feedback: false,
            rung: None,
            base_us: 0,
            last_us: None,
            force_software: false,
            hardware_failures: 0,
            software_failures: 0,
            losses: VecDeque::new(),
            no_capture_since: None,
            open_failures: 0,
            installed_at: None,
            quick_losses: 0,
            screen_faulted: false,
            encoder_faulted: false,
            media_broken: false,
            bitrate: None,
            figures: None,
            stats: Stats::default(),
            last_stats: now,
            actions: VecDeque::new(),
        }
    }

    /// Whether an engine should be open: a connection is attached and the media pipe
    /// works.
    pub fn wants_engine(&self) -> bool {
        self.on && !self.media_broken
    }

    /// Whether the software encoder must be used.
    pub fn force_software(&self) -> bool {
        self.force_software
    }

    /// The connection's epoch: one more for every [`Command::On`].
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether a connection is attached.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// The next thing to do.
    pub fn pop(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }

    fn log(&mut self, line: String) {
        self.actions.push_back(Action::Log(line));
    }

    fn report(&mut self, report: Report) {
        self.actions.push_back(Action::Report(self.epoch, report));
    }

    /// A command from the main thread, given to the open engine if there is one.
    pub fn command(
        &mut self,
        now: Instant,
        command: Command,
        engine: Option<&mut dyn Engine>,
    ) -> Flow {
        match command {
            Command::On => {
                if self.on {
                    return Flow::Continue;
                }
                self.on = true;
                self.epoch += 1;
                self.attached_at = now;
                self.feedback = None;
                self.real_feedback = false;
                self.rung = None;
                self.figures = None;
                self.bitrate = None;
                self.hardware_failures = 0;
                self.software_failures = 0;
                self.stats = Stats {
                    since: Some(now),
                    ..Stats::default()
                };
                self.last_stats = now;
                self.no_capture_since = Some(now);
                if self.media_broken {
                    self.log("picture on, but the media pipe is broken: no picture".into());
                } else {
                    self.log(format!("picture on (connection {})", self.epoch));
                }
                if let Some(engine) = engine {
                    engine.attach(now, None);
                }
                Flow::Continue
            }
            Command::Off => {
                if !self.on {
                    return Flow::Continue;
                }
                self.summary(now);
                self.on = false;
                self.no_capture_since = None;
                self.log(format!("picture off (connection {})", self.epoch));
                if let Some(engine) = engine {
                    engine.detach();
                }
                Flow::Close
            }
            Command::Path(path) => {
                if path != self.path {
                    self.log(format!("path {path:?}"));
                }
                self.path = path;
                if let Some(engine) = engine {
                    engine.set_path(path);
                }
                Flow::Continue
            }
            Command::Desktop(desktop) => {
                self.desktop = desktop;
                if let Some(engine) = engine {
                    engine.set_desktop(desktop);
                }
                Flow::Continue
            }
            Command::Feedback(feedback) => {
                if !self.on {
                    return Flow::Continue;
                }
                if !self.real_feedback {
                    self.log(format!(
                        "first FEEDBACK after {} ms: {} kbit/s, rtt {} ms, loss {}/1000",
                        now.saturating_duration_since(self.attached_at).as_millis(),
                        feedback.kbps,
                        feedback.rtt_ms,
                        feedback.loss_permille
                    ));
                }
                self.real_feedback = true;
                self.feedback = Some(Feedback {
                    keyframe: false,
                    ..feedback
                });
                if let Some(engine) = engine {
                    engine.feedback(now, feedback);
                }
                Flow::Continue
            }
            Command::MediaBroken(why) => {
                if self.media_broken {
                    return Flow::Close;
                }
                self.media_broken = true;
                self.log(format!(
                    "media pipe to the net helper: {why}; no picture until the helper restarts"
                ));
                if let Some(engine) = engine {
                    engine.detach();
                }
                Flow::Close
            }
        }
    }

    /// A new engine is open: it takes on the connection, its feedback, its rung, the
    /// path and the desktop.
    pub fn install(&mut self, now: Instant, engine: &mut dyn Engine, about: &str) {
        self.base_us = micros(engine.began().saturating_duration_since(self.t0));
        engine.set_path(self.path);
        engine.set_desktop(self.desktop);
        if self.on {
            // The same connection on the same link: `Ladder::resume` starts one rung below
            // the one given, so every rung resumes at itself except Sharp, which has no
            // better rung and resumes at Standard. An exact-rung resume needs a public entry
            // point in hive-desktop-ladder and is a follow-up.
            engine.attach(now, self.rung.map(|r| r.better().unwrap_or(r)));
            if let Some(f) = self.feedback {
                engine.feedback(now, f);
            }
        }
        if self.open_failures > 0 {
            self.log(format!(
                "capture open after {} failed tries",
                self.open_failures
            ));
        }
        self.open_failures = 0;
        self.installed_at = Some(now);
        if sparse(self.quick_losses) {
            self.log(format!(
                "capture open: encoder {}, {about}",
                engine.encoder()
            ));
        }
    }

    /// No picture is coming: after [`NO_CAPTURE_FAULT`] of that with a connection
    /// attached, the `screen` fault, once.
    fn not_capturing(&mut self, now: Instant) {
        if !self.on {
            return;
        }
        let since = *self.no_capture_since.get_or_insert(now);
        if !self.screen_faulted && now.saturating_duration_since(since) >= NO_CAPTURE_FAULT {
            self.screen_faulted = true;
            self.log(format!(
                "no picture for {} s with a connection attached: fault `screen`",
                NO_CAPTURE_FAULT.as_secs()
            ));
            self.report(Report::Fault(FaultWord::Screen));
        }
    }

    /// No engine could be opened. Returns how long to wait before the next try.
    pub fn open_failed(&mut self, now: Instant, why: &str) -> Duration {
        self.open_failures += 1;
        if sparse(self.open_failures - 1) {
            self.log(format!(
                "capture not open (try {}): {why}",
                self.open_failures
            ));
        }
        self.not_capturing(now);
        backoff(self.open_failures)
    }

    /// Timers that run whatever the capture does: the first estimate when no `FEEDBACK`
    /// came, the summary line.
    pub fn tick(&mut self, now: Instant, engine: &mut dyn Engine) {
        if !self.on {
            return;
        }
        if self.feedback.is_none() && now >= self.attached_at + FEEDBACK_WAIT {
            self.feedback = Some(FIRST_FEEDBACK);
            self.log(format!(
                "no FEEDBACK from the net helper after {} ms: starting on {} kbit/s",
                FEEDBACK_WAIT.as_millis(),
                FIRST_FEEDBACK.kbps
            ));
            engine.feedback(now, FIRST_FEEDBACK);
        }
        if now >= self.last_stats + STATS_EVERY {
            self.summary(now);
        }
    }

    fn summary(&mut self, now: Instant) {
        let since = self.stats.since.unwrap_or(self.last_stats);
        let secs = now
            .saturating_duration_since(since)
            .as_secs_f64()
            .max(0.001);
        let s = self.stats;
        let figures = match self.figures {
            Some((w, h, rung, fps)) => format!("{w}x{h} rung {rung} at {fps} fps"),
            None => "no rung yet".into(),
        };
        let feedback = match self.feedback {
            Some(f) => format!(
                "{} kbit/s, rtt {} ms, loss {}/1000, queue {} ms{}",
                f.kbps,
                f.rtt_ms,
                f.loss_permille,
                f.queue_ms,
                if self.real_feedback { "" } else { " (assumed)" }
            ),
            None => "none".into(),
        };
        let rates = match self.bitrate {
            Some((padding, desired)) => {
                format!("; link padded to {padding} kbit/s, probing towards {desired}")
            }
            None => String::new(),
        };
        self.log(format!(
            "picture: {} frames ({} key) in {:.0} s, {:.0} kbit/s sent; {figures}; feedback {feedback}{rates}",
            s.frames,
            s.keyframes,
            secs,
            s.bytes as f64 * 8.0 / 1000.0 / secs
        ));
        self.stats = Stats {
            since: Some(now),
            ..Stats::default()
        };
        self.last_stats = now;
    }

    /// After [`Engine::step`]: takes what the picture produced and says whether the engine
    /// goes on.
    pub fn after_step(
        &mut self,
        now: Instant,
        result: Result<(), CaptureError>,
        engine: &mut dyn Engine,
    ) -> Flow {
        let mut flow = match result {
            Ok(()) => Flow::Continue,
            Err(e) => {
                let quick = self
                    .installed_at
                    .is_some_and(|at| now.saturating_duration_since(at) < QUICK_LOSS);
                if quick {
                    self.quick_losses += 1;
                } else {
                    self.quick_losses = 0;
                }
                if sparse(self.quick_losses.saturating_sub(1)) {
                    let again = if quick {
                        format!(" ({} in a row right after opening)", self.quick_losses)
                    } else {
                        String::new()
                    };
                    self.log(match &e {
                        CaptureError::Lost => {
                            format!(
                                "capture lost (desktop switch or device reset){again}: reopening"
                            )
                        }
                        CaptureError::Failed(e) => format!("capture failed{again}: {e}; reopening"),
                    });
                }
                let wait = match e {
                    _ if quick => backoff(self.quick_losses),
                    CaptureError::Lost => Duration::ZERO,
                    CaptureError::Failed(_) => Duration::from_millis(500),
                };
                Flow::Reopen(wait)
            }
        };
        if let Some(r) = engine.rung() {
            self.rung = Some(r);
        }
        while let Some(out) = engine.pop() {
            if let Some(f) = self.take(now, out, engine.encoder()) {
                flow = worst(flow, f);
            }
        }
        if flow != Flow::Continue {
            self.not_capturing(now);
        }
        flow
    }

    fn take(&mut self, now: Instant, out: Out, encoder: &'static str) -> Option<Flow> {
        match out {
            Out::Ctl(CtlS2c::Screen(s)) => {
                let figures = (s.encoded.0, s.encoded.1, s.rung, s.fps);
                if self.figures != Some(figures) {
                    self.log(format!(
                        "picture {}x{} of a {}x{} desktop, rung {} at {} fps",
                        s.encoded.0, s.encoded.1, s.desktop_size.0, s.desktop_size.1, s.rung, s.fps
                    ));
                    self.figures = Some(figures);
                }
                self.report(Report::Figures {
                    encoded: s.encoded,
                    rung: s.rung,
                    fps: s.fps,
                });
                None
            }
            Out::Ctl(m) => {
                self.report(Report::Ctl(m));
                None
            }
            Out::Video {
                capture_us,
                keyframe,
                data,
            } => {
                let us = self.base_us.saturating_add(capture_us);
                let us = self.last_us.map_or(us, |last| us.max(last + 1));
                if data.len() > MAX_VIDEO_BYTES {
                    // Never sent: it would break the media pipe's frame limit. The frames
                    // after it refer to it, so a key frame is asked for.
                    self.log(format!(
                        "dropped a {} byte frame over the media pipe's limit",
                        data.len()
                    ));
                    return Some(Flow::Reopen(Duration::ZERO));
                }
                self.last_us = Some(us);
                self.no_capture_since = None;
                self.quick_losses = 0;
                self.hardware_failures = 0;
                self.software_failures = 0;
                self.stats.frames += 1;
                self.stats.keyframes += u64::from(keyframe);
                self.stats.bytes += data.len() as u64;
                self.actions
                    .push_back(Action::Video(encode_video(us, keyframe, &data)));
                None
            }
            Out::Bitrate {
                minimum_kbps,
                desired_kbps,
            } => {
                if self.bitrate != Some((minimum_kbps, desired_kbps)) {
                    self.bitrate = Some((minimum_kbps, desired_kbps));
                    // Not the encoder's bitrate: during a probe the padding is above it. It
                    // changes with almost every tick, so it is in the summary line, not a
                    // line of its own.
                    self.actions.push_back(Action::Rates(
                        Rates {
                            padding_kbps: minimum_kbps,
                            desired_kbps,
                        }
                        .encode(),
                    ));
                }
                None
            }
            // `gen` and `DESKTOP` are the session helper's rules (hive-desktop-session).
            Out::Desktop { .. } => None,
            Out::NoRungFits => {
                self.log("no rung fits the client's largest picture: no video".into());
                None
            }
            Out::EncodeFailed(EncodeError::Failed(e)) => {
                if encoder == HARDWARE {
                    self.hardware_failures += 1;
                    self.log(format!(
                        "{encoder} failed a frame ({} in a row): {e}",
                        self.hardware_failures
                    ));
                    if self.hardware_failures >= HARDWARE_FAILURES {
                        return Some(self.give_up_hardware(now));
                    }
                } else {
                    self.software_failures += 1;
                    if self.software_failures == 1 {
                        self.log(format!("{encoder} failed a frame: {e}"));
                    }
                    if self.software_failures >= SOFTWARE_FAILURES && !self.encoder_faulted {
                        self.encoder_faulted = true;
                        self.log(format!(
                            "{encoder} failed {SOFTWARE_FAILURES} frames in a row: fault `encoder`"
                        ));
                        self.report(Report::Fault(FaultWord::Encoder));
                    }
                }
                None
            }
            Out::EncodeFailed(EncodeError::Lost(e)) => {
                self.log(format!("{encoder} lost: {e}; reopening"));
                if encoder == HARDWARE {
                    while self
                        .losses
                        .front()
                        .is_some_and(|t| now.saturating_duration_since(*t) >= LOST_WINDOW)
                    {
                        self.losses.pop_front();
                    }
                    self.losses.push_back(now);
                    if self.losses.len() >= HARDWARE_LOSSES {
                        return Some(self.give_up_hardware(now));
                    }
                }
                Some(Flow::Reopen(Duration::ZERO))
            }
        }
    }

    fn give_up_hardware(&mut self, _now: Instant) -> Flow {
        if !self.force_software {
            self.force_software = true;
            self.log("giving up NVENC: the software encoder from now on".into());
        }
        Flow::Reopen(Duration::ZERO)
    }
}

/// Whether the `n`th repeat (from 0) of a failure is logged: the first, then one in 20.
fn sparse(n: u32) -> bool {
    n.is_multiple_of(20)
}

/// The wait before the next try after `n` failures in a row (a try is every 250 ms, then
/// every second).
fn backoff(n: u32) -> Duration {
    if n <= 4 {
        Duration::from_millis(250)
    } else {
        Duration::from_secs(1)
    }
}

/// The more drastic of two flows.
pub fn worst(a: Flow, b: Flow) -> Flow {
    match (a, b) {
        (Flow::Close, _) | (_, Flow::Close) => Flow::Close,
        (Flow::Reopen(x), Flow::Reopen(y)) => Flow::Reopen(x.max(y)),
        (Flow::Reopen(x), Flow::Continue) | (Flow::Continue, Flow::Reopen(x)) => Flow::Reopen(x),
        (Flow::Continue, Flow::Continue) => Flow::Continue,
    }
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests;
