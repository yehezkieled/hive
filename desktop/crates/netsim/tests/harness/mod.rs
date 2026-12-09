//! The simulator's driver, shared by the tests: the test agent and the scripted client,
//! signed off, over one profile's emulated link, with taps, a moving or still picture and a
//! link that may change during the run.
//!
//! What is measured, and the assumptions that go with it (each `[UNSURE]` until real
//! traces exist):
//!
//! - **Shown frames.** A frame is shown 16 ms after it arrives (decode and paint). A key
//!   frame starts a chain; a frame that is not contiguous with the one before breaks it,
//!   and nothing is shown until the next key frame. While the chain is broken the client
//!   asks for a key frame (PLI) at most every 300 ms, as a browser's decoder would.
//! - **Encoding.** The test agent's synthetic encoder makes frames of the size the ladder
//!   asks for, handed to the transport 15 ms after capture.
//! - **Taps.** About three times a second the client presses and releases the middle of
//!   one of the 12 blocks. Tap-to-screen is from sending the press to the first shown frame
//!   in which that block has changed.
//! - **Warm-up.** Bars are judged after the first 20 s, while the estimate finds the link.
//! - **Freezes.** A gap of more than 1 s between shown frames while the picture moves. In
//!   profile C a gap that overlaps a blackout is judged by the recovery bar instead: the
//!   last frame before it is less than 1 s before the blackout starts, and the picture is
//!   back within 3 s of its end.

// Each test file uses its own part of the driver.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use hive_desktop_client::{Session, SessionEvent, SignOff};
use hive_desktop_keys::IdentityKey;
use hive_desktop_ladder::Decision;
use hive_desktop_netsim::{Net, Profile, percentile};
use hive_desktop_rtc::sdp::AnswerScope;
use hive_desktop_test_agent::agent::{Credential, Device, Settings, TestAgent};
use hive_desktop_test_agent::encode::{Synthetic, read_synthetic};
use hive_desktop_wire::msg::{Button, CtlC2s, CtlS2c};
use hive_desktop_wire::signoff::Intent;

pub const AGENT: &str = "100.64.0.1:48446";
pub const PHONE: &str = "100.64.0.2:50000";
pub const ORIGIN: &str = "https://pc.tailnet.example:8446";
/// The PC's real screen.
pub const DESKTOP: (u16, u16) = (3440, 1440);

pub const WARM_UP: Duration = Duration::from_secs(20);
pub const SHOW: Duration = Duration::from_millis(16);
pub const ENCODE: Duration = Duration::from_millis(15);
pub const PLI_EVERY: Duration = Duration::from_millis(300);
pub const STEP: Duration = Duration::from_millis(1);

/// One tap: when the press was sent, which block, and when it was first shown.
#[derive(Debug, Clone, Copy)]
pub struct Tap {
    pub sent: Duration,
    pub block: usize,
    pub count: u8,
    pub applied: Option<Duration>,
    pub shown: Option<Duration>,
}

/// When the client taps.
#[derive(Debug, Clone, PartialEq)]
pub enum Taps {
    /// About three times a second from 3 s in, not in step with the frames.
    Steady,
    /// At these times only.
    At(Vec<Duration>),
}

/// What a run does.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub profile: Profile,
    pub seed: u64,
    pub length: Duration,
    pub desktop: (u16, u16),
    pub taps: Taps,
    /// From each time on, whether the picture moves. It moves from the start unless the
    /// first entry says otherwise.
    pub motion: Vec<(Duration, bool)>,
    /// At each time, the bottleneck's new rate both ways, kbit/s.
    pub link: Vec<(Duration, u32)>,
}

impl Scenario {
    /// The bars' run: a moving picture, steady taps, the profile's link throughout.
    pub fn bars(profile: Profile, seed: u64, length: Duration) -> Scenario {
        Scenario {
            profile,
            seed,
            length,
            desktop: DESKTOP,
            taps: Taps::Steady,
            motion: Vec::new(),
            link: Vec::new(),
        }
    }
}

/// What a run saw.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Every rung and frame rate the agent announced in SCREEN, with when it arrived.
    pub rungs: Vec<(Duration, u8, u8)>,
    /// When each frame arrived at the client, shown or not.
    pub arrived: Vec<Duration>,
    /// When each frame was shown.
    pub shown: Vec<Duration>,
    pub taps: Vec<Tap>,
    /// Key frames asked for.
    pub plis: u32,
    pub ended: Option<String>,
    /// The agent's ladder decisions, each with when it was first seen.
    pub decisions: Vec<(Duration, Decision)>,
    /// For each whole second: encoded picture handed to the transport, and everything the
    /// agent put on the link, in bytes.
    pub video_bytes: Vec<u64>,
    pub wire_bytes: Vec<u64>,
}

