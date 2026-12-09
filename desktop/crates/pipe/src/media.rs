//! Session helper and net helper (protocol.md section 10.4). Frames of at most 4 MiB.
//! `VIDEO` and `RATES` go to the net helper, `FEEDBACK` comes back.
//!
//! Each helper has its own media pipe to the supervisor, made when the helper starts, and
//! the supervisor relays between them ([`relay_video`], [`relay_feedback`]). So either
//! helper can restart without the other, a frame cut short by a crash never reaches the
//! other side, and the SYSTEM session helper reads no byte the net helper wrote: the
//! supervisor decodes each `FEEDBACK` and writes its own copy.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use crate::bytes::{In, Out};
use crate::{Deframer, Frame, MEDIA_FRAME_MAX, PipeError, encode_frame};

/// `VIDEO`, session helper to net helper.
pub const VIDEO: u8 = 0x01;
/// `RATES`, session helper to net helper.
pub const RATES: u8 = 0x02;
/// `FEEDBACK`, net helper to session helper.
pub const FEEDBACK: u8 = 0x81;

/// `FEEDBACK`: the only thing the session helper takes from the net helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Feedback {
    /// Estimated kbit/s.
    pub kbps: u32,
    /// Round trip, ms.
    pub rtt_ms: u16,
    /// Loss per thousand.
    pub loss_permille: u16,
    /// Milliseconds of picture waiting to be sent.
    pub queued_ms: u16,
    /// A key frame was asked for.
    pub keyframe: bool,
    /// The link pads the picture now, which it does only while the picture moves: a
    /// probe for more can run only then (ladder.md section 4).
    pub padding: bool,
}

impl Feedback {
    /// The record's frame bytes.
    pub fn encode(&self) -> Vec<u8> {
        let body = Out::new()
            .u32(self.kbps)
            .u16(self.rtt_ms)
            .u16(self.loss_permille)
            .u16(self.queued_ms)
            .u8(u8::from(self.keyframe))
            .u8(u8::from(self.padding))
            .0;
        encode_frame(FEEDBACK, &body)
    }

    /// Reads one.
    pub fn decode(frame: &Frame) -> Result<Feedback, PipeError> {
        if frame.kind != FEEDBACK {
            return Err(PipeError::UnknownType(frame.kind));
        }
        let mut r = In::new(&frame.body);
        let out = Feedback {
            kbps: r.u32()?,
            rtt_ms: r.u16()?,
            loss_permille: r.u16()?,
            queued_ms: r.u16()?,
            keyframe: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(PipeError::Range("keyframe")),
            },
            padding: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(PipeError::Range("padding")),
            },
        };
        r.end()?;
        Ok(out)
    }
}

/// `RATES`: what the ladder asks the link for (ladder.md section 4, "Asking the link for
/// more"). The net helper hands both to `Agent::set_bitrate` for the connection it sends
/// the picture to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rates {
    /// What padding tops the sent rate up to while the picture moves, kbit/s.
    pub padding_kbps: u32,
    /// What the estimate probes towards, kbit/s.
    pub desired_kbps: u32,
}

impl Rates {
    /// The record's frame bytes.
    pub fn encode(&self) -> Vec<u8> {
        let body = Out::new().u32(self.padding_kbps).u32(self.desired_kbps).0;
        encode_frame(RATES, &body)
    }

    /// Reads one.
    pub fn decode(frame: &Frame) -> Result<Rates, PipeError> {
        if frame.kind != RATES {
            return Err(PipeError::UnknownType(frame.kind));
        }
        let mut r = In::new(&frame.body);
        let out = Rates {
            padding_kbps: r.u32()?,
            desired_kbps: r.u32()?,
        };
        r.end()?;
        Ok(out)
    }
}

/// `VIDEO`'s frame bytes: capture time in µs, key frame flag, the Annex B frame.
pub fn encode_video(capture_us: u64, keyframe: bool, annex_b: &[u8]) -> Vec<u8> {
    let body = Out::new()
        .u64(capture_us)
        .u8(u8::from(keyframe))
        .bytes(annex_b)
        .0;
    encode_frame(VIDEO, &body)
}

/// Where the relay writes: the pipe to the helper running now, none while none runs. The
/// Windows layer puts a new helper's pipe here when it starts it.
///
/// A write in progress never holds the slot: [`Slot::set`] and [`Slot::clear`] return at
/// once even while a relay waits on a helper that has stopped reading.
#[derive(Clone, Default)]
pub struct Slot(Arc<Mutex<Option<Held>>>);

/// One helper's pipe, shared with a relay for as long as it writes to it.
type Held = Arc<Mutex<Box<dyn Write + Send>>>;

impl Slot {
    /// Puts a newly started helper's pipe in the slot, in place of any before it.
    pub fn set(&self, out: impl Write + Send + 'static) {
        if let Ok(mut held) = self.0.lock() {
            *held = Some(Arc::new(Mutex::new(Box::new(out))));
        }
    }

