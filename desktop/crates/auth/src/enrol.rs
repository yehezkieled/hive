//! One device's enrolment (protocol.md section 6.8), from `CHALLENGE` to `ENROL_DONE`.
//!
//! Enrolment is opened only at the PC, in a raised console, for at most 10 minutes. The
//! supervisor answers a `HELLO` with intent 3 from any eligible device of the captain's
//! (the device check, [`crate::device_check`]) with a `CHALLENGE` listing every enrolled
//! passkey, then runs one [`Enrolment`] for that connection:
//!
//! 1. **A new passkey.** `ENROL_KEY` brings its credential id and public key
//!    ([`Enrolment::on_enrol_key`]); the agent answers `ENROL_PROVE` with a fresh nonce;
//!    the passkey's `ASSERT` over the prove challenge is checked with the key just given
//!    ([`Enrolment::on_answer`]). That proves the device holds the private key, with no
//!    attestation and so no CBOR.
//! 2. **A passkey enrolled already** (synced through iCloud Keychain). `ASSERT` comes with
//!    no `ENROL_KEY` before it and is checked with the stored key, over `th`.
//!
//! Either way the keys are derived, `ENROL_WAIT` carries the passkey's fingerprint, and
//! the console at the PC shows the [`Prompt`] and a fresh [`ConfirmCode`], and waits up to
//! 2 minutes for the captain to type that code back ([`Confirm`]). Only then is the device
//! stored ([`Enrolment::decide`]) and `ENROL_DONE(1)` sent; anything else is
//! `ENROL_DONE(0)`.
//!
//! Every refusal ends the enrolment; the client hears `REFUSE 3` and the audit log the
//! [`Refused`] word.

use std::time::{Duration, Instant};

use hive_desktop_keys::{fingerprint, prove_challenge, public_key, random};
use hive_desktop_wire::limits::{FINGERPRINT_LEN, MAX_CREDENTIAL_ID, NONCE_LEN, POINT_LEN};
use hive_desktop_wire::signoff::fingerprint_text;

use crate::devices::{Added, DeviceList, Label, ListError, NodeId, Record};
use crate::passkey::{Accepted, Answer, Refusal, Site, check};
use crate::rules::{Pending, limits};

/// The device asking to be enrolled, as the device check found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Its Tailscale stable node id.
    pub node: NodeId,
    /// Its Tailscale name.
    pub name: String,
    /// Its owner's Tailscale login.
    pub owner: String,
}

/// Whether the passkey is new or enrolled already, as the console shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasskeyKind {
    /// Made in this enrolment.
    New,
    /// Enrolled already, for these devices.
    Existing(Vec<Label>),
}

/// What the console at the PC shows before the captain types the code (step 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// The device's Tailscale name.
    pub device: String,
    /// Its owner.
    pub owner: String,
    /// Its stable node id.
    pub node: NodeId,
    /// The passkey's fingerprint, the same the page shows from `ENROL_WAIT`.
    pub fingerprint: [u8; FINGERPRINT_LEN],
    /// New, or enrolled already for other devices.
    pub passkey: PasskeyKind,
    /// The label the device will have.
    pub label: Label,
}

impl Prompt {
    /// The console's text, before the [`ConfirmCode`]'s line. Every value from Tailscale
    /// is cut to printable ASCII, so nothing reaches the console as a control sequence.
    pub fn lines(&self) -> Vec<String> {
        let passkey = match &self.passkey {
            PasskeyKind::New => "new".to_string(),
            PasskeyKind::Existing(holders) => {
                let names: Vec<&str> = holders.iter().map(Label::as_str).collect();
                if names.is_empty() {
                    "enrolled already".to_string()
                } else {
                    format!("enrolled already, for {}", names.join(", "))
                }
            }
        };
        vec![
            "A device asks to be enrolled for the Desktop.".to_string(),
            format!("  Device:       {}", printable(&self.device)),
            format!("  Owner:        {}", printable(&self.owner)),
            format!("  Node:         {}", self.node),
            format!("  Passkey:      {passkey}"),
            format!("  Fingerprint:  {}", fingerprint_text(&self.fingerprint)),
            format!("  Label:        {}", self.label),
            "Check that the device shows the same fingerprint.".to_string(),
        ]
    }
}

