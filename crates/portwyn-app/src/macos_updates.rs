//! App updates: the startup check, the offer with its size and notes, and
//! **Install and Relaunch**. The checks live in `portwyn_app::app_updates` and
//! `portwyn_app::app_install`; this module decides when to ask.
use super::{AppDelegate, DefinedClass, NSString, telemetry_ui};
use anyhow::Context;
use objc2::{
    MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
    sel,
};
use objc2_app_kit::{NSAlert, NSApplication, NSWorkspace};
use objc2_foundation::{
    NSBundle, NSDictionary, NSNotificationCenter, NSPoint, NSRect, NSSize, NSURL,
};
use portwyn_app::{
    app_install, app_updates, app_version, player_message::player_message,
    player_notice::PlayerNotice,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError, sync_channel},
    thread,
    time::Duration,
};

type Checked = Result<Option<app_updates::UpdateOffer>, String>;

enum Prepared {
    /// Verified and copied next to the installed app.
    Staged {
        placement: app_install::Placement,
        version: String,
    },
    /// Portwyn can't replace itself here; the player drags the new copy.
    Manual { dmg: PathBuf, version: String },
    /// The waiting copy was unusable and is gone.
    Nothing,
}

enum InstallNotice {
    Ready,
    Manual(PathBuf, String),
    /// With the reason, when the player can act on it.
    Failed(Option<String>),
}

#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // Independent steps of one flow.
struct State {
    started: bool,
    explicit: bool,
    check: Option<Receiver<Checked>>,
    /// An automatic offer waiting for a calm moment.
    waiting: Option<app_updates::UpdateOffer>,
    install: Option<Receiver<anyhow::Result<Prepared>>>,
    install_explicit: bool,
    /// `install` checks the copy from an earlier launch; nothing downloads.
    checking_copy: bool,
    waiting_install: Option<InstallNotice>,
    staged: Option<(app_install::Placement, String)>,
    install_on_quit: bool,
    relaunch: bool,
    /// Install and Relaunch already asked; Quit doesn't ask again.
    quit_confirmed: bool,
    observer: Option<Retained<TerminationObserver>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

define_class!(
    // SAFETY: a plain NSObject that only receives the will-terminate notice.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct TerminationObserver;

    impl TerminationObserver {
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &AnyObject) {
            app_updates::stop(Duration::from_secs(3));
            finish_install();
        }
    }
);

/// Swap in a staged update while Portwyn exits; Linux is already shut down.
fn finish_install() {
    let (staged, relaunch) = STATE.with_borrow_mut(|state| {
        (
            state.install_on_quit.then(|| state.staged.take()).flatten(),
            state.relaunch,
        )
    });
    let Some((placement, version)) = staged else {
        return;
    };
    let Some(work) = work_dir() else {
        return;
    };
    match app_install::swap_selected(&work, &placement, app_version::current(), &version) {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            eprintln!("PORTWYN_UPDATE_INSTALL_FAILED:{error:#}");
            return;
        }
    }
    if relaunch && let Err(error) = app_install::relaunch(&work, &placement) {
        eprintln!("PORTWYN_UPDATE_RELAUNCH_FAILED:{error:#}");
    }
}

