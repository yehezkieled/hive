//! The test agent's core: the supervisor's and the session helper's roles in one process,
//! without I/O (protocol.md section 13, "Test agent").
//!
//! It drives a [`hive_desktop_rtc::Agent`] and does what the real agent does at each step:
//! sign-off (section 6.4), sealing (section 7), the session's timers (sections 4.3 to
//! 4.5), the messages after sign-off (section 8) and the picture with its ladder (section
//! 9, ladder.md). What it does not have, and does instead:
//!
//! - No arming and no operating-system filters: it is armed while it runs. Its allowlist
//!   is the device addresses in its file, applied by the transport.
//! - No Tailscale: the device check is "the connection's address is a device in the file".
//! - The passkey check is the auth lane's ([`WebAuthnCheck`], `hive-desktop-auth`), behind
//!   the [`PasskeyCheck`] hook; the counters it stores live in memory only. With the
//!   `insecure-dev` feature, `DEV_ASSERT` (type `07`) skips the check at sign-off and
//!   nothing else.
//! - No lock screen, admin prompts, tiles or apps: the desktop is always the user's, and
//!   tiles answer "not available on this PC".

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hive_desktop_auth::rules::{self, HelloLimit, HelloWindow, Pending, TouchFailures};
use hive_desktop_auth::{Accepted, Answer, Site};
use hive_desktop_keys::{self as keys, Ephemeral, IdentityKey, Transcript};
use hive_desktop_ladder::{Decision, Input as LadderInput, Ladder, Rung, Tuning};
use hive_desktop_rtc::agent::{AgentEvent, ConnId, Feedback, OfferRefused};
use hive_desktop_rtc::{Agent, AgentConfig, Channel, Datagram, Endpoint};
use hive_desktop_seal::{AgentChannels, Inbound};
use hive_desktop_wire::msg::{
    AuthC2s, AuthS2c, CtlC2s, CtlS2c, CursorShape, Desktop, EndReason, Notice, Path, PtrC2s,
    Purpose, Ready, Rect, Screen, TileOutcome, TouchPhase, ViewMode, caps,
};
use hive_desktop_wire::signoff::{
    Assertion, Challenge, FromAgent, FromClient, Hello, Intent, RefuseReason,
};
use hive_desktop_wire::{Error as WireError, pos};

use crate::encode::{Encoder, Request};
use crate::pattern::Pattern;

/// The development sign-off's message type (protocol.md section 13).
pub const DEV_ASSERT: u8 = 0x07;

/// The numbers of protocol.md section 11 that the test agent keeps, besides the replay
/// and rate-limit rules, which are the auth lane's ([`hive_desktop_auth::rules`]).
pub mod limits {
    use std::time::Duration;
    /// The session's length, and an extension's.
    pub const SESSION: Duration = Duration::from_secs(60 * 60);
    /// The "ending soon" notice, before the end.
    pub const ENDS_NOTICE: Duration = Duration::from_secs(300);
    /// Idle end.
    pub const IDLE: Duration = Duration::from_secs(900);
    /// The idle notice, before the idle end.
    pub const IDLE_NOTICE: Duration = Duration::from_secs(60);
    /// Silence end.
    pub const SILENCE: Duration = Duration::from_secs(60);
    /// The secure window from a verified touch.
    pub const SECURE: Duration = Duration::from_secs(300);
    /// Frames on `ctl` or `ptr` before sign-off, then the connection is dropped.
    pub const EARLY_FRAMES: u8 = 16;
    /// Key frames asked for by the client, at most one in this long.
    pub const KEYFRAME_GAP: Duration = Duration::from_secs(1);
    /// How long a connection is kept after `REFUSE`, `END` or `OFF_DONE`, so the message
    /// goes out before the connection closes.
    pub const LINGER: Duration = Duration::from_millis(500);
}

/// The keyboard layout the test agent reports (US English).
pub const LAYOUT: u32 = 0x0409;

/// An enrolled passkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    /// Its credential id, 1 to 255 bytes.
    pub id: Vec<u8>,
    /// Its public key, an uncompressed P-256 point.
    pub public: [u8; 65],
}

/// An enrolled device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Its label, shown in `READY`; at most 32 bytes.
    pub label: String,
    /// Its tailnet address.
    pub address: IpAddr,
    /// Its passkeys, at most 8.
    pub credentials: Vec<Credential>,
}

/// The passkey check of protocol.md section 6.6. The auth lane provides the real one.
pub trait PasskeyCheck {
    /// Whether `assertion` is a valid passkey answer to `challenge` by one of `enrolled`,
    /// for the page at `origin`.
    fn check(
        &self,
        enrolled: &[Credential],
        challenge: &[u8; 32],
        assertion: &Assertion,
        origin: &str,
    ) -> bool;
}

/// The passkey check of protocol.md section 6.6, from `hive-desktop-auth`. The host name
/// (the passkey's RP ID) is the origin's. Each passkey's counter is kept in memory, so a
/// security key's replayed answer is refused until the test agent restarts.
#[derive(Debug, Default)]
pub struct WebAuthnCheck {
    counters: std::sync::Mutex<BTreeMap<Vec<u8>, u32>>,
}

