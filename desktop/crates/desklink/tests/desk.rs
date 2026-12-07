//! The link against a stand-in desk on a real loopback websocket (protocol.md section 5.3).

use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use hive_desktop_desklink::{KeyProver, PATH, Report, run};
use tungstenite::Message;
use tungstenite::handshake::server::{Request, Response};

const KEY: [u8; 32] = [7; 32];
const DESK_NONCE: [u8; 32] = [9; 32];

/// How the stand-in desk behaves after the agent's hello.
#[derive(Clone, Copy)]
enum Desk {
    /// Acks rightly, sends one offer, waits for the reply.
    Good,
    /// Sends an ack made with another key.
    WrongAck,
    /// Sends an ok with an extra key.
    ExtraKey,
}

/// What the stand-in desk saw: the request's path, Host and Origin, the hello, the reply.
#[derive(Debug, Default)]
struct Seen {
    path: String,
    host: Option<String>,
    origin: Option<String>,
    proof_ok: bool,
    reply: Option<serde_json::Value>,
}

fn desk(mode: Desk) -> (std::net::SocketAddr, Arc<Mutex<Seen>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let out = seen.clone();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let check = |req: &Request, res: Response| {
            let mut s = seen.lock().unwrap();
            s.path = req.uri().path().to_string();
            let header = |n: &str| {
                req.headers()
                    .get(n)
                    .map(|v| v.to_str().unwrap().to_string())
            };
            s.host = header("host");
            s.origin = header("origin");
            Ok(res)
        };
        let mut ws = tungstenite::accept_hdr(stream, check).unwrap();
        let nonce = hex::encode(DESK_NONCE);
        ws.send(Message::text(format!(
            r#"{{"t":"challenge","nonce":"{nonce}"}}"#
        )))
        .unwrap();
        let hello: serde_json::Value =
            serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(hello["t"], "hello");
        assert_eq!(hello["v"], 1);
        let mut agent_nonce = [0u8; 32];
        hex::decode_to_slice(hello["nonce"].as_str().unwrap(), &mut agent_nonce).unwrap();
        let proof = hive_desktop_keys::link_proof(&KEY, &DESK_NONCE, &agent_nonce);
        seen.lock().unwrap().proof_ok = hello["proof"] == hex::encode(proof);
        let ack = match mode {
            Desk::WrongAck => hive_desktop_keys::link_ack(&[8; 32], &DESK_NONCE, &agent_nonce),
            _ => hive_desktop_keys::link_ack(&KEY, &DESK_NONCE, &agent_nonce),
        };
        let ok = match mode {
            Desk::ExtraKey => format!(r#"{{"t":"ok","ack":"{}","x":1}}"#, hex::encode(ack)),
            _ => format!(r#"{{"t":"ok","ack":"{}"}}"#, hex::encode(ack)),
        };
        ws.send(Message::text(ok)).unwrap();
        if matches!(mode, Desk::Good) {
            ws.send(Message::text(
                r#"{"t":"offer","id":"0123456789abcdef","sdp":"v=0 the offer"}"#,
            ))
            .unwrap();
        }
        // The reply, or the agent closing the link.
        if let Ok(Message::Text(t)) = ws.read() {
            seen.lock().unwrap().reply = Some(serde_json::from_str(t.as_str()).unwrap());
        }
    });
    (address, out)
}

/// Runs the link against `mode` until the first report of the link going down.
fn link(mode: Desk) -> (Vec<Report>, Vec<String>, Seen) {
    let (address, seen) = desk(mode);
    let reports = Arc::new(Mutex::new(Vec::new()));
    let offers = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let (r, o, s) = (reports.clone(), offers.clone(), stop.clone());
    let worker = thread::spawn(move || {
        run(
            address,
            KeyProver::new(KEY),
            |sdp| {
                o.lock().unwrap().push(sdp.to_string());
                Ok("v=0 the answer".to_string())
            },
            |report| {
                if matches!(report, Report::Down(_)) {
                    s.store(true, Ordering::Relaxed);
                }
                r.lock().unwrap().push(report);
            },
            || s.load(Ordering::Relaxed),
        );
    });
    for _ in 0..100 {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    stop.store(true, Ordering::Relaxed);
    worker.join().unwrap();
    let reports = reports.lock().unwrap().clone();
    let offers = offers.lock().unwrap().clone();
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    (reports, offers, seen)
}

#[test]
fn a_good_desk_gets_a_proof_then_an_answer() {
    let (reports, offers, seen) = link(Desk::Good);
    assert_eq!(seen.path, PATH);
    assert!(seen.host.unwrap().starts_with("127.0.0.1:"));
    assert_eq!(
        seen.origin, None,
        "a browser sends Origin; the agent never does"
    );
    assert!(seen.proof_ok);
    assert_eq!(reports[0], Report::Up);
    assert_eq!(offers, vec!["v=0 the offer".to_string()]);
    let reply = seen.reply.unwrap();
    assert_eq!(
        reply,
        serde_json::json!({"t": "answer", "id": "0123456789abcdef", "sdp": "v=0 the answer"})
    );
}

#[test]
fn a_wrong_ack_closes_the_link() {
    let (reports, offers, seen) = link(Desk::WrongAck);
    assert!(seen.proof_ok);
    assert!(!reports.contains(&Report::Up), "{reports:?}");
    assert!(
        matches!(&reports[0], Report::Down(why) if why.contains("ack")),
        "{reports:?}"
    );
    assert!(offers.is_empty());
    assert!(seen.reply.is_none());
}

#[test]
fn an_extra_key_closes_the_link() {
    let (reports, _, seen) = link(Desk::ExtraKey);
    assert!(!reports.contains(&Report::Up));
    assert!(
        matches!(&reports[0], Report::Down(why) if why.contains("malformed")),
        "{reports:?}"
    );
    assert!(seen.reply.is_none());
}
