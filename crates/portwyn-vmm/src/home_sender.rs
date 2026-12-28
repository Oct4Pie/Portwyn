//! Everything the device loop tells Home goes out from this one thread.
//!
//! Each call waits for an answer, and a stuck app can take up to a minute to
//! give one. The loop and Metal's completion thread only leave the newest
//! state here, under a lock that is never held across a call.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use portwyn_xpc::FrameDescription;

use crate::virtio::CursorPosition;

const RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_ATTEMPTS: u32 = 3;
/// A call out this long means the app isn't answering.
const STUCK_AFTER: Duration = Duration::from_millis(250);
/// Failed frames, clears or tries in a row before the display is treated as
/// broken.
const MAX_CONSECUTIVE_FAILURES: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CursorChange {
    Shape {
        width: u32,
        height: u32,
        position: CursorPosition,
        pixels: Vec<u8>,
    },
    Move(CursorPosition),
    Hide,
}

impl CursorChange {
    /// The state after `self`, then `newer`.
    fn followed_by(self, newer: Self) -> Self {
        match (self, newer) {
            (
                Self::Shape {
                    width,
                    height,
                    pixels,
                    ..
                },
                Self::Move(position),
            ) => Self::Shape {
                width,
                height,
                position,
                pixels,
            },
            (_, newer) => newer,
        }
    }
}

/// Who may touch one shared presentation slot.
#[derive(Debug, Default)]
pub(crate) struct SlotOwner(AtomicU8);

impl SlotOwner {
    const FREE: u8 = 0;
    /// Being written, or written and not yet sent.
    const VMM: u8 = 1;
    /// Sent. Home may be reading it until it says otherwise.
    const HOME: u8 = 2;

    fn pass(&self, from: u8, to: u8) -> bool {
        self.0
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(crate) fn is_free(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::FREE
    }

    pub(crate) fn claim(&self) -> bool {
        self.pass(Self::FREE, Self::VMM)
    }

    /// Home never saw what was written.
    pub(crate) fn unclaim(&self) {
        self.pass(Self::VMM, Self::FREE);
    }

    fn send(&self) {
        self.pass(Self::VMM, Self::HOME);
    }

    /// Home is done with it. A release for a slot that isn't Home's is stale.
    pub(crate) fn release(&self) {
        self.pass(Self::HOME, Self::FREE);
    }

    fn is_with_home(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::HOME
    }
}

/// A finished copy, ready for Home.
#[derive(Clone)]
pub(crate) struct ReadyFrame {
    pub(crate) number: u64,
    /// `HomeSender::epoch` when the copy began.
    pub(crate) epoch: u64,
    pub(crate) owner: Arc<SlotOwner>,
    pub(crate) slot: u8,
    pub(crate) generation: u64,
    pub(crate) description: FrameDescription,
    pub(crate) flush_received_at: Instant,
}

/// The calls that may wait for the app.
pub(crate) trait Home: Send + 'static {
    fn clear(&mut self) -> Result<(), String>;
    fn show(&mut self, frame: &ReadyFrame) -> Result<(), String>;
    /// Whether Home holds no frame in `slot`.
    fn slot_available(&mut self, slot: u8) -> Result<bool, String>;
    fn cursor(&mut self, change: &CursorChange) -> Result<(), String>;
}

type Job = Box<dyn FnOnce() + Send>;

