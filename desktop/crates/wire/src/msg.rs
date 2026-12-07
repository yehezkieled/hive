//! The messages inside sealed frames (protocol.md section 8): one type byte, then the
//! body. One enum per channel and direction, so a message can only be read on the
//! channel that carries it.
//!
//! A message that opens correctly but breaks a rule here ends the session with reason 9
//! (`protocol`). Encoders refuse to write such a message, so a correct sender never sends
//! one.

use crate::Error;
use crate::bytes::{Reader, Writer, check_len};
use crate::limits::{
    FINGERPRINT_LEN, MAX_APPS, MAX_CONTACT, MAX_CURSOR_SIDE, MAX_LABEL, MAX_TEXT, NONCE_LEN,
    SESSION_ID_LEN,
};
use crate::signoff::Assertion;

/// Message type bytes of section 8.
pub mod types {
    /// `KEEPALIVE`, auth, client to agent.
    pub const KEEPALIVE: u8 = 0x10;
    /// `TOUCH_REQ`, auth, client to agent.
    pub const TOUCH_REQ: u8 = 0x11;
    /// `TOUCH_ASSERT`, auth, client to agent.
    pub const TOUCH_ASSERT: u8 = 0x12;
    /// `CLOSE`, auth, client to agent.
    pub const CLOSE: u8 = 0x13;
    /// `LINK_REPORT`, auth, client to agent.
    pub const LINK_REPORT: u8 = 0x14;
    /// `SAS`, auth, client to agent.
    pub const SAS: u8 = 0x15;
    /// `READY`, auth, agent to client.
    pub const READY: u8 = 0x20;
    /// `TOUCH_CHALLENGE`, auth, agent to client.
    pub const TOUCH_CHALLENGE: u8 = 0x21;
    /// `TOUCH_RESULT`, auth, agent to client.
    pub const TOUCH_RESULT: u8 = 0x22;
    /// `NOTICE`, auth, agent to client.
    pub const NOTICE: u8 = 0x23;
    /// `END`, auth, agent to client.
    pub const END: u8 = 0x24;
    /// `OFF_DONE`, auth, agent to client.
    pub const OFF_DONE: u8 = 0x25;
    /// `ENROL_WAIT`, auth, agent to client.
    pub const ENROL_WAIT: u8 = 0x26;
    /// `ENROL_DONE`, auth, agent to client.
    pub const ENROL_DONE: u8 = 0x27;
    /// `KEY`, ctl, client to agent.
    pub const KEY: u8 = 0x30;
    /// `BUTTON`, ctl, client to agent.
    pub const BUTTON: u8 = 0x31;
    /// `WHEEL`, ctl, client to agent.
    pub const WHEEL: u8 = 0x32;
    /// `TOUCH`, ctl, client to agent.
    pub const TOUCH: u8 = 0x33;
    /// `TILE`, ctl, client to agent.
    pub const TILE: u8 = 0x34;
    /// `VIEW`, ctl, client to agent.
    pub const VIEW: u8 = 0x35;
    /// `TEXT`, ctl, client to agent.
    pub const TEXT: u8 = 0x36;
    /// `RELEASE`, ctl, client to agent.
    pub const RELEASE: u8 = 0x37;
    /// `MOVE`, ptr, client to agent.
    pub const MOVE: u8 = 0x40;
    /// `TOUCH_MOVE`, ptr, client to agent.
    pub const TOUCH_MOVE: u8 = 0x41;
    /// `SCREEN`, ctl, agent to client.
    pub const SCREEN: u8 = 0x50;
    /// `CURSOR_SHAPE`, ctl, agent to client.
    pub const CURSOR_SHAPE: u8 = 0x51;
    /// `CURSOR_USE`, ctl, agent to client.
    pub const CURSOR_USE: u8 = 0x52;
    /// `TILE_RESULT`, ctl, agent to client.
    pub const TILE_RESULT: u8 = 0x53;
    /// `APPS`, ctl, agent to client.
    pub const APPS: u8 = 0x54;
}

use types::*;

fn ranged(value: u8, low: u8, high: u8, field: &'static str) -> Result<u8, Error> {
    if (low..=high).contains(&value) {
        Ok(value)
    } else {
        Err(Error::Range(field))
    }
}

fn start(message: &[u8]) -> Result<(u8, Reader<'_>), Error> {
    let (&kind, body) = message.split_first().ok_or(Error::Empty)?;
    Ok((kind, Reader::new(body)))
}

// ---- auth, client to agent (8.1) ---------------------------------------------------------

