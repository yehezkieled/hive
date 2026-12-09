//! The network simulator (ladder.md section 7).
//!
//! [`Net`] joins two [`Endpoint`]s, the agent and the client, with one emulated link each
//! way and runs them in virtual time, a millisecond at a time. Each link is `str0m-netem`
//! (delay, jitter, loss, a bottleneck with a finite buffer) with blackouts added on top,
//! which `str0m-netem` does not have. [`Profile`] holds ladder.md's three starting
//! profiles; the bars are tests in `tests/bars.rs`.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use hive_desktop_rtc::{Datagram, Endpoint};
use hive_desktop_wire::msg::Path;
use str0m_netem::{
    Bitrate, DataSize, GilbertElliot, Input, Netem, NetemConfig, Output, Probability, RandomLoss,
};

/// How packets are lost, on top of a full buffer's drops.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Loss {
    /// None.
    None,
    /// Each packet on its own, with this probability.
    Random(f32),
    /// In bursts (Gilbert-Elliott): this share of packets overall, in bursts of about this
    /// many packets.
    Bursts {
        /// The share lost overall.
        rate: f32,
        /// The average burst, in packets.
        burst: f32,
    },
}

/// Times when nothing gets through, either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blackout {
    /// The first starts this long after the run starts.
    pub first: Duration,
    /// Then one every this long.
    pub every: Duration,
    /// Each lasts this long.
    pub length: Duration,
}

impl Blackout {
    /// Whether `t` after the start is inside a blackout.
    pub fn contains(&self, t: Duration) -> bool {
        t >= self.first
            && (t - self.first).as_nanos() % self.every.as_nanos() < self.length.as_nanos()
    }

    /// The blackouts that start before `end`, as (start, end) after the start of the run.
    pub fn windows(&self, end: Duration) -> Vec<(Duration, Duration)> {
        let mut out = Vec::new();
        let mut at = self.first;
        while at < end {
            out.push((at, at + self.length));
            at += self.every;
        }
        out
    }
}

/// One network profile (ladder.md section 7).
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// Its name.
    pub name: &'static str,
    /// The round trip, split evenly between the two ways.
    pub rtt: Duration,
    /// Jitter, each way.
    pub jitter: Duration,
    /// Loss, each way.
    pub loss: Loss,
    /// The bottleneck, kbit/s, each way.
    pub link_kbps: u32,
    /// The bottleneck's buffer, as time at the link's rate.
    pub buffer: Duration,
    /// Blackouts, if any.
    pub blackout: Option<Blackout>,
    /// The path the agent reports: a relay caps the ladder at rung 2.
    pub path: Path,
}

/// The bottleneck's queue in every profile: 100 ms at the link's rate, on top of what is in
/// flight. ladder.md does not give one; this is a starting point to tune with real traces
/// `[UNSURE]`.
pub const BUFFER: Duration = Duration::from_millis(100);

impl Profile {
    /// A. Jakarta fibre, direct: 115 ms, 5 ms jitter, 0.1% loss, 20 Mbit/s.
    pub fn a() -> Profile {
        Profile {
            name: "A. Jakarta fibre, direct",
            rtt: Duration::from_millis(115),
            jitter: Duration::from_millis(5),
            loss: Loss::Random(0.001),
            link_kbps: 20_000,
            buffer: BUFFER,
            blackout: None,
            path: Path::Direct,
        }
    }

    /// B. Hotel wifi, relayed: 180 ms, 15 ms jitter, 1% loss in bursts, 4 Mbit/s.
    pub fn b() -> Profile {
        Profile {
            name: "B. Hotel wifi, relayed",
            rtt: Duration::from_millis(180),
            jitter: Duration::from_millis(15),
            loss: Loss::Bursts {
                rate: 0.01,
                burst: 3.0,
            },
            link_kbps: 4_000,
            buffer: BUFFER,
            blackout: None,
            path: Path::Relay,
        }
    }

    /// C. Mobile data, relayed: 220 ms, 30 ms jitter, 2% loss, 1.5 Mbit/s, one 5 s
    /// blackout each minute (the first 30 s in).
    pub fn c() -> Profile {
        Profile {
            name: "C. Mobile data, relayed",
            rtt: Duration::from_millis(220),
            jitter: Duration::from_millis(30),
            loss: Loss::Random(0.02),
            link_kbps: 1_500,
            buffer: BUFFER,
            blackout: Some(Blackout {
                first: Duration::from_secs(30),
                every: Duration::from_secs(60),
                length: Duration::from_secs(5),
            }),
            path: Path::Relay,
        }
    }

