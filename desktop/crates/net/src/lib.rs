//! The net helper (protocol.md sections 5.3, 5.4, 6.9 step 5, 10.1, 10.4 and 10.8).
//!
//! `hive-desktop-net.exe` is the one part of the agent that reads the network. It runs at
//! low rights, holds no key and decides nothing: it binds the tailnet address and one UDP
//! port, answers offers as WebRTC's ICE-lite end ([`hive_desktop_rtc::Agent`]), drops
//! datagrams from addresses off the allowlist before reading them, keeps the desk link
//! with the supervisor as its prover, turns every data-channel message into one typed
//! record ([`hive_desktop_pipe::net::translate`]), and moves the picture from the session
//! helper (relayed by the supervisor, section 10.4) onto the connection the supervisor
//! names, with `FEEDBACK` back. The session helper's `RATES` steer that connection's
//! padding and probing.
//!
//! [`run`] is the whole program over any byte streams: the Windows `main` gives it its
//! inherited pipes, the tests give it in-memory ones. Everything here is portable and
//! tested on Linux.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hive_desktop_desklink::{LinkError, Prover, Report};
use hive_desktop_pipe::media::{Feedback, FromSession, Rates, decode_from_session};
use hive_desktop_pipe::net::{FromNet, ToNet, translate};
use hive_desktop_pipe::{CONTROL_FRAME_MAX, Deframer, MEDIA_FRAME_MAX};
use hive_desktop_rtc::agent::AgentEvent;
use hive_desktop_rtc::{Agent, AgentConfig, Channel, Endpoint, MAX_DATAGRAM};
use hive_desktop_wire::signoff::FromAgent;

/// How often the session helper hears how the link is doing.
pub const FEEDBACK_EVERY: Duration = Duration::from_millis(200);
/// How long the desk link waits for the supervisor's proof or ack verdict.
pub const PROVER_WAIT: Duration = Duration::from_secs(5);
/// How long the desk link waits for an offer's answer.
pub const ANSWER_WAIT: Duration = Duration::from_secs(5);
/// The longest the loop sleeps when nothing is due.
const IDLE_WAIT: Duration = Duration::from_millis(250);

/// The ends of one media pipe: `VIDEO` and `RATES` come in, `FEEDBACK` goes out.
pub struct Media {
    /// Read `VIDEO` and `RATES` records from here.
    pub video: Box<dyn Read + Send>,
    /// Write `FEEDBACK` records here.
    pub feedback: Box<dyn Write + Send>,
}

/// How the program ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// The supervisor sent `STOP`.
    Stopped,
    /// The supervisor's pipe closed or broke the contract.
    SupervisorGone,
    /// The UDP port could not be bound, or the socket failed.
    Socket(String),
}

impl Exit {
    /// The process exit code.
    pub fn code(&self) -> i32 {
        match self {
            Exit::Stopped | Exit::SupervisorGone => 0,
            Exit::Socket(_) => 3,
        }
    }
}

enum Ev {
    Sup(ToNet),
    SupGone(String),
    Datagram(SocketAddr, Vec<u8>),
    SocketFailed(String),
    Offer(String, Sender<Result<String, &'static str>>),
    Desk(Report),
    Video(hive_desktop_pipe::media::Video),
    Rates(Rates),
    MediaGone,
}

/// The supervisor's pipe, written from the loop and from the desk link's thread.
#[derive(Clone)]
struct Records(Arc<Mutex<Box<dyn Write + Send>>>);

impl Records {
    fn send(&self, record: &FromNet) -> bool {
        let bytes = record.encode();
        let Ok(mut out) = self.0.lock() else {
            return false;
        };
        out.write_all(&bytes).and_then(|()| out.flush()).is_ok()
    }
}

/// The desk link's prover: the supervisor holds the pairing key, so the helper passes the
/// desk's nonce and ack on and relays what comes back (section 5.3).
struct Relay {
    records: Records,
    replies: Receiver<ToNet>,
}

impl Relay {
    /// The supervisor's next reply. Replies that came after an earlier wait ran out are
    /// cleared before each request.
    fn reply(&self) -> Option<ToNet> {
        self.replies.recv_timeout(PROVER_WAIT).ok()
    }
}

impl Prover for Relay {
    fn prove(&mut self, desk_nonce: &[u8; 32]) -> Result<([u8; 32], [u8; 32]), LinkError> {
        while self.replies.try_recv().is_ok() {}
        if !self.records.send(&FromNet::LinkNonce(*desk_nonce)) {
            return Err(LinkError::Socket("the supervisor's pipe is closed".into()));
        }
        match self.reply() {
            Some(ToNet::LinkProof { agent_nonce, proof }) => Ok((agent_nonce, proof)),
            _ => Err(LinkError::Socket("no proof from the supervisor".into())),
        }
    }

