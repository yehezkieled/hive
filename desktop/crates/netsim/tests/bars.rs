//! ladder.md section 7's bars, as tests: checkpoint 3.1's runs of 5 minutes for each
//! profile, with the test agent and the scripted client signed off over the profile's
//! emulated link, on the PC's real 3440 × 1440 screen. The driver and what it assumes are
//! in `harness/mod.rs`.
//!
//! A run is not the same from one process to the next, even with the same seed: `str0m`'s
//! keys and ids change the size and number of the first packets, which moves the seeded
//! loss onto other packets. So each bar runs on several seeds, and a bar is asserted only
//! where it holds on all of them. The bars not met yet are `#[ignore]`d tests that keep the
//! bar as written, with the numbers measured; they are not lowered.
//!
//! `cargo test -p hive-desktop-netsim --release --test bars -- --include-ignored
//! --nocapture` prints, for each run, the rungs visited, tap-to-screen and the longest
//! freeze. `NETSIM_TRACE=1` adds a line a second (the link, the estimate, what was sent,
//! the ladder); `NETSIM_TAPS=1` adds each tap's way up and way down.

mod harness;

use std::time::Duration;

use harness::{
    Outcome, Scenario, WARM_UP, check_freezes, check_recovery, check_rung, check_taps, report, run,
};
use hive_desktop_netsim::Profile;

/// Checkpoint 3.1: each profile runs for 5 minutes.
const LENGTH: Duration = Duration::from_secs(300);

/// The seeds each bar runs on.
const SEEDS: [u64; 3] = [0x5EED_0001, 0x5EED_0002, 0x5EED_0003];

/// Runs `profile` once for each seed.
fn runs(profile: &Profile) -> Vec<Outcome> {
    SEEDS
        .iter()
        .map(|seed| run(&Scenario::bars(profile.clone(), *seed, LENGTH)))
        .collect()
}

/// Checks every run, printing each run's summary, and fails with every miss.
fn bars(name: &str, profile: &Profile, check: impl Fn(&Outcome) -> Vec<Result<(), String>>) {
    let outs = runs(profile);
    let checks: Vec<Result<(), String>> = outs
        .iter()
        .zip(SEEDS)
        .flat_map(|(out, seed)| {
            check(out)
                .into_iter()
                .map(move |c| c.map_err(|e| format!("seed {seed:#x}: {e}")))
        })
        .collect();
    for out in &outs[..outs.len() - 1] {
        eprintln!("{}", out.summary(profile, LENGTH));
    }
    report(name, &outs[outs.len() - 1], profile, LENGTH, &checks);
}

#[test]
fn profile_a_holds_rung_2() {
    let profile = Profile::a();
    bars("A", &profile, |out| vec![check_rung(out, 2)]);
}

/// ladder.md's bar for A. Not met: p95 is 260 to 290 ms over three seeds (p50 about 170 ms).
/// The tail is the way down: at rung 2 and 60 frames a second the picture is about 1,000
/// packets a second, so 0.1% loss loses about one a second, and every frame after it waits
/// about a round trip for the NACK and its resend; about one tap in seven lands in such a
/// wait. The press travels up in about 60 ms throughout.
#[test]
#[ignore = "misses: p95 260 to 290 ms against 250 ms, see the comment"]
fn profile_a_taps_under_250_ms() {
    let profile = Profile::a();
    bars("A", &profile, |out| {
        vec![check_taps(out, Duration::from_millis(250))]
    });
}

#[test]
fn profile_b_holds_rung_3() {
    let profile = Profile::b();
    bars("B", &profile, |out| vec![check_rung(out, 3)]);
}

/// ladder.md's proposed bar for B. Not met: p95 is 455 to 490 ms over three seeds (p50
/// about 265 ms). Both ways add to the tail: a lost press waits for the data channel to resend it
/// (up to about 900 ms with a resend lost too), and a lost video packet holds every frame
/// after it for a NACK and its resend at a 180 ms round trip. Nothing in protocol v1 or
/// the ladder shortens either.
#[test]
#[ignore = "misses: p95 455 to 490 ms against 350 ms, see the comment"]
fn profile_b_taps_under_350_ms() {
    let profile = Profile::b();
    bars("B", &profile, |out| {
        vec![check_taps(out, Duration::from_millis(350))]
    });
}

