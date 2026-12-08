//! The agent's end: the connections of one UDP port.
//!
//! - At most two connections: the one signed off and one signing off (protocol.md
//!   section 11). A third offer is refused `busy`.
//! - A datagram from an address outside the allowlist is dropped before anything reads it;
//!   so is one over [`MAX_DATAGRAM`]. The rest go to the connection that claims them.
//! - Each connection is ICE-lite with exactly one host candidate, and its answer carries
//!   `a=end-of-candidates` (section 5.4).
//! - Video is one H.264 payload type picked from the offer, sent with playout delay 0
//!   (section 9).
//! - The link estimate, round trip, loss and send queue come back as [`Feedback`], which
//!   is what the net helper's `FEEDBACK` record carries (section 10.4).

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use str0m::bwe::{Bitrate, BweKind};
use str0m::change::SdpOffer;
use str0m::channel::ChannelId;
use str0m::format::Codec;
use str0m::media::{MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::Extension;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

use crate::sdp::{self, H264Choice, OfferError};
use crate::{Channel, Datagram, Endpoint, MAX_DATAGRAM, MTU_TARGET, PLAYOUT_DELAY_EXT_ID};
use hive_desktop_wire::limits::MAX_SEALED_FRAME;

/// A connection's number. Numbers are not reused while the agent runs.
pub type ConnId = u32;

/// The most connections kept at once.
pub const MAX_CONNECTIONS: usize = 2;

/// The agent transport's settings.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// The tailnet address and UDP port: the one candidate in every answer.
    pub local: SocketAddr,
    /// The addresses whose datagrams are read at all. Anything else is dropped unread.
    pub allowlist: Vec<IpAddr>,
    /// The estimate a new connection starts from, kbit/s. The ladder starts on rung 3.
    pub start_kbps: u32,
    /// A connection that has not connected this long after its answer is dropped, so a
    /// client that never arrives does not hold one of the two places.
    pub connect_timeout: Duration,
}

impl AgentConfig {
    /// Settings with the defaults: 2 Mbit/s to start, 30 s to connect.
    pub fn new(local: SocketAddr, allowlist: Vec<IpAddr>) -> AgentConfig {
        AgentConfig {
            local,
            allowlist,
            start_kbps: 2_000,
            connect_timeout: Duration::from_secs(30),
        }
    }
}

/// Why an offer got no answer: the desk link's `refuse` words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferRefused {
    /// Two connections already: `busy`.
    Busy,
    /// The offer could not be used: `offer`.
    Offer(OfferError),
    /// The agent is turned off: `off`.
    Off,
}

impl OfferRefused {
    /// The word for the desk link's `refuse` message.
    pub fn word(&self) -> &'static str {
        match self {
            OfferRefused::Busy => "busy",
            OfferRefused::Offer(_) => "offer",
            OfferRefused::Off => "off",
        }
    }
}

impl std::fmt::Display for OfferRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OfferRefused::Busy => f.write_str("two connections already"),
            OfferRefused::Offer(e) => e.fmt(f),
            OfferRefused::Off => f.write_str("the agent is turned off"),
        }
    }
}

impl std::error::Error for OfferRefused {}

/// What happened on a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// The connection is up. `remote` is where its packets come from: a hint for the
    /// supervisor's own check, never evidence of who it is.
    PeerUp {
        /// The connection.
        conn: ConnId,
        /// The address its packets came from.
        remote: SocketAddr,
    },
    /// A data channel opened.
    ChannelOpen {
        /// The connection.
        conn: ConnId,
        /// The channel.
        channel: Channel,
    },
    /// One message arrived on a channel, as it came: sealed or not, it is not read here.
    Data {
        /// The connection.
        conn: ConnId,
        /// The channel.
        channel: Channel,
        /// The bytes.
        data: Vec<u8>,
    },
    /// The client asked for a key frame (PLI or FIR).
    KeyframeRequest {
        /// The connection.
        conn: ConnId,
    },
    /// The connection is gone: closed, timed out, or dropped by [`Agent::drop_peer`].
    PeerDown {
        /// The connection.
        conn: ConnId,
    },
}

/// The link as the transport sees it, for the session helper's `FEEDBACK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Feedback {
    /// The bandwidth estimate, kbit/s.
    pub kbps: u32,
    /// The round trip, ms.
    pub rtt_ms: u16,
    /// Loss per thousand packets.
    pub loss_permille: u16,
    /// Milliseconds of picture waiting to be sent.
    pub queue_ms: u16,
    /// A key frame was asked for since the last [`Agent::feedback`].
    pub keyframe: bool,
}