    fn accept_ack(&mut self, ack: &[u8; 32]) -> bool {
        while self.replies.try_recv().is_ok() {}
        if !self.records.send(&FromNet::LinkAck(*ack)) {
            return false;
        }
        matches!(self.reply(), Some(ToNet::LinkAckResult(true)))
    }
}

fn read_supervisor(mut input: impl Read, events: Sender<Ev>) {
    let mut deframer = Deframer::new(CONTROL_FRAME_MAX);
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        let n = match input.read(&mut buffer) {
            Ok(0) => return drop(events.send(Ev::SupGone("its pipe closed".into()))),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return drop(events.send(Ev::SupGone(format!("reading its pipe: {e}")))),
        };
        deframer.push(&buffer[..n]);
        loop {
            let record = match deframer.next_frame() {
                Ok(Some(frame)) => ToNet::decode(&frame),
                Ok(None) => break,
                Err(e) => Err(e),
            };
            match record {
                Ok(r) => {
                    if events.send(Ev::Sup(r)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    return drop(events.send(Ev::SupGone(format!("a broken record: {e}"))));
                }
            }
        }
    }
}

fn read_media(mut input: Box<dyn Read + Send>, events: Sender<Ev>) {
    let mut deframer = Deframer::new(MEDIA_FRAME_MAX);
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let n = match input.read(&mut buffer) {
            Ok(0) | Err(_) => return drop(events.send(Ev::MediaGone)),
            Ok(n) => n,
        };
        deframer.push(&buffer[..n]);
        loop {
            match deframer
                .next_frame()
                .map(|f| f.map(|f| decode_from_session(&f)))
            {
                Ok(Some(Ok(record))) => {
                    let event = match record {
                        FromSession::Video(v) => Ev::Video(v),
                        FromSession::Rates(r) => Ev::Rates(r),
                    };
                    if events.send(event).is_err() {
                        return;
                    }
                }
                Ok(None) => break,
                // The supervisor sends whole VIDEO and RATES records only; anything else
                // ends the picture for this run.
                Ok(Some(Err(_))) | Err(_) => {
                    return drop(events.send(Ev::MediaGone));
                }
            }
        }
    }
}

fn read_socket(socket: UdpSocket, events: Sender<Ev>, stop: Arc<AtomicBool>) {
    // One byte more than allowed, so an oversize datagram is seen and dropped by the
    // transport rather than cut to size.
    let mut buffer = vec![0u8; MAX_DATAGRAM + 1];
    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buffer) {
            Ok((n, source)) => {
                if events
                    .send(Ev::Datagram(source, buffer[..n].to_vec()))
                    .is_err()
                {
                    return;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                        // A previous send's ICMP "port unreachable" surfaces here on
                        // Windows.
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(e) => {
                return drop(events.send(Ev::SocketFailed(format!("receiving: {e}"))));
            }
        }
    }
}

/// How many `FEEDBACK` records may wait for the pipe; more are dropped.
const FEEDBACK_QUEUE: usize = 4;

