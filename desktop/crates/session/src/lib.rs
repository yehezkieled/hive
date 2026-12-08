//! The session helper's rules, without I/O (protocol.md sections 8.3 to 8.6, 10.4, 10.6).
//!
//! The session helper is the SYSTEM-token process in the session that owns the physical
//! screen. It holds no key: the supervisor opens every sealed frame and hands it the
//! `ctl` and `ptr` messages inside ([`ToSession::Input`]). This crate decides what each
//! message does; the Windows layer only carries out the [`Op`]s it is given and reports
//! what the screen shows.
//!
//! The rules kept here:
//!
//! - **The input gate** (section 8.6, threat-model.md S7 and S8). A message whose `gen`
//!   is not the current one is dropped. While `SCREEN.input` is 0 (the lock screen, the
//!   sign-in screen or an admin prompt, with the secure window run out) only messages
//!   that let go are applied. Letting go (`KEY` up, `BUTTON` up, `TOUCH` up or cancelled,
//!   `RELEASE`) is always applied, to whatever is held.
//! - **What is held** is remembered and released on `RELEASE`, when the connection drops,
//!   when the session ends and when the supervisor's pipe goes away. A helper that starts
//!   lets go of the modifier keys and the mouse buttons first, in case one before it held
//!   any (section 4.6).
//! - **`gen`** goes up by one whenever the desktop, the view or the desktop size changes,
//!   from the supervisor's first value, and after 65535 comes 1.
//! - **Tiles** (section 10.6) are numbers: every command line comes from the settings the
//!   supervisor passed in `START`. A tile that starts something waits up to 2 minutes for
//!   the user's own desktop.
//! - **The end** always locks: `END`, and also the supervisor's pipe closing, releases
//!   everything and asks Windows to lock.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hive_desktop_pipe::session::{Command, FromSession, Start, Tiles, ToSession};
use hive_desktop_wire::Channel;
use hive_desktop_wire::msg::{
    Button, CtlC2s, CtlS2c, Desktop, PtrC2s, Rect, Screen, TILE_APP, TileOutcome, TouchPhase,
    ViewMode, caps,
};
use hive_desktop_wire::pos;

/// How long a tile that starts something waits for the user's desktop (section 11).
pub const TILE_WAIT_MS: u64 = 120_000;
/// `ACTIVITY` is sent at most this often.
pub const ACTIVITY_GAP_MS: u64 = 1_000;
/// `SCREEN` for a rung or frame-rate change is sent at most this often (twice a second).
pub const PICTURE_SCREEN_GAP_MS: u64 = 500;
/// Tiles waiting for the user's desktop at once; more are answered "dropped" at once.
pub const MAX_WAITING_TILES: usize = 16;

/// Scancode of Enter (set 1).
pub const SC_ENTER: u8 = 0x1C;
/// Scancode of Tab (set 1).
pub const SC_TAB: u8 = 0x0F;

/// The modifier keys a starting helper lets go of: (scancode, extended).
pub const MODIFIERS: [(u8, bool); 8] = [
    (0x2A, false), // left Shift
    (0x36, false), // right Shift
    (0x1D, false), // left Ctrl
    (0x1D, true),  // right Ctrl
    (0x38, false), // left Alt
    (0x38, true),  // right Alt (AltGr)
    (0x5B, true),  // left Windows
    (0x5C, true),  // right Windows
];

const BUTTONS: [Button; 5] = [
    Button::Left,
    Button::Right,
    Button::Middle,
    Button::Back,
    Button::Forward,
];

/// A touch contact's step, as it is injected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchOp {
    /// The contact goes down.
    Down,
    /// It moves.
    Move,
    /// It goes up.
    Up,
    /// It is cancelled.
    Cancel,
}

