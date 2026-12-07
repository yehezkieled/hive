//! The agent's audit log (protocol.md section 12.1).
//!
//! `C:\ProgramData\HiveDesktop\audit.log` holds one line per event: a UTC time, an event
//! word, then `key=value` pairs from fixed sets. This crate is the only way the agent
//! writes it, and it is built so the rules of section 12 hold by construction:
//!
//! - Every event is a variant of [`Event`] with typed fields. There is no variant that
//!   takes free text, so nothing received from the network can be written as text, and no
//!   keystroke, typed or pasted text, clipboard or screen content has a field to go in
//!   (threat-model.md S17).
//! - Values are fixed words, numbers, hex, or an enrolled device's [`Label`], which is
//!   checked against the label rules of protocol.md section 6.8 when it is made.
//! - The Windows Event Log mirror ([`Event::mirror`]) carries only the coarse event words
//!   section 12.1 lists, with no keys (S16).
//!
//! The file's access list is [`acl::audit_log_sddl`] (section 10.3); the Windows service
//! puts it on the file each time it opens the log.

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::io;

pub mod acl;

/// A fixed fault word (protocol.md section 12.3), with the number the session helper's
/// `FAULT` record carries (section 10.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultWord {
    /// 1: Tailscale is not running or not connected.
    Tailscale = 1,
    /// 2: no enrolled device is known to Tailscale.
    NoDevice = 2,
    /// 3: the UDP port could not be bound.
    Port = 3,
    /// 4: a helper would not start or kept stopping.
    Helper = 4,
    /// 5: no session owns the screen, or capture failed.
    Screen = 5,
    /// 6: no encoder could be started.
    Encoder = 6,
    /// 7: the settings or the device list could not be read, the audit log, the `off`
    /// marker or the device list could not be written, or the raised console's pipe could
    /// not be made.
    Settings = 7,
}

impl FaultWord {
    /// Every fault word, in number order.
    pub const ALL: [FaultWord; 7] = [
        FaultWord::Tailscale,
        FaultWord::NoDevice,
        FaultWord::Port,
        FaultWord::Helper,
        FaultWord::Screen,
        FaultWord::Encoder,
        FaultWord::Settings,
    ];

    /// The word.
    pub const fn word(self) -> &'static str {
        match self {
            FaultWord::Tailscale => "tailscale",
            FaultWord::NoDevice => "no-device",
            FaultWord::Port => "port",
            FaultWord::Helper => "helper",
            FaultWord::Screen => "screen",
            FaultWord::Encoder => "encoder",
            FaultWord::Settings => "settings",
        }
    }

    /// The fault word for its number, if it is one.
    pub fn from_u8(value: u8) -> Option<FaultWord> {
        FaultWord::ALL.into_iter().find(|f| *f as u8 == value)
    }
}

/// An enrolled device's label: letters, digits, space, `.`, `_`, `-`, 1 to 32 bytes
/// (protocol.md section 6.8). The only value in the log that is not a fixed word, a number
/// or hex. It is written in double quotes, which it can never contain.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Label(String);

impl Label {
    /// The label, if it keeps the rules.
    pub fn new(label: &str) -> Option<Label> {
        hive_desktop_wire::msg::label_ok(label).then(|| Label(label.to_string()))
    }

    /// The label's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self.0)
    }
}

/// Which device an event is about: an enrolled device's label, or a fixed word when the
/// device is not (or not yet) known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceRef {
    /// An enrolled device, or one being enrolled, by its label.
    Label(Label),
    /// No enrolled device matched.
    Unknown,
}

impl fmt::Display for DeviceRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceRef::Label(l) => l.fmt(f),
            DeviceRef::Unknown => f.write_str("unknown"),
        }
    }
}

/// A session id, written as 32 hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionId(pub [u8; 16]);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// The result of an arm request (`arm` event).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmResult {
    /// The agent armed.
    Armed,
    /// Ignored: the agent is off.
    IgnoredOff,
    /// Ignored: more than 12 arms in 15 minutes. Written once per burst.
    IgnoredLimit,
}

impl ArmResult {
    fn word(self) -> &'static str {
        match self {
            ArmResult::Armed => "armed",
            ArmResult::IgnoredOff => "ignored-off",
            ArmResult::IgnoredLimit => "ignored-limit",
        }
    }
}

