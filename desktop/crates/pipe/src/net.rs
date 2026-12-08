//! Supervisor and net helper (protocol.md section 10.4). Frames of at most 64 KiB.
//!
//! The net helper is untrusted. Everything it sends is a [`FromNet`] record of one fixed
//! size per type; the supervisor decodes it with [`FromNet::decode`], which checks the
//! size, every length against its slot and that every slot's padding is zero, and then
//! checks every value again before use.
//!
//! [`translate`] is the net helper's side. It turns one data-channel message into a
//! record: before sign-off the `auth` channel carries the unsealed messages of section
//! 6.3, which it decodes into typed records, converting an assertion's DER signature to
//! the fixed 64-byte form; everything else is a sealed frame, passed on as counter,
//! ciphertext and tag for the supervisor to authenticate.
//!
//! A sealed frame and an unsealed message are told apart by their first byte. Unsealed
//! messages start with their type, `01` to `07`. A sealed frame starts with its 8-byte
//! counter, which counts from 0 and so starts with a zero byte for its first 2^56
//! frames.
//!
//! Development builds' `RX_DEV_ASSERT` (type `07`, section 13) is not in this crate: the
//! service build has no code for it (threat-model.md S21).

use std::net::{Ipv4Addr, SocketAddrV4};

use hive_desktop_wire::limits::{
    MAX_AUTHENTICATOR_DATA, MAX_CLIENT_DATA, MAX_CREDENTIAL_ID, MAX_SEALED_FRAME, NONCE_LEN,
    POINT_LEN, RAW_SIGNATURE_LEN,
};
use hive_desktop_wire::signoff::{self, Assertion, EnrolKey, HELLO_LEN, Hello};
use hive_desktop_wire::{Channel, der};

use crate::bytes::{In, Out};
use crate::{CONTROL_FRAME_MAX, Frame, PipeError, encode_frame};

/// A sealed frame's counter.
pub const COUNTER_LEN: usize = 8;
/// A sealed frame's GCM tag.
pub const TAG_LEN: usize = 16;
/// The ciphertext slot: the largest frame less its counter and tag (16,616 bytes).
pub const CIPHERTEXT_SLOT: usize = MAX_SEALED_FRAME - COUNTER_LEN - TAG_LEN;
/// The smallest sealed frame: a counter, a one-byte message and a tag.
pub const MIN_SEALED_FRAME: usize = COUNTER_LEN + 1 + TAG_LEN;
/// The most addresses `START` carries in its allowlist.
pub const MAX_ALLOWLIST: usize = 64;

/// Record types, supervisor to net helper.
pub mod to_types {
    /// `START`.
    pub const START: u8 = 0x01;
    /// `LINK_PROOF`.
    pub const LINK_PROOF: u8 = 0x02;
    /// `LINK_ACK_RESULT`.
    pub const LINK_ACK_RESULT: u8 = 0x03;
    /// `OUT`.
    pub const OUT: u8 = 0x04;
    /// `PEER_OK`.
    pub const PEER_OK: u8 = 0x05;
    /// `PEER_DROP`.
    pub const PEER_DROP: u8 = 0x06;
    /// `ENROL_PROVE`.
    pub const ENROL_PROVE: u8 = 0x07;
    /// `POKE_DESK`.
    pub const POKE_DESK: u8 = 0x08;
    /// `STOP`.
    pub const STOP: u8 = 0x09;
    /// `MEDIA`: the net helper's ends of a new media pipe.
    pub const MEDIA: u8 = 0x0A;
}

