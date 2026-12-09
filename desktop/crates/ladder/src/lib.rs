//! The quality ladder (`docs/desktop/ladder.md`), as a pure function of its inputs.
//!
//! Once every tick of 500 ms the session helper gives [`Ladder::tick`] the link estimate,
//! the send queue, the view and the path, and gets back the rung, the frame rate and the
//! bitrate to encode at. Nothing here reads a clock or touches Windows, so the same code
//! runs in the agent, in the Linux test agent and in the tests.
//!
//! Every number is a starting point (ladder.md section 4); they live in [`Tuning`] so
//! stage 3 can change them in one place. Changing one is not a protocol change.
//!
//! Where ladder.md's pseudo-code leaves a detail open, this code chooses as follows, and
//! the tests pin it:
//!
//! - "for N ticks in a row" counts consecutive ticks on which that condition held. Every
//!   counter starts again from zero when the rung or the frame rate changes, so each step
//!   waits its own `dwell` (or its own 2 ticks), measured against the new rung.
//! - The ceiling (the best rung allowed) also covers the largest picture the client can
//!   decode, and a rung better than the ceiling is brought down to it on any tick, not
//!   only on a shared relay; when no rung fits, the tick returns no picture.
//! - A frame rate is a whole number; the Survival floor `max(5, 15 * A / lo(4))` is
//!   rounded down.

#![forbid(unsafe_code)]

pub use hive_desktop_wire::msg::Path;

/// The four rungs (ladder.md section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rung {
    /// 1: scale 1, 60 frames/s.
    Sharp = 1,
    /// 2: scale 0.75, 30 or 60 frames/s.
    Standard = 2,
    /// 3: scale 0.5, 30 frames/s.
    Light = 3,
    /// 4: scale 0.375, 15 frames/s.
    Survival = 4,
}

impl Rung {
    /// Best to worst.
    pub const ALL: [Rung; 4] = [Rung::Sharp, Rung::Standard, Rung::Light, Rung::Survival];

    /// The rung for its number, 1 to 4.
    pub fn from_number(n: u8) -> Option<Rung> {
        Rung::ALL.get(usize::from(n).checked_sub(1)?).copied()
    }

    /// Its number, as `SCREEN.rung` carries it.
    pub fn number(self) -> u8 {
        self as u8
    }

    /// The name on the meter.
    pub fn name(self) -> &'static str {
        match self {
            Rung::Sharp => "Sharp",
            Rung::Standard => "Standard",
            Rung::Light => "Light",
            Rung::Survival => "Survival",
        }
    }

    /// One rung worse, if there is one.
    pub fn worse(self) -> Rung {
        Rung::from_number(self.number() + 1).unwrap_or(Rung::Survival)
    }

    /// One rung better, if there is one.
    pub fn better(self) -> Option<Rung> {
        Rung::from_number(self.number() - 1)
    }

    /// The scale as a fraction, so sizes are exact: 1, 3/4, 1/2, 3/8.
    pub fn scale(self) -> (u32, u32) {
        match self {
            Rung::Sharp => (1, 1),
            Rung::Standard => (3, 4),
            Rung::Light => (1, 2),
            Rung::Survival => (3, 8),
        }
    }

    /// The lowest frame rate: where any size change lands.
    pub fn lowest_fps(self) -> u8 {
        match self {
            Rung::Sharp => 60,
            Rung::Standard | Rung::Light => 30,
            Rung::Survival => 15,
        }
    }

    /// The bitrate band for the whole 3440 × 1440 screen, kbit/s.
    pub fn whole_screen_band(self) -> (u32, u32) {
        match self {
            Rung::Sharp => (12_000, 20_000),
            Rung::Standard => (5_000, 10_000),
            Rung::Light => (1_500, 4_000),
            Rung::Survival => (500, 1_200),
        }
    }

    /// The encoded size of a view at this rung: each side times the scale, rounded down
    /// to an even number.
    pub fn encoded_size(self, view: (u16, u16)) -> (u16, u16) {
        let (num, den) = self.scale();
        let side = |s: u16| {
            // num <= den, so the result is at most `s` and fits in u16.
            ((u32::from(s) * num / den) & !1) as u16
        };
        (side(view.0), side(view.1))
    }
}

