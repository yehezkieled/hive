//! The passkey check and enrolment against `docs/desktop/vectors/v1.json`: the sign-off's
//! answer, the touch's and the enrolment's pass; every refused answer is refused with the
//! word the vectors give, which is the check of section 6.6 that must catch it first.

use std::time::Instant;

use hive_desktop_auth::devices::{DeviceList, Label, NodeId, Record};
use hive_desktop_auth::enrol::{Candidate, Decision, Enrolment, PasskeyKind};
use hive_desktop_auth::passkey::{Accepted, Answer, Refusal, Site, check};
use hive_desktop_vectors::{Value, array, bytes, load, text, uint};
use hive_desktop_wire::msg::AuthC2s;
use hive_desktop_wire::signoff::{Assertion, EnrolKey, FromAgent, fingerprint_text};

fn site(v: &Value) -> Site {
    Site::new(text(&v["config"]["origin"]), text(&v["config"]["rp_id"])).expect("the vectors' site")
}

fn assertion(v: &Value) -> Assertion {
    Assertion {
        credential_id: bytes(&v["credential_id"]),
        authenticator_data: bytes(&v["authenticator_data"]),
        client_data_json: text(&v["client_data_json"]).as_bytes().to_vec(),
        signature: bytes(&v["signature"]),
    }
}

fn answer(v: &Value) -> Answer {
    Answer::from_wire(&assertion(v)).expect("strict DER, fields within bounds")
}

fn passkey(v: &Value) -> [u8; 65] {
    array(&v["keys"]["passkey"]["public"])
}

fn word(name: &str) -> Refusal {
    match name {
        "credential" => Refusal::Credential,
        "client-data" => Refusal::ClientData,
        "authenticator-data" => Refusal::AuthenticatorData,
        "rp-id" => Refusal::RpId,
        "not-present" => Refusal::NotPresent,
        "not-verified" => Refusal::NotVerified,
        "backup-flags" => Refusal::BackupFlags,
        "signature" => Refusal::Signature,
        "counter" => Refusal::Counter,
        other => panic!("a word section 6.6 does not have: {other}"),
    }
}

#[test]
fn the_signoff_answer_passes() {
    let v = load();
    let th: [u8; 32] = array(&v["signoff"]["th"]);
    let public = passkey(&v);
    let a = answer(&v["signoff"]["assertion"]);
    let accepted = [Accepted {
        id: &bytes(&v["signoff"]["assertion"]["credential_id"]),
        public: &public,
        counter: 0,
    }];
    let ok = check(&site(&v), &th, &accepted, &a).expect("the vectors' answer verifies");
    assert_eq!(ok.index, 0);
    assert_eq!(
        ok.counter, 0,
        "an iCloud Keychain passkey's counter stays 0"
    );

    // The client data's challenge is th in base64url, as the vectors write it.
    assert_eq!(
        hive_desktop_auth::base64url(&th),
        text(&v["signoff"]["webauthn_challenge"])
    );
    // And `ASSERT`'s bytes are the vectors' answer.
    let wire = Assertion::decode_assert(&bytes(&v["signoff"]["assert"])).unwrap();
    assert_eq!(wire, assertion(&v["signoff"]["assertion"]));
}

#[test]
fn every_refused_answer_is_refused_with_its_word() {
    let v = load();
    let th: [u8; 32] = array(&v["signoff"]["th"]);
    let public = passkey(&v);
    let refused = v["refused_assertions"].as_array().expect("a list");
    assert!(!refused.is_empty());
    for case in refused {
        let name = text(&case["name"]);
        let expected = word(text(&case["why"]));
        let id = bytes(&case["credential_id"]);
        let stored = case.get("stored_sign_count").map_or(0, |c| uint(c) as u32);
        let accepted = [Accepted {
            id: &id,
            public: &public,
            counter: stored,
        }];
        let got = check(&site(&v), &th, &accepted, &answer(case));
        assert_eq!(got, Err(expected), "{name}");
    }
}

#[test]
fn an_answer_from_a_credential_not_listed_is_refused_first() {
    let v = load();
    let th: [u8; 32] = array(&v["signoff"]["th"]);
    let public = passkey(&v);
    let accepted = [Accepted {
        id: b"another credential",
        public: &public,
        counter: 0,
    }];
    let got = check(
        &site(&v),
        &th,
        &accepted,
        &answer(&v["signoff"]["assertion"]),
    );
    assert_eq!(got, Err(Refusal::Credential));
    assert_eq!(
        check(&site(&v), &th, &[], &answer(&v["signoff"]["assertion"])),
        Err(Refusal::Credential)
    );
}

#[test]
fn the_signoff_answer_does_not_fit_another_challenge() {
    // S4: the answer signs th; any other value (another connection's th, a touch's
    // challenge) is refused.
    let v = load();
    let mut th: [u8; 32] = array(&v["signoff"]["th"]);
    th[0] ^= 1;
    let public = passkey(&v);
    let id = bytes(&v["signoff"]["assertion"]["credential_id"]);
    let accepted = [Accepted {
        id: &id,
        public: &public,
        counter: 0,
    }];
    let got = check(
        &site(&v),
        &th,
        &accepted,
        &answer(&v["signoff"]["assertion"]),
    );
    assert_eq!(got, Err(Refusal::ClientData));
}

