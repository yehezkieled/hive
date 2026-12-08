//! The supervisor against a fake Windows and a scripted client that signs off with the real
//! key schedule and sealing. The passkey check is a stand-in that accepts an assertion
//! whose `client_data_json` is exactly the challenge it was asked about, so every test also
//! shows which challenge the supervisor bound the passkey to.

use std::net::{Ipv4Addr, SocketAddrV4};

use hive_desktop_audit::{
    ArmResult, CheckWord, DeviceCheckResult, Event, FaultWord, LockResult, Role, SignOffResult,
};
use hive_desktop_keys::{self as keys, Ephemeral, IdentityKey, Transcript};
use hive_desktop_pipe::console::{EnrolState, Outcome, Reply, Request};
use hive_desktop_pipe::net::{Bad, FromNet, RawAssertion, SealedFrame, ToNet};
use hive_desktop_pipe::session::{FromSession, Tiles, ToSession};
use hive_desktop_seal::ClientChannels;
use hive_desktop_wire::Channel;
use hive_desktop_wire::msg::{
    AuthC2s, AuthS2c, CtlS2c, Desktop, EndReason, Notice, Path, Purpose, Ready, TileOutcome,
};
use hive_desktop_wire::signoff::{Assertion, FromAgent, Hello, Intent, RefuseReason};

use super::*;
use crate::files::{DeviceRecord, Settings};
use crate::tailnet::{Peer, Status};

const ORIGIN: &str = "https://desk.example.ts.net:8446";
const PAIRING: [u8; 32] = [9; 32];
const SECOND: u64 = 1000;
const MINUTE: u64 = 60 * SECOND;

// ---- the fake Windows ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Did {
    StartNet,
    StopNet,
    Net(ToNet),
    StartSession,
    StopSession,
    Session(ToSession),
    Filters(Vec<Ipv4Addr>),
    RemoveFilters,
    Status(String),
    Audit(Event),
    SaveDevices(usize),
    SaveOff(bool),
}

struct Win {
    did: Vec<Did>,
    /// Every frame sent to a client, never taken: clients open them in order.
    outs: Vec<(u32, Channel, Vec<u8>)>,
    tailnet: Option<Status>,
    /// What `tailnet()` last returned when it read one: whois takes the path from it,
    /// as on Windows.
    last_status: Option<Status>,
    /// Whether the status read answers; whois still does when it does not.
    status_ok: bool,
    filters_ok: bool,
    net_ok: bool,
    session_ok: bool,
    save_ok: bool,
    off_ok: bool,
    audit_ok: bool,
}

fn peer(id: &str, addr: [u8; 4]) -> Peer {
    Peer {
        stable_id: id.into(),
        user_id: 1,
        tagged: false,
        shared_in: false,
        addr: Ipv4Addr::from(addr),
        name: format!("{id}.tail1234.ts.net"),
        owner: "captain@example.com".into(),
        path: Path::Direct,
    }
}

const IPAD: [u8; 4] = [100, 64, 0, 2];
const PHONE: [u8; 4] = [100, 64, 0, 3];

impl Win {
    fn new() -> Win {
        Win {
            did: Vec::new(),
            outs: Vec::new(),
            tailnet: Some(Status {
                connected: true,
                self_node: peer("pc", [100, 64, 0, 1]),
                peers: vec![peer("ipad", IPAD), peer("phone", PHONE)],
            }),
            last_status: None,
            status_ok: true,
            filters_ok: true,
            net_ok: true,
            session_ok: true,
            save_ok: true,
            off_ok: true,
            audit_ok: true,
        }
    }

    fn take(&mut self) -> Vec<Did> {
        std::mem::take(&mut self.did)
    }

    fn audits(&self) -> Vec<Event> {
        self.did
            .iter()
            .filter_map(|d| match d {
                Did::Audit(e) => Some(e.clone()),
                _ => None,
            })
            .collect()
    }

