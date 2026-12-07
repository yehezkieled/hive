//! Sealed frames (protocol.md section 7).
//!
//! After sign-off every data-channel message in both directions is one frame:
//!
//! | Bytes | Field |
//! |---|---|
//! | 8 | Counter |
//! | n | AES-256-GCM ciphertext of the message |
//! | 16 | The GCM tag |
//!
//! The nonce is four zero bytes followed by the counter; there is no associated data,
//! because each key seals one channel in one direction. A sender never reuses a counter.
//! On `auth` and `ctl` the receiver accepts only the next counter ([`Ordered`]); on `ptr`
//! only a counter greater than any accepted before ([`Latest`]).
//!
//! Only the client and the supervisor hold these keys. The net helper moves sealed bytes
//! and cannot open them.

#![forbid(unsafe_code)]

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use hive_desktop_wire::Channel;
use hive_desktop_wire::limits::MAX_SEALED_FRAME;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// The counter's size.
pub const COUNTER_LEN: usize = 8;
/// The GCM tag's size.
pub const TAG_LEN: usize = 16;
/// The smallest frame: a counter, one message byte (the type) and a tag.
pub const MIN_FRAME: usize = COUNTER_LEN + 1 + TAG_LEN;
/// The largest frame (section 7.1).
pub const MAX_FRAME: usize = MAX_SEALED_FRAME;
/// The largest message a frame can hold.
pub const MAX_MESSAGE: usize = MAX_FRAME - COUNTER_LEN - TAG_LEN;
/// `ptr` frames that do not open before the session ends with reason 9 (section 11).
pub const PTR_FAILURE_LIMIT: u32 = 100;

/// A 32-byte session key, wiped when dropped.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct Key([u8; 32]);

impl Key {
    /// Wraps raw key bytes.
    pub fn new(bytes: [u8; 32]) -> Key {
        Key(bytes)
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new(&self.0.into())
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

/// The five session keys of section 6.5, by name.
#[derive(Debug, Clone)]
pub struct SessionKeys {
    /// Seals `auth`, client to agent.
    pub auth_c2s: Key,
    /// Seals `auth`, agent to client.
    pub auth_s2c: Key,
    /// Seals `ctl`, client to agent.
    pub ctl_c2s: Key,
    /// Seals `ctl`, agent to client.
    pub ctl_s2c: Key,
    /// Seals `ptr`, client to agent.
    pub ptr_c2s: Key,
}

/// Why a frame could not be sealed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealError {
    /// The message is empty or would make a frame over 16,640 bytes.
    Size,
    /// Every counter has been used.
    Exhausted,
}

impl std::fmt::Display for SealError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SealError::Size => f.write_str("message size out of bounds"),
            SealError::Exhausted => f.write_str("counter exhausted"),
        }
    }
}

impl std::error::Error for SealError {}

/// Why a frame was not accepted. On `auth` and `ctl` every one of these ends the session
/// with reason 9.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// Shorter than [`MIN_FRAME`] or longer than [`MAX_FRAME`].
    Size,
    /// The tag did not verify: wrong key, or changed bytes.
    Seal,
    /// The counter is not the one expected.
    Counter,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Size => f.write_str("frame size out of bounds"),
            OpenError::Seal => f.write_str("frame did not open"),
            OpenError::Counter => f.write_str("unexpected counter"),
        }
    }
}

impl std::error::Error for OpenError {}

fn nonce(counter: u64) -> Nonce<aes_gcm::aead::consts::U12> {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    n.into()
}

/// Seals `message` with an explicit counter. Use a [`Sender`], which never repeats one;
/// this exists for test vectors.
pub fn seal_with_counter(key: &Key, counter: u64, message: &[u8]) -> Result<Vec<u8>, SealError> {
    if message.is_empty() || message.len() > MAX_MESSAGE {
        return Err(SealError::Size);
    }
    let sealed = key
        .cipher()
        .encrypt(&nonce(counter), message)
        .map_err(|_| SealError::Size)?;
    let mut frame = Vec::with_capacity(COUNTER_LEN + sealed.len());
    frame.extend_from_slice(&counter.to_be_bytes());
    frame.extend_from_slice(&sealed);
    Ok(frame)
}