/// What a later passkey touch is for (section 6.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// 1: starts a new 5-minute secure window.
    Secure = 1,
    /// 2: sets the session's end to 60 minutes from now, and starts a secure window.
    Extend = 2,
}

impl Purpose {
    fn from_u8(value: u8) -> Result<Purpose, Error> {
        match value {
            1 => Ok(Purpose::Secure),
            2 => Ok(Purpose::Extend),
            _ => Err(Error::Range("purpose")),
        }
    }
}

/// The client's own link figures, written to the agent's log (`LINK_REPORT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkReport {
    /// Seconds measured.
    pub seconds: u8,
    /// Median round trip, ms.
    pub rtt_p50_ms: u16,
    /// 95th-percentile round trip, ms.
    pub rtt_p95_ms: u16,
    /// Packets lost per thousand.
    pub loss_permille: u16,
    /// Kbit/s received.
    pub kbps: u32,
    /// Frames a second.
    pub fps: u8,
    /// The rung shown.
    pub rung: u8,
}

/// `auth` channel, client to agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthC2s {
    /// Every 5 s.
    Keepalive,
    /// Ask for a passkey touch.
    TouchReq(Purpose),
    /// The passkey's answer to a `TOUCH_CHALLENGE`.
    TouchAssert(Assertion),
    /// End the session with reason 1.
    Close,
    /// The link test's figures.
    LinkReport(LinkReport),
    /// Ask for Ctrl+Alt+Del.
    Sas,
}

impl AuthC2s {
    /// The message's bytes.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        Ok(match self {
            AuthC2s::Keepalive => vec![KEEPALIVE],
            AuthC2s::TouchReq(p) => vec![TOUCH_REQ, *p as u8],
            AuthC2s::TouchAssert(a) => a.write(Writer::new(TOUCH_ASSERT))?.finish(),
            AuthC2s::Close => vec![CLOSE],
            AuthC2s::LinkReport(r) => Writer::new(LINK_REPORT)
                .u8(r.seconds)
                .u16(r.rtt_p50_ms)
                .u16(r.rtt_p95_ms)
                .u16(r.loss_permille)
                .u32(r.kbps)
                .u8(r.fps)
                .u8(r.rung)
                .finish(),
            AuthC2s::Sas => vec![SAS],
        })
    }

    /// Reads one.
    pub fn decode(message: &[u8]) -> Result<AuthC2s, Error> {
        let (kind, mut r) = start(message)?;
        let out = match kind {
            KEEPALIVE => AuthC2s::Keepalive,
            TOUCH_REQ => AuthC2s::TouchReq(Purpose::from_u8(r.u8()?)?),
            TOUCH_ASSERT => AuthC2s::TouchAssert(Assertion::read(&mut r)?),
            CLOSE => AuthC2s::Close,
            LINK_REPORT => AuthC2s::LinkReport(LinkReport {
                seconds: r.u8()?,
                rtt_p50_ms: r.u16()?,
                rtt_p95_ms: r.u16()?,
                loss_permille: r.u16()?,
                kbps: r.u32()?,
                fps: r.u8()?,
                rung: r.u8()?,
            }),
            SAS => AuthC2s::Sas,
            other => return Err(Error::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

// ---- auth, agent to client (8.2) ---------------------------------------------------------

/// The path the picture takes, as `READY`, `NOTICE` and the session helper's `PATH` give
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    /// 0: not known.
    Unknown = 0,
    /// 1: direct.
    Direct = 1,
    /// 2: through a shared Tailscale relay.
    Relay = 2,
    /// 3: through a peer relay.
    PeerRelay = 3,
}

impl Path {
    /// The path for its byte.
    pub fn from_u8(value: u8) -> Result<Path, Error> {
        match value {
            0 => Ok(Path::Unknown),
            1 => Ok(Path::Direct),
            2 => Ok(Path::Relay),
            3 => Ok(Path::PeerRelay),
            _ => Err(Error::Range("path")),
        }
    }
}

/// Why a session ended (section 4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// 1: the client sent `CLOSE`.
    Closed = 1,
    /// 2: the session length ran out.
    Time = 2,
    /// 3: 15 minutes without input.
    Idle = 3,
    /// 4: 60 s without a valid `auth` message.
    Silence = 4,
    /// 5: a new sign-off took the session over; sent to the old connection only.
    Replaced = 5,
    /// 6: turned off.
    Off = 6,
    /// 7: a helper failed and could not be restarted.
    Fault = 7,
    /// 8: the service is stopping or Windows is shutting down.
    Stopping = 8,
    /// 9: a frame did not open, or a message broke a rule.
    Protocol = 9,
    /// 10: the device is no longer enrolled or vouched for.
    Device = 10,
}

impl EndReason {
    /// The reason for its byte.
    pub fn from_u8(value: u8) -> Result<EndReason, Error> {
        use EndReason::*;
        [
            Closed, Time, Idle, Silence, Replaced, Off, Fault, Stopping, Protocol, Device,
        ]
        .into_iter()
        .find(|r| *r as u8 == value)
        .ok_or(Error::Range("end reason"))
    }

    /// The fixed word the audit log uses.
    pub fn word(self) -> &'static str {
        match self {
            EndReason::Closed => "closed",
            EndReason::Time => "time",
            EndReason::Idle => "idle",
            EndReason::Silence => "silence",
            EndReason::Replaced => "replaced",
            EndReason::Off => "off",
            EndReason::Fault => "fault",
            EndReason::Stopping => "stopping",
            EndReason::Protocol => "protocol",
            EndReason::Device => "device",
        }
    }
}

