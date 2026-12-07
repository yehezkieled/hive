//! The passkey check's rules and enrolment's steps with a software passkey: each flag,
//! the counter's replay rule, and every way an enrolment is refused or declined.

use std::time::{Duration, Instant};

use hive_desktop_auth::devices::{DeviceList, Label, NodeId, Record};
use hive_desktop_auth::enrol::{
    Candidate, Confirm, Decision, Enrolment, PasskeyKind, Prompt, Refused,
};
use hive_desktop_auth::passkey::{
    Accepted, Answer, FLAG_BE, FLAG_BS, FLAG_UP, FLAG_UV, Refusal, Site, check,
};
use hive_desktop_auth::rules::limits;
use hive_desktop_auth::soft::SoftPasskey;
use hive_desktop_wire::signoff::Assertion;

const ORIGIN: &str = "https://desk.example.ts.net:8446";

fn site() -> Site {
    Site::from_origin(ORIGIN).unwrap()
}

fn passkey(seed: u8, id: &[u8]) -> SoftPasskey {
    SoftPasskey::new(&[seed; 32], id, site())
}

fn run(
    pk: &SoftPasskey,
    counter: u32,
    challenge: &[u8; 32],
    a: &Assertion,
) -> Result<u32, Refusal> {
    let public = pk.public();
    let accepted = [Accepted {
        id: pk.id(),
        public: &public,
        counter,
    }];
    let answer = Answer::from_wire(a).expect("well formed");
    check(&site(), challenge, &accepted, &answer).map(|v| v.counter)
}

#[test]
fn each_flag_rule() {
    let c = [7u8; 32];
    let mut pk = passkey(1, b"cred");
    let a = pk.sign(&c);
    assert_eq!(run(&pk, 0, &c, &a), Ok(0));

    for (flags, expected) in [
        (FLAG_UV | FLAG_BE | FLAG_BS, Err(Refusal::NotPresent)),
        (FLAG_UP | FLAG_BE | FLAG_BS, Err(Refusal::NotVerified)),
        (FLAG_UP | FLAG_UV | FLAG_BS, Err(Refusal::BackupFlags)),
        // Backup-eligible and not backed up, or neither, is fine (a security key).
        (FLAG_UP | FLAG_UV | FLAG_BE, Ok(0)),
        (FLAG_UP | FLAG_UV, Ok(0)),
    ] {
        pk.flags = flags;
        let a = pk.sign(&c);
        assert_eq!(run(&pk, 0, &c, &a), expected, "flags {flags:#04x}");
    }
}