    fn status(&self) -> String {
        self.did
            .iter()
            .rev()
            .find_map(|d| match d {
                Did::Status(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn to_net(&self) -> Vec<ToNet> {
        self.did
            .iter()
            .filter_map(|d| match d {
                Did::Net(r) => Some(r.clone()),
                _ => None,
            })
            .collect()
    }

    fn to_session(&self) -> Vec<ToSession> {
        self.did
            .iter()
            .filter_map(|d| match d {
                Did::Session(r) => Some(r.clone()),
                _ => None,
            })
            .collect()
    }
}

impl Host for Win {
    fn start_net_helper(&mut self) -> bool {
        self.did.push(Did::StartNet);
        self.net_ok
    }
    fn stop_net_helper(&mut self) {
        self.did.push(Did::StopNet);
    }
    fn to_net(&mut self, record: ToNet) {
        if let ToNet::Out {
            conn,
            channel,
            bytes,
        } = &record
            && bytes[0] == 0
        {
            self.outs.push((*conn, *channel, bytes.clone()));
        }
        self.did.push(Did::Net(record));
    }
    fn start_session_helper(&mut self) -> bool {
        self.did.push(Did::StartSession);
        self.session_ok
    }
    fn stop_session_helper(&mut self) {
        self.did.push(Did::StopSession);
    }
    fn to_session(&mut self, record: ToSession) {
        self.did.push(Did::Session(record));
    }
    fn install_filters(&mut self, _port: u16, allowlist: &[Ipv4Addr]) -> bool {
        self.did.push(Did::Filters(allowlist.to_vec()));
        self.filters_ok
    }
    fn remove_filters(&mut self) {
        self.did.push(Did::RemoveFilters);
    }
    fn tailnet(&mut self) -> Option<Status> {
        if !self.status_ok {
            return None;
        }
        if self.tailnet.is_some() {
            self.last_status.clone_from(&self.tailnet);
        }
        self.tailnet.clone()
    }
    fn whois(&mut self, addr: Ipv4Addr) -> Option<Peer> {
        let s = self.tailnet.as_ref()?;
        let mut peer = s.peers.iter().find(|p| p.addr == addr).cloned()?;
        peer.path = self
            .last_status
            .as_ref()
            .and_then(|l| l.peers.iter().find(|p| p.stable_id == peer.stable_id))
            .map_or(Path::Unknown, |p| p.path);
        Some(peer)
    }
    fn write_status(&mut self, json: &str) {
        self.did.push(Did::Status(json.to_string()));
    }
    fn audit(&mut self, _unix_ms: u64, event: &Event) -> bool {
        if self.audit_ok {
            self.did.push(Did::Audit(event.clone()));
        }
        self.audit_ok
    }
    fn save_devices(&mut self, devices: &[DeviceRecord]) -> bool {
        self.did.push(Did::SaveDevices(devices.len()));
        self.save_ok
    }
    fn save_off(&mut self, off: bool) -> bool {
        self.did.push(Did::SaveOff(off));
        self.off_ok
    }
}

/// Accepts an assertion that names the credential and carries the exact challenge.
struct Stand;

impl PasskeyCheck for Stand {
    fn check(
        &self,
        credential: &Credential,
        challenge: &[u8; 32],
        assertion: &RawAssertion,
        origin: &str,
        rp_id: &str,
    ) -> Result<u32, CheckWord> {
        assert_eq!((origin, rp_id), (ORIGIN, "desk.example.ts.net"));
        assert_eq!(credential.id, assertion.credential_id);
        if assertion.client_data_json != challenge {
            return Err(CheckWord::ClientData);
        }
        Ok(credential.counter + 1)
    }
}

// ---- the scripted client -------------------------------------------------------------

fn point(seed: u8) -> [u8; 65] {
    use p256::elliptic_curve::sec1::ToSec1Point;
    let k = p256::SecretKey::from_slice(&[seed; 32]).unwrap();
    let mut out = [0; 65];
    out.copy_from_slice(k.public_key().to_sec1_point(false).as_bytes());
    out
}

fn device(label: &str, id: &str, cred: u8) -> DeviceRecord {
    DeviceRecord {
        label: label.into(),
        stable_id: id.into(),
        credential_id: vec![cred; 16],
        public: point(cred),
        counter: 5,
        enrolled_s: 1_796_000_000,
    }
}

/// A DER signature: the stand-in check never reads it, but it must parse.
fn der() -> Vec<u8> {
    let mut d = vec![0x30, 0x44, 0x02, 0x20];
    d.extend([1; 32]);
    d.extend([0x02, 0x20]);
    d.extend([1; 32]);
    d
}

struct Client {
    conn: u32,
    eph: Option<Ephemeral>,
    hello: Hello,
    th: [u8; 32],
    channels: Option<ClientChannels>,
    /// How far into the agent's frames this client has read.
    read: usize,
}

impl Client {
    fn new(conn: u32, intent: Intent) -> Client {
        let eph = Ephemeral::generate().unwrap();
        let hello = Hello {
            intent,
            client_nonce: keys::random().unwrap(),
            client_eph: eph.public(),
        };
        Client {
            conn,
            eph: Some(eph),
            hello,
            th: [0; 32],
            channels: None,
            read: 0,
        }
    }

    fn assertion(&self, cred: u8, challenge: &[u8; 32]) -> RawAssertion {
        RawAssertion {
            credential_id: vec![cred; 16],
            authenticator_data: vec![0; 37],
            client_data_json: challenge.to_vec(),
            signature: [1; 64],
        }
    }
}

struct World {
    t: Now,
    win: Win,
    sup: Supervisor<Stand>,
    identity: [u8; 65],
}

fn settings() -> Settings {
    Settings {
        origin: ORIGIN.into(),
        rp_id: "desk.example.ts.net".into(),
        port: 48446,
        desk: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8480),
        owner_sid: "S-1-5-21-1004336348-1177238915-682003330-1001".into(),
        tiles: Tiles::default(),
    }
}

impl World {
    fn new() -> World {
        World::with(vec![device("iPad", "ipad", 0xA1)], false, false)
    }

    fn with(devices: Vec<DeviceRecord>, off: bool, locked: bool) -> World {
        World::on(Win::new(), devices, off, locked)
    }

    fn on(win: Win, devices: Vec<DeviceRecord>, off: bool, locked: bool) -> World {
        World::boot(win, devices, off, locked, true)
    }

    fn boot(
        mut win: Win,
        devices: Vec<DeviceRecord>,
        off: bool,
        locked: bool,
        console: bool,
    ) -> World {
        let t = Now {
            mono_ms: 10 * MINUTE,
            unix_ms: 1_796_600_000_000,
        };
        let identity = IdentityKey::generate().unwrap();
        let public = identity.public();
        let sup = Supervisor::new(
            t,
            Boot {
                settings: settings(),
                identity,
                pairing: PAIRING,
                passkeys: Stand,
                devices,
                off,
                locked,
                console,
                version: "0.1.0",
            },
            &mut win,
        );
        World {
            t,
            win,
            sup,
            identity: public,
        }
    }

    fn later(&mut self, ms: u64) {
        self.t.mono_ms += ms;
        self.t.unix_ms += ms;
        self.sup.tick(self.t, &mut self.win);
    }

    fn arm(&mut self) {
        self.sup.control(self.t, 200, &mut self.win);
    }

    fn net(&mut self, record: FromNet) {
        self.sup.from_net(self.t, record, &mut self.win);
    }

    fn helper(&mut self, record: FromSession) {
        self.sup.from_session(self.t, record, &mut self.win);
    }

    fn console(&mut self, request: Request) -> Reply {
        self.sup.console(self.t, request, true, &mut self.win)
    }

    /// A raised console in another session than the one that owns the PC's screen.
    fn console_elsewhere(&mut self, request: Request) -> Reply {
        self.sup.console(self.t, request, false, &mut self.win)
    }

    /// The unsealed messages sent to a connection since the last take.
    fn plain_to(&self, conn: u32) -> Vec<FromAgent> {
        self.win
            .to_net()
            .into_iter()
            .filter_map(|r| match r {
                ToNet::Out {
                    conn: c,
                    channel: Channel::Auth,
                    bytes,
                } if c == conn && bytes[0] != 0 => Some(FromAgent::decode(&bytes).unwrap()),
                _ => None,
            })
            .collect()
    }

    /// The sealed `auth` messages to a client it has not read yet, opened in order.
    fn auth_to(&self, client: &mut Client) -> Vec<AuthS2c> {
        let mut out = Vec::new();
        for (conn, channel, bytes) in &self.win.outs[client.read..] {
            if *conn != client.conn {
                continue;
            }
            let ch = client.channels.as_mut().unwrap();
            let m = ch.open(*channel, bytes).unwrap();
            if *channel == Channel::Auth {
                out.push(AuthS2c::decode(&m).unwrap());
            }
        }
        client.read = self.win.outs.len();
        out
    }

    /// Time passes with the client keeping alive, and with input when `input`.
    fn pass(&mut self, client: &mut Client, ms: u64, input: bool) {
        let mut left = ms;
        while left > 0 {
            let step = left.min(5 * SECOND);
            self.later(step);
            left -= step;
            if self.sup.state() != State::Live {
                return;
            }
            self.auth(client, AuthC2s::Keepalive);
            if input {
                self.helper(FromSession::Activity);
            }
        }
    }

    fn peer_up(&mut self, conn: u32, addr: [u8; 4]) {
        self.net(FromNet::PeerUp {
            conn,
            addr: Ipv4Addr::from(addr),
            port: 50_000,
        });
    }

    /// Sends `HELLO` and, when a challenge comes, checks the identity signature (6.4
    /// step 5) and keeps the transcript hash.
    fn hello(&mut self, client: &mut Client) -> Option<RefuseReason> {
        self.win.take();
        let hello = client.hello.encode().try_into().unwrap();
        self.net(FromNet::Hello {
            conn: client.conn,
            hello,
        });
        match self.plain_to(client.conn).pop()? {
            FromAgent::Challenge(c) => {
                let t = Transcript::new(
                    client.hello.intent,
                    &client.hello.client_nonce,
                    &client.hello.client_eph,
                    &c.server_nonce,
                    &c.server_eph,
                    &self.identity,
                    ORIGIN,
                );
                assert!(keys::verify_identity(&self.identity, &t, &c.identity_sig));
                client.th = t.hash();
                let keys = client
                    .eph
                    .take()
                    .unwrap()
                    .agree(&c.server_eph, &client.th)
                    .unwrap();
                client.channels = Some(ClientChannels::new(keys));
                client.read = self.win.outs.len();
                None
            }
            FromAgent::Refuse(r) => Some(r),
            other => panic!("{other:?}"),
        }
    }

    fn assert(&mut self, client: &mut Client, cred: u8) {
        self.win.take();
        let assertion = client.assertion(cred, &client.th);
        self.net(FromNet::Assert {
            conn: client.conn,
            assertion,
        });
    }

    /// A whole sign-off from a new connection; returns the client, signed off.
    fn sign_off(&mut self, conn: u32, addr: [u8; 4], intent: Intent, cred: u8) -> Client {
        let mut c = Client::new(conn, intent);
        self.peer_up(conn, addr);
        assert_eq!(self.hello(&mut c), None);
        self.assert(&mut c, cred);
        c
    }

    fn open(&mut self) -> Client {
        self.arm();
        let mut c = self.sign_off(1, IPAD, Intent::Open, 0xA1);
        let ready = self.auth_to(&mut c);
        assert!(matches!(ready[..], [AuthS2c::Ready(_)]), "{ready:?}");
        assert_eq!(self.sup.state(), State::Live);
        self.helper(FromSession::Ready);
        c
    }

    fn send(&mut self, client: &mut Client, channel: Channel, message: &[u8]) {
        let frame = client
            .channels
            .as_mut()
            .unwrap()
            .seal(channel, message)
            .unwrap();
        self.net(FromNet::Sealed {
            conn: client.conn,
            channel,
            frame: SealedFrame::from_bytes(&frame).unwrap(),
        });
    }

    fn auth(&mut self, client: &mut Client, m: AuthC2s) {
        self.send(client, Channel::Auth, &m.encode().unwrap());
    }

    fn ended(&self) -> Option<(EndReason, LockResult)> {
        self.win.audits().into_iter().find_map(|e| match e {
            Event::SessionEnd { reason, lock, .. } => Some((reason, lock)),
            _ => None,
        })
    }
}

fn ready(messages: &[AuthS2c]) -> &Ready {
    messages
        .iter()
        .find_map(|m| match m {
            AuthS2c::Ready(r) => Some(r),
            _ => None,
        })
        .expect("READY")
}

// ---- service start, arming, control codes (4.1, 4.2) ---------------------------------

#[test]
fn service_start_clears_old_filters_and_says_idle() {
    let w = World::new();
    assert_eq!(w.win.did[0], Did::RemoveFilters);
    assert_eq!(w.win.audits(), [Event::ServiceStart]);
    assert!(w.win.status().contains("\"state\":\"idle\""));
    let off = World::with(vec![], true, false);
    assert!(off.win.status().contains("\"state\":\"off\""));
}

#[test]
fn arming_installs_filters_for_enrolled_devices_then_starts_the_net_helper() {
    let mut w = World::new();
    w.win.take();
    w.arm();
    let did = w.win.take();
    let filters = did
        .iter()
        .position(|d| *d == Did::Filters(vec![IPAD.into()]));
    let start = did.iter().position(|d| *d == Did::StartNet);
    assert!(
        filters.unwrap() < start.unwrap(),
        "filters before the helper: {did:?}"
    );
    assert!(did.contains(&Did::Net(ToNet::Start {
        tailnet: Ipv4Addr::new(100, 64, 0, 1),
        port: 48446,
        desk: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8480),
        allowlist: vec![IPAD.into()],
    })));
    assert!(did.contains(&Did::Audit(Event::Arm(ArmResult::Armed))));
    // S1: nothing touches the screen until a sign-off.
    assert!(!did.contains(&Did::StartSession));
    assert_eq!(w.sup.state(), State::Armed);
}

#[test]
fn only_code_200_arms_and_other_user_codes_are_logged() {
    let mut w = World::new();
    w.win.take();
    w.sup.control(w.t, 129, &mut w.win);
    w.sup.control(w.t, 255, &mut w.win);
    w.sup.control(w.t, 1, &mut w.win);
    w.sup.control(w.t, 256, &mut w.win);
    assert_eq!(
        w.win.audits(),
        [
            Event::ControlIgnored { code: 129 },
            Event::ControlIgnored { code: 255 }
        ]
    );
    assert_eq!(w.sup.state(), State::Idle);
}

#[test]
fn arming_is_limited_to_12_in_15_minutes_and_the_limit_is_logged_once() {
    let mut w = World::new();
    // Arms that fault still count.
    w.win.tailnet = None;
    for _ in 0..12 {
        w.arm();
        assert_eq!(w.sup.state(), State::Fault);
        w.later(SECOND);
    }
    w.win = Win::new();
    w.arm();
    w.arm();
    assert_eq!(w.sup.state(), State::Fault);
    assert_eq!(w.win.audits(), [Event::Arm(ArmResult::IgnoredLimit)]);
    // 15 minutes after the first arm, arming works again.
    w.later(15 * MINUTE - 12 * SECOND);
    w.arm();
    assert_eq!(w.sup.state(), State::Armed);
}

#[test]
fn the_arm_window_closes_after_120_seconds() {
    let mut w = World::new();
    w.arm();
    w.later(119 * SECOND);
    assert_eq!(w.sup.state(), State::Armed);
    w.win.take();
    w.later(SECOND);
    assert_eq!(w.sup.state(), State::Idle);
    let did = w.win.take();
    assert_eq!(&did[..2], [Did::StopNet, Did::RemoveFilters]);
    assert!(did.contains(&Did::Audit(Event::Disarm)));
}

#[test]
fn arming_faults_safely_and_leaves_no_filter() {
    for (setup, word) in [
        (
            (|w: &mut Win| w.tailnet = None) as fn(&mut Win),
            FaultWord::Tailscale,
        ),
        (
            |w: &mut Win| w.tailnet.as_mut().unwrap().connected = false,
            FaultWord::Tailscale,
        ),
        (
            |w: &mut Win| w.tailnet.as_mut().unwrap().peers.clear(),
            FaultWord::NoDevice,
        ),
        (|w: &mut Win| w.filters_ok = false, FaultWord::Port),
        (|w: &mut Win| w.net_ok = false, FaultWord::Helper),
    ] {
        let mut w = World::new();
        setup(&mut w.win);
        w.win.take();
        w.arm();
        assert_eq!(w.sup.state(), State::Fault);
        let did = w.win.take();
        assert!(did.contains(&Did::Audit(Event::Fault(word))), "{word:?}");
        if did.iter().any(|d| matches!(d, Did::Filters(_))) {
            assert!(did.contains(&Did::RemoveFilters), "{word:?}");
        }
        let status = w.win.status();
        let status = if status.is_empty() {
            did.iter()
                .rev()
                .find_map(|d| match d {
                    Did::Status(s) => Some(s.clone()),
                    _ => None,
                })
                .unwrap()
        } else {
            status
        };
        assert!(status.contains(&format!("\"fault\":\"{}\"", word.word())));
        // The next arm tries again.
        w.win = Win::new();
        w.arm();
        assert_eq!(w.sup.state(), State::Armed);
    }
}

#[test]
fn off_ignores_arming_and_only_the_raised_console_turns_it_on() {
    let mut w = World::with(vec![device("iPad", "ipad", 0xA1)], true, false);
    w.win.take();
    w.arm();
    assert_eq!(w.sup.state(), State::Off);
    assert_eq!(w.win.audits(), [Event::Arm(ArmResult::IgnoredOff)]);
    assert_eq!(w.console(Request::Off), Reply::Outcome(Outcome::Already));
    assert_eq!(w.console(Request::On), Reply::Outcome(Outcome::Done));
    assert_eq!(w.sup.state(), State::Idle);
    assert!(w.win.did.contains(&Did::SaveOff(false)));
    assert_eq!(w.console(Request::On), Reply::Outcome(Outcome::Already));
}

#[test]
fn without_the_console_pipe_the_agent_faults_and_cannot_be_armed() {
    let devices = vec![device("iPad", "ipad", 0xA1)];
    let mut w = World::boot(Win::new(), devices.clone(), false, false, false);
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"settings\""));
    assert!(w.win.audits().contains(&Event::Fault(FaultWord::Settings)));
    w.win.take();
    for _ in 0..3 {
        w.arm();
        w.later(SECOND);
    }
    assert_eq!(w.sup.state(), State::Fault);
    let did = w.win.take();
    assert!(!did.iter().any(|d| matches!(
        d,
        Did::Filters(_) | Did::StartNet | Did::StartSession | Did::Net(_)
    )));