/// Why a frame could not be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoError {
    /// No such connection.
    NoConnection,
    /// The video line is not ready yet.
    NotReady,
    /// str0m refused it.
    Rejected(String),
}

impl std::fmt::Display for VideoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VideoError::NoConnection => f.write_str("no such connection"),
            VideoError::NotReady => f.write_str("the video line is not ready"),
            VideoError::Rejected(why) => write!(f, "the frame was not sent: {why}"),
        }
    }
}

impl std::error::Error for VideoError {}

/// Counts of what was dropped, for the audit log and the tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Drops {
    /// From an address outside the allowlist.
    pub not_allowed: u64,
    /// The source address of the latest of those, for the log: it tells which device was
    /// refused (a tailnet address is not a secret; the datagram itself is never kept).
    pub last_not_allowed: Option<IpAddr>,
    /// Over [`MAX_DATAGRAM`], either way.
    pub oversize: u64,
    /// Claimed by no connection, or not readable.
    pub unclaimed: u64,
}

struct Conn {
    id: ConnId,
    rtc: Rtc,
    choice: H264Choice,
    mid: Option<Mid>,
    channels: [Option<ChannelId>; 3],
    answered: Instant,
    up: bool,
    last_source: Option<SocketAddr>,
    feedback: Feedback,
    /// When each frame not yet on the wire was handed over, oldest first.
    waiting: VecDeque<Instant>,
    last_wire_ts: Option<u32>,
    /// When str0m next wants `handle_input(Timeout)`.
    wake: Instant,
}

impl Conn {
    fn channel_of(&self, id: ChannelId) -> Option<Channel> {
        Channel::ALL
            .into_iter()
            .find(|c| self.channels[usize::from(c.id())] == Some(id))
    }
}

/// The agent's transport: every connection on its one UDP port.
pub struct Agent {
    config: AgentConfig,
    conns: Vec<Conn>,
    next_id: ConnId,
    out: VecDeque<Datagram>,
    events: VecDeque<AgentEvent>,
    drops: Drops,
}

impl Agent {
    /// A transport with no connections.
    pub fn new(config: AgentConfig) -> Agent {
        // str0m needs a process-wide crypto provider. Installing it twice is harmless.
        str0m::crypto::from_feature_flags().install_process_default();
        Agent {
            config,
            conns: Vec::new(),
            next_id: 1,
            out: VecDeque::new(),
            events: VecDeque::new(),
            drops: Drops::default(),
        }
    }

    /// The settings.
    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    /// Replaces the allowlist, for the next datagram on.
    pub fn set_allowlist(&mut self, allowlist: Vec<IpAddr>) {
        self.config.allowlist = allowlist;
    }

    /// What has been dropped so far.
    pub fn drops(&self) -> Drops {
        self.drops
    }

    /// The connections now.
    pub fn connections(&self) -> Vec<ConnId> {
        self.conns.iter().map(|c| c.id).collect()
    }

    /// Answers an offer with a new connection: the answer to send back on the desk link.
    pub fn accept_offer(
        &mut self,
        now: Instant,
        offer: &str,
    ) -> Result<(ConnId, String), OfferRefused> {
        if self.conns.len() >= MAX_CONNECTIONS {
            return Err(OfferRefused::Busy);
        }
        let choice = sdp::pick_h264(offer).map_err(OfferRefused::Offer)?;
        let rejected =
            |e: &dyn std::fmt::Display| OfferRefused::Offer(OfferError::Rejected(e.to_string()));

        let mut config = RtcConfig::new()
            .set_ice_lite(true)
            .clear_codecs()
            .set_mtu(MTU_TARGET..=MAX_DATAGRAM)
            .set_sctp_max_message_size(MAX_SEALED_FRAME as u32)
            .set_stats_interval(Some(Duration::from_millis(500)))
            .set_extension(PLAYOUT_DELAY_EXT_ID, Extension::PlayoutDelay)
            .enable_bwe(Some(Bitrate::kbps(u64::from(self.config.start_kbps))));
        config.codec_config().add_h264(
            choice.pt.into(),
            Some(choice.rtx.into()),
            true,
            choice.profile_level_id,
        );
        let mut rtc = config.build(now);
        let candidate = Candidate::host(self.config.local, "udp").map_err(|e| rejected(&e))?;
        rtc.add_local_candidate(candidate);

        let offer =
            SdpOffer::from_sdp_string(&sdp::strip_candidates(offer)).map_err(|e| rejected(&e))?;
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|e| rejected(&e))?;
        let answer = sdp::finish_answer(&answer.to_sdp_string())
            .ok_or_else(|| rejected(&"the answer did not carry exactly one candidate"))?;
        let mut channels = [None; 3];
        for channel in Channel::ALL {
            let id = rtc
                .direct_api()
                .create_data_channel(crate::channel_config(channel));
            channels[usize::from(channel.id())] = Some(id);
        }