#[test]
fn client_data_may_go_on_after_the_prefix_only_with_a_comma() {
    let c = [7u8; 32];
    let pk = passkey(1, b"cred");
    // Re-sign the same authenticator data over a changed client data: the passkey signs
    // whatever the browser gives it, and only the prefix rule decides.
    let resign = |tail: &[u8]| {
        let mut data = site().client_data_prefix(&c);
        data.extend_from_slice(tail);
        sign_with(&[1; 32], b"cred", &data)
    };
    assert_eq!(
        run(
            &pk,
            0,
            &c,
            &resign(br#","other_keys_can_be_added_here":"x"}"#)
        ),
        Ok(0)
    );
    assert_eq!(run(&pk, 0, &c, &resign(b"}")), Ok(0));
    assert_eq!(run(&pk, 0, &c, &resign(b"e}")), Err(Refusal::ClientData));
    assert_eq!(run(&pk, 0, &c, &resign(b"")), Err(Refusal::ClientData));
    assert_eq!(run(&pk, 0, &c, &resign(b" }")), Err(Refusal::ClientData));
}

/// An answer over arbitrary client data, as a browser that wrote it would get.
fn sign_with(private: &[u8; 32], id: &[u8], client_data: &[u8]) -> Assertion {
    use p256::ecdsa::signature::Signer;
    let key = p256::ecdsa::SigningKey::from_slice(private).unwrap();
    let mut auth = hive_desktop_keys::sha256(b"desk.example.ts.net").to_vec();
    auth.push(FLAG_UP | FLAG_UV);
    auth.extend_from_slice(&[0; 4]);
    let mut signed = auth.clone();
    signed.extend_from_slice(&hive_desktop_keys::sha256(client_data));
    let sig: p256::ecdsa::Signature = key.sign(&signed);
    let raw = sig.to_bytes();
    let mut der = vec![0x30, 0];
    for half in [&raw[..32], &raw[32..]] {
        let start = half.iter().position(|&b| b != 0).unwrap();
        let mut v = half[start..].to_vec();
        if v[0] & 0x80 != 0 {
            v.insert(0, 0);
        }
        der.extend([0x02, v.len() as u8]);
        der.extend(v);
    }
    der[1] = (der.len() - 2) as u8;
    Assertion {
        credential_id: id.to_vec(),
        authenticator_data: auth,
        client_data_json: client_data.to_vec(),
        signature: der,
    }
}

#[test]
fn a_counter_that_does_not_move_forward_is_a_replay() {
    let c = [7u8; 32];
    let mut pk = passkey(1, b"key");
    pk.counter = 5;
    let a = pk.sign(&c); // reports 6
    assert_eq!(run(&pk, 5, &c, &a), Ok(6));
    // The same answer again, after 6 was stored.
    assert_eq!(run(&pk, 6, &c, &a), Err(Refusal::Counter));
    // A key that falls back to 0 once it has counted.
    pk.counter = 0;
    let zero = pk.sign(&c);
    assert_eq!(run(&pk, 6, &c, &zero), Err(Refusal::Counter));
    // Both zero: an iCloud Keychain passkey, nothing to compare.
    assert_eq!(run(&pk, 0, &c, &zero), Ok(0));
}

#[test]
fn the_signature_must_be_by_the_enrolled_key() {
    let c = [7u8; 32];
    let mut mine = passkey(1, b"cred");
    let mut theirs = passkey(2, b"cred");
    assert_eq!(run(&mine, 0, &c, &theirs.sign(&c)), Err(Refusal::Signature));
    assert_eq!(run(&theirs, 0, &c, &mine.sign(&c)), Err(Refusal::Signature));
}

#[test]
fn another_site_is_refused() {
    let c = [7u8; 32];
    let mut other = SoftPasskey::new(
        &[1; 32],
        b"cred",
        Site::from_origin("https://evil.ts.net").unwrap(),
    );
    let mine = passkey(1, b"cred");
    // Its client data names another origin.
    assert_eq!(run(&mine, 0, &c, &other.sign(&c)), Err(Refusal::ClientData));
}

// ---- enrolment ----------------------------------------------------------------------------

const TH: [u8; 32] = [0x42; 32];
const NONCE: [u8; 32] = [0x17; 32];

fn candidate(node: &str) -> Candidate {
    Candidate {
        node: NodeId::new(node).unwrap(),
        name: format!("{node}-name"),
        owner: "captain@example.com".into(),
    }
}

fn prove(pk: &mut SoftPasskey) -> Answer {
    let challenge = hive_desktop_keys::prove_challenge(&TH, &NONCE);
    Answer::from_wire(&pk.sign(&challenge)).unwrap()
}

fn with(devices: &mut DeviceList, pk: &SoftPasskey, node: &str) {
    devices
        .add(Record {
            label: Label::new(node).unwrap(),
            node: NodeId::new(node).unwrap(),
            credential_id: pk.id().to_vec(),
            public: pk.public(),
            counter: 0,
            enrolled: 0,
        })
        .unwrap();
}

/// A console that answers as scripted and records what it was shown.
struct Scripted {
    answer: Decision,
    shown: Vec<Prompt>,
}

impl Confirm for Scripted {
    fn confirm(&mut self, prompt: &Prompt, within: Duration) -> Decision {
        assert_eq!(within, limits::CONSOLE_ANSWER);
        self.shown.push(prompt.clone());
        self.answer
    }
}

#[test]
fn only_yes_stores_the_device() {
    for (answer, stored) in [
        (Decision::Yes, true),
        (Decision::No, false),
        (Decision::TimedOut, false),
    ] {
        let t0 = Instant::now();
        let mut devices = DeviceList::new();
        let mut pk = passkey(1, b"new");
        let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
        e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE)
            .unwrap();
        let prompt = e
            .on_answer(t0, &site(), &mut devices, &prove(&mut pk))
            .unwrap();
        assert!(e.is_confirming());
        let mut console = Scripted {
            answer,
            shown: Vec::new(),
        };
        let decision = console.confirm(&prompt, limits::CONSOLE_ANSWER);
        assert_eq!(
            e.decide(decision, &mut devices, 0),
            Ok(stored),
            "{answer:?}"
        );
        assert_eq!(devices.is_enrolled(&NodeId::new("nIpad").unwrap()), stored);
        assert_eq!(console.shown[0].passkey, PasskeyKind::New);
        // Asked once, answered once.
        assert_eq!(e.decide(Decision::Yes, &mut devices, 0), Ok(false));
    }
}

