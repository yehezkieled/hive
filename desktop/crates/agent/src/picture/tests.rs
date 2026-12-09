use std::time::{Duration, Instant};

use hive_desktop_audit::FaultWord;
use hive_desktop_media::cursor::{RawShape, ShapeKind};
use hive_desktop_media::encode::{EncodeError, EncodeRequest, Encoded};
use hive_desktop_media::fake::{Clock, FakeCapture, FakeEncoder, Step};
use hive_desktop_media::{Bgra, CaptureError, Encoder, Feedback, PointerUpdate};
use hive_desktop_pipe::{Deframer, MEDIA_FRAME_MAX, media};
use hive_desktop_wire::msg::{CtlS2c, Desktop, Path};

use super::*;

const SIZE: (u16, u16) = (128, 72);
const STEP: Duration = Duration::from_millis(20);

/// The fake encoder under another name, to stand in for NVENC.
struct Named(&'static str, FakeEncoder);

impl Encoder<Bgra> for Named {
    fn encode(&mut self, frame: &Bgra, request: &EncodeRequest) -> Result<Encoded, EncodeError> {
        self.1.encode(frame, request)
    }

    fn name(&self) -> &'static str {
        self.0
    }
}

type Fake = Stream<FakeCapture, Named>;

fn engine(clock: &Clock, name: &'static str, failures: &[EncodeError]) -> Fake {
    let mut capture = FakeCapture::new(clock.clone(), SIZE);
    // A screen that keeps changing: a frame every 50 ms for 25 s.
    for i in 0..500u32 {
        capture.push(Step::Frame {
            after: Duration::from_millis(50),
            frame: Bgra::filled(SIZE.0, SIZE.1, [i as u8, 0, 0]),
            pointer: if i == 0 {
                pointer()
            } else {
                PointerUpdate::default()
            },
        });
    }
    let mut encoder = FakeEncoder::new();
    encoder.failures.extend(failures.iter().cloned());
    Stream::new(capture, Named(name, encoder), clock.now())
}

fn pointer() -> PointerUpdate {
    PointerUpdate {
        visible: Some(true),
        shape: Some(RawShape {
            kind: ShapeKind::Color,
            width: 2,
            height: 2,
            pitch: 8,
            hot: (0, 0),
            data: vec![255; 16],
        }),
    }
}

fn feedback(kbps: u32) -> Feedback {
    Feedback {
        kbps,
        rtt_ms: 200,
        loss_permille: 0,
        queue_ms: 0,
        keyframe: false,
        padding: true,
    }
}

/// What came out, sorted.
#[derive(Debug, Default)]
struct Seen {
    /// (capture time, key frame) of every VIDEO record.
    video: Vec<(u64, bool)>,
    /// Every RATES record, in order.
    rates: Vec<media::Rates>,
    reports: Vec<(u64, Report)>,
    logs: Vec<String>,
}

impl Seen {
    fn drain(&mut self, driver: &mut Driver) {
        while let Some(action) = driver.pop() {
            match action {
                Action::Video(bytes) => {
                    let mut d = Deframer::new(MEDIA_FRAME_MAX);
                    d.push(&bytes);
                    let frame = d.next_frame().unwrap().unwrap();
                    assert_eq!(frame.kind, media::VIDEO);
                    assert!(d.next_frame().unwrap().is_none(), "one record per action");
                    let us = u64::from_be_bytes(frame.body[..8].try_into().unwrap());
                    let key = match frame.body[8] {
                        0 => false,
                        1 => true,
                        other => panic!("key frame flag {other}"),
                    };
                    assert!(frame.body.len() > 9, "an empty frame");
                    self.video.push((us, key));
                }
                Action::Rates(bytes) => {
                    let mut d = Deframer::new(MEDIA_FRAME_MAX);
                    d.push(&bytes);
                    let frame = d.next_frame().unwrap().unwrap();
                    assert!(d.next_frame().unwrap().is_none(), "one record per action");
                    self.rates.push(media::Rates::decode(&frame).unwrap());
                }
                Action::Report(epoch, report) => self.reports.push((epoch, report)),
                Action::Log(line) => self.logs.push(line),
            }
        }
    }