/// The device check's result: `ok`, or the step of protocol.md section 6.9 that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceCheckResult {
    /// The device passed.
    Ok,
    /// Step 6: the address hint is not on the supervisor's allowlist.
    Allowlist,
    /// Step 7: Tailscale does not know the address.
    Whois,
    /// Step 7: the owner is not an enrolled device (or, in enrolment, not eligible).
    NotEnrolled,
    /// Step 2 or 7: another user, tagged, or shared in.
    Owner,
    /// Step 8: the PC's own node.
    SelfNode,
}

impl DeviceCheckResult {
    fn word(self) -> &'static str {
        match self {
            DeviceCheckResult::Ok => "ok",
            DeviceCheckResult::Allowlist => "allowlist",
            DeviceCheckResult::Whois => "whois",
            DeviceCheckResult::NotEnrolled => "not-enrolled",
            DeviceCheckResult::Owner => "owner",
            DeviceCheckResult::SelfNode => "self",
        }
    }
}

/// A passkey check's failing step (protocol.md section 6.6), by its word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckWord {
    /// 1.
    Credential,
    /// 2.
    ClientData,
    /// 3.
    AuthenticatorData,
    /// 4.
    RpId,
    /// 5.
    NotPresent,
    /// 6.
    NotVerified,
    /// 7.
    BackupFlags,
    /// 8.
    Signature,
    /// 9.
    Counter,
}

impl CheckWord {
    /// The word of section 6.6.
    pub const fn word(self) -> &'static str {
        match self {
            CheckWord::Credential => "credential",
            CheckWord::ClientData => "client-data",
            CheckWord::AuthenticatorData => "authenticator-data",
            CheckWord::RpId => "rp-id",
            CheckWord::NotPresent => "not-present",
            CheckWord::NotVerified => "not-verified",
            CheckWord::BackupFlags => "backup-flags",
            CheckWord::Signature => "signature",
            CheckWord::Counter => "counter",
        }
    }
}

/// A sign-off's result (`sign-off` event, section 12.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignOffResult {
    /// Passed.
    Ok,
    /// A passkey check failed at this step.
    Check(CheckWord),
    /// Protocol version not supported (`REFUSE 1`).
    Version,
    /// A message that is not well formed, or a point not on the curve.
    Malformed,
    /// The agent's state does not allow the intent, or no challenge was pending.
    State,
    /// Too many `HELLO`s, or a second `HELLO` on one connection.
    Tries,
    /// The device check failed.
    Device,
}

impl SignOffResult {
    fn word(self) -> &'static str {
        match self {
            SignOffResult::Ok => "ok",
            SignOffResult::Check(w) => w.word(),
            SignOffResult::Version => "version",
            SignOffResult::Malformed => "malformed",
            SignOffResult::State => "state",
            SignOffResult::Tries => "tries",
            SignOffResult::Device => "device",
        }
    }
}

/// What the screen shows, for `desktop` and `secure-input`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The user's desktop.
    User,
    /// The lock or sign-in screen.
    Lock,
    /// An admin prompt or another secure screen.
    Secure,
}

impl Screen {
    fn word(self) -> &'static str {
        match self {
            Screen::User => "user",
            Screen::Lock => "lock",
            Screen::Secure => "secure",
        }
    }
}

/// Whether Windows confirmed the lock at a session's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockResult {
    /// Windows' own session notification confirmed it.
    Confirmed,
    /// No confirmation after the retry (`lock-unconfirmed`).
    Unconfirmed,
}

impl LockResult {
    fn word(self) -> &'static str {
        match self {
            LockResult::Confirmed => "confirmed",
            LockResult::Unconfirmed => "unconfirmed",
        }
    }
}

/// Which helper was started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The session helper.
    Session,
    /// The net helper.
    Net,
}

impl Role {
    fn word(self) -> &'static str {
        match self {
            Role::Session => "session",
            Role::Net => "net",
        }
    }
}

/// The path a connection takes, as in `READY` (0 unknown, 1 direct, 2 relay, 3 peer relay).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathWord {
    /// 0.
    Unknown,
    /// 1.
    Direct,
    /// 2.
    Relay,
    /// 3.
    PeerRelay,
}

impl PathWord {
    fn word(self) -> &'static str {
        match self {
            PathWord::Unknown => "unknown",
            PathWord::Direct => "direct",
            PathWord::Relay => "relay",
            PathWord::PeerRelay => "peer-relay",
        }
    }
}

