//! Runs a callback on the main thread when a descriptor can be read.
//!
//! A `CFFileDescriptor` loses data that arrives while its callback is being
//! switched off, even after it is switched on again. A dispatch source looks
//! at the descriptor each time it is armed.

use std::cell::Cell;
use std::ffi::{c_ulong, c_void};
use std::os::fd::{AsRawFd as _, BorrowedFd, OwnedFd};

type Object = *mut c_void;
type Work = extern "C" fn(*mut c_void);

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    static _dispatch_source_type_read: c_void;
    fn dispatch_source_create(
        kind: *const c_void,
        handle: usize,
        mask: c_ulong,
        queue: *const c_void,
    ) -> Object;
    fn dispatch_source_set_event_handler_f(source: Object, handler: Work);
    fn dispatch_source_set_cancel_handler_f(source: Object, handler: Work);
    fn dispatch_set_context(object: Object, context: *mut c_void);
    fn dispatch_source_cancel(source: Object);
    fn dispatch_resume(object: Object);
    fn dispatch_suspend(object: Object);
    fn dispatch_release(object: Object);
}

struct Shared {
    source: Object,
    armed: Cell<bool>,
    ready: Box<dyn Fn()>,
    /// The source needs its descriptor open until it is cancelled.
    _fd: OwnedFd,
}

impl Shared {
    fn arm(&self, armed: bool) {
        if armed != self.armed.replace(armed) {
            // SAFETY: suspend and resume alternate, and the source is alive.
            unsafe {
                if armed {
                    dispatch_resume(self.source);
                } else {
                    dispatch_suspend(self.source);
                }
            }
        }
    }
}

/// Whether to arm again after a look at the descriptor, which had data
/// `before` it and has some `now`.
///
/// Data that came during the look has had no call. Data that was there before
/// and gave no `progress`, as after a hangup, is left to a timer.
pub fn listen_again(
    before: bool,
    now: bool,
    progress: bool,
    comes_otherwise: impl FnOnce() -> bool,
) -> bool {
    !now || (progress || !before) && !comes_otherwise()
}

/// Starts disarmed. Each call disarms it again, so a descriptor nobody reads
/// can't keep the thread busy. Use it on its queue's thread only.
pub struct ReadWake(*mut Shared);

impl ReadWake {
    /// `ready` is not called after the drop.
    #[must_use]
    pub fn new(fd: BorrowedFd<'_>, ready: impl Fn() + 'static) -> Option<Self> {
        // SAFETY: the main queue is never freed.
        unsafe { Self::on(&raw const _dispatch_main_q, fd, ready) }
    }

    /// # Safety
    /// `queue` must be a live serial queue.
    unsafe fn on(
        queue: *const c_void,
        fd: BorrowedFd<'_>,
        ready: impl Fn() + 'static,
    ) -> Option<Self> {
        extern "C" fn event(context: *mut c_void) {
            // SAFETY: freed only by `cancelled`, which runs after this.
            let shared = unsafe { &*context.cast::<Shared>() };
            shared.arm(false);
            (shared.ready)();
        }
        extern "C" fn cancelled(context: *mut c_void) {
            // SAFETY: the last use of the pointer from `Box::into_raw`.
            drop(unsafe { Box::from_raw(context.cast::<Shared>()) });
        }
        let fd = fd.try_clone_to_owned().ok()?;
        let handle = usize::try_from(fd.as_raw_fd()).ok()?;
        // SAFETY: the context outlives the source's handlers.
        unsafe {
            let source =
                dispatch_source_create(&raw const _dispatch_source_type_read, handle, 0, queue);
            if source.is_null() {
                return None;
            }
            let shared = Box::into_raw(Box::new(Shared {
                source,
                armed: Cell::new(false),
                ready: Box::new(ready),
                _fd: fd,
            }));
            dispatch_set_context(source, shared.cast());
            dispatch_source_set_event_handler_f(source, event);
            dispatch_source_set_cancel_handler_f(source, cancelled);
            Some(Self(shared))
        }
    }

    /// Call back once: now if there is something to read, or when there is.
    pub fn arm(&self) {
        self.shared().arm(true);
    }

    pub fn disarm(&self) {
        self.shared().arm(false);
    }

    fn shared(&self) -> &Shared {
        // SAFETY: freed only after `drop` cancels the source.
        unsafe { &*self.0 }
    }
}

