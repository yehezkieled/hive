use super::*;
use hive_desktop_pipe::session::App;
use hive_desktop_wire::msg::EndReason;

#[derive(Debug, PartialEq)]
enum Did {
    Op(Op),
    Lock,
    Wake,
    Launch(String),
    Front(String),
    Sas,
    Picture(bool),
    Path(u8),
    Send(FromSession),
}

#[derive(Default)]
struct Fake {
    did: Vec<Did>,
    launch_fails: bool,
    window_exists: bool,
}

impl Desk for Fake {
    fn inject(&mut self, op: Op) {
        self.did.push(Did::Op(op));
    }
    fn lock(&mut self) {
        self.did.push(Did::Lock);
    }
    fn wake_display(&mut self) {
        self.did.push(Did::Wake);
    }
    fn launch(&mut self, c: &Command) -> Launch {
        self.did.push(Did::Launch(c.program.clone()));
        if self.launch_fails {
            Launch::Failed
        } else {
            Launch::Started
        }
    }
    fn bring_to_front(&mut self, title: &str) -> bool {
        self.did.push(Did::Front(title.into()));
        self.window_exists
    }
    fn sas(&mut self) {
        self.did.push(Did::Sas);
    }
    fn picture(&mut self, on: bool) {
        self.did.push(Did::Picture(on));
    }
    fn path(&mut self, p: u8) {
        self.did.push(Did::Path(p));
    }
    fn send(&mut self, r: FromSession) {
        self.did.push(Did::Send(r));
    }
}

impl Fake {
    fn take(&mut self) -> Vec<Did> {
        std::mem::take(&mut self.did)
    }

    fn ops(&mut self) -> Vec<Op> {
        self.take()
            .into_iter()
            .filter_map(|d| match d {
                Did::Op(o) => Some(o),
                _ => None,
            })
            .collect()
    }

    fn ctl(&mut self) -> Vec<CtlS2c> {
        self.take()
            .into_iter()
            .filter_map(|d| match d {
                Did::Send(FromSession::Out(b)) => Some(CtlS2c::decode(&b).unwrap()),
                _ => None,
            })
            .collect()
    }
}

const NOW: u64 = 1_000_000;
const SECURE_UNTIL: u64 = NOW + 300_000;

fn cmd(p: &str) -> Command {
    Command {
        program: p.into(),
        args: String::new(),
        elevate: false,
    }
}

fn tiles() -> Tiles {
    Tiles {
        admin_shell: Some(Command {
            elevate: true,
            ..cmd("wt-admin")
        }),
        wsl: Some(cmd("wt-wsl")),
        firstmate_window: Some("firstmate".into()),
        firstmate: Some(cmd("firstmate")),
        apps: vec![App {
            label: "Notepad".into(),
            command: cmd("notepad"),
        }],
    }
}

fn helper(desktop: Desktop, fake: &mut Fake) -> SessionHelper {
    let mut h = SessionHelper::new(Platform {
        desktop,
        size: (1920, 1080),
        caps: caps::TOUCH | caps::TEXT,
        layout: 0x0409,
    });
    let start = ToSession::Start(Box::new(Start {
        first_gen: 5,
        secure_until_ms: SECURE_UNTIL,
        tiles: tiles(),
    }));
    assert_eq!(h.on_record(NOW, start, fake), Next::Continue);
    assert_eq!(h.on_record(NOW, ToSession::Attached, fake), Next::Continue);
    fake.take();
    h
}

fn ctl(h: &mut SessionHelper, now: u64, m: CtlC2s, fake: &mut Fake) -> Next {
    h.on_record(
        now,
        ToSession::Input {
            channel: Channel::Ctl,
            message: m.encode().unwrap(),
        },
        fake,
    )
}

fn ptr(h: &mut SessionHelper, now: u64, m: PtrC2s, fake: &mut Fake) {
    h.on_record(
        now,
        ToSession::Input {
            channel: Channel::Ptr,
            message: m.encode().unwrap(),
        },
        fake,
    );
}

fn key(gen_: u16, down: bool) -> CtlC2s {
    CtlC2s::Key {
        gen_,
        down,
        extended: false,
        scancode: 0x1E,
    }
}

fn click(gen_: u16, down: bool) -> CtlC2s {
    CtlC2s::Button {
        gen_,
        button: Button::Left,
        down,
        x: 65535,
        y: 0,
    }
}