/// The ladder's numbers (ladder.md section 4's table). Starting points, to be tuned.
#[derive(Debug, Clone, PartialEq)]
pub struct Tuning {
    /// How often the ladder runs, ms.
    pub tick_ms: u64,
    /// The share of the estimate given to the picture.
    pub headroom: f64,
    /// Ticks the link must be short before stepping down.
    pub down_ticks: u32,
    /// More than this many ms of picture waiting means the link is short right now.
    pub queue_limit_ms: u32,
    /// How far above the next rung's lower bound the link must be to step up.
    pub up_margin: f64,
    /// Ticks the link must stay good before stepping up.
    pub dwell_ticks: u32,
    /// The wait after a step down, ms, before it grows.
    pub hold_start_ms: u64,
    /// The longest the hold grows to, ms.
    pub hold_max_ms: u64,
    /// A step down this soon after a step up doubles the hold, ms.
    pub flicker_window_ms: u64,
    /// The hold returns to its start after this long with no step down, ms.
    pub quiet_reset_ms: u64,
    /// The least frame rate below Survival's lower bound.
    pub fps_floor: u8,
    /// The start: for this long, `dwell` is `start_dwell_ticks` and `hold` is 0, ms.
    pub start_ms: u64,
    /// `dwell` during the start.
    pub start_dwell_ticks: u32,
    /// The estimate is kept inside these bounds before use, kbit/s (the net helper is not
    /// trusted).
    pub estimate_bounds_kbps: (u32, u32),
    /// The whole screen's pixels: the bitrate bands are for this many.
    pub whole_screen_pixels: u32,
    /// The encoder's bitrate is raised only when the target is this share or more above
    /// it; it is lowered at once, so it never exceeds the budget.
    pub bitrate_change: f64,
    /// The longest a padding probe for the next rung runs, ms.
    pub probe_ms: u64,
    /// The wait before padding probes for the next rung again after a probe that made the
    /// estimate fall or ran its length without reaching the rung, ms: it doubles each time
    /// up to the second number, and returns to the first when the rung changes.
    pub probe_wait_ms: (u64, u64),
    /// An estimate below this share of the last tick's counts as a fall.
    pub estimate_fall: f64,
    /// Loss at or above this, per thousand packets, means the link is not clean: padding
    /// probes for the next rung only after `dwell_ticks` clean ticks in a row, and a probe
    /// running stops as on a fall.
    pub probe_loss_permille: u16,
    /// How many times what is sent the estimate can grow to (`str0m` grows it to at most
    /// 1.5 times the rate acknowledged); padding probes send enough for it to reach the
    /// next rung.
    pub estimate_growth: f64,
}

impl Default for Tuning {
    fn default() -> Tuning {
        Tuning {
            tick_ms: 500,
            headroom: 0.75,
            down_ticks: 2,
            queue_limit_ms: 250,
            up_margin: 1.2,
            dwell_ticks: 10,
            hold_start_ms: 20_000,
            hold_max_ms: 160_000,
            flicker_window_ms: 10_000,
            quiet_reset_ms: 300_000,
            fps_floor: 5,
            start_ms: 10_000,
            start_dwell_ticks: 2,
            estimate_bounds_kbps: (100, 100_000),
            whole_screen_pixels: 3440 * 1440,
            bitrate_change: 0.10,
            probe_ms: 15_000,
            probe_wait_ms: (20_000, 160_000),
            estimate_fall: 0.9,
            probe_loss_permille: 10,
            estimate_growth: 1.5,
        }
    }
}