    fn figures(&self) -> usize {
        self.reports
            .iter()
            .filter(|(_, r)| matches!(r, Report::Figures { .. }))
            .count()
    }

    fn faults(&self) -> Vec<FaultWord> {
        self.reports
            .iter()
            .filter_map(|(_, r)| match r {
                Report::Fault(w) => Some(*w),
                _ => None,
            })
            .collect()
    }

    fn logged(&self, part: &str) -> bool {
        self.logs.iter().any(|l| l.contains(part))
    }
}

/// Steps the engine as the Windows layer does, for `how_long`, and returns the last flow
/// that was not `Continue`.
fn run(
    driver: &mut Driver,
    engine: &mut dyn Engine,
    clock: &Clock,
    how_long: Duration,
    seen: &mut Seen,
) -> Flow {
    let end = clock.now() + how_long;
    while clock.now() < end {
        let result = engine.step(&mut || clock.now(), STEP);
        let flow = driver.after_step(clock.now(), result, engine);
        driver.tick(clock.now(), engine);
        seen.drain(driver);
        if flow != Flow::Continue {
            return flow;
        }
    }
    Flow::Continue
}

fn started(clock: &Clock, name: &'static str) -> (Driver, Fake, Seen) {
    let mut driver = Driver::new(clock.now());
    let mut engine = engine(clock, name, &[]);
    let mut seen = Seen::default();
    assert!(!driver.wants_engine());
    driver.command(clock.now(), Command::On, None);
    assert!(driver.wants_engine());
    driver.install(clock.now(), &mut engine, "test");
    seen.drain(&mut driver);
    (driver, engine, seen)
}

#[test]
fn the_picture_starts_on_feedback_with_screen_figures_the_pointer_and_a_key_frame() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    let flow = run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(2),
        &mut seen,
    );
    assert_eq!(flow, Flow::Continue);

    assert!(!seen.video.is_empty(), "{:?}", seen.logs);
    assert!(seen.video[0].1, "the first frame is a key frame");
    assert!(
        seen.video.windows(2).all(|w| w[1].0 > w[0].0),
        "capture times only go up"
    );
    assert!(seen.figures() >= 1);
    let Some((_, Report::Figures { encoded, rung, fps })) = seen
        .reports
        .iter()
        .find(|(_, r)| matches!(r, Report::Figures { .. }))
    else {
        unreachable!()
    };
    assert!((1..=4).contains(rung) && *fps > 0, "{rung} {fps}");
    assert!(encoded.0 <= SIZE.0 && encoded.1 <= SIZE.1 && encoded.0 % 2 == 0);
    assert!(
        seen.reports
            .iter()
            .any(|(_, r)| matches!(r, Report::Ctl(CtlS2c::CursorShape(_))))
    );
    assert!(
        seen.reports
            .iter()
            .any(|(_, r)| matches!(r, Report::Ctl(CtlS2c::CursorUse { visible: true, .. })))
    );
    assert!(
        seen.reports.iter().all(|(epoch, _)| *epoch == 1),
        "everything is for the first connection"
    );
    // No SCREEN of its own goes out: `gen` and SCREEN are the session helper's.
    assert!(
        !seen
            .reports
            .iter()
            .any(|(_, r)| matches!(r, Report::Ctl(CtlS2c::Screen(_))))
    );
    assert!(seen.logged("first FEEDBACK"));
    assert!(!seen.logged("no FEEDBACK"));
}

#[test]
fn what_the_ladder_asks_of_the_link_goes_to_the_net_helper_when_it_changes() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    assert!(seen.rates.is_empty(), "nothing before the first FEEDBACK");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(3),
        &mut seen,
    );
    let first = *seen.rates.first().expect("a RATES record after FEEDBACK");
    assert!(first.padding_kbps > 0 && first.desired_kbps >= first.padding_kbps);
    assert!(
        seen.rates.windows(2).all(|w| w[0] != w[1]),
        "sent only when it changes: {:?}",
        seen.rates
    );
}