impl From<hive_desktop_wire::msg::Path> for PathWord {
    fn from(p: hive_desktop_wire::msg::Path) -> PathWord {
        use hive_desktop_wire::msg::Path;
        match p {
            Path::Unknown => PathWord::Unknown,
            Path::Direct => PathWord::Direct,
            Path::Relay => PathWord::Relay,
            Path::PeerRelay => PathWord::PeerRelay,
        }
    }
}

/// The client's own link figures (`LINK_REPORT`): numbers only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkFigures {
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

/// One event of protocol.md section 12.1, with its fixed set of keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The service started.
    ServiceStart,
    /// The service is stopping.
    ServiceStop,
    /// An arm request (control code 200).
    Arm(ArmResult),
    /// `armed` returned to `idle` after 120 s with no session.
    Disarm,
    /// A user-defined control code other than 200.
    ControlIgnored {
        /// The code, 128 to 255.
        code: u32,
    },
    /// The device check for a connection.
    DeviceCheck {
        /// `ok`, or the failing step.
        result: DeviceCheckResult,
        /// The device, when it is known.
        device: DeviceRef,
    },
    /// A sign-off's outcome.
    SignOff {
        /// 1 open, 2 off, 3 enrol; 0 when the `HELLO` could not be read.
        intent: u8,
        /// `ok`, or why it was refused. The client only ever learns "refused".
        result: SignOffResult,
        /// The device, when it is known.
        device: DeviceRef,
    },
    /// A new session.
    SessionStart {
        /// The session.
        session: SessionId,
        /// Its device.
        device: DeviceRef,
        /// The path.
        path: PathWord,
    },
    /// A session taken over by a new sign-off (coming back, section 4.5).
    SessionResume {
        /// The session.
        session: SessionId,
        /// Its device now.
        device: DeviceRef,
        /// The path.
        path: PathWord,
    },
    /// A later passkey touch.
    Touch {
        /// The session.
        session: SessionId,
        /// 1 secure, 2 extend.
        purpose: u8,
        /// Verified or not.
        ok: bool,
    },
    /// The screen changed.
    Desktop {
        /// The session.
        session: SessionId,
        /// What it shows now.
        screen: Screen,
    },
    /// The first input accepted on a secure screen after a touch.
    SecureInput {
        /// The session.
        session: SessionId,
        /// Which secure screen.
        screen: Screen,
    },
    /// A tile's outcome.
    Tile {
        /// The session.
        session: SessionId,
        /// 1 to 6.
        tile: u8,
        /// The app's place for tile 5.
        arg: u8,
        /// The `TILE_RESULT` value.
        result: u8,
    },
    /// The client's link figures.
    LinkReport {
        /// The session.
        session: SessionId,
        /// The path.
        path: PathWord,
        /// The client's own figures.
        figures: LinkFigures,
    },
    /// A session ended.
    SessionEnd {
        /// The session.
        session: SessionId,
        /// The end reason's word (section 4.4).
        reason: hive_desktop_wire::msg::EndReason,
        /// Whether Windows confirmed the lock.
        lock: LockResult,
    },
    /// An enrolment's outcome.
    Enrol {
        /// Enrolled or not.
        ok: bool,
        /// The device's label.
        device: DeviceRef,
        /// The passkey's fingerprint (10 bytes).
        fingerprint: [u8; 10],
        /// Whether the passkey was new or already enrolled.
        new_passkey: bool,
    },
    /// A device removed with `hive-desktop.exe revoke`.
    Revoke {
        /// The device.
        device: DeviceRef,
    },
    /// The agent turned off by a passkey-checked sign-off from the desk.
    Off {
        /// The device that turned it off.
        device: DeviceRef,
    },
    /// The agent turned off from a raised console at the PC.
    ConsoleOff,
    /// The agent turned on from a raised console at the PC.
    On,
    /// A helper was started again during a session.
    HelperRestart {
        /// The session.
        session: SessionId,
        /// Which helper.
        role: Role,
        /// `started`, or `gave-up`.
        started: bool,
    },
    /// A fault.
    Fault(FaultWord),
}

