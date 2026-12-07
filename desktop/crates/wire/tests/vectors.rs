//! Every message layout against `docs/desktop/vectors/v1.json`: each vector's fields are
//! encoded and must give the vector's bytes, and the bytes must decode to the same fields.

use hive_desktop_vectors::{Value, array, bytes, load, text, uint};
use hive_desktop_wire::msg::*;
use hive_desktop_wire::pos::to_pixel;
use hive_desktop_wire::signoff::*;
use hive_desktop_wire::{Error, der};

fn u8_(v: &Value) -> u8 {
    u8::try_from(uint(v)).expect("u8")
}
fn u16_(v: &Value) -> u16 {
    u16::try_from(uint(v)).expect("u16")
}
fn i16_(v: &Value) -> i16 {
    i16::try_from(v.as_i64().expect("integer")).expect("i16")
}
fn bool_(v: &Value) -> bool {
    v.as_bool().expect("bool")
}
fn pair(v: &Value) -> (u16, u16) {
    (u16_(&v[0]), u16_(&v[1]))
}

fn assertion(v: &Value) -> Assertion {
    Assertion {
        credential_id: bytes(&v["credential_id"]),
        authenticator_data: bytes(&v["authenticator_data"]),
        client_data_json: text(&v["client_data_json"]).as_bytes().to_vec(),
        signature: bytes(&v["signature"]),
    }
}

/// One decoded message of any channel and direction.
#[derive(Debug, PartialEq)]
enum Any {
    AuthC2s(AuthC2s),
    AuthS2c(AuthS2c),
    CtlC2s(CtlC2s),
    PtrC2s(PtrC2s),
    CtlS2c(CtlS2c),
}

impl Any {
    fn encode(&self) -> Vec<u8> {
        match self {
            Any::AuthC2s(m) => m.encode(),
            Any::AuthS2c(m) => m.encode(),
            Any::CtlC2s(m) => m.encode(),
            Any::PtrC2s(m) => m.encode(),
            Any::CtlS2c(m) => m.encode(),
        }
        .expect("encodes")
    }

    fn decode(channel: &str, raw: &[u8]) -> Any {
        match channel {
            "auth c2s" => Any::AuthC2s(AuthC2s::decode(raw).expect("decodes")),
            "auth s2c" => Any::AuthS2c(AuthS2c::decode(raw).expect("decodes")),
            "ctl c2s" => Any::CtlC2s(CtlC2s::decode(raw).expect("decodes")),
            "ptr c2s" => Any::PtrC2s(PtrC2s::decode(raw).expect("decodes")),
            "ctl s2c" => Any::CtlS2c(CtlS2c::decode(raw).expect("decodes")),
            other => panic!("unknown channel {other}"),
        }
    }
}

