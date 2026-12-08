//! The raised console's requests to the supervisor (protocol.md section 10.2).
//!
//! `hive-desktop.exe off`, `on`, `enrol`, `devices` and `revoke <n>` talk to the
//! supervisor over a named pipe that only SYSTEM and administrators can open. Each request
//! is one frame, and the supervisor answers each with one frame. None of these requests can
//! arm, start a session or turn the agent on from `off` except `on` itself.

use hive_desktop_wire::limits::{FINGERPRINT_LEN, MAX_LABEL};

use crate::bytes::{In, Out};
use crate::{Frame, PipeError, encode_frame};

/// The longest Tailscale device name or owner shown at enrolment, in bytes.
pub const MAX_NAME: usize = 128;
/// The most devices `devices` lists.
pub const MAX_DEVICES: usize = 64;
/// The longest enrolment code the supervisor sends, in bytes.
pub const MAX_CODE: usize = 16;
/// The longest enrolment answer the console sends, in bytes.
pub const MAX_ANSWER: usize = 64;

/// A request from the raised console.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// `off`: end any session with reason 6, stop the helpers, remove the filters, store
    /// `off`. Needs no passkey; does nothing else.
    Off,
    /// `on`: return `off` to `idle`. Does not arm.
    On,
    /// `enrol`: open enrolment for 10 minutes.
    Enrol,
    /// While enrolment is open: is a device waiting for the captain's answer?
    EnrolPoll,
    /// The line the captain typed after the pending question's code was shown, without
    /// its line end. Only that code enrols; the supervisor judges it.
    EnrolAnswer(String),
    /// `devices`: list the enrolled devices.
    Devices,
    /// `revoke <n>`: remove device `n` (from 1, as `devices` lists them).
    Revoke(u16),
}

/// What a request did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 0: done.
    Done = 0,
    /// 1: nothing to do; the agent was already so.
    Already = 1,
    /// 2: not in this state (for example `enrol` while a session is live).
    State = 2,
    /// 3: no such device.
    NoSuch = 3,
    /// 4: it could not be done; the agent's log says why.
    Failed = 4,
}

impl Outcome {
    fn from_u8(v: u8) -> Result<Outcome, PipeError> {
        use Outcome::*;
        [Done, Already, State, NoSuch, Failed]
            .into_iter()
            .find(|o| *o as u8 == v)
            .ok_or(PipeError::Range("outcome"))
    }
}

/// One enrolled device, as `devices` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    /// Its label.
    pub label: String,
    /// When it was enrolled, Unix seconds.
    pub enrolled_s: u64,
    /// Its passkey's fingerprint.
    pub fingerprint: [u8; FINGERPRINT_LEN],
}

/// A device waiting for the captain to type the question's code (section 6.8 step 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// The device's Tailscale name.
    pub name: String,
    /// Its owner's Tailscale login.
    pub owner: String,
    /// Its Tailscale stable node id.
    pub node: String,
    /// The passkey's fingerprint, as the device shows it.
    pub fingerprint: [u8; FINGERPRINT_LEN],
    /// The label it will be stored under.
    pub label: String,
    /// Whether the passkey is new, or already enrolled for another device.
    pub new_passkey: bool,
    /// The code drawn fresh for this question, which the captain types back to enrol.
    pub code: String,
}

/// Where enrolment stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnrolState {
    /// Open; no device is waiting yet.
    Waiting,
    /// A device is waiting for the answer.
    Pending(Pending),
    /// Enrolment ended; the last device was enrolled (true) or not.
    Ended(bool),
    /// Enrolment is not open.
    Closed,
}

/// The supervisor's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// What the request did.
    Outcome(Outcome),
    /// The enrolled devices.
    Devices(Vec<DeviceRow>),
    /// Where enrolment stands.
    Enrol(EnrolState),
}