    /// Drops the pipe to a helper that is gone.
    pub fn clear(&self) {
        if let Ok(mut held) = self.0.lock() {
            *held = None;
        }
    }

    /// The pipe in the slot now.
    fn held(&self) -> Option<Held> {
        self.0.lock().ok()?.clone()
    }
}

/// Writes one record to the helper in `slot`. A write that fails clears the slot of that
/// helper's pipe: it is gone, and its successor brings its own.
fn put(slot: &Slot, bytes: &[u8]) {
    let Some(pipe) = slot.held() else {
        return;
    };
    let written = match pipe.lock() {
        Ok(mut out) => out.write_all(bytes).and_then(|()| out.flush()).is_ok(),
        Err(_) => false,
    };
    if !written
        && let Ok(mut held) = slot.0.lock()
        && held.as_ref().is_some_and(|now| Arc::ptr_eq(now, &pipe))
    {
        *held = None;
    }
}

/// Reads `from` frame by frame until it ends or breaks the contract, giving each frame
/// to `each`.
fn frames(mut from: impl Read, max: usize, mut each: impl FnMut(Frame) -> Result<(), PipeError>) {
    let mut deframer = Deframer::new(max);
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = match from.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        deframer.push(&buffer[..n]);
        loop {
            match deframer.next_frame() {
                Ok(Some(frame)) => {
                    if each(frame).is_err() {
                        return;
                    }
                }
                Ok(None) => break,
                Err(_) => return,
            }
        }
    }
}

/// Relays `VIDEO` and `RATES` from one session helper's pipe to the net helper in `to`,
/// until that session helper's pipe ends. Only whole, well-formed records are passed on;
/// anything else ends the relay for this session helper.
pub fn relay_video(from: impl Read, to: &Slot) {
    frames(from, MEDIA_FRAME_MAX, |frame| {
        match decode_from_session(&frame)? {
            FromSession::Video(_) => put(to, &encode_frame(frame.kind, &frame.body)),
            FromSession::Rates(r) => put(to, &r.encode()),
        }
        Ok(())
    });
}

/// One record from the session helper, as the net helper reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromSession {
    /// A frame of the picture.
    Video(Video),
    /// What the ladder asks the link for.
    Rates(Rates),
}

/// Reads a `VIDEO` or `RATES` record (the net helper's side).
pub fn decode_from_session(frame: &Frame) -> Result<FromSession, PipeError> {
    match frame.kind {
        RATES => Rates::decode(frame).map(FromSession::Rates),
        _ => decode_video(frame).map(FromSession::Video),
    }
}

/// Relays `FEEDBACK` from one net helper's pipe to the session helper in `to`, until that
/// net helper's pipe ends: each record decoded and written again, so only the fixed
/// fields ever reach the session helper. Anything else ends the relay for this net
/// helper.
pub fn relay_feedback(from: impl Read, to: &Slot) {
    // FEEDBACK is 12 bytes of body; nothing longer is read.
    frames(from, 64, |frame| {
        put(to, &Feedback::decode(&frame)?.encode());
        Ok(())
    });
}

/// One `VIDEO` record as the net helper reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Video {
    /// Capture time, µs.
    pub capture_us: u64,
    /// A key frame.
    pub keyframe: bool,
    /// The Annex B frame.
    pub annex_b: Vec<u8>,
}