/// `READY`: the session is open, with the agent's clock and limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    /// 16 bytes.
    pub session_id: [u8; SESSION_ID_LEN],
    /// True when this connection came back to a live session (2), false for a new one (1).
    pub came_back: bool,
    /// The agent's clock now, Unix ms.
    pub now_ms: u64,
    /// The session's end, Unix ms.
    pub ends_ms: u64,
    /// The secure window's end, Unix ms.
    pub secure_until_ms: u64,
    /// The idle limit, s.
    pub idle_s: u16,
    /// The silence limit, s.
    pub silence_s: u16,
    /// The picture's path.
    pub path: Path,
    /// The enrolled device's label.
    pub label: String,
}

/// Whether a device label is allowed: 1 to 32 of letters, digits, space, `.`, `_`, `-`
/// (section 6.8).
pub fn label_ok(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= MAX_LABEL
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'_' | b'-'))
}

/// `NOTICE` kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// 1: the session ends in this many seconds.
    EndsIn(u64),
    /// 2: idle ends it in this many seconds.
    IdleIn(u64),
    /// 3: the path changed.
    PathChanged(Path),
}

/// `auth` channel, agent to client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthS2c {
    /// The session is open.
    Ready(Ready),
    /// Sign this nonce for a touch.
    TouchChallenge {
        /// What the touch is for.
        purpose: Purpose,
        /// 32 random bytes, good for 60 s and one answer.
        nonce: [u8; NONCE_LEN],
    },
    /// The touch's outcome.
    TouchResult {
        /// What the touch was for.
        purpose: Purpose,
        /// Whether it verified.
        ok: bool,
        /// The session's end, Unix ms.
        ends_ms: u64,
        /// The secure window's end, Unix ms.
        secure_until_ms: u64,
    },
    /// Something the page shows.
    Notice(Notice),
    /// The session ended.
    End(EndReason),
    /// The agent is now off.
    OffDone,
    /// Enrolment waits for the console; the passkey's fingerprint.
    EnrolWait([u8; FINGERPRINT_LEN]),
    /// Enrolment ended: true when the device was enrolled.
    EnrolDone(bool),
}

