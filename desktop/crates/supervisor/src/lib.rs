//! The supervisor's rules, without I/O (protocol.md sections 4, 6, 7, 10 and 12).
//!
//! The supervisor is the Windows service: LocalSystem, session 0. It holds the rules, the
//! enrolled devices, the session's keys and every timer; it checks the device and the
//! passkey; it writes the audit log. It opens no network port and touches no screen. This
//! crate is all of that as a state machine: the Windows layer feeds it what happens
//! (service control codes, pipe records, helper exits, Windows' session notifications,
//! the raised console's requests, the clock) and carries out what it asks through
//! [`Host`].
//!
//! What it keeps, by section:
//!
//! - **4.1, 4.2** The states, and arming by control code 200 only, at most 12 times in 15
//!   minutes. Every other user-defined code is ignored and logged. `off` is kept in a file
//!   and only the raised console's `on` leaves it.
//! - **4.3** Every timer: the arm window, the session's length and its extension, idle,
//!   silence, the secure window.
//! - **4.4** Every end, in order: tell the client, have the session helper let go and lock,
//!   stop the helpers, remove the filters, write the audit line, update the status file.
//!   The lock is confirmed by Windows' own notification, with one retry after 5 s.
//! - **4.5, 4.6** Coming back within the silence window, and starting a helper again at
//!   most 3 times in 60 s.
//! - **6** Sign-off: the device check, the identity signature over the transcript, the
//!   passkey check (through [`PasskeyCheck`], the auth lane's part), the keys. Enrolment
//!   ends with the captain typing, at the raised console, the code drawn fresh for the
//!   question; only that code, in time, enrols.
//! - **7** Every sealed frame is authenticated here before its contents are read; the
//!   session helper gets `ctl` and `ptr` messages only after that.
//! - **10.1** It decodes no network format: the net helper's records are fixed-layout and
//!   are checked again by [`hive_desktop_pipe::net::FromNet::decode`].
//! - **12** Every event goes to the audit log as a typed [`Event`]. A line that cannot be
//!   written, or a store of the `off` marker or a passkey counter that fails, is the fault
//!   `settings`: nothing arms or signs off, and a live session ends (12.4).

#![forbid(unsafe_code)]

pub mod files;
pub mod filters;
pub mod localapi;
pub mod tailnet;

use std::collections::{BTreeMap, VecDeque};
use std::net::Ipv4Addr;

use hive_desktop_audit::{
    ArmResult, CheckWord, DeviceCheckResult, DeviceRef, Event, FaultWord, Label, LinkFigures,
    LockResult, Role, Screen as AuditScreen, SessionId, SignOffResult,
};
use hive_desktop_auth::enrol::ConfirmCode;
use hive_desktop_keys::{self as keys, Ephemeral, IdentityKey, Transcript};
use hive_desktop_pipe::console::{self, DeviceRow, EnrolState, Outcome, Pending, Reply, Request};
use hive_desktop_pipe::net::{Bad, FromNet, RawAssertion, SealedFrame, ToNet};
use hive_desktop_pipe::session::{FromSession, Start, ToSession};
use hive_desktop_seal::{AgentChannels, Inbound};
use hive_desktop_wire::Channel;
use hive_desktop_wire::limits::{MAX_CREDENTIALS, NONCE_LEN, POINT_LEN};
use hive_desktop_wire::msg::{
    AuthC2s, AuthS2c, CtlS2c, Desktop, EndReason, Notice, Path, Purpose, Ready,
};
use hive_desktop_wire::signoff::{Challenge, FromAgent, Hello, Intent, RefuseReason};
use subtle::ConstantTimeEq;

use crate::files::{DeviceRecord, Settings, status_json};
use crate::tailnet::{Peer, SelfNode};

/// The numbers of protocol.md section 11 the supervisor keeps. Compiled in; nothing from
/// the desk or the client can change them (S20).
pub mod limits {
    /// The arm window.
    pub const ARM_WINDOW_MS: u64 = 120_000;
    /// Arms accepted in any [`ARM_PERIOD_MS`].
    pub const ARMS: usize = 12;
    /// The period arms are counted over.
    pub const ARM_PERIOD_MS: u64 = 15 * 60_000;
    /// `HELLO`s answered per arm window, and per [`HELLO_PERIOD_MS`] while live.
    pub const HELLOS: usize = 3;
    /// The period `HELLO`s are counted over while live.
    pub const HELLO_PERIOD_MS: u64 = 60_000;
    /// A pending challenge, and a touch nonce.
    pub const CHALLENGE_MS: u64 = 60_000;
    /// The session's length, and an extension's.
    pub const SESSION_MS: u64 = 60 * 60_000;
    /// The "ending soon" notice, before the end.
    pub const ENDS_NOTICE_MS: u64 = 300_000;
    /// Idle end.
    pub const IDLE_MS: u64 = 900_000;
    /// The idle notice, before the idle end.
    pub const IDLE_NOTICE_MS: u64 = 60_000;
    /// Silence end.
    pub const SILENCE_MS: u64 = 60_000;
    /// The secure window from a verified touch.
    pub const SECURE_MS: u64 = 300_000;
    /// Failed touches in a session.
    pub const FAILED_TOUCHES: u8 = 3;
    /// The enrolment window.
    pub const ENROL_WINDOW_MS: u64 = 10 * 60_000;
    /// The console's answer.
    pub const ENROL_ANSWER_MS: u64 = 2 * 60_000;
    /// Waiting for Windows to confirm the lock, each try.
    pub const LOCK_CONFIRM_MS: u64 = 5_000;
    /// Helper starts again in any [`RESTART_PERIOD_MS`].
    pub const RESTARTS: usize = 3;
    /// The period helper restarts are counted over.
    pub const RESTART_PERIOD_MS: u64 = 60_000;
    /// No session owns the screen for this long: the session ends.
    pub const NO_OWNER_MS: u64 = 30_000;
    /// The device re-check during a session.
    pub const RECHECK_MS: u64 = 60_000;
    /// Frames on `ctl` or `ptr` before sign-off, then the connection is dropped.
    pub const EARLY_FRAMES: u8 = 16;
    /// `ptr` frames that do not open in a session before it ends with reason 9.
    pub const PTR_FAILURES: u32 = 100;
    /// Connections the net helper may keep: one signed off, one signing off.
    pub const CONNECTIONS: usize = 2;
    /// Refused sign-offs logged in any [`REFUSAL_PERIOD_MS`]; further ones are refused
    /// the same way but not logged.
    pub const REFUSALS_LOGGED: usize = 20;
    /// The period logged refusals are counted over.
    pub const REFUSAL_PERIOD_MS: u64 = 60_000;
}

use limits::*;

/// The supervisor's state (section 4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Turned off; only the raised console's `on` leaves it.
    Off,
    /// Nothing runs but the supervisor.
    Idle,
    /// The net helper runs for one sign-off.
    Armed,
    /// Enrolment is open at the PC.
    Enrol,
    /// A session.
    Live,
    /// A session is ending: the lock is being confirmed.
    Ending,
    /// Arming failed; the next arm tries again.
    Fault,
}

impl State {
    /// The word in the status file.
    pub fn word(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Idle => "idle",
            State::Armed => "armed",
            State::Enrol => "enrol",
            State::Live => "live",
            State::Ending => "ending",
            State::Fault => "fault",
        }
    }
}

/// The time now: a monotonic clock for every timer, and the wall clock for what is told
/// to the client and written to the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    /// Milliseconds on a clock that never goes back.
    pub mono_ms: u64,
    /// Unix milliseconds.
    pub unix_ms: u64,
}

impl Now {
    fn unix_at(self, mono_ms: u64) -> u64 {
        (self.unix_ms + mono_ms).saturating_sub(self.mono_ms)
    }
}

/// One enrolled passkey, as the passkey check needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    /// Its credential id.
    pub id: Vec<u8>,
    /// Its public key.
    pub public: [u8; POINT_LEN],
    /// The counter stored for it.
    pub counter: u32,
}

/// The passkey check of section 6.6, checks 2 to 9 (check 1, that the credential is the
/// enrolled one, is the supervisor's). The auth lane provides it.
pub trait PasskeyCheck {
    /// Checks `assertion` against `challenge`, the origin and the RP ID, and the enrolled
    /// `credential`. On success, the counter to store.
    fn check(
        &self,
        credential: &Credential,
        challenge: &[u8; 32],
        assertion: &RawAssertion,
        origin: &str,
        rp_id: &str,
    ) -> Result<u32, CheckWord>;
}

/// No passkey check yet: every passkey answer is refused, with the word `signature`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPasskeyCheck;

impl PasskeyCheck for NoPasskeyCheck {
    fn check(
        &self,
        _: &Credential,
        _: &[u8; 32],
        _: &RawAssertion,
        _: &str,
        _: &str,
    ) -> Result<u32, CheckWord> {
        Err(CheckWord::Signature)
    }
}

/// The real passkey check: `hive-desktop-auth`'s section 6.6, against the one enrolled
/// credential the supervisor picked (check 1 is repeated there and always passes).
#[derive(Debug, Clone, Copy, Default)]
pub struct WebAuthnCheck;