/// Opens a frame: its counter and the message inside. Checks nothing about the counter.
pub fn open(key: &Key, frame: &[u8]) -> Result<(u64, Vec<u8>), OpenError> {
    if frame.len() < MIN_FRAME || frame.len() > MAX_FRAME {
        return Err(OpenError::Size);
    }
    let (head, body) = frame.split_at(COUNTER_LEN);
    let mut counter = [0u8; COUNTER_LEN];
    counter.copy_from_slice(head);
    let counter = u64::from_be_bytes(counter);
    let message = key
        .cipher()
        .decrypt(&nonce(counter), body)
        .map_err(|_| OpenError::Seal)?;
    Ok((counter, message))
}

/// Seals one channel in one direction, counting from 0.
pub struct Sender {
    key: Key,
    next: Option<u64>,
}

impl Sender {
    /// A sender whose first frame has counter 0.
    pub fn new(key: Key) -> Sender {
        Sender { key, next: Some(0) }
    }

    /// Seals the next message.
    pub fn seal(&mut self, message: &[u8]) -> Result<Vec<u8>, SealError> {
        let counter = self.next.ok_or(SealError::Exhausted)?;
        let frame = seal_with_counter(&self.key, counter, message)?;
        self.next = counter.checked_add(1);
        Ok(frame)
    }
}

impl std::fmt::Debug for Sender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sender")
            .field("next", &self.next)
            .finish_non_exhaustive()
    }
}

/// Receives `auth` or `ctl`: ordered and reliable, so only the next counter is accepted.
pub struct Ordered {
    key: Key,
    next: u64,
}

impl Ordered {
    /// A receiver expecting counter 0.
    pub fn new(key: Key) -> Ordered {
        Ordered { key, next: 0 }
    }

    /// The message inside the next frame. Any error ends the session with reason 9.
    pub fn accept(&mut self, frame: &[u8]) -> Result<Vec<u8>, OpenError> {
        let (counter, message) = open(&self.key, frame)?;
        if counter != self.next {
            return Err(OpenError::Counter);
        }
        self.next = self.next.checked_add(1).ok_or(OpenError::Counter)?;
        Ok(message)
    }
}

impl std::fmt::Debug for Ordered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ordered")
            .field("next", &self.next)
            .finish_non_exhaustive()
    }
}

/// What [`Latest`] did with a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    /// The frame is newer than any before it: here is its message.
    Message(Vec<u8>),
    /// It opened but is not newer than one already accepted: silently dropped.
    Stale,
    /// It did not open: dropped and counted. Carries the count so far.
    Failed(u32),
}

/// Receives `ptr`: messages are lost and reordered by design, so a frame is accepted only
/// when its counter is greater than any accepted before, and the rest are dropped.
pub struct Latest {
    key: Key,
    last: Option<u64>,
    failures: u32,
}

impl Latest {
    /// A receiver that has accepted nothing yet.
    pub fn new(key: Key) -> Latest {
        Latest {
            key,
            last: None,
            failures: 0,
        }
    }

    /// Opens a frame. The caller ends the session when [`Latest::exhausted`] becomes true.
    pub fn accept(&mut self, frame: &[u8]) -> Received {
        match open(&self.key, frame) {
            Ok((counter, message)) => {
                if self.last.is_some_and(|last| counter <= last) {
                    return Received::Stale;
                }
                self.last = Some(counter);
                Received::Message(message)
            }
            Err(_) => {
                self.failures = self.failures.saturating_add(1);
                Received::Failed(self.failures)
            }
        }
    }

    /// Frames that did not open so far.
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Whether the failures reached the limit of section 11, which ends the session.
    pub fn exhausted(&self) -> bool {
        self.failures >= PTR_FAILURE_LIMIT
    }
}

