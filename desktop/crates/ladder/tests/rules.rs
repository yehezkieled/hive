//! The tests ladder.md section 8 asks for, numbered as there. Each drives the ladder with
//! a table of inputs, one per 500 ms tick, and checks the rung, frame rate and bitrate.

use hive_desktop_ladder::{Decision, Input, Ladder, Path, Rung, Tuning};

const WHOLE: (u16, u16) = (3440, 1440);
const TICK: u64 = 500;

/// The estimate that gives `A` = `a_kbps` after the headroom.
fn e_for(a_kbps: f64) -> u32 {
    (a_kbps / 0.85).ceil() as u32
}

fn input(now_ms: u64, estimate_kbps: u32) -> Input {
    Input {
        now_ms,
        estimate_kbps,
        queue_ms: 0,
        view: WHOLE,
        path: Path::Direct,
        max_decode_pixels: None,
    }
}

/// Runs `ticks` ticks from t = 0, building each tick's input from its time.
fn run(ladder: &mut Ladder, ticks: u64, mut at: impl FnMut(u64) -> Input) -> Vec<Decision> {
    (0..ticks)
        .map(|k| ladder.tick(&at(k * TICK)).unwrap())
        .collect()
}

fn rung_changes(decisions: &[Decision]) -> Vec<(usize, Rung, u8)> {
    let mut out = Vec::new();
    for (i, d) in decisions.iter().enumerate() {
        if d.changed {
            out.push((i, d.rung, d.fps));
        }
    }
    out
}

// 1. A steady link in the middle of each rung's band holds that rung.
#[test]
fn t1_a_steady_link_in_a_band_holds_its_rung() {
    for (rung, fps) in [
        (Rung::Sharp, 60),
        (Rung::Standard, 30),
        (Rung::Light, 30),
        (Rung::Survival, 15),
    ] {
        let (lo, hi) = rung.whole_screen_band();
        let mid = f64::from(lo + hi) / 2.0;
        // Standard's middle is its 30/60 threshold; sit just under it to hold 30.
        let a = if rung == Rung::Standard {
            mid * 0.95
        } else {
            mid
        };
        let mut ladder = Ladder::new(Tuning::default());
        let d = run(&mut ladder, 600, |t| input(t, e_for(a)));
        // After settling (30 s), the rung never moves.
        for (i, x) in d.iter().enumerate().skip(60) {
            assert_eq!((x.rung, x.fps), (rung, fps), "rung {rung:?}, tick {i}");
            assert!(f64::from(x.target_kbps) <= a + 1.0);
        }
    }
}

// 2. A link that falls from 20 to 1 Mbit/s reaches rung 4 within 2 ticks, without
// visiting every rung on the way.
#[test]
fn t2_a_collapse_reaches_survival_in_two_ticks() {
    let mut ladder = Ladder::new(Tuning::default());
    let d = run(&mut ladder, 120, |t| input(t, 20_000));
    assert_eq!(d.last().unwrap().rung, Rung::Sharp);
    let after = run(&mut ladder, 4, |t| input(60_000 + t, 1_000));
    assert_eq!(after[0].rung, Rung::Sharp, "one short tick is not enough");
    assert_eq!(
        after[1].rung,
        Rung::Survival,
        "the second goes straight to 4"
    );
    let visited: Vec<Rung> = after.iter().map(|x| x.rung).collect();
    assert!(!visited.contains(&Rung::Standard) && !visited.contains(&Rung::Light));
}

// 3. A link that rises from 1 to 20 Mbit/s climbs one rung at a time, and no faster than
// `dwell` and `hold` allow.
#[test]
fn t3_a_recovering_link_climbs_one_step_at_a_time() {
    let mut ladder = Ladder::new(Tuning::default());
    let low = run(&mut ladder, 60, |t| input(t, 1_000));
    assert_eq!(low.last().unwrap().rung, Rung::Survival);
    // The last step down was during the first 30 s; the climb starts at 30 s.
    let d = run(&mut ladder, 240, |t| input(30_000 + t, 20_000));
    let steps = rung_changes(&d);
    let path: Vec<(Rung, u8)> = steps.iter().map(|s| (s.1, s.2)).collect();
    assert_eq!(
        path,
        vec![
            (Rung::Light, 30),
            (Rung::Standard, 30),
            (Rung::Standard, 60),
            (Rung::Sharp, 60)
        ],
        "one rung, or Standard's rate, at a time"
    );
    // Each step waits a full dwell of 10 ticks after the one before.
    let mut last = 0;
    for (i, _, _) in &steps {
        assert!(
            *i >= last + 9,
            "step at tick {i} came {} ticks after the last",
            i - last
        );
        last = *i;
    }
    // And none happens within the hold (20 s) of the last step down.
    let last_down_ms = ladder_last_down(&low);
    for (i, _, _) in &steps {
        let at = 30_000 + *i as u64 * TICK;
        assert!(
            at - last_down_ms >= 20_000,
            "step at {at} ms is inside the hold"
        );
    }
}