impl PasskeyCheck for WebAuthnCheck {
    fn check(
        &self,
        credential: &Credential,
        challenge: &[u8; 32],
        assertion: &RawAssertion,
        origin: &str,
        rp_id: &str,
    ) -> Result<u32, CheckWord> {
        use hive_desktop_auth::passkey::{Accepted, Answer, Refusal, Site};
        // Settings with a host name no passkey can have: nothing can pass.
        let site = Site::new(origin, rp_id).map_err(|_| CheckWord::RpId)?;
        let accepted = [Accepted {
            id: &credential.id,
            public: &credential.public,
            counter: credential.counter,
        }];
        let answer = Answer {
            credential_id: assertion.credential_id.clone(),
            authenticator_data: assertion.authenticator_data.clone(),
            client_data_json: assertion.client_data_json.clone(),
            signature: assertion.signature,
        };
        hive_desktop_auth::passkey::check(&site, challenge, &accepted, &answer)
            .map(|verified| verified.counter)
            .map_err(|refusal| match refusal {
                Refusal::Credential => CheckWord::Credential,
                Refusal::ClientData => CheckWord::ClientData,
                Refusal::AuthenticatorData => CheckWord::AuthenticatorData,
                Refusal::RpId => CheckWord::RpId,
                Refusal::NotPresent => CheckWord::NotPresent,
                Refusal::NotVerified => CheckWord::NotVerified,
                Refusal::BackupFlags => CheckWord::BackupFlags,
                Refusal::Signature => CheckWord::Signature,
                Refusal::Counter => CheckWord::Counter,
            })
    }
}

/// What the supervisor asks of Windows. Calls return when done; a helper that the
/// supervisor stops itself is not reported back as having exited.
pub trait Host {
    /// Starts the net helper from the install folder at low rights, with its pipe.
    fn start_net_helper(&mut self) -> bool;
    /// Sends it `STOP`, waits briefly for it to flush, and ends it.
    fn stop_net_helper(&mut self);
    /// Sends the net helper a record.
    fn to_net(&mut self, record: ToNet);
    /// Starts a session helper, with a SYSTEM token, in the session that owns the screen.
    fn start_session_helper(&mut self) -> bool;
    /// Ends the session helper.
    fn stop_session_helper(&mut self);
    /// Sends the session helper a record.
    fn to_session(&mut self, record: ToSession);
    /// Installs the packet filters: UDP on `port` only with these addresses, on the
    /// Tailscale interface, for the net helper's process; and its loopback desk link.
    fn install_filters(&mut self, port: u16, allowlist: &[Ipv4Addr]) -> bool;
    /// Removes every filter the agent installed.
    fn remove_filters(&mut self);
    /// Tailscale's status, read-only; `None` when it cannot be read.
    fn tailnet(&mut self) -> Option<tailnet::Status>;
    /// Who owns a tailnet address, read-only, with the path from the last `tailnet()`
    /// read (unknown before one).
    fn whois(&mut self, addr: Ipv4Addr) -> Option<Peer>;
    /// Replaces `public\status.json` in one step.
    fn write_status(&mut self, json: &str);
    /// Writes one audit event (the file, and the Event Log's coarse word). `false` when
    /// the line did not reach the file.
    fn audit(&mut self, unix_ms: u64, event: &Event) -> bool;
    /// Stores the enrolled devices.
    fn save_devices(&mut self, devices: &[DeviceRecord]) -> bool;
    /// Stores or clears the `off` marker.
    fn save_off(&mut self, off: bool) -> bool;
}

struct Challenged {
    eph: Ephemeral,
    client_eph: [u8; POINT_LEN],
    intent: Intent,
    th: [u8; 32],
    expires_ms: u64,
    peer: Peer,
    /// A new passkey given with `ENROL_KEY`, and its prove nonce.
    new_key: Option<(Credential, [u8; NONCE_LEN])>,
}

struct Live {
    channels: AgentChannels,
    th: [u8; 32],
    touch: Option<(Purpose, [u8; NONCE_LEN], u64)>,
}

struct Enrolling {
    channels: AgentChannels,
    record: DeviceRecord,
    new_passkey: bool,
    peer: Peer,
    fingerprint: [u8; 10],
    code: ConfirmCode,
    answer_by_ms: u64,
}

enum Phase {
    Open,
    Challenged(Box<Challenged>),
    Live(Box<Live>),
    Enrolling(Box<Enrolling>),
}

struct Conn {
    addr: Option<Ipv4Addr>,
    hello_seen: bool,
    early: u8,
    phase: Phase,
}

struct Session {
    id: [u8; 16],
    stable_id: String,
    label: String,
    conn: Option<u32>,
    ends_ms: u64,
    secure_until_ms: u64,
    last_input_ms: u64,
    last_auth_ms: u64,
    failed_touches: u8,
    ptr_bad: u32,
    ends_noticed: bool,
    idle_noticed: bool,
    helper_ready: bool,
    gen_: u16,
    desktop: Desktop,
    secure_input_logged: bool,
    path: Path,
    next_recheck_ms: u64,
}

struct Ending {
    id: [u8; 16],
    reason: EndReason,
    deadline_ms: u64,
    retried: bool,
    then_off: bool,
    ends_unix_ms: u64,
}

/// Where enrolment stands, for the console.
enum EnrolStatus {
    Waiting,
    Ended(bool),
}

/// What the supervisor starts from, read by the Windows layer at service start.
pub struct Boot<P> {
    /// `config\settings.json`.
    pub settings: Settings,
    /// The agent's identity key.
    pub identity: IdentityKey,
    /// The desk pairing key.
    pub pairing: [u8; 32],
    /// The passkey check.
    pub passkeys: P,
    /// The enrolled devices.
    pub devices: Vec<DeviceRecord>,
    /// Whether the `off` marker is set.
    pub off: bool,
    /// Whether the session that owns the screen is locked now (Windows' own answer; after
    /// this, [`Supervisor::locked`] keeps it current).
    pub locked: bool,
    /// Whether the raised console's pipe is served. Without it nobody could turn the agent
    /// off at the PC, so the agent faults with `settings` and does not arm.
    pub console: bool,
    /// The agent's version, for the status file and the audit log.
    pub version: &'static str,
}

/// The supervisor.
pub struct Supervisor<P: PasskeyCheck> {
    settings: Settings,
    identity: IdentityKey,
    pairing: zeroize::Zeroizing<[u8; 32]>,
    passkeys: P,
    version: &'static str,
    state: State,
    since_ms: u64,
    fault: Option<FaultWord>,
    devices: Vec<DeviceRecord>,
    arms: VecDeque<u64>,
    limit_logged: bool,
    window_ends_ms: u64,
    allowlist: Vec<Ipv4Addr>,
    me: Option<SelfNode>,
    net_running: bool,
    link: Option<([u8; 32], [u8; 32])>,
    conns: BTreeMap<u32, Conn>,
    hellos: VecDeque<u64>,
    refusals: VecDeque<u64>,
    session: Option<Session>,
    ending: Option<Ending>,
    locked: bool,
    screen_owned: bool,
    no_owner_since_ms: Option<u64>,
    restarts_session: VecDeque<u64>,
    restarts_net: VecDeque<u64>,
    enrol_status: Option<EnrolStatus>,
    /// An audit line, the `off` marker or a passkey counter could not be written (12.4).
    unwritable: bool,
    console_served: bool,
}

fn next_gen(g: u16) -> u16 {
    if g == u16::MAX { 1 } else { g + 1 }
}

fn audit_screen(d: Desktop) -> AuditScreen {
    match d {
        Desktop::User => AuditScreen::User,
        Desktop::Lock => AuditScreen::Lock,
        Desktop::Secure => AuditScreen::Secure,
    }
}

fn device_ref(label: &str) -> DeviceRef {
    Label::new(label).map_or(DeviceRef::Unknown, DeviceRef::Label)
}

fn within(times: &mut VecDeque<u64>, now: u64, period: u64) -> usize {
    while times
        .front()
        .is_some_and(|t| now.saturating_sub(*t) >= period)
    {
        times.pop_front();
    }
    times.len()
}

impl<P: PasskeyCheck> Supervisor<P> {
    /// The supervisor at service start. Writes `service-start` and the status file.
    pub fn new(now: Now, boot: Boot<P>, host: &mut impl Host) -> Supervisor<P> {
        let Boot {
            settings,
            identity,
            pairing,
            passkeys,
            devices,
            off,
            locked,
            console,
            version,
        } = boot;
        let mut s = Supervisor {
            settings,
            identity,
            pairing: zeroize::Zeroizing::new(pairing),
            passkeys,
            version,
            state: if off { State::Off } else { State::Idle },
            since_ms: now.unix_ms,
            fault: None,
            devices,
            arms: VecDeque::new(),
            limit_logged: false,
            window_ends_ms: 0,
            allowlist: Vec::new(),
            me: None,
            net_running: false,
            link: None,
            conns: BTreeMap::new(),
            hellos: VecDeque::new(),
            refusals: VecDeque::new(),
            session: None,
            ending: None,
            locked,
            screen_owned: true,
            no_owner_since_ms: None,
            restarts_session: VecDeque::new(),
            restarts_net: VecDeque::new(),
            enrol_status: None,
            unwritable: false,
            console_served: console,
        };
        // A filter left behind by a crash of the service is removed before anything else.
        host.remove_filters();
        s.audit(now, host, Event::ServiceStart);
        if console || off {
            s.publish(now, host);
        } else {
            s.fault(now, FaultWord::Settings, host);
        }
        s.fail_closed(now, host);
        s
    }

    /// The state.
    pub fn state(&self) -> State {
        self.state
    }

    /// The enrolled devices.
    pub fn devices(&self) -> &[DeviceRecord] {
        &self.devices
    }

    // ---- status and audit ------------------------------------------------------------

    fn set_state(&mut self, now: Now, state: State, host: &mut impl Host) {
        if state != self.state {
            self.state = state;
            self.since_ms = now.unix_ms;
        }
        if state != State::Fault {
            self.fault = None;
        }
        self.publish(now, host);
    }

