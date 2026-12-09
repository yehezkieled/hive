//! The whole chain on one machine, as the PC runs it, with only Windows faked: the
//! supervisor core arms, the net helper runs over real pipes and a real UDP socket on
//! loopback, a stand-in desk proves the desk link and carries the offer, the scripted
//! client signs off with a software passkey through the real passkey check, a stand-in
//! session helper sends pictures down the media pipe, and they reach the client.

use std::io::{PipeWriter, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hive_desktop_audit::Event;
use hive_desktop_auth::Site;
use hive_desktop_auth::soft::SoftPasskey;
use hive_desktop_client::{Session, SessionEvent, SignOff};
use hive_desktop_keys::IdentityKey;
use hive_desktop_net::{Exit, Media};
use hive_desktop_pipe::media::{FEEDBACK, Rates, Slot, encode_video, relay_feedback, relay_video};
use hive_desktop_pipe::net::{FromNet, ToNet};
use hive_desktop_pipe::session::{Tiles, ToSession};
use hive_desktop_pipe::{CONTROL_FRAME_MAX, Deframer, MEDIA_FRAME_MAX};
use hive_desktop_rtc::Endpoint;
use hive_desktop_rtc::sdp::AnswerScope;
use hive_desktop_supervisor::files::{DeviceRecord, Settings};
use hive_desktop_supervisor::tailnet::{Peer, Status};
use hive_desktop_supervisor::{Boot, Host, Now, State, Supervisor, WebAuthnCheck};
use hive_desktop_wire::msg::Path;
use hive_desktop_wire::signoff::Intent;

const ORIGIN: &str = "https://pc.example:8446";
const PAIRING: [u8; 32] = [7; 32];
const CRED: &[u8] = b"e2e-credential";
const PC: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 1);
const IPAD: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
const STRANGER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 3);
const MARK: &[u8] = b"HIVE-E2E-PICTURE";

fn peer(id: &str, addr: Ipv4Addr) -> Peer {
    Peer {
        stable_id: id.into(),
        user_id: 1,
        tagged: false,
        shared_in: false,
        addr,
        name: format!("{id}.example.ts.net"),
        owner: "owner@example.com".into(),
        path: Path::Direct,
    }
}

fn passkey() -> SoftPasskey {
    SoftPasskey::new(&[3; 32], CRED, Site::from_origin(ORIGIN).unwrap())
}

