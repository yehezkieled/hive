//! The test agent end to end with the scripted client over a clean simulated link:
//! sign-off, refusals, input, the session's timers and coming back.
//!
//! The passkey is a stand-in: the check accepts an answer whose client data is the hex of
//! the expected challenge, from an enrolled credential. It proves the agent asks for and
//! checks the right challenge; the real check is the auth lane's.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use hive_desktop_client::{Session, SessionEvent, SignOff};
use hive_desktop_keys::IdentityKey;
use hive_desktop_netsim::{Net, Profile};
use hive_desktop_rtc::Channel;
use hive_desktop_rtc::sdp::AnswerScope;
use hive_desktop_test_agent::agent::{Credential, Device, PasskeyCheck, Settings, TestAgent};
use hive_desktop_test_agent::encode::{Synthetic, read_synthetic};
use hive_desktop_wire::msg::{
    AuthC2s, AuthS2c, Button, CtlC2s, CtlS2c, EndReason, Notice, Purpose, TileOutcome,
};
use hive_desktop_wire::signoff::{Assertion, Intent, RefuseReason};

const AGENT: &str = "100.64.0.1:48446";
const PHONE: &str = "100.64.0.2:50000";
const ORIGIN: &str = "https://pc.tailnet.example:8446";
const CRED: &[u8] = b"cred-1";

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

/// Accepts an answer from an enrolled credential whose client data is hex(challenge).
struct StandIn;

impl PasskeyCheck for StandIn {
    fn check(
        &self,
        enrolled: &[Credential],
        challenge: &[u8; 32],
        a: &Assertion,
        origin: &str,
    ) -> bool {
        origin == ORIGIN
            && enrolled.iter().any(|c| c.id == a.credential_id)
            && a.client_data_json == hex::encode(challenge).into_bytes()
    }
}

fn answer(credential: &[u8], challenge: &[u8; 32]) -> Assertion {
    Assertion {
        credential_id: credential.to_vec(),
        authenticator_data: vec![1; 37],
        client_data_json: hex::encode(challenge).into_bytes(),
        signature: vec![0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01],
    }
}

fn passkey() -> SignOff {
    SignOff::Passkey(Box::new(|th, creds| {
        assert_eq!(
            creds,
            &[CRED.to_vec()],
            "the agent lists the device's credentials"
        );
        Some(answer(CRED, th))
    }))
}

struct World {
    net: Net<TestAgent, Session>,
    pinned: [u8; 65],
    events: Vec<(Duration, SessionEvent)>,
}

fn settings() -> Settings {
    let device = Device {
        label: "iPad".into(),
        address: addr(PHONE).ip(),
        credentials: vec![Credential {
            id: CRED.to_vec(),
            public: [4; 65],
        }],
    };
    let mut s = Settings::new(addr(AGENT), ORIGIN, vec![device]);
    s.passkeys = Box::new(StandIn);
    s.desktop = (640, 360);
    s
}

fn world(settings: Settings, intent: Intent, signoff: SignOff, local: &str) -> World {
    let t0 = Instant::now();
    let identity = IdentityKey::generate().unwrap();
    let pinned = identity.public();
    let mut agent = TestAgent::new(settings, identity, Box::new(Synthetic::default()), t0);
    let (mut client, offer) =
        Session::new(t0, addr(local), pinned, ORIGIN, intent, signoff).unwrap();
    let answer = agent.offer(t0, &offer).unwrap();
    client.accept_answer(&answer, AnswerScope::Tailnet).unwrap();
    World {
        net: Net::new(agent, client, &Profile::clean(), 1, t0),
        pinned,
        events: Vec::new(),
    }
}

impl World {
    fn run(&mut self, span: Duration) {
        let end = self.net.elapsed() + span;
        while self.net.elapsed() < end {
            self.net.step(Duration::from_millis(1));
            while let Some(e) = self.net.b.poll_event() {
                self.events.push((self.net.elapsed(), e));
            }
        }
    }

    fn ready(&self) -> bool {
        self.events
            .iter()
            .any(|(_, e)| matches!(e, SessionEvent::Ready(_)))
    }