    // An agent that was turned off stays off, and still ignores every arm.
    let mut w = World::boot(Win::new(), devices, true, false, false);
    assert_eq!(w.sup.state(), State::Off);
    w.arm();
    assert_eq!(w.sup.state(), State::Off);
}

#[test]
fn off_on_and_enrolment_are_refused_from_a_console_that_is_not_at_the_pc() {
    let mut w = World::with(
        vec![device("iPad", "ipad", 0xA1), device("Phone", "phone", 0xB2)],
        false,
        false,
    );
    w.win.take();
    let refused = Reply::Outcome(Outcome::State);
    assert_eq!(w.console_elsewhere(Request::Enrol), refused);
    assert_eq!(w.console_elsewhere(Request::Off), refused);
    assert_eq!(w.sup.state(), State::Idle);
    assert_eq!(w.win.take(), []);

    // An enrolment opened at the PC cannot be answered from elsewhere.
    assert_eq!(w.console(Request::Enrol), Reply::Outcome(Outcome::Done));
    let mut c = Client::new(1, Intent::Enrol);
    w.peer_up(1, PHONE);
    assert_eq!(w.hello(&mut c), None);
    w.assert(&mut c, 0xB2);
    let Reply::Enrol(EnrolState::Pending(p)) = w.console_elsewhere(Request::EnrolPoll) else {
        panic!()
    };
    for typed in [p.code, "no".into()] {
        assert_eq!(w.console_elsewhere(Request::EnrolAnswer(typed)), refused);
    }
    assert_eq!(w.sup.state(), State::Enrol);
    assert_eq!(w.sup.devices().len(), 2);
    assert_eq!(
        w.console(Request::EnrolAnswer("no".into())),
        Reply::Outcome(Outcome::Done)
    );

    // Listing and removing access is allowed from any raised console.
    assert!(matches!(
        w.console_elsewhere(Request::Devices),
        Reply::Devices(rows) if rows.len() == 2
    ));
    assert_eq!(
        w.console_elsewhere(Request::Revoke(2)),
        Reply::Outcome(Outcome::Done)
    );
    assert_eq!(w.sup.devices().len(), 1);

    // `on` too is for the PC's own console only.
    assert_eq!(w.console(Request::Off), Reply::Outcome(Outcome::Done));
    assert_eq!(w.console_elsewhere(Request::On), refused);
    assert_eq!(w.sup.state(), State::Off);
}

// ---- what the net helper can make the supervisor keep or write (10.4) ----------------

#[test]
fn a_third_connection_is_a_net_helper_fault() {
    let mut w = World::new();
    w.arm();
    w.peer_up(1, IPAD);
    w.peer_up(2, IPAD);
    // The same number again takes no new place.
    w.peer_up(2, IPAD);
    w.win.take();
    w.peer_up(3, IPAD);
    let did = w.win.take();
    let stopped = did.iter().position(|d| *d == Did::StopNet).unwrap();
    let started = did.iter().position(|d| *d == Did::StartNet).unwrap();
    assert!(stopped < started);
    assert_eq!(w.sup.state(), State::Armed);
    // The connections of the helper that was stopped are forgotten.
    let mut c = Client::new(1, Intent::Open);
    assert_eq!(w.hello(&mut c), Some(RefuseReason::NotNow));

    // A helper that keeps doing it is not started a fourth time (4.6).
    for round in 0..3 {
        for conn in 1..=3 {
            w.peer_up(conn, IPAD);
        }
        let more = round < 2;
        assert_eq!(w.sup.state() == State::Armed, more, "round {round}");
    }
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"helper\""));
}

#[test]
fn a_third_connection_during_a_session_restarts_the_net_helper() {
    let mut w = World::new();
    let _c = w.open();
    w.peer_up(7, IPAD);
    w.win.take();
    w.peer_up(8, IPAD);
    assert_eq!(w.sup.state(), State::Live);
    assert!(w.win.to_session().contains(&ToSession::Detached));
    assert!(w.win.audits().iter().any(|e| matches!(
        e,
        Event::HelperRestart {
            role: Role::Net,
            started: true,
            ..
        }
    )));
}

#[test]
fn refused_sign_offs_are_logged_at_most_20_times_a_minute() {
    let mut w = World::new();
    w.arm();
    w.win.take();
    let refusals = |w: &World| {
        w.win
            .audits()
            .iter()
            .filter(|e| matches!(e, Event::SignOff { .. }))
            .count()
    };
    // Records for connections the supervisor was never told of, and for one it knows.
    for conn in 0..500u32 {
        let c = Client::new(1000 + conn, Intent::Open);
        w.net(FromNet::Hello {
            conn: c.conn,
            hello: c.hello.encode().try_into().unwrap(),
        });
        w.net(FromNet::Bad {
            conn: 1000 + conn,
            channel: Channel::Auth,
            why: Bad::Malformed,
        });
        w.net(FromNet::Assert {
            conn: 1000 + conn,
            assertion: c.assertion(0xA1, &[0; 32]),
        });
        w.peer_up(1, IPAD);
        w.net(FromNet::Bad {
            conn: 1,
            channel: Channel::Auth,
            why: Bad::Malformed,
        });
    }
    assert_eq!(refusals(&w), 20);
    // Each was still refused and dropped.
    let drops = w
        .win
        .to_net()
        .iter()
        .filter(|r| matches!(r, ToNet::PeerDrop(_)))
        .count();
    assert_eq!(drops, 2000);
    assert_eq!(w.sup.state(), State::Armed);

    // A minute later refusals are logged again.
    w.win.take();
    w.later(MINUTE);
    w.net(FromNet::Bad {
        conn: 1,
        channel: Channel::Auth,
        why: Bad::Malformed,
    });
    assert_eq!(refusals(&w), 1);
}

// ---- the desk link (10.4) ------------------------------------------------------------

#[test]
fn the_desk_link_is_proved_with_the_pairing_key() {
    let mut w = World::new();
    w.arm();
    w.win.take();
    let desk_nonce = [3; 32];
    w.net(FromNet::LinkNonce(desk_nonce));
    let Some(ToNet::LinkProof { agent_nonce, proof }) = w.win.to_net().pop() else {
        panic!()
    };
    assert_eq!(proof, keys::link_proof(&PAIRING, &desk_nonce, &agent_nonce));
    let ack = keys::link_ack(&PAIRING, &desk_nonce, &agent_nonce);
    w.win.take();
    w.net(FromNet::LinkAck(ack));
    assert_eq!(w.win.to_net(), [ToNet::LinkAckResult(true)]);
    // A wrong ack, or an ack with no proof before it, fails.
    w.net(FromNet::LinkNonce(desk_nonce));
    w.win.take();
    w.net(FromNet::LinkAck([0; 32]));
    w.net(FromNet::LinkAck(ack));
    assert_eq!(
        w.win.to_net(),
        [ToNet::LinkAckResult(false), ToNet::LinkAckResult(false)]
    );
}

// ---- sign-off (6.4 to 6.6, 6.9) ------------------------------------------------------

#[test]
fn a_sign_off_opens_a_session_and_only_then_starts_the_session_helper() {
    let mut w = World::new();
    w.arm();
    let mut c = Client::new(1, Intent::Open);
    w.peer_up(1, IPAD);
    assert_eq!(w.hello(&mut c), None);
    assert!(!w.win.did.contains(&Did::StartSession));
    assert!(w.win.audits().contains(&Event::DeviceCheck {
        result: DeviceCheckResult::Ok,
        device: device_ref("iPad"),
    }));
    w.assert(&mut c, 0xA1);
    let msgs = w.auth_to(&mut c);
    let r = ready(&msgs);
    assert!(!r.came_back);
    assert_eq!(r.label, "iPad");
    assert_eq!(r.ends_ms, w.t.unix_ms + SESSION_MS);
    assert_eq!(r.secure_until_ms, w.t.unix_ms + SECURE_MS);
    assert!(w.win.did.contains(&Did::StartSession));
    assert!(w.win.to_net().contains(&ToNet::PeerOk(1)));
    assert!(matches!(
        w.win.to_session()[0],
        ToSession::Start(ref s) if s.first_gen == 1
    ));
    assert!(
        w.win.did.contains(&Did::SaveDevices(1)),
        "the counter is kept"
    );
    assert_eq!(w.sup.devices()[0].counter, 6);
    let status = w.win.status();
    assert!(status.contains("\"state\":\"live\""));
    assert!(!status.contains("iPad") && !status.contains("ipad"));
    assert!(
        w.win
            .audits()
            .iter()
            .any(|e| matches!(e, Event::SessionStart { .. }))
    );
    // The session helper is told the client is there once it is ready.
    w.win.take();
    w.helper(FromSession::Ready);
    assert_eq!(w.win.to_session(), [ToSession::Attached]);
}

