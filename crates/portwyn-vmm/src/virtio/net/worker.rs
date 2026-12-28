//! Host sockets can stall even when polled with a zero timeout. Keep the
//! entire NAT stack on one thread, separate from the vCPU exit loop. Only
//! the coordinator touches guest memory, queues and interrupts.

use super::{MAX_PENDING_RX_FRAMES, NetworkBackend, QUEUE_SIZE};
use anyhow::{Context, Result, bail};
use rustix::event::{PollFd, PollFlags, Timespec};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TryRecvError, TrySendError},
    },
    time::{Duration, Instant},
};

/// Leave data in the sockets while the guest has this many replies unread.
const READ_AHEAD_FRAMES: usize = 64;
const WAIT_LIMIT: Duration = Duration::from_secs(1);
/// A socket that stays ready without producing a frame must not spin.
const IDLE_PASSES: u32 = 16;
const IDLE_PASS_WAIT: Duration = Duration::from_millis(1);

pub(in crate::virtio) trait SocketBackend {
    fn transmit(&mut self, frame: &[u8], pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()>;

    /// Sleep until a socket or timer needs `dispatch`, or `wake` is readable.
    fn wait(&mut self, wake: BorrowedFd<'_>, limit: Duration);

    fn dispatch(&mut self, pending_rx: &mut VecDeque<Vec<u8>>) -> Result<()>;
}

/// Wakes the NAT thread out of its socket wait.
struct Doorbell {
    rung: AtomicBool,
    stop: AtomicBool,
    writer: UnixStream,
}

impl Doorbell {
    fn ring(&self) {
        if !self.rung.swap(true, Ordering::AcqRel) {
            let _ = (&self.writer).write(&[1]);
        }
    }
}

#[derive(Default)]
struct Replies {
    frames: VecDeque<Vec<u8>>,
    wake: Option<Box<dyn Fn() + Send + Sync>>,
    /// The NAT thread waits for `frames` to be taken.
    full: bool,
    error: Option<anyhow::Error>,
}

struct Nat<B> {
    backend: B,
    doorbell: Arc<Doorbell>,
    bell: UnixStream,
    replies: Arc<Mutex<Replies>>,
    incoming: VecDeque<Vec<u8>>,
    dropped_rx: u64,
}

impl<B: SocketBackend> Nat<B> {
    fn run(mut self, frames: &mpsc::Receiver<Vec<u8>>) {
        if let Err(error) = self.serve(frames) {
            let mut replies = self.replies.lock().unwrap();
            replies.error = Some(error);
            if let Some(wake) = &replies.wake {
                wake();
            }
        }
    }

    fn serve(&mut self, frames: &mpsc::Receiver<Vec<u8>>) -> Result<()> {
        let mut idle_passes = 0;
        loop {
            // Rearm before draining: a later frame rings again.
            let _ = self.bell.read(&mut [0; 8]);
            self.doorbell.rung.swap(false, Ordering::AcqRel);
            if self.doorbell.stop.load(Ordering::Acquire) {
                return Ok(());
            }
            loop {
                match frames.try_recv() {
                    Ok(frame) => {
                        let started = Instant::now();
                        self.backend.transmit(&frame, &mut self.incoming)?;
                        warn_if_slow("transmit", started);
                        self.publish();
                        idle_passes = 0;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if self.must_wait_for_guest() {
                self.wait_for_bell(WAIT_LIMIT);
                continue;
            }
            if idle_passes >= IDLE_PASSES {
                self.wait_for_bell(IDLE_PASS_WAIT);
            }
            let started = Instant::now();
            self.backend.wait(self.bell.as_fd(), WAIT_LIMIT);
            let ready = Instant::now();
            self.backend.dispatch(&mut self.incoming)?;
            warn_if_slow("poll", ready);
            idle_passes = if self.incoming.is_empty() && ready - started < IDLE_PASS_WAIT {
                idle_passes + 1
            } else {
                0
            };
            self.publish();
        }
    }

    fn must_wait_for_guest(&self) -> bool {
        let mut replies = self.replies.lock().unwrap();
        replies.full = replies.frames.len() >= READ_AHEAD_FRAMES;
        replies.full
    }

    fn wait_for_bell(&self, limit: Duration) {
        let mut wait = [PollFd::new(&self.bell, PollFlags::IN)];
        let limit = Timespec {
            tv_sec: i64::try_from(limit.as_secs()).unwrap_or(1),
            tv_nsec: i64::from(limit.subsec_nanos()),
        };
        let _ = rustix::event::poll(&mut wait, Some(&limit));
    }

    fn publish(&mut self) {
        if self.incoming.is_empty() {
            return;
        }
        let mut replies = self.replies.lock().unwrap();
        let empty = replies.frames.is_empty();
        let room = MAX_PENDING_RX_FRAMES - replies.frames.len();
        if self.incoming.len() > room {
            self.dropped_rx += (self.incoming.len() - room) as u64;
            self.incoming.truncate(room);
            if self.dropped_rx.is_power_of_two() {
                eprintln!(
                    "virtio-net: dropped {} NAT replies with a full receive queue",
                    self.dropped_rx
                );
            }
        }
        replies.frames.append(&mut self.incoming);
        // One wake per empty-to-ready transition. An unready guest
        // gets the queued replies on its next regular pump.
        if empty && let Some(wake) = &replies.wake {
            wake();
        }
    }
}

fn warn_if_slow(what: &str, started: Instant) {
    let elapsed = started.elapsed();
    if elapsed >= Duration::from_millis(50) {
        eprintln!(
            "virtio-net: {what} took {} ms on the NAT thread",
            elapsed.as_millis()
        );
    }
}

pub(super) struct NetworkWorker {
    frames: SyncSender<Vec<u8>>,
    doorbell: Arc<Doorbell>,
    replies: Arc<Mutex<Replies>>,
    dropped_tx: u64,
}

impl NetworkWorker {
    pub(super) fn start<B: SocketBackend>(
        create: impl FnOnce() -> Result<B> + Send + 'static,
    ) -> Result<Self> {
        let (frames, outgoing) = mpsc::sync_channel(usize::from(QUEUE_SIZE));
        let (started, ready) = mpsc::sync_channel(1);
        let (bell, writer) = UnixStream::pair().context("create the NAT wake socket")?;
        bell.set_nonblocking(true)?;
        writer.set_nonblocking(true)?;
        let doorbell = Arc::new(Doorbell {
            rung: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            writer,
        });
        let replies = Arc::new(Mutex::new(Replies::default()));
        let (shared, wake) = (Arc::clone(&replies), Arc::clone(&doorbell));
        let run = move || {
            // Bind the SSH forward before reporting success. No FFI pointers
            // or callback state ever cross the thread boundary.
            let backend = match create() {
                Ok(backend) => backend,
                Err(error) => {
                    let _ = started.send(Err(error));
                    return;
                }
            };
            if started.send(Ok(())).is_err() {
                return;
            }
            Nat {
                backend,
                doorbell: wake,
                bell,
                replies: shared,
                incoming: VecDeque::new(),
                dropped_rx: 0,
            }
            .run(&outgoing);
        };
        std::thread::Builder::new()
            .name("portwyn-nat".into())
            .spawn(run)?;
        ready
            .recv()
            .context("NAT thread stopped during startup")??;
        Ok(Self {
            frames,
            doorbell,
            replies,
            dropped_tx: 0,
        })
    }
}

impl Drop for NetworkWorker {
    fn drop(&mut self) {
        self.doorbell.stop.store(true, Ordering::Release);
        self.doorbell.ring();
    }
}

impl NetworkBackend for NetworkWorker {
    fn install_wake(&mut self, wake: Box<dyn Fn() + Send + Sync>) {
        self.replies.lock().unwrap().wake = Some(wake);
    }

    fn transmit(&mut self, frame: &[u8], _: &mut VecDeque<Vec<u8>>) -> Result<()> {
        match self.frames.try_send(frame.to_vec()) {
            Ok(()) => self.doorbell.ring(),
            Err(TrySendError::Full(_)) => {
                self.dropped_tx += 1;
                if self.dropped_tx.is_power_of_two() {
                    eprintln!(
                        "virtio-net: dropped {} packets with a full NAT queue",
                        self.dropped_tx
                    );
                }
            }
            Err(TrySendError::Disconnected(_)) => bail!("NAT thread stopped"),
        }
        Ok(())
    }

    /// Take the replies that are ready. The NAT thread watches its sockets.
    fn poll(&mut self, pending: &mut VecDeque<Vec<u8>>) -> Result<()> {
        let mut replies = self.replies.lock().unwrap();
        if let Some(error) = replies.error.take() {
            return Err(error);
        }
        pending.append(&mut replies.frames);
        if std::mem::take(&mut replies.full) {
            self.doorbell.ring();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender};

    struct Paused {
        waiting: Sender<()>,
        resume: Receiver<()>,
    }

    impl SocketBackend for Paused {
        fn wait(&mut self, _: BorrowedFd<'_>, _: Duration) {
            let _ = self.waiting.send(());
            let _ = self.resume.recv_timeout(Duration::from_secs(3));
        }

        fn dispatch(&mut self, pending: &mut VecDeque<Vec<u8>>) -> Result<()> {
            pending.extend((0..=MAX_PENDING_RX_FRAMES).map(|n| n.to_le_bytes().to_vec()));
            Ok(())
        }

        fn transmit(&mut self, _: &[u8], _: &mut VecDeque<Vec<u8>>) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn blocked_socket_cannot_block_the_coordinator_or_unbound_either_queue() {
        let (waiting, started) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (wake, ready) = mpsc::channel();
        let mut worker = NetworkWorker::start(move || Ok(Paused { waiting, resume })).unwrap();
        worker.install_wake(Box::new(move || wake.send(()).unwrap()));
        let mut packets = VecDeque::new();
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        for _ in 0..=QUEUE_SIZE {
            worker.poll(&mut packets).unwrap();
            worker.transmit(&[1], &mut packets).unwrap();
        }
        assert_eq!(worker.dropped_tx, 1);
        assert!(packets.is_empty());
        release.send(()).unwrap();
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        // The unread backlog stops further socket reads until it is taken.
        assert!(started.recv_timeout(Duration::from_millis(100)).is_err());
        worker.poll(&mut packets).unwrap();
        assert_eq!(packets.len(), MAX_PENDING_RX_FRAMES);
        assert_eq!(packets[0], 0usize.to_le_bytes());
        assert_eq!(packets[1], 1usize.to_le_bytes());
        assert!(ready.try_recv().is_err());
        started.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    struct Restless {
        passes: Sender<()>,
    }

    impl SocketBackend for Restless {
        fn wait(&mut self, _: BorrowedFd<'_>, _: Duration) {}

        fn dispatch(&mut self, _: &mut VecDeque<Vec<u8>>) -> Result<()> {
            self.passes.send(()).context("test ended")
        }

        fn transmit(&mut self, _: &[u8], _: &mut VecDeque<Vec<u8>>) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_socket_that_stays_ready_does_not_spin() {
        let (passes, seen) = mpsc::channel();
        let worker = NetworkWorker::start(move || Ok(Restless { passes })).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        drop(worker);
        let passes = seen.try_iter().count();
        assert!(passes < 200, "{passes} passes in 100 ms");
    }

    #[test]
    fn startup_reports_a_failed_port_forward() {
        let result = NetworkWorker::start(|| -> Result<Paused> { bail!("port busy") });
        assert_eq!(result.err().unwrap().to_string(), "port busy");
    }
}
