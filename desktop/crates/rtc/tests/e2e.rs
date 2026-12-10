//! The agent and the client over a clean wire, in virtual time.

use std::cell::{Cell, RefCell};
use std::net::{IpAddr, SocketAddr};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hive_desktop_rtc::agent::{Agent, AgentConfig, AgentEvent, OfferRefused};
use hive_desktop_rtc::client::{Client, ClientEvent, Frame};
use hive_desktop_rtc::sdp::{self, AnswerError};
use hive_desktop_rtc::{Channel, Datagram, Endpoint, MAX_DATAGRAM};

const AGENT: &str = "100.64.0.1:48446";
const PHONE: &str = "100.64.0.2:50000";

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

/// Two endpoints and the datagrams between them, each delivered `delay` after it left.
struct Wire {
    now: Instant,
    delay: Duration,
    in_flight: Vec<(Instant, Datagram)>,
    largest: usize,
    sent_by_agent: usize,
    /// Whether to lose a datagram from the agent; it also sees every one sent.
    lose: Box<dyn FnMut(&Datagram) -> bool>,
}

impl Wire {
    fn new(now: Instant) -> Wire {
        Wire {
            now,
            delay: Duration::from_millis(20),
            in_flight: Vec::new(),
            largest: 0,
            sent_by_agent: 0,
            lose: Box::new(|_| false),
        }
    }

    /// Runs both ends for `span`, 1 ms at a time; `each` sees every client event.
    fn run(
        &mut self,
        agent: &mut Agent,
        clients: &mut [&mut Client],
        span: Duration,
        mut each: impl FnMut(Instant, &mut Agent, &mut Client, ClientEvent),
    ) {
        let end = self.now + span;
        while self.now < end {
            while let Some(d) = agent.poll_transmit() {
                self.sent_by_agent += 1;
                self.largest = self.largest.max(d.contents.len());
                if !(self.lose)(&d) {
                    self.in_flight.push((self.now + self.delay, d));
                }
            }
            for c in clients.iter_mut() {
                while let Some(d) = c.poll_transmit() {
                    self.largest = self.largest.max(d.contents.len());
                    self.in_flight.push((self.now + self.delay, d));
                }
            }
            self.now += Duration::from_millis(1);
            let now = self.now;
            let (due, later): (Vec<_>, Vec<_>) =
                self.in_flight.drain(..).partition(|(t, _)| *t <= now);
            self.in_flight = later;
            for (_, d) in due {
                if d.destination == addr(AGENT) {
                    agent.receive(now, d.source, d.destination, &d.contents);
                } else if let Some(c) = clients.iter_mut().find(|c| c.local() == d.destination) {
                    c.receive(now, d.source, d.destination, &d.contents);
                }
            }
            agent.handle_timeout(now);
            for c in clients.iter_mut() {
                c.handle_timeout(now);
                while let Some(e) = c.poll_event() {
                    each(now, agent, c, e);
                }
            }
        }
    }
}

fn agent(now: Instant) -> Agent {
    let _ = now;
    Agent::new(AgentConfig::new(addr(AGENT), vec![addr(PHONE).ip()]))
}

/// The answer's video payload type and its resend (RTX) payload type.
fn video_pts(answer: &str) -> (u8, u8) {
    let video = answer
        .lines()
        .find_map(|l| l.strip_prefix("a=rtpmap:")?.strip_suffix(" H264/90000"))
        .and_then(|pt| pt.parse().ok())
        .expect("an H.264 payload type");
    let rtx = answer
        .lines()
        .find_map(|l| {
            let (pt, params) = l.strip_prefix("a=fmtp:")?.split_once(' ')?;
            (params == format!("apt={video}")).then_some(pt)
        })
        .and_then(|pt| pt.parse().ok())
        .expect("an RTX payload type");
    (video, rtx)
}

/// An RTP datagram's payload type and sequence number, and whether it has the padding bit.
/// SRTP leaves the header in the clear.
fn rtp(d: &Datagram) -> Option<(u8, u16, bool)> {
    let b = &d.contents;
    let rtp = b.len() >= 12 && b[0] >> 6 == 2 && !(192..=223).contains(&b[1]);
    rtp.then(|| {
        (
            b[1] & 0x7f,
            u16::from_be_bytes([b[2], b[3]]),
            b[0] & 0x20 != 0,
        )
    })
}