fn from_fields(name: &str, f: &Value) -> Any {
    match name {
        "KEY" => Any::CtlC2s(CtlC2s::Key {
            gen_: u16_(&f["gen"]),
            down: bool_(&f["down"]),
            extended: bool_(&f["extended"]),
            scancode: u8_(&f["scancode"]),
        }),
        "BUTTON" => Any::CtlC2s(CtlC2s::Button {
            gen_: u16_(&f["gen"]),
            button: match uint(&f["button"]) {
                0 => Button::Left,
                1 => Button::Right,
                2 => Button::Middle,
                3 => Button::Back,
                _ => Button::Forward,
            },
            down: bool_(&f["down"]),
            x: u16_(&f["x"]),
            y: u16_(&f["y"]),
        }),
        "WHEEL" => Any::CtlC2s(CtlC2s::Wheel {
            gen_: u16_(&f["gen"]),
            dx: i16_(&f["dx"]),
            dy: i16_(&f["dy"]),
            x: u16_(&f["x"]),
            y: u16_(&f["y"]),
        }),
        "TOUCH" => Any::CtlC2s(CtlC2s::Touch {
            gen_: u16_(&f["gen"]),
            phase: match uint(&f["phase"]) {
                0 => TouchPhase::Down,
                1 => TouchPhase::Up,
                _ => TouchPhase::Cancelled,
            },
            contact: u8_(&f["contact"]),
            x: u16_(&f["x"]),
            y: u16_(&f["y"]),
        }),
        "TILE" => Any::CtlC2s(CtlC2s::Tile {
            tile: u8_(&f["tile"]),
            arg: u8_(&f["arg"]),
        }),
        "VIEW" => Any::CtlC2s(CtlC2s::View(if uint(&f["mode"]) == 0 {
            ViewMode::Whole
        } else {
            ViewMode::Focus
        })),
        "TEXT" => Any::CtlC2s(CtlC2s::Text {
            gen_: u16_(&f["gen"]),
            text: text(&f["text"]).to_owned(),
        }),
        "RELEASE" => Any::CtlC2s(CtlC2s::Release),
        "MOVE" => Any::PtrC2s(PtrC2s::Move {
            gen_: u16_(&f["gen"]),
            x: u16_(&f["x"]),
            y: u16_(&f["y"]),
        }),
        "TOUCH_MOVE" => Any::PtrC2s(PtrC2s::TouchMove {
            gen_: u16_(&f["gen"]),
            contact: u8_(&f["contact"]),
            x: u16_(&f["x"]),
            y: u16_(&f["y"]),
        }),
        "KEEPALIVE" => Any::AuthC2s(AuthC2s::Keepalive),
        "TOUCH_REQ" => Any::AuthC2s(AuthC2s::TouchReq(purpose(&f["purpose"]))),
        "CLOSE" => Any::AuthC2s(AuthC2s::Close),
        "SAS" => Any::AuthC2s(AuthC2s::Sas),
        "LINK_REPORT" => Any::AuthC2s(AuthC2s::LinkReport(LinkReport {
            seconds: u8_(&f["seconds"]),
            rtt_p50_ms: u16_(&f["rtt_p50"]),
            rtt_p95_ms: u16_(&f["rtt_p95"]),
            loss_permille: u16_(&f["loss_permille"]),
            kbps: u32::try_from(uint(&f["kbps"])).expect("u32"),
            fps: u8_(&f["fps"]),
            rung: u8_(&f["rung"]),
        })),
        "READY" => Any::AuthS2c(AuthS2c::Ready(Ready {
            session_id: array(&f["session_id"]),
            came_back: uint(&f["state"]) == 2,
            now_ms: uint(&f["now_ms"]),
            ends_ms: uint(&f["ends_ms"]),
            secure_until_ms: uint(&f["secure_until_ms"]),
            idle_s: u16_(&f["idle_s"]),
            silence_s: u16_(&f["silence_s"]),
            path: Path::from_u8(u8_(&f["path"])).expect("path"),
            label: text(&f["label"]).to_owned(),
        })),
        "TOUCH_CHALLENGE" => Any::AuthS2c(AuthS2c::TouchChallenge {
            purpose: purpose(&f["purpose"]),
            nonce: array(&f["touch_nonce"]),
        }),
        "TOUCH_RESULT" => Any::AuthS2c(AuthS2c::TouchResult {
            purpose: purpose(&f["purpose"]),
            ok: bool_(&f["ok"]),
            ends_ms: uint(&f["ends_ms"]),
            secure_until_ms: uint(&f["secure_until_ms"]),
        }),
        "NOTICE" => Any::AuthS2c(AuthS2c::Notice(match uint(&f["kind"]) {
            1 => Notice::EndsIn(uint(&f["value"])),
            2 => Notice::IdleIn(uint(&f["value"])),
            _ => Notice::PathChanged(Path::from_u8(u8_(&f["value"])).expect("path")),
        })),
        "END" => Any::AuthS2c(AuthS2c::End(
            EndReason::from_u8(u8_(&f["reason"])).expect("reason"),
        )),
        "OFF_DONE" => Any::AuthS2c(AuthS2c::OffDone),
        "ENROL_DONE" => Any::AuthS2c(AuthS2c::EnrolDone(bool_(&f["ok"]))),
        "SCREEN" => {
            let view = &f["view"];
            Any::CtlS2c(CtlS2c::Screen(Screen {
                gen_: u16_(&f["gen"]),
                desktop: match uint(&f["desktop"]) {
                    0 => Desktop::User,
                    1 => Desktop::Lock,
                    _ => Desktop::Secure,
                },
                input_open: bool_(&f["input_open"]),
                view_mode: if uint(&f["mode"]) == 0 {
                    ViewMode::Whole
                } else {
                    ViewMode::Focus
                },
                desktop_size: pair(&f["source"]),
                view: Rect {
                    left: u16_(&view[0]),
                    top: u16_(&view[1]),
                    width: u16_(&view[2]),
                    height: u16_(&view[3]),
                },
                encoded: pair(&f["encoded"]),
                rung: u8_(&f["rung"]),
                fps: u8_(&f["fps"]),
                caps: u16_(&f["caps"]),
                layout: u32::try_from(uint(&f["layout"])).expect("u32"),
            }))
        }
        "CURSOR_SHAPE" => Any::CtlS2c(CtlS2c::CursorShape(CursorShape {
            shape: u16_(&f["shape"]),
            hot_x: u8_(&f["hot_x"]),
            hot_y: u8_(&f["hot_y"]),
            width: u8_(&f["width"]),
            height: u8_(&f["height"]),
            rgba: bytes(&f["rgba"]),
        })),
        "CURSOR_USE" => Any::CtlS2c(CtlS2c::CursorUse {
            shape: u16_(&f["shape"]),
            visible: bool_(&f["visible"]),
        }),
        "TILE_RESULT" => Any::CtlS2c(CtlS2c::TileResult {
            tile: u8_(&f["tile"]),
            arg: u8_(&f["arg"]),
            result: match uint(&f["result"]) {
                0 => TileOutcome::Started,
                1 => TileOutcome::Waiting,
                2 => TileOutcome::Dropped,
                3 => TileOutcome::NoSuch,
                4 => TileOutcome::Failed,
                _ => TileOutcome::Unavailable,
            },
        }),
        "APPS" => Any::CtlS2c(CtlS2c::Apps(
            f["labels"]
                .as_array()
                .expect("labels")
                .iter()
                .map(|l| text(l).to_owned())
                .collect(),
        )),
        other => panic!("no mapping for vector {other}: add one"),
    }
}

