//! The key schedule against `docs/desktop/vectors/v1.json`.

use hive_desktop_keys::*;
use hive_desktop_seal::{Key, seal_with_counter};
use hive_desktop_vectors::{array, bytes, load, text, uint};
use hive_desktop_wire::signoff::Intent;

fn transcript() -> Transcript {
    let v = load();
    let s = &v["signoff"];
    Transcript::new(
        Intent::from_u8(uint(&s["intent"]) as u8).unwrap(),
        &array(&s["client_nonce"]),
        &array(&v["keys"]["client_ephemeral"]["public"]),
        &array(&s["server_nonce"]),
        &array(&v["keys"]["server_ephemeral"]["public"]),
        &array(&v["keys"]["agent_identity"]["public"]),
        text(&v["config"]["origin"]),
    )
}

#[test]
fn the_transcript_and_its_hash_match() {
    let v = load();
    let t = transcript();
    assert_eq!(t.bytes().to_vec(), bytes(&v["signoff"]["transcript"]));
    assert_eq!(t.hash(), array(&v["signoff"]["th"]));
    assert_eq!(
        sha256(text(&v["config"]["origin"]).as_bytes()),
        array(&v["signoff"]["origin_hash"])
    );
}

#[test]
fn every_vector_key_is_what_its_private_half_says() {
    let v = load();
    for name in [
        "agent_identity",
        "client_ephemeral",
        "server_ephemeral",
        "passkey",
    ] {
        let k = &v["keys"][name];
        let e = Ephemeral::from_bytes(&array(&k["private"])).unwrap();
        assert_eq!(e.public().to_vec(), bytes(&k["public"]), "{name}");
    }
}

#[test]
fn the_identity_signature_is_deterministic_and_verifies() {
    let v = load();
    let id = IdentityKey::from_bytes(&array(&v["keys"]["agent_identity"]["private"])).unwrap();
    let t = transcript();
    let sig = id.sign(&t);
    assert_eq!(sig, array(&v["signoff"]["identity_sig"]));
    assert!(verify_identity(&id.public(), &t, &sig));
    // Another key, a changed transcript or a changed signature do not verify.
    let other = array(&v["keys"]["passkey"]["public"]);
    assert!(!verify_identity(&other, &t, &sig));
    let mut bent = sig;
    bent[10] ^= 1;
    assert!(!verify_identity(&id.public(), &t, &bent));
    let t2 = Transcript::new(
        Intent::Off,
        &array(&v["signoff"]["client_nonce"]),
        &array(&v["keys"]["client_ephemeral"]["public"]),
        &array(&v["signoff"]["server_nonce"]),
        &array(&v["keys"]["server_ephemeral"]["public"]),
        &id.public(),
        text(&v["config"]["origin"]),
    );
    assert!(!verify_identity(&id.public(), &t2, &sig));
}

#[test]
fn both_sides_derive_the_same_session_keys() {
    let v = load();
    let th = transcript().hash();
    let client = Ephemeral::from_bytes(&array(&v["keys"]["client_ephemeral"]["private"])).unwrap();
    let server = Ephemeral::from_bytes(&array(&v["keys"]["server_ephemeral"]["private"])).unwrap();
    let client_pub = client.public();
    let server_pub = server.public();
    let shared = client.shared_secret(&server_pub).unwrap();
    assert_eq!(*shared, array::<32>(&v["signoff"]["shared_secret"]));
    assert_eq!(*server.shared_secret(&client_pub).unwrap(), *shared);

    for name in KEY_NAMES {
        let expected = Key::new(array(&v["signoff"]["keys"][name]));
        let derived = derive_key(&shared, &th, name);
        // Keys are opaque; compare what they seal.
        assert_eq!(
            seal_with_counter(&derived, 0, b"x"),
            seal_with_counter(&expected, 0, b"x"),
            "{name}"
        );
    }

    let keys = client.agree(&server_pub, &th).unwrap();
    let expected = Key::new(array(&v["signoff"]["keys"]["ptr c2s"]));
    assert_eq!(
        seal_with_counter(&keys.ptr_c2s, 3, b"y"),
        seal_with_counter(&expected, 3, b"y")
    );
}

#[test]
fn touch_and_prove_challenges_and_the_fingerprint_match() {
    let v = load();
    let th = array(&v["signoff"]["th"]);
    let t = &v["touch"];
    assert_eq!(
        touch_challenge(&th, uint(&t["purpose"]) as u8, &array(&t["touch_nonce"])),
        array(&t["challenge"])
    );
    let e = &v["enrol"];
    assert_eq!(
        prove_challenge(&th, &array(&e["prove_nonce"])),
        array(&e["prove_challenge"])
    );
    let fp = fingerprint(&array(&v["keys"]["passkey"]["public"]));
    assert_eq!(fp.to_vec(), bytes(&e["enrol_wait"])[1..].to_vec());
}

#[test]
fn the_desk_link_proof_and_ack_match() {
    let l = &load()["link"];
    let (key, desk, agent) = (
        array(&l["pairing_key"]),
        array(&l["desk_nonce"]),
        array(&l["agent_nonce"]),
    );
    assert_eq!(link_proof(&key, &desk, &agent), array(&l["proof"]));
    assert_eq!(link_ack(&key, &desk, &agent), array(&l["ack"]));
    assert!(link_ack_ok(&key, &desk, &agent, &array(&l["ack"])));
    // The proof is not an ack: the labels keep them apart.
    assert!(!link_ack_ok(&key, &desk, &agent, &array(&l["proof"])));
}

#[test]
fn points_are_checked() {
    let v = load();
    let good: [u8; 65] = array(&v["keys"]["passkey"]["public"]);
    assert!(public_key(&good).is_ok());
    let mut off_curve = good;
    off_curve[64] ^= 1;
    assert_eq!(public_key(&off_curve).err(), Some(Error::Point));
    let mut compressed = good;
    compressed[0] = 0x02;
    assert_eq!(public_key(&compressed).err(), Some(Error::Point));
    assert_eq!(public_key(&good[..33]).err(), Some(Error::Point));
    let e = Ephemeral::generate().unwrap();
    assert_eq!(e.shared_secret(&off_curve).err(), Some(Error::Point));
}

#[test]
fn fresh_keys_agree() {
    let a = Ephemeral::generate().unwrap();
    let b = Ephemeral::generate().unwrap();
    assert_ne!(a.public(), b.public());
    assert_eq!(
        *a.shared_secret(&b.public()).unwrap(),
        *b.shared_secret(&a.public()).unwrap()
    );
    let id = IdentityKey::generate().unwrap();
    let again = IdentityKey::from_bytes(&id.to_bytes()).unwrap();
    assert_eq!(id.public(), again.public());
}