/// Record types, net helper to supervisor.
pub mod from_types {
    /// `LISTENING`.
    pub const LISTENING: u8 = 0x81;
    /// `LINK`.
    pub const LINK: u8 = 0x82;
    /// `RX_LINK_NONCE`.
    pub const RX_LINK_NONCE: u8 = 0x83;
    /// `RX_LINK_ACK`.
    pub const RX_LINK_ACK: u8 = 0x84;
    /// `PEER_UP`.
    pub const PEER_UP: u8 = 0x85;
    /// `RX_HELLO`.
    pub const RX_HELLO: u8 = 0x86;
    /// `RX_ASSERT`.
    pub const RX_ASSERT: u8 = 0x87;
    /// `RX_ENROL_KEY`.
    pub const RX_ENROL_KEY: u8 = 0x88;
    /// `RX_SEALED`.
    pub const RX_SEALED: u8 = 0x89;
    /// `PEER_DOWN`.
    pub const PEER_DOWN: u8 = 0x8A;
    /// `RX_BAD`: a message the helper could not turn into a record; see [`super::Bad`].
    pub const RX_BAD: u8 = 0x8B;
}

/// Fixed body sizes of the net helper's records.
pub mod sizes {
    use super::*;
    /// `PEER_UP`: connection, address, port.
    pub const PEER_UP: usize = 4 + 4 + 2;
    /// `RX_HELLO`: connection, the 100-byte `HELLO`.
    pub const RX_HELLO: usize = 4 + HELLO_LEN;
    /// `RX_ASSERT`: connection, three slots, the raw signature.
    pub const RX_ASSERT: usize = 4
        + (4 + MAX_CREDENTIAL_ID)
        + (4 + MAX_AUTHENTICATOR_DATA)
        + (4 + MAX_CLIENT_DATA)
        + RAW_SIGNATURE_LEN;
    /// `RX_ENROL_KEY`: connection, one slot, the point.
    pub const RX_ENROL_KEY: usize = 4 + (4 + MAX_CREDENTIAL_ID) + POINT_LEN;
    /// `RX_SEALED`: connection, channel, counter, ciphertext slot, tag.
    pub const RX_SEALED: usize = 4 + 1 + COUNTER_LEN + (4 + CIPHERTEXT_SLOT) + TAG_LEN;
    /// `PEER_DOWN`: connection.
    pub const PEER_DOWN: usize = 4;
    /// `RX_BAD`: connection, channel, why.
    pub const RX_BAD: usize = 4 + 1 + 1;
}

/// A passkey's answer as the supervisor gets it: bounded fields and a fixed `r || s`
/// signature. Made from `ASSERT` by the net helper, and from a sealed `TOUCH_ASSERT` by
/// the supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawAssertion {
    /// 1 to 255 bytes.
    pub credential_id: Vec<u8>,
    /// 1 to 256 bytes.
    pub authenticator_data: Vec<u8>,
    /// 1 to 1024 bytes.
    pub client_data_json: Vec<u8>,
    /// ECDSA P-256 `r || s`.
    pub signature: [u8; RAW_SIGNATURE_LEN],
}

impl RawAssertion {
    /// From a decoded assertion, converting its DER signature strictly.
    pub fn from_assertion(a: &Assertion) -> Result<RawAssertion, der::Malformed> {
        Ok(RawAssertion {
            credential_id: a.credential_id.clone(),
            authenticator_data: a.authenticator_data.clone(),
            client_data_json: a.client_data_json.clone(),
            signature: der::to_raw(&a.signature)?,
        })
    }
}

/// A sealed frame in pieces: counter, ciphertext, tag. The supervisor authenticates it
/// before it reads anything inside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedFrame {
    /// The counter.
    pub counter: u64,
    /// 1 to 16,616 bytes.
    pub ciphertext: Vec<u8>,
    /// The GCM tag.
    pub tag: [u8; TAG_LEN],
}

impl SealedFrame {
    /// The frame's bytes as the seal crate reads them.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(COUNTER_LEN + self.ciphertext.len() + TAG_LEN);
        out.extend_from_slice(&self.counter.to_be_bytes());
        out.extend_from_slice(&self.ciphertext);
        out.extend_from_slice(&self.tag);
        out
    }

    /// Splits a frame, if its size is within bounds.
    pub fn from_bytes(frame: &[u8]) -> Option<SealedFrame> {
        if !(MIN_SEALED_FRAME..=MAX_SEALED_FRAME).contains(&frame.len()) {
            return None;
        }
        let (counter, rest) = frame.split_at(COUNTER_LEN);
        let (ciphertext, tag) = rest.split_at(rest.len() - TAG_LEN);
        Some(SealedFrame {
            counter: u64::from_be_bytes(counter.try_into().ok()?),
            ciphertext: ciphertext.to_vec(),
            tag: tag.try_into().ok()?,
        })
    }
}

