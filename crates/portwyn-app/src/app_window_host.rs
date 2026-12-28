//! Exported guest windows shown as separate Mac windows.
//!
//! The guest exports a window's capture buffers; the VMM copies each frame
//! into one of this window's `IOSurface` slots (`portwyn_xpc::app_windows`).
//! Each guest app is its own Mac app: a helper process owns its windows.
//! Home copies the newest slot into a display surface it shares with the
//! helper, tells the helper to show it and returns the slot when the GPU is
//! done. Input reaches the guest only after it confirms the key Mac
//! window's guest window is active.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
    time::{Duration, Instant},
};

use portwyn_app::app_window_handoff::{
    DragOut, DragStep, Placement, PopOutOcclusion, PopWindow, ScreenRect, WindowFocus,
    WindowHandoff, can_pop_out, dock_point, focused_pop_out, mapped_top_left, pop_windows,
    show_desktop, switched_mode,
};
use portwyn_app::background_pacing::HomeActivity;
use portwyn_app::frame_pacing::FrameRhythm;
use portwyn_app::window_ipc::{
    DISPLAY_SURFACES, HelperInput, OwnedPort, ToHelper, WindowKind, surface_port,
};
#[path = "app_window_helpers.rs"]
mod helpers;
pub(crate) use helpers::hold_windows;
use helpers::{HeldPress, Helper, Hub, WindowLink};
#[path = "app_window_tray.rs"]
mod tray;

use objc2_app_kit::{NSWindow, NSWindowStyleMask};
pub(super) use portwyn_app::guest_input::KeyRoute;
use portwyn_app::guest_input::{ClickSequence, KEY_LEFTSHIFT, route_key};
use portwyn_core::AppWindowMode;
use portwyn_protocol::{
    APP_WINDOW_CONTROL_VERSION, APP_WINDOW_STREAM_VERSION, AppWindowControls,
    AppWindowExportPolicy, AppWindowOperation, AppWindowStream, AppWindowStreamAction,
    WindowReport, WindowRequest,
};
use portwyn_xpc::{
    FrameDescription, PixelFormat,
    app_windows::{ReadyWindowFrame, WindowBinding, pool_bytes},
    home_window_streams,
};

use super::{
    Arc, Cell, GuestViewport, InputEvent, MTLCommandBuffer, MTLCommandBufferStatus,
    MTLCommandQueue, MTLDevice, MTLTexture, MainThreadMarker, NSApplication, NSEvent,
    NSEventModifierFlags, NSSize, NonNull, PresentationClient, PresentationSurface, ProtocolObject,
    RcBlock, RefCell, RelativeAccumulator, Result, Retained,
};
use super::{
    CommandShortcutFilter, encode_drawable_copy, take_held_releases, wrap_surface_texture,
};

/// How long a dropped file waits for its folder to be shared.
const UNSHARED_DROP_WAIT: Duration = Duration::from_secs(300);
const SLOTS: usize = 3;
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
/// An unexported dialog brings Home back only after this long; exported
/// ones open as Mac child windows first.
const DIALOG_GRACE: Duration = Duration::from_millis(1500);
/// After input, the window list is refreshed this often for this long.
const INPUT_LIST_INTERVAL: Duration = Duration::from_millis(150);
const INPUT_LIST_WINDOW: Duration = Duration::from_millis(1500);
/// Home waits this long for a current desktop frame before it shows.
const HOME_REVEAL_WAIT: Duration = Duration::from_millis(500);
/// Title strip of an app window's chrome, in points.
const TITLE_HEIGHT: f64 = 28.0;
/// A window opening this soon after input in a Mac window answers it.
const INTENT_WINDOW: Duration = Duration::from_secs(5);
/// The first window after the player starts an app or Always on Mac.
const LAUNCH_WINDOW: Duration = Duration::from_secs(90);
/// A resize that doesn't fit beside draining pools waits this long for
/// them before its window goes back to the Portwyn window.
const RESIZE_DEFER: Duration = Duration::from_secs(2);
/// How long a connected helper may take to install a pool, and to show a
/// frame, before Home stops waiting.
const INSTALL_WAIT: Duration = Duration::from_secs(5);
const SHOW_WAIT: Duration = Duration::from_secs(1);

/// Developer switch: a guest window dragged past the Portwyn window's edge
/// pops out, and a Mac window dropped over it pops back.
fn drag_out_enabled() -> bool {
    portwyn_host_tools::env::developer_var("PORTWYN_APP_WINDOW_DRAG_OUT")
        .is_some_and(|value| value == "1")
}

enum WindowEvent {
    Close(String),
    Key(String),
    Resign(String),
    Dock(String),
    /// New guest area size in points.
    Resized(String, f64, f64),
    /// A drag of the Mac window ended: pointer and guest area top-left.
    Dropped(String, (f64, f64), (f64, f64)),
    Minimized(String, bool),
    /// Finder files dropped on a Mac window.
    OpenFiles(String, Vec<String>),
    ShowDesktop,
    ExitAlways,
    /// A helper exited; its windows open again in a new one.
    HelperGone(String),
}

thread_local! {
    static CLICKS: RefCell<ClickSequence> = RefCell::default();
}

/// Presses to send before a left-button press so the guest counts as many
/// clicks as macOS did. Shared by the desktop and app windows.
pub(super) fn missing_presses(event: &NSEvent) -> isize {
    missing_presses_for(event.clickCount())
}

fn missing_presses_for(click_count: isize) -> isize {
    CLICKS.with(|clicks| clicks.borrow_mut().missing_before_press(click_count))
}

/// Route a key event by its characters when its key code doesn't make them.
pub(super) fn key_route(event: &NSEvent) -> KeyRoute {
    let characters = event
        .charactersIgnoringModifiers()
        .map(|text| text.to_string())
        .unwrap_or_default();
    let layout = event
        .charactersByApplyingModifiers(event.modifierFlags() & NSEventModifierFlags::Shift)
        .map(|text| text.to_string())
        .unwrap_or_default();
    route_key_for(event.keyCode(), &characters, &layout, event.modifierFlags())
}

fn route_key_for(
    key_code: u16,
    characters: &str,
    layout: &str,
    flags: NSEventModifierFlags,
) -> KeyRoute {
    let shortcut = flags.intersects(
        NSEventModifierFlags::Command
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option,
    );
    let route = route_key(key_code, characters, layout, shortcut);
    if route != KeyRoute::Physical && super::trace_input_enabled() {
        super::trace_input(&format!("key keyCode={key_code} typed as text: {route:?}"));
    }
    route
}

/// Type text keys on key down; key up has nothing left to release.
pub(super) fn type_text(keys: &[(u16, bool)], held: &BTreeSet<u16>, mut send: impl FnMut(u16, i8)) {
    let shift_held = held.contains(&KEY_LEFTSHIFT) || held.contains(&54);
    for &(code, shift) in keys {
        if held.contains(&code) {
            send(code, 2);
            continue;
        }
        let press_shift = shift && !shift_held;
        if press_shift {
            send(KEY_LEFTSHIFT, 1);
        }
        send(code, 1);
        send(code, 0);
        if press_shift {
            send(KEY_LEFTSHIFT, 0);
        }
    }
}

/// Keyboard and pointer state shared by every exported window: the guest has
/// one seat, so held keys follow the Mac key window.
#[derive(Default)]
struct InputState {
    /// Last click or key press in an app window.
    active_at: Cell<Option<Instant>>,
    /// The app of that window: its next new window may come forward, once.
    intent: RefCell<Option<(Instant, Rc<Helper>)>>,
    /// A game hotkey can open a dialog attached to this exact window.
    dialog_key: Cell<Option<(u32, Instant)>>,
    session: RefCell<Option<(PresentationClient, String)>>,
    target: RefCell<Option<String>>,
    /// The helper window that is the Mac key window.
    mac_key: Cell<Option<u32>>,
    /// Last time input asked the guest for focus again.
    rearmed: Cell<Option<Instant>>,
    /// One press made while waiting for the guest to confirm focus.
    held_press: RefCell<HeldPress>,
    held_keys: RefCell<BTreeSet<u16>>,
    held_buttons: RefCell<BTreeSet<u8>>,
    shortcuts: RefCell<CommandShortcutFilter>,
    wheel: RefCell<RelativeAccumulator>,
    horizontal_wheel: RefCell<RelativeAccumulator>,
}

impl InputState {
    /// Input in `window` that may open another window of its app.
    fn intend(&self, window: &WindowLink) {
        let now = Instant::now();
        self.active_at.set(Some(now));
        self.dialog_key.set(None);
        *self.intent.borrow_mut() = Some((now, Rc::clone(&window.helper)));
    }

    fn take_dialog_key(
        &self,
        stream: &AppWindowStream,
        streams: &[AppWindowStream],
        active: bool,
    ) -> Option<Duration> {
        let (key, at) = self.dialog_key.get()?;
        let parent = stream.parent_id.as_ref()?;
        if stream.popup
            || !active
            || self.mac_key.get() != Some(key)
            || !streams.iter().any(|s| s.stream == key && &s.id == parent)
        {
            return None;
        }
        self.dialog_key.set(None);
        Some(at.elapsed())
    }

    /// Age of the input that names `group`'s app.
    fn intent_age(&self, group: &str) -> Option<Duration> {
        self.intent
            .borrow()
            .as_ref()
            .filter(|(_, helper)| helper.group() == group)
            .map(|(at, _)| at.elapsed())
    }

    fn send(&self, event: &InputEvent) {
        if let Some((client, session)) = self.session.borrow().as_ref()
            && let Err(error) = client.send_input(session, event)
        {
            eprintln!("app window input failed: {error}");
        }
    }

    fn send_key(&self, code: u16, value: i8) {
        if value == 0 {
            self.held_keys.borrow_mut().remove(&code);
        } else {
            self.held_keys.borrow_mut().insert(code);
        }
        self.send(&InputEvent::Key { code, value });
    }

    fn release_held(&self) {
        self.shortcuts.borrow_mut().clear();
        let releases = take_held_releases(
            &mut self.held_keys.borrow_mut(),
            &mut self.held_buttons.borrow_mut(),
        );
        for event in releases {
            self.send(&event);
        }
        self.wheel.borrow_mut().reset();
        self.horizontal_wheel.borrow_mut().reset();
    }

    fn pointer_mode(&self) {
        if let Some((client, session)) = self.session.borrow().as_ref()
            && let Err(error) = client.send_focus(session, true, false)
        {
            eprintln!("app window focus update failed: {error}");
        }
    }
}

/// A guest window shown by its app's helper.
struct NativeWindow {
    stream: AppWindowStream,
    spatial: Option<super::presentation_spatial::SpatialPresenter>,
    link: Rc<WindowLink>,
    /// Home's slots the VMM copies guest frames into.
    slots: Vec<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// Surfaces shared with the helper, which shows one at a time.
    display: Vec<(
        PresentationSurface,
        Retained<ProtocolObject<dyn MTLTexture>>,
    )>,
    /// A new binding waiting for a pool: it fails or the budget defers it.
    wanted: Option<AppWindowStream>,
    deferred: Option<Instant>,
    /// Newest frame not yet copied: the helper hasn't shown the last one.
    pending: Option<ReadyWindowFrame>,
    handoff: WindowHandoff,
    export: Option<u64>,
    refreshed: Option<Instant>,
    /// Frames presented before the current binding.
    bound_presented: u64,
    submitted: u64,
    minimize: MinimizeSync,
    title: String,
    /// Guest area size the helper last reported, in points.
    mac_size: Option<(f64, f64)>,
    /// Parent window key and the stream origin it was placed at.
    parent: Option<(u32, i32, i32)>,
    /// Its app comes forward if the first frame shows before then.
    bring_forward: Option<f64>,
}

impl NativeWindow {
    fn binding(stream: &AppWindowStream) -> WindowBinding {
        WindowBinding {
            stream: stream.stream,
            generation: stream.generation,
            width: stream.width,
            height: stream.height,
            stride: stream.stride,
            format: stream.format,
            resources: stream.resources.clone(),
        }
    }

    /// Bytes of one window's copy slots and display surfaces.
    fn pool_size(stream: &AppWindowStream, display: (u32, u32)) -> u64 {
        pool_bytes(stream.width, stream.height, SLOTS).saturating_add(pool_bytes(
            display.0,
            display.1,
            DISPLAY_SURFACES,
        ))
    }

    fn scaled_size(stream: &AppWindowStream, scale: f64, backing: f64) -> (u32, u32) {
        let source = (stream.width, stream.height);
        if stream.parent_id.is_some() || stream.popup {
            return source;
        }
        let view = Self::content_size(stream, scale);
        let pixels = |points| super::HomePresentationHost::bounded_dimension(points * backing);
        super::presentation_spatial::target_size(
            source,
            (pixels(view.width), pixels(view.height)),
            false,
        )
    }

