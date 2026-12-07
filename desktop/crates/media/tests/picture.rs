//! The picture's rules, against the fake capture and the recording encoder.

use std::time::{Duration, Instant};

use hive_desktop_ladder::{Path, Rung};
use hive_desktop_media::cursor::{RawShape, ShapeKind};
use hive_desktop_media::encode::annexb;
use hive_desktop_media::fake::{self, Clock, FakeCapture, FakeEncoder, Step};
use hive_desktop_media::{
    Bgra, CaptureError, Captured, Config, EncodeError, Feedback, Out, Picture, PointerUpdate, Pump,
};
use hive_desktop_wire::msg::{CtlS2c, Desktop, Rect, Screen, ViewMode, caps};

const SIZE: (u16, u16) = (3440, 1440);
const FOCUS: Rect = Rect {
    left: 760,
    top: 0,
    width: 1920,
    height: 1440,
};
const MS: Duration = Duration::from_millis(1);

fn feedback(kbps: u32) -> Feedback {
    Feedback {
        kbps,
        ..Feedback::default()
    }
}

/// A small picture with a mark in its top-left pixel; the size is not the desktop's,
/// which the fake encoder does not mind.
fn frame(mark: u8) -> Bgra {
    Bgra::filled(4, 4, [mark, 0, 0])
}

fn captured(mark: Option<u8>) -> Captured<Bgra> {
    Captured {
        frame: mark.map(frame),
        desktop_size: SIZE,
        pointer: PointerUpdate::default(),
    }
}

fn arrow() -> RawShape {
    RawShape {
        kind: ShapeKind::Color,
        width: 2,
        height: 2,
        pitch: 8,
        hot: (0, 0),
        data: [0, 0, 0, 255].repeat(4),
    }
}

fn drain(p: &mut Picture<Bgra>) -> Vec<Out> {
    std::iter::from_fn(|| p.pop()).collect()
}

fn screens(out: &[Out]) -> Vec<Screen> {
    out.iter()
        .filter_map(|o| match o {
            Out::Ctl(CtlS2c::Screen(s)) => Some(*s),
            _ => None,
        })
        .collect()
}

/// (keyframe, mark) of each video frame.
fn videos(out: &[Out]) -> Vec<(bool, u8)> {
    out.iter()
        .filter_map(|o| match o {
            Out::Video { keyframe, data, .. } => Some((*keyframe, fake::mark(data).unwrap())),
            _ => None,
        })
        .collect()
}

/// A picture with a connection attached, its first SCREEN and key frame sent and drained.
fn live(config: Config, t: Instant) -> (Picture<Bgra>, FakeEncoder) {
    let mut p = Picture::new(config, t);
    let mut e = FakeEncoder::new();
    p.on_capture(t, captured(Some(1)));
    p.attach(t, None);
    p.on_feedback(t, feedback(2_000));
    p.poll(t, &mut e);
    let out = drain(&mut p);
    assert_eq!(videos(&out), vec![(true, 1)]);
    (p, e)
}

#[test]
fn screen_comes_first_then_the_pointer_then_a_key_frame() {
    let t = Instant::now();
    let mut p = Picture::new(Config::default(), t);
    let mut e = FakeEncoder::new();
    // Before ATTACHED: the screen and pointer are followed, nothing goes out.
    p.on_capture(
        t,
        Captured {
            pointer: PointerUpdate {
                visible: Some(true),
                shape: Some(arrow()),
            },
            ..captured(Some(7))
        },
    );
    p.on_feedback(t, feedback(2_000));
    p.poll(t, &mut e);
    assert!(drain(&mut p).is_empty());

    // FEEDBACK from before the connection says nothing about it: the first of its own
    // starts the picture.
    p.attach(t, None);
    p.poll(t, &mut e);
    assert!(drain(&mut p).is_empty());
    p.on_feedback(t, feedback(2_000));
    p.poll(t, &mut e);
    let out = drain(&mut p);
    let Out::Bitrate { .. } = out[0] else {
        panic!("{out:?}")
    };
    let Out::Ctl(CtlS2c::Screen(s)) = out[1] else {
        panic!("{out:?}")
    };
    // The start: rung 3, its lowest frame rate, the whole screen halved.
    assert_eq!(
        (s.gen_, s.desktop, s.view_mode, s.rung, s.fps, s.encoded),
        (1, Desktop::User, ViewMode::Whole, 3, 30, (1720, 720))
    );
    assert_eq!(
        s.view,
        Rect {
            left: 0,
            top: 0,
            width: 3440,
            height: 1440
        }
    );
    assert!(matches!(out[2], Out::Ctl(CtlS2c::CursorShape(_))));
    assert!(matches!(
        out[3],
        Out::Ctl(CtlS2c::CursorUse {
            shape: 1,
            visible: true
        })
    ));
    let Out::Video {
        keyframe: true,
        ref data,
        ..
    } = out[4]
    else {
        panic!("{out:?}")
    };
    assert!(annexb::parameter_sets_lead(data) && annexb::is_keyframe(data));
    assert_eq!(out.len(), 5);
    assert_eq!(e.requests[0].encoded, (1720, 720));
    assert_eq!(e.requests[0].view, s.view);
}

