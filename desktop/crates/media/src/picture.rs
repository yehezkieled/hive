//! The picture's rules, as a state machine (protocol.md sections 8.5, 8.6 and 9; ladder.md
//! sections 4 and 5).
//!
//! A [`Picture`] is told what happens (a capture, a `FEEDBACK` record, a connection
//! attached or gone, the screen switching to the lock screen) and is polled with the time
//! and an encoder. It hands back [`Out`] items in the order they must go out. It reads no
//! clock and starts no thread, so every rule is tested with made-up times.
//!
//! The rules it keeps:
//!
//! - **`SCREEN` first.** On a new connection nothing goes out before the first `SCREEN`;
//!   then the pointer, then the picture, starting with a key frame. `SCREEN` goes out again
//!   at once when a field changes, before any frame that depends on it. Rung and frame-rate
//!   changes come from the ladder's tick, so at most twice a second.
//! - **`gen`** goes up when the desktop, the view or the desktop size changes.
//! - **Nothing changes, nothing is sent.** A frame is encoded only for a new capture, or
//!   when a key frame is due on a still screen (a new connection, a new size, a request).
//! - **A frame shows what `SCREEN` says.** The held frame is dropped when the capture is
//!   lost, when the desktop changes and when the desktop's size changes, so no picture of
//!   the old desktop, size or graphics device is encoded; the next one comes from the
//!   capture opened after.
//! - **Only the newest frame.** One captured frame waits at most; a newer one replaces it.
//!   Frames are encoded no faster than the rung's frame rate. While more than one frame's
//!   worth of picture waits to be sent, no frame is encoded; the newest waits.
//! - **Key frames**: the first frame, every change of encoded size, and on request at most
//!   once a second. Never on a timer.
//! - **The ladder** ticks every 500 ms from the connection's first `FEEDBACK`; its
//!   bitrate goes to the encoder and, as [`Out::Bitrate`], to whatever probes the link.
//!   `FEEDBACK` belongs to its connection: a new one starts with none.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use hive_desktop_ladder::{Decision, Input, Ladder, Path, Rung, Tuning};
use hive_desktop_wire::msg::{CtlS2c, Desktop, Rect, Screen, ViewMode, caps};

use crate::cursor::Cursors;
use crate::encode::{EncodeError, EncodeRequest, Encoder};
use crate::frame::Captured;
use crate::view::{Gen, choose, fits};

/// The least time between two key frames asked for by the client (protocol.md section 9).
pub const KEYFRAME_GAP: Duration = Duration::from_secs(1);

/// What a [`Picture`] starts with.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The first `gen`, from the supervisor's `START`.
    pub first_gen: u16,
    /// The ladder's numbers.
    pub tuning: Tuning,
    /// The largest picture the client decodes, in pixels; `None` for no limit.
    pub max_decode_pixels: Option<u32>,
    /// The focus region, in desktop pixels, when there is one. Where it comes from is not
    /// in protocol v1; the session helper sets it.
    pub focus: Option<Rect>,
    /// `SCREEN`'s capability bits other than the focus region's, which is set here when
    /// the focus region fits the desktop.
    pub caps: u16,
    /// `SCREEN`'s keyboard layout.
    pub layout: u32,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            first_gen: 1,
            tuning: Tuning::default(),
            max_decode_pixels: None,
            focus: None,
            caps: 0,
            layout: 0,
        }
    }
}

/// A `FEEDBACK` record from the net helper (protocol.md section 10.4). Not trusted: it
/// steers quality only, and the ladder clamps the estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Feedback {
    /// Estimated kbit/s.
    pub kbps: u32,
    /// Round trip, ms.
    pub rtt_ms: u16,
    /// Loss per thousand.
    pub loss_permille: u16,
    /// Milliseconds of picture waiting to be sent.
    pub queue_ms: u16,
    /// A key frame was asked for.
    pub keyframe: bool,
    /// The link pads the picture now, which it does only while the picture moves: the
    /// ladder probes for more only then.
    pub padding: bool,
}