#[test]
fn start_lets_go_first_then_reports() {
    let mut fake = Fake::default();
    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::Lock,
        size: (800, 600),
        caps: 0,
        layout: 0,
    });
    let start = ToSession::Start(Box::new(Start {
        first_gen: 9,
        secure_until_ms: 0,
        tiles: Tiles::default(),
    }));
    h.on_record(NOW, start, &mut fake);
    let did = fake.take();
    let ups = did
        .iter()
        .filter(|d| {
            matches!(
                d,
                Did::Op(Op::Key { down: false, .. } | Op::Button { down: false, .. })
            )
        })
        .count();
    assert_eq!(ups, MODIFIERS.len() + 5);
    assert!(did.iter().all(|d| !matches!(d, Did::Op(o) if is_down(o))));
    assert_eq!(
        &did[did.len() - 2..],
        &[
            Did::Send(FromSession::Ready),
            Did::Send(FromSession::Desktop {
                gen_: 9,
                desktop: Desktop::Lock
            })
        ]
    );
}

fn is_down(o: &Op) -> bool {
    matches!(
        o,
        Op::Key { down: true, .. } | Op::Button { down: true, .. }
    )
}

#[test]
fn attached_sends_screen_then_apps_then_starts_the_picture() {
    let mut fake = Fake::default();
    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::User,
        size: (1920, 1080),
        caps: 0,
        layout: 0x0409,
    });
    h.on_record(
        NOW,
        ToSession::Start(Box::new(Start {
            first_gen: 3,
            secure_until_ms: 0,
            tiles: tiles(),
        })),
        &mut fake,
    );
    fake.take();
    h.on_record(NOW, ToSession::Attached, &mut fake);
    let did = fake.take();
    let Did::Send(FromSession::Out(first)) = &did[0] else {
        panic!("{did:?}")
    };
    let CtlS2c::Screen(s) = CtlS2c::decode(first).unwrap() else {
        panic!()
    };
    assert_eq!(s.gen_, 3);
    assert!(s.input_open);
    assert_eq!(
        s.view,
        Rect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080
        }
    );
    let Did::Send(FromSession::Out(second)) = &did[1] else {
        panic!()
    };
    assert_eq!(
        CtlS2c::decode(second).unwrap(),
        CtlS2c::Apps(vec!["Notepad".into()])
    );
    assert_eq!(did[2], Did::Picture(true));
}

/// S8: input made for one screen never lands on another.
#[test]
fn a_stale_gen_is_dropped_but_letting_go_is_not() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    ctl(&mut h, NOW, click(5, true), &mut fake);
    assert_eq!(
        fake.ops(),
        [Op::Button {
            button: Button::Left,
            down: true,
            at: Some((1919, 0))
        }]
    );
    // An admin prompt replaces the screen: a new gen.
    h.screen_changed(NOW, Desktop::Secure, (1920, 1080), &mut fake);
    assert_eq!(h.gen_(), 6);
    let did = fake.take();
    assert!(did.contains(&Did::Send(FromSession::Desktop {
        gen_: 6,
        desktop: Desktop::Secure
    })));
    // A click aimed at the old screen is dropped...
    ctl(&mut h, NOW, click(5, false), &mut fake);
    // ...except that letting go always applies.
    assert_eq!(
        fake.ops(),
        [Op::Button {
            button: Button::Left,
            down: false,
            at: Some((1919, 0))
        }]
    );
    ctl(&mut h, NOW, click(5, true), &mut fake);
    ctl(&mut h, NOW, key(5, true), &mut fake);
    ptr(
        &mut h,
        NOW,
        PtrC2s::Move {
            gen_: 5,
            x: 1,
            y: 1,
        },
        &mut fake,
    );
    assert!(fake.ops().is_empty());
    // With the current gen, inside the secure window, it applies.
    ctl(&mut h, NOW, key(6, true), &mut fake);
    assert_eq!(fake.ops().len(), 1);
}

