//! Per-app helper processes. Each guest app is a separate Mac app that owns
//! its windows; Home sends them frames and turns their input and window
//! actions into guest requests.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    process::Child,
    rc::{Rc, Weak},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use portwyn_app::system_quit::WindowHold;
use portwyn_app::window_ipc::{
    AuditToken, HelperInput, Incoming, OwnedPort, Receiver, Sender, ToHelper, ToHome, listen,
    on_main,
};
use portwyn_xpc::home_window_streams;

use super::super::{
    GuestViewport, InputEvent, NSEventModifierFlags, POINTER_BUTTON_COUNT, ShortcutAction,
    caps_lock_events, mac_key_to_linux, mac_modifier_to_linux, modifier_changes, modifier_down,
};
use super::{InputState, KeyRoute, WindowEvent, missing_presses_for, route_key_for, type_text};

/// A helper that hasn't said hello by then is stopped.
const HELLO_WAIT: Duration = Duration::from_secs(10);
/// Messages kept for a helper that hasn't said hello; later ones of the
/// same kind and window replace earlier ones.
const MAX_QUEUED: usize = 64;

/// Queued messages a later one of the same kind and window replaces.
fn coalesce_key(message: &ToHelper) -> Option<(u8, u32)> {
    match message {
        ToHelper::Surfaces { id, .. } => Some((1, *id)),
        ToHelper::Size { id, .. } => Some((2, *id)),
        ToHelper::Title { id, .. } => Some((3, *id)),
        ToHelper::Place { id, .. } => Some((4, *id)),
        ToHelper::Minimize { id, .. } => Some((5, *id)),
        ToHelper::Mode { .. } => Some((6, 0)),
        _ => None,
    }
}

/// A message for a helper not yet connected: its coalescing key, body and
/// surface rights.
type Queued = (Option<(u8, u32)>, Vec<u8>, Vec<OwnedPort>);

/// One guest app's helper process.
pub(super) struct Helper {
    group: String,
    /// Names this helper in the surface ledger.
    serial: u64,
    token: String,
    started: Instant,
    child: RefCell<Option<Child>>,
    peer: Cell<Option<AuditToken>>,
    link: RefCell<Option<Arc<Sender>>>,
    /// Messages sent before the helper said hello. Dropping one releases
    /// its surface rights.
    queued: RefCell<Vec<Queued>>,
}

impl Helper {
    pub(super) fn send(&self, message: &ToHelper, ports: Vec<OwnedPort>) {
        if let Some(link) = self.link.borrow().as_ref() {
            if let Err(error) = link.send_message(message, ports, None) {
                eprintln!("app helper {}: {error}", self.group);
            }
            return;
        }
        let Ok(body) = serde_json::to_vec(message) else {
            return;
        };
        let key = coalesce_key(message);
        let mut queued = self.queued.borrow_mut();
        if key.is_some() {
            queued.retain(|(queued, _, _)| *queued != key);
        }
        if queued.len() < MAX_QUEUED || matches!(message, ToHelper::Open { .. }) {
            queued.push((key, body, ports));
        }
    }

    pub(super) fn serial(&self) -> u64 {
        self.serial
    }

    /// The send right, once the helper is connected; frames wait for it.
    pub(super) fn sender(&self) -> Option<Arc<Sender>> {
        self.link.borrow().clone()
    }

    pub(super) fn group(&self) -> &str {
        &self.group
    }