impl std::fmt::Debug for Latest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Latest")
            .field("last", &self.last)
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}

/// What came in on one channel, opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    /// A message to act on.
    Message(Vec<u8>),
    /// Nothing to do: a stale or unopened `ptr` frame, already counted.
    Dropped,
}

/// The agent's side of a signed-off connection: it seals `auth` and `ctl` to the client
/// and opens all three channels from it. In the service build the supervisor holds this.
#[derive(Debug)]
pub struct AgentChannels {
    auth_tx: Sender,
    ctl_tx: Sender,
    auth_rx: Ordered,
    ctl_rx: Ordered,
    ptr_rx: Latest,
}

impl AgentChannels {
    /// From the session keys.
    pub fn new(keys: SessionKeys) -> AgentChannels {
        AgentChannels {
            auth_tx: Sender::new(keys.auth_s2c),
            ctl_tx: Sender::new(keys.ctl_s2c),
            auth_rx: Ordered::new(keys.auth_c2s),
            ctl_rx: Ordered::new(keys.ctl_c2s),
            ptr_rx: Latest::new(keys.ptr_c2s),
        }
    }

    /// Seals a message to the client. The agent sends nothing on `ptr`.
    pub fn seal(&mut self, channel: Channel, message: &[u8]) -> Result<Vec<u8>, SealError> {
        match channel {
            Channel::Auth => self.auth_tx.seal(message),
            Channel::Ctl => self.ctl_tx.seal(message),
            Channel::Ptr => Err(SealError::Size),
        }
    }

    /// Opens a frame from the client. An error ends the session with reason 9; so does a
    /// `ptr` failure count reaching the limit, reported as [`OpenError::Seal`].
    pub fn open(&mut self, channel: Channel, frame: &[u8]) -> Result<Inbound, OpenError> {
        match channel {
            Channel::Auth => self.auth_rx.accept(frame).map(Inbound::Message),
            Channel::Ctl => self.ctl_rx.accept(frame).map(Inbound::Message),
            Channel::Ptr => match self.ptr_rx.accept(frame) {
                Received::Message(m) => Ok(Inbound::Message(m)),
                Received::Stale => Ok(Inbound::Dropped),
                Received::Failed(_) if self.ptr_rx.exhausted() => Err(OpenError::Seal),
                Received::Failed(_) => Ok(Inbound::Dropped),
            },
        }
    }
}

/// The client's side: it seals all three channels to the agent and opens `auth` and `ctl`
/// from it. The page does this in JavaScript; this is for the scripted client and tests.
#[derive(Debug)]
pub struct ClientChannels {
    auth_tx: Sender,
    ctl_tx: Sender,
    ptr_tx: Sender,
    auth_rx: Ordered,
    ctl_rx: Ordered,
}

impl ClientChannels {
    /// From the session keys.
    pub fn new(keys: SessionKeys) -> ClientChannels {
        ClientChannels {
            auth_tx: Sender::new(keys.auth_c2s),
            ctl_tx: Sender::new(keys.ctl_c2s),
            ptr_tx: Sender::new(keys.ptr_c2s),
            auth_rx: Ordered::new(keys.auth_s2c),
            ctl_rx: Ordered::new(keys.ctl_s2c),
        }
    }

    /// Seals a message to the agent.
    pub fn seal(&mut self, channel: Channel, message: &[u8]) -> Result<Vec<u8>, SealError> {
        match channel {
            Channel::Auth => self.auth_tx.seal(message),
            Channel::Ctl => self.ctl_tx.seal(message),
            Channel::Ptr => self.ptr_tx.seal(message),
        }
    }

    /// Opens a frame from the agent. The agent sends nothing on `ptr`.
    pub fn open(&mut self, channel: Channel, frame: &[u8]) -> Result<Vec<u8>, OpenError> {
        match channel {
            Channel::Auth => self.auth_rx.accept(frame),
            Channel::Ctl => self.ctl_rx.accept(frame),
            Channel::Ptr => Err(OpenError::Seal),
        }
    }
}