/// S7: input on a secure screen needs a touch within the last 5 minutes.
#[test]
fn a_secure_screen_closes_input_when_the_window_runs_out() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::Lock, &mut fake);
    let late = SECURE_UNTIL;
    assert!(h.input_open(late - 1));
    assert!(!h.input_open(late));
    ctl(&mut h, late - 1, key(5, true), &mut fake);
    fake.take();
    // The window runs out: SCREEN says input is closed.
    h.tick(late, &mut fake);
    let screens = fake.ctl();
    assert!(matches!(screens.as_slice(), [CtlS2c::Screen(s)] if !s.input_open && s.gen_ == 5));
    // Nothing but letting go is applied now.
    ctl(&mut h, late, click(5, true), &mut fake);
    ctl(
        &mut h,
        late,
        CtlC2s::Text {
            gen_: 5,
            text: "1234".into(),
        },
        &mut fake,
    );
    ctl(&mut h, late, CtlC2s::Tile { tile: 2, arg: 0 }, &mut fake);
    ptr(
        &mut h,
        late,
        PtrC2s::Move {
            gen_: 5,
            x: 0,
            y: 0,
        },
        &mut fake,
    );
    assert!(fake.ops().is_empty());
    ctl(&mut h, late, key(5, false), &mut fake);
    assert_eq!(
        fake.ops(),
        [Op::Key {
            scancode: 0x1E,
            extended: false,
            down: false
        }]
    );
    // A fresh touch opens it again.
    h.on_record(late, ToSession::SecureUntil(late + 300_000), &mut fake);
    assert!(matches!(fake.ctl().as_slice(), [CtlS2c::Screen(s)] if s.input_open));
    ctl(&mut h, late, key(5, true), &mut fake);
    assert_eq!(fake.ops().len(), 1);
}

#[test]
fn the_users_desktop_does_not_need_the_secure_window() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    let much_later = SECURE_UNTIL + 3_600_000;
    assert!(h.input_open(much_later));
    ctl(&mut h, much_later, key(5, true), &mut fake);
    assert_eq!(fake.ops().len(), 1);
}

#[test]
fn release_lets_go_of_everything_held() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    ctl(&mut h, NOW, key(5, true), &mut fake);
    ctl(&mut h, NOW, click(5, true), &mut fake);
    ctl(
        &mut h,
        NOW,
        CtlC2s::Touch {
            gen_: 5,
            phase: TouchPhase::Down,
            contact: 3,
            x: 0,
            y: 0,
        },
        &mut fake,
    );
    fake.take();
    ctl(&mut h, NOW, CtlC2s::Release, &mut fake);
    let ops = fake.ops();
    assert_eq!(ops.len(), 3);
    assert!(ops.contains(&Op::Key {
        scancode: 0x1E,
        extended: false,
        down: false
    }));
    assert!(ops.contains(&Op::Button {
        button: Button::Left,
        down: false,
        at: None
    }));
    assert!(ops.contains(&Op::Touch {
        contact: 3,
        op: TouchOp::Cancel,
        x: 0,
        y: 0
    }));
    // Nothing is held now: a second release does nothing.
    ctl(&mut h, NOW, CtlC2s::Release, &mut fake);
    assert!(fake.ops().is_empty());
}

#[test]
fn detached_and_end_release_and_end_locks() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    ctl(&mut h, NOW, key(5, true), &mut fake);
    fake.take();
    h.on_record(NOW, ToSession::Detached, &mut fake);
    let did = fake.take();
    assert!(did.contains(&Did::Op(Op::Key {
        scancode: 0x1E,
        extended: false,
        down: false
    })));
    assert!(did.contains(&Did::Picture(false)));
    assert!(!did.contains(&Did::Lock));

    ctl(&mut h, NOW, key(5, true), &mut fake);
    fake.take();
    assert_eq!(
        h.on_record(NOW, ToSession::End(EndReason::Idle), &mut fake),
        Next::Exit
    );
    let did = fake.take();
    let lock = did.iter().position(|d| *d == Did::Lock).unwrap();
    let up = did
        .iter()
        .position(|d| matches!(d, Did::Op(Op::Key { down: false, .. })))
        .unwrap();
    assert!(up < lock, "let go before the lock");
    assert_eq!(did.last(), Some(&Did::Send(FromSession::LockDone)));
}