/// One thing to inject. Positions are desktop pixels from the desktop's top-left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// A keyboard scancode, so the PC's own layout decides the character.
    Key {
        /// Set 1 make code, `01` to `7F`.
        scancode: u8,
        /// The `E0` prefix.
        extended: bool,
        /// Pressed or released.
        down: bool,
    },
    /// One character typed as a character (`TEXT`), not as a key.
    Char(char),
    /// Move the pointer.
    Move {
        /// Desktop x.
        x: u32,
        /// Desktop y.
        y: u32,
    },
    /// A mouse button, at a position or (None) where the pointer is.
    Button {
        /// Which.
        button: Button,
        /// Pressed or released.
        down: bool,
        /// Where.
        at: Option<(u32, u32)>,
    },
    /// The wheel, at a position. 120 is one notch.
    Wheel {
        /// Horizontal.
        dx: i16,
        /// Vertical; positive is away from the user.
        dy: i16,
        /// Desktop x.
        x: u32,
        /// Desktop y.
        y: u32,
    },
    /// A touch contact.
    Touch {
        /// 0 to 9.
        contact: u8,
        /// Down, move, up or cancel.
        op: TouchOp,
        /// Desktop x.
        x: u32,
        /// Desktop y.
        y: u32,
    },
}

/// Whether a command started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// It started.
    Started,
    /// It could not be started.
    Failed,
}

/// What the session helper does to Windows and sends to the supervisor. The Windows
/// layer implements it; tests record it.
pub trait Desk {
    /// Injects one input.
    fn inject(&mut self, op: Op);
    /// Asks Windows to lock the PC.
    fn lock(&mut self);
    /// Wakes the display (tile 1).
    fn wake_display(&mut self);
    /// Starts a command from the settings with the signed-in user's token; through the
    /// "run as administrator" verb when the command says so.
    fn launch(&mut self, command: &Command) -> Launch;
    /// Brings the window with this title to the front, if there is one.
    fn bring_to_front(&mut self, title: &str) -> bool;
    /// Raises Ctrl+Alt+Del.
    fn sas(&mut self);
    /// Starts (with a key frame) or stops the picture. The media lane's part.
    fn picture(&mut self, on: bool);
    /// The path changed: the ladder's ceiling depends on it. The media lane's part.
    fn path(&mut self, path: u8);
    /// Sends a record to the supervisor.
    fn send(&mut self, record: FromSession);
}

/// The picture's figures `SCREEN` reports, set by the media side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    /// The encoded width and height.
    pub encoded: (u16, u16),
    /// The rung, 1 to 4.
    pub rung: u8,
    /// Frames a second.
    pub fps: u8,
}

/// What the Windows layer knows when the helper starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    /// What the screen shows.
    pub desktop: Desktop,
    /// The desktop's size, in pixels.
    pub size: (u16, u16),
    /// `SCREEN` capability bits this PC supports.
    pub caps: u16,
    /// The keyboard layout.
    pub layout: u32,
}

/// Whether the helper goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Keep running.
    Continue,
    /// Exit now: the session ended and the lock was asked for, or a rule was broken.
    Exit,
}

#[derive(Debug, Default)]
struct Held {
    keys: BTreeSet<(u8, bool)>,
    buttons: BTreeSet<u8>,
    contacts: BTreeMap<u8, (u32, u32)>,
}

#[derive(Debug, Clone, Copy)]
struct Waiting {
    tile: u8,
    arg: u8,
    deadline_ms: u64,
}

/// The session helper.
#[derive(Debug)]
pub struct SessionHelper {
    platform: Platform,
    started: bool,
    gen_: u16,
    view_mode: ViewMode,
    focus: Option<Rect>,
    secure_until_ms: u64,
    attached: bool,
    picture: Option<Picture>,
    last_screen: Option<Screen>,
    last_screen_ms: u64,
    screen_due: bool,
    held: Held,
    tiles: Tiles,
    waiting: VecDeque<Waiting>,
    last_activity_ms: Option<u64>,
}

fn next_gen(g: u16) -> u16 {
    if g == u16::MAX { 1 } else { g + 1 }
}

fn secure(d: Desktop) -> bool {
    matches!(d, Desktop::Lock | Desktop::Secure)
}

impl SessionHelper {
    /// A helper that has not had `START` yet.
    pub fn new(platform: Platform) -> SessionHelper {
        SessionHelper {
            platform,
            started: false,
            gen_: 1,
            view_mode: ViewMode::Whole,
            focus: None,
            secure_until_ms: 0,
            attached: false,
            picture: None,
            last_screen: None,
            last_screen_ms: 0,
            screen_due: false,
            held: Held::default(),
            tiles: Tiles::default(),
            waiting: VecDeque::new(),
            last_activity_ms: None,
        }
    }

    /// The current `gen`.
    pub fn gen_(&self) -> u16 {
        self.gen_
    }