#[test]
fn nothing_waits_on_a_connection_until_the_first_feedback_and_capture() {
    let t = Instant::now();
    let mut p = Picture::new(Config::default(), t);
    let mut e = FakeEncoder::new();
    p.attach(t, None);
    p.poll(t, &mut e);
    assert!(drain(&mut p).is_empty());
    p.on_feedback(t, feedback(2_000));
    assert!(drain(&mut p).is_empty(), "no desktop size yet");
    p.on_capture(t, captured(Some(3)));
    p.poll(t, &mut e);
    let out = drain(&mut p);
    assert_eq!(screens(&out).len(), 1);
    assert_eq!(videos(&out), vec![(true, 3)]);
}

#[test]
fn a_still_screen_sends_nothing_and_a_change_sends_one_frame() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    for ms in (10..400).step_by(10) {
        let now = t + ms * MS;
        p.on_capture(now, captured(None));
        p.poll(now, &mut e);
    }
    assert!(videos(&drain(&mut p)).is_empty());
    let now = t + 400 * MS;
    p.on_capture(now, captured(Some(9)));
    p.poll(now, &mut e);
    assert_eq!(videos(&drain(&mut p)), vec![(false, 9)]);
}

#[test]
fn only_the_newest_frame_is_encoded_and_no_faster_than_the_frame_rate() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    // 30 frames/s: one slot every 33 ms. Frames every 5 ms for 100 ms.
    let mut sent = Vec::new();
    for i in 1..=20u8 {
        let now = t + u32::from(i) * 5 * MS;
        p.on_capture(now, captured(Some(i)));
        p.poll(now, &mut e);
        sent.extend(videos(&drain(&mut p)));
    }
    // Slots at 33.3, 66.7 and 100 ms (the key frame took the one at 0): frames 7 (35 ms),
    // 14 (70 ms) and 20 (100 ms), each the newest when its slot came.
    assert_eq!(sent, vec![(false, 7), (false, 14), (false, 20)]);
}

#[test]
fn a_full_send_queue_holds_frames_back_and_the_newest_goes_when_it_clears() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    p.on_feedback(
        t,
        Feedback {
            queue_ms: 40,
            ..feedback(2_000)
        },
    );
    for (i, ms) in [(2u8, 40u32), (3, 80)] {
        let now = t + ms * MS;
        p.on_capture(now, captured(Some(i)));
        p.poll(now, &mut e);
    }
    assert!(videos(&drain(&mut p)).is_empty());
    let now = t + 120 * MS;
    p.on_feedback(now, feedback(2_000));
    p.poll(now, &mut e);
    assert_eq!(videos(&drain(&mut p)), vec![(false, 3)]);
}

#[test]
fn key_frames_on_request_at_most_once_a_second_even_on_a_still_screen() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    // Asked for at 200 ms: the first key frame was at 0, so it waits until 1 s.
    p.on_feedback(
        t + 200 * MS,
        Feedback {
            keyframe: true,
            ..feedback(2_000)
        },
    );
    for ms in (200..1100).step_by(50) {
        let now = t + ms * MS;
        p.poll(now, &mut e);
        let v = videos(&drain(&mut p));
        if ms < 1000 {
            assert!(v.is_empty(), "{ms}: {v:?}");
        } else if ms == 1000 {
            // The still screen's last frame, again, as a key frame.
            assert_eq!(v, vec![(true, 1)]);
        } else {
            assert!(v.is_empty(), "{ms}: one key frame only");
        }
    }
    // A request after a whole second is honoured at once.
    let now = t + 2100 * MS;
    p.on_feedback(
        now,
        Feedback {
            keyframe: true,
            ..feedback(2_000)
        },
    );
    p.poll(now, &mut e);
    assert_eq!(videos(&drain(&mut p)), vec![(true, 1)]);
}