#[test]
fn a_wrong_passkey_is_refused_and_the_challenge_is_used_up() {
    let mut w = World::new();
    w.arm();
    let mut c = Client::new(1, Intent::Open);
    w.peer_up(1, IPAD);
    w.hello(&mut c);
    // Another credential: check 1.
    w.assert(&mut c, 0xB2);
    assert_eq!(w.plain_to(1), [FromAgent::Refuse(RefuseReason::Refused)]);
    assert!(w.win.to_net().contains(&ToNet::PeerDrop(1)));
    assert!(w.win.audits().contains(&Event::SignOff {
        intent: Intent::Open as u8,
        result: SignOffResult::Check(CheckWord::Credential),
        device: device_ref("iPad"),
    }));
    // The right passkey now finds no challenge.
    w.assert(&mut c, 0xA1);
    assert_eq!(w.plain_to(1), [FromAgent::Refuse(RefuseReason::Refused)]);
    assert_eq!(w.sup.state(), State::Armed);
    // An assertion over another challenge fails the stand-in's check.
    let mut c = Client::new(2, Intent::Open);
    w.peer_up(2, IPAD);
    w.hello(&mut c);
    w.win.take();
    let assertion = c.assertion(0xA1, &[0; 32]);
    w.net(FromNet::Assert { conn: 2, assertion });
    assert!(w.win.audits().contains(&Event::SignOff {
        intent: Intent::Open as u8,
        result: SignOffResult::Check(CheckWord::ClientData),
        device: device_ref("iPad"),
    }));
}

#[test]
fn a_challenge_lapses_after_60_seconds() {
    let mut w = World::new();
    w.arm();
    let mut c = Client::new(1, Intent::Open);
    w.peer_up(1, IPAD);
    w.hello(&mut c);
    w.later(60 * SECOND);
    w.assert(&mut c, 0xA1);
    assert_eq!(w.plain_to(1), [FromAgent::Refuse(RefuseReason::Refused)]);
    assert_eq!(w.sup.state(), State::Armed);
}

#[test]
fn hellos_are_limited_per_connection_and_per_arm_window() {
    let mut w = World::new();
    w.arm();
    let mut c = Client::new(1, Intent::Open);
    w.peer_up(1, IPAD);
    assert_eq!(w.hello(&mut c), None);
    // A second HELLO on the same connection.
    let mut again = Client::new(1, Intent::Open);
    assert_eq!(w.hello(&mut again), Some(RefuseReason::NotNow));
    // Two more connections use up the three; the fourth is refused.
    for conn in 2..=3 {
        let mut c = Client::new(conn, Intent::Open);
        w.peer_up(conn, IPAD);
        w.later(61 * SECOND / 2);
        assert_eq!(w.hello(&mut c), None, "conn {conn}");
    }
    let mut c = Client::new(4, Intent::Open);
    w.net(FromNet::PeerDown { conn: 2 });
    w.peer_up(4, IPAD);
    assert_eq!(w.hello(&mut c), Some(RefuseReason::NotNow));
    assert!(w.win.audits().iter().any(|e| matches!(
        e,
        Event::SignOff {
            result: SignOffResult::Tries,
            ..
        }
    )));
}

#[test]
fn the_device_check_refuses_strangers_and_other_owners() {
    let mut w = World::new();
    w.win.tailnet.as_mut().unwrap().peers[0].user_id = 2;
    w.win
        .tailnet
        .as_mut()
        .unwrap()
        .peers
        .push(peer("ipad2", IPAD));
    w.win.tailnet.as_mut().unwrap().peers[2].stable_id = "ipad".into();
    w.arm();
    // Whois for the address names a node of another user.
    let mut c = Client::new(1, Intent::Open);
    w.peer_up(1, IPAD);
    assert_eq!(w.hello(&mut c), Some(RefuseReason::Refused));
    assert!(w.win.audits().contains(&Event::DeviceCheck {
        result: DeviceCheckResult::Owner,
        device: device_ref("iPad"),
    }));
    // An address that is not on the allowlist.
    let mut c = Client::new(2, Intent::Open);
    w.peer_up(2, PHONE);
    assert_eq!(w.hello(&mut c), Some(RefuseReason::Refused));
    assert!(w.win.audits().contains(&Event::DeviceCheck {
        result: DeviceCheckResult::Allowlist,
        device: DeviceRef::Unknown,
    }));
}

#[test]
fn intents_that_do_not_fit_the_state_are_refused() {
    let mut w = World::new();
    w.arm();
    let mut c = Client::new(1, Intent::Enrol);
    w.peer_up(1, IPAD);
    assert_eq!(w.hello(&mut c), Some(RefuseReason::EnrolClosed));
    // A HELLO of another version.
    let mut bytes = Client::new(2, Intent::Open).hello.encode();
    bytes[1] ^= 0xFF;
    w.peer_up(2, IPAD);
    w.win.take();
    w.net(FromNet::Hello {
        conn: 2,
        hello: bytes.try_into().unwrap(),
    });
    let refused = w.plain_to(2);
    assert!(
        matches!(
            refused[..],
            [FromAgent::Refuse(
                RefuseReason::Version | RefuseReason::Refused
            )]
        ),
        "{refused:?}"
    );
}

#[test]
fn early_frames_on_ctl_and_ptr_drop_the_connection_after_16() {
    let mut w = World::new();
    w.arm();
    w.peer_up(1, IPAD);
    w.win.take();
    let frame = SealedFrame {
        counter: 1,
        ciphertext: vec![0; 8],
        tag: [0; 16],
    };
    for _ in 0..15 {
        w.net(FromNet::Sealed {
            conn: 1,
            channel: Channel::Ptr,
            frame: frame.clone(),
        });
    }
    assert!(!w.win.to_net().contains(&ToNet::PeerDrop(1)));
    w.net(FromNet::Bad {
        conn: 1,
        channel: Channel::Ctl,
        why: Bad::Frame,
    });
    assert_eq!(w.win.to_net(), [ToNet::PeerDrop(1)]);
    // Nothing is decoded, nothing reaches a helper, no session starts.
    assert!(w.win.to_session().is_empty());
}

// ---- the live session (4.3, 7, 8.1) --------------------------------------------------

#[test]
fn input_reaches_the_session_helper_only_after_it_opens() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    w.send(&mut c, Channel::Ctl, &[0x01, 1, 2, 3]);
    w.send(&mut c, Channel::Ptr, &[0x02, 9]);
    assert_eq!(
        w.win.to_session(),
        [
            ToSession::Input {
                channel: Channel::Ctl,
                message: vec![0x01, 1, 2, 3]
            },
            ToSession::Input {
                channel: Channel::Ptr,
                message: vec![0x02, 9]
            }
        ]
    );
    // A forged ctl frame ends the session with reason 9.
    w.win.take();
    w.net(FromNet::Sealed {
        conn: 1,
        channel: Channel::Ctl,
        frame: SealedFrame {
            counter: 2,
            ciphertext: vec![0; 4],
            tag: [0; 16],
        },
    });
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Protocol))
    );
    assert_eq!(w.sup.state(), State::Ending);
}

#[test]
fn ptr_frames_that_do_not_open_end_the_session_at_100() {
    let mut w = World::new();
    let mut c = w.open();
    let junk = SealedFrame {
        counter: 1,
        ciphertext: vec![0; 4],
        tag: [0; 16],
    };
    for _ in 0..99 {
        w.net(FromNet::Sealed {
            conn: 1,
            channel: Channel::Ptr,
            frame: junk.clone(),
        });
    }
    w.send(&mut c, Channel::Ptr, &[0x02]);
    assert_eq!(w.sup.state(), State::Live);
    w.net(FromNet::Sealed {
        conn: 1,
        channel: Channel::Ptr,
        frame: junk,
    });
    assert_eq!(w.sup.state(), State::Ending);
}

#[test]
fn close_ends_in_the_order_of_section_4_4_and_waits_for_the_lock() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    w.auth(&mut c, AuthC2s::Close);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::End(EndReason::Closed)]);
    let did = w.win.take();
    let end_client = did
        .iter()
        .position(|d| matches!(d, Did::Net(ToNet::Out { .. })));
    let lock = did
        .iter()
        .position(|d| *d == Did::Session(ToSession::End(EndReason::Closed)));
    let stop_net = did.iter().position(|d| *d == Did::StopNet);
    assert!(end_client < lock && lock < stop_net, "{did:?}");
    assert_eq!(w.sup.state(), State::Ending);
    assert!(w.ended().is_none(), "the audit line waits for the lock");
    // Windows confirms the lock.
    w.sup.locked(w.t, true, &mut w.win);
    let did = w.win.take();
    let stop_session = did.iter().position(|d| *d == Did::StopSession).unwrap();
    let filters = did.iter().position(|d| *d == Did::RemoveFilters).unwrap();
    let audit = did
        .iter()
        .position(|d| matches!(d, Did::Audit(Event::SessionEnd { .. })))
        .unwrap();
    let status = did
        .iter()
        .rposition(|d| matches!(d, Did::Status(_)))
        .unwrap();
    assert!(stop_session < filters && filters < audit && audit < status);
    w.win.did = did;
    assert_eq!(w.ended(), Some((EndReason::Closed, LockResult::Confirmed)));
    assert_eq!(w.sup.state(), State::Idle);
}

#[test]
fn an_unconfirmed_lock_is_tried_once_more_then_logged() {
    let mut w = World::new();
    let mut c = w.open();
    w.auth(&mut c, AuthC2s::Close);
    w.win.take();
    w.later(5 * SECOND);
    assert_eq!(
        w.win.take(),
        [
            Did::StopSession,
            Did::StartSession,
            Did::Session(ToSession::End(EndReason::Closed))
        ]
    );
    w.later(5 * SECOND);
    assert_eq!(
        w.ended(),
        Some((EndReason::Closed, LockResult::Unconfirmed))
    );
    assert_eq!(w.sup.state(), State::Idle);
}