/// Reads a `VIDEO` record (the net helper's side).
pub fn decode_video(frame: &Frame) -> Result<Video, PipeError> {
    if frame.kind != VIDEO {
        return Err(PipeError::UnknownType(frame.kind));
    }
    let mut r = In::new(&frame.body);
    let capture_us = r.u64()?;
    let keyframe = match r.u8()? {
        0 => false,
        1 => true,
        _ => return Err(PipeError::Range("keyframe")),
    };
    let annex_b = r.rest().to_vec();
    if annex_b.is_empty() {
        return Err(PipeError::Range("frame"));
    }
    Ok(Video {
        capture_us,
        keyframe,
        annex_b,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(bytes: &[u8]) -> Frame {
        let mut d = Deframer::new(MEDIA_FRAME_MAX);
        d.push(bytes);
        d.next_frame().unwrap().unwrap()
    }

    #[test]
    fn video_and_feedback_go_through() {
        let v = decode_video(&frame(&encode_video(42, true, &[0, 0, 0, 1, 0x65]))).unwrap();
        assert_eq!(
            v,
            Video {
                capture_us: 42,
                keyframe: true,
                annex_b: vec![0, 0, 0, 1, 0x65]
            }
        );
        assert!(decode_video(&frame(&encode_video(1, false, &[]))).is_err());
        let f = Feedback {
            kbps: 900,
            rtt_ms: 180,
            loss_permille: 3,
            queued_ms: 20,
            keyframe: true,
            padding: true,
        };
        assert_eq!(Feedback::decode(&frame(&f.encode())).unwrap(), f);
        assert!(Feedback::decode(&frame(&encode_video(1, false, &[1]))).is_err());
        let r = Rates {
            padding_kbps: 1_100,
            desired_kbps: 4_000,
        };
        assert_eq!(
            decode_from_session(&frame(&r.encode())).unwrap(),
            FromSession::Rates(r)
        );
        assert!(Rates::decode(&frame(&encode_frame(RATES, &[0; 9]))).is_err());
    }

    #[test]
    fn the_relay_passes_rates_between_frames() {
        let a = encode_video(1, true, &[0, 0, 0, 1, 0x65, 9]);
        let r = Rates {
            padding_kbps: 800,
            desired_kbps: 1_200,
        }
        .encode();
        let mut input = [a.clone(), r.clone(), a.clone()].concat();
        // A RATES record one byte long ends the relay.
        input.extend(encode_frame(RATES, &[1, 2, 3, 4, 5, 6, 7, 8, 9]));
        input.extend(r.clone());
        let sink = Sink::default();
        relay_video(&input[..], &slot(sink.clone()));
        assert_eq!(*sink.0.lock().unwrap(), [a.clone(), r, a].concat());
    }

    /// A writer the test can read back.
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Broken;

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn slot(w: impl Write + Send + 'static) -> Slot {
        let slot = Slot::default();
        slot.set(w);
        slot
    }

    #[test]
    fn the_relay_passes_whole_records_and_stops_at_the_first_bad_one() {
        let a = encode_video(1, true, &[0, 0, 0, 1, 0x65, 9]);
        let b = encode_video(2, false, &[0, 0, 0, 1, 0x41]);
        let mut input = [a.clone(), b.clone()].concat();
        // A record of the wrong type, then a good one that must not pass.
        input.extend(encode_frame(0x55, &[1, 2, 3]));
        input.extend(encode_video(3, false, &[7]));
        let sink = Sink::default();
        relay_video(&input[..], &slot(sink.clone()));
        assert_eq!(*sink.0.lock().unwrap(), [a, b].concat());

        // A record cut short by a crash is never passed on.
        let sink = Sink::default();
        let whole = encode_video(4, true, &[0, 0, 0, 1, 0x65]);
        relay_video(&whole[..whole.len() - 1], &slot(sink.clone()));
        assert!(sink.0.lock().unwrap().is_empty());

        // FEEDBACK is decoded and written again; a long or wrong one ends it.
        let f = Feedback {
            kbps: 800,
            rtt_ms: 200,
            loss_permille: 1,
            queued_ms: 0,
            keyframe: false,
            padding: false,
        };
        let mut input = f.encode();
        let mut bad = f.encode();
        *bad.last_mut().unwrap() = 2;
        input.extend(bad);
        input.extend(f.encode());
        let sink = Sink::default();
        relay_feedback(&input[..], &slot(sink.clone()));
        assert_eq!(*sink.0.lock().unwrap(), f.encode());
    }

    #[test]
    fn a_helper_that_is_gone_is_dropped_from_its_slot() {
        let to = slot(Broken);
        relay_video(&encode_video(1, true, &[1])[..], &to);
        assert!(to.held().is_none());
        // With no helper in the slot, records are dropped.
        relay_video(&encode_video(2, true, &[1])[..], &to);
        assert!(to.held().is_none());
    }

    /// A pipe whose reader never reads: a write to it waits until the test lets it go.
    struct Stalled {
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl Write for Stalled {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            let _ = self.entered.send(());
            let _ = self.release.recv();
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_helper_that_stops_reading_never_holds_the_slot() {
        use std::sync::mpsc::channel;
        use std::time::Duration;

        let (entered, in_write) = channel();
        let (let_go, release) = channel();
        let to = slot(Stalled { entered, release });
        let relay = {
            let to = to.clone();
            std::thread::spawn(move || relay_video(&encode_video(1, true, &[1])[..], &to))
        };
        in_write.recv_timeout(Duration::from_secs(5)).unwrap();

        // The relay is inside its write. Clearing the slot and giving it the next helper's
        // pipe both return; run on a thread so that a wait fails the test, not hangs it.
        let next = Sink::default();
        let (done, finished) = channel();
        {
            let (to, next) = (to.clone(), next.clone());
            std::thread::spawn(move || {
                to.clear();
                to.set(next);
                let _ = done.send(());
            });
        }
        finished.recv_timeout(Duration::from_secs(5)).unwrap();

        // The stalled write then fails, and that does not drop the new helper's pipe.
        let_go.send(()).unwrap();
        relay.join().unwrap();
        let record = encode_video(2, false, &[2]);
        relay_video(&record[..], &to);
        assert_eq!(*next.0.lock().unwrap(), record);
    }
}