impl Outcome {
    /// The worst rung (highest number) in force at any time after `from`.
    pub fn worst_rung_after(&self, from: Duration) -> Option<u8> {
        let before = self
            .rungs
            .iter()
            .rev()
            .find(|(t, _, _)| *t <= from)
            .map(|r| r.1);
        let after = self.rungs.iter().filter(|(t, _, _)| *t > from).map(|r| r.1);
        before.into_iter().chain(after).max()
    }

    /// The rungs visited after `from`, in order, each once per visit.
    pub fn rungs_visited(&self, from: Duration) -> Vec<(u8, u8)> {
        let before = self.rungs.iter().rev().find(|(t, _, _)| *t <= from);
        let after = self.rungs.iter().filter(|(t, _, _)| *t > from);
        let mut out: Vec<(u8, u8)> = Vec::new();
        for (_, r, f) in before.into_iter().chain(after) {
            if out.last() != Some(&(*r, *f)) {
                out.push((*r, *f));
            }
        }
        out
    }

    pub fn tap_times(&self, from: Duration) -> Vec<Duration> {
        self.taps
            .iter()
            .filter(|t| t.sent >= from)
            .map(|t| t.shown.map_or(Duration::MAX, |s| s - t.sent))
            .collect()
    }

    /// Gaps between shown frames after `from`, as (last shown, next shown).
    pub fn gaps(&self, from: Duration, end: Duration) -> Vec<(Duration, Duration)> {
        let mut times: Vec<Duration> = self
            .shown
            .iter()
            .copied()
            .filter(|t| *t >= from && *t <= end)
            .collect();
        times.insert(0, from);
        times.push(end);
        times.windows(2).map(|w| (w[0], w[1])).collect()
    }

    /// One line: the rungs visited, tap-to-screen, and the longest gap between shown
    /// frames. With blackouts, taps sent during one or in the 3 s after it, and gaps that
    /// touch one, are left out of the figures and reported apart.
    pub fn summary(&self, profile: &Profile, end: Duration) -> String {
        let windows = profile.blackout.map(|b| b.windows(end)).unwrap_or_default();
        let near_blackout = |t: Duration| {
            windows
                .iter()
                .any(|(s, e)| t >= *s && t < *e + Duration::from_secs(3))
        };
        let taps: Vec<Duration> = self
            .taps
            .iter()
            .filter(|t| t.sent >= WARM_UP && !near_blackout(t.sent))
            .map(|t| t.shown.map_or(Duration::MAX, |s| s - t.sent))
            .collect();
        let (blackout, other): (Vec<_>, Vec<_>) = self
            .gaps(WARM_UP, end)
            .into_iter()
            .partition(|(a, b)| windows.iter().any(|(s, e)| a < e && b > s));
        let longest = |g: &[(Duration, Duration)]| g.iter().map(|(a, b)| *b - *a).max();
        format!(
            "{}: rungs after warm-up {:?}, taps {} p50 {:?} p95 {:?}, longest gap {:?}{}, \
             frames shown {}, key frames asked {}, ended {:?}",
            profile.name,
            self.rungs_visited(WARM_UP),
            taps.len(),
            percentile(&taps, 50.0),
            percentile(&taps, 95.0),
            longest(&other).unwrap_or_default(),
            match longest(&blackout) {
                Some(g) => format!(" (with a blackout {g:?})"),
                None => String::new(),
            },
            self.shown.len(),
            self.plis,
            self.ended,
        )
    }
}

/// The test agent's settings for a scenario.
pub fn settings(s: &Scenario) -> Settings {
    let device = Device {
        label: "iPad".into(),
        address: PHONE.parse::<SocketAddr>().unwrap().ip(),
        credentials: vec![Credential {
            id: b"cred".to_vec(),
            public: [4; 65],
        }],
    };
    let mut settings = Settings::new(AGENT.parse().unwrap(), ORIGIN, vec![device]);
    settings.desktop = s.desktop;
    settings.path = s.profile.path;
    settings.encode_delay = ENCODE;
    settings.moving = s.motion.first().is_none_or(|(t, m)| !t.is_zero() || *m);
    settings
}

/// The agent and a client signed off over the scenario's link, not yet stepped.
pub fn connect(s: &Scenario, t0: Instant) -> Net<TestAgent, Session> {
    let identity = IdentityKey::generate().unwrap();
    let pinned = identity.public();
    let mut agent = TestAgent::new(settings(s), identity, Box::new(Synthetic::default()), t0);
    let (mut client, offer) = Session::new(
        t0,
        PHONE.parse().unwrap(),
        pinned,
        ORIGIN,
        Intent::Open,
        SignOff::Dev,
    )
    .unwrap();
    let answer = agent.offer(t0, &offer).unwrap();
    client.accept_answer(&answer, AnswerScope::Tailnet).unwrap();
    Net::new(agent, client, &s.profile, s.seed, t0)
}