    /// Whether input is open now (`SCREEN.input`).
    pub fn input_open(&self, now_ms: u64) -> bool {
        !(secure(self.platform.desktop) && now_ms >= self.secure_until_ms)
    }

    /// The view, in desktop pixels.
    pub fn view(&self) -> Rect {
        match (self.view_mode, self.focus) {
            (ViewMode::Focus, Some(r)) => r,
            _ => Rect {
                left: 0,
                top: 0,
                width: self.platform.size.0,
                height: self.platform.size.1,
            },
        }
    }

    /// The `SCREEN` the client would be sent now.
    pub fn screen(&self, now_ms: u64) -> Screen {
        let view = self.view();
        let picture = self.picture.unwrap_or(Picture {
            encoded: (view.width & !1, view.height & !1),
            rung: 1,
            fps: 0,
        });
        Screen {
            gen_: self.gen_,
            desktop: self.platform.desktop,
            input_open: self.input_open(now_ms),
            view_mode: self.view_mode,
            desktop_size: self.platform.size,
            view,
            encoded: picture.encoded,
            rung: picture.rung,
            fps: picture.fps,
            caps: self.platform.caps,
            layout: self.platform.layout,
        }
    }

    /// One record from the supervisor.
    pub fn on_record(&mut self, now_ms: u64, record: ToSession, desk: &mut impl Desk) -> Next {
        match record {
            ToSession::End(_) => return self.end(desk),
            ToSession::Start(start) if !self.started => self.start(*start, desk),
            ToSession::Start(_) => return self.reject(desk),
            _ if !self.started => return self.reject(desk),
            ToSession::Attached => {
                self.attached = true;
                self.send_screen(now_ms, desk);
                let apps = self.tiles.apps.iter().map(|a| a.label.clone()).collect();
                self.send_ctl(CtlS2c::Apps(apps), desk);
                desk.picture(true);
            }
            ToSession::Detached => {
                self.release_all(desk);
                self.attached = false;
                desk.picture(false);
            }
            ToSession::Input { channel, message } => {
                return self.input(now_ms, channel, &message, desk);
            }
            ToSession::SecureUntil(t) => {
                self.secure_until_ms = t;
                self.refresh(now_ms, desk);
            }
            ToSession::Path(p) => desk.path(p),
            ToSession::Locked(_) => {}
            ToSession::Sas => desk.sas(),
        }
        Next::Continue
    }

    /// The supervisor's pipe closed or broke: let go of everything and lock.
    pub fn supervisor_gone(&mut self, desk: &mut impl Desk) -> Next {
        self.end(desk)
    }

    /// The screen changed hands between the desktops, or its size changed.
    pub fn screen_changed(
        &mut self,
        now_ms: u64,
        desktop: Desktop,
        size: (u16, u16),
        desk: &mut impl Desk,
    ) {
        if desktop == self.platform.desktop && size == self.platform.size {
            return;
        }
        self.platform.desktop = desktop;
        self.platform.size = size;
        // The lock screen, the sign-in screen and admin prompts are always shown whole.
        if secure(desktop) {
            self.view_mode = ViewMode::Whole;
        }
        if self.started {
            self.bump(now_ms, desk);
            if desktop == Desktop::User {
                self.run_waiting(now_ms, desk);
            }
        }
    }

    /// The focus region changed, or became (un)available.
    pub fn set_focus_region(&mut self, now_ms: u64, focus: Option<Rect>, desk: &mut impl Desk) {
        if self.focus == focus {
            return;
        }
        self.focus = focus;
        if self.view_mode == ViewMode::Focus {
            if focus.is_none() {
                self.view_mode = ViewMode::Whole;
            }
            if self.started {
                self.bump(now_ms, desk);
            }
        }
    }

    /// The media side's figures changed. A change of size goes out at once; a change of
    /// rung or frame rate at most twice a second.
    pub fn set_picture(&mut self, now_ms: u64, picture: Picture, desk: &mut impl Desk) {
        let old = self.picture.replace(picture);
        if !self.started || !self.attached || old == Some(picture) {
            return;
        }
        if old.is_some_and(|o| o.encoded == picture.encoded)
            && now_ms < self.last_screen_ms + PICTURE_SCREEN_GAP_MS
        {
            self.screen_due = true;
        } else {
            self.send_screen(now_ms, desk);
        }
    }