#[test]
fn a_new_rung_sends_screen_before_a_key_frame_at_the_new_size() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    // A fast link: the start's short dwell lets the ladder climb.
    let mut out = Vec::new();
    for ms in (500..=3000).step_by(500) {
        let now = t + ms * MS;
        p.on_feedback(now, feedback(50_000));
        p.poll(now, &mut e);
        out.extend(drain(&mut p));
    }
    let first_new = out
        .iter()
        .position(|o| matches!(o, Out::Ctl(CtlS2c::Screen(s)) if s.rung == 2))
        .expect("climbed to rung 2");
    let Out::Video { keyframe, .. } = out[first_new + 1] else {
        panic!("a frame follows the new SCREEN: {:?}", &out[first_new..])
    };
    assert!(keyframe);
    let sizes: Vec<_> = e.requests.iter().map(|r| r.encoded).collect();
    assert!(sizes.contains(&(2580, 1080)), "{sizes:?}");
    assert!(
        e.requests
            .iter()
            .all(|r| r.keyframe || r.encoded == e.requests[0].encoded)
    );
    // The rung is reported in every SCREEN, and in order.
    let rungs: Vec<u8> = screens(&out).iter().map(|s| s.rung).collect();
    assert!(rungs.windows(2).all(|w| w[0] >= w[1]), "{rungs:?}");
    assert_eq!(p.rung(), Some(Rung::Sharp));
}

#[test]
fn the_focus_region_view_gen_and_the_lock_screen() {
    let t = Instant::now();
    let config = Config {
        focus: Some(FOCUS),
        caps: caps::TOUCH | caps::FOCUS,
        ..Config::default()
    };
    let (mut p, mut e) = live(config, t);
    assert_eq!(p.gen_(), 1);

    p.set_view_mode(ViewMode::Focus);
    let now = t + 50 * MS;
    p.poll(now, &mut e);
    let out = drain(&mut p);
    let s = screens(&out)[0];
    assert_eq!((s.gen_, s.view_mode, s.view), (2, ViewMode::Focus, FOCUS));
    assert_eq!(s.encoded, (960, 720));
    assert_eq!(s.caps, caps::TOUCH | caps::FOCUS);
    assert_eq!(
        videos(&out),
        vec![(true, 1)],
        "the new view's size needs a key frame"
    );
    assert_eq!(e.requests.last().map(|r| r.view), Some(FOCUS));

    // Locked: always whole, gen goes up, the supervisor hears DESKTOP.
    p.set_desktop(Desktop::Lock);
    let out = drain(&mut p);
    assert_eq!(
        out[0],
        Out::Desktop {
            gen_: 3,
            desktop: Desktop::Lock
        }
    );
    let s = screens(&out)[0];
    assert_eq!(
        (s.gen_, s.desktop, s.view_mode),
        (3, Desktop::Lock, ViewMode::Whole)
    );
    assert_eq!(
        p.view(),
        Some(Rect {
            left: 0,
            top: 0,
            width: 3440,
            height: 1440
        })
    );
    p.set_input_open(false);
    assert!(!screens(&drain(&mut p))[0].input_open);

    // Unlocked: back to the focus region that was asked for.
    p.set_desktop(Desktop::User);
    let s = screens(&drain(&mut p))[0];
    assert_eq!((s.gen_, s.view_mode, s.view), (4, ViewMode::Focus, FOCUS));
}

#[test]
fn a_focus_region_that_does_not_fit_is_not_offered() {
    let t = Instant::now();
    let config = Config {
        focus: Some(Rect {
            left: 3000,
            ..FOCUS
        }),
        caps: caps::FOCUS,
        ..Config::default()
    };
    let (mut p, _) = live(config, t);
    p.set_view_mode(ViewMode::Focus);
    // Nothing changed: no gen, no SCREEN.
    assert!(drain(&mut p).is_empty());
    assert_eq!(p.gen_(), 1);
    p.set_layout(0x409);
    let s = screens(&drain(&mut p))[0];
    assert_eq!((s.caps, s.view_mode, s.layout), (0, ViewMode::Whole, 0x409));
}

