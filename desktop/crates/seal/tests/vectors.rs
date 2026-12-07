//! Sealing against `docs/desktop/vectors/v1.json`, and the counters' rules of section 7.2.

use hive_desktop_seal::*;
use hive_desktop_vectors::{array, bytes, load, text, uint};
use hive_desktop_wire::Channel;

fn key(name: &str) -> Key {
    Key::new(array(&load()["signoff"]["keys"][name]))
}

fn keys() -> SessionKeys {
    SessionKeys {
        auth_c2s: key("auth c2s"),
        auth_s2c: key("auth s2c"),
        ctl_c2s: key("ctl c2s"),
        ctl_s2c: key("ctl s2c"),
        ptr_c2s: key("ptr c2s"),
    }
}

#[test]
fn every_sealed_vector_seals_and_opens() {
    let vectors = load();
    for v in vectors["sealed"].as_array().expect("sealed") {
        let k = key(text(&v["key"]));
        let frame = bytes(&v["frame"]);
        let plaintext = bytes(&v["plaintext"]);
        let counter = uint(&v["counter"]);
        assert_eq!(
            seal_with_counter(&k, counter, &plaintext),
            Ok(frame.clone()),
            "{v}"
        );
        assert_eq!(open(&k, &frame), Ok((counter, plaintext)), "{v}");
    }
}

#[test]
fn a_sender_counts_from_zero_and_matches_the_vectors() {
    let vectors = load();
    let first_ctl = vectors["sealed"]
        .as_array()
        .expect("sealed")
        .iter()
        .filter(|v| text(&v["key"]) == "ctl c2s")
        .map(|v| bytes(&v["frame"]))
        .collect::<Vec<_>>();
    let mut sender = Sender::new(key("ctl c2s"));
    assert_eq!(
        sender.seal(&[0x30, 0x00, 0x07, 0x01, 0x1e]),
        Ok(first_ctl[0].clone())
    );
    assert_eq!(
        sender.seal(&[0x30, 0x00, 0x07, 0x00, 0x1e]),
        Ok(first_ctl[1].clone())
    );
}

#[test]
fn ordered_channels_accept_only_the_next_counter() {
    let k = key("auth c2s");
    let mut rx = Ordered::new(k.clone());
    let f0 = seal_with_counter(&k, 0, &[0x10]).unwrap();
    let f1 = seal_with_counter(&k, 1, &[0x10]).unwrap();
    let f2 = seal_with_counter(&k, 2, &[0x10]).unwrap();
    // A gap is refused.
    assert_eq!(rx.accept(&f1), Err(OpenError::Counter));
    assert_eq!(rx.accept(&f0), Ok(vec![0x10]));
    // A replay is refused.
    assert_eq!(rx.accept(&f0), Err(OpenError::Counter));
    assert_eq!(rx.accept(&f1), Ok(vec![0x10]));
    // A changed byte does not open.
    let mut bent = f2.clone();
    bent[9] ^= 1;
    assert_eq!(rx.accept(&bent), Err(OpenError::Seal));
    // The wrong key does not open, so a frame cannot move to another channel.
    assert_eq!(
        Ordered::new(key("ctl c2s")).accept(&f0),
        Err(OpenError::Seal)
    );
}

#[test]
fn ptr_keeps_only_newer_frames_and_counts_failures() {
    let k = key("ptr c2s");
    let mut rx = Latest::new(k.clone());
    let f = |c| seal_with_counter(&k, c, &[0x40, 0, 7, 0, 0, 0, 0]).unwrap();
    assert!(matches!(rx.accept(&f(5)), Received::Message(_)));
    assert_eq!(rx.accept(&f(3)), Received::Stale);
    assert_eq!(rx.accept(&f(5)), Received::Stale);
    assert!(matches!(rx.accept(&f(6)), Received::Message(_)));
    let wrong = seal_with_counter(&key("ctl c2s"), 7, &[0x40]).unwrap();
    for n in 1..PTR_FAILURE_LIMIT {
        assert_eq!(rx.accept(&wrong), Received::Failed(n));
        assert!(!rx.exhausted());
    }
    assert_eq!(rx.accept(&wrong), Received::Failed(PTR_FAILURE_LIMIT));
    assert!(rx.exhausted());
}

#[test]
fn sizes_are_bounded() {
    let k = key("ctl s2c");
    assert_eq!(seal_with_counter(&k, 0, &[]), Err(SealError::Size));
    assert!(seal_with_counter(&k, 0, &vec![0; MAX_MESSAGE]).is_ok());
    assert_eq!(
        seal_with_counter(&k, 0, &vec![0; MAX_MESSAGE + 1]),
        Err(SealError::Size)
    );
    assert_eq!(open(&k, &[0; MIN_FRAME - 1]), Err(OpenError::Size));
    assert_eq!(open(&k, &vec![0; MAX_FRAME + 1]), Err(OpenError::Size));
    assert_eq!(MAX_FRAME, 16_640);
}

#[test]
fn both_ends_talk_through_their_channel_sets() {
    let mut agent = AgentChannels::new(keys());
    let mut client = ClientChannels::new(keys());
    for channel in Channel::ALL {
        let frame = client.seal(channel, &[0x10]).unwrap();
        assert_eq!(
            agent.open(channel, &frame),
            Ok(Inbound::Message(vec![0x10]))
        );
    }
    for channel in [Channel::Auth, Channel::Ctl] {
        let frame = agent.seal(channel, &[0x24, 0x01]).unwrap();
        assert_eq!(client.open(channel, &frame), Ok(vec![0x24, 0x01]));
    }
    assert!(agent.seal(Channel::Ptr, &[0x40]).is_err());
    // A frame sealed for ctl does not open on auth.
    let ctl = client.seal(Channel::Ctl, &[0x37]).unwrap();
    assert_eq!(agent.open(Channel::Auth, &ctl), Err(OpenError::Seal));
}