/// The coarse event words the Windows Event Log mirrors (section 12.1). Nothing else, and
/// never a key, goes to the Event Log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorWord {
    /// `service-start`.
    ServiceStart,
    /// `service-stop`.
    ServiceStop,
    /// `arm`, only when the agent armed.
    Arm,
    /// `disarm`.
    Disarm,
    /// `session-start`.
    SessionStart,
    /// `session-end`.
    SessionEnd,
    /// `off`.
    Off,
    /// `console-off`.
    ConsoleOff,
}

impl MirrorWord {
    /// The word.
    pub const fn word(self) -> &'static str {
        match self {
            MirrorWord::ServiceStart => "service-start",
            MirrorWord::ServiceStop => "service-stop",
            MirrorWord::Arm => "arm",
            MirrorWord::Disarm => "disarm",
            MirrorWord::SessionStart => "session-start",
            MirrorWord::SessionEnd => "session-end",
            MirrorWord::Off => "off",
            MirrorWord::ConsoleOff => "console-off",
        }
    }

    /// A fixed event id for the Event Log, one per word.
    pub const fn event_id(self) -> u32 {
        match self {
            MirrorWord::ServiceStart => 1,
            MirrorWord::ServiceStop => 2,
            MirrorWord::Arm => 3,
            MirrorWord::Disarm => 4,
            MirrorWord::SessionStart => 5,
            MirrorWord::SessionEnd => 6,
            MirrorWord::Off => 7,
            MirrorWord::ConsoleOff => 8,
        }
    }
}

impl Event {
    /// The event word.
    pub fn word(&self) -> &'static str {
        match self {
            Event::ServiceStart => "service-start",
            Event::ServiceStop => "service-stop",
            Event::Arm(_) => "arm",
            Event::Disarm => "disarm",
            Event::ControlIgnored { .. } => "control-ignored",
            Event::DeviceCheck { .. } => "device-check",
            Event::SignOff { .. } => "sign-off",
            Event::SessionStart { .. } => "session-start",
            Event::SessionResume { .. } => "session-resume",
            Event::Touch { .. } => "touch",
            Event::Desktop { .. } => "desktop",
            Event::SecureInput { .. } => "secure-input",
            Event::Tile { .. } => "tile",
            Event::LinkReport { .. } => "link-report",
            Event::SessionEnd { .. } => "session-end",
            Event::Enrol { .. } => "enrol",
            Event::Revoke { .. } => "revoke",
            Event::Off { .. } => "off",
            Event::ConsoleOff => "console-off",
            Event::On => "on",
            Event::HelperRestart { .. } => "helper-restart",
            Event::Fault(_) => "fault",
        }
    }

    /// What the Windows Event Log gets for this event: one of the coarse words, or nothing.
    pub fn mirror(&self) -> Option<MirrorWord> {
        Some(match self {
            Event::ServiceStart => MirrorWord::ServiceStart,
            Event::ServiceStop => MirrorWord::ServiceStop,
            Event::Arm(ArmResult::Armed) => MirrorWord::Arm,
            Event::Disarm => MirrorWord::Disarm,
            Event::SessionStart { .. } => MirrorWord::SessionStart,
            Event::SessionEnd { .. } => MirrorWord::SessionEnd,
            Event::Off { .. } => MirrorWord::Off,
            Event::ConsoleOff => MirrorWord::ConsoleOff,
            _ => return None,
        })
    }

    /// The event's `key=value` pairs, each preceded by a space.
    fn keys(&self, version: &str, out: &mut String) -> fmt::Result {
        match self {
            Event::ServiceStart | Event::ServiceStop => write!(out, " version={version}"),
            Event::Arm(r) => write!(out, " result={}", r.word()),
            Event::Disarm => Ok(()),
            Event::ConsoleOff | Event::On => out.write_str(" source=raised-console"),
            Event::ControlIgnored { code } => write!(out, " code={code}"),
            Event::DeviceCheck { result, device } => {
                write!(out, " result={} device={device}", result.word())
            }
            Event::SignOff {
                intent,
                result,
                device,
            } => write!(
                out,
                " intent={intent} result={} device={device}",
                result.word()
            ),
            Event::SessionStart {
                session,
                device,
                path,
            }
            | Event::SessionResume {
                session,
                device,
                path,
            } => write!(
                out,
                " session={session} device={device} path={}",
                path.word()
            ),
            Event::Touch {
                session,
                purpose,
                ok,
            } => write!(
                out,
                " session={session} purpose={} result={}",
                match purpose {
                    1 => "secure",
                    2 => "extend",
                    _ => "unknown",
                },
                if *ok { "verified" } else { "refused" }
            ),
            Event::Desktop { session, screen } | Event::SecureInput { session, screen } => {
                write!(out, " session={session} screen={}", screen.word())
            }
            Event::Tile {
                session,
                tile,
                arg,
                result,
            } => write!(
                out,
                " session={session} tile={tile} arg={arg} result={result}"
            ),
            Event::LinkReport {
                session,
                path,
                figures: f,
            } => write!(
                out,
                " session={session} path={} seconds={} rtt-p50={} rtt-p95={} loss={} kbps={} fps={} rung={}",
                path.word(),
                f.seconds,
                f.rtt_p50_ms,
                f.rtt_p95_ms,
                f.loss_permille,
                f.kbps,
                f.fps,
                f.rung
            ),
            Event::SessionEnd {
                session,
                reason,
                lock,
            } => write!(
                out,
                " session={session} reason={} lock={}",
                reason.word(),
                lock.word()
            ),
            Event::Enrol {
                ok,
                device,
                fingerprint,
                new_passkey,
            } => {
                write!(
                    out,
                    " result={} device={device} fingerprint=",
                    if *ok { "ok" } else { "refused" }
                )?;
                for b in fingerprint {
                    write!(out, "{b:02x}")?;
                }
                write!(
                    out,
                    " passkey={}",
                    if *new_passkey { "new" } else { "existing" }
                )
            }
            Event::Revoke { device } => write!(out, " device={device}"),
            Event::Off { device } => write!(out, " source=desk device={device}"),
            Event::HelperRestart {
                session,
                role,
                started,
            } => write!(
                out,
                " session={session} role={} result={}",
                role.word(),
                if *started { "started" } else { "gave-up" }
            ),
            Event::Fault(word) => write!(out, " word={}", word.word()),
        }
    }

    /// The event's line, ending in a line feed, at `unix_ms` (written to the second).
    pub fn line(&self, unix_ms: u64, version: &str) -> String {
        let mut out = utc(unix_ms / 1000);
        out.push(' ');
        out.push_str(self.word());
        // Writing to a String cannot fail.
        let _ = self.keys(version, &mut out);
        out.push('\n');
        out
    }
}