#[test]
fn a_new_desktop_size_bumps_gen_once() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    let now = t + 100 * MS;
    p.on_capture(
        now,
        Captured {
            desktop_size: (1920, 1080),
            ..captured(Some(5))
        },
    );
    p.poll(now, &mut e);
    let out = drain(&mut p);
    let s = screens(&out);
    assert_eq!(s.len(), 1);
    assert_eq!(
        (s[0].gen_, s[0].desktop_size, s[0].encoded),
        (2, (1920, 1080), (960, 540))
    );
    assert_eq!(videos(&out), vec![(true, 5)]);
}

#[test]
fn no_rung_fits_stops_the_picture_and_says_so_once() {
    let t = Instant::now();
    let mut p = Picture::new(
        Config {
            max_decode_pixels: Some(1000),
            ..Config::default()
        },
        t,
    );
    let mut e = FakeEncoder::new();
    p.on_capture(t, captured(Some(1)));
    p.attach(t, None);
    p.on_feedback(t, feedback(2_000));
    for ms in (0..2000).step_by(250) {
        p.poll(t + ms * MS, &mut e);
    }
    assert_eq!(drain(&mut p), vec![Out::NoRungFits]);
    assert!(e.requests.is_empty());
}

#[test]
fn the_relay_ceiling_and_the_path() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    p.set_path(Path::Relay);
    for ms in (500..=20_000).step_by(500) {
        let now = t + ms * MS;
        p.on_feedback(now, feedback(80_000));
        p.poll(now, &mut e);
    }
    let out = drain(&mut p);
    assert!(
        screens(&out)
            .iter()
            .all(|s| s.rung >= 2 && (s.rung != 2 || s.fps == 30))
    );
    let Some(Out::Bitrate { desired_kbps, .. }) =
        out.iter().rev().find(|o| matches!(o, Out::Bitrate { .. }))
    else {
        panic!("bitrate each tick")
    };
    assert_eq!(*desired_kbps, 10_000, "Standard's upper bound");
}

#[test]
fn detach_stops_the_picture_and_a_new_connection_starts_again() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    p.on_capture(
        t,
        Captured {
            pointer: PointerUpdate {
                visible: Some(true),
                shape: Some(arrow()),
            },
            ..captured(None)
        },
    );
    assert!(matches!(drain(&mut p)[0], Out::Ctl(CtlS2c::CursorShape(_))));
    p.detach();
    let now = t + 100 * MS;
    p.on_capture(now, captured(Some(2)));
    p.poll(now, &mut e);
    assert!(drain(&mut p).is_empty());
    assert_eq!(p.next_wake(), None);

    let later = t + 5000 * MS;
    p.attach(later, Some(Rung::Sharp));
    p.poll(later, &mut e);
    assert!(
        drain(&mut p).is_empty(),
        "the old connection's FEEDBACK is not the new one's"
    );
    p.on_feedback(later, feedback(2_000));
    p.poll(later, &mut e);
    let out = drain(&mut p);
    let s = screens(&out)[0];
    assert_eq!(s.rung, 2, "a client coming back starts one rung below");
    assert!(
        out.iter()
            .any(|o| matches!(o, Out::Ctl(CtlS2c::CursorShape(_))))
    );
    assert_eq!(videos(&out), vec![(true, 2)]);
}

#[test]
fn a_failed_encode_is_reported_and_the_frame_tried_again() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    e.failures.push_back(EncodeError::Failed("busy".into()));
    let now = t + 40 * MS;
    p.on_capture(now, captured(Some(4)));
    p.poll(now, &mut e);
    assert_eq!(
        drain(&mut p),
        vec![Out::EncodeFailed(EncodeError::Failed("busy".into()))]
    );
    let now = t + 80 * MS;
    p.poll(now, &mut e);
    assert_eq!(videos(&drain(&mut p)), vec![(false, 4)]);
}

#[test]
fn capture_times_always_increase() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    let mut times = Vec::new();
    for ms in (40..=2400).step_by(40) {
        let now = t + ms * MS;
        if ms % 120 == 0 {
            p.on_capture(now, captured(Some((ms / 40 % 100) as u8)));
        }
        if ms % 1200 == 0 {
            p.on_feedback(
                now,
                Feedback {
                    keyframe: true,
                    ..feedback(2_000)
                },
            );
        }
        p.poll(now, &mut e);
        for o in drain(&mut p) {
            if let Out::Video { capture_us, .. } = o {
                times.push(capture_us);
            }
        }
    }
    assert!(times.len() > 10);
    assert!(times.windows(2).all(|w| w[0] < w[1]), "{times:?}");
}