/// A probe pads to at most this much over the current estimate: on the simulator's direct
/// profile, padding straight to what the next rung needs (1.34 times the estimate) went
/// over a 13 Mbit/s link, lost 230 packets in a second and froze the picture for about a
/// second; padding that climbs with the estimate does not.
const PROBE_OVER_ESTIMATE: f64 = 1.1;

/// What one tick reads (ladder.md section 3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Input {
    /// Time since the connection started, ms. Ticks are `tick_ms` apart.
    pub now_ms: u64,
    /// `E`: what the link is estimated to carry, kbit/s, as the net helper reported it.
    pub estimate_kbps: u32,
    /// Milliseconds of picture waiting to be sent.
    pub queue_ms: u32,
    /// The share of packets the far end reports lost, per thousand (0 when not known yet).
    pub loss_permille: u16,
    /// The view's width and height, desktop pixels.
    pub view: (u16, u16),
    /// The path the picture takes.
    pub path: Path,
    /// The largest picture, in pixels, the client can decode; `None` for no limit.
    pub max_decode_pixels: Option<u32>,
    /// The transport pads the picture now. It pads only while the picture moves
    /// (ladder.md section 5, rule 1), so a probe starts and runs only while this holds: on
    /// a still picture a probe sends nothing and would only be spent.
    pub padded: bool,
}

/// What one tick decides (ladder.md section 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decision {
    /// The rung.
    pub rung: Rung,
    /// The frame rate ceiling, frames/s.
    pub fps: u8,
    /// The bitrate the picture may use now: `min(A, hi(rung))`, kbit/s.
    pub target_kbps: u32,
    /// The bitrate the encoder is set to: never above the target. It follows the target
    /// down at once and up only when the target is 10% or more above it.
    pub encoder_kbps: u32,
    /// What the transport tops the sent rate up to with padding, kbit/s: the encoder's
    /// bitrate, or more while probing for the next rung (ladder.md section 4, "Asking the
    /// link for more").
    pub padding_kbps: u32,
    /// What the transport probes towards, kbit/s: while probing for the next rung, the
    /// estimate that rung needs; otherwise the target, so the transport's own probes, which
    /// burst above the estimate, run only when the ladder asks for more.
    pub desired_kbps: u32,
    /// The encoded picture's size for the view.
    pub encoded: (u16, u16),
    /// The picture's size changed this tick: send `SCREEN`, then a key frame.
    pub size_changed: bool,
    /// The rung or the frame rate changed this tick (`SCREEN` is resent at most twice a
    /// second for these).
    pub changed: bool,
}

fn band(tuning: &Tuning, rung: Rung, view: (u16, u16)) -> (f64, f64) {
    let f =
        f64::from(u32::from(view.0) * u32::from(view.1)) / f64::from(tuning.whole_screen_pixels);
    let (lo, hi) = rung.whole_screen_band();
    (f64::from(lo) * f, f64::from(hi) * f)
}

/// The ladder for one connection.
#[derive(Debug, Clone)]
pub struct Ladder {
    tuning: Tuning,
    rung: Rung,
    /// Standard's selected rate; every other rung runs at its lowest.
    fps: u8,
    hold_ms: u64,
    last_down_ms: Option<u64>,
    last_up_ms: Option<u64>,
    standard_low: u32,
    below_lo: u32,
    standard_good: u32,
    next_good: u32,
    encoder_kbps: Option<u32>,
    encoded: Option<(u16, u16)>,
    /// The estimate at the last tick, kbit/s.
    last_estimate: Option<u32>,
    /// Padding probes for the next rung: running since, and not before this time.
    probing: Option<u64>,
    probe_after_ms: u64,
    /// Ticks in a row with loss under `probe_loss_permille`.
    clean_ticks: u32,
    probe_wait_ms: u64,
    /// The rung the probes are for: their wait grows only while it stays the same.
    probe_for: Option<Rung>,
}