/// Sends `count` frames of `size` bytes, 33 ms apart, a key frame first, and runs the wire
/// until a second after the last; returns the frames the client got.
fn send_frames(
    wire: &mut Wire,
    agent: &mut Agent,
    client: &mut Client,
    conn: u32,
    count: u32,
    size: usize,
) -> Vec<Frame> {
    let mut frames = Vec::new();
    let mut next = wire.now;
    let end = wire.now + Duration::from_millis(33) * count + Duration::from_secs(1);
    let mut sent = 0u32;
    while wire.now < end {
        if wire.now >= next && sent < count {
            let mut frame = vec![0, 0, 0, 1, if sent == 0 { 0x65 } else { 0x41 }];
            frame.extend(std::iter::repeat_n(sent as u8, size));
            agent
                .write_video(wire.now, conn, u64::from(sent) * 33_333, &frame)
                .unwrap();
            sent += 1;
            next += Duration::from_millis(33);
        }
        wire.run(
            agent,
            &mut [client],
            Duration::from_millis(1),
            |_, _, _, e| {
                if let ClientEvent::Frame(f) = e {
                    frames.push(f);
                }
            },
        );
    }
    frames
}

fn connect(agent: &mut Agent, now: Instant, local: &str) -> (u32, Client, String) {
    let (mut client, offer) = Client::new(now, addr(local)).unwrap();
    let (conn, answer) = agent.accept_offer(now, &offer).unwrap();
    client.accept_answer(&answer).unwrap();
    (conn, client, answer)
}

#[test]
fn the_answer_follows_section_5_4() {
    let now = Instant::now();
    let mut agent = agent(now);
    let (_, client, answer) = connect(&mut agent, now, PHONE);
    drop(client);
    let candidates: Vec<&str> = answer
        .lines()
        .filter(|l| l.starts_with("a=candidate:"))
        .collect();
    assert_eq!(candidates.len(), 1, "{answer}");
    assert!(
        candidates[0].contains("100.64.0.1 48446 typ host"),
        "{}",
        candidates[0]
    );
    let lines: Vec<&str> = answer.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.starts_with("a=candidate:"))
        .unwrap();
    assert_eq!(lines[at + 1], "a=end-of-candidates");
    assert!(lines.contains(&"a=ice-lite"));
    assert!(lines.contains(&"a=sendonly"));
    // One H.264 payload type and its rtx, nothing else on the video line.
    let video = lines.iter().find(|l| l.starts_with("m=video")).unwrap();
    let pts: Vec<&str> = video.split(' ').skip(3).collect();
    assert_eq!(pts.len(), 2, "{video}");
    let h264: Vec<&&str> = lines.iter().filter(|l| l.contains(" H264/90000")).collect();
    assert_eq!(h264.len(), 1);
    // str0m's own offer lists High, so the agent picks High.
    assert!(answer.contains("profile-level-id=64"), "{answer}");
    assert!(answer.contains("packetization-mode=1"));
    assert!(answer.contains("a=max-message-size:16640"));
}