#[test]
fn the_pump_waits_no_longer_than_the_picture_needs() {
    let start = Instant::now();
    let clock = Clock::new(start);
    let mut capture = FakeCapture::new(clock.clone(), SIZE);
    capture.push(Step::Frame {
        after: 10 * MS,
        frame: frame(1),
        pointer: PointerUpdate::default(),
    });
    capture.push(Step::Frame {
        after: 300 * MS,
        frame: frame(2),
        pointer: PointerUpdate::default(),
    });
    capture.push(Step::Fail(CaptureError::Lost));
    let mut pump = Pump::new(
        capture,
        FakeEncoder::new(),
        Picture::new(Config::default(), start),
    );
    let mut now = {
        let c = clock.clone();
        move || c.now()
    };
    pump.picture.attach(start, None);
    pump.picture.on_feedback(start, feedback(2_000));
    let mut out = Vec::new();
    let mut lost = 0;
    while clock.now() < start + 2 * Duration::from_secs(1) {
        if pump.step(&mut now, Duration::from_millis(100)) == Err(CaptureError::Lost) {
            lost += 1;
        }
        out.extend(std::iter::from_fn(|| pump.pop()));
    }
    assert_eq!(lost, 1);
    assert_eq!(videos(&out), vec![(true, 1), (false, 2)]);
    // Every wait was bounded by the ladder's tick (500 ms) and the caller's 100 ms.
    assert!(
        pump.capture
            .waits
            .iter()
            .all(|w| *w <= Duration::from_millis(100))
    );
    // Ticks kept coming: about one bitrate update every 500 ms.
    let ticks = out
        .iter()
        .filter(|o| matches!(o, Out::Bitrate { .. }))
        .count();
    assert!((3..=6).contains(&ticks), "{ticks}");
}

#[test]
fn a_dead_connections_full_queue_does_not_hold_back_the_next_one() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    p.on_feedback(
        t,
        Feedback {
            queue_ms: 900,
            ..feedback(300)
        },
    );
    p.detach();
    let later = t + 5000 * MS;
    p.attach(later, None);
    p.on_feedback(later, feedback(2_000));
    p.poll(later, &mut e);
    let out = drain(&mut p);
    assert_eq!(screens(&out)[0].rung, 3, "the start, not the dead link's");
    assert_eq!(videos(&out), vec![(true, 1)]);
}

#[test]
fn after_a_pause_the_next_frame_waits_a_whole_interval() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    // 30 frames/s. The screen is still until 400 ms, then changes every 5 ms.
    let mut sent = Vec::new();
    for i in 0..=8u8 {
        let now = t + (400 + u32::from(i) * 5) * MS;
        p.on_capture(now, captured(Some(10 + i)));
        p.poll(now, &mut e);
        sent.extend(videos(&drain(&mut p)));
    }
    // 400 ms, then not before 433.3 ms: the frame of 435 ms.
    assert_eq!(sent, vec![(false, 10), (false, 17)]);
}

