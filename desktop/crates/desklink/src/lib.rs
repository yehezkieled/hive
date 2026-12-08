//! The agent's end of the desk link (protocol.md section 5.3).
//!
//! A websocket from the agent to the desk on loopback. The desk sends a challenge, the
//! agent answers with a proof made with the pairing key, the desk answers with an ack the
//! agent checks; only then is the link up and the desk sends offers.
//!
//! [`Link`] is the protocol without I/O; [`run`] drives it over a real websocket, trying
//! again every 2 s. The proof and the ack check are behind [`Prover`], because in the
//! service the supervisor computes them and the net helper only relays.
//!
//! Every message is checked strictly: an unknown `t`, a missing or extra key, a value of
//! the wrong form, or a message over 32 KiB closes the link.

#![forbid(unsafe_code)]

use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The largest message either way.
pub const MAX_MESSAGE: usize = 32 * 1024;

/// How long to wait before trying again after the link drops.
pub const RETRY: Duration = Duration::from_secs(2);

/// The desk's path for the agent's link.
pub const PATH: &str = "/machine/desktop/agent";

/// The protocol version in `hello`.
pub const VERSION: u8 = 1;

/// Why the link closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// Over 32 KiB.
    TooLarge,
    /// Not one of the desk's messages, exactly.
    Malformed(String),
    /// A message the desk may not send now.
    OutOfOrder(&'static str),
    /// The desk's ack did not check out.
    BadAck,
    /// The websocket failed.
    Socket(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::TooLarge => f.write_str("a message over 32 KiB"),
            LinkError::Malformed(why) => write!(f, "a malformed message: {why}"),
            LinkError::OutOfOrder(what) => write!(f, "{what} out of order"),
            LinkError::BadAck => f.write_str("the desk's ack is wrong"),
            LinkError::Socket(why) => write!(f, "the websocket failed: {why}"),
        }
    }
}

impl std::error::Error for LinkError {}

/// What the desk sends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "t", rename_all = "lowercase", deny_unknown_fields)]
enum DeskWire {
    Challenge { nonce: String },
    Ok { ack: String },
    Offer { id: String, sdp: String },
}

/// What the agent sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase", deny_unknown_fields)]
enum AgentWire {
    Hello { v: u8, nonce: String, proof: String },
    Answer { id: String, sdp: String },
    Refuse { id: String, reason: String },
    Poke,
}

/// A message from the desk, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromDesk {
    /// The desk's 32-byte nonce.
    Challenge([u8; 32]),
    /// The desk's ack.
    Ok([u8; 32]),
    /// An offer to answer: its id (16 hex digits) and SDP.
    Offer {
        /// The offer's id, echoed in the answer.
        id: String,
        /// The client's offer.
        sdp: String,
    },
}

/// A message to the desk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToDesk {
    /// The agent's nonce and proof.
    Hello {
        /// The agent's 32-byte nonce.
        nonce: [u8; 32],
        /// The proof.
        proof: [u8; 32],
    },
    /// The answer to an offer.
    Answer {
        /// The offer's id.
        id: String,
        /// The answer's SDP.
        sdp: String,
    },
    /// No answer: `busy`, `offer` or `off`.
    Refuse {
        /// The offer's id.
        id: String,
        /// The word.
        reason: &'static str,
    },
    /// The status file changed.
    Poke,
}

fn hex_exact<const N: usize>(text: &str) -> Result<[u8; N], LinkError> {
    if text.len() != 2 * N
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(LinkError::Malformed(format!(
            "not {} lowercase hex digits",
            2 * N
        )));
    }
    let mut out = [0u8; N];
    hex::decode_to_slice(text, &mut out).map_err(|e| LinkError::Malformed(e.to_string()))?;
    Ok(out)
}

/// Reads one message from the desk.
pub fn parse(text: &str) -> Result<FromDesk, LinkError> {
    if text.len() > MAX_MESSAGE {
        return Err(LinkError::TooLarge);
    }
    let wire: DeskWire =
        serde_json::from_str(text).map_err(|e| LinkError::Malformed(e.to_string()))?;
    Ok(match wire {
        DeskWire::Challenge { nonce } => FromDesk::Challenge(hex_exact(&nonce)?),
        DeskWire::Ok { ack } => FromDesk::Ok(hex_exact(&ack)?),
        DeskWire::Offer { id, sdp } => {
            hex_exact::<8>(&id)?;
            FromDesk::Offer { id, sdp }
        }
    })
}

