//! First-hour help on Home: the welcome sheet, the mouse and paste hints,
//! Steam setup progress, a nearly full disk, Portwyn Help and Try Another
//! Setting. The decisions live in `portwyn_app::first_hour`.
use super::{AppDelegate, DefinedClass, Duration, Instant, LibrarySnapshot, NSString, Result, sel};
use objc2::{MainThreadOnly, Message, rc::Retained};
use objc2_app_kit::{NSApplication, NSModalResponseCancel, NSWindow, NSWorkspace};
use objc2_foundation::{NSURL, NSUserDefaults};
use portwyn_app::first_hour::{self, FirstRun};
use portwyn_app::player_notice::{Card, CardAction, CardKind, PlayerNotice};
use portwyn_core::{ClipboardSharing, GraphicsApiFamily};
use std::cell::RefCell;

const WELCOME_PENDING: &str = "PortwynWelcomePending";
const WELCOME_SHOWN: &str = "PortwynWelcomeShown";
const CAPTURE_HINT_SHOWN: &str = "PortwynCaptureHintShown";
const NOTIFICATIONS_ASKED: &str = "PortwynNotificationsAsked";
const NOTIFICATIONS_REASON: &str =
    "Portwyn can tell you when a game crashes or your Mac is low on space.";

fn notifications_asked() {
    NSUserDefaults::standardUserDefaults()
        .setBool_forKey(true, &NSString::from_str(NOTIFICATIONS_ASKED));
}

#[derive(Default)]
struct State {
    steam_checked: Option<Instant>,
    steam_status: Option<String>,
    disk_checked: Option<Instant>,
    anti_cheat_checked: Option<Instant>,
    start_notices_shown: bool,
    /// Once per session each.
    disk_warned: bool,
    disk_space_sheet: Option<Retained<NSWindow>>,
    disk_full_sheet: Option<Retained<NSWindow>>,
    paste_offered: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn load_first_run() -> FirstRun {
    let defaults = NSUserDefaults::standardUserDefaults();
    let flag = |key: &str| defaults.boolForKey(&NSString::from_str(key));
    FirstRun {
        welcome_pending: flag(WELCOME_PENDING),
        welcome_shown: flag(WELCOME_SHOWN),
        capture_hint_shown: flag(CAPTURE_HINT_SHOWN),
    }
}

fn save_first_run(first: FirstRun) {
    let defaults = NSUserDefaults::standardUserDefaults();
    for (key, value) in [
        (WELCOME_PENDING, first.welcome_pending),
        (WELCOME_SHOWN, first.welcome_shown),
        (CAPTURE_HINT_SHOWN, first.capture_hint_shown),
    ] {
        defaults.setBool_forKey(value, &NSString::from_str(key));
    }
}

/// The guest's Steam download progress, if it is fresh.
fn read_steam_setup(control: &std::path::Path) -> Option<String> {
    let root = portwyn_core::beneath::open_root(control).ok()?;
    let file =
        portwyn_core::beneath::open_file(&root, std::ffi::OsStr::new(first_hour::STEAM_SETUP_FILE))
            .ok()?;
    // Size and age come from the opened descriptor, not a second lookup.
    let metadata = file.metadata().ok()?;
    if metadata.len() > 256
        || !first_hour::steam_setup_fresh(metadata.modified().ok()?, std::time::SystemTime::now())
    {
        return None;
    }
    let raw = portwyn_core::beneath::read_limited(file, 256).ok()?;
    first_hour::steam_setup_status(&raw)
}

fn disk_file_nearly_full(disk: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(disk).is_ok_and(|metadata| {
        first_hour::disk_nearly_full(metadata.blocks().saturating_mul(512), metadata.len())
    })
}

impl AppDelegate {
    /// Setup made a new disk: welcome the player once the desktop is ready.
    pub(super) fn note_new_disk() {
        let mut first = load_first_run();
        first.note_new_disk();
        save_first_run(first);
    }

    /// "Getting Steam ready…" while the guest downloads Steam.
    pub(super) fn steam_setup_notice() -> Option<String> {
        STATE.with_borrow(|state| state.steam_status.clone())
    }