enum Work {
    Clear,
    Frame(ReadyFrame),
    Cursor(CursorChange),
    Job(Job),
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // Independent facts, not one state.
struct Outbox {
    /// Goes out before anything posted after it; what was posted before it
    /// is gone.
    clear: bool,
    epoch: u64,
    frame: Option<ReadyFrame>,
    last_frame: u64,
    cursor: Option<CursorChange>,
    /// Linux also moves a hidden pointer. Home would take such a move for the
    /// newest state and never see the hide.
    cursor_visible: bool,
    cursor_retry_at: Option<Instant>,
    /// Callers bound these: app-window queries, frames and releases.
    jobs: VecDeque<Job>,
    /// Frames, the pointer and jobs take turns.
    turn: u8,
    calling: Option<Instant>,
    failures: u64,
    error: Option<String>,
    /// Home shows an older picture than Linux's last frame.
    missed: bool,
    stopped: bool,
}

impl Outbox {
    fn take(&mut self, now: Instant) -> Option<Work> {
        if std::mem::take(&mut self.clear) {
            return Some(Work::Clear);
        }
        for _ in 0..3 {
            self.turn = (self.turn + 1) % 3;
            let work = match self.turn {
                0 => self.frame.take().map(|frame| {
                    // Before the call: the release can come before the answer.
                    frame.owner.send();
                    Work::Frame(frame)
                }),
                1 if self.stopped || self.cursor_retry_at.is_none_or(|at| now >= at) => {
                    self.cursor_retry_at = None;
                    self.cursor.take().map(Work::Cursor)
                }
                1 => None,
                _ => self.jobs.pop_front().map(Work::Job),
            };
            if work.is_some() {
                return work;
            }
        }
        None
    }

    fn fail_frame(&mut self, epoch: u64, error: &str) {
        // A clear since then left nothing to show again.
        if self.epoch == epoch {
            self.missed = true;
        }
        self.count_failure(error);
    }

