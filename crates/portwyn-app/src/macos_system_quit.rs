//! Quitting for a Mac restart, shutdown or logout. The decisions live in
//! `portwyn_app::system_quit`; this file reads the quit reason from `AppKit` and
//! keeps the wait bounded.
use super::{AppDelegate, DefinedClass, Instant};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send, sel};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};
use portwyn_app::player_notice::PlayerNotice;
use portwyn_app::{
    disk_recovery::VmDiskState,
    home_state::{AfterShutdown, after_shutdown},
    system_quit::{self, QuitReason, WindowHold},
};
use std::cell::RefCell;

#[derive(Default)]
struct State {
    power_off_at: Option<Instant>,
    /// Set while the Mac, not the player, is quitting Portwyn.
    reason: Option<QuitReason>,
    /// When an unanswered quit question continues by itself.
    prompt_deadline: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

impl AppDelegate {
    /// `NSWorkspaceWillPowerOffNotification`: macOS is about to ask every
    /// app to quit for a restart, shutdown or logout.
    pub(super) fn note_power_off() {
        STATE.with_borrow_mut(|state| state.power_off_at = Some(Instant::now()));
    }

    /// Why `AppKit` is asking Portwyn to quit, from the current quit event.
    pub(super) fn quit_reason() -> QuitReason {
        let code = MainThreadMarker::new().and_then(system_quit::current_quit_code);
        let now = Instant::now();
        let reason =
            QuitReason::from_event(code, STATE.with_borrow(|state| state.power_off_at), now);
        STATE.with_borrow_mut(|state| state.reason = reason.is_system().then_some(reason));
        if reason.is_system() {
            eprintln!("macOS asked Portwyn to quit: {reason:?}");
            crate::presentation_host::hold_windows(WindowHold::home_asked);
        }
        reason
    }

    /// `AppKit` refuses a second quit while Portwyn answers the first, which
    /// would cancel a Mac shutdown. It installs its own handler earlier in
    /// launch, so this runs after that.
    pub(super) fn handle_quit_events(&self) {
        // SAFETY: the delegate lives as long as the app and implements the
        // selector with the event and reply `NSAppleEventManager` passes.
        unsafe {
            let manager = NSAppleEventManager::sharedAppleEventManager();
            let () = msg_send![
                &*manager,
                setEventHandler: self,
                andSelector: sel!(quitEvent:reply:),
                forEventClass: system_quit::CORE_EVENT_CLASS,
                andEventID: system_quit::QUIT_EVENT
            ];
        }
    }

    pub(super) fn answer_quit_event(&self, reply: &NSAppleEventDescriptor) {
        let asking = self.ivars().quit_alert_window.borrow().is_some();
        let pending = self.ivars().termination_pending.get();
        let accepted = if asking || pending {
            // The first quit stays open. The Mac's own then also answers an
            // open question after `PROMPT_TIMEOUT`.
            let reason = Self::quit_reason_or(STATE.with_borrow(|state| state.reason));
            if asking {
                self.arm_quit_prompt(reason);
            }
            system_quit::accepts_another_quit(reason, pending)
        } else {
            // Returns only when the quit was refused.
            NSApplication::sharedApplication(self.mtm()).terminate(None);
            false
        };
        if !accepted {
            // SAFETY: on the main thread with the live reply descriptor;
            // `setParamDescriptor:forKeyword:` takes a 32-bit `AEKeyword`.
            unsafe {
                let refused =
                    NSAppleEventDescriptor::descriptorWithInt32(system_quit::USER_CANCELED);
                let () = msg_send![reply, setParamDescriptor: &*refused, forKeyword: system_quit::ERROR_KEYWORD];
            }
        }
    }

    /// The new event's reason; a quit without one keeps what the Mac said.
    fn quit_reason_or(before: Option<QuitReason>) -> QuitReason {
        let reason = Self::quit_reason();
        match before {
            Some(before) if !reason.is_system() => {
                STATE.with_borrow_mut(|state| state.reason = Some(before));
                before
            }
            _ => reason,
        }
    }