/// A UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn utc(unix_s: u64) -> String {
    let days = unix_s / 86_400;
    let rem = unix_s % 86_400;
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Where the Event Log mirror goes. The Windows layer implements it with `ReportEventW`.
pub trait Mirror {
    /// Records one coarse word.
    fn report(&mut self, word: MirrorWord);
}

/// No Event Log: for tests and the Linux build.
#[derive(Debug, Default)]
pub struct NoMirror;

impl Mirror for NoMirror {
    fn report(&mut self, _: MirrorWord) {}
}

/// The audit writer: one line per event to the log file (opened for append; on Windows the
/// service puts [`acl::audit_log_sddl`] on it at every open), and the coarse word to the
/// Event Log.
pub struct AuditLog<W: io::Write, M: Mirror> {
    file: W,
    mirror: M,
    version: &'static str,
}

impl<W: io::Write, M: Mirror> AuditLog<W, M> {
    /// A writer for the agent of `version`.
    pub fn new(file: W, mirror: M, version: &'static str) -> AuditLog<W, M> {
        AuditLog {
            file,
            mirror,
            version,
        }
    }

    /// Writes one event at `unix_ms`. The file line is written and flushed before the
    /// Event Log is told.
    pub fn write(&mut self, unix_ms: u64, event: &Event) -> io::Result<()> {
        let line = event.line(unix_ms, self.version);
        self.file.write_all(line.as_bytes())?;
        self.file.flush()?;
        if let Some(word) = event.mirror() {
            self.mirror.report(word);
        }
        Ok(())
    }