/// Runs a scenario from the start.
pub fn run(s: &Scenario) -> Outcome {
    let mut net = connect(s, Instant::now());
    let mut out = Outcome::default();
    drive(&mut net, s, &mut out);
    out
}

/// Steps `net` to the scenario's end, recording into `out`.
pub fn drive(net: &mut Net<TestAgent, Session>, s: &Scenario, out: &mut Outcome) {
    let mut chain = false;
    let mut last_pli: Option<Duration> = None;
    let mut counts = [0u8; 12];
    let mut next_tap = Duration::from_secs(3);
    let mut planned = match &s.taps {
        Taps::Steady => Vec::new(),
        Taps::At(times) => times.clone(),
    };
    planned.sort();
    planned.reverse();
    let mut motion = s.motion.clone();
    motion.sort_by_key(|m| m.0);
    motion.reverse();
    let mut link = s.link.clone();
    link.sort_by_key(|l| l.0);
    link.reverse();
    let mut live = false;
    let (mut video0, mut wire0) = (net.a.video_bytes(), net.ab.bytes);
    let mut second = net.elapsed().as_secs();
    // NETSIM_TRACE prints each second: the link, what went on it, the ladder, the frames.
    let trace = std::env::var_os("NETSIM_TRACE").is_some();
    let (mut sent0, mut delivered0, mut shown0) = (net.ab.sent, net.ab.delivered, out.shown.len());
    while net.elapsed() < s.length {
        while motion.last().is_some_and(|m| m.0 <= net.elapsed()) {
            let (_, moving) = motion.pop().unwrap();
            net.a.set_moving(moving);
        }
        while link.last().is_some_and(|l| l.0 <= net.elapsed()) {
            let (_, kbps) = link.pop().unwrap();
            net.set_link_kbps(kbps);
        }
        net.step(STEP);
        let now = net.elapsed();
        if now.as_secs() != second {
            out.video_bytes.push(net.a.video_bytes() - video0);
            out.wire_bytes.push(net.ab.bytes - wire0);
            (video0, wire0) = (net.a.video_bytes(), net.ab.bytes);
            second = now.as_secs();
            if trace {
                let (sent, delivered) = (net.ab.sent - sent0, net.ab.delivered - delivered0);
                (sent0, delivered0) = (net.ab.sent, net.ab.delivered);
                let feedback = net.a.session_conn().and_then(|c| net.a.feedback(c));
                eprintln!(
                    "  {second:4} s: link {} kbit/s, estimate {:?} kbit/s, loss {:?} per 1000, \
                     wire {} kbit/s, video {} kbit/s, packets {sent} lost {}, ladder (rung, fps, \
                     target, encoder, padding) {:?}, shown {}, key frames asked {}",
                    net.ab.link_kbps(),
                    feedback.map(|f| f.kbps),
                    feedback.map(|f| f.loss_permille),
                    out.wire_bytes.last().unwrap_or(&0) * 8 / 1000,
                    out.video_bytes.last().unwrap_or(&0) * 8 / 1000,
                    sent.saturating_sub(delivered),
                    out.decisions.last().map(|(_, d)| (
                        d.rung.number(),
                        d.fps,
                        d.target_kbps,
                        d.encoder_kbps,
                        d.padding_kbps
                    )),
                    out.shown.len() - shown0,
                    out.plis,
                );
                shown0 = out.shown.len();
            }
        }
        if let Some(d) = net.a.session_conn().and_then(|c| net.a.decision(c))
            && out.decisions.last().is_none_or(|(_, last)| *last != d)
        {
            out.decisions.push((now, d));
        }
        while let Some(event) = net.b.poll_event() {
            match event {
                SessionEvent::Ready(_) => live = true,
                SessionEvent::Ctl(CtlS2c::Screen(sc)) => out.rungs.push((now, sc.rung, sc.fps)),
                SessionEvent::Frame(f) => {
                    out.arrived.push(now);
                    if f.keyframe {
                        chain = true;
                    } else if !f.contiguous {
                        chain = false;
                    }
                    if !chain {
                        continue;
                    }
                    let shown = now + SHOW;
                    out.shown.push(shown);
                    if let Some(state) = read_synthetic(&f.data) {
                        for tap in out.taps.iter_mut().filter(|t| t.shown.is_none()) {
                            if state.blocks[tap.block] == tap.count {
                                tap.shown = Some(shown);
                            }
                        }
                    }
                }
                SessionEvent::Ended(r) => out.ended = Some(format!("{r:?}")),
                SessionEvent::Disconnected => out.ended = Some("disconnected".into()),
                _ => {}
            }
        }
        let state = net.a.pattern().state();
        for tap in out.taps.iter_mut().filter(|t| t.applied.is_none()) {
            if state.blocks[tap.block] == tap.count {
                tap.applied = Some(now);
            }
        }
        if live && !chain && last_pli.is_none_or(|t| now - t >= PLI_EVERY) {
            net.b.transport().request_keyframe();
            last_pli = Some(now);
            out.plis += 1;
        }
        let due = match s.taps {
            Taps::Steady => now >= next_tap,
            Taps::At(_) => planned.last().is_some_and(|t| *t <= now),
        };
        if live && due {
            planned.pop();
            let i = out.taps.len();
            let block = (i * 5) % 12;
            let (px, py) = net.a.pattern().block_centre(block);
            let (w, h) = (u32::from(s.desktop.0), u32::from(s.desktop.1));
            let x = ((px * 65535 + (w - 1) / 2) / (w - 1)) as u16;
            let y = ((py * 65535 + (h - 1) / 2) / (h - 1)) as u16;
            let press = |down| CtlC2s::Button {
                gen_: 1,
                button: Button::Left,
                down,
                x,
                y,
            };
            net.b.send_ctl(&press(true));
            net.b.send_ctl(&press(false));
            counts[block] = counts[block].wrapping_add(1)
                % hive_desktop_test_agent::pattern::PALETTE.len() as u8;
            out.taps.push(Tap {
                sent: now,
                block,
                count: counts[block],
                applied: None,
                shown: None,
            });
            // About three a second, not in step with the frames.
            next_tap = now + Duration::from_millis(250 + (i as u64 * 137) % 100);
        }
    }
}