#[test]
fn a_pc_already_locked_ends_at_once() {
    let mut w = World::with(vec![device("iPad", "ipad", 0xA1)], false, true);
    let mut c = w.open();
    assert!(w.win.to_session().contains(&ToSession::Locked(true)));
    w.auth(&mut c, AuthC2s::Close);
    // The session helper is still told to lock: locking a locked PC changes nothing.
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Closed))
    );
    assert_eq!(w.ended(), Some((EndReason::Closed, LockResult::Confirmed)));
    assert_eq!(w.sup.state(), State::Idle);
}

#[test]
fn every_end_reason_locks() {
    type Cause = fn(&mut World, &mut Client);
    let causes: [(EndReason, Cause); 8] = [
        (EndReason::Closed, |w, c| w.auth(c, AuthC2s::Close)),
        (EndReason::Time, |w, c| w.pass(c, SESSION_MS, true)),
        (EndReason::Idle, |w, c| w.pass(c, IDLE_MS, false)),
        (EndReason::Silence, |w, _| w.later(60 * SECOND)),
        (EndReason::Off, |w, _| {
            assert_eq!(w.console(Request::Off), Reply::Outcome(Outcome::Done));
        }),
        (EndReason::Fault, |w, _| {
            w.helper(FromSession::Fault(FaultWord::Encoder));
        }),
        (EndReason::Stopping, |w, _| {
            w.sup.stopping(w.t, &mut w.win);
        }),
        (EndReason::Device, |w, _| {
            assert_eq!(w.console(Request::Revoke(1)), Reply::Outcome(Outcome::Done));
        }),
    ];
    for (reason, cause) in causes {
        let mut w = World::new();
        let mut c = w.open();
        cause(&mut w, &mut c);
        assert!(
            w.win.to_session().contains(&ToSession::End(reason)),
            "{reason:?}"
        );
        assert_eq!(w.sup.state(), State::Ending, "{reason:?}");
        w.sup.locked(w.t, true, &mut w.win);
        assert_eq!(
            w.ended(),
            Some((reason, LockResult::Confirmed)),
            "{reason:?}"
        );
        let next = if reason == EndReason::Off {
            State::Off
        } else {
            State::Idle
        };
        assert_eq!(w.sup.state(), next, "{reason:?}");
        assert!(w.sup.settled());
    }
}

#[test]
fn notices_come_before_the_time_and_idle_ends() {
    let mut w = World::new();
    let mut c = w.open();
    w.pass(&mut c, 14 * MINUTE - 5 * SECOND, false);
    assert!(w.auth_to(&mut c).is_empty());
    w.pass(&mut c, 5 * SECOND, false);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::Notice(Notice::IdleIn(60))]);
    w.pass(&mut c, 41 * MINUTE - 5 * SECOND, true);
    assert!(w.auth_to(&mut c).is_empty());
    w.pass(&mut c, 5 * SECOND, true);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::Notice(Notice::EndsIn(300))]);
}

#[test]
fn an_extend_touch_moves_the_end_and_opens_a_secure_window() {
    let mut w = World::new();
    let mut c = w.open();
    w.pass(&mut c, 5 * MINUTE, true);
    w.win.take();
    w.auth(&mut c, AuthC2s::TouchReq(Purpose::Extend));
    let Some(AuthS2c::TouchChallenge { purpose, nonce }) = w.auth_to(&mut c).pop() else {
        panic!()
    };
    assert_eq!(purpose, Purpose::Extend);
    let challenge = keys::touch_challenge(&c.th, Purpose::Extend as u8, &nonce);
    w.win.take();
    w.auth(
        &mut c,
        AuthC2s::TouchAssert(Assertion {
            credential_id: vec![0xA1; 16],
            authenticator_data: vec![0; 37],
            client_data_json: challenge.to_vec(),
            signature: der(),
        }),
    );
    let msgs = w.auth_to(&mut c);
    assert_eq!(
        msgs,
        [AuthS2c::TouchResult {
            purpose: Purpose::Extend,
            ok: true,
            ends_ms: w.t.unix_ms + SESSION_MS,
            secure_until_ms: w.t.unix_ms + SECURE_MS,
        }]
    );
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::SecureUntil(w.t.unix_ms + SECURE_MS))
    );
    assert!(
        w.win
            .audits()
            .iter()
            .any(|e| matches!(e, Event::Touch { ok: true, .. }))
    );
}

#[test]
fn three_failed_touches_end_the_session() {
    let mut w = World::new();
    let mut c = w.open();
    for n in 1..=3 {
        w.auth(&mut c, AuthC2s::TouchReq(Purpose::Secure));
        w.win.take();
        w.auth(
            &mut c,
            AuthC2s::TouchAssert(Assertion {
                credential_id: vec![0xA1; 16],
                authenticator_data: vec![0; 37],
                client_data_json: vec![0; 32],
                signature: der(),
            }),
        );
        let msgs = w.auth_to(&mut c);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, AuthS2c::TouchResult { ok: false, .. })),
            "{msgs:?}"
        );
        if n < 3 {
            assert_eq!(w.sup.state(), State::Live);
        }
    }
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Protocol))
    );
    // A touch answer with no pending challenge also fails.
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    w.auth(
        &mut c,
        AuthC2s::TouchAssert(Assertion {
            credential_id: vec![0xA1; 16],
            authenticator_data: vec![0; 37],
            client_data_json: vec![0; 32],
            signature: der(),
        }),
    );
    assert!(matches!(
        w.auth_to(&mut c)[0],
        AuthS2c::TouchResult { ok: false, .. }
    ));
}

#[test]
fn sas_is_honoured_only_inside_the_secure_window() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    w.auth(&mut c, AuthC2s::Sas);
    assert_eq!(w.win.to_session(), [ToSession::Sas]);
    w.pass(&mut c, SECURE_MS, true);
    w.win.take();
    w.auth(&mut c, AuthC2s::Sas);
    assert!(w.win.to_session().is_empty());
}

#[test]
fn the_first_input_on_a_secure_screen_is_logged_once_per_touch() {
    let mut w = World::new();
    w.open();
    w.helper(FromSession::Desktop {
        gen_: 2,
        desktop: Desktop::Secure,
    });
    w.win.take();
    w.helper(FromSession::Activity);
    w.helper(FromSession::Activity);
    let audits = w.win.audits();
    assert_eq!(audits.len(), 1, "{audits:?}");
    assert!(matches!(audits[0], Event::SecureInput { .. }));
}

#[test]
fn the_session_helper_output_is_checked_before_it_is_sealed() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    let tile = CtlS2c::TileResult {
        tile: 3,
        arg: 0,
        result: TileOutcome::Started,
    }
    .encode()
    .unwrap();
    w.helper(FromSession::Out(tile.clone()));
    let out = w.win.to_net();
    let [
        ToNet::Out {
            channel: Channel::Ctl,
            bytes,
            ..
        },
    ] = &out[..]
    else {
        panic!("{out:?}")
    };
    assert_eq!(
        c.channels
            .as_mut()
            .unwrap()
            .open(Channel::Ctl, bytes)
            .unwrap(),
        tile
    );
    w.helper(FromSession::Out(vec![0xEE]));
    assert_eq!(w.sup.state(), State::Ending);
}

// ---- coming back, replacement, re-checks (4.5, 6.9) ----------------------------------

#[test]
fn coming_back_within_the_silence_window_keeps_the_session() {
    let mut w = World::new();
    w.open();
    w.net(FromNet::PeerDown { conn: 1 });
    assert!(w.win.to_session().contains(&ToSession::Detached));
    w.later(30 * SECOND);
    assert_eq!(w.sup.state(), State::Live);
    let mut back = w.sign_off(2, IPAD, Intent::Open, 0xA1);
    let msgs = w.auth_to(&mut back);
    let r = ready(&msgs);
    assert!(r.came_back);
    assert!(w.win.to_session().contains(&ToSession::Attached));
    assert!(
        w.win
            .audits()
            .iter()
            .any(|e| matches!(e, Event::SessionResume { .. }))
    );
    assert!(
        !w.win.did.contains(&Did::StartSession),
        "the same session helper"
    );
}

#[test]
fn a_second_sign_off_replaces_the_first_connection() {
    let mut w = World::with(
        vec![device("iPad", "ipad", 0xA1), device("Phone", "phone", 0xB2)],
        false,
        false,
    );
    let mut first = w.open();
    let mut second = w.sign_off(2, PHONE, Intent::Open, 0xB2);
    let to_first = w.auth_to(&mut first);
    assert_eq!(to_first, [AuthS2c::End(EndReason::Replaced)]);
    assert!(w.win.to_net().contains(&ToNet::PeerDrop(1)));
    let msgs = w.auth_to(&mut second);
    assert_eq!(ready(&msgs).label, "Phone");
    assert_eq!(w.sup.state(), State::Live);
    assert!(w.ended().is_none());
}

fn ends_live_session_in_order(w: &mut World, c: &mut Client) {
    assert_eq!(w.auth_to(c), [AuthS2c::End(EndReason::Protocol)]);
    let did = w.win.take();
    let end_client = did
        .iter()
        .position(|d| matches!(d, Did::Net(ToNet::Out { .. })));
    let lock = did
        .iter()
        .position(|d| *d == Did::Session(ToSession::End(EndReason::Protocol)));
    let stop_net = did.iter().position(|d| *d == Did::StopNet);
    assert!(
        end_client.is_some() && end_client < lock && lock < stop_net,
        "{did:?}"
    );
    assert_eq!(w.sup.state(), State::Ending);
    w.sup.locked(w.t, true, &mut w.win);
    assert_eq!(
        w.ended(),
        Some((EndReason::Protocol, LockResult::Confirmed))
    );
    assert_eq!(w.sup.state(), State::Idle);
}

#[test]
fn a_second_hello_on_the_session_connection_ends_the_session() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    let hello = Client::new(1, Intent::Open)
        .hello
        .encode()
        .try_into()
        .unwrap();
    w.net(FromNet::Hello { conn: 1, hello });
    ends_live_session_in_order(&mut w, &mut c);
}

#[test]
fn a_stray_assertion_on_the_session_connection_ends_the_session() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    let assertion = c.assertion(0xA1, &c.th);
    w.net(FromNet::Assert { conn: 1, assertion });
    ends_live_session_in_order(&mut w, &mut c);
}

#[test]
fn the_session_connection_number_given_again_ends_the_session() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.take();
    w.peer_up(1, PHONE);
    ends_live_session_in_order(&mut w, &mut c);
}

#[test]
fn silence_after_a_drop_ends_the_session() {
    let mut w = World::new();
    w.open();
    w.net(FromNet::PeerDown { conn: 1 });
    w.later(60 * SECOND);
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Silence))
    );
}

