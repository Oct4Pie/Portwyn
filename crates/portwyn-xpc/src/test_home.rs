//! A Home that tests can freeze: a real relay port with a small broker.

use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
};

use crate::{
    NativeClient, NativeClientKind, PresentationClient, PresentationSurface, RelayRequest,
    RelayResponse, VmmEvent, dispatch_window_request, portwyn_mach_relay_receive,
    portwyn_mach_relay_reply, portwyn_mach_relay_server_create, portwyn_mach_relay_server_destroy,
    portwyn_mach_relay_server_wake,
};

const SLOTS: u8 = 3;

unsafe extern "C" {
    fn portwyn_mach_relay_test_connect(server: *mut c_void) -> *mut c_void;
    fn portwyn_mach_relay_test_drop_reply(port: u32);
}

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {
    fn IOSurfaceLock(surface: *mut c_void, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceUnlock(surface: *mut c_void, options: u32, seed: *mut u32) -> i32;
    fn IOSurfaceGetBaseAddress(surface: *mut c_void) -> *mut c_void;
}

/// The surface's first pixel, BGRA.
///
/// # Panics
///
/// If the surface can't be locked.
#[must_use]
pub fn first_pixel(surface: &PresentationSurface) -> [u8; 4] {
    unsafe {
        assert_eq!(IOSurfaceLock(surface.as_ptr(), 1, std::ptr::null_mut()), 0);
        let pixel = IOSurfaceGetBaseAddress(surface.as_ptr())
            .cast::<[u8; 4]>()
            .read_unaligned();
        IOSurfaceUnlock(surface.as_ptr(), 1, std::ptr::null_mut());
        pixel
    }
}

/// What reached Home, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// Slot and first pixel.
    Frame(u8, [u8; 4]),
    Clear,
    Pointer,
    Window {
        stream: u32,
        slot: u8,
        sequence: u32,
        pixel: [u8; 4],
    },
}

#[derive(Default)]
struct State {
    frozen: bool,
    stopped: bool,
    lose_answers: u32,
    keep_slots: bool,
    held: [bool; SLOTS as usize],
    events: VecDeque<VmmEvent>,
    seen: Vec<Seen>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct TestHome {
    shared: Arc<Shared>,
    surfaces: Vec<PresentationSurface>,
    client: PresentationClient,
    server: usize,
    worker: Option<JoinHandle<()>>,
}

impl TestHome {
    /// # Panics
    /// Panics if the relay or its surfaces can't be created.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Self {
        let surfaces: Vec<_> = (0..SLOTS)
            .map(|_| PresentationSurface::new_bgra(width, height).expect("test surface"))
            .collect();
        let shared = Arc::<Shared>::default();
        let (server, client) = unsafe {
            let server = portwyn_mach_relay_server_create();
            assert!(!server.is_null());
            let raw = NonNull::new(portwyn_mach_relay_test_connect(server)).expect("test relay");
            let client = PresentationClient {
                native: Arc::new(NativeClient {
                    kind: NativeClientKind::Relay(raw),
                }),
            };
            (server as usize, client)
        };
        let worker = thread::spawn({
            let shared = Arc::clone(&shared);
            let surfaces: Vec<_> = surfaces.iter().map(PresentationSurface::retained).collect();
            move || serve(server, &shared, &surfaces)
        });
        Self {
            shared,
            surfaces,
            client,
            server,
            worker: Some(worker),
        }
    }

    #[must_use]
    pub fn client(&self) -> PresentationClient {
        self.client.clone()
    }

    /// Stop answering, like an app held by a debugger.
    pub fn freeze(&self) {
        self.shared.lock().frozen = true;
    }

    pub fn thaw(&self) {
        self.shared.lock().frozen = false;
        self.shared.changed.notify_all();
    }

    /// Take the next `count` frames, but drop their answers.
    pub fn lose_answers(&self, count: u32) {
        self.shared.lock().lose_answers = count;
    }

    /// Hold every frame instead of releasing it at once.
    pub fn keep_slots(&self, keep: bool) {
        let mut state = self.shared.lock();
        state.keep_slots = keep;
        if !keep {
            for slot in 0..SLOTS {
                if std::mem::take(&mut state.held[usize::from(slot)]) {
                    state.events.push_back(VmmEvent::SlotReleased { slot });
                }
            }
        }
    }