fn printable(text: &str) -> String {
    text.chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// The captain's answer at the console.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// He typed the code the console showed.
    Yes,
    /// He typed anything else.
    No,
    /// The time ran out.
    TimedOut,
}

/// The characters of a [`ConfirmCode`]: digits and upper-case letters, without the ones
/// that read alike (`0` and `O`, `1`, `I` and `L`, `U`).
const CODE_ALPHABET: &[u8; 30] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The code the console shows with one question and the captain types back to say yes.
///
/// It is drawn fresh for each question, so nothing typed before the question was shown
/// can answer it: not a whole line, and not the start of one that a later Enter ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmCode(String);

impl ConfirmCode {
    /// How many characters a code has.
    pub const LEN: usize = 6;

    /// A fresh code, each character uniform over the alphabet.
    pub fn draw() -> Result<ConfirmCode, hive_desktop_keys::Error> {
        // Bytes past the last whole run of the alphabet are thrown away, so none of its
        // characters is likelier than another.
        let fair = CODE_ALPHABET.len() * (256 / CODE_ALPHABET.len());
        let mut code = String::with_capacity(Self::LEN);
        while code.len() < Self::LEN {
            for byte in random::<16>()? {
                let byte = usize::from(byte);
                if byte < fair && code.len() < Self::LEN {
                    code.push(char::from(CODE_ALPHABET[byte % CODE_ALPHABET.len()]));
                }
            }
        }
        Ok(ConfirmCode(code))
    }

    /// A code drawn elsewhere (by the supervisor), as the console receives it: `None`
    /// unless it is [`ConfirmCode::LEN`] characters of the code's alphabet.
    pub fn parse(text: &str) -> Option<ConfirmCode> {
        (text.len() == Self::LEN && text.bytes().all(|b| CODE_ALPHABET.contains(&b)))
            .then(|| ConfirmCode(text.to_string()))
    }

    /// The code's text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The console's line that asks for the code, after [`Prompt::lines`].
    pub fn instruction(&self) -> String {
        format!(
            "Type {} and press Enter to enrol this device. Anything else, or {} minutes, refuses.",
            self.0,
            limits::CONSOLE_ANSWER.as_secs() / 60
        )
    }

    /// Whether a line the captain typed is this code: exactly it, with only the line's
    /// end (`\n`, `\r\n` or `\r`) after it.
    pub fn is_typed(&self, line: &str) -> bool {
        let typed = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .or_else(|| line.strip_suffix('\r'))
            .unwrap_or(line);
        typed == self.0
    }
}

/// The confirmation at the PC (step 6): shows the prompt with a fresh [`ConfirmCode`] and
/// waits up to `within` for the captain to type the code back. The Windows console is
/// `hive-desktop-auth-console`; nothing in WSL and nothing in his unraised Windows
/// session can answer it.
///
/// [`Decision::Yes`] is his answer, not the enrolment: the device is enrolled once
/// [`Enrolment::decide`] has added it and the caller has saved the list, and either can
/// still fail. A console must not say the device is enrolled on the answer alone; the
/// caller reports the outcome to it after storing.
pub trait Confirm {
    /// Shows `prompt` and returns his answer, or [`Decision::TimedOut`] after `within`.
    fn confirm(&mut self, prompt: &Prompt, within: Duration) -> Decision;
}

/// Why an enrolment was refused: the audit log's `enrol result=` word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The passkey check failed; its word says which check.
    Passkey(Refusal),
    /// A message came out of turn: a second `ENROL_KEY`, or anything after the answer.
    Order,
    /// The challenge or the prove nonce was more than 60 s old.
    Expired,
    /// `ENROL_KEY`'s public key is not a valid uncompressed P-256 point.
    Point,
    /// `ENROL_KEY` named a credential id enrolled already: an existing passkey answers
    /// with `ASSERT` alone.
    Duplicate,
    /// 8 passkeys are enrolled already.
    Full,
}

impl Refused {
    /// The audit log's word.
    pub const fn word(self) -> &'static str {
        match self {
            Refused::Passkey(r) => r.word(),
            Refused::Order => "order",
            Refused::Expired => "expired",
            Refused::Point => "point",
            Refused::Duplicate => "duplicate",
            Refused::Full => "full",
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.word())
    }
}

