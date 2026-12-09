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
//! - The link is padded up to the encoder's bitrate only while the picture moves: after
//!   [`STILL_AFTER`] with no frame, the padding stops, so a still screen sends almost
//!   nothing (ladder.md section 5, rule 1). It comes back only once frames have come for
//!   [`STILL_AFTER`] without a break and carried at least [`MOVING_FLOOR_KBPS`]: str0m
//!   pads by sending the last video packet again, and after the small frames a tap or
//!   typing on a still screen makes, that packet is a few dozen bytes, which floods a slow
//!   link with thousands of packets a second.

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

/// How long after the last frame the picture counts as still, and the link stops being
/// padded up to the encoder's bitrate. Longer than a frame at the lowest frame rate the
/// ladder allows (5 frames/s), so a moving picture never counts as still.
pub const STILL_AFTER: Duration = Duration::from_secs(1);

/// The least the picture sends over the last [`STILL_AFTER`] for it to count as moving,
/// kbit/s. Far below the lowest rung (Survival, 500 kbit/s), far above typing in a shell
/// or a blinking caret, whose frames are a few hundred bytes.
pub const MOVING_FLOOR_KBPS: u32 = 100;

/// [`MOVING_FLOOR_KBPS`] over [`STILL_AFTER`], in bytes.
const MOVING_FLOOR_BYTES: usize =
    (MOVING_FLOOR_KBPS as u128 * STILL_AFTER.as_millis() / 8) as usize;

/// Loss, per thousand packets, at or above which a fall of the estimate while the picture
/// is quiet is believed, once it has lasted [`QUIET_LOSS_FOR`].
pub const QUIET_LOSS_PERMILLE: u16 = 50;

/// How long loss must stay at [`QUIET_LOSS_PERMILLE`] or more before a fall of the estimate
/// while the picture is quiet is believed. A quiet picture sends a hundred or so packets a
/// second, so one report's loss is noisy: on a link losing 2%, single reports reach 5%.
pub const QUIET_LOSS_FOR: Duration = Duration::from_secs(2);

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
    /// The link pads the picture now: it does only while the picture moves (see the
    /// module notes), so a probe for more can run only then.
    pub padding: bool,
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
    /// The bitrates last asked for by [`Agent::set_bitrate`], kbit/s.
    minimum_kbps: u32,
    desired_kbps: u32,
    /// When the last frame was handed over.
    last_frame: Option<Instant>,
    /// When each frame of the last [`STILL_AFTER`] was handed over, and its size, oldest
    /// first.
    recent: VecDeque<(Instant, usize)>,
    /// When the frames now coming started, with no gap of [`STILL_AFTER`] since.
    moving_since: Option<Instant>,
    /// The link estimate while the picture last moved and was padded, kbit/s.
    moving_kbps: Option<u32>,
    /// Whether str0m is now told to pad up to `minimum_kbps` (the picture moves).
    padding: bool,
    /// Since when every loss report has been at [`QUIET_LOSS_PERMILLE`] or more.
    lossy_since: Option<Instant>,
}

impl Conn {
    /// Whether the picture has moved within [`STILL_AFTER`] of `now`, has kept moving for
    /// [`STILL_AFTER`], and has sent at least [`MOVING_FLOOR_KBPS`] over it: only then is
    /// it padded. Small frames, however often, are not motion.
    fn moving(&self, now: Instant) -> bool {
        self.last_frame
            .is_some_and(|t| now.saturating_duration_since(t) < STILL_AFTER)
            && self
                .moving_since
                .is_some_and(|t| now.saturating_duration_since(t) >= STILL_AFTER)
            && self.sent_within(now) >= MOVING_FLOOR_BYTES
    }

    /// Bytes of picture handed over in the [`STILL_AFTER`] before `now`.
    fn sent_within(&self, now: Instant) -> usize {
        self.recent
            .iter()
            .filter(|(t, _)| now.saturating_duration_since(*t) < STILL_AFTER)
            .map(|(_, n)| n)
            .sum()
    }

