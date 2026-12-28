//! Quitting because the Mac restarts, shuts down or logs out.
//!
//! macOS sends the quit Apple event with a reason, and posts
//! `NSWorkspaceWillPowerOffNotification` first. Portwyn then shuts Linux down
//! cleanly before it quits, asks only while a game is open, and never holds
//! up the Mac without an answer: an unanswered question continues on its
//! own, and a shutdown that stalls cancels the restart rather than leave the
//! disk unclean.

use crate::home_state::QuitPrompt;
use std::time::{Duration, Instant};

/// An unanswered question continues the restart after this long.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
/// A power-off notification this recent marks the next quit as the Mac's.
const POWER_OFF_WINDOW: Duration = Duration::from_secs(120);

/// `keyAEQuitReason`: the attribute holding the reason in a quit event.
pub const QUIT_REASON_KEYWORD: u32 = u32::from_be_bytes(*b"why?");

pub const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
pub const QUIT_EVENT: u32 = u32::from_be_bytes(*b"quit");
/// `keyErrorNumber` and `userCanceledErr`: how a reply refuses a quit.
pub const ERROR_KEYWORD: u32 = u32::from_be_bytes(*b"errn");
pub const USER_CANCELED: i32 = -128;

/// The answer to a quit that arrives during another one. The Mac's is accepted
/// while the question is open: it answers itself in time, and Cancel keeps
/// Portwyn running, which macOS then reports.
#[must_use]
pub const fn accepts_another_quit(reason: QuitReason, already_quitting: bool) -> bool {
    already_quitting || reason.is_system()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitReason {
    /// **Quit**, the close button or the Dock.
    App,
    LogOut,
    Restart,
    ShutDown,
    /// macOS announced a power-off but didn't say which.
    PowerOff,
}

impl QuitReason {
    /// From the quit event's reason code and a recent power-off
    /// notification.
    #[must_use]
    pub fn from_event(code: Option<u32>, power_off_at: Option<Instant>, now: Instant) -> Self {
        match code.map(u32::to_be_bytes).as_ref() {
            Some(b"logo" | b"rlgo") => Self::LogOut,
            Some(b"rrst" | b"rest") => Self::Restart,
            Some(b"rsdn" | b"shut") => Self::ShutDown,
            _ if power_off_at
                .is_some_and(|at| now.saturating_duration_since(at) < POWER_OFF_WINDOW) =>
            {
                Self::PowerOff
            }
            _ => Self::App,
        }
    }

    #[must_use]
    pub const fn is_system(self) -> bool {
        !matches!(self, Self::App)
    }

    const fn action(self) -> &'static str {
        match self {
            Self::App => "quit",
            Self::LogOut => "log out",
            Self::Restart => "restart",
            Self::ShutDown | Self::PowerOff => "shut down",
        }
    }
}

/// What the current quit event gives as its reason. Main thread only.
#[cfg(target_os = "macos")]
#[must_use]
pub fn current_quit_code(_mtm: objc2::MainThreadMarker) -> Option<u32> {
    use objc2::{msg_send, rc::Retained};
    use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};
    let event = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent()?;
    // SAFETY: on the main thread while AppKit handles the quit event.
    // `attributeDescriptorForKeyword:` takes an `AEKeyword` (a 32-bit code)
    // and returns a descriptor or nil; objc2 binds it only with CoreServices.
    let reason: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![&*event, attributeDescriptorForKeyword: QUIT_REASON_KEYWORD] };
    reason.map(|reason| reason.enumCodeValue())
}

/// How a popped-out app's own Mac app answers a quit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperQuit {
    /// Close the guest's windows, then exit.
    CloseWindows,
    /// Leave the guest alone: refusing would cancel the Mac's shutdown, and
    /// closing could end a game before Home has asked about it.
    LeaveToHome,
    Exit,
}

#[must_use]
pub const fn helper_quit(reason: QuitReason, has_windows: bool) -> HelperQuit {
    match (reason.is_system(), has_windows) {
        (true, _) => HelperQuit::LeaveToHome,
        (false, true) => HelperQuit::CloseWindows,
        (false, false) => HelperQuit::Exit,
    }
}

