//! Supervisor and session helper (protocol.md section 10.4). Frames of at most 64 KiB.
//!
//! The session helper holds no session key. The supervisor opens every sealed frame and
//! hands it what was inside a `ctl` or `ptr` frame, uninterpreted ([`ToSession::Input`]);
//! the session helper checks it by the rules of section 8. In the other direction it
//! gives the supervisor a `ctl` message to seal ([`FromSession::Out`]).

use hive_desktop_audit::FaultWord;
use hive_desktop_wire::Channel;
use hive_desktop_wire::limits::{MAX_APPS, MAX_LABEL};
use hive_desktop_wire::msg::{Desktop, EndReason};

use crate::bytes::{In, Out};
use crate::net::CIPHERTEXT_SLOT;
use crate::{Frame, PipeError, encode_frame};

/// The longest program path in a tile command, in bytes.
pub const MAX_PROGRAM: usize = 1024;
/// The longest argument string in a tile command, in bytes.
pub const MAX_ARGS: usize = 2048;
/// The longest window title tile 4 looks for, in bytes.
pub const MAX_WINDOW_TITLE: usize = 256;

/// A fixed command from the settings file, which only an administrator can change
/// (section 10.6). No byte of any network message ever becomes part of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// The program's full path.
    pub program: String,
    /// Its arguments, as one Windows command-line string.
    pub args: String,
    /// Start it through Windows' "run as administrator" verb, so Windows shows its own
    /// admin prompt (tile 2).
    pub elevate: bool,
}

/// One entry of the app list (tile 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    /// What the page shows: 1 to 32 bytes.
    pub label: String,
    /// What it starts.
    pub command: Command,
}

/// What the tiles start, from the settings (section 10.6). A tile with no command answers
/// `TILE_RESULT` 5, "not available on this PC".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tiles {
    /// Tile 2: Windows Terminal with PowerShell, elevated.
    pub admin_shell: Option<Command>,
    /// Tile 3: Windows Terminal with the WSL profile.
    pub wsl: Option<Command>,
    /// Tile 4: the title of firstmate's window, brought to the front when it exists.
    pub firstmate_window: Option<String>,
    /// Tile 4: what to start when the window does not exist.
    pub firstmate: Option<Command>,
    /// Tile 5: the app list, at most 16.
    pub apps: Vec<App>,
}

/// `START` to the session helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    /// The first `gen` to use.
    pub first_gen: u16,
    /// The secure window's end, Unix milliseconds.
    pub secure_until_ms: u64,
    /// The tile commands and the app list.
    pub tiles: Tiles,
}

/// Record types, supervisor to session helper.
pub mod to_types {
    /// `START`.
    pub const START: u8 = 0x01;
    /// `ATTACHED`.
    pub const ATTACHED: u8 = 0x02;
    /// `INPUT`.
    pub const INPUT: u8 = 0x03;
    /// `SECURE_UNTIL`.
    pub const SECURE_UNTIL: u8 = 0x04;
    /// `PATH`.
    pub const PATH: u8 = 0x05;
    /// `LOCKED`.
    pub const LOCKED: u8 = 0x06;
    /// `SAS`.
    pub const SAS: u8 = 0x07;
    /// `DETACHED`.
    pub const DETACHED: u8 = 0x08;
    /// `END`.
    pub const END: u8 = 0x09;
}

/// Record types, session helper to supervisor.
pub mod from_types {
    /// `READY`.
    pub const READY: u8 = 0x81;
    /// `OUT`.
    pub const OUT: u8 = 0x82;
    /// `ACTIVITY`.
    pub const ACTIVITY: u8 = 0x83;
    /// `DESKTOP`.
    pub const DESKTOP: u8 = 0x84;
    /// `TILE_DONE`.
    pub const TILE_DONE: u8 = 0x85;
    /// `REJECT`.
    pub const REJECT: u8 = 0x86;
    /// `LOCK_DONE`.
    pub const LOCK_DONE: u8 = 0x87;
    /// `FAULT`.
    pub const FAULT: u8 = 0x88;
}