    /// The file it writes to.
    pub fn file(&self) -> &W {
        &self.file
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hive_desktop_wire::msg::EndReason;

    const T: u64 = 1_796_600_000_000; // 2026-12-07T...

    fn label(s: &str) -> DeviceRef {
        DeviceRef::Label(Label::new(s).unwrap())
    }

    #[test]
    fn utc_is_right_for_known_times() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_796_600_000), "2026-12-06T23:33:20Z");
        assert_eq!(utc(4_102_444_799), "2099-12-31T23:59:59Z");
    }

    #[test]
    fn lines_have_the_fixed_keys() {
        let s = SessionId([0xab; 16]);
        let end = Event::SessionEnd {
            session: s,
            reason: EndReason::Closed,
            lock: LockResult::Confirmed,
        };
        assert_eq!(
            end.line(T, "0.1.0"),
            format!(
                "2026-12-06T23:33:20Z session-end session={} reason=closed lock=confirmed\n",
                "ab".repeat(16)
            )
        );
        let start = Event::SessionStart {
            session: s,
            device: label("iPad Pro"),
            path: PathWord::Direct,
        };
        assert!(
            start
                .line(T, "0.1.0")
                .ends_with(" device=\"iPad Pro\" path=direct\n")
        );
        assert_eq!(
            Event::ConsoleOff.line(T, "v"),
            "2026-12-06T23:33:20Z console-off source=raised-console\n"
        );
        assert_eq!(
            Event::On.line(T, "v"),
            "2026-12-06T23:33:20Z on source=raised-console\n"
        );
        assert_eq!(
            Event::ServiceStart.line(T, "0.1.0"),
            "2026-12-06T23:33:20Z service-start version=0.1.0\n"
        );
        assert_eq!(
            Event::SignOff {
                intent: 1,
                result: SignOffResult::Check(CheckWord::ClientData),
                device: DeviceRef::Unknown
            }
            .line(T, "v"),
            "2026-12-06T23:33:20Z sign-off intent=1 result=client-data device=unknown\n"
        );
    }

    #[test]
    fn labels_keep_the_rules() {
        assert!(Label::new("iPad Pro 11").is_some());
        assert!(Label::new("").is_none());
        assert!(Label::new("a\"b").is_none());
        assert!(Label::new("a=b").is_none());
        assert!(Label::new("line\nbreak").is_none());
        assert!(Label::new(&"x".repeat(33)).is_none());
    }

    #[test]
    fn the_mirror_carries_only_the_coarse_words() {
        let s = SessionId([1; 16]);
        let mirrored: Vec<_> = [
            Event::ServiceStart,
            Event::ServiceStop,
            Event::Arm(ArmResult::Armed),
            Event::Arm(ArmResult::IgnoredOff),
            Event::Arm(ArmResult::IgnoredLimit),
            Event::Disarm,
            Event::ControlIgnored { code: 129 },
            Event::Desktop {
                session: s,
                screen: Screen::Secure,
            },
            Event::Tile {
                session: s,
                tile: 2,
                arg: 0,
                result: 0,
            },
            Event::SessionStart {
                session: s,
                device: label("iPad"),
                path: PathWord::Relay,
            },
            Event::SessionEnd {
                session: s,
                reason: EndReason::Idle,
                lock: LockResult::Confirmed,
            },
            Event::Off {
                device: label("iPad"),
            },
            Event::ConsoleOff,
            Event::On,
            Event::Fault(FaultWord::Port),
        ]
        .iter()
        .filter_map(Event::mirror)
        .map(MirrorWord::word)
        .collect();
        assert_eq!(
            mirrored,
            [
                "service-start",
                "service-stop",
                "arm",
                "disarm",
                "session-start",
                "session-end",
                "off",
                "console-off"
            ]
        );
    }

    #[test]
    fn the_writer_writes_the_line_then_mirrors() {
        #[derive(Default)]
        struct Words(Vec<&'static str>);
        impl Mirror for &mut Words {
            fn report(&mut self, w: MirrorWord) {
                self.0.push(w.word());
            }
        }
        let mut words = Words::default();
        let mut log = AuditLog::new(Vec::new(), &mut words, "0.1.0");
        log.write(T, &Event::Disarm).unwrap();
        log.write(T, &Event::ControlIgnored { code: 201 }).unwrap();
        let text = String::from_utf8(log.file().clone()).unwrap();
        assert_eq!(
            text,
            "2026-12-06T23:33:20Z disarm\n2026-12-06T23:33:20Z control-ignored code=201\n"
        );
        drop(log);
        assert_eq!(words.0, ["disarm"]);
    }

    #[test]
    fn fault_words_round_trip() {
        for f in FaultWord::ALL {
            assert_eq!(FaultWord::from_u8(f as u8), Some(f));
        }
        assert_eq!(FaultWord::from_u8(0), None);
        assert_eq!(FaultWord::from_u8(8), None);
    }
}