#[test]
fn signs_on_opens_three_channels_and_carries_data_and_video() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let (conn, mut client, _) = connect(&mut agent, t0, PHONE);

    let mut client_events = Vec::new();
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, e| client_events.push(e),
    );
    let mut agent_events = Vec::new();
    while let Some(e) = agent.poll_event() {
        agent_events.push(e);
    }
    assert!(client_events.contains(&ClientEvent::Connected));
    assert!(
        agent_events.contains(&AgentEvent::PeerUp {
            conn,
            remote: addr(PHONE)
        }),
        "{agent_events:?}"
    );
    for channel in Channel::ALL {
        assert!(
            client_events.contains(&ClientEvent::ChannelOpen(channel)),
            "{channel:?}"
        );
        assert!(
            agent_events.contains(&AgentEvent::ChannelOpen { conn, channel }),
            "{channel:?}"
        );
    }

    // Data both ways, on each channel the protocol uses in that direction.
    for channel in Channel::ALL {
        assert!(client.send(channel, &[channel.id() as u8; 40]));
    }
    assert!(agent.send(conn, Channel::Ctl, b"screen"));
    assert!(agent.send(conn, Channel::Auth, b"ready"));

    // Thirty frames of picture, a key frame first.
    let mut frames = Vec::new();
    let mut next = wire.now;
    let mut sent = 0u32;
    let mut got_data = Vec::new();
    for _ in 0..1000 {
        if wire.now >= next && sent < 30 {
            let mut frame = vec![0, 0, 0, 1, if sent == 0 { 0x65 } else { 0x41 }];
            frame.extend(std::iter::repeat_n(sent as u8, 4000));
            agent
                .write_video(wire.now, conn, u64::from(sent) * 33_333, &frame)
                .unwrap();
            sent += 1;
            next += Duration::from_millis(33);
        }
        wire.run(
            &mut agent,
            &mut [&mut client],
            Duration::from_millis(1),
            |_, _, _, e| match e {
                ClientEvent::Frame(f) => frames.push(f),
                ClientEvent::Data(c, d) => got_data.push((c, d)),
                _ => {}
            },
        );
    }
    assert_eq!(frames.len(), 30);
    assert!(frames[0].keyframe);
    assert!(frames.iter().all(|f| f.contiguous));
    assert!(
        frames.iter().all(|f| f.data.len() == 4005),
        "frames arrive whole"
    );
    assert_eq!(frames[0].playout_delay, Some((0, 0)), "play at once");
    assert!(got_data.contains(&(Channel::Ctl, b"screen".to_vec())));
    assert!(got_data.contains(&(Channel::Auth, b"ready".to_vec())));

    let mut data = Vec::new();
    while let Some(e) = agent.poll_event() {
        if let AgentEvent::Data {
            channel, data: d, ..
        } = e
        {
            data.push((channel, d));
        }
    }
    for channel in Channel::ALL {
        assert!(
            data.contains(&(channel, vec![channel.id() as u8; 40])),
            "{channel:?}"
        );
    }

    assert!(
        wire.largest <= MAX_DATAGRAM,
        "a datagram of {} bytes",
        wire.largest
    );
    assert_eq!(agent.drops().oversize, 0);
    let f = agent.feedback(wire.now, conn).unwrap();
    assert!(f.kbps > 0);
    assert!(
        f.rtt_ms >= 30 && f.rtt_ms <= 60,
        "round trip {} ms over a 40 ms wire",
        f.rtt_ms
    );
    assert_eq!(f.queue_ms, 0, "nothing waiting once the frames are out");
}

#[test]
fn a_key_frame_request_reaches_the_agent() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let (conn, mut client, _) = connect(&mut agent, t0, PHONE);
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    agent
        .write_video(wire.now, conn, 0, &[0, 0, 0, 1, 0x65, 1, 2, 3])
        .unwrap();
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(200),
        |_, _, _, _| {},
    );
    while agent.poll_event().is_some() {}
    assert!(client.request_keyframe());
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(200),
        |_, _, _, _| {},
    );
    let mut asked = false;
    while let Some(e) = agent.poll_event() {
        asked |= e == AgentEvent::KeyframeRequest { conn };
    }
    assert!(asked);
    assert!(agent.feedback(wire.now, conn).unwrap().keyframe);
    assert!(
        !agent.feedback(wire.now, conn).unwrap().keyframe,
        "read once"
    );
}

#[test]
fn the_queue_measures_picture_waiting() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let (conn, mut client, _) = connect(&mut agent, t0, PHONE);
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    // 2 MB at a 2 Mbit/s start takes seconds to pace out: the queue grows.
    for i in 0..10u64 {
        let mut frame = vec![0, 0, 0, 1, 0x41];
        frame.extend(std::iter::repeat_n(7u8, 200_000));
        agent
            .write_video(wire.now, conn, i * 33_333, &frame)
            .unwrap();
    }
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(400),
        |_, _, _, _| {},
    );
    let q = agent.feedback(wire.now, conn).unwrap().queue_ms;
    assert!(q >= 300, "queue {q} ms");
}

#[test]
fn the_allowlist_drops_strangers_unread() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let stranger = "100.64.0.9:50000";
    let (_, mut client, _) = connect(&mut agent, t0, stranger);
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    assert!(agent.drops().not_allowed > 0);
    assert!(
        !std::iter::from_fn(|| agent.poll_event()).any(|e| matches!(e, AgentEvent::PeerUp { .. }))
    );

    // Garbage from an allowed address is not claimed and harms nothing.
    agent.receive(
        wire.now,
        addr(PHONE),
        addr(AGENT),
        &[0xde, 0xad, 0xbe, 0xef],
    );
    assert!(agent.drops().unclaimed > 0);
    agent.receive(
        wire.now,
        addr(PHONE),
        addr(AGENT),
        &vec![0x80; MAX_DATAGRAM + 1],
    );
    assert_eq!(agent.drops().oversize, 1);
}