/// The fault words a picture can raise (protocol.md section 12.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// `screen`: capture failed.
    Screen(String),
    /// `encoder`: no encoder could be started, or it was lost.
    Encoder(String),
}

impl Fault {
    /// The fault word.
    pub fn word(&self) -> &'static str {
        match self {
            Fault::Screen(_) => "screen",
            Fault::Encoder(_) => "encoder",
        }
    }
}

/// Something to send or report, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// A `ctl` message for the supervisor to seal and send (`OUT`).
    Ctl(CtlS2c),
    /// A frame for the net helper (`VIDEO`).
    Video {
        /// Capture time, microseconds since the [`Picture`] began; always increasing.
        capture_us: u64,
        /// A key frame.
        keyframe: bool,
        /// Annex B.
        data: Vec<u8>,
    },
    /// The bitrate in use and the bitrate to probe towards, for the transport (ladder.md
    /// section 4, "Asking the link for more"), sent to the net helper as `RATES`.
    Bitrate {
        /// What padding tops the sent rate up to: the encoder's bitrate, or more while the
        /// ladder probes for the next rung, kbit/s.
        minimum_kbps: u32,
        /// What the transport probes towards: the estimate the next rung needs while the
        /// ladder probes for it, otherwise the bitrate the picture may use, kbit/s.
        desired_kbps: u32,
    },
    /// The desktop changed: the `DESKTOP` record for the supervisor.
    Desktop {
        /// The `gen` now.
        gen_: u16,
        /// What the screen shows.
        desktop: Desktop,
    },
    /// No rung fits the client's largest picture: no video until one does. Protocol v1 has
    /// no message to tell the client.
    NoRungFits,
    /// An encode failed. [`EncodeError::Lost`] means the encoder must be replaced.
    EncodeFailed(EncodeError),
}

#[derive(Debug)]
struct Conn {
    ladder: Ladder,
    feedback: Option<Feedback>,
    started: Instant,
    next_tick: Instant,
    decision: Option<Decision>,
    greeted: bool,
    no_rung: bool,
    next_frame: Instant,
    want_key: bool,
    last_key: Option<Instant>,
    last_size: Option<(u16, u16)>,
}

/// One frame slot: see [`Picture::slot`].
#[derive(Debug, Clone, Copy)]
struct Slot {
    at: Instant,
    key_from: Option<Instant>,
    screen: Screen,
    decision: Decision,
    interval: Duration,
}

/// The picture for one session helper. `F` is the capture's frame type.
#[derive(Debug)]
pub struct Picture<F> {
    config: Config,
    t0: Instant,
    gen_: Gen,
    desktop: Desktop,
    input_open: bool,
    path: Path,
    desktop_size: Option<(u16, u16)>,
    wanted: ViewMode,
    view: Option<(ViewMode, Rect)>,
    conn: Option<Conn>,
    frame: Option<F>,
    frame_us: u64,
    fresh: bool,
    last_us: Option<u64>,
    cursors: Cursors,
    last_screen: Option<Screen>,
    out: VecDeque<Out>,
}

impl<F> Picture<F> {
    /// A picture with no connection, showing the user's desktop, input open.
    pub fn new(config: Config, now: Instant) -> Picture<F> {
        Picture {
            gen_: Gen::new(config.first_gen),
            config,
            t0: now,
            desktop: Desktop::User,
            input_open: true,
            path: Path::Unknown,
            desktop_size: None,
            wanted: ViewMode::Whole,
            view: None,
            conn: None,
            frame: None,
            frame_us: 0,
            fresh: false,
            last_us: None,
            cursors: Cursors::new(),
            last_screen: None,
            out: VecDeque::new(),
        }
    }

    /// The `gen` now.
    pub fn gen_(&self) -> u16 {
        self.gen_.get()
    }

    /// The view now, once the desktop's size is known: positions map to it (section 8.6).
    pub fn view(&self) -> Option<Rect> {
        self.view.map(|(_, r)| r)
    }

    /// The desktop's size, once known.
    pub fn desktop_size(&self) -> Option<(u16, u16)> {
        self.desktop_size
    }