thread_local! {
    static WORK: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn work_dir() -> Option<PathBuf> {
    WORK.with_borrow(Clone::clone)
}

fn bundle_id() -> String {
    NSBundle::mainBundle()
        .bundleIdentifier()
        .map_or_else(|| "app.portwyn.vm".to_owned(), |id| id.to_string())
}

fn bundle_path() -> PathBuf {
    PathBuf::from(NSBundle::mainBundle().bundlePath().to_string())
}

fn alert(mtm: MainThreadMarker, title: &str, text: &str, buttons: &[&str]) -> Retained<NSAlert> {
    let alert = super::alert_ui::alert(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    for button in buttons {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    alert
}

fn open_url(url: &str) {
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

/// The player already agreed to quit; the next Quit doesn't ask again.
pub(super) fn skip_quit_question() {
    STATE.with_borrow_mut(|state| state.quit_confirmed = true);
}

/// **Install and Relaunch** was for the quit that didn't happen. The update
/// still installs at the next one.
pub(super) fn quit_cancelled() {
    STATE.with_borrow_mut(|state| state.relaunch = false);
}

/// Quit after **Install and Relaunch** skips the quit question once.
pub(super) fn take_quit_confirmed() -> bool {
    STATE.with_borrow_mut(|state| std::mem::take(&mut state.quit_confirmed))
}

/// A copy finished in an earlier launch is checked again, then offered as
/// ready. Nothing installs before the player agrees.
fn offer_waiting_copy(work: PathBuf) {
    let bundle = bundle_path();
    let Ok(placement) = app_install::placement(&bundle) else {
        return;
    };
    let version = match app_install::waiting_selected(&work, &placement, app_version::current()) {
        Ok(Some(version)) => version,
        Ok(None) => return,
        Err(error) => {
            eprintln!("Portwyn couldn't remove an unused update: {error:#}");
            return;
        }
    };
    let bundle_id = bundle_id();
    let (sender, receiver) = sync_channel(1);
    STATE.with_borrow_mut(|state| {
        state.install = Some(receiver);
        state.checking_copy = true;
    });
    thread::spawn(move || {
        let checked = app_install::team_identifier(&bundle)
            .context("this app has no Developer ID")
            .and_then(|team| {
                app_install::verify_app(&placement.staged, &team, &bundle_id, &version)
            });
        match checked {
            Ok(()) => {
                let _ = sender.send(Ok(Prepared::Staged { placement, version }));
            }
            Err(error) => {
                eprintln!("Portwyn removed a waiting update: {error:#}");
                if let Err(error) = app_install::discard(&work, &placement) {
                    eprintln!("Portwyn couldn't remove an unused update: {error:#}");
                }
                let _ = sender.send(Ok(Prepared::Nothing));
            }
        }
    });
}

impl AppDelegate {
    fn update_allowed(&self, target: &str) -> bool {
        self.ivars().model.borrow().as_ref().is_some_and(|model| {
            model
                .preferences()
                .updates
                .admits_version(app_version::current(), target)
        })
    }

    /// Cancel an earlier install-on-quit choice immediately when its channel is no longer selected.
    pub(super) fn update_channel_changed(&self) {
        let stale = STATE.with_borrow_mut(|state| {
            if state
                .waiting
                .as_ref()
                .is_some_and(|offer| !self.update_allowed(&offer.feed.version))
            {
                state.waiting = None;
            }
            if state
                .staged
                .as_ref()
                .is_none_or(|(_, version)| self.update_allowed(version))
            {
                return None;
            }
            state.install_on_quit = false;
            state.relaunch = false;
            state.quit_confirmed = false;
            state.waiting_install = None;
            state.staged.take()
        });
        if let Some((placement, version)) = stale {
            if let Some(work) = work_dir()
                && let Err(error) = app_install::discard(&work, &placement)
            {
                eprintln!("Portwyn couldn't remove an unused update: {error:#}");
            }
            self.refresh(PlayerNotice::Notice(format!(
                "Portwyn {version} is no longer scheduled to install on this update channel."
            )));
        }
    }

    /// **Check for Updates…**
    pub(super) fn check_for_updates_now(&self) {
        // Don't repeat a queued offer or an old failure after a manual check.
        let pending = STATE.with_borrow_mut(|state| {
            state.waiting = None;
            let pending = state
                .waiting_install
                .take()
                .filter(|notice| !matches!(notice, InstallNotice::Failed(_)));
            state.explicit = pending.is_none();
            pending
        });
        if let Some(notice) = pending {
            return self.show_install_notice(notice, true);
        }
        self.start_app_update();
    }

    /// Portwyn → **About Portwyn**, with the full version such as 0.1.0-alpha.1.
    pub(super) fn show_about(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        let keys = [
            &*NSString::from_str("ApplicationVersion"),
            &*NSString::from_str("Version"),
        ];
        // An empty Version hides the bundle build number.
        let values: [Retained<AnyObject>; 2] = [
            Retained::into_super(Retained::into_super(NSString::from_str(
                app_version::current(),
            ))),
            Retained::into_super(Retained::into_super(NSString::from_str(""))),
        ];
        let options = NSDictionary::from_retained_objects(&keys, &values);
        // SAFETY: both keys are NSAboutPanelOption strings with string values.
        unsafe { app.orderFrontStandardAboutPanelWithOptions(&options) };
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    fn start_app_update(&self) {
        if app_version::release_tag().is_none() {
            if STATE.with_borrow_mut(|state| std::mem::take(&mut state.explicit)) {
                alert(self.mtm(), "Updates Aren’t Available in This Build",
                    "This copy doesn’t have a release update configuration. Install an official Portwyn release to receive updates.",
                    &["OK"]).runModal();
            }
            return;
        }
        let busy = STATE.with_borrow(|state| {
            (
                state.check.is_some(),
                state.install.is_some(),
                state.staged.is_some(),
            )
        });
        match busy {
            (true, ..) => return,
            // `poll_install_worker` offers the copy or looks for an update.
            (_, true, _) if STATE.with_borrow(|state| state.checking_copy) => {
                if STATE.with_borrow(|state| state.explicit) {
                    self.refresh(PlayerNotice::Progress("Checking for updates…".into()));
                }
                return;
            }
            (_, true, _) => {
                STATE.with_borrow_mut(|state| state.explicit = false);
                self.refresh(PlayerNotice::Progress("Downloading the update…".into()));
                return;
            }
            (_, _, true) => {
                STATE.with_borrow_mut(|state| state.explicit = false);
                self.present_ready(true);
                return;
            }
            _ => {}
        }
        let Some(channel) = self
            .ivars()
            .model
            .borrow()
            .as_ref()
            .map(|model| model.preferences().updates.clone())
        else {
            return;
        };
        let config = self.ivars().resources.update_config();
        let application_support = self.ivars().application_support.clone();
        let (sender, receiver) = sync_channel(1);
        STATE.with_borrow_mut(|state| state.check = Some(receiver));
        if STATE.with_borrow(|state| state.explicit) {
            self.refresh(PlayerNotice::Progress("Checking for updates…".into()));
        }
        thread::spawn(move || {
            let result = app_updates::check(&config, &application_support, &channel)
                .map_err(|error| format!("{error:#}"));
            let _ = sender.send(result);
        });
    }

    /// An update check or install is in flight.
    pub(super) fn app_update_busy() -> bool {
        STATE.with(|state| {
            state.try_borrow().map_or(true, |state| {
                state.check.is_some() || state.install.is_some()
            })
        })
    }

    /// Called from the lifecycle timer.
    pub(super) fn poll_app_update(&self) {
        if !STATE.with_borrow_mut(|state| std::mem::replace(&mut state.started, true)) {
            self.on_first_update_poll();
        }
        self.poll_install_worker();
        self.poll_update_check();
        if !self.calm_for_offer() {
            return;
        }
        if let Some(notice) = STATE.with_borrow_mut(|state| state.waiting_install.take()) {
            return self.show_install_notice(notice, false);
        }
        if let Some(offer) = STATE.with_borrow_mut(|state| state.waiting.take()) {
            self.offer_update(offer, false);
        }
    }

    fn on_first_update_poll(&self) {
        // A test copy shares the data root but must not acknowledge, remove or
        // stage updates that belong to the player's configured release app.
        if app_version::release_tag().is_none() {
            return;
        }
        let work = app_updates::work_dir(&self.ivars().application_support).ok();
        WORK.with_borrow_mut(|slot| slot.clone_from(&work));
        if let Some(work) = &work {
            app_install::launched(work, app_version::current());
        }
        self.watch_termination();
        if let Some(work) = work {
            app_install::clear_mounts(&work);
            offer_waiting_copy(work);
        }
        if self.checks_at_startup() {
            self.start_app_update();
        }
    }

    fn checks_at_startup(&self) -> bool {
        self.ivars()
            .model
            .borrow()
            .as_ref()
            .is_some_and(|model| model.preferences().updates.check_at_startup)
    }

    /// Automatic offers wait until setup is done, no game is in front and
    /// nothing else is asking the player.
    fn calm_for_offer(&self) -> bool {
        let app = NSApplication::sharedApplication(self.mtm());
        app.isActive()
            && app.modalWindow().is_none()
            && app
                .windows()
                .iter()
                .all(|window| window.attachedSheet().is_none())
            && self.ivars().crash_sheet.borrow().is_none()
            && self.ivars().boot_preparation.borrow().is_none()
            && !self.ivars().termination_pending.get()
            && !self.ivars().controller.borrow().game_in_front()
            && self
                .ivars()
                .home_views
                .get()
                .is_some_and(|home| home.window.attachedSheet().is_none())
    }

    fn poll_update_check(&self) {
        let result = STATE.with_borrow(|state| {
            state
                .check
                .as_ref()
                .and_then(|receiver| match receiver.try_recv() {
                    Ok(result) => Some(result),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Err("update worker ended".into())),
                })
        });
        let Some(result) = result else {
            return;
        };
        let explicit = STATE.with_borrow_mut(|state| {
            state.check = None;
            std::mem::take(&mut state.explicit)
        });
        let mtm = self.mtm();
        match result {
            Ok(Some(offer)) => {
                if !self.update_allowed(&offer.feed.version) {
                    self.refresh(PlayerNotice::Quiet);
                    if self.checks_at_startup() || explicit {
                        STATE.with_borrow_mut(|state| state.explicit = explicit);
                        self.start_app_update();
                    }
                } else if explicit {
                    self.refresh(PlayerNotice::Quiet);
                    self.offer_update(offer, true);
                } else {
                    STATE.with_borrow_mut(|state| state.waiting = Some(offer));
                }
            }
            Ok(None) => {
                if explicit {
                    self.refresh(PlayerNotice::Quiet);
                    alert(
                        mtm,
                        "Portwyn Is Up to Date",
                        &format!(
                            "You have Portwyn {}, the newest version for your update channel.",
                            app_version::current()
                        ),
                        &["OK"],
                    )
                    .runModal();
                }
            }
            Err(error) => {
                eprintln!("PORTWYN_UPDATE_CHECK_FAILED:{error}");
                if explicit {
                    self.refresh(PlayerNotice::Quiet);
                    alert(
                        mtm,
                        "Couldn’t Check for Updates",
                        "Check your internet connection and try again in a few minutes.",
                        &["OK"],
                    )
                    .runModal();
                }
            }
        }
    }

    fn offer_update(&self, offer: app_updates::UpdateOffer, explicit: bool) {
        if !self.update_allowed(&offer.feed.version) {
            return;
        }
        let mtm = self.mtm();
        let size = app_updates::size_label(offer.feed.size);
        let text = format!(
            "You have Portwyn {}. The download is {size}.",
            app_version::current()
        );
        let has_notes = !offer.notes.is_empty();
        let mut buttons = vec!["Install Update", "Later"];
        if !has_notes && offer.page.is_some() {
            buttons.push("What’s New");
        }
        let question = alert(
            mtm,
            &format!("Portwyn {} Is Available", offer.feed.version),
            &text,
            &buttons,
        );
        if has_notes {
            let (scroll, _) = telemetry_ui::text_view(
                mtm,
                NSRect::new(NSPoint::ZERO, NSSize::new(440.0, 200.0)),
                &offer.notes,
                false,
            );
            question.setAccessoryView(Some(&scroll));
        }
        if explicit {
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        }
        match question.runModal() {
            1000 => self.begin_install(offer.feed, explicit),
            1002 => {
                if let Some(page) = &offer.page {
                    open_url(page);
                }
            }
            _ => {}
        }
    }

    fn begin_install(&self, feed: portwyn_core::updates::UpdateFeed, explicit: bool) {
        if !self.update_allowed(&feed.version) || STATE.with_borrow(|state| state.install.is_some())
        {
            return;
        }
        let application_support = self.ivars().application_support.clone();
        let bundle = bundle_path();
        let bundle_id = bundle_id();
        let (sender, receiver) = sync_channel(1);
        STATE.with_borrow_mut(|state| {
            state.install = Some(receiver);
            state.install_explicit = explicit;
            state.waiting_install = None;
        });
        self.refresh(PlayerNotice::Progress(format!(
            "Downloading Portwyn {}…",
            feed.version
        )));
        thread::spawn(move || {
            let _work = app_updates::Work::begin();
            let result = (|| -> anyhow::Result<Prepared> {
                let dmg = app_updates::download(&application_support, &feed, &bundle)?;
                let work = app_updates::work_dir(&application_support)?;
                let placement = match app_install::placement(&bundle) {
                    Ok(placement) => placement,
                    Err(reason) => {
                        eprintln!("Portwyn can't update itself in place: {reason:?}");
                        return Ok(Prepared::Manual {
                            dmg,
                            version: feed.version,
                        });
                    }
                };
                let Some(team) = app_install::team_identifier(&bundle) else {
                    eprintln!(
                        "Portwyn can't update itself in place: {:?}",
                        app_install::Manual::Unsigned
                    );
                    return Ok(Prepared::Manual {
                        dmg,
                        version: feed.version,
                    });
                };
                app_install::stage(&dmg, &work, &placement, &team, &bundle_id, &feed.version)?;
                // The copy next to the app replaces the image.
                let _ = std::fs::remove_file(&dmg);
                Ok(Prepared::Staged {
                    placement,
                    version: feed.version.clone(),
                })
            })();
            let _ = sender.send(result);
        });
    }

    fn poll_install_worker(&self) {
        let result = STATE.with_borrow(|state| {
            state
                .install
                .as_ref()
                .and_then(|receiver| match receiver.try_recv() {
                    Ok(result) => Some(result),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => {
                        Some(Err(anyhow::anyhow!("update download ended")))
                    }
                })
        });
        let Some(result) = result else {
            return;
        };
        let nothing = matches!(result, Ok(Prepared::Nothing));
        let explicit = STATE.with_borrow_mut(|state| {
            state.install = None;
            let checking_copy = std::mem::take(&mut state.checking_copy);
            let asked = checking_copy && !nothing && std::mem::take(&mut state.explicit);
            std::mem::take(&mut state.install_explicit) || asked
        });
        self.refresh(PlayerNotice::Quiet);
        let notice = match result {
            Ok(Prepared::Staged { placement, version }) => {
                STATE.with_borrow_mut(|state| state.staged = Some((placement, version)));
                self.update_channel_changed();
                if STATE.with_borrow(|state| state.staged.is_none()) {
                    // A stale restored stage shouldn't hide a newer update on
                    // the channel the player wants now.
                    if self.checks_at_startup() || explicit {
                        STATE.with_borrow_mut(|state| state.explicit = explicit);
                        self.start_app_update();
                    }
                    return;
                }
                InstallNotice::Ready
            }
            Ok(Prepared::Manual { dmg, version }) => InstallNotice::Manual(dmg, version),
            Ok(Prepared::Nothing) => {
                if self.checks_at_startup() || STATE.with_borrow(|state| state.explicit) {
                    self.start_app_update();
                }
                return;
            }
            Err(error) => {
                eprintln!("PORTWYN_UPDATE_DOWNLOAD_FAILED:{error:#}");
                InstallNotice::Failed(player_message(&error).map(str::to_owned))
            }
        };
        if explicit {
            self.show_install_notice(notice, true);
        } else {
            STATE.with_borrow_mut(|state| state.waiting_install = Some(notice));
        }
    }

    fn show_install_notice(&self, notice: InstallNotice, explicit: bool) {
        match notice {
            InstallNotice::Ready => self.present_ready(explicit),
            InstallNotice::Manual(dmg, version) => {
                if self.update_allowed(&version) {
                    self.present_manual(&dmg);
                } else if let Err(error) = std::fs::remove_file(dmg) {
                    eprintln!("Portwyn couldn't remove an unused disk image: {error:#}");
                }
            }
            InstallNotice::Failed(reason) => self.present_install_failure(reason.as_deref()),
        }
    }

    fn watch_termination(&self) {
        if STATE.with_borrow(|state| state.observer.is_some()) {
            return;
        }
        let observer: Retained<TerminationObserver> =
            // SAFETY: plain NSObject init on the main thread.
            unsafe { msg_send![TerminationObserver::alloc(self.mtm()), init] };
        // SAFETY: the observer implements the selector and lives in STATE
        // for the rest of the process.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &observer,
                sel!(applicationWillTerminate:),
                Some(objc2_app_kit::NSApplicationWillTerminateNotification),
                None,
            );
        }
        STATE.with_borrow_mut(|state| state.observer = Some(observer));
    }

    fn present_ready(&self, explicit: bool) {
        self.update_channel_changed();
        let Some(version) = STATE.with_borrow_mut(|state| {
            state.waiting_install = None;
            state.staged.as_ref().map(|s| s.1.clone())
        }) else {
            return;
        };
        let running = self.ivars().controller.borrow().owns_process();
        let text = if running {
            "Portwyn will close your games, install the update and open again. Save your game first."
        } else {
            "Portwyn will install the update and open again."
        };
        let ready = alert(
            self.mtm(),
            &format!("Portwyn {version} Is Ready to Install"),
            text,
            &["Install and Relaunch", "Later"],
        );
        if explicit {
            #[allow(deprecated)]
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
        }
        let now = ready.runModal() == 1000;
        STATE.with_borrow_mut(|state| {
            state.install_on_quit = true;
            state.relaunch = now;
            state.quit_confirmed = now;
        });
        if now {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        } else {
            self.refresh(PlayerNotice::Notice(
                "The update installs when you quit Portwyn.".into(),
            ));
        }
    }

    fn present_install_failure(&self, reason: Option<&str>) {
        alert(
            self.mtm(),
            "Couldn’t Install the Update",
            reason
                .unwrap_or("The download didn’t finish or couldn’t be verified. Try again later."),
            &["OK"],
        )
        .runModal();
    }

    fn present_manual(&self, dmg: &std::path::Path) {
        let sheet = alert(
            self.mtm(),
            "Install the Update",
            "Portwyn can’t replace itself where it is. Open the disk image, quit Portwyn, then drag Portwyn to Applications, replacing the old one.",
            &["Open Disk Image", "Later"],
        );
        if sheet.runModal() == 1000 {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&dmg.to_string_lossy()));
            NSWorkspace::sharedWorkspace().openURL(&url);
        }
    }
}