#[test]
fn a_lost_capture_drops_the_frame_so_the_lock_screen_is_never_the_old_picture() {
    let start = Instant::now();
    let clock = Clock::new(start);
    let mut capture = FakeCapture::new(clock.clone(), SIZE);
    capture.push(Step::Frame {
        after: 10 * MS,
        frame: frame(1),
        pointer: PointerUpdate::default(),
    });
    // The PC locks: the duplication is lost.
    capture.push(Step::Fail(CaptureError::Lost));
    let config = Config {
        focus: Some(FOCUS),
        ..Config::default()
    };
    let mut pump = Pump::new(capture, FakeEncoder::new(), Picture::new(config, start));
    let mut now = {
        let c = clock.clone();
        move || c.now()
    };
    pump.picture.set_view_mode(ViewMode::Focus);
    pump.picture.attach(start, None);
    pump.picture.on_feedback(start, feedback(2_000));
    let mut out = Vec::new();
    let mut lost = false;
    while !lost {
        lost = pump.step(&mut now, 100 * MS) == Err(CaptureError::Lost);
        out.extend(std::iter::from_fn(|| pump.pop()));
    }
    assert_eq!(videos(&out), vec![(true, 1)]);

    // The caller says what the screen shows now and opens the capture and encoder again.
    pump.picture.set_desktop(Desktop::Lock);
    pump.capture = FakeCapture::new(clock.clone(), SIZE);
    pump.encoder = FakeEncoder::new();
    // A key frame is asked for, and a second passes with the new capture still silent.
    pump.picture.on_feedback(
        clock.now(),
        Feedback {
            keyframe: true,
            ..feedback(2_000)
        },
    );
    let mut out = Vec::new();
    let until = clock.now() + 1500 * MS;
    while clock.now() < until {
        pump.step(&mut now, 100 * MS).unwrap();
        out.extend(std::iter::from_fn(|| pump.pop()));
    }
    let s = screens(&out);
    assert_eq!(
        (s[0].gen_, s[0].desktop, s[0].view_mode, s[0].view.width),
        (2, Desktop::Lock, ViewMode::Whole, 3440)
    );
    assert!(videos(&out).is_empty(), "{out:?}");
    assert!(pump.encoder.requests.is_empty());

    // The lock screen's first picture goes out as the key frame of the new view.
    pump.capture.push(Step::Frame {
        after: 10 * MS,
        frame: frame(2),
        pointer: PointerUpdate::default(),
    });
    pump.step(&mut now, 100 * MS).unwrap();
    let out: Vec<Out> = std::iter::from_fn(|| pump.pop()).collect();
    assert_eq!(videos(&out), vec![(true, 2)]);
    assert_eq!(pump.encoder.requests[0].encoded, (1720, 720));
}

#[test]
fn a_new_desktop_size_drops_the_frame_of_the_old_size() {
    let t = Instant::now();
    let (mut p, mut e) = live(Config::default(), t);
    let now = t + 100 * MS;
    p.on_capture(
        now,
        Captured {
            desktop_size: (1920, 1080),
            ..captured(None)
        },
    );
    p.poll(now, &mut e);
    let out = drain(&mut p);
    assert_eq!(screens(&out)[0].desktop_size, (1920, 1080));
    assert!(videos(&out).is_empty(), "{out:?}");
    let now = t + 150 * MS;
    p.on_capture(
        now,
        Captured {
            desktop_size: (1920, 1080),
            ..captured(Some(6))
        },
    );
    p.poll(now, &mut e);
    assert_eq!(videos(&drain(&mut p)), vec![(true, 6)]);
}

/// Runs the pump for `span` of the virtual clock. A wait of zero does not move that
/// clock, so a pump that spins is caught by the count of steps.
fn run(
    pump: &mut Pump<FakeCapture, FakeEncoder>,
    clock: &Clock,
    span: Duration,
    mut between: impl FnMut(&mut Picture<Bgra>, Instant),
) -> Vec<Out> {
    let mut now = {
        let c = clock.clone();
        move || c.now()
    };
    let until = clock.now() + span;
    let mut out = Vec::new();
    let mut steps = 0;
    while clock.now() < until {
        steps += 1;
        assert!(steps < 500, "the pump spins at {:?}", clock.now());
        between(&mut pump.picture, clock.now());
        pump.step(&mut now, 100 * MS).unwrap();
        out.extend(std::iter::from_fn(|| pump.pop()));
    }
    out
}

fn pump_with_a_frame(clock: &Clock) -> Pump<FakeCapture, FakeEncoder> {
    let mut capture = FakeCapture::new(clock.clone(), SIZE);
    capture.push(Step::Frame {
        after: 10 * MS,
        frame: frame(1),
        pointer: PointerUpdate::default(),
    });
    Pump::new(
        capture,
        FakeEncoder::new(),
        Picture::new(Config::default(), clock.now()),
    )
}