    /// The rung now, while a connection has a picture.
    pub fn rung(&self) -> Option<Rung> {
        self.conn.as_ref()?.decision.map(|d| d.rung)
    }

    /// The next item to send or report.
    pub fn pop(&mut self) -> Option<Out> {
        self.out.pop_front()
    }

    /// `ATTACHED`: a connection is signed off. `resume` is the rung a client coming back
    /// had; it starts one below (ladder.md section 4). Nothing goes out until the
    /// connection's own first `FEEDBACK`.
    pub fn attach(&mut self, now: Instant, resume: Option<Rung>) {
        let ladder = match resume {
            Some(r) => Ladder::resume(self.config.tuning.clone(), r),
            None => Ladder::new(self.config.tuning.clone()),
        };
        self.conn = Some(Conn {
            ladder,
            feedback: None,
            started: now,
            next_tick: now + Duration::from_millis(self.config.tuning.tick_ms),
            decision: None,
            greeted: false,
            no_rung: false,
            next_frame: now,
            want_key: false,
            last_key: None,
            last_size: None,
        });
        self.last_screen = None;
        self.cursors.detach();
    }

    /// `DETACHED`: the connection dropped; the picture stops.
    pub fn detach(&mut self) {
        self.conn = None;
        self.cursors.detach();
        self.last_screen = None;
    }

    /// A `FEEDBACK` record, about the attached connection; with none attached it says
    /// nothing and is ignored.
    pub fn on_feedback(&mut self, now: Instant, feedback: Feedback) {
        let Some(c) = self.conn.as_mut() else {
            return;
        };
        c.feedback = Some(Feedback {
            keyframe: false,
            ..feedback
        });
        c.want_key |= feedback.keyframe;
        if c.decision.is_none() && !c.no_rung {
            self.tick(now);
        }
    }

    /// `PATH`: the ladder's ceiling depends on it, from the next tick.
    pub fn set_path(&mut self, path: Path) {
        self.path = path;
    }

    /// What the screen shows. The lock screen and secure screens are always sent whole.
    ///
    /// A change drops the held frame, which shows the old desktop. Call this before the
    /// first capture of the new desktop is taken in, or that picture is dropped too.
    pub fn set_desktop(&mut self, desktop: Desktop) {
        if desktop != self.desktop {
            self.desktop = desktop;
            self.capture_lost();
            self.gen_.bump();
            self.out.push_back(Out::Desktop {
                gen_: self.gen_.get(),
                desktop,
            });
            self.reframe(true);
        }
    }

    /// `SCREEN.input`.
    pub fn set_input_open(&mut self, open: bool) {
        self.input_open = open;
        self.send_screen();
    }

    /// `SCREEN`'s keyboard layout.
    pub fn set_layout(&mut self, layout: u32) {
        self.config.layout = layout;
        self.send_screen();
    }

    /// `VIEW` from the client, or a tile changing the view. The mode asked for is kept:
    /// while the lock screen or a secure screen shows, the view is whole, and it returns
    /// to the focus region when the user's desktop does.
    pub fn set_view_mode(&mut self, mode: ViewMode) {
        self.wanted = mode;
        self.reframe(false);
    }

    /// The focus region, or none.
    pub fn set_focus(&mut self, focus: Option<Rect>) {
        self.config.focus = focus;
        self.reframe(false);
    }

    /// The capture was lost ([`crate::CaptureError::Lost`]): the held frame is dropped.
    /// It shows what the lost capture saw and, on the graphics card, belongs to a device
    /// the capture opened next does not share. Nothing is encoded until that capture's
    /// first frame.
    pub fn capture_lost(&mut self) {
        self.frame = None;
        self.fresh = false;
    }