/// Writes `FEEDBACK` on a thread of its own, so a reader that stops reading never stalls
/// the loop that carries the connection. The thread ends when the pipe fails or the
/// sender is dropped.
fn write_feedback(mut out: Box<dyn Write + Send>) -> SyncSender<Vec<u8>> {
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(FEEDBACK_QUEUE);
    thread::spawn(move || {
        for bytes in rx {
            if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
                return;
            }
        }
    });
    tx
}

struct Running {
    agent: Agent,
    socket: UdpSocket,
    local: SocketAddr,
}

/// The net helper over its supervisor pipe and, when it has one, its media pipe. `log`
/// gets one line per thing worth knowing on a first run: what failed and why, never a
/// byte of a message.
pub fn run(
    supervisor_in: impl Read + Send + 'static,
    supervisor_out: impl Write + Send + 'static,
    media: Option<Media>,
    log: impl Fn(&str),
) -> Exit {
    let records = Records(Arc::new(Mutex::new(Box::new(supervisor_out))));
    let (events_tx, events) = mpsc::channel::<Ev>();
    {
        let events_tx = events_tx.clone();
        thread::spawn(move || read_supervisor(supervisor_in, events_tx));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let poke = Arc::new(AtomicBool::new(false));
    let (prover_tx, prover_rx) = mpsc::channel::<ToNet>();
    let mut prover_rx = Some(prover_rx);

    let mut running: Option<Running> = None;
    let mut video_to: Option<u32> = None;
    // What the session helper's ladder last asked the link for. One that comes before the
    // connection is up is applied when it is: the session helper sends it again only when
    // it changes.
    let mut rates: Option<Rates> = None;
    let mut feedback: Option<SyncSender<Vec<u8>>> = None;
    if let Some(m) = media {
        let events_tx = events_tx.clone();
        let video = m.video;
        thread::spawn(move || read_media(video, events_tx));
        feedback = Some(write_feedback(m.feedback));
    }
    let mut desk_up = false;
    let mut next_feedback = Instant::now();
    let mut send_failures = 0u64;

    let exit = loop {
        let now = Instant::now();
        let mut wake = now + IDLE_WAIT;
        if let Some(r) = &running
            && let Some(t) = r.agent.poll_timeout()
        {
            wake = wake.min(t);
        }
        if video_to.is_some() && feedback.is_some() {
            wake = wake.min(next_feedback);
        }
        let event = match events.recv_timeout(wake.saturating_duration_since(now)) {
            Ok(e) => Some(e),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break Exit::SupervisorGone,
        };
        let now = Instant::now();

        match event {
            None => {}
            Some(Ev::SupGone(why)) => {
                log(&format!("the supervisor is gone: {why}"));
                break Exit::SupervisorGone;
            }
            Some(Ev::SocketFailed(why)) => {
                log(&format!("the UDP socket failed: {why}"));
                break Exit::Socket(why);
            }
            Some(Ev::Sup(record)) => match record {
                ToNet::Start {
                    tailnet,
                    port,
                    desk,
                    allowlist,
                } => {
                    if running.is_some() {
                        log("a second START was ignored");
                        continue;
                    }
                    let local = SocketAddr::V4(SocketAddrV4::new(tailnet, port));
                    let socket = match UdpSocket::bind(local) {
                        Ok(s) => s,
                        Err(e) => {
                            let why = format!("binding udp {local}: {e}");
                            log(&why);
                            break Exit::Socket(why);
                        }
                    };
                    let reader = match socket
                        .try_clone()
                        .and_then(|s| s.set_read_timeout(Some(IDLE_WAIT)).map(|()| s))
                    {
                        Ok(s) => s,
                        Err(e) => {
                            let why = format!("preparing the socket: {e}");
                            log(&why);
                            break Exit::Socket(why);
                        }
                    };
                    {
                        let (events_tx, stop) = (events_tx.clone(), stop.clone());
                        thread::spawn(move || read_socket(reader, events_tx, stop));
                    }
                    let allow: Vec<IpAddr> = allowlist.iter().map(|a| IpAddr::V4(*a)).collect();
                    running = Some(Running {
                        agent: Agent::new(AgentConfig::new(local, allow)),
                        socket,
                        local,
                    });
                    log(&format!(
                        "listening on udp {local}; {} allowed; desk link to {desk}",
                        allowlist.len()
                    ));
                    if !records.send(&FromNet::Listening) {
                        break Exit::SupervisorGone;
                    }
                    if let Some(replies) = prover_rx.take() {
                        let relay = Relay {
                            records: records.clone(),
                            replies,
                        };
                        let (events_tx, stop, poke) =
                            (events_tx.clone(), stop.clone(), poke.clone());
                        thread::spawn(move || {
                            let offers = events_tx.clone();
                            hive_desktop_desklink::run_poked(
                                SocketAddr::V4(desk),
                                relay,
                                |sdp| {
                                    let (tx, rx) = mpsc::channel();
                                    offers
                                        .send(Ev::Offer(sdp.to_string(), tx))
                                        .map_err(|_| "busy")?;
                                    rx.recv_timeout(ANSWER_WAIT).map_err(|_| "busy")?
                                },
                                |report| drop(events_tx.send(Ev::Desk(report))),
                                || poke.swap(false, Ordering::Relaxed),
                                || stop.load(Ordering::Relaxed),
                            );
                        });
                    }
                }
                ToNet::LinkProof { .. } | ToNet::LinkAckResult(_) => {
                    let _ = prover_tx.send(record);
                }
                ToNet::Out {
                    conn,
                    channel,
                    bytes,
                } => {
                    if let Some(r) = &mut running
                        && !r.agent.send(conn, channel, &bytes)
                    {
                        log(&format!(
                            "a message for connection {conn} on {} was not sent",
                            channel.label()
                        ));
                    }
                }
                ToNet::PeerOk(conn) => {
                    video_to = Some(conn);
                    if let (Some(run), Some(r)) = (&mut running, rates) {
                        run.agent.set_bitrate(conn, r.padding_kbps, r.desired_kbps);
                    }
                }
                ToNet::PeerDrop(conn) => {
                    if video_to == Some(conn) {
                        video_to = None;
                        // Those were for the picture on that connection; the next one's
                        // ladder sends its own.
                        rates = None;
                    }
                    if let Some(r) = &mut running {
                        r.agent.drop_peer(conn);
                    }
                }
                ToNet::EnrolProve { conn, nonce } => {
                    if let (Some(r), Ok(bytes)) =
                        (&mut running, FromAgent::EnrolProve(nonce).encode())
                    {
                        r.agent.send(conn, Channel::Auth, &bytes);
                    }
                }
                ToNet::PokeDesk => poke.store(true, Ordering::Relaxed),
                ToNet::Stop => break Exit::Stopped,
            },
            Some(Ev::Offer(sdp, reply)) => {
                let answer = match &mut running {
                    Some(r) => r.agent.accept_offer(now, &sdp).map(|(conn, answer)| {
                        log(&format!("answered an offer as connection {conn}"));
                        answer
                    }),
                    None => Err(hive_desktop_rtc::OfferRefused::Busy),
                };
                let _ = reply.send(answer.map_err(|e| {
                    log(&format!("refused an offer: {e}"));
                    e.word()
                }));
            }
            Some(Ev::Desk(report)) => {
                let up = matches!(report, Report::Up);
                if let Report::Down(why) = &report
                    && desk_up
                {
                    log(&format!("the desk link went down: {why}"));
                }
                if up {
                    log("the desk link is up");
                }
                if up != desk_up {
                    desk_up = up;
                    if !records.send(&FromNet::Link(up)) {
                        break Exit::SupervisorGone;
                    }
                }
            }
            Some(Ev::Datagram(source, data)) => {
                if let Some(r) = &mut running {
                    let local = r.local;
                    r.agent.receive(now, source, local, &data);
                }
            }
            Some(Ev::Video(video)) => {
                if let (Some(r), Some(conn)) = (&mut running, video_to) {
                    // A frame before the video line is ready, or for a connection that
                    // just went, is dropped: the picture asks for a key frame anyway.
                    let _ = r
                        .agent
                        .write_video(now, conn, video.capture_us, &video.annex_b);
                }
            }
            Some(Ev::Rates(r)) => {
                rates = Some(r);
                if let (Some(run), Some(conn)) = (&mut running, video_to) {
                    run.agent.set_bitrate(conn, r.padding_kbps, r.desired_kbps);
                }
            }
            Some(Ev::MediaGone) => {
                log("the media pipe closed");
                feedback = None;
            }
        }

        let Some(r) = &mut running else {
            continue;
        };
        r.agent.handle_timeout(Instant::now());
        while let Some(d) = r.agent.poll_transmit() {
            if let Err(e) = r.socket.send_to(&d.contents, d.destination) {
                send_failures += 1;
                if send_failures.is_power_of_two() {
                    log(&format!(
                        "sending to {}: {e} ({send_failures} so far)",
                        d.destination
                    ));
                }
            }
        }
        let mut keyframe_asked = false;
        let mut gone = false;
        while let Some(event) = r.agent.poll_event() {
            let record = match event {
                AgentEvent::PeerUp { conn, remote } => match remote {
                    SocketAddr::V4(v4) => FromNet::PeerUp {
                        conn,
                        addr: *v4.ip(),
                        port: v4.port(),
                    },
                    SocketAddr::V6(_) => {
                        r.agent.drop_peer(conn);
                        continue;
                    }
                },
                AgentEvent::Data {
                    conn,
                    channel,
                    data,
                } => translate(conn, channel, &data),
                AgentEvent::PeerDown { conn } => {
                    if video_to == Some(conn) {
                        video_to = None;
                        rates = None;
                    }
                    FromNet::PeerDown { conn }
                }
                AgentEvent::KeyframeRequest { conn } => {
                    keyframe_asked |= video_to == Some(conn);
                    continue;
                }
                AgentEvent::ChannelOpen { .. } => continue,
            };
            if !records.send(&record) {
                gone = true;
                break;
            }
        }
        if gone {
            break Exit::SupervisorGone;
        }
        let now = Instant::now();
        if let (Some(conn), Some(out)) = (video_to, &mut feedback)
            && (keyframe_asked || now >= next_feedback)
        {
            next_feedback = now + FEEDBACK_EVERY;
            if let Some(f) = r.agent.feedback(now, conn) {
                let record = Feedback {
                    kbps: f.kbps,
                    rtt_ms: f.rtt_ms,
                    loss_permille: f.loss_permille,
                    queued_ms: f.queue_ms,
                    keyframe: f.keyframe || keyframe_asked,
                    padding: f.padding,
                };
                // A record that finds the queue full is dropped: the next one supersedes
                // it, and the loop never waits on the pipe.
                if let Err(TrySendError::Disconnected(_)) = out.try_send(record.encode()) {
                    log("the media pipe closed");
                    feedback = None;
                }
            }
        }
    };
    stop.store(true, Ordering::Relaxed);
    exit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipe whose reader never reads: every write blocks until the test ends.
    struct Stuck(Receiver<()>);

    impl Write for Stuck {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            let _ = self.0.recv();
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_reader_that_never_reads_never_stalls_feedback() {
        let (release, stuck) = mpsc::channel();
        let tx = write_feedback(Box::new(Stuck(stuck)));
        let started = Instant::now();
        let mut full = 0;
        for _ in 0..1000 {
            match tx.try_send(vec![0; 16]) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => full += 1,
                Err(TrySendError::Disconnected(_)) => panic!("the writer is gone too soon"),
            }
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(full >= 1000 - FEEDBACK_QUEUE - 1, "{full}");
        // Once the pipe fails, the sender hears so.
        drop(release);
        let until = Instant::now() + Duration::from_secs(5);
        while !matches!(tx.try_send(vec![0]), Err(TrySendError::Disconnected(_))) {
            assert!(Instant::now() < until, "the writer did not end");
            thread::sleep(Duration::from_millis(5));
        }
    }
}