#[test]
fn two_connections_and_no_third() {
    let t0 = Instant::now();
    let mut agent = Agent::new(AgentConfig::new(
        addr(AGENT),
        vec![addr(PHONE).ip(), "100.64.0.3".parse::<IpAddr>().unwrap()],
    ));
    let mut wire = Wire::new(t0);
    let (a, mut first, _) = connect(&mut agent, t0, PHONE);
    let (b, mut second, _) = connect(&mut agent, t0, "100.64.0.3:50000");
    let (_, offer) = Client::new(t0, addr("100.64.0.3:50001")).unwrap();
    assert_eq!(
        agent.accept_offer(t0, &offer).unwrap_err(),
        OfferRefused::Busy
    );
    assert_eq!(OfferRefused::Busy.word(), "busy");

    // Both connect on the one port; each one's data stays its own.
    wire.run(
        &mut agent,
        &mut [&mut first, &mut second],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    assert!(first.send(Channel::Ctl, b"one"));
    assert!(second.send(Channel::Ctl, b"two"));
    wire.run(
        &mut agent,
        &mut [&mut first, &mut second],
        Duration::from_millis(200),
        |_, _, _, _| {},
    );
    let mut data = Vec::new();
    let mut up = Vec::new();
    while let Some(e) = agent.poll_event() {
        match e {
            AgentEvent::Data { conn, data: d, .. } => data.push((conn, d)),
            AgentEvent::PeerUp { conn, .. } => up.push(conn),
            _ => {}
        }
    }
    assert_eq!(up.len(), 2);
    assert!(data.contains(&(a, b"one".to_vec())) && data.contains(&(b, b"two".to_vec())));

    // Dropping one frees its place.
    agent.drop_peer(a);
    assert_eq!(agent.poll_event(), Some(AgentEvent::PeerDown { conn: a }));
    assert_eq!(agent.connections(), vec![b]);
    assert!(agent.accept_offer(wire.now, &offer).is_ok());
}

#[test]
fn a_connection_that_never_arrives_is_dropped() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let (_, offer) = Client::new(t0, addr(PHONE)).unwrap();
    let (conn, _) = agent.accept_offer(t0, &offer).unwrap();
    agent.handle_timeout(t0 + Duration::from_secs(29));
    assert_eq!(agent.connections(), vec![conn]);
    agent.handle_timeout(t0 + Duration::from_secs(30));
    assert!(agent.connections().is_empty());
    assert_eq!(agent.poll_event(), Some(AgentEvent::PeerDown { conn }));
}

#[test]
fn the_client_refuses_bad_answers() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let (_, offer) = Client::new(t0, addr(PHONE)).unwrap();
    let (_, answer) = agent.accept_offer(t0, &offer).unwrap();
    assert!(sdp::check_answer(&answer).is_ok());

    let candidate = answer
        .lines()
        .find(|l| l.starts_with("a=candidate:"))
        .unwrap();
    let two = answer.replace(candidate, &format!("{candidate}\r\n{candidate}"));
    assert_eq!(sdp::check_answer(&two), Err(AnswerError::CandidateCount(2)));
    let none = answer.replace(&format!("{candidate}\r\n"), "");
    assert_eq!(
        sdp::check_answer(&none),
        Err(AnswerError::CandidateCount(0))
    );
    let lan = answer.replace("100.64.0.1", "192.168.1.5");
    assert!(matches!(
        sdp::check_answer(&lan),
        Err(AnswerError::NotTailnet(_))
    ));
    let edge = answer.replace("100.64.0.1", "100.128.0.1");
    assert!(matches!(
        sdp::check_answer(&edge),
        Err(AnswerError::NotTailnet(_))
    ));
    let tcp = answer.replace(" udp ", " tcp ");
    assert_eq!(sdp::check_answer(&tcp), Err(AnswerError::Candidate));

    let (mut client, _) = Client::new(t0, addr(PHONE)).unwrap();
    assert!(client.accept_answer(&lan).is_err());
}

/// A loop that stalls between frames must not leave the agent asking to be woken in the
/// past: after two frames half a second apart and no timeout until well after the picture
/// went still, the next wake is not before now. Before, it stayed at the time padding would
/// have come on, and the net helper's loop span on it.
#[test]
fn a_stalled_loop_is_not_asked_to_wake_in_the_past() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let (conn, mut client, _) = connect(&mut agent, t0, PHONE);
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    let mut frame = vec![0, 0, 0, 1, 0x41];
    frame.extend(std::iter::repeat_n(7u8, 300));
    let t = wire.now;
    agent.write_video(t, conn, 0, &frame).unwrap();
    agent
        .write_video(t + Duration::from_millis(500), conn, 500_000, &frame)
        .unwrap();
    // Nothing runs again until 1.6 s after the first frame.
    let now = t + Duration::from_millis(1600);
    agent.handle_timeout(now);
    let wake = agent.poll_timeout().expect("a connection wants a wake");
    assert!(wake >= now, "asked to wake {:?} before now", now - wake);
}

