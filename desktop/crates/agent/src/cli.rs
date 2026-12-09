//! The command line (protocol.md section 10.2) and the raised console's conversations with
//! the supervisor. Portable: the Windows layer gives it the pipe, the keyboard and the
//! screen, and the tests give it fakes.

use std::io::Write;
use std::time::Duration;

use hive_desktop_audit::utc;
use hive_desktop_auth::devices::{Label, NodeId};
use hive_desktop_auth::enrol::PasskeyKind;
use hive_desktop_auth::rules::limits::CONSOLE_ANSWER;
use hive_desktop_auth_console::{ConfirmCode, Decision, Prompt};
use hive_desktop_pipe::console::{EnrolState, Outcome, Pending, Reply, Request};
use hive_desktop_wire::signoff::fingerprint_text;

/// What `hive-desktop.exe` was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// `version`: prints the version.
    Version,
    /// `status`: prints the status file.
    Status,
    /// `enrol`: opens enrolment and asks the captain at the end.
    Enrol,
    /// `devices`: lists the enrolled devices.
    Devices,
    /// `revoke <n>`: removes device *n*.
    Revoke(u16),
    /// `off`: the local break-glass.
    Off,
    /// `on`: back from `off` to `idle`.
    On,
    /// `service`: started by Windows' service control manager only.
    Service,
    /// `session-helper [--media <video> <feedback>]`: started by the supervisor only,
    /// with the handle values of its media pipe (section 10.4).
    SessionHelper {
        /// The end it writes `VIDEO` and `RATES` to and the end it reads `FEEDBACK` from.
        media: Option<(u64, u64)>,
    },
}

/// The usage text.
pub const USAGE: &str =
    "usage: hive-desktop.exe version | status | enrol | devices | revoke <n> | off | on";

/// Reads the arguments after the program's name.
pub fn parse(args: &[String]) -> Result<Command, &'static str> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok(match words[..] {
        ["version"] => Command::Version,
        ["status"] => Command::Status,
        ["enrol"] => Command::Enrol,
        ["devices"] => Command::Devices,
        ["revoke", n] => match n.parse::<u16>() {
            Ok(n) if n >= 1 => Command::Revoke(n),
            _ => return Err(USAGE),
        },
        ["off"] => Command::Off,
        ["on"] => Command::On,
        ["service"] => Command::Service,
        ["session-helper"] => Command::SessionHelper { media: None },
        ["session-helper", "--media", video, feedback] => match (video.parse(), feedback.parse()) {
            (Ok(v), Ok(f)) if v != 0 && f != 0 && v != f => Command::SessionHelper {
                media: Some((v, f)),
            },
            _ => return Err(USAGE),
        },
        _ => return Err(USAGE),
    })
}

/// The supervisor's end of the raised console's pipe.
pub trait Link {
    /// Sends one request and reads its reply.
    fn ask(&mut self, request: Request) -> Result<Reply, String>;
}

/// The console at the PC that asks the captain an enrolment question
/// (`hive-desktop-auth-console`): it shows the question with the supervisor's code and
/// returns the one line typed after it, never one typed before.
pub trait Captain {
    /// Shows `prompt` and `code`, and returns the line typed after them, or why there is
    /// none ([`Decision::TimedOut`] after `within`).
    fn ask(
        &mut self,
        prompt: &Prompt,
        code: &ConfirmCode,
        within: Duration,
    ) -> Result<String, Decision>;
    /// Says how the enrolment went, once the supervisor has said.
    fn report(&mut self, stored: Result<(), &str>);
}

/// The raised console's side of one command: talks to the supervisor through `link`,
/// opens the captain's console with `captain` (for `enrol` only, before enrolment
/// opens), writes to `out`, and calls `wait` between polls. Returns the process's exit
/// code.
pub fn console<C: Captain>(
    command: Command,
    link: &mut impl Link,
    captain: impl FnOnce() -> Result<C, String>,
    out: &mut impl Write,
    wait: &mut impl FnMut(),
) -> i32 {
    match run(command, link, captain, out, wait) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(out, "hive-desktop: {e}");
            1
        }
    }
}