    /// Forgets what is older than [`STILL_AFTER`]: frames that no longer count, and a run
    /// of frames a gap has ended.
    fn tidy(&mut self, now: Instant) {
        while self
            .recent
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) >= STILL_AFTER)
        {
            self.recent.pop_front();
        }
        if self
            .last_frame
            .is_none_or(|t| now.saturating_duration_since(t) >= STILL_AFTER)
        {
            self.moving_since = None;
        }
    }

    /// The estimate the ladder is given: while the picture is quiet (not padded) and the
    /// link loses little, no lower than it was while the picture moved. A quiet picture
    /// sends almost nothing, so str0m's estimate falls towards that (delay noise on a
    /// jittery link counts as overuse, and an overuse cuts it to 85% of what was acked),
    /// and that fall says nothing about the link.
    fn reported_kbps(&self, now: Instant) -> u32 {
        match self.moving_kbps {
            Some(m) if !self.padding && !self.lossy(now) => self.feedback.kbps.max(m),
            _ => self.feedback.kbps,
        }
    }

    /// At the first frame after a still spell, and again when the picture starts to count
    /// as moving (motion may follow small frames with no gap): if the estimate fell while
    /// the picture was quiet, str0m starts again from the estimate it had while the picture moved, so the
    /// pacer does not hold the frames back to a rate the link never showed. Any fall: the
    /// ladder has been given the held estimate all along, so the encoder comes back at a
    /// rate set from it, and a pacer below that rate builds a queue that str0m reads as
    /// overuse, cutting the estimate further (a fall to 55% went on down to 90 kbit/s).
    fn restore_estimate(&mut self, now: Instant) {
        if let Some(m) = self.moving_kbps
            && self.feedback.kbps < m
            && !self.lossy(now)
        {
            self.rtc.bwe().reset(Bitrate::kbps(u64::from(m)));
            self.feedback.kbps = m;
        }
    }

    /// Whether the link has lost [`QUIET_LOSS_PERMILLE`] or more for [`QUIET_LOSS_FOR`].
    fn lossy(&self, now: Instant) -> bool {
        self.lossy_since
            .is_some_and(|t| now.saturating_duration_since(t) >= QUIET_LOSS_FOR)
    }

    /// When padding next turns on or off by itself with no new frame, if it would; never
    /// at or before `now`.
    fn padding_change_at(&self, now: Instant) -> Option<Instant> {
        let still_at = self.last_frame? + STILL_AFTER;
        let at = if self.padding {
            // Off when the frames still counted drop below the floor as they age out.
            let mut left = self.sent_within(now);
            self.recent
                .iter()
                .filter(|(t, _)| now.saturating_duration_since(*t) < STILL_AFTER)
                .find_map(|(t, n)| {
                    left -= n;
                    (left < MOVING_FLOOR_BYTES).then_some(*t + STILL_AFTER)
                })
                .map_or(still_at, |off| off.min(still_at))
        } else {
            // On a run's length after it started, if no gap has ended the run by then and
            // the frames then counted reach the floor.
            let on = self.moving_since? + STILL_AFTER;
            let sent: usize = self
                .recent
                .iter()
                .filter(|(t, _)| on.saturating_duration_since(*t) < STILL_AFTER)
                .map(|(_, n)| n)
                .sum();
            if on >= still_at || sent < MOVING_FLOOR_BYTES {
                return None;
            }
            on
        };
        (at > now).then_some(at)
    }

    /// Tells str0m what to pad to and probe towards: the minimum only while the picture
    /// moves, nothing while it is still. When padding turns on, the held estimate is
    /// restored first, before the next estimate from str0m replaces it.
    fn apply_bitrate(&mut self, now: Instant) {
        self.tidy(now);
        let moving = self.moving(now);
        if moving && !self.padding {
            self.restore_estimate(now);
        }
        self.padding = moving;
        let minimum = if self.padding { self.minimum_kbps } else { 0 };
        self.rtc.bwe().set_bitrate(
            Bitrate::kbps(u64::from(minimum)),
            Bitrate::kbps(u64::from(self.desired_kbps)),
        );
    }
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
    /// The latest time any call gave; the transport reads no clock of its own.
    now: Option<Instant>,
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
            now: None,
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
        self.now = Some(self.now.map_or(now, |t| t.max(now)));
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
            minimum_kbps: 0,
            desired_kbps: 0,
            last_frame: None,
            recent: VecDeque::new(),
            moving_since: None,
            moving_kbps: None,
            padding: false,
            lossy_since: None,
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
        self.now = Some(self.now.map_or(now, |t| t.max(now)));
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
        if c.last_frame
            .is_none_or(|t| now.saturating_duration_since(t) >= STILL_AFTER)
        {
            c.moving_since = Some(now);
            c.restore_estimate(now);
        }
        c.last_frame = Some(now);
        c.recent.push_back((now, frame.len()));
        c.tidy(now);
        if c.padding != c.moving(now) {
            c.apply_bitrate(now);
        }
        self.flush(conn);
        Ok(())
    }

    /// Tells the bandwidth estimate what is in use and what is wanted: `minimum` is what
    /// padding tops the sent rate up to, `desired` what the estimate probes towards (the
    /// ladder's `padding_kbps` and `desired_kbps`, ladder.md section 4, "Asking the link
    /// for more"). While the picture moves, str0m pads up to
    /// `minimum` when the picture sends less, and probes towards `desired`. While it is
    /// still (no frame for [`STILL_AFTER`]) nothing is padded up to `minimum`; the padding
    /// comes back only once frames have come for [`STILL_AFTER`] without a break and
    /// carried at least [`MOVING_FLOOR_KBPS`] (see the module notes).
    pub fn set_bitrate(&mut self, conn: ConnId, minimum_kbps: u32, desired_kbps: u32) {
        let Some(now) = self.now else { return };
        if let Some(c) = self.conns.iter_mut().find(|c| c.id == conn) {
            c.minimum_kbps = minimum_kbps;
            c.desired_kbps = desired_kbps;
            c.apply_bitrate(now);
            self.flush(conn);
        }
    }

    /// The link now, for `FEEDBACK`; clears the key-frame flag.
    pub fn feedback(&mut self, now: Instant, conn: ConnId) -> Option<Feedback> {
        let c = self.conns.iter_mut().find(|c| c.id == conn)?;
        let mut f = c.feedback;
        f.kbps = c.reported_kbps(now);
        f.queue_ms = c
            .waiting
            .front()
            .map(|t| {
                now.saturating_duration_since(*t)
                    .as_millis()
                    .min(u128::from(u16::MAX)) as u16
            })
            .unwrap_or(0);
        f.padding = c.padding;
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
                    if c.padding {
                        c.moving_kbps = Some(c.feedback.kbps);
                    }
                }
                Event::PeerStats(s) => {
                    if let Some(rtt) = s.rtt {
                        c.feedback.rtt_ms = rtt.as_millis().min(u128::from(u16::MAX)) as u16;
                    }
                    if let Some(loss) = s.egress_loss_fraction {
                        c.feedback.loss_permille = (loss.clamp(0.0, 1.0) * 1000.0).round() as u16;
                        if c.feedback.loss_permille < QUIET_LOSS_PERMILLE {
                            c.lossy_since = None;
                        } else if c.lossy_since.is_none() {
                            c.lossy_since = Some(s.timestamp);
                        }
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
        self.now = Some(self.now.map_or(now, |t| t.max(now)));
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
        self.now = Some(self.now.map_or(now, |t| t.max(now)));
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
            c.tidy(now);
            if c.padding != c.moving(now) {
                c.apply_bitrate(now);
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
                let mut wake = c.wake;
                if !c.up {
                    wake = wake.min(c.answered + self.config.connect_timeout);
                }
                if let Some(t) = self.now.and_then(|now| c.padding_change_at(now)) {
                    wake = wake.min(t);
                }
                wake
            })
            .min()
    }
}
