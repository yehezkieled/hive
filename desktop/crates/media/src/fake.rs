//! Stand-ins for tests: a capture source that plays a script on a virtual clock, and an
//! encoder that records what it was asked for.

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::encode::{EncodeError, EncodeRequest, Encoded, Encoder};
use crate::frame::{Bgra, Capture, CaptureError, Captured, PointerUpdate};

/// A virtual clock, shared between a test and a [`FakeCapture`].
#[derive(Debug, Clone)]
pub struct Clock(Rc<Cell<Instant>>);

impl Clock {
    /// A clock at `start`.
    pub fn new(start: Instant) -> Clock {
        Clock(Rc::new(Cell::new(start)))
    }

    /// The time now.
    pub fn now(&self) -> Instant {
        self.0.get()
    }

    /// Moves the clock on.
    pub fn advance(&self, by: Duration) {
        self.0.set(self.0.get() + by);
    }
}

/// One step of a [`FakeCapture`]'s script.
#[derive(Debug, Clone)]
pub enum Step {
    /// After `after`, the screen changes to this picture (and the pointer, if given).
    Frame {
        /// How long the change takes to come, from the call.
        after: Duration,
        /// The new picture.
        frame: Bgra,
        /// The pointer.
        pointer: PointerUpdate,
    },
    /// After `after`, only the pointer changes.
    Pointer {
        /// How long the change takes to come.
        after: Duration,
        /// The pointer.
        pointer: PointerUpdate,
    },
    /// The next call fails with this.
    Fail(CaptureError),
}

/// A capture source playing a script. Each call takes the next step if it comes within
/// the wait, and otherwise waits out the wait on the clock and reports no change. When
/// the script is done, the screen is still.
#[derive(Debug)]
pub struct FakeCapture {
    clock: Clock,
    size: (u16, u16),
    script: VecDeque<Step>,
    /// The waits it was asked for.
    pub waits: Vec<Duration>,
}

impl FakeCapture {
    /// A still desktop of `size`.
    pub fn new(clock: Clock, size: (u16, u16)) -> FakeCapture {
        FakeCapture {
            clock,
            size,
            script: VecDeque::new(),
            waits: Vec::new(),
        }
    }

    /// Adds a step.
    pub fn push(&mut self, step: Step) {
        self.script.push_back(step);
    }

    /// Changes the desktop's size from the next call on.
    pub fn resize(&mut self, size: (u16, u16)) {
        self.size = size;
    }
}

impl Capture for FakeCapture {
    type Frame = Bgra;

    fn next(&mut self, wait: Duration) -> Result<Captured<Bgra>, CaptureError> {
        self.waits.push(wait);
        let still = Captured {
            frame: None,
            desktop_size: self.size,
            pointer: PointerUpdate::default(),
        };
        let after = match self.script.front() {
            None => {
                self.clock.advance(wait);
                return Ok(still);
            }
            Some(Step::Fail(_)) => Duration::ZERO,
            Some(Step::Frame { after, .. } | Step::Pointer { after, .. }) => *after,
        };
        if after > wait {
            self.clock.advance(wait);
            if let Some(Step::Frame { after, .. } | Step::Pointer { after, .. }) =
                self.script.front_mut()
            {
                *after -= wait;
            }
            return Ok(still);
        }
        self.clock.advance(after);
        match self.script.pop_front() {
            Some(Step::Fail(e)) => Err(e),
            Some(Step::Frame { frame, pointer, .. }) => Ok(Captured {
                frame: Some(frame),
                pointer,
                ..still
            }),
            Some(Step::Pointer { pointer, .. }) => Ok(Captured { pointer, ..still }),
            None => Ok(still),
        }
    }
}

/// An encoder that records requests and returns a small Annex B access unit: for a key
/// frame a sequence and picture parameter set and an IDR slice, otherwise a non-IDR slice.
/// The slice carries the top-left pixel's blue value, so a test can tell frames apart.
#[derive(Debug, Default)]
pub struct FakeEncoder {
    /// Every request, in order.
    pub requests: Vec<EncodeRequest>,
    /// Errors to return for the next calls, first first.
    pub failures: VecDeque<EncodeError>,
}

impl FakeEncoder {
    /// An encoder that works.
    pub fn new() -> FakeEncoder {
        FakeEncoder::default()
    }
}

impl Encoder<Bgra> for FakeEncoder {
    fn encode(&mut self, frame: &Bgra, request: &EncodeRequest) -> Result<Encoded, EncodeError> {
        self.requests.push(*request);
        if let Some(e) = self.failures.pop_front() {
            return Err(e);
        }
        let mark = frame.pixel(0, 0).map_or(0, |p| p[0]) | 0x80;
        let data = if request.keyframe {
            vec![
                0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68, 0xce, 0, 0, 0, 1, 0x65, mark,
            ]
        } else {
            vec![0, 0, 0, 1, 0x41, mark]
        };
        Ok(Encoded {
            data,
            keyframe: request.keyframe,
        })
    }

    fn name(&self) -> &'static str {
        "fake"
    }
}

/// The mark a [`FakeEncoder`] put in a frame: the blue value of its top-left pixel, with
/// the top bit set.
pub fn mark(data: &[u8]) -> Option<u8> {
    data.last().map(|m| m & 0x7f)
}