    /// A capture: the desktop's size, maybe a new frame, maybe the pointer.
    pub fn on_capture(&mut self, now: Instant, captured: Captured<F>) {
        if self.desktop_size != Some(captured.desktop_size) {
            let known = self.desktop_size.is_some();
            if known {
                self.gen_.bump();
            }
            // The held frame is of the old size.
            self.capture_lost();
            self.desktop_size = Some(captured.desktop_size);
            self.reframe(known);
            // The first size lets a waiting connection have its first tick.
            if self
                .conn
                .as_ref()
                .is_some_and(|c| c.decision.is_none() && !c.no_rung)
            {
                self.tick(now);
            }
        }
        if let Some(frame) = captured.frame {
            self.frame = Some(frame);
            self.frame_us = self.micros(now);
            self.fresh = true;
        }
        let messages = self.cursors.update(captured.pointer);
        if self.conn.as_ref().is_some_and(|c| c.greeted) {
            self.out.extend(messages.into_iter().map(Out::Ctl));
        }
    }

    /// When the picture next needs polling: the ladder's tick, or sooner when a frame
    /// can be encoded before it. Never a time at which [`Picture::poll`] would do nothing:
    /// what only a `FEEDBACK` or a capture can unblock is not waited for here. `None`
    /// while no connection is attached.
    pub fn next_wake(&self) -> Option<Instant> {
        let c = self.conn.as_ref()?;
        Some(self.slot().map_or(c.next_tick, |s| s.at.min(c.next_tick)))
    }

    /// Runs the ladder if its tick is due, then encodes a frame if one is due.
    pub fn poll<E: Encoder<F> + ?Sized>(&mut self, now: Instant, encoder: &mut E) {
        if self.conn.as_ref().is_some_and(|c| now >= c.next_tick) {
            self.tick(now);
        }
        self.encode(now, encoder);
    }

