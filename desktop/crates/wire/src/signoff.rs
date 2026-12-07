//! The sign-off messages (protocol.md section 6.3). They travel unsealed, on the `auth`
//! channel only, until both sides hold the session's keys.
//!
//! Decoding checks sizes, lengths and fixed fields. It does not check that a point is on
//! the curve or that a signature verifies: those are cryptographic checks, made by the
//! supervisor (section 6.4).

use crate::bytes::{Reader, Writer, check_len};
use crate::limits::{
    FINGERPRINT_LEN, MAX_AUTHENTICATOR_DATA, MAX_CLIENT_DATA, MAX_CREDENTIAL_ID, MAX_CREDENTIALS,
    MAX_SIGNATURE, NONCE_LEN, POINT_LEN, RAW_SIGNATURE_LEN,
};
use crate::{Error, VERSION};

/// `HELLO`.
pub const HELLO: u8 = 0x01;
/// `CHALLENGE`.
pub const CHALLENGE: u8 = 0x02;
/// `ASSERT`.
pub const ASSERT: u8 = 0x03;
/// `REFUSE`.
pub const REFUSE: u8 = 0x04;
/// `ENROL_KEY`.
pub const ENROL_KEY: u8 = 0x05;
/// `ENROL_PROVE`.
pub const ENROL_PROVE: u8 = 0x06;

/// The size of a `HELLO`, type byte included.
pub const HELLO_LEN: usize = 3 + NONCE_LEN + POINT_LEN;

/// What a `HELLO` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// A new session, or come back to the one that is live.
    Open = 1,
    /// Turn the agent off.
    Off = 2,
    /// Enrol this device.
    Enrol = 3,
}

impl Intent {
    /// The intent for its byte.
    pub fn from_u8(value: u8) -> Result<Intent, Error> {
        match value {
            1 => Ok(Intent::Open),
            2 => Ok(Intent::Off),
            3 => Ok(Intent::Enrol),
            _ => Err(Error::Range("intent")),
        }
    }
}

/// Why the agent refused a sign-off (`REFUSE`). Reason 3 covers every failed check; the
/// client is never told which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefuseReason {
    /// 1: the version is not supported.
    Version = 1,
    /// 2: not now: not armed, another sign-off in progress, or too many tries.
    NotNow = 2,
    /// 3: refused.
    Refused = 3,
    /// 4: the agent is turned off.
    Off = 4,
    /// 5: enrolment is not open.
    EnrolClosed = 5,
}

impl RefuseReason {
    /// The reason for its byte.
    pub fn from_u8(value: u8) -> Result<RefuseReason, Error> {
        match value {
            1 => Ok(RefuseReason::Version),
            2 => Ok(RefuseReason::NotNow),
            3 => Ok(RefuseReason::Refused),
            4 => Ok(RefuseReason::Off),
            5 => Ok(RefuseReason::EnrolClosed),
            _ => Err(Error::Range("refuse reason")),
        }
    }
}

/// `HELLO`, client to agent, exactly 100 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    /// What the client asks for.
    pub intent: Intent,
    /// 32 random bytes.
    pub client_nonce: [u8; NONCE_LEN],
    /// The client's fresh P-256 public key, uncompressed.
    pub client_eph: [u8; POINT_LEN],
}

impl Hello {
    /// The message's bytes.
    pub fn encode(&self) -> Vec<u8> {
        Writer::new(HELLO)
            .u8(VERSION)
            .u8(self.intent as u8)
            .bytes(&self.client_nonce)
            .bytes(&self.client_eph)
            .finish()
    }

    /// Reads a `HELLO`. A version other than 1 is [`Error::Version`] whatever the length,
    /// so the agent can answer `REFUSE 1` to a newer page.
    pub fn decode(message: &[u8]) -> Result<Hello, Error> {
        match message.first() {
            None => return Err(Error::Empty),
            Some(&HELLO) => {}
            Some(&other) => return Err(Error::UnknownType(other)),
        }
        match message.get(1) {
            None => return Err(Error::Truncated),
            Some(&VERSION) => {}
            Some(_) => return Err(Error::Version),
        }
        if message.len() < HELLO_LEN {
            return Err(Error::Truncated);
        }
        if message.len() > HELLO_LEN {
            return Err(Error::TrailingBytes);
        }
        let mut r = Reader::new(&message[2..]);
        let intent = Intent::from_u8(r.u8()?)?;
        let client_nonce = r.array()?;
        let client_eph = r.array()?;
        r.end()?;
        Ok(Hello {
            intent,
            client_nonce,
            client_eph,
        })
    }
}

