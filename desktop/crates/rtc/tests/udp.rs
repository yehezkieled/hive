//! The agent and the client over real UDP sockets on this machine.

use std::time::{Duration, Instant};

use hive_desktop_rtc::Channel;
use hive_desktop_rtc::agent::{Agent, AgentConfig, AgentEvent};
use hive_desktop_rtc::client::{Client, ClientEvent};
use hive_desktop_rtc::sdp::AnswerScope;
use hive_desktop_rtc::udp::Pump;

#[test]
fn over_real_udp_sockets_on_loopback() {
    let mut agent_pump = Pump::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let mut client_pump = Pump::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let mut agent = Agent::new(AgentConfig::new(
        agent_pump.local_addr(),
        vec![client_pump.local_addr().ip()],
    ));
    let (mut client, offer) = Client::new(Instant::now(), client_pump.local_addr()).unwrap();
    let (conn, answer) = agent.accept_offer(Instant::now(), &offer).unwrap();
    assert!(
        client.accept_answer(&answer).is_err(),
        "loopback is not a tailnet address"
    );
    let (mut client, offer) = Client::new(Instant::now(), client_pump.local_addr()).unwrap();
    agent.drop_peer(conn);
    let (conn, answer) = agent.accept_offer(Instant::now(), &offer).unwrap();
    client
        .accept_answer_in(&answer, AnswerScope::Loopback)
        .unwrap();

    let end = Instant::now() + Duration::from_secs(10);
    let mut sent = false;
    let mut got = None;
    let mut frame = None;
    while Instant::now() < end && (got.is_none() || frame.is_none()) {
        let soon = Instant::now() + Duration::from_millis(2);
        agent_pump.pump(&mut agent, soon).unwrap();
        client_pump.pump(&mut client, soon).unwrap();
        while let Some(e) = client.poll_event() {
            match e {
                ClientEvent::ChannelOpen(Channel::Ctl) => {
                    sent = client.send(Channel::Ctl, b"hello")
                }
                ClientEvent::Frame(f) => frame = Some(f),
                _ => {}
            }
        }
        while let Some(e) = agent.poll_event() {
            match e {
                AgentEvent::Data {
                    channel: Channel::Ctl,
                    data,
                    ..
                } => got = Some(data),
                AgentEvent::ChannelOpen {
                    channel: Channel::Auth,
                    ..
                } => {
                    agent
                        .write_video(Instant::now(), conn, 0, &[0, 0, 0, 1, 0x65, 9, 9, 9])
                        .unwrap();
                }
                _ => {}
            }
        }
    }
    assert!(sent);
    assert_eq!(got.as_deref(), Some(&b"hello"[..]));
    assert_eq!(
        &frame.expect("a frame").data[..],
        &[0, 0, 0, 1, 0x65, 9, 9, 9]
    );
}