/// How long popped-out windows wait for Home's own quit after the Mac quit
/// their app. Another app may have cancelled the shutdown before then.
const HELPER_QUIT_WINDOW: Duration = Duration::from_secs(20);

/// Keeps popped-out windows from opening again while the Mac quits.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowHold {
    home_asked: bool,
    helper_left: Option<Instant>,
}

impl WindowHold {
    pub const fn helper_left(&mut self, now: Instant) {
        self.helper_left = Some(now);
    }

    /// Lasts until Home quits or `ended`.
    pub const fn home_asked(&mut self) {
        self.home_asked = true;
    }

    /// The player cancelled, or Home told macOS it can't quit.
    pub fn ended(&mut self) {
        *self = Self::default();
    }

    #[must_use]
    pub fn holds(&self, now: Instant) -> bool {
        self.home_asked
            || self
                .helper_left
                .is_some_and(|at| now.saturating_duration_since(at) < HELPER_QUIT_WINDOW)
    }
}

/// The question before quitting: Quit's own for the player's quit; for the
/// Mac's, only while a game is open, and it continues by itself after
/// `PROMPT_TIMEOUT`.
#[must_use]
pub const fn prompt(
    reason: QuitReason,
    owns_process: bool,
    game_running: bool,
    quitting: bool,
) -> Option<QuitPrompt> {
    if !reason.is_system() {
        return crate::home_state::quit_prompt(owns_process, game_running, quitting);
    }
    if !(owns_process && game_running && !quitting) {
        return None;
    }
    let message = "Portwyn will close your game first. Unsaved progress may be lost. If you don’t choose, it continues in 30 seconds.";
    Some(match reason {
        QuitReason::LogOut => QuitPrompt {
            title: "You’re logging out",
            message,
            confirm: "Log Out",
            cancel: "Cancel",
        },
        QuitReason::Restart => QuitPrompt {
            title: "Your Mac is restarting",
            message,
            confirm: "Restart",
            cancel: "Cancel",
        },
        QuitReason::ShutDown | QuitReason::PowerOff | QuitReason::App => QuitPrompt {
            title: "Your Mac is shutting down",
            message,
            confirm: "Shut Down",
            cancel: "Cancel",
        },
    })
}