    /// A clean link for protocol tests: 2 ms round trip, no jitter, no loss, 1 Gbit/s.
    pub fn clean() -> Profile {
        Profile {
            name: "clean",
            rtt: Duration::from_millis(2),
            jitter: Duration::ZERO,
            loss: Loss::None,
            link_kbps: 1_000_000,
            buffer: BUFFER,
            blackout: None,
            path: Path::Direct,
        }
    }

    /// The `str0m-netem` settings for one way's bottleneck: the link's rate and its queue,
    /// with no delay, so the queue it holds is the bottleneck's alone.
    pub fn bottleneck(&self) -> NetemConfig {
        let rate = u64::from(self.link_kbps) * 1000;
        let buffer = (rate / 8) as f64 * self.buffer.as_secs_f64();
        NetemConfig::new().link(Bitrate::bps(rate), DataSize::bytes(buffer as i64))
    }

    /// The `str0m-netem` settings for one way's path after the bottleneck: delay, jitter
    /// and loss.
    ///
    /// The path is kept first in, first out, as the internet nearly always is: a packet held
    /// up by jitter holds up those behind it, but the time does not come out of the
    /// bottleneck's rate. (`str0m-netem` on its own applies jitter before its rate limit,
    /// so every jitter spike would leave the link idle and cut its rate.)
    pub fn path(&self, seed: u64) -> NetemConfig {
        let config = NetemConfig::new()
            .latency(self.rtt / 2)
            .jitter(self.jitter)
            .link(PATH_RATE, DataSize::bytes(i64::MAX / 2))
            .seed(seed);
        match self.loss {
            Loss::None => config,
            Loss::Random(p) => config.loss(RandomLoss::new(Probability::new(p))),
            Loss::Bursts { rate, burst } => {
                // Stationary loss p / (p + r) with r = 1 / burst.
                let r = 1.0 / burst;
                let p = rate * r / (1.0 - rate);
                config.loss(
                    GilbertElliot::new()
                        .good_duration(1.0 / p)
                        .bad_duration(burst),
                )
            }
        }
    }
}

#[derive(Clone)]
struct Packet(Datagram);

impl AsRef<[u8]> for Packet {
    fn as_ref(&self) -> &[u8] {
        &self.0.contents
    }
}

/// The path's rate after the bottleneck: fast enough to take nothing from it, there only
/// to keep the path in order.
const PATH_RATE: Bitrate = Bitrate::gbps(100);

/// One way of the link: the bottleneck, then the path.
pub struct Pipe {
    bottleneck: Netem<Packet>,
    path: Netem<Packet>,
    profile: Profile,
    blackout: Option<Blackout>,
    start: Instant,
    /// Packets put in.
    pub sent: u64,
    /// Bytes put in.
    pub bytes: u64,
    /// Packets that came out.
    pub delivered: u64,
    /// Packets dropped by a blackout.
    pub blacked_out: u64,
}

impl Pipe {
    fn new(profile: &Profile, seed: u64, start: Instant) -> Pipe {
        Pipe {
            bottleneck: Netem::new(profile.bottleneck()),
            path: Netem::new(profile.path(seed)),
            profile: profile.clone(),
            blackout: profile.blackout,
            start,
            sent: 0,
            bytes: 0,
            delivered: 0,
            blacked_out: 0,
        }
    }

    /// Changes the bottleneck's rate from now on; packets already queued keep their place.
    pub fn set_link_kbps(&mut self, kbps: u32) {
        self.profile.link_kbps = kbps;
        self.bottleneck.set_config(self.profile.bottleneck());
    }

    /// The bottleneck's rate now, kbit/s.
    pub fn link_kbps(&self) -> u32 {
        self.profile.link_kbps
    }

    fn put(&mut self, now: Instant, d: Datagram) {
        self.sent += 1;
        self.bytes += d.contents.len() as u64;
        if self.blackout.is_some_and(|b| b.contains(now - self.start)) {
            self.blacked_out += 1;
            return;
        }
        self.bottleneck.handle_input(Input::Packet(now, Packet(d)));
    }

    fn take(&mut self, now: Instant) -> Vec<Datagram> {
        self.bottleneck.handle_input(Input::Timeout(now));
        while let Some(o) = self.bottleneck.poll_output() {
            if let Output::Packet(p) = o {
                self.path.handle_input(Input::Packet(now, p));
            }
        }
        self.path.handle_input(Input::Timeout(now));
        let mut out = Vec::new();
        while let Some(o) = self.path.poll_output() {
            if let Output::Packet(Packet(d)) = o {
                // A packet in flight when a blackout starts is lost too.
                if self.blackout.is_some_and(|b| b.contains(now - self.start)) {
                    self.blacked_out += 1;
                } else {
                    self.delivered += 1;
                    out.push(d);
                }
            }
        }
        out
    }
}

