//! The client's end, for the test client and the simulator.
//!
//! The real client is the desk's page in a browser. This one makes the same offer the
//! page does (one `recvonly` H.264 video line and the three negotiated channels, no ICE
//! servers) and applies the same check to the answer, so the agent can be built and
//! measured without a browser.

use std::collections::VecDeque;
use std::net::{SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Instant;

use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::Extension;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

use crate::sdp::{self, AnswerError, AnswerScope};
use crate::{Channel, Datagram, Endpoint, MAX_DATAGRAM, MTU_TARGET, PLAYOUT_DELAY_EXT_ID};

/// One whole frame as it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The frame, Annex B.
    pub data: Arc<[u8]>,
    /// It is a key frame.
    pub keyframe: bool,
    /// Nothing was lost between it and the frame before. When this is false a decoder
    /// may not be able to use it until the next key frame.
    pub contiguous: bool,
    /// Its RTP time, 90 kHz.
    pub rtp_time: u64,
    /// When its first packet arrived.
    pub arrived: Instant,
    /// The playout delay it carried, in hundredths of a second, if any.
    pub playout_delay: Option<(u64, u64)>,
}

/// What happened on the client's end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    /// The connection is up.
    Connected,
    /// A data channel opened.
    ChannelOpen(Channel),
    /// One message on a channel.
    Data(Channel, Vec<u8>),
    /// One frame of the picture.
    Frame(Frame),
    /// The connection is gone.
    Disconnected,
}

/// The client's end of one connection.
pub struct Client {
    rtc: Rtc,
    local: SocketAddr,
    pending: Option<SdpPendingOffer>,
    mid: Option<Mid>,
    channels: [Option<ChannelId>; 3],
    out: VecDeque<Datagram>,
    events: VecDeque<ClientEvent>,
    wake: Instant,
    alive: bool,
}

/// How many video packets the client holds back while it waits for a lost one to be sent
/// again, before it gives the frames after it up as broken. A browser keeps about this
/// many `[UNSURE]`; str0m's own default of 30 is less than one key frame of the whole
/// 3440 × 1440 screen, so one lost packet in a key frame would break the picture until
/// the next key frame. The largest key frame (ladder.md section 5: 300 ms at Sharp's
/// 20 Mbit/s) is about 650 packets.
pub const REORDERING_PACKETS: usize = 1024;

impl Client {
    /// A new client at `local`, and the offer it makes.
    pub fn new(now: Instant, local: SocketAddr) -> Result<(Client, String), String> {
        str0m::crypto::from_feature_flags().install_process_default();
        let mut rtc = RtcConfig::new()
            .clear_codecs()
            .enable_h264(true)
            .set_mtu(MTU_TARGET..=MAX_DATAGRAM)
            .set_extension(PLAYOUT_DELAY_EXT_ID, Extension::PlayoutDelay)
            .set_reordering_size_video(REORDERING_PACKETS)
            .build(now);
        let candidate = Candidate::host(local, "udp").map_err(|e| e.to_string())?;
        rtc.add_local_candidate(candidate);
        let mut api = rtc.sdp_api();
        let mid = api.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        for channel in Channel::ALL {
            api.add_channel_with_config(crate::channel_config(channel));
        }
        let (offer, pending) = api.apply().ok_or("str0m made no offer")?;
        let client = Client {
            rtc,
            local,
            pending: Some(pending),
            mid: Some(mid),
            channels: [None; 3],
            out: VecDeque::new(),
            events: VecDeque::new(),
            wake: now,
            alive: true,
        };
        Ok((client, offer.to_sdp_string()))
    }

    /// Checks the agent's answer (protocol.md section 5.4) and takes it. Returns the
    /// agent's address.
    pub fn accept_answer(&mut self, answer: &str) -> Result<SocketAddrV4, AnswerError> {
        self.accept_answer_in(answer, AnswerScope::Tailnet)
    }

    /// [`Client::accept_answer`], with the candidate's range given: loopback only for an
    /// agent on the same machine.
    pub fn accept_answer_in(
        &mut self,
        answer: &str,
        scope: AnswerScope,
    ) -> Result<SocketAddrV4, AnswerError> {
        let addr = sdp::check_answer_in(answer, scope)?;
        let pending = self
            .pending
            .take()
            .ok_or(AnswerError::Rejected("no offer".into()))?;
        let answer =
            SdpAnswer::from_sdp_string(answer).map_err(|e| AnswerError::Rejected(e.to_string()))?;
        self.rtc
            .sdp_api()
            .accept_answer(pending, answer)
            .map_err(|e| AnswerError::Rejected(e.to_string()))?;
        self.drain();
        Ok(addr)
    }