/// `CHALLENGE`, agent to client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    /// 32 random bytes.
    pub server_nonce: [u8; NONCE_LEN],
    /// The agent's fresh P-256 public key.
    pub server_eph: [u8; POINT_LEN],
    /// ECDSA P-256 with SHA-256 over the transcript, by the agent identity key, `r || s`.
    pub identity_sig: [u8; RAW_SIGNATURE_LEN],
    /// The credential ids the passkey may use, 0 to 8 of them.
    pub credentials: Vec<Vec<u8>>,
}

impl Challenge {
    /// The message's bytes, or [`Error::Length`] when a credential id or the list is out
    /// of bounds.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        if self.credentials.len() > MAX_CREDENTIALS {
            return Err(Error::Length);
        }
        let mut w = Writer::new(CHALLENGE)
            .u8(VERSION)
            .bytes(&self.server_nonce)
            .bytes(&self.server_eph)
            .bytes(&self.identity_sig)
            .u8(self.credentials.len() as u8);
        for id in &self.credentials {
            check_len(id, MAX_CREDENTIAL_ID)?;
            w = w.short(id);
        }
        Ok(w.finish())
    }

    /// Reads a `CHALLENGE`.
    pub fn decode(message: &[u8]) -> Result<Challenge, Error> {
        let mut r = Reader::new(message);
        match r.u8().map_err(|_| Error::Empty)? {
            CHALLENGE => {}
            other => return Err(Error::UnknownType(other)),
        }
        if r.u8()? != VERSION {
            return Err(Error::Version);
        }
        let server_nonce = r.array()?;
        let server_eph = r.array()?;
        let identity_sig = r.array()?;
        let count = usize::from(r.u8()?);
        if count > MAX_CREDENTIALS {
            return Err(Error::Length);
        }
        let credentials = (0..count)
            .map(|_| r.short(MAX_CREDENTIAL_ID).map(<[u8]>::to_vec))
            .collect::<Result<Vec<_>, _>>()?;
        r.end()?;
        Ok(Challenge {
            server_nonce,
            server_eph,
            identity_sig,
            credentials,
        })
    }
}

/// A passkey's answer: the four fields of `ASSERT`, which `TOUCH_ASSERT` also carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assertion {
    /// 1 to 255 bytes.
    pub credential_id: Vec<u8>,
    /// 1 to 256 bytes.
    pub authenticator_data: Vec<u8>,
    /// 1 to 1024 bytes.
    pub client_data_json: Vec<u8>,
    /// 1 to 72 bytes, ASN.1 DER as the authenticator returned it.
    pub signature: Vec<u8>,
}

impl Assertion {
    pub(crate) fn write(&self, w: Writer) -> Result<Writer, Error> {
        check_len(&self.credential_id, MAX_CREDENTIAL_ID)?;
        check_len(&self.authenticator_data, MAX_AUTHENTICATOR_DATA)?;
        check_len(&self.client_data_json, MAX_CLIENT_DATA)?;
        check_len(&self.signature, MAX_SIGNATURE)?;
        Ok(w.short(&self.credential_id)
            .long(&self.authenticator_data)
            .long(&self.client_data_json)
            .short(&self.signature))
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Assertion, Error> {
        Ok(Assertion {
            credential_id: r.short(MAX_CREDENTIAL_ID)?.to_vec(),
            authenticator_data: r.long(MAX_AUTHENTICATOR_DATA)?.to_vec(),
            client_data_json: r.long(MAX_CLIENT_DATA)?.to_vec(),
            signature: r.short(MAX_SIGNATURE)?.to_vec(),
        })
    }

    /// `ASSERT`'s bytes.
    pub fn encode_assert(&self) -> Result<Vec<u8>, Error> {
        Ok(self.write(Writer::new(ASSERT))?.finish())
    }

    /// Reads an `ASSERT`.
    pub fn decode_assert(message: &[u8]) -> Result<Assertion, Error> {
        let mut r = Reader::new(message);
        match r.u8().map_err(|_| Error::Empty)? {
            ASSERT => {}
            other => return Err(Error::UnknownType(other)),
        }
        let out = Assertion::read(&mut r)?;
        r.end()?;
        Ok(out)
    }
}

/// `ENROL_KEY`, client to agent: a new passkey's credential id and public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrolKey {
    /// 1 to 255 bytes.
    pub credential_id: Vec<u8>,
    /// The passkey's public key, an uncompressed P-256 point.
    pub public_point: [u8; POINT_LEN],
}