    /// Before the quit question runs: the Mac's question comes to the front
    /// and answers itself after `PROMPT_TIMEOUT`.
    pub(super) fn arm_quit_prompt(&self, reason: QuitReason) {
        if !reason.is_system() {
            return;
        }
        STATE.with_borrow_mut(|state| {
            state.prompt_deadline = Some(Instant::now() + system_quit::PROMPT_TIMEOUT);
        });
        let app = NSApplication::sharedApplication(self.mtm());
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    pub(super) fn disarm_quit_prompt() {
        STATE.with_borrow_mut(|state| state.prompt_deadline = None);
    }

    /// The player cancelled, or Portwyn told macOS it can't quit yet. True if
    /// that quit would have removed Portwyn's data.
    pub(super) fn end_system_quit() -> bool {
        super::updates_ui::quit_cancelled();
        crate::presentation_host::hold_windows(WindowHold::ended);
        STATE.with_borrow_mut(|state| *state = State::default());
        super::data_ui::cancel_removal()
    }

    pub(super) fn last_shutdown_running(&self) -> bool {
        matches!(
            self.ivars()
                .controller
                .borrow()
                .default_disk_state(&self.ivars().disks),
            VmDiskState::ShuttingDown { .. }
        )
    }

    /// From the lifecycle timer: start once the last session has let go of
    /// the disk. If Linux didn't shut down cleanly, Home offers the repair.
    pub(super) fn poll_last_shutdown(&self) {
        if !self.ivars().start_after_shutdown.get()
            || self.ivars().termination_pending.get()
            || self.last_shutdown_running()
        {
            return;
        }
        self.ivars().start_after_shutdown.set(false);
        let cleaning = self.ivars().storage_worker.borrow().is_some();
        match after_shutdown(self.may_auto_boot(), cleaning) {
            AfterShutdown::Start => self.start_vm(sel!(startVm:), self),
            AfterShutdown::AfterCleanup => {
                self.ivars().start_after_cleanup.set(true);
                self.refresh(PlayerNotice::Progress("Getting Portwyn ready…".into()));
            }
            AfterShutdown::Stay => self.refresh(self.initial_home_message()),
        }
    }

    /// From the lifecycle timer, which also runs during modal alerts.
    pub(super) fn poll_system_quit(&self) {
        let now = Instant::now();
        let (reason, deadline) = STATE.with_borrow(|state| (state.reason, state.prompt_deadline));
        let app = NSApplication::sharedApplication(self.mtm());
        if deadline.is_some_and(|deadline| now >= deadline) {
            Self::disarm_quit_prompt();
            if let Some(window) = self.ivars().quit_alert_window.borrow().as_ref()
                && app.modalWindow().as_deref() == Some(window.as_ref())
            {
                eprintln!("quit question unanswered; continuing the Mac's quit");
                app.stopModalWithCode(objc2_app_kit::NSAlertFirstButtonReturn);
            }
        }
        // An alert that was open when the quit was accepted has nothing left to
        // ask. It ends with the app, or comes back if the quit fails.
        if self.ivars().termination_pending.get()
            && let Some(window) = app.modalWindow()
            && window.isVisible()
        {
            window.orderOut(None);
        }
        // Linux hasn't shut down within Quit's deadline. Answer macOS now
        // rather than hold its restart open or leave the disk unclean; Home
        // offers Force Stop as for any stalled Quit. The player's own quit
        // ends here too when an alert is open: it blocks Home's buttons until
        // it is answered.
        if (reason.is_some() || app.modalWindow().is_some())
            && self.ivars().termination_pending.get()
            && self.ivars().controller.borrow().quit_stalled()
        {
            let kept_data = Self::end_system_quit();
            self.ivars().termination_pending.set(false);
            eprintln!("Linux shutdown stalled; Portwyn can't quit yet");
            app.replyToApplicationShouldTerminate(false);
            self.show_main_window();
            if let Some(window) = app.modalWindow() {
                window.makeKeyAndOrderFront(None);
            }
            self.refresh(PlayerNotice::Quiet);
            self.explain_refused_quit(system_quit::stalled_notice(
                reason.unwrap_or(QuitReason::App),
                kept_data,
            ));
        }
    }
}