/// ladder.md's bar for B. Not met: seeds 1 and 2 hold in every run, but seed 3 still
/// freezes once for 1.07 s in about 1 run of 10 (8 of 76 measured runs, 5 of 26 in one
/// batch); that freeze is not fixed. The longest gap is otherwise 300 to 500 ms. There, one
/// burst of loss takes both a resend and its copy 20 ms later; the client gives up on the
/// packet about 600 ms after it was lost, and the key frame it then asks for takes another
/// round trip and its own sending time. Before resends were copied, seeds 2 and 3 froze in
/// most runs, for 1.07 to 1.37 s.
#[test]
#[ignore = "not met: seed 3 still freezes once for 1.07 s in about 1 run of 10, see the comment"]
fn profile_b_has_no_freeze_over_1_s() {
    let profile = Profile::b();
    bars("B", &profile, |out| {
        vec![check_freezes(out, &profile, LENGTH)]
    });
}

#[test]
fn profile_c_recovers_from_blackouts() {
    let profile = Profile::c();
    // Blackouts at 30 s, 90 s, 150 s, 210 s and 270 s, each 5 s.
    bars("C", &profile, |out| {
        vec![
            check_rung(out, 4),
            check_recovery(out, &profile, LENGTH),
            match &out.ended {
                None => Ok(()),
                Some(e) => Err(format!("the session must survive the blackouts: {e}")),
            },
        ]
    });
}

/// ladder.md's bar for C. Not met on every seed: the three bar seeds held in about 100 runs
/// since resends are copied (0 misses, the longest gap 600 to 800 ms); before, some runs
/// froze once for 1.1 to 1.7 s. On other seeds it still misses when every NACK for a packet
/// is lost on the way up, about 2 runs in 30: the agent never hears of the loss, the client
/// gives up on it about 1 s after it was lost, and the key frame it then asks for takes
/// about 600 ms more.
#[test]
#[ignore = "held on the bar seeds in about 100 runs, but misses on other seeds in about 2 runs of 30; see the comment"]
fn profile_c_has_no_freeze_over_1_s_outside_the_blackouts() {
    let profile = Profile::c();
    bars("C", &profile, |out| {
        vec![check_freezes(out, &profile, LENGTH)]
    });
}

#[test]
fn the_freeze_check_catches_a_freeze() {
    let profile = Profile::c();
    let end = Duration::from_secs(40);
    let mut out = Outcome::default();
    // Frames every 33 ms, a 1.5 s gap at 22 s, then the blackout at 30 to 35 s with the
    // picture back at 36 s.
    let mut t = WARM_UP;
    while t < end {
        let frozen = (t >= Duration::from_secs(22) && t < Duration::from_millis(23_500))
            || (t >= Duration::from_secs(30) && t < Duration::from_secs(36));
        if !frozen {
            out.shown.push(t);
        }
        t += Duration::from_millis(33);
    }
    let err = check_freezes(&out, &profile, end).unwrap_err();
    assert!(err.contains("frozen from 21.98"), "{err}");
    assert_eq!(check_recovery(&out, &profile, end), Ok(()));
    // Without the 1.5 s gap, the blackout alone passes; back 4 s after it would not.
    let ok: Vec<Duration> = (0..600)
        .map(|i| WARM_UP + Duration::from_millis(33 * i))
        .filter(|t| *t < Duration::from_secs(30) || *t >= Duration::from_secs(36))
        .filter(|t| *t < end)
        .collect();
    out.shown = ok.clone();
    assert_eq!(check_freezes(&out, &profile, end), Ok(()));
    assert_eq!(check_recovery(&out, &profile, end), Ok(()));
    out.shown = ok
        .into_iter()
        .filter(|t| *t < Duration::from_secs(30) || *t >= Duration::from_secs(39))
        .collect();
    assert_eq!(check_freezes(&out, &profile, end), Ok(()));
    assert!(
        check_recovery(&out, &profile, end)
            .unwrap_err()
            .contains("picture back")
    );
}