    fn find(&self, f: impl Fn(&SessionEvent) -> bool) -> Option<&SessionEvent> {
        self.events.iter().map(|(_, e)| e).find(|e| f(e))
    }

    fn log(&mut self) -> Vec<String> {
        std::iter::from_fn(|| self.net.a.poll_log()).collect()
    }
}

#[test]
fn signs_off_with_a_passkey_and_serves_the_picture() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    let Some(SessionEvent::Ready(ready)) = w.find(|e| matches!(e, SessionEvent::Ready(_))) else {
        panic!("no READY: {:?}", w.events)
    };
    assert!(!ready.came_back);
    assert_eq!(ready.label, "iPad");
    assert_eq!((ready.idle_s, ready.silence_s), (900, 60));
    assert_eq!(ready.ends_ms - ready.now_ms, 3_600_000);
    assert_eq!(ready.secure_until_ms - ready.now_ms, 300_000);

    // SCREEN first on ctl, then the pointer and APPS.
    let ctl: Vec<&CtlS2c> = w
        .events
        .iter()
        .filter_map(|(_, e)| {
            if let SessionEvent::Ctl(c) = e {
                Some(c)
            } else {
                None
            }
        })
        .collect();
    let CtlS2c::Screen(screen) = ctl[0] else {
        panic!("SCREEN is not first: {ctl:?}")
    };
    assert_eq!(screen.desktop_size, (640, 360));
    assert_eq!(screen.rung, 3, "the start is rung 3");
    assert_eq!(screen.encoded, (320, 180));
    assert!(matches!(ctl[1], CtlS2c::CursorShape(_)));
    assert!(matches!(ctl[2], CtlS2c::CursorUse { visible: true, .. }));
    assert_eq!(ctl[3], &CtlS2c::Apps(vec![]));

    // The picture: a key frame first, then frames that keep coming.
    let frames: Vec<_> = w
        .events
        .iter()
        .filter_map(|(t, e)| {
            if let SessionEvent::Frame(f) = e {
                Some((*t, f.clone()))
            } else {
                None
            }
        })
        .collect();
    assert!(frames.len() > 20, "{} frames", frames.len());
    assert!(frames[0].1.keyframe);
    assert!(read_synthetic(&frames[0].1.data).is_some());
    let ready_at = w
        .events
        .iter()
        .find(|(_, e)| matches!(e, SessionEvent::Ready(_)))
        .unwrap()
        .0;
    assert!(frames[0].0 >= ready_at, "no picture before READY");
}

#[test]
fn no_fitting_decode_size_stops_video_and_reports_the_condition() {
    let mut settings = settings();
    settings.desktop = (3440, 1440);
    settings.max_decode_pixels = Some(500_000);
    let mut w = world(settings, Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));

    assert!(
        w.ready(),
        "sign-off still completes without a supported picture"
    );
    assert!(
        w.events
            .iter()
            .all(|(_, event)| !matches!(event, SessionEvent::Frame(_))),
        "the agent must not send frames above the device's decode limit"
    );
    let conn = *w.net.a.transport().connections().first().unwrap();
    assert!(w.net.a.no_rung_fits(conn));
    assert!(w.log().iter().any(|line| {
        line == &format!("no-rung-fits conn={conn}: this device cannot decode the smallest picture")
    }));
}