/// S11: a fresh helper started only to lock, and a helper whose supervisor vanished.
#[test]
fn end_without_start_and_a_lost_supervisor_both_lock() {
    let mut fake = Fake::default();
    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::User,
        size: (10, 10),
        caps: 0,
        layout: 0,
    });
    assert_eq!(
        h.on_record(NOW, ToSession::End(EndReason::Fault), &mut fake),
        Next::Exit
    );
    let did = fake.take();
    let (ups, rest) = did.split_at(did.len() - 2);
    assert_eq!(rest, [Did::Lock, Did::Send(FromSession::LockDone)]);
    assert_eq!(ups.len(), MODIFIERS.len() + BUTTONS.len());
    for (scancode, extended) in MODIFIERS {
        assert!(ups.contains(&Did::Op(Op::Key {
            scancode,
            extended,
            down: false
        })));
    }
    for button in BUTTONS {
        assert!(ups.contains(&Did::Op(Op::Button {
            button,
            down: false,
            at: None
        })));
    }

    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::User,
        size: (10, 10),
        caps: 0,
        layout: 0,
    });
    assert_eq!(h.supervisor_gone(&mut fake), Next::Exit);
    let did = fake.take();
    let (ups, rest) = did.split_at(did.len() - 2);
    assert_eq!(rest, [Did::Lock, Did::Send(FromSession::LockDone)]);
    assert_eq!(ups.len(), MODIFIERS.len() + BUTTONS.len());
    assert!(ups.iter().all(|d| matches!(
        d,
        Did::Op(Op::Key { down: false, .. } | Op::Button { down: false, .. })
    )));

    let mut h = helper(Desktop::User, &mut fake);
    ctl(&mut h, NOW, click(5, true), &mut fake);
    fake.take();
    assert_eq!(h.supervisor_gone(&mut fake), Next::Exit);
    let did = fake.take();
    assert!(did.contains(&Did::Lock));
    assert!(did.contains(&Did::Op(Op::Button {
        button: Button::Left,
        down: false,
        at: None
    })));
}

#[test]
fn input_before_start_or_a_broken_message_is_rejected() {
    let mut fake = Fake::default();
    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::User,
        size: (10, 10),
        caps: 0,
        layout: 0,
    });
    h.on_record(NOW, ToSession::Attached, &mut fake);
    assert_eq!(fake.take(), [Did::Send(FromSession::Reject)]);

    let mut h = helper(Desktop::User, &mut fake);
    for (channel, message) in [
        (Channel::Ctl, vec![0x30, 0, 5, 0, 0x80]), // scancode out of range
        (Channel::Ctl, vec![0x40, 0, 5, 0, 0, 0, 0]), // a ptr message on ctl
        (Channel::Ptr, vec![0x30, 0, 5, 1, 0x1E]), // a ctl message on ptr
        (Channel::Ctl, vec![0x99]),
    ] {
        h.on_record(NOW, ToSession::Input { channel, message }, &mut fake);
        assert_eq!(fake.take(), [Did::Send(FromSession::Reject)]);
    }
    // A second START is a broken rule too.
    h.on_record(
        NOW,
        ToSession::Start(Box::new(Start {
            first_gen: 1,
            secure_until_ms: 0,
            tiles: Tiles::default(),
        })),
        &mut fake,
    );
    assert_eq!(fake.take(), [Did::Send(FromSession::Reject)]);
}

#[test]
fn text_is_typed_as_characters_with_enter_and_tab_as_keys() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    ctl(
        &mut h,
        NOW,
        CtlC2s::Text {
            gen_: 5,
            text: "a\té\n".into(),
        },
        &mut fake,
    );
    let k = |down| Op::Key {
        scancode: 0,
        extended: false,
        down,
    };
    let ops: Vec<Op> = fake
        .ops()
        .into_iter()
        .map(|o| match o {
            Op::Key { scancode, down, .. } => {
                assert!(scancode == SC_TAB || scancode == SC_ENTER);
                k(down)
            }
            other => other,
        })
        .collect();
    assert_eq!(
        ops,
        [
            Op::Char('a'),
            k(true),
            k(false),
            Op::Char('é'),
            k(true),
            k(false)
        ]
    );
}

#[test]
fn touch_contacts_go_down_move_and_up() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    let touch = |phase| CtlC2s::Touch {
        gen_: 5,
        phase,
        contact: 1,
        x: 0,
        y: 65535,
    };
    // A move for a contact that is not down does nothing.
    ptr(
        &mut h,
        NOW,
        PtrC2s::TouchMove {
            gen_: 5,
            contact: 1,
            x: 1,
            y: 1,
        },
        &mut fake,
    );
    assert!(fake.ops().is_empty());
    ctl(&mut h, NOW, touch(TouchPhase::Down), &mut fake);
    ptr(
        &mut h,
        NOW,
        PtrC2s::TouchMove {
            gen_: 5,
            contact: 1,
            x: 65535,
            y: 65535,
        },
        &mut fake,
    );
    ctl(&mut h, NOW, touch(TouchPhase::Up), &mut fake);
    ctl(&mut h, NOW, touch(TouchPhase::Up), &mut fake);
    assert_eq!(
        fake.ops(),
        [
            Op::Touch {
                contact: 1,
                op: TouchOp::Down,
                x: 0,
                y: 1079
            },
            Op::Touch {
                contact: 1,
                op: TouchOp::Move,
                x: 1919,
                y: 1079
            },
            Op::Touch {
                contact: 1,
                op: TouchOp::Up,
                x: 0,
                y: 1079
            },
        ]
    );
}