fn run<C: Captain>(
    command: Command,
    link: &mut impl Link,
    captain: impl FnOnce() -> Result<C, String>,
    out: &mut impl Write,
    wait: &mut impl FnMut(),
) -> Result<i32, String> {
    let w = |out: &mut dyn Write, text: &str| writeln!(out, "{text}").map_err(|e| e.to_string());
    let outcome = |reply: Reply| match reply {
        Reply::Outcome(o) => Ok(o),
        other => Err(format!("unexpected reply {other:?}")),
    };
    match command {
        Command::Off => {
            let (text, code) = match outcome(link.ask(Request::Off)?)? {
                Outcome::Done => (
                    "The agent is off: any session has ended and the PC is locked. \
                     Only `hive-desktop.exe on`, raised at this PC, turns it back on.",
                    0,
                ),
                Outcome::Already => ("The agent is already off.", 0),
                Outcome::State => ("Off is accepted only from a raised console at this PC.", 1),
                Outcome::NoSuch | Outcome::Failed => (
                    "The off marker could not be stored; the agent is unchanged.",
                    1,
                ),
            };
            w(out, text)?;
            Ok(code)
        }
        Command::On => {
            let (text, code) = match outcome(link.ask(Request::On)?)? {
                Outcome::Done => (
                    "The agent is on and idle. It arms only when the desk asks.",
                    0,
                ),
                Outcome::Already => ("The agent is not off.", 0),
                Outcome::State => ("On is accepted only from a raised console at this PC.", 1),
                Outcome::NoSuch | Outcome::Failed => (
                    "The off marker could not be cleared; the agent stays off.",
                    1,
                ),
            };
            w(out, text)?;
            Ok(code)
        }
        Command::Devices => {
            let Reply::Devices(rows) = link.ask(Request::Devices)? else {
                return Err("unexpected reply".into());
            };
            if rows.is_empty() {
                w(
                    out,
                    "No device is enrolled. `hive-desktop.exe enrol` adds one.",
                )?;
            }
            for (n, row) in rows.iter().enumerate() {
                let day = utc(row.enrolled_s);
                let day = day.get(..10).unwrap_or(&day);
                w(
                    out,
                    &format!(
                        "{}. {}  enrolled {}  passkey {}",
                        n + 1,
                        row.label,
                        day,
                        fingerprint_text(&row.fingerprint)
                    ),
                )?;
            }
            Ok(0)
        }
        Command::Revoke(n) => {
            let (text, code) = match outcome(link.ask(Request::Revoke(n))?)? {
                Outcome::Done => (
                    format!("Device {n} is removed; a session on it has ended and the PC locked."),
                    0,
                ),
                Outcome::NoSuch => (
                    format!("There is no device {n}; see `hive-desktop.exe devices`."),
                    1,
                ),
                _ => (
                    "The device list could not be stored; nothing changed.".to_string(),
                    1,
                ),
            };
            w(out, &text)?;
            Ok(code)
        }
        Command::Enrol => enrol(link, &mut captain()?, out, wait),
        _ => Err("not a console command".into()),
    }
}

/// The question as the captain's console shows it, if the supervisor's details make one.
fn prompt(p: &Pending) -> Option<Prompt> {
    Some(Prompt {
        device: p.name.clone(),
        owner: p.owner.clone(),
        node: NodeId::new(&p.node).ok()?,
        fingerprint: p.fingerprint,
        passkey: if p.new_passkey {
            PasskeyKind::New
        } else {
            PasskeyKind::Existing(Vec::new())
        },
        label: Label::new(&p.label).ok()?,
    })
}