impl PasskeyCheck for WebAuthnCheck {
    fn check(
        &self,
        enrolled: &[Credential],
        challenge: &[u8; 32],
        assertion: &Assertion,
        origin: &str,
    ) -> bool {
        let (Ok(site), Ok(answer)) = (Site::from_origin(origin), Answer::from_wire(assertion))
        else {
            return false;
        };
        let Ok(mut counters) = self.counters.lock() else {
            return false;
        };
        let accepted: Vec<Accepted<'_>> = enrolled
            .iter()
            .map(|c| Accepted {
                id: &c.id,
                public: &c.public,
                counter: counters.get(&c.id).copied().unwrap_or(0),
            })
            .collect();
        match hive_desktop_auth::check(&site, challenge, &accepted, &answer) {
            Ok(verified) => {
                counters.insert(enrolled[verified.index].id.clone(), verified.counter);
                true
            }
            Err(_) => false,
        }
    }
}

/// No passkey check: every passkey answer is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPasskeyCheck;

impl PasskeyCheck for NoPasskeyCheck {
    fn check(&self, _: &[Credential], _: &[u8; 32], _: &Assertion, _: &str) -> bool {
        false
    }
}

/// The test agent's settings.
pub struct Settings {
    /// The tailnet address and UDP port.
    pub local: SocketAddr,
    /// The desk page's origin, as the page's `location.origin` gives it.
    pub origin: String,
    /// The enrolled devices; their addresses are the allowlist.
    pub devices: Vec<Device>,
    /// The test picture's size.
    pub desktop: (u16, u16),
    /// The path reported in `READY`; a relay caps the ladder at rung 2.
    pub path: Path,
    /// The largest picture the client decodes, in pixels.
    pub max_decode_pixels: Option<u32>,
    /// The ladder's numbers.
    pub tuning: Tuning,
    /// The estimate a connection starts from, kbit/s.
    pub start_kbps: u32,
    /// The passkey check.
    pub passkeys: Box<dyn PasskeyCheck>,
    /// Time from capture to a frame being handed to the transport (the simulator's stand-
    /// in for capture and encode; zero for a real encoder, whose time is real).
    pub encode_delay: Duration,
    /// Whether the test picture moves on its own (its bar moves every frame). A still
    /// picture changes only on input, and then only is a frame sent (ladder.md section 5,
    /// rule 1).
    pub moving: bool,
}

impl Settings {
    /// Settings with the defaults: a 1280 × 720 picture, path unknown, ladder.md's numbers.
    pub fn new(local: SocketAddr, origin: &str, devices: Vec<Device>) -> Settings {
        Settings {
            local,
            origin: origin.to_string(),
            devices,
            desktop: (1280, 720),
            path: Path::Unknown,
            max_decode_pixels: None,
            tuning: Tuning::default(),
            start_kbps: 2_000,
            passkeys: Box::new(WebAuthnCheck::default()),
            encode_delay: Duration::ZERO,
            moving: true,
        }
    }
}

struct Challenged {
    eph: Ephemeral,
    client_eph: [u8; 65],
    intent: Intent,
    th: [u8; 32],
    expires: Instant,
}

struct Video {
    ladder: Ladder,
    decision: Option<Decision>,
    /// The link as the transport last reported it, for the ladder.
    feedback: Option<Feedback>,
    started: Instant,
    next_tick: Instant,
    next_frame: Instant,
    keyframe: bool,
    last_keyframe: Option<Instant>,
    /// Frames encoded but not yet handed over: (due, capture µs, bytes).
    pending: VecDeque<(Instant, u64, Vec<u8>)>,
    no_rung_fits: bool,
}

struct Live {
    channels: AgentChannels,
    th: [u8; 32],
    video: Video,
}

enum Phase {
    Open,
    Challenged(Box<Challenged>),
    Live(Box<Live>),
    /// Dropped at this time, once the last message has gone out.
    Closing(Instant),
}

struct Conn {
    device: Option<usize>,
    phase: Phase,
    early: u8,
    hello_seen: bool,
}

struct Session {
    id: [u8; 16],
    conn: Option<ConnId>,
    ends: Instant,
    secure_until: Instant,
    last_input: Instant,
    last_auth: Instant,
    failed_touches: TouchFailures,
    ends_noticed: bool,
    idle_noticed: bool,
    touch: Pending<(Purpose, [u8; 32])>,
    rung: Option<Rung>,
}

/// The test agent.
pub struct TestAgent {
    settings: Settings,
    rtc: Agent,
    identity: IdentityKey,
    encoder: Box<dyn Encoder>,
    pattern: Pattern,
    t0: Instant,
    unix0_ms: u64,
    conns: BTreeMap<ConnId, Conn>,
    session: Option<Session>,
    off: bool,
    hellos: HelloLimit,
    log: VecDeque<String>,
    video_bytes: u64,
}

fn ms(d: Duration) -> u64 {
    d.as_millis().min(u128::from(u64::MAX)) as u64
}