    fn pid(&self) -> Option<u32> {
        self.child.borrow().as_ref().map(Child::id)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.borrow_mut().take() {
            // Reap it off the main thread; it exits on Quit or when its
            // Home port dies.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// What the hub and Metal completion handlers share about one window.
pub(super) struct WindowLink {
    pub(super) key: u32,
    pub(super) id: String,
    /// Guest window that must be active for input: a popup's parent.
    pub(super) input_id: String,
    pub(super) viewport: Cell<GuestViewport>,
    pub(super) helper: Rc<Helper>,
    /// Pool the display surfaces belong to; `Shown` for another is late.
    pub(super) pool: Cell<u64>,
    /// Oldest pool the helper may still hold for this window.
    pub(super) helper_floor: Cell<u64>,
    /// The helper took `pool`; until then, when Home gives up waiting.
    pub(super) installed: Cell<bool>,
    pub(super) install_by: Cell<Option<Instant>>,
    /// The helper couldn't take `pool`'s surfaces.
    pub(super) install_failed: Cell<bool>,
    /// Display surface the helper shows and the one sent but not yet
    /// shown, with when it was sent.
    pub(super) shown: Cell<Option<u8>>,
    pub(super) in_flight: Cell<Option<(u8, Instant)>>,
    /// A newer frame waits for the one in flight.
    pub(super) waiting: Cell<bool>,
    /// A copy to the display surface failed on the GPU.
    pub(super) copy_failed: Arc<AtomicBool>,
    /// Frames the helper has put on screen.
    pub(super) presented: Cell<u64>,
    /// Not minimized or covered; hidden windows aren't copied.
    pub(super) visible: Cell<bool>,
    /// Ask the guest for a frame: shown again, or a copy was lost.
    pub(super) refresh: Cell<bool>,
}

impl WindowLink {
    pub(super) fn new(
        key: u32,
        id: String,
        input_id: String,
        helper: Rc<Helper>,
        pool: u64,
    ) -> Self {
        Self {
            key,
            id,
            input_id,
            viewport: Cell::new(GuestViewport::default()),
            helper,
            pool: Cell::new(pool),
            helper_floor: Cell::new(pool),
            installed: Cell::new(false),
            install_by: Cell::new(None),
            install_failed: Cell::new(false),
            shown: Cell::new(None),
            in_flight: Cell::new(None),
            waiting: Cell::new(false),
            copy_failed: Arc::new(AtomicBool::new(false)),
            presented: Cell::new(0),
            visible: Cell::new(true),
            refresh: Cell::new(false),
        }
    }

    /// The copy for the in-flight surface failed: forget it and ask again.
    pub(super) fn take_failed_copy(&self) -> bool {
        if self.copy_failed.swap(false, Ordering::AcqRel) {
            self.in_flight.set(None);
            self.refresh.set(true);
            true
        } else {
            false
        }
    }
}

/// Home's end of the helper channel.
/// Crashes forgiven per app within `RESTART_WINDOW`; one more and its
/// windows go back to the Portwyn window.
const RESTARTS: usize = 3;
const RESTART_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
pub(super) struct RestartLimit {
    crashes: BTreeMap<String, std::collections::VecDeque<std::time::Instant>>,
    disabled: std::collections::BTreeSet<String>,
}

impl RestartLimit {
    /// Count a crash; true when it disables the app. Apps without a crash
    /// in the window are forgotten.
    pub(super) fn crashed(&mut self, group: &str, now: std::time::Instant) -> bool {
        if self.disabled.contains(group) {
            return false;
        }
        self.crashes.retain(|_, times| {
            times.retain(|at| now.duration_since(*at) < RESTART_WINDOW);
            !times.is_empty()
        });
        let times = self.crashes.entry(group.to_owned()).or_default();
        times.push_back(now);
        let disable = times.len() > RESTARTS;
        if disable {
            self.crashes.remove(group);
        }
        disable && self.disable(group)
    }

    /// True the first time.
    pub(super) fn disable(&mut self, group: &str) -> bool {
        self.disabled.insert(group.to_owned())
    }

    pub(super) fn disabled(&self, group: &str) -> bool {
        self.disabled.contains(group)
    }
}

/// Helper launches allowed per session within `START_WINDOW`, so window
/// churn in the guest can't start apps without end.
const STARTS: usize = 20;
const START_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
pub(super) struct StartLimit {
    starts: std::collections::VecDeque<std::time::Instant>,
}

impl StartLimit {
    /// Count a start; false while the limit is reached.
    pub(super) fn allow(&mut self, now: std::time::Instant) -> bool {
        while self
            .starts
            .front()
            .is_some_and(|at| now.duration_since(*at) >= START_WINDOW)
        {
            self.starts.pop_front();
        }
        if self.starts.len() >= STARTS {
            return false;
        }
        self.starts.push_back(now);
        true
    }
}

pub(super) struct Hub {
    name: String,
    service: Arc<Receiver>,
    helpers: RefCell<BTreeMap<String, Rc<Helper>>>,
    windows: RefCell<BTreeMap<u32, Rc<WindowLink>>>,
    input: Rc<InputState>,
    events: Rc<RefCell<std::collections::VecDeque<WindowEvent>>>,
    serial: Cell<u64>,
    identities: RefCell<Identities>,
    restarts: RefCell<RestartLimit>,
    starts: RefCell<StartLimit>,
}

thread_local! {
    static HUB: RefCell<Weak<Hub>> = const { RefCell::new(Weak::new()) };
}

thread_local! {
    /// Outlives a session, as the Mac's quit does.
    static HOLD: Cell<WindowHold> = Cell::default();
}

/// The Mac's quit started, was refused or was cancelled.
pub(crate) fn hold_windows(change: impl FnOnce(&mut WindowHold)) {
    let mut hold = HOLD.get();
    change(&mut hold);
    HOLD.set(hold);
}

/// The Mac is quitting: its apps' windows neither open again nor count as
/// crashed.
pub(super) fn windows_held() -> bool {
    HOLD.get().holds(Instant::now())
}

/// One bootstrap name per Home process; the listener outlives sessions.
fn service() -> Result<&'static (String, Arc<Receiver>), String> {
    static SERVICE: OnceLock<Result<(String, Arc<Receiver>), String>> = OnceLock::new();
    SERVICE
        .get_or_init(|| {
            let name = format!("app.portwyn.vm.windows.{}", std::process::id());
            let receiver = Arc::new(Receiver::check_in(&name)?);
            listen(Arc::clone(&receiver), "portwyn-app-windows", |incoming| {
                on_main(move || {
                    HUB.with(|hub| {
                        if let Some(hub) = hub.borrow().upgrade() {
                            hub.receive(incoming);
                        }
                    });
                });
                true
            })
            .map_err(|error| error.to_string())?;
            Ok((name, receiver))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// The signed helper app: `Contents/Helpers/Portwyn App.app` beside Home,
/// or the bundle around `PORTWYN_APP_HELPER` for development.
fn helper_template() -> Option<PathBuf> {
    let bundle = if let Some(path) = portwyn_host_tools::env::developer_var("PORTWYN_APP_HELPER") {
        PathBuf::from(path)
            .parent()?
            .parent()?
            .parent()?
            .to_path_buf()
    } else {
        std::env::current_exe()
            .ok()?
            .parent()?
            .parent()?
            .join("Helpers/Portwyn App.app")
    };
    bundle
        .join("Contents/MacOS/portwyn-app-helper")
        .is_file()
        .then_some(bundle)
}

/// Player builds run the sealed helper. Developer builds can brand a new copy.
fn helper_executable(group: &str, identity: Option<&AppIdentity>) -> Option<PathBuf> {
    let template = helper_template()?;
    let fallback = template.join("Contents/MacOS/portwyn-app-helper");
    if !cfg!(feature = "developer-tools") {
        return Some(fallback);
    }
    let Some(root) = portwyn_app::app_bundles::root() else {
        return Some(fallback);
    };
    let name = identity.map_or(group, |identity| identity.name.as_str());
    let icon = identity
        .and_then(|identity| identity.icon.as_deref())
        .and_then(portwyn_app::app_bundles::render_icon)
        .map(|images| portwyn_app::app_bundles::icns(&images));
    let made = std::fs::create_dir_all(root)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            portwyn_app::app_bundles::ensure(root, &template, group, name, icon.as_deref())
        });
    match made {
        Ok(executable) => Some(executable),
        Err(error) => {
            eprintln!("app helper {group}: own app unavailable, using Portwyn App: {error}");
            Some(fallback)
        }
    }
}

/// What the guest says about an app: its name and icon file.
pub(super) struct AppIdentity {
    name: String,
    icon: Option<Vec<u8>>,
    /// Report serial that last named it.
    seen: u64,
}

const MAX_IDENTITIES: usize = 128;
const MAX_IDENTITY_ICON_BYTES: usize = 8 * 1024 * 1024;

/// App names and icons, bounded: entries the latest report no longer names
/// and no running helper uses go first, oldest first.
#[derive(Default)]
pub(super) struct Identities {
    map: BTreeMap<String, AppIdentity>,
    serial: u64,
    icon_bytes: usize,
}

impl Identities {
    fn get(&self, app_id: &str) -> Option<&AppIdentity> {
        self.map.get(app_id)
    }

    fn note<'a>(
        &mut self,
        apps: impl IntoIterator<Item = (&'a str, &'a str, Option<Vec<u8>>)>,
        running: impl Fn(&str) -> bool,
    ) {
        self.serial += 1;
        for (app_id, name, icon) in apps {
            let identity = self
                .map
                .entry(app_id.to_owned())
                .or_insert_with(|| AppIdentity {
                    name: String::new(),
                    icon: None,
                    seen: 0,
                });
            name.clone_into(&mut identity.name);
            identity.seen = self.serial;
            if let Some(icon) = icon {
                self.icon_bytes += icon.len();
                if let Some(old) = identity.icon.replace(icon) {
                    self.icon_bytes -= old.len();
                }
            }
        }
        while self.map.len() > MAX_IDENTITIES || self.icon_bytes > MAX_IDENTITY_ICON_BYTES {
            // Running helpers keep theirs; then stale before current, oldest first.
            let Some(app_id) = self
                .map
                .iter()
                .filter(|(app_id, _)| !running(app_id))
                .min_by_key(|(_, identity)| identity.seen)
                .map(|(app_id, _)| app_id.clone())
            else {
                break;
            };
            if let Some(old) = self.map.remove(&app_id) {
                self.icon_bytes -= old.icon.map_or(0, |icon| icon.len());
            }
        }
    }
}

impl Hub {
    pub(super) fn new(
        input: Rc<InputState>,
        events: Rc<RefCell<std::collections::VecDeque<WindowEvent>>>,
    ) -> Result<Rc<Self>, String> {
        let (name, service) = service()?;
        let hub = Rc::new(Self {
            name: name.clone(),
            service: Arc::clone(service),
            helpers: RefCell::default(),
            windows: RefCell::default(),
            input,
            events,
            serial: Cell::new(0),
            identities: RefCell::default(),
            restarts: RefCell::default(),
            starts: RefCell::default(),
        });
        HUB.with(|current| *current.borrow_mut() = Rc::downgrade(&hub));
        Ok(hub)
    }

    /// Remember app names and icons from a report; an icon is sent only a
    /// few times.
    pub(super) fn note_apps(&self, apps: &[portwyn_protocol::AppWindowApp]) {
        use base64::Engine as _;
        let helpers = self.helpers.borrow();
        self.identities.borrow_mut().note(
            apps.iter().map(|app| {
                let icon = app
                    .icon
                    .as_deref()
                    .filter(|icon| {
                        icon.len() <= portwyn_protocol::MAX_APP_ICON_BYTES.div_ceil(3) * 4
                    })
                    .and_then(|icon| base64::engine::general_purpose::STANDARD.decode(icon).ok())
                    .filter(|icon| icon.len() <= portwyn_protocol::MAX_APP_ICON_BYTES);
                (app.app_id.as_str(), app.name.as_str(), icon)
            }),
            |group| helpers.contains_key(group),
        );
    }

    /// The app's windows stay in the Portwyn window: its helper keeps
    /// crashing or can't start.
    pub(super) fn disabled(&self, group: &str) -> bool {
        self.restarts.borrow().disabled(group)
    }

    fn disable(&self, group: &str, reason: &str) {
        if self.restarts.borrow_mut().disable(group) {
            eprintln!("PORTWYN_APP_HELPER_DISABLED:group={group},reason={reason}");
        }
    }

    /// The running helper for a guest app, started if needed.
    /// The running Mac app of the guest app that posted a notification:
    /// matched by its desktop entry or window class, then by name.
    pub(super) fn helper_for_notification(&self, app: &str, entry: &str) -> Option<Rc<Helper>> {
        let helpers = self.helpers.borrow();
        let identities = self.identities.borrow();
        let wanted = |name: &str| !name.is_empty() && name.eq_ignore_ascii_case(entry.trim());
        helpers
            .iter()
            .find(|(group, _)| wanted(group))
            .or_else(|| {
                helpers.iter().find(|(group, _)| {
                    !app.is_empty()
                        && identities
                            .get(group)
                            .is_some_and(|identity| identity.name.eq_ignore_ascii_case(app.trim()))
                })
            })
            .map(|(_, helper)| Rc::clone(helper))
    }

    pub(super) fn helper(&self, group: &str) -> Result<Rc<Helper>, String> {
        if let Some(helper) = self.helpers.borrow().get(group) {
            return Ok(Rc::clone(helper));
        }
        if self.disabled(group) {
            return Err("its Mac app is off".to_owned());
        }
        if !self.starts.borrow_mut().allow(std::time::Instant::now()) {
            return Err("too many Mac apps started in the last minute".to_owned());
        }
        let Some(executable) = helper_executable(group, self.identities.borrow().get(group)) else {
            self.disable(group, "missing");
            return Err("the app window helper is missing".to_owned());
        };
        self.serial.set(self.serial.get() + 1);
        let token = format!(
            "{:x}{:x}",
            self.serial.get(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| time.as_nanos())
        );
        let mut command = portwyn_host_tools::env::command(&executable);
        if let Some(value) = portwyn_host_tools::env::developer_var("PORTWYN_APP_WINDOW_DRAG_OUT") {
            command.env("PORTWYN_APP_WINDOW_DRAG_OUT", value);
        }
        let child = command
            .args(["--host", &self.name, "--token", &token, "--app", group])
            .spawn()
            .map_err(|error| {
                self.disable(group, "spawn");
                format!("could not start {}: {error}", executable.display())
            })?;
        eprintln!(
            "PORTWYN_APP_HELPER_STARTED:group={group},pid={}",
            child.id()
        );
        let helper = Rc::new(Helper {
            group: group.to_owned(),
            serial: self.serial.get(),
            token,
            started: Instant::now(),
            child: RefCell::new(Some(child)),
            peer: Cell::new(None),
            link: RefCell::default(),
            queued: RefCell::default(),
        });
        self.helpers
            .borrow_mut()
            .insert(group.to_owned(), Rc::clone(&helper));
        Ok(helper)
    }

    /// Home or one of its helpers is the app in use.
    pub(super) fn portwyn_in_front(&self) -> bool {
        let Some(front) = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()
        else {
            return false;
        };
        let pid = front.processIdentifier();
        u32::try_from(pid).is_ok_and(|pid| {
            pid == std::process::id()
                || self.helpers.borrow().values().any(|helper| {
                    helper
                        .child
                        .borrow()
                        .as_ref()
                        .is_some_and(|child| child.id() == pid)
                })
        })
    }

    /// Home comes forward from a helper in use; no other app hands it on.
    pub(super) fn bring_home_forward(&self) {
        let Some(front) = objc2_app_kit::NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|front| u32::try_from(front.processIdentifier()).ok())
        else {
            return;
        };
        if let Some(helper) = self
            .helpers
            .borrow()
            .values()
            .find(|helper| helper.pid() == Some(front))
        {
            let pid = std::process::id();
            helper.send(&ToHelper::ActivateApp { pid }, Vec::new());
        }
    }

    /// Bring a helper's app forward from whichever Portwyn app is in use:
    /// macOS lets only the app in use hand activation on. Nothing happens
    /// while another Mac app is in use.
    pub(super) fn bring_forward(&self, target: &Helper) {
        let Some(pid) = target.pid() else {
            return;
        };
        let Some(front) = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()
        else {
            return;
        };
        let Ok(front) = u32::try_from(front.processIdentifier()) else {
            return;
        };
        if front == pid {
            return;
        }
        if front == std::process::id() {
            let target = i32::try_from(pid).ok().and_then(
                objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier,
            );
            if let Some(target) = target {
                target.activateFromApplication_options(
                    &objc2_app_kit::NSRunningApplication::currentApplication(),
                    objc2_app_kit::NSApplicationActivationOptions::empty(),
                );
            }
        } else if let Some(helper) = self
            .helpers
            .borrow()
            .values()
            .find(|helper| helper.pid() == Some(front))
        {
            helper.send(&ToHelper::ActivateApp { pid }, Vec::new());
        }
    }

    pub(super) fn add_window(&self, link: Rc<WindowLink>) {
        self.windows.borrow_mut().insert(link.key, link);
    }

    pub(super) fn remove_window(&self, key: u32) {
        self.windows.borrow_mut().remove(&key);
        if self.input.mac_key.get() == Some(key) {
            self.input.mac_key.set(None);
            self.input.dialog_key.set(None);
            self.input.held_press.borrow_mut().key_changed(None);
        }
    }

    /// Ends every helper.
    pub(super) fn quit(&self) {
        for helper in std::mem::take(&mut *self.helpers.borrow_mut()).into_values() {
            helper.send(&ToHelper::Quit, Vec::new());
            release_helper(&helper);
        }
        self.windows.borrow_mut().clear();
    }

    /// Stop helpers that exited or stalled before saying hello: they have no
    /// port to watch. Only helpers still starting are checked.
    pub(super) fn reap_unconnected(&self) {
        let stalled: Vec<String> = self
            .helpers
            .borrow()
            .iter()
            .filter(|(_, helper)| helper.peer.get().is_none())
            .filter(|(_, helper)| {
                helper.started.elapsed() >= HELLO_WAIT
                    || helper
                        .child
                        .borrow_mut()
                        .as_mut()
                        .is_none_or(|child| !matches!(child.try_wait(), Ok(None)))
            })
            .map(|(group, _)| group.clone())
            .collect();
        for group in stalled {
            if let Some(helper) = self.helpers.borrow_mut().remove(&group)
                && let Some(child) = helper.child.borrow_mut().as_mut()
            {
                let _ = child.kill();
            }
            eprintln!("PORTWYN_APP_HELPER_NO_HELLO:group={group}");
            self.gone(group);
        }
    }

    fn receive(&self, incoming: Incoming) {
        match incoming {
            Incoming::Message {
                body,
                ports,
                reply,
                sender,
            } => {
                let helper = self
                    .helpers
                    .borrow()
                    .values()
                    .find(|helper| helper.pid() == Some(sender.pid()))
                    .cloned();
                let Some(helper) = helper.filter(|_| ports.is_empty()) else {
                    return;
                };
                match serde_json::from_slice::<ToHome>(&body) {
                    Ok(ToHome::Hello { token, pid })
                        if helper.peer.get().is_none()
                            && token == helper.token
                            && pid == sender.pid() =>
                    {
                        self.hello(&helper, sender, reply);
                    }
                    Ok(message) if reply.is_none() && helper.peer.get() == Some(sender) => {
                        self.handle(&helper, message);
                    }
                    _ => {}
                }
            }
            Incoming::PeerDied(sender) => self.helper_died(&sender),
            Incoming::Other => {}
        }
    }

    fn hello(&self, helper: &Helper, sender: AuditToken, reply: Option<Sender>) {
        let Some(reply) = reply else {
            return;
        };
        if let Err(error) = self.service.watch(&reply) {
            eprintln!("app helper {}: {error}", helper.group);
            return;
        }
        eprintln!(
            "PORTWYN_APP_HELPER_CONNECTED:group={},pid={}",
            helper.group,
            sender.pid()
        );
        let link = Arc::new(reply);
        for (_, body, ports) in helper.queued.borrow_mut().drain(..) {
            if let Err(error) = link.send(&body, ports, None) {
                eprintln!("app helper {}: {error}", helper.group);
            }
        }
        *helper.link.borrow_mut() = Some(link);
        helper.peer.set(Some(sender));
    }

    /// A helper exited or crashed. Its windows open again in a new one if
    /// the guest still exports them.
    fn helper_died(&self, sender: &Sender) {
        let group = self
            .helpers
            .borrow()
            .iter()
            .find(|(_, helper)| helper.link.borrow().as_deref() == Some(sender))
            .map(|(group, _)| group.clone());
        let Some(group) = group else {
            return;
        };
        if let Some(helper) = self.helpers.borrow_mut().remove(&group) {
            release_helper(&helper);
        }
        eprintln!("PORTWYN_APP_HELPER_EXITED:group={group}");
        self.gone(group);
    }

    /// Count a lost helper and reopen its windows in a new one.
    fn gone(&self, group: String) {
        // Exiting after its last window is normal, as is the Mac quitting it;
        // with windows left it crashed.
        let crashed = !windows_held()
            && self
                .windows
                .borrow()
                .values()
                .any(|window| window.helper.group() == group);
        if crashed
            && self
                .restarts
                .borrow_mut()
                .crashed(&group, std::time::Instant::now())
        {
            eprintln!("PORTWYN_APP_HELPER_DISABLED:group={group},reason=crashes");
        }
        self.events
            .borrow_mut()
            .push_back(WindowEvent::HelperGone(group));
    }

    #[allow(clippy::too_many_lines)] // One arm per message.
    fn handle(&self, helper: &Rc<Helper>, message: ToHome) {
        let advance = match &message {
            ToHome::Input { input, .. } => presses(input),
            ToHome::Shown { .. } | ToHome::Hello { .. } => false,
            _ => true,
        };
        if advance {
            crate::macos_settings::wake_app_window_timer();
        }
        let window = |id: u32| {
            self.windows
                .borrow()
                .get(&id)
                .filter(|window| Rc::ptr_eq(&window.helper, helper))
                .cloned()
        };
        let mut events = self.events.borrow_mut();
        match message {
            ToHome::Hello { .. } => {}
            ToHome::Input { id, input } => {
                if let Some(window) = window(id) {
                    // Only a window on screen gets input: a missed visibility
                    // change must not keep it paused.
                    set_visible(&window, true);
                    let allowed =
                        self.input.target.borrow().as_deref() == Some(window.input_id.as_str());
                    let now = Instant::now();
                    if !allowed {
                        self.input.held_press.borrow_mut().hold(id, &input, now);
                    }
                    if rearms(
                        allowed,
                        self.input.mac_key.get() == Some(id),
                        presses(&input),
                        self.input.rearmed.get(),
                        now,
                    ) {
                        // The player is using this window but the guest lost
                        // its focus: ask again, and list soon to see it land.
                        self.input.rearmed.set(Some(now));
                        self.input.active_at.set(Some(now));
                        eprintln!("PORTWYN_APP_WINDOW_REARM:stream={id}");
                        events.push_back(WindowEvent::Key(window.input_id.clone()));
                    }
                    drop(events);
                    handle_input(&self.input, &window, input);
                }
            }
            ToHome::Shown { id, pool, surface } => {
                if let Some(window) = window(id).filter(|window| window.pool.get() == pool) {
                    window.shown.set(Some(surface));
                    if window
                        .in_flight
                        .get()
                        .is_some_and(|(sent, _)| sent == surface)
                    {
                        window.in_flight.set(None);
                        if window.waiting.take() {
                            crate::macos_settings::wake_app_window_timer();
                        }
                    }
                    window.presented.set(window.presented.get() + 1);
                    // The layer shows this pool: older ones are let go.
                    let floor = window.helper_floor.replace(pool);
                    if floor < pool
                        && let Ok(mut streams) = home_window_streams().lock()
                    {
                        streams.helper_released(id, helper.serial, floor..pool);
                    }
                }
            }
            ToHome::Installed { id, pool, ok } => {
                if let Some(window) = window(id).filter(|window| window.pool.get() == pool) {
                    window.install_by.set(None);
                    window.installed.set(ok);
                    if !ok {
                        window.install_failed.set(true);
                    }
                }
            }
            ToHome::Closed { id, pool } => {
                if let Ok(mut streams) = home_window_streams().lock() {
                    streams.helper_released(id, helper.serial, 0..pool.saturating_add(1));
                }
            }
            ToHome::Visible { id, visible } => {
                if let Some(window) = window(id) {
                    set_visible(&window, visible);
                }
            }
            ToHome::Key { id } => {
                if let Some(window) = window(id) {
                    if self.input.mac_key.replace(Some(id)) != Some(id) {
                        self.input.dialog_key.set(None);
                        self.input
                            .held_press
                            .borrow_mut()
                            .key_changed(Some((id, Instant::now())));
                        eprintln!("PORTWYN_APP_WINDOW_KEY:stream={id},key=true");
                    }
                    events.push_back(WindowEvent::Key(window.id.clone()));
                }
            }
            ToHome::Resign { id } => {
                if let Some(window) = window(id) {
                    if self.input.mac_key.get() == Some(id) {
                        self.input.mac_key.set(None);
                        self.input.dialog_key.set(None);
                        self.input.held_press.borrow_mut().key_changed(None);
                        eprintln!("PORTWYN_APP_WINDOW_KEY:stream={id},key=false");
                    }
                    events.push_back(WindowEvent::Resign(window.id.clone()));
                }
            }
            ToHome::Close { id } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Close(window.id.clone()));
                }
            }
            ToHome::Dock { id } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Dock(window.id.clone()));
                }
            }
            ToHome::Resized { id, width, height } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Resized(window.id.clone(), width, height));
                }
            }
            ToHome::Minimized { id, minimized } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Minimized(window.id.clone(), minimized));
                }
            }
            ToHome::SystemQuit => {
                eprintln!("PORTWYN_APP_HELPER_SYSTEM_QUIT:group={}", helper.group);
                hold_windows(|hold| hold.helper_left(Instant::now()));
            }
            ToHome::ShowDesktop => events.push_back(WindowEvent::ShowDesktop),
            ToHome::ExitAlways => events.push_back(WindowEvent::ExitAlways),
            ToHome::Dropped {
                id,
                pointer,
                top_left,
            } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::Dropped(window.id.clone(), pointer, top_left));
                }
            }
            ToHome::OpenFiles { id, paths } => {
                if let Some(window) = window(id) {
                    events.push_back(WindowEvent::OpenFiles(window.id.clone(), paths));
                }
            }
        }
    }
}