/// Why the net helper could not turn a message into a record.
///
/// The `RX_BAD` record of section 10.4: without it, the supervisor could neither answer
/// `REFUSE 1` to a `HELLO` of another version nor log `version` or `malformed` (section
/// 12.1). It carries no network bytes. Added by lane E and waiting for the security
/// lane's review: open point 15 of section 15.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    /// 1: a `HELLO` of another protocol version.
    Version = 1,
    /// 2: an unsealed message that is not well formed.
    Malformed = 2,
    /// 3: a sealed frame shorter or longer than the bounds of section 7.1.
    Frame = 3,
}

impl Bad {
    fn from_u8(v: u8) -> Result<Bad, PipeError> {
        match v {
            1 => Ok(Bad::Version),
            2 => Ok(Bad::Malformed),
            3 => Ok(Bad::Frame),
            _ => Err(PipeError::Range("bad")),
        }
    }
}

/// Net helper to supervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromNet {
    /// The UDP port is bound.
    Listening,
    /// The desk link is up (only after the supervisor accepted the desk's ack) or down.
    Link(bool),
    /// The desk's challenge nonce.
    LinkNonce([u8; NONCE_LEN]),
    /// The desk's ack.
    LinkAck([u8; 32]),
    /// A connection came up. The address is a hint, never authorization evidence.
    PeerUp {
        /// The connection.
        conn: u32,
        /// The remote address it reports.
        addr: Ipv4Addr,
        /// The remote port it reports.
        port: u16,
    },
    /// A `HELLO`, exactly as received (100 bytes, type byte included).
    Hello {
        /// The connection.
        conn: u32,
        /// The message.
        hello: [u8; HELLO_LEN],
    },
    /// An `ASSERT`.
    Assert {
        /// The connection.
        conn: u32,
        /// Its fields.
        assertion: RawAssertion,
    },
    /// An `ENROL_KEY`.
    EnrolKey {
        /// The connection.
        conn: u32,
        /// 1 to 255 bytes.
        credential_id: Vec<u8>,
        /// The new passkey's public key.
        public_point: [u8; POINT_LEN],
    },
    /// A sealed frame on one channel.
    Sealed {
        /// The connection.
        conn: u32,
        /// The channel it came on.
        channel: Channel,
        /// The frame.
        frame: SealedFrame,
    },
    /// A connection went away.
    PeerDown {
        /// The connection.
        conn: u32,
    },
    /// A message that could not be made into a record.
    Bad {
        /// The connection.
        conn: u32,
        /// The channel it came on.
        channel: Channel,
        /// Why.
        why: Bad,
    },
}

fn channel(v: u8) -> Result<Channel, PipeError> {
    Channel::from_id(u16::from(v)).ok_or(PipeError::Range("channel"))
}

fn ipv4(b: [u8; 4]) -> Ipv4Addr {
    Ipv4Addr::from(b)
}