#[test]
fn input_reaches_the_picture() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    assert!(w.ready());
    // Press the middle of block 5 (column 1, row 1 of a 4 × 3 grid on the top 3/4).
    let (px, py) = w.net.a.pattern().block_centre(5);
    let x = ((px * 65535 + 319) / 639) as u16;
    let y = ((py * 65535 + 179) / 359) as u16;
    let press = |down| CtlC2s::Button {
        gen_: 1,
        button: Button::Left,
        down,
        x,
        y,
    };
    assert!(w.net.b.send_ctl(&press(true)));
    assert!(w.net.b.send_ctl(&press(false)));
    assert!(w.net.b.send_ctl(&CtlC2s::Key {
        gen_: 1,
        down: true,
        extended: false,
        scancode: 0x1e
    }));
    assert!(w.net.b.send_ctl(&CtlC2s::Text {
        gen_: 1,
        text: "hi there".into()
    }));
    // A press for another `gen` is dropped; a release for another `gen` is applied.
    assert!(w.net.b.send_ctl(&CtlC2s::Button {
        gen_: 7,
        button: Button::Left,
        down: true,
        x,
        y
    }));
    assert!(w.net.b.send_ctl(&CtlC2s::Tile { tile: 2, arg: 0 }));
    assert!(w.net.b.send_ctl(&CtlC2s::Tile { tile: 5, arg: 3 }));
    w.run(Duration::from_millis(300));
    let pattern = w.net.a.pattern();
    assert_eq!(
        pattern.state().blocks[5],
        1,
        "one press, the stale one dropped"
    );
    assert_eq!(pattern.keys(), vec![0x1e]);
    assert_eq!(pattern.typed(), "hi there");
    let last = w
        .events
        .iter()
        .rev()
        .find_map(|(_, e)| {
            if let SessionEvent::Frame(f) = e {
                read_synthetic(&f.data)
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(last.blocks[5], 1, "the picture shows it");
    assert!(
        w.find(|e| *e
            == SessionEvent::Ctl(CtlS2c::TileResult {
                tile: 2,
                arg: 0,
                result: TileOutcome::Unavailable
            }))
        .is_some()
    );
    assert!(
        w.find(|e| *e
            == SessionEvent::Ctl(CtlS2c::TileResult {
                tile: 5,
                arg: 3,
                result: TileOutcome::NoSuch
            }))
        .is_some()
    );
}

#[test]
fn a_wrong_identity_stops_before_the_passkey() {
    // The client pins another agent's key: the signature does not verify, so it stops
    // without asking the passkey (section 6.4, step 5).
    let t0 = Instant::now();
    let other = IdentityKey::generate().unwrap().public();
    let never = SignOff::Passkey(Box::new(|_, _| panic!("the passkey must not be asked")));
    let (client, offer) =
        Session::new(t0, addr(PHONE), other, ORIGIN, Intent::Open, never).unwrap();
    let identity = IdentityKey::generate().unwrap();
    assert_ne!(identity.public(), other);
    let mut agent = TestAgent::new(settings(), identity, Box::new(Synthetic::default()), t0);
    let answer = agent.offer(t0, &offer).unwrap();
    let mut client = client;
    client.accept_answer(&answer, AnswerScope::Tailnet).unwrap();
    let mut w = World {
        net: Net::new(agent, client, &Profile::clean(), 2, t0),
        pinned: other,
        events: Vec::new(),
    };
    w.run(Duration::from_secs(2));
    assert!(
        w.find(|e| *e == SessionEvent::NotYourAgent).is_some(),
        "{:?}",
        w.events
    );
    assert!(!w.ready());
}

#[test]
fn every_failed_check_is_refuse_3() {
    // A passkey answer to another challenge.
    let wrong = SignOff::Passkey(Box::new(|_, _| Some(answer(CRED, &[0; 32]))));
    let mut w = world(settings(), Intent::Open, wrong, PHONE);
    w.run(Duration::from_secs(2));
    assert!(
        w.find(|e| *e == SessionEvent::Refused(RefuseReason::Refused))
            .is_some(),
        "{:?}",
        w.events
    );
    assert!(w.log().iter().any(|l| l.contains("word=passkey")));
    assert!(!w.net.a.live());

    // A credential not enrolled for the device.
    let stranger = SignOff::Passkey(Box::new(|th, _| Some(answer(b"other", th))));
    let mut w = world(settings(), Intent::Open, stranger, PHONE);
    w.run(Duration::from_secs(2));
    assert!(
        w.find(|e| *e == SessionEvent::Refused(RefuseReason::Refused))
            .is_some()
    );

    // The check that refuses every passkey (`NoPasskeyCheck`; the default is `WebAuthnCheck`).
    let mut s = settings();
    s.passkeys = Box::new(hive_desktop_test_agent::agent::NoPasskeyCheck);
    let mut w = world(s, Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    assert!(
        w.find(|e| *e == SessionEvent::Refused(RefuseReason::Refused))
            .is_some()
    );
}

#[test]
fn enrol_is_closed_and_a_device_must_be_enrolled() {
    let mut w = world(settings(), Intent::Enrol, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    assert!(
        w.find(|e| *e == SessionEvent::Refused(RefuseReason::EnrolClosed))
            .is_some()
    );

    // A device with no passkeys: the challenge lists none, and any answer is refused.
    let mut s = settings();
    s.devices[0].credentials.clear();
    let listed = SignOff::Passkey(Box::new(|th, creds| {
        assert!(creds.is_empty());
        Some(answer(CRED, th))
    }));
    let mut w = world(s, Intent::Open, listed, PHONE);
    w.run(Duration::from_secs(2));
    assert!(
        w.find(|e| *e == SessionEvent::Refused(RefuseReason::Refused))
            .is_some(),
        "{:?}",
        w.events
    );
}

#[test]
fn intent_off_turns_the_agent_off() {
    let mut w = world(settings(), Intent::Off, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    assert!(w.net.a.is_off());
    assert!(
        w.find(|e| *e == SessionEvent::Protocol("not READY".into()))
            .is_some(),
        "OFF_DONE comes in place of READY"
    );
    let (_, offer) = Session::new(
        w.net.now(),
        addr(PHONE),
        w.pinned,
        ORIGIN,
        Intent::Open,
        passkey(),
    )
    .unwrap();
    let refused = w.net.a.offer(w.net.now(), &offer).unwrap_err();
    assert_eq!(refused.word(), "off");
}

#[test]
fn close_ends_the_session_with_reason_1() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    assert!(w.net.b.send_auth(&AuthC2s::Close));
    w.run(Duration::from_secs(1));
    assert!(
        w.find(|e| *e == SessionEvent::Ended(EndReason::Closed))
            .is_some()
    );
    assert!(!w.net.a.live());
}

#[test]
fn a_bad_frame_ends_the_session_with_reason_9() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    assert!(w.net.b.send_raw(Channel::Ctl, &[0u8; 40]));
    w.run(Duration::from_secs(1));
    assert!(
        w.find(|e| *e == SessionEvent::Ended(EndReason::Protocol))
            .is_some(),
        "{:?}",
        w.events.last()
    );
}

#[test]
fn early_frames_drop_the_connection() {
    let never = SignOff::Passkey(Box::new(|_, _| None));
    let mut w = world(settings(), Intent::Open, never, PHONE);
    w.run(Duration::from_millis(500));
    for _ in 0..16 {
        w.net.b.send_raw(Channel::Ptr, &[1, 2, 3]);
    }
    w.run(Duration::from_secs(2));
    assert!(w.log().iter().any(|l| l.starts_with("early-frames")));
    assert!(w.net.a.transport().connections().is_empty());
}

#[test]
fn touches_fail_three_times_then_the_session_ends() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    let th = w.net.b.th().unwrap();
    // A good touch extends the session.
    assert!(w.net.b.send_auth(&AuthC2s::TouchReq(Purpose::Extend)));
    w.run(Duration::from_millis(100));
    let nonce = w
        .events
        .iter()
        .find_map(|(_, e)| match e {
            SessionEvent::Auth(AuthS2c::TouchChallenge { nonce, .. }) => Some(*nonce),
            _ => None,
        })
        .unwrap();
    let challenge = hive_desktop_keys::touch_challenge(&th, Purpose::Extend as u8, &nonce);
    assert!(
        w.net
            .b
            .send_auth(&AuthC2s::TouchAssert(answer(CRED, &challenge)))
    );
    w.run(Duration::from_millis(100));
    assert!(
        w.find(|e| matches!(
            e,
            SessionEvent::Auth(AuthS2c::TouchResult {
                ok: true,
                purpose: Purpose::Extend,
                ..
            })
        ))
        .is_some()
    );
    // Three bad ones end it.
    for _ in 0..3 {
        w.net.b.send_auth(&AuthC2s::TouchReq(Purpose::Secure));
        w.run(Duration::from_millis(50));
        w.net
            .b
            .send_auth(&AuthC2s::TouchAssert(answer(CRED, &[0; 32])));
        w.run(Duration::from_millis(50));
    }
    assert!(
        w.find(|e| *e == SessionEvent::Ended(EndReason::Protocol))
            .is_some()
    );
}

#[test]
fn idle_warns_then_ends_the_session() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    // The client keeps alive every 5 s, so silence never comes while it runs, but a
    // keepalive is not input: idle comes 900 s after the last input (here, READY).
    w.run(Duration::from_secs(835));
    assert!(
        w.find(|e| matches!(e, SessionEvent::Auth(AuthS2c::Notice(Notice::IdleIn(_)))))
            .is_none()
    );
    w.run(Duration::from_secs(20));
    assert!(
        w.find(|e| matches!(e, SessionEvent::Auth(AuthS2c::Notice(Notice::IdleIn(60)))))
            .is_some()
    );
    w.run(Duration::from_secs(60));
    assert!(
        w.find(|e| *e == SessionEvent::Ended(EndReason::Idle))
            .is_some()
    );
}

#[test]
fn silence_ends_the_session() {
    // Nothing gets through from 5 s to 125 s: the agent ends the session after 60 s of
    // silence.
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    let mut profile = Profile::clean();
    profile.blackout = Some(hive_desktop_netsim::Blackout {
        first: Duration::from_secs(5),
        every: Duration::from_secs(1000),
        length: Duration::from_secs(120),
    });
    let World { net, pinned, .. } = w;
    let start = net.now();
    w = World {
        net: Net::new(net.a, net.b, &profile, 4, start),
        pinned,
        events: Vec::new(),
    };
    w.run(Duration::from_secs(4));
    assert!(w.ready());
    // The agent last heard the client at sign-off, about 1 s in (the first
    // keepalive, due at about 6 s, falls in the blackout): the end is due near 61 s.
    w.run(Duration::from_secs(51));
    assert!(
        w.net.a.live(),
        "the session waits out the silence window: {:?}",
        w.log()
    );
    w.run(Duration::from_secs(10));
    assert!(!w.net.a.live());
    let log = w.log();
    assert!(
        log.iter()
            .any(|l| l.starts_with("end reason=") && l.contains("silence")),
        "{log:?}"
    );
}

/// The rung of the last `SCREEN` among `events`.
fn last_rung<'a>(events: impl IntoIterator<Item = &'a SessionEvent>) -> Option<u8> {
    events
        .into_iter()
        .filter_map(|e| match e {
            SessionEvent::Ctl(CtlS2c::Screen(s)) => Some(s.rung),
            _ => None,
        })
        .last()
}