    /// Copy slots for a binding; the VMM sees them only once published.
    #[allow(clippy::type_complexity)]
    fn slot_surfaces(
        device: &ProtocolObject<dyn MTLDevice>,
        stream: &AppWindowStream,
    ) -> Result<(
        Vec<Arc<PresentationSurface>>,
        Vec<Retained<ProtocolObject<dyn MTLTexture>>>,
    )> {
        let mut surfaces = Vec::with_capacity(SLOTS);
        let mut textures = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            let surface = PresentationSurface::new_bgra(stream.width, stream.height)
                .map_err(anyhow::Error::msg)?;
            textures.push(wrap_surface_texture(device, &surface)?);
            surfaces.push(Arc::new(surface));
        }
        Ok((surfaces, textures))
    }

    /// Make `surfaces` the stream's pool for the VMM, charging `bytes`.
    fn publish(
        stream: &AppWindowStream,
        surfaces: Vec<Arc<PresentationSurface>>,
        bytes: u64,
    ) -> Result<u64> {
        home_window_streams()
            .lock()
            .map_err(|_| anyhow::anyhow!("app window registry poisoned"))?
            .register(Self::binding(stream), surfaces, bytes)
            .ok_or_else(|| anyhow::anyhow!("app window registry is full"))
    }

    /// Allocate, wrap and publish a whole pool: copy slots, display surfaces
    /// and their ports. Nothing is kept if any step fails.
    #[allow(clippy::type_complexity)]
    fn new_pool(
        device: &ProtocolObject<dyn MTLDevice>,
        stream: &AppWindowStream,
        display_size: (u32, u32),
    ) -> Result<(
        u64,
        Vec<Retained<ProtocolObject<dyn MTLTexture>>>,
        Vec<(
            PresentationSurface,
            Retained<ProtocolObject<dyn MTLTexture>>,
        )>,
        Vec<OwnedPort>,
    )> {
        let (surfaces, slots) = Self::slot_surfaces(device, stream)?;
        let (display, ports) = Self::display_surfaces(device, display_size)?;
        let bytes = surfaces
            .iter()
            .map(|surface| surface.alloc_size())
            .chain(display.iter().map(|(surface, _)| surface.alloc_size()))
            .fold(0, u64::saturating_add);
        let pool = Self::publish(stream, surfaces, bytes)?;
        Ok((pool, slots, display, ports))
    }

    /// Display surfaces and their ports for the helper.
    #[allow(clippy::type_complexity)]
    fn display_surfaces(
        device: &ProtocolObject<dyn MTLDevice>,
        (width, height): (u32, u32),
    ) -> Result<(
        Vec<(
            PresentationSurface,
            Retained<ProtocolObject<dyn MTLTexture>>,
        )>,
        Vec<OwnedPort>,
    )> {
        let mut display = Vec::with_capacity(DISPLAY_SURFACES);
        let mut ports = Vec::with_capacity(DISPLAY_SURFACES);
        for _ in 0..DISPLAY_SURFACES {
            let surface =
                PresentationSurface::new_bgra(width, height).map_err(anyhow::Error::msg)?;
            let texture = wrap_surface_texture(device, &surface)?;
            // SAFETY: `surface` is a live IOSurface.
            ports.push(
                unsafe { surface_port(surface.as_ptr()) }
                    .ok_or_else(|| anyhow::anyhow!("no Mach port for a display surface"))?,
            );
            display.push((surface, texture));
        }
        Ok((display, ports))
    }

    /// One point per guest layout unit, as on the Home desktop.
    fn content_size(stream: &AppWindowStream, scale: f64) -> NSSize {
        if stream.layout_width > 0 && stream.layout_height > 0 {
            NSSize::new(
                f64::from(stream.layout_width),
                f64::from(stream.layout_height),
            )
        } else {
            NSSize::new(
                f64::from(stream.width) / scale,
                f64::from(stream.height) / scale,
            )
        }
    }

    /// Map this window's view onto the guest output so absolute pointer
    /// coordinates land on the same guest pixel.
    fn update_viewport(&self, output: (u32, u32), scale: f64) {
        let size = Self::content_size(&self.stream, scale);
        let view = self.mac_size.unwrap_or((size.width, size.height));
        self.link
            .viewport
            .set(window_viewport(&self.stream, view, output, scale));
    }

    fn send(&self, message: &ToHelper) {
        self.link.helper.send(message, Vec::new());
    }

    /// Ask for the current image when a binding has shown nothing yet: a
    /// resized client may not draw again after its last frame raced the new
    /// binding.
    fn refresh_request(&mut self) -> Option<WindowRequest> {
        ((self.link.refresh.take() && self.link.visible.get())
            || (self.link.presented.get() == self.bound_presented
                && self
                    .refreshed
                    .is_none_or(|at| at.elapsed() >= REFRESH_INTERVAL)))
        .then(|| {
            self.refreshed = Some(Instant::now());
            WindowRequest::AppWindowStream {
                version: APP_WINDOW_STREAM_VERSION,
                id: self.stream.id.clone(),
                stream_action: AppWindowStreamAction::Refresh,
            }
        })
    }

    /// A free display surface: not shown, not on its way, not still read
    /// by the window server.
    fn free_display(&self) -> Option<u8> {
        (0..self.display.len()).find_map(|index| {
            let index = u8::try_from(index).ok()?;
            (Some(index) != self.link.shown.get()
                && self
                    .link
                    .in_flight
                    .get()
                    .is_none_or(|(sent, _)| sent != index)
                && !unsafe { IOSurfaceIsInUse(self.display[usize::from(index)].0.as_ptr()) })
            .then_some(index)
        })
    }

    /// Home lets go of the pool; the helper and VMM drain theirs.
    fn retire(&self) {
        if let Ok(mut streams) = home_window_streams().lock() {
            streams.retire(self.stream.stream, self.link.pool.get());
        }
    }

    fn close(self) {
        self.retire();
        self.send(&ToHelper::Close {
            id: self.link.key,
            pool: self.link.pool.get(),
        });
    }
}

/// How long a minimize or restore sent to the other side may take to come
/// back; reports until then may predate it.
const MINIMIZE_ECHO: Duration = Duration::from_secs(3);

/// Keeps a Mac window and its guest window minimized together. Each side's
/// change is sent to the other once; the change it causes there comes back
/// and is not sent again, so the two can't take turns.
#[derive(Debug, Default)]
struct MinimizeSync {
    guest: bool,
    mac: bool,
    /// Sent to the guest, until its report shows it.
    to_guest: Option<(bool, Instant)>,
    /// Sent to the helper, until it says it's done.
    to_mac: Option<(bool, Instant)>,
}

impl MinimizeSync {
    /// The helper's window was minimized or restored. Returns the state to
    /// ask of the guest. The Mac wins: the player did this.
    fn mac(&mut self, minimized: bool, now: Instant) -> Option<bool> {
        self.mac = minimized;
        let ours = self
            .to_mac
            .take()
            .is_some_and(|(asked, at)| asked == minimized && now - at < MINIMIZE_ECHO);
        if ours {
            return None;
        }
        // Where the guest ends up once a request still on its way lands.
        let expected = self
            .to_guest
            .filter(|(_, at)| now - *at < MINIMIZE_ECHO)
            .map_or(self.guest, |(asked, _)| asked);
        if expected == minimized {
            return None;
        }
        self.to_guest = Some((minimized, now));
        Some(minimized)
    }

    /// A guest report. Returns the state to ask of the helper.
    fn guest(&mut self, minimized: bool, now: Instant) -> Option<bool> {
        if self.guest == minimized {
            return None;
        }
        self.guest = minimized;
        if let Some((asked, at)) = self.to_guest {
            if asked == minimized || now - at >= MINIMIZE_ECHO {
                self.to_guest = None;
            }
            if asked == minimized || now - at < MINIMIZE_ECHO {
                // Our own request coming back, or a report from before it.
                return None;
            }
        }
        if self.mac == minimized {
            return None;
        }
        self.to_mac = Some((minimized, now));
        Some(minimized)
    }
}

/// Apply a guest report to a window's stream. Returns true when the guest
/// buffer changed and needs a new pool: then only the placement is taken,
/// since input goes where the guest window is now, and the drawn size waits
/// for `bind_pending`.
fn follow(current: &mut AppWindowStream, reported: &AppWindowStream) -> bool {
    let rebinds = current.generation != reported.generation
        || current.width != reported.width
        || current.height != reported.height
        || current.resources != reported.resources;
    if rebinds {
        (current.x, current.y) = (reported.x, reported.y);
        current.parent_id.clone_from(&reported.parent_id);
        current.popup = reported.popup;
    } else {
        current.clone_from(reported);
    }
    rebinds
}

fn window_viewport(
    stream: &AppWindowStream,
    view: (f64, f64),
    output: (u32, u32),
    scale: f64,
) -> GuestViewport {
    // The helper stretches the last frame during a native resize. Use its
    // drawn width and height to map clicks back to that frame's guest layout.
    // An unknown layout size (0) falls back to the buffer size, as the
    // window's content size does.
    if scale <= 0.0 {
        return GuestViewport::default();
    }
    let (layout_width, layout_height) = if stream.layout_width > 0 && stream.layout_height > 0 {
        (
            f64::from(stream.layout_width),
            f64::from(stream.layout_height),
        )
    } else {
        (
            f64::from(stream.width) / scale,
            f64::from(stream.height) / scale,
        )
    };
    if layout_width <= 0.0 || layout_height <= 0.0 {
        return GuestViewport::default();
    }
    let sx = view.0 / layout_width;
    let sy = view.1 / layout_height;
    let width = f64::from(output.0) / scale * sx;
    let height = f64::from(output.1) / scale * sy;
    GuestViewport {
        x: -f64::from(stream.x) * sx,
        y: view.1 + f64::from(stream.y) * sy - height,
        width,
        height,
    }
}

unsafe extern "C" {
    fn IOSurfaceIsInUse(surface: *mut std::ffi::c_void) -> bool;
}

/// The guest app a window belongs to: dialogs and menus join their owner.
fn app_group(report: Option<&WindowReport>, stream: &AppWindowStream) -> String {
    let id = stream.parent_id.as_deref().unwrap_or(&stream.id);
    report
        .and_then(|report| report.windows.iter().find(|window| window.id == id))
        .map(|window| window.app_id.trim())
        .filter(|app_id| !app_id.is_empty())
        .unwrap_or("app")
        .to_owned()
}

/// True once per report generation.
fn new_report(applied: &Cell<Option<u64>>, generation: u64) -> bool {
    applied.replace(Some(generation)) != Some(generation)
}

/// Room for a pool of `stream`'s size beside every pool still charged,
/// including a resized window's old one and pools others still drain.
fn admits(stream: &AppWindowStream, display: (u32, u32)) -> bool {
    home_window_streams()
        .lock()
        .is_ok_and(|streams| streams.admits(NativeWindow::pool_size(stream, display)))
}

/// What a binding that needs a pool does when the budget can't fit it.
#[derive(Debug, PartialEq, Eq)]
enum Squeeze {
    Bind,
    Wait,
    Dock,
}

/// Wait for draining pools a short while, then give up.
fn squeeze(fits: bool, draining: u64, waited: Duration) -> Squeeze {
    if fits {
        Squeeze::Bind
    } else if draining > 0 && waited < RESIZE_DEFER {
        Squeeze::Wait
    } else {
        Squeeze::Dock
    }
}

/// Time left to bring a window forward. Opening a helper or waiting
/// for the first frame must not restart the player's five seconds.
/// The second value says whether this uses up a pending launch.
fn player_intent(
    pop_age: Option<Duration>,
    input_age: Option<Duration>,
    launch_age: Option<Duration>,
    top_level: bool,
) -> (Option<Duration>, bool) {
    let launch = launch_age
        .filter(|&age| top_level && age < LAUNCH_WINDOW)
        .map(|age| LAUNCH_WINDOW.saturating_sub(age).min(INTENT_WINDOW));
    let recent = pop_age
        .into_iter()
        .chain(input_age)
        .min()
        .filter(|&age| age < INTENT_WINDOW)
        .map(|age| INTENT_WINDOW.saturating_sub(age));
    (recent.max(launch), launch.is_some())
}