impl TestAgent {
    /// A test agent with its identity key and encoder, started at `now`.
    pub fn new(
        settings: Settings,
        identity: IdentityKey,
        encoder: Box<dyn Encoder>,
        now: Instant,
    ) -> TestAgent {
        let allowlist = settings.devices.iter().map(|d| d.address).collect();
        let mut config = AgentConfig::new(settings.local, allowlist);
        config.start_kbps = settings.start_kbps;
        let unix0_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(ms)
            .unwrap_or(0);
        TestAgent {
            pattern: Pattern::new(settings.desktop),
            settings,
            rtc: Agent::new(config),
            identity,
            encoder,
            t0: now,
            unix0_ms,
            conns: BTreeMap::new(),
            session: None,
            off: false,
            hellos: HelloLimit::new(),
            log: VecDeque::new(),
            video_bytes: 0,
        }
    }

    /// Answers an offer from the desk link.
    pub fn offer(&mut self, now: Instant, sdp: &str) -> Result<String, OfferRefused> {
        if self.off {
            return Err(OfferRefused::Off);
        }
        let (conn, answer) = self.rtc.accept_offer(now, sdp)?;
        self.conns.insert(
            conn,
            Conn {
                device: None,
                phase: Phase::Open,
                early: 0,
                hello_seen: false,
            },
        );
        self.note(format!("offer conn={conn} answered"));
        Ok(answer)
    }

    /// The test picture.
    pub fn pattern(&self) -> &Pattern {
        &self.pattern
    }

    /// The bytes of encoded picture handed to the transport so far, on every connection.
    pub fn video_bytes(&self) -> u64 {
        self.video_bytes
    }

    /// Sets the test picture moving or still, from now on.
    pub fn set_moving(&mut self, moving: bool) {
        self.settings.moving = moving;
    }

    /// The ladder's latest decision for a connection, if it has one.
    pub fn decision(&self, conn: ConnId) -> Option<Decision> {
        match self.conns.get(&conn) {
            Some(Conn {
                phase: Phase::Live(live),
                ..
            }) => live.video.decision,
            _ => None,
        }
    }

    /// The link as the transport last reported it to the ladder, for a connection.
    pub fn feedback(&self, conn: ConnId) -> Option<Feedback> {
        match self.conns.get(&conn) {
            Some(Conn {
                phase: Phase::Live(live),
                ..
            }) => live.video.feedback,
            _ => None,
        }
    }

    /// The connection the session is on now, if any.
    pub fn session_conn(&self) -> Option<ConnId> {
        self.session.as_ref().and_then(|s| s.conn)
    }

    /// The transport, for its counters.
    pub fn transport(&self) -> &Agent {
        &self.rtc
    }

    /// Whether a session is live.
    pub fn live(&self) -> bool {
        self.session.is_some()
    }

    /// Whether the agent has been turned off by a sign-off with intent `off`.
    pub fn is_off(&self) -> bool {
        self.off
    }

    /// The next audit line, if any.
    pub fn poll_log(&mut self) -> Option<String> {
        self.log.pop_front()
    }

    /// Whether the connection's device cannot decode any supported picture size.
    pub fn no_rung_fits(&self, conn: ConnId) -> bool {
        matches!(self.conns.get(&conn), Some(Conn { phase: Phase::Live(live), .. }) if live.video.no_rung_fits)
    }

    fn note(&mut self, line: String) {
        self.log.push_back(line);
    }

    fn unix_ms(&self, at: Instant) -> u64 {
        self.unix0_ms + ms(at.saturating_duration_since(self.t0))
    }

    // ---- sending ----------------------------------------------------------------------

    fn send_plain(&mut self, conn: ConnId, message: &[u8]) {
        if !self.rtc.send(conn, Channel::Auth, message) {
            self.note(format!("send-failed conn={conn} channel=auth"));
        }
    }

    fn send_sealed(&mut self, conn: ConnId, channel: Channel, message: &[u8]) {
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get_mut(&conn)
        else {
            return;
        };
        let Ok(frame) = live.channels.seal(channel, message) else {
            self.note(format!("seal-failed conn={conn}"));
            return;
        };
        if !self.rtc.send(conn, channel, &frame) {
            self.note(format!(
                "send-failed conn={conn} channel={}",
                channel.label()
            ));
        }
    }

    fn send_auth(&mut self, conn: ConnId, message: &AuthS2c) {
        if let Ok(bytes) = message.encode() {
            self.send_sealed(conn, Channel::Auth, &bytes);
        }
    }

    fn send_ctl(&mut self, conn: ConnId, message: &CtlS2c) {
        if let Ok(bytes) = message.encode() {
            self.send_sealed(conn, Channel::Ctl, &bytes);
        }
    }

    fn refuse(&mut self, now: Instant, conn: ConnId, reason: RefuseReason, word: &str) {
        if let Ok(bytes) = FromAgent::Refuse(reason).encode() {
            self.send_plain(conn, &bytes);
        }
        self.note(format!(
            "refuse conn={conn} reason={} word={word}",
            reason as u8
        ));
        self.linger(now, conn);
    }