impl EnrolKey {
    /// The message's bytes.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        check_len(&self.credential_id, MAX_CREDENTIAL_ID)?;
        Ok(Writer::new(ENROL_KEY)
            .short(&self.credential_id)
            .bytes(&self.public_point)
            .finish())
    }

    /// Reads an `ENROL_KEY`.
    pub fn decode(message: &[u8]) -> Result<EnrolKey, Error> {
        let mut r = Reader::new(message);
        match r.u8().map_err(|_| Error::Empty)? {
            ENROL_KEY => {}
            other => return Err(Error::UnknownType(other)),
        }
        let credential_id = r.short(MAX_CREDENTIAL_ID)?.to_vec();
        let public_point = r.array()?;
        r.end()?;
        Ok(EnrolKey {
            credential_id,
            public_point,
        })
    }
}

/// An unsealed message from the client during sign-off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromClient {
    /// `HELLO`.
    Hello(Hello),
    /// `ASSERT`.
    Assert(Assertion),
    /// `ENROL_KEY`.
    EnrolKey(EnrolKey),
}

impl FromClient {
    /// The message's bytes.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        match self {
            FromClient::Hello(m) => Ok(m.encode()),
            FromClient::Assert(m) => m.encode_assert(),
            FromClient::EnrolKey(m) => m.encode(),
        }
    }

    /// Reads one, by its type byte.
    pub fn decode(message: &[u8]) -> Result<FromClient, Error> {
        match message.first() {
            None => Err(Error::Empty),
            Some(&HELLO) => Hello::decode(message).map(FromClient::Hello),
            Some(&ASSERT) => Assertion::decode_assert(message).map(FromClient::Assert),
            Some(&ENROL_KEY) => EnrolKey::decode(message).map(FromClient::EnrolKey),
            Some(&other) => Err(Error::UnknownType(other)),
        }
    }
}

/// An unsealed message from the agent during sign-off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromAgent {
    /// `CHALLENGE`.
    Challenge(Challenge),
    /// `REFUSE`; the agent drops the connection after it.
    Refuse(RefuseReason),
    /// `ENROL_PROVE`: the nonce the new passkey must sign.
    EnrolProve([u8; NONCE_LEN]),
}

impl FromAgent {
    /// The message's bytes.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        match self {
            FromAgent::Challenge(m) => m.encode(),
            FromAgent::Refuse(reason) => Ok(vec![REFUSE, *reason as u8]),
            FromAgent::EnrolProve(nonce) => Ok(Writer::new(ENROL_PROVE).bytes(nonce).finish()),
        }
    }

    /// Reads one, by its type byte.
    pub fn decode(message: &[u8]) -> Result<FromAgent, Error> {
        match message.first() {
            None => Err(Error::Empty),
            Some(&CHALLENGE) => Challenge::decode(message).map(FromAgent::Challenge),
            Some(&REFUSE) => {
                let mut r = Reader::new(&message[1..]);
                let reason = RefuseReason::from_u8(r.u8()?)?;
                r.end()?;
                Ok(FromAgent::Refuse(reason))
            }
            Some(&ENROL_PROVE) => {
                let mut r = Reader::new(&message[1..]);
                let nonce = r.array()?;
                r.end()?;
                Ok(FromAgent::EnrolProve(nonce))
            }
            Some(&other) => Err(Error::UnknownType(other)),
        }
    }
}

/// The passkey fingerprint `ENROL_WAIT` carries, as the page and the console show it:
/// five groups of four upper-case hex digits.
pub fn fingerprint_text(fingerprint: &[u8; FINGERPRINT_LEN]) -> String {
    let hex: String = fingerprint.iter().map(|b| format!("{b:02X}")).collect();
    hex.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}