#[test]
fn activity_is_sent_at_most_once_a_second() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    let count = |fake: &mut Fake| {
        fake.take()
            .iter()
            .filter(|d| **d == Did::Send(FromSession::Activity))
            .count()
    };
    ctl(&mut h, NOW, key(5, true), &mut fake);
    ctl(&mut h, NOW + 500, key(5, false), &mut fake);
    assert_eq!(count(&mut fake), 1);
    ctl(&mut h, NOW + 1000, key(5, true), &mut fake);
    assert_eq!(count(&mut fake), 1);
    // Dropped input is not activity.
    ctl(&mut h, NOW + 5000, key(4, true), &mut fake);
    assert_eq!(count(&mut fake), 0);
}

#[test]
fn tiles_start_from_the_settings_only() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    let tile = |h: &mut SessionHelper, fake: &mut Fake, tile, arg| {
        ctl(h, NOW, CtlC2s::Tile { tile, arg }, fake);
        let did = fake.take();
        let result = did
            .iter()
            .find_map(|d| match d {
                Did::Send(FromSession::TileDone { result, .. }) => Some(*result),
                _ => None,
            })
            .unwrap();
        (did, result)
    };
    let (did, r) = tile(&mut h, &mut fake, 2, 0);
    assert_eq!(r, TileOutcome::Started as u8);
    assert!(did.contains(&Did::Launch("wt-admin".into())));
    let (_, r) = tile(&mut h, &mut fake, 5, 0);
    assert_eq!(r, TileOutcome::Started as u8);
    let (did, r) = tile(&mut h, &mut fake, 5, 1);
    assert_eq!(r, TileOutcome::NoSuch as u8);
    assert!(!did.iter().any(|d| matches!(d, Did::Launch(_))));
    // Tile 4: the window first, then the command.
    let (did, _) = tile(&mut h, &mut fake, 4, 0);
    assert_eq!(
        did[..2],
        [
            Did::Front("firstmate".into()),
            Did::Launch("firstmate".into())
        ]
    );
    fake.window_exists = true;
    let (did, r) = tile(&mut h, &mut fake, 4, 0);
    assert_eq!(r, TileOutcome::Started as u8);
    assert!(!did.iter().any(|d| matches!(d, Did::Launch(_))));
    fake.launch_fails = true;
    let (_, r) = tile(&mut h, &mut fake, 3, 0);
    assert_eq!(r, TileOutcome::Failed as u8);
    let (did, r) = tile(&mut h, &mut fake, 1, 0);
    assert_eq!(r, TileOutcome::Started as u8);
    assert!(did.contains(&Did::Wake));
}

#[test]
fn an_unconfigured_tile_is_not_available() {
    let mut fake = Fake::default();
    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::User,
        size: (10, 10),
        caps: 0,
        layout: 0,
    });
    h.on_record(
        NOW,
        ToSession::Start(Box::new(Start {
            first_gen: 1,
            secure_until_ms: 0,
            tiles: Tiles::default(),
        })),
        &mut fake,
    );
    fake.take();
    ctl(&mut h, NOW, CtlC2s::Tile { tile: 3, arg: 0 }, &mut fake);
    assert!(fake.take().contains(&Did::Send(FromSession::TileDone {
        tile: 3,
        arg: 0,
        result: TileOutcome::Unavailable as u8
    })));
}

