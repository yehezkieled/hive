//! The offer and answer rules of protocol.md section 5.4 that str0m does not apply itself.
//!
//! These work on the SDP text, line by line, before str0m parses the offer and after it
//! writes the answer. They read only what they need and refuse anything else.

use std::net::{Ipv4Addr, SocketAddrV4};

/// The largest offer or answer (protocol.md section 11).
pub const MAX_SDP: usize = 16 * 1024;

/// Why an offer cannot be used: the agent answers `refuse` with the word `offer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferError {
    /// Over 16 KiB.
    TooLarge,
    /// Not exactly one video line and one data line, or another kind of line.
    Media,
    /// No H.264 payload type that is High, Main or Constrained Baseline with
    /// `packetization-mode=1` and a retransmission type.
    NoH264,
    /// str0m could not read or accept it.
    Rejected(String),
}

impl std::fmt::Display for OfferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OfferError::TooLarge => f.write_str("the offer is over 16 KiB"),
            OfferError::Media => f.write_str("the offer needs one video and one data line"),
            OfferError::NoH264 => f.write_str("the offer has no usable H.264 payload type"),
            OfferError::Rejected(why) => write!(f, "the offer was not accepted: {why}"),
        }
    }
}

impl std::error::Error for OfferError {}

/// Why the client refuses an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerError {
    /// Over 16 KiB.
    TooLarge,
    /// Not exactly one candidate.
    CandidateCount(usize),
    /// The candidate could not be read, is not UDP, or is not an IPv4 address.
    Candidate,
    /// The candidate's address is outside Tailscale's range, 100.64.0.0/10.
    NotTailnet(Ipv4Addr),
    /// str0m could not read or accept it.
    Rejected(String),
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnswerError::TooLarge => f.write_str("the answer is over 16 KiB"),
            AnswerError::CandidateCount(n) => write!(f, "the answer has {n} candidates, not one"),
            AnswerError::Candidate => f.write_str("the answer's candidate is not UDP over IPv4"),
            AnswerError::NotTailnet(ip) => write!(f, "{ip} is not a tailnet address"),
            AnswerError::Rejected(why) => write!(f, "the answer was not accepted: {why}"),
        }
    }
}

impl std::error::Error for AnswerError {}

/// The H.264 profiles the agent takes, best first (protocol.md section 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    /// High, including Constrained High.
    High,
    /// Main.
    Main,
    /// Constrained Baseline.
    ConstrainedBaseline,
}

impl Profile {
    /// The profile a `profile-level-id` names, by RFC 6184 table 5; `None` for one the
    /// agent does not send (Baseline without the constraint, Extended, High 10 and up).
    pub fn of(profile_level_id: u32) -> Option<Profile> {
        let idc = (profile_level_id >> 16) as u8;
        let flags = (profile_level_id >> 8) as u8;
        match idc {
            0x64 => Some(Profile::High),
            0x4d if flags & 0x80 != 0 => Some(Profile::ConstrainedBaseline),
            0x4d => Some(Profile::Main),
            0x42 if flags & 0x40 != 0 => Some(Profile::ConstrainedBaseline),
            0x58 if flags & 0xc0 == 0xc0 => Some(Profile::ConstrainedBaseline),
            _ => None,
        }
    }
}

/// The H.264 payload type the agent answers with, and its retransmission type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct H264Choice {
    /// The payload type.
    pub pt: u8,
    /// Its retransmission (`rtx`) payload type.
    pub rtx: u8,
    /// The offer's `profile-level-id`, which the answer repeats.
    pub profile_level_id: u32,
    /// The profile it names.
    pub profile: Profile,
}

#[derive(Default)]
struct Format {
    codec: Option<String>,
    fmtp: Vec<(String, String)>,
}

