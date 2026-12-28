//! One guest app as a Mac app: its own Dock icon, Cmd-Tab entry and
//! windows. Home sends the windows and their frames over Mach; this process
//! shows them and sends input and window actions back. It draws only when a
//! frame arrives and exits with its last window or with Home.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    helper::run();
}

#[cfg(target_os = "macos")]
#[path = "../app_window_chrome.rs"]
mod chrome;

#[cfg(target_os = "macos")]
mod helper {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
        NSApplicationTerminateReply, NSAutoresizingMaskOptions, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSPasteboard,
        NSPasteboardTypeFileURL, NSView, NSWindow, NSWindowDelegate, NSWindowOcclusionState,
        NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace, NSWorkspaceWillPowerOffNotification,
    };
    use objc2_foundation::{
        NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
        NSURL,
    };
    use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResize};
    use portwyn_app::system_quit::{self, HelperQuit, QuitReason};
    use portwyn_app::window_ipc::{
        HelperInput, Incoming, Receiver, Sender, ToHelper, ToHome, WindowKind, listen, on_main,
        surface_from_port,
    };

    use super::chrome;

    /// A last window may be replaced at once (a splash, a reopened dialog).
    const EXIT_GRACE: Duration = Duration::from_secs(2);

    static HOME: OnceLock<Sender> = OnceLock::new();
    /// Home's process, from its bootstrap name `app.portwyn.vm.windows.<pid>`.
    static HOME_PID: OnceLock<i32> = OnceLock::new();

    /// Bring Home forward: macOS honours an app's own activation only when
    /// the app in use yields to it, so yield and, while this app is in use,
    /// activate Home from here. Home's own request then can't lose to
    /// the app macOS would pick once this window closes.
    fn yield_to_home(mtm: MainThreadMarker) {
        if let Some(home) = HOME_PID.get().and_then(|pid| {
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(*pid)
        }) {
            let app = NSApplication::sharedApplication(mtm);
            app.yieldActivationToApplication(&home);
            if app.isActive() {
                home.activateFromApplication_options(
                    &objc2_app_kit::NSRunningApplication::currentApplication(),
                    objc2_app_kit::NSApplicationActivationOptions::empty(),
                );
            }
        }
    }

    /// This app or Home is the app in use now.
    fn portwyn_in_use(app: &NSApplication) -> bool {
        app.isActive()
            || HOME_PID.get().is_some_and(|home| {
                objc2_app_kit::NSWorkspace::sharedWorkspace()
                    .frontmostApplication()
                    .is_some_and(|front| front.processIdentifier() == *home)
            })
    }

    /// Bring another Portwyn app forward. Works only while this one is in use.
    fn activate_app(pid: u32) {
        let target = i32::try_from(pid)
            .ok()
            .and_then(objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier);
        if let Some(target) = target {
            let current = objc2_app_kit::NSRunningApplication::currentApplication();
            target.activateFromApplication_options(
                &current,
                objc2_app_kit::NSApplicationActivationOptions::empty(),
            );
        }
    }

    /// Developer switch: a drop over the Portwyn window docks the window.
    fn drop_docks() -> bool {
        portwyn_host_tools::env::developer_var("PORTWYN_APP_WINDOW_DRAG_OUT")
            .is_some_and(|value| value == "1")
    }

    fn send(message: &ToHome) {
        if let Some(home) = HOME.get()
            && let Err(error) = home.send_message(message, Vec::new(), None)
        {
            eprintln!("portwyn-app-helper: {error}");
        }
    }

    struct Surface(NonNull<c_void>);

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0.as_ptr()) };
        }
    }

    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    struct HelperWindow {
        kind: WindowKind,
        window: Retained<NSWindow>,
        layer: Retained<CALayer>,
        _view: Retained<GuestView>,
        delegate: Retained<WindowDelegate>,
        title: Option<Retained<objc2_app_kit::NSTextField>>,
        surfaces: Vec<Surface>,
        /// Home's number for `surfaces`; frames of other pools are late.
        pool: u64,
        /// Parent and popup offset, applied when first shown.
        attach: Option<(u32, Option<(f64, f64)>)>,
        attached: bool,
        /// Home asked to bring the app forward if the first frame shows
        /// before then.
        activate_until: Option<f64>,
        /// Last visibility told to Home.
        visible: bool,
        /// Guest size that arrived while minimized, applied on restore.
        restore_size: Option<(f64, f64)>,
        /// Ordered in once; `isVisible` is also false while minimized.
        shown: bool,
    }

    impl HelperWindow {
        fn guest_rect(&self) -> NSRect {
            if self.kind == WindowKind::Popup {
                self.window.frame()
            } else {
                chrome::guest_rect(&self.window)
            }
        }

        fn frame_for_guest(&self, guest: NSRect) -> NSRect {
            if self.kind == WindowKind::Popup {
                guest
            } else {
                chrome::frame_for_guest(guest)
            }
        }
    }

    #[derive(Default)]
    struct State {
        windows: BTreeMap<u32, HelperWindow>,
        /// Bumped whenever a window opens, so a pending exit sees it.
        opened: Cell<u64>,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::default();
        /// When macOS last announced a restart, shutdown or logout.
        static POWER_OFF_AT: Cell<Option<Instant>> = const { Cell::new(None) };
        static EXIT_ALWAYS: RefCell<Option<Retained<NSMenuItem>>> = const { RefCell::new(None) };
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let mut args = std::env::args().skip(1);
        let (mut host, mut token) = (None, None);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--host" => host = args.next(),
                "--token" => token = args.next(),
                _ => {}
            }
        }
        let (Some(host), Some(token)) = (host, token) else {
            eprintln!("portwyn-app-helper: Portwyn starts this app");
            std::process::exit(64);
        };
        let home_pid = rustix::process::Pid::as_raw(rustix::process::getppid());
        let _ = HOME_PID.set(home_pid);
        let home = match Sender::look_up(&host) {
            Ok(home) => home,
            Err(error) => {
                eprintln!("portwyn-app-helper: {error}");
                std::process::exit(69);
            }
        };
        let receiver = Arc::new(Receiver::new().expect("Mach port"));
        if let Err(error) = receiver.watch(&home) {
            eprintln!("portwyn-app-helper: Portwyn is gone: {error}");
            std::process::exit(0);
        }
        let hello = ToHome::Hello {
            token,
            pid: std::process::id(),
        };
        let body = serde_json::to_vec(&hello).expect("hello");
        if let Err(error) = home.send(&body, Vec::new(), Some(&receiver)) {
            eprintln!("portwyn-app-helper: {error}");
            std::process::exit(69);
        }
        let _ = HOME.set(home);
        let mut home_sender = None;
        listen(
            Arc::clone(&receiver),
            "portwyn-app-helper",
            move |incoming| match incoming {
                Incoming::Message {
                    body,
                    ports,
                    sender,
                    reply: None,
                } if u32::try_from(home_pid) == Ok(sender.pid())
                    && home_sender.is_none_or(|expected| expected == sender) =>
                {
                    home_sender = Some(sender);
                    match serde_json::from_slice::<ToHelper>(&body) {
                        Ok(message) => on_main(move || handle(message, ports)),
                        Err(error) => eprintln!("portwyn-app-helper: bad message: {error}"),
                    }
                    true
                }
                // Home quit or crashed.
                Incoming::PeerDied(peer) if HOME.get() == Some(&peer) => std::process::exit(0),
                _ => true,
            },
        )
        .expect("listener thread");

        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        objc2_app_kit::NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
        let delegate = AppDelegate::new(mtm);
        app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // SAFETY: the delegate lives as long as the app and implements the
        // selector.
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .addObserver_selector_name_object(
                    &delegate,
                    sel!(workspaceWillPowerOff:),
                    Some(NSWorkspaceWillPowerOffNotification),
                    None,
                );
        }
        app.setMainMenu(Some(&main_menu(mtm)));
        app.run();
    }

    fn item(
        mtm: MainThreadMarker,
        title: &str,
        action: Option<Sel>,
        key: &str,
    ) -> Retained<NSMenuItem> {
        unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                action,
                &NSString::from_str(key),
            )
        }
    }

    /// The guest app's name from its bundle, as the menu bar shows it.
    fn app_name() -> String {
        objc2_foundation::NSBundle::mainBundle()
            .objectForInfoDictionaryKey(&NSString::from_str("CFBundleName"))
            .and_then(|name| name.downcast::<NSString>().ok())
            .map_or_else(
                || {
                    objc2_foundation::NSProcessInfo::processInfo()
                        .processName()
                        .to_string()
                },
                |name| name.to_string(),
            )
    }

    /// Untitled guest windows, such as Wine message boxes, show the app's
    /// name.
    fn shown_title(title: &str) -> String {
        if title.trim().is_empty() {
            app_name()
        } else {
            title.to_owned()
        }
    }

    fn main_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
        let name = app_name();
        let menu = NSMenu::new(mtm);
        let app_item = item(mtm, &name, None, "");
        let app_menu = NSMenu::new(mtm);
        app_menu.addItem(&item(mtm, &format!("Hide {name}"), Some(sel!(hide:)), "h"));
        let others = item(mtm, "Hide Others", Some(sel!(hideOtherApplications:)), "h");
        others.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Command | NSEventModifierFlags::Option,
        );
        app_menu.addItem(&others);
        app_menu.addItem(&item(
            mtm,
            "Show All",
            Some(sel!(unhideAllApplications:)),
            "",
        ));
        app_menu.addItem(&NSMenuItem::separatorItem(mtm));
        app_menu.addItem(&item(
            mtm,
            &format!("Quit {name}"),
            Some(sel!(terminate:)),
            "q",
        ));
        app_item.setSubmenu(Some(&app_menu));
        menu.addItem(&app_item);

        let window_item = item(mtm, "Window", None, "");
        let window_menu = NSMenu::new(mtm);
        window_menu.setTitle(&NSString::from_str("Window"));
        window_menu.addItem(&item(mtm, "Close", Some(sel!(performClose:)), "w"));
        window_menu.addItem(&item(mtm, "Minimize", Some(sel!(performMiniaturize:)), "m"));
        window_menu.addItem(&item(mtm, "Zoom", Some(sel!(zoom:)), ""));
        let full_screen = item(mtm, "Enter Full Screen", Some(sel!(toggleFullScreen:)), "f");
        full_screen.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Control | NSEventModifierFlags::Command,
        );
        window_menu.addItem(&full_screen);
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        let pop_back = item(
            mtm,
            chrome::POP_BACK_TITLE,
            Some(sel!(moveToPortwynWindow:)),
            "o",
        );
        pop_back.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Control | NSEventModifierFlags::Command,
        );
        window_menu.addItem(&pop_back);
        window_menu.addItem(&item(
            mtm,
            "Show Portwyn Desktop",
            Some(sel!(showPortwynDesktop:)),
            "",
        ));
        let exit = item(mtm, "Exit Always on Mac", Some(sel!(exitAlwaysOnMac:)), "c");
        exit.setKeyEquivalentModifierMask(
            NSEventModifierFlags::Control | NSEventModifierFlags::Command,
        );
        exit.setHidden(true);
        window_menu.addItem(&exit);
        EXIT_ALWAYS.with(|item| *item.borrow_mut() = Some(exit));
        window_menu.addItem(&NSMenuItem::separatorItem(mtm));
        window_menu.addItem(&item(
            mtm,
            "Bring All to Front",
            Some(sel!(arrangeInFront:)),
            "",
        ));
        window_item.setSubmenu(Some(&window_menu));
        menu.addItem(&window_item);
        NSApplication::sharedApplication(mtm).setWindowsMenu(Some(&window_menu));
        menu
    }

    /// The whole pool or nothing: a missing surface would shift indices.
    fn surfaces(ports: Vec<Sender>) -> Option<Vec<Surface>> {
        if ports.len() != portwyn_app::window_ipc::DISPLAY_SURFACES {
            return None;
        }
        ports
            .into_iter()
            .map(|port| surface_from_port(port).map(Surface))
            .collect()
    }

    /// Tell Home when a window is minimized or fully covered, or shows
    /// again. Windows not yet ordered in count as visible.
    ///
    /// Delegate calls can arrive while `STATE` is borrowed; the check then
    /// runs once the borrow ends, so a restore is never lost.
    fn report_visibility(id: u32, known: Option<bool>) {
        let changed = STATE.with(|state| {
            let Ok(mut state) = state.try_borrow_mut() else {
                return Err(());
            };
            let Some(window) = state.windows.get_mut(&id) else {
                return Ok(None);
            };
            // The very first copy orders the window in. Once shown,
            // isVisible can become false again when the app is hidden.
            let visible = !window.shown
                || (!NSApplication::sharedApplication(window.window.mtm()).isHidden()
                    && known.unwrap_or_else(|| {
                        window.window.isVisible()
                            && !window.window.isMiniaturized()
                            && window
                                .window
                                .occlusionState()
                                .contains(NSWindowOcclusionState::Visible)
                    }));
            Ok((window.visible != visible).then(|| {
                window.visible = visible;
                visible
            }))
        });
        match changed {
            Ok(Some(visible)) => send(&ToHome::Visible { id, visible }),
            Ok(None) => {}
            Err(()) => on_main(move || report_visibility(id, known)),
        }
    }

    // Hiding the whole app need not change any window's miniaturized
    // state. Recheck after AppKit finishes ordering its windows.
    fn refresh_visibility() {
        let ids = STATE.with(|state| state.borrow().windows.keys().copied().collect::<Vec<_>>());
        for id in ids {
            report_visibility(id, None);
        }
    }

    /// Home maps clicks by the size it was last told: apply what the guest
    /// asked for while minimized, then tell Home the size shown.
    fn restored(id: u32) {
        let pending = STATE.with(|state| {
            let mut state = state.borrow_mut();
            state
                .windows
                .get_mut(&id)
                .map(|window| window.restore_size.take())
        });
        let Some(size) = pending else {
            return;
        };
        if let Some((width, height)) = size {
            resize_to_guest(id, width, height);
        }
        let Some(guest) = STATE.with(|state| {
            state
                .borrow()
                .windows
                .get(&id)
                .map(HelperWindow::guest_rect)
        }) else {
            return;
        };
        send(&ToHome::Resized {
            id,
            width: guest.size.width,
            height: guest.size.height,
        });
    }

    #[allow(clippy::too_many_lines)] // One arm per message.
    fn handle(message: ToHelper, ports: Vec<Sender>) {
        let mtm = MainThreadMarker::new().expect("main thread");
        match message {
            ToHelper::Open {
                id,
                title,
                kind,
                width,
                height,
                top_left,
                scale,
                activate_until,
                pool,
            } => {
                let Some(surfaces) = surfaces(ports) else {
                    send(&ToHome::Installed {
                        id,
                        pool,
                        ok: false,
                    });
                    return;
                };
                let window = open(
                    mtm,
                    id,
                    &title,
                    kind,
                    NSSize::new(width, height),
                    top_left,
                    scale,
                    surfaces,
                );
                insert_window(
                    id,
                    HelperWindow {
                        pool,
                        activate_until,
                        ..window
                    },
                );
                send(&ToHome::Installed { id, pool, ok: true });
            }
            // The layer keeps the last frame until the new pool has one.
            ToHelper::Surfaces { id, pool } => {
                let surfaces = surfaces(ports);
                let ok = surfaces.is_some();
                with_window(id, |window| {
                    if let Some(surfaces) = surfaces {
                        window.surfaces = surfaces;
                        window.pool = pool;
                    }
                });
                send(&ToHome::Installed { id, pool, ok });
            }
            ToHelper::Show { id, pool, surface } => show(mtm, id, pool, surface),
            ToHelper::Title { id, title } => with_window(id, |window| {
                let title = NSString::from_str(&shown_title(&title));
                window.window.setTitle(&title);
                if let Some(label) = &window.title {
                    label.setStringValue(&title);
                }
            }),
            ToHelper::Size { id, width, height } => resize_to_guest(id, width, height),
            ToHelper::Place { id, x, y } => with_window(id, |window| {
                let size = window.guest_rect().size;
                let guest = NSRect::new(NSPoint::new(x, y - size.height), size);
                window
                    .window
                    .setFrameOrigin(window.frame_for_guest(guest).origin);
            }),
            ToHelper::Mode { always } => EXIT_ALWAYS.with(|item| {
                if let Some(item) = item.borrow().as_ref() {
                    item.setHidden(!always);
                }
            }),
            ToHelper::Notify {
                identifier,
                title,
                body,
            } => portwyn_app::mac_notifications::post(mtm, &identifier, &title, &body),
            ToHelper::Activate { id } => with_window(id, |window| {
                window.window.makeKeyAndOrderFront(None);
                NSApplication::sharedApplication(mtm).activate();
            }),
            ToHelper::FocusDialog { id, until } => with_window(id, |window| {
                if window.kind == WindowKind::Dialog
                    && window.window.isVisible()
                    && window
                        .window
                        .parentWindow()
                        .is_some_and(|owner| owner.isKeyWindow())
                    && NSApplication::sharedApplication(mtm).isActive()
                    && objc2_quartz_core::CACurrentMediaTime() < until
                {
                    window.window.makeKeyAndOrderFront(None);
                }
            }),
            ToHelper::ActivateApp { pid } => activate_app(pid),
            ToHelper::Attach { id, parent, offset } => attach(id, parent, offset),
            // Outside the `STATE` borrow: AppKit may call the delegate.
            ToHelper::Minimize { id, minimized } => {
                let window = STATE.with(|state| {
                    state
                        .borrow()
                        .windows
                        .get(&id)
                        .map(|window| (window.window.clone(), window.delegate.clone()))
                });
                // Once per change, never while one is under way: asking
                // again mid-animation sends the window back.
                if let Some((window, delegate)) = window
                    && delegate.ivars().minimized.get() != minimized
                    && delegate.ivars().requested.get().is_none()
                {
                    delegate.ivars().requested.set(Some(minimized));
                    if minimized {
                        window.miniaturize(None);
                    } else {
                        window.deminiaturize(None);
                    }
                }
            }
            ToHelper::Close { id, pool } => {
                let window = STATE.with(|state| state.borrow_mut().windows.remove(&id));
                if let Some(window) = window {
                    close_window(&window);
                }
                // Its surfaces are released: Home stops counting them.
                send(&ToHome::Closed { id, pool });
                exit_when_empty();
            }
            ToHelper::Quit => std::process::exit(0),
        }
    }

    fn insert_window(id: u32, window: HelperWindow) {
        STATE.with(|state| {
            let state = state.borrow_mut();
            state.opened.set(state.opened.get() + 1);
        });
        STATE.with(|state| {
            if let Some(old) = state.borrow_mut().windows.insert(id, window) {
                close_window(&old);
            }
        });
    }

    /// The guest resized the window: keep its top edge, unless the Mac
    /// side is resizing it now.
    fn resize_to_guest(id: u32, width: f64, height: f64) {
        with_window(id, |window| {
            if window.window.inLiveResize() {
                return;
            }
            if window.window.isMiniaturized() {
                window.restore_size = Some((width, height));
                return;
            }
            let current = window.guest_rect();
            let top = current.origin.y + current.size.height;
            let guest = NSRect::new(
                NSPoint::new(current.origin.x, top - height),
                NSSize::new(width, height),
            );
            window
                .window
                .setFrame_display(window.frame_for_guest(guest), true);
        });
    }

    fn attach(id: u32, parent: u32, offset: Option<(f64, f64)>) {
        let shown = STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.windows.get_mut(&id).map(|window| {
                window.attach = Some((parent, offset));
                window.attached
            })
        });
        // A shown menu follows its parent's guest position.
        if shown == Some(true) && offset.is_some() {
            place(id);
        }
    }

    /// `NSDragOperationCopy` for file drags, else none.
    fn drag_operation(sender: &AnyObject) -> usize {
        usize::from(!dropped_files(sender).is_empty())
    }

    /// File paths on a drag's pasteboard.
    fn dropped_files(sender: &AnyObject) -> Vec<String> {
        // SAFETY: `sender` is the NSDraggingInfo AppKit passes to a drag
        // destination; both selectors return retained-or-nil objects.
        let pasteboard: Option<Retained<NSPasteboard>> =
            unsafe { msg_send![sender, draggingPasteboard] };
        let Some(items) = pasteboard.and_then(|pasteboard| pasteboard.pasteboardItems()) else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| item.stringForType(unsafe { NSPasteboardTypeFileURL }))
            .filter_map(|url| NSURL::URLWithString(&url))
            .filter(|url| url.isFileURL())
            .filter_map(|url| url.path())
            .map(|path| path.to_string())
            .take(portwyn_app::window_ipc::MAX_OPEN_FILES)
            .collect()
    }

    static WATCHING_DROP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// While the left button stays down after a move, check every 50 ms;
    /// on release report the drop. Nothing runs between drags.
    fn watch_drop(id: u32) {
        use std::sync::atomic::Ordering;
        if !drop_docks()
            || NSEvent::pressedMouseButtons() & 1 == 0
            || WATCHING_DROP.swap(true, Ordering::AcqRel)
        {
            return;
        }
        std::thread::spawn(move || {
            while NSEvent::pressedMouseButtons() & 1 != 0 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            WATCHING_DROP.store(false, Ordering::Release);
            on_main(move || {
                let pointer = NSEvent::mouseLocation();
                STATE.with(|state| {
                    let Ok(state) = state.try_borrow() else {
                        return;
                    };
                    if let Some(window) = state.windows.get(&id)
                        && window.kind != WindowKind::Popup
                    {
                        let guest = window.guest_rect();
                        send(&ToHome::Dropped {
                            id,
                            pointer: (pointer.x, pointer.y),
                            top_left: (guest.origin.x, guest.origin.y + guest.size.height),
                        });
                    }
                });
            });
        });
    }

    fn with_window(id: u32, f: impl FnOnce(&mut HelperWindow)) {
        STATE.with(|state| {
            if let Some(window) = state.borrow_mut().windows.get_mut(&id) {
                f(window);
            }
        });
    }

    fn close_window(window: &HelperWindow) {
        if let Some(parent) = window.window.parentWindow() {
            parent.removeChildWindow(&window.window);
        }
        window.window.setDelegate(None);
        window.window.orderOut(None);
        window.window.close();
    }

    fn exit_when_empty() {
        let opened = STATE.with(|state| state.borrow().opened.get());
        std::thread::spawn(move || {
            std::thread::sleep(EXIT_GRACE);
            on_main(move || {
                let empty = STATE.with(|state| {
                    let state = state.borrow();
                    state.windows.is_empty() && state.opened.get() == opened
                });
                if empty {
                    std::process::exit(0);
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        mtm: MainThreadMarker,
        id: u32,
        title: &str,
        kind: WindowKind,
        size: NSSize,
        top_left: Option<(f64, f64)>,
        scale: f64,
        surfaces: Vec<Surface>,
    ) -> HelperWindow {
        let title = &shown_title(title);
        let (window, content, title_label) = match kind {
            WindowKind::Popup => {
                let window = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        NSWindow::alloc(mtm),
                        NSRect::new(NSPoint::ZERO, size),
                        NSWindowStyleMask::Borderless,
                        NSBackingStoreType::Buffered,
                        true,
                    )
                };
                window.setHasShadow(true);
                (window, None, None)
            }
            WindowKind::Dialog | WindowKind::Window { .. } => {
                let resizable = matches!(kind, WindowKind::Window { resizable: true });
                let chrome =
                    chrome::chrome_window(mtm, size, title, kind == WindowKind::Dialog, resizable);
                (chrome.window, Some(chrome.content), Some(chrome.title))
            }
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        window.setAcceptsMouseMovedEvents(true);
        let view = GuestView::new(
            mtm,
            id,
            kind == WindowKind::Popup,
            NSRect::new(NSPoint::ZERO, size),
        );
        let layer = CALayer::new();
        layer.setContentsGravity(unsafe { kCAGravityResize });
        layer.setContentsScale(scale);
        layer.setOpaque(true);
        // XRGB frames leave alpha undefined, often 0. Contents are
        // premultiplied, so over opaque black they show as drawn.
        layer.setBackgroundColor(Some(&objc2_core_graphics::CGColor::new_srgb(
            0.0, 0.0, 0.0, 1.0,
        )));
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        if let Some(content) = &content {
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            content.addSubview(&view);
        } else {
            window.setContentView(Some(&view));
        }
        if kind != WindowKind::Popup {
            // SAFETY: AppKit exports this immutable pasteboard type.
            let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
            view.registerForDraggedTypes(&types);
        }
        window.setInitialFirstResponder(Some(&view));
        let _ = window.makeFirstResponder(Some(&view));
        let delegate = WindowDelegate::new(mtm, id, kind == WindowKind::Popup);
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let helper = HelperWindow {
            kind,
            window,
            layer,
            _view: view,
            delegate,
            title: title_label,
            surfaces,
            pool: 0,
            attach: None,
            attached: false,
            activate_until: None,
            visible: true,
            restore_size: None,
            shown: false,
        };
        match top_left {
            Some((x, y)) => {
                let guest = NSRect::new(NSPoint::new(x, y - size.height), size);
                helper
                    .window
                    .setFrameOrigin(helper.frame_for_guest(guest).origin);
            }
            None => helper.window.center(),
        }
        helper
    }

    /// Menus sit where they are relative to their parent in the guest;
    /// dialogs are centred over it, as on the Mac.
    fn place(id: u32) {
        STATE.with(|state| {
            let state = state.borrow();
            let Some(window) = state.windows.get(&id) else {
                return;
            };
            let Some((parent, offset)) = window.attach else {
                return;
            };
            let Some(parent) = state.windows.get(&parent) else {
                return;
            };
            let content = parent.guest_rect();
            let size = window.guest_rect().size;
            let (left, top) = match offset {
                Some((dx, dy)) => (
                    content.origin.x + dx,
                    content.origin.y + content.size.height - dy,
                ),
                None => (
                    content.origin.x + (content.size.width - size.width) / 2.0,
                    content.origin.y + content.size.height.midpoint(size.height),
                ),
            };
            let guest = NSRect::new(NSPoint::new(left, top - size.height), size);
            window
                .window
                .setFrameOrigin(window.frame_for_guest(guest).origin);
        });
    }

    fn show(mtm: MainThreadMarker, id: u32, pool: u64, surface: u8) {
        let first = STATE.with(|state| {
            let state = state.borrow();
            let window = state
                .windows
                .get(&id)
                .filter(|window| window.pool == pool)?;
            let contents = window.surfaces.get(usize::from(surface))?;
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            unsafe {
                window
                    .layer
                    .setContents(Some(&*contents.0.as_ptr().cast::<AnyObject>()));
            }
            CATransaction::commit();
            Some(!window.shown)
        });
        let Some(first) = first else {
            return;
        };
        if first {
            place(id);
            let app = NSApplication::sharedApplication(mtm);
            STATE.with(|state| {
                let mut state = state.borrow_mut();
                let parent = state
                    .windows
                    .get(&id)
                    .and_then(|window| window.attach)
                    .and_then(|(parent, _)| state.windows.get(&parent))
                    .map(|parent| parent.window.clone());
                let Some(window) = state.windows.get_mut(&id) else {
                    return;
                };
                window.shown = true;
                // Only a window the player asked for takes the keyboard, and
                // only while Portwyn is still the app in use.
                let intended = window
                    .activate_until
                    .take()
                    .is_some_and(|until| objc2_quartz_core::CACurrentMediaTime() < until);
                if window.kind == WindowKind::Popup || !(intended && portwyn_in_use(&app)) {
                    window.window.orderFront(None);
                } else {
                    window.window.makeKeyAndOrderFront(None);
                    // Takes effect once the app in use yields; Home sees
                    // to that when this window's first frame is shown.
                    if !app.isActive() {
                        app.activate();
                    }
                }
                if let Some(parent) = parent {
                    unsafe {
                        parent.addChildWindow_ordered(&window.window, NSWindowOrderingMode::Above);
                    }
                    window.attached = true;
                }
            });
        }
        send(&ToHome::Shown { id, pool, surface });
    }

    // --- Input -----------------------------------------------------------

    struct ViewIvars {
        id: u32,
        popup: bool,
    }

    define_class!(
        #[unsafe(super = NSView)]
        #[thread_kind = MainThreadOnly]
        #[ivars = ViewIvars]
        struct GuestView;
        unsafe impl NSObjectProtocol for GuestView {}

        impl GuestView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool { true }

            // The first click only makes the window key; the guest activates
            // the matching window before it gets input. Menus take it.
            #[unsafe(method(acceptsFirstMouse:))]
            fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool { self.ivars().popup }

            #[unsafe(method(isOpaque))]
            fn is_opaque(&self) -> bool { true }

            // Finder files dropped on the window open in the guest app.
            #[unsafe(method(draggingEntered:))]
            fn dragging_entered(&self, sender: &AnyObject) -> usize {
                drag_operation(sender)
            }

            #[unsafe(method(draggingUpdated:))]
            fn dragging_updated(&self, sender: &AnyObject) -> usize {
                drag_operation(sender)
            }

            #[unsafe(method(performDragOperation:))]
            fn perform_drag_operation(&self, sender: &AnyObject) -> Bool {
                let paths = dropped_files(sender);
                if paths.is_empty() {
                    return Bool::NO;
                }
                send(&ToHome::OpenFiles { id: self.ivars().id, paths });
                Bool::YES
            }

            #[unsafe(method(resignFirstResponder))]
            fn resign_first_responder(&self) -> bool {
                self.input(HelperInput::Release);
                true
            }

            #[unsafe(method(keyDown:))]
            fn key_down(&self, event: &NSEvent) { self.key(event, true); }
            #[unsafe(method(keyUp:))]
            fn key_up(&self, event: &NSEvent) { self.key(event, false); }

            #[unsafe(method(flagsChanged:))]
            fn flags_changed(&self, event: &NSEvent) {
                self.input(HelperInput::Flags {
                    key_code: event.keyCode(),
                    flags: event.modifierFlags().bits() as u64,
                });
            }

            #[unsafe(method(mouseDown:))]
            fn mouse_down(&self, event: &NSEvent) { self.button(event, 0, true); }
            #[unsafe(method(mouseUp:))]
            fn mouse_up(&self, event: &NSEvent) { self.button(event, 0, false); }
            #[unsafe(method(rightMouseDown:))]
            fn right_mouse_down(&self, event: &NSEvent) { self.button(event, 1, true); }
            #[unsafe(method(rightMouseUp:))]
            fn right_mouse_up(&self, event: &NSEvent) { self.button(event, 1, false); }
            #[unsafe(method(otherMouseDown:))]
            fn other_mouse_down(&self, event: &NSEvent) {
                if let Ok(button) = u8::try_from(event.buttonNumber()) { self.button(event, button, true); }
            }
            #[unsafe(method(otherMouseUp:))]
            fn other_mouse_up(&self, event: &NSEvent) {
                if let Ok(button) = u8::try_from(event.buttonNumber()) { self.button(event, button, false); }
            }
            #[unsafe(method(mouseMoved:))]
            fn mouse_moved(&self, event: &NSEvent) { self.motion(event); }
            #[unsafe(method(mouseDragged:))]
            fn mouse_dragged(&self, event: &NSEvent) { self.motion(event); }
            #[unsafe(method(rightMouseDragged:))]
            fn right_mouse_dragged(&self, event: &NSEvent) { self.motion(event); }
            #[unsafe(method(otherMouseDragged:))]
            fn other_mouse_dragged(&self, event: &NSEvent) { self.motion(event); }

            #[unsafe(method(scrollWheel:))]
            fn scroll_wheel(&self, event: &NSEvent) {
                let point = self.point(event);
                self.input(HelperInput::Scroll {
                    x: point.x,
                    y: point.y,
                    dx: event.scrollingDeltaX(),
                    dy: event.scrollingDeltaY(),
                    precise: event.hasPreciseScrollingDeltas(),
                });
            }
        }
    );

    impl GuestView {
        fn new(mtm: MainThreadMarker, id: u32, popup: bool, frame: NSRect) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(ViewIvars { id, popup });
            unsafe { msg_send![super(this), initWithFrame: frame] }
        }

        fn input(&self, input: HelperInput) {
            send(&ToHome::Input {
                id: self.ivars().id,
                input,
            });
        }

        fn point(&self, event: &NSEvent) -> NSPoint {
            self.convertPoint_fromView(event.locationInWindow(), None)
        }

        fn key(&self, event: &NSEvent, down: bool) {
            let text = |value: Option<Retained<NSString>>| {
                value.map(|text| text.to_string()).unwrap_or_default()
            };
            self.input(HelperInput::Key {
                key_code: event.keyCode(),
                down,
                repeat: down && event.isARepeat(),
                flags: event.modifierFlags().bits() as u64,
                characters: text(event.charactersIgnoringModifiers()),
                layout: text(event.charactersByApplyingModifiers(
                    event.modifierFlags() & NSEventModifierFlags::Shift,
                )),
            });
        }

        fn button(&self, event: &NSEvent, button: u8, pressed: bool) {
            let point = self.point(event);
            let click_count = if event.r#type() == NSEventType::LeftMouseDown {
                event.clickCount()
            } else {
                1
            };
            self.input(HelperInput::Button {
                button,
                pressed,
                x: point.x,
                y: point.y,
                click_count,
            });
        }

        fn motion(&self, event: &NSEvent) {
            let point = self.point(event);
            self.input(HelperInput::Motion {
                x: point.x,
                y: point.y,
            });
        }
    }

    // --- Window and app delegates ----------------------------------------

    struct DelegateIvars {
        id: u32,
        popup: bool,
        /// Minimized as last notified; `isMiniaturized` changes before
        /// the Dock animation ends.
        minimized: Cell<bool>,
        /// A minimize or restore Home asked for, not yet notified.
        requested: Cell<Option<bool>>,
    }

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        #[ivars = DelegateIvars]
        struct WindowDelegate;
        unsafe impl NSObjectProtocol for WindowDelegate {}

        unsafe impl NSWindowDelegate for WindowDelegate {
            // The guest app decides: it may ask to save first.
            #[unsafe(method(windowShouldClose:))]
            fn window_should_close(&self, _sender: &NSWindow) -> bool {
                send(&ToHome::Close { id: self.ivars().id });
                false
            }

            #[unsafe(method(windowDidBecomeKey:))]
            fn window_did_become_key(&self, _notification: &NSNotification) {
                send(&ToHome::Key { id: self.ivars().id });
                // A key window is on screen.
                report_visibility(self.ivars().id, Some(true));
            }

            #[unsafe(method(windowDidResignKey:))]
            fn window_did_resign_key(&self, _notification: &NSNotification) {
                send(&ToHome::Resign { id: self.ivars().id });
            }

            #[unsafe(method(windowWillEnterFullScreen:))]
            fn window_will_enter_full_screen(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    chrome::set_full_screen(&window, true);
                }
            }

            #[unsafe(method(windowDidEnterFullScreen:))]
            fn window_did_enter_full_screen(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    chrome::set_full_screen(&window, true);
                    self.resized(&window);
                }
            }

            #[unsafe(method(windowDidExitFullScreen:))]
            fn window_did_exit_full_screen(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    chrome::set_full_screen(&window, false);
                    self.resized(&window);
                }
            }

            #[unsafe(method(windowDidEndLiveResize:))]
            fn window_did_end_live_resize(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification) {
                    self.resized(&window);
                }
            }

            #[unsafe(method(windowDidResize:))]
            fn window_did_resize(&self, notification: &NSNotification) {
                if let Some(window) = Self::window(notification)
                    && !window.inLiveResize()
                    && !window.isMiniaturized()
                {
                    self.resized(&window);
                }
            }

            /// A move with the mouse button down is a drag: tell Home where
            /// it ended, so a drop over the Portwyn window docks it (developer
            /// switch).
            #[unsafe(method(windowDidMove:))]
            fn window_did_move(&self, notification: &NSNotification) {
                if Self::window(notification).is_some_and(|window| !window.inLiveResize()) {
                    watch_drop(self.ivars().id);
                }
            }

            #[unsafe(method(windowDidMiniaturize:))]
            fn window_did_miniaturize(&self, _notification: &NSNotification) {
                self.ivars().minimized.set(true);
                self.ivars().requested.set(None);
                send(&ToHome::Minimized { id: self.ivars().id, minimized: true });
                report_visibility(self.ivars().id, Some(false));
            }

            #[unsafe(method(windowDidDeminiaturize:))]
            fn window_did_deminiaturize(&self, _notification: &NSNotification) {
                let id = self.ivars().id;
                self.ivars().minimized.set(false);
                self.ivars().requested.set(None);
                send(&ToHome::Minimized { id, minimized: false });
                // Shown again; a later occlusion change says if it's covered.
                report_visibility(id, Some(true));
                // Outside any `STATE` borrow AppKit may be in.
                on_main(move || restored(id));
            }

            #[unsafe(method(windowDidChangeOcclusionState:))]
            fn window_did_change_occlusion_state(&self, _notification: &NSNotification) {
                report_visibility(self.ivars().id, None);
            }
        }

        impl WindowDelegate {
            #[unsafe(method(moveToPortwynWindow:))]
            fn move_to_portwyn_window(&self, _sender: Option<&AnyObject>) {
                yield_to_home(self.mtm());
                send(&ToHome::Dock { id: self.ivars().id });
            }

            #[unsafe(method(showPortwynDesktop:))]
            fn show_portwyn_desktop(&self, _sender: Option<&AnyObject>) {
                yield_to_home(self.mtm());
                send(&ToHome::ShowDesktop);
            }

            #[unsafe(method(exitAlwaysOnMac:))]
            fn exit_always_on_mac(&self, _sender: Option<&AnyObject>) {
                yield_to_home(self.mtm());
                send(&ToHome::ExitAlways);
            }
        }
    );

    impl WindowDelegate {
        fn new(mtm: MainThreadMarker, id: u32, popup: bool) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateIvars {
                id,
                popup,
                minimized: Cell::new(false),
                requested: Cell::new(None),
            });
            unsafe { msg_send![super(this), init] }
        }

        fn window(notification: &NSNotification) -> Option<Retained<NSWindow>> {
            notification
                .object()
                .and_then(|object| object.downcast::<NSWindow>().ok())
        }

        // Runs inside AppKit calls made while `STATE` is borrowed, so it
        // reads only the window.
        fn resized(&self, window: &NSWindow) {
            let size = if self.ivars().popup {
                window.frame().size
            } else {
                chrome::guest_rect(window).size
            };
            send(&ToHome::Resized {
                id: self.ivars().id,
                width: size.width,
                height: size.height,
            });
        }
    }

    define_class!(
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        struct AppDelegate;
        unsafe impl NSObjectProtocol for AppDelegate {}

        impl AppDelegate {
            #[unsafe(method(workspaceWillPowerOff:))]
            fn workspace_will_power_off(&self, _notification: &NSNotification) {
                POWER_OFF_AT.set(Some(Instant::now()));
            }
        }

        unsafe impl NSApplicationDelegate for AppDelegate {
            // Quit closes each window as its close button would; the app
            // exits once the guest has closed them. For the Mac's quit it
            // exits at once and Home decides.
            #[unsafe(method(applicationShouldTerminate:))]
            fn application_should_terminate(
                &self,
                _app: &NSApplication,
            ) -> NSApplicationTerminateReply {
                let ids: Vec<u32> = STATE.with(|state| {
                    state
                        .borrow()
                        .windows
                        .iter()
                        .filter(|(_, window)| {
                            window.kind != WindowKind::Popup && window.attach.is_none()
                        })
                        .map(|(id, _)| *id)
                        .collect()
                });
                let reason = QuitReason::from_event(
                    system_quit::current_quit_code(self.mtm()),
                    POWER_OFF_AT.get(),
                    Instant::now(),
                );
                match system_quit::helper_quit(reason, !ids.is_empty()) {
                    HelperQuit::Exit => NSApplicationTerminateReply::TerminateNow,
                    HelperQuit::LeaveToHome => {
                        send(&ToHome::SystemQuit);
                        NSApplicationTerminateReply::TerminateNow
                    }
                    HelperQuit::CloseWindows => {
                        for id in ids {
                            send(&ToHome::Close { id });
                        }
                        NSApplicationTerminateReply::TerminateCancel
                    }
                }
            }


            #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
            fn application_should_handle_reopen(
                &self,
                _app: &NSApplication,
                _visible: bool,
            ) -> bool {
                // Outside the `STATE` borrow: AppKit may call the delegate.
                let windows: Vec<Retained<NSWindow>> = STATE.with(|state| {
                    state
                        .borrow()
                        .windows
                        .values()
                        .filter(|window| window.window.isMiniaturized())
                        .map(|window| window.window.clone())
                        .collect()
                });
                for window in windows {
                    window.deminiaturize(None);
                }
                true
            }

            #[unsafe(method(applicationDidHide:))]
            fn application_did_hide(&self, _notification: &NSNotification) {
                on_main(refresh_visibility);
            }

            #[unsafe(method(applicationDidUnhide:))]
            fn application_did_unhide(&self, _notification: &NSNotification) {
                on_main(refresh_visibility);
            }

            /// Coming forward with a guest dialog open puts the keyboard in
            /// the dialog, as Windows does with its modal prompts. The
            /// window clicked to activate becomes key first, so this runs
            /// after it.
            #[unsafe(method(applicationDidBecomeActive:))]
            fn application_did_become_active(&self, _notification: &NSNotification) {
                on_main(focus_dialog);
            }
        }
    );

    /// Make the newest shown dialog key, else keep a key window: these
    /// windows have no title bar, so activation alone may leave none.
    fn focus_dialog() {
        STATE.with(|state| {
            let Ok(state) = state.try_borrow() else {
                return;
            };
            let dialog = state.windows.values().rev().find(|window| {
                window.kind == WindowKind::Dialog && window.attached && window.window.isVisible()
            });
            if let Some(dialog) = dialog {
                if !dialog.window.isKeyWindow() {
                    dialog.window.makeKeyAndOrderFront(None);
                }
                return;
            }
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let app = NSApplication::sharedApplication(mtm);
            if app.keyWindow().is_some() {
                return;
            }
            // Front to back; the frontmost shown app window takes the keyboard.
            let ordered = app.orderedWindows();
            let front = ordered.iter().find(|candidate| {
                state.windows.values().any(|window| {
                    window.kind != WindowKind::Popup
                        && window.window.isVisible()
                        && !window.window.isMiniaturized()
                        && Retained::as_ptr(&window.window) == Retained::as_ptr(candidate)
                })
            });
            if let Some(front) = front {
                front.makeKeyAndOrderFront(None);
            }
        });
    }

    impl AppDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            unsafe { msg_send![Self::alloc(mtm), init] }
        }
    }
}