pub fn check_taps(out: &Outcome, bar: Duration) -> Result<(), String> {
    let taps = out.tap_times(WARM_UP);
    if taps.len() < 100 {
        return Err(format!("only {} taps after warm-up", taps.len()));
    }
    let p95 = percentile(&taps, 95.0).unwrap();
    if p95 >= bar {
        return Err(format!("tap-to-screen p95 {p95:?} is not under {bar:?}"));
    }
    Ok(())
}

pub fn check_rung(out: &Outcome, worst: u8) -> Result<(), String> {
    match out.worst_rung_after(WARM_UP) {
        Some(r) if r <= worst => Ok(()),
        r => Err(format!(
            "rung {r:?} after warm-up; rung {worst} or better must hold: {:?}",
            out.rungs
        )),
    }
}

/// Gaps over 1 s between shown frames after warm-up, outside the blackouts: a gap that
/// runs into a blackout counts if it began more than 1 s before it.
pub fn check_freezes(out: &Outcome, profile: &Profile, end: Duration) -> Result<(), String> {
    let windows = profile.blackout.map(|b| b.windows(end)).unwrap_or_default();
    let freezes: Vec<String> = out
        .gaps(WARM_UP, end)
        .into_iter()
        .filter_map(
            |(last, next)| match windows.iter().find(|(s, e)| last < *e && next > *s) {
                Some((s, _)) if s.saturating_sub(last) > Duration::from_secs(1) => Some(format!(
                    "frozen from {last:?}, more than 1 s before the blackout at {s:?}"
                )),
                Some(_) => None,
                None if next - last > Duration::from_secs(1) => {
                    Some(format!("frozen from {last:?} to {next:?}"))
                }
                None => None,
            },
        )
        .collect();
    if freezes.is_empty() {
        Ok(())
    } else {
        Err(freezes.join("; "))
    }
}

/// The picture is back within 3 s after each blackout ends.
pub fn check_recovery(out: &Outcome, profile: &Profile, end: Duration) -> Result<(), String> {
    let windows = profile.blackout.map(|b| b.windows(end)).unwrap_or_default();
    for (last, next) in out.gaps(WARM_UP, end) {
        if let Some((_, e)) = windows.iter().find(|(s, e)| last < *e && next > *s)
            && next > *e + Duration::from_secs(3)
            && *e + Duration::from_secs(3) <= end
        {
            return Err(format!(
                "picture back at {next:?}, more than 3 s after the blackout ended at {e:?}"
            ));
        }
    }
    Ok(())
}

pub fn report(
    name: &str,
    out: &Outcome,
    profile: &Profile,
    end: Duration,
    checks: &[Result<(), String>],
) {
    eprintln!("{}", out.summary(profile, end));
    if std::env::var_os("NETSIM_TAPS").is_some() {
        for t in &out.taps {
            eprintln!(
                "  tap {:?}: up {:?} down {:?}",
                t.sent,
                t.applied.map(|a| a - t.sent),
                t.shown.zip(t.applied).map(|(s, a)| s - a)
            );
        }
    }
    let failures: Vec<&String> = checks.iter().filter_map(|c| c.as_ref().err()).collect();
    assert!(
        failures.is_empty(),
        "profile {name} misses its bars: {failures:#?}"
    );
}