/// The helper's surface references are gone with it.
fn release_helper(helper: &Helper) {
    helper.queued.borrow_mut().clear();
    if let Ok(mut streams) = home_window_streams().lock() {
        streams.helper_gone(helper.serial);
    }
}

fn flags(bits: u64) -> NSEventModifierFlags {
    NSEventModifierFlags::from_bits_retain(usize::try_from(bits).unwrap_or(0))
}

/// The same input path as Home's own views, fed from a helper's events.
#[allow(clippy::too_many_lines)] // One arm per event kind.
fn handle_input(input: &InputState, window: &WindowLink, event: HelperInput) {
    let allowed = input.target.borrow().as_deref() == Some(window.input_id.as_str());
    match event {
        HelperInput::Key {
            key_code,
            down: true,
            repeat,
            flags: bits,
            characters,
            layout,
        } => {
            if !allowed {
                return;
            }
            let Some(code) = mac_key_to_linux(key_code) else {
                return;
            };
            let action = input.shortcuts.borrow_mut().key_down(
                key_code,
                code,
                flags(bits).contains(NSEventModifierFlags::Command),
                repeat,
            );
            match action {
                ShortcutAction::Forward => {
                    forward_key(
                        input,
                        window,
                        key_code,
                        true,
                        repeat,
                        bits,
                        &characters,
                        &layout,
                    );
                }
                ShortcutAction::Suppress => {
                    if input.held_keys.borrow().contains(&code) {
                        input.send_key(code, 0);
                    }
                }
                ShortcutAction::PressOnce => {
                    let has_control = {
                        let keys = input.held_keys.borrow();
                        keys.contains(&29) || keys.contains(&97)
                    };
                    if !has_control {
                        input.send_key(29, 1);
                    }
                    input.send_key(code, 1);
                    input.send_key(code, 0);
                    if !has_control {
                        input.send_key(29, 0);
                    }
                }
            }
        }
        HelperInput::Key {
            key_code,
            down: false,
            flags: bits,
            characters,
            layout,
            ..
        } => {
            // Always clear the shortcut tracker, even when this window no
            // longer takes input, or the next Command chord is swallowed.
            if !input.shortcuts.borrow_mut().key_up(key_code) && allowed {
                forward_key(
                    input,
                    window,
                    key_code,
                    false,
                    false,
                    bits,
                    &characters,
                    &layout,
                );
            }
        }
        HelperInput::Flags {
            key_code,
            flags: bits,
        } => {
            if allowed {
                sync_caps_lock(input, flags(bits));
                if let Some((code, mask)) = mac_modifier_to_linux(key_code) {
                    input.send_key(code, i8::from(modifier_down(code, mask, flags(bits))));
                }
            }
        }
        HelperInput::Button {
            button,
            pressed,
            x,
            y,
            click_count,
        } => {
            super::super::trace_input(&format!(
                "app window {} button {button} pressed={pressed} allowed={allowed}",
                window.id
            ));
            if button >= POINTER_BUTTON_COUNT || !allowed {
                return;
            }
            let was_held = input.held_buttons.borrow().contains(&button);
            if !forward_absolute(input, window, x, y, was_held) {
                return;
            }
            if pressed {
                if button == 0 {
                    for _ in 0..missing_presses_for(click_count) {
                        input.send(&InputEvent::PointerButton {
                            button,
                            pressed: true,
                        });
                        input.send(&InputEvent::PointerButton {
                            button,
                            pressed: false,
                        });
                    }
                }
                input.held_buttons.borrow_mut().insert(button);
                input.intend(window);
            } else {
                input.held_buttons.borrow_mut().remove(&button);
            }
            input.send(&InputEvent::PointerButton { button, pressed });
        }
        HelperInput::Motion { x, y } => {
            if allowed {
                let dragging = !input.held_buttons.borrow().is_empty();
                forward_absolute(input, window, x, y, dragging);
            }
        }
        HelperInput::Scroll {
            x,
            y,
            dx,
            dy,
            precise,
        } => {
            if !allowed || !forward_absolute(input, window, x, y, false) {
                return;
            }
            let scale = if precise { 12.0 } else { 1.0 };
            let value = input.wheel.borrow_mut().push(dy / scale);
            let horizontal = input.horizontal_wheel.borrow_mut().push(-dx / scale);
            if value != 0 || horizontal != 0 {
                input.send(&InputEvent::PointerWheel { value, horizontal });
            }
        }
        HelperInput::Release => input.release_held(),
    }
}