    fn count_failure(&mut self, error: &str) {
        self.failures += 1;
        if self.failures >= MAX_CONSECUTIVE_FAILURES {
            self.error = Some(format!("{error} ({} failures in a row)", self.failures));
        }
    }
}

#[derive(Default)]
struct Shared {
    outbox: Mutex<Outbox>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Outbox> {
        self.outbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next(&self) -> Option<Work> {
        let mut outbox = self.lock();
        outbox.calling = None;
        loop {
            let now = Instant::now();
            if let Some(work) = outbox.take(now) {
                outbox.calling = Some(now);
                return Some(work);
            }
            if outbox.stopped {
                return None;
            }
            outbox = match outbox.cursor_retry_at.filter(|_| outbox.cursor.is_some()) {
                Some(at) => {
                    self.changed
                        .wait_timeout(outbox, at.saturating_duration_since(now))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait(outbox)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// False once stopped.
    fn pause(&self) -> bool {
        !self
            .changed
            .wait_timeout_while(self.lock(), RETRY_DELAY, |outbox| !outbox.stopped)
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .stopped
    }

    fn run(&self, mut home: impl Home) {
        let mut cursor_attempts = 0;
        while let Some(work) = self.next() {
            match work {
                Work::Clear => self.send_clear(&mut home),
                Work::Frame(frame) => self.send_frame(&mut home, &frame),
                Work::Job(job) => job(),
                Work::Cursor(change) => {
                    let Err(error) = home.cursor(&change) else {
                        cursor_attempts = 0;
                        continue;
                    };
                    eprintln_limited!("the pointer did not reach the app: {error}");
                    cursor_attempts += 1;
                    let mut outbox = self.lock();
                    if cursor_attempts >= MAX_ATTEMPTS || outbox.stopped || outbox.clear {
                        cursor_attempts = 0;
                        continue;
                    }
                    outbox.cursor = Some(match outbox.cursor.take() {
                        Some(newer) => change.followed_by(newer),
                        None => change,
                    });
                    outbox.cursor_retry_at = Some(Instant::now() + RETRY_DELAY);
                }
            }
        }
    }

    /// Nothing newer may pass a clear, so it is repeated until it arrives.
    fn send_clear(&self, home: &mut impl Home) {
        while let Err(error) = home.clear() {
            eprintln_limited!("the app did not clear the display: {error}");
            let mut outbox = self.lock();
            // A newer clear covers this one.
            outbox.clear = false;
            outbox.count_failure(&error);
            drop(outbox);
            if !self.pause() {
                return;
            }
        }
    }

    fn send_frame(&self, home: &mut impl Home, frame: &ReadyFrame) {
        let Err(mut error) = home.show(frame) else {
            self.lock().failures = 0;
            return;
        };
        eprintln!("embedded presentation dropped a frame: {error}");
        loop {
            self.lock().fail_frame(frame.epoch, &error);
            // The app may have taken the frame and only its answer was lost.
            // Then the slot stays Home's until it is released.
            if !frame.owner.is_with_home() {
                return;
            }
            match home.slot_available(frame.slot) {
                Ok(true) => return frame.owner.release(),
                Ok(false) => return,
                Err(unanswered) => error = unanswered,
            }
            if !self.pause() {
                return;
            }
        }
    }
}

pub(crate) struct HomeSender(Arc<Shared>);

/// Runs app-window calls after everything posted before them.
#[cfg_attr(not(feature = "venus"), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct HomeJobs(Arc<Shared>);

#[cfg_attr(not(feature = "venus"), allow(dead_code))]
impl HomeJobs {
    pub(crate) fn post(&self, job: impl FnOnce() + Send + 'static) {
        self.0.lock().jobs.push_back(Box::new(job));
        self.0.changed.notify_one();
    }
}

/// What a copy reports from Metal's completion thread.
#[derive(Clone)]
pub(crate) struct FrameOutlet(Arc<Shared>);

impl FrameOutlet {
    /// Replaces an older frame that hasn't gone out.
    pub(crate) fn finished(&self, frame: ReadyFrame) {
        let mut outbox = self.0.lock();
        if frame.epoch != outbox.epoch || frame.number <= outbox.last_frame {
            frame.owner.unclaim();
            return;
        }
        outbox.last_frame = frame.number;
        if let Some(older) = outbox.frame.replace(frame) {
            older.owner.unclaim();
        }
        drop(outbox);
        self.0.changed.notify_one();
    }

    /// A game's GPU reset fails other processes' in-flight work. Drop the
    /// frame; only a lasting failure ends the display.
    pub(crate) fn failed(&self, frame: &ReadyFrame, error: &str) {
        eprintln!("embedded presentation dropped a frame: {error}");
        self.0.lock().fail_frame(frame.epoch, error);
        frame.owner.unclaim();
    }
}

/// For a thread that pictures or sound wait for, also when every core is busy.
#[allow(unsafe_code)]
pub(crate) fn raise_priority() {
    // SAFETY: it only changes the calling thread.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
}

impl HomeSender {
    pub(crate) fn start(home: impl Home) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        thread::Builder::new()
            .name("portwyn-home".into())
            .spawn(move || {
                raise_priority();
                worker.run(home);
            })
            .context("could not start the thread that talks to the app")?;
        Ok(Self(shared))
    }

    #[cfg(feature = "venus")]
    pub(crate) fn jobs(&self) -> HomeJobs {
        HomeJobs(Arc::clone(&self.0))
    }

    pub(crate) fn frames(&self) -> FrameOutlet {
        FrameOutlet(Arc::clone(&self.0))
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.0.lock().epoch
    }

    /// Frames copied or queued before this are never shown.
    pub(crate) fn clear(&self) {
        let mut outbox = self.0.lock();
        outbox.epoch += 1;
        outbox.clear = true;
        outbox.missed = false;
        // Home also hides the pointer on a clear.
        outbox.cursor = None;
        outbox.cursor_visible = false;
        if let Some(frame) = outbox.frame.take() {
            frame.owner.unclaim();
        }
        drop(outbox);
        self.0.changed.notify_one();
    }

    pub(crate) fn move_cursor(&self, change: CursorChange) {
        let mut outbox = self.0.lock();
        match change {
            CursorChange::Shape { .. } => outbox.cursor_visible = true,
            CursorChange::Move(_) if !outbox.cursor_visible => return,
            CursorChange::Move(_) => {}
            CursorChange::Hide => outbox.cursor_visible = false,
        }
        outbox.cursor = Some(match outbox.cursor.take() {
            Some(older) => older.followed_by(change),
            None => change,
        });
        drop(outbox);
        self.0.changed.notify_one();
    }

    pub(crate) fn set_missed(&self, missed: bool) {
        self.0.lock().missed = missed;
    }

    pub(crate) fn missed(&self) -> bool {
        self.0.lock().missed
    }

    pub(crate) fn take_error(&self) -> Option<String> {
        self.0.lock().error.take()
    }

    /// The app hasn't answered a call for a while.
    pub(crate) fn is_stuck(&self) -> bool {
        self.0
            .lock()
            .calling
            .is_some_and(|since| since.elapsed() >= STUCK_AFTER)
    }
}

impl Drop for HomeSender {
    /// The thread sends what is left and ends. Not joined: it may be waiting
    /// for a stuck app.
    fn drop(&mut self) {
        self.0.lock().stopped = true;
        self.0.changed.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::mpsc::{Receiver, Sender, channel},
        time::Instant,
    };

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    fn at(x: u32) -> CursorPosition {
        CursorPosition {
            x,
            ..CursorPosition::default()
        }
    }

    fn shape(pixel: u8, x: u32) -> CursorChange {
        CursorChange::Shape {
            width: 1,
            height: 1,
            position: at(x),
            pixels: vec![pixel; 4],
        }
    }

    struct Pointer<F>(F);

    impl<F: FnMut(&CursorChange) -> Result<(), String> + Send + 'static> Home for Pointer<F> {
        fn clear(&mut self) -> Result<(), String> {
            Ok(())
        }

        fn show(&mut self, _: &ReadyFrame) -> Result<(), String> {
            Ok(())
        }

        fn slot_available(&mut self, _: u8) -> Result<bool, String> {
            Ok(true)
        }

        fn cursor(&mut self, change: &CursorChange) -> Result<(), String> {
            (self.0)(change)
        }
    }

    /// An app that takes a change, then waits to be told its answer.
    #[allow(clippy::type_complexity)]
    fn stuck_app() -> (
        HomeSender,
        Receiver<CursorChange>,
        Sender<Result<(), String>>,
    ) {
        let (seen, received) = channel();
        let (answer, answers) = channel();
        let sender = HomeSender::start(Pointer(move |change: &CursorChange| {
            let _ = seen.send(change.clone());
            answers.recv().unwrap_or(Ok(()))
        }))
        .unwrap();
        (sender, received, answer)
    }

    #[test]
    fn a_release_only_frees_a_slot_that_was_sent() {
        let owner = SlotOwner::default();
        assert!(owner.claim());
        // Left over from a frame whose answer was lost.
        owner.release();
        assert!(!owner.claim());
        owner.send();
        owner.unclaim();
        assert!(!owner.claim());
        owner.release();
        assert!(owner.claim());
    }

    /// Reports what it is sent and fails the first two clears.
    struct Failing(Sender<String>, u32);

    impl Home for Failing {
        fn clear(&mut self) -> Result<(), String> {
            self.1 += 1;
            let _ = self.0.send(format!("clear {}", self.1));
            if self.1 < 3 {
                Err("busy".into())
            } else {
                Ok(())
            }
        }

        fn show(&mut self, frame: &ReadyFrame) -> Result<(), String> {
            let _ = self.0.send(format!("frame {}", frame.number));
            Ok(())
        }

        fn slot_available(&mut self, _: u8) -> Result<bool, String> {
            Ok(true)
        }

        fn cursor(&mut self, _: &CursorChange) -> Result<(), String> {
            Ok(())
        }
    }

    fn frame(number: u64, epoch: u64) -> ReadyFrame {
        let owner = Arc::<SlotOwner>::default();
        assert!(owner.claim());
        ReadyFrame {
            number,
            epoch,
            owner,
            slot: 0,
            generation: number,
            description: FrameDescription {
                width: 1,
                height: 1,
                source_x: 0,
                source_y: 0,
                source_width: 1,
                source_height: 1,
                guest_size: None,
                pixel_format: portwyn_xpc::PixelFormat::Bgra8Unorm,
            },
            flush_received_at: Instant::now(),
        }
    }

    #[test]
    fn a_failing_clear_is_repeated_and_holds_newer_frames() {
        let (seen, received) = channel();
        let sender = HomeSender::start(Failing(seen, 0)).unwrap();
        let old = frame(1, sender.epoch());
        sender.clear();
        sender.frames().finished(frame(2, sender.epoch()));
        // Its copy ended after the clear.
        sender.frames().finished(old.clone());
        assert!(old.owner.is_free());
        for expected in ["clear 1", "clear 2", "clear 3", "frame 2"] {
            assert_eq!(received.recv_timeout(WAIT).unwrap(), expected);
        }
        drop(sender);
        assert!(received.recv_timeout(WAIT).is_err());
    }

    #[test]
    fn moves_do_not_wait_for_a_stuck_app_and_only_the_newest_is_sent() {
        let (sender, received, answer) = stuck_app();
        sender.move_cursor(shape(1, 0));
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(1, 0));
        let started = Instant::now();
        for x in 1..=1000 {
            sender.move_cursor(CursorChange::Move(at(x)));
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(received.try_recv().is_err());
        answer.send(Ok(())).unwrap();
        assert_eq!(
            received.recv_timeout(WAIT).unwrap(),
            CursorChange::Move(at(1000))
        );
        answer.send(Ok(())).unwrap();
        drop(sender);
        assert!(received.recv_timeout(WAIT).is_err());
    }

    #[test]
    fn moves_keep_their_place_between_shapes_and_hides() {
        let (sender, received, answer) = stuck_app();
        sender.move_cursor(CursorChange::Move(at(9))); // no shape yet
        sender.move_cursor(shape(1, 0));
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(1, 0));

        // A new shape keeps the moves after it, not those before it.
        sender.move_cursor(CursorChange::Move(at(1)));
        sender.move_cursor(shape(2, 2));
        sender.move_cursor(CursorChange::Move(at(3)));
        answer.send(Ok(())).unwrap();
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(2, 3));

        // A move can't replace a hide.
        sender.move_cursor(CursorChange::Move(at(4)));
        sender.move_cursor(CursorChange::Hide);
        sender.move_cursor(CursorChange::Move(at(5)));
        answer.send(Ok(())).unwrap();
        assert_eq!(received.recv_timeout(WAIT).unwrap(), CursorChange::Hide);
        sender.move_cursor(CursorChange::Move(at(6)));
        sender.move_cursor(shape(3, 7));
        answer.send(Ok(())).unwrap();
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(3, 7));
    }