#[test]
fn the_device_is_checked_again_every_minute() {
    let mut w = World::new();
    let mut c = w.open();
    w.pass(&mut c, MINUTE - 5 * SECOND, false);
    w.win.tailnet.as_mut().unwrap().peers[0].path = Path::Relay;
    w.win.take();
    w.later(5 * SECOND);
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::Path(Path::Relay as u8))
    );
    assert!(
        w.auth_to(&mut c)
            .contains(&AuthS2c::Notice(Notice::PathChanged(Path::Relay)))
    );
    w.auth(&mut c, AuthC2s::Keepalive);
    w.win.tailnet.as_mut().unwrap().peers[0].user_id = 7;
    w.pass(&mut c, MINUTE, false);
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Device))
    );
}

#[test]
fn a_failed_status_read_at_the_recheck_keeps_the_path() {
    let mut w = World::new();
    let mut c = w.open();
    w.pass(&mut c, MINUTE - 5 * SECOND, false);
    w.win.status_ok = false;
    w.win.take();
    w.later(5 * SECOND);
    assert!(
        !w.win
            .to_session()
            .iter()
            .any(|r| matches!(r, ToSession::Path(_) | ToSession::End(_)))
    );
    assert!(
        !w.auth_to(&mut c)
            .iter()
            .any(|m| matches!(m, AuthS2c::Notice(Notice::PathChanged(_))))
    );
}

// ---- helpers stopping (4.6) ----------------------------------------------------------

#[test]
fn the_session_helper_is_restarted_three_times_a_minute() {
    let mut w = World::new();
    let mut c = w.open();
    for n in 0..3 {
        w.win.take();
        w.sup.session_helper_exited(w.t, &mut w.win);
        assert_eq!(w.sup.state(), State::Live);
        let start = w.win.to_session();
        assert!(
            matches!(start[0], ToSession::Start(ref s) if s.first_gen == 2 + n),
            "{start:?}"
        );
        assert!(w.win.audits().contains(&Event::HelperRestart {
            session: w.sup.session_id(),
            role: Role::Session,
            started: true,
        }));
        // Input waits until the new helper says it is ready.
        w.send(&mut c, Channel::Ctl, &[1]);
        assert!(
            !w.win
                .to_session()
                .iter()
                .any(|r| matches!(r, ToSession::Input { .. }))
        );
        w.helper(FromSession::Ready);
        w.later(SECOND);
        w.auth(&mut c, AuthC2s::Keepalive);
    }
    w.win.take();
    w.sup.session_helper_exited(w.t, &mut w.win);
    // A fresh helper is started only to lock.
    assert!(w.win.did.contains(&Did::StartSession));
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Fault))
    );
}

#[test]
fn the_net_helper_is_restarted_and_the_client_may_come_back() {
    let mut w = World::new();
    w.open();
    w.win.take();
    w.sup.net_helper_exited(w.t, &mut w.win);
    assert_eq!(w.sup.state(), State::Live);
    assert!(w.win.did.contains(&Did::StartNet));
    assert!(w.win.to_session().contains(&ToSession::Detached));
    assert!(
        w.win
            .to_net()
            .iter()
            .any(|r| matches!(r, ToNet::Start { .. }))
    );
    w.win.net_ok = false;
    w.sup.net_helper_exited(w.t, &mut w.win);
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Fault))
    );
}

#[test]
fn no_session_owning_the_screen_for_30_seconds_ends_with_a_fault() {
    let mut w = World::new();
    let mut c = w.open();
    w.sup.screen_owner(w.t, false, &mut w.win);
    w.pass(&mut c, 29 * SECOND, false);
    assert_eq!(w.sup.state(), State::Live);
    w.later(SECOND);
    assert!(w.win.audits().contains(&Event::Fault(FaultWord::Screen)));
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Fault))
    );
}

#[test]
fn a_new_screen_owner_gets_a_new_session_helper() {
    let mut w = World::new();
    w.open();
    w.sup.screen_owner(w.t, false, &mut w.win);
    w.win.take();
    w.later(5 * SECOND);
    w.sup.screen_owner(w.t, true, &mut w.win);
    let did = w.win.take();
    assert_eq!(&did[..2], [Did::StopSession, Did::StartSession]);
    assert_eq!(w.sup.state(), State::Live);
}

/// 4.6: this is what lets the captain sign out and sign in again from the picture.
#[test]
fn a_helper_that_exits_while_no_session_owns_the_screen_waits_for_the_new_owner() {
    let mut w = World::new();
    let mut c = w.open();
    w.sup.screen_owner(w.t, false, &mut w.win);
    w.win.take();
    w.sup.session_helper_exited(w.t, &mut w.win);
    assert_eq!(w.sup.state(), State::Live);
    assert_eq!(w.win.take(), []);
    w.pass(&mut c, 20 * SECOND, false);
    assert_eq!(w.sup.state(), State::Live);
    w.win.take();
    w.sup.screen_owner(w.t, true, &mut w.win);
    assert_eq!(w.sup.state(), State::Live);
    assert!(w.win.did.contains(&Did::StartSession));
    assert!(
        matches!(w.win.to_session()[0], ToSession::Start(ref s) if s.first_gen == 2),
        "{:?}",
        w.win.to_session()
    );
    assert!(w.win.audits().contains(&Event::HelperRestart {
        session: w.sup.session_id(),
        role: Role::Session,
        started: true,
    }));
}

#[test]
fn a_helper_that_exits_with_no_owner_for_30_seconds_ends_the_session() {
    let mut w = World::new();
    let mut c = w.open();
    w.sup.screen_owner(w.t, false, &mut w.win);
    w.sup.session_helper_exited(w.t, &mut w.win);
    w.pass(&mut c, 29 * SECOND, false);
    assert_eq!(w.sup.state(), State::Live);
    w.win.take();
    w.later(SECOND);
    assert!(w.win.audits().contains(&Event::Fault(FaultWord::Screen)));
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Fault))
    );
    assert_eq!(w.sup.state(), State::Ending);
}

// ---- off and stop (4.2, 10.2) --------------------------------------------------------

#[test]
fn the_desk_turns_the_agent_off_with_a_passkey() {
    let mut w = World::new();
    w.arm();
    let mut c = w.sign_off(1, IPAD, Intent::Off, 0xA1);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::OffDone]);
    assert!(w.win.did.contains(&Did::SaveOff(true)));
    assert!(w.win.audits().contains(&Event::Off {
        device: device_ref("iPad"),
    }));
    assert_eq!(w.sup.state(), State::Off);
    assert!(w.win.did.contains(&Did::RemoveFilters));
    assert!(!w.win.did.contains(&Did::StartSession));
}

#[test]
fn off_during_a_session_ends_it_and_stays_off() {
    let mut w = World::new();
    w.open();
    let mut c = w.sign_off(2, IPAD, Intent::Off, 0xA1);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::OffDone]);
    assert!(w.win.to_session().contains(&ToSession::End(EndReason::Off)));
    w.sup.locked(w.t, true, &mut w.win);
    assert_eq!(w.sup.state(), State::Off);
    w.arm();
    assert_eq!(w.sup.state(), State::Off);
}

/// 4.1: `off` is claimed only once it is in the file that survives a restart.
#[test]
fn a_desk_off_that_cannot_be_stored_faults_and_is_not_claimed() {
    let mut w = World::new();
    w.arm();
    w.win.off_ok = false;
    let mut c = w.sign_off(1, IPAD, Intent::Off, 0xA1);
    assert_eq!(w.auth_to(&mut c), []);
    assert!(w.win.did.contains(&Did::SaveOff(true)));
    assert!(w.win.did.contains(&Did::Net(ToNet::PeerDrop(1))));
    assert!(
        !w.win
            .audits()
            .iter()
            .any(|e| matches!(e, Event::Off { .. }))
    );
    assert!(w.win.audits().contains(&Event::Fault(FaultWord::Settings)));
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"settings\""));
    assert!(w.win.did.contains(&Did::StopNet));
    assert!(w.win.did.contains(&Did::RemoveFilters));
}

#[test]
fn a_desk_off_that_cannot_be_stored_during_a_session_ends_it_and_faults() {
    let mut w = World::new();
    w.open();
    w.win.off_ok = false;
    let mut c = w.sign_off(2, IPAD, Intent::Off, 0xA1);
    assert_eq!(w.auth_to(&mut c), []);
    assert!(
        w.win
            .to_session()
            .contains(&ToSession::End(EndReason::Fault))
    );
    w.sup.locked(w.t, true, &mut w.win);
    assert_eq!(w.ended(), Some((EndReason::Fault, LockResult::Confirmed)));
    assert_eq!(w.sup.state(), State::Idle);
    w.later(SECOND);
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"settings\""));
}

#[test]
fn a_passkey_counter_that_cannot_be_stored_refuses_the_sign_off_and_faults() {
    let mut w = World::new();
    w.arm();
    w.win.save_ok = false;
    let c = w.sign_off(1, IPAD, Intent::Open, 0xA1);
    assert_eq!(
        w.plain_to(c.conn),
        [FromAgent::Refuse(RefuseReason::NotNow)]
    );
    assert!(!w.win.did.contains(&Did::StartSession));
    assert_eq!(w.sup.state(), State::Armed);
    w.later(SECOND);
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"settings\""));
    assert!(w.win.did.contains(&Did::StopNet));
}

// ---- the audit log cannot be written (12.4) ------------------------------------------

#[test]
fn an_audit_log_that_cannot_be_written_at_start_faults_and_arming_is_refused() {
    let mut win = Win::new();
    win.audit_ok = false;
    let mut w = World::on(win, vec![device("iPad", "ipad", 0xA1)], false, false);
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"settings\""));
    w.win.take();
    w.arm();
    assert_eq!(w.sup.state(), State::Fault);
    assert_eq!(w.console(Request::Enrol), Reply::Outcome(Outcome::Failed));
    let did = w.win.take();
    assert!(!did.iter().any(|d| matches!(
        d,
        Did::Filters(_) | Did::StartNet | Did::StartSession | Did::Net(_)
    )));

    // The log is back: the next arm writes the fault line it owed, then arms.
    w.win.audit_ok = true;
    w.arm();
    assert_eq!(
        w.win.audits(),
        [
            Event::Fault(FaultWord::Settings),
            Event::Arm(ArmResult::Armed)
        ]
    );
    assert_eq!(w.sup.state(), State::Armed);
}