/// The link drops for `gap` (nothing gets through either way, as when a phone loses its
/// network), then the same device connects again from a new port and signs off. Returns
/// what the new connection saw in its first 3 s.
fn drop_and_come_back(mut w: World, gap: Duration) -> (World, Vec<SessionEvent>) {
    let mut dark = Profile::clean();
    dark.blackout = Some(hive_desktop_netsim::Blackout {
        first: Duration::ZERO,
        every: Duration::from_secs(10_000),
        length: Duration::from_secs(5_000),
    });
    let World {
        net,
        pinned,
        events,
        ..
    } = w;
    let start = net.now();
    w = World {
        net: Net::new(net.a, net.b, &dark, 5, start),
        pinned,
        events,
    };
    w.run(gap);
    let now = w.net.now();
    let (mut again, offer) = Session::new(
        now,
        addr("100.64.0.2:50003"),
        w.pinned,
        ORIGIN,
        Intent::Open,
        passkey(),
    )
    .unwrap();
    let answer = w.net.a.offer(now, &offer).unwrap();
    again.accept_answer(&answer, AnswerScope::Tailnet).unwrap();
    let World { net, pinned, .. } = w;
    let mut net = Net::new(net.a, again, &Profile::clean(), 6, now);
    let mut seen = Vec::new();
    for _ in 0..3000 {
        net.step(Duration::from_millis(1));
        while let Some(e) = net.b.poll_event() {
            seen.push(e);
        }
    }
    let w = World {
        net,
        pinned,
        events: Vec::new(),
    };
    (w, seen)
}

