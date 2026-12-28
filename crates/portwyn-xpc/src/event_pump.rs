//! Bounded host-event ingress. The VMM only performs nonblocking queue reads.

use crate::{PresentationClient, VmmEvent};
#[cfg(target_os = "macos")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const EVENT_CAPACITY: usize = 256;
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(2);
/// A poll that fails once (a slow Home, memory pressure, an XPC hiccup) is
/// retried; only errors that persist this long end the session.
const ERROR_GRACE: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(30)
};
const FIRST_RETRY: Duration = Duration::from_millis(50);
const MAX_RETRY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct IdleWait {
    #[cfg(target_os = "macos")]
    reader: Option<OwnedFd>,
}

#[cfg(target_os = "macos")]
static INHERITED_WAKE: std::sync::Mutex<Option<IdleWait>> = std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
pub(crate) fn claim_inherited_wake() -> Result<(), String> {
    let wait = IdleWait::inherited()?;
    *INHERITED_WAKE
        .lock()
        .map_err(|_| "event wake lock poisoned")? = Some(wait);
    Ok(())
}

impl IdleWait {
    #[cfg(target_os = "macos")]
    fn inherited() -> Result<Self, String> {
        let Some(value) = std::env::var_os(crate::EVENT_WAKE_SLOT_ENV) else {
            return Ok(Self::default());
        };
        let slot = value
            .to_str()
            .and_then(|value| value.parse().ok())
            .ok_or("invalid inherited presentation event slot")?;
        let fd = unsafe { crate::portwyn_mach_relay_event_wake_connect(slot) };
        if fd == -2 {
            return Err("could not clear the inherited presentation event slot".into());
        }
        if fd < 0 {
            eprintln!(
                "PORTWYN_EVENT_WAKE could not acquire event descriptor; resuming broker polls"
            );
            return Ok(Self::default());
        }
        // The spawn contract grants this VMM one owned, read-only descriptor.
        let reader = unsafe { OwnedFd::from_raw_fd(fd) };
        if unsafe { crate::portwyn_xpc_event_wake_claim(fd) } != 0 {
            eprintln!("PORTWYN_EVENT_WAKE could not claim event pipe; resuming broker polls");
            return Ok(Self::default());
        }
        eprintln!("PORTWYN_EVENT_WAKE inherited queue readiness pipe");
        Ok(Self {
            reader: Some(reader),
        })
    }

    fn wait(&mut self, queue_was_empty: bool) {
        #[cfg(target_os = "macos")]
        if let Some(reader) = &self.reader {
            if unsafe { crate::portwyn_xpc_event_wake_wait(reader.as_raw_fd()) } == 0 {
                return;
            }
            eprintln!("PORTWYN_EVENT_WAKE pipe closed, resuming broker polls");
            self.reader = None;
        }
        if queue_was_empty {
            thread::park_timeout(IDLE_POLL_INTERVAL);
        }
    }
}

pub struct VmmEventPump {
    receiver: Option<Receiver<Result<VmmEvent, String>>>,
    input_wake: Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>,
    stopped: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

impl VmmEventPump {
    /// One worker owns host polling for the session, including slot releases.
    /// Transport errors enter the same ordered queue and fail the session.
    ///
    /// # Errors
    /// Returns an error if the worker cannot start.
    pub fn start(client: PresentationClient, session_id: String) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        if client.relay_raw().is_some() {
            // Reuse the request's session string on every empty-queue poll.
            let request = crate::RelayRequest::PollVmmEvent { session_id };
            let idle_wait = INHERITED_WAKE
                .lock()
                .map_err(|_| "event wake lock poisoned")?
                .take()
                .map_or_else(IdleWait::inherited, Ok)
                .unwrap_or_else(|error| {
                    eprintln!("PORTWYN_EVENT_WAKE {error}; resuming broker polls");
                    IdleWait::default()
                });
            return Self::spawn_with_wait(idle_wait, move || {
                let (response, surface) = client.relay_request(&request)?;
                if !surface.is_null() {
                    unsafe { crate::portwyn_xpc_release_surface(surface) };
                    return Err("host-event poll unexpectedly returned a surface".into());
                }
                match response {
                    crate::RelayResponse::VmmEvent(event) => Ok(event),
                    other => Err(format!("unexpected host-event response: {other:?}")),
                }
            });
        }
        Self::spawn(move || client.poll_vmm_event(&session_id))
    }