#[test]
fn messages_out_of_turn_are_refused() {
    let t0 = Instant::now();
    let mut devices = DeviceList::new();
    let mut pk = passkey(1, b"new");

    // A second ENROL_KEY.
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE)
        .unwrap();
    assert_eq!(
        e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE),
        Err(Refused::Order)
    );
    // And nothing after a refusal.
    assert_eq!(
        e.on_answer(t0, &site(), &mut devices, &prove(&mut pk)),
        Err(Refused::Order)
    );

    // An answer after the answer.
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE)
        .unwrap();
    e.on_answer(t0, &site(), &mut devices, &prove(&mut pk))
        .unwrap();
    assert_eq!(
        e.on_answer(t0, &site(), &mut devices, &prove(&mut pk)),
        Err(Refused::Order)
    );
    // ENROL_KEY after the answer.
    assert_eq!(
        e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE),
        Err(Refused::Order)
    );
}

#[test]
fn the_challenge_and_the_prove_nonce_last_60_s() {
    let t0 = Instant::now();
    let late = t0 + limits::CHALLENGE;
    let mut devices = DeviceList::new();
    let mut pk = passkey(1, b"new");

    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    assert_eq!(
        e.on_enrol_key(late, pk.id(), &pk.public(), &devices, NONCE),
        Err(Refused::Expired)
    );

    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    let nearly = t0 + limits::CHALLENGE - Duration::from_millis(1);
    e.on_enrol_key(nearly, pk.id(), &pk.public(), &devices, NONCE)
        .unwrap();
    // The prove nonce has its own 60 s from ENROL_PROVE.
    let a = prove(&mut pk);
    assert_eq!(
        e.on_answer(nearly + limits::CHALLENGE, &site(), &mut devices, &a),
        Err(Refused::Expired)
    );

    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    let mut existing = passkey(3, b"old");
    with(&mut devices, &existing, "nPhone");
    let a = Answer::from_wire(&existing.sign(&TH)).unwrap();
    assert_eq!(
        e.on_answer(late, &site(), &mut devices, &a),
        Err(Refused::Expired)
    );
}

#[test]
fn enrol_key_rules() {
    let t0 = Instant::now();
    let mut devices = DeviceList::new();
    let old = passkey(1, b"old");
    with(&mut devices, &old, "nPhone");

    // A credential id enrolled already must answer with ASSERT alone.
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    assert_eq!(
        e.on_enrol_key(t0, old.id(), &passkey(2, b"x").public(), &devices, NONCE),
        Err(Refused::Duplicate)
    );
    // A point off the curve.
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    let mut bad = passkey(2, b"new").public();
    bad[64] ^= 1;
    assert_eq!(
        e.on_enrol_key(t0, b"new", &bad, &devices, NONCE),
        Err(Refused::Point)
    );
    // Eight passkeys already.
    for i in 2..9u8 {
        with(&mut devices, &passkey(i, &[i]), "nPhone");
    }
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    assert_eq!(
        e.on_enrol_key(
            t0,
            b"ninth",
            &passkey(9, b"ninth").public(),
            &devices,
            NONCE
        ),
        Err(Refused::Full)
    );
}