/// Writes one message to the desk.
pub fn render(message: &ToDesk) -> String {
    let wire = match message {
        ToDesk::Hello { nonce, proof } => AgentWire::Hello {
            v: VERSION,
            nonce: hex::encode(nonce),
            proof: hex::encode(proof),
        },
        ToDesk::Answer { id, sdp } => AgentWire::Answer {
            id: id.clone(),
            sdp: sdp.clone(),
        },
        ToDesk::Refuse { id, reason } => AgentWire::Refuse {
            id: id.clone(),
            reason: (*reason).to_string(),
        },
        ToDesk::Poke => AgentWire::Poke,
    };
    // Serializing these plain structs cannot fail.
    serde_json::to_string(&wire).unwrap_or_default()
}

/// Makes the proof and checks the ack. The service's supervisor does this; the test agent
/// does it with the pairing key itself.
pub trait Prover {
    /// The agent's fresh nonce and its proof for the desk's nonce.
    fn prove(&mut self, desk_nonce: &[u8; 32]) -> Result<([u8; 32], [u8; 32]), LinkError>;
    /// Whether the desk's ack is right, for the last proof made.
    fn accept_ack(&mut self, ack: &[u8; 32]) -> bool;
}

/// A [`Prover`] that holds the pairing key.
pub struct KeyProver {
    key: [u8; 32],
    last: Option<([u8; 32], [u8; 32])>,
}

impl KeyProver {
    /// From the 32-byte pairing key.
    pub fn new(key: [u8; 32]) -> KeyProver {
        KeyProver { key, last: None }
    }
}

impl Prover for KeyProver {
    fn prove(&mut self, desk_nonce: &[u8; 32]) -> Result<([u8; 32], [u8; 32]), LinkError> {
        let agent_nonce =
            hive_desktop_keys::random::<32>().map_err(|e| LinkError::Socket(e.to_string()))?;
        self.last = Some((*desk_nonce, agent_nonce));
        Ok((
            agent_nonce,
            hive_desktop_keys::link_proof(&self.key, desk_nonce, &agent_nonce),
        ))
    }

    fn accept_ack(&mut self, ack: &[u8; 32]) -> bool {
        self.last.take().is_some_and(|(desk, agent)| {
            hive_desktop_keys::link_ack_ok(&self.key, &desk, &agent, ack)
        })
    }
}

/// Where the link is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Waiting for the desk's challenge.
    Challenge,
    /// The proof is sent; waiting for the ack.
    Ack,
    /// The desk is proven; offers may come.
    Up,
}

/// What the link wants done after a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Send this to the desk.
    Send(ToDesk),
    /// The desk is proven: the link is up.
    Up,
    /// Answer this offer.
    Offer {
        /// The offer's id.
        id: String,
        /// The SDP.
        sdp: String,
    },
}

/// The link's protocol for one websocket.
pub struct Link<P: Prover> {
    prover: P,
    state: State,
}

impl<P: Prover> Link<P> {
    /// A new websocket, waiting for the challenge.
    pub fn new(prover: P) -> Link<P> {
        Link {
            prover,
            state: State::Challenge,
        }
    }

    /// Where it is.
    pub fn state(&self) -> State {
        self.state
    }

    /// Takes one text message from the desk. An error closes the link.
    pub fn on_message(&mut self, text: &str) -> Result<Step, LinkError> {
        match (self.state, parse(text)?) {
            (State::Challenge, FromDesk::Challenge(desk_nonce)) => {
                let (nonce, proof) = self.prover.prove(&desk_nonce)?;
                self.state = State::Ack;
                Ok(Step::Send(ToDesk::Hello { nonce, proof }))
            }
            (State::Ack, FromDesk::Ok(ack)) => {
                if !self.prover.accept_ack(&ack) {
                    return Err(LinkError::BadAck);
                }
                self.state = State::Up;
                Ok(Step::Up)
            }
            (State::Up, FromDesk::Offer { id, sdp }) => Ok(Step::Offer { id, sdp }),
            (_, FromDesk::Challenge(_)) => Err(LinkError::OutOfOrder("challenge")),
            (_, FromDesk::Ok(_)) => Err(LinkError::OutOfOrder("ok")),
            (_, FromDesk::Offer { .. }) => Err(LinkError::OutOfOrder("offer")),
        }
    }

    /// Gives the prover back.
    pub fn into_prover(self) -> P {
        self.prover
    }
}

