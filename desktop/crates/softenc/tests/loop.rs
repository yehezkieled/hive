//! The capture loop end to end on Linux: a scripted screen, the picture's rules and the
//! real software encoder, with every frame decoded again.

use std::time::Duration;

use hive_desktop_media::fake::{Clock, FakeCapture, Step};
use hive_desktop_media::{Bgra, Config, Feedback, Out, Picture, PointerUpdate, Pump};
use hive_desktop_softenc::SoftEncoder;
use hive_desktop_wire::msg::CtlS2c;
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

#[test]
fn a_scripted_screen_arrives_decodable_at_the_rungs_size() {
    let start = std::time::Instant::now();
    let clock = Clock::new(start);
    let size = (640, 360);
    let mut capture = FakeCapture::new(clock.clone(), size);
    for (i, ms) in [(1u8, 5u64), (2, 200), (3, 900)] {
        let mut frame = Bgra::filled(size.0, size.1, [30, 30, 30]);
        frame.fill(u16::from(i) * 100, 100, 80, 80, [0, 200, 0]);
        capture.push(Step::Frame {
            after: Duration::from_millis(ms),
            frame,
            pointer: PointerUpdate::default(),
        });
    }
    let mut pump = Pump::new(
        capture,
        SoftEncoder::new(),
        Picture::new(Config::default(), start),
    );
    pump.picture.on_feedback(
        start,
        Feedback {
            kbps: 2_000,
            ..Feedback::default()
        },
    );
    pump.picture.attach(start, None);
    let mut now = {
        let c = clock.clone();
        move || c.now()
    };
    let mut out = Vec::new();
    while clock.now() < start + Duration::from_secs(2) {
        pump.step(&mut now, Duration::from_millis(50)).unwrap();
        out.extend(std::iter::from_fn(|| pump.pop()));
    }
    // Every frame decodes at the size of the SCREEN sent before it, and a new size
    // starts with a key frame. (The view is small, so the ladder climbs as it goes.)
    let mut decoder = Decoder::new().unwrap();
    let mut size_now = None;
    let mut size_of_last_frame = None;
    let mut frames = 0;
    for o in &out {
        match o {
            Out::Ctl(CtlS2c::Screen(s)) => size_now = Some(s.encoded),
            Out::Video { keyframe, data, .. } => {
                let want = size_now.expect("SCREEN before the first frame");
                if size_of_last_frame != Some(want) {
                    assert!(*keyframe, "a new size starts with a key frame");
                }
                let yuv = decoder.decode(data).unwrap().expect("a picture");
                let (w, h) = yuv.dimensions();
                assert_eq!((w as u16, h as u16), want);
                size_of_last_frame = Some(want);
                frames += 1;
            }
            _ => {}
        }
    }
    assert!(frames >= 3, "{frames}");
}