/// Supervisor to session helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToSession {
    /// Start: the first `gen`, the tiles, the secure window's end.
    Start(Box<Start>),
    /// A connection is signed off: send `SCREEN`, the pointer shape and `APPS`; start the
    /// picture with a key frame.
    Attached,
    /// One `ctl` or `ptr` message, as the supervisor opened it.
    Input {
        /// `ctl` or `ptr`.
        channel: Channel,
        /// The message, uninterpreted.
        message: Vec<u8>,
    },
    /// The secure window's end, Unix milliseconds.
    SecureUntil(u64),
    /// The path, 0 to 3 as in `READY`.
    Path(u8),
    /// Windows' own lock notification for the screen session.
    Locked(bool),
    /// Raise Ctrl+Alt+Del.
    Sas,
    /// The connection dropped: release everything, stop the picture.
    Detached,
    /// Release everything, lock, exit.
    End(EndReason),
}

/// Session helper to supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromSession {
    /// Started.
    Ready,
    /// One `ctl` message for the supervisor to seal and send.
    Out(Vec<u8>),
    /// Input was accepted. At most once a second.
    Activity,
    /// The screen changed: the current `gen` and what it shows.
    Desktop {
        /// The `gen`.
        gen_: u16,
        /// What the screen shows.
        desktop: Desktop,
    },
    /// A tile's outcome.
    TileDone {
        /// 1 to 6.
        tile: u8,
        /// Its argument.
        arg: u8,
        /// The `TILE_RESULT` value.
        result: u8,
    },
    /// A message broke a rule of section 8: the supervisor ends the session with reason 9.
    Reject,
    /// The lock was asked of Windows.
    LockDone,
    /// A fault.
    Fault(FaultWord),
}

fn put_command(out: Out, c: &Option<Command>) -> Result<Out, PipeError> {
    Ok(match c {
        None => out.u8(0),
        Some(c) => {
            if c.program.is_empty() || c.program.len() > MAX_PROGRAM {
                return Err(PipeError::Range("program"));
            }
            if c.args.len() > MAX_ARGS {
                return Err(PipeError::Range("args"));
            }
            out.u8(1)
                .text(&c.program)
                .text(&c.args)
                .u8(u8::from(c.elevate))
        }
    })
}

fn get_flag(r: &mut In<'_>, field: &'static str) -> Result<bool, PipeError> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(PipeError::Range(field)),
    }
}

fn get_command(r: &mut In<'_>) -> Result<Option<Command>, PipeError> {
    if !get_flag(r, "command present")? {
        return Ok(None);
    }
    let program = r.text(MAX_PROGRAM, "program")?;
    if program.is_empty() {
        return Err(PipeError::Range("program"));
    }
    Ok(Some(Command {
        program,
        args: r.text(MAX_ARGS, "args")?,
        elevate: get_flag(r, "elevate")?,
    }))
}

fn desktop_from(v: u8) -> Result<Desktop, PipeError> {
    match v {
        0 => Ok(Desktop::User),
        1 => Ok(Desktop::Lock),
        2 => Ok(Desktop::Secure),
        _ => Err(PipeError::Range("desktop")),
    }
}

impl ToSession {
    /// The record's frame bytes, or an error when a field is over its bound.
    pub fn encode(&self) -> Result<Vec<u8>, PipeError> {
        use to_types::*;
        let (kind, body) = match self {
            ToSession::Start(s) => {
                let t = &s.tiles;
                if t.apps.len() > MAX_APPS {
                    return Err(PipeError::Range("apps"));
                }
                let mut out = Out::new().u16(s.first_gen).u64(s.secure_until_ms);
                out = put_command(out, &t.admin_shell)?;
                out = put_command(out, &t.wsl)?;
                out = match &t.firstmate_window {
                    None => out.u8(0),
                    Some(w) if w.is_empty() || w.len() > MAX_WINDOW_TITLE => {
                        return Err(PipeError::Range("window title"));
                    }
                    Some(w) => out.u8(1).text(w),
                };
                out = put_command(out, &t.firstmate)?;
                out = out.u8(t.apps.len() as u8);
                for app in &t.apps {
                    if app.label.is_empty() || app.label.len() > MAX_LABEL {
                        return Err(PipeError::Range("app label"));
                    }
                    out = put_command(out.text(&app.label), &Some(app.command.clone()))?;
                }
                (START, out.0)
            }
            ToSession::Attached => (ATTACHED, Vec::new()),
            ToSession::Input { channel, message } => {
                if *channel == Channel::Auth {
                    return Err(PipeError::Range("channel"));
                }
                if message.is_empty() || message.len() > CIPHERTEXT_SLOT {
                    return Err(PipeError::Range("input"));
                }
                (INPUT, Out::new().u8(*channel as u8).bytes(message).0)
            }
            ToSession::SecureUntil(t) => (SECURE_UNTIL, t.to_be_bytes().to_vec()),
            ToSession::Path(p) => {
                if *p > 3 {
                    return Err(PipeError::Range("path"));
                }
                (PATH, vec![*p])
            }
            ToSession::Locked(l) => (LOCKED, vec![u8::from(*l)]),
            ToSession::Sas => (SAS, Vec::new()),
            ToSession::Detached => (DETACHED, Vec::new()),
            ToSession::End(reason) => (END, vec![*reason as u8]),
        };
        Ok(encode_frame(kind, &body))
    }