impl Ladder {
    /// A new connection: rung 3 at its lowest frame rate (ladder.md section 4, "The start").
    pub fn new(tuning: Tuning) -> Ladder {
        Ladder::starting_at(tuning, Rung::Light)
    }

    /// A client coming back within the grace period: one rung below the rung it had.
    pub fn resume(tuning: Tuning, had: Rung) -> Ladder {
        Ladder::starting_at(tuning, had.worse())
    }

    fn starting_at(tuning: Tuning, rung: Rung) -> Ladder {
        let hold_ms = tuning.hold_start_ms;
        let probe_wait_ms = tuning.probe_wait_ms.0;
        Ladder {
            tuning,
            rung,
            fps: rung.lowest_fps(),
            hold_ms,
            last_down_ms: None,
            last_up_ms: None,
            standard_low: 0,
            below_lo: 0,
            standard_good: 0,
            next_good: 0,
            encoder_kbps: None,
            encoded: None,
            last_estimate: None,
            probing: None,
            probe_after_ms: 0,
            clean_ticks: 0,
            probe_wait_ms,
            probe_for: None,
        }
    }

    /// The rung now.
    pub fn rung(&self) -> Rung {
        self.rung
    }

    /// The hold now, ms (the base value; it reads as 0 during the start).
    pub fn hold_ms(&self) -> u64 {
        self.hold_ms
    }

    /// The tuning in use.
    pub fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    /// A rung's bitrate band for a view, kbit/s: the whole-screen band times
    /// `view pixels / whole-screen pixels`.
    pub fn band(&self, rung: Rung, view: (u16, u16)) -> (f64, f64) {
        band(&self.tuning, rung, view)
    }

    /// The best rung allowed: Standard on a shared relay, and never a picture larger than
    /// the client decodes.
    pub fn ceiling(path: Path, view: (u16, u16), max_decode_pixels: Option<u32>) -> Option<Rung> {
        let path_ceiling = if path == Path::Relay {
            Rung::Standard
        } else {
            Rung::Sharp
        };
        Rung::ALL
            .into_iter()
            .filter(|r| *r >= path_ceiling)
            .find(|r| {
                let (w, h) = r.encoded_size(view);
                max_decode_pixels.is_none_or(|max| u32::from(w) * u32::from(h) <= max)
            })
    }

    fn set(&mut self, rung: Rung, fps: u8) {
        if (rung, fps) != (self.rung, self.fps) {
            self.rung = rung;
            self.fps = fps;
            self.standard_low = 0;
            self.below_lo = 0;
            self.standard_good = 0;
            self.next_good = 0;
        }
    }

    /// Runs one tick.
    pub fn tick(&mut self, input: &Input) -> Option<Decision> {
        let decision = self.decide(input);
        if decision.is_some() {
            let (lo_e, hi_e) = self.tuning.estimate_bounds_kbps;
            self.last_estimate = Some(input.estimate_kbps.clamp(lo_e, hi_e));
        }
        decision
    }

