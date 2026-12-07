//! The portable console: only a `yes` typed after the question counts, in time.

use std::io::{BufRead, Cursor, Read};
use std::sync::mpsc;
use std::time::Duration;

use hive_desktop_auth::devices::{Label, NodeId};
use hive_desktop_auth::enrol::PasskeyKind;
use hive_desktop_auth_console::{Confirm, Decision, LineConsole, Prompt};

fn prompt() -> Prompt {
    Prompt {
        device: "captains-ipad".into(),
        owner: "captain@example.com".into(),
        node: NodeId::new("nIpad").unwrap(),
        fingerprint: [0x4a; 10],
        passkey: PasskeyKind::New,
        label: Label::new("captains-ipad").unwrap(),
    }
}

/// Input that hands over lines when the test says so, and ends when it is dropped.
struct Typed(mpsc::Receiver<String>, Vec<u8>);

impl Read for Typed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(line) => self.1 = line.into_bytes(),
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.1.len());
        buf[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

fn typed() -> (mpsc::Sender<String>, impl BufRead + Send + 'static) {
    let (send, recv) = mpsc::channel();
    (send, std::io::BufReader::new(Typed(recv, Vec::new())))
}

const LONG: Duration = Duration::from_secs(5);

#[test]
fn yes_after_the_question_enrols() {
    let (keys, input) = typed();
    let mut out = Vec::new();
    {
        let mut console = LineConsole::new(input, &mut out);
        let asker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            keys.send("yes\r\n".into()).unwrap();
            keys
        });
        assert_eq!(console.confirm(&prompt(), LONG), Decision::Yes);
        drop(asker.join());
    }
    let shown = String::from_utf8(out).unwrap();
    assert!(shown.contains("4A4A-4A4A-4A4A-4A4A-4A4A"), "{shown}");
    assert!(shown.contains("Type yes"), "{shown}");
}

#[test]
fn anything_else_refuses() {
    for line in ["no\n", "YES\n", "yes please\n", "\n"] {
        let (keys, input) = typed();
        let mut console = LineConsole::new(input, Vec::new());
        let l = line.to_string();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            keys.send(l).unwrap();
            keys
        });
        assert_eq!(console.confirm(&prompt(), LONG), Decision::No, "{line:?}");
        drop(t.join());
    }
}

#[test]
fn typed_ahead_does_not_answer() {
    let (keys, input) = typed();
    let mut console = LineConsole::new(input, Vec::new());
    keys.send("yes\n".into()).unwrap();
    // Let the reader take the early line.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        console.confirm(&prompt(), Duration::from_millis(200)),
        Decision::TimedOut
    );
    drop(keys);
}

#[test]
fn silence_times_out_and_closed_input_refuses() {
    let (keys, input) = typed();
    let mut console = LineConsole::new(input, Vec::new());
    assert_eq!(
        console.confirm(&prompt(), Duration::from_millis(100)),
        Decision::TimedOut
    );
    drop(keys);
    let mut console = LineConsole::new(Cursor::new(Vec::new()), Vec::new());
    assert_eq!(console.confirm(&prompt(), LONG), Decision::No);
}