    /// Timers: the secure window running out, waiting tiles, a delayed `SCREEN`.
    pub fn tick(&mut self, now_ms: u64, desk: &mut impl Desk) {
        if !self.started {
            return;
        }
        while let Some(w) = self.waiting.front().copied() {
            if now_ms < w.deadline_ms {
                break;
            }
            self.waiting.pop_front();
            self.report_tile(w.tile, w.arg, TileOutcome::Dropped, desk);
        }
        if self.screen_due && now_ms >= self.last_screen_ms + PICTURE_SCREEN_GAP_MS {
            self.send_screen(now_ms, desk);
        } else {
            self.refresh(now_ms, desk);
        }
    }

    // ---- records ---------------------------------------------------------------------

    fn start(&mut self, start: Start, desk: &mut impl Desk) {
        self.started = true;
        self.gen_ = if start.first_gen == 0 {
            1
        } else {
            start.first_gen
        };
        self.secure_until_ms = start.secure_until_ms;
        self.tiles = start.tiles;
        // A helper started in the middle of a session lets go first, in case the one
        // before it was holding a modifier or a button (section 4.6).
        self.release_inherited(desk);
        desk.send(FromSession::Ready);
        desk.send(FromSession::Desktop {
            gen_: self.gen_,
            desktop: self.platform.desktop,
        });
    }

    /// Lets go of every modifier key and mouse button, whoever pressed it: a helper before
    /// this one may have stopped while holding one down.
    fn release_inherited(&mut self, desk: &mut impl Desk) {
        for (scancode, extended) in MODIFIERS {
            desk.inject(Op::Key {
                scancode,
                extended,
                down: false,
            });
        }
        for button in BUTTONS {
            desk.inject(Op::Button {
                button,
                down: false,
                at: None,
            });
        }
    }

    fn end(&mut self, desk: &mut impl Desk) -> Next {
        if !self.started {
            self.release_inherited(desk);
        }
        self.release_all(desk);
        if self.attached {
            desk.picture(false);
            self.attached = false;
        }
        desk.lock();
        desk.send(FromSession::LockDone);
        Next::Exit
    }

    fn reject(&mut self, desk: &mut impl Desk) -> Next {
        // The supervisor ends the session with reason 9 and sends END, which locks.
        self.release_all(desk);
        desk.send(FromSession::Reject);
        Next::Continue
    }

    // ---- input -----------------------------------------------------------------------

    fn input(
        &mut self,
        now_ms: u64,
        channel: Channel,
        message: &[u8],
        desk: &mut impl Desk,
    ) -> Next {
        let open = self.input_open(now_ms);
        let applied = match channel {
            Channel::Ctl => match CtlC2s::decode(message) {
                Ok(m) => {
                    if m.lets_go() {
                        self.apply_ctl(now_ms, m, desk);
                        true
                    } else if !open || m.gen_().is_some_and(|g| g != self.gen_) {
                        false
                    } else {
                        self.apply_ctl(now_ms, m, desk);
                        true
                    }
                }
                Err(_) => return self.reject(desk),
            },
            Channel::Ptr => match PtrC2s::decode(message) {
                Ok(m) if open && m.gen_() == self.gen_ => {
                    self.apply_ptr(m, desk);
                    true
                }
                Ok(_) => false,
                Err(_) => return self.reject(desk),
            },
            Channel::Auth => return self.reject(desk),
        };
        if applied
            && self
                .last_activity_ms
                .is_none_or(|t| now_ms >= t + ACTIVITY_GAP_MS)
        {
            self.last_activity_ms = Some(now_ms);
            desk.send(FromSession::Activity);
        }
        Next::Continue
    }

    fn pixel(&self, x: u16, y: u16) -> (u32, u32) {
        pos::to_pixel(x, y, self.view())
    }