/// protocol.md section 4.5: within the 60 s the session carries on, with the same id and
/// end time, and ladder.md section 4 starts the picture one rung below the one it had.
#[test]
fn coming_back_after_40_s_without_a_link_keeps_the_session_one_rung_lower() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(10));
    let Some(SessionEvent::Ready(first)) = w.find(|e| matches!(e, SessionEvent::Ready(_))).cloned()
    else {
        panic!()
    };
    let had = last_rung(w.events.iter().map(|(_, e)| e)).expect("a SCREEN");
    let (mut w, seen) = drop_and_come_back(w, Duration::from_secs(40));
    let Some(SessionEvent::Ready(back)) = seen.iter().find(|e| matches!(e, SessionEvent::Ready(_)))
    else {
        panic!("{seen:?} {:?}", w.log())
    };
    assert!(back.came_back);
    assert_eq!(back.session_id, first.session_id);
    assert_eq!(back.ends_ms, first.ends_ms);
    let first_screen = seen
        .iter()
        .find_map(|e| match e {
            SessionEvent::Ctl(CtlS2c::Screen(s)) => Some(s.rung),
            _ => None,
        })
        .expect("a SCREEN");
    assert_eq!(first_screen, (had + 1).min(4), "had rung {had}");
    assert!(
        seen.iter().any(|e| matches!(e, SessionEvent::Frame(_))),
        "the picture comes back"
    );
}