/// Shown when Linux didn't shut down in time and Portwyn let macOS know it
/// can't quit yet, so the Mac stays on with the disk safe.
#[must_use]
pub fn stalled_notice(reason: QuitReason, kept_data: bool) -> String {
    let kept = if kept_data {
        " Portwyn’s data wasn’t removed."
    } else {
        ""
    };
    let who = if reason.is_system() {
        "your Mac"
    } else {
        "Portwyn"
    };
    format!(
        "Linux didn’t shut down in time, so {who} didn’t {}. Wait for Portwyn to finish, or choose Force Stop, then try again.{kept}",
        reason.action()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: [u8; 4]) -> u32 {
        u32::from_be_bytes(text)
    }

    #[test]
    fn reads_the_reason_macos_gives() {
        let now = Instant::now();
        assert_eq!(
            QuitReason::from_event(Some(code(*b"rest")), None, now),
            QuitReason::Restart
        );
        assert_eq!(
            QuitReason::from_event(Some(code(*b"rrst")), None, now),
            QuitReason::Restart
        );
        assert_eq!(
            QuitReason::from_event(Some(code(*b"shut")), None, now),
            QuitReason::ShutDown
        );
        assert_eq!(
            QuitReason::from_event(Some(code(*b"rsdn")), None, now),
            QuitReason::ShutDown
        );
        assert_eq!(
            QuitReason::from_event(Some(code(*b"logo")), None, now),
            QuitReason::LogOut
        );
        assert_eq!(
            QuitReason::from_event(Some(code(*b"rlgo")), None, now),
            QuitReason::LogOut
        );
        assert_eq!(QuitReason::from_event(None, None, now), QuitReason::App);
        assert_eq!(
            QuitReason::from_event(Some(code(*b"quia")), None, now),
            QuitReason::App
        );
        // No reason, but macOS just announced a power-off.
        assert_eq!(
            QuitReason::from_event(None, Some(now), now + Duration::from_secs(5)),
            QuitReason::PowerOff
        );
        assert_eq!(
            QuitReason::from_event(None, Some(now), now + POWER_OFF_WINDOW),
            QuitReason::App
        );
        assert_eq!(QUIT_REASON_KEYWORD, 0x7768_793f);
    }

    #[test]
    fn a_popped_out_app_never_refuses_the_macs_quit() {
        for reason in [
            QuitReason::Restart,
            QuitReason::ShutDown,
            QuitReason::LogOut,
            QuitReason::PowerOff,
        ] {
            assert_eq!(helper_quit(reason, true), HelperQuit::LeaveToHome);
        }
        assert_eq!(helper_quit(QuitReason::App, true), HelperQuit::CloseWindows);
        assert_eq!(helper_quit(QuitReason::App, false), HelperQuit::Exit);
    }

    #[test]
    fn popped_out_windows_stay_away_until_the_macs_quit_is_over() {
        let now = Instant::now();
        let later = now + HELPER_QUIT_WINDOW;
        let mut hold = WindowHold::default();
        assert!(!hold.holds(now));
        // Another app cancelled before Home was asked.
        hold.helper_left(now);
        assert!(hold.holds(now) && !hold.holds(later));
        // Home was asked, before or after the helper: its answer decides.
        hold.home_asked();
        assert!(hold.holds(later));
        hold.helper_left(now);
        assert!(hold.holds(later));
        hold.ended();
        assert!(!hold.holds(now));
    }

    #[test]
    fn a_mac_shutdown_is_accepted_while_the_quit_question_is_open() {
        for reason in [
            QuitReason::Restart,
            QuitReason::ShutDown,
            QuitReason::LogOut,
            QuitReason::PowerOff,
        ] {
            assert!(accepts_another_quit(reason, false));
        }
        assert!(!accepts_another_quit(QuitReason::App, false));
        assert!(accepts_another_quit(QuitReason::App, true));
        assert_eq!(CORE_EVENT_CLASS, 0x6165_7674);
        assert_eq!(QUIT_EVENT, 0x7175_6974);
        assert_eq!(ERROR_KEYWORD, 0x6572_726e);
    }

    #[test]
    fn asks_once_and_only_while_a_game_is_open() {
        for reason in [
            QuitReason::Restart,
            QuitReason::ShutDown,
            QuitReason::LogOut,
            QuitReason::PowerOff,
        ] {
            let asked = prompt(reason, true, true, false).unwrap();
            assert!(asked.message.contains("30 seconds"));
            assert_eq!(asked.cancel, "Cancel");
            assert!(prompt(reason, true, false, false).is_none());
            assert!(prompt(reason, false, true, false).is_none());
            assert!(prompt(reason, true, true, true).is_none());
        }
        assert_eq!(
            prompt(QuitReason::Restart, true, true, false)
                .unwrap()
                .confirm,
            "Restart"
        );
        assert_eq!(
            prompt(QuitReason::LogOut, true, true, false).unwrap().title,
            "You’re logging out"
        );
        // The player's own Quit keeps its question.
        assert_eq!(
            prompt(QuitReason::App, true, true, false).unwrap().title,
            "Quit Portwyn?"
        );
    }

    #[test]
    fn a_stalled_shutdown_says_what_happened() {
        assert_eq!(
            stalled_notice(QuitReason::Restart, false),
            "Linux didn’t shut down in time, so your Mac didn’t restart. Wait for Portwyn to finish, or choose Force Stop, then try again."
        );
        assert!(
            stalled_notice(QuitReason::LogOut, true)
                .ends_with("try again. Portwyn’s data wasn’t removed.")
        );
        assert!(stalled_notice(QuitReason::LogOut, false).contains("didn’t log out"));
        assert!(stalled_notice(QuitReason::App, false).contains("so Portwyn didn’t quit"));
    }
}
