//! A scripted client: what the desk's page does, in Rust, for tests and the simulator.
//!
//! [`Session`] makes the page's offer, checks the answer, signs off (section 6.4: it
//! checks the agent's identity signature against the pinned key before any passkey is
//! asked), then opens and seals the messages of section 8 and sends `KEEPALIVE` every 5 s.
//! The passkey itself is a callback, since a test has no authenticator.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::net::{SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use hive_desktop_keys::{Ephemeral, Transcript};
use hive_desktop_rtc::client::{Client, ClientEvent, Frame};
use hive_desktop_rtc::sdp::{AnswerError, AnswerScope};
use hive_desktop_rtc::{Channel, Datagram, Endpoint};
use hive_desktop_seal::ClientChannels;
use hive_desktop_wire::msg::{AuthC2s, AuthS2c, CtlC2s, CtlS2c, EndReason, PtrC2s, Ready};
use hive_desktop_wire::signoff::{Assertion, FromAgent, Hello, Intent, RefuseReason};

/// How often the client sends `KEEPALIVE`.
pub const KEEPALIVE: Duration = Duration::from_secs(5);

/// A passkey: given `th` and the credential ids the agent listed, its answer, or `None`
/// to give up.
pub type Passkey = Box<dyn FnMut(&[u8; 32], &[Vec<u8>]) -> Option<Assertion>>;

/// How the client signs off.
pub enum SignOff {
    /// A passkey answers the challenge.
    Passkey(Passkey),
    /// `DEV_ASSERT` (type `07`) in place of a passkey: only a test agent built with
    /// `insecure-dev` takes it.
    #[cfg(feature = "insecure-dev")]
    Dev,
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// The session is open.
    Ready(Ready),
    /// The agent refused the sign-off.
    Refused(RefuseReason),
    /// The identity signature did not verify: this is not the PC's agent. No passkey was
    /// asked.
    NotYourAgent,
    /// The passkey gave no answer.
    NoPasskey,
    /// Another `auth` message.
    Auth(AuthS2c),
    /// A `ctl` message.
    Ctl(CtlS2c),
    /// A frame of the picture.
    Frame(Frame),
    /// The session ended.
    Ended(EndReason),
    /// Something the agent sent broke a rule.
    Protocol(String),
    /// The connection is gone.
    Disconnected,
}

enum State {
    Connecting,
    Challenged,
    Live(Box<ClientChannels>),
    Done,
}

/// One connection's client.
pub struct Session {
    rtc: Client,
    pinned: [u8; 65],
    origin: String,
    intent: Intent,
    signoff: SignOff,
    eph: Option<Ephemeral>,
    client_nonce: [u8; 32],
    th: Option<[u8; 32]>,
    state: State,
    next_keepalive: Option<Instant>,
    events: VecDeque<SessionEvent>,
    pending_keys: Option<ClientChannels>,
}

impl Session {
    /// A client at `local` that pins the agent identity key `pinned` and runs on the page
    /// `origin`, and its offer.
    pub fn new(
        now: Instant,
        local: SocketAddr,
        pinned: [u8; 65],
        origin: &str,
        intent: Intent,
        signoff: SignOff,
    ) -> Result<(Session, String), String> {
        let (rtc, offer) = Client::new(now, local)?;
        let eph = Ephemeral::generate().map_err(|e| e.to_string())?;
        let client_nonce = hive_desktop_keys::random::<32>().map_err(|e| e.to_string())?;
        let session = Session {
            rtc,
            pinned,
            origin: origin.to_string(),
            intent,
            signoff,
            eph: Some(eph),
            client_nonce,
            th: None,
            state: State::Connecting,
            next_keepalive: None,
            events: VecDeque::new(),
            pending_keys: None,
        };
        Ok((session, offer))
    }

    /// Checks and takes the agent's answer.
    pub fn accept_answer(
        &mut self,
        answer: &str,
        scope: AnswerScope,
    ) -> Result<SocketAddrV4, AnswerError> {
        self.rtc.accept_answer_in(answer, scope)
    }

    /// The transport's client end.
    pub fn transport(&mut self) -> &mut Client {
        &mut self.rtc
    }

    /// Whether the session is open (`READY` opened).
    pub fn is_live(&self) -> bool {
        matches!(self.state, State::Live(_))
    }

    /// This connection's sign-off hash.
    pub fn th(&self) -> Option<[u8; 32]> {
        self.th
    }

    /// The next event, if any.
    pub fn poll_event(&mut self) -> Option<SessionEvent> {
        self.events.pop_front()
    }

    /// Seals and sends an `auth` message.
    pub fn send_auth(&mut self, message: &AuthC2s) -> bool {
        message
            .encode()
            .is_ok_and(|m| self.send_sealed(Channel::Auth, &m))
    }

    /// Seals and sends a `ctl` message.
    pub fn send_ctl(&mut self, message: &CtlC2s) -> bool {
        message
            .encode()
            .is_ok_and(|m| self.send_sealed(Channel::Ctl, &m))
    }

    /// Seals and sends a `ptr` message.
    pub fn send_ptr(&mut self, message: &PtrC2s) -> bool {
        message
            .encode()
            .is_ok_and(|m| self.send_sealed(Channel::Ptr, &m))
    }

    /// Sends raw bytes on a channel, unsealed: for tests of what the agent refuses.
    pub fn send_raw(&mut self, channel: Channel, bytes: &[u8]) -> bool {
        self.rtc.send(channel, bytes)
    }

    fn send_sealed(&mut self, channel: Channel, message: &[u8]) -> bool {
        let State::Live(channels) = &mut self.state else {
            return false;
        };
        match channels.seal(channel, message) {
            Ok(frame) => self.rtc.send(channel, &frame),
            Err(_) => false,
        }
    }