        let id = self.next_id;
        self.next_id += 1;
        let mut conn = Conn {
            id,
            rtc,
            choice,
            mid: None,
            channels,
            answered: now,
            up: false,
            last_source: None,
            feedback: Feedback {
                kbps: self.config.start_kbps,
                ..Feedback::default()
            },
            waiting: VecDeque::new(),
            last_wire_ts: None,
            wake: now,
        };
        let alive = drain(&mut conn, &mut self.out, &mut self.events, &mut self.drops);
        self.conns.push(conn);
        if !alive {
            self.close(id);
        }
        Ok((id, answer))
    }

    /// Sends one message on a channel. `false` if the connection or channel is not open or
    /// its buffer is full.
    pub fn send(&mut self, conn: ConnId, channel: Channel, data: &[u8]) -> bool {
        let Some(c) = self.conns.iter_mut().find(|c| c.id == conn) else {
            return false;
        };
        let Some(id) = c.channels[usize::from(channel.id())] else {
            return false;
        };
        let sent = c
            .rtc
            .channel(id)
            .is_some_and(|mut ch| ch.write(true, data).unwrap_or(false));
        self.flush(conn);
        sent
    }

    /// Sends one encoded frame (Annex B) to a connection.
    pub fn write_video(
        &mut self,
        now: Instant,
        conn: ConnId,
        capture_us: u64,
        frame: &[u8],
    ) -> Result<(), VideoError> {
        let c = self
            .conns
            .iter_mut()
            .find(|c| c.id == conn)
            .ok_or(VideoError::NoConnection)?;
        let mid = c.mid.ok_or(VideoError::NotReady)?;
        let writer = c.rtc.writer(mid).ok_or(VideoError::NotReady)?;
        let pt: Pt = writer
            .payload_params()
            .find(|p| p.spec().codec == Codec::H264)
            .map(|p| p.pt())
            .ok_or(VideoError::NotReady)?;
        let zero = MediaTime::from_millis(0);
        writer
            .playout_delay(zero, zero)
            .write(pt, now, crate::media_time(capture_us), frame.to_vec())
            .map_err(|e| VideoError::Rejected(e.to_string()))?;
        c.waiting.push_back(now);
        self.flush(conn);
        Ok(())
    }

    /// Tells the bandwidth estimate what is in use and what is wanted: `minimum` is the
    /// encoder's bitrate now, `desired` the ceiling rung's upper bound (ladder.md
    /// section 4, "Asking the link for more"). str0m pads up to `minimum` when the picture
    /// sends less, and probes towards `desired`.
    pub fn set_bitrate(&mut self, conn: ConnId, minimum_kbps: u32, desired_kbps: u32) {
        if let Some(c) = self.conns.iter_mut().find(|c| c.id == conn) {
            c.rtc.bwe().set_bitrate(
                Bitrate::kbps(u64::from(minimum_kbps)),
                Bitrate::kbps(u64::from(desired_kbps)),
            );
            self.flush(conn);
        }
    }

    /// The link now, for `FEEDBACK`; clears the key-frame flag.
    pub fn feedback(&mut self, now: Instant, conn: ConnId) -> Option<Feedback> {
        let c = self.conns.iter_mut().find(|c| c.id == conn)?;
        let mut f = c.feedback;
        f.queue_ms = c
            .waiting
            .front()
            .map(|t| {
                now.saturating_duration_since(*t)
                    .as_millis()
                    .min(u128::from(u16::MAX)) as u16
            })
            .unwrap_or(0);
        c.feedback.keyframe = false;
        Some(f)
    }

    /// The H.264 choice a connection answered with.
    pub fn h264(&self, conn: ConnId) -> Option<H264Choice> {
        self.conns.iter().find(|c| c.id == conn).map(|c| c.choice)
    }

    /// Drops a connection (`PEER_DROP`). A `PeerDown` follows.
    pub fn drop_peer(&mut self, conn: ConnId) {
        self.close(conn);
    }

    /// The next event, if any.
    pub fn poll_event(&mut self) -> Option<AgentEvent> {
        self.events.pop_front()
    }

    fn close(&mut self, conn: ConnId) {
        if let Some(i) = self.conns.iter().position(|c| c.id == conn) {
            let mut c = self.conns.remove(i);
            c.rtc.disconnect();
            self.events.push_back(AgentEvent::PeerDown { conn });
        }
    }

    fn flush(&mut self, conn: ConnId) {
        let Some(c) = self.conns.iter_mut().find(|c| c.id == conn) else {
            return;
        };
        if !drain(c, &mut self.out, &mut self.events, &mut self.drops) {
            self.close(conn);
        }
    }
}