impl Drop for ReadWake {
    fn drop(&mut self) {
        let shared = self.shared();
        let source = shared.source;
        // SAFETY: a suspended source would never run its cancel handler, which
        // frees `shared`. This releases the reference from the create call.
        unsafe {
            dispatch_source_cancel(source);
            if !shared.armed.replace(true) {
                dispatch_resume(source);
            }
            dispatch_release(source);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{PipeReader, PipeWriter, Read as _, Write as _};
    use std::os::fd::AsFd as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    use std::time::{Duration, Instant};

    unsafe extern "C" {
        fn dispatch_queue_create(label: *const std::ffi::c_char, kind: *const c_void) -> Object;
        fn dispatch_sync_f(queue: *const c_void, context: *mut c_void, work: Work);
    }

    /// Stands in for the main thread.
    struct Queue(Object);

    impl Queue {
        fn run<T>(&self, work: impl FnOnce() -> T) -> T {
            extern "C" fn call<F: FnMut()>(context: *mut c_void) {
                unsafe { (*context.cast::<F>())() };
            }
            fn work_of<F: FnMut()>(_: &F) -> Work {
                call::<F>
            }
            let (mut work, mut out) = (Some(work), None);
            let mut once = || out = Some(work.take().unwrap()());
            let function = work_of(&once);
            unsafe { dispatch_sync_f(self.0, (&raw mut once).cast(), function) };
            out.unwrap()
        }
    }

    struct Setup {
        queue: Queue,
        wake: Option<ReadWake>,
        calls: Arc<AtomicU32>,
        reader: PipeReader,
        writer: PipeWriter,
    }

    fn setup() -> Setup {
        let queue =
            Queue(unsafe { dispatch_queue_create(c"read-wake".as_ptr(), std::ptr::null()) });
        let (reader, writer) = std::io::pipe().unwrap();
        let calls = Arc::new(AtomicU32::new(0));
        let count = Arc::clone(&calls);
        let ready = move || {
            count.fetch_add(1, SeqCst);
        };
        let wake = unsafe { ReadWake::on(queue.0, reader.as_fd(), ready) };
        assert!(wake.is_some());
        Setup {
            queue,
            wake,
            calls,
            reader,
            writer,
        }
    }

    impl Setup {
        fn arm(&self, armed: bool) {
            let wake = self.wake.as_ref().unwrap();
            self.queue
                .run(|| if armed { wake.arm() } else { wake.disarm() });
        }

        fn calls_reach(&self, count: u32) -> bool {
            let end = Instant::now() + Duration::from_secs(5);
            while self.calls.load(SeqCst) < count && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.stays(count)
        }

        fn stays(&self, count: u32) -> bool {
            std::thread::sleep(Duration::from_millis(20));
            self.calls.load(SeqCst) == count
        }
    }

    #[test]
    fn data_from_before_a_switch_is_not_lost() {
        let mut s = setup();
        for round in 1..=50 {
            s.arm(true);
            // The byte comes in the middle of a turn that disarms.
            let wake = s.wake.as_ref().unwrap();
            let writer = &mut s.writer;
            s.queue.run(|| {
                writer.write_all(&[1]).unwrap();
                wake.disarm();
            });
            assert_eq!(s.calls.load(SeqCst), round - 1);
            s.arm(true);
            let end = Instant::now() + Duration::from_secs(5);
            while s.calls.load(SeqCst) < round {
                assert!(Instant::now() < end, "round {round} was lost");
                std::thread::yield_now();
            }
            s.queue.run(|| s.reader.read_exact(&mut [0])).unwrap();
        }
    }

    #[test]
    fn unread_data_calls_once_for_each_arm() {
        let mut s = setup();
        s.writer.write_all(&[1]).unwrap();
        assert!(s.stays(0));
        s.arm(true);
        assert!(s.calls_reach(1));
        s.arm(true);
        assert!(s.calls_reach(2));
    }

    /// Home's pick-up: a frame leaves with one of three drawables, and a frame
    /// that finds none waits for the next to come back.
    #[allow(clippy::struct_excessive_bools)] // Each is one queued event.
    #[derive(Default)]
    struct Home {
        script: u32,
        frames: u32,
        out: u32,
        armed: bool,
        /// Queued calls: from the descriptor, and from the timer, which a
        /// returned drawable can bring forward.
        call: bool,
        tick: bool,
        waiting: bool,
    }

    impl Home {
        /// Something else can happen here.
        fn meanwhile(&mut self) {
            match self.script % 4 {
                1 if self.frames < 3 => self.frames += 1,
                2 if self.out > 0 => {
                    self.out -= 1;
                    self.tick |= std::mem::take(&mut self.waiting);
                }
                3 => self.tick = true,
                _ => {}
            }
            self.script /= 4;
            self.call |= self.armed && self.frames > 0;
        }

        fn blocked(&mut self) -> bool {
            self.waiting |= self.out == 3 && self.frames > 0;
            self.out == 3
        }

        /// As `poll` in `presentation_host.rs`.
        fn look(&mut self) {
            let before = self.frames > 0;
            self.meanwhile();
            let mut progress = false;
            let mut full = self.blocked();
            self.meanwhile();
            while !full && self.frames > 0 {
                self.frames -= 1;
                self.out += 1;
                progress = true;
                self.meanwhile();
                full = self.blocked();
            }
            self.meanwhile();
            let now = self.frames > 0;
            self.meanwhile();
            if listen_again(before, now, progress, || self.blocked()) {
                self.armed = true;
            }
            self.meanwhile();
        }

        fn turn(&mut self) {
            if std::mem::take(&mut self.tick) {
                self.look();
                self.armed = true;
            } else if std::mem::take(&mut self.call) {
                self.armed = false;
                self.look();
            }
            self.meanwhile();
        }
    }

    #[test]
    fn no_order_of_events_leaves_a_frame_behind() {
        // A tick can take the frame and leave its call queued.
        for (out, call) in (0..8).map(|n| (n / 2, n % 2 == 1)) {
            for script in 0..4_u32.pow(9) {
                let mut home = Home {
                    script,
                    out,
                    call,
                    armed: true,
                    ..Home::default()
                };
                while home.script > 0 || home.call || home.tick {
                    home.turn();
                }
                let comes = if home.frames > 0 {
                    home.waiting && home.out == 3
                } else {
                    home.armed
                };
                assert!(comes, "script {script}, {out} drawables out, {call}");
            }
        }
    }

    #[test]
    fn unread_data_without_progress_is_left_to_the_timer() {
        assert!(!listen_again(true, true, false, || false));
    }

    #[test]
    fn nothing_is_called_after_the_drop() {
        for armed in [false, true] {
            let mut s = setup();
            s.arm(armed);
            let (wake, writer) = (s.wake.take(), &mut s.writer);
            s.queue.run(|| {
                writer.write_all(&[1]).unwrap();
                drop(wake);
            });
            assert!(s.stays(0));
            // The source has let go of its copy of the descriptor.
            assert_eq!(Arc::strong_count(&s.calls), 1);
        }
    }
}