impl AuthS2c {
    /// The message's bytes.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        Ok(match self {
            AuthS2c::Ready(m) => {
                if !label_ok(&m.label) {
                    return Err(Error::Range("label"));
                }
                Writer::new(READY)
                    .bytes(&m.session_id)
                    .u8(if m.came_back { 2 } else { 1 })
                    .u64(m.now_ms)
                    .u64(m.ends_ms)
                    .u64(m.secure_until_ms)
                    .u16(m.idle_s)
                    .u16(m.silence_s)
                    .u8(m.path as u8)
                    .short(m.label.as_bytes())
                    .finish()
            }
            AuthS2c::TouchChallenge { purpose, nonce } => Writer::new(TOUCH_CHALLENGE)
                .u8(*purpose as u8)
                .bytes(nonce)
                .finish(),
            AuthS2c::TouchResult {
                purpose,
                ok,
                ends_ms,
                secure_until_ms,
            } => Writer::new(TOUCH_RESULT)
                .u8(*purpose as u8)
                .flag(*ok)
                .u64(*ends_ms)
                .u64(*secure_until_ms)
                .finish(),
            AuthS2c::Notice(n) => {
                let (kind, value) = match n {
                    Notice::EndsIn(s) => (1, *s),
                    Notice::IdleIn(s) => (2, *s),
                    Notice::PathChanged(p) => (3, *p as u64),
                };
                Writer::new(NOTICE).u8(kind).u64(value).finish()
            }
            AuthS2c::End(reason) => vec![END, *reason as u8],
            AuthS2c::OffDone => vec![OFF_DONE],
            AuthS2c::EnrolWait(fp) => Writer::new(ENROL_WAIT).bytes(fp).finish(),
            AuthS2c::EnrolDone(ok) => vec![ENROL_DONE, u8::from(*ok)],
        })
    }

    /// Reads one.
    pub fn decode(message: &[u8]) -> Result<AuthS2c, Error> {
        let (kind, mut r) = start(message)?;
        let out = match kind {
            READY => {
                let session_id = r.array()?;
                let came_back = match r.u8()? {
                    1 => false,
                    2 => true,
                    _ => return Err(Error::Range("ready state")),
                };
                let now_ms = r.u64()?;
                let ends_ms = r.u64()?;
                let secure_until_ms = r.u64()?;
                let idle_s = r.u16()?;
                let silence_s = r.u16()?;
                let path = Path::from_u8(r.u8()?)?;
                let label = std::str::from_utf8(r.short(MAX_LABEL)?)
                    .map_err(|_| Error::Range("label"))?
                    .to_owned();
                if !label_ok(&label) {
                    return Err(Error::Range("label"));
                }
                AuthS2c::Ready(Ready {
                    session_id,
                    came_back,
                    now_ms,
                    ends_ms,
                    secure_until_ms,
                    idle_s,
                    silence_s,
                    path,
                    label,
                })
            }
            TOUCH_CHALLENGE => AuthS2c::TouchChallenge {
                purpose: Purpose::from_u8(r.u8()?)?,
                nonce: r.array()?,
            },
            TOUCH_RESULT => AuthS2c::TouchResult {
                purpose: Purpose::from_u8(r.u8()?)?,
                ok: r.flag("touch result")?,
                ends_ms: r.u64()?,
                secure_until_ms: r.u64()?,
            },
            NOTICE => {
                let kind = r.u8()?;
                let value = r.u64()?;
                AuthS2c::Notice(match kind {
                    1 => Notice::EndsIn(value),
                    2 => Notice::IdleIn(value),
                    3 => Notice::PathChanged(Path::from_u8(
                        u8::try_from(value).map_err(|_| Error::Range("path"))?,
                    )?),
                    _ => return Err(Error::Range("notice kind")),
                })
            }
            END => AuthS2c::End(EndReason::from_u8(r.u8()?)?),
            OFF_DONE => AuthS2c::OffDone,
            ENROL_WAIT => AuthS2c::EnrolWait(r.array()?),
            ENROL_DONE => AuthS2c::EnrolDone(r.flag("enrol result")?),
            other => return Err(Error::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

// ---- ctl, client to agent (8.3) ----------------------------------------------------------

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// 0.
    Left = 0,
    /// 1.
    Right = 1,
    /// 2.
    Middle = 2,
    /// 3.
    Back = 3,
    /// 4.
    Forward = 4,
}

impl Button {
    fn from_u8(value: u8) -> Result<Button, Error> {
        use Button::*;
        [Left, Right, Middle, Back, Forward]
            .into_iter()
            .find(|b| *b as u8 == value)
            .ok_or(Error::Range("button"))
    }
}

/// A touch contact's phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    /// 0.
    Down = 0,
    /// 1.
    Up = 1,
    /// 2.
    Cancelled = 2,
}

impl TouchPhase {
    fn from_u8(value: u8) -> Result<TouchPhase, Error> {
        match value {
            0 => Ok(TouchPhase::Down),
            1 => Ok(TouchPhase::Up),
            2 => Ok(TouchPhase::Cancelled),
            _ => Err(Error::Range("touch phase")),
        }
    }
}

/// Which part of the desktop is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    /// 0: the whole screen.
    Whole = 0,
    /// 1: the focus region.
    Focus = 1,
}

impl ViewMode {
    fn from_u8(value: u8) -> Result<ViewMode, Error> {
        match value {
            0 => Ok(ViewMode::Whole),
            1 => Ok(ViewMode::Focus),
            _ => Err(Error::Range("view mode")),
        }
    }
}

/// The tile whose place in the list is an argument (section 8.3).
pub const TILE_APP: u8 = 5;