    pub fn send(&self, event: VmmEvent) {
        self.shared.lock().events.push_back(event);
    }

    #[must_use]
    pub fn seen(&self) -> Vec<Seen> {
        self.shared.lock().seen.clone()
    }

    #[must_use]
    pub fn pixel(&self, slot: u8) -> [u8; 4] {
        first_pixel(&self.surfaces[usize::from(slot)])
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let server = self.server as *mut c_void;
        self.shared.lock().stopped = true;
        self.shared.changed.notify_all();
        unsafe { portwyn_mach_relay_server_wake(server) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        unsafe { portwyn_mach_relay_server_destroy(server) };
    }
}

fn serve(server: usize, shared: &Shared, surfaces: &[PresentationSurface]) {
    let mut request = vec![0_u8; crate::RELAY_MAX_PAYLOAD_BYTES];
    loop {
        let (mut length, mut port) = (0, 0);
        let status = unsafe {
            portwyn_mach_relay_receive(
                server as *mut c_void,
                request.as_mut_ptr(),
                request.len(),
                &raw mut length,
                &raw mut port,
            )
        };
        if status != 0 {
            return;
        }
        let mut state = shared
            .changed
            .wait_while(shared.lock(), |state| state.frozen && !state.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        let request = serde_json::from_slice(&request[..length]).expect("relay request");
        let lost = matches!(request, RelayRequest::FrameReady { .. }) && state.lose_answers > 0;
        let (response, surface) = answer(&mut state, surfaces, &request);
        drop(state);
        if lost {
            shared.lock().lose_answers -= 1;
            unsafe { portwyn_mach_relay_test_drop_reply(port) };
            continue;
        }
        let bytes = serde_json::to_vec(&response).expect("relay response");
        let surface = surface
            .as_ref()
            .map_or(std::ptr::null_mut(), PresentationSurface::as_ptr);
        unsafe { portwyn_mach_relay_reply(port, bytes.as_ptr(), bytes.len(), surface) };
    }
}

fn answer(
    state: &mut State,
    surfaces: &[PresentationSurface],
    request: &RelayRequest,
) -> (RelayResponse, Option<PresentationSurface>) {
    let response = match request {
        RelayRequest::AcquireSurface { slot, .. } => {
            let surface = surfaces[usize::from(*slot)].retained();
            return (
                RelayResponse::Surface {
                    width: surface.width(),
                    height: surface.height(),
                },
                Some(surface),
            );
        }
        RelayRequest::SlotAvailable { slot, .. } => {
            RelayResponse::Available(!state.held[usize::from(*slot)])
        }
        RelayRequest::FrameReady { slot, .. } => {
            let index = usize::from(*slot);
            if state.held[index] {
                RelayResponse::Error("slot is pending".to_owned())
            } else {
                let pixel = first_pixel(&surfaces[index]);
                state.seen.push(Seen::Frame(*slot, pixel));
                if state.keep_slots {
                    state.held[index] = true;
                } else {
                    state
                        .events
                        .push_back(VmmEvent::SlotReleased { slot: *slot });
                }
                RelayResponse::Ready
            }
        }
        RelayRequest::PollVmmEvent { .. } => RelayResponse::VmmEvent(state.events.pop_front()),
        RelayRequest::Clear { .. } => {
            state.seen.push(Seen::Clear);
            RelayResponse::Ready
        }
        RelayRequest::CursorUpdate { .. }
        | RelayRequest::CursorMove { .. }
        | RelayRequest::CursorClear { .. } => {
            state.seen.push(Seen::Pointer);
            RelayResponse::Ready
        }
        RelayRequest::PeerPid => RelayResponse::PeerPid(0),
        window => {
            let answered = dispatch_window_request(window)
                .unwrap_or_else(|error| (RelayResponse::Error(error), None));
            if let RelayRequest::WindowFrameReady {
                stream,
                pool,
                slot,
                sequence,
                ..
            } = *window
                && matches!(answered.0, RelayResponse::WindowFrame(Ok(_)))
            {
                let surface = crate::home_window_streams()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .acquire(stream, pool, slot);
                if let Ok(surface) = surface {
                    state.seen.push(Seen::Window {
                        stream,
                        slot,
                        sequence,
                        pixel: first_pixel(&surface),
                    });
                }
            }
            return answered;
        }
    };
    (response, None)
}