fn free_udp_port() -> u16 {
    UdpSocket::bind((PC, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

// ---- the stand-in desk ----------------------------------------------------------------

enum DeskSays {
    Up,
    Answer(Result<String, String>),
}

/// The desk's end of the link: it proves the agent with the pairing key, sends each offer
/// it is given and hands back the reply, and counts pokes.
struct Desk {
    addr: SocketAddrV4,
    offers: Sender<String>,
    says: Receiver<DeskSays>,
    pokes: Arc<AtomicUsize>,
}

impl Desk {
    fn start() -> Desk {
        let listener = TcpListener::bind((PC, 0)).unwrap();
        let SocketAddr::V4(addr) = listener.local_addr().unwrap() else {
            unreachable!()
        };
        let (offers, offers_rx) = mpsc::channel::<String>();
        let (says_tx, says) = mpsc::channel();
        let pokes = Arc::new(AtomicUsize::new(0));
        let counted = pokes.clone();
        thread::spawn(move || {
            use tungstenite::Message;
            let (stream, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let desk_nonce: [u8; 32] = hive_desktop_keys::random().unwrap();
            let send = |ws: &mut tungstenite::WebSocket<_>, v: serde_json::Value| {
                ws.send(Message::text(v.to_string())).unwrap()
            };
            send(
                &mut ws,
                serde_json::json!({"t": "challenge", "nonce": hex::encode(desk_nonce)}),
            );
            let read = |ws: &mut tungstenite::WebSocket<std::net::TcpStream>| loop {
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        let v: serde_json::Value = serde_json::from_str(t.as_str()).unwrap();
                        if v["t"] == "poke" {
                            counted.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        return Some(v);
                    }
                    Ok(_) => continue,
                    Err(tungstenite::Error::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        return None;
                    }
                    Err(_) => return None,
                }
            };
            let hello = read(&mut ws).unwrap();
            assert_eq!(hello["t"], "hello");
            let agent_nonce: [u8; 32] = hex::decode(hello["nonce"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap();
            let proof = hex::decode(hello["proof"].as_str().unwrap()).unwrap();
            let expected = hive_desktop_keys::link_proof(&PAIRING, &desk_nonce, &agent_nonce);
            assert_eq!(proof, expected, "the agent's proof is the pairing key's");
            let ack = hive_desktop_keys::link_ack(&PAIRING, &desk_nonce, &agent_nonce);
            send(
                &mut ws,
                serde_json::json!({"t": "ok", "ack": hex::encode(ack)}),
            );
            says_tx.send(DeskSays::Up).unwrap();
            ws.get_ref()
                .set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            loop {
                if let Ok(sdp) = offers_rx.try_recv() {
                    let id = "0123456789abcdef";
                    send(
                        &mut ws,
                        serde_json::json!({"t": "offer", "id": id, "sdp": sdp}),
                    );
                    let until = Instant::now() + Duration::from_secs(10);
                    let reply = loop {
                        if let Some(v) = read(&mut ws) {
                            break v;
                        }
                        assert!(Instant::now() < until, "no answer to the offer");
                    };
                    assert_eq!(reply["id"], id);
                    let said = match reply["t"].as_str() {
                        Some("answer") => Ok(reply["sdp"].as_str().unwrap().to_string()),
                        _ => Err(reply["reason"].as_str().unwrap_or("?").to_string()),
                    };
                    if says_tx.send(DeskSays::Answer(said)).is_err() {
                        return;
                    }
                }
                let _ = read(&mut ws);
                if says_tx.send(DeskSays::Up).is_err() {
                    return;
                }
            }
        });
        Desk {
            addr,
            offers,
            says,
            pokes,
        }
    }

    /// The reply to an offer, if it has come.
    fn answer(&self) -> Option<Result<String, String>> {
        loop {
            match self.says.try_recv() {
                Ok(DeskSays::Answer(a)) => return Some(a),
                Ok(DeskSays::Up) => continue,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => panic!("the desk is gone"),
            }
        }
    }
}

// ---- the fake Windows -------------------------------------------------------------------

enum Inbound {
    Net(FromNet),
    NetExited,
}

struct NetChild {
    stdin: PipeWriter,
    thread: JoinHandle<Exit>,
}

/// The stand-in session helper: pictures down the media pipe until told to stop, and a
/// count of the `FEEDBACK` records that come back.
struct Pictures {
    stop: Arc<AtomicBool>,
    feedback: Arc<AtomicUsize>,
}

struct Win {
    inbound: Sender<Inbound>,
    /// The relay's two ends, as the Windows host keeps them (protocol.md 10.4).
    video_to_net: Slot,
    feedback_to_session: Slot,
    net: Option<NetChild>,
    pictures: Option<Pictures>,
    status: Status,
    filters: Vec<Vec<Ipv4Addr>>,
    to_session: Vec<ToSession>,
    audits: Vec<Event>,
    net_log: Arc<Mutex<Vec<String>>>,
    /// The net helper's `FEEDBACK` pipe is never read: every write to it blocks.
    feedback_stuck: bool,
    /// What the session helper asks the link for (`RATES`), once its first `FEEDBACK`
    /// is in, as the real one does.
    rates: Option<Rates>,
    /// `rates` is written at once, before any `FEEDBACK`, which can be before the net
    /// helper knows the connection is up.
    rates_first: bool,
}

/// A `FEEDBACK` pipe whose reader never reads: every write blocks for good.
struct Stuck;

impl Write for Stuck {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        loop {
            thread::park();
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Win {
    fn new(inbound: Sender<Inbound>) -> Win {
        Win {
            inbound,
            video_to_net: Arc::default(),
            feedback_to_session: Arc::default(),
            net: None,
            pictures: None,
            status: Status {
                connected: true,
                self_node: peer("pc", PC),
                peers: vec![peer("ipad", IPAD), peer("stranger", STRANGER)],
            },
            filters: Vec::new(),
            to_session: Vec::new(),
            audits: Vec::new(),
            net_log: Arc::default(),
            feedback_stuck: false,
            rates: None,
            rates_first: false,
        }
    }

    fn stop_pictures(&mut self) {
        if let Some(p) = self.pictures.take() {
            p.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Host for Win {
    fn start_net_helper(&mut self) -> bool {
        let (sup_in, stdin) = std::io::pipe().unwrap();
        let (mut stdout_r, stdout) = std::io::pipe().unwrap();
        // Its media pipe: VIDEO in from the relay, FEEDBACK out to it.
        let (video_r, video_w) = std::io::pipe().unwrap();
        let (feedback_r, feedback_w) = std::io::pipe().unwrap();
        *self.video_to_net.lock().unwrap() = Some(Box::new(video_w));
        let to_session = self.feedback_to_session.clone();
        thread::spawn(move || relay_feedback(feedback_r, &to_session));
        let feedback: Box<dyn Write + Send> = if self.feedback_stuck {
            Box::new(Stuck)
        } else {
            Box::new(feedback_w)
        };
        let media = Media {
            video: Box::new(video_r),
            feedback,
        };
        let log = self.net_log.clone();
        let thread = thread::spawn(move || {
            hive_desktop_net::run(sup_in, stdout, Some(media), |line| {
                log.lock().unwrap().push(line.to_string());
            })
        });
        let inbound = self.inbound.clone();
        thread::spawn(move || {
            let mut deframer = Deframer::new(CONTROL_FRAME_MAX);
            let mut buf = vec![0; 64 * 1024];
            loop {
                let n = match stdout_r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                deframer.push(&buf[..n]);
                while let Ok(Some(frame)) = deframer.next_frame() {
                    let record = FromNet::decode(&frame).expect("the net helper's records");
                    if inbound.send(Inbound::Net(record)).is_err() {
                        return;
                    }
                }
            }
            let _ = inbound.send(Inbound::NetExited);
        });
        self.net = Some(NetChild { stdin, thread });
        true
    }

    fn stop_net_helper(&mut self) {
        self.to_net(ToNet::Stop);
        if let Some(child) = self.net.take() {
            drop(child.stdin);
            assert_eq!(child.thread.join().unwrap(), Exit::Stopped);
        }
    }

    fn to_net(&mut self, record: ToNet) {
        if let Some(child) = &mut self.net {
            let bytes = record.encode().expect("a record within its bounds");
            let _ = child.stdin.write_all(&bytes);
        }
    }

    fn start_session_helper(&mut self) -> bool {
        // What the Windows host does (protocol.md 10.4): the session helper's own media
        // pipe, relayed to whichever net helper runs.
        let (video_r, mut video_w) = std::io::pipe().unwrap();
        let (mut feedback_r, feedback_w) = std::io::pipe().unwrap();
        *self.feedback_to_session.lock().unwrap() = Some(Box::new(feedback_w));
        let to_net = self.video_to_net.clone();
        thread::spawn(move || relay_video(video_r, &to_net));

        let stop = Arc::new(AtomicBool::new(false));
        let feedback = Arc::new(AtomicUsize::new(0));
        {
            let stop = stop.clone();
            let feedback = feedback.clone();
            let mut rates = self.rates;
            let rates_first = self.rates_first;
            thread::spawn(move || {
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    if (rates_first || feedback.load(Ordering::Relaxed) > 0)
                        && let Some(r) = rates.take()
                        && video_w.write_all(&r.encode()).is_err()
                    {
                        return;
                    }
                    let keyframe = n.is_multiple_of(30);
                    let mut frame = vec![0, 0, 0, 1, if keyframe { 0x65 } else { 0x41 }];
                    frame.extend_from_slice(MARK);
                    frame.extend_from_slice(format!("{n:08}").as_bytes());
                    frame.resize(1200, b'x');
                    if video_w
                        .write_all(&encode_video(n * 33_333, keyframe, &frame))
                        .is_err()
                    {
                        return;
                    }
                    n += 1;
                    thread::sleep(Duration::from_millis(33));
                }
            });
        }
        {
            let feedback = feedback.clone();
            thread::spawn(move || {
                let mut deframer = Deframer::new(MEDIA_FRAME_MAX);
                let mut buf = vec![0; 4096];
                while let Ok(n) = feedback_r.read(&mut buf) {
                    if n == 0 {
                        return;
                    }
                    deframer.push(&buf[..n]);
                    while let Ok(Some(frame)) = deframer.next_frame() {
                        assert_eq!(frame.kind, FEEDBACK);
                        feedback.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
        self.pictures = Some(Pictures { stop, feedback });
        true
    }

    fn stop_session_helper(&mut self) {
        self.stop_pictures();
    }

    fn to_session(&mut self, record: ToSession) {
        self.to_session.push(record);
    }

    fn install_filters(&mut self, _port: u16, allowlist: &[Ipv4Addr]) -> bool {
        self.filters.push(allowlist.to_vec());
        true
    }

    fn remove_filters(&mut self) {}

    fn tailnet(&mut self) -> Option<Status> {
        Some(self.status.clone())
    }

    fn whois(&mut self, addr: Ipv4Addr) -> Option<Peer> {
        self.status.peers.iter().find(|p| p.addr == addr).cloned()
    }

    fn write_status(&mut self, _json: &str) {}

    fn audit(&mut self, _unix_ms: u64, event: &Event) -> bool {
        self.audits.push(event.clone());
        true
    }

    fn save_devices(&mut self, _devices: &[DeviceRecord]) -> bool {
        true
    }

    fn save_off(&mut self, _off: bool) -> bool {
        true
    }
}

// ---- the world --------------------------------------------------------------------------

struct World {
    t0: Instant,
    win: Win,
    sup: Supervisor<WebAuthnCheck>,
    inbound: Receiver<Inbound>,
    pinned: [u8; 65],
    port: u16,
    desk: Desk,
    peer_ups: Vec<Ipv4Addr>,
    link_up: bool,
    /// When each datagram reached the client, and its size.
    arrived: Vec<(Instant, usize)>,
}

impl World {
    fn now(&self) -> Now {
        Now {
            mono_ms: 1_000_000 + self.t0.elapsed().as_millis() as u64,
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
        }
    }

    fn new() -> World {
        World::with(|_| {})
    }

    /// A world whose fake Windows is set up by `setup` before the supervisor boots.
    fn with(setup: impl FnOnce(&mut Win)) -> World {
        let desk = Desk::start();
        let port = free_udp_port();
        let (tx, inbound) = mpsc::channel();
        let mut win = Win::new(tx);
        setup(&mut win);
        let identity = IdentityKey::generate().unwrap();
        let pinned = identity.public();
        let t0 = Instant::now();
        let boot = Boot {
            settings: Settings {
                origin: ORIGIN.into(),
                rp_id: "pc.example".into(),
                port,
                desk: desk.addr,
                owner_sid: "S-1-5-21-1-2-3-1001".into(),
                tiles: Tiles::default(),
            },
            identity,
            pairing: PAIRING,
            passkeys: WebAuthnCheck,
            devices: vec![DeviceRecord {
                label: "iPad".into(),
                stable_id: "ipad".into(),
                credential_id: CRED.to_vec(),
                public: passkey().public(),
                counter: 0,
                enrolled_s: 1_796_000_000,
            }],
            off: false,
            locked: false,
            console: true,
            version: "e2e",
        };
        let now = Now {
            mono_ms: 1_000_000,
            unix_ms: 1_796_600_000_000,
        };
        let sup = Supervisor::new(now, boot, &mut win);
        World {
            t0,
            win,
            sup,
            inbound,
            pinned,
            port,
            desk,
            peer_ups: Vec::new(),
            link_up: false,
            arrived: Vec::new(),
        }
    }

    /// Passes the net helper's records to the supervisor and runs its timers.
    fn pump(&mut self) {
        while let Ok(i) = self.inbound.try_recv() {
            let now = self.now();
            match i {
                Inbound::Net(record) => {
                    match &record {
                        FromNet::PeerUp { addr, .. } => self.peer_ups.push(*addr),
                        FromNet::Link(up) => self.link_up = *up,
                        _ => {}
                    }
                    self.sup.from_net(now, record, &mut self.win);
                }
                Inbound::NetExited => {}
            }
        }
        let now = self.now();
        self.sup.tick(now, &mut self.win);
    }

    fn arm(&mut self) {
        let now = self.now();
        self.sup.control(now, 200, &mut self.win);
        assert_eq!(self.sup.state(), State::Armed);
        assert_eq!(self.win.filters, vec![vec![IPAD]]);
        // The supervisor proves the link through the net helper, and the net helper
        // reports it up.
        let until = Instant::now() + Duration::from_secs(5);
        while !self.link_up && Instant::now() < until {
            self.pump();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(self.link_up, "the net helper reports the desk link up");
    }

    /// A client at `addr`: its socket, and its session with the agent's answer taken.
    fn client(&mut self, addr: Ipv4Addr) -> (UdpSocket, Session) {
        let socket = UdpSocket::bind((addr, 0)).unwrap();
        socket.set_nonblocking(true).unwrap();
        let local = socket.local_addr().unwrap();
        let mut key = passkey();
        let signoff = SignOff::Passkey(Box::new(move |th, _| Some(key.sign(th))));
        let (mut session, offer) = Session::new(
            Instant::now(),
            local,
            self.pinned,
            ORIGIN,
            Intent::Open,
            signoff,
        )
        .unwrap();
        // The net helper asks nothing of the supervisor to answer, but keep the
        // supervisor running meanwhile, as the service does.
        self.desk.offers.send(offer).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let answer = loop {
            if let Some(a) = self.desk.answer() {
                break a.expect("the agent answers");
            }
            assert!(Instant::now() < until, "no answer from the desk");
            self.pump();
            thread::sleep(Duration::from_millis(2));
        };
        let candidate = session
            .accept_answer(&answer, AnswerScope::Loopback)
            .unwrap();
        assert_eq!(candidate, SocketAddrV4::new(PC, self.port));
        (socket, session)
    }

    /// Runs the world for `span`, driving the client; returns what the client saw.
    fn run(
        &mut self,
        socket: &UdpSocket,
        client: &mut Session,
        span: Duration,
    ) -> Vec<SessionEvent> {
        let local = socket.local_addr().unwrap();
        let mut events = Vec::new();
        let mut buf = vec![0; 2048];
        let end = Instant::now() + span;
        while Instant::now() < end {
            self.pump();
            while let Ok((n, source)) = socket.recv_from(&mut buf) {
                self.arrived.push((Instant::now(), n));
                client.receive(Instant::now(), source, local, &buf[..n]);
            }
            client.handle_timeout(Instant::now());
            while let Some(d) = client.poll_transmit() {
                let _ = socket.send_to(&d.contents, d.destination);
            }
            while let Some(e) = client.poll_event() {
                events.push(e);
            }
            thread::sleep(Duration::from_millis(1));
        }
        events
    }
}

#[test]
fn a_signed_off_client_gets_the_picture_through_the_net_helper() {
    let mut w = World::new();
    w.arm();

    let (socket, mut client) = w.client(IPAD);
    let events = w.run(&socket, &mut client, Duration::from_secs(4));
    let log = w.win.net_log.lock().unwrap().clone();

    assert!(
        events.iter().any(|e| matches!(e, SessionEvent::Ready(_))),
        "the client signs off: {events:?}\nnet helper: {log:?}"
    );
    assert_eq!(w.sup.state(), State::Live);
    assert!(w.peer_ups.contains(&IPAD), "{:?}", w.peer_ups);
    assert!(
        w.win
            .to_session
            .iter()
            .any(|r| matches!(r, ToSession::Start(_))),
        "the session helper is started only after the sign-off"
    );

    let frames: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Frame(f) => Some(f),
            _ => None,
        })
        .collect();
    assert!(
        frames.len() >= 10,
        "pictures reach the client: {} frames\nnet helper: {log:?}",
        frames.len()
    );
    assert!(
        frames
            .iter()
            .all(|f| f.data.windows(MARK.len()).any(|w| w == MARK))
    );
    assert!(frames.iter().any(|f| f.keyframe));
    let fed = w
        .win
        .pictures
        .as_ref()
        .unwrap()
        .feedback
        .load(Ordering::Relaxed);
    assert!(fed >= 5, "FEEDBACK reaches the session helper: {fed}");
    assert!(
        w.desk.pokes.load(Ordering::Relaxed) >= 1,
        "the status change reaches the desk as a poke"
    );

    // Stopping the service ends the session and stops the net helper (STOP).
    let now = w.now();
    w.sup.stopping(now, &mut w.win);
    w.win.stop_pictures();
    let until = Instant::now() + Duration::from_secs(5);
    while w.win.net.is_some() && Instant::now() < until {
        w.pump();
        thread::sleep(Duration::from_millis(5));
    }
    assert!(w.win.net.is_none(), "the net helper was stopped");
}

/// kbit/s that reached the client over the last `span` before `end`.
fn kbps_before(arrived: &[(Instant, usize)], end: Instant, span: Duration) -> f64 {
    let bytes: usize = arrived
        .iter()
        .filter(|(t, _)| *t > end - span && *t <= end)
        .map(|(_, n)| n)
        .sum();
    bytes as f64 * 8.0 / span.as_secs_f64() / 1000.0
}

/// The picture with and without `RATES`: kbit/s on the wire over the last 2 of 6 s.
fn wire_kbps(rates: Option<Rates>, rates_first: bool) -> (f64, Vec<String>) {
    let mut w = World::with(|win| {
        win.rates = rates;
        win.rates_first = rates_first;
    });
    w.arm();
    let (socket, mut client) = w.client(IPAD);
    let events = w.run(&socket, &mut client, Duration::from_secs(6));
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Ready(_))));
    let end = Instant::now();
    let kbps = kbps_before(&w.arrived, end, Duration::from_secs(2));
    let log = w.win.net_log.lock().unwrap().clone();
    let now = w.now();
    w.sup.stopping(now, &mut w.win);
    w.win.stop_pictures();
    (kbps, log)
}

#[test]
fn rates_from_the_session_helper_reach_the_link() {
    // The stand-in sends 1,200 bytes 30 times a second: about 290 kbit/s of picture.
    let rates = Rates {
        padding_kbps: 1_500,
        desired_kbps: 3_000,
    };
    let (plain, _) = wire_kbps(None, false);
    let (padded, log) = wire_kbps(Some(rates), false);
    // Sent before the net helper knows the connection is up, they are applied once it is.
    let (early, early_log) = wire_kbps(Some(rates), true);
    assert!(
        plain < 600.0,
        "without RATES the link carries the picture only: {plain:.0} kbit/s"
    );
    assert!(
        padded > 2.0 * plain && padded > 900.0,
        "RATES through the supervisor's relay sets the link padding: {padded:.0} kbit/s \
         against {plain:.0} without\nnet helper: {log:?}"
    );
    assert!(
        early > 2.0 * plain && early > 900.0,
        "RATES sent before the connection is up still reach the link: {early:.0} kbit/s \
         against {plain:.0} without\nnet helper: {early_log:?}"
    );
}

#[test]
fn rates_end_with_a_connection_that_goes_by_itself() {
    let rates = Rates {
        padding_kbps: 1_500,
        desired_kbps: 3_000,
    };
    let mut w = World::with(|win| win.rates = Some(rates));
    w.arm();
    let (socket, mut client) = w.client(IPAD);
    let events = w.run(&socket, &mut client, Duration::from_secs(6));
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Ready(_))));
    let padded = kbps_before(&w.arrived, Instant::now(), Duration::from_secs(2));
    assert!(
        padded > 900.0,
        "the first connection is padded: {padded:.0} kbit/s"
    );

    // The client goes silent: nobody drops the connection, the link finds it gone.
    drop(client);
    drop(socket);
    let until = Instant::now() + Duration::from_secs(90);
    while !w.win.to_session.contains(&ToSession::Detached) {
        assert!(Instant::now() < until, "the silent connection never ended");
        w.pump();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(w.sup.state(), State::Live, "the session waits for a return");

    // The session helper that carries on sends no RATES of its own here, so whatever
    // the link pads to on the connection that comes back is left from the one that went.
    w.arrived.clear();
    let (socket, mut client) = w.client(IPAD);
    let events = w.run(&socket, &mut client, Duration::from_secs(6));
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Ready(_))));
    assert!(
        events.iter().any(|e| matches!(e, SessionEvent::Frame(_))),
        "pictures reach the connection that came back"
    );
    let after = kbps_before(&w.arrived, Instant::now(), Duration::from_secs(2));
    let log = w.win.net_log.lock().unwrap().clone();
    assert!(
        after < 600.0,
        "the connection that came back carries the picture only: {after:.0} kbit/s\n\
         net helper: {log:?}"
    );

    let now = w.now();
    w.sup.stopping(now, &mut w.win);
    w.win.stop_pictures();
}

#[test]
fn a_stranger_off_the_allowlist_never_reaches_the_supervisor() {
    let mut w = World::new();
    w.arm();

    // The stranger is on the tailnet and gets an answer (the desk carries offers from the
    // page alone), but every datagram it sends is dropped unread.
    let (socket, mut client) = w.client(STRANGER);
    let events = w.run(&socket, &mut client, Duration::from_secs(3));

    assert!(
        !events.iter().any(|e| matches!(e, SessionEvent::Ready(_))),
        "{events:?}"
    );
    assert!(w.peer_ups.is_empty(), "{:?}", w.peer_ups);
    assert_eq!(w.sup.state(), State::Armed);
    assert_ne!(
        socket.local_addr().unwrap().ip(),
        IpAddr::V4(IPAD),
        "the test's own premise"
    );
}

#[test]
fn a_feedback_reader_that_never_reads_does_not_stop_the_pictures() {
    let mut w = World::with(|win| win.feedback_stuck = true);
    w.arm();

    let (socket, mut client) = w.client(IPAD);
    let frames = |events: &[SessionEvent]| {
        events
            .iter()
            .filter(|e| matches!(e, SessionEvent::Frame(_)))
            .count()
    };
    // Well past FEEDBACK_EVERY times the writer's queue: the writer blocked on its first
    // record and the queue behind it filled long ago.
    let early = w.run(&socket, &mut client, Duration::from_secs(2));
    let _ = w.run(&socket, &mut client, Duration::from_secs(5));
    let late = w.run(&socket, &mut client, Duration::from_secs(1));
    let log = w.win.net_log.lock().unwrap().clone();

    assert!(
        early.iter().any(|e| matches!(e, SessionEvent::Ready(_))),
        "the client signs off: {early:?}\nnet helper: {log:?}"
    );
    assert!(
        frames(&early) >= 10,
        "pictures reach the client at first: {}\nnet helper: {log:?}",
        frames(&early)
    );
    assert!(
        frames(&late) >= 10,
        "pictures still reach the client in the last second: {}\nnet helper: {log:?}",
        frames(&late)
    );
    assert_eq!(w.sup.state(), State::Live);
    let fed = w
        .win
        .pictures
        .as_ref()
        .unwrap()
        .feedback
        .load(Ordering::Relaxed);
    assert_eq!(fed, 0, "the test's own premise: no FEEDBACK gets through");
}