impl FromNet {
    /// The record's frame bytes.
    pub fn encode(&self) -> Vec<u8> {
        use from_types::*;
        let (kind, body) = match self {
            FromNet::Listening => (LISTENING, Vec::new()),
            FromNet::Link(up) => (LINK, vec![u8::from(*up)]),
            FromNet::LinkNonce(n) => (RX_LINK_NONCE, n.to_vec()),
            FromNet::LinkAck(a) => (RX_LINK_ACK, a.to_vec()),
            FromNet::PeerUp { conn, addr, port } => (
                PEER_UP,
                Out::new().u32(*conn).bytes(&addr.octets()).u16(*port).0,
            ),
            FromNet::Hello { conn, hello } => (RX_HELLO, Out::new().u32(*conn).bytes(hello).0),
            FromNet::Assert { conn, assertion: a } => (
                RX_ASSERT,
                Out::new()
                    .u32(*conn)
                    .slot(&a.credential_id, MAX_CREDENTIAL_ID)
                    .slot(&a.authenticator_data, MAX_AUTHENTICATOR_DATA)
                    .slot(&a.client_data_json, MAX_CLIENT_DATA)
                    .bytes(&a.signature)
                    .0,
            ),
            FromNet::EnrolKey {
                conn,
                credential_id,
                public_point,
            } => (
                RX_ENROL_KEY,
                Out::new()
                    .u32(*conn)
                    .slot(credential_id, MAX_CREDENTIAL_ID)
                    .bytes(public_point)
                    .0,
            ),
            FromNet::Sealed {
                conn,
                channel,
                frame,
            } => (
                RX_SEALED,
                Out::new()
                    .u32(*conn)
                    .u8(*channel as u8)
                    .u64(frame.counter)
                    .slot(&frame.ciphertext, CIPHERTEXT_SLOT)
                    .bytes(&frame.tag)
                    .0,
            ),
            FromNet::PeerDown { conn } => (PEER_DOWN, Out::new().u32(*conn).0),
            FromNet::Bad { conn, channel, why } => (
                RX_BAD,
                Out::new().u32(*conn).u8(*channel as u8).u8(*why as u8).0,
            ),
        };
        encode_frame(kind, &body)
    }

    /// Reads a record from the net helper, checking its fixed size, every length against
    /// its slot and the slots' padding.
    pub fn decode(frame: &Frame) -> Result<FromNet, PipeError> {
        use from_types::*;
        let expected = match frame.kind {
            LISTENING => 0,
            LINK => 1,
            RX_LINK_NONCE | RX_LINK_ACK => 32,
            PEER_UP => sizes::PEER_UP,
            RX_HELLO => sizes::RX_HELLO,
            RX_ASSERT => sizes::RX_ASSERT,
            RX_ENROL_KEY => sizes::RX_ENROL_KEY,
            RX_SEALED => sizes::RX_SEALED,
            PEER_DOWN => sizes::PEER_DOWN,
            RX_BAD => sizes::RX_BAD,
            other => return Err(PipeError::UnknownType(other)),
        };
        if frame.body.len() != expected {
            return Err(PipeError::Size);
        }
        let mut r = In::new(&frame.body);
        let out = match frame.kind {
            LISTENING => FromNet::Listening,
            LINK => FromNet::Link(match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(PipeError::Range("link")),
            }),
            RX_LINK_NONCE => FromNet::LinkNonce(r.array()?),
            RX_LINK_ACK => FromNet::LinkAck(r.array()?),
            PEER_UP => FromNet::PeerUp {
                conn: r.u32()?,
                addr: ipv4(r.array()?),
                port: r.u16()?,
            },
            RX_HELLO => FromNet::Hello {
                conn: r.u32()?,
                hello: r.array()?,
            },
            RX_ASSERT => FromNet::Assert {
                conn: r.u32()?,
                assertion: RawAssertion {
                    credential_id: r.slot(MAX_CREDENTIAL_ID, "credential id")?.to_vec(),
                    authenticator_data: r
                        .slot(MAX_AUTHENTICATOR_DATA, "authenticator data")?
                        .to_vec(),
                    client_data_json: r.slot(MAX_CLIENT_DATA, "client data")?.to_vec(),
                    signature: r.array()?,
                },
            },
            RX_ENROL_KEY => FromNet::EnrolKey {
                conn: r.u32()?,
                credential_id: r.slot(MAX_CREDENTIAL_ID, "credential id")?.to_vec(),
                public_point: r.array()?,
            },
            RX_SEALED => FromNet::Sealed {
                conn: r.u32()?,
                channel: channel(r.u8()?)?,
                frame: SealedFrame {
                    counter: r.u64()?,
                    ciphertext: r.slot(CIPHERTEXT_SLOT, "ciphertext")?.to_vec(),
                    tag: r.array()?,
                },
            },
            PEER_DOWN => FromNet::PeerDown { conn: r.u32()? },
            RX_BAD => FromNet::Bad {
                conn: r.u32()?,
                channel: channel(r.u8()?)?,
                why: Bad::from_u8(r.u8()?)?,
            },
            _ => unreachable!("checked above"),
        };
        r.end()?;
        Ok(out)
    }
}

