//! A pipe writer that never blocks its caller: records go through a bounded queue to a
//! thread of their own that does the writing. The supervisor writes to the net helper
//! (Low integrity, untrusted) this way, so a helper that stops reading cannot stall the
//! service's one event loop, and with it the timers, the Tailscale recheck, the lock at
//! the end and `off` (threat-model 4.7). A full queue means the reader has stopped: the
//! writer says so once, itself, and the owner ends the reader rather than wait for it.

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
    /// Told the first time the queue is full, and only then.
    on_full: Option<Box<dyn FnOnce() + Send>>,
}

impl QueuedWriter {
    /// A writer to `out` that holds at most `capacity` records beyond what the pipe holds.
    /// `on_full` runs once, on the sender's thread, the first time a record finds the
    /// queue full: the reader has stopped, whether or not its pipe ever closes.
    pub fn new(
        mut out: impl Write + Send + 'static,
        capacity: usize,
        on_full: impl FnOnce() + Send + 'static,
    ) -> QueuedWriter {
        let (queue, records) = mpsc::sync_channel::<Vec<u8>>(capacity);
        thread::spawn(move || {
            for bytes in records {
                if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
                    return;
                }
            }
        });
        QueuedWriter {
            queue,
            on_full: Some(Box::new(on_full)),
        }
    }

    /// Queues one record without waiting.
    pub fn send(&mut self, bytes: &[u8]) -> Sent {
        match self.queue.try_send(bytes.to_vec()) {
            Ok(()) => Sent::Queued,
            Err(TrySendError::Full(_)) => {
                if let Some(on_full) = self.on_full.take() {
                    on_full();
                }
                Sent::Full
            }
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
        let (writer, gate, out, _full) = gated_telling(capacity);
        (writer, gate, out)
    }

    /// As [`gated`], with each `on_full` call arriving on the last channel.
    fn gated_telling(
        capacity: usize,
    ) -> (QueuedWriter, Sender<()>, Receiver<Vec<u8>>, Receiver<()>) {
        let (gate, open) = channel();
        let (written, out) = channel();
        let (tell, full) = channel();
        let writer = QueuedWriter::new(Gated { open, written }, capacity, move || {
            let _ = tell.send(());
        });
        (writer, gate, out, full)
    }

    #[test]
    fn a_reader_that_stops_never_blocks_the_sender() {
        let (mut writer, _gate, _out) = gated(4);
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
    fn a_full_queue_is_told_once_while_the_pipe_stays_open() {
        // The reader holds its pipe open and reads nothing: no write fails and nothing
        // closes, so only the queue itself can say that it has stopped.
        let (mut writer, _gate, _out, full) = gated_telling(2);
        let mut sent = Vec::new();
        while sent.last() != Some(&Sent::Full) {
            assert!(full.try_recv().is_err(), "told before the queue was full");
            sent.push(writer.send(b"record"));
            assert!(sent.len() <= 4, "the queue never filled: {sent:?}");
        }
        assert_eq!(full.try_recv(), Ok(()));
        // More refused records say nothing more: one stalled reader is one fault.
        assert_eq!(writer.send(b"record"), Sent::Full);
        assert_eq!(writer.send(b"record"), Sent::Full);
        assert!(full.try_recv().is_err());
    }

    #[test]
    fn a_real_pipe_nobody_reads_ends_in_full_not_in_a_wait() {
        // The fault itself, on an operating-system pipe: the reader holds its end open and
        // reads nothing, so the pipe fills and a write to it waits for as long as it likes.
        let (mut reader, pipe) = io::pipe().unwrap();
        let (tell, full) = channel();
        let mut writer = QueuedWriter::new(pipe, 4, move || {
            let _ = tell.send(());
        });
        let record = [0x5a_u8; 64 * 1024];
        let started = Instant::now();
        let mut queued = 0usize;
        while writer.send(&record) == Sent::Queued {
            queued += 1;
            assert!(queued < 10_000, "the pipe never filled");
            // Give the writer its turn, as the event loop's own pace does.
            thread::sleep(Duration::from_millis(1));
        }
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(queued >= 4, "{queued} queued");
        assert_eq!(full.try_recv(), Ok(()));

        // The records that were taken are whole and in order once the reader reads again.
        let mut first = vec![0u8; record.len()];
        io::Read::read_exact(&mut reader, &mut first).unwrap();
        assert_eq!(first, record);

        // With the reader gone the stalled write fails, and the sender is told so.
        drop(reader);
        let deadline = Instant::now() + Duration::from_secs(5);
        while writer.send(&record) != Sent::Closed {
            assert!(Instant::now() < deadline, "never closed");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn records_arrive_whole_and_in_order() {
        let (mut writer, gate, out) = gated(8);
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
        let (mut writer, gate, _out) = gated(1);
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
        let (mut writer, gate, out) = gated(4);
        assert_eq!(writer.send(b"a"), Sent::Queued);
        assert_eq!(writer.send(b"b"), Sent::Queued);
        drop(writer);
        gate.send(()).unwrap();
        gate.send(()).unwrap();
        assert_eq!(out.recv_timeout(Duration::from_secs(5)).unwrap(), b"a");
        assert_eq!(out.recv_timeout(Duration::from_secs(5)).unwrap(), b"b");
    }
}