    fn publish(&mut self, now: Now, host: &mut impl Host) {
        let ends = self
            .session
            .as_ref()
            .map(|s| now.unix_at(s.ends_ms) / 1000)
            .or(self.ending.as_ref().map(|e| e.ends_unix_ms / 1000));
        let json = status_json(
            self.state,
            self.since_ms / 1000,
            ends,
            self.fault.map_or("", FaultWord::word),
            self.version,
        );
        host.write_status(&json);
        if self.net_running {
            host.to_net(ToNet::PokeDesk);
        }
    }

    fn audit(&mut self, now: Now, host: &mut impl Host, event: Event) {
        if !host.audit(now.unix_ms, &event) {
            self.unwritable = true;
        }
    }

    /// Section 12.4: once a write has failed, a live session ends and every other state
    /// but `off` becomes the fault `settings`.
    fn fail_closed(&mut self, now: Now, host: &mut impl Host) {
        if !self.unwritable {
            return;
        }
        match self.state {
            State::Live => self.end_session(now, EndReason::Fault, host),
            State::Armed | State::Enrol => {
                if self.state == State::Enrol {
                    self.end_pending_enrolment(now, host);
                    self.enrol_status = Some(EnrolStatus::Ended(false));
                }
                self.close_port(host);
                self.fault(now, FaultWord::Settings, host);
            }
            State::Idle => self.fault(now, FaultWord::Settings, host),
            State::Fault if self.fault != Some(FaultWord::Settings) => {
                self.fault(now, FaultWord::Settings, host);
            }
            State::Off | State::Ending | State::Fault => {}
        }
    }

    /// Whether the agent's files can be written. After a failed write, the fault line is
    /// tried once more: only when it reaches the log may the agent arm again.
    fn writable(&mut self, now: Now, host: &mut impl Host) -> bool {
        if self.unwritable {
            self.unwritable = !host.audit(now.unix_ms, &Event::Fault(FaultWord::Settings));
        }
        !self.unwritable
    }

    fn session_id(&self) -> SessionId {
        SessionId(self.session.as_ref().map_or([0; 16], |s| s.id))
    }

    // ---- arming (4.2) ----------------------------------------------------------------

    /// A user-defined service control code, 128 to 255.
    pub fn control(&mut self, now: Now, code: u32, host: &mut impl Host) {
        if code != 200 {
            if (128..=255).contains(&code) {
                self.audit(now, host, Event::ControlIgnored { code });
            }
            return;
        }
        match self.state {
            State::Off => self.audit(now, host, Event::Arm(ArmResult::IgnoredOff)),
            State::Idle | State::Fault => {
                if !self.console_served || !self.writable(now, host) {
                    return;
                }
                if within(&mut self.arms, now.mono_ms, ARM_PERIOD_MS) >= ARMS {
                    if !self.limit_logged {
                        self.limit_logged = true;
                        self.audit(now, host, Event::Arm(ArmResult::IgnoredLimit));
                    }
                    return;
                }
                self.arms.push_back(now.mono_ms);
                self.limit_logged = false;
                match self.open_port(false, host) {
                    Ok(()) => {
                        self.window_ends_ms = now.mono_ms + ARM_WINDOW_MS;
                        self.hellos.clear();
                        self.audit(now, host, Event::Arm(ArmResult::Armed));
                        self.set_state(now, State::Armed, host);
                    }
                    Err(word) => self.fault(now, word, host),
                }
            }
            State::Armed | State::Enrol | State::Live | State::Ending => {}
        }
    }

    fn fault(&mut self, now: Now, word: FaultWord, host: &mut impl Host) {
        self.audit(now, host, Event::Fault(word));
        self.fault = Some(word);
        self.set_state(now, State::Fault, host);
    }

    /// Steps 1 to 5 of section 6.9, then the net helper. On failure nothing is left
    /// running and no filter is left installed.
    fn open_port(&mut self, enrol: bool, host: &mut impl Host) -> Result<(), FaultWord> {
        let status = host.tailnet().filter(|s| s.connected);
        let Some(status) = status else {
            return Err(FaultWord::Tailscale);
        };
        let allowlist = tailnet::allowlist(&status, &self.devices, enrol);
        if allowlist.is_empty() || allowlist.len() > hive_desktop_pipe::net::MAX_ALLOWLIST {
            return Err(FaultWord::NoDevice);
        }
        if !host.install_filters(self.settings.port, &allowlist) {
            host.remove_filters();
            return Err(FaultWord::Port);
        }
        if !host.start_net_helper() {
            host.remove_filters();
            return Err(FaultWord::Helper);
        }
        let me = tailnet::self_node(&status);
        host.to_net(ToNet::Start {
            tailnet: me.addr,
            port: self.settings.port,
            desk: self.settings.desk,
            allowlist: allowlist.clone(),
        });
        self.me = Some(me);
        self.allowlist = allowlist;
        self.net_running = true;
        self.restarts_net.clear();
        Ok(())
    }

    /// Stops the net helper, then removes the filters, and forgets every connection.
    fn close_port(&mut self, host: &mut impl Host) {
        if self.net_running {
            host.stop_net_helper();
            self.net_running = false;
        }
        host.remove_filters();
        self.conns.clear();
        self.link = None;
        self.allowlist.clear();
    }

    // ---- the raised console (10.2) ---------------------------------------------------

    /// A request from the raised console. The Windows layer accepts the pipe only from an
    /// administrator's raised token, and says whether the client sits in the session that
    /// owns the PC's own screen (`at_pc`). `off`, `on`, `enrol` and the enrolment answer
    /// are refused from anywhere else; `devices` and `revoke`, which can only show or
    /// remove access, are not.
    pub fn console(
        &mut self,
        now: Now,
        request: Request,
        at_pc: bool,
        host: &mut impl Host,
    ) -> Reply {
        let at_pc_only = matches!(
            request,
            Request::Off | Request::On | Request::Enrol | Request::EnrolAnswer(_)
        );
        if at_pc_only && !at_pc {
            return Reply::Outcome(Outcome::State);
        }
        match request {
            Request::Off => Reply::Outcome(self.console_off(now, host)),
            Request::On => Reply::Outcome(if self.state == State::Off {
                if !host.save_off(false) {
                    return Reply::Outcome(Outcome::Failed);
                }
                self.audit(now, host, Event::On);
                self.set_state(now, State::Idle, host);
                Outcome::Done
            } else {
                Outcome::Already
            }),
            Request::Enrol => Reply::Outcome(self.open_enrolment(now, host)),
            Request::EnrolPoll => Reply::Enrol(self.enrol_state()),
            Request::EnrolAnswer(typed) => Reply::Outcome(self.enrol_answer(now, &typed, host)),
            Request::Devices => Reply::Devices(
                self.devices
                    .iter()
                    .take(console::MAX_DEVICES)
                    .map(|d| DeviceRow {
                        label: d.label.clone(),
                        enrolled_s: d.enrolled_s,
                        fingerprint: keys::fingerprint(&d.public),
                    })
                    .collect(),
            ),
            Request::Revoke(n) => Reply::Outcome(self.revoke(now, n, host)),
        }
    }

    fn console_off(&mut self, now: Now, host: &mut impl Host) -> Outcome {
        if self.state == State::Off {
            return Outcome::Already;
        }
        if !host.save_off(true) {
            return Outcome::Failed;
        }
        self.audit(now, host, Event::ConsoleOff);
        self.turn_off(now, host);
        Outcome::Done
    }

    /// Ends any session with reason 6, stops the helpers, removes the filters, and moves
    /// to `off` (once the lock is confirmed, when a session was live).
    fn turn_off(&mut self, now: Now, host: &mut impl Host) {
        match self.state {
            State::Live => self.end_session(now, EndReason::Off, host),
            State::Ending => {
                if let Some(e) = &mut self.ending {
                    e.then_off = true;
                }
            }
            _ => {
                self.end_pending_enrolment(now, host);
                self.close_port(host);
                if self.enrol_status.is_some() {
                    self.enrol_status = Some(EnrolStatus::Ended(false));
                }
                self.set_state(now, State::Off, host);
            }
        }
    }

    fn open_enrolment(&mut self, now: Now, host: &mut impl Host) -> Outcome {
        if !matches!(self.state, State::Idle | State::Fault) {
            return Outcome::State;
        }
        if !self.writable(now, host) {
            return Outcome::Failed;
        }
        match self.open_port(true, host) {
            Ok(()) => {
                self.window_ends_ms = now.mono_ms + ENROL_WINDOW_MS;
                self.hellos.clear();
                self.enrol_status = Some(EnrolStatus::Waiting);
                self.set_state(now, State::Enrol, host);
                Outcome::Done
            }
            Err(word) => {
                self.fault(now, word, host);
                Outcome::Failed
            }
        }
    }

    /// The connection waiting for the captain's answer. There is at most one: a second
    /// enrol sign-off is refused while it waits, and it ends with its opening.
    fn pending_enrolment(&self) -> Option<(u32, &Enrolling)> {
        self.conns.iter().find_map(|(id, c)| match &c.phase {
            Phase::Enrolling(e) => Some((*id, &**e)),
            _ => None,
        })
    }

    fn enrol_state(&self) -> EnrolState {
        match (&self.enrol_status, self.pending_enrolment()) {
            (_, Some((_, e))) => EnrolState::Pending(Pending {
                name: e.peer.name.clone(),
                owner: e.peer.owner.clone(),
                node: e.peer.stable_id.clone(),
                fingerprint: e.fingerprint,
                label: e.record.label.clone(),
                new_passkey: e.new_passkey,
                code: e.code.as_str().to_string(),
            }),
            (Some(EnrolStatus::Waiting), None) if self.state == State::Enrol => EnrolState::Waiting,
            (Some(EnrolStatus::Ended(ok)), None) => EnrolState::Ended(*ok),
            _ => EnrolState::Closed,
        }
    }