#[test]
fn a_tile_waits_for_the_users_desktop_for_two_minutes() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::Lock, &mut fake);
    ctl(&mut h, NOW, CtlC2s::Tile { tile: 3, arg: 0 }, &mut fake);
    ctl(&mut h, NOW, CtlC2s::Tile { tile: 2, arg: 0 }, &mut fake);
    let did = fake.take();
    assert!(!did.iter().any(|d| matches!(d, Did::Launch(_))));
    assert_eq!(
        did.iter()
            .filter(|d| matches!(d, Did::Send(FromSession::TileDone { result: 1, .. })))
            .count(),
        2
    );
    // The PC is unlocked a minute later: the first one starts.
    h.screen_changed(NOW + 60_000, Desktop::User, (1920, 1080), &mut fake);
    let did = fake.take();
    assert_eq!(
        did.iter().filter(|d| matches!(d, Did::Launch(_))).count(),
        2
    );

    // Locked again: a tile waits, and is dropped after 2 minutes.
    h.screen_changed(NOW + 70_000, Desktop::Lock, (1920, 1080), &mut fake);
    ctl(
        &mut h,
        NOW + 70_000,
        CtlC2s::Tile { tile: 5, arg: 0 },
        &mut fake,
    );
    fake.take();
    h.tick(NOW + 70_000 + TILE_WAIT_MS - 1, &mut fake);
    assert!(fake.take().is_empty());
    h.tick(NOW + 70_000 + TILE_WAIT_MS, &mut fake);
    assert!(fake.take().contains(&Did::Send(FromSession::TileDone {
        tile: 5,
        arg: 0,
        result: TileOutcome::Dropped as u8
    })));
}

#[test]
fn gen_wraps_from_65535_to_1() {
    let mut fake = Fake::default();
    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::User,
        size: (10, 10),
        caps: 0,
        layout: 0,
    });
    h.on_record(
        NOW,
        ToSession::Start(Box::new(Start {
            first_gen: 65535,
            secure_until_ms: 0,
            tiles: Tiles::default(),
        })),
        &mut fake,
    );
    h.screen_changed(NOW, Desktop::User, (20, 10), &mut fake);
    assert_eq!(h.gen_(), 1);
    // The same screen again is no change.
    h.screen_changed(NOW, Desktop::User, (20, 10), &mut fake);
    assert_eq!(h.gen_(), 1);
}

#[test]
fn the_focus_view_needs_the_capability_and_the_users_desktop() {
    let mut fake = Fake::default();
    let mut h = SessionHelper::new(Platform {
        desktop: Desktop::User,
        size: (3440, 1440),
        caps: caps::FOCUS,
        layout: 0,
    });
    h.on_record(
        NOW,
        ToSession::Start(Box::new(Start {
            first_gen: 1,
            secure_until_ms: 0,
            tiles: Tiles::default(),
        })),
        &mut fake,
    );
    h.on_record(NOW, ToSession::Attached, &mut fake);
    // No focus region known yet: VIEW 1 changes nothing.
    ctl(&mut h, NOW, CtlC2s::View(ViewMode::Focus), &mut fake);
    assert_eq!(h.gen_(), 1);
    let region = Rect {
        left: 760,
        top: 0,
        width: 1920,
        height: 1440,
    };
    h.set_focus_region(NOW, Some(region), &mut fake);
    ctl(&mut h, NOW, CtlC2s::View(ViewMode::Focus), &mut fake);
    assert_eq!(h.gen_(), 2);
    assert_eq!(h.view(), region);
    fake.take();
    ctl(&mut h, NOW, click(2, true), &mut fake);
    assert_eq!(
        fake.ops(),
        [Op::Button {
            button: Button::Left,
            down: true,
            at: Some((760 + 1919, 0))
        }]
    );
    // An admin prompt is always shown whole.
    h.screen_changed(NOW, Desktop::Secure, (3440, 1440), &mut fake);
    assert_eq!(h.view().width, 3440);
}

#[test]
fn rung_changes_reach_the_client_at_most_twice_a_second() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::User, &mut fake);
    let p = |rung| Picture {
        encoded: (1280, 720),
        rung,
        fps: 30,
    };
    h.set_picture(NOW, p(2), &mut fake);
    assert_eq!(fake.ctl().len(), 1);
    h.set_picture(NOW + 100, p(3), &mut fake);
    assert!(fake.ctl().is_empty());
    h.tick(NOW + 499, &mut fake);
    assert!(fake.ctl().is_empty());
    h.tick(NOW + 500, &mut fake);
    assert!(matches!(fake.ctl().as_slice(), [CtlS2c::Screen(s)] if s.rung == 3));
    // A change of size goes at once.
    h.set_picture(
        NOW + 600,
        Picture {
            encoded: (960, 540),
            rung: 3,
            fps: 30,
        },
        &mut fake,
    );
    assert_eq!(fake.ctl().len(), 1);
}

#[test]
fn sas_and_path_are_passed_on() {
    let mut fake = Fake::default();
    let mut h = helper(Desktop::Lock, &mut fake);
    h.on_record(NOW, ToSession::Sas, &mut fake);
    h.on_record(NOW, ToSession::Path(2), &mut fake);
    assert_eq!(fake.take(), [Did::Sas, Did::Path(2)]);
}