    fn micros(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.t0).as_micros() as u64
    }

    /// Recomputes the view; a change bumps `gen` (unless `bumped` says it already went up
    /// for this change). Sends `SCREEN` if a field changed.
    fn reframe(&mut self, bumped: bool) {
        let Some(size) = self.desktop_size else {
            return;
        };
        let view = choose(size, self.desktop, self.wanted, self.config.focus);
        if self.view != Some(view) {
            if self.view.is_some() && !bumped {
                self.gen_.bump();
            }
            self.view = Some(view);
            // The same frame shows something else now.
            self.fresh |= self.frame.is_some();
        }
        self.send_screen();
    }

    fn tick(&mut self, now: Instant) {
        let Some(c) = self.conn.as_mut() else {
            return;
        };
        c.next_tick = now + Duration::from_millis(self.config.tuning.tick_ms);
        let (Some(feedback), Some((_, view))) = (c.feedback, self.view) else {
            return;
        };
        let input = Input {
            now_ms: now.saturating_duration_since(c.started).as_millis() as u64,
            estimate_kbps: feedback.kbps,
            queue_ms: u32::from(feedback.queue_ms),
            loss_permille: feedback.loss_permille,
            view: (view.width, view.height),
            path: self.path,
            max_decode_pixels: self.config.max_decode_pixels,
            padded: feedback.padding,
        };
        match c.ladder.tick(&input) {
            None => {
                c.decision = None;
                if !c.no_rung {
                    c.no_rung = true;
                    self.out.push_back(Out::NoRungFits);
                }
            }
            Some(d) => {
                c.no_rung = false;
                c.decision = Some(d);
                self.out.push_back(Out::Bitrate {
                    minimum_kbps: d.padding_kbps,
                    desired_kbps: d.desired_kbps,
                });
                self.send_screen();
                if let Some(c) = self.conn.as_mut()
                    && !c.greeted
                {
                    c.greeted = true;
                    let messages = self.cursors.attach();
                    self.out.extend(messages.into_iter().map(Out::Ctl));
                }
            }
        }
    }

    /// What `SCREEN` says now. `None` until the ladder decided, and while its rung makes
    /// the view larger than the client decodes (the view grew since the tick): nothing is
    /// announced or encoded at that size, and the next tick picks a rung that fits.
    fn screen(&self) -> Option<Screen> {
        let d = self.conn.as_ref()?.decision?;
        let (mode, view) = self.view?;
        let size = self.desktop_size?;
        let encoded = d.rung.encoded_size((view.width, view.height));
        if self
            .config
            .max_decode_pixels
            .is_some_and(|max| u32::from(encoded.0) * u32::from(encoded.1) > max)
        {
            return None;
        }
        let focus = self.config.focus.is_some_and(|f| fits(f, size));
        Some(Screen {
            gen_: self.gen_.get(),
            desktop: self.desktop,
            input_open: self.input_open,
            view_mode: mode,
            desktop_size: size,
            view,
            encoded,
            rung: d.rung.number(),
            fps: d.fps,
            caps: (self.config.caps & !caps::FOCUS) | if focus { caps::FOCUS } else { 0 },
            layout: self.config.layout,
        })
    }

    fn send_screen(&mut self) {
        if let Some(s) = self.screen()
            && self.last_screen != Some(s)
        {
            self.last_screen = Some(s);
            self.out.push_back(Out::Ctl(CtlS2c::Screen(s)));
        }
    }

    /// The frame slot: when the held frame can next be encoded and as what, if nothing
    /// else happens first. `None` while there is nothing to encode (no frame, a still
    /// screen with no key frame due, no `SCREEN` to encode by) or the send queue holds
    /// more than one frame's worth.
    fn slot(&self) -> Option<Slot> {
        let screen = self.screen()?;
        let c = self.conn.as_ref()?;
        let decision = c.decision?;
        let feedback = c.feedback?;
        if self.frame.is_none() || !c.greeted {
            return None;
        }
        let interval = Duration::from_micros(1_000_000 / u64::from(decision.fps.max(1)));
        // More than one frame's worth waiting: no slot; the newest frame waits.
        if u128::from(feedback.queue_ms) > interval.as_millis() {
            return None;
        }
        // From when the frame must be a key frame: at once for the first frame and a new
        // size, the gap after the last one for a request.
        let key_from = if c.last_size != Some(screen.encoded) {
            Some(c.started)
        } else if c.want_key {
            Some(c.last_key.map_or(c.started, |t| t + KEYFRAME_GAP))
        } else {
            None
        };
        let at = if self.fresh {
            c.next_frame
        } else {
            c.next_frame.max(key_from?)
        };
        Some(Slot {
            at,
            key_from,
            screen,
            decision,
            interval,
        })
    }

    fn encode<E: Encoder<F> + ?Sized>(&mut self, now: Instant, encoder: &mut E) {
        let Some(slot) = self.slot().filter(|s| now >= s.at) else {
            return;
        };
        let Some(frame) = self.frame.as_ref() else {
            return;
        };
        let (screen, d) = (slot.screen, slot.decision);
        let request = EncodeRequest {
            view: screen.view,
            encoded: screen.encoded,
            kbps: d.encoder_kbps.max(1),
            fps: d.fps,
            keyframe: slot.key_from.is_some_and(|from| now >= from),
            max_keyframe_bytes: EncodeRequest::keyframe_budget(d.encoder_kbps.max(1)),
        };
        let result = encoder.encode(frame, &request);
        let at = if self.fresh {
            self.frame_us
        } else {
            self.micros(now)
        };
        let capture_us = self.last_us.map_or(at, |last| at.max(last + 1));
        let Some(c) = self.conn.as_mut() else { return };
        // The next slot keeps the rhythm while frames keep coming; after a pause it is a
        // whole interval from this frame.
        let next = c.next_frame + slot.interval;
        c.next_frame = if next < now {
            now + slot.interval
        } else {
            next
        };
        match result {
            Ok(encoded) => {
                self.fresh = false;
                self.last_us = Some(capture_us);
                c.last_size = Some(request.encoded);
                if encoded.keyframe {
                    c.last_key = Some(now);
                    c.want_key = false;
                }
                self.out.push_back(Out::Video {
                    capture_us,
                    keyframe: encoded.keyframe,
                    data: encoded.data,
                });
            }
            Err(e) => self.out.push_back(Out::EncodeFailed(e)),
        }
    }
}