#[derive(Default)]
pub(super) struct AppWindowHost {
    panel_click: Cell<Option<Instant>>,
    spatial: Option<super::presentation_spatial::SpatialPresenter>,
    scaled_windows: RefCell<BTreeSet<String>>,
    backing: Cell<f64>,
    mode: Cell<AppWindowMode>,
    windows: RefCell<BTreeMap<u32, NativeWindow>>,
    focus: RefCell<WindowFocus>,
    input: Rc<InputState>,
    events: Rc<RefCell<VecDeque<WindowEvent>>>,
    hub: RefCell<Option<Rc<Hub>>>,
    controls: RefCell<Option<AppWindowControls>>,
    desktop_requested: Cell<bool>,
    /// A helper asked for the desktop; Home comes forward at the next sync.
    activate_home: Cell<bool>,
    /// A launch question needs Home until it is answered.
    question_open: Cell<bool>,
    /// Windows sent back to the Portwyn window because their Mac app is off.
    returned: RefCell<std::collections::BTreeSet<String>>,
    /// Last extra window list asked for after input.
    listed_at: Cell<Option<Instant>>,
    home_hidden: Cell<bool>,
    /// Windows not on the Mac and when they were first seen.
    dialogs_seen: RefCell<BTreeMap<String, Instant>>,
    /// Home is ordered in but transparent until a new desktop frame is
    /// drawn: when it started and Home's frame count then.
    home_reveal: RefCell<Option<(Instant, u64, Retained<NSWindow>)>>,
    scale: Cell<f64>,
    /// The session's App windows setting; the View menu can override it.
    base_mode: Cell<AppWindowMode>,
    /// A View menu or app menu switch to save as the App windows setting.
    switched: Cell<Option<AppWindowMode>>,
    session_active: Cell<bool>,
    drag: RefCell<DragOut>,
    /// A fullscreen guest window owns the display.
    game_owns: Cell<bool>,
    /// Mac full screen was given to the current game.
    game_full_screen: Cell<bool>,
    /// Home asked to leave full screen and waits for it.
    leaving_full_screen: Cell<bool>,
    /// Export policy to send the guest at the next sync.
    policy: Cell<Option<AppWindowExportPolicy>>,
    /// Streams closed on leaving Always on Mac; not reopened while the
    /// guest still reports them.
    docking: RefCell<BTreeSet<String>>,
    /// Windows hidden on the guest desktop while their Mac window shows.
    concealed: RefCell<BTreeMap<String, PopOutOcclusion>>,
    tray: tray::TrayHost,
    /// Settings → Sharing → Menu bar icons is off.
    tray_hidden: Cell<bool>,
    release_home_input: Cell<bool>,
    /// The player's shared folders, for files dropped from Finder.
    shares: RefCell<Vec<portwyn_core::SharedFolder>>,
    /// Dropped files waiting for their folder to be shared.
    unshared_drops: RefCell<Vec<(String, Vec<String>, Instant)>>,
    drop_retries: RefCell<Vec<WindowRequest>>,
    /// Pop Out and Pop Back requests for the next sync.
    queued: RefCell<Vec<WindowRequest>>,
    /// Windows of the last report, for the Pop Out menus.
    guest_windows: RefCell<Vec<portwyn_protocol::GuestWindow>>,
    /// The guest image in the Portwyn window, in screen points, even while
    /// it is hidden: windows open over their place on it.
    desktop_rect: Cell<Option<ScreenRect>>,
    /// Generation of the window report last applied; None applies the next.
    applied_report: Cell<Option<u64>>,
    /// Windows the player popped out that have not opened yet.
    wanted: RefCell<BTreeMap<String, Instant>>,
    /// When the player last started an app or Always on Mac.
    launch_at: Cell<Option<Instant>>,
    /// Reused for each `present`'s ready frames.
    ready: RefCell<Vec<ReadyWindowFrame>>,
    activity: RefCell<Option<HomeActivity>>,
    rhythm: RefCell<FrameRhythm>,
}

impl AppWindowHost {
    pub(super) fn select_upscaling(&self, controller: &portwyn_app::vm_controller::VmController) {
        if !self.active()
            || self.applied_report.get() == Some(controller.window_report_generation())
        {
            return;
        }
        let mut selected = self.scaled_windows.borrow_mut();
        selected.clear();
        if let Some(report) = controller.guest_windows() {
            for window in &report.windows {
                if controller.scales_window(&window.app_id) {
                    selected.insert(window.id.clone());
                }
            }
        }
    }

    pub(super) fn with_spatial(
        mut self,
        presenter: Option<&super::presentation_spatial::SpatialPresenter>,
    ) -> Self {
        self.spatial = presenter.map(super::presentation_spatial::SpatialPresenter::for_window);
        self
    }

    fn display_size(
        &self,
        stream: &AppWindowStream,
        spatial: Option<&super::presentation_spatial::SpatialPresenter>,
    ) -> (u32, u32) {
        if spatial.is_some_and(|s| !s.per_game || self.scaled_windows.borrow().contains(&stream.id))
        {
            let target = NativeWindow::scaled_size(stream, self.scale.get(), self.backing.get());
            // Keep Pop Out available even when only the original size fits.
            if NativeWindow::pool_size(stream, target)
                <= portwyn_xpc::app_windows::MAX_STREAM_SURFACE_BYTES
            {
                return target;
            }
        }
        (stream.width, stream.height)
    }

    pub(super) fn begin(&self, mode: AppWindowMode, client: PresentationClient, session: String) {
        self.end();
        // A new VMM holds none of the surfaces an earlier one imported.
        if let Ok(mut streams) = home_window_streams().lock() {
            streams.forget_vmm();
        }
        self.mode.set(mode);
        self.base_mode.set(mode);
        self.session_active.set(true);
        *self.input.session.borrow_mut() = Some((client, session));
        if mode != AppWindowMode::Off {
            self.start_hub();
        }
    }

    /// Helpers start with the first mode that puts windows on the Mac.
    fn start_hub(&self) {
        if self.hub.borrow().is_some() {
            return;
        }
        match Hub::new(Rc::clone(&self.input), Rc::clone(&self.events)) {
            Ok(hub) => *self.hub.borrow_mut() = Some(hub),
            Err(error) => eprintln!("app windows: {error}"),
        }
    }

    pub(super) fn end(&self) {
        self.activity.borrow_mut().take();
        self.input.active_at.set(None);
        for (_, window) in std::mem::take(&mut *self.windows.borrow_mut()) {
            window.close();
        }
        if let Some(hub) = self.hub.borrow_mut().take() {
            hub.quit();
        }
        self.input.release_held();
        self.input.session.borrow_mut().take();
        self.input.target.borrow_mut().take();
        self.input.mac_key.set(None);
        self.input.dialog_key.set(None);
        self.input.rearmed.set(None);
        self.input.held_press.borrow_mut().clear();
        self.input.intent.borrow_mut().take();
        *self.focus.borrow_mut() = WindowFocus::default();
        self.controls.borrow_mut().take();
        self.events.borrow_mut().clear();
        self.desktop_requested.set(false);
        self.activate_home.set(false);
        self.question_open.set(false);
        self.returned.borrow_mut().clear();
        self.home_hidden.set(false);
        self.dialogs_seen.borrow_mut().clear();
        *self.drag.borrow_mut() = DragOut::default();
        self.concealed.borrow_mut().clear();
        self.policy.set(None);
        self.docking.borrow_mut().clear();
        self.queued.borrow_mut().clear();
        self.guest_windows.borrow_mut().clear();
        self.tray.clear();
        self.applied_report.set(None);
        self.wanted.borrow_mut().clear();
        self.launch_at.set(None);
        self.game_owns.set(false);
        self.game_full_screen.set(false);
        self.leaving_full_screen.set(false);
        if let Some((_, _, home)) = self.home_reveal.borrow_mut().take() {
            home.setAlphaValue(1.0);
        }
        self.mode.set(AppWindowMode::Off);
        self.base_mode.set(AppWindowMode::Off);
        self.session_active.set(false);
    }

    /// Always on Mac is on for this session.
    pub(super) fn always(&self) -> bool {
        self.mode.get() == AppWindowMode::Always
    }

    /// The session can switch Always on Mac on and off: it started with
    /// app windows and the guest takes an export policy.
    pub(super) fn can_switch(&self) -> bool {
        self.active()
            && self
                .controls
                .borrow()
                .as_ref()
                .is_some_and(|controls| controls.policy_supported)
    }

    /// View → Exit Always on Mac (⌃⌘C) and an app's Exit Always on
    /// Mac: switch, and save the result as the App windows setting.
    pub(super) fn switch_always(&self, always: bool, home: Option<&NSWindow>) -> bool {
        if !self.set_always(always, home) {
            return false;
        }
        // The session's setting follows, so Settings and the next start agree.
        let mode = switched_mode(self.base_mode.get(), always);
        self.base_mode.set(mode);
        self.switched.set(Some(mode));
        true
    }

    /// The App windows setting a menu switch changed, once.
    pub(super) fn take_switched_mode(&self) -> Option<AppWindowMode> {
        self.switched.take()
    }

    /// Leaving closes every Mac window at once and shows the Portwyn window;
    /// the guest takes them back at the next sync.
    fn set_always(&self, always: bool, home: Option<&NSWindow>) -> bool {
        if !self.can_switch() {
            return false;
        }
        // Leaving goes back to the session's own setting.
        let mode = switched_mode(self.base_mode.get(), always);
        if self.mode.get() == mode {
            return true;
        }
        if always {
            self.start_hub();
            // The first window on the Mac comes forward, not every one.
            self.launch_at.set(Some(Instant::now()));
        }
        self.mode.set(mode);
        self.desktop_requested.set(false);
        self.returned.borrow_mut().clear();
        self.docking.borrow_mut().clear();
        *self.drag.borrow_mut() = DragOut::default();
        self.policy.set(Some(if always {
            AppWindowExportPolicy::Always
        } else {
            AppWindowExportPolicy::Requested
        }));
        eprintln!(
            "PORTWYN_APP_WINDOW_MODE:{}",
            if always { "always" } else { "desktop" }
        );
        if always {
            for window in self.windows.borrow().values() {
                window.send(&ToHelper::Mode { always: true });
            }
            return true;
        }
        self.dock_all(home);
        true
    }

    /// Close every Mac window and show the Portwyn window; the guest takes
    /// the windows back at the next sync.
    fn dock_all(&self, home: Option<&NSWindow>) {
        for (_, window) in std::mem::take(&mut *self.windows.borrow_mut()) {
            self.drop_window(&window);
            self.docking.borrow_mut().insert(window.stream.id.clone());
            window.close();
        }
        self.concealed.borrow_mut().clear();
        if let Some(home) = home
            && self.home_hidden.replace(false)
        {
            home.setAlphaValue(1.0);
            home.makeKeyAndOrderFront(None);
        }
    }

    /// Settings → App windows changed while a session runs. Always on Mac
    /// needs the guest's export policy; the other two are Mac-side only.
    /// False when this session can't take the change.
    pub(super) fn set_session_mode(&self, mode: AppWindowMode, home: Option<&NSWindow>) -> bool {
        if !self.active() {
            return false;
        }
        if self.base_mode.get() == mode {
            return true;
        }
        let previous = self.base_mode.replace(mode);
        self.applied_report.set(None);
        if mode == AppWindowMode::Always || self.always() {
            let switched = self.set_always(mode == AppWindowMode::Always, home);
            if !switched {
                self.base_mode.set(previous);
            }
            return switched;
        }
        if mode != AppWindowMode::Off {
            self.start_hub();
        }
        *self.drag.borrow_mut() = DragOut::default();
        self.mode.set(mode);
        if mode == AppWindowMode::Off {
            self.dock_all(home);
        }
        eprintln!("PORTWYN_APP_WINDOW_MODE:{}", mode.guest_value());
        true
    }

    /// A session is running; in the Portwyn window mode only reports are
    /// read, so Always on Mac can start.
    pub(super) fn active(&self) -> bool {
        self.session_active.get()
    }

    pub(super) fn home_click(&self, click: Instant) {
        if !self.windows.borrow().is_empty() {
            self.panel_click.set(Some(click));
            self.input.active_at.set(Some(click));
        }
    }

    fn raise_from_panel(&self, id: &str, received: Instant, home: Option<&NSWindow>) {
        if self
            .panel_click
            .take()
            .is_none_or(|at| received < at || at.elapsed() >= INPUT_LIST_WINDOW)
            || !home.is_some_and(NSWindow::isKeyWindow)
        {
            return;
        }
        let windows = self.windows.borrow();
        if let Some(window) = windows
            .values()
            .find(|window| window.stream.id == id && window.handoff.placement().native_visible())
        {
            window.send(&ToHelper::Activate {
                id: window.link.key,
            });
            if let Some(hub) = self.hub.borrow().as_ref() {
                hub.bring_forward(&window.link.helper);
            }
        }
    }

    /// Settings → Sharing → Menu bar icons. Takes effect at the next sync.
    pub(super) fn set_menu_bar_icons(&self, shown: bool) {
        if self.tray_hidden.replace(!shown) == shown {
            self.applied_report.set(None);
        }
    }

    /// A Mac window is on screen: not minimized or fully covered.
    pub(super) fn has_native_windows(&self) -> bool {
        self.windows
            .borrow()
            .values()
            .any(|window| window.handoff.placement().native_visible() && window.link.visible.get())
    }

    /// Keep the fast timer through handoffs and input. Otherwise the next
    /// frame brings the timer forward: the first after a still picture, or
    /// each one of steady motion.
    pub(super) fn arm_quiet_wake(&self) -> bool {
        let quiet = self
            .activity
            .borrow()
            .as_ref()
            .is_some_and(|a| a.quiet(Instant::now()));
        let steady = self
            .rhythm
            .borrow_mut()
            .follow(objc2_quartz_core::CACurrentMediaTime());
        if !(quiet || steady)
            || self
                .input
                .active_at
                .get()
                .is_some_and(|at| at.elapsed() < INPUT_LIST_WINDOW)
            || !self.input.held_buttons.borrow().is_empty()
            || self.windows.borrow().values().any(|window| {
                window.link.visible.get()
                    && ((window.pending.is_some() && !window.link.waiting.get())
                        || window.link.presented.get() == window.bound_presented
                        || window.handoff.placement() != Placement::Native)
            })
        {
            return false;
        }
        home_window_streams().lock().is_ok_and(|mut streams| {
            streams.arm_ready_wake(|| {
                portwyn_app::window_ipc::on_main(crate::macos_settings::wake_app_window_timer);
            })
        })
    }

    /// View → Show Portwyn Desktop.
    pub(super) fn request_desktop(&self) {
        self.desktop_requested.set(true);
    }