    fn hello(&mut self) {
        let Some(eph) = &self.eph else { return };
        let hello = Hello {
            intent: self.intent,
            client_nonce: self.client_nonce,
            client_eph: eph.public(),
        };
        self.rtc.send(Channel::Auth, &hello.encode());
    }

    fn on_signoff(&mut self, data: &[u8]) {
        let challenge = match FromAgent::decode(data) {
            Ok(FromAgent::Challenge(c)) => c,
            Ok(FromAgent::Refuse(reason)) => {
                self.state = State::Done;
                return self.events.push_back(SessionEvent::Refused(reason));
            }
            Ok(FromAgent::EnrolProve(_)) | Err(_) => {
                self.state = State::Done;
                return self
                    .events
                    .push_back(SessionEvent::Protocol("sign-off".into()));
            }
        };
        let Some(eph) = self.eph.take() else { return };
        let transcript = Transcript::new(
            self.intent,
            &self.client_nonce,
            &eph.public(),
            &challenge.server_nonce,
            &challenge.server_eph,
            &self.pinned,
            &self.origin,
        );
        if !hive_desktop_keys::verify_identity(&self.pinned, &transcript, &challenge.identity_sig) {
            self.state = State::Done;
            return self.events.push_back(SessionEvent::NotYourAgent);
        }
        let th = transcript.hash();
        let message = match &mut self.signoff {
            SignOff::Passkey(passkey) => match passkey(&th, &challenge.credentials) {
                Some(a) => a.encode_assert().ok(),
                None => None,
            },
            #[cfg(feature = "insecure-dev")]
            SignOff::Dev => Some(vec![0x07]),
        };
        let Some(message) = message else {
            self.state = State::Done;
            return self.events.push_back(SessionEvent::NoPasskey);
        };
        let Ok(keys) = eph.agree(&challenge.server_eph, &th) else {
            self.state = State::Done;
            return self
                .events
                .push_back(SessionEvent::Protocol("server key".into()));
        };
        self.rtc.send(Channel::Auth, &message);
        self.th = Some(th);
        self.state = State::Challenged;
        self.pending_keys = Some(ClientChannels::new(keys));
    }

    fn on_data(&mut self, now: Instant, channel: Channel, data: Vec<u8>) {
        match &mut self.state {
            State::Connecting if channel == Channel::Auth => self.on_signoff(&data),
            State::Challenged => {
                // The first sealed message must be READY; a REFUSE may come in the clear.
                if let Ok(FromAgent::Refuse(reason)) = FromAgent::decode(&data) {
                    self.state = State::Done;
                    return self.events.push_back(SessionEvent::Refused(reason));
                }
                let Some(mut channels) = self.pending_keys.take() else {
                    return;
                };
                match channels
                    .open(channel, &data)
                    .ok()
                    .and_then(|m| AuthS2c::decode(&m).ok())
                {
                    Some(AuthS2c::Ready(ready)) if channel == Channel::Auth => {
                        self.state = State::Live(Box::new(channels));
                        self.next_keepalive = Some(now + KEEPALIVE);
                        self.events.push_back(SessionEvent::Ready(ready));
                    }
                    _ => {
                        self.state = State::Done;
                        self.events
                            .push_back(SessionEvent::Protocol("not READY".into()));
                    }
                }
            }
            State::Live(channels) => {
                let Ok(message) = channels.open(channel, &data) else {
                    self.state = State::Done;
                    return self.events.push_back(SessionEvent::Protocol("seal".into()));
                };
                let event = match channel {
                    Channel::Auth => match AuthS2c::decode(&message) {
                        Ok(AuthS2c::End(reason)) => {
                            self.state = State::Done;
                            SessionEvent::Ended(reason)
                        }
                        Ok(m) => SessionEvent::Auth(m),
                        Err(e) => SessionEvent::Protocol(e.to_string()),
                    },
                    Channel::Ctl => match CtlS2c::decode(&message) {
                        Ok(m) => SessionEvent::Ctl(m),
                        Err(e) => SessionEvent::Protocol(e.to_string()),
                    },
                    Channel::Ptr => SessionEvent::Protocol("agent sent on ptr".into()),
                };
                self.events.push_back(event);
            }
            _ => {}
        }
    }

    fn process(&mut self, now: Instant) {
        while let Some(event) = self.rtc.poll_event() {
            match event {
                ClientEvent::ChannelOpen(Channel::Auth) => self.hello(),
                ClientEvent::Data(channel, data) => self.on_data(now, channel, data),
                ClientEvent::Frame(f) => self.events.push_back(SessionEvent::Frame(f)),
                ClientEvent::Disconnected => {
                    self.state = State::Done;
                    self.events.push_back(SessionEvent::Disconnected);
                }
                ClientEvent::Connected | ClientEvent::ChannelOpen(_) => {}
            }
        }
        if self.next_keepalive.is_some_and(|t| now >= t) && self.is_live() {
            self.send_auth(&AuthC2s::Keepalive);
            self.next_keepalive = Some(now + KEEPALIVE);
        }
    }
}

impl Endpoint for Session {
    fn receive(&mut self, now: Instant, source: SocketAddr, destination: SocketAddr, data: &[u8]) {
        self.rtc.receive(now, source, destination, data);
        self.process(now);
    }

    fn handle_timeout(&mut self, now: Instant) {
        self.rtc.handle_timeout(now);
        self.process(now);
    }

    fn poll_transmit(&mut self) -> Option<Datagram> {
        self.rtc.poll_transmit()
    }

    fn poll_timeout(&self) -> Option<Instant> {
        [self.rtc.poll_timeout(), self.next_keepalive]
            .into_iter()
            .flatten()
            .min()
    }
}