/// The new key `ENROL_KEY` brought.
#[derive(Debug, Clone)]
struct NewKey {
    credential_id: Vec<u8>,
    public: [u8; POINT_LEN],
}

/// The verified passkey, waiting for the console.
#[derive(Debug, Clone)]
struct Verified {
    credential_id: Vec<u8>,
    public: [u8; POINT_LEN],
    counter: u32,
    label: Label,
}

#[derive(Debug)]
enum Step {
    /// `CHALLENGE` sent: `ENROL_KEY` or `ASSERT` next, within 60 s of it.
    Challenged(Pending<()>),
    /// `ENROL_PROVE` sent: the new passkey's `ASSERT` next, within 60 s of it.
    Proving(Pending<(NewKey, [u8; NONCE_LEN])>),
    /// Verified: waiting for the console.
    Confirming(Verified),
    /// Done or refused: nothing more is accepted.
    Finished,
}

/// One connection's enrolment.
#[derive(Debug)]
pub struct Enrolment {
    th: [u8; 32],
    candidate: Candidate,
    step: Step,
}

impl Enrolment {
    /// Starts when `CHALLENGE` is sent, with the transcript's hash `th`.
    pub fn new(now: Instant, th: [u8; 32], candidate: Candidate) -> Enrolment {
        let mut pending = Pending::new();
        pending.set(now, ());
        Enrolment {
            th,
            candidate,
            step: Step::Challenged(pending),
        }
    }

    /// `ENROL_KEY`: a new passkey. Returns the prove nonce for `ENROL_PROVE`, which the
    /// caller makes fresh and random (`prove_nonce`).
    pub fn on_enrol_key(
        &mut self,
        now: Instant,
        credential_id: &[u8],
        public: &[u8; POINT_LEN],
        devices: &DeviceList,
        prove_nonce: [u8; NONCE_LEN],
    ) -> Result<[u8; NONCE_LEN], Refused> {
        let step = std::mem::replace(&mut self.step, Step::Finished);
        let Step::Challenged(mut pending) = step else {
            return Err(Refused::Order);
        };
        pending.take(now).ok_or(Refused::Expired)?;
        if credential_id.is_empty() || credential_id.len() > MAX_CREDENTIAL_ID {
            return Err(Refused::Passkey(Refusal::Credential));
        }
        public_key(public).map_err(|_| Refused::Point)?;
        if devices.public_key(credential_id).is_some() {
            return Err(Refused::Duplicate);
        }
        if !devices.has_room_for_passkey() {
            return Err(Refused::Full);
        }
        let mut pending = Pending::new();
        pending.set(
            now,
            (
                NewKey {
                    credential_id: credential_id.to_vec(),
                    public: *public,
                },
                prove_nonce,
            ),
        );
        self.step = Step::Proving(pending);
        Ok(prove_nonce)
    }

    /// `ASSERT`: the new passkey's proof, or an existing passkey's answer to `th`. On
    /// success returns the console's prompt; its fingerprint is what `ENROL_WAIT`
    /// carries. An existing passkey's counter is stored at once (section 6.6 check 9).
    pub fn on_answer(
        &mut self,
        now: Instant,
        site: &Site,
        devices: &mut DeviceList,
        answer: &Answer,
    ) -> Result<Prompt, Refused> {
        let step = std::mem::replace(&mut self.step, Step::Finished);
        let (credential_id, public, counter) = match step {
            Step::Challenged(mut pending) => {
                pending.take(now).ok_or(Refused::Expired)?;
                let accepted = devices.accepted_all();
                let ok = check(site, &self.th, &accepted, answer).map_err(Refused::Passkey)?;
                let (id, public) = (accepted[ok.index].id.to_vec(), *accepted[ok.index].public);
                devices.store_counter(&id, ok.counter);
                (id, public, ok.counter)
            }
            Step::Proving(mut pending) => {
                let (key, nonce) = pending.take(now).ok_or(Refused::Expired)?;
                let challenge = prove_challenge(&self.th, &nonce);
                let accepted = [Accepted {
                    id: &key.credential_id,
                    public: &key.public,
                    counter: 0,
                }];
                let ok = check(site, &challenge, &accepted, answer).map_err(Refused::Passkey)?;
                (key.credential_id, key.public, ok.counter)
            }
            Step::Confirming(_) | Step::Finished => return Err(Refused::Order),
        };
        let passkey = if devices.public_key(&credential_id).is_some() {
            PasskeyKind::Existing(
                devices
                    .holders(&credential_id)
                    .into_iter()
                    .cloned()
                    .collect(),
            )
        } else {
            PasskeyKind::New
        };
        let label = devices
            .label(&self.candidate.node)
            .cloned()
            .unwrap_or_else(|| Label::from_device_name(&self.candidate.name));
        let prompt = Prompt {
            device: self.candidate.name.clone(),
            owner: self.candidate.owner.clone(),
            node: self.candidate.node.clone(),
            fingerprint: fingerprint(&public),
            passkey,
            label: label.clone(),
        };
        self.step = Step::Confirming(Verified {
            credential_id,
            public,
            counter,
            label,
        });
        Ok(prompt)
    }