    /// The player started an app: its first window may come forward.
    pub(super) fn note_launch(&self) {
        self.launch_at.set(Some(Instant::now()));
    }

    /// Windows that can pop out to the Mac or back into Portwyn.
    pub(super) fn pop_windows(&self) -> Vec<PopWindow> {
        if !self.active() {
            return Vec::new();
        }
        self.controls
            .borrow()
            .as_ref()
            .map(|controls| pop_windows(&self.guest_windows.borrow(), controls))
            .unwrap_or_default()
    }

    /// A popped-out window is the Mac key window and has guest input.
    pub(super) fn has_input(&self) -> bool {
        self.focus.borrow().input_target().is_some()
    }

    /// The desktop window Pop Out to Mac would take: the one with focus.
    pub(super) fn focused_pop_out(&self) -> Option<String> {
        focused_pop_out(&self.pop_windows()).map(str::to_owned)
    }

    /// `focused_pop_out().is_some()` without allocating, for validation.
    pub(super) fn can_pop_out(&self) -> bool {
        self.active()
            && self
                .controls
                .borrow()
                .as_ref()
                .is_some_and(|controls| can_pop_out(&self.guest_windows.borrow(), controls))
    }

    /// Window → Pop Out to Mac: show this guest window as its own Mac
    /// window. Its guest copy hides once the Mac window shows a frame.
    pub(super) fn pop_out(&self, id: &str) -> bool {
        if !self
            .pop_windows()
            .iter()
            .any(|window| window.id == id && !window.popped)
        {
            return false;
        }
        self.start_hub();
        self.docking.borrow_mut().remove(id);
        self.returned.borrow_mut().remove(id);
        {
            let mut wanted = self.wanted.borrow_mut();
            wanted.retain(|_, at| at.elapsed() < INTENT_WINDOW);
            wanted.insert(id.to_owned(), Instant::now());
        }
        eprintln!("PORTWYN_APP_WINDOW_POP_OUT:id={id}");
        self.queued
            .borrow_mut()
            .push(WindowRequest::AppWindowStream {
                version: APP_WINDOW_STREAM_VERSION,
                id: id.to_owned(),
                stream_action: AppWindowStreamAction::Export,
            });
        true
    }

    /// Window → Pop Back into Portwyn: the window returns to its place on the
    /// Portwyn desktop.
    pub(super) fn pop_back(&self, id: &str) -> bool {
        if !self
            .pop_windows()
            .iter()
            .any(|window| window.id == id && window.popped)
        {
            return false;
        }
        self.events
            .borrow_mut()
            .push_back(WindowEvent::Dock(id.to_owned()));
        true
    }

    /// The guest image's place in the Portwyn window, in screen points.
    pub(super) fn set_desktop_rect(&self, rect: Option<ScreenRect>) {
        if rect.is_some() {
            self.desktop_rect.set(rect);
        }
    }