#[test]
fn an_idle_agent_whose_audit_write_fails_faults_and_refuses_enrolment() {
    let mut w = World::new();
    w.win.audit_ok = false;
    w.sup.control(w.t, 201, &mut w.win);
    w.later(SECOND);
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"settings\""));
    w.win.take();
    assert_eq!(w.console(Request::Enrol), Reply::Outcome(Outcome::Failed));
    assert!(!w.win.did.contains(&Did::StartNet));
}

#[test]
fn an_audit_write_that_fails_while_armed_closes_the_port_and_refuses_sign_off() {
    let mut w = World::new();
    w.arm();
    let mut c = Client::new(1, Intent::Open);
    w.peer_up(1, IPAD);
    assert_eq!(w.hello(&mut c), None);
    w.win.audit_ok = false;
    w.assert(&mut c, 0xA1);
    assert_eq!(w.plain_to(1), [FromAgent::Refuse(RefuseReason::NotNow)]);
    assert!(!w.win.did.contains(&Did::StartSession));
    w.win.take();
    w.later(SECOND);
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.did.contains(&Did::StopNet));
    assert!(w.win.did.contains(&Did::RemoveFilters));
    assert!(w.win.status().contains("\"fault\":\"settings\""));
}

#[test]
fn an_audit_write_that_fails_while_live_ends_the_session_and_faults() {
    let mut w = World::new();
    let mut c = w.open();
    w.win.audit_ok = false;
    w.sup.control(w.t, 201, &mut w.win);
    w.win.take();
    w.later(SECOND);
    assert_eq!(w.sup.state(), State::Ending);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::End(EndReason::Fault)]);
    let did = w.win.take();
    let end = did
        .iter()
        .position(|d| *d == Did::Session(ToSession::End(EndReason::Fault)));
    let stop = did.iter().position(|d| *d == Did::StopNet);
    assert!(
        end.unwrap() < stop.unwrap(),
        "lock before the port: {did:?}"
    );
    w.sup.locked(w.t, true, &mut w.win);
    assert!(w.win.did.contains(&Did::StopSession));
    assert!(w.win.did.contains(&Did::RemoveFilters));
    assert_eq!(w.sup.state(), State::Idle);
    w.later(SECOND);
    assert_eq!(w.sup.state(), State::Fault);
    assert!(w.win.status().contains("\"fault\":\"settings\""));
    w.arm();
    assert_eq!(w.sup.state(), State::Fault);
    assert!(!w.win.did.contains(&Did::StartNet));
}

#[test]
fn stopping_ends_the_session_and_the_last_line_is_service_stop() {
    let mut w = World::new();
    w.open();
    w.sup.stopping(w.t, &mut w.win);
    assert!(!w.sup.settled());
    w.sup.stopped(w.t, &mut w.win);
    let audits = w.win.audits();
    assert_eq!(audits.last(), Some(&Event::ServiceStop));
    assert_eq!(
        w.ended(),
        Some((EndReason::Stopping, LockResult::Unconfirmed))
    );
}

// ---- enrolment and the device list (6.8, 10.2) ---------------------------------------

#[test]
fn enrolment_with_a_new_passkey_waits_for_the_console() {
    let mut w = World::new();
    assert_eq!(
        w.console(Request::EnrolPoll),
        Reply::Enrol(EnrolState::Closed)
    );
    assert_eq!(w.console(Request::Enrol), Reply::Outcome(Outcome::Done));
    assert_eq!(w.sup.state(), State::Enrol);
    assert!(
        w.win
            .did
            .contains(&Did::Filters(vec![IPAD.into(), PHONE.into()]))
    );
    assert_eq!(
        w.console(Request::EnrolPoll),
        Reply::Enrol(EnrolState::Waiting)
    );

    let mut c = Client::new(1, Intent::Enrol);
    w.peer_up(1, PHONE);
    assert_eq!(w.hello(&mut c), None);
    w.win.take();
    w.net(FromNet::EnrolKey {
        conn: 1,
        credential_id: vec![0xC3; 16],
        public_point: point(0xC3),
    });
    let Some(ToNet::EnrolProve { conn: 1, nonce }) = w.win.to_net().pop() else {
        panic!()
    };
    w.win.take();
    let assertion = c.assertion(0xC3, &keys::prove_challenge(&c.th, &nonce));
    w.net(FromNet::Assert { conn: 1, assertion });
    let fingerprint = keys::fingerprint(&point(0xC3));
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolWait(fingerprint)]);
    let Reply::Enrol(EnrolState::Pending(p)) = w.console(Request::EnrolPoll) else {
        panic!()
    };
    assert_eq!(
        (p.label.as_str(), p.fingerprint, p.new_passkey),
        ("phone", fingerprint, true)
    );
    // Keepalives hold it open while the captain reads the fingerprint.
    w.later(30 * SECOND);
    w.auth(&mut c, AuthC2s::Keepalive);
    w.win.take();
    assert_eq!(p.node, "phone");
    assert_eq!(
        w.console(Request::EnrolAnswer(p.code)),
        Reply::Outcome(Outcome::Done)
    );
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(true)]);
    assert_eq!(w.sup.devices().len(), 2);
    assert_eq!(w.sup.devices()[1].stable_id, "phone");
    assert!(w.win.did.contains(&Did::SaveDevices(2)));
    assert!(w.win.audits().contains(&Event::Enrol {
        ok: true,
        device: device_ref("phone"),
        fingerprint,
        new_passkey: true,
    }));
    assert_eq!(w.sup.state(), State::Idle);
    assert_eq!(
        w.console(Request::EnrolPoll),
        Reply::Enrol(EnrolState::Ended(true))
    );
}

#[test]
fn an_unanswered_enrolment_ends_unenrolled() {
    let mut w = World::new();
    w.console(Request::Enrol);
    let mut c = Client::new(1, Intent::Enrol);
    w.peer_up(1, PHONE);
    w.hello(&mut c);
    // An existing passkey (the iPad's, synced) enrols the phone.
    w.assert(&mut c, 0xA1);
    assert!(matches!(w.auth_to(&mut c)[..], [AuthS2c::EnrolWait(_)]));
    w.win.take();
    w.later(2 * MINUTE);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)]);
    assert_eq!(w.sup.devices().len(), 1);
    assert_eq!(w.sup.state(), State::Idle);
    // The window itself also closes, after 10 minutes.
    w.console(Request::Enrol);
    w.later(10 * MINUTE);
    assert_eq!(w.sup.state(), State::Idle);
    assert!(w.win.did.contains(&Did::RemoveFilters));
}

/// A pending enrolment of the phone with the iPad's synced passkey; returns the code the
/// console was given for the question.
fn pending_phone(w: &mut World, c: &mut Client) -> String {
    assert_eq!(w.console(Request::Enrol), Reply::Outcome(Outcome::Done));
    w.peer_up(1, PHONE);
    assert_eq!(w.hello(c), None);
    w.assert(c, 0xA1);
    assert!(matches!(w.auth_to(c)[..], [AuthS2c::EnrolWait(_)]));
    w.win.take();
    let Reply::Enrol(EnrolState::Pending(p)) = w.console(Request::EnrolPoll) else {
        panic!()
    };
    assert!(ConfirmCode::parse(&p.code).is_some(), "{:?}", p.code);
    p.code
}

/// 6.8 step 6: only the code drawn for this question, typed back in time, enrols.
#[test]
fn only_the_questions_own_code_typed_in_time_enrols() {
    let mut w = World::new();
    let mut c = Client::new(1, Intent::Enrol);
    let code = pending_phone(&mut w, &mut c);
    assert_eq!(
        w.console(Request::EnrolAnswer(code)),
        Reply::Outcome(Outcome::Done)
    );
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(true)]);
    assert_eq!(w.sup.devices().len(), 2);

    let wrong: [fn(&str) -> String; 6] = [
        |_| "yes".into(),
        |_| String::new(),
        |code| code.to_lowercase(),
        |code| format!("{code} "),
        |code| format!("{code}\n"),
        |code| code[..ConfirmCode::LEN - 1].into(),
    ];
    for typed in wrong {
        let mut w = World::new();
        let mut c = Client::new(1, Intent::Enrol);
        let code = pending_phone(&mut w, &mut c);
        let typed = typed(&code);
        assert_eq!(
            w.console(Request::EnrolAnswer(typed.clone())),
            Reply::Outcome(Outcome::Done),
            "{typed:?}"
        );
        assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)], "{typed:?}");
        assert!(
            w.win
                .audits()
                .iter()
                .any(|e| matches!(e, Event::Enrol { ok: false, .. })),
            "{typed:?}"
        );
        assert_eq!(w.sup.devices().len(), 1, "{typed:?}");
        assert_eq!(w.sup.state(), State::Idle, "{typed:?}");
    }
}

#[test]
fn each_question_draws_its_own_code_and_a_stale_one_refuses() {
    let mut w = World::new();
    let mut c = Client::new(1, Intent::Enrol);
    let stale = pending_phone(&mut w, &mut c);
    w.console(Request::EnrolAnswer("no".into()));
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)]);

    let mut c = Client::new(1, Intent::Enrol);
    let fresh = pending_phone(&mut w, &mut c);
    assert_ne!(fresh, stale);
    assert_eq!(
        w.console(Request::EnrolAnswer(stale)),
        Reply::Outcome(Outcome::Done)
    );
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)]);
    assert_eq!(w.sup.devices().len(), 1);
}

/// 6.8 step 6: the supervisor keeps the time; the right code typed late enrols nothing.
#[test]
fn the_right_code_typed_late_is_too_late() {
    let mut w = World::new();
    let mut c = Client::new(1, Intent::Enrol);
    let code = pending_phone(&mut w, &mut c);
    // Late by the clock, before the timer's own tick has ended it.
    w.t.mono_ms += 2 * MINUTE;
    w.t.unix_ms += 2 * MINUTE;
    assert_eq!(
        w.console(Request::EnrolAnswer(code)),
        Reply::Outcome(Outcome::State)
    );
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)]);
    assert!(
        w.win
            .audits()
            .iter()
            .any(|e| matches!(e, Event::Enrol { ok: false, .. }))
    );
    assert_eq!(w.sup.devices().len(), 1);
    assert_eq!(
        w.console(Request::EnrolPoll),
        Reply::Enrol(EnrolState::Ended(false))
    );
}