    #[test]
    fn a_failed_shape_is_sent_again_with_the_newest_position() {
        let (sender, received, answer) = stuck_app();
        sender.move_cursor(shape(1, 0));
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(1, 0));
        sender.move_cursor(CursorChange::Move(at(8)));
        answer.send(Err("busy".into())).unwrap();
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(1, 8));
        for _ in 1..MAX_ATTEMPTS {
            answer.send(Err("gone".into())).unwrap();
        }
        // Given up; the next change still goes out.
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(1, 8));
        assert!(received.recv_timeout(RETRY_DELAY * 2).is_err());
        sender.move_cursor(CursorChange::Hide);
        assert_eq!(received.recv_timeout(WAIT).unwrap(), CursorChange::Hide);
        answer.send(Ok(())).unwrap();
    }

    #[test]
    fn the_last_change_is_sent_before_the_thread_ends() {
        let (sender, received, answer) = stuck_app();
        sender.move_cursor(shape(1, 0));
        assert_eq!(received.recv_timeout(WAIT).unwrap(), shape(1, 0));
        sender.move_cursor(CursorChange::Hide);
        drop(sender);
        answer.send(Ok(())).unwrap();
        assert_eq!(received.recv_timeout(WAIT).unwrap(), CursorChange::Hide);
        answer.send(Ok(())).unwrap();
        assert!(received.recv_timeout(WAIT).is_err());
    }
}