    /// Enrols only when `typed` is the code drawn for the pending question, typed in time.
    /// Any other answer, or a late one, ends the enrolment unenrolled.
    fn enrol_answer(&mut self, now: Now, typed: &str, host: &mut impl Host) -> Outcome {
        let Some((conn, e)) = self.pending_enrolment() else {
            return Outcome::State;
        };
        let late = now.mono_ms >= e.answer_by_ms;
        let yes = !late && bool::from(typed.as_bytes().ct_eq(e.code.as_str().as_bytes()));
        self.finish_enrolment(now, conn, yes, host);
        if late { Outcome::State } else { Outcome::Done }
    }

    /// The opening is closing for another reason: a device waiting for the answer is told
    /// no, and logged, first.
    fn end_pending_enrolment(&mut self, now: Now, host: &mut impl Host) {
        if let Some((conn, _)) = self.pending_enrolment() {
            self.finish_enrolment(now, conn, false, host);
        }
    }

    fn finish_enrolment(&mut self, now: Now, conn: u32, yes: bool, host: &mut impl Host) {
        let Some(Phase::Enrolling(mut e)) = self
            .conns
            .get_mut(&conn)
            .map(|c| std::mem::replace(&mut c.phase, Phase::Open))
        else {
            return;
        };
        let e = &mut *e;
        self.end_enrolment(
            now,
            conn,
            &mut e.channels,
            &e.record,
            e.fingerprint,
            e.new_passkey,
            yes,
            host,
        );
    }

    /// Stores the device when the captain said yes, tells the device and the log how it
    /// went, and closes the opening.
    #[allow(clippy::too_many_arguments)]
    fn end_enrolment(
        &mut self,
        now: Now,
        conn: u32,
        channels: &mut AgentChannels,
        record: &DeviceRecord,
        fingerprint: [u8; 10],
        new_passkey: bool,
        yes: bool,
        host: &mut impl Host,
    ) {
        let mut ok = false;
        if yes && self.devices.len() < files::MAX_DEVICES {
            let mut record = record.clone();
            record.enrolled_s = now.unix_ms / 1000;
            self.devices.push(record);
            ok = host.save_devices(&self.devices);
            if !ok {
                self.devices.pop();
            }
        }
        if let Ok(bytes) = AuthS2c::EnrolDone(ok).encode()
            && let Ok(frame) = channels.seal(Channel::Auth, &bytes)
        {
            host.to_net(ToNet::Out {
                conn,
                channel: Channel::Auth,
                bytes: frame,
            });
        }
        self.audit(
            now,
            host,
            Event::Enrol {
                ok,
                device: device_ref(&record.label),
                fingerprint,
                new_passkey,
            },
        );
        // One enrolment per opening: it closes after the answer.
        self.enrol_status = Some(EnrolStatus::Ended(ok));
        self.close_port(host);
        self.set_state(now, State::Idle, host);
    }