fn purpose(v: &Value) -> Purpose {
    if uint(v) == 1 {
        Purpose::Secure
    } else {
        Purpose::Extend
    }
}

#[test]
fn every_sealed_message_vector_round_trips() {
    let vectors = load();
    let messages = vectors["messages"].as_array().expect("messages");
    assert!(messages.len() >= 28, "expected one vector of every message");
    for m in messages {
        let name = text(&m["name"]);
        let expected = bytes(&m["bytes"]);
        let built = from_fields(name, &m["fields"]);
        assert_eq!(built.encode(), expected, "{name}: encoding");
        assert_eq!(
            Any::decode(text(&m["channel"]), &expected),
            built,
            "{name}: decoding"
        );
    }
}

#[test]
fn signoff_messages_match() {
    let v = load();
    let s = &v["signoff"];

    let hello = Hello {
        intent: Intent::from_u8(u8_(&s["intent"])).expect("intent"),
        client_nonce: array(&s["client_nonce"]),
        client_eph: array(&v["keys"]["client_ephemeral"]["public"]),
    };
    assert_eq!(hello.encode(), bytes(&s["hello"]));
    assert_eq!(Hello::decode(&bytes(&s["hello"])), Ok(hello));

    let challenge = Challenge::decode(&bytes(&s["challenge"])).expect("challenge decodes");
    assert_eq!(challenge.server_nonce, array(&s["server_nonce"]));
    assert_eq!(
        challenge.server_eph,
        array(&v["keys"]["server_ephemeral"]["public"])
    );
    assert_eq!(challenge.identity_sig, array(&s["identity_sig"]));
    assert_eq!(
        challenge.credentials,
        vec![bytes(&s["assertion"]["credential_id"])]
    );
    assert_eq!(challenge.encode(), Ok(bytes(&s["challenge"])));

    let a = assertion(&s["assertion"]);
    assert_eq!(a.encode_assert(), Ok(bytes(&s["assert"])));
    assert_eq!(Assertion::decode_assert(&bytes(&s["assert"])), Ok(a));
}