/// `ctl` channel, client to agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtlC2s {
    /// A keyboard scancode (set 1, make code, `01` to `7F`).
    Key {
        /// The `gen` of the `SCREEN` the client was showing.
        gen_: u16,
        /// Pressed (true) or released.
        down: bool,
        /// The extended-key (`E0`) prefix.
        extended: bool,
        /// The scancode.
        scancode: u8,
    },
    /// A mouse button at a position.
    Button {
        /// The `gen`.
        gen_: u16,
        /// Which button.
        button: Button,
        /// Pressed (true) or released.
        down: bool,
        /// Position across the view, 0 to 65535.
        x: u16,
        /// Position down the view, 0 to 65535.
        y: u16,
    },
    /// A wheel turn at a position; 120 is one notch, positive is away from the user.
    Wheel {
        /// The `gen`.
        gen_: u16,
        /// Horizontal.
        dx: i16,
        /// Vertical.
        dy: i16,
        /// Position across the view.
        x: u16,
        /// Position down the view.
        y: u16,
    },
    /// A touch contact going down, up or cancelled.
    Touch {
        /// The `gen`.
        gen_: u16,
        /// The phase.
        phase: TouchPhase,
        /// The contact, 0 to 9.
        contact: u8,
        /// Position across the view.
        x: u16,
        /// Position down the view.
        y: u16,
    },
    /// One of the six tiles.
    Tile {
        /// 1 to 6.
        tile: u8,
        /// The app's place in `APPS` for tile 5; 0 for every other tile.
        arg: u8,
    },
    /// Show the whole screen or the focus region.
    View(ViewMode),
    /// Characters to type.
    Text {
        /// The `gen`.
        gen_: u16,
        /// 1 to 4096 bytes of UTF-8, no control characters but line feed and tab.
        text: String,
    },
    /// Release every key, button and contact held down.
    Release,
}

/// Whether `TEXT` may carry this text (section 8.3).
pub fn text_ok(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_TEXT
        && text
            .chars()
            .all(|c| c == '\n' || c == '\t' || (c >= ' ' && c != '\u{7f}'))
}