fn sync_caps_lock(input: &InputState, flags: NSEventModifierFlags) {
    for event in caps_lock_events(flags) {
        input.send(&event);
    }
}

#[allow(clippy::too_many_arguments)]
fn forward_key(
    input: &InputState,
    window: &WindowLink,
    key_code: u16,
    down: bool,
    repeat: bool,
    bits: u64,
    characters: &str,
    layout: &str,
) {
    let Some(code) = mac_key_to_linux(key_code) else {
        return;
    };
    let held = input.held_keys.borrow().contains(&code);
    let value = if let Some(value) = portwyn_app::guest_input::held_key_value(held, down, repeat) {
        value
    } else {
        if !down {
            return;
        }
        match route_key_for(key_code, characters, layout, flags(bits)) {
            KeyRoute::Physical => 1,
            KeyRoute::Text(keys) => {
                let held = input.held_keys.borrow().clone();
                type_text(&keys, &held, |code, value| {
                    input.send(&InputEvent::Key { code, value });
                });
                return;
            }
            KeyRoute::Unsupported => return,
        }
    };
    let modifiers = flags(bits);
    sync_caps_lock(input, modifiers);
    // Ordinary keys can also open a game's dialog. Never spend them on a
    // new top-level window, even in the same app.
    if matches!(code, 1 | 28 | 68)
        || modifiers.intersects(NSEventModifierFlags::Option | NSEventModifierFlags::Control)
    {
        input.intend(window);
    } else if down && !repeat && input.mac_key.get() == Some(window.key) {
        input.dialog_key.set(Some((window.key, Instant::now())));
    }
    let changes = modifier_changes(modifiers, &input.held_keys.borrow());
    for (modifier, value) in changes {
        input.send_key(modifier, value);
    }
    input.send_key(code, value);
}