    /// Reads a record from the supervisor (the session helper's side).
    pub fn decode(frame: &Frame) -> Result<ToSession, PipeError> {
        use to_types::*;
        let mut r = In::new(&frame.body);
        let out = match frame.kind {
            START => {
                let first_gen = r.u16()?;
                let secure_until_ms = r.u64()?;
                let admin_shell = get_command(&mut r)?;
                let wsl = get_command(&mut r)?;
                let firstmate_window = if get_flag(&mut r, "window present")? {
                    let w = r.text(MAX_WINDOW_TITLE, "window title")?;
                    if w.is_empty() {
                        return Err(PipeError::Range("window title"));
                    }
                    Some(w)
                } else {
                    None
                };
                let firstmate = get_command(&mut r)?;
                let n = r.u8()? as usize;
                if n > MAX_APPS {
                    return Err(PipeError::Range("apps"));
                }
                let mut apps = Vec::with_capacity(n);
                for _ in 0..n {
                    let label = r.text(MAX_LABEL, "app label")?;
                    if label.is_empty() {
                        return Err(PipeError::Range("app label"));
                    }
                    let command = get_command(&mut r)?.ok_or(PipeError::Range("app command"))?;
                    apps.push(App { label, command });
                }
                ToSession::Start(Box::new(Start {
                    first_gen,
                    secure_until_ms,
                    tiles: Tiles {
                        admin_shell,
                        wsl,
                        firstmate_window,
                        firstmate,
                        apps,
                    },
                }))
            }
            ATTACHED => ToSession::Attached,
            INPUT => {
                let channel = match r.u8()? {
                    1 => Channel::Ctl,
                    2 => Channel::Ptr,
                    _ => return Err(PipeError::Range("channel")),
                };
                let message = r.rest().to_vec();
                if message.is_empty() || message.len() > CIPHERTEXT_SLOT {
                    return Err(PipeError::Range("input"));
                }
                ToSession::Input { channel, message }
            }
            SECURE_UNTIL => ToSession::SecureUntil(r.u64()?),
            PATH => {
                let p = r.u8()?;
                if p > 3 {
                    return Err(PipeError::Range("path"));
                }
                ToSession::Path(p)
            }
            LOCKED => ToSession::Locked(get_flag(&mut r, "locked")?),
            SAS => ToSession::Sas,
            DETACHED => ToSession::Detached,
            END => ToSession::End(
                EndReason::from_u8(r.u8()?).map_err(|_| PipeError::Range("end reason"))?,
            ),
            other => return Err(PipeError::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

impl FromSession {
    /// The record's frame bytes, or an error when a field is over its bound.
    pub fn encode(&self) -> Result<Vec<u8>, PipeError> {
        use from_types::*;
        let (kind, body) = match self {
            FromSession::Ready => (READY, Vec::new()),
            FromSession::Out(m) => {
                if m.is_empty() || m.len() > CIPHERTEXT_SLOT {
                    return Err(PipeError::Range("out"));
                }
                (OUT, m.clone())
            }
            FromSession::Activity => (ACTIVITY, Vec::new()),
            FromSession::Desktop { gen_, desktop } => {
                (DESKTOP, Out::new().u16(*gen_).u8(*desktop as u8).0)
            }
            FromSession::TileDone { tile, arg, result } => (TILE_DONE, vec![*tile, *arg, *result]),
            FromSession::Reject => (REJECT, Vec::new()),
            FromSession::LockDone => (LOCK_DONE, Vec::new()),
            FromSession::Fault(w) => (FAULT, vec![*w as u8]),
        };
        Ok(encode_frame(kind, &body))
    }

    /// Reads a record from the session helper (the supervisor's side): sizes and values
    /// are checked; an `OUT` message is checked by the supervisor's own decode before it
    /// is sealed.
    pub fn decode(frame: &Frame) -> Result<FromSession, PipeError> {
        use from_types::*;
        let mut r = In::new(&frame.body);
        let out = match frame.kind {
            READY => FromSession::Ready,
            OUT => {
                let m = r.rest().to_vec();
                if m.is_empty() || m.len() > CIPHERTEXT_SLOT {
                    return Err(PipeError::Range("out"));
                }
                FromSession::Out(m)
            }
            ACTIVITY => FromSession::Activity,
            DESKTOP => FromSession::Desktop {
                gen_: r.u16()?,
                desktop: desktop_from(r.u8()?)?,
            },
            TILE_DONE => {
                let tile = r.u8()?;
                let arg = r.u8()?;
                let result = r.u8()?;
                if !(1..=6).contains(&tile) || result > 5 {
                    return Err(PipeError::Range("tile"));
                }
                FromSession::TileDone { tile, arg, result }
            }
            REJECT => FromSession::Reject,
            LOCK_DONE => FromSession::LockDone,
            FAULT => FromSession::Fault(
                FaultWord::from_u8(r.u8()?).ok_or(PipeError::Range("fault word"))?,
            ),
            other => return Err(PipeError::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CONTROL_FRAME_MAX, Deframer};

    fn frame(bytes: &[u8]) -> Frame {
        let mut d = Deframer::new(CONTROL_FRAME_MAX);
        d.push(bytes);
        d.next_frame().unwrap().unwrap()
    }

    fn cmd(p: &str) -> Command {
        Command {
            program: p.into(),
            args: "-p \"Ubuntu\"".into(),
            elevate: false,
        }
    }

    #[test]
    fn records_round_trip() {
        let to = [
            ToSession::Start(Box::new(Start {
                first_gen: 7,
                secure_until_ms: 1_796_600_000_000,
                tiles: Tiles {
                    admin_shell: Some(Command {
                        elevate: true,
                        ..cmd("C:\\wt.exe")
                    }),
                    wsl: Some(cmd("C:\\wt.exe")),
                    firstmate_window: Some("firstmate".into()),
                    firstmate: None,
                    apps: vec![App {
                        label: "Notepad".into(),
                        command: cmd("C:\\Windows\\notepad.exe"),
                    }],
                },
            })),
            ToSession::Start(Box::new(Start {
                first_gen: 1,
                secure_until_ms: 0,
                tiles: Tiles::default(),
            })),
            ToSession::Attached,
            ToSession::Input {
                channel: Channel::Ptr,
                message: vec![0x40, 0, 1, 0, 2, 0, 3],
            },
            ToSession::SecureUntil(5),
            ToSession::Path(2),
            ToSession::Locked(true),
            ToSession::Sas,
            ToSession::Detached,
            ToSession::End(EndReason::Idle),
        ];
        for r in to {
            assert_eq!(ToSession::decode(&frame(&r.encode().unwrap())).unwrap(), r);
        }
        let from = [
            FromSession::Ready,
            FromSession::Out(vec![0x53, 1, 0, 0]),
            FromSession::Activity,
            FromSession::Desktop {
                gen_: 9,
                desktop: Desktop::Secure,
            },
            FromSession::TileDone {
                tile: 5,
                arg: 3,
                result: 1,
            },
            FromSession::Reject,
            FromSession::LockDone,
            FromSession::Fault(FaultWord::Screen),
        ];
        for r in from {
            assert_eq!(
                FromSession::decode(&frame(&r.encode().unwrap())).unwrap(),
                r
            );
        }
    }

    #[test]
    fn auth_never_reaches_the_session_helper() {
        assert!(
            ToSession::Input {
                channel: Channel::Auth,
                message: vec![0x10]
            }
            .encode()
            .is_err()
        );
        assert!(
            ToSession::decode(&Frame {
                kind: to_types::INPUT,
                body: vec![0, 0x10]
            })
            .is_err()
        );
    }

    #[test]
    fn bad_values_from_the_session_helper_are_refused() {
        for (kind, body) in [
            (from_types::DESKTOP, vec![0, 1, 3]),
            (from_types::TILE_DONE, vec![7, 0, 0]),
            (from_types::TILE_DONE, vec![1, 0, 6]),
            (from_types::FAULT, vec![0]),
            (from_types::READY, vec![0]),
            (from_types::OUT, vec![]),
            (0x01, vec![]),
        ] {
            assert!(
                FromSession::decode(&Frame { kind, body }).is_err(),
                "{kind}"
            );
        }
    }
}