    fn revoke(&mut self, now: Now, n: u16, host: &mut impl Host) -> Outcome {
        let index = usize::from(n);
        if index == 0 || index > self.devices.len() {
            return Outcome::NoSuch;
        }
        let removed = self.devices.remove(index - 1);
        if !host.save_devices(&self.devices) {
            self.devices.insert(index - 1, removed);
            return Outcome::Failed;
        }
        self.audit(
            now,
            host,
            Event::Revoke {
                device: device_ref(&removed.label),
            },
        );
        let still = self
            .devices
            .iter()
            .any(|d| d.stable_id == removed.stable_id);
        if !still
            && self.state == State::Live
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.stable_id == removed.stable_id)
        {
            self.end_session(now, EndReason::Device, host);
        }
        Outcome::Done
    }

    // ---- the net helper's records ----------------------------------------------------

    /// A record from the net helper.
    pub fn from_net(&mut self, now: Now, record: FromNet, host: &mut impl Host) {
        if !self.net_running {
            return;
        }
        match record {
            FromNet::Listening | FromNet::Link(_) => {}
            FromNet::LinkNonce(desk_nonce) => {
                let Ok(agent_nonce) = keys::random::<32>() else {
                    return;
                };
                let proof = keys::link_proof(&self.pairing, &desk_nonce, &agent_nonce);
                self.link = Some((desk_nonce, agent_nonce));
                host.to_net(ToNet::LinkProof { agent_nonce, proof });
            }
            FromNet::LinkAck(ack) => {
                let ok = self.link.take().is_some_and(|(desk, agent)| {
                    keys::link_ack_ok(&self.pairing, &desk, &agent, &ack)
                });
                host.to_net(ToNet::LinkAckResult(ok));
            }
            FromNet::PeerUp { conn, addr, .. } => {
                if self.ends_what_it_carries(now, conn, host) {
                    return;
                }
                if !self.conns.contains_key(&conn) && self.conns.len() >= CONNECTIONS {
                    // The helper keeps at most two (10.4): one that reports more is
                    // not doing its job, and is treated as one that stopped.
                    host.stop_net_helper();
                    return self.net_helper_exited(now, host);
                }
                self.conns.insert(
                    conn,
                    Conn {
                        addr: Some(addr),
                        hello_seen: false,
                        early: 0,
                        phase: Phase::Open,
                    },
                );
            }
            FromNet::Hello { conn, hello } => self.on_hello(now, conn, &hello, host),
            FromNet::Assert { conn, assertion } => self.on_assert(now, conn, assertion, host),
            FromNet::EnrolKey {
                conn,
                credential_id,
                public_point,
            } => self.on_enrol_key(now, conn, credential_id, public_point, host),
            FromNet::Sealed {
                conn,
                channel,
                frame,
            } => self.on_sealed(now, conn, channel, &frame, host),
            FromNet::PeerDown { conn } => self.peer_down(now, conn, host),
            FromNet::Bad { conn, channel, why } => self.on_bad(now, conn, channel, why, host),
        }
    }

    fn send_plain(&mut self, conn: u32, message: Vec<u8>, host: &mut impl Host) {
        host.to_net(ToNet::Out {
            conn,
            channel: Channel::Auth,
            bytes: message,
        });
    }

    /// A connection that carries the live session or the pending enrolment is never reset
    /// under it: the session ends (4.4 reason 9) or the enrolment ends unenrolled. Says
    /// whether it carried either.
    fn ends_what_it_carries(&mut self, now: Now, conn: u32, host: &mut impl Host) -> bool {
        if self.state == State::Live && self.session_conn() == Some(conn) {
            self.end_session(now, EndReason::Protocol, host);
            return true;
        }
        if matches!(
            self.conns.get(&conn),
            Some(Conn {
                phase: Phase::Enrolling(_),
                ..
            })
        ) {
            self.finish_enrolment(now, conn, false, host);
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn refuse(
        &mut self,
        now: Now,
        conn: u32,
        reason: RefuseReason,
        intent: u8,
        result: SignOffResult,
        device: DeviceRef,
        host: &mut impl Host,
    ) {
        if self.ends_what_it_carries(now, conn, host) {
            return;
        }
        if let Ok(bytes) = FromAgent::Refuse(reason).encode() {
            self.send_plain(conn, bytes, host);
        }
        host.to_net(ToNet::PeerDrop(conn));
        self.conns.remove(&conn);
        if within(&mut self.refusals, now.mono_ms, REFUSAL_PERIOD_MS) < REFUSALS_LOGGED {
            self.refusals.push_back(now.mono_ms);
            self.audit(
                now,
                host,
                Event::SignOff {
                    intent,
                    result,
                    device,
                },
            );
        }
    }

    fn peer_device(&self, peer: &Peer) -> DeviceRef {
        self.devices
            .iter()
            .find(|d| d.stable_id == peer.stable_id)
            .map_or(DeviceRef::Unknown, |d| device_ref(&d.label))
    }

    fn on_hello(&mut self, now: Now, conn: u32, bytes: &[u8], host: &mut impl Host) {
        let hello = match Hello::decode(bytes) {
            Ok(h) => h,
            Err(hive_desktop_wire::Error::Version) => {
                return self.refuse(
                    now,
                    conn,
                    RefuseReason::Version,
                    0,
                    SignOffResult::Version,
                    DeviceRef::Unknown,
                    host,
                );
            }
            Err(_) => {
                return self.refuse(
                    now,
                    conn,
                    RefuseReason::Refused,
                    0,
                    SignOffResult::Malformed,
                    DeviceRef::Unknown,
                    host,
                );
            }
        };
        let intent = hello.intent as u8;
        let refuse = |s: &mut Self, host: &mut _, reason, result| {
            s.refuse(now, conn, reason, intent, result, DeviceRef::Unknown, host)
        };
        let Some(c) = self.conns.get_mut(&conn) else {
            return refuse(self, host, RefuseReason::NotNow, SignOffResult::State);
        };
        if std::mem::replace(&mut c.hello_seen, true) {
            return refuse(self, host, RefuseReason::NotNow, SignOffResult::Tries);
        }
        let addr = c.addr;
        if keys::public_key(&hello.client_eph).is_err() {
            return refuse(self, host, RefuseReason::Refused, SignOffResult::Malformed);
        }
        let allowed = match (hello.intent, self.state) {
            (Intent::Open | Intent::Off, State::Armed | State::Live) => None,
            (Intent::Enrol, State::Enrol) => None,
            (_, State::Off) => Some(RefuseReason::Off),
            (Intent::Enrol, _) => Some(RefuseReason::EnrolClosed),
            _ => Some(RefuseReason::NotNow),
        };
        if let Some(reason) = allowed {
            return refuse(self, host, reason, SignOffResult::State);
        }
        let used = if self.state == State::Live {
            within(&mut self.hellos, now.mono_ms, HELLO_PERIOD_MS)
        } else {
            self.hellos.len()
        };
        if used >= HELLOS {
            return refuse(self, host, RefuseReason::NotNow, SignOffResult::Tries);
        }
        self.hellos.push_back(now.mono_ms);

        // The device check (6.9 steps 6 to 8).
        let enrol = hello.intent == Intent::Enrol;
        let whois = addr.and_then(|a| host.whois(a));
        let check = match &self.me {
            Some(me) => tailnet::check_connection(
                addr,
                &self.allowlist,
                whois.as_ref(),
                me,
                &self.devices,
                enrol,
            ),
            None => Err(DeviceCheckResult::Whois),
        };
        let device = whois
            .as_ref()
            .map_or(DeviceRef::Unknown, |p| self.peer_device(p));
        self.audit(
            now,
            host,
            Event::DeviceCheck {
                result: check.err().unwrap_or(DeviceCheckResult::Ok),
                device: device.clone(),
            },
        );
        let (Ok(()), Some(peer)) = (check, whois) else {
            return self.refuse(
                now,
                conn,
                RefuseReason::Refused,
                intent,
                SignOffResult::Device,
                device,
                host,
            );
        };

        let (Ok(eph), Ok(server_nonce)) = (Ephemeral::generate(), keys::random::<32>()) else {
            return refuse(self, host, RefuseReason::NotNow, SignOffResult::State);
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
        let credentials = self
            .devices
            .iter()
            .filter(|d| enrol || d.stable_id == peer.stable_id)
            .map(|d| d.credential_id.clone())
            .take(MAX_CREDENTIALS)
            .collect();
        let challenge = Challenge {
            server_nonce,
            server_eph,
            identity_sig: self.identity.sign(&transcript),
            credentials,
        };
        let Ok(bytes) = FromAgent::Challenge(challenge).encode() else {
            return refuse(self, host, RefuseReason::Refused, SignOffResult::Malformed);
        };
        self.send_plain(conn, bytes, host);
        if let Some(c) = self.conns.get_mut(&conn) {
            c.phase = Phase::Challenged(Box::new(Challenged {
                eph,
                client_eph: hello.client_eph,
                intent: hello.intent,
                th: transcript.hash(),
                expires_ms: now.mono_ms + CHALLENGE_MS,
                peer,
                new_key: None,
            }));
        }
    }

    fn on_enrol_key(
        &mut self,
        now: Now,
        conn: u32,
        credential_id: Vec<u8>,
        public: [u8; POINT_LEN],
        host: &mut impl Host,
    ) {
        let ok_point = keys::public_key(&public).is_ok();
        let nonce = keys::random::<32>();
        let Some(c) = self.conns.get_mut(&conn) else {
            return;
        };
        let device = match &c.phase {
            Phase::Challenged(ch) => DeviceRef::Label(
                Label::new(&tailnet::label_from_name(&ch.peer.name))
                    .unwrap_or_else(|| Label::new("device").expect("a valid label")),
            ),
            _ => DeviceRef::Unknown,
        };
        let fits = matches!(&c.phase, Phase::Challenged(ch)
            if ch.intent == Intent::Enrol && ch.new_key.is_none() && now.mono_ms < ch.expires_ms);
        let (true, true, Ok(nonce)) = (fits, ok_point, nonce) else {
            return self.refuse(
                now,
                conn,
                RefuseReason::Refused,
                Intent::Enrol as u8,
                if ok_point {
                    SignOffResult::State
                } else {
                    SignOffResult::Malformed
                },
                device,
                host,
            );
        };
        if let Phase::Challenged(ch) = &mut c.phase {
            ch.new_key = Some((
                Credential {
                    id: credential_id,
                    public,
                    counter: 0,
                },
                nonce,
            ));
        }
        host.to_net(ToNet::EnrolProve { conn, nonce });
    }

    fn take_challenge(&mut self, now: Now, conn: u32) -> Option<Box<Challenged>> {
        let c = self.conns.get_mut(&conn)?;
        match std::mem::replace(&mut c.phase, Phase::Open) {
            Phase::Challenged(ch) if now.mono_ms < ch.expires_ms => Some(ch),
            Phase::Challenged(_) => None,
            other => {
                c.phase = other;
                None
            }
        }
    }

    fn on_assert(&mut self, now: Now, conn: u32, assertion: RawAssertion, host: &mut impl Host) {
        // The challenge is used up whatever the outcome (6.4 step 8).
        let Some(ch) = self.take_challenge(now, conn) else {
            return self.refuse(
                now,
                conn,
                RefuseReason::Refused,
                0,
                SignOffResult::State,
                DeviceRef::Unknown,
                host,
            );
        };
        let intent = ch.intent as u8;
        let device = self.peer_device(&ch.peer);
        if ch.intent == Intent::Enrol && self.pending_enrolment().is_some() {
            return self.refuse(
                now,
                conn,
                RefuseReason::NotNow,
                intent,
                SignOffResult::State,
                device,
                host,
            );
        }

        // Check 1: the credential is the enrolled one (or the one being enrolled).
        let (credential, challenge, stored) = match (&ch.new_key, ch.intent) {
            (Some((key, nonce)), Intent::Enrol) => (
                (key.id == assertion.credential_id).then(|| key.clone()),
                keys::prove_challenge(&ch.th, nonce),
                None,
            ),
            _ => {
                let index = self.devices.iter().position(|d| {
                    (ch.intent == Intent::Enrol || d.stable_id == ch.peer.stable_id)
                        && d.credential_id == assertion.credential_id
                });
                (
                    index.map(|i| Credential {
                        id: self.devices[i].credential_id.clone(),
                        public: self.devices[i].public,
                        counter: self.devices[i].counter,
                    }),
                    ch.th,
                    index,
                )
            }
        };
        let checked = credential.ok_or(CheckWord::Credential).and_then(|cred| {
            self.passkeys
                .check(
                    &cred,
                    &challenge,
                    &assertion,
                    &self.settings.origin,
                    &self.settings.rp_id,
                )
                .map(|counter| (cred, counter))
        });
        let (credential, counter) = match checked {
            Ok(v) => v,
            Err(word) => {
                return self.refuse(
                    now,
                    conn,
                    RefuseReason::Refused,
                    intent,
                    SignOffResult::Check(word),
                    device,
                    host,
                );
            }
        };
        if let Some(i) = stored
            && counter != self.devices[i].counter
        {
            self.devices[i].counter = counter;
            self.unwritable |= !host.save_devices(&self.devices);
        }
        let th = ch.th;
        let peer = ch.peer.clone();
        let session_keys = match ch.eph.agree(&ch.client_eph, &th) {
            Ok(k) => k,
            Err(_) => {
                return self.refuse(
                    now,
                    conn,
                    RefuseReason::Refused,
                    intent,
                    SignOffResult::Malformed,
                    device,
                    host,
                );
            }
        };
        let channels = AgentChannels::new(session_keys);
        self.audit(
            now,
            host,
            Event::SignOff {
                intent,
                result: SignOffResult::Ok,
                device: device.clone(),
            },
        );
        if self.unwritable && ch.intent != Intent::Off {
            return self.refuse(
                now,
                conn,
                RefuseReason::NotNow,
                intent,
                SignOffResult::State,
                device,
                host,
            );
        }
        match ch.intent {
            Intent::Open => self.open_session(now, conn, channels, th, &peer, host),
            Intent::Off => self.desk_off(now, conn, channels, device, host),
            Intent::Enrol => {
                let new_passkey = ch.new_key.is_some();
                self.enrolling(
                    now,
                    conn,
                    channels,
                    credential,
                    counter,
                    new_passkey,
                    peer,
                    host,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn enrolling(
        &mut self,
        now: Now,
        conn: u32,
        mut channels: AgentChannels,
        credential: Credential,
        counter: u32,
        new_passkey: bool,
        peer: Peer,
        host: &mut impl Host,
    ) {
        let fingerprint = keys::fingerprint(&credential.public);
        if let Ok(bytes) = AuthS2c::EnrolWait(fingerprint).encode()
            && let Ok(frame) = channels.seal(Channel::Auth, &bytes)
        {
            host.to_net(ToNet::Out {
                conn,
                channel: Channel::Auth,
                bytes: frame,
            });
        }
        let record = DeviceRecord {
            label: tailnet::label_from_name(&peer.name),
            stable_id: peer.stable_id.clone(),
            credential_id: credential.id,
            public: credential.public,
            counter,
            enrolled_s: now.unix_ms / 1000,
        };
        // A question with no fresh code could be answered by anything typed ahead.
        let Ok(code) = ConfirmCode::draw() else {
            return self.end_enrolment(
                now,
                conn,
                &mut channels,
                &record,
                fingerprint,
                new_passkey,
                false,
                host,
            );
        };
        if let Some(c) = self.conns.get_mut(&conn) {
            c.phase = Phase::Enrolling(Box::new(Enrolling {
                channels,
                record,
                new_passkey,
                peer,
                fingerprint,
                code,
                answer_by_ms: now.mono_ms + ENROL_ANSWER_MS,
            }));
        }
    }

    fn desk_off(
        &mut self,
        now: Now,
        conn: u32,
        mut channels: AgentChannels,
        device: DeviceRef,
        host: &mut impl Host,
    ) {
        if !host.save_off(true) {
            host.to_net(ToNet::PeerDrop(conn));
            self.unwritable = true;
            return self.fail_closed(now, host);
        }
        if let Ok(bytes) = AuthS2c::OffDone.encode()
            && let Ok(frame) = channels.seal(Channel::Auth, &bytes)
        {
            host.to_net(ToNet::Out {
                conn,
                channel: Channel::Auth,
                bytes: frame,
            });
        }
        self.audit(now, host, Event::Off { device });
        self.turn_off(now, host);
    }

    fn open_session(
        &mut self,
        now: Now,
        conn: u32,
        channels: AgentChannels,
        th: [u8; 32],
        peer: &Peer,
        host: &mut impl Host,
    ) {
        let label = self
            .devices
            .iter()
            .find(|d| d.stable_id == peer.stable_id)
            .map_or_else(|| "device".to_string(), |d| d.label.clone());
        let came_back = self.state == State::Live;
        if came_back {
            // Coming back, or another device taking over (4.5): the session, its end
            // and its id carry on; the keys are new.
            let s = self.session.as_mut().expect("live has a session");
            let old = s.conn.replace(conn);
            s.stable_id = peer.stable_id.clone();
            s.label = label.clone();
            s.last_auth_ms = now.mono_ms;
            s.secure_until_ms = now.mono_ms + SECURE_MS;
            s.path = peer.path;
            s.next_recheck_ms = now.mono_ms + RECHECK_MS;
            let helper_ready = s.helper_ready;
            let secure_until = now.unix_at(s.secure_until_ms);
            if let Some(old) = old {
                self.send_auth(old, &AuthS2c::End(EndReason::Replaced), host);
                host.to_net(ToNet::PeerDrop(old));
                self.conns.remove(&old);
                host.to_session(ToSession::Detached);
            }
            host.to_session(ToSession::SecureUntil(secure_until));
            host.to_session(ToSession::Path(peer.path as u8));
            if let Some(c) = self.conns.get_mut(&conn) {
                c.phase = Phase::Live(Box::new(Live {
                    channels,
                    th,
                    touch: None,
                }));
            }
            self.audit(
                now,
                host,
                Event::SessionResume {
                    session: self.session_id(),
                    device: device_ref(&label),
                    path: peer.path.into(),
                },
            );
            self.send_ready(now, conn, true, host);
            host.to_net(ToNet::PeerOk(conn));
            if helper_ready {
                host.to_session(ToSession::Attached);
            }
            return;
        }

        // A new session: the session helper starts only now (S1).
        let Ok(id) = keys::random::<16>() else {
            return self.refuse_after(now, conn, host);
        };
        if !host.start_session_helper() {
            self.refuse_after(now, conn, host);
            self.close_port(host);
            return self.fault(now, FaultWord::Helper, host);
        }
        let secure_until_ms = now.mono_ms + SECURE_MS;
        host.to_session(ToSession::Start(Box::new(Start {
            first_gen: 1,
            secure_until_ms: now.unix_at(secure_until_ms),
            tiles: self.settings.tiles.clone(),
        })));
        host.to_session(ToSession::Path(peer.path as u8));
        host.to_session(ToSession::Locked(self.locked));
        self.session = Some(Session {
            id,
            stable_id: peer.stable_id.clone(),
            label: label.clone(),
            conn: Some(conn),
            ends_ms: now.mono_ms + SESSION_MS,
            secure_until_ms,
            last_input_ms: now.mono_ms,
            last_auth_ms: now.mono_ms,
            failed_touches: 0,
            ptr_bad: 0,
            ends_noticed: false,
            idle_noticed: false,
            helper_ready: false,
            gen_: 1,
            desktop: if self.locked {
                Desktop::Lock
            } else {
                Desktop::User
            },
            secure_input_logged: false,
            path: peer.path,
            next_recheck_ms: now.mono_ms + RECHECK_MS,
        });
        self.restarts_session.clear();
        self.hellos.clear();
        if let Some(c) = self.conns.get_mut(&conn) {
            c.phase = Phase::Live(Box::new(Live {
                channels,
                th,
                touch: None,
            }));
        }
        self.audit(
            now,
            host,
            Event::SessionStart {
                session: SessionId(id),
                device: device_ref(&label),
                path: peer.path.into(),
            },
        );
        self.set_state(now, State::Live, host);
        self.send_ready(now, conn, false, host);
        host.to_net(ToNet::PeerOk(conn));
    }

    /// Refuses a connection whose passkey check passed but whose session could not start.
    fn refuse_after(&mut self, now: Now, conn: u32, host: &mut impl Host) {
        self.refuse(
            now,
            conn,
            RefuseReason::NotNow,
            Intent::Open as u8,
            SignOffResult::State,
            DeviceRef::Unknown,
            host,
        );
    }

    fn send_ready(&mut self, now: Now, conn: u32, came_back: bool, host: &mut impl Host) {
        let Some(s) = &self.session else {
            return;
        };
        let ready = AuthS2c::Ready(Ready {
            session_id: s.id,
            came_back,
            now_ms: now.unix_ms,
            ends_ms: now.unix_at(s.ends_ms),
            secure_until_ms: now.unix_at(s.secure_until_ms),
            idle_s: (IDLE_MS / 1000) as u16,
            silence_s: (SILENCE_MS / 1000) as u16,
            path: s.path,
            label: s.label.clone(),
        });
        self.send_auth(conn, &ready, host);
    }

    fn send_sealed(&mut self, conn: u32, channel: Channel, message: &[u8], host: &mut impl Host) {
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get_mut(&conn)
        else {
            return;
        };
        if let Ok(frame) = live.channels.seal(channel, message) {
            host.to_net(ToNet::Out {
                conn,
                channel,
                bytes: frame,
            });
        }
    }

    fn send_auth(&mut self, conn: u32, message: &AuthS2c, host: &mut impl Host) {
        if let Ok(bytes) = message.encode() {
            self.send_sealed(conn, Channel::Auth, &bytes, host);
        }
    }

    fn session_conn(&self) -> Option<u32> {
        self.session.as_ref().and_then(|s| s.conn)
    }

    fn on_sealed(
        &mut self,
        now: Now,
        conn: u32,
        channel: Channel,
        frame: &SealedFrame,
        host: &mut impl Host,
    ) {
        let is_session = self.session_conn() == Some(conn) && self.state == State::Live;
        let Some(c) = self.conns.get_mut(&conn) else {
            return;
        };
        match &mut c.phase {
            Phase::Live(live) if is_session => {
                match live.channels.open(channel, &frame.to_bytes()) {
                    Err(_) => self.end_session(now, EndReason::Protocol, host),
                    Ok(Inbound::Dropped) => {}
                    Ok(Inbound::Message(m)) => match channel {
                        Channel::Auth => self.on_auth(now, conn, &m, host),
                        Channel::Ctl | Channel::Ptr => {
                            if self.session.as_ref().is_some_and(|s| s.helper_ready) {
                                host.to_session(ToSession::Input {
                                    channel,
                                    message: m,
                                });
                            }
                        }
                    },
                }
            }
            Phase::Enrolling(e) => {
                let keepalive = channel == Channel::Auth
                    && matches!(
                        e.channels.open(channel, &frame.to_bytes()),
                        Ok(Inbound::Message(m)) if AuthC2s::decode(&m) == Ok(AuthC2s::Keepalive)
                    );
                if !keepalive {
                    self.finish_enrolment(now, conn, false, host);
                    host.to_net(ToNet::PeerDrop(conn));
                }
            }
            Phase::Live(_) => {
                // A connection replaced by a newer sign-off.
                host.to_net(ToNet::PeerDrop(conn));
                self.conns.remove(&conn);
            }
            Phase::Open | Phase::Challenged(_) => {
                if channel == Channel::Auth {
                    return self.refuse(
                        now,
                        conn,
                        RefuseReason::Refused,
                        0,
                        SignOffResult::Malformed,
                        DeviceRef::Unknown,
                        host,
                    );
                }
                c.early += 1;
                if c.early >= EARLY_FRAMES {
                    host.to_net(ToNet::PeerDrop(conn));
                    self.conns.remove(&conn);
                }
            }
        }
    }

    fn on_bad(&mut self, now: Now, conn: u32, channel: Channel, why: Bad, host: &mut impl Host) {
        let is_session = self.session_conn() == Some(conn) && self.state == State::Live;
        if is_session {
            if channel == Channel::Ptr && why == Bad::Frame {
                self.ptr_failed(now, host);
            } else {
                self.end_session(now, EndReason::Protocol, host);
            }
            return;
        }
        if self
            .pending_enrolment()
            .is_some_and(|(pending, _)| pending == conn)
        {
            return self.finish_enrolment(now, conn, false, host);
        }
        if let Some(c) = self.conns.get_mut(&conn)
            && channel != Channel::Auth
        {
            c.early += 1;
            if c.early >= EARLY_FRAMES {
                host.to_net(ToNet::PeerDrop(conn));
                self.conns.remove(&conn);
            }
            return;
        }
        let (reason, result) = match why {
            Bad::Version => (RefuseReason::Version, SignOffResult::Version),
            Bad::Malformed | Bad::Frame => (RefuseReason::Refused, SignOffResult::Malformed),
        };
        self.refuse(now, conn, reason, 0, result, DeviceRef::Unknown, host);
    }

    /// A `ptr` frame the net helper could not even read as a sealed frame. Frames that are
    /// read but do not open are counted by the seal crate's own receiver, which fails the
    /// open at the same limit; each count ends the session at 100.
    fn ptr_failed(&mut self, now: Now, host: &mut impl Host) {
        let Some(s) = &mut self.session else { return };
        s.ptr_bad += 1;
        if s.ptr_bad >= PTR_FAILURES {
            self.end_session(now, EndReason::Protocol, host);
        }
    }

    fn peer_down(&mut self, now: Now, conn: u32, host: &mut impl Host) {
        let Some(c) = self.conns.remove(&conn) else {
            return;
        };
        if matches!(c.phase, Phase::Enrolling(_)) {
            self.conns.insert(conn, c);
            self.finish_enrolment(now, conn, false, host);
            return;
        }
        if self.session_conn() == Some(conn) {
            // The silence timer runs on; the same or another device may come back (4.5).
            if let Some(s) = &mut self.session {
                s.conn = None;
            }
            host.to_session(ToSession::Detached);
        }
    }

    // ---- auth, after sign-off (8.1) --------------------------------------------------

    fn on_auth(&mut self, now: Now, conn: u32, m: &[u8], host: &mut impl Host) {
        let Ok(message) = AuthC2s::decode(m) else {
            return self.end_session(now, EndReason::Protocol, host);
        };
        if let Some(s) = &mut self.session {
            s.last_auth_ms = now.mono_ms;
        }
        match message {
            AuthC2s::Keepalive => {}
            AuthC2s::TouchReq(purpose) => {
                let Ok(nonce) = keys::random::<32>() else {
                    return;
                };
                if let Some(Conn {
                    phase: Phase::Live(live),
                    ..
                }) = self.conns.get_mut(&conn)
                {
                    live.touch = Some((purpose, nonce, now.mono_ms + CHALLENGE_MS));
                }
                self.send_auth(conn, &AuthS2c::TouchChallenge { purpose, nonce }, host);
            }
            AuthC2s::TouchAssert(a) => self.on_touch(now, conn, &a, host),
            AuthC2s::Close => self.end_session(now, EndReason::Closed, host),
            AuthC2s::LinkReport(r) => {
                let path = self.session.as_ref().map_or(Path::Unknown, |s| s.path);
                self.audit(
                    now,
                    host,
                    Event::LinkReport {
                        session: self.session_id(),
                        path: path.into(),
                        figures: LinkFigures {
                            seconds: r.seconds,
                            rtt_p50_ms: r.rtt_p50_ms,
                            rtt_p95_ms: r.rtt_p95_ms,
                            loss_permille: r.loss_permille,
                            kbps: r.kbps,
                            fps: r.fps,
                            rung: r.rung,
                        },
                    },
                );
            }
            AuthC2s::Sas => {
                // Honoured only inside a secure window (8.1).
                if self
                    .session
                    .as_ref()
                    .is_some_and(|s| now.mono_ms < s.secure_until_ms && s.helper_ready)
                {
                    host.to_session(ToSession::Sas);
                }
            }
        }
    }

    fn on_touch(
        &mut self,
        now: Now,
        conn: u32,
        a: &hive_desktop_wire::signoff::Assertion,
        host: &mut impl Host,
    ) {
        let Some(Conn {
            phase: Phase::Live(live),
            ..
        }) = self.conns.get_mut(&conn)
        else {
            return;
        };
        let pending = live.touch.take().filter(|t| now.mono_ms < t.2);
        let th = live.th;
        let Some(s) = &self.session else { return };
        let purpose = pending.map_or(Purpose::Secure, |p| p.0);
        let index = self
            .devices
            .iter()
            .position(|d| d.stable_id == s.stable_id && d.credential_id == a.credential_id);
        let verified = match (pending, index, RawAssertion::from_assertion(a)) {
            (Some((purpose, nonce, _)), Some(i), Ok(raw)) => {
                let d = &self.devices[i];
                let cred = Credential {
                    id: d.credential_id.clone(),
                    public: d.public,
                    counter: d.counter,
                };
                let challenge = keys::touch_challenge(&th, purpose as u8, &nonce);
                self.passkeys
                    .check(
                        &cred,
                        &challenge,
                        &raw,
                        &self.settings.origin,
                        &self.settings.rp_id,
                    )
                    .ok()
                    .map(|counter| (i, counter))
            }
            _ => None,
        };
        let s = self.session.as_mut().expect("checked");
        if let Some((i, counter)) = verified {
            s.secure_until_ms = now.mono_ms + SECURE_MS;
            s.secure_input_logged = false;
            if purpose == Purpose::Extend {
                s.ends_ms = now.mono_ms + SESSION_MS;
                s.ends_noticed = false;
            }
            let secure_until = now.unix_at(s.secure_until_ms);
            if counter != self.devices[i].counter {
                self.devices[i].counter = counter;
                self.unwritable |= !host.save_devices(&self.devices);
            }
            host.to_session(ToSession::SecureUntil(secure_until));
        } else {
            s.failed_touches += 1;
        }
        let (ends_ms, secure_until_ms, failed) = (
            now.unix_at(s.ends_ms),
            now.unix_at(s.secure_until_ms),
            s.failed_touches,
        );
        self.audit(
            now,
            host,
            Event::Touch {
                session: self.session_id(),
                purpose: purpose as u8,
                ok: verified.is_some(),
            },
        );
        self.send_auth(
            conn,
            &AuthS2c::TouchResult {
                purpose,
                ok: verified.is_some(),
                ends_ms,
                secure_until_ms,
            },
            host,
        );
        if verified.is_some() && purpose == Purpose::Extend {
            self.publish(now, host);
        }
        if failed >= FAILED_TOUCHES {
            self.end_session(now, EndReason::Protocol, host);
        }
    }

    // ---- the session helper's records ------------------------------------------------

    /// A record from the session helper.
    pub fn from_session(&mut self, now: Now, record: FromSession, host: &mut impl Host) {
        if self.state != State::Live {
            return;
        }
        let Some(s) = &mut self.session else { return };
        match record {
            FromSession::Ready => {
                s.helper_ready = true;
                if s.conn.is_some() {
                    host.to_session(ToSession::Attached);
                }
            }
            FromSession::Out(m) => {
                // Checked by the supervisor's own decode before it is sealed.
                if CtlS2c::decode(&m).is_err() {
                    return self.end_session(now, EndReason::Fault, host);
                }
                if let Some(conn) = s.conn {
                    self.send_sealed(conn, Channel::Ctl, &m, host);
                }
            }
            FromSession::Activity => {
                s.last_input_ms = now.mono_ms;
                s.idle_noticed = false;
                let secure = matches!(s.desktop, Desktop::Lock | Desktop::Secure);
                if secure && !s.secure_input_logged {
                    s.secure_input_logged = true;
                    let screen = audit_screen(s.desktop);
                    self.audit(
                        now,
                        host,
                        Event::SecureInput {
                            session: self.session_id(),
                            screen,
                        },
                    );
                }
            }
            FromSession::Desktop { gen_, desktop } => {
                s.gen_ = gen_;
                if s.desktop != desktop {
                    s.desktop = desktop;
                    self.audit(
                        now,
                        host,
                        Event::Desktop {
                            session: self.session_id(),
                            screen: audit_screen(desktop),
                        },
                    );
                }
            }
            FromSession::TileDone { tile, arg, result } => self.audit(
                now,
                host,
                Event::Tile {
                    session: self.session_id(),
                    tile,
                    arg,
                    result,
                },
            ),
            FromSession::Reject => self.end_session(now, EndReason::Protocol, host),
            FromSession::LockDone => {}
            FromSession::Fault(word) => {
                self.audit(now, host, Event::Fault(word));
                self.end_session(now, EndReason::Fault, host);
            }
        }
    }

    // ---- helpers stopping, the screen changing hands (4.6) ---------------------------

    /// The session helper exited without being asked to.
    pub fn session_helper_exited(&mut self, now: Now, host: &mut impl Host) {
        if let Some(s) = &mut self.session {
            s.helper_ready = false;
        }
        match self.state {
            State::Live if self.screen_owned => self.restart_session_helper(now, host),
            State::Ending => {
                // It locked and exited, or it crashed: the lock confirmation decides.
            }
            _ => {}
        }
    }

    fn restart_session_helper(&mut self, now: Now, host: &mut impl Host) {
        let session = self.session_id();
        if let Some(s) = &mut self.session {
            s.helper_ready = false;
        }
        let allowed = within(&mut self.restarts_session, now.mono_ms, RESTART_PERIOD_MS) < RESTARTS;
        if !allowed || !host.start_session_helper() {
            self.audit(
                now,
                host,
                Event::HelperRestart {
                    session,
                    role: Role::Session,
                    started: false,
                },
            );
            return self.end_session(now, EndReason::Fault, host);
        }
        self.restarts_session.push_back(now.mono_ms);
        let s = self.session.as_mut().expect("live has a session");
        s.helper_ready = false;
        s.gen_ = next_gen(s.gen_);
        let start = Start {
            first_gen: s.gen_,
            secure_until_ms: now.unix_at(s.secure_until_ms),
            tiles: self.settings.tiles.clone(),
        };
        let path = s.path as u8;
        host.to_session(ToSession::Start(Box::new(start)));
        host.to_session(ToSession::Path(path));
        host.to_session(ToSession::Locked(self.locked));
        self.audit(
            now,
            host,
            Event::HelperRestart {
                session,
                role: Role::Session,
                started: true,
            },
        );
    }

    /// The net helper exited without being asked to.
    pub fn net_helper_exited(&mut self, now: Now, host: &mut impl Host) {
        if !self.net_running {
            return;
        }
        self.net_running = false;
        if self.pending_enrolment().is_some() {
            return self.end_pending_enrolment(now, host);
        }
        self.conns.clear();
        self.link = None;
        match self.state {
            State::Live => {
                if let Some(s) = &mut self.session
                    && s.conn.take().is_some()
                {
                    host.to_session(ToSession::Detached);
                }
            }
            State::Armed | State::Enrol => {}
            _ => return,
        }
        let session = self.session_id();
        let allowed = within(&mut self.restarts_net, now.mono_ms, RESTART_PERIOD_MS) < RESTARTS;
        let started = allowed && host.start_net_helper();
        if self.state == State::Live {
            self.audit(
                now,
                host,
                Event::HelperRestart {
                    session,
                    role: Role::Net,
                    started,
                },
            );
        }
        if !started {
            return match self.state {
                State::Live => self.end_session(now, EndReason::Fault, host),
                _ => {
                    self.close_port(host);
                    self.fault(now, FaultWord::Helper, host)
                }
            };
        }
        self.restarts_net.push_back(now.mono_ms);
        self.net_running = true;
        if let Some(me) = &self.me {
            host.to_net(ToNet::Start {
                tailnet: me.addr,
                port: self.settings.port,
                desk: self.settings.desk,
                allowlist: self.allowlist.clone(),
            });
        }
    }

    /// Which session owns the physical screen changed: `None` while none does (between a
    /// sign-out and the next sign-in), `Some` when one does again.
    pub fn screen_owner(&mut self, now: Now, owned: bool, host: &mut impl Host) {
        let was = std::mem::replace(&mut self.screen_owned, owned);
        if !owned {
            self.no_owner_since_ms.get_or_insert(now.mono_ms);
            return;
        }
        self.no_owner_since_ms = None;
        if !was && self.state == State::Live {
            // The screen went to another session: a helper in the new one.
            host.stop_session_helper();
            self.restart_session_helper(now, host);
        }
    }

    /// Windows' own lock notification for the session that owns the screen.
    pub fn locked(&mut self, now: Now, locked: bool, host: &mut impl Host) {
        self.locked = locked;
        match self.state {
            State::Live => host.to_session(ToSession::Locked(locked)),
            State::Ending if locked => self.finish_ending(now, LockResult::Confirmed, host),
            _ => {}
        }
    }

    // ---- ending (4.4) ----------------------------------------------------------------

    /// Ends the session: tells the client, has the session helper let go and lock, stops
    /// the net helper, then waits for Windows to confirm the lock.
    fn end_session(&mut self, now: Now, reason: EndReason, host: &mut impl Host) {
        if self.state != State::Live {
            return;
        }
        let Some(s) = self.session.take() else { return };
        if let Some(conn) = s.conn {
            self.send_auth(conn, &AuthS2c::End(reason), host);
        }
        if !s.helper_ready || !self.screen_owned {
            // No helper to ask (it is gone, or still starting): a fresh one, only to
            // lock.
            host.stop_session_helper();
            host.start_session_helper();
        }
        host.to_session(ToSession::End(reason));
        if self.net_running {
            host.stop_net_helper();
            self.net_running = false;
        }
        self.conns.clear();
        self.link = None;
        self.ending = Some(Ending {
            id: s.id,
            reason,
            deadline_ms: now.mono_ms + LOCK_CONFIRM_MS,
            retried: false,
            then_off: reason == EndReason::Off,
            ends_unix_ms: now.unix_at(s.ends_ms),
        });
        self.set_state(now, State::Ending, host);
        if self.locked {
            // Locking a PC that is already locked changes nothing.
            self.finish_ending(now, LockResult::Confirmed, host);
        }
    }

    fn finish_ending(&mut self, now: Now, lock: LockResult, host: &mut impl Host) {
        let Some(e) = self.ending.take() else { return };
        host.stop_session_helper();
        self.close_port(host);
        self.audit(
            now,
            host,
            Event::SessionEnd {
                session: SessionId(e.id),
                reason: e.reason,
                lock,
            },
        );
        let next = if e.then_off { State::Off } else { State::Idle };
        self.set_state(now, next, host);
    }

    // ---- service stop ----------------------------------------------------------------

    /// The service is stopping or Windows is shutting down: a live session ends with
    /// reason 8, the port closes. The Windows layer keeps ticking until
    /// [`Supervisor::settled`], then calls [`Supervisor::stopped`].
    pub fn stopping(&mut self, now: Now, host: &mut impl Host) {
        match self.state {
            State::Live => self.end_session(now, EndReason::Stopping, host),
            State::Armed | State::Enrol => {
                self.end_pending_enrolment(now, host);
                self.close_port(host);
                self.set_state(now, State::Idle, host);
            }
            _ => {}
        }
    }

    /// Whether nothing is in progress: no session, no lock being confirmed.
    pub fn settled(&self) -> bool {
        !matches!(self.state, State::Live | State::Ending)
    }

    /// The last words: `service-stop`. A lock still unconfirmed is logged as such.
    pub fn stopped(&mut self, now: Now, host: &mut impl Host) {
        if self.ending.is_some() {
            self.finish_ending(now, LockResult::Unconfirmed, host);
        }
        self.close_port(host);
        self.audit(now, host, Event::ServiceStop);
    }

    // ---- timers ----------------------------------------------------------------------

    /// Runs the timers. Call at least every second.
    pub fn tick(&mut self, now: Now, host: &mut impl Host) {
        // Pending challenges and touch nonces lapse.
        for c in self.conns.values_mut() {
            if matches!(&c.phase, Phase::Challenged(ch) if now.mono_ms >= ch.expires_ms) {
                c.phase = Phase::Open;
            }
        }
        self.fail_closed(now, host);
        match self.state {
            State::Armed if now.mono_ms >= self.window_ends_ms => {
                self.close_port(host);
                self.audit(now, host, Event::Disarm);
                self.set_state(now, State::Idle, host);
            }
            State::Enrol => {
                let late = self.conns.iter().find_map(|(id, c)| match &c.phase {
                    Phase::Enrolling(e) if now.mono_ms >= e.answer_by_ms => Some(*id),
                    _ => None,
                });
                if let Some(conn) = late {
                    self.finish_enrolment(now, conn, false, host);
                } else if now.mono_ms >= self.window_ends_ms {
                    match self.pending_enrolment().map(|(conn, _)| conn) {
                        Some(conn) => self.finish_enrolment(now, conn, false, host),
                        None => {
                            self.enrol_status = Some(EnrolStatus::Ended(false));
                            self.close_port(host);
                            self.set_state(now, State::Idle, host);
                        }
                    }
                }
            }
            State::Live => self.tick_live(now, host),
            State::Ending => {
                let Some(e) = &mut self.ending else { return };
                if now.mono_ms < e.deadline_ms {
                    return;
                }
                if e.retried {
                    self.finish_ending(now, LockResult::Unconfirmed, host);
                } else {
                    // One more try, with a fresh helper.
                    e.retried = true;
                    e.deadline_ms = now.mono_ms + LOCK_CONFIRM_MS;
                    let reason = e.reason;
                    host.stop_session_helper();
                    host.start_session_helper();
                    host.to_session(ToSession::End(reason));
                }
            }
            _ => {}
        }
    }

    fn tick_live(&mut self, now: Now, host: &mut impl Host) {
        let Some(s) = &mut self.session else { return };
        let t = now.mono_ms;
        let end = if t >= s.ends_ms {
            Some(EndReason::Time)
        } else if t >= s.last_input_ms + IDLE_MS {
            Some(EndReason::Idle)
        } else if t >= s.last_auth_ms + SILENCE_MS {
            Some(EndReason::Silence)
        } else if self
            .no_owner_since_ms
            .is_some_and(|since| t >= since + NO_OWNER_MS)
        {
            Some(EndReason::Fault)
        } else {
            None
        };
        if let Some(reason) = end {
            if reason == EndReason::Fault {
                self.audit(now, host, Event::Fault(FaultWord::Screen));
            }
            return self.end_session(now, reason, host);
        }
        let mut notices = Vec::new();
        if !s.ends_noticed && t + ENDS_NOTICE_MS >= s.ends_ms {
            s.ends_noticed = true;
            notices.push(Notice::EndsIn((s.ends_ms - t).div_ceil(1000)));
        }
        if !s.idle_noticed && t + IDLE_NOTICE_MS >= s.last_input_ms + IDLE_MS {
            s.idle_noticed = true;
            notices.push(Notice::IdleIn(
                (s.last_input_ms + IDLE_MS - t).div_ceil(1000),
            ));
        }
        let recheck = t >= s.next_recheck_ms;
        if recheck {
            s.next_recheck_ms = t + RECHECK_MS;
        }
        let conn = s.conn;
        if let Some(conn) = conn {
            for n in notices {
                self.send_auth(conn, &AuthS2c::Notice(n), host);
            }
        }
        if recheck {
            self.recheck(now, host);
        }
    }

    /// Step 7 of section 6.9 again, every 60 s: Tailscale must still vouch for the device.
    fn recheck(&mut self, now: Now, host: &mut impl Host) {
        let Some(s) = &self.session else { return };
        let Some(conn) = s.conn else { return };
        let addr = self.conns.get(&conn).and_then(|c| c.addr);
        host.tailnet();
        let whois = addr.and_then(|a| host.whois(a));
        let ok = match (&self.me, &whois) {
            (Some(me), Some(peer)) => {
                tailnet::check_connection(
                    addr,
                    &self.allowlist,
                    Some(peer),
                    me,
                    &self.devices,
                    false,
                )
                .is_ok()
                    && peer.stable_id == s.stable_id
            }
            _ => false,
        };
        if !ok {
            return self.end_session(now, EndReason::Device, host);
        }
        let path = whois.map_or(Path::Unknown, |p| p.path);
        let s = self.session.as_mut().expect("checked");
        if path != s.path {
            s.path = path;
            host.to_session(ToSession::Path(path as u8));
            self.send_auth(conn, &AuthS2c::Notice(Notice::PathChanged(path)), host);
        }
    }
}

#[cfg(test)]
mod tests;