/// The net helper's side: one data-channel message from connection `conn`, as the record
/// it sends the supervisor. It decodes only the bounded unsealed sign-off messages
/// (`HELLO`, `ASSERT`, `ENROL_KEY`); everything else is passed on as a sealed frame.
pub fn translate(conn: u32, channel: Channel, message: &[u8]) -> FromNet {
    let unsealed = channel == Channel::Auth && message.first().is_some_and(|b| *b != 0);
    if !unsealed {
        return match SealedFrame::from_bytes(message) {
            Some(frame) => FromNet::Sealed {
                conn,
                channel,
                frame,
            },
            None => FromNet::Bad {
                conn,
                channel,
                why: Bad::Frame,
            },
        };
    }
    let bad = |why| FromNet::Bad { conn, channel, why };
    match message[0] {
        signoff::HELLO => match Hello::decode(message) {
            Ok(_) => {
                let mut hello = [0; HELLO_LEN];
                hello.copy_from_slice(message);
                FromNet::Hello { conn, hello }
            }
            Err(hive_desktop_wire::Error::Version) => bad(Bad::Version),
            Err(_) => bad(Bad::Malformed),
        },
        signoff::ASSERT => match Assertion::decode_assert(message)
            .ok()
            .and_then(|a| RawAssertion::from_assertion(&a).ok())
        {
            Some(assertion) => FromNet::Assert { conn, assertion },
            None => bad(Bad::Malformed),
        },
        signoff::ENROL_KEY => match EnrolKey::decode(message) {
            Ok(k) => FromNet::EnrolKey {
                conn,
                credential_id: k.credential_id,
                public_point: k.public_point,
            },
            Err(_) => bad(Bad::Malformed),
        },
        _ => bad(Bad::Malformed),
    }
}

/// Supervisor to net helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToNet {
    /// Bind and start: the tailnet address and UDP port, the desk's address and the
    /// allowlist. No agent key.
    Start {
        /// The PC's tailnet address; the only address bound.
        tailnet: Ipv4Addr,
        /// The UDP port.
        port: u16,
        /// The desk, on loopback.
        desk: SocketAddrV4,
        /// Source addresses to accept; everything else is dropped unread.
        allowlist: Vec<Ipv4Addr>,
    },
    /// The agent nonce and proof for the desk link.
    LinkProof {
        /// The agent's nonce.
        agent_nonce: [u8; 32],
        /// The proof.
        proof: [u8; 32],
    },
    /// Whether the supervisor accepted the desk's ack.
    LinkAckResult(bool),
    /// Bytes to send on a connection's channel: an unsealed sign-off message or a sealed
    /// frame.
    Out {
        /// The connection.
        conn: u32,
        /// The channel.
        channel: Channel,
        /// At most one sealed frame's size.
        bytes: Vec<u8>,
    },
    /// Send the picture to this connection.
    PeerOk(u32),
    /// Drop this connection.
    PeerDrop(u32),
    /// Send `ENROL_PROVE` (wire type `06`) with this nonce.
    EnrolProve {
        /// The connection.
        conn: u32,
        /// The prove nonce.
        nonce: [u8; 32],
    },
    /// Send `poke` on the desk link.
    PokeDesk,
    /// Stop.
    Stop,
    /// A new media pipe to a session helper that has just started: the handles the
    /// supervisor duplicated into the net helper for reading `VIDEO` and for writing
    /// `FEEDBACK` (section 10.4). The helper drops any earlier media pipe. The values are
    /// the supervisor's to choose and carry no network bytes.
    Media {
        /// The handle to read `VIDEO` from.
        video: u64,
        /// The handle to write `FEEDBACK` to.
        feedback: u64,
    },
}