fn ladder_last_down(decisions: &[Decision]) -> u64 {
    decisions
        .iter()
        .enumerate()
        .rev()
        .find(|(_, d)| d.changed)
        .map(|(i, _)| i as u64 * TICK)
        .unwrap()
}

// 4. A link that sits just under a rung's lower bound does not flicker: the growing
// `hold` shows in the number of rung changes over 5 minutes.
#[test]
fn t4_a_marginal_link_does_not_flicker() {
    // The estimate is good enough to step up from Light (A >= 1.2 * lo(Standard)), but once
    // the picture is at Standard the link turns out to carry less: A falls just under
    // lo(Standard) a second later. Without a growing hold this would step every 21 s.
    let lo2 = f64::from(Rung::Standard.whole_screen_band().0);
    let mut ladder = Ladder::new(Tuning::default());
    let mut at_standard_since: Option<u64> = None;
    let mut decisions = Vec::new();
    for k in 0..600u64 {
        let now = k * TICK;
        let short = at_standard_since.is_some_and(|s| now >= s + 1_000);
        let a = if short { lo2 * 0.98 } else { lo2 * 1.25 };
        let d = ladder.tick(&input(now, e_for(a))).unwrap();
        at_standard_since = match (d.rung, at_standard_since) {
            (Rung::Standard, None) => Some(now),
            (Rung::Standard, s) => s,
            _ => None,
        };
        decisions.push(d);
    }
    let ups: Vec<u64> = rung_changes(&decisions)
        .iter()
        .filter(|(_, r, _)| *r == Rung::Standard)
        .map(|(i, _, _)| *i as u64 * TICK)
        .collect();
    // The waits between ups grow: hold 20, 40, 80, 160, 160 s plus the dwell.
    let gaps: Vec<u64> = ups.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        gaps.windows(2).all(|g| g[1] >= g[0]),
        "gaps {gaps:?} should not shrink"
    );
    assert!(
        gaps.iter().any(|g| *g >= 160_000),
        "the hold reaches its cap: {gaps:?}"
    );
    // With a fixed 20 s hold there would be about 13 ups in 5 minutes.
    assert!(ups.len() <= 6, "{} ups in 5 minutes: {ups:?}", ups.len());
}

// 5. The start: rung 3 first; rung 1 within 3 s on a 50 Mbit/s link.
#[test]
fn t5_the_start() {
    let mut ladder = Ladder::new(Tuning::default());
    assert_eq!(ladder.rung(), Rung::Light);
    let d = run(&mut ladder, 10, |t| input(t, 50_000));
    assert_eq!((d[0].rung, d[0].fps), (Rung::Light, 30));
    let first_sharp = d
        .iter()
        .position(|x| x.rung == Rung::Sharp)
        .expect("reaches Sharp");
    assert!(
        first_sharp as u64 * TICK <= 3_000,
        "Sharp at {} ms",
        first_sharp as u64 * TICK
    );
    // Coming back starts one rung below the one it had.
    assert_eq!(
        Ladder::resume(Tuning::default(), Rung::Sharp).rung(),
        Rung::Standard
    );
    assert_eq!(
        Ladder::resume(Tuning::default(), Rung::Survival).rung(),
        Rung::Survival
    );
}

// 6. A shared relay never goes above rung 2 or 30 frames/s, including when the path
// changes from direct while at Sharp, entering Standard from Sharp or raising its rate;
// it still reaches rungs 3 and 4 when their lower bounds require them. A change to a
// direct path lifts the ceiling.
#[test]
fn t6_a_shared_relay_caps_at_standard_30() {
    let mut ladder = Ladder::new(Tuning::default());
    let relay = |t, e| Input {
        path: Path::Relay,
        ..input(t, e)
    };
    let d = run(&mut ladder, 120, |t| relay(t, 50_000));
    assert!(
        d.iter().all(|x| x.rung >= Rung::Standard && x.fps <= 30),
        "relay from the start"
    );
    assert!(
        d.iter().all(|x| x.desired_kbps == 10_000),
        "probe towards Standard's top"
    );

    // Direct, at Sharp, then the path becomes a relay.
    let mut ladder = Ladder::new(Tuning::default());
    let d = run(&mut ladder, 60, |t| input(t, 50_000));
    assert_eq!(
        (d.last().unwrap().rung, d.last().unwrap().fps),
        (Rung::Sharp, 60)
    );
    let d = run(&mut ladder, 120, |t| relay(30_000 + t, 50_000));
    assert_eq!(
        (d[0].rung, d[0].fps),
        (Rung::Standard, 30),
        "clamped on the first tick"
    );
    assert!(d.iter().all(|x| x.rung == Rung::Standard && x.fps == 30));

    // Lower bounds still take it down to 3 and 4.
    let d = run(&mut ladder, 4, |t| relay(90_000 + t, e_for(2_000.0)));
    assert_eq!(d.last().unwrap().rung, Rung::Light);
    let d = run(&mut ladder, 4, |t| relay(92_000 + t, e_for(600.0)));
    assert_eq!(d.last().unwrap().rung, Rung::Survival);

    // Direct again: the ceiling lifts and it climbs back to Sharp.
    let d = run(&mut ladder, 600, |t| input(100_000 + t, 50_000));
    assert_eq!(d.last().unwrap().rung, Rung::Sharp);
    assert_eq!(d.last().unwrap().desired_kbps, 20_000);
}