/// Two endpoints and the link between them, in virtual time.
pub struct Net<A: Endpoint, B: Endpoint> {
    /// The agent's end.
    pub a: A,
    /// The client's end.
    pub b: B,
    /// A to B.
    pub ab: Pipe,
    /// B to A.
    pub ba: Pipe,
    start: Instant,
    now: Instant,
}

impl<A: Endpoint, B: Endpoint> Net<A, B> {
    /// Joins `a` and `b` with `profile`'s link, from `start`.
    pub fn new(a: A, b: B, profile: &Profile, seed: u64, start: Instant) -> Net<A, B> {
        Net {
            a,
            b,
            ab: Pipe::new(profile, seed, start),
            ba: Pipe::new(profile, seed.wrapping_add(1), start),
            start,
            now: start,
        }
    }

    /// The virtual time now.
    pub fn now(&self) -> Instant {
        self.now
    }

    /// Time since the start.
    pub fn elapsed(&self) -> Duration {
        self.now - self.start
    }

    /// Changes the bottleneck's rate both ways, from now on.
    pub fn set_link_kbps(&mut self, kbps: u32) {
        self.ab.set_link_kbps(kbps);
        self.ba.set_link_kbps(kbps);
    }

    /// Moves time on by `step`: wakes both ends whenever they ask to be woken within it,
    /// sending what they send at the time they send it, then delivers what arrives by its
    /// end and wakes both ends there.
    pub fn step(&mut self, step: Duration) {
        let end = self.now + step;
        run_until(&mut self.a, self.now, end, &mut self.ab);
        run_until(&mut self.b, self.now, end, &mut self.ba);
        self.now = end;
        for d in self.ab.take(end) {
            deliver(&mut self.b, end, d.source, d.destination, &d.contents);
        }
        for d in self.ba.take(end) {
            deliver(&mut self.a, end, d.source, d.destination, &d.contents);
        }
        self.a.handle_timeout(end);
        self.b.handle_timeout(end);
    }
}

/// The most times an end is woken in one step without its clock moving on. More means it
/// asks for a time already past and never moves it: a bug in the end, which would otherwise
/// only make a test slow.
const MOST_WAKES: usize = 10_000;

/// Sends what `e` has to send from `start`, then wakes it at each time it asks for before
/// `end`, sending what it sends at that time. A paced transport sends a packet a wake and
/// asks for the next a moment later, so waking it only once a step would cap every link
/// at one packet a step.
fn run_until<E: Endpoint>(e: &mut E, start: Instant, end: Instant, pipe: &mut Pipe) {
    let mut now = start;
    let mut same = 0;
    loop {
        while let Some(d) = e.poll_transmit() {
            pipe.put(now, d);
        }
        match e.poll_timeout() {
            Some(t) if t < end => {
                if t > now {
                    now = t;
                    same = 0;
                } else {
                    same += 1;
                    assert!(
                        same < MOST_WAKES,
                        "{} asks to be woken at {:?} before now, and keeps asking",
                        std::any::type_name::<E>(),
                        now - t,
                    );
                }
                e.handle_timeout(now);
            }
            _ => return,
        }
    }
}

fn deliver<E: Endpoint>(
    e: &mut E,
    now: Instant,
    source: SocketAddr,
    destination: SocketAddr,
    data: &[u8],
) {
    e.receive(now, source, destination, data);
}

/// The `p`th percentile (0 to 100) of `values`, nearest rank; `None` if there are none.
pub fn percentile(values: &[Duration], p: f64) -> Option<Duration> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort();
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    Some(v[rank.min(v.len()) - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blackouts_repeat() {
        let b = Profile::c().blackout.unwrap();
        assert!(!b.contains(Duration::from_secs(29)));
        assert!(b.contains(Duration::from_secs(30)));
        assert!(b.contains(Duration::from_millis(34_999)));
        assert!(!b.contains(Duration::from_secs(35)));
        assert!(b.contains(Duration::from_secs(92)));
        assert_eq!(b.windows(Duration::from_secs(100)).len(), 2);
    }

    #[test]
    fn percentiles() {
        let v: Vec<Duration> = (1..=100).map(Duration::from_millis).collect();
        assert_eq!(percentile(&v, 95.0), Some(Duration::from_millis(95)));
        assert_eq!(percentile(&v, 50.0), Some(Duration::from_millis(50)));
        assert_eq!(percentile(&[], 95.0), None);
    }
}