#[test]
fn touch_and_enrolment_messages_match() {
    let v = load();
    let t = &v["touch"];
    let assert = AuthC2s::TouchAssert(assertion(&t["assertion"]));
    assert_eq!(assert.encode(), Ok(bytes(&t["touch_assert"])));
    assert_eq!(AuthC2s::decode(&bytes(&t["touch_assert"])), Ok(assert));

    let e = &v["enrol"];
    let key = EnrolKey::decode(&bytes(&e["enrol_key"])).expect("enrol key decodes");
    assert_eq!(key.public_point, array(&v["keys"]["passkey"]["public"]));
    assert_eq!(key.encode(), Ok(bytes(&e["enrol_key"])));

    let prove = FromAgent::EnrolProve(array(&e["prove_nonce"]));
    assert_eq!(prove.encode(), Ok(bytes(&e["enrol_prove"])));
    assert_eq!(FromAgent::decode(&bytes(&e["enrol_prove"])), Ok(prove));

    let wait = AuthS2c::decode(&bytes(&e["enrol_wait"])).expect("enrol wait decodes");
    let AuthS2c::EnrolWait(fp) = wait else {
        panic!("not ENROL_WAIT: {wait:?}")
    };
    assert_eq!(fingerprint_text(&fp), text(&e["fingerprint"]));
}

#[test]
fn positions_match() {
    for p in load()["positions"].as_array().expect("positions") {
        let view = &p["view"];
        let rect = Rect {
            left: u16_(&view[0]),
            top: u16_(&view[1]),
            width: u16_(&view[2]),
            height: u16_(&view[3]),
        };
        let pixel = to_pixel(u16_(&p["x"]), u16_(&p["y"]), rect);
        assert_eq!(
            pixel,
            (uint(&p["pixel"][0]) as u32, uint(&p["pixel"][1]) as u32),
            "{p}"
        );
    }
}

#[test]
fn every_assertion_signature_converts_to_the_fixed_form() {
    let v = load();
    let mut sigs = vec![
        bytes(&v["signoff"]["assertion"]["signature"]),
        bytes(&v["touch"]["assertion"]["signature"]),
        bytes(&v["enrol"]["assertion"]["signature"]),
    ];
    sigs.extend(
        v["refused_assertions"]
            .as_array()
            .expect("refused")
            .iter()
            .map(|r| bytes(&r["signature"])),
    );
    for sig in sigs {
        let raw = der::to_raw(&sig).expect("vector signature is strict DER");
        // Re-encoding the fixed form gives the same DER back.
        let mut rebuilt = Vec::new();
        for half in [&raw[..32], &raw[32..]] {
            let trimmed: Vec<u8> = half.iter().copied().skip_while(|&b| b == 0).collect();
            let mut int = if trimmed[0] & 0x80 != 0 {
                vec![0]
            } else {
                vec![]
            };
            int.extend(trimmed);
            rebuilt.push(0x02);
            rebuilt.push(int.len() as u8);
            rebuilt.extend(int);
        }
        let mut der_again = vec![0x30, rebuilt.len() as u8];
        der_again.extend(rebuilt);
        assert_eq!(der_again, sig);
    }
}

// ---- refusals ----------------------------------------------------------------------------

#[test]
fn hello_refusals_follow_section_6_4() {
    let good = bytes(&load()["signoff"]["hello"]);
    let mut v2 = good.clone();
    v2[1] = 2;
    assert_eq!(Hello::decode(&v2), Err(Error::Version));
    // A newer version is refused as a version even when its length differs.
    assert_eq!(Hello::decode(&v2[..50]), Err(Error::Version));
    assert_eq!(Hello::decode(&good[..99]), Err(Error::Truncated));
    let mut long = good.clone();
    long.push(0);
    assert_eq!(Hello::decode(&long), Err(Error::TrailingBytes));
    let mut intent = good.clone();
    intent[2] = 4;
    assert_eq!(Hello::decode(&intent), Err(Error::Range("intent")));
    assert_eq!(Hello::decode(&[]), Err(Error::Empty));
}