#[test]
fn without_feedback_the_picture_starts_on_an_assumed_estimate_after_a_second() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_millis(900),
        &mut seen,
    );
    assert!(
        seen.video.is_empty(),
        "nothing before the ladder has an estimate"
    );
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(1),
        &mut seen,
    );
    assert!(seen.logged("no FEEDBACK from the net helper"));
    assert!(!seen.video.is_empty());
    assert!(seen.video[0].1);
}

#[test]
fn a_lost_capture_reopens_and_the_new_engine_carries_on_the_connection() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    driver.command(clock.now(), Command::Path(Path::Direct), Some(&mut engine));
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(2),
        &mut seen,
    );
    let before = seen.video.len();
    assert!(before > 0);
    let last = seen.video.last().unwrap().0;

    // The lock screen, two seconds into a capture of a still screen: the duplication is
    // lost.
    let mut lost = FakeCapture::new(clock.clone(), SIZE);
    lost.push(Step::Fail(CaptureError::Lost));
    let mut engine = Stream::new(lost, Named("fake", FakeEncoder::new()), clock.now());
    driver.install(clock.now(), &mut engine, "test");
    clock.advance(Duration::from_secs(2));
    let flow = run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(1),
        &mut seen,
    );
    assert_eq!(flow, Flow::Reopen(Duration::ZERO));
    assert!(seen.logged("capture lost"));

    // A fresh engine on the new desktop, a little later: no new FEEDBACK is needed.
    clock.advance(Duration::from_millis(300));
    driver.command(clock.now(), Command::Desktop(Desktop::Lock), None);
    let mut engine = engine_at(&clock);
    driver.install(clock.now(), &mut engine, "test");
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(1),
        &mut seen,
    );
    assert!(seen.video.len() > before, "{:?}", seen.logs);
    let (first_us, first_key) = seen.video[before];
    assert!(first_key, "a new encoder starts with a key frame");
    assert!(
        first_us > last,
        "capture times never go back across engines"
    );
    assert!(
        seen.video[before..].windows(2).all(|w| w[1].0 > w[0].0),
        "capture times only go up"
    );
}

fn engine_at(clock: &Clock) -> Fake {
    engine(clock, "fake", &[])
}

#[test]
fn nvenc_failing_three_frames_in_a_row_is_given_up_for_the_software_encoder() {
    let clock = Clock::new(Instant::now());
    let mut driver = Driver::new(clock.now());
    let failed = EncodeError::Failed("nvEncEncodePicture: 8".into());
    let mut engine = engine(&clock, "nvenc", &[failed.clone(), failed.clone(), failed]);
    let mut seen = Seen::default();
    driver.command(clock.now(), Command::On, None);
    driver.install(clock.now(), &mut engine, "test");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    assert!(!driver.force_software());
    let flow = run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(5),
        &mut seen,
    );
    assert_eq!(flow, Flow::Reopen(Duration::ZERO));
    assert!(driver.force_software());
    assert!(seen.logged("giving up NVENC"));
    assert!(seen.faults().is_empty());
}

#[test]
fn one_nvenc_failure_between_good_frames_is_not_given_up() {
    let clock = Clock::new(Instant::now());
    let mut driver = Driver::new(clock.now());
    let failed = EncodeError::Failed("once".into());
    let mut engine = engine(&clock, "nvenc", &[failed]);
    let mut seen = Seen::default();
    driver.command(clock.now(), Command::On, None);
    driver.install(clock.now(), &mut engine, "test");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    let flow = run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(3),
        &mut seen,
    );
    assert_eq!(flow, Flow::Continue);
    assert!(!driver.force_software());
    assert!(!seen.video.is_empty());
}

