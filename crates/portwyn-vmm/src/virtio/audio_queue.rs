//! The Mac's default output. Opening, starting and pausing one takes macOS up
//! to a tenth of a second, so a thread of its own makes every call to it. The
//! device loop only leaves sound for that thread and reads how much has played.

#![allow(unsafe_code)]

use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use super::sound::{AudioFormat, AudioReceipt, AudioSink, AudioWake};
use crate::audio_deadline::{OutputDeadline, StallChange};

unsafe extern "C" {
    fn portwyn_audio_output_new(
        sample_rate: u32,
        channels: u32,
        bits_per_sample: u32,
        finished: extern "C" fn(*mut c_void, u32),
        context: *mut c_void,
    ) -> *mut c_void;
    fn portwyn_audio_output_write(
        output: *mut c_void,
        bytes: *const u8,
        length: usize,
        timeout_ms: u32,
        accepted: *mut usize,
    ) -> i32;
    fn portwyn_audio_output_free(output: *mut c_void);
    fn portwyn_audio_output_pause(output: *mut c_void) -> i32;
}

/// How long to play silence before the next try at a Mac output.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);
/// An output that takes no sound for this long is replaced.
const STALL_LIMIT: Duration = Duration::from_secs(2);
/// How long a released output keeps running. The first sound after a pause
/// comes later than one into a running output.
const PAUSE_AFTER: Duration = Duration::from_secs(10);
/// Sound the thread hasn't taken yet; more is dropped.
const MAX_WAITING_BYTES: usize = 1024 * 1024;
/// How long a stopping VM waits for macOS to close the output.
const STOP_WAIT: Duration = Duration::from_secs(1);

type Wake = Arc<OnceLock<AudioWake>>;
type OpenOutput = Box<dyn Fn(AudioFormat, &Arc<Played>) -> Option<Box<dyn NativeOutput>> + Send>;

/// What one output has played.
#[derive(Default)]
struct Played {
    bytes: AtomicU64,
    wake: Wake,
}

impl Played {
    fn finished(&self, bytes: u32) {
        self.bytes.fetch_add(u64::from(bytes), Ordering::AcqRel);
        if let Some(wake) = self.wake.get() {
            wake();
        }
    }

    fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Acquire)
    }
}

trait NativeOutput {
    /// Returns the status and how many bytes were queued within `timeout_ms`.
    fn write(&mut self, pcm: &[u8], timeout_ms: u32) -> (i32, usize);
    fn pause(&mut self) -> i32;
}

/// Owner of one queue in the small `AudioToolbox` C bridge.
struct QueueOutput {
    queue: NonNull<c_void>,
    // The callback uses this until the queue is freed.
    _played: Arc<Played>,
}

extern "C" fn buffer_finished(context: *mut c_void, bytes: u32) {
    // SAFETY: The queue's owner keeps this allocation alive.
    unsafe { &*context.cast_const().cast::<Played>() }.finished(bytes);
}

fn open_queue(format: AudioFormat, played: &Arc<Played>) -> Option<Box<dyn NativeOutput>> {
    let context = Arc::as_ptr(played).cast_mut().cast();
    // SAFETY: `context` outlives the queue; see `QueueOutput::_played`.
    let queue = unsafe {
        portwyn_audio_output_new(
            format.sample_rate,
            u32::from(format.channels),
            u32::from(format.bits_per_sample),
            buffer_finished,
            context,
        )
    };
    Some(Box::new(QueueOutput {
        queue: NonNull::new(queue)?,
        _played: Arc::clone(played),
    }))
}

impl NativeOutput for QueueOutput {
    fn write(&mut self, pcm: &[u8], timeout_ms: u32) -> (i32, usize) {
        let mut accepted = 0;
        // SAFETY: The queue is live and `pcm` is copied before this returns.
        let status = unsafe {
            portwyn_audio_output_write(
                self.queue.as_ptr(),
                pcm.as_ptr(),
                pcm.len(),
                timeout_ms,
                &raw mut accepted,
            )
        };
        (status, accepted)
    }

    fn pause(&mut self) -> i32 {
        // SAFETY: The queue is live, and every buffer has come back.
        unsafe { portwyn_audio_output_pause(self.queue.as_ptr()) }
    }
}

impl Drop for QueueOutput {
    fn drop(&mut self) {
        // SAFETY: This owns the queue and frees it once.
        unsafe { portwyn_audio_output_free(self.queue.as_ptr()) };
    }
}

/// Keeps time while the Mac has no working output (device unplugged,
/// coreaudiod restart), so the guest keeps running.
#[derive(Clone, Copy)]
struct SilentClock {
    since: Instant,
    base: u64,
    bytes_per_second: u64,
}