/// How often input may ask the guest for focus again.
const REARM_WAIT: Duration = Duration::from_millis(500);

/// Input the guest won't take, from the Mac key window or a click, asks
/// for focus again: the guest dropped it (e.g. after a restore) while the
/// Mac window stayed key, so no new key change would ever come.
fn rearms(
    allowed: bool,
    mac_key: bool,
    pressed: bool,
    last: Option<Instant>,
    now: Instant,
) -> bool {
    !allowed
        && (mac_key || pressed)
        && last.is_none_or(|at| now.saturating_duration_since(at) >= REARM_WAIT)
}

fn presses(input: &HelperInput) -> bool {
    matches!(
        input,
        HelperInput::Button { pressed: true, .. } | HelperInput::Key { down: true, .. }
    )
}

/// How long a press waits for the guest's focus before it is dropped.
const HELD_PRESS_WAIT: Duration = Duration::from_millis(500);

/// One press, and its release, made while the guest's focus was
/// asked for again; sent once the focus is confirmed. Moves aren't kept.
#[derive(Default)]
pub(super) struct HeldPress {
    press: Option<(u32, Instant, HelperInput, Option<HelperInput>)>,
    new_key_window: Option<(u32, Instant)>,
}

impl HeldPress {
    fn key_changed(&mut self, window: Option<(u32, Instant)>) {
        self.new_key_window = window;
        if matches!(self.press, Some((_, _, HelperInput::Key { .. }, _))) {
            self.press = None;
        }
    }