    /// What padding tops the sent rate up to, and what the transport probes towards
    /// (ladder.md section 4, "Asking the link for more"). An estimate grows only to a little
    /// more than what is sent, and the picture sends only the headroom's share of it, so
    /// without padding the estimate would stay where it first settled. While the next rung
    /// is out of reach and the link has not fallen or lost packets lately, padding sends
    /// enough for the estimate to reach it, but never more than 10% over the estimate: it
    /// climbs as the estimate does, so a probe never pushes far past what the link has
    /// shown it carries. A fall or loss while probing means the link is
    /// full, and a probe that runs its length without reaching the rung means the link has
    /// no more: either way the probe stops and waits, longer each time.
    fn padding(
        &mut self,
        input: &Input,
        estimate: u32,
        ceiling: Rung,
        held: bool,
        encoder_kbps: u32,
        target_kbps: u32,
    ) -> (u32, u32) {
        let t = &self.tuning;
        let now = input.now_ms;
        let lossy = input.loss_permille >= t.probe_loss_permille;
        self.clean_ticks = if lossy { 0 } else { self.clean_ticks + 1 };
        let fell = lossy
            || self
                .last_estimate
                .is_some_and(|l| f64::from(estimate) < t.estimate_fall * f64::from(l));
        let spent = self
            .probing
            .is_some_and(|since| now.saturating_sub(since) >= t.probe_ms);
        if (fell || spent) && self.probing.is_some() {
            self.probe_wait_ms = (self.probe_wait_ms * 2).min(t.probe_wait_ms.1);
            self.probing = None;
            self.probe_after_ms = now + self.probe_wait_ms;
        }
        // The picture went still: nothing is padded, so the probe tested nothing. It stops
        // without counting as failed, and may start again once the picture moves.
        if !input.padded {
            self.probing = None;
        }
        let next = self.rung.better().filter(|r| *r >= ceiling);
        // Probes that failed for one rung say nothing about another: after a step either
        // way, the wait starts again, and is no longer than its first length from now.
        if next != self.probe_for {
            self.probe_for = next;
            self.probing = None;
            self.probe_wait_ms = t.probe_wait_ms.0;
            self.probe_after_ms = self.probe_after_ms.min(now + self.probe_wait_ms);
        }
        let wanted = next.map(|r| t.up_margin * band(t, r, input.view).0 / t.headroom);
        let clean_needed = if now < t.start_ms {
            t.start_dwell_ticks
        } else {
            t.dwell_ticks
        };
        // A probe starts only once the hold allows a step up, and runs on after the
        // estimate reaches the need, through the dwell: without padding the estimate falls
        // back to what the picture sends before the dwell is over. It ends with the step
        // up, a fall or loss, or its length.
        let may_start = self.probing.is_some()
            || (held
                && input.padded
                && now >= self.probe_after_ms
                && self.clean_ticks >= clean_needed
                && wanted.is_some_and(|need| f64::from(estimate) < need));
        self.probing = if may_start && wanted.is_some() {
            Some(self.probing.unwrap_or(now))
        } else {
            None
        };
        match wanted.filter(|_| self.probing.is_some()) {
            Some(need) => (
                ((need / t.estimate_growth * 1.1)
                    .min(f64::from(estimate) * PROBE_OVER_ESTIMATE)
                    .floor() as u32)
                    .max(encoder_kbps),
                need.ceil() as u32,
            ),
            None => (encoder_kbps, target_kbps),
        }
    }