impl CtlC2s {
    /// The message's bytes, or an error when a field is out of range.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        Ok(match self {
            CtlC2s::Key {
                gen_,
                down,
                extended,
                scancode,
            } => {
                ranged(*scancode, 0x01, 0x7F, "scancode")?;
                Writer::new(KEY)
                    .u16(*gen_)
                    .u8(u8::from(*down) | (u8::from(*extended) << 1))
                    .u8(*scancode)
                    .finish()
            }
            CtlC2s::Button {
                gen_,
                button,
                down,
                x,
                y,
            } => Writer::new(BUTTON)
                .u16(*gen_)
                .u8(*button as u8)
                .flag(*down)
                .u16(*x)
                .u16(*y)
                .finish(),
            CtlC2s::Wheel { gen_, dx, dy, x, y } => Writer::new(WHEEL)
                .u16(*gen_)
                .i16(*dx)
                .i16(*dy)
                .u16(*x)
                .u16(*y)
                .finish(),
            CtlC2s::Touch {
                gen_,
                phase,
                contact,
                x,
                y,
            } => {
                ranged(*contact, 0, MAX_CONTACT, "contact")?;
                Writer::new(TOUCH)
                    .u16(*gen_)
                    .u8(*phase as u8)
                    .u8(*contact)
                    .u16(*x)
                    .u16(*y)
                    .finish()
            }
            CtlC2s::Tile { tile, arg } => {
                check_tile(*tile, *arg)?;
                vec![TILE, *tile, *arg]
            }
            CtlC2s::View(mode) => vec![VIEW, *mode as u8],
            CtlC2s::Text { gen_, text } => {
                if !text_ok(text) {
                    return Err(Error::Range("text"));
                }
                Writer::new(TEXT)
                    .u16(*gen_)
                    .u16(text.len() as u16)
                    .bytes(text.as_bytes())
                    .finish()
            }
            CtlC2s::Release => vec![RELEASE],
        })
    }

    /// Reads one.
    pub fn decode(message: &[u8]) -> Result<CtlC2s, Error> {
        let (kind, mut r) = start(message)?;
        let out = match kind {
            KEY => {
                let gen_ = r.u16()?;
                let flags = r.u8()?;
                if flags & !0b11 != 0 {
                    return Err(Error::Range("key flags"));
                }
                let scancode = ranged(r.u8()?, 0x01, 0x7F, "scancode")?;
                CtlC2s::Key {
                    gen_,
                    down: flags & 1 != 0,
                    extended: flags & 2 != 0,
                    scancode,
                }
            }
            BUTTON => CtlC2s::Button {
                gen_: r.u16()?,
                button: Button::from_u8(r.u8()?)?,
                down: r.flag("button state")?,
                x: r.u16()?,
                y: r.u16()?,
            },
            WHEEL => CtlC2s::Wheel {
                gen_: r.u16()?,
                dx: r.i16()?,
                dy: r.i16()?,
                x: r.u16()?,
                y: r.u16()?,
            },
            TOUCH => CtlC2s::Touch {
                gen_: r.u16()?,
                phase: TouchPhase::from_u8(r.u8()?)?,
                contact: ranged(r.u8()?, 0, MAX_CONTACT, "contact")?,
                x: r.u16()?,
                y: r.u16()?,
            },
            TILE => {
                let tile = r.u8()?;
                let arg = r.u8()?;
                check_tile(tile, arg)?;
                CtlC2s::Tile { tile, arg }
            }
            VIEW => CtlC2s::View(ViewMode::from_u8(r.u8()?)?),
            TEXT => {
                let gen_ = r.u16()?;
                let raw = r.long(MAX_TEXT)?;
                let text = std::str::from_utf8(raw).map_err(|_| Error::Range("text"))?;
                if !text_ok(text) {
                    return Err(Error::Range("text"));
                }
                CtlC2s::Text {
                    gen_,
                    text: text.to_owned(),
                }
            }
            RELEASE => CtlC2s::Release,
            other => return Err(Error::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }

    /// Whether this message lets go of something held. These are applied whatever the
    /// `gen` and while input is closed (section 8.6).
    pub fn lets_go(&self) -> bool {
        match self {
            CtlC2s::Key { down, .. } | CtlC2s::Button { down, .. } => !down,
            CtlC2s::Touch { phase, .. } => *phase != TouchPhase::Down,
            CtlC2s::Release => true,
            _ => false,
        }
    }

    /// The `gen` a positional or typing message carries.
    pub fn gen_(&self) -> Option<u16> {
        match self {
            CtlC2s::Key { gen_, .. }
            | CtlC2s::Button { gen_, .. }
            | CtlC2s::Wheel { gen_, .. }
            | CtlC2s::Touch { gen_, .. }
            | CtlC2s::Text { gen_, .. } => Some(*gen_),
            CtlC2s::Tile { .. } | CtlC2s::View(_) | CtlC2s::Release => None,
        }
    }
}

/// Tiles 1 to 6; the argument is a place in the app list for tile 5 and 0 otherwise. A
/// place past the end of the list is not a protocol error: the agent answers
/// `TILE_RESULT` 3 (section 8.5).
fn check_tile(tile: u8, arg: u8) -> Result<(), Error> {
    ranged(tile, 1, 6, "tile")?;
    if tile != TILE_APP && arg != 0 {
        return Err(Error::Range("tile arg"));
    }
    Ok(())
}

// ---- ptr, client to agent (8.4) ----------------------------------------------------------

/// `ptr` channel, client to agent: lossy, newest wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtrC2s {
    /// The pointer moved.
    Move {
        /// The `gen`.
        gen_: u16,
        /// Position across the view.
        x: u16,
        /// Position down the view.
        y: u16,
    },
    /// A touch contact moved.
    TouchMove {
        /// The `gen`.
        gen_: u16,
        /// The contact, 0 to 9.
        contact: u8,
        /// Position across the view.
        x: u16,
        /// Position down the view.
        y: u16,
    },
}

impl PtrC2s {
    /// The message's bytes.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        Ok(match self {
            PtrC2s::Move { gen_, x, y } => Writer::new(MOVE).u16(*gen_).u16(*x).u16(*y).finish(),
            PtrC2s::TouchMove {
                gen_,
                contact,
                x,
                y,
            } => {
                ranged(*contact, 0, MAX_CONTACT, "contact")?;
                Writer::new(TOUCH_MOVE)
                    .u16(*gen_)
                    .u8(*contact)
                    .u16(*x)
                    .u16(*y)
                    .finish()
            }
        })
    }

    /// Reads one.
    pub fn decode(message: &[u8]) -> Result<PtrC2s, Error> {
        let (kind, mut r) = start(message)?;
        let out = match kind {
            MOVE => PtrC2s::Move {
                gen_: r.u16()?,
                x: r.u16()?,
                y: r.u16()?,
            },
            TOUCH_MOVE => PtrC2s::TouchMove {
                gen_: r.u16()?,
                contact: ranged(r.u8()?, 0, MAX_CONTACT, "contact")?,
                x: r.u16()?,
                y: r.u16()?,
            },
            other => return Err(Error::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }

    /// The `gen` it carries.
    pub fn gen_(&self) -> u16 {
        match self {
            PtrC2s::Move { gen_, .. } | PtrC2s::TouchMove { gen_, .. } => *gen_,
        }
    }
}

// ---- ctl, agent to client (8.5) ----------------------------------------------------------

/// What the screen shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    /// 0: the user's desktop.
    User = 0,
    /// 1: the lock or sign-in screen.
    Lock = 1,
    /// 2: an admin prompt or another secure screen.
    Secure = 2,
}

