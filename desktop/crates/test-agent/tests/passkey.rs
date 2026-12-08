//! The test agent with the auth lane's real passkey check, end to end: the scripted client
//! signs off with a software passkey, touches with it, and an answer from another key or
//! for another site is refused.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use hive_desktop_auth::Site;
use hive_desktop_auth::soft::SoftPasskey;
use hive_desktop_client::{Session, SessionEvent, SignOff};
use hive_desktop_keys::IdentityKey;
use hive_desktop_netsim::{Net, Profile};
use hive_desktop_rtc::sdp::AnswerScope;
use hive_desktop_test_agent::agent::{Credential, Device, Settings, TestAgent};
use hive_desktop_test_agent::encode::Synthetic;
use hive_desktop_wire::msg::{AuthC2s, AuthS2c, Purpose};
use hive_desktop_wire::signoff::{Intent, RefuseReason};

const AGENT: &str = "100.64.0.1:48446";
const PHONE: &str = "100.64.0.2:50000";
const ORIGIN: &str = "https://pc.tailnet.example:8446";
const CRED: &[u8] = b"cred-1";

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn passkey(seed: u8, origin: &str) -> SoftPasskey {
    SoftPasskey::new(&[seed; 32], CRED, Site::from_origin(origin).unwrap())
}

/// A test agent with the default settings, so the default passkey check, and the
/// passkey of seed 1 enrolled.
fn world(answering: SoftPasskey) -> Net<TestAgent, Session> {
    let device = Device {
        label: "iPad".into(),
        address: addr(PHONE).ip(),
        credentials: vec![Credential {
            id: CRED.to_vec(),
            public: passkey(1, ORIGIN).public(),
        }],
    };
    let mut settings = Settings::new(addr(AGENT), ORIGIN, vec![device]);
    settings.desktop = (640, 360);
    let t0 = Instant::now();
    let identity = IdentityKey::generate().unwrap();
    let pinned = identity.public();
    let agent = TestAgent::new(settings, identity, Box::new(Synthetic::default()), t0);
    let mut answering = answering;
    let signoff = SignOff::Passkey(Box::new(move |th, _| Some(answering.sign(th))));
    let (mut client, offer) =
        Session::new(t0, addr(PHONE), pinned, ORIGIN, Intent::Open, signoff).unwrap();
    let mut agent = agent;
    let answer = agent.offer(t0, &offer).unwrap();
    client.accept_answer(&answer, AnswerScope::Tailnet).unwrap();
    Net::new(agent, client, &Profile::clean(), 1, t0)
}

fn run(net: &mut Net<TestAgent, Session>, span: Duration) -> Vec<SessionEvent> {
    let end = net.elapsed() + span;
    let mut events = Vec::new();
    while net.elapsed() < end {
        net.step(Duration::from_millis(1));
        while let Some(e) = net.b.poll_event() {
            events.push(e);
        }
    }
    events
}

#[test]
fn the_enrolled_passkey_signs_off_and_touches() {
    let mut net = world(passkey(1, ORIGIN));
    let events = run(&mut net, Duration::from_secs(2));
    assert!(
        events.iter().any(|e| matches!(e, SessionEvent::Ready(_))),
        "{events:?}"
    );

    // A touch to extend, answered by the same passkey.
    let mut pk = passkey(1, ORIGIN);
    let th = net.b.th().unwrap();
    assert!(net.b.send_auth(&AuthC2s::TouchReq(Purpose::Extend)));
    let nonce = run(&mut net, Duration::from_millis(500))
        .into_iter()
        .find_map(|e| match e {
            SessionEvent::Auth(AuthS2c::TouchChallenge { nonce, .. }) => Some(nonce),
            _ => None,
        })
        .expect("a touch challenge");
    let challenge = hive_desktop_keys::touch_challenge(&th, Purpose::Extend as u8, &nonce);
    assert!(net.b.send_auth(&AuthC2s::TouchAssert(pk.sign(&challenge))));
    let verified = run(&mut net, Duration::from_millis(500))
        .into_iter()
        .find_map(|e| match e {
            SessionEvent::Auth(AuthS2c::TouchResult { ok, .. }) => Some(ok),
            _ => None,
        });
    assert_eq!(verified, Some(true));
}

#[test]
fn another_key_is_refused() {
    let mut net = world(passkey(2, ORIGIN));
    let events = run(&mut net, Duration::from_secs(2));
    assert!(
        events.contains(&SessionEvent::Refused(RefuseReason::Refused)),
        "{events:?}"
    );
    assert!(!events.iter().any(|e| matches!(e, SessionEvent::Ready(_))));
}

#[test]
fn an_answer_made_for_another_site_is_refused() {
    let mut net = world(passkey(1, "https://elsewhere.example"));
    let events = run(&mut net, Duration::from_secs(2));
    assert!(
        events.contains(&SessionEvent::Refused(RefuseReason::Refused)),
        "{events:?}"
    );
}