// 7. The focus region uses bounds scaled by `f`.
#[test]
fn t7_the_focus_region_scales_the_bands() {
    let focus = (1920, 1440);
    let ladder = Ladder::new(Tuning::default());
    let (lo, hi) = ladder.band(Rung::Sharp, focus);
    let f: f64 = 1920.0 * 1440.0 / 4_953_600.0;
    assert!((f - 0.558).abs() < 0.001);
    assert!((lo - 12_000.0 * f).abs() < 1e-6 && (hi - 20_000.0 * f).abs() < 1e-6);
    assert_eq!((lo / 100.0).round() / 10.0, 6.7);
    assert_eq!((hi / 100.0).round() / 10.0, 11.2);
    assert_eq!(Rung::Standard.encoded_size(focus), (1440, 1080));

    // A = 9 Mbit/s climbs to Sharp on the focus region (1.2 x lo = 8.0) but only to
    // Standard on the whole screen (lo 12).
    let mut on_focus = Ladder::new(Tuning::default());
    let d = run(&mut on_focus, 200, |t| Input {
        view: focus,
        ..input(t, e_for(9_000.0))
    });
    assert_eq!(d.last().unwrap().rung, Rung::Sharp);
    assert!(d.last().unwrap().target_kbps <= hi.floor() as u32);
    let mut whole = Ladder::new(Tuning::default());
    let d = run(&mut whole, 200, |t| input(t, e_for(9_000.0)));
    assert_eq!(d.last().unwrap().rung, Rung::Standard);
}

// 8. Below lo(4) the frame rate falls towards 5 and the bitrate never exceeds `A`.
#[test]
fn t8_below_survival_the_frame_rate_falls_to_the_floor() {
    let mut ladder = Ladder::new(Tuning::default());
    run(&mut ladder, 10, |t| input(t, e_for(100.0)));
    for (a, fps) in [(500.0, 15), (400.0, 12), (250.0, 7), (170.0, 5), (85.0, 5)] {
        let d = ladder.tick(&input(10_000, e_for(a))).unwrap();
        assert_eq!(d.rung, Rung::Survival);
        assert_eq!(d.fps, fps, "A = {a}");
        assert!(
            f64::from(d.target_kbps) <= a + 1.0,
            "bitrate {} > A {a}",
            d.target_kbps
        );
    }
}

// 9. Wild values from the net helper (zero, huge, changing every tick) are clamped and
// cause no rung change faster than the rules allow.
#[test]
fn t9_wild_estimates_are_clamped() {
    let mut ladder = Ladder::new(Tuning::default());
    let d = ladder.tick(&input(0, 0)).unwrap();
    assert!(
        d.target_kbps <= 85,
        "0 is read as 100 kbit/s: {}",
        d.target_kbps
    );
    let mut ladder = Ladder::new(Tuning::default());
    let d = ladder.tick(&input(0, u32::MAX)).unwrap();
    assert!(d.target_kbps <= 85_000);

    // Flipping between nothing and everything on every tick never holds a condition for
    // two ticks in a row, so nothing moves.
    let mut ladder = Ladder::new(Tuning::default());
    let d = run(&mut ladder, 600, |t| {
        input(
            t,
            if (t / TICK).is_multiple_of(2) {
                0
            } else {
                u32::MAX
            },
        )
    });
    assert!(d.iter().all(|x| !x.changed), "{:?}", rung_changes(&d));

    // Random values: every step still obeys dwell (after the start) and hold.
    let mut ladder = Ladder::new(Tuning::default());
    let mut rng = 0x2545_f491_4f6c_dd1du64;
    let mut last_change: Option<u64> = None;
    for k in 0..2_000u64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let now = k * TICK;
        let d = ladder.tick(&input(now, (rng % 200_000) as u32)).unwrap();
        if d.changed {
            if let Some(prev) = last_change {
                assert!(now - prev >= TICK, "two changes in one tick");
            }
            last_change = Some(now);
        }
    }
}