    /// Sends one message on a channel. `false` if it is not open or its buffer is full.
    pub fn send(&mut self, channel: Channel, data: &[u8]) -> bool {
        let Some(id) = self.channels[usize::from(channel.id())] else {
            return false;
        };
        let sent = self
            .rtc
            .channel(id)
            .is_some_and(|mut ch| ch.write(true, data).unwrap_or(false));
        self.drain();
        sent
    }

    /// Asks the agent for a key frame (PLI).
    pub fn request_keyframe(&mut self) -> bool {
        let Some(mid) = self.mid else { return false };
        let asked = self
            .rtc
            .writer(mid)
            .is_some_and(|mut w| w.request_keyframe(None, KeyframeRequestKind::Pli).is_ok());
        self.drain();
        asked
    }

    /// The client's own address.
    pub fn local(&self) -> SocketAddr {
        self.local
    }

    /// Whether the connection is still alive.
    pub fn is_alive(&self) -> bool {
        self.alive
    }

    /// The next event, if any.
    pub fn poll_event(&mut self) -> Option<ClientEvent> {
        self.events.pop_front()
    }

    fn drain(&mut self) {
        while self.alive {
            let Ok(output) = self.rtc.poll_output() else {
                self.die();
                return;
            };
            match output {
                Output::Timeout(t) => {
                    self.wake = t;
                    if !self.rtc.is_alive() {
                        self.die();
                    }
                    return;
                }
                Output::Transmit(t) => self.out.push_back(Datagram {
                    source: t.source,
                    destination: t.destination,
                    contents: t.contents.to_vec(),
                }),
                Output::Event(e) => match e {
                    Event::Connected => self.events.push_back(ClientEvent::Connected),
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => self.die(),
                    Event::ChannelOpen(id, label) => {
                        if let Some(channel) = Channel::ALL.into_iter().find(|c| c.label() == label)
                        {
                            self.channels[usize::from(channel.id())] = Some(id);
                            self.events.push_back(ClientEvent::ChannelOpen(channel));
                        }
                    }
                    Event::ChannelData(d) => {
                        let channel = Channel::ALL
                            .into_iter()
                            .find(|c| self.channels[usize::from(c.id())] == Some(d.id));
                        if let Some(channel) = channel {
                            self.events.push_back(ClientEvent::Data(channel, d.data));
                        }
                    }
                    Event::MediaData(m) => {
                        let playout_delay =
                            match (m.ext_vals.play_delay_min, m.ext_vals.play_delay_max) {
                                (Some(a), Some(b)) => Some((
                                    a.rebase(str0m::media::Frequency::HUNDREDTHS).numer(),
                                    b.rebase(str0m::media::Frequency::HUNDREDTHS).numer(),
                                )),
                                _ => None,
                            };
                        self.events.push_back(ClientEvent::Frame(Frame {
                            keyframe: m.is_keyframe(),
                            contiguous: m.contiguous,
                            rtp_time: m.time.numer(),
                            arrived: m.network_time,
                            playout_delay,
                            data: m.data,
                        }));
                    }
                    _ => {}
                },
            }
        }
    }

    fn die(&mut self) {
        if self.alive {
            self.alive = false;
            self.events.push_back(ClientEvent::Disconnected);
        }
    }
}

impl Endpoint for Client {
    fn receive(&mut self, now: Instant, source: SocketAddr, destination: SocketAddr, data: &[u8]) {
        if !self.alive {
            return;
        }
        let Ok(contents) = data.try_into() else {
            return;
        };
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source,
                destination,
                contents,
            },
        );
        if self.rtc.accepts(&input) && self.rtc.handle_input(input).is_err() {
            self.die();
        }
        self.drain();
    }

    fn handle_timeout(&mut self, now: Instant) {
        if self.alive && self.rtc.handle_input(Input::Timeout(now)).is_err() {
            self.die();
        }
        self.drain();
    }

    fn poll_transmit(&mut self) -> Option<Datagram> {
        self.out.pop_front()
    }

    fn poll_timeout(&self) -> Option<Instant> {
        self.alive.then_some(self.wake)
    }
}