#[test]
fn nvenc_lost_three_times_in_a_minute_is_given_up() {
    let clock = Clock::new(Instant::now());
    let mut driver = Driver::new(clock.now());
    let mut seen = Seen::default();
    driver.command(clock.now(), Command::On, None);
    for n in 1..=3 {
        let mut engine = engine(
            &clock,
            "nvenc",
            &[EncodeError::Lost("device removed".into())],
        );
        driver.install(clock.now(), &mut engine, "test");
        driver.command(
            clock.now(),
            Command::Feedback(feedback(8_000)),
            Some(&mut engine),
        );
        let flow = run(
            &mut driver,
            &mut engine,
            &clock,
            Duration::from_secs(5),
            &mut seen,
        );
        assert_eq!(flow, Flow::Reopen(Duration::ZERO));
        assert_eq!(driver.force_software(), n == 3, "after loss {n}");
    }
}

#[test]
fn the_software_encoder_failing_ten_frames_in_a_row_is_the_encoder_fault_once() {
    let clock = Clock::new(Instant::now());
    let mut driver = Driver::new(clock.now());
    let failed = EncodeError::Failed("openh264".into());
    let mut engine = engine(&clock, "openh264", &vec![failed; 25]);
    let mut seen = Seen::default();
    driver.command(clock.now(), Command::On, None);
    driver.install(clock.now(), &mut engine, "test");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(5),
        &mut seen,
    );
    assert_eq!(seen.faults(), vec![FaultWord::Encoder]);
    assert!(
        !seen.video.is_empty(),
        "frames after the failures still go out"
    );
}

#[test]
fn a_capture_that_cannot_be_opened_for_a_minute_is_the_screen_fault_once_while_on() {
    let clock = Clock::new(Instant::now());
    let mut driver = Driver::new(clock.now());
    let mut seen = Seen::default();
    // Off: failures are only logged.
    for _ in 0..100 {
        let wait = driver.open_failed(clock.now(), "DuplicateOutput1: E_ACCESSDENIED");
        clock.advance(wait);
    }
    seen.drain(&mut driver);
    assert!(seen.faults().is_empty());

    driver.command(clock.now(), Command::On, None);
    let start = clock.now();
    while clock.now() < start + Duration::from_secs(150) {
        let wait = driver.open_failed(clock.now(), "DuplicateOutput1: E_ACCESSDENIED");
        assert!(wait <= Duration::from_secs(1));
        clock.advance(wait);
    }
    seen.drain(&mut driver);
    assert_eq!(seen.faults(), vec![FaultWord::Screen]);
    // Failures are logged sparingly.
    assert!(seen.logs.len() < 40, "{}", seen.logs.len());
}

#[test]
fn a_capture_lost_right_after_opening_is_retried_slowly_and_ends_in_the_screen_fault() {
    let clock = Clock::new(Instant::now());
    let mut driver = Driver::new(clock.now());
    let mut seen = Seen::default();
    driver.command(clock.now(), Command::On, None);
    let start = clock.now();
    let mut opened = 0;
    while clock.now() < start + Duration::from_secs(90) {
        let mut capture = FakeCapture::new(clock.clone(), SIZE);
        capture.push(Step::Fail(CaptureError::Lost));
        let mut engine = Stream::new(capture, Named("fake", FakeEncoder::new()), clock.now());
        driver.install(clock.now(), &mut engine, "test");
        opened += 1;
        let Flow::Reopen(wait) = run(&mut driver, &mut engine, &clock, STEP, &mut seen) else {
            panic!("a lost capture reopens");
        };
        assert!(wait >= Duration::from_millis(250), "{wait:?}");
        clock.advance(wait);
    }
    seen.drain(&mut driver);
    assert!(opened < 100, "{opened} opens in 90 s");
    assert_eq!(seen.faults(), vec![FaultWord::Screen]);
    assert!(seen.logs.len() < 30, "{:?}", seen.logs);
}