#[test]
fn the_pump_sleeps_while_a_connection_has_no_feedback_yet() {
    let clock = Clock::new(Instant::now());
    let mut pump = pump_with_a_frame(&clock);
    pump.picture.attach(clock.now(), None);
    let out = run(&mut pump, &clock, 3000 * MS, |_, _| {});
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn the_pump_sleeps_while_the_send_queue_is_full() {
    let start = Instant::now();
    let clock = Clock::new(start);
    let mut pump = pump_with_a_frame(&clock);
    pump.picture.attach(start, None);
    pump.picture.on_feedback(start, feedback(2_000));
    let out = run(&mut pump, &clock, 200 * MS, |_, _| {});
    assert_eq!(videos(&out), vec![(true, 1)]);

    // The queue fills and the screen changes: the new frame waits, and so does the pump.
    pump.picture.on_feedback(
        clock.now(),
        Feedback {
            queue_ms: 400,
            ..feedback(2_000)
        },
    );
    pump.capture.push(Step::Frame {
        after: 10 * MS,
        frame: frame(2),
        pointer: PointerUpdate::default(),
    });
    let out = run(&mut pump, &clock, 3000 * MS, |_, _| {});
    assert!(videos(&out).is_empty(), "{out:?}");

    // It clears: the waiting frame goes at once (as a key frame if the ladder stepped
    // down meanwhile).
    pump.picture.on_feedback(clock.now(), feedback(2_000));
    let out = run(&mut pump, &clock, 100 * MS, |_, _| {});
    let marks: Vec<u8> = videos(&out).iter().map(|v| v.1).collect();
    assert_eq!(marks, vec![2]);
}

#[test]
fn the_pump_sleeps_until_a_requested_key_frame_is_allowed() {
    let start = Instant::now();
    let clock = Clock::new(start);
    let mut pump = pump_with_a_frame(&clock);
    pump.picture.attach(start, None);
    pump.picture.on_feedback(start, feedback(2_000));
    let mut asked = false;
    let mut at = Vec::new();
    let out = run(&mut pump, &clock, 2000 * MS, |p, now| {
        // Asked for 200 ms in, under a second after the first key frame (at 10 ms).
        if !asked && now >= start + 200 * MS {
            asked = true;
            p.on_feedback(
                now,
                Feedback {
                    keyframe: true,
                    ..feedback(2_000)
                },
            );
        }
        at.push(now);
    });
    assert_eq!(videos(&out), vec![(true, 1), (true, 1)]);
    // The pump woke for it exactly when the gap was over.
    assert!(at.contains(&(start + 1010 * MS)), "{at:?}");
}

#[test]
fn a_view_that_grows_past_the_decode_limit_waits_for_a_rung_that_fits() {
    // At the start's rung (half size) the focus region is 960 x 720 and fits; the whole
    // screen is 1720 x 720 and does not.
    const LIMIT: u32 = 1_000_000;
    let pixels = |(w, h): (u16, u16)| u32::from(w) * u32::from(h);
    let t = Instant::now();
    let mut p = Picture::new(
        Config {
            focus: Some(FOCUS),
            max_decode_pixels: Some(LIMIT),
            ..Config::default()
        },
        t,
    );
    let mut e = FakeEncoder::new();
    p.set_view_mode(ViewMode::Focus);
    p.on_capture(t, captured(Some(1)));
    p.attach(t, None);
    p.on_feedback(t, feedback(2_000));
    p.poll(t, &mut e);
    let out = drain(&mut p);
    assert_eq!(screens(&out)[0].encoded, (960, 720));
    assert_eq!(videos(&out), vec![(true, 1)]);

    // The PC locks 100 ms in: the view is the whole screen, and its first picture comes
    // before the ladder's next tick.
    p.set_desktop(Desktop::Lock);
    let now = t + 100 * MS;
    p.on_capture(now, captured(Some(2)));
    let mut out = Vec::new();
    for ms in (100..500).step_by(50) {
        p.poll(t + ms * MS, &mut e);
        out.extend(drain(&mut p));
    }
    assert!(screens(&out).is_empty(), "{out:?}");
    assert!(videos(&out).is_empty(), "{out:?}");
    assert_eq!(
        p.next_wake(),
        Some(t + 500 * MS),
        "nothing to wake for but the tick"
    );

    // The tick steps down to a rung that fits, says so, and the picture follows.
    p.poll(t + 500 * MS, &mut e);
    let out = drain(&mut p);
    let s = screens(&out);
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].desktop, s[0].rung), (Desktop::Lock, 4));
    assert_eq!(videos(&out), vec![(true, 2)]);
    assert!(e.requests.iter().all(|r| pixels(r.encoded) <= LIMIT));
    assert_eq!(e.requests.last().map(|r| r.encoded), Some(s[0].encoded));
}