    fn decide(&mut self, input: &Input) -> Option<Decision> {
        let t = self.tuning.clone();
        let now = input.now_ms;
        let before = (self.rung, self.fps);
        let starting = now < t.start_ms;
        let dwell = if starting {
            t.start_dwell_ticks
        } else {
            t.dwell_ticks
        };
        let hold = if starting { 0 } else { self.hold_ms };

        let (lo_e, hi_e) = t.estimate_bounds_kbps;
        let estimate = input.estimate_kbps.clamp(lo_e, hi_e);
        let a = t.headroom * f64::from(estimate);
        let relay = input.path == Path::Relay;
        let ceiling = Ladder::ceiling(input.path, input.view, input.max_decode_pixels)?;
        let band = |r: Rung| band(&t, r, input.view);
        let lo = |r: Rung| band(r).0;
        let (lo2, hi2) = band(Rung::Standard);
        let standard_mid = (lo2 + hi2) / 2.0;
        let held = self
            .last_down_ms
            .is_none_or(|d| now.saturating_sub(d) >= hold);

        // Conditions, each counted over consecutive ticks.
        let at_standard_60 = self.rung == Rung::Standard && self.fps == 60;
        self.standard_low = if at_standard_60 && a < standard_mid {
            self.standard_low + 1
        } else {
            0
        };
        self.below_lo = if a < lo(self.rung) {
            self.below_lo + 1
        } else {
            0
        };
        let at_standard_30 = self.rung == Rung::Standard && self.fps == 30;
        self.standard_good = if at_standard_30 && !relay && a >= t.up_margin * standard_mid {
            self.standard_good + 1
        } else {
            0
        };
        let next_up = self.rung.better().filter(|r| *r >= ceiling);
        self.next_good = match next_up {
            Some(r) if a >= t.up_margin * lo(r) => self.next_good + 1,
            _ => 0,
        };

        // DOWN, at once when the link cannot carry the rung.
        let mut down = true;
        if input.queue_ms > t.queue_limit_ms {
            if at_standard_60 {
                self.set(Rung::Standard, 30);
            } else {
                let r = self.rung.worse();
                self.set(r, r.lowest_fps());
            }
        } else if at_standard_60 && self.standard_low >= t.down_ticks {
            self.set(Rung::Standard, 30);
        } else if self.below_lo >= t.down_ticks {
            let r = Rung::ALL
                .into_iter()
                .filter(|r| *r >= ceiling)
                .find(|r| lo(*r) <= a)
                .unwrap_or(Rung::Survival);
            self.set(r, r.lowest_fps());
        } else {
            down = false;
        }
        if down {
            if self
                .last_up_ms
                .is_some_and(|u| now.saturating_sub(u) <= t.flicker_window_ms)
            {
                self.hold_ms = (self.hold_ms * 2).min(t.hold_max_ms);
            }
            self.last_down_ms = Some(now);
        }

        // UP, slowly and one rung at a time.
        if !down && held {
            if self.standard_good >= dwell {
                self.set(Rung::Standard, 60);
                self.last_up_ms = Some(now);
            } else if let Some(r) = next_up.filter(|_| self.next_good >= dwell) {
                self.set(r, r.lowest_fps());
                self.last_up_ms = Some(now);
            }
        }

        // The ceiling, and Standard at 30 on a shared relay.
        if self.rung < ceiling {
            self.set(ceiling, ceiling.lowest_fps());
        }
        if relay && self.rung == Rung::Standard && self.fps != 30 {
            self.set(Rung::Standard, 30);
        }

        if self
            .last_down_ms
            .is_none_or(|d| now.saturating_sub(d) >= t.quiet_reset_ms)
        {
            self.hold_ms = t.hold_start_ms;
        }

        let hi = band(self.rung).1;
        let target = a.min(hi);
        let lo4 = lo(Rung::Survival);
        let fps = if self.rung == Rung::Survival && a < lo4 {
            let scaled = (f64::from(Rung::Survival.lowest_fps()) * a / lo4).floor();
            (scaled as u8).max(t.fps_floor)
        } else {
            self.fps
        };

        let target_kbps = target.floor() as u32;
        // The encoder never runs above the budget: a fall is followed at once, a rise only
        // once it reaches 10% (ladder.md section 4, "Changing the encoder").
        let encoder_kbps = match self.encoder_kbps {
            Some(current)
                if target_kbps >= current
                    && f64::from(target_kbps - current) < t.bitrate_change * f64::from(current) =>
            {
                current
            }
            _ => target_kbps,
        };
        self.encoder_kbps = Some(encoder_kbps);

        let held = self
            .last_down_ms
            .is_none_or(|d| now.saturating_sub(d) >= hold);
        let (padding_kbps, desired_kbps) =
            self.padding(input, estimate, ceiling, held, encoder_kbps, target_kbps);

        let encoded = self.rung.encoded_size(input.view);
        let size_changed = self.encoded.is_some_and(|e| e != encoded);
        self.encoded = Some(encoded);

        Some(Decision {
            rung: self.rung,
            fps,
            target_kbps,
            encoder_kbps,
            padding_kbps,
            desired_kbps,
            encoded,
            size_changed,
            changed: before != (self.rung, self.fps),
        })
    }
}
