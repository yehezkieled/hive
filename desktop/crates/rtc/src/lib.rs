//! The picture's transport: WebRTC on one UDP port (protocol.md sections 5.4, 7.3 and 9).
//!
//! This is the net helper's WebRTC half, without any Windows code and without any I/O of
//! its own. [`Agent`] keeps the connections of one UDP port, at most two at a time, and
//! [`Client`] is the other end, for the test client and the simulator. Both are sans-IO:
//! they take datagrams and a time, and give back datagrams, events and the next time they
//! want to be woken. [`udp::Pump`] drives either over a real socket; the simulator drives
//! them in virtual time.
//!
//! What this crate does not do: open, seal or check any message (the supervisor does, with
//! `hive-desktop-seal`), decide quality (`hive-desktop-ladder`), or encode.

#![forbid(unsafe_code)]

pub mod agent;
pub mod client;
pub mod sdp;
pub mod udp;

use std::net::SocketAddr;
use std::time::Instant;

pub use agent::{Agent, AgentConfig, AgentEvent, ConnId, Feedback, OfferRefused};
pub use client::{Client, ClientEvent, Frame};
pub use hive_desktop_wire::Channel;
pub use str0m;

/// The largest UDP datagram either way (protocol.md section 11). The tailnet carries 1280.
pub const MAX_DATAGRAM: usize = 1200;

/// What str0m aims for when it splits packets: under [`MAX_DATAGRAM`] with room to spare.
pub const MTU_TARGET: usize = 1150;

/// The default UDP port.
pub const DEFAULT_PORT: u16 = 48446;

/// The playout-delay header extension's id in the offers this crate makes. An answer uses
/// whatever id the offer gave it.
pub const PLAYOUT_DELAY_EXT_ID: u8 = 5;

/// One UDP datagram to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    /// The local address it leaves from.
    pub source: SocketAddr,
    /// Where it goes.
    pub destination: SocketAddr,
    /// Its bytes, at most [`MAX_DATAGRAM`].
    pub contents: Vec<u8>,
}

/// Anything driven by datagrams and time: the agent's transport and the client.
pub trait Endpoint {
    /// One datagram arrived at `destination` from `source`.
    fn receive(&mut self, now: Instant, source: SocketAddr, destination: SocketAddr, data: &[u8]);
    /// Time moved on to `now`.
    fn handle_timeout(&mut self, now: Instant);
    /// The next datagram to send, if any.
    fn poll_transmit(&mut self) -> Option<Datagram>;
    /// When [`Endpoint::handle_timeout`] must next be called.
    fn poll_timeout(&self) -> Option<Instant>;
}

/// The data channels' settings (protocol.md section 7.3): all negotiated with fixed ids.
pub(crate) fn channel_config(channel: Channel) -> str0m::channel::ChannelConfig {
    use str0m::channel::{ChannelConfig, Reliability};
    ChannelConfig {
        label: channel.label().to_string(),
        ordered: channel.reliable(),
        reliability: if channel.reliable() {
            Reliability::Reliable
        } else {
            Reliability::MaxRetransmits { retransmits: 0 }
        },
        negotiated: Some(channel.id()),
        protocol: String::new(),
    }
}

/// The 90 kHz media time of a capture time in microseconds.
pub(crate) fn media_time(capture_us: u64) -> str0m::media::MediaTime {
    use str0m::media::{Frequency, MediaTime};
    MediaTime::new(capture_us.wrapping_mul(9) / 100, Frequency::NINETY_KHZ)
}

/// The RTP payload type and timestamp of an outgoing datagram, if it is RTP. The RTP
/// header is not encrypted by SRTP, so this reads only what is on the wire anyway.
pub(crate) fn rtp_header(datagram: &[u8]) -> Option<(u8, u32)> {
    if datagram.len() < 12 || datagram[0] >> 6 != 2 {
        return None;
    }
    // RTCP shares the first bits; its packet types 192 to 223 sit where RTP has the
    // marker bit and payload type.
    if (192..=223).contains(&datagram[1]) {
        return None;
    }
    let ts = u32::from_be_bytes([datagram[4], datagram[5], datagram[6], datagram[7]]);
    Some((datagram[1] & 0x7f, ts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtp_headers_are_read_and_rtcp_is_not() {
        let mut rtp = vec![0x80, 0x80 | 102, 0, 1, 0, 0, 0x30, 0x39, 1, 2, 3, 4];
        assert_eq!(rtp_header(&rtp), Some((102, 12345)));
        rtp[1] = 200; // a sender report
        assert_eq!(rtp_header(&rtp), None);
        assert_eq!(rtp_header(&[0x16, 0xfe, 0xfd]), None); // DTLS
    }

    #[test]
    fn media_time_is_90_khz() {
        assert_eq!(media_time(1_000_000).numer(), 90_000);
        assert_eq!(media_time(33_333).numer(), 2_999);
    }
}