#[test]
fn sealed_messages_break_on_any_rule() {
    // Unknown types, on every channel and direction.
    assert_eq!(CtlC2s::decode(&[0x38]), Err(Error::UnknownType(0x38)));
    assert_eq!(PtrC2s::decode(&[0x30, 0, 0]), Err(Error::UnknownType(0x30)));
    assert_eq!(AuthC2s::decode(&[0x07]), Err(Error::UnknownType(0x07)));
    assert_eq!(AuthS2c::decode(&[0x10]), Err(Error::UnknownType(0x10)));
    assert_eq!(CtlS2c::decode(&[0x40]), Err(Error::UnknownType(0x40)));
    assert_eq!(CtlC2s::decode(&[]), Err(Error::Empty));
    // Wrong lengths.
    assert_eq!(CtlC2s::decode(&[0x37, 0]), Err(Error::TrailingBytes));
    assert_eq!(CtlC2s::decode(&[0x30, 0, 7, 1]), Err(Error::Truncated));
    // Fields out of range.
    assert_eq!(
        CtlC2s::decode(&[0x30, 0, 7, 1, 0x80]),
        Err(Error::Range("scancode"))
    );
    assert_eq!(
        CtlC2s::decode(&[0x30, 0, 7, 1, 0x00]),
        Err(Error::Range("scancode"))
    );
    assert_eq!(
        CtlC2s::decode(&[0x30, 0, 7, 4, 0x1e]),
        Err(Error::Range("key flags"))
    );
    assert_eq!(
        CtlC2s::decode(&[0x31, 0, 7, 5, 1, 0, 0, 0, 0]),
        Err(Error::Range("button"))
    );
    assert_eq!(
        CtlC2s::decode(&[0x33, 0, 7, 0, 10, 0, 0, 0, 0]),
        Err(Error::Range("contact"))
    );
    // Checkpoint 4.5: tile 0, 7 and 255, and extra bytes holding a path.
    for tile in [0u8, 7, 255] {
        assert_eq!(CtlC2s::decode(&[0x34, tile, 0]), Err(Error::Range("tile")));
    }
    let mut path = vec![0x34, 2, 0];
    path.extend_from_slice(b"C:\\Windows\\System32\\cmd.exe");
    assert_eq!(CtlC2s::decode(&path), Err(Error::TrailingBytes));
    assert_eq!(CtlC2s::decode(&[0x34, 2, 1]), Err(Error::Range("tile arg")));
    // A place past the end of the list is the session's business, not the decoder's.
    assert!(CtlC2s::decode(&[0x34, 5, 200]).is_ok());
    // TEXT: control characters, bad UTF-8, a length that disagrees with the body.
    assert_eq!(
        CtlC2s::decode(&[0x36, 0, 7, 0, 2, b'a', 0x1b]),
        Err(Error::Range("text"))
    );
    assert_eq!(
        CtlC2s::decode(&[0x36, 0, 7, 0, 1, 0x7f]),
        Err(Error::Range("text"))
    );
    assert_eq!(
        CtlC2s::decode(&[0x36, 0, 7, 0, 1, 0xff]),
        Err(Error::Range("text"))
    );
    assert_eq!(
        CtlC2s::decode(&[0x36, 0, 7, 0, 3, b'a']),
        Err(Error::Truncated)
    );
    assert_eq!(CtlC2s::decode(&[0x36, 0, 7, 0, 0]), Err(Error::Length));
    assert!(CtlC2s::decode(&[0x36, 0, 7, 0, 2, b'\t', b'\n']).is_ok());
    // Encoders refuse what decoders refuse.
    assert!(CtlC2s::Tile { tile: 7, arg: 0 }.encode().is_err());
    assert!(
        CtlC2s::Text {
            gen_: 1,
            text: "\u{7}".into()
        }
        .encode()
        .is_err()
    );
    assert!(
        CtlC2s::Text {
            gen_: 1,
            text: "x".repeat(4097)
        }
        .encode()
        .is_err()
    );
}

#[test]
fn lets_go_messages_are_the_ones_section_8_6_names() {
    let up = CtlC2s::Key {
        gen_: 1,
        down: false,
        extended: false,
        scancode: 0x1e,
    };
    let down = CtlC2s::Key {
        gen_: 1,
        down: true,
        extended: false,
        scancode: 0x1e,
    };
    assert!(up.lets_go());
    assert!(!down.lets_go());
    assert!(CtlC2s::Release.lets_go());
    let cancel = CtlC2s::Touch {
        gen_: 1,
        phase: TouchPhase::Cancelled,
        contact: 0,
        x: 0,
        y: 0,
    };
    assert!(cancel.lets_go());
    assert!(!CtlC2s::Tile { tile: 1, arg: 0 }.lets_go());
}