    pub(super) fn hold(&mut self, key: u32, input: &HelperInput, now: Instant) {
        match *input {
            HelperInput::Button { pressed: true, .. } => {
                self.press = Some((key, now, input.clone(), None));
            }
            // A fast Return can reach a new key window before the guest
            // acknowledges activation. Never replay a shortcut or a repeat.
            HelperInput::Key {
                down: true,
                repeat: false,
                flags: bits,
                ..
            } if self.press.is_none()
                && !flags(bits).intersects(
                    NSEventModifierFlags::Option
                        | NSEventModifierFlags::Control
                        | NSEventModifierFlags::Command
                        | NSEventModifierFlags::Shift,
                ) =>
            {
                if let Some((id, at)) = self.new_key_window.take()
                    && id == key
                    && now.saturating_duration_since(at) < HELD_PRESS_WAIT
                {
                    self.press = Some((key, at, input.clone(), None));
                }
            }
            HelperInput::Key {
                down: false,
                key_code,
                ..
            } => {
                if let Some((
                    held,
                    _,
                    HelperInput::Key {
                        key_code: pressed, ..
                    },
                    release,
                )) = &mut self.press
                    && *held == key
                    && *pressed == key_code
                    && release.is_none()
                {
                    *release = Some(input.clone());
                }
            }
            HelperInput::Release => self.key_changed(None),
            HelperInput::Button {
                pressed: false,
                button,
                ..
            } => {
                if let Some((
                    held,
                    _,
                    HelperInput::Button {
                        button: pressed, ..
                    },
                    release,
                )) = &mut self.press
                    && *held == key
                    && *pressed == button
                    && release.is_none()
                {
                    *release = Some(input.clone());
                }
            }
            _ => {}
        }
    }