    fn apply_ctl(&mut self, now_ms: u64, m: CtlC2s, desk: &mut impl Desk) {
        match m {
            CtlC2s::Key {
                down,
                extended,
                scancode,
                ..
            } => {
                let key = (scancode, extended);
                if down {
                    self.held.keys.insert(key);
                } else if !self.held.keys.remove(&key) {
                    return;
                }
                desk.inject(Op::Key {
                    scancode,
                    extended,
                    down,
                });
            }
            CtlC2s::Button {
                button, down, x, y, ..
            } => {
                if down {
                    self.held.buttons.insert(button as u8);
                } else if !self.held.buttons.remove(&(button as u8)) {
                    return;
                }
                desk.inject(Op::Button {
                    button,
                    down,
                    at: Some(self.pixel(x, y)),
                });
            }
            CtlC2s::Wheel { dx, dy, x, y, .. } => {
                let (x, y) = self.pixel(x, y);
                desk.inject(Op::Wheel { dx, dy, x, y });
            }
            CtlC2s::Touch {
                phase,
                contact,
                x,
                y,
                ..
            } => {
                let at = self.pixel(x, y);
                let op = match phase {
                    TouchPhase::Down => {
                        if self.held.contacts.insert(contact, at).is_some() {
                            // Already down: a second down is a move.
                            TouchOp::Move
                        } else {
                            TouchOp::Down
                        }
                    }
                    TouchPhase::Up | TouchPhase::Cancelled => {
                        if self.held.contacts.remove(&contact).is_none() {
                            return;
                        }
                        if phase == TouchPhase::Up {
                            TouchOp::Up
                        } else {
                            TouchOp::Cancel
                        }
                    }
                };
                desk.inject(Op::Touch {
                    contact,
                    op,
                    x: at.0,
                    y: at.1,
                });
            }
            CtlC2s::Tile { tile, arg } => self.tile(now_ms, tile, arg, desk),
            CtlC2s::View(mode) => self.set_view(now_ms, mode, desk),
            CtlC2s::Text { text, .. } => {
                for c in text.chars() {
                    match c {
                        '\n' => self.tap(SC_ENTER, desk),
                        '\t' => self.tap(SC_TAB, desk),
                        c => desk.inject(Op::Char(c)),
                    }
                }
            }
            CtlC2s::Release => self.release_all(desk),
        }
    }

    fn tap(&mut self, scancode: u8, desk: &mut impl Desk) {
        for down in [true, false] {
            desk.inject(Op::Key {
                scancode,
                extended: false,
                down,
            });
        }
    }

    fn apply_ptr(&mut self, m: PtrC2s, desk: &mut impl Desk) {
        match m {
            PtrC2s::Move { x, y, .. } => {
                let (x, y) = self.pixel(x, y);
                desk.inject(Op::Move { x, y });
            }
            PtrC2s::TouchMove { contact, x, y, .. } => {
                if !self.held.contacts.contains_key(&contact) {
                    return;
                }
                let at = self.pixel(x, y);
                self.held.contacts.insert(contact, at);
                desk.inject(Op::Touch {
                    contact,
                    op: TouchOp::Move,
                    x: at.0,
                    y: at.1,
                });
            }
        }
    }

    /// Lets go of every key, button and contact held down.
    fn release_all(&mut self, desk: &mut impl Desk) {
        for (scancode, extended) in std::mem::take(&mut self.held.keys) {
            desk.inject(Op::Key {
                scancode,
                extended,
                down: false,
            });
        }
        for b in std::mem::take(&mut self.held.buttons) {
            if let Some(button) = BUTTONS.into_iter().find(|x| *x as u8 == b) {
                desk.inject(Op::Button {
                    button,
                    down: false,
                    at: None,
                });
            }
        }
        for (contact, (x, y)) in std::mem::take(&mut self.held.contacts) {
            desk.inject(Op::Touch {
                contact,
                op: TouchOp::Cancel,
                x,
                y,
            });
        }
    }

    // ---- the screen ------------------------------------------------------------------

    fn set_view(&mut self, now_ms: u64, mode: ViewMode, desk: &mut impl Desk) {
        let allowed = mode == ViewMode::Whole
            || (self.platform.caps & caps::FOCUS != 0
                && self.focus.is_some()
                && self.platform.desktop == Desktop::User);
        if !allowed || mode == self.view_mode {
            return;
        }
        self.view_mode = mode;
        self.bump(now_ms, desk);
    }

    /// The desktop, the view or the desktop size changed: a new `gen`.
    fn bump(&mut self, now_ms: u64, desk: &mut impl Desk) {
        self.gen_ = next_gen(self.gen_);
        desk.send(FromSession::Desktop {
            gen_: self.gen_,
            desktop: self.platform.desktop,
        });
        if self.attached {
            self.send_screen(now_ms, desk);
        }
    }