#[test]
fn a_capture_lost_after_frames_went_out_reopens_at_once_and_starts_a_new_minute() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    for _ in 0..5 {
        run(
            &mut driver,
            &mut engine,
            &clock,
            Duration::from_secs(50),
            &mut seen,
        );
        let mut capture = FakeCapture::new(clock.clone(), SIZE);
        capture.push(Step::Fail(CaptureError::Lost));
        let mut lost = Stream::new(capture, Named("fake", FakeEncoder::new()), clock.now());
        clock.advance(Duration::from_secs(2));
        driver.install(clock.now(), &mut lost, "test");
        clock.advance(Duration::from_secs(2));
        let flow = run(&mut driver, &mut lost, &clock, STEP, &mut seen);
        assert_eq!(flow, Flow::Reopen(Duration::ZERO));
        engine = engine_at(&clock);
        driver.install(clock.now(), &mut engine, "test");
    }
    seen.drain(&mut driver);
    assert!(
        seen.faults().is_empty(),
        "frames keep coming between the losses"
    );
}

#[test]
fn off_closes_the_engine_and_a_new_connection_has_a_new_epoch() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(1),
        &mut seen,
    );
    assert_eq!(
        driver.command(clock.now(), Command::Off, Some(&mut engine)),
        Flow::Close
    );
    assert!(!driver.wants_engine());
    // FEEDBACK for a connection that is gone is ignored.
    driver.command(clock.now(), Command::Feedback(feedback(9_000)), None);
    seen.drain(&mut driver);
    let reports = seen.reports.len();

    driver.command(clock.now(), Command::On, None);
    assert_eq!(driver.epoch(), 2);
    let mut engine = engine_at(&clock);
    driver.install(clock.now(), &mut engine, "test");
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(2),
        &mut seen,
    );
    assert!(seen.reports.len() > reports);
    assert!(seen.reports[reports..].iter().all(|(e, _)| *e == 2));
    assert!(
        seen.logged("no FEEDBACK"),
        "the new connection starts without one"
    );
}

#[test]
fn a_broken_media_pipe_stops_the_picture_for_good() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    assert_eq!(
        driver.command(
            clock.now(),
            Command::MediaBroken("write: broken pipe".into()),
            Some(&mut engine)
        ),
        Flow::Close
    );
    assert!(!driver.wants_engine());
    driver.command(clock.now(), Command::Off, None);
    driver.command(clock.now(), Command::On, None);
    assert!(!driver.wants_engine());
    seen.drain(&mut driver);
    assert!(seen.logged("media pipe"));
}

#[test]
fn a_summary_is_logged_every_ten_seconds_while_on() {
    let clock = Clock::new(Instant::now());
    let (mut driver, mut engine, mut seen) = started(&clock, "fake");
    driver.command(
        clock.now(),
        Command::Feedback(feedback(8_000)),
        Some(&mut engine),
    );
    run(
        &mut driver,
        &mut engine,
        &clock,
        Duration::from_secs(21),
        &mut seen,
    );
    let summaries = seen
        .logs
        .iter()
        .filter(|l| l.starts_with("picture: "))
        .count();
    assert_eq!(summaries, 2, "{:?}", seen.logs);
    // What the link is asked for is in the summary, not a line for every change of it.
    assert!(
        seen.logs
            .iter()
            .filter(|l| l.starts_with("picture: "))
            .all(|l| l.contains("probing towards")),
        "{:?}",
        seen.logs
    );
    assert!(
        seen.logs
            .iter()
            .filter(|l| l.contains("towards"))
            .all(|l| l.starts_with("picture: ")),
        "{:?}",
        seen.logs
    );
}

#[test]
fn flows_combine_to_the_most_drastic() {
    let ms = Duration::from_millis;
    assert_eq!(worst(Flow::Continue, Flow::Continue), Flow::Continue);
    assert_eq!(
        worst(Flow::Continue, Flow::Reopen(ms(5))),
        Flow::Reopen(ms(5))
    );
    assert_eq!(
        worst(Flow::Reopen(ms(1)), Flow::Reopen(ms(5))),
        Flow::Reopen(ms(5))
    );
    assert_eq!(worst(Flow::Reopen(ms(1)), Flow::Close), Flow::Close);
}