    /// The held press's events once `focused` says its window has the
    /// guest's focus; a stale one is dropped.
    pub(super) fn take(
        &mut self,
        now: Instant,
        focused: impl FnOnce(u32) -> bool,
    ) -> Option<[Option<HelperInput>; 2]> {
        let (key, at, ..) = self.press.as_ref()?;
        if now.saturating_duration_since(*at) >= HELD_PRESS_WAIT {
            self.press = None;
            return None;
        }
        if !focused(*key) {
            return None;
        }
        let (_, _, press, release) = self.press.take()?;
        Some([Some(press), release])
    }

    pub(super) fn clear(&mut self) {
        self.press = None;
        self.new_key_window = None;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.press.is_none()
    }
}

/// Input replayed by Home, as if the helper had just sent it.
pub(super) fn forward(input: &InputState, window: &WindowLink, event: HelperInput) {
    handle_input(input, window, event);
}

/// Copies follow visibility; input never does.
fn set_visible(window: &WindowLink, visible: bool) {
    if window.visible.replace(visible) == visible {
        return;
    }
    eprintln!(
        "PORTWYN_APP_WINDOW_VISIBLE:stream={},visible={visible}",
        window.key
    );
    if visible {
        window.refresh.set(true);
    }
    // A hidden window's slots stay busy, so the VMM stops copying into them.
    if let Ok(mut streams) = home_window_streams().lock() {
        streams.set_paused(window.key, window.pool.get(), !visible);
    }
}