    /// Match helper windows to the guest's exported streams and return the
    /// requests for the guest. `generation` identifies `report`; its streams,
    /// apps and tray are applied once, frames and input on every call.
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub(super) fn sync(
        &self,
        mtm: MainThreadMarker,
        device: &ProtocolObject<dyn MTLDevice>,
        latest: Option<&WindowReport>,
        generation: u64,
        panel_focus: Option<(String, Instant)>,
        output: (u32, u32),
        scale: f64,
        home: Option<&NSWindow>,
        home_frames: u64,
    ) -> Vec<WindowRequest> {
        let mut requests = Vec::new();
        if !self.active() {
            return requests;
        }
        self.scale.set(scale);
        if self
            .spatial
            .as_ref()
            .is_some_and(|s| !s.per_game || !self.scaled_windows.borrow().is_empty())
        {
            self.backing
                .set(home.map_or(1.0, NSWindow::backingScaleFactor));
        }
        let report = latest.filter(|_| new_report(&self.applied_report, generation));
        // Menus and dialogs open in response to input; the regular list is
        // once a second, so ask sooner for a moment after a click or key.
        let dragging = self.mode.get() != AppWindowMode::Always
            && drag_out_enabled()
            && home.is_some_and(NSWindow::isKeyWindow)
            && NSEvent::pressedMouseButtons() & 1 != 0;
        // Give the game time to map its dialog. One list per hotkey is
        // enough. Typing mustn't keep the fast timer running like a drag.
        let after_key = self.input.dialog_key.get().is_some_and(|(_, at)| {
            (Duration::from_millis(50)..INPUT_LIST_WINDOW).contains(&at.elapsed())
                && self.listed_at.get().is_none_or(|listed| listed < at)
        });
        if (after_key
            || dragging
            || self
                .input
                .active_at
                .get()
                .is_some_and(|at| at.elapsed() < INPUT_LIST_WINDOW))
            && self
                .listed_at
                .get()
                .is_none_or(|at| at.elapsed() >= INPUT_LIST_INTERVAL)
        {
            self.listed_at.set(Some(Instant::now()));
            requests.push(WindowRequest::List);
        }
        if let Some(hub) = self.hub.borrow().as_ref() {
            hub.reap_unconnected();
        }
        // Windows of a helper that exited open again in a new one.
        let gone: Vec<String> = self
            .events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                WindowEvent::HelperGone(group) => Some(group.clone()),
                _ => None,
            })
            .collect();
        for group in gone {
            let keys: Vec<u32> = self
                .windows
                .borrow()
                .iter()
                .filter(|(_, window)| window.link.helper.group() == group)
                .map(|(key, _)| *key)
                .collect();
            for key in keys {
                if let Some(window) = self.windows.borrow_mut().remove(&key) {
                    self.drop_window(&window);
                    window.retire();
                }
            }
        }
        let controls = report
            .filter(|report| !report.error)
            .and_then(|report| report.app_window_controls.as_ref())
            .filter(|controls| controls.stream_version == Some(APP_WINDOW_STREAM_VERSION));
        let streams: BTreeMap<u32, &AppWindowStream> = controls
            .map(|controls| {
                controls
                    .streams
                    .iter()
                    .filter(|stream| stream.is_valid())
                    .map(|stream| (stream.stream, stream))
                    .collect()
            })
            .unwrap_or_default();
        if let (Some(controls), Some(hub)) = (controls, self.hub.borrow().as_ref()) {
            hub.note_apps(&controls.apps);
        }
        if let Some((id, received)) = panel_focus
            && report.is_some_and(|r| r.windows.iter().any(|w| w.id == id && w.active))
            && streams.values().any(|stream| stream.id == id)
        {
            self.raise_from_panel(&id, received, home);
        }
        // Guest tray icons show in the menu bar in every mode, unless the
        // player turned them off.
        if let Some(report) = report.filter(|report| !report.error) {
            self.game_owns.set(report.display_ownership() == Some(true));
            let tray = report.tray.as_ref().filter(|_| !self.tray_hidden.get());
            self.tray.update(mtm, tray);
            for notification in self.tray.new_notifications(report.tray.as_ref()) {
                self.notify(mtm, &notification);
            }
        }
        requests.extend(self.tray.take_actions());
        requests.append(&mut self.drop_retries.borrow_mut());
        requests.append(&mut self.queued.borrow_mut());
        if let Some(policy) = self.policy.take() {
            requests.push(WindowRequest::AppWindowPolicy {
                version: APP_WINDOW_STREAM_VERSION,
                policy,
            });
            // Home shows the whole desktop again.
            requests.push(WindowRequest::DesktopRepaint {
                version: APP_WINDOW_STREAM_VERSION,
            });
        }
        if report.is_some() {
            self.docking
                .borrow_mut()
                .retain(|id| streams.values().any(|stream| &stream.id == id));
        }
        if let Some(report) = report {
            *self.controls.borrow_mut() = controls.cloned();
            self.guest_windows.borrow_mut().clone_from(&report.windows);
            // Refused windows the guest closed are forgotten.
            self.returned
                .borrow_mut()
                .retain(|id| report.windows.iter().any(|window| &window.id == id));
            // A missing report only means it is stale; keep windows until a
            // fresh one drops them.
            let gone: Vec<u32> = self
                .windows
                .borrow()
                .keys()
                .filter(|key| !streams.contains_key(key))
                .copied()
                .collect();
            for key in gone {
                if let Some(window) = self.windows.borrow_mut().remove(&key) {
                    self.drop_window(&window);
                    eprintln!(
                        "PORTWYN_APP_WINDOW_CLOSED:stream={key},presented={}",
                        window.link.presented.get()
                    );
                    window.close();
                }
            }
        }
        if report.is_none() && latest.is_some() {
            // The applied report still holds: keep viewports and repaint asks
            // current without rebuilding its metadata.
            for window in self.windows.borrow_mut().values_mut() {
                window.update_viewport(output, scale);
                if let Some(request) = window.refresh_request() {
                    requests.push(request);
                }
            }
        }
        for (key, stream) in &streams {
            if self.docking.borrow().contains(&stream.id) {
                continue;
            }
            let title = report
                .and_then(|report| report.windows.iter().find(|window| window.id == stream.id))
                .map(|window| window.title.as_str())
                .filter(|title| !title.is_empty())
                .unwrap_or("Untitled");
            let mut windows = self.windows.borrow_mut();
            // Dialogs and popups attach to their parent's window.
            let parent = stream.parent_id.as_ref().and_then(|parent_id| {
                windows
                    .iter()
                    .find(|(_, window)| &window.stream.id == parent_id)
                    .map(|(key, window)| (*key, window.stream.x, window.stream.y))
            });
            if let Some(window) = windows.get_mut(key) {
                let moved = (window.stream.x, window.stream.y) != (stream.x, stream.y);
                let needs_pool = follow(&mut window.stream, stream);
                // The title may only become known after the first surface.
                let needs_pool = needs_pool
                    || (self.spatial.as_ref().is_some_and(|s| s.per_game)
                        && window.display.first().is_some_and(|(_, texture)| {
                            let (w, h) = self.display_size(stream, window.spatial.as_ref());
                            (texture.width(), texture.height()) != (w as usize, h as usize)
                        }));
                if needs_pool {
                    window.wanted = Some((*stream).clone());
                } else {
                    window.wanted = None;
                    window.deferred = None;
                }
                // A menu follows the guest; a dialog stays where it was put
                // on the Mac.
                if let Some(parent) = parent
                    && (window.parent.is_none() || (stream.popup && moved))
                {
                    window.parent = Some(parent);
                    window.send(&Self::attach(*key, stream, parent));
                }
                window.update_viewport(output, scale);
                if window.title != title {
                    title.clone_into(&mut window.title);
                    window.send(&ToHelper::Title {
                        id: *key,
                        title: title.to_owned(),
                    });
                }
                let guest_minimized = controls.map(|controls| {
                    controls
                        .windows
                        .iter()
                        .any(|state| state.id == stream.id && state.minimized)
                });
                // Follow minimizing done in the guest, e.g. from its dock.
                if let Some(minimized) = guest_minimized
                    .and_then(|minimized| window.minimize.guest(minimized, Instant::now()))
                {
                    window.send(&ToHelper::Minimize {
                        id: *key,
                        minimized,
                    });
                }
            } else if helpers::windows_held() {
                // It opens here again if the Mac's quit is cancelled.
                continue;
            } else if self
                .hub
                .borrow()
                .as_ref()
                .is_some_and(|hub| hub.disabled(&app_group(report, stream)))
            {
                // Its Mac app keeps crashing: show the window in the Portwyn
                // window instead, once.
                if self.returned.borrow_mut().insert(stream.id.clone()) {
                    self.fall_back_to_desktop();
                    requests.push(WindowRequest::AppWindowStream {
                        version: APP_WINDOW_STREAM_VERSION,
                        id: stream.id.clone(),
                        stream_action: AppWindowStreamAction::Unexport,
                    });
                }
                continue;
            } else if !admits(stream, self.display_size(stream, self.spatial.as_ref()))
                || !home_window_streams()
                    .lock()
                    .is_ok_and(|streams| streams.has_room(stream.stream))
            {
                self.refuse(stream, &mut requests);
                continue;
            } else {
                match self.open(device, report, stream, title, (output, scale), home) {
                    Ok(mut window) => {
                        if let Some(parent) = parent {
                            window.parent = Some(parent);
                            window.send(&Self::attach(*key, stream, parent));
                        }
                        window.update_viewport(output, scale);
                        // A new app window ends Show Portwyn Desktop.
                        if stream.parent_id.is_none() {
                            self.desktop_requested.set(false);
                        }
                        eprintln!(
                            "PORTWYN_APP_WINDOW_OPENED:stream={key},generation={},size={}x{},app={}",
                            stream.generation,
                            stream.width,
                            stream.height,
                            window.link.helper.group()
                        );
                        windows.insert(*key, window);
                    }
                    Err(error) => {
                        // E.g. too many Mac apps started: the window stays
                        // on the Portwyn desktop, which shows.
                        eprintln!("app window {key}: {error:#}");
                        self.refuse(stream, &mut requests);
                        continue;
                    }
                }
            }
            if let Some(request) = windows.get_mut(key).and_then(NativeWindow::refresh_request) {
                requests.push(request);
            }
        }

        self.bind_pending(device, output, scale, &mut requests);
        if let Some(report) = report {
            self.focus.borrow_mut().observe_guest_report(report);
        }
        let mut events = std::mem::take(&mut *self.events.borrow_mut());
        if !events.is_empty() {
            *self.activity.borrow_mut() = Some(HomeActivity::new(Instant::now()));
        }
        while let Some(event) = events.pop_front() {
            match event {
                WindowEvent::Close(id) => requests.push(WindowRequest::Close { id }),
                WindowEvent::Key(id) => {
                    self.input.release_held();
                    self.input.pointer_mode();
                    if let Some(request) = self
                        .focus
                        .borrow_mut()
                        .key_changed(Some(&id), self.controls.borrow().as_ref())
                    {
                        requests.push(request);
                    }
                }
                // The guest stops exporting it; the Mac window closes with
                // the stream and Home shows the window again.
                WindowEvent::Dock(id) => {
                    eprintln!("PORTWYN_APP_WINDOW_POP_BACK:id={id}");
                    self.desktop_requested.set(true);
                    self.activate_home.set(true);
                    requests.push(WindowRequest::AppWindowStream {
                        version: APP_WINDOW_STREAM_VERSION,
                        id: id.clone(),
                        stream_action: AppWindowStreamAction::Unexport,
                    });
                    // Typing goes on in the window, now on the desktop.
                    requests.push(WindowRequest::Activate { id });
                }
                WindowEvent::ShowDesktop => {
                    self.desktop_requested.set(true);
                    self.activate_home.set(true);
                }
                WindowEvent::ExitAlways => {
                    if self.switch_always(false, home) {
                        self.activate_home.set(true);
                    }
                }
                WindowEvent::Resign(id) => {
                    if self.focus.borrow().input_target() == Some(id.as_str()) {
                        self.input.release_held();
                        self.focus.borrow_mut().key_changed(None, None);
                    }
                }
                WindowEvent::Resized(id, width, height) => {
                    let mut windows = self.windows.borrow_mut();
                    if let Some(window) = windows.values_mut().find(|window| window.stream.id == id)
                    {
                        window.mac_size = Some((width, height));
                        window.update_viewport(output, scale);
                        let (width, height) =
                            (layout_units(width, scale), layout_units(height, scale));
                        // Our own resize to what the guest drew needs no reply.
                        if (width, height)
                            != (window.stream.layout_width, window.stream.layout_height)
                        {
                            requests.push(WindowRequest::AppWindowResize {
                                version: APP_WINDOW_STREAM_VERSION,
                                id,
                                width,
                                height,
                            });
                        }
                    }
                }
                WindowEvent::Minimized(id, minimized) => {
                    let mut windows = self.windows.borrow_mut();
                    let Some(window) = windows.values_mut().find(|window| window.stream.id == id)
                    else {
                        continue;
                    };
                    let ask = window.minimize.mac(minimized, Instant::now());
                    eprintln!(
                        "PORTWYN_APP_WINDOW_MINIMIZED:stream={},minimized={minimized},guest_told={}",
                        window.stream.stream,
                        ask.is_some()
                    );
                    if ask.is_some() {
                        requests.push(WindowRequest::AppWindowOperation {
                            version: APP_WINDOW_CONTROL_VERSION,
                            id,
                            operation: if minimized {
                                AppWindowOperation::Minimize
                            } else {
                                AppWindowOperation::Unminimize
                            },
                        });
                    }
                }
                WindowEvent::Dropped(id, pointer, top_left) => {
                    let size = self
                        .windows
                        .borrow()
                        .values()
                        .find(|window| window.stream.id == id)
                        .map_or((0.0, 0.0), |window| {
                            (
                                f64::from(window.stream.layout_width),
                                f64::from(window.stream.layout_height),
                            )
                        });
                    if let Some(request) =
                        self.dock_dropped(home, output, scale, pointer, top_left, size)
                    {
                        eprintln!("PORTWYN_APP_WINDOW_DOCKED:id={id}");
                        // Typing goes on in the window, now inside Home.
                        self.activate_home.set(true);
                        requests.push(WindowRequest::AppWindowStream {
                            version: APP_WINDOW_STREAM_VERSION,
                            id: id.clone(),
                            stream_action: AppWindowStreamAction::Unexport,
                        });
                        requests.push(request(id));
                    } else if drag_out_enabled() {
                        eprintln!(
                            "PORTWYN_APP_WINDOW_DROP_KEPT:id={id},pointer={:.0},{:.0}",
                            pointer.0, pointer.1
                        );
                    }
                }
                WindowEvent::OpenFiles(id, paths) => {
                    let shares = self.shares.borrow();
                    let (guest, missing) =
                        portwyn_app::app_window_handoff::guest_paths(&shares, &paths);
                    if let Some(name) = missing.first() {
                        Self::offer_share(mtm, &id, name);
                        self.unshared_drops.borrow_mut().push((
                            id.clone(),
                            missing.clone(),
                            Instant::now(),
                        ));
                    }
                    if !guest.is_empty() {
                        requests.push(WindowRequest::AppWindowOpenFiles {
                            version: portwyn_protocol::APP_WINDOW_CONTROL_VERSION,
                            id,
                            paths: guest,
                        });
                    }
                }
                WindowEvent::HelperGone(_) => {}
            }
        }
        self.end_stale_move(&mut requests);
        self.conceal_popped(&mut requests);
        self.focus_dialog_after_key();
        self.drag_out(home, &mut requests);
        let target = self.focus.borrow().input_target().map(str::to_owned);
        if *self.input.target.borrow() != target {
            let stream = target.as_deref().map_or(0, |id| {
                self.windows
                    .borrow()
                    .values()
                    .find(|window| window.stream.id == id)
                    .map_or(0, |window| window.stream.stream)
            });
            eprintln!(
                "PORTWYN_APP_WINDOW_INPUT:stream={stream},target={}",
                target.as_deref().unwrap_or("none")
            );
        }
        *self.input.target.borrow_mut() = target;
        self.replay_held_press();
        if self.activate_home.take()
            && let Some(home) = home
        {
            home.makeKeyAndOrderFront(None);
            // A helper in use yielded before asking for this.
            NSApplication::sharedApplication(mtm).activate();
        }
        if self.update_home(home, home_frames) {
            requests.push(WindowRequest::DesktopRepaint {
                version: APP_WINDOW_STREAM_VERSION,
            });
        }
        requests
    }

    pub(super) fn set_shared_folders(&self, folders: &[portwyn_core::SharedFolder]) {
        *self.shares.borrow_mut() = folders.to_vec();
        // Files dropped before their folder was shared open now.
        let mut drops = self.unshared_drops.borrow_mut();
        drops.retain(|(_, _, since)| since.elapsed() < UNSHARED_DROP_WAIT);
        let mut retries = self.drop_retries.borrow_mut();
        drops.retain_mut(|(id, paths, _)| {
            let (guest, missing) = portwyn_app::app_window_handoff::guest_paths(folders, paths);
            if !guest.is_empty() {
                retries.push(WindowRequest::AppWindowOpenFiles {
                    version: portwyn_protocol::APP_WINDOW_CONTROL_VERSION,
                    id: id.clone(),
                    paths: guest,
                });
            }
            *paths = missing;
            !paths.is_empty()
        });
    }

    /// A dropped file outside every shared folder: offer to share its folder.
    fn offer_share(mtm: MainThreadMarker, id: &str, path: &str) {
        let file = std::path::Path::new(path);
        let name = file.file_name().map_or_else(
            || path.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let folder = home
            .as_deref()
            .and_then(|home| portwyn_app::app_window_handoff::folder_to_share(file, home));
        let title = format!("Can’t open “{name}”");
        let identifier = format!("portwyn-open-{id}");
        match folder {
            Some(folder) => {
                let folder_name = folder
                    .file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                portwyn_app::mac_notifications::post_share_offer(
                    mtm,
                    &identifier,
                    &title,
                    &format!("Share “{folder_name}” with Portwyn to open it."),
                    &folder.to_string_lossy(),
                );
            }
            None => portwyn_app::mac_notifications::post(
                mtm,
                &identifier,
                &title,
                "Its folder isn’t shared with Portwyn. Add it in Settings → Sharing.",
            ),
        }
    }

    /// A guest notification: from the app's own Mac app when it runs,
    /// else from Portwyn.
    fn notify(&self, mtm: MainThreadMarker, notification: &portwyn_protocol::GuestNotification) {
        let (title, body) = portwyn_app::mac_notifications::content(
            &notification.app,
            &notification.summary,
            &notification.body,
        );
        let identifier = format!("portwyn-guest-{}", notification.serial);
        let helper = self.hub.borrow().as_ref().and_then(|hub| {
            hub.helper_for_notification(&notification.app, &notification.desktop_entry)
        });
        if let Some(helper) = helper {
            helper.send(
                &ToHelper::Notify {
                    identifier,
                    title,
                    body,
                },
                Vec::new(),
            );
        } else {
            portwyn_app::mac_notifications::post(mtm, &identifier, &title, &body);
        }
    }

    /// End a guest move whose button release never reached the guest, in
    /// every mode, and release what Home still holds.
    fn end_stale_move(&self, requests: &mut Vec<WindowRequest>) {
        let controls = self.controls.borrow();
        let Some(controls) = controls.as_ref().filter(|controls| controls.drag_supported) else {
            return;
        };
        let button_down = NSEvent::pressedMouseButtons() & 1 != 0;
        let guest_move = controls
            .windows
            .iter()
            .find(|state| state.moving.is_some())
            .map(|state| state.id.as_str());
        if let Some(id) = self
            .drag
            .borrow_mut()
            .stale_move(guest_move, button_down, Instant::now())
        {
            eprintln!("PORTWYN_APP_WINDOW_STALE_MOVE_ENDED:id={id}");
            self.input.release_held();
            self.release_home_input.set(true);
            requests.push(WindowRequest::AppWindowEndMove {
                version: APP_WINDOW_STREAM_VERSION,
            });
        }
    }

    /// Home's own view should release held buttons and keys.
    pub(super) fn take_release_home_input(&self) -> bool {
        self.release_home_input.replace(false)
    }

    /// A popped-out window's guest copy hides once its Mac window shows a
    /// frame. Always on Mac hides the whole desktop instead.
    fn conceal_popped(&self, requests: &mut Vec<WindowRequest>) {
        let windows = self.windows.borrow();
        let mut concealed = self.concealed.borrow_mut();
        concealed.retain(|id, _| windows.values().any(|window| &window.stream.id == id));
        let controls = self.controls.borrow();
        let Some(controls) = controls.as_ref().filter(|controls| controls.drag_supported) else {
            return;
        };
        if self.mode.get() == AppWindowMode::Always {
            return;
        }
        let guest = self.guest_windows.borrow();
        for window in windows.values() {
            if window.stream.popup || window.link.presented.get() == 0 {
                continue;
            }
            let id = &window.stream.id;
            let Some(state) = concealed.get_mut(id) else {
                requests.push(WindowRequest::AppWindowConceal {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: id.clone(),
                    hidden: true,
                });
                concealed.insert(id.clone(), PopOutOcclusion::default());
                continue;
            };
            if !controls.occlusion_supported {
                continue;
            }
            // Only the Steam main window consumes this hint. Keep it awake
            // for a visible menu or dialog that shares its browser process.
            let covered = !window.link.visible.get()
                && window.handoff.placement() == Placement::Native
                && guest
                    .iter()
                    .any(|w| &w.id == id && w.app_id == "steam" && w.title == "Steam")
                && !windows.values().any(|child| {
                    child.stream.parent_id.as_ref() == Some(id) && child.link.visible.get()
                });
            if let Some(covered) = state.update(Instant::now(), covered) {
                requests.push(WindowRequest::AppWindowOcclusion {
                    version: APP_WINDOW_STREAM_VERSION,
                    id: id.clone(),
                    covered,
                });
            }
        }
    }

    /// Developer switch: a compositor move that leaves the Portwyn window
    /// opens the window on the Mac under the pointer.
    fn drag_out(&self, home: Option<&NSWindow>, requests: &mut Vec<WindowRequest>) {
        if self.mode.get() == AppWindowMode::Always || !drag_out_enabled() {
            return;
        }
        let windows = self.windows.borrow();
        let controls = self.controls.borrow();
        let Some(controls) = controls.as_ref().filter(|controls| controls.drag_supported) else {
            return;
        };
        let Some(content) = home.and_then(content_rect) else {
            return;
        };
        let moving = controls.windows.iter().find_map(|state| {
            let grab = state.moving?;
            (state.parent_id.is_none()
                && !windows.values().any(|window| window.stream.id == state.id))
            .then_some((state.id.as_str(), grab))
        });
        let pointer = NSEvent::mouseLocation();
        let button_down = NSEvent::pressedMouseButtons() & 1 != 0;
        let step =
            self.drag
                .borrow_mut()
                .step(moving, button_down, (pointer.x, pointer.y), content);
        let window = |id: &str| windows.values().find(|window| window.stream.id == id);
        match step {
            Some(DragStep::Start { id, .. }) => {
                eprintln!("PORTWYN_APP_WINDOW_DRAG_OUT:id={id}");
                requests.push(WindowRequest::AppWindowStream {
                    version: APP_WINDOW_STREAM_VERSION,
                    id,
                    stream_action: AppWindowStreamAction::Export,
                });
                requests.push(WindowRequest::AppWindowEndMove {
                    version: APP_WINDOW_STREAM_VERSION,
                });
            }
            Some(DragStep::Follow { id, top_left }) => {
                if let Some(window) = window(&id) {
                    window.send(&ToHelper::Place {
                        id: window.link.key,
                        x: top_left.0,
                        y: top_left.1,
                    });
                }
            }
            Some(DragStep::End { id }) => {
                if let Some(window) = window(&id) {
                    window.send(&ToHelper::Activate {
                        id: window.link.key,
                    });
                    if let Some(hub) = self.hub.borrow().as_ref() {
                        hub.bring_forward(&window.link.helper);
                    }
                    self.input.release_held();
                    if let Some(request) = self.focus.borrow_mut().move_ended(&id, Some(controls)) {
                        requests.push(request);
                    }
                }
            }
            None => {}
        }
    }

    /// A Mac window let go over the Portwyn window's desktop goes back to it:
    /// returns the guest move that puts it where it was dropped.
    fn dock_dropped(
        &self,
        home: Option<&NSWindow>,
        output: (u32, u32),
        scale: f64,
        pointer: (f64, f64),
        top_left: (f64, f64),
        size: (f64, f64),
    ) -> Option<impl FnOnce(String) -> WindowRequest> {
        if self.mode.get() == AppWindowMode::Always || !drag_out_enabled() {
            return None;
        }
        let content = home.and_then(content_rect)?;
        if !content.contains(pointer) || scale <= 0.0 {
            return None;
        }
        let guest = (f64::from(output.0) / scale, f64::from(output.1) / scale);
        let (x, y) = dock_point(content, guest, top_left, size);
        Some(move |id| WindowRequest::AppWindowMove {
            version: APP_WINDOW_STREAM_VERSION,
            id,
            x,
            y,
        })
    }

    fn attach(key: u32, stream: &AppWindowStream, parent: (u32, i32, i32)) -> ToHelper {
        let (parent, parent_x, parent_y) = parent;
        ToHelper::Attach {
            id: key,
            parent,
            offset: stream.popup.then(|| {
                (
                    f64::from(stream.x) - f64::from(parent_x),
                    f64::from(stream.y) - f64::from(parent_y),
                )
            }),
        }
    }

    /// Home shows the Portwyn desktop for a window that couldn't go to the
    /// Mac. It comes forward only if Portwyn is already the app in use.
    fn fall_back_to_desktop(&self) {
        self.desktop_requested.set(true);
        if self.portwyn_in_front() {
            self.activate_home.set(true);
        }
    }

    /// Home or one of its app windows is in use.
    pub(super) fn portwyn_in_front(&self) -> bool {
        self.hub
            .borrow()
            .as_ref()
            .is_some_and(|hub| hub.portwyn_in_front())
    }

    /// Keep Home up for a question. It comes forward only if Portwyn is
    /// already in use, and hides again afterwards.
    pub(super) fn hold_for_question(&self, open: bool) {
        if self.question_open.replace(open) || !open {
            return;
        }
        if let Some(hub) = self.hub.borrow().as_ref()
            && hub.portwyn_in_front()
        {
            hub.bring_home_forward();
            self.activate_home.set(true);
        }
    }

    /// Bind new pools for windows whose guest buffer changed, and send back
    /// windows whose pool failed. Runs every sync; only windows with work
    /// pending do anything.
    fn bind_pending(
        &self,
        device: &ProtocolObject<dyn MTLDevice>,
        output: (u32, u32),
        scale: f64,
        requests: &mut Vec<WindowRequest>,
    ) {
        let mut failed = Vec::new();
        for (key, window) in self.windows.borrow_mut().iter_mut() {
            if window.link.install_failed.get() || Self::install_overdue(window) {
                failed.push(*key);
                continue;
            }
            let Some(stream) = window.wanted.take() else {
                continue;
            };
            let draining = home_window_streams()
                .lock()
                .map_or(0, |streams| streams.draining());
            let waited = window.deferred.get_or_insert_with(Instant::now).elapsed();
            let display_size = self.display_size(&stream, window.spatial.as_ref());
            match squeeze(admits(&stream, display_size), draining, waited) {
                Squeeze::Wait => {
                    window.wanted = Some(stream);
                    continue;
                }
                Squeeze::Dock => {
                    eprintln!("app window {key}: no room for its new size");
                    window.wanted = Some(stream);
                    failed.push(*key);
                    continue;
                }
                Squeeze::Bind => {}
            }
            match Self::rebind(device, window, &stream, scale, display_size) {
                Ok(()) => {
                    window.deferred = None;
                    window.stream = stream;
                    window.update_viewport(output, scale);
                }
                Err(error) => {
                    eprintln!("app window {key}: {error:#}");
                    window.wanted = Some(stream);
                    failed.push(*key);
                }
            }
        }
        for key in failed {
            let Some(window) = self.windows.borrow_mut().remove(&key) else {
                continue;
            };
            self.drop_window(&window);
            let stream = window
                .wanted
                .clone()
                .unwrap_or_else(|| window.stream.clone());
            window.close();
            self.refuse(&stream, requests);
        }
    }

    /// A connected helper never answered for its pool.
    fn install_overdue(window: &NativeWindow) -> bool {
        let link = &window.link;
        if link.installed.get() {
            return false;
        }
        let Some(by) = link.install_by.get() else {
            return false;
        };
        if link.helper.sender().is_none() {
            // Not connected yet: the hello timeout covers it.
            link.install_by.set(Some(Instant::now() + INSTALL_WAIT));
            return false;
        }
        Instant::now() >= by
    }

    /// Replace a window's pool; its binding is committed by the caller only
    /// if this succeeds. On failure the old pool stays.
    fn rebind(
        device: &ProtocolObject<dyn MTLDevice>,
        window: &mut NativeWindow,
        stream: &AppWindowStream,
        scale: f64,
        display_size: (u32, u32),
    ) -> Result<()> {
        let (pool, slots, display, ports) = NativeWindow::new_pool(device, stream, display_size)?;
        let link = &window.link;
        if let Ok(mut streams) = home_window_streams().lock() {
            streams.helper_holds(pool, link.helper.serial());
            if !link.visible.get() {
                streams.set_paused(stream.stream, pool, true);
            }
        }
        window.slots = slots;
        window.display = display;
        window.pending = None;
        link.pool.set(pool);
        link.installed.set(false);
        link.install_by.set(Some(Instant::now() + INSTALL_WAIT));
        link.shown.set(None);
        link.in_flight.set(None);
        window.refreshed = None;
        window.bound_presented = link.presented.get();
        link.helper
            .send(&ToHelper::Surfaces { id: link.key, pool }, ports);
        let size = NativeWindow::content_size(stream, scale);
        window.send(&ToHelper::Size {
            id: link.key,
            width: size.width,
            height: size.height,
        });
        Ok(())
    }

    /// Home can't take the window's surfaces: it stays on the guest
    /// desktop, asked once until the mode changes or the guest closes it.
    fn refuse(&self, stream: &AppWindowStream, requests: &mut Vec<WindowRequest>) {
        if self.returned.borrow_mut().insert(stream.id.clone()) {
            eprintln!(
                "PORTWYN_APP_WINDOW_REFUSED:stream={},size={}x{}",
                stream.stream, stream.width, stream.height
            );
            self.fall_back_to_desktop();
            requests.push(WindowRequest::AppWindowStream {
                version: APP_WINDOW_STREAM_VERSION,
                id: stream.id.clone(),
                stream_action: AppWindowStreamAction::Unexport,
            });
        }
    }

    /// The press that asked for the guest's focus again goes through once
    /// the focus is there.
    fn replay_held_press(&self) {
        if self.input.held_press.borrow().is_empty() {
            return;
        }
        let target = self.input.target.borrow().clone();
        let mut link = None;
        let events = self
            .input
            .held_press
            .borrow_mut()
            .take(Instant::now(), |key| {
                link = self
                    .windows
                    .borrow()
                    .get(&key)
                    .map(|window| Rc::clone(&window.link))
                    .filter(|link| Some(&link.input_id) == target.as_ref());
                link.is_some()
            });
        if let (Some(events), Some(link)) = (events, link) {
            if matches!(events[0], Some(HelperInput::Button { .. })) {
                eprintln!("PORTWYN_APP_WINDOW_CLICK_REPLAYED:stream={}", link.key);
            }
            for event in events.into_iter().flatten() {
                helpers::forward(&self.input, &link, event);
            }
        }
    }

    /// Forget a window's input and focus state.
    fn drop_window(&self, window: &NativeWindow) {
        if let Some(hub) = self.hub.borrow().as_ref() {
            hub.remove_window(window.link.key);
        }
        if self.input.target.borrow().as_deref() == Some(window.stream.id.as_str()) {
            self.input.release_held();
            self.input.target.borrow_mut().take();
        }
    }

    /// Wine can make the dialog active one report after its first frame.
    /// Wait for both before transferring the keyboard within the helper.
    fn focus_dialog_after_key(&self) {
        let Some((_, at)) = self.input.dialog_key.get() else {
            return;
        };
        if at.elapsed() >= INPUT_LIST_WINDOW {
            self.input.dialog_key.set(None);
            return;
        }
        let controls = self.controls.borrow();
        let Some(controls) = controls.as_ref() else {
            return;
        };
        let guest = self.guest_windows.borrow();
        for window in self.windows.borrow().values() {
            let stream = &window.stream;
            if stream.parent_id.is_none() || window.link.presented.get() == 0 {
                continue;
            }
            let active = guest.iter().any(|w| w.active && w.id == stream.id);
            if let Some(age) = self
                .input
                .take_dialog_key(stream, &controls.streams, active)
            {
                window.send(&ToHelper::FocusDialog {
                    id: stream.stream,
                    until: objc2_quartz_core::CACurrentMediaTime()
                        + INPUT_LIST_WINDOW.saturating_sub(age).as_secs_f64(),
                });
                return;
            }
        }
    }

    /// Whether a new window may come forward, using up the intent that
    /// allows it. Churn in the guest never takes focus; the helper checks
    /// again when the first frame shows, and only until the intent expires.
    fn take_intent(&self, hub: &Hub, group: &str, stream: &AppWindowStream) -> Option<f64> {
        // Tooltips and menus cannot take the keyboard. Keep the click for
        // the dialog they may open.
        if stream.popup {
            return None;
        }
        let now = objc2_quartz_core::CACurrentMediaTime();
        let input_age = self.input.intent_age(group);
        let pop_age = self
            .wanted
            .borrow_mut()
            .remove(&stream.id)
            .map(|at| at.elapsed());
        let (remaining, launched) = player_intent(
            pop_age,
            input_age,
            self.launch_at.get().map(|at| at.elapsed()),
            stream.parent_id.is_none(),
        );
        if launched {
            self.launch_at.set(None);
        }
        if input_age.is_some() {
            // One input brings forward one window of its own app.
            self.input.intent.borrow_mut().take();
        }
        remaining
            .filter(|_| hub.portwyn_in_front())
            .map(|left| now + left.as_secs_f64())
    }

    fn open(
        &self,
        device: &ProtocolObject<dyn MTLDevice>,
        report: Option<&WindowReport>,
        stream: &AppWindowStream,
        title: &str,
        (output, scale): ((u32, u32), f64),
        home: Option<&NSWindow>,
    ) -> Result<NativeWindow> {
        let hub = self
            .hub
            .borrow()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("app window helpers are unavailable"))?;
        let group = app_group(report, stream);
        let helper = hub.helper(&group).map_err(anyhow::Error::msg)?;
        let (pool, slots, display, ports) = NativeWindow::new_pool(
            device,
            stream,
            self.display_size(stream, self.spatial.as_ref()),
        )?;
        if let Ok(mut streams) = home_window_streams().lock() {
            streams.helper_holds(pool, helper.serial());
        }
        let resizable = self
            .controls
            .borrow()
            .as_ref()
            .is_some_and(|controls| controls.resize_supported);
        let size = NativeWindow::content_size(stream, scale);
        let activate_until = self.take_intent(&hub, &group, stream);
        let kind = if stream.popup {
            WindowKind::Popup
        } else if stream.parent_id.is_some() {
            WindowKind::Dialog
        } else {
            WindowKind::Window { resizable }
        };
        // Children move beside their parent when shown.
        let top_left = self
            .drag
            .borrow()
            .top_left(&stream.id)
            .or_else(|| self.placement(stream, size, (output, scale), home));
        helper.send(
            &ToHelper::Open {
                id: stream.stream,
                title: title.to_owned(),
                kind,
                width: size.width,
                height: size.height,
                top_left,
                scale,
                activate_until,
                pool,
            },
            ports,
        );
        helper.send(
            &ToHelper::Mode {
                always: self.mode.get() == AppWindowMode::Always,
            },
            Vec::new(),
        );
        let input_id = stream
            .parent_id
            .clone()
            .filter(|_| stream.popup)
            .unwrap_or_else(|| stream.id.clone());
        let link = Rc::new(WindowLink::new(
            stream.stream,
            stream.id.clone(),
            input_id,
            helper,
            pool,
        ));
        link.install_by.set(Some(Instant::now() + INSTALL_WAIT));
        hub.add_window(Rc::clone(&link));
        let mut handoff = WindowHandoff::default();
        // Outside Always on Mac the guest exports only what was popped out.
        let export = handoff.begin_export(self.mode.get(), true, false, true);
        Ok(NativeWindow {
            stream: stream.clone(),
            spatial: self
                .spatial
                .as_ref()
                .map(super::presentation_spatial::SpatialPresenter::for_window),
            link,
            slots,
            display,
            wanted: None,
            deferred: None,
            pending: None,
            handoff,
            export,
            refreshed: None,
            bound_presented: 0,
            submitted: 0,
            minimize: MinimizeSync::default(),
            title: title.to_owned(),
            mac_size: None,
            parent: None,
            bring_forward: activate_until.filter(|_| stream.parent_id.is_none()),
        })
    }

    /// Over the window's place on the Portwyn window's desktop, whether or
    /// not that shows, kept on screen.
    fn placement(
        &self,
        stream: &AppWindowStream,
        size: NSSize,
        (output, scale): ((u32, u32), f64),
        home: Option<&NSWindow>,
    ) -> Option<(f64, f64)> {
        let strip = if stream.popup { 0.0 } else { TITLE_HEIGHT };
        let screen = home
            .and_then(NSWindow::screen)
            .or_else(|| objc2_app_kit::NSScreen::mainScreen(objc2::MainThreadMarker::new()?))?;
        let area = screen.visibleFrame();
        let visible = ScreenRect {
            x: area.origin.x,
            y: area.origin.y,
            width: area.size.width,
            height: area.size.height,
        };
        let guest = (f64::from(output.0) / scale, f64::from(output.1) / scale);
        // Without Home's frame, the desktop fills the usable area.
        let desktop = self.desktop_rect.get().unwrap_or(ScreenRect {
            width: guest.0,
            height: guest.1,
            y: visible.y + visible.height - guest.1,
            ..visible
        });
        let top_left = mapped_top_left(
            desktop,
            guest,
            (stream.x, stream.y),
            (size.width, size.height + strip),
            strip,
            visible,
        );
        eprintln!(
            "PORTWYN_APP_WINDOW_PLACED:stream={},guest={},{},layout={}x{},mac={:.0},{:.0}",
            stream.stream,
            stream.x,
            stream.y,
            stream.layout_width,
            stream.layout_height,
            top_left.0,
            top_left.1
        );
        Some(top_left)
    }

    /// Copy each stream's newest frame to a free display surface and tell
    /// its helper to show it. Older frames go back to the VMM at once.
    /// Hidden windows keep only their newest frame and copy nothing.
    #[allow(clippy::too_many_lines)] // Copy, lease return and first-frame handoff.
    pub(super) fn present(&self, queue: &ProtocolObject<dyn MTLCommandQueue>) -> Result<()> {
        if !self.active() {
            return Ok(());
        }
        let mut ready = self.ready.borrow_mut();
        home_window_streams()
            .lock()
            .map_err(|_| anyhow::anyhow!("app window registry poisoned"))?
            .take_ready_into(&mut ready);
        if !ready.is_empty() {
            let now = Instant::now();
            self.activity
                .borrow_mut()
                .get_or_insert_with(|| HomeActivity::new(now))
                .update(now);
            self.rhythm
                .borrow_mut()
                .arrived(objc2_quartz_core::CACurrentMediaTime());
        }
        let release = |stream: u32, pool: u64, slot: u8| {
            if let Ok(mut streams) = home_window_streams().lock() {
                streams.release(stream, pool, slot);
            }
        };
        let mut windows = self.windows.borrow_mut();
        for frame in ready.drain(..) {
            match windows
                .get_mut(&frame.stream)
                .filter(|window| window.link.pool.get() == frame.pool)
            {
                Some(window) => {
                    if let Some(old) = window.pending.replace(frame) {
                        release(old.stream, old.pool, old.slot);
                    }
                }
                None => release(frame.stream, frame.pool, frame.slot),
            }
        }
        drop(ready);
        for window in windows.values_mut() {
            let link = &window.link;
            if link.take_failed_copy() {
                window.refreshed = None;
            }
            // A lost Show or Shown must not stop the window for good.
            if link
                .in_flight
                .get()
                .is_some_and(|(_, sent)| sent.elapsed() >= SHOW_WAIT)
            {
                link.in_flight.set(None);
            }
            link.waiting
                .set(window.pending.is_some() && link.in_flight.get().is_some());
            let Some(frame) = window.pending else {
                continue;
            };
            // One frame on its way at a time; the newest waits. So does a
            // hidden window's, until it shows again.
            if link.in_flight.get().is_some() || !link.visible.get() {
                continue;
            }
            let Some(sender) = link.helper.sender() else {
                continue;
            };
            let Some(source) = window.slots.get(usize::from(frame.slot)) else {
                window.pending = None;
                release(frame.stream, frame.pool, frame.slot);
                continue;
            };
            let Some(target) = window.free_display() else {
                continue;
            };
            window.pending = None;
            let Some(command_buffer) = queue.commandBuffer() else {
                release(frame.stream, frame.pool, frame.slot);
                anyhow::bail!("Metal could not create an app window command buffer");
            };
            let description = FrameDescription {
                width: window.stream.width,
                height: window.stream.height,
                source_x: 0,
                source_y: 0,
                source_width: window.stream.width,
                source_height: window.stream.height,
                guest_size: None,
                pixel_format: PixelFormat::Bgra8Unorm,
            };
            let dest = &window.display[usize::from(target)].1;
            if (dest.width(), dest.height()) != (source.width(), source.height()) {
                let Some(presenter) = &window.spatial else {
                    // The old pool can still send frames while the new one waits for space.
                    release(frame.stream, frame.pool, frame.slot);
                    continue;
                };
                if let Err(error) = presenter.encode(&command_buffer, source, dest, &description) {
                    release(frame.stream, frame.pool, frame.slot);
                    if !presenter.per_game {
                        return Err(error);
                    }
                    eprintln!(
                        "app window {}: upscaling unavailable: {error:#}",
                        frame.stream
                    );
                    // Nothing was committed. Rebind this window at its guest size
                    // without losing a newer resize request or retrying every frame.
                    window.spatial = None;
                    window.wanted.get_or_insert_with(|| window.stream.clone());
                    continue;
                }
            } else if let Err(error) =
                encode_drawable_copy(None, &command_buffer, source, dest, &description)
            {
                release(frame.stream, frame.pool, frame.slot);
                return Err(error);
            }
            let (stream, pool, slot) = (frame.stream, frame.pool, frame.slot);
            let failed = Arc::clone(&link.copy_failed);
            if let Ok(mut streams) = home_window_streams().lock() {
                streams.copy_started(pool);
            }
            let completed = RcBlock::new(
                move |buffer: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                    let status = unsafe { buffer.as_ref() }.status();
                    if let Ok(mut streams) = home_window_streams().lock() {
                        streams.release(stream, pool, slot);
                        streams.copy_finished(pool);
                    }
                    if status != MTLCommandBufferStatus::Completed {
                        // The display surface holds nothing new: don't show
                        // it; Home asks the guest for another frame.
                        eprintln!("app window {stream}: copy ended with {status:?}");
                        failed.store(true, std::sync::atomic::Ordering::Release);
                        return;
                    }
                    let show = ToHelper::Show {
                        id: stream,
                        pool,
                        surface: target,
                    };
                    if let Err(error) = sender.send_message(&show, Vec::new(), None) {
                        eprintln!("app window {stream}: {error}");
                    }
                },
            );
            unsafe { command_buffer.addCompletedHandler(RcBlock::as_ptr(&completed)) };
            command_buffer.commit();
            link.in_flight.set(Some((target, Instant::now())));
            window.submitted = window.submitted.saturating_add(1);
        }
        // A window counts as on the Mac once its helper showed a frame.
        for window in windows.values_mut() {
            if let Some(serial) = window.export
                && window.link.presented.get() > 0
                && window.handoff.placement() == Placement::Exporting(serial)
            {
                window.handoff.native_presented(serial);
                window.export = None;
                eprintln!("PORTWYN_APP_WINDOW_SHOWN:stream={}", window.stream.stream);
                // Only while the player's intent is fresh.
                if window
                    .bring_forward
                    .take()
                    .is_some_and(|until| objc2_quartz_core::CACurrentMediaTime() < until)
                    && let Some(hub) = self.hub.borrow().as_ref()
                {
                    hub.bring_forward(&window.link.helper);
                }
            }
        }
        Ok(())
    }

    /// Home is ordered in but still transparent; it takes desktop frames.
    pub(super) fn revealing_home(&self) -> bool {
        self.home_reveal.borrow().is_some()
    }

    /// Show or hide Home. Returns true when Home comes back, so the guest
    /// redraws what changed while Home skipped its frames.
    fn update_home(&self, home: Option<&NSWindow>, home_frames: u64) -> bool {
        let Some(home) = home else {
            return false;
        };
        // Home stays transparent until a current desktop frame is on it.
        let revealed = self
            .home_reveal
            .borrow()
            .as_ref()
            .is_some_and(|(started, frames, _)| {
                home_frames > *frames || started.elapsed() >= HOME_REVEAL_WAIT
            });
        if revealed && let Some((_, _, window)) = self.home_reveal.borrow_mut().take() {
            window.setAlphaValue(1.0);
        }
        let always = self.mode.get() == AppWindowMode::Always;
        let hide = always && self.hide_home();
        // A fullscreen game in Always on Mac takes Mac full screen once.
        // Home leaves full screen before it hides again.
        let full_screen = home.styleMask().contains(NSWindowStyleMask::FullScreen);
        let game = always && self.game_owns.get();
        // Wait until Home is shown; a hidden window can't enter full screen.
        if game && !self.game_full_screen.get() && !self.home_hidden.get() {
            self.game_full_screen.set(true);
            if !full_screen {
                home.toggleFullScreen(None);
            }
        } else if !game {
            self.game_full_screen.set(false);
        }
        if hide && full_screen {
            if !self.leaving_full_screen.replace(true) {
                home.toggleFullScreen(None);
            }
            return false;
        }
        self.leaving_full_screen.set(false);
        if hide == self.home_hidden.get() {
            return false;
        }
        self.home_hidden.set(hide);
        if hide {
            if let Some((_, _, window)) = self.home_reveal.borrow_mut().take() {
                window.setAlphaValue(1.0);
            }
            home.orderOut(None);
            return false;
        }
        // Its last frame is from before it was hidden.
        home.setAlphaValue(0.0);
        home.makeKeyAndOrderFront(None);
        *self.home_reveal.borrow_mut() = Some((Instant::now(), home_frames, Retained::from(home)));
        true
    }

    /// Always on Mac: Home's window goes away while every window is on the
    /// Mac and nothing asks for the desktop.
    fn hide_home(&self) -> bool {
        let windows = self.windows.borrow();
        let controls = self.controls.borrow();
        let bridge_ready = controls.is_some();
        // A window that doesn't open on the Mac (a fullscreen game, one
        // moved to the Portwyn window, a failed export) shows the desktop.
        let unexported_open = {
            let mut seen = self.dialogs_seen.borrow_mut();
            let unexported: BTreeSet<&str> = controls
                .iter()
                .flat_map(|controls| {
                    controls.windows.iter().filter(|window| {
                        !window.minimized
                            && !controls.streams.iter().any(|stream| stream.id == window.id)
                    })
                })
                .map(|window| window.id.as_str())
                .collect();
            seen.retain(|id, _| unexported.contains(id.as_str()));
            for id in unexported {
                seen.entry(id.to_owned()).or_insert_with(Instant::now);
            }
            seen.values().any(|since| since.elapsed() >= DIALOG_GRACE)
        };
        !show_desktop(
            self.mode.get(),
            bridge_ready,
            self.desktop_requested.get() || self.question_open.get(),
            unexported_open,
            // Dialogs and menus open beside their window, not on Home.
            windows
                .values()
                .filter(|window| window.stream.parent_id.is_none())
                .map(|window| window.handoff.placement()),
        )
    }
}