/// What [`run`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The link is up (the desk is proven).
    Up,
    /// The link went down, and why.
    Down(String),
}

fn connect(desk: SocketAddr) -> Result<tungstenite::WebSocket<TcpStream>, LinkError> {
    let socket = |e: &dyn std::fmt::Display| LinkError::Socket(e.to_string());
    let stream =
        TcpStream::connect_timeout(&desk, Duration::from_secs(2)).map_err(|e| socket(&e))?;
    stream.set_nodelay(true).map_err(|e| socket(&e))?;
    // ws://127.0.0.1:port/...: the Host header is the desk's loopback address and port,
    // and no Origin header is sent.
    let url = format!("ws://{desk}{PATH}");
    let config = tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let (ws, _) = tungstenite::client::client_with_config(url.as_str(), stream, Some(config))
        .map_err(|e| socket(&e))?;
    Ok(ws)
}

/// Keeps the link to the desk at `desk` up until `stop` says so, trying again every 2 s.
///
/// `answer` is called for each offer and returns the answer's SDP, or the refusal word.
/// `report` hears when the link goes up and down. `stop` is asked between messages.
pub fn run<P: Prover>(
    desk: SocketAddr,
    prover: P,
    answer: impl FnMut(&str) -> Result<String, &'static str>,
    report: impl FnMut(Report),
    stop: impl Fn() -> bool,
) -> P {
    run_poked(desk, prover, answer, report, || false, stop)
}

