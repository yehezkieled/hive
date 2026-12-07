//! The Desktop protocol's messages, version 1.
//!
//! Every byte layout in `docs/desktop/protocol.md` that travels inside the WebRTC
//! connection lives here, and nothing else does: no cryptography, no state, no I/O.
//!
//! - [`signoff`]: the six unsealed sign-off messages of section 6.3.
//! - [`msg`]: the messages inside sealed frames, section 8, one enum per channel and
//!   direction.
//! - [`pos`]: how a position maps to a desktop pixel, section 8.6.
//! - [`der`]: the strict conversion of an authenticator's DER signature to the fixed
//!   64-byte form the net helper passes on (section 10.1).
//!
//! Decoding is strict. A message with an unknown type, the wrong length for its type, a
//! field outside its range or bytes left over is an [`Error`]; section 8 makes every such
//! message a protocol error. All multi-byte integers are big-endian.
//!
//! Message type `07` (`DEV_ASSERT`, section 13) is deliberately absent. It exists only
//! in development builds of the prototype and the test agent, which handle it
//! themselves, so no feature of this crate can carry it into the service build.

#![forbid(unsafe_code)]

pub mod der;
pub mod msg;
pub mod pos;
pub mod signoff;

mod bytes;

use std::fmt;

/// The protocol version: the byte in `HELLO` and `CHALLENGE` (section 14).
pub const VERSION: u8 = 1;

/// Fixed sizes and limits from protocol.md section 11.
pub mod limits {
    /// A random nonce in sign-off, touches and enrolment.
    pub const NONCE_LEN: usize = 32;
    /// An uncompressed P-256 point: `04`, X, Y.
    pub const POINT_LEN: usize = 65;
    /// A fixed ECDSA P-256 signature, `r || s`.
    pub const RAW_SIGNATURE_LEN: usize = 64;
    /// The session id in `READY`.
    pub const SESSION_ID_LEN: usize = 16;
    /// A passkey's fingerprint in `ENROL_WAIT`.
    pub const FINGERPRINT_LEN: usize = 10;
    /// A credential id.
    pub const MAX_CREDENTIAL_ID: usize = 255;
    /// Credential ids listed in one `CHALLENGE`.
    pub const MAX_CREDENTIALS: usize = 8;
    /// Authenticator data in an assertion.
    pub const MAX_AUTHENTICATOR_DATA: usize = 256;
    /// Client data JSON in an assertion.
    pub const MAX_CLIENT_DATA: usize = 1024;
    /// An assertion's DER signature.
    pub const MAX_SIGNATURE: usize = 72;
    /// UTF-8 bytes in one `TEXT`.
    pub const MAX_TEXT: usize = 4096;
    /// Each side of a cursor shape, in pixels.
    pub const MAX_CURSOR_SIDE: u8 = 64;
    /// A device label or an app label, in bytes.
    pub const MAX_LABEL: usize = 32;
    /// Apps in the list.
    pub const MAX_APPS: usize = 16;
    /// Contacts of a touch: 0 to 9.
    pub const MAX_CONTACT: u8 = 9;
    /// The largest sealed frame, counter and tag included (section 7.1).
    pub const MAX_SEALED_FRAME: usize = 16_640;
}

/// Why a message was refused. The variants name the rule that was broken; none of them
/// is ever shown to the client, which only learns that the message was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The message is empty.
    Empty,
    /// The type byte is not one this channel and direction carry.
    UnknownType(u8),
    /// The message ended before a field it must hold.
    Truncated,
    /// Bytes are left over after the last field.
    TrailingBytes,
    /// A length field is zero or above its limit.
    Length,
    /// The protocol version is not 1 (`REFUSE 1` in sign-off).
    Version,
    /// A field holds a value outside its range; the name says which.
    Range(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Empty => f.write_str("empty message"),
            Error::UnknownType(t) => write!(f, "unknown message type {t:#04x}"),
            Error::Truncated => f.write_str("message cut short"),
            Error::TrailingBytes => f.write_str("bytes after the last field"),
            Error::Length => f.write_str("a length field is out of bounds"),
            Error::Version => f.write_str("protocol version not supported"),
            Error::Range(field) => write!(f, "{field} is out of range"),
        }
    }
}

impl std::error::Error for Error {}

/// The three data channels (section 7.3). Both sides make them with `negotiated: true`
/// and these fixed ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Channel {
    /// Id 0: sign-off, touches, session notices. Ordered and reliable.
    Auth = 0,
    /// Id 1: keys, buttons, tiles and the screen's state. Ordered and reliable.
    Ctl = 1,
    /// Id 2: pointer moves. Unordered, no retransmission.
    Ptr = 2,
}

impl Channel {
    /// Every channel, in id order.
    pub const ALL: [Channel; 3] = [Channel::Auth, Channel::Ctl, Channel::Ptr];

    /// The negotiated SCTP stream id.
    pub const fn id(self) -> u16 {
        self as u16
    }

    /// The channel's label, as both sides create it.
    pub const fn label(self) -> &'static str {
        match self {
            Channel::Auth => "auth",
            Channel::Ctl => "ctl",
            Channel::Ptr => "ptr",
        }
    }

    /// Whether the channel is ordered and reliable. `ptr` is neither: it is unordered
    /// and made with `maxRetransmits: 0`.
    pub const fn reliable(self) -> bool {
        !matches!(self, Channel::Ptr)
    }

    /// The channel for a negotiated id, if it is one of the three.
    pub const fn from_id(id: u16) -> Option<Channel> {
        match id {
            0 => Some(Channel::Auth),
            1 => Some(Channel::Ctl),
            2 => Some(Channel::Ptr),
            _ => None,
        }
    }
}
