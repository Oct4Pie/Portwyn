//! Mach messages between Home and its per-app window helpers.
//!
//! Home checks in a per-process bootstrap name and passes it, with a token,
//! to each helper it spawns. A helper looks the name up and sends `Hello`
//! carrying a send right to its own port. Frames travel as `IOSurface`
//! Mach ports once per window and then as slot numbers. Each pool of
//! surfaces has its own number, so a late frame can't name a slot of the
//! pool that replaced it. Each side asks for a dead-name notification on
//! the other's port, so neither polls.

use serde::{Deserialize, Serialize};

/// Largest JSON body in one message.
pub const MAX_BODY: usize = 32 * 1024;
/// Display surfaces per window: shown, in flight, being written.
pub const DISPLAY_SURFACES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum WindowKind {
    /// A titled app window with our chrome.
    Window { resizable: bool },
    /// A dialog: chrome, close only, centred over its parent.
    Dialog,
    /// A menu or tooltip: no chrome, never key.
    Popup,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum ToHelper {
    /// Carries `DISPLAY_SURFACES` `IOSurface` ports.
    Open {
        id: u32,
        title: String,
        kind: WindowKind,
        /// Guest area in points.
        width: f64,
        height: f64,
        /// Top-left of the guest area in screen points; `None` centres it.
        top_left: Option<(f64, f64)>,
        scale: f64,
        /// Deadline on the Mac's shared Core Animation clock. Only bring
        /// the app forward while Portwyn is in use and before this time.
        #[serde(default)]
        activate_until: Option<f64>,
        /// Number of the pool these surfaces form.
        pool: u64,
    },
    /// New surfaces after the guest buffer changed size. Carries ports.
    Surfaces {
        id: u32,
        pool: u64,
    },
    Show {
        id: u32,
        pool: u64,
        surface: u8,
    },
    Title {
        id: u32,
        title: String,
    },
    /// Resize the guest area, keeping the top edge (ignored during a
    /// resize drag).
    Size {
        id: u32,
        width: f64,
        height: f64,
    },
    /// Attach to `parent`: a popup at this offset from the parent's guest
    /// area top-left, a dialog centred.
    Attach {
        id: u32,
        parent: u32,
        offset: Option<(f64, f64)>,
    },
    Minimize {
        id: u32,
        minimized: bool,
    },
    /// Put the guest area's top-left here, in screen points (y up): the
    /// window follows a drag out of the Portwyn window (developer switch).
    Place {
        id: u32,
        x: f64,
        y: f64,
    },
    /// Always on Mac is on: the app offers Exit Always on Mac.
    Mode {
        always: bool,
    },
    /// Post a Mac notification under this app's name.
    Notify {
        identifier: String,
        title: String,
        body: String,
    },
    /// Make it key and bring its app forward.
    Activate {
        id: u32,
    },
    /// Only within the current key window's family. Never activate the app.
    FocusDialog {
        id: u32,
        until: f64,
    },
    /// Hand activation to another Portwyn app (Home or a helper): macOS lets
    /// only the app in use bring another app forward.
    ActivateApp {
        pid: u32,
    },
    /// Close; `pool` is the newest pool sent for it, echoed in `Closed`.
    Close {
        id: u32,
        pool: u64,
    },
    /// The session ended.
    Quit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum ToHome {
    /// Carries a send right to the helper's port.
    Hello {
        token: String,
        pid: u32,
    },
    Input {
        id: u32,
        input: HelperInput,
    },
    Key {
        id: u32,
    },
    Resign {
        id: u32,
    },
    Close {
        id: u32,
    },
    Resized {
        id: u32,
        width: f64,
        height: f64,
    },
    Minimized {
        id: u32,
        minimized: bool,
    },
    /// The frame is on screen. The window no longer holds older pools.
    Shown {
        id: u32,
        pool: u64,
        surface: u8,
    },
    /// The pool from `Open` or `Surfaces` was taken, or its ports were bad.
    Installed {
        id: u32,
        pool: u64,
        ok: bool,
    },
    /// The window and every pool up to `pool` are gone.
    Closed {
        id: u32,
        pool: u64,
    },
    /// Minimized or fully covered windows aren't visible.
    Visible {
        id: u32,
        visible: bool,
    },
    /// Window → Pop Back into Portwyn.
    Dock {
        id: u32,
    },
    /// The Mac is quitting this app for a restart, shutdown or logout. The
    /// guest's windows stay open: Home asks about a running game.
    SystemQuit,
    /// Window → Show Portwyn Desktop.
    ShowDesktop,
    /// Window → Exit Always on Mac.
    ExitAlways,
    /// The window was let go after a drag. Pointer and guest
    /// area top-left in screen points (y up).
    Dropped {
        id: u32,
        pointer: (f64, f64),
        top_left: (f64, f64),
    },
    /// Finder files dropped on the window, as Mac paths.
    OpenFiles {
        id: u32,
        paths: Vec<String>,
    },
}

/// Files one drop may open.
pub const MAX_OPEN_FILES: usize = 8;

/// An `NSEvent` reduced to what Home's input path reads. Points are in the
/// guest view, y up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum HelperInput {
    Key {
        key_code: u16,
        down: bool,
        repeat: bool,
        flags: u64,
        /// `charactersIgnoringModifiers`.
        characters: String,
        /// What the layout gives for the key code without modifiers.
        layout: String,
    },
    Flags {
        key_code: u16,
        flags: u64,
    },
    Button {
        button: u8,
        pressed: bool,
        x: f64,
        y: f64,
        click_count: isize,
    },
    Motion {
        x: f64,
        y: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        precise: bool,
    },
    /// The view lost first responder: release held keys and buttons.
    Release,
}

#[cfg(target_os = "macos")]
pub use mach::*;

#[cfg(target_os = "macos")]
mod mach {
    use std::cell::RefCell;
    use std::ffi::{CString, c_char, c_void};
    use std::sync::Arc;

    use super::MAX_BODY;

    thread_local! {
        // Per-thread message buffers, reused: frames send and receive one
        // message each.
        static SEND_BUFFER: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        static SEND_BODY: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        static RECEIVE_BUFFER: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    }

    pub type Port = u32;
    type Kern = i32;

    const MACH_PORT_NULL: Port = 0;
    const MACH_PORT_RIGHT_RECEIVE: u32 = 1;
    const MACH_MSG_TYPE_MOVE_SEND: u32 = 17;
    const MACH_MSG_TYPE_COPY_SEND: u32 = 19;
    const MACH_MSG_TYPE_MAKE_SEND: u32 = 20;
    const MACH_MSG_TYPE_MAKE_SEND_ONCE: u32 = 21;
    const MACH_MSGH_BITS_COMPLEX: u32 = 0x8000_0000;
    const MACH_SEND_MSG: i32 = 1;
    const MACH_RCV_MSG: i32 = 2;
    const MACH_RCV_AUDIT_TRAILER: i32 = 3 << 24;
    const MACH_RCV_TOO_LARGE: Kern = 0x1000_4004;
    const MACH_SEND_TIMEOUT: i32 = 0x10;
    const MACH_NOTIFY_DEAD_NAME: i32 = 0o110;
    const MACH_PORT_LIMITS_INFO: i32 = 1;
    const QUEUE_LIMIT: u32 = 256;
    const SEND_TIMEOUT_MS: u32 = 200;
    const MESSAGE_ID: i32 = 0x4c69_6d6e;
    const MAX_PORTS: usize = 4;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Header {
        bits: u32,
        size: u32,
        remote: Port,
        local: Port,
        voucher: Port,
        id: i32,
    }

    #[repr(C, packed(4))]
    #[derive(Clone, Copy, Default)]
    struct PortDescriptor {
        name: Port,
        pad1: u32,
        pad2: u16,
        disposition: u8,
        kind: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct AuditToken([u32; 8]);

    impl AuditToken {
        #[must_use]
        pub fn pid(self) -> u32 {
            // SAFETY: token layout matches audit_token_t from the Mach trailer.
            u32::try_from(unsafe { audit_token_to_pid(self) }).unwrap_or(u32::MAX)
        }
    }

    #[link(name = "bsm")]
    unsafe extern "C" {
        fn audit_token_to_pid(token: AuditToken) -> i32;
    }

    #[repr(C)]
    struct AuditTrailer {
        kind: u32,
        size: u32,
        sequence: u32,
        security: [u32; 2],
        sender: AuditToken,
    }

    unsafe extern "C" {
        static mach_task_self_: Port;
        static bootstrap_port: Port;
        fn mach_msg(
            msg: *mut Header,
            option: i32,
            send_size: u32,
            receive_size: u32,
            receive_name: Port,
            timeout: u32,
            notify: Port,
        ) -> Kern;
        fn mach_msg_destroy(msg: *mut Header);
        fn mach_port_allocate(task: Port, right: u32, name: *mut Port) -> Kern;
        fn mach_port_deallocate(task: Port, name: Port) -> Kern;
        fn mach_port_mod_refs(task: Port, name: Port, right: u32, delta: i32) -> Kern;
        fn mach_port_set_attributes(
            task: Port,
            name: Port,
            flavor: i32,
            info: *const u32,
            count: u32,
        ) -> Kern;
        fn mach_port_request_notification(
            task: Port,
            name: Port,
            id: i32,
            sync: u32,
            notify: Port,
            notify_type: u32,
            previous: *mut Port,
        ) -> Kern;
        fn bootstrap_check_in(bootstrap: Port, name: *const c_char, port: *mut Port) -> Kern;
        fn bootstrap_look_up(bootstrap: Port, name: *const c_char, port: *mut Port) -> Kern;
        fn IOSurfaceCreateMachPort(surface: *mut c_void) -> Port;
        fn IOSurfaceLookupFromMachPort(port: Port) -> *mut c_void;
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    fn task() -> Port {
        unsafe { mach_task_self_ }
    }

    fn check(kern: Kern, what: &str) -> Result<(), String> {
        if kern == 0 {
            Ok(())
        } else {
            Err(format!("{what} failed: {kern:#x}"))
        }
    }

    /// A receive right this process owns.
    pub struct Receiver {
        port: Port,
    }

    impl Receiver {
        /// Check in a bootstrap name for this process.
        ///
        /// # Errors
        /// The name is taken or bootstrap refused it.
        pub fn check_in(name: &str) -> Result<Self, String> {
            let name = CString::new(name).map_err(|error| error.to_string())?;
            let mut port = MACH_PORT_NULL;
            check(
                unsafe { bootstrap_check_in(bootstrap_port, name.as_ptr(), &raw mut port) },
                "bootstrap_check_in",
            )?;
            let this = Self { port };
            this.raise_queue_limit();
            Ok(this)
        }

        /// An anonymous port.
        ///
        /// # Errors
        /// The kernel refused the allocation.
        pub fn new() -> Result<Self, String> {
            let mut port = MACH_PORT_NULL;
            check(
                unsafe { mach_port_allocate(task(), MACH_PORT_RIGHT_RECEIVE, &raw mut port) },
                "mach_port_allocate",
            )?;
            let this = Self { port };
            this.raise_queue_limit();
            Ok(this)
        }

        fn raise_queue_limit(&self) {
            let limit = QUEUE_LIMIT;
            unsafe {
                mach_port_set_attributes(
                    task(),
                    self.port,
                    MACH_PORT_LIMITS_INFO,
                    &raw const limit,
                    1,
                );
            }
        }

        /// Ask for a message on this port when `peer` dies.
        ///
        /// # Errors
        /// `peer` is already dead or invalid.
        pub fn watch(&self, peer: &Sender) -> Result<(), String> {
            let mut previous = MACH_PORT_NULL;
            check(
                unsafe {
                    mach_port_request_notification(
                        task(),
                        peer.port,
                        MACH_NOTIFY_DEAD_NAME,
                        0,
                        self.port,
                        MACH_MSG_TYPE_MAKE_SEND_ONCE,
                        &raw mut previous,
                    )
                },
                "mach_port_request_notification",
            )?;
            if previous != MACH_PORT_NULL {
                deallocate(previous);
            }
            Ok(())
        }

        /// Block for the next message.
        ///
        /// # Errors
        /// The receive failed; the port is unusable.
        pub fn receive(&self) -> Result<Incoming, String> {
            RECEIVE_BUFFER.with(|words| self.receive_into(&mut words.borrow_mut()))
        }

        fn receive_into(&self, words: &mut Vec<u64>) -> Result<Incoming, String> {
            // u64 words keep the header aligned.
            words.resize((MAX_BODY + 1024) / 8, 0);
            let size = u32::try_from(words.len() * 8).unwrap_or(u32::MAX);
            let raw = words.as_mut_ptr().cast::<Header>();
            // Without MACH_RCV_LARGE the kernel discards a message that cannot fit.
            let status = unsafe {
                mach_msg(
                    raw,
                    MACH_RCV_MSG | MACH_RCV_AUDIT_TRAILER,
                    0,
                    size,
                    self.port,
                    0,
                    MACH_PORT_NULL,
                )
            };
            if status == MACH_RCV_TOO_LARGE {
                return Ok(Incoming::Other);
            }
            check(status, "mach_msg receive")?;
            let bytes: &[u8] =
                unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 8) };
            let header = unsafe { raw.read() };
            if let Some(incoming) = parse_message(header, bytes) {
                return Ok(incoming);
            }
            // The kernel populated the descriptors. Let Mach dispose of all
            // rights and out-of-line storage, including types we don't accept.
            unsafe { mach_msg_destroy(raw) };
            Ok(Incoming::Other)
        }

        /// A send right to this port, for a peer.
        #[must_use]
        pub fn port(&self) -> Port {
            self.port
        }
    }

    impl Drop for Receiver {
        fn drop(&mut self) {
            unsafe {
                mach_port_mod_refs(task(), self.port, MACH_PORT_RIGHT_RECEIVE, -1);
            }
        }
    }

    fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }

    fn parse_message(header: Header, received: &[u8]) -> Option<Incoming> {
        let end = usize::try_from(header.size).ok()?;
        let bytes = received.get(..end)?;
        let trailer_start = end.div_ceil(4) * 4;
        let trailer = received.get(trailer_start..trailer_start + size_of::<AuditTrailer>())?;
        // SAFETY: the entire C trailer is in the receive buffer.
        let trailer = unsafe { trailer.as_ptr().cast::<AuditTrailer>().read_unaligned() };
        if trailer.kind != 0
            || usize::try_from(trailer.size).ok()? < size_of::<AuditTrailer>()
            || header.voucher != MACH_PORT_NULL
        {
            return None;
        }
        let complex = header.bits & MACH_MSGH_BITS_COMPLEX != 0;
        if header.id == MACH_NOTIFY_DEAD_NAME
            && !complex
            && end == 36
            && header.remote == MACH_PORT_NULL
            && trailer.sender.pid() == 0
        {
            return Some(Incoming::PeerDied(Sender {
                port: read_u32(bytes, 32)?,
            }));
        }
        if header.id != MESSAGE_ID
            || !complex
            || trailer.sender.pid() == 0
            || (header.remote != MACH_PORT_NULL && header.bits & 31 != MACH_MSG_TYPE_MOVE_SEND)
        {
            return None;
        }
        let count = usize::try_from(read_u32(bytes, size_of::<Header>())?).ok()?;
        if count > MAX_PORTS {
            return None;
        }
        let mut offset = size_of::<Header>() + 4;
        let mut names = Vec::with_capacity(count);
        for _ in 0..count {
            let data = bytes.get(offset..offset + size_of::<PortDescriptor>())?;
            // SAFETY: the full descriptor is in the received message.
            let descriptor = unsafe { data.as_ptr().cast::<PortDescriptor>().read_unaligned() };
            if descriptor.kind != 0 || u32::from(descriptor.disposition) != MACH_MSG_TYPE_MOVE_SEND
            {
                return None;
            }
            names.push(descriptor.name);
            offset += size_of::<PortDescriptor>();
        }
        let length = usize::try_from(read_u32(bytes, offset)?).ok()?;
        if length > MAX_BODY {
            return None;
        }
        let start = offset + 4;
        let body = bytes.get(start..start + length)?.to_vec();
        Some(Incoming::Message {
            body,
            sender: trailer.sender,
            ports: names.into_iter().map(|port| Sender { port }).collect(),
            reply: match header.remote {
                MACH_PORT_NULL => None,
                port => Some(Sender { port }),
            },
        })
    }

    pub enum Incoming {
        Message {
            body: Vec<u8>,
            sender: AuditToken,
            ports: Vec<Sender>,
            /// The sender's port when it attached one (`Hello`).
            reply: Option<Sender>,
        },
        /// A watched peer died. The notification's reference to the dead
        /// name is dropped with this `Sender`.
        PeerDied(Sender),
        Other,
    }

    /// A send right. Sending is thread-safe.
    pub struct Sender {
        port: Port,
    }

    // A Mach port name is task-wide; mach_msg is thread-safe.
    unsafe impl Send for Sender {}
    unsafe impl Sync for Sender {}

    impl PartialEq for Sender {
        fn eq(&self, other: &Self) -> bool {
            self.port == other.port
        }
    }

    impl Sender {
        /// Look up a checked-in bootstrap name.
        ///
        /// # Errors
        /// No such name.
        pub fn look_up(name: &str) -> Result<Self, String> {
            let name = CString::new(name).map_err(|error| error.to_string())?;
            let mut port = MACH_PORT_NULL;
            check(
                unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &raw mut port) },
                "bootstrap_look_up",
            )?;
            Ok(Self { port })
        }

        #[must_use]
        pub fn name(&self) -> Port {
            self.port
        }

        /// Serialize `message` into a reused buffer and send it.
        ///
        /// # Errors
        /// Encoding failed, the peer is gone or its queue stayed full.
        pub fn send_message(
            &self,
            message: &impl serde::Serialize,
            surfaces: Vec<OwnedPort>,
            reply: Option<&Receiver>,
        ) -> Result<(), String> {
            SEND_BODY.with(|body| {
                let mut body = body.borrow_mut();
                body.clear();
                serde_json::to_writer(&mut *body, message).map_err(|error| error.to_string())?;
                self.send(&body, surfaces, reply)
            })
        }

        /// Send a body with `IOSurface` ports (moved) and optionally a send
        /// right made from `reply`. The rights are released if it fails.
        ///
        /// # Errors
        /// The peer is gone or its queue stayed full.
        pub fn send(
            &self,
            body: &[u8],
            surfaces: Vec<OwnedPort>,
            reply: Option<&Receiver>,
        ) -> Result<(), String> {
            if body.len() > MAX_BODY || surfaces.len() > MAX_PORTS {
                return Err("window message too large".into());
            }
            SEND_BUFFER.with(|buffer| {
                let mut buffer = buffer.borrow_mut();
                buffer.clear();
                self.send_in(&mut buffer, body, surfaces, reply)
            })
        }

        fn send_in(
            &self,
            buffer: &mut Vec<u32>,
            body: &[u8],
            surfaces: Vec<OwnedPort>,
            reply: Option<&Receiver>,
        ) -> Result<(), String> {
            let words = |bytes: usize| bytes.div_ceil(4);
            buffer.resize(words(size_of::<Header>()), 0);
            buffer.push(u32::try_from(surfaces.len()).unwrap_or(0));
            for port in &surfaces {
                let descriptor = PortDescriptor {
                    name: port.0,
                    disposition: u8::try_from(MACH_MSG_TYPE_MOVE_SEND).unwrap_or(0),
                    ..PortDescriptor::default()
                };
                let start = buffer.len();
                buffer.resize(start + words(size_of::<PortDescriptor>()), 0);
                unsafe {
                    buffer
                        .as_mut_ptr()
                        .add(start)
                        .cast::<PortDescriptor>()
                        .write_unaligned(descriptor);
                }
            }
            buffer.push(u32::try_from(body.len()).unwrap_or(0));
            let start = buffer.len();
            buffer.resize(start + words(body.len()), 0);
            unsafe {
                std::ptr::copy_nonoverlapping(
                    body.as_ptr(),
                    buffer.as_mut_ptr().add(start).cast::<u8>(),
                    body.len(),
                );
            }
            let size = u32::try_from(buffer.len() * 4).unwrap_or(u32::MAX);
            let local = reply.map_or(0, |_| MACH_MSG_TYPE_MAKE_SEND);
            let header = Header {
                bits: MACH_MSG_TYPE_COPY_SEND | (local << 8) | MACH_MSGH_BITS_COMPLEX,
                size,
                remote: self.port,
                local: reply.map_or(MACH_PORT_NULL, Receiver::port),
                voucher: 0,
                id: MESSAGE_ID,
            };
            unsafe { buffer.as_mut_ptr().cast::<Header>().write(header) };
            let kern = unsafe {
                mach_msg(
                    buffer.as_mut_ptr().cast(),
                    MACH_SEND_MSG | MACH_SEND_TIMEOUT,
                    size,
                    0,
                    MACH_PORT_NULL,
                    SEND_TIMEOUT_MS,
                    MACH_PORT_NULL,
                )
            };
            if kern == 0 {
                // The kernel moved the rights to the peer.
                for port in surfaces {
                    let _ = port.into_raw();
                }
            }
            // A failed send leaves them with us; dropping releases them.
            check(kern, "mach_msg send")
        }
    }

    /// A send right this process must release: dropped unless moved into a
    /// sent message.
    pub struct OwnedPort(Port);

    impl OwnedPort {
        #[must_use]
        pub fn into_raw(self) -> Port {
            let port = self.0;
            std::mem::forget(self);
            port
        }
    }

    impl Drop for OwnedPort {
        fn drop(&mut self) {
            deallocate(self.0);
        }
    }

    impl Drop for Sender {
        fn drop(&mut self) {
            deallocate(self.port);
        }
    }

    /// Drop one user reference to a send right or dead name.
    pub fn deallocate(port: Port) {
        unsafe {
            mach_port_deallocate(task(), port);
        }
    }

    /// A send right for an `IOSurfaceRef`, to move in a message.
    ///
    /// # Safety
    /// `surface` must be a valid `IOSurfaceRef`.
    #[must_use]
    pub unsafe fn surface_port(surface: *mut c_void) -> Option<OwnedPort> {
        let port = unsafe { IOSurfaceCreateMachPort(surface) };
        (port != MACH_PORT_NULL).then_some(OwnedPort(port))
    }

    /// A retained `IOSurfaceRef` from a received port; the port is released.
    #[must_use]
    pub fn surface_from_port(port: Sender) -> Option<std::ptr::NonNull<c_void>> {
        let surface = unsafe { IOSurfaceLookupFromMachPort(port.name()) };
        drop(port);
        std::ptr::NonNull::new(surface)
    }

    /// Run `work` on the main thread's dispatch queue.
    pub fn on_main(work: impl FnOnce() + Send + 'static) {
        extern "C" fn run(context: *mut c_void) {
            let work = unsafe { Box::from_raw(context.cast::<Box<dyn FnOnce() + Send>>()) };
            work();
        }
        let work: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(work));
        unsafe {
            dispatch_async_f(
                (&raw const _dispatch_main_q).cast(),
                Box::into_raw(work).cast(),
                run,
            );
        }
    }

    /// Receive on `receiver` on its own thread, handing each message to
    /// `handle` there until it returns false.
    ///
    /// # Errors
    /// The thread could not start.
    pub fn listen(
        receiver: Arc<Receiver>,
        name: &str,
        mut handle: impl FnMut(Incoming) -> bool + Send + 'static,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                while let Ok(incoming) = receiver.receive() {
                    if !handle(incoming) {
                        break;
                    }
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_as_json() {
        let message = ToHome::Input {
            id: 7,
            input: HelperInput::Button {
                button: 0,
                pressed: true,
                x: 1.5,
                y: 2.0,
                click_count: 2,
            },
        };
        let body = serde_json::to_vec(&message).unwrap();
        assert_eq!(serde_json::from_slice::<ToHome>(&body).unwrap(), message);
        let show = ToHelper::Show {
            id: 7,
            pool: 3,
            surface: 1,
        };
        let body = serde_json::to_vec(&show).unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            r#"{"op":"show","id":7,"pool":3,"surface":1}"#
        );
        assert_eq!(serde_json::from_slice::<ToHelper>(&body).unwrap(), show);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn surfaces_and_bodies_cross_a_port() {
        let receiver = Receiver::new().unwrap();
        let name = format!("app.portwyn.window-ipc-test.{}", std::process::id());
        let service = std::sync::Arc::new(Receiver::check_in(&name).unwrap());
        let sender = Sender::look_up(&name).unwrap();
        let body = serde_json::to_vec(&ToHome::Hello {
            token: "t".into(),
            pid: 1,
        })
        .unwrap();
        sender.send(&body, Vec::new(), Some(&receiver)).unwrap();
        let Incoming::Message {
            body: got,
            ports,
            reply,
            sender,
        } = service.receive().unwrap()
        else {
            panic!("expected a message");
        };
        assert_eq!(got, body);
        assert_eq!(sender.pid(), std::process::id());
        assert!(ports.is_empty());
        let reply = reply.unwrap();
        reply.send(b"{}", Vec::new(), None).unwrap();
        assert!(matches!(
            receiver.receive().unwrap(),
            Incoming::Message { .. }
        ));
        service.watch(&reply).unwrap();
        drop(receiver);
        assert!(matches!(
            service.receive().unwrap(),
            Incoming::PeerDied(peer) if peer == reply
        ));
    }
}