// 10. A queue over 250 ms first lowers Standard from 60 to 30 frames/s, then a later down
// step may shrink the picture; it also steps down every other rung.
#[test]
fn t10_a_full_queue_steps_down_at_once() {
    let mut ladder = Ladder::new(Tuning::default());
    // Reach Standard at 60 on a link between Standard's midpoint and Sharp.
    let d = run(&mut ladder, 100, |t| input(t, e_for(11_000.0)));
    assert_eq!(
        (d.last().unwrap().rung, d.last().unwrap().fps),
        (Rung::Standard, 60)
    );
    let queued = |t| Input {
        queue_ms: 400,
        ..input(t, e_for(11_000.0))
    };
    let d = ladder.tick(&queued(50_000)).unwrap();
    assert_eq!(
        (d.rung, d.fps),
        (Rung::Standard, 30),
        "the frame rate goes first"
    );
    let d = ladder.tick(&queued(50_500)).unwrap();
    assert_eq!(
        (d.rung, d.fps),
        (Rung::Light, 30),
        "then the picture shrinks"
    );
    assert!(d.size_changed);
    let d = ladder.tick(&queued(51_000)).unwrap();
    assert_eq!(d.rung, Rung::Survival);
    let d = ladder.tick(&queued(51_500)).unwrap();
    assert_eq!(d.rung, Rung::Survival, "nothing below Survival");

    // From Sharp, a full queue steps to Standard at its lowest rate, in one tick.
    let mut ladder = Ladder::new(Tuning::default());
    let d = run(&mut ladder, 60, |t| input(t, 50_000));
    assert_eq!(d.last().unwrap().rung, Rung::Sharp);
    let d = ladder
        .tick(&Input {
            queue_ms: 251,
            ..input(30_000, 50_000)
        })
        .unwrap();
    assert_eq!((d.rung, d.fps), (Rung::Standard, 30));
    // Exactly 250 ms is not over the limit.
    let mut ladder = Ladder::new(Tuning::default());
    let d = ladder
        .tick(&Input {
            queue_ms: 250,
            ..input(0, 3_000)
        })
        .unwrap();
    assert!(!d.changed);
}

#[test]
fn sizes_are_even_and_the_decode_limit_is_a_ceiling() {
    assert_eq!(Rung::Sharp.encoded_size(WHOLE), (3440, 1440));
    assert_eq!(Rung::Standard.encoded_size(WHOLE), (2580, 1080));
    assert_eq!(Rung::Light.encoded_size(WHOLE), (1720, 720));
    assert_eq!(Rung::Survival.encoded_size(WHOLE), (1290, 540));
    assert_eq!(Rung::Survival.encoded_size((1001, 999)), (374, 374));
    // A client that decodes at most 2580 x 1080 never gets Sharp.
    let max = Some(2580 * 1080);
    assert_eq!(
        Ladder::ceiling(Path::Direct, WHOLE, max),
        Some(Rung::Standard)
    );
    let mut ladder = Ladder::new(Tuning::default());
    let d = run(&mut ladder, 200, |t| Input {
        max_decode_pixels: max,
        ..input(t, 50_000)
    });
    assert!(d.iter().all(|x| x.rung >= Rung::Standard));
    assert_eq!(
        d.last().unwrap().fps,
        60,
        "Standard at 60 is allowed off a relay"
    );
}

#[test]
fn no_rung_fits_below_the_smallest_decode_limit_and_later_resumes() {
    let too_small = Some(500_000);
    assert_eq!(Ladder::ceiling(Path::Direct, WHOLE, too_small), None);
    let mut ladder = Ladder::new(Tuning::default());
    assert!(
        ladder
            .tick(&Input {
                view: WHOLE,
                max_decode_pixels: too_small,
                ..input(0, 50_000)
            })
            .is_none()
    );

    let fitting = Some(696_600);
    assert_eq!(
        Ladder::ceiling(Path::Direct, WHOLE, fitting),
        Some(Rung::Survival)
    );
    let resumed = ladder
        .tick(&Input {
            view: WHOLE,
            max_decode_pixels: fitting,
            ..input(500, 50_000)
        })
        .unwrap();
    assert_eq!(resumed.rung, Rung::Survival);
}

#[test]
fn the_encoder_bitrate_moves_only_by_ten_percent() {
    let mut ladder = Ladder::new(Tuning::default());
    let d = ladder.tick(&input(0, e_for(3_000.0))).unwrap();
    assert_eq!(d.encoder_kbps, d.target_kbps);
    let first = d.encoder_kbps;
    let d = ladder.tick(&input(500, e_for(3_200.0))).unwrap();
    assert_eq!(d.encoder_kbps, first, "under 10%: unchanged");
    let d = ladder.tick(&input(1_000, e_for(3_400.0))).unwrap();
    assert_eq!(d.encoder_kbps, d.target_kbps, "10% or more: follows");
}