fn forward_absolute(
    input: &InputState,
    window: &WindowLink,
    x: f64,
    y: f64,
    dragging: bool,
) -> bool {
    let Some((x, y)) = window.viewport.get().absolute(x, y, dragging) else {
        return false;
    };
    input.send(&InputEvent::PointerAbsolute { x, y });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use portwyn_app::app_window_handoff::WindowFocus;
    use portwyn_protocol::{
        APP_WINDOW_CONTROL_VERSION, AppWindowActivation, AppWindowControls, AppWindowState,
        GuestWindow, WindowReport, WindowRequest,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn the_macs_quit_is_not_a_crash() {
        let helper = Rc::new(Helper {
            group: "game".to_owned(),
            serial: 1,
            token: String::new(),
            started: Instant::now(),
            child: RefCell::default(),
            peer: Cell::default(),
            link: RefCell::default(),
            queued: RefCell::default(),
        });
        let window = WindowLink::new(1, "w".into(), "w".into(), Rc::clone(&helper), 1);
        let hub = Hub {
            name: String::new(),
            service: Arc::new(Receiver::new().unwrap()),
            helpers: RefCell::default(),
            windows: RefCell::new(BTreeMap::from([(1, Rc::new(window))])),
            input: Rc::default(),
            events: Rc::default(),
            serial: Cell::default(),
            identities: RefCell::default(),
            restarts: RefCell::default(),
            starts: RefCell::default(),
        };
        let leave = || (0..=RESTARTS).for_each(|_| hub.gone("game".to_owned()));
        assert!(!windows_held());
        hub.handle(&helper, ToHome::SystemQuit);
        assert!(windows_held());
        leave();
        assert!(!hub.disabled("game"));
        hold_windows(WindowHold::ended);
        assert!(!windows_held());
        leave();
        assert!(hub.disabled("game"));
    }

    /// Home's input gate for one popped-out window, as the hub and `sync`
    /// drive it: key changes, guest reports and input from the helper.
    struct InputRig {
        focus: WindowFocus,
        controls: AppWindowControls,
        mac_key: bool,
        rearmed: Option<Instant>,
        start: Instant,
        forwarded: u32,
        requests: u32,
        /// Last activation request, answered by the next report.
        pending: Option<u64>,
    }

    impl InputRig {
        fn new() -> Self {
            Self {
                focus: WindowFocus::default(),
                controls: AppWindowControls {
                    version: APP_WINDOW_CONTROL_VERSION,
                    activation_supported: true,
                    dock_focus: None,
                    windows: ["steam", "other"]
                        .into_iter()
                        .map(|id| AppWindowState {
                            id: id.to_owned(),
                            minimized: false,
                            maximized: false,
                            capture_id: None,
                            parent_id: None,
                            moving: None,
                        })
                        .collect(),
                    stream_version: None,
                    streams: Vec::new(),
                    resize_supported: false,
                    drag_supported: false,
                    policy_supported: false,
                    occlusion_supported: false,
                    apps: Vec::new(),
                },
                mac_key: false,
                rearmed: None,
                start: Instant::now(),
                forwarded: 0,
                requests: 0,
                pending: None,
            }
        }

        fn ask(&mut self) {
            if let Some(WindowRequest::AppWindowActivate { request_id, .. }) =
                self.focus.key_changed(Some("steam"), Some(&self.controls))
            {
                self.requests += 1;
                self.pending = Some(request_id);
            }
        }

        fn key(&mut self, key: bool) {
            self.mac_key = key;
            if key {
                self.ask();
            } else {
                self.focus.key_changed(None, None);
            }
        }

        /// A guest report with `active` focused, answering the last request.
        fn report(&mut self, active: &str) {
            let report = WindowReport {
                app_window_controls: Some(self.controls.clone()),
                windows: vec![GuestWindow {
                    id: active.to_owned(),
                    title: String::new(),
                    app_id: String::new(),
                    active: true,
                    fullscreen: None,
                    absolute_pointer: false,
                    can_terminate: false,
                }],
                app_window_activation: self.pending.map(|request_id| AppWindowActivation {
                    id: "steam".to_owned(),
                    request_id,
                    active: active == "steam",
                }),
                ..WindowReport::default()
            };
            self.focus.observe_guest_report(&report);
        }

        fn pointer(&mut self, ms: u64, pressed: bool) {
            let now = self.start + Duration::from_millis(ms);
            let allowed = self.focus.input_target() == Some("steam");
            if rearms(allowed, self.mac_key, pressed, self.rearmed, now) {
                self.rearmed = Some(now);
                self.ask();
            }
            if allowed {
                self.forwarded += 1;
            }
        }
    }

    #[test]
    fn input_after_minimize_and_restore_reaches_the_guest() {
        let mut rig = InputRig::new();
        rig.key(true);
        rig.report("steam");
        for ms in 0..5 {
            rig.pointer(ms, false);
        }
        assert_eq!(rig.forwarded, 5);
        // Yellow button: the window resigns key; hidden windows aren't
        // copied, which input never looks at.
        rig.key(false);
        rig.report("other");
        // Restored and key again; the guest focuses it.
        rig.key(true);
        rig.report("steam");
        rig.pointer(4000, false);
        assert_eq!(rig.forwarded, 6);
        // The guest drops focus a moment later while the Mac window stays
        // key: the next move asks again, once, and input flows after it.
        rig.report("other");
        rig.pointer(4100, false);
        rig.pointer(4150, false);
        assert_eq!((rig.forwarded, rig.requests), (6, 3));
        rig.report("steam");
        for ms in 4200..4210 {
            rig.pointer(ms, ms == 4205);
        }
        assert_eq!((rig.forwarded, rig.requests), (16, 3));
    }

    #[test]
    fn the_click_that_asks_for_focus_is_sent_once_focus_lands() {
        let button = |pressed| HelperInput::Button {
            button: 0,
            pressed,
            x: 10.0,
            y: 20.0,
            click_count: 1,
        };
        let now = Instant::now();
        let soon = now + Duration::from_millis(200);
        let mut held = HeldPress::default();
        held.hold(3, &HelperInput::Motion { x: 1.0, y: 1.0 }, now);
        assert!(held.is_empty());
        held.hold(3, &button(true), now);
        held.hold(3, &button(false), now);
        // Another window has the guest's focus: kept, not sent.
        assert_eq!(held.take(soon, |key| key == 4), None);
        assert_eq!(
            held.take(soon, |key| key == 3),
            Some([Some(button(true)), Some(button(false))])
        );
        assert!(held.is_empty());
        // Released after focus landed: only the press is held back.
        held.hold(3, &button(true), now);
        assert_eq!(held.take(soon, |_| true), Some([Some(button(true)), None]));
        // Too late: dropped.
        held.hold(3, &button(true), now);
        assert_eq!(held.take(now + HELD_PRESS_WAIT, |_| true), None);
        assert!(held.is_empty());
    }

    #[test]
    fn quick_keys_wait_only_for_the_new_key_window() {
        let key = |down, repeat, flags| HelperInput::Key {
            key_code: 36,
            down,
            repeat,
            flags,
            characters: "\r".into(),
            layout: "\r".into(),
        };
        let now = Instant::now();
        let mut pending = HeldPress::default();
        let down = key(true, false, 0);
        let up = key(false, false, 0);
        pending.hold(8, &down, now);
        assert!(pending.is_empty());
        pending.key_changed(Some((8, now)));
        pending.hold(8, &key(true, true, 0), now);
        pending.hold(
            8,
            &key(true, false, NSEventModifierFlags::Command.bits() as u64),
            now,
        );
        assert!(pending.is_empty());
        pending.hold(8, &down, now);
        pending.hold(8, &up, now);
        assert!(pending.take(now, |id| id == 7).is_none());
        assert_eq!(
            pending.take(now, |id| id == 8),
            Some([Some(down.clone()), Some(up.clone())])
        );
        assert!(pending.take(now, |_| true).is_none());
        pending.key_changed(Some((8, now)));
        pending.hold(8, &down, now);
        pending.key_changed(None);
        assert!(pending.take(now, |_| true).is_none());
        pending.key_changed(Some((8, now)));
        pending.hold(8, &down, now);
        assert!(pending.take(now + HELD_PRESS_WAIT, |_| true).is_none());
    }

    #[test]
    fn only_the_key_window_or_a_click_asks_for_focus_and_not_too_often() {
        let now = Instant::now();
        let later = now + REARM_WAIT;
        // Hovering a window that isn't key doesn't take the guest's focus.
        assert!(!rearms(false, false, false, None, now));
        assert!(rearms(false, false, true, None, now));
        assert!(rearms(false, true, false, None, now));
        assert!(!rearms(true, true, true, None, now));
        assert!(!rearms(false, true, true, Some(now), now));
        assert!(rearms(false, true, false, Some(now), later));
    }

    #[test]
    fn three_crashes_a_minute_are_restarted_the_fourth_disables() {
        let mut limit = RestartLimit::default();
        let start = Instant::now();
        for second in [0, 10, 20] {
            assert!(!limit.crashed("foot", start + Duration::from_secs(second)));
        }
        assert!(!limit.disabled("foot"));
        assert!(limit.crashed("foot", start + Duration::from_secs(30)));
        assert!(limit.disabled("foot"));
        // Reported once.
        assert!(!limit.crashed("foot", start + Duration::from_secs(31)));
        assert!(!limit.disable("foot"));
        assert!(!limit.disabled("notepad"));
    }

    #[test]
    fn app_identities_stay_bounded_and_keep_running_apps() {
        let mut identities = Identities::default();
        let icon = || Some(vec![0; portwyn_protocol::MAX_APP_ICON_BYTES]);
        identities.note([("foot", "Foot", icon())], |_| false);
        identities.note([("steam", "Steam", icon())], |_| false);
        for batch in 0..20 {
            let ids: Vec<String> = (0..10).map(|n| format!("app{batch}-{n}")).collect();
            identities.note(ids.iter().map(|id| (id.as_str(), "App", icon())), |group| {
                group == "foot"
            });
            assert!(identities.map.len() <= MAX_IDENTITIES);
            assert!(identities.icon_bytes <= MAX_IDENTITY_ICON_BYTES);
            // The latest report's apps are all kept.
            assert!(ids.iter().all(|id| identities.get(id).is_some()));
        }
        assert!(identities.get("foot").is_some_and(|app| app.icon.is_some()));
        assert!(identities.get("steam").is_none());
        let total: usize = identities
            .map
            .values()
            .map(|app| app.icon.as_ref().map_or(0, Vec::len))
            .sum();
        assert_eq!(total, identities.icon_bytes);
        // A later report without an icon keeps the stored one.
        identities.note([("foot", "Foot Terminal", None)], |_| false);
        let foot = identities.get("foot").unwrap();
        assert_eq!(foot.name, "Foot Terminal");
        assert!(foot.icon.is_some());
    }

    #[test]
    fn helper_starts_are_capped_per_minute() {
        let mut limit = StartLimit::default();
        let start = Instant::now();
        for _ in 0..STARTS {
            assert!(limit.allow(start));
        }
        assert!(!limit.allow(start + Duration::from_secs(59)));
        assert!(limit.allow(start + START_WINDOW));
    }

    #[test]
    fn crashes_older_than_a_minute_are_forgotten() {
        let mut limit = RestartLimit::default();
        let start = Instant::now();
        for second in [0, 30, 61, 95, 125] {
            assert!(!limit.crashed("foot", start + Duration::from_secs(second)));
        }
        assert!(!limit.disabled("foot"));
    }
}