/// [`run`], also sending `poke` while the link is up whenever `poke` says one is due (it
/// is asked at least every 250 ms). A poke due while the link is down is dropped: the desk
/// reads the status when the link comes up anyway.
pub fn run_poked<P: Prover>(
    desk: SocketAddr,
    mut prover: P,
    mut answer: impl FnMut(&str) -> Result<String, &'static str>,
    mut report: impl FnMut(Report),
    mut poke: impl FnMut() -> bool,
    stop: impl Fn() -> bool,
) -> P {
    while !stop() {
        let started = Instant::now();
        let outcome = match connect(desk) {
            Ok(mut ws) => {
                let mut link = Link::new(prover);
                let why = serve(
                    &mut ws,
                    &mut link,
                    &mut answer,
                    &mut report,
                    &mut poke,
                    &stop,
                );
                let _ = ws.close(None);
                prover = link.into_prover();
                why
            }
            Err(e) => e,
        };
        report(Report::Down(outcome.to_string()));
        poke();
        let wait = RETRY
            .saturating_sub(started.elapsed())
            .max(Duration::from_millis(100));
        let until = Instant::now() + wait;
        while Instant::now() < until && !stop() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    prover
}

fn serve<P: Prover>(
    ws: &mut tungstenite::WebSocket<TcpStream>,
    link: &mut Link<P>,
    answer: &mut impl FnMut(&str) -> Result<String, &'static str>,
    report: &mut impl FnMut(Report),
    poke: &mut impl FnMut() -> bool,
    stop: &impl Fn() -> bool,
) -> LinkError {
    use tungstenite::Message;
    let socket = |e: &dyn std::fmt::Display| LinkError::Socket(e.to_string());
    // Wake now and then to see whether to stop.
    if let Err(e) = ws
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)))
    {
        return socket(&e);
    }
    loop {
        if stop() {
            return LinkError::Socket("stopping".into());
        }
        if poke()
            && link.state() == State::Up
            && let Err(e) = ws.send(Message::text(render(&ToDesk::Poke)))
        {
            return socket(&e);
        }
        let message = match ws.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(tungstenite::Error::Capacity(_)) => return LinkError::TooLarge,
            Err(e) => return socket(&e),
        };
        let text = match message {
            Message::Text(t) => t,
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) => return LinkError::Socket("closed by the desk".into()),
            Message::Binary(_) | Message::Frame(_) => {
                return LinkError::Malformed("not a text message".into());
            }
        };
        let reply = match link.on_message(text.as_str()) {
            Ok(Step::Send(m)) => m,
            Ok(Step::Up) => {
                report(Report::Up);
                continue;
            }
            Ok(Step::Offer { id, sdp }) => match answer(&sdp) {
                Ok(sdp) => ToDesk::Answer { id, sdp },
                Err(reason) => ToDesk::Refuse { id, reason },
            },
            Err(e) => return e,
        };
        if let Err(e) = ws.send(Message::text(render(&reply))) {
            return socket(&e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn the_desks_messages_are_read_strictly() {
        assert!(matches!(
            parse(&format!(r#"{{"t":"challenge","nonce":"{N}"}}"#)),
            Ok(FromDesk::Challenge(_))
        ));
        assert!(matches!(
            parse(&format!(r#"{{"t":"ok","ack":"{N}"}}"#)),
            Ok(FromDesk::Ok(_))
        ));
        let offer = parse(r#"{"t":"offer","id":"0123456789abcdef","sdp":"v=0"}"#).unwrap();
        assert_eq!(
            offer,
            FromDesk::Offer {
                id: "0123456789abcdef".into(),
                sdp: "v=0".into()
            }
        );
        for bad in [
            format!(r#"{{"t":"challenge","nonce":"{N}","x":1}}"#),
            format!(r#"{{"t":"challenge","nonce":"{}"}}"#, &N[2..]),
            format!(r#"{{"t":"challenge","nonce":"{}"}}"#, N.to_uppercase()),
            format!(r#"{{"t":"hello","nonce":"{N}"}}"#),
            r#"{"t":"offer","id":"0123","sdp":"v=0"}"#.to_string(),
            r#"{"t":"offer","sdp":"v=0"}"#.to_string(),
            r#"{"t":"offer","id":"0123456789abcdef","id":"0123456789abcdef","sdp":"v=0"}"#
                .to_string(),
            r#"{"nonce":"x"}"#.to_string(),
            "not json".to_string(),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
        let big = format!(
            r#"{{"t":"offer","id":"0123456789abcdef","sdp":"{}"}}"#,
            "a".repeat(MAX_MESSAGE)
        );
        assert_eq!(parse(&big), Err(LinkError::TooLarge));
    }

    #[test]
    fn the_agents_messages_are_written_exactly() {
        let hello = render(&ToDesk::Hello {
            nonce: [1; 32],
            proof: [2; 32],
        });
        assert_eq!(
            hello,
            format!(
                r#"{{"t":"hello","v":1,"nonce":"{}","proof":"{}"}}"#,
                "01".repeat(32),
                "02".repeat(32)
            )
        );
        assert_eq!(render(&ToDesk::Poke), r#"{"t":"poke"}"#);
        assert_eq!(
            render(&ToDesk::Refuse {
                id: "0123456789abcdef".into(),
                reason: "busy"
            }),
            r#"{"t":"refuse","id":"0123456789abcdef","reason":"busy"}"#
        );
    }

    #[test]
    fn the_handshake_proves_both_ends() {
        let key = [7u8; 32];
        let mut link = Link::new(KeyProver::new(key));
        let desk_nonce = [9u8; 32];
        let Step::Send(ToDesk::Hello { nonce, proof }) = link
            .on_message(&format!(
                r#"{{"t":"challenge","nonce":"{}"}}"#,
                hex::encode(desk_nonce)
            ))
            .unwrap()
        else {
            panic!("no hello")
        };
        assert_eq!(
            proof,
            hive_desktop_keys::link_proof(&key, &desk_nonce, &nonce)
        );
        // An offer before the ack closes the link.
        let mut early = Link::new(KeyProver::new(key));
        assert!(
            early
                .on_message(r#"{"t":"offer","id":"0123456789abcdef","sdp":"v=0"}"#)
                .is_err()
        );
        // A wrong ack closes it.
        let mut wrong = Link::new(KeyProver::new(key));
        wrong
            .on_message(&format!(
                r#"{{"t":"challenge","nonce":"{}"}}"#,
                hex::encode(desk_nonce)
            ))
            .unwrap();
        assert_eq!(
            wrong.on_message(&format!(r#"{{"t":"ok","ack":"{}"}}"#, hex::encode(proof))),
            Err(LinkError::BadAck)
        );
        // The right one brings it up, and offers follow.
        let ack = hive_desktop_keys::link_ack(&key, &desk_nonce, &nonce);
        assert_eq!(
            link.on_message(&format!(r#"{{"t":"ok","ack":"{}"}}"#, hex::encode(ack))),
            Ok(Step::Up)
        );
        assert_eq!(link.state(), State::Up);
        assert!(matches!(
            link.on_message(r#"{"t":"offer","id":"0123456789abcdef","sdp":"v=0"}"#),
            Ok(Step::Offer { .. })
        ));
        assert!(
            link.on_message(&format!(r#"{{"t":"challenge","nonce":"{N}"}}"#))
                .is_err()
        );
    }
}