#[test]
fn the_touch_answer_passes_against_the_touch_challenge() {
    let v = load();
    let t = &v["touch"];
    let th: [u8; 32] = array(&v["signoff"]["th"]);
    let nonce: [u8; 32] = array(&t["touch_nonce"]);
    let purpose = u8::try_from(uint(&t["purpose"])).unwrap();
    let challenge = hive_desktop_keys::touch_challenge(&th, purpose, &nonce);
    assert_eq!(challenge, array::<32>(&t["challenge"]));

    let public = passkey(&v);
    let id = bytes(&t["assertion"]["credential_id"]);
    let accepted = [Accepted {
        id: &id,
        public: &public,
        counter: 0,
    }];
    check(&site(&v), &challenge, &accepted, &answer(&t["assertion"])).expect("the touch verifies");
    // The sign-off's challenge does not open it.
    assert_eq!(
        check(&site(&v), &th, &accepted, &answer(&t["assertion"])),
        Err(Refusal::ClientData)
    );
    // `TOUCH_ASSERT` carries the same answer.
    match AuthC2s::decode(&bytes(&t["touch_assert"])).unwrap() {
        AuthC2s::TouchAssert(a) => assert_eq!(a, assertion(&t["assertion"])),
        other => panic!("not a TOUCH_ASSERT: {other:?}"),
    }
}

fn candidate() -> Candidate {
    Candidate {
        node: NodeId::new("nIpad1CNTRL").unwrap(),
        name: "captains-ipad".into(),
        owner: "captain@example.com".into(),
    }
}

#[test]
fn enrolment_of_a_new_passkey() {
    let v = load();
    let e = &v["enrol"];
    let th: [u8; 32] = array(&v["signoff"]["th"]);
    let site = site(&v);
    let t0 = Instant::now();
    let key = EnrolKey::decode(&bytes(&e["enrol_key"])).unwrap();
    assert_eq!(key.public_point, passkey(&v));
    let prove_nonce: [u8; 32] = array(&e["prove_nonce"]);

    let mut devices = DeviceList::new();
    let mut enrolment = Enrolment::new(t0, th, candidate());
    let nonce = enrolment
        .on_enrol_key(
            t0,
            &key.credential_id,
            &key.public_point,
            &devices,
            prove_nonce,
        )
        .expect("a new passkey");
    assert_eq!(
        FromAgent::EnrolProve(nonce).encode().unwrap(),
        bytes(&e["enrol_prove"])
    );
    assert_eq!(
        hive_desktop_keys::prove_challenge(&th, &nonce),
        array::<32>(&e["prove_challenge"])
    );

    let prompt = enrolment
        .on_answer(t0, &site, &mut devices, &answer(&e["assertion"]))
        .expect("the proof verifies with the key just given");
    assert_eq!(prompt.passkey, PasskeyKind::New);
    assert_eq!(
        fingerprint_text(&prompt.fingerprint),
        text(&e["fingerprint"])
    );
    // ENROL_WAIT is type 26 and the fingerprint.
    let wait = bytes(&e["enrol_wait"]);
    assert_eq!(wait[0], 0x26);
    assert_eq!(&wait[1..], &prompt.fingerprint);
    assert!(devices.is_empty(), "nothing is stored before the console");

    assert_eq!(
        enrolment.decide(Decision::Yes, &mut devices, 1_796_601_600),
        Ok(true)
    );
    let record = &devices.records()[0];
    assert_eq!(record.node, candidate().node);
    assert_eq!(record.credential_id, key.credential_id);
    assert_eq!(record.public, key.public_point);
    assert_eq!(record.label.as_str(), "captains-ipad");
}

#[test]
fn enrolment_with_a_passkey_enrolled_already() {
    // Step 4: the browser holds a listed passkey; it answers th with ASSERT alone.
    let v = load();
    let th: [u8; 32] = array(&v["signoff"]["th"]);
    let mut devices = DeviceList::new();
    devices
        .add(Record {
            label: Label::new("iPhone").unwrap(),
            node: NodeId::new("nPhone").unwrap(),
            credential_id: bytes(&v["signoff"]["assertion"]["credential_id"]),
            public: passkey(&v),
            counter: 0,
            enrolled: 0,
        })
        .unwrap();
    let t0 = Instant::now();
    let mut enrolment = Enrolment::new(t0, th, candidate());
    let prompt = enrolment
        .on_answer(
            t0,
            &site(&v),
            &mut devices,
            &answer(&v["signoff"]["assertion"]),
        )
        .expect("the stored key verifies");
    assert_eq!(
        prompt.passkey,
        PasskeyKind::Existing(vec![Label::new("iPhone").unwrap()])
    );
    assert_eq!(enrolment.decide(Decision::Yes, &mut devices, 0), Ok(true));
    assert_eq!(devices.records().len(), 2);
    assert_eq!(devices.accepted_for(&candidate().node).len(), 1);
}