    /// Sends `SCREEN` when one of its fields (other than the picture's) changed.
    fn refresh(&mut self, now_ms: u64, desk: &mut impl Desk) {
        if !self.attached {
            return;
        }
        let Some(last) = self.last_screen else {
            return;
        };
        // The picture's own figures go out at their own pace (set_picture).
        let now = Screen {
            encoded: last.encoded,
            rung: last.rung,
            fps: last.fps,
            ..self.screen(now_ms)
        };
        if now != last {
            self.send_screen(now_ms, desk);
        }
    }

    fn send_screen(&mut self, now_ms: u64, desk: &mut impl Desk) {
        if !self.attached {
            return;
        }
        let screen = self.screen(now_ms);
        self.last_screen = Some(screen);
        self.last_screen_ms = now_ms;
        self.screen_due = false;
        self.send_ctl(CtlS2c::Screen(screen), desk);
    }

    fn send_ctl(&mut self, m: CtlS2c, desk: &mut impl Desk) {
        if let Ok(bytes) = m.encode() {
            desk.send(FromSession::Out(bytes));
        }
    }

    // ---- tiles (10.6) ----------------------------------------------------------------

    fn report_tile(&mut self, tile: u8, arg: u8, result: TileOutcome, desk: &mut impl Desk) {
        self.send_ctl(CtlS2c::TileResult { tile, arg, result }, desk);
        desk.send(FromSession::TileDone {
            tile,
            arg,
            result: result as u8,
        });
    }

    fn tile(&mut self, now_ms: u64, tile: u8, arg: u8, desk: &mut impl Desk) {
        let result = match tile {
            1 => {
                desk.wake_display();
                self.set_view(now_ms, ViewMode::Whole, desk);
                TileOutcome::Started
            }
            6 => {
                self.set_view(now_ms, ViewMode::Whole, desk);
                TileOutcome::Started
            }
            TILE_APP if usize::from(arg) >= self.tiles.apps.len() => TileOutcome::NoSuch,
            2..=5 if !self.available(tile, arg) => TileOutcome::Unavailable,
            2..=5 if self.platform.desktop == Desktop::User => self.run(tile, arg, desk),
            2..=5 if self.waiting.len() >= MAX_WAITING_TILES => TileOutcome::Dropped,
            2..=5 => {
                self.waiting.push_back(Waiting {
                    tile,
                    arg,
                    deadline_ms: now_ms + TILE_WAIT_MS,
                });
                TileOutcome::Waiting
            }
            _ => TileOutcome::NoSuch,
        };
        self.report_tile(tile, arg, result, desk);
    }

    fn available(&self, tile: u8, arg: u8) -> bool {
        let t = &self.tiles;
        match tile {
            2 => t.admin_shell.is_some(),
            3 => t.wsl.is_some(),
            4 => t.firstmate_window.is_some() || t.firstmate.is_some(),
            5 => t.apps.get(usize::from(arg)).is_some(),
            _ => false,
        }
    }

    fn run(&mut self, tile: u8, arg: u8, desk: &mut impl Desk) -> TileOutcome {
        let t = &self.tiles;
        if tile == 4
            && let Some(title) = &t.firstmate_window
            && desk.bring_to_front(title)
        {
            return TileOutcome::Started;
        }
        let command = match tile {
            2 => t.admin_shell.as_ref(),
            3 => t.wsl.as_ref(),
            4 => t.firstmate.as_ref(),
            5 => t.apps.get(usize::from(arg)).map(|a| &a.command),
            _ => None,
        };
        match command.map(|c| desk.launch(c)) {
            Some(Launch::Started) => TileOutcome::Started,
            Some(Launch::Failed) => TileOutcome::Failed,
            None => TileOutcome::Unavailable,
        }
    }

    fn run_waiting(&mut self, now_ms: u64, desk: &mut impl Desk) {
        for w in std::mem::take(&mut self.waiting) {
            let result = if now_ms >= w.deadline_ms {
                TileOutcome::Dropped
            } else {
                self.run(w.tile, w.arg, desk)
            };
            self.report_tile(w.tile, w.arg, result, desk);
        }
    }
}

#[cfg(test)]
mod tests;