    fn spawn(
        poll: impl FnMut() -> Result<Option<VmmEvent>, String> + Send + 'static,
    ) -> Result<Self, String> {
        Self::spawn_with_wait(IdleWait::default(), poll)
    }

    fn spawn_with_wait(
        mut idle_wait: IdleWait,
        mut poll: impl FnMut() -> Result<Option<VmmEvent>, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, receiver) = sync_channel(EVENT_CAPACITY);
        let input_wake = Arc::new(OnceLock::<Box<dyn Fn() + Send + Sync>>::new());
        let worker_wake = input_wake.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stop = stopped.clone();
        let worker = thread::Builder::new()
            .name("portwyn-host-events".into())
            .spawn(move || {
                crate::thread_priority::raise();
                let mut failing_since: Option<Instant> = None;
                let mut retry = FIRST_RETRY;
                let profile = std::env::var_os("PORTWYN_PROFILE").is_some_and(|value| value == "1");
                let mut last_report = Instant::now();
                let mut polls = 0_u64;
                let mut empty = 0_u64;
                while !worker_stop.load(Ordering::Acquire) {
                    let result = poll();
                    if profile {
                        polls += 1;
                        empty += u64::from(matches!(result, Ok(None)));
                        let elapsed = last_report.elapsed().as_secs_f64();
                        if elapsed >= 5.0 {
                            eprintln!(
                                "PORTWYN_EVENT_POLL elapsed={elapsed:.3} calls={polls} empty={empty}"
                            );
                            last_report = Instant::now();
                            polls = 0;
                            empty = 0;
                        }
                    }
                    if result.is_ok() {
                        failing_since = None;
                        retry = FIRST_RETRY;
                    }
                    match result {
                        Ok(Some(event)) => {
                            // Slot releases are consumed on demand by the copy path.
                            // Waking for them would add a round trip for every frame.
                            let notify = matches!(
                                event,
                                VmmEvent::Input(_)
                                    | VmmEvent::FocusChanged { .. }
                                    | VmmEvent::VisibilityChanged { .. }
                                    | VmmEvent::CloseRequested
                            );
                            // Backpressure blocks only this worker. Never drop keys,
                            // CloseRequested or SlotReleased when the queue fills.
                            if sender.send(Ok(event)).is_err() {
                                break;
                            }
                            if notify && let Some(wake) = worker_wake.get() {
                                wake();
                            }
                            idle_wait.wait(false);
                        }
                        Ok(None) => idle_wait.wait(true),
                        Err(error) => {
                            let since = *failing_since.get_or_insert_with(Instant::now);
                            if since.elapsed() >= ERROR_GRACE {
                                let _ = sender.send(Err(format!(
                                    "{error} (host events failing for {} s)",
                                    since.elapsed().as_secs()
                                )));
                                break;
                            }
                            if retry == FIRST_RETRY {
                                eprintln!("host-event poll failed, retrying: {error}");
                            }
                            thread::park_timeout(retry);
                            retry = (retry * 2).min(MAX_RETRY);
                        }
                    }
                }
            })
            .map_err(|error| format!("could not start host-event worker: {error}"))?;
        Ok(Self {
            receiver: Some(receiver),
            input_wake,
            stopped,
            worker,
        })
    }

    /// Install one nonblocking coordinator notification for this session.
    /// A false return tells callers to retain their polling fallback.
    #[must_use]
    pub fn install_input_wake(&self, wake: Box<dyn Fn() + Send + Sync>) -> bool {
        self.input_wake.set(wake).is_ok()
    }

    /// Request another coordinator pass after using up a bounded drain.
    pub fn wake_for_backlog(&self) {
        if let Some(wake) = self.input_wake.get() {
            wake();
        }
    }

    /// No IPC, allocation, blocking lock or host callback on the coordinator.
    ///
    /// # Errors
    /// Propagates the worker's transport failure or unexpected disconnection.
    pub fn try_next(&self) -> Result<Option<VmmEvent>, String> {
        let receiver = self.receiver.as_ref().ok_or("host-event pump stopped")?;
        match receiver.try_recv() {
            Ok(event) => event.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("host-event worker disconnected".into()),
        }
    }
}