impl Desktop {
    fn from_u8(value: u8) -> Result<Desktop, Error> {
        match value {
            0 => Ok(Desktop::User),
            1 => Ok(Desktop::Lock),
            2 => Ok(Desktop::Secure),
            _ => Err(Error::Range("desktop")),
        }
    }
}

/// `SCREEN` capability bits.
pub mod caps {
    /// Bit 0: touch input.
    pub const TOUCH: u16 = 1 << 0;
    /// Bit 1: Ctrl+Alt+Del.
    pub const SAS: u16 = 1 << 1;
    /// Bit 2: the focus region.
    pub const FOCUS: u16 = 1 << 2;
    /// Bit 3: text input.
    pub const TEXT: u16 = 1 << 3;
}

/// A rectangle of the desktop, in desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub left: u16,
    /// Top edge.
    pub top: u16,
    /// Width.
    pub width: u16,
    /// Height.
    pub height: u16,
}

/// `SCREEN`: 30 bytes of body describing the picture and how input is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screen {
    /// The `gen` input must carry.
    pub gen_: u16,
    /// What the screen shows.
    pub desktop: Desktop,
    /// Whether input is open (false on a secure screen once the secure window ran out).
    pub input_open: bool,
    /// Whole screen or focus region.
    pub view_mode: ViewMode,
    /// The desktop's width and height.
    pub desktop_size: (u16, u16),
    /// The view, in desktop pixels.
    pub view: Rect,
    /// The encoded picture's width and height.
    pub encoded: (u16, u16),
    /// The rung, 1 to 4.
    pub rung: u8,
    /// Frames a second.
    pub fps: u8,
    /// Capability bits; unknown bits are kept, not refused (section 14).
    pub caps: u16,
    /// The keyboard layout (a Windows `KLID`-style number).
    pub layout: u32,
}

/// `CURSOR_SHAPE`: a pointer image the client draws itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShape {
    /// The id it is cached under.
    pub shape: u16,
    /// Hot spot, inside the shape.
    pub hot_x: u8,
    /// Hot spot, inside the shape.
    pub hot_y: u8,
    /// 1 to 64.
    pub width: u8,
    /// 1 to 64.
    pub height: u8,
    /// `width * height * 4` bytes of RGBA, not premultiplied.
    pub rgba: Vec<u8>,
}

/// `TILE_RESULT` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileOutcome {
    /// 0: started.
    Started = 0,
    /// 1: waiting for the PC to be unlocked.
    Waiting = 1,
    /// 2: dropped after waiting 2 minutes.
    Dropped = 2,
    /// 3: no such tile or app.
    NoSuch = 3,
    /// 4: could not start.
    Failed = 4,
    /// 5: not available on this PC.
    Unavailable = 5,
}

impl TileOutcome {
    fn from_u8(value: u8) -> Result<TileOutcome, Error> {
        use TileOutcome::*;
        [Started, Waiting, Dropped, NoSuch, Failed, Unavailable]
            .into_iter()
            .find(|o| *o as u8 == value)
            .ok_or(Error::Range("tile result"))
    }
}

/// `ctl` channel, agent to client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtlS2c {
    /// The picture and how input is read.
    Screen(Screen),
    /// A pointer image.
    CursorShape(CursorShape),
    /// Which pointer image to draw, and whether at all.
    CursorUse {
        /// The id.
        shape: u16,
        /// Visible or hidden.
        visible: bool,
    },
    /// A tile's outcome.
    TileResult {
        /// The tile.
        tile: u8,
        /// Its argument.
        arg: u8,
        /// What happened.
        result: TileOutcome,
    },
    /// The app list's labels.
    Apps(Vec<String>),
}