mod types {
    pub const OFF: u8 = 0x01;
    pub const ON: u8 = 0x02;
    pub const ENROL: u8 = 0x03;
    pub const ENROL_POLL: u8 = 0x04;
    pub const ENROL_ANSWER: u8 = 0x05;
    pub const DEVICES: u8 = 0x06;
    pub const REVOKE: u8 = 0x07;
    pub const OUTCOME: u8 = 0x81;
    pub const DEVICE_LIST: u8 = 0x82;
    pub const ENROL_STATE: u8 = 0x83;
}
use types::*;

impl Request {
    /// The request's frame bytes.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Request::Off => encode_frame(OFF, &[]),
            Request::On => encode_frame(ON, &[]),
            Request::Enrol => encode_frame(ENROL, &[]),
            Request::EnrolPoll => encode_frame(ENROL_POLL, &[]),
            Request::EnrolAnswer(typed) => {
                encode_frame(ENROL_ANSWER, &Out::new().text(bounded(typed, MAX_ANSWER)).0)
            }
            Request::Devices => encode_frame(DEVICES, &[]),
            Request::Revoke(n) => encode_frame(REVOKE, &n.to_be_bytes()),
        }
    }

    /// Reads one (the supervisor's side).
    pub fn decode(frame: &Frame) -> Result<Request, PipeError> {
        let mut r = In::new(&frame.body);
        let out = match frame.kind {
            OFF => Request::Off,
            ON => Request::On,
            ENROL => Request::Enrol,
            ENROL_POLL => Request::EnrolPoll,
            ENROL_ANSWER => Request::EnrolAnswer(r.text(MAX_ANSWER, "answer")?),
            DEVICES => Request::Devices,
            REVOKE => Request::Revoke(r.u16()?),
            other => return Err(PipeError::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

fn bounded(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Reply {
    /// The reply's frame bytes. Text past its bound is cut, never refused: the console
    /// only shows it.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Reply::Outcome(o) => encode_frame(OUTCOME, &[*o as u8]),
            Reply::Devices(rows) => {
                let rows = &rows[..rows.len().min(MAX_DEVICES)];
                let mut out = Out::new().u8(rows.len() as u8);
                for d in rows {
                    out = out
                        .text(bounded(&d.label, MAX_LABEL))
                        .u64(d.enrolled_s)
                        .bytes(&d.fingerprint);
                }
                encode_frame(DEVICE_LIST, &out.0)
            }
            Reply::Enrol(state) => {
                let body = match state {
                    EnrolState::Waiting => vec![0],
                    EnrolState::Pending(p) => {
                        Out::new()
                            .u8(1)
                            .text(bounded(&p.name, MAX_NAME))
                            .text(bounded(&p.owner, MAX_NAME))
                            .text(bounded(&p.node, MAX_NAME))
                            .bytes(&p.fingerprint)
                            .text(bounded(&p.label, MAX_LABEL))
                            .u8(u8::from(p.new_passkey))
                            .text(bounded(&p.code, MAX_CODE))
                            .0
                    }
                    EnrolState::Ended(ok) => vec![2, u8::from(*ok)],
                    EnrolState::Closed => vec![3],
                };
                encode_frame(ENROL_STATE, &body)
            }
        }
    }

    /// Reads one (the console's side).
    pub fn decode(frame: &Frame) -> Result<Reply, PipeError> {
        let mut r = In::new(&frame.body);
        let out = match frame.kind {
            OUTCOME => Reply::Outcome(Outcome::from_u8(r.u8()?)?),
            DEVICE_LIST => {
                let n = r.u8()? as usize;
                if n > MAX_DEVICES {
                    return Err(PipeError::Range("devices"));
                }
                let mut rows = Vec::with_capacity(n);
                for _ in 0..n {
                    rows.push(DeviceRow {
                        label: r.text(MAX_LABEL, "label")?,
                        enrolled_s: r.u64()?,
                        fingerprint: r.array()?,
                    });
                }
                Reply::Devices(rows)
            }
            ENROL_STATE => Reply::Enrol(match r.u8()? {
                0 => EnrolState::Waiting,
                1 => EnrolState::Pending(Pending {
                    name: r.text(MAX_NAME, "name")?,
                    owner: r.text(MAX_NAME, "owner")?,
                    node: r.text(MAX_NAME, "node")?,
                    fingerprint: r.array()?,
                    label: r.text(MAX_LABEL, "label")?,
                    new_passkey: r.u8()? == 1,
                    code: r.text(MAX_CODE, "code")?,
                }),
                2 => EnrolState::Ended(r.u8()? == 1),
                3 => EnrolState::Closed,
                _ => return Err(PipeError::Range("enrol state")),
            }),
            other => return Err(PipeError::UnknownType(other)),
        };
        r.end()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CONSOLE_FRAME_MAX, Deframer};

    fn frame(bytes: &[u8]) -> Frame {
        let mut d = Deframer::new(CONSOLE_FRAME_MAX);
        d.push(bytes);
        d.next_frame().unwrap().unwrap()
    }

    #[test]
    fn requests_and_replies_round_trip() {
        for r in [
            Request::Off,
            Request::On,
            Request::Enrol,
            Request::EnrolPoll,
            Request::EnrolAnswer("K7M2QX".into()),
            Request::EnrolAnswer(String::new()),
            Request::Devices,
            Request::Revoke(3),
        ] {
            assert_eq!(Request::decode(&frame(&r.encode())).unwrap(), r);
        }
        for r in [
            Reply::Outcome(Outcome::NoSuch),
            Reply::Devices(vec![DeviceRow {
                label: "iPad".into(),
                enrolled_s: 1_796_600_000,
                fingerprint: [7; 10],
            }]),
            Reply::Enrol(EnrolState::Pending(Pending {
                name: "ipad-pro".into(),
                owner: "captain@example.com".into(),
                node: "nIpadCNTRL".into(),
                fingerprint: [1; 10],
                label: "ipad-pro".into(),
                new_passkey: false,
                code: "K7M2QX".into(),
            })),
            Reply::Enrol(EnrolState::Waiting),
            Reply::Enrol(EnrolState::Ended(true)),
            Reply::Enrol(EnrolState::Closed),
        ] {
            assert_eq!(Reply::decode(&frame(&r.encode())).unwrap(), r);
        }
    }

    #[test]
    fn unknown_requests_are_refused() {
        assert!(
            Request::decode(&Frame {
                kind: 0x08,
                body: vec![]
            })
            .is_err()
        );
        assert!(
            Request::decode(&Frame {
                kind: OFF,
                body: vec![1]
            })
            .is_err()
        );
    }

    #[test]
    fn an_answer_past_its_bound_is_refused() {
        let long = Out::new().text(&"A".repeat(MAX_ANSWER + 1)).0;
        assert!(
            Request::decode(&Frame {
                kind: ENROL_ANSWER,
                body: long
            })
            .is_err()
        );
        let cut = Request::EnrolAnswer("A".repeat(MAX_ANSWER + 1));
        assert_eq!(
            Request::decode(&frame(&cut.encode())).unwrap(),
            Request::EnrolAnswer("A".repeat(MAX_ANSWER))
        );
    }

    #[test]
    fn long_names_are_cut_on_a_character_boundary() {
        let r = Reply::Enrol(EnrolState::Pending(Pending {
            name: "é".repeat(100),
            owner: "o".into(),
            node: "n".into(),
            fingerprint: [0; 10],
            label: "l".into(),
            new_passkey: true,
            code: "K7M2QX".into(),
        }));
        let Reply::Enrol(EnrolState::Pending(p)) = Reply::decode(&frame(&r.encode())).unwrap()
        else {
            panic!()
        };
        assert_eq!(p.name.len(), 128);
    }
}