impl Format {
    fn param(&self, key: &str) -> Option<&str> {
        self.fmtp
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

fn lines(sdp: &str) -> impl Iterator<Item = &str> {
    sdp.lines().map(|l| l.trim_end_matches('\r'))
}

/// Checks the offer's media lines and picks the H.264 payload type: the first High, else
/// the first Main, else the first Constrained Baseline, each with `packetization-mode=1`
/// and a retransmission type pointing at it.
pub fn pick_h264(offer: &str) -> Result<H264Choice, OfferError> {
    if offer.len() > MAX_SDP {
        return Err(OfferError::TooLarge);
    }
    let (mut video, mut data) = (0, 0);
    // Payload types in the order the video line lists them, and what each one is.
    let mut order: Vec<u8> = Vec::new();
    let mut formats: std::collections::BTreeMap<u8, Format> = Default::default();
    let mut in_video = false;
    for line in lines(offer) {
        if let Some(rest) = line.strip_prefix("m=") {
            let mut parts = rest.split_ascii_whitespace();
            match parts.next() {
                Some("video") => {
                    video += 1;
                    in_video = true;
                    order = parts.skip(2).filter_map(|p| p.parse().ok()).collect();
                }
                Some("application") => {
                    data += 1;
                    in_video = false;
                }
                _ => return Err(OfferError::Media),
            }
            continue;
        }
        if !in_video {
            continue;
        }
        if let Some(rest) = line.strip_prefix("a=rtpmap:") {
            let Some((pt, codec)) = rest.split_once(' ') else {
                continue;
            };
            let Ok(pt) = pt.parse::<u8>() else { continue };
            let name = codec.split('/').next().unwrap_or("").to_ascii_lowercase();
            formats.entry(pt).or_default().codec = Some(name);
        } else if let Some(rest) = line.strip_prefix("a=fmtp:") {
            let Some((pt, params)) = rest.split_once(' ') else {
                continue;
            };
            let Ok(pt) = pt.parse::<u8>() else { continue };
            let entry = formats.entry(pt).or_default();
            for kv in params.split(';') {
                if let Some((k, v)) = kv.trim().split_once('=') {
                    entry
                        .fmtp
                        .push((k.trim().to_string(), v.trim().to_string()));
                }
            }
        }
    }
    if video != 1 || data != 1 {
        return Err(OfferError::Media);
    }
    let rtx_for = |pt: u8| {
        order.iter().copied().find(|r| {
            formats.get(r).is_some_and(|f| {
                f.codec.as_deref() == Some("rtx") && f.param("apt") == Some(&pt.to_string())
            })
        })
    };
    let mut best: Option<H264Choice> = None;
    for &pt in &order {
        let Some(f) = formats.get(&pt) else { continue };
        if f.codec.as_deref() != Some("h264") || f.param("packetization-mode") != Some("1") {
            continue;
        }
        let Some(plid) = f.param("profile-level-id") else {
            continue;
        };
        let Ok(plid) = u32::from_str_radix(plid, 16) else {
            continue;
        };
        let Some(profile) = Profile::of(plid) else {
            continue;
        };
        let Some(rtx) = rtx_for(pt) else { continue };
        if best.is_none_or(|b| profile < b.profile) {
            best = Some(H264Choice {
                pt,
                rtx,
                profile_level_id: plid,
                profile,
            });
        }
    }
    best.ok_or(OfferError::NoH264)
}

/// The offer without its candidates: the agent ignores them and learns the client's
/// address from the packets that arrive.
pub fn strip_candidates(offer: &str) -> String {
    let mut out = String::with_capacity(offer.len());
    for line in lines(offer) {
        if line.starts_with("a=candidate:") || line == "a=end-of-candidates" {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out
}

/// The answer as sent: `a=end-of-candidates` right after its one candidate. Returns `None`
/// if str0m wrote other than exactly one candidate, which would be a bug here.
pub fn finish_answer(answer: &str) -> Option<String> {
    let count = lines(answer)
        .filter(|l| l.starts_with("a=candidate:"))
        .count();
    if count != 1 {
        return None;
    }
    let mut out = String::with_capacity(answer.len() + 24);
    for line in lines(answer) {
        if line == "a=end-of-candidates" {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
        if line.starts_with("a=candidate:") {
            out.push_str("a=end-of-candidates\r\n");
        }
    }
    Some(out)
}

/// Whether an address is in Tailscale's range, 100.64.0.0/10.
pub fn is_tailnet(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0xc0) == 64
}

/// Where an answer's candidate may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerScope {
    /// Tailscale's range, 100.64.0.0/10: the rule of protocol.md section 5.4.
    Tailnet,
    /// 127.0.0.0/8, for an agent and a test client on one machine. The page never does
    /// this.
    Loopback,
}

/// The client's check of an answer: exactly one candidate in the whole answer, UDP over
/// IPv4, in 100.64.0.0/10. Returns the candidate's address.
pub fn check_answer(answer: &str) -> Result<SocketAddrV4, AnswerError> {
    check_answer_in(answer, AnswerScope::Tailnet)
}

/// [`check_answer`], with the candidate's range given.
pub fn check_answer_in(answer: &str, scope: AnswerScope) -> Result<SocketAddrV4, AnswerError> {
    if answer.len() > MAX_SDP {
        return Err(AnswerError::TooLarge);
    }
    let candidates: Vec<&str> = lines(answer)
        .filter_map(|l| l.strip_prefix("a=candidate:"))
        .collect();
    let [candidate] = candidates[..] else {
        return Err(AnswerError::CandidateCount(candidates.len()));
    };
    // foundation component transport priority address port "typ" type ...
    let parts: Vec<&str> = candidate.split_ascii_whitespace().collect();
    let (Some(transport), Some(ip), Some(port)) = (parts.get(2), parts.get(4), parts.get(5)) else {
        return Err(AnswerError::Candidate);
    };
    if !transport.eq_ignore_ascii_case("udp") {
        return Err(AnswerError::Candidate);
    }
    let ip: Ipv4Addr = ip.parse().map_err(|_| AnswerError::Candidate)?;
    let port: u16 = port.parse().map_err(|_| AnswerError::Candidate)?;
    let in_scope = match scope {
        AnswerScope::Tailnet => is_tailnet(ip),
        AnswerScope::Loopback => ip.is_loopback(),
    };
    if !in_scope {
        return Err(AnswerError::NotTailnet(ip));
    }
    Ok(SocketAddrV4::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(video: &str) -> String {
        format!(
            "v=0\r\no=- 1 2 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\n{video}m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=candidate:1 1 udp 1 192.168.1.2 5000 typ host\r\na=end-of-candidates\r\n"
        )
    }

    fn h264(pt: u8, rtx: u8, plid: &str, mode: u8) -> String {
        format!(
            "a=rtpmap:{pt} H264/90000\r\na=fmtp:{pt} level-asymmetry-allowed=1;packetization-mode={mode};profile-level-id={plid}\r\na=rtpmap:{rtx} rtx/90000\r\na=fmtp:{rtx} apt={pt}\r\n"
        )
    }

    fn video(pts: &str, formats: &[String]) -> String {
        format!(
            "m=video 9 UDP/TLS/RTP/SAVPF {pts}\r\na=recvonly\r\n{}",
            formats.concat()
        )
    }

    #[test]
    fn high_then_main_then_constrained_baseline() {
        let all = [
            h264(102, 103, "42e01f", 1),
            h264(104, 105, "4d001f", 1),
            h264(106, 107, "640034", 1),
        ];
        let c = pick_h264(&offer(&video("102 103 104 105 106 107", &all))).unwrap();
        assert_eq!((c.pt, c.rtx, c.profile), (106, 107, Profile::High));
        assert_eq!(c.profile_level_id, 0x640034);
        let c = pick_h264(&offer(&video("102 103 104 105", &all[..2]))).unwrap();
        assert_eq!((c.pt, c.profile), (104, Profile::Main));
        let c = pick_h264(&offer(&video("102 103", &all[..1]))).unwrap();
        assert_eq!((c.pt, c.profile), (102, Profile::ConstrainedBaseline));
    }

    #[test]
    fn the_first_of_a_profile_wins_and_mode_0_and_no_rtx_do_not_count() {
        let formats = [
            h264(96, 97, "640c1f", 0),
            "a=rtpmap:98 H264/90000\r\na=fmtp:98 packetization-mode=1;profile-level-id=64001f\r\n"
                .to_string(),
            h264(100, 101, "64001f", 1),
            h264(110, 111, "640034", 1),
        ];
        let c = pick_h264(&offer(&video("96 97 98 100 101 110 111", &formats))).unwrap();
        assert_eq!(c.pt, 100);
    }

    #[test]
    fn plain_baseline_and_others_are_refused() {
        assert_eq!(Profile::of(0x42001f), None);
        assert_eq!(Profile::of(0x6e001f), None); // High 10
        assert_eq!(Profile::of(0x4d401f), Some(Profile::Main));
        assert_eq!(Profile::of(0x4d801f), Some(Profile::ConstrainedBaseline));
        assert_eq!(Profile::of(0x42c01f), Some(Profile::ConstrainedBaseline));
        let only_baseline = [h264(102, 103, "42001f", 1)];
        assert_eq!(
            pick_h264(&offer(&video("102 103", &only_baseline))),
            Err(OfferError::NoH264)
        );
        let vp8 = ["a=rtpmap:96 VP8/90000\r\n".to_string()];
        assert_eq!(
            pick_h264(&offer(&video("96", &vp8))),
            Err(OfferError::NoH264)
        );
    }

    #[test]
    fn media_lines_are_checked() {
        let ok = [h264(102, 103, "42e01f", 1)];
        let v = video("102 103", &ok);
        assert!(pick_h264(&offer(&v)).is_ok());
        let audio = format!("m=audio 9 UDP/TLS/RTP/SAVPF 111\r\n{v}");
        assert_eq!(pick_h264(&offer(&audio)), Err(OfferError::Media));
        let twice = format!("{v}{v}");
        assert_eq!(pick_h264(&offer(&twice)), Err(OfferError::Media));
        let no_data = offer(&v).replace("m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n", "");
        assert_eq!(pick_h264(&no_data), Err(OfferError::Media));
        let big = format!("{}a=x:{}\r\n", offer(&v), "y".repeat(MAX_SDP));
        assert_eq!(pick_h264(&big), Err(OfferError::TooLarge));
    }

    #[test]
    fn candidates_are_stripped_and_the_answer_ends_them() {
        let o = offer(&video("102 103", &[h264(102, 103, "42e01f", 1)]));
        let s = strip_candidates(&o);
        assert!(!s.contains("a=candidate") && !s.contains("end-of-candidates"));
        let answer = "v=0\r\nm=video 9 X 1\r\na=candidate:1 1 udp 1 100.64.0.1 48446 typ host\r\na=mid:0\r\n";
        let done = finish_answer(answer).unwrap();
        assert!(done.contains("typ host\r\na=end-of-candidates\r\na=mid:0"));
        assert_eq!(finish_answer("v=0\r\n"), None);
    }

    #[test]
    fn the_tailnet_range() {
        assert!(is_tailnet("100.64.0.0".parse().unwrap()));
        assert!(is_tailnet("100.127.255.255".parse().unwrap()));
        assert!(!is_tailnet("100.63.255.255".parse().unwrap()));
        assert!(!is_tailnet("100.128.0.0".parse().unwrap()));
        assert!(!is_tailnet("10.0.0.1".parse().unwrap()));
    }
}