    fn linger(&mut self, now: Instant, conn: ConnId) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.phase = Phase::Closing(now + limits::LINGER);
        }
    }

    // ---- sign-off (6.4) ---------------------------------------------------------------

    fn on_signoff_message(&mut self, now: Instant, conn: ConnId, data: &[u8]) {
        #[cfg(feature = "insecure-dev")]
        if data == [DEV_ASSERT] {
            self.on_dev_assert(now, conn);
            return;
        }
        match FromClient::decode(data) {
            Ok(FromClient::Hello(hello)) => self.on_hello(now, conn, hello),
            Ok(FromClient::Assert(assertion)) => self.on_assert(now, conn, assertion),
            Ok(FromClient::EnrolKey(_)) => {
                self.refuse(now, conn, RefuseReason::EnrolClosed, "enrol-closed")
            }
            Err(WireError::Version) => self.refuse(now, conn, RefuseReason::Version, "version"),
            Err(_) => self.refuse(now, conn, RefuseReason::Refused, "malformed"),
        }
    }

    fn on_hello(&mut self, now: Instant, conn: ConnId, hello: Hello) {
        let Some(c) = self.conns.get_mut(&conn) else {
            return;
        };
        if std::mem::replace(&mut c.hello_seen, true) {
            return self.refuse(now, conn, RefuseReason::NotNow, "second-hello");
        }
        let device = c.device;
        if self.off {
            return self.refuse(now, conn, RefuseReason::Off, "off");
        }
        if hello.intent == Intent::Enrol {
            return self.refuse(now, conn, RefuseReason::EnrolClosed, "enrol-closed");
        }
        if !self.hellos.allows(now, HelloWindow::Live) {
            return self.refuse(now, conn, RefuseReason::NotNow, "hello-rate");
        }
        let busy = self
            .conns
            .values()
            .any(|c| matches!(c.phase, Phase::Challenged(_)));
        if busy {
            return self.refuse(now, conn, RefuseReason::NotNow, "signoff-in-progress");
        }
        if keys::public_key(&hello.client_eph).is_err() {
            return self.refuse(now, conn, RefuseReason::Refused, "bad-point");
        }
        let Some(device) = device else {
            return self.refuse(now, conn, RefuseReason::Refused, "device");
        };
        let (Ok(eph), Ok(server_nonce)) = (Ephemeral::generate(), keys::random::<32>()) else {
            return self.refuse(now, conn, RefuseReason::Refused, "random");
        };
        let server_eph = eph.public();
        let transcript = Transcript::new(
            hello.intent,
            &hello.client_nonce,
            &hello.client_eph,
            &server_nonce,
            &server_eph,
            &self.identity.public(),
            &self.settings.origin,
        );
        let challenge = Challenge {
            server_nonce,
            server_eph,
            identity_sig: self.identity.sign(&transcript),
            credentials: self.settings.devices[device]
                .credentials
                .iter()
                .map(|c| c.id.clone())
                .collect(),
        };
        let Ok(bytes) = FromAgent::Challenge(challenge).encode() else {
            return self.refuse(now, conn, RefuseReason::Refused, "challenge");
        };
        self.hellos.count(now);
        self.send_plain(conn, &bytes);
        if let Some(c) = self.conns.get_mut(&conn) {
            c.phase = Phase::Challenged(Box::new(Challenged {
                eph,
                client_eph: hello.client_eph,
                intent: hello.intent,
                th: transcript.hash(),
                expires: now + rules::limits::CHALLENGE,
            }));
        }
        self.note(format!(
            "challenge conn={conn} intent={}",
            hello.intent as u8
        ));
    }

    fn take_challenge(&mut self, conn: ConnId) -> Option<Box<Challenged>> {
        let c = self.conns.get_mut(&conn)?;
        match std::mem::replace(&mut c.phase, Phase::Open) {
            Phase::Challenged(ch) => Some(ch),
            other => {
                c.phase = other;
                None
            }
        }
    }

    fn on_assert(&mut self, now: Instant, conn: ConnId, assertion: Assertion) {
        // The challenge is used up whatever the outcome.
        let Some(ch) = self.take_challenge(conn) else {
            return self.refuse(now, conn, RefuseReason::Refused, "no-challenge");
        };
        let device = self.conns.get(&conn).and_then(|c| c.device);
        let enrolled = device
            .map(|d| self.settings.devices[d].credentials.as_slice())
            .unwrap_or(&[]);
        if !self
            .settings
            .passkeys
            .check(enrolled, &ch.th, &assertion, &self.settings.origin)
        {
            return self.refuse(now, conn, RefuseReason::Refused, "passkey");
        }
        self.signed_off(now, conn, *ch);
    }

    #[cfg(feature = "insecure-dev")]
    fn on_dev_assert(&mut self, now: Instant, conn: ConnId) {
        let Some(ch) = self.take_challenge(conn) else {
            return self.refuse(now, conn, RefuseReason::Refused, "no-challenge");
        };
        self.note(format!("dev-assert conn={conn}: passkey check skipped"));
        self.signed_off(now, conn, *ch);
    }

    fn signed_off(&mut self, now: Instant, conn: ConnId, ch: Challenged) {
        let Ok(session_keys) = ch.eph.agree(&ch.client_eph, &ch.th) else {
            return self.refuse(now, conn, RefuseReason::Refused, "keys");
        };
        let device = self.conns.get(&conn).and_then(|c| c.device).unwrap_or(0);
        let ladder_start = self.session.as_ref().and_then(|s| s.rung);
        let ladder = match ladder_start {
            Some(had) => Ladder::resume(self.settings.tuning.clone(), had),
            None => Ladder::new(self.settings.tuning.clone()),
        };
        if let Some(c) = self.conns.get_mut(&conn) {
            c.phase = Phase::Live(Box::new(Live {
                channels: AgentChannels::new(session_keys),
                th: ch.th,
                video: Video {
                    ladder,
                    decision: None,
                    feedback: None,
                    started: now,
                    next_tick: now,
                    next_frame: now,
                    keyframe: true,
                    last_keyframe: None,
                    pending: VecDeque::new(),
                    no_rung_fits: false,
                },
            }));
        }

        if ch.intent == Intent::Off {
            self.send_auth(conn, &AuthS2c::OffDone);
            self.note(format!("off conn={conn}"));
            self.end_session(now, EndReason::Off);
            self.off = true;
            self.linger(now, conn);
            return;
        }

        let came_back = self.session.is_some();
        let session = self.session.get_or_insert_with(|| Session {
            id: keys::random::<16>().unwrap_or_default(),
            conn: None,
            ends: now + limits::SESSION,
            secure_until: now,
            last_input: now,
            last_auth: now,
            failed_touches: TouchFailures::new(),
            ends_noticed: false,
            idle_noticed: false,
            touch: Pending::new(),
            rung: None,
        });
        let old = session.conn.replace(conn);
        session.secure_until = now + limits::SECURE;
        session.last_auth = now;
        session.touch = Pending::new();
        let (id, ends, secure_until) = (session.id, session.ends, session.secure_until);
        if let Some(old) = old.filter(|o| *o != conn) {
            self.send_auth(old, &AuthS2c::End(EndReason::Replaced));
            self.note(format!("replaced conn={old} by conn={conn}"));
            self.linger(now, old);
        }
        let ready = Ready {
            session_id: id,
            came_back,
            now_ms: self.unix_ms(now),
            ends_ms: self.unix_ms(ends),
            secure_until_ms: self.unix_ms(secure_until),
            idle_s: limits::IDLE.as_secs() as u16,
            silence_s: limits::SILENCE.as_secs() as u16,
            path: self.settings.path,
            label: self
                .settings
                .devices
                .get(device)
                .map(|d| d.label.clone())
                .unwrap_or_default(),
        };
        self.send_auth(conn, &AuthS2c::Ready(ready));
        self.note(format!("ready conn={conn} came_back={came_back}"));
        self.attached(now, conn);
    }

    /// The session helper's `ATTACHED`: `SCREEN`, the pointer and `APPS`, then the
    /// picture with a key frame.
    fn attached(&mut self, now: Instant, conn: ConnId) {
        self.tick_ladder(now, conn);
        self.send_screen(conn);
        let shape = cursor_shape();
        self.send_ctl(conn, &CtlS2c::CursorShape(shape));
        self.send_ctl(
            conn,
            &CtlS2c::CursorUse {
                shape: 1,
                visible: true,
            },
        );
        self.send_ctl(conn, &CtlS2c::Apps(Vec::new()));
    }

    fn screen(&self, decision: &Decision) -> Screen {
        let (w, h) = self.settings.desktop;
        Screen {
            gen_: 1,
            desktop: Desktop::User,
            input_open: true,
            view_mode: ViewMode::Whole,
            desktop_size: (w, h),
            view: Rect {
                left: 0,
                top: 0,
                width: w,
                height: h,
            },
            encoded: decision.encoded,
            rung: decision.rung.number(),
            fps: decision.fps,
            caps: caps::TOUCH | caps::TEXT,
            layout: LAYOUT,
        }
    }

    fn send_screen(&mut self, conn: ConnId) {
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get(&conn)
        else {
            return;
        };
        let Some(decision) = live.video.decision else {
            return;
        };
        let screen = self.screen(&decision);
        self.send_ctl(conn, &CtlS2c::Screen(screen));
    }

    // ---- after sign-off (8) -----------------------------------------------------------

    fn on_sealed(&mut self, now: Instant, conn: ConnId, channel: Channel, frame: &[u8]) {
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get_mut(&conn)
        else {
            return;
        };
        let message = match live.channels.open(channel, frame) {
            Ok(Inbound::Message(m)) => m,
            Ok(Inbound::Dropped) => return,
            Err(_) => return self.protocol_error(now, conn, "seal"),
        };
        match channel {
            Channel::Auth => match AuthC2s::decode(&message) {
                Ok(m) => self.on_auth(now, conn, m),
                Err(_) => self.protocol_error(now, conn, "auth-message"),
            },
            Channel::Ctl => match CtlC2s::decode(&message) {
                Ok(m) => self.on_ctl(now, conn, m),
                Err(_) => self.protocol_error(now, conn, "ctl-message"),
            },
            Channel::Ptr => match PtrC2s::decode(&message) {
                Ok(m) => self.on_ptr(now, m),
                Err(_) => self.protocol_error(now, conn, "ptr-message"),
            },
        }
    }

    fn protocol_error(&mut self, now: Instant, conn: ConnId, word: &str) {
        self.note(format!("protocol conn={conn} word={word}"));
        if self.session.as_ref().is_some_and(|s| s.conn == Some(conn)) {
            self.end_session(now, EndReason::Protocol);
        } else {
            self.linger(now, conn);
        }
    }

    fn th(&self, conn: ConnId) -> Option<[u8; 32]> {
        match self.conns.get(&conn) {
            Some(Conn {
                phase: Phase::Live(live),
                ..
            }) => Some(live.th),
            _ => None,
        }
    }

    fn on_auth(&mut self, now: Instant, conn: ConnId, message: AuthC2s) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        session.last_auth = now;
        match message {
            AuthC2s::Keepalive => {}
            AuthC2s::TouchReq(purpose) => {
                let Ok(nonce) = keys::random::<32>() else {
                    return;
                };
                session.touch.set(now, (purpose, nonce));
                self.send_auth(conn, &AuthS2c::TouchChallenge { purpose, nonce });
            }
            AuthC2s::TouchAssert(assertion) => self.on_touch(now, conn, assertion),
            AuthC2s::Close => self.end_session(now, EndReason::Closed),
            AuthC2s::LinkReport(r) => self.note(format!(
                "link-report conn={conn} s={} rtt={}/{} loss={} kbps={} fps={} rung={}",
                r.seconds, r.rtt_p50_ms, r.rtt_p95_ms, r.loss_permille, r.kbps, r.fps, r.rung
            )),
            // The test agent offers no Ctrl+Alt+Del (capability bit 1 is not set).
            AuthC2s::Sas => self.note(format!("sas conn={conn} not-available")),
        }
    }

    fn on_touch(&mut self, now: Instant, conn: ConnId, assertion: Assertion) {
        let Some(th) = self.th(conn) else { return };
        let device = self.conns.get(&conn).and_then(|c| c.device);
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let pending = session.touch.take(now);
        let enrolled = device
            .map(|d| self.settings.devices[d].credentials.as_slice())
            .unwrap_or(&[]);
        let verified = pending.is_some_and(|(purpose, nonce)| {
            let challenge = keys::touch_challenge(&th, purpose as u8, &nonce);
            self.settings
                .passkeys
                .check(enrolled, &challenge, &assertion, &self.settings.origin)
        });
        let purpose = pending.map(|p| p.0).unwrap_or(Purpose::Secure);
        if verified {
            session.secure_until = now + limits::SECURE;
            if purpose == Purpose::Extend {
                session.ends = now + limits::SESSION;
                session.ends_noticed = false;
            }
        }
        let last_failure = !verified && session.failed_touches.fail();
        let (ends, secure_until) = (session.ends, session.secure_until);
        let result = AuthS2c::TouchResult {
            purpose,
            ok: verified,
            ends_ms: self.unix_ms(ends),
            secure_until_ms: self.unix_ms(secure_until),
        };
        self.send_auth(conn, &result);
        self.note(format!("touch conn={conn} verified={verified}"));
        if last_failure {
            self.end_session(now, EndReason::Protocol);
        }
    }

    fn on_ctl(&mut self, now: Instant, conn: ConnId, message: CtlC2s) {
        // `gen` is always 1 here: the test desktop, view and size never change. A message
        // for another `gen` is dropped unless it lets go (section 8.6).
        if message.gen_().is_some_and(|g| g != 1) && !message.lets_go() {
            return;
        }
        if let Some(s) = self.session.as_mut() {
            s.last_input = now;
            s.idle_noticed = false;
        }
        let (w, h) = self.settings.desktop;
        let view = Rect {
            left: 0,
            top: 0,
            width: w,
            height: h,
        };
        match message {
            CtlC2s::Key {
                down: true,
                scancode,
                ..
            } => self.pattern.key(scancode),
            CtlC2s::Button {
                down: true, x, y, ..
            }
            | CtlC2s::Touch {
                phase: TouchPhase::Down,
                x,
                y,
                ..
            } => {
                let (px, py) = pos::to_pixel(x, y, view);
                self.pattern.click(px, py);
            }
            CtlC2s::Text { text, .. } => self.pattern.text(&text),
            CtlC2s::Tile { tile, arg } => {
                let result = match tile {
                    6 => TileOutcome::Started,
                    5 => TileOutcome::NoSuch,
                    _ => TileOutcome::Unavailable,
                };
                self.send_ctl(conn, &CtlS2c::TileResult { tile, arg, result });
            }
            // The test agent has no focus region (capability bit 2 is not set) and holds
            // nothing down, so these change nothing.
            CtlC2s::View(_)
            | CtlC2s::Release
            | CtlC2s::Key { .. }
            | CtlC2s::Button { .. }
            | CtlC2s::Touch { .. }
            | CtlC2s::Wheel { .. } => {}
        }
    }

    fn on_ptr(&mut self, now: Instant, message: PtrC2s) {
        if message.gen_() != 1 {
            return;
        }
        if let Some(s) = self.session.as_mut() {
            s.last_input = now;
            s.idle_noticed = false;
        }
    }

    // ---- the session's end (4.4) ------------------------------------------------------

    fn end_session(&mut self, now: Instant, reason: EndReason) {
        let Some(session) = self.session.take() else {
            return;
        };
        if let Some(conn) = session.conn {
            self.send_auth(conn, &AuthS2c::End(reason));
            self.linger(now, conn);
        }
        // The real agent now releases everything and locks the PC.
        self.note(format!(
            "end reason={} word={}",
            reason as u8,
            reason.word()
        ));
    }

    // ---- time -------------------------------------------------------------------------

    fn timers(&mut self, now: Instant) {
        let closing: Vec<ConnId> = self
            .conns
            .iter()
            .filter(|(_, c)| match &c.phase {
                Phase::Closing(at) => now >= *at,
                Phase::Challenged(ch) => now >= ch.expires,
                _ => false,
            })
            .map(|(id, _)| *id)
            .collect();
        for conn in closing {
            self.rtc.drop_peer(conn);
        }

        let Some(s) = self.session.as_mut() else {
            return;
        };
        s.touch.expire(now);
        let reason = if now >= s.ends {
            Some(EndReason::Time)
        } else if now.saturating_duration_since(s.last_input) >= limits::IDLE {
            Some(EndReason::Idle)
        } else if now.saturating_duration_since(s.last_auth) >= limits::SILENCE {
            Some(EndReason::Silence)
        } else {
            None
        };
        if let Some(reason) = reason {
            return self.end_session(now, reason);
        }
        let mut notices = Vec::new();
        let left = s.ends.saturating_duration_since(now);
        if !s.ends_noticed && left <= limits::ENDS_NOTICE {
            s.ends_noticed = true;
            notices.push(Notice::EndsIn(left.as_secs()));
        }
        let idle_left = (s.last_input + limits::IDLE).saturating_duration_since(now);
        if !s.idle_noticed && idle_left <= limits::IDLE_NOTICE {
            s.idle_noticed = true;
            notices.push(Notice::IdleIn(idle_left.as_secs()));
        }
        if let Some(conn) = s.conn {
            for n in notices {
                self.send_auth(conn, &AuthS2c::Notice(n));
            }
            self.picture(now, conn);
        }
    }

    fn tick_ladder(&mut self, now: Instant, conn: ConnId) {
        let Some(feedback) = self.rtc.feedback(now, conn) else {
            return;
        };
        let input_base = LadderInput {
            now_ms: 0,
            estimate_kbps: feedback.kbps,
            queue_ms: u32::from(feedback.queue_ms),
            loss_permille: feedback.loss_permille,
            view: self.settings.desktop,
            path: self.settings.path,
            max_decode_pixels: self.settings.max_decode_pixels,
            padded: feedback.padding,
        };
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get_mut(&conn)
        else {
            return;
        };
        let v = &mut live.video;
        v.feedback = Some(feedback);
        if feedback.keyframe {
            v.keyframe = true;
        }
        let input = LadderInput {
            now_ms: ms(now.saturating_duration_since(v.started)),
            ..input_base
        };
        v.next_tick = now + Duration::from_millis(self.settings.tuning.tick_ms);
        let Some(decision) = v.ladder.tick(&input) else {
            let first = !v.no_rung_fits;
            v.no_rung_fits = true;
            v.decision = None;
            v.pending.clear();
            if first {
                self.note(format!(
                    "no-rung-fits conn={conn}: this device cannot decode the smallest picture"
                ));
            }
            return;
        };
        v.no_rung_fits = false;
        let first = v.decision.is_none();
        v.decision = Some(decision);
        if decision.size_changed {
            v.keyframe = true;
        }
        if let Some(s) = self.session.as_mut() {
            s.rung = Some(decision.rung);
        }
        self.rtc
            .set_bitrate(conn, decision.padding_kbps, decision.desired_kbps);
        if decision.changed && !first {
            self.send_screen(conn);
        }
    }

    fn picture(&mut self, now: Instant, conn: ConnId) {
        let tick_due = match self.conns.get(&conn) {
            Some(Conn {
                phase: Phase::Live(live),
                ..
            }) => now >= live.video.next_tick,
            _ => return,
        };
        if tick_due {
            self.tick_ladder(now, conn);
        }
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get_mut(&conn)
        else {
            return;
        };
        let v = &mut live.video;
        if v.no_rung_fits {
            return;
        }
        // Hand over frames whose encode time has passed.
        while v.pending.front().is_some_and(|(due, _, _)| *due <= now) {
            let Some((_, capture_us, frame)) = v.pending.pop_front() else {
                break;
            };
            match self.rtc.write_video(now, conn, capture_us, &frame) {
                Ok(()) => self.video_bytes += frame.len() as u64,
                Err(e) => self.log.push_back(format!("video conn={conn} {e}")),
            }
        }
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get_mut(&conn)
        else {
            return;
        };
        let v = &mut live.video;
        let Some(decision) = v.decision else { return };
        if now < v.next_frame {
            return;
        }
        let keyframe = v.keyframe
            && v.last_keyframe
                .is_none_or(|t| now.saturating_duration_since(t) >= limits::KEYFRAME_GAP);
        // Nothing changes, nothing is sent: a still picture is encoded only when input
        // changed it or a key frame is due.
        if !self.settings.moving && !self.pattern.changed() && !keyframe {
            return;
        }
        let interval = Duration::from_micros(1_000_000 / u64::from(decision.fps.max(1)));
        // A late frame is not caught up: the encoder holds at most one waiting frame.
        let next = v.next_frame + interval;
        v.next_frame = if next <= now { now + interval } else { next };
        if keyframe {
            v.keyframe = false;
            v.last_keyframe = Some(now);
        }
        let small = !self.settings.moving && !keyframe;
        if self.settings.moving {
            self.pattern.advance();
        }
        self.pattern.take_changed();
        let request = Request {
            size: decision.encoded,
            keyframe,
            kbps: decision.encoder_kbps.max(1),
            fps: decision.fps,
            small,
        };
        let capture_us = now.saturating_duration_since(self.t0).as_micros() as u64;
        match self.encoder.encode(&self.pattern, request) {
            Ok(frame) => v
                .pending
                .push_back((now + self.settings.encode_delay, capture_us, frame)),
            Err(e) => self.log.push_back(format!("encode conn={conn} {e}")),
        }
        if self.settings.encode_delay.is_zero() {
            self.picture(now, conn);
        }
    }

    fn handle_events(&mut self, now: Instant) {
        while let Some(event) = self.rtc.poll_event() {
            match event {
                AgentEvent::PeerUp { conn, remote } => {
                    let device = self
                        .settings
                        .devices
                        .iter()
                        .position(|d| d.address == remote.ip());
                    if let Some(c) = self.conns.get_mut(&conn) {
                        c.device = device;
                    }
                    self.note(format!("peer-up conn={conn}"));
                }
                AgentEvent::Data {
                    conn,
                    channel,
                    data,
                } => {
                    let Some(c) = self.conns.get_mut(&conn) else {
                        continue;
                    };
                    match (&c.phase, channel) {
                        (Phase::Closing(_), _) => {}
                        (Phase::Live(_), _) => self.on_sealed(now, conn, channel, &data),
                        (_, Channel::Auth) => self.on_signoff_message(now, conn, &data),
                        (_, _) => {
                            c.early += 1;
                            if c.early >= limits::EARLY_FRAMES {
                                self.note(format!("early-frames conn={conn}"));
                                self.rtc.drop_peer(conn);
                            }
                        }
                    }
                }
                AgentEvent::KeyframeRequest { conn } => {
                    if let Some(Conn {
                        phase: Phase::Live(live),
                        ..
                    }) = self.conns.get_mut(&conn)
                    {
                        live.video.keyframe = true;
                    }
                }
                AgentEvent::PeerDown { conn } => {
                    self.conns.remove(&conn);
                    if let Some(s) = self.session.as_mut().filter(|s| s.conn == Some(conn)) {
                        // The session goes on while the silence timer runs (4.5).
                        s.conn = None;
                    }
                    self.note(format!("peer-down conn={conn}"));
                }
                AgentEvent::ChannelOpen { .. } => {}
            }
        }
    }

    fn next_wake(&self) -> Option<Instant> {
        let mut wake: Vec<Instant> = Vec::new();
        for c in self.conns.values() {
            match &c.phase {
                Phase::Closing(at) => wake.push(*at),
                Phase::Challenged(ch) => wake.push(ch.expires),
                Phase::Live(live) => {
                    wake.push(live.video.next_tick);
                    let v = &live.video;
                    if v.no_rung_fits {
                        // No picture is sent, so only the ladder's tick is due.
                    } else if self.settings.moving || self.pattern.changed() {
                        wake.push(v.next_frame);
                    } else if v.keyframe {
                        // A still picture waits for the key frame's turn, not in a loop.
                        let turn = v.last_keyframe.map(|t| t + limits::KEYFRAME_GAP);
                        wake.push(turn.map_or(v.next_frame, |t| t.max(v.next_frame)));
                    }
                    if let Some((due, _, _)) = live.video.pending.front() {
                        wake.push(*due);
                    }
                }
                Phase::Open => {}
            }
        }
        if let Some(s) = &self.session {
            wake.push(
                s.ends
                    .min(s.last_auth + limits::SILENCE)
                    .min(s.last_input + limits::IDLE),
            );
        }
        wake.into_iter().min()
    }
}