impl ToNet {
    /// The record's frame bytes, or an error when a field is over its bound.
    pub fn encode(&self) -> Result<Vec<u8>, PipeError> {
        use to_types::*;
        let (kind, body) = match self {
            ToNet::Start {
                tailnet,
                port,
                desk,
                allowlist,
            } => {
                if allowlist.len() > MAX_ALLOWLIST {
                    return Err(PipeError::Range("allowlist"));
                }
                let mut out = Out::new()
                    .bytes(&tailnet.octets())
                    .u16(*port)
                    .bytes(&desk.ip().octets())
                    .u16(desk.port())
                    .u8(allowlist.len() as u8);
                for a in allowlist {
                    out = out.bytes(&a.octets());
                }
                (START, out.0)
            }
            ToNet::LinkProof { agent_nonce, proof } => {
                (LINK_PROOF, Out::new().bytes(agent_nonce).bytes(proof).0)
            }
            ToNet::LinkAckResult(ok) => (LINK_ACK_RESULT, vec![u8::from(*ok)]),
            ToNet::Out {
                conn,
                channel,
                bytes,
            } => {
                if bytes.is_empty() || bytes.len() > MAX_SEALED_FRAME {
                    return Err(PipeError::Range("out"));
                }
                (OUT, Out::new().u32(*conn).u8(*channel as u8).bytes(bytes).0)
            }
            ToNet::PeerOk(c) => (PEER_OK, c.to_be_bytes().to_vec()),
            ToNet::PeerDrop(c) => (PEER_DROP, c.to_be_bytes().to_vec()),
            ToNet::EnrolProve { conn, nonce } => {
                (ENROL_PROVE, Out::new().u32(*conn).bytes(nonce).0)
            }
            ToNet::PokeDesk => (POKE_DESK, Vec::new()),
            ToNet::Stop => (STOP, Vec::new()),
            ToNet::Media { video, feedback } => (MEDIA, Out::new().u64(*video).u64(*feedback).0),
        };
        Ok(encode_frame(kind, &body))
    }

