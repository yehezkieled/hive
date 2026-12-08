//! The portable console: only the code of the question, typed after it and in time,
//! counts.

use std::io::{Cursor, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use hive_desktop_auth::devices::{Label, ListError, NodeId};
use hive_desktop_auth::enrol::PasskeyKind;
use hive_desktop_auth_console::{Confirm, ConfirmCode, Decision, LineConsole, Prompt};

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

/// Input that hands over what the test types when the test says so, and ends when the
/// keyboard is dropped. Each time the console's reader has taken everything typed and
/// waits for more, it says so on `waiting`.
struct Typed {
    keys: Receiver<String>,
    waiting: Sender<()>,
    held: Vec<u8>,
}

impl Read for Typed {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.held.is_empty() {
            let _ = self.waiting.send(());
            match self.keys.recv() {
                Ok(text) => self.held = text.into_bytes(),
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.held.len());
        buf[..n].copy_from_slice(&self.held[..n]);
        self.held.drain(..n);
        Ok(n)
    }
}

/// The captain's end of the console: its keyboard and what it has shown him.
struct Captain {
    keys: Sender<String>,
    waiting: Receiver<()>,
    shown: Receiver<Vec<u8>>,
    seen: String,
}

/// The console's output, handed to the captain as it is written.
struct Screen(Sender<Vec<u8>>);

impl Write for Screen {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const LONG: Duration = Duration::from_secs(30);

impl Captain {
    /// Types `text`, and returns once the console's reader has taken all of it.
    fn types(&self, text: &str) {
        self.keys.send(text.into()).unwrap();
        self.waiting.recv_timeout(LONG).expect("the reader reads");
    }

    /// Reads the screen until the next question is open, and returns its code.
    fn reads_the_code(&mut self) -> String {
        let from = self.seen.len();
        while !self.seen[from..].ends_with("> ") {
            let more = self.shown.recv_timeout(LONG).expect("a question is shown");
            self.seen.push_str(std::str::from_utf8(&more).unwrap());
        }
        let question = &self.seen[from..];
        let code = question
            .lines()
            .find_map(|line| line.strip_prefix("Type "))
            .and_then(|rest| rest.split(' ').next())
            .expect("the question names its code");
        assert_eq!(code.len(), ConfirmCode::LEN, "{question}");
        code.to_string()
    }
}

fn open() -> (LineConsole<Screen>, Captain) {
    let (keys, typed) = mpsc::channel();
    let (waiting_send, waiting) = mpsc::channel();
    let (screen, shown) = mpsc::channel();
    let input = std::io::BufReader::new(Typed {
        keys: typed,
        waiting: waiting_send,
        held: Vec::new(),
    });
    let console = LineConsole::new(input, Screen(screen));
    let captain = Captain {
        keys,
        waiting,
        shown,
        seen: String::new(),
    };
    // The reader is up and waiting for the first key.
    captain
        .waiting
        .recv_timeout(LONG)
        .expect("the reader starts");
    (console, captain)
}

/// Asks once while the captain, on his own thread, does `answer` with the question's code.
fn ask(
    console: &mut LineConsole<Screen>,
    captain: Captain,
    within: Duration,
    answer: impl FnOnce(&Captain, &str) + Send + 'static,
) -> (Decision, Captain) {
    let at_the_keys = std::thread::spawn(move || {
        let mut captain = captain;
        let code = captain.reads_the_code();
        answer(&captain, &code);
        captain
    });
    let decision = console.confirm(&prompt(), within);
    (decision, at_the_keys.join().unwrap())
}

#[test]
fn the_code_typed_after_the_question_enrols() {
    for end in ["\n", "\r\n"] {
        let (mut console, captain) = open();
        let (decision, captain) = ask(&mut console, captain, LONG, move |captain, code| {
            captain.types(&format!("{code}{end}"));
        });
        assert_eq!(decision, Decision::Yes, "{end:?}");
        assert!(captain.seen.contains("4A4A-4A4A-4A4A-4A4A-4A4A"));
    }
}

#[test]
fn anything_else_refuses() {
    for line in [
        "no\n",
        "yes\n",
        "yes\r\n",
        "\n",
        "{code} please\n",
        " {code}\n",
    ] {
        let (mut console, captain) = open();
        let (decision, _captain) = ask(&mut console, captain, LONG, move |captain, code| {
            let line = line.replace("{code}", code);
            captain.types(&line);
        });
        assert_eq!(decision, Decision::No, "{line:?}");
    }
    // The code in another case is not the code.
    let (mut console, captain) = open();
    let (decision, _captain) = ask(&mut console, captain, LONG, |captain, code| {
        captain.types(&format!("{}\n", code.to_lowercase()));
    });
    assert_eq!(decision, Decision::No);
}

#[test]
fn a_whole_line_typed_ahead_does_not_answer() {
    let (mut console, captain) = open();
    captain.types("yes\n");
    // The early line is thrown away, not taken as a refusal: the question is still open
    // for its code.
    let (decision, _captain) = ask(&mut console, captain, LONG, |captain, code| {
        captain.types(&format!("{code}\n"));
    });
    assert_eq!(decision, Decision::Yes);

    let (mut console, captain) = open();
    captain.types("yes\n");
    let (decision, captain) = ask(&mut console, captain, Duration::from_millis(200), |_, _| {});
    assert_eq!(decision, Decision::TimedOut);
    drop(captain);
}

#[test]
fn a_partial_line_typed_ahead_does_not_answer() {
    // `yes` with no Enter before the question, Enter after it.
    let (mut console, captain) = open();
    captain.types("yes");
    let (decision, _captain) = ask(&mut console, captain, LONG, |captain, _| {
        captain.types("\n");
    });
    assert_eq!(decision, Decision::No);

    // Keys before the question spoil even the right code typed after it.
    let (mut console, captain) = open();
    captain.types("ye");
    let (decision, _captain) = ask(&mut console, captain, LONG, |captain, code| {
        captain.types(&format!("{code}\n"));
    });
    assert_eq!(decision, Decision::No);
}

#[test]
fn a_stale_code_does_not_answer_the_next_question() {
    let (mut console, captain) = open();
    let (first_code_send, first_code) = mpsc::channel();
    let (decision, captain) = ask(&mut console, captain, LONG, move |captain, code| {
        first_code_send.send(code.to_string()).unwrap();
        captain.types("no\n");
    });
    assert_eq!(decision, Decision::No);
    let stale = first_code.recv().unwrap();
    let (decision, _captain) = ask(&mut console, captain, LONG, move |captain, code| {
        assert_ne!(code, stale, "each question draws its own code");
        captain.types(&format!("{stale}\n"));
    });
    assert_eq!(decision, Decision::No);
}

#[test]
fn silence_times_out_and_closed_input_refuses() {
    let (mut console, captain) = open();
    let (decision, captain) = ask(&mut console, captain, Duration::from_millis(100), |_, _| {});
    assert_eq!(decision, Decision::TimedOut);
    drop(captain);

    let mut console = LineConsole::new(Cursor::new(Vec::new()), Vec::new());
    assert_eq!(console.confirm(&prompt(), LONG), Decision::No);
}

/// What the console shows from now on, until it has shown `until`.
fn shown_until(captain: &mut Captain, until: &str) -> String {
    let from = captain.seen.len();
    while !captain.seen[from..].contains(until) {
        let more = captain.shown.recv_timeout(LONG).expect("more is shown");
        captain.seen.push_str(std::str::from_utf8(&more).unwrap());
    }
    captain.seen[from..].to_string()
}

#[test]
fn enrolled_is_said_only_once_the_device_is_stored() {
    let (mut console, captain) = open();
    let (decision, mut captain) = ask(&mut console, captain, LONG, |captain, code| {
        captain.types(&format!("{code}\n"));
    });
    assert_eq!(decision, Decision::Yes);
    let answered = shown_until(&mut captain, "Code accepted; storing the device.\n");
    assert!(!answered.contains("Enrolled"), "{answered}");
    assert!(!captain.seen.contains("Enrolled"), "{}", captain.seen);

    console.report(Ok::<(), ListError>(()));
    assert_eq!(shown_until(&mut captain, "\n"), "Enrolled.\n");
}

#[test]
fn a_store_that_failed_is_reported_as_not_enrolled() {
    let (mut console, captain) = open();
    let (decision, mut captain) = ask(&mut console, captain, LONG, |captain, code| {
        captain.types(&format!("{code}\n"));
    });
    assert_eq!(decision, Decision::Yes);
    shown_until(&mut captain, "storing the device.\n");

    console.report(Err(ListError::Full));
    assert_eq!(
        shown_until(&mut captain, "\n"),
        "Not enrolled: 8 passkeys are enrolled already.\n"
    );

    let write = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied\r\nEnrolled");
    console.report(Err(write));
    let failed = shown_until(&mut captain, "\n");
    assert!(failed.starts_with("Not enrolled: denied"), "{failed}");
    assert_eq!(failed.lines().count(), 1, "{failed}");
    assert!(!captain.seen.contains("\nEnrolled."), "{}", captain.seen);
}

#[test]
fn a_code_drawn_elsewhere_is_shown_and_the_line_after_it_returned() {
    let code = ConfirmCode::draw().unwrap();
    let shown = code.as_str().to_string();

    let (mut console, captain) = open();
    captain.types("yes\n");
    captain.types("ye");
    let at_the_keys = std::thread::spawn(move || {
        let mut captain = captain;
        assert_eq!(captain.reads_the_code(), shown);
        captain.types(&format!("{shown}\n"));
        captain
    });
    let typed = console.ask_with_code(&prompt(), &code, LONG);
    let _captain = at_the_keys.join().unwrap();
    // The whole line typed ahead is gone; the partial one spoils the line it starts.
    assert_eq!(typed, Ok(format!("ye{}\n", code.as_str())));

    let (mut console, captain) = open();
    assert_eq!(
        console.ask_with_code(&prompt(), &code, Duration::from_millis(100)),
        Err(Decision::TimedOut)
    );
    drop(captain);
    let mut console = LineConsole::new(Cursor::new(Vec::new()), Vec::new());
    assert_eq!(
        console.ask_with_code(&prompt(), &code, LONG),
        Err(Decision::No)
    );
}