/// protocol.md section 4.5: after the 60 s the session has ended, and opening again is a
/// new session.
#[test]
fn coming_back_after_70_s_without_a_link_is_a_new_session() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    let Some(SessionEvent::Ready(first)) = w.find(|e| matches!(e, SessionEvent::Ready(_))).cloned()
    else {
        panic!()
    };
    let (mut w, seen) = drop_and_come_back(w, Duration::from_secs(70));
    let log = w.log();
    assert!(
        log.iter()
            .any(|l| l.starts_with("end reason=") && l.contains("silence")),
        "{log:?}"
    );
    let Some(SessionEvent::Ready(back)) = seen.iter().find(|e| matches!(e, SessionEvent::Ready(_)))
    else {
        panic!("{seen:?} {log:?}")
    };
    assert!(!back.came_back);
    assert_ne!(back.session_id, first.session_id);
}

#[test]
fn coming_back_keeps_the_session() {
    let mut w = world(settings(), Intent::Open, passkey(), PHONE);
    w.run(Duration::from_secs(2));
    let Some(SessionEvent::Ready(first)) = w.find(|e| matches!(e, SessionEvent::Ready(_))).cloned()
    else {
        panic!()
    };
    // A second connection from the same device signs off: the old one gets END 5, the
    // session carries on with the same id and end.
    let now = w.net.now();
    let (mut again, offer) = Session::new(
        now,
        addr("100.64.0.2:50002"),
        w.pinned,
        ORIGIN,
        Intent::Open,
        passkey(),
    )
    .unwrap();
    let answer = w.net.a.offer(now, &offer).unwrap();
    again.accept_answer(&answer, AnswerScope::Tailnet).unwrap();
    let World {
        net, mut events, ..
    } = w;
    let old = net.b;
    let mut net2 = Net::new(net.a, again, &Profile::clean(), 3, now);
    let mut second = Vec::new();
    for _ in 0..2000 {
        net2.step(Duration::from_millis(1));
        while let Some(e) = net2.b.poll_event() {
            second.push(e);
        }
    }
    let Some(SessionEvent::Ready(back)) =
        second.iter().find(|e| matches!(e, SessionEvent::Ready(_)))
    else {
        panic!("{second:?}")
    };
    assert!(back.came_back);
    assert_eq!(back.session_id, first.session_id);
    assert_eq!(back.ends_ms, first.ends_ms);
    events.clear();
    drop(old);
    assert!(net2.a.live());
}