#[test]
fn the_proof_must_be_by_the_new_key_over_the_prove_challenge() {
    let t0 = Instant::now();
    let mut devices = DeviceList::new();
    let pk = passkey(1, b"new");

    // Signed by another key under the same credential id.
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE)
        .unwrap();
    let mut imposter = passkey(2, b"new");
    assert_eq!(
        e.on_answer(t0, &site(), &mut devices, &prove(&mut imposter)),
        Err(Refused::Passkey(Refusal::Signature))
    );

    // Over th instead of the prove challenge.
    let mut pk = passkey(1, b"new");
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE)
        .unwrap();
    let over_th = Answer::from_wire(&pk.sign(&TH)).unwrap();
    assert_eq!(
        e.on_answer(t0, &site(), &mut devices, &over_th),
        Err(Refused::Passkey(Refusal::ClientData))
    );

    // From another credential than the one just given.
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    e.on_enrol_key(t0, pk.id(), &pk.public(), &devices, NONCE)
        .unwrap();
    let mut other = passkey(1, b"other");
    assert_eq!(
        e.on_answer(t0, &site(), &mut devices, &prove(&mut other)),
        Err(Refused::Passkey(Refusal::Credential))
    );
    assert!(devices.is_empty());
}

#[test]
fn an_existing_passkey_must_be_enrolled_and_answer_th() {
    let t0 = Instant::now();
    let mut devices = DeviceList::new();
    let mut old = passkey(1, b"old");
    old.counter = 10;
    with(&mut devices, &old, "nPhone");

    // Not enrolled anywhere: ASSERT alone is no way in.
    let mut stranger = passkey(5, b"stranger");
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    let a = Answer::from_wire(&stranger.sign(&TH)).unwrap();
    assert_eq!(
        e.on_answer(t0, &site(), &mut devices, &a),
        Err(Refused::Passkey(Refusal::Credential))
    );

    // Enrolled: verified, its counter stored at once, the console told where it is.
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    let a = Answer::from_wire(&old.sign(&TH)).unwrap();
    let prompt = e.on_answer(t0, &site(), &mut devices, &a).unwrap();
    assert_eq!(devices.records()[0].counter, 11);
    assert_eq!(
        prompt.passkey,
        PasskeyKind::Existing(vec![Label::new("nPhone").unwrap()])
    );
    assert_eq!(prompt.label.as_str(), "nIpad-name");
    assert_eq!(e.decide(Decision::Yes, &mut devices, 0), Ok(true));
    assert_eq!(devices.records()[1].counter, 11);

    // The same answer again is a replay.
    let mut e = Enrolment::new(t0, TH, candidate("nMac"));
    assert_eq!(
        e.on_answer(t0, &site(), &mut devices, &a),
        Err(Refused::Passkey(Refusal::Counter))
    );
}

#[test]
fn a_device_enrolled_again_keeps_its_label() {
    let t0 = Instant::now();
    let mut devices = DeviceList::new();
    let mut first = passkey(1, b"first");
    let mut e = Enrolment::new(t0, TH, candidate("nIpad"));
    e.on_enrol_key(t0, first.id(), &first.public(), &devices, NONCE)
        .unwrap();
    e.on_answer(t0, &site(), &mut devices, &prove(&mut first))
        .unwrap();
    e.decide(Decision::Yes, &mut devices, 0).unwrap();

    let mut renamed = candidate("nIpad");
    renamed.name = "renamed".into();
    let mut second = passkey(2, b"second");
    let mut e = Enrolment::new(t0, TH, renamed);
    e.on_enrol_key(t0, second.id(), &second.public(), &devices, NONCE)
        .unwrap();
    let prompt = e
        .on_answer(t0, &site(), &mut devices, &prove(&mut second))
        .unwrap();
    assert_eq!(prompt.label.as_str(), "nIpad-name");
    e.decide(Decision::Yes, &mut devices, 0).unwrap();
    assert_eq!(
        devices.accepted_for(&NodeId::new("nIpad").unwrap()).len(),
        2
    );
}