    /// The captain's answer at the console (step 7). On [`Decision::Yes`] the device is stored and
    /// the result is `ENROL_DONE(1)` (`true`); anything else stores nothing and is
    /// `ENROL_DONE(0)`. The device gets the prompt's label; `enrolled_at` is the date,
    /// Unix seconds. The caller saves the list.
    pub fn decide(
        &mut self,
        decision: Decision,
        devices: &mut DeviceList,
        enrolled_at: u64,
    ) -> Result<bool, ListError> {
        let step = std::mem::replace(&mut self.step, Step::Finished);
        let Step::Confirming(verified) = step else {
            return Ok(false);
        };
        if decision != Decision::Yes {
            return Ok(false);
        }
        let added = devices.add(Record {
            label: verified.label,
            node: self.candidate.node.clone(),
            credential_id: verified.credential_id,
            public: verified.public,
            counter: verified.counter,
            enrolled: enrolled_at,
        })?;
        Ok(matches!(added, Added::New | Added::Already))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_code_itself_answers() {
        let code = ConfirmCode("K7M2QX".to_string());
        for yes in ["K7M2QX", "K7M2QX\n", "K7M2QX\r\n", "K7M2QX\r"] {
            assert!(code.is_typed(yes), "{yes:?}");
        }
        for no in [
            "",
            "\n",
            "yes",
            "yes\n",
            "k7m2qx",
            " K7M2QX",
            "K7M2QX ",
            "K7M2QX\n\n",
            "K7M2QX\n\r",
            "K7M2Q",
            "K7M2QXX",
            "yesK7M2QX",
            "K7M2QY",
        ] {
            assert!(!code.is_typed(no), "{no:?}");
        }
        assert!(code.instruction().contains("Type K7M2QX and press Enter"));
    }

    #[test]
    fn a_drawn_code_is_six_unambiguous_characters_and_fresh() {
        let codes: Vec<ConfirmCode> = (0..64).map(|_| ConfirmCode::draw().unwrap()).collect();
        for code in &codes {
            assert_eq!(code.as_str().len(), ConfirmCode::LEN);
            assert!(
                code.as_str().bytes().all(|b| CODE_ALPHABET.contains(&b)),
                "{code:?}"
            );
            assert!(code.is_typed(code.as_str()));
            assert_eq!(ConfirmCode::parse(code.as_str()).as_ref(), Some(code));
        }
        for bad in ["", "K7M2Q", "K7M2QXX", "k7m2qx", "K7M2Q0", "K7M2Q\n"] {
            assert_eq!(ConfirmCode::parse(bad), None, "{bad:?}");
        }
        // 30^6 codes: 64 draws that all agree would mean the draw is not random.
        assert!(codes.iter().any(|c| c != &codes[0]));
    }

    #[test]
    fn the_prompt_shows_no_control_characters() {
        let prompt = Prompt {
            device: "evil\u{1b}[2J name".into(),
            owner: "o\u{7}wner@example.com".into(),
            node: NodeId::new("nX").unwrap(),
            fingerprint: [0xab; FINGERPRINT_LEN],
            passkey: PasskeyKind::Existing(vec![Label::new("iPad").unwrap()]),
            label: Label::new("evil--2J name").unwrap(),
        };
        let text = prompt.lines().join("\n");
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text}");
        assert!(text.contains("evil?[2J name"));
        assert!(text.contains("ABAB-ABAB-ABAB-ABAB-ABAB"));
        assert!(text.contains("enrolled already, for iPad"));
    }
}