    /// Called from the lifecycle timer.
    pub(super) fn poll_first_hour(&self) {
        let now = Instant::now();
        self.poll_space_recovery();
        self.poll_disk_full_sheet();
        self.poll_start_notices();
        let Some(home) = self.ivars().home_views.get() else {
            return;
        };
        if !self.ivars().controller.borrow().owns_process() {
            STATE.with_borrow_mut(|state| {
                state.steam_status = None;
                state.steam_checked = None;
                state.disk_checked = None;
                state.disk_warned = false;
                state.paste_offered = false;
            });
            return;
        }
        let (game, fullscreen_game) = {
            let controller = self.ivars().controller.borrow();
            let game = controller.game_in_front();
            (game, game && controller.fullscreen_window_in_front())
        };
        home.presentation
            .set_fullscreen_game_in_front(fullscreen_game);
        if home.presentation.take_capture_started() {
            let mut first = load_first_run();
            if first.take_capture_hint() {
                save_first_run(first);
                self.show_card(Card::new(CardKind::Hint, "Press ⌘Esc to release the mouse"));
            }
        }
        if home.presentation.take_paste_pressed() {
            self.offer_paste();
        }
        self.poll_steam_setup(now);
        if !game {
            self.poll_disk_space(now);
            self.poll_welcome();
            self.poll_anti_cheat_downloads(now);
        }
    }

    /// Steam started downloading a game that uses anti-cheat: say so once,
    /// while the download can still be stopped.
    fn poll_anti_cheat_downloads(&self, now: Instant) {
        if STATE.with_borrow(|state| state.anti_cheat_checked.is_some_and(|next| now < next))
            || self.sheet_busy()
        {
            return;
        }
        STATE
            .with_borrow_mut(|state| state.anti_cheat_checked = Some(now + Duration::from_secs(5)));
        let root = self.ivars().disks.data_root();
        let name = self
            .ivars()
            .controller
            .borrow()
            .steam_library()
            .and_then(|report| {
                report.titles.iter().find(|title| {
                    title.installation_state == portwyn_core::AppInstallationState::Downloading
                        && portwyn_app::community_compat::take_anti_cheat_warning(
                            root,
                            &title.title_id,
                        )
                })
            })
            .map(|title| title.display_name.clone());
        let (Some(name), Some(home)) = (name, self.ivars().home_views.get()) else {
            return;
        };
        let alert = self.game_alert(
            &format!("{name} Uses Anti-Cheat"),
            &format!(
                "{} You can stop the download in Steam.",
                portwyn_app::community_compat::ANTI_CHEAT_WARNING
            ),
            &["OK"],
        );
        alert.beginSheetModalForWindow_completionHandler(&home.window, None);
    }

    /// Before a game's first launch from the app: warn about anti-cheat, never
    /// block. False when the player chose Cancel.
    pub(super) fn anti_cheat_play_ok(&self, id: &str, name: &str) -> bool {
        if !portwyn_app::community_compat::take_anti_cheat_warning(
            self.ivars().disks.data_root(),
            id,
        ) {
            return true;
        }
        let alert = self.game_alert(
            &format!("{name} Uses Anti-Cheat"),
            portwyn_app::community_compat::ANTI_CHEAT_WARNING,
            &["Play", "Cancel"],
        );
        alert.runModal() == objc2_app_kit::NSAlertFirstButtonReturn
    }

    fn poll_steam_setup(&self, now: Instant) {
        if STATE.with_borrow(|state| {
            state
                .steam_checked
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(1))
        }) {
            return;
        }
        let control =
            portwyn_app::vm_service::guest_control_dir(&self.ivars().disks.default_disk_path());
        let status = read_steam_setup(&control);
        let changed = STATE.with_borrow_mut(|state| {
            state.steam_checked = Some(now);
            std::mem::replace(&mut state.steam_status, status.clone()) != status
        });
        if changed {
            // The Home status follows the controller's revision; force one
            // refresh for this change.
            self.ivars().last_runtime_revision.set(u64::MAX);
        }
    }