/// Opens enrolment, waits for a device, and asks the captain to type back the code the
/// supervisor drew for the question; the supervisor judges the answer.
fn enrol(
    link: &mut impl Link,
    captain: &mut impl Captain,
    out: &mut impl Write,
    wait: &mut impl FnMut(),
) -> Result<i32, String> {
    let w = |out: &mut dyn Write, text: &str| writeln!(out, "{text}").map_err(|e| e.to_string());
    match link.ask(Request::Enrol)? {
        Reply::Outcome(Outcome::Done) => {}
        Reply::Outcome(Outcome::State) => {
            w(
                out,
                "Enrolment opens only from a raised console at this PC, while the agent \
                 is idle with no session.",
            )?;
            return Ok(1);
        }
        _ => {
            w(
                out,
                "Enrolment could not open; `hive-desktop.exe status` shows why.",
            )?;
            return Ok(1);
        }
    }
    w(
        out,
        "Enrolment is open for 10 minutes. On the device, open the desk's Desktop tab \
         and choose Enrol.",
    )?;
    let mut answered = false;
    loop {
        let Reply::Enrol(state) = link.ask(Request::EnrolPoll)? else {
            return Err("unexpected reply".into());
        };
        match state {
            EnrolState::Waiting => wait(),
            EnrolState::Pending(p) if !answered => {
                answered = true;
                w(out, "")?;
                let typed = match (prompt(&p), ConfirmCode::parse(&p.code)) {
                    (Some(prompt), Some(code)) => captain.ask(&prompt, &code, CONSOLE_ANSWER),
                    _ => {
                        w(out, "The supervisor's question could not be shown.")?;
                        Err(Decision::No)
                    }
                };
                let typed = match typed {
                    Ok(line) => line
                        .strip_suffix("\r\n")
                        .or_else(|| line.strip_suffix('\n'))
                        .or_else(|| line.strip_suffix('\r'))
                        .unwrap_or(&line)
                        .to_string(),
                    Err(Decision::TimedOut) => {
                        w(out, "")?;
                        w(out, "No answer in time.")?;
                        String::new()
                    }
                    Err(_) => String::new(),
                };
                match link.ask(Request::EnrolAnswer(typed))? {
                    Reply::Outcome(Outcome::Done) => {}
                    _ => {
                        w(out, "Too late: the enrolment had already ended.")?;
                        return Ok(1);
                    }
                }
            }
            EnrolState::Pending(_) => wait(),
            EnrolState::Ended(true) => {
                captain.report(Ok(()));
                return Ok(0);
            }
            EnrolState::Ended(false) => {
                if answered {
                    captain.report(Err(
                        "the code shown was not typed back in time, or the device could not \
                         be stored",
                    ));
                } else {
                    w(out, "Nothing was enrolled.")?;
                }
                return Ok(1);
            }
            EnrolState::Closed => {
                w(out, "Enrolment has closed.")?;
                return Ok(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use hive_desktop_pipe::console::{DeviceRow, Pending};

    use super::*;

    struct Script {
        replies: VecDeque<Reply>,
        asked: Vec<Request>,
    }

    impl Link for Script {
        fn ask(&mut self, request: Request) -> Result<Reply, String> {
            self.asked.push(request);
            self.replies.pop_front().ok_or_else(|| "pipe closed".into())
        }
    }

    /// The captain's console: what it was asked and said, and what he types.
    struct Keys {
        typed: Result<String, Decision>,
        asked: Vec<(Prompt, String)>,
        said: Vec<Result<(), String>>,
    }

    impl Captain for &mut Keys {
        fn ask(
            &mut self,
            prompt: &Prompt,
            code: &ConfirmCode,
            within: Duration,
        ) -> Result<String, Decision> {
            assert_eq!(within, CONSOLE_ANSWER);
            self.asked.push((prompt.clone(), code.as_str().to_string()));
            self.typed.clone()
        }

        fn report(&mut self, stored: Result<(), &str>) {
            self.said.push(stored.map_err(str::to_string));
        }
    }

    fn talk_typing(
        command: Command,
        replies: Vec<Reply>,
        typed: Result<String, Decision>,
    ) -> (i32, Vec<Request>, String, Keys) {
        let mut link = Script {
            replies: replies.into(),
            asked: Vec::new(),
        };
        let mut keys = Keys {
            typed,
            asked: Vec::new(),
            said: Vec::new(),
        };
        let mut out = Vec::new();
        let code = console(command, &mut link, || Ok(&mut keys), &mut out, &mut || {});
        (code, link.asked, String::from_utf8(out).unwrap(), keys)
    }

    fn talk(command: Command, replies: Vec<Reply>, typed: &str) -> (i32, Vec<Request>, String) {
        let (code, asked, text, _) = talk_typing(command, replies, Ok(typed.to_string()));
        (code, asked, text)
    }

    #[test]
    fn the_command_line_is_read_strictly() {
        let p = |s: &str| parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
        assert_eq!(p("off"), Ok(Command::Off));
        assert_eq!(p("revoke 2"), Ok(Command::Revoke(2)));
        assert_eq!(p("revoke 0"), Err(USAGE));
        assert_eq!(p("revoke x"), Err(USAGE));
        assert_eq!(p("off now"), Err(USAGE));
        assert_eq!(p(""), Err(USAGE));
        assert_eq!(
            p("session-helper"),
            Ok(Command::SessionHelper { media: None })
        );
        assert_eq!(
            p("session-helper --media 1204 1208"),
            Ok(Command::SessionHelper {
                media: Some((1204, 1208))
            })
        );
        assert_eq!(p("session-helper --media 12 12"), Err(USAGE));
        assert_eq!(p("session-helper --media 0 12"), Err(USAGE));
        assert_eq!(p("session-helper --media 12"), Err(USAGE));
        // The net helper is its own program (10.8).
        assert_eq!(p("net-helper"), Err(USAGE));
    }

    #[test]
    fn off_and_on_say_what_happened() {
        let (code, asked, text) = talk(Command::Off, vec![Reply::Outcome(Outcome::Done)], "");
        assert_eq!((code, asked), (0, vec![Request::Off]));
        assert!(text.contains("PC is locked"));
        let (code, _, text) = talk(Command::On, vec![Reply::Outcome(Outcome::State)], "");
        assert_eq!(code, 1);
        assert!(text.contains("at this PC"));
        let (code, _, text) = talk(Command::Off, vec![Reply::Outcome(Outcome::State)], "");
        assert_eq!(code, 1);
        assert!(text.contains("at this PC"));
        let (code, _, text) = talk(Command::Off, vec![Reply::Outcome(Outcome::Failed)], "");
        assert_eq!(code, 1);
        assert!(text.contains("could not be stored"));
        let (code, _, text) = talk(Command::Off, vec![], "");
        assert_eq!(code, 1);
        assert!(text.contains("pipe closed"));
    }

    #[test]
    fn devices_are_listed_with_their_passkey_codes() {
        let rows = vec![DeviceRow {
            label: "iPad".into(),
            enrolled_s: 1_796_600_000,
            fingerprint: [0xAB; 10],
        }];
        let (code, _, text) = talk(Command::Devices, vec![Reply::Devices(rows)], "");
        assert_eq!(code, 0);
        assert!(text.starts_with("1. iPad  enrolled 2026-"), "{text}");
        assert!(text.contains(&fingerprint_text(&[0xAB; 10])));
    }

    const CODE: &str = "K7M2QX";

    fn pending() -> Reply {
        Reply::Enrol(EnrolState::Pending(Pending {
            name: "phone.tail1234.ts.net".into(),
            owner: "captain@example.com".into(),
            node: "nPhoneCNTRL".into(),
            fingerprint: [1; 10],
            label: "phone".into(),
            new_passkey: true,
            code: CODE.into(),
        }))
    }

    fn enrolment(ended: bool) -> Vec<Reply> {
        vec![
            Reply::Outcome(Outcome::Done),
            Reply::Enrol(EnrolState::Waiting),
            pending(),
            Reply::Outcome(Outcome::Done),
            Reply::Enrol(EnrolState::Ended(ended)),
        ]
    }

    #[test]
    fn enrolment_shows_the_supervisors_code_and_sends_the_line_typed() {
        for end in ["\n", "\r\n", "\r", ""] {
            let (code, asked, _, keys) =
                talk_typing(Command::Enrol, enrolment(true), Ok(format!("{CODE}{end}")));
            assert_eq!(code, 0);
            assert!(
                asked.contains(&Request::EnrolAnswer(CODE.into())),
                "{end:?}"
            );
            let [(prompt, shown)] = &keys.asked[..] else {
                panic!("{:?}", keys.asked)
            };
            assert_eq!(shown, CODE);
            assert_eq!(prompt.device, "phone.tail1234.ts.net");
            assert_eq!(prompt.fingerprint, [1; 10]);
            assert_eq!(prompt.passkey, PasskeyKind::New);
            // "Enrolled" is said only on the supervisor's word that the device is stored.
            assert_eq!(keys.said, [Ok(())]);
        }
        // Anything else is sent as typed, for the supervisor to refuse.
        let (code, asked, _, keys) =
            talk_typing(Command::Enrol, enrolment(false), Ok("yes\n".into()));
        assert_eq!(code, 1);
        assert!(asked.contains(&Request::EnrolAnswer("yes".into())));
        assert!(matches!(keys.said[..], [Err(_)]));
    }

    #[test]
    fn no_answer_sends_an_empty_one_and_a_bad_question_is_not_asked() {
        for why in [Decision::TimedOut, Decision::No] {
            let (code, asked, _, _) = talk_typing(Command::Enrol, enrolment(false), Err(why));
            assert_eq!(code, 1);
            assert!(
                asked.contains(&Request::EnrolAnswer(String::new())),
                "{why:?}"
            );
        }
        let Reply::Enrol(EnrolState::Pending(mut p)) = pending() else {
            panic!()
        };
        p.code = "yes".into();
        let mut replies = enrolment(false);
        replies[2] = Reply::Enrol(EnrolState::Pending(p));
        let (code, asked, text, keys) =
            talk_typing(Command::Enrol, replies, Ok(format!("{CODE}\n")));
        assert_eq!(code, 1);
        assert!(keys.asked.is_empty());
        assert!(asked.contains(&Request::EnrolAnswer(String::new())));
        assert!(text.contains("could not be shown"), "{text}");
    }

    #[test]
    fn a_console_that_cannot_ask_opens_nothing() {
        let mut link = Script {
            replies: VecDeque::new(),
            asked: Vec::new(),
        };
        let mut out = Vec::new();
        let code = console(
            Command::Enrol,
            &mut link,
            || Err::<&mut Keys, _>("the answer must be typed at the console, not piped in".into()),
            &mut out,
            &mut || {},
        );
        assert_eq!(code, 1);
        assert!(link.asked.is_empty());
        assert!(String::from_utf8(out).unwrap().contains("not piped in"));
    }

    #[test]
    fn a_late_answer_is_reported() {
        let replies = vec![
            Reply::Outcome(Outcome::Done),
            pending(),
            Reply::Outcome(Outcome::State),
        ];
        let (code, _, text) = talk(Command::Enrol, replies, "K7M2QX\n");
        assert_eq!(code, 1);
        assert!(text.contains("Too late"));
        let (code, _, text) = talk(Command::Enrol, vec![Reply::Outcome(Outcome::State)], "");
        assert_eq!(code, 1);
        assert!(text.contains("at this PC"));
        assert!(text.contains("idle"));
    }
}
