//! The command line (protocol.md section 10.2) and the raised console's conversations with
//! the supervisor. Portable: the Windows layer gives it the pipe, the keyboard and the
//! screen, and the tests give it fakes.

use std::io::{BufRead, Write};

use hive_desktop_audit::utc;
use hive_desktop_pipe::console::{EnrolState, Outcome, Reply, Request};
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
    /// `session-helper`: started by the supervisor only.
    SessionHelper,
    /// `net-helper`: started by the supervisor only.
    NetHelper,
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
        ["session-helper"] => Command::SessionHelper,
        ["net-helper"] => Command::NetHelper,
        _ => return Err(USAGE),
    })
}

/// The supervisor's end of the raised console's pipe.
pub trait Link {
    /// Sends one request and reads its reply.
    fn ask(&mut self, request: Request) -> Result<Reply, String>;
}

/// The raised console's side of one command: talks to the supervisor through `link`,
/// reads the captain's answer from `input`, writes to `out`, and calls `wait` between
/// polls. Returns the process's exit code.
pub fn console(
    command: Command,
    link: &mut impl Link,
    input: &mut impl BufRead,
    out: &mut impl Write,
    wait: &mut impl FnMut(),
) -> i32 {
    match run(command, link, input, out, wait) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(out, "hive-desktop: {e}");
            1
        }
    }
}

fn run(
    command: Command,
    link: &mut impl Link,
    input: &mut impl BufRead,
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
        Command::Enrol => enrol(link, input, out, wait),
        _ => Err("not a console command".into()),
    }
}

/// Opens enrolment, waits for a device, shows what the captain must check, and asks him.
fn enrol(
    link: &mut impl Link,
    input: &mut impl BufRead,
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
                w(out, &format!("Device:       {}", p.name))?;
                w(out, &format!("Owner:        {}", p.owner))?;
                w(out, &format!("Label:        {}", p.label))?;
                w(
                    out,
                    &format!(
                        "Passkey:      {} ({})",
                        fingerprint_text(&p.fingerprint),
                        if p.new_passkey {
                            "a new passkey"
                        } else {
                            "a passkey already enrolled"
                        }
                    ),
                )?;
                w(
                    out,
                    "The device shows the same passkey code. Check that they match.",
                )?;
                write!(
                    out,
                    "Type yes to enrol this device, anything else to refuse: "
                )
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())?;
                let mut line = String::new();
                input.read_line(&mut line).map_err(|e| e.to_string())?;
                let yes = line.trim() == "yes";
                match link.ask(Request::EnrolAnswer(yes))? {
                    Reply::Outcome(Outcome::Done) => {}
                    _ => {
                        w(out, "Too late: the enrolment had already ended.")?;
                        return Ok(1);
                    }
                }
            }
            EnrolState::Pending(_) => wait(),
            EnrolState::Ended(true) => {
                w(out, "The device is enrolled.")?;
                return Ok(0);
            }
            EnrolState::Ended(false) => {
                w(out, "Nothing was enrolled.")?;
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

    fn talk(command: Command, replies: Vec<Reply>, typed: &str) -> (i32, Vec<Request>, String) {
        let mut link = Script {
            replies: replies.into(),
            asked: Vec::new(),
        };
        let mut out = Vec::new();
        let code = console(
            command,
            &mut link,
            &mut typed.as_bytes(),
            &mut out,
            &mut || {},
        );
        (code, link.asked, String::from_utf8(out).unwrap())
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
        assert_eq!(p("session-helper"), Ok(Command::SessionHelper));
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

    fn pending() -> Reply {
        Reply::Enrol(EnrolState::Pending(Pending {
            name: "phone.tail1234.ts.net".into(),
            owner: "captain@example.com".into(),
            fingerprint: [1; 10],
            label: "phone".into(),
            new_passkey: true,
        }))
    }

    #[test]
    fn enrolment_shows_the_fingerprint_and_takes_only_yes() {
        let replies = vec![
            Reply::Outcome(Outcome::Done),
            Reply::Enrol(EnrolState::Waiting),
            pending(),
            Reply::Outcome(Outcome::Done),
            Reply::Enrol(EnrolState::Ended(true)),
        ];
        let (code, asked, text) = talk(Command::Enrol, replies.clone(), "yes\n");
        assert_eq!(code, 0);
        assert!(asked.contains(&Request::EnrolAnswer(true)));
        assert!(text.contains(&fingerprint_text(&[1; 10])));
        assert!(text.contains("phone.tail1234.ts.net"));
        let (_, asked, _) = talk(Command::Enrol, replies, "Yes please\n");
        assert!(asked.contains(&Request::EnrolAnswer(false)));
    }

    #[test]
    fn a_late_answer_is_reported() {
        let replies = vec![
            Reply::Outcome(Outcome::Done),
            pending(),
            Reply::Outcome(Outcome::State),
        ];
        let (code, _, text) = talk(Command::Enrol, replies, "yes\n");
        assert_eq!(code, 1);
        assert!(text.contains("Too late"));
        let (code, _, text) = talk(Command::Enrol, vec![Reply::Outcome(Outcome::State)], "");
        assert_eq!(code, 1);
        assert!(text.contains("at this PC"));
        assert!(text.contains("idle"));
    }
}