    /// What went wrong before this start, one sheet at a time: a removal
    /// that left something, and settings that couldn't be read.
    fn poll_start_notices(&self) {
        if STATE.with_borrow(|state| state.start_notices_shown)
            || self.sheet_busy()
            || self.ivars().termination_pending.get()
            || NSApplication::sharedApplication(self.mtm())
                .modalWindow()
                .is_some()
        {
            return;
        }
        let Some(home) = self
            .ivars()
            .home_views
            .get()
            .filter(|home| home.window.isVisible())
        else {
            return;
        };
        if let Some((title, text)) = Self::take_removal_failure() {
            let alert = self.game_alert(title, &text, &["OK"]);
            alert.beginSheetModalForWindow_completionHandler(&home.window, None);
            return;
        }
        STATE.with_borrow_mut(|state| state.start_notices_shown = true);
        let reset = self
            .ivars()
            .model
            .borrow_mut()
            .as_mut()
            .and_then(portwyn_app::settings_model::SettingsModel::take_reset_settings);
        let Some(reset) = reset else {
            return;
        };
        let (title, text) = if reset.graphics_only {
            (
                "Your Graphics Settings Were Reset",
                "This version of Portwyn doesn’t have a graphics choice you saved, so it’s using the defaults. Your old settings file was kept.",
            )
        } else {
            (
                "Your Settings Couldn’t Be Read",
                "Portwyn is using the default settings. Your old settings file was kept.",
            )
        };
        let alert = self.game_alert(title, text, &["OK", "Show File"]);
        let completion = block2::RcBlock::new(move |response: isize| {
            if response == 1001 {
                super::data_ui::show_in_finder(&reset.kept);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&home.window, Some(&completion));
    }

    fn sheet_busy(&self) -> bool {
        self.ivars().crash_sheet.borrow().is_some()
            || self
                .ivars()
                .home_views
                .get()
                .is_none_or(|home| home.window.attachedSheet().is_some())
    }

    fn poll_disk_space(&self, now: Instant) {
        if STATE.with_borrow(|state| {
            state.disk_warned
                || state
                    .disk_checked
                    .is_some_and(|at| now.duration_since(at) < Duration::from_secs(60))
        }) || self.sheet_busy()
        {
            return;
        }
        STATE.with_borrow_mut(|state| state.disk_checked = Some(now));
        // A Mac short of space comes first: a bigger game disk wouldn't help.
        let report = self.ivars().controller.borrow().disk_space();
        if let Some((title, body)) = report.and_then(first_hour::mac_space_alert) {
            STATE.with_borrow_mut(|state| state.disk_warned = true);
            if let Some(home) = self.ivars().home_views.get() {
                let alert = self.game_alert(title, &body, &["OK"]);
                STATE.with_borrow_mut(|state| state.disk_space_sheet = Some(alert.window()));
                let done = block2::RcBlock::new(|_: isize| {
                    STATE.with_borrow_mut(|state| state.disk_space_sheet = None);
                });
                alert.beginSheetModalForWindow_completionHandler(&home.window, Some(&done));
            }
            return;
        }
        if report.is_some_and(portwyn_core::DiskSpaceReport::low) {
            return;
        }
        if !disk_file_nearly_full(&self.ivars().disks.default_disk_path()) {
            return;
        }
        STATE.with_borrow_mut(|state| state.disk_warned = true);
        let Some(home) = self.ivars().home_views.get() else {
            return;
        };
        let alert = self.game_alert(
            "Portwyn’s disk is almost full",
            "Make it bigger so games can install and update, or delete apps you no longer use. It takes Mac space only as games fill it.",
            &["Make Bigger…", "Show Unused Apps…", "Not Now"],
        );
        let delegate = self.retain();
        STATE.with_borrow_mut(|state| state.disk_full_sheet = Some(alert.window()));
        let completion = block2::RcBlock::new(move |response: isize| {
            STATE.with_borrow_mut(|state| state.disk_full_sheet = None);
            if response == 1000 {
                delegate.show_disk_size_setting();
            } else if response == 1001 {
                delegate.show_unused_apps();
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&home.window, Some(&completion));
    }

    /// The question is over once there is room again or Portwyn is off.
    fn poll_disk_full_sheet(&self) {
        let Some(sheet) = STATE.with_borrow(|state| state.disk_full_sheet.clone()) else {
            return;
        };
        if (!self.ivars().controller.borrow().owns_process()
            || !disk_file_nearly_full(&self.ivars().disks.default_disk_path()))
            && let Some(parent) = sheet.sheetParent()
        {
            parent.endSheet_returnCode(&sheet, NSModalResponseCancel);
        }
    }

    fn poll_space_recovery(&self) {
        let sheet = STATE.with_borrow(|state| state.disk_space_sheet.clone());
        if let Some(sheet) = sheet
            && let Some(parent) = sheet.sheetParent()
            && first_hour::mac_space_recovered(&self.ivars().disks.default_disk_path())
        {
            parent.endSheet_returnCode(&sheet, NSModalResponseCancel);
        }
    }

    /// Settings → General with **Disk size** in view and selected.
    fn show_disk_size_setting(&self) {
        let views = self.create_settings_window(self.mtm());
        views.window.makeKeyAndOrderFront(None);
        self.refresh(PlayerNotice::Quiet);
        self.show_settings_pane(0);
        let field = &views.preferences.disk_field;
        field.scrollRectToVisible(field.bounds());
        let _ = views.window.makeFirstResponder(Some(field));
    }

    fn poll_welcome(&self) {
        let ready = matches!(
            self.ivars().controller.borrow().lifecycle(),
            portwyn_core::VmLifecycleState::DesktopReady
        );
        let mut first = load_first_run();
        if ready && !first.welcome_pending && !self.sheet_busy() {
            self.ask_for_notifications_once();
        }
        if !first.welcome_due(ready) || self.sheet_busy() {
            return;
        }
        first.welcome_seen();
        save_first_run(first);
        let Some(home) = self.ivars().home_views.get() else {
            return;
        };
        let (steam, clipboard) =
            self.ivars()
                .model
                .borrow()
                .as_ref()
                .map_or((true, true), |model| {
                    let vm = &model.preferences().vm;
                    (vm.start_steam, vm.clipboard != ClipboardSharing::Off)
                });
        let lines = [
            Some(if steam {
                "Steam is starting. Sign in to install your games."
            } else {
                "Open Steam from the dock to install your games."
            }),
            Some("Your games also appear in Library."),
            Some("Press ⌘Esc to release the mouse."),
            clipboard.then_some(
                "Copy and paste works between your Mac and Portwyn. You can change this in Settings → Sharing.",
            ),
            Some(NOTIFICATIONS_REASON),
        ];
        let text = lines.into_iter().flatten().collect::<Vec<_>>().join("\n");
        let alert = self.game_alert("Welcome to Portwyn", &text, &["Get Started"]);
        // Ask for notifications right after setup, never during a game.
        let completion = block2::RcBlock::new(move |_response: isize| {
            if let Some(mtm) = objc2::MainThreadMarker::new() {
                notifications_asked();
                portwyn_app::mac_notifications::request_permission(mtm);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&home.window, Some(&completion));
    }

    /// Players who set up before Portwyn asked at the end of setup: once, with
    /// the reason on Home, while no game is in front.
    fn ask_for_notifications_once(&self) {
        let defaults = NSUserDefaults::standardUserDefaults();
        if defaults.boolForKey(&NSString::from_str(NOTIFICATIONS_ASKED)) {
            return;
        }
        notifications_asked();
        self.show_card(Card::new(CardKind::Hint, NOTIFICATIONS_REASON));
        portwyn_app::mac_notifications::request_permission(self.mtm());
    }

    fn offer_paste(&self) {
        let mode = self
            .ivars()
            .model
            .borrow()
            .as_ref()
            .map(|model| model.preferences().vm.clipboard);
        if !mode.is_some_and(first_hour::paste_needs_permission)
            || STATE.with_borrow(|state| state.paste_offered)
        {
            return;
        }
        STATE.with_borrow_mut(|state| state.paste_offered = true);
        self.show_card(
            Card::new(CardKind::Offer, "Pasting from your Mac is off.")
                .with_action(CardAction::TurnOnClipboard),
        );
    }

    /// **Turn On Clipboard**: Mac → Portwyn, applied to the running desktop.
    pub(super) fn turn_on_clipboard(&self) {
        let result = (|| -> Result<ClipboardSharing> {
            let mut stored = self.ivars().model.borrow_mut();
            let model = stored
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("settings model was released"))?;
            let mode = model.allow_paste_from_mac();
            model.save()?;
            Ok(mode)
        })();
        self.end_card_action(CardAction::TurnOnClipboard);
        let message = match result {
            Ok(mode) => match self
                .ivars()
                .home_views
                .get()
                .map_or(Ok(false), |home| home.presentation.set_clipboard_mode(mode))
            {
                Ok(_) => PlayerNotice::Notice(
                    "Clipboard is on. Copy on your Mac again, then paste.".into(),
                ),
                Err(_) => {
                    PlayerNotice::Notice("Clipboard is on. Restart Portwyn to use it.".into())
                }
            },
            Err(error) => PlayerNotice::Problem(
                self.failure("Couldn’t turn on the clipboard. Try again.", &error),
            ),
        };
        self.refresh(message);
    }

    /// Help → **Portwyn Help**: Getting started on the website.
    pub(super) fn open_portwyn_help() {
        let page = portwyn_app::help_links::site_page(portwyn_app::help_links::GETTING_STARTED);
        if let Some(url) = NSURL::URLWithString(&NSString::from_str(&page)) {
            NSWorkspace::sharedWorkspace().openURL(&url);
        }
    }

    /// The next graphics setting for a game whose launch failed, as (API,
    /// route ID). None hides **Try Another Setting**.
    pub(super) fn another_setting(&self, title_id: &str) -> Option<(GraphicsApiFamily, String)> {
        if portwyn_core::title_key::TitleKey::parse(title_id)
            .is_none_or(|key| key.store() == portwyn_core::title_key::Store::Local)
        {
            return None;
        }
        let disk = self.ivars().disks.default_disk_path();
        let apis = portwyn_app::game_settings::observations(&disk)
            .ok()?
            .into_iter()
            .find(|title| title.title_id == title_id)?
            .apis;
        let api = first_hour::primary_api(&apis)?;
        let model = self.library_model().ok()?;
        let rows = {
            let controller = self.ivars().controller.borrow();
            model
                .title_api_settings(title_id, controller.capabilities())
                .ok()?
        };
        let (_, choices, _) = rows.into_iter().find(|(row, _, _)| *row == api)?;
        let available: Vec<(String, String)> = choices
            .into_iter()
            .filter(|(id, label)| !id.is_empty() && label != "Saved Choice Unavailable")
            .collect();
        let api_name = format!("{api:?}");
        let current = match self.library_snapshot().ok()? {
            LibrarySnapshot::Reported(report) => report
                .titles
                .into_iter()
                .find(|title| title.title_id == title_id)
                .and_then(|title| {
                    title
                        .api_routes
                        .into_iter()
                        .find(|route| route.api.eq_ignore_ascii_case(&api_name))
                        .and_then(|route| route.stack)
                }),
            LibrarySnapshot::NotReported => None,
        };
        // A route that needs a restart can't be played again now.
        let available = self.launch_route_choices(&available);
        // After an automatic switch that option failed, not the setting.
        let switched =
            portwyn_app::telemetry_store::TelemetryStore::open(&self.ivars().application_support)
                .ok()
                .zip(portwyn_core::title_key::TitleKey::parse(title_id))
                .and_then(|(store, title)| {
                    let sessions = store.sessions().ok()?;
                    portwyn_app::route_switch::last_used(&store, &sessions, &title, api)
                });
        let used = available
            .iter()
            .map(|(id, _)| id.as_str())
            .find(|id| switched.is_some() && self.route_profile(id).ok() == switched);
        let (id, _) = first_hour::next_route(&available, current.as_deref(), used)?;
        Some((api, id.clone()))
    }

    /// Save the next setting for this game, then offer to play it again.
    pub(super) fn try_another_setting(&self, title_id: &str, name: &str) {
        let result = (|| -> Result<bool> {
            let Some((api, id)) = self.another_setting(title_id) else {
                return Ok(false);
            };
            {
                let controller = self.ivars().controller.borrow();
                self.library_model()?.set_title_api(
                    title_id,
                    api,
                    &id,
                    controller.capabilities(),
                )?;
            }
            if let Err(error) = self.publish_selected_title_routes(title_id) {
                eprintln!("Try Another Setting: routes apply at the next start: {error:#}");
            }
            Ok(true)
        })();
        match result {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                self.telemetry_error("Couldn’t Change Graphics", &error);
                return;
            }
        }
        self.refresh_library_contents();
        let Some(home) = self.ivars().home_views.get() else {
            return;
        };
        let alert = self.game_alert(
            &format!("Play {name} Again?"),
            "It will use another graphics option next time. You can change this in the game’s App Settings.",
            &["Play", "Not Now"],
        );
        let delegate = self.retain();
        let title = title_id.to_owned();
        let completion = block2::RcBlock::new(move |response: isize| {
            if response == 1000 {
                let library = delegate.create_library_window(delegate.mtm());
                *library.selected_title_id.borrow_mut() = Some(title.clone());
                delegate.start_selected_game(sel!(startSelectedGame:), &library.play);
            }
        });
        alert.beginSheetModalForWindow_completionHandler(&home.window, Some(&completion));
    }
}