/// 6.8: the fresh code the captain types back is for the one device the console showed.
#[test]
fn a_second_enrol_sign_off_is_refused_while_one_waits_for_the_console() {
    let mut w = World::new();
    w.console(Request::Enrol);
    let mut first = Client::new(2, Intent::Enrol);
    let mut second = Client::new(1, Intent::Enrol);
    w.peer_up(2, PHONE);
    w.peer_up(1, IPAD);
    assert_eq!(w.hello(&mut first), None);
    assert_eq!(w.hello(&mut second), None);
    w.assert(&mut first, 0xA1);
    assert!(matches!(w.auth_to(&mut first)[..], [AuthS2c::EnrolWait(_)]));
    w.assert(&mut second, 0xA1);
    assert_eq!(w.plain_to(1), [FromAgent::Refuse(RefuseReason::NotNow)]);
    let Reply::Enrol(EnrolState::Pending(p)) = w.console(Request::EnrolPoll) else {
        panic!()
    };
    assert_eq!(p.label, "phone");
    assert_eq!(
        w.console(Request::EnrolAnswer(p.code)),
        Reply::Outcome(Outcome::Done)
    );
    assert_eq!(w.sup.devices().len(), 2);
    assert_eq!(w.sup.devices()[1].stable_id, "phone");
}

/// 6.8: a device waiting for the captain's answer leaves only by an answer that is logged
/// and closes the opening, so no other device can take its place under the same code.
#[test]
fn whatever_ends_a_pending_enrolment_tells_the_device_logs_it_and_closes_the_opening() {
    type Trigger = fn(&mut World, &Client);
    let triggers: [(&str, Trigger); 8] = [
        ("a second HELLO", |w, c| {
            let hello = c.hello.encode().try_into().unwrap();
            w.net(FromNet::Hello { conn: 1, hello });
        }),
        ("an RX_ASSERT", |w, c| {
            let assertion = c.assertion(0xA1, &c.th);
            w.net(FromNet::Assert { conn: 1, assertion });
        }),
        ("an RX_ENROL_KEY", |w, _| {
            w.net(FromNet::EnrolKey {
                conn: 1,
                credential_id: vec![0xC3; 16],
                public_point: point(0xC3),
            });
        }),
        ("an RX_BAD on auth", |w, _| {
            w.net(FromNet::Bad {
                conn: 1,
                channel: Channel::Auth,
                why: Bad::Malformed,
            });
        }),
        ("an RX_BAD on ctl", |w, _| {
            w.net(FromNet::Bad {
                conn: 1,
                channel: Channel::Ctl,
                why: Bad::Frame,
            });
        }),
        ("the net helper exiting", |w, _| {
            w.sup.net_helper_exited(w.t, &mut w.win);
        }),
        ("the service stopping", |w, _| {
            w.sup.stopping(w.t, &mut w.win);
        }),
        ("a failed audit write", |w, _| {
            w.sup.control(w.t, 201, &mut w.win);
            w.win.audit_ok = false;
            w.sup.control(w.t, 201, &mut w.win);
            w.win.audit_ok = true;
            w.later(SECOND);
        }),
    ];
    for (what, trigger) in triggers {
        let mut w = World::new();
        w.console(Request::Enrol);
        let mut c = Client::new(1, Intent::Enrol);
        w.peer_up(1, PHONE);
        assert_eq!(w.hello(&mut c), None);
        w.assert(&mut c, 0xA1);
        assert!(matches!(w.auth_to(&mut c)[..], [AuthS2c::EnrolWait(_)]));
        w.win.take();
        trigger(&mut w, &c);
        assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)], "{what}");
        assert!(
            w.win.audits().iter().any(|e| matches!(
                e,
                Event::Enrol {
                    ok: false,
                    new_passkey: false,
                    ..
                }
            )),
            "{what}"
        );
        assert_ne!(w.sup.state(), State::Enrol, "{what}");
        assert!(w.win.did.contains(&Did::RemoveFilters), "{what}");
        assert_eq!(
            w.console(Request::EnrolPoll),
            Reply::Enrol(EnrolState::Ended(false)),
            "{what}"
        );
        assert_eq!(
            w.console(Request::EnrolAnswer("K7M2QX".into())),
            Reply::Outcome(Outcome::State),
            "{what}"
        );
        // No other device can sign off into that opening.
        let other = Client::new(2, Intent::Enrol);
        w.net(FromNet::PeerUp {
            conn: 2,
            addr: Ipv4Addr::from(IPAD),
            port: 50_001,
        });
        let hello = other.hello.encode().try_into().unwrap();
        w.net(FromNet::Hello { conn: 2, hello });
        w.net(FromNet::Assert {
            conn: 2,
            assertion: other.assertion(0xA1, &other.th),
        });
        assert_eq!(w.sup.devices().len(), 1, "{what}");
        assert_eq!(
            w.console(Request::EnrolPoll),
            Reply::Enrol(EnrolState::Ended(false)),
            "{what}"
        );
    }
}

#[test]
fn a_raised_console_off_ends_a_pending_enrolment_and_logs_it() {
    let mut w = World::new();
    w.console(Request::Enrol);
    let mut c = Client::new(1, Intent::Enrol);
    w.peer_up(1, PHONE);
    w.hello(&mut c);
    w.assert(&mut c, 0xA1);
    assert!(matches!(w.auth_to(&mut c)[..], [AuthS2c::EnrolWait(_)]));
    w.win.take();
    assert_eq!(w.console(Request::Off), Reply::Outcome(Outcome::Done));
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)]);
    assert!(
        w.win
            .audits()
            .iter()
            .any(|e| matches!(e, Event::Enrol { ok: false, .. }))
    );
    assert_eq!(w.sup.state(), State::Off);
    assert_eq!(w.sup.devices().len(), 1);
}

#[test]
fn a_connection_number_given_again_ends_the_enrolment_it_carried() {
    let mut w = World::new();
    w.console(Request::Enrol);
    let mut c = Client::new(1, Intent::Enrol);
    w.peer_up(1, PHONE);
    w.hello(&mut c);
    w.assert(&mut c, 0xA1);
    assert!(matches!(w.auth_to(&mut c)[..], [AuthS2c::EnrolWait(_)]));
    w.peer_up(1, IPAD);
    assert_eq!(w.auth_to(&mut c), [AuthS2c::EnrolDone(false)]);
    assert_eq!(w.sup.state(), State::Idle);
    assert_eq!(
        w.console(Request::EnrolPoll),
        Reply::Enrol(EnrolState::Ended(false))
    );
    assert_eq!(
        w.console(Request::EnrolAnswer("K7M2QX".into())),
        Reply::Outcome(Outcome::State)
    );
    assert_eq!(w.sup.devices().len(), 1);
}

#[test]
fn an_open_intent_is_refused_while_enrolment_is_open() {
    let mut w = World::new();
    w.console(Request::Enrol);
    let mut c = Client::new(1, Intent::Open);
    w.peer_up(1, IPAD);
    assert_eq!(w.hello(&mut c), Some(RefuseReason::NotNow));
    assert_eq!(w.console(Request::Enrol), Reply::Outcome(Outcome::State));
}

#[test]
fn the_console_lists_and_revokes_devices() {
    let mut w = World::with(
        vec![device("iPad", "ipad", 0xA1), device("Phone", "phone", 0xB2)],
        false,
        false,
    );
    let Reply::Devices(rows) = w.console(Request::Devices) else {
        panic!()
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].fingerprint, keys::fingerprint(&point(0xB2)));
    assert_eq!(
        w.console(Request::Revoke(3)),
        Reply::Outcome(Outcome::NoSuch)
    );
    assert_eq!(
        w.console(Request::Revoke(0)),
        Reply::Outcome(Outcome::NoSuch)
    );
    // A session on the iPad goes on when the phone is revoked.
    w.open();
    assert_eq!(w.console(Request::Revoke(2)), Reply::Outcome(Outcome::Done));
    assert_eq!(w.sup.state(), State::Live);
    assert!(w.win.audits().contains(&Event::Revoke {
        device: device_ref("Phone"),
    }));
    // A failed save keeps the list as it was.
    w.win.save_ok = false;
    assert_eq!(
        w.console(Request::Revoke(1)),
        Reply::Outcome(Outcome::Failed)
    );
    assert_eq!(w.sup.devices().len(), 1);
    assert_eq!(w.sup.state(), State::Live);
}

#[test]
fn the_status_file_never_names_a_device_or_session() {
    let mut w = World::new();
    w.open();
    for d in &w.win.did {
        if let Did::Status(s) = d {
            assert!(s.len() <= 1024);
            assert!(!s.contains("ipad") && !s.contains("iPad") && !s.contains("100.64"));
        }
    }
}

// ---- the real passkey check -----------------------------------------------------------

#[test]
fn webauthn_check_accepts_the_enrolled_passkey_and_refuses_the_rest() {
    use hive_desktop_auth::passkey::Site;
    use hive_desktop_auth::soft::SoftPasskey;

    let origin = "https://desk.example.ts.net:8446";
    let rp_id = "desk.example.ts.net";
    let site = Site::new(origin, rp_id).unwrap();
    let mut passkey = SoftPasskey::new(&[7; 32], b"cred-1", site.clone());
    let credential = Credential {
        id: b"cred-1".to_vec(),
        public: passkey.public(),
        counter: 0,
    };
    let challenge = [9u8; 32];
    let raw = |a: &Assertion| RawAssertion::from_assertion(a).unwrap();

    let good = raw(&passkey.sign(&challenge));
    assert_eq!(
        WebAuthnCheck.check(&credential, &challenge, &good, origin, rp_id),
        Ok(0)
    );
    // Another challenge, another site, another key: refused with the right word.
    assert_eq!(
        WebAuthnCheck.check(&credential, &[8; 32], &good, origin, rp_id),
        Err(CheckWord::ClientData)
    );
    assert_eq!(
        WebAuthnCheck.check(
            &credential,
            &challenge,
            &good,
            "https://other.example",
            "other.example"
        ),
        Err(CheckWord::ClientData)
    );
    let mut stranger = SoftPasskey::new(&[8; 32], b"cred-1", site);
    let forged = raw(&stranger.sign(&challenge));
    assert_eq!(
        WebAuthnCheck.check(&credential, &challenge, &forged, origin, rp_id),
        Err(CheckWord::Signature)
    );
    // A host name no passkey can have lets nothing through.
    assert_eq!(
        WebAuthnCheck.check(&credential, &challenge, &good, origin, ""),
        Err(CheckWord::RpId)
    );
}