/// Moves everything str0m has ready out of one connection. `false` once it is closed.
fn drain(
    c: &mut Conn,
    out: &mut VecDeque<Datagram>,
    events: &mut VecDeque<AgentEvent>,
    drops: &mut Drops,
) -> bool {
    loop {
        let output = match c.rtc.poll_output() {
            Ok(o) => o,
            Err(_) => return false,
        };
        match output {
            Output::Timeout(t) => {
                c.wake = t;
                return c.rtc.is_alive();
            }
            Output::Transmit(t) => {
                let contents: &[u8] = &t.contents;
                if contents.len() > MAX_DATAGRAM {
                    drops.oversize += 1;
                    continue;
                }
                if let Some((pt, ts)) = crate::rtp_header(contents) {
                    // A new timestamp of the picture's own type means the oldest waiting
                    // frame has started onto the wire; frames go out in order.
                    if pt == c.choice.pt && c.last_wire_ts != Some(ts) {
                        c.last_wire_ts = Some(ts);
                        c.waiting.pop_front();
                    }
                }
                out.push_back(Datagram {
                    source: t.source,
                    destination: t.destination,
                    contents: contents.to_vec(),
                });
            }
            Output::Event(e) => match e {
                Event::Connected => {
                    c.up = true;
                    if let Some(remote) = c.last_source {
                        events.push_back(AgentEvent::PeerUp { conn: c.id, remote });
                    }
                }
                Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                    return false;
                }
                Event::MediaAdded(m) if m.kind == MediaKind::Video => c.mid = Some(m.mid),
                Event::ChannelOpen(id, _) => {
                    if let Some(channel) = c.channel_of(id) {
                        events.push_back(AgentEvent::ChannelOpen {
                            conn: c.id,
                            channel,
                        });
                    }
                }
                Event::ChannelData(d) => {
                    if let Some(channel) = c.channel_of(d.id) {
                        events.push_back(AgentEvent::Data {
                            conn: c.id,
                            channel,
                            data: d.data,
                        });
                    }
                }
                Event::KeyframeRequest(_) => {
                    c.feedback.keyframe = true;
                    events.push_back(AgentEvent::KeyframeRequest { conn: c.id });
                }
                Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                    c.feedback.kbps = (estimate.as_u64() / 1000).min(u64::from(u32::MAX)) as u32;
                }
                Event::PeerStats(s) => {
                    if let Some(rtt) = s.rtt {
                        c.feedback.rtt_ms = rtt.as_millis().min(u128::from(u16::MAX)) as u16;
                    }
                    if let Some(loss) = s.egress_loss_fraction {
                        c.feedback.loss_permille = (loss.clamp(0.0, 1.0) * 1000.0).round() as u16;
                    }
                }
                Event::ChannelClose(_) => return false,
                _ => {}
            },
        }
    }
}

impl Endpoint for Agent {
    fn receive(&mut self, now: Instant, source: SocketAddr, destination: SocketAddr, data: &[u8]) {
        if !self.config.allowlist.contains(&source.ip()) {
            self.drops.not_allowed += 1;
            self.drops.last_not_allowed = Some(source.ip());
            return;
        }
        if data.len() > MAX_DATAGRAM {
            self.drops.oversize += 1;
            return;
        }
        let Ok(contents) = data.try_into() else {
            self.drops.unclaimed += 1;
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
        let Some(i) = self.conns.iter().position(|c| c.rtc.accepts(&input)) else {
            self.drops.unclaimed += 1;
            return;
        };
        let c = &mut self.conns[i];
        c.last_source = Some(source);
        let id = c.id;
        if c.rtc.handle_input(input).is_err() {
            self.close(id);
            return;
        }
        self.flush(id);
    }

    fn handle_timeout(&mut self, now: Instant) {
        let ids: Vec<ConnId> = self.conns.iter().map(|c| c.id).collect();
        for id in ids {
            let Some(c) = self.conns.iter_mut().find(|c| c.id == id) else {
                continue;
            };
            let late =
                !c.up && now.saturating_duration_since(c.answered) >= self.config.connect_timeout;
            if late || c.rtc.handle_input(Input::Timeout(now)).is_err() {
                self.close(id);
                continue;
            }
            self.flush(id);
        }
    }

    fn poll_transmit(&mut self) -> Option<Datagram> {
        self.out.pop_front()
    }

    fn poll_timeout(&self) -> Option<Instant> {
        self.conns
            .iter()
            .map(|c| {
                if c.up {
                    c.wake
                } else {
                    c.wake.min(c.answered + self.config.connect_timeout)
                }
            })
            .min()
    }
}