/// Typing in a shell on a still screen is not motion: frames of a few hundred bytes, five
/// a second, set off no padding up to the encoder's bitrate. str0m pads by resending the
/// last packet, so padding here would be thousands of tiny packets a second.
#[test]
fn typing_on_a_still_screen_is_not_padded() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let (conn, mut client, _) = connect(&mut agent, t0, PHONE);
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    agent.set_bitrate(conn, 1_000, 1_000);
    let mut frame = vec![0, 0, 0, 1, 0x41];
    frame.extend(std::iter::repeat_n(7u8, 300));
    let before = wire.sent_by_agent;
    for i in 0..15u64 {
        agent
            .write_video(wire.now, conn, i * 200_000, &frame)
            .unwrap();
        wire.run(
            &mut agent,
            &mut [&mut client],
            Duration::from_millis(200),
            |_, _, _, _| {},
        );
    }
    // 3 s of typing: 15 frames, a packet each, plus str0m's reports and its own fixed
    // padding (50 kbit/s); padding up to 1 Mbit/s with 300-byte packets would be over
    // 1,000 packets.
    let sent = wire.sent_by_agent - before;
    assert!(sent < 400, "{sent} datagrams in 3 s of typing");
}

#[test]
fn a_resend_is_sent_again() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let (conn, mut client, answer) = connect(&mut agent, t0, PHONE);
    let (video, rtx) = video_pts(&answer);
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    // Lose the 40th video packet, then the resend that answers the NACK for it.
    let videos = Rc::new(Cell::new(0u32));
    let lost_resend = Rc::new(RefCell::new(None::<Vec<u8>>));
    let copies = Rc::new(Cell::new(0u32));
    let (v, lost, n) = (videos.clone(), lost_resend.clone(), copies.clone());
    wire.lose = Box::new(move |d| match rtp(d) {
        Some((pt, _, _)) if pt == video => {
            v.set(v.get() + 1);
            v.get() == 40
        }
        Some((pt, _, false)) if pt == rtx && v.get() >= 40 => {
            let mut lost = lost.borrow_mut();
            match lost.as_ref() {
                None => {
                    *lost = Some(d.contents.clone());
                    true
                }
                Some(c) => {
                    if *c == d.contents {
                        n.set(n.get() + 1);
                    }
                    false
                }
            }
        }
        _ => false,
    });
    let frames = send_frames(&mut wire, &mut agent, &mut client, conn, 30, 4000);
    assert!(lost_resend.borrow().is_some(), "a resend was lost");
    assert_eq!(
        copies.get(),
        1,
        "the lost resend went out once more, unchanged"
    );
    assert_eq!(agent.resends_copied(conn), Some(1));
    assert_eq!(frames.len(), 30);
    assert!(frames.iter().all(|f| f.contiguous), "the loss was repaired");
}

#[test]
fn padding_on_the_resend_type_is_not_copied() {
    let t0 = Instant::now();
    let mut agent = agent(t0);
    let mut wire = Wire::new(t0);
    let (conn, mut client, answer) = connect(&mut agent, t0, PHONE);
    let (_, rtx) = video_pts(&answer);
    wire.run(
        &mut agent,
        &mut [&mut client],
        Duration::from_millis(1500),
        |_, _, _, _| {},
    );
    let on_rtx = Rc::new(Cell::new(0u32));
    let n = on_rtx.clone();
    wire.lose = Box::new(move |d| {
        if rtp(d).is_some_and(|(pt, _, _)| pt == rtx) {
            n.set(n.get() + 1);
        }
        false
    });
    // A moving picture well under the rate it is padded to: str0m pads, in part with old
    // packets sent again on the RTX payload type. Nothing is lost, so nothing is copied.
    agent.set_bitrate(conn, 2_000, 2_000);
    let frames = send_frames(&mut wire, &mut agent, &mut client, conn, 90, 1500);
    assert_eq!(frames.len(), 90);
    assert!(on_rtx.get() > 0, "str0m padded on the RTX payload type");
    assert_eq!(agent.resends_copied(conn), Some(0));
}