    /// Reads a record from the supervisor (the net helper's side).
    pub fn decode(frame: &Frame) -> Result<ToNet, PipeError> {
        use to_types::*;
        if frame.body.len() > CONTROL_FRAME_MAX {
            return Err(PipeError::Size);
        }
        let mut r = In::new(&frame.body);
        let out = match frame.kind {
            START => {
                let tailnet = ipv4(r.array()?);
                let port = r.u16()?;
                let desk = SocketAddrV4::new(ipv4(r.array()?), r.u16()?);
                let n = r.u8()? as usize;
                if n > MAX_ALLOWLIST {
                    return Err(PipeError::Range("allowlist"));
                }
                let mut allowlist = Vec::with_capacity(n);
                for _ in 0..n {
                    allowlist.push(ipv4(r.array()?));
                }
                ToNet::Start {
                    tailnet,
                    port,
                    desk,
                    allowlist,
                }
            }
            LINK_PROOF => ToNet::LinkProof {
                agent_nonce: r.array()?,
                proof: r.array()?,
            },
            LINK_ACK_RESULT => ToNet::LinkAckResult(match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(PipeError::Range("ack result")),
            }),
            OUT => {
                let conn = r.u32()?;
                let channel = channel(r.u8()?)?;
                let bytes = r.rest().to_vec();
                if bytes.is_empty() || bytes.len() > MAX_SEALED_FRAME {
                    return Err(PipeError::Range("out"));
                }
                ToNet::Out {
                    conn,
                    channel,
                    bytes,
                }
            }
            PEER_OK => ToNet::PeerOk(r.u32()?),
            PEER_DROP => ToNet::PeerDrop(r.u32()?),
            ENROL_PROVE => ToNet::EnrolProve {
                conn: r.u32()?,
                nonce: r.array()?,
            },
            POKE_DESK => ToNet::PokeDesk,
            STOP => ToNet::Stop,
            MEDIA => ToNet::Media {
                video: r.u64()?,
                feedback: r.u64()?,
            },
            other => return Err(PipeError::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Deframer;
    use hive_desktop_wire::signoff::Intent;

    fn frame(bytes: &[u8]) -> Frame {
        let mut d = Deframer::new(CONTROL_FRAME_MAX);
        d.push(bytes);
        d.next_frame().unwrap().unwrap()
    }

    fn hello_bytes() -> Vec<u8> {
        Hello {
            intent: Intent::Open,
            client_nonce: [7; 32],
            client_eph: [4; 65],
        }
        .encode()
    }

    fn assertion() -> Assertion {
        // A DER signature of r = 1, s = 2.
        Assertion {
            credential_id: vec![1, 2, 3],
            authenticator_data: vec![5; 37],
            client_data_json: b"{\"type\":\"webauthn.get\"}".to_vec(),
            signature: vec![0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x02],
        }
    }

    #[test]
    fn every_record_from_the_net_helper_has_its_fixed_size() {
        let records = [
            FromNet::PeerUp {
                conn: 1,
                addr: Ipv4Addr::new(100, 64, 0, 1),
                port: 5,
            },
            translate(1, Channel::Auth, &hello_bytes()),
            translate(1, Channel::Auth, &assertion().encode_assert().unwrap()),
            translate(
                2,
                Channel::Auth,
                &EnrolKey {
                    credential_id: vec![9; 255],
                    public_point: [4; 65],
                }
                .encode()
                .unwrap(),
            ),
            translate(3, Channel::Ctl, &[0; MIN_SEALED_FRAME]),
            translate(3, Channel::Ptr, &[0; MAX_SEALED_FRAME]),
            FromNet::PeerDown { conn: 4 },
            translate(1, Channel::Auth, &[0x01, 2]),
        ];
        let sizes = [
            sizes::PEER_UP,
            sizes::RX_HELLO,
            sizes::RX_ASSERT,
            sizes::RX_ENROL_KEY,
            sizes::RX_SEALED,
            sizes::RX_SEALED,
            sizes::PEER_DOWN,
            sizes::RX_BAD,
        ];
        for (record, size) in records.iter().zip(sizes) {
            let bytes = record.encode();
            assert_eq!(bytes.len(), 5 + size, "{record:?}");
            assert_eq!(&FromNet::decode(&frame(&bytes)).unwrap(), record);
        }
        assert_eq!(sizes::RX_ASSERT, 1615);
        assert_eq!(sizes::RX_SEALED, 16_649);
        assert_eq!(CIPHERTEXT_SLOT, 16_616);
    }

    #[test]
    fn translate_reads_the_signoff_messages_and_nothing_else_unsealed() {
        let FromNet::Hello { hello, .. } = translate(1, Channel::Auth, &hello_bytes()) else {
            panic!()
        };
        assert_eq!(hello.to_vec(), hello_bytes());

        let FromNet::Assert { assertion: a, .. } =
            translate(1, Channel::Auth, &assertion().encode_assert().unwrap())
        else {
            panic!()
        };
        let mut want = [0; 64];
        want[31] = 1;
        want[63] = 2;
        assert_eq!(a.signature, want);

        let mut v2 = hello_bytes();
        v2[1] = 2;
        assert_eq!(
            translate(1, Channel::Auth, &v2),
            FromNet::Bad {
                conn: 1,
                channel: Channel::Auth,
                why: Bad::Version
            }
        );
        let mut bad_sig = assertion();
        bad_sig.signature = vec![0x30, 0x00];
        for message in [
            hello_bytes()[..99].to_vec(),
            bad_sig.encode_assert().unwrap(),
            vec![0x02, 1],
            vec![0x07],
            vec![0x10],
        ] {
            assert_eq!(
                translate(1, Channel::Auth, &message),
                FromNet::Bad {
                    conn: 1,
                    channel: Channel::Auth,
                    why: Bad::Malformed
                },
                "{message:?}"
            );
        }
    }

    #[test]
    fn sealed_frames_are_split_and_rebuilt_exactly() {
        let mut raw = vec![0, 0, 0, 0, 0, 0, 1, 2];
        raw.extend([0xaa; 40]);
        raw.extend([0xbb; 16]);
        let FromNet::Sealed { frame, channel, .. } = translate(9, Channel::Auth, &raw) else {
            panic!()
        };
        assert_eq!(channel, Channel::Auth);
        assert_eq!(frame.counter, 0x0102);
        assert_eq!(frame.ciphertext.len(), 40);
        assert_eq!(frame.to_bytes(), raw);
        for len in [0, MIN_SEALED_FRAME - 1, MAX_SEALED_FRAME + 1] {
            assert!(matches!(
                translate(9, Channel::Ctl, &vec![0; len]),
                FromNet::Bad {
                    why: Bad::Frame,
                    ..
                }
            ));
        }
    }

    #[test]
    fn the_supervisor_refuses_records_that_break_the_layout() {
        let good = translate(1, Channel::Auth, &assertion().encode_assert().unwrap()).encode();
        let f = frame(&good);

        let mut short = f.clone();
        short.body.pop();
        assert_eq!(FromNet::decode(&short), Err(PipeError::Size));

        // A length past its slot.
        let mut long = f.clone();
        long.body[4..8].copy_from_slice(&256u32.to_be_bytes());
        assert_eq!(
            FromNet::decode(&long),
            Err(PipeError::Range("credential id"))
        );

        // A zero length.
        let mut zero = f.clone();
        zero.body[4..8].copy_from_slice(&0u32.to_be_bytes());
        assert!(FromNet::decode(&zero).is_err());

        // Bytes hidden in the padding.
        let mut hidden = f.clone();
        hidden.body[8 + 200] = 1;
        assert_eq!(FromNet::decode(&hidden), Err(PipeError::Padding));

        // An unknown type, and a record type that goes the other way.
        assert_eq!(
            FromNet::decode(&Frame {
                kind: 0x99,
                body: vec![]
            }),
            Err(PipeError::UnknownType(0x99))
        );
        assert_eq!(
            FromNet::decode(&Frame {
                kind: to_types::STOP,
                body: vec![]
            }),
            Err(PipeError::UnknownType(to_types::STOP))
        );

        // A channel that does not exist.
        let mut sealed = frame(&translate(1, Channel::Ctl, &[0; 30]).encode());
        sealed.body[4] = 3;
        assert_eq!(FromNet::decode(&sealed), Err(PipeError::Range("channel")));
    }

    #[test]
    fn records_to_the_net_helper_round_trip() {
        let records = [
            ToNet::Start {
                tailnet: Ipv4Addr::new(100, 100, 1, 2),
                port: 48446,
                desk: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 8480),
                allowlist: vec![Ipv4Addr::new(100, 64, 0, 9), Ipv4Addr::new(100, 64, 0, 10)],
            },
            ToNet::LinkProof {
                agent_nonce: [1; 32],
                proof: [2; 32],
            },
            ToNet::LinkAckResult(true),
            ToNet::Out {
                conn: 7,
                channel: Channel::Ctl,
                bytes: vec![1, 2, 3],
            },
            ToNet::PeerOk(7),
            ToNet::PeerDrop(7),
            ToNet::EnrolProve {
                conn: 7,
                nonce: [3; 32],
            },
            ToNet::PokeDesk,
            ToNet::Stop,
            ToNet::Media {
                video: 0x1234,
                feedback: u64::MAX,
            },
        ];
        for r in records {
            let bytes = r.encode().unwrap();
            assert_eq!(ToNet::decode(&frame(&bytes)).unwrap(), r);
        }
        assert!(
            ToNet::Start {
                tailnet: Ipv4Addr::UNSPECIFIED,
                port: 1,
                desk: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1),
                allowlist: vec![Ipv4Addr::LOCALHOST; MAX_ALLOWLIST + 1],
            }
            .encode()
            .is_err()
        );
    }
}