#[derive(Default)]
struct State {
    waiting: VecDeque<(AudioFormat, Vec<u8>)>,
    waiting_bytes: usize,
    /// Everything Linux played.
    bytes: u64,
    /// What was done before `played` took over, or dropped since.
    base: u64,
    played: Arc<Played>,
    silent: Option<SilentClock>,
    /// Linux played something without an output: try to open one.
    wanted: Option<AudioFormat>,
    retry_at: Option<Instant>,
    idle_since: Option<Instant>,
    stopped: bool,
}

impl State {
    fn completed(&self) -> u64 {
        let done = if let Some(clock) = self.silent {
            let elapsed = clock.since.elapsed().as_secs_f64();
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let paced = clock.base + (elapsed * clock.bytes_per_second as f64) as u64;
            paced
        } else {
            self.base + self.played.bytes()
        };
        done.min(self.bytes)
    }
}

enum Work {
    Play(AudioFormat, Vec<u8>),
    Reopen(AudioFormat),
    Pause,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    /// Never held during a call to macOS.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` once stopped.
    fn next(&self, pause_after: Duration) -> Option<Work> {
        let mut state = self.lock();
        loop {
            if state.stopped {
                return None;
            }
            let now = Instant::now();
            let due = if state.silent.is_some() {
                state
                    .wanted
                    .map(|format| (state.retry_at.unwrap_or(now), Work::Reopen(format)))
            } else if let Some((format, pcm)) = state.waiting.pop_front() {
                state.waiting_bytes -= pcm.len();
                return Some(Work::Play(format, pcm));
            } else {
                state
                    .idle_since
                    .map(|since| (since + pause_after, Work::Pause))
            };
            state = match due {
                Some((at, work)) if now >= at => {
                    state.wanted = None;
                    state.idle_since = None;
                    if matches!(work, Work::Pause) && state.completed() < state.bytes {
                        state.idle_since = Some(now);
                        continue;
                    }
                    return Some(work);
                }
                Some((at, _)) => {
                    self.changed
                        .wait_timeout(state, at - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .changed
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

/// The thread's side.
struct Player {
    shared: Arc<Shared>,
    wake: Wake,
    open: OpenOutput,
    output: Option<Box<dyn NativeOutput>>,
    played: Arc<Played>,
    deadline: OutputDeadline,
    stalled_since: Option<Instant>,
    /// Said once per outage; cleared when an output has played something.
    failure_logged: bool,
}

impl Player {
    fn run(mut self, pause_after: Duration) {
        while let Some(work) = self.shared.next(pause_after) {
            match work {
                // An audio problem must never end the session.
                Work::Play(format, pcm) => {
                    if let Err(error) = self.play(format, &pcm) {
                        self.fail(format, &error);
                    }
                }
                Work::Reopen(format) => self.reopen(format),
                Work::Pause => {
                    let status = self.output.as_mut().map_or(0, |output| output.pause());
                    if status != 0 {
                        eprintln!("Could not pause idle audio output: {status}");
                    }
                }
            }
        }
    }

    fn open(&mut self, format: AudioFormat) -> bool {
        self.played = Arc::new(Played {
            bytes: AtomicU64::new(0),
            wake: Arc::clone(&self.wake),
        });
        self.output = (self.open)(format, &self.played);
        self.output.is_some()
    }

    fn play(&mut self, format: AudioFormat, pcm: &[u8]) -> Result<()> {
        if self.output.is_none() {
            if !self.open(format) {
                bail!("AudioToolbox could not create Portwyn's default output queue");
            }
            self.shared.lock().played = Arc::clone(&self.played);
        }
        let played = self.played.bytes();
        if self.failure_logged && played > 0 {
            eprintln!("audio output works again");
            self.failure_logged = false;
        }
        let timeout = self.deadline.timeout(played);
        let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        let output = self.output.as_mut().expect("opened above");
        let (status, accepted) = output.write(pcm, timeout_ms);
        if status != 0 {
            bail!("AudioToolbox output queue rejected PCM data with status {status}");
        }
        let dropped = pcm.len().saturating_sub(accepted);
        if dropped > 0 {
            self.shared.lock().base += dropped as u64;
        }
        match self.deadline.finish(played, pcm.len(), accepted) {
            Some(StallChange::Started) => {
                self.stalled_since = Some(Instant::now());
                eprintln!(
                    "audio output stopped consuming within {} ms; dropping guest audio until it recovers",
                    timeout.as_millis()
                );
            }
            Some(StallChange::Recovered) => {
                self.stalled_since = None;
                eprintln!(
                    "audio output recovered; {} guest audio bytes were dropped in total",
                    self.deadline.dropped()
                );
            }
            None => {}
        }
        if self
            .stalled_since
            .is_some_and(|since| since.elapsed() >= STALL_LIMIT)
        {
            bail!("the output took no sound for {} s", STALL_LIMIT.as_secs());
        }
        Ok(())
    }

    fn fail(&mut self, format: AudioFormat, error: &anyhow::Error) {
        let now = Instant::now();
        let retry_at = if self.failure_logged {
            now + RETRY_INTERVAL
        } else {
            eprintln!("PORTWYN_AUDIO_OUTPUT_FAILED:{error:#}; trying again");
            self.failure_logged = true;
            now
        };
        let bytes_per_second = u64::from(format.sample_rate)
            * u64::from(format.channels)
            * u64::from(format.bits_per_sample).div_ceil(8);
        let mut state = self.shared.lock();
        state.silent = Some(SilentClock {
            since: now,
            base: state.completed(),
            bytes_per_second: bytes_per_second.max(1),
        });
        state.waiting.clear();
        state.waiting_bytes = 0;
        state.retry_at = Some(retry_at);
    }

    fn reopen(&mut self, format: AudioFormat) {
        self.shared.lock().retry_at = Some(Instant::now() + RETRY_INTERVAL);
        self.output = None;
        if !self.open(format) {
            return;
        }
        self.deadline = OutputDeadline::default();
        self.stalled_since = None;
        let mut state = self.shared.lock();
        state.base = state.bytes;
        state.played = Arc::clone(&self.played);
        state.silent = None;
    }
}

/// The device loop's side.
pub(super) struct CoreAudioSink {
    shared: Arc<Shared>,
    wake: Wake,
    /// Closes when the thread ends.
    ended: mpsc::Receiver<()>,
    /// Something was played since the output was last left idle.
    used: bool,
    hash: u64,
}

impl CoreAudioSink {
    pub(super) fn start() -> Result<Self> {
        Self::with_output(Box::new(open_queue), PAUSE_AFTER)
    }

    fn with_output(open: OpenOutput, pause_after: Duration) -> Result<Self> {
        let (shared, wake) = (Arc::<Shared>::default(), Wake::default());
        let (running, ended) = mpsc::channel();
        let (thread_shared, thread_wake) = (Arc::clone(&shared), Arc::clone(&wake));
        std::thread::Builder::new()
            .name("portwyn-audio".into())
            .spawn(move || {
                let _running: mpsc::Sender<()> = running;
                crate::home_sender::raise_priority();
                Player {
                    shared: thread_shared,
                    wake: thread_wake,
                    open,
                    output: None,
                    played: Arc::default(),
                    deadline: OutputDeadline::default(),
                    stalled_since: None,
                    failure_logged: false,
                }
                .run(pause_after);
            })
            .context("could not start the sound thread")?;
        Ok(Self {
            shared,
            wake,
            ended,
            used: false,
            hash: 0xcbf2_9ce4_8422_2325,
        })
    }
}

impl AudioSink for CoreAudioSink {
    fn completed_bytes(&self) -> u64 {
        self.shared.lock().completed()
    }

    fn write(&mut self, format: AudioFormat, pcm: &[u8]) -> Result<()> {
        if pcm.is_empty() {
            return Ok(());
        }
        let length = u64::try_from(pcm.len())?;
        self.used = true;
        let mut state = self.shared.lock();
        state.bytes = state
            .bytes
            .checked_add(length)
            .context("audio byte count overflow")?;
        state.idle_since = None;
        if state.silent.is_some() {
            state.wanted = Some(format);
        } else if state.waiting_bytes + pcm.len() > MAX_WAITING_BYTES {
            state.base += length;
        } else {
            state.waiting_bytes += pcm.len();
            state.waiting.push_back((format, pcm.to_vec()));
        }
        drop(state);
        self.shared.changed.notify_one();
        for byte in pcm {
            self.hash ^= u64::from(*byte);
            self.hash = self.hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Ok(())
    }

    fn idle(&mut self) {
        if std::mem::take(&mut self.used) {
            self.shared.lock().idle_since = Some(Instant::now());
            self.shared.changed.notify_one();
        }
    }

    fn prepare(&mut self) {
        // One that is due already may still run.
        if self.shared.lock().idle_since.take().is_some() {
            self.used = true;
        }
    }

    fn flush(&mut self) -> Result<AudioReceipt> {
        Ok(AudioReceipt {
            bytes: self.shared.lock().bytes,
            fnv1a64: self.hash,
        })
    }

    fn set_wake(&mut self, wake: AudioWake) {
        let _ = self.wake.set(wake);
    }
}

impl Drop for CoreAudioSink {
    /// Not joined: macOS may be stuck in a call.
    fn drop(&mut self) {
        self.shared.lock().stopped = true;
        self.shared.changed.notify_one();
        let _ = self.ended.recv_timeout(STOP_WAIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    const FORMAT: AudioFormat = AudioFormat {
        sample_rate: 48_000,
        channels: 2,
        bits_per_sample: 16,
    };
    const PERIOD: usize = 4096;

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// An output that plays at once and is slow at everything else.
    #[derive(Clone, Default)]
    struct SlowOutput {
        calls: Arc<Mutex<Vec<String>>>,
        played: Arc<Played>,
    }

    const SLOW: Duration = Duration::from_millis(200);

    impl NativeOutput for SlowOutput {
        fn write(&mut self, pcm: &[u8], _: u32) -> (i32, usize) {
            self.calls.lock().unwrap().push(format!("play {}", pcm[0]));
            self.played.finished(u32::try_from(pcm.len()).unwrap());
            (0, pcm.len())
        }

        fn pause(&mut self) -> i32 {
            std::thread::sleep(SLOW);
            self.calls.lock().unwrap().push("pause".into());
            0
        }
    }

    fn slow_output(pause_after: Duration) -> (CoreAudioSink, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::<Mutex<Vec<String>>>::default();
        let log = Arc::clone(&calls);
        let sink = CoreAudioSink::with_output(
            Box::new(move |_, played| {
                std::thread::sleep(SLOW);
                log.lock().unwrap().push("open".into());
                Some(Box::new(SlowOutput {
                    calls: Arc::clone(&log),
                    played: Arc::clone(played),
                }))
            }),
            pause_after,
        )
        .unwrap();
        (sink, calls)
    }

    #[test]
    fn a_slow_output_does_not_hold_the_device_loop_and_plays_everything() {
        let (mut sink, calls) = slow_output(Duration::from_millis(50));
        let mut longest = Duration::ZERO;
        let mut timed = |work: &mut dyn FnMut()| {
            let started = Instant::now();
            work();
            longest = longest.max(started.elapsed());
        };
        for period in 0..4 {
            timed(&mut || sink.write(FORMAT, &[period; PERIOD]).unwrap());
            timed(&mut || assert!(sink.completed_bytes() <= 4 * PERIOD as u64));
        }
        wait_until("the first sound was not played", || {
            sink.completed_bytes() == 4 * PERIOD as u64
        });
        timed(&mut || sink.idle());
        // While macOS pauses the output.
        std::thread::sleep(Duration::from_millis(100));
        timed(&mut || sink.prepare());
        for period in 4..8 {
            timed(&mut || sink.write(FORMAT, &[period; PERIOD]).unwrap());
        }
        wait_until("the second sound was not played", || {
            sink.completed_bytes() == 8 * PERIOD as u64
        });
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "open", "play 0", "play 1", "play 2", "play 3", "pause", "play 4", "play 5",
                "play 6", "play 7"
            ]
        );
        assert!(longest < SLOW / 2, "held for {longest:?}");
    }

    #[test]
    fn a_short_gap_does_not_pause_the_output() {
        let (mut sink, calls) = slow_output(Duration::from_millis(500));
        for _ in 0..4 {
            sink.write(FORMAT, &[1; PERIOD]).unwrap();
            wait_until("not played", || {
                sink.completed_bytes() == sink.shared.lock().bytes
            });
            sink.idle();
            std::thread::sleep(Duration::from_millis(20));
            sink.prepare();
        }
        // Prepared, not released: Linux may start at any time.
        std::thread::sleep(Duration::from_millis(700));
        let paused = || {
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| *call == "pause")
                .count()
        };
        assert_eq!(paused(), 0);
        sink.idle();
        wait_until("never paused", || paused() == 1);
        sink.idle();
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(paused(), 1);
    }

    #[test]
    fn sound_the_thread_cannot_take_is_bounded() {
        let (mut sink, calls) = slow_output(PAUSE_AFTER);
        let periods = 2 * MAX_WAITING_BYTES / PERIOD;
        for _ in 0..periods {
            sink.write(FORMAT, &[1; PERIOD]).unwrap();
        }
        assert!(sink.shared.lock().waiting_bytes <= MAX_WAITING_BYTES);
        wait_until("Linux's sound clock stopped", || {
            sink.completed_bytes() == (periods * PERIOD) as u64
        });
        assert!(calls.lock().unwrap().len() <= 2 + MAX_WAITING_BYTES / PERIOD);
    }

    #[test]
    fn a_failed_output_keeps_audio_time_without_running_ahead() {
        let mut state = State {
            bytes: 5_000,
            silent: Some(SilentClock {
                since: Instant::now().checked_sub(Duration::from_secs(1)).unwrap(),
                base: 0,
                bytes_per_second: 1_000,
            }),
            ..State::default()
        };
        // Completions follow wall-clock time at the stream's byte rate...
        let paced = state.completed();
        assert!((1_000..1_200).contains(&paced), "{paced}");
        // ...and never get ahead of what the guest actually queued.
        state.bytes = 500;
        assert_eq!(state.completed(), 500);
    }

    /// Rejects writes until `repaired`, then plays at once.
    struct FlakyOutput {
        repaired: Arc<AtomicBool>,
        played: Arc<Played>,
    }

    impl NativeOutput for FlakyOutput {
        fn write(&mut self, pcm: &[u8], _: u32) -> (i32, usize) {
            if !self.repaired.load(Ordering::SeqCst) {
                return (-66_681, 0);
            }
            self.played.finished(u32::try_from(pcm.len()).unwrap());
            (0, pcm.len())
        }

        fn pause(&mut self) -> i32 {
            0
        }
    }

    #[test]
    fn sound_returns_after_an_output_fails() {
        let repaired = Arc::new(AtomicBool::new(false));
        let works = Arc::clone(&repaired);
        let mut sink = CoreAudioSink::with_output(
            Box::new(move |_, played| {
                Some(Box::new(FlakyOutput {
                    repaired: Arc::clone(&works),
                    played: Arc::clone(played),
                }))
            }),
            PAUSE_AFTER,
        )
        .unwrap();
        let mut done = 0;
        let mut write = |sink: &mut CoreAudioSink| {
            sink.write(FORMAT, &[1; 1920]).unwrap();
            let now = sink.completed_bytes();
            assert!(now >= done, "the clock went back from {done} to {now}");
            done = now;
            std::thread::sleep(Duration::from_millis(5));
        };
        write(&mut sink);
        wait_until("the failure was missed", || {
            sink.shared.lock().silent.is_some()
        });
        repaired.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(10);
        while sink.shared.lock().silent.is_some() {
            assert!(Instant::now() < deadline, "sound never came back");
            write(&mut sink);
        }
        write(&mut sink);
        wait_until("the new output did not play", || {
            let state = sink.shared.lock();
            state.played.bytes() > 0 && state.completed() == state.bytes
        });
    }

    /// The time from handing over a sound to its first and last buffer.
    fn play_silence(sink: &mut CoreAudioSink, returned: &Mutex<Vec<Instant>>) -> (f64, f64) {
        returned.lock().unwrap().clear();
        let started = Instant::now();
        for _ in 0..4 {
            sink.write(FORMAT, &[0; PERIOD]).unwrap();
        }
        wait_until("the output stopped", || {
            sink.completed_bytes() == sink.shared.lock().bytes
        });
        let returned = returned.lock().unwrap();
        let ms = |at: &Instant| at.duration_since(started).as_secs_f64() * 1e3;
        (ms(&returned[0]), ms(returned.last().unwrap()))
    }

    #[test]
    #[ignore = "requires a macOS output device; writes silence only"]
    fn the_mac_skips_no_sound_after_a_gap() {
        // Four 21.3 ms buffers: the last comes back 64 ms after the first.
        for (pause_after, gaps) in [
            (PAUSE_AFTER, [0, 5, 20, 100, 1000]),
            (Duration::from_millis(1), [100, 100, 300, 1000, 3000]),
        ] {
            let mut sink = CoreAudioSink::with_output(Box::new(open_queue), pause_after).unwrap();
            let returned = Arc::<Mutex<Vec<Instant>>>::default();
            let times = Arc::clone(&returned);
            sink.set_wake(Box::new(move || times.lock().unwrap().push(Instant::now())));
            play_silence(&mut sink, &returned);
            for gap in gaps {
                sink.idle();
                std::thread::sleep(Duration::from_millis(gap));
                sink.prepare();
                let (first, last) = play_silence(&mut sink, &returned);
                eprintln!(
                    "pause after {pause_after:?}, gap {gap} ms: first {first:.1} ms, last {last:.1} ms"
                );
                assert!(last - first > 50.0, "sound was skipped");
            }
        }
    }
}