/// Home's desktop in screen points, when Home is on screen.
fn content_rect(home: &NSWindow) -> Option<ScreenRect> {
    if !home.isVisible() || home.isMiniaturized() {
        return None;
    }
    let view = home.contentView()?;
    let rect = home.convertRectToScreen(view.convertRect_toView(view.bounds(), None));
    Some(ScreenRect {
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    })
}

/// Mac points as guest layout units. The exporter's 8192 limit is in buffer
/// pixels, which are layout units times the output scale.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn layout_units(points: f64, scale: f64) -> u32 {
    points.round().clamp(1.0, (8192.0 / scale.max(1.0)).floor()) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(x: i32, y: i32) -> AppWindowStream {
        AppWindowStream {
            id: "session:3".to_owned(),
            stream: 1,
            generation: 1,
            width: 200,
            height: 100,
            stride: 800,
            format: u32::from_le_bytes(*b"XR24"),
            resources: vec![5, 6],
            x,
            y,
            layout_width: 0,
            layout_height: 0,
            parent_id: None,
            popup: false,
        }
    }

    #[test]
    fn resized_retina_popup_clicks_use_its_guest_layout() {
        let mut stream = stream(100, 50);
        let view = (300.0, 120.0);
        let output = (2000, 1000);
        // An unknown layout falls back to the 2x buffer: 100 x 50 points.
        assert_eq!(
            window_viewport(&stream, view, output, 2.0).absolute(0.0, 120.0, false),
            Some((3277, 3277))
        );
        stream.popup = true;
        (stream.layout_width, stream.layout_height) = (200, 100);
        let viewport = window_viewport(&stream, view, output, 2.0);
        // The displayed frame spans guest layout (100, 50) to (300, 150).
        assert_eq!(viewport.absolute(0.0, 120.0, false), Some((3277, 3277)));
        assert_eq!(viewport.absolute(150.0, 60.0, false), Some((6553, 6553)));
        assert_eq!(viewport.absolute(300.0, 0.0, false), Some((9830, 9830)));
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn minimize_and_restore_keep_clicks_on_the_guest_window() {
        // Steam at guest (79, 24), 1280 x 726 points from a 2x buffer, on a
        // 1428 x 803 point desktop; its Mac view is the same size.
        let mut shown = stream(79, 24);
        (shown.width, shown.height, shown.stride) = (2560, 1452, 2560 * 4);
        (shown.layout_width, shown.layout_height) = (1280, 726);
        let view = (1280.0, 726.0);
        let output = (2856, 1606);
        // A click 300 points into the window, 40 below its top.
        let click = |stream: &AppWindowStream| {
            window_viewport(stream, view, output, 2.0).absolute(300.0, 686.0, false)
        };
        let guest = |x: f64, y: f64| {
            Some((
                (x / 1428.0 * 32_767.0).round() as u16,
                (y / 803.0 * 32_767.0).round() as u16,
            ))
        };
        assert_eq!(click(&shown), guest(379.0, 64.0));
        // Minimized and restored with the same buffer: nothing changes.
        let mut reported = shown.clone();
        assert!(!follow(&mut shown, &reported));
        assert_eq!(click(&shown), guest(379.0, 64.0));
        // Restored with a new buffer somewhere else: clicks follow the guest
        // window at once; the drawn size waits for the new pool.
        reported.generation = 2;
        (reported.x, reported.y) = (309, 30);
        assert!(follow(&mut shown, &reported));
        assert_eq!((shown.generation, shown.x, shown.y), (1, 309, 30));
        assert_eq!(click(&shown), guest(609.0, 70.0));
        // A later report with the bound pool changes nothing else.
        shown.generation = 2;
        assert!(!follow(&mut shown, &reported));
        assert_eq!(shown, reported);
        assert_eq!(click(&shown), guest(609.0, 70.0));
    }

    /// Drives Home's minimize sync with a helper that does what it's told
    /// and reports back, counting the helper's minimizes and restores.
    struct MinimizeRig {
        sync: MinimizeSync,
        start: Instant,
        miniaturized: u32,
        deminiaturized: u32,
        to_guest: Vec<bool>,
    }

    impl MinimizeRig {
        fn new() -> Self {
            Self {
                sync: MinimizeSync::default(),
                start: Instant::now(),
                miniaturized: 0,
                deminiaturized: 0,
                to_guest: Vec::new(),
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.start + Duration::from_millis(ms)
        }

        /// The Mac window finished minimizing or restoring.
        fn mac(&mut self, minimized: bool, ms: u64) {
            if minimized {
                self.miniaturized += 1;
            } else {
                self.deminiaturized += 1;
            }
            let now = self.at(ms);
            self.to_guest.extend(self.sync.mac(minimized, now));
        }

        fn report(&mut self, minimized: bool, ms: u64) {
            let now = self.at(ms);
            if let Some(minimized) = self.sync.guest(minimized, now) {
                self.mac(minimized, ms + 400);
            }
        }
    }

    #[test]
    fn a_mac_restore_wins_and_minimizing_never_bounces() {
        let mut rig = MinimizeRig::new();
        // Yellow button; a report from before the request, then the echo.
        rig.mac(true, 0);
        rig.report(false, 100);
        rig.report(true, 600);
        // Restored from the Dock 4 s later: a report from before the
        // restore still says minimized, then the guest follows.
        rig.mac(false, 4000);
        rig.report(true, 4100);
        rig.report(false, 4600);
        for ms in (5000..65_000).step_by(1000) {
            rig.report(false, ms);
        }
        assert_eq!((rig.miniaturized, rig.deminiaturized), (1, 1));
        assert_eq!(rig.to_guest, [true, false]);
        // Restored before the guest even minimized: still one each way.
        let mut rig = MinimizeRig::new();
        rig.mac(true, 0);
        rig.mac(false, 300);
        rig.report(true, 500);
        rig.report(false, 900);
        rig.report(false, 2000);
        assert_eq!((rig.miniaturized, rig.deminiaturized), (1, 1));
        assert_eq!(rig.to_guest, [true, false]);
    }

    #[test]
    fn guest_minimizing_reaches_the_mac_once() {
        let mut rig = MinimizeRig::new();
        // From the guest's dock: the helper minimizes; its report is ours
        // coming back and isn't sent to the guest.
        rig.report(true, 0);
        rig.report(false, 5000);
        assert_eq!((rig.miniaturized, rig.deminiaturized), (1, 1));
        assert!(rig.to_guest.is_empty());
        // The player then minimizes on the Mac: the guest is told.
        rig.mac(true, 9000);
        assert_eq!(rig.to_guest, [true]);
    }

    #[test]
    fn resize_requests_stay_within_the_pixel_limit() {
        assert_eq!(layout_units(5000.0, 1.0), 5000);
        assert_eq!(layout_units(5000.0, 2.0), 4096);
        assert_eq!(layout_units(9000.0, 1.0), 8192);
        assert_eq!(layout_units(0.2, 2.0), 1);
    }

    #[test]
    fn each_window_report_is_applied_once() {
        let applied = Cell::new(None);
        assert!(new_report(&applied, 7));
        assert!(!new_report(&applied, 7));
        assert!(new_report(&applied, 8));
        applied.set(None);
        assert!(new_report(&applied, 8));
    }

    #[test]
    #[ignore = "requires a Metal device"]
    fn a_failed_pop_out_scaler_rebinds_only_its_own_display_at_guest_size() -> Result<()> {
        use anyhow::Context;

        let device = objc2_metal::MTLCreateSystemDefaultDevice().context("Metal device")?;
        let effect =
            super::super::presentation_spatial::SpatialPresenter::new(&device, "per-game")?;
        let host = AppWindowHost::default().with_spatial(Some(&effect));
        host.scale.set(1.0);
        host.backing.set(2.0);
        let game = stream(0, 0);
        let other = effect.for_window();
        assert_eq!(host.display_size(&game, Some(&effect)), (200, 100));
        host.scaled_windows.borrow_mut().insert(game.id.clone());
        assert_eq!(host.display_size(&game, Some(&effect)), (400, 200));
        assert_eq!(host.display_size(&game, None), (200, 100));
        assert_eq!(host.display_size(&game, Some(&other)), (400, 200));
        Ok(())
    }

    #[test]
    fn pop_out_upscales_display_surfaces_without_changing_input_or_guest_slots() {
        let mut game = stream(0, 0);
        let binding = NativeWindow::binding(&game);
        let size = NativeWindow::scaled_size(&game, 1.0, 2.0);
        assert_eq!(size, (400, 200));
        assert_eq!(
            NativeWindow::pool_size(&game, size),
            pool_bytes(200, 100, SLOTS) + pool_bytes(400, 200, DISPLAY_SURFACES)
        );
        assert_eq!(NativeWindow::scaled_size(&game, 2.0, 2.0), (200, 100));
        (game.layout_width, game.layout_height) = (150, 75);
        assert_eq!(NativeWindow::scaled_size(&game, 2.0, 2.0), (300, 150));
        assert_eq!(
            NativeWindow::content_size(&game, 2.0),
            NSSize::new(150.0, 75.0)
        );
        assert_eq!(NativeWindow::binding(&game), binding);
        game.parent_id = Some("session:1".to_owned());
        assert_eq!(NativeWindow::scaled_size(&game, 2.0, 2.0), (200, 100));
    }

    #[test]
    fn resizes_wait_briefly_for_draining_pools_then_dock() {
        let mut uhd = stream(0, 0);
        (uhd.width, uhd.height, uhd.stride) = (3840, 2160, 3840 * 4);
        let pool = NativeWindow::pool_size(&uhd, (3840, 2160));
        assert_eq!(pool, 3840 * 2160 * 4 * 6);
        let mut huge = uhd.clone();
        (huge.width, huge.height, huge.stride) = (8192, 8192, 8192 * 4);
        assert!(
            NativeWindow::pool_size(&huge, (8192, 8192))
                > portwyn_xpc::app_windows::MAX_STREAM_SURFACE_BYTES
        );
        let short = Duration::from_millis(100);
        assert_eq!(squeeze(true, 0, short), Squeeze::Bind);
        // Older surfaces still drain: wait for them, but not for ever.
        assert_eq!(squeeze(false, pool, short), Squeeze::Wait);
        assert_eq!(squeeze(false, pool, RESIZE_DEFER), Squeeze::Dock);
        // Nothing will drain: back to the Portwyn window at once.
        assert_eq!(squeeze(false, 0, short), Squeeze::Dock);
    }

    #[test]
    fn a_plain_key_can_focus_only_the_active_dialog_of_the_key_window_once() {
        let input = InputState::default();
        let owner = stream(0, 0);
        let mut child = stream(0, 0);
        child.id = "session:4".into();
        child.stream = 2;
        let windows = [owner];
        input.dialog_key.set(Some((1, Instant::now())));
        input.mac_key.set(Some(1));
        assert_eq!(input.take_dialog_key(&child, &windows, true), None);
        child.parent_id = Some("other".into());
        assert_eq!(input.take_dialog_key(&child, &windows, true), None);
        child.parent_id = Some(windows[0].id.clone());
        assert_eq!(input.take_dialog_key(&child, &windows, false), None);
        child.popup = true;
        assert_eq!(input.take_dialog_key(&child, &windows, true), None);
        child.popup = false;
        input.mac_key.set(Some(3));
        assert_eq!(input.take_dialog_key(&child, &windows, true), None);
        input.mac_key.set(Some(1));
        assert!(input.take_dialog_key(&child, &windows, true).is_some());
        assert_eq!(input.take_dialog_key(&child, &windows, true), None);
    }

    #[test]
    fn ordinary_keys_expire_before_the_longer_launch_intent() {
        let host = AppWindowHost::default();
        let then = Instant::now().checked_sub(INPUT_LIST_WINDOW).unwrap();
        host.input.dialog_key.set(Some((1, then)));
        host.focus_dialog_after_key();
        assert!(host.input.dialog_key.get().is_none());
    }

    #[test]
    fn only_player_intent_brings_new_windows_forward() {
        let second = Duration::from_secs(1);
        assert_eq!(player_intent(None, None, None, true), (None, false));
        assert_eq!(
            player_intent(Some(second), None, None, false),
            (INTENT_WINDOW.checked_sub(second), false)
        );
        assert_eq!(
            player_intent(None, Some(second), None, false),
            (INTENT_WINDOW.checked_sub(second), false)
        );
        assert_eq!(
            player_intent(None, Some(INTENT_WINDOW), None, true),
            (None, false)
        );
        // A launch brings its first top-level window, not a dialog.
        assert_eq!(
            player_intent(None, None, Some(second), true),
            (Some(INTENT_WINDOW), true)
        );
        assert_eq!(
            player_intent(None, None, Some(second), false),
            (None, false)
        );
        assert_eq!(
            player_intent(None, None, Some(LAUNCH_WINDOW), true),
            (None, false)
        );
    }

    #[test]
    fn delayed_export_leaves_only_the_original_focus_time() {
        let last = Duration::from_millis(50);
        let old = INTENT_WINDOW.checked_sub(last);
        assert_eq!(player_intent(old, None, None, true), (Some(last), false));
        assert_eq!(player_intent(None, old, None, true), (Some(last), false));
        assert_eq!(
            player_intent(Some(INTENT_WINDOW), None, None, true),
            (None, false)
        );
        assert_eq!(
            player_intent(None, None, LAUNCH_WINDOW.checked_sub(last), true),
            (Some(last), true)
        );
    }

    #[test]
    fn popup_offsets_do_not_overflow() {
        let mut popup = stream(i32::MAX, i32::MIN);
        popup.popup = true;
        let ToHelper::Attach { offset, .. } =
            AppWindowHost::attach(1, &popup, (2, i32::MIN, i32::MAX))
        else {
            panic!("expected attach");
        };
        assert_eq!(
            offset,
            Some((
                f64::from(i32::MAX) - f64::from(i32::MIN),
                f64::from(i32::MIN) - f64::from(i32::MAX)
            ))
        );
    }

    #[test]
    fn windows_use_guest_layout_size() {
        let mut stream = stream(0, 0);
        assert_eq!(
            NativeWindow::content_size(&stream, 2.0),
            NSSize::new(100.0, 50.0)
        );
        // An X11 client's 1x buffer still fills its window.
        (stream.layout_width, stream.layout_height) = (200, 100);
        assert_eq!(
            NativeWindow::content_size(&stream, 2.0),
            NSSize::new(200.0, 100.0)
        );
    }
}
