//! A pipe writer that never blocks its caller: records go through a bounded queue to a
//! thread of their own that does the writing. The supervisor writes to the net helper
//! (Low integrity, untrusted) this way, so a helper that stops reading cannot stall the
//! service's one event loop, and with it the timers, the Tailscale recheck, the lock at
//! the end and `off` (threat-model 4.7). A full queue means the reader has stopped; the
//! caller ends it rather than wait.

use std::io::Write;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread;

/// What happened to one record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// Queued for the writer.
    Queued,
    /// The queue is full: the reader is not reading. The record was not queued.
    Full,
    /// The pipe failed earlier: the reader is gone. The record was not queued.
    Closed,
}

/// The sending end. Dropping it lets the writer finish what is queued, then close the
/// pipe.
pub struct QueuedWriter {
    queue: SyncSender<Vec<u8>>,
}

impl QueuedWriter {
    /// A writer to `out` that holds at most `capacity` records beyond what the pipe holds.
    pub fn new(mut out: impl Write + Send + 'static, capacity: usize) -> QueuedWriter {
        let (queue, records) = mpsc::sync_channel::<Vec<u8>>(capacity);
        thread::spawn(move || {
            for bytes in records {
                if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
                    return;
                }
            }
        });
        QueuedWriter { queue }
    }

    /// Queues one record without waiting.
    pub fn send(&self, bytes: &[u8]) -> Sent {
        match self.queue.try_send(bytes.to_vec()) {
            Ok(()) => Sent::Queued,
            Err(TrySendError::Full(_)) => Sent::Full,
            Err(TrySendError::Disconnected(_)) => Sent::Closed,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant};

    use super::*;

    /// A pipe end whose reader is a test: each write waits until the test lets it through.
    struct Gated {
        open: Receiver<()>,
        written: Sender<Vec<u8>>,
    }

    impl Write for Gated {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.open
                .recv()
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            let _ = self.written.send(bytes.to_vec());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn gated(capacity: usize) -> (QueuedWriter, Sender<()>, Receiver<Vec<u8>>) {
        let (gate, open) = channel();
        let (written, out) = channel();
        (
            QueuedWriter::new(Gated { open, written }, capacity),
            gate,
            out,
        )
    }

    #[test]
    fn a_reader_that_stops_never_blocks_the_sender() {
        let (writer, _gate, _out) = gated(4);
        let started = Instant::now();
        let mut sent = Vec::new();
        for i in 0..10u8 {
            sent.push(writer.send(&[i; 100]));
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        // Four wait in the queue, and one more if the writer had taken the first into its
        // stalled write by then; the rest are refused.
        let queued = sent.iter().filter(|s| **s == Sent::Queued).count();
        assert!((4..=5).contains(&queued), "{queued} queued");
        assert_eq!(sent.last(), Some(&Sent::Full));
    }

    #[test]
    fn records_arrive_whole_and_in_order() {
        let (writer, gate, out) = gated(8);
        for i in 0..5u8 {
            assert_eq!(writer.send(&[i, i, i]), Sent::Queued);
        }
        for i in 0..5u8 {
            gate.send(()).unwrap();
            assert_eq!(
                out.recv_timeout(Duration::from_secs(5)).unwrap(),
                vec![i, i, i]
            );
        }
    }

    #[test]
    fn a_failed_pipe_reports_closed() {
        let (writer, gate, _out) = gated(1);
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match writer.send(b"x") {
                Sent::Closed => break,
                _ if Instant::now() > deadline => panic!("never closed"),
                _ => thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    #[test]
    fn dropping_the_writer_flushes_what_is_queued() {
        let (writer, gate, out) = gated(4);
        assert_eq!(writer.send(b"a"), Sent::Queued);
        assert_eq!(writer.send(b"b"), Sent::Queued);
        drop(writer);
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        assert_eq!(out.recv_timeout(Duration::from_secs(5)).unwrap(), b"a");
        assert_eq!(out.recv_timeout(Duration::from_secs(5)).unwrap(), b"b");
    }
}