/// The pointer the test agent shows: a 12 × 12 white square with a dark edge.
fn cursor_shape() -> CursorShape {
    let side = 12usize;
    let mut rgba = Vec::with_capacity(side * side * 4);
    for y in 0..side {
        for x in 0..side {
            let edge = x == 0 || y == 0 || x == side - 1 || y == side - 1;
            rgba.extend_from_slice(if edge {
                &[0x10, 0x10, 0x10, 0xff]
            } else {
                &[0xff, 0xff, 0xff, 0xff]
            });
        }
    }
    CursorShape {
        shape: 1,
        hot_x: 0,
        hot_y: 0,
        width: side as u8,
        height: side as u8,
        rgba,
    }
}

impl Endpoint for TestAgent {
    fn receive(&mut self, now: Instant, source: SocketAddr, destination: SocketAddr, data: &[u8]) {
        self.rtc.receive(now, source, destination, data);
        self.handle_events(now);
    }

    fn handle_timeout(&mut self, now: Instant) {
        self.rtc.handle_timeout(now);
        self.handle_events(now);
        self.timers(now);
        self.handle_events(now);
    }

    fn poll_transmit(&mut self) -> Option<Datagram> {
        self.rtc.poll_transmit()
    }

    fn poll_timeout(&self) -> Option<Instant> {
        [self.rtc.poll_timeout(), self.next_wake()]
            .into_iter()
            .flatten()
            .min()
    }
}