impl Drop for VmmEventPump {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        // Unblock a full queue and wake idle polling. Don't join a thread that
        // may be waiting on AppKit: teardown must not block the coordinator.
        self.receiver.take();
        self.worker.thread().unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, mpsc::channel};

    #[test]
    fn input_wakes_after_publication_and_slot_releases_stay_quiet() {
        let (send, incoming) = channel();
        let pump = VmmEventPump::spawn(move || Ok(incoming.recv().ok())).unwrap();
        let (notice, observed) = channel();
        assert!(pump.install_input_wake(Box::new(move || notice.send(()).unwrap())));
        assert!(!pump.install_input_wake(Box::new(|| panic!("replaced callback"))));
        let release = VmmEvent::SlotReleased { slot: 0 };
        send.send(release.clone()).unwrap();
        for (index, event) in [
            VmmEvent::Input(crate::InputEvent::Key { code: 1, value: 1 }),
            VmmEvent::FocusChanged {
                focused: false,
                pointer_captured: false,
            },
            VmmEvent::VisibilityChanged { visible: false },
            VmmEvent::CloseRequested,
        ]
        .into_iter()
        .enumerate()
        {
            send.send(event.clone()).unwrap();
            observed.recv_timeout(Duration::from_secs(1)).unwrap();
            if index == 0 {
                assert_eq!(pump.try_next().unwrap(), Some(release.clone()));
            }
            assert_eq!(pump.try_next().unwrap(), Some(event));
        }
        pump.wake_for_backlog();
        observed.try_recv().unwrap();
        assert!(observed.try_recv().is_err());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn input_is_fetched_at_the_priority_of_the_frame_threads() {
        let (send, priority) = channel();
        let _pump = VmmEventPump::spawn(move || {
            let _ = send.send(crate::thread_priority::current());
            Ok(None)
        })
        .unwrap();
        assert_eq!(
            priority.recv_timeout(Duration::from_secs(5)).unwrap(),
            crate::thread_priority::USER_INTERACTIVE
        );
    }

    #[test]
    fn stalled_host_does_not_block_the_coordinator_or_drop() {
        let entered = Arc::new(Barrier::new(2));
        let signal = entered.clone();
        let (release, wait) = channel();
        let (done, finished) = channel();
        let pump = VmmEventPump::spawn(move || {
            signal.wait();
            wait.recv().unwrap();
            done.send(()).unwrap();
            Ok(Some(VmmEvent::CloseRequested))
        })
        .unwrap();
        entered.wait();
        for _ in 0..1000 {
            assert_eq!(pump.try_next().unwrap(), None);
        }
        drop(pump); // Also returns while the callback is still blocked.
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn a_transient_poll_error_is_retried_without_ending_the_session() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = calls.clone();
        let pump = VmmEventPump::spawn(move || match counter.fetch_add(1, Ordering::AcqRel) {
            0 => Err("broker did not answer in time".into()),
            1 => Ok(Some(VmmEvent::VisibilityChanged { visible: false })),
            _ => Ok(None),
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match pump.try_next() {
                Ok(Some(event)) => {
                    assert_eq!(event, VmmEvent::VisibilityChanged { visible: false });
                    break;
                }
                Ok(None) => assert!(Instant::now() < deadline, "event never arrived"),
                Err(error) => panic!("one failed poll ended the session: {error}"),
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn ordered_events_and_transport_errors_survive_backpressure() {
        let (sent, received) = channel();
        let mut index = 0;
        let pump = VmmEventPump::spawn(move || {
            index += 1;
            if index == EVENT_CAPACITY + 1 {
                sent.send(()).unwrap();
            }
            if index <= EVENT_CAPACITY + 8 {
                Ok(Some(VmmEvent::Resize {
                    width: u32::try_from(index).unwrap(),
                    height: 720,
                }))
            } else {
                Err("relay lost".into())
            }
        })
        .unwrap();
        received.recv_timeout(Duration::from_secs(1)).unwrap();
        // The producer has filled the bounded queue; every event still arrives
        // in order once the coordinator resumes draining it.
        for expected in 1..=EVENT_CAPACITY + 8 {
            loop {
                if let Some(event) = pump.try_next().unwrap() {
                    assert_eq!(
                        event,
                        VmmEvent::Resize {
                            width: u32::try_from(expected).unwrap(),
                            height: 720
                        }
                    );
                    break;
                }
                thread::yield_now();
            }
        }
        loop {
            match pump.try_next() {
                Err(error) => {
                    // A lasting failure still ends the pump, after the grace.
                    assert!(error.starts_with("relay lost"), "{error}");
                    break;
                }
                Ok(None) => thread::yield_now(),
                Ok(Some(event)) => panic!("unexpected event {event:?}"),
            }
        }
    }
}