impl CtlS2c {
    /// The message's bytes.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        Ok(match self {
            CtlS2c::Screen(s) => {
                ranged(s.rung, 1, 4, "rung")?;
                Writer::new(SCREEN)
                    .u16(s.gen_)
                    .u8(s.desktop as u8)
                    .flag(s.input_open)
                    .u8(s.view_mode as u8)
                    .u16(s.desktop_size.0)
                    .u16(s.desktop_size.1)
                    .u16(s.view.left)
                    .u16(s.view.top)
                    .u16(s.view.width)
                    .u16(s.view.height)
                    .u16(s.encoded.0)
                    .u16(s.encoded.1)
                    .u8(s.rung)
                    .u8(s.fps)
                    .u16(s.caps)
                    .u32(s.layout)
                    .finish()
            }
            CtlS2c::CursorShape(c) => {
                check_cursor(c)?;
                Writer::new(CURSOR_SHAPE)
                    .u16(c.shape)
                    .u8(c.hot_x)
                    .u8(c.hot_y)
                    .u8(c.width)
                    .u8(c.height)
                    .bytes(&c.rgba)
                    .finish()
            }
            CtlS2c::CursorUse { shape, visible } => {
                Writer::new(CURSOR_USE).u16(*shape).flag(*visible).finish()
            }
            CtlS2c::TileResult { tile, arg, result } => {
                vec![TILE_RESULT, *tile, *arg, *result as u8]
            }
            CtlS2c::Apps(labels) => {
                if labels.len() > MAX_APPS {
                    return Err(Error::Length);
                }
                let mut w = Writer::new(APPS).u8(labels.len() as u8);
                for label in labels {
                    check_len(label.as_bytes(), MAX_LABEL)?;
                    w = w.short(label.as_bytes());
                }
                w.finish()
            }
        })
    }

    /// Reads one.
    pub fn decode(message: &[u8]) -> Result<CtlS2c, Error> {
        let (kind, mut r) = start(message)?;
        let out = match kind {
            SCREEN => CtlS2c::Screen(Screen {
                gen_: r.u16()?,
                desktop: Desktop::from_u8(r.u8()?)?,
                input_open: r.flag("input")?,
                view_mode: ViewMode::from_u8(r.u8()?)?,
                desktop_size: (r.u16()?, r.u16()?),
                view: Rect {
                    left: r.u16()?,
                    top: r.u16()?,
                    width: r.u16()?,
                    height: r.u16()?,
                },
                encoded: (r.u16()?, r.u16()?),
                rung: ranged(r.u8()?, 1, 4, "rung")?,
                fps: r.u8()?,
                caps: r.u16()?,
                layout: r.u32()?,
            }),
            CURSOR_SHAPE => {
                let shape = r.u16()?;
                let hot_x = r.u8()?;
                let hot_y = r.u8()?;
                let width = r.u8()?;
                let height = r.u8()?;
                if width == 0 || width > MAX_CURSOR_SIDE || height == 0 || height > MAX_CURSOR_SIDE
                {
                    return Err(Error::Range("cursor size"));
                }
                let rgba = r
                    .take(usize::from(width) * usize::from(height) * 4)?
                    .to_vec();
                let c = CursorShape {
                    shape,
                    hot_x,
                    hot_y,
                    width,
                    height,
                    rgba,
                };
                check_cursor(&c)?;
                CtlS2c::CursorShape(c)
            }
            CURSOR_USE => CtlS2c::CursorUse {
                shape: r.u16()?,
                visible: r.flag("visible")?,
            },
            TILE_RESULT => CtlS2c::TileResult {
                tile: r.u8()?,
                arg: r.u8()?,
                result: TileOutcome::from_u8(r.u8()?)?,
            },
            APPS => {
                let count = usize::from(r.u8()?);
                if count > MAX_APPS {
                    return Err(Error::Length);
                }
                let labels = (0..count)
                    .map(|_| {
                        let raw = r.short(MAX_LABEL)?;
                        std::str::from_utf8(raw)
                            .map(str::to_owned)
                            .map_err(|_| Error::Range("app label"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                CtlS2c::Apps(labels)
            }
            other => return Err(Error::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

fn check_cursor(c: &CursorShape) -> Result<(), Error> {
    if c.width == 0 || c.width > MAX_CURSOR_SIDE || c.height == 0 || c.height > MAX_CURSOR_SIDE {
        return Err(Error::Range("cursor size"));
    }
    if c.hot_x >= c.width || c.hot_y >= c.height {
        return Err(Error::Range("cursor hot spot"));
    }
    if c.rgba.len() != usize::from(c.width) * usize::from(c.height) * 4 {
        return Err(Error::Length);
    }
    Ok(())
}
