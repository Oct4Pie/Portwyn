//! Main-window lifecycle text and actions, independent of `AppKit` repainting.

use crate::disk_recovery::VmDiskState;
use portwyn_core::{FailureStage, VmLifecycleState};

/// A start waits for the VMM of a crashed or force-quit Portwyn.
pub const FINISHING_SHUTDOWN: &str = "Finishing the last shutdown…";

#[derive(Debug, Default)]
pub struct HomeState {
    refused_start: Option<String>,
    /// The disk problem last written to the log.
    disk_problem: String,
}

/// What a start that waited for the last shutdown does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterShutdown {
    Start,
    /// Storage cleanup has the disk; start when it ends.
    AfterCleanup,
    Stay,
}

#[must_use]
pub const fn after_shutdown(may_start: bool, cleaning: bool) -> AfterShutdown {
    match (may_start, cleaning) {
        (true, false) => AfterShutdown::Start,
        (true, true) => AfterShutdown::AfterCleanup,
        (false, _) => AfterShutdown::Stay,
    }
}

#[derive(Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // Independent enabled/visible controls, not lifecycle state.
pub struct HomeStatus {
    pub notice: Option<String>,
    pub check_disk: bool,
    pub recover: bool,
    pub open_settings: bool,
    pub force_stop: bool,
    pub can_start: bool,
}

impl HomeState {
    #[must_use]
    pub fn has_refused_start(&self) -> bool {
        self.refused_start.is_some()
    }

    pub fn refuse_start(&mut self, reason: String) {
        self.refused_start = Some(reason);
    }

    /// Only an explicit start/recovery action dismisses a refused-start reason.
    pub fn user_acted(&mut self) {
        self.refused_start = None;
    }

    /// Why the disk can't be used, for the log. Each reason comes back once.
    pub fn new_disk_problem<'a>(&mut self, disk: &'a VmDiskState) -> Option<&'a str> {
        let (VmDiskState::InvalidIdentity { message, .. }
        | VmDiskState::InspectionError { message, .. }) = disk
        else {
            self.disk_problem.clear();
            return None;
        };
        if self.disk_problem == *message {
            return None;
        }
        self.disk_problem.clone_from(message);
        Some(message)
    }

    /// `update_pending`: an interrupted update keeps the disk, and only a
    /// start can finish it.
    #[must_use]
    #[allow(clippy::too_many_arguments)] // Explicit projection of controller/recovery state.
    #[allow(clippy::fn_params_excessive_bools)] // Independent controller/recovery observations.
    pub fn status(
        &self,
        disk: &VmDiskState,
        update_pending: bool,
        lifecycle: &VmLifecycleState,
        owns_process: bool,
        preparing: bool,
        recovery_active: bool,
        force_stop: bool,
        failure: &str,
    ) -> HomeStatus {
        let stopped = !owns_process && !preparing;
        let quarantined =
            stopped && !update_pending && matches!(disk, VmDiskState::Quarantined { .. });
        let settings_failed = stopped
            && matches!(
                lifecycle,
                VmLifecycleState::Failed {
                    stage: FailureStage::Settings,
                    ..
                }
            );
        let notice = if force_stop && owns_process {
            Some("Portwyn is taking a while to shut down. Keep waiting, or choose Force Stop.\nForce Stop can interrupt files being saved, so Portwyn will need to repair its disk before you play again.".into())
        } else if stopped && recovery_active {
            // Recovery holds the disk itself, so the disk reads as in use.
            Some("Repairing Portwyn’s disk…\nThis can take a few minutes.".into())
        } else if quarantined {
            Some(self.refused_start.as_ref().map_or_else(
                || "Portwyn’s disk needs repair before it can start.\nChoose Check Disk to look for problems, or Recover to repair it.".into(),
                |reason| format!("{reason}\nChoose Check Disk or Recover.")))
        } else if stopped {
            Some(self.refused_start.clone().unwrap_or_else(|| {
                match disk {
                    VmDiskState::InUse { .. } => {
                        "Portwyn’s disk is in use by another app. Quit that app, then choose Start."
                            .into()
                    }
                    VmDiskState::ShuttingDown { .. } => {
                        "Portwyn is finishing its last shutdown.\nIt starts by itself when that’s done."
                            .into()
                    }
                    VmDiskState::Quarantined { .. } => {
                        "Portwyn’s update didn’t finish. Choose Start to try again.\nIf it still can’t finish, choose Help → Report a Problem…"
                            .into()
                    }
                    VmDiskState::InvalidIdentity { .. } | VmDiskState::InspectionError { .. } => {
                        disk.unusable_notice().unwrap_or_default().into()
                    }
                    _ if matches!(lifecycle, VmLifecycleState::Failed { .. }) => failure.into(),
                    // Behind the first questions, and after setup is cancelled.
                    VmDiskState::MissingCanCreate { .. } => {
                        "Portwyn isn’t set up yet.\nChoose Start to set it up.".into()
                    }
                    VmDiskState::Available { .. } => "The desktop is off.\nChoose Start to turn it on.".into(),
                }
            }))
        } else {
            None
        };
        HomeStatus {
            notice,
            check_disk: quarantined,
            recover: quarantined && !recovery_active,
            open_settings: settings_failed && !quarantined,
            force_stop: owns_process && force_stop,
            can_start: stopped
                && !recovery_active
                && match disk {
                    VmDiskState::Available { .. } | VmDiskState::MissingCanCreate { .. } => true,
                    VmDiskState::Quarantined { .. } => update_pending,
                    _ => false,
                },
        }
    }
}

/// The question ⌘Q and the main window's close button ask before quitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuitPrompt {
    pub title: &'static str,
    pub message: &'static str,
    pub confirm: &'static str,
    pub cancel: &'static str,
}

/// Ask before quitting only while a game runs in the session this app owns.
/// A quit that is already shutting down never asks again, and with no game
/// running Portwyn quits as it always has.
#[must_use]
pub const fn quit_prompt(
    owns_process: bool,
    game_running: bool,
    quitting: bool,
) -> Option<QuitPrompt> {
    if owns_process && game_running && !quitting {
        Some(QuitPrompt {
            title: "Quit Portwyn?",
            message: "Your game will close. Unsaved progress may be lost.",
            confirm: "Quit",
            cancel: "Cancel",
        })
    } else {
        None
    }
}

/// The toolbar's Shut Down asks the same question as Quit while a game runs.
#[must_use]
pub const fn shut_down_prompt(owns_process: bool, game_running: bool) -> Option<QuitPrompt> {
    if owns_process && game_running {
        Some(QuitPrompt {
            title: "Shut Down the Desktop?",
            message: "Your game will close. Unsaved progress may be lost.",
            confirm: "Shut Down",
            cancel: "Cancel",
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn shutting_down_asks_only_while_a_game_runs() {
        let prompt = shut_down_prompt(true, true).unwrap();
        assert_eq!(prompt.title, "Shut Down the Desktop?");
        assert_eq!(prompt.confirm, "Shut Down");
        assert_eq!(prompt.cancel, "Cancel");
        assert!(shut_down_prompt(true, false).is_none());
        assert!(shut_down_prompt(false, true).is_none());
    }

    #[test]
    fn quitting_asks_only_while_a_game_runs_and_only_once() {
        let prompt = quit_prompt(true, true, false).unwrap();
        assert_eq!(prompt.title, "Quit Portwyn?");
        assert_eq!(prompt.confirm, "Quit");
        // AppKit gives a button titled Cancel the Escape key.
        assert_eq!(prompt.cancel, "Cancel");
        for owns in [false, true] {
            for game in [false, true] {
                for quitting in [false, true] {
                    assert_eq!(
                        quit_prompt(owns, game, quitting).is_some(),
                        owns && game && !quitting,
                        "owns={owns} game={game} quitting={quitting}"
                    );
                }
            }
        }
    }

    fn status(state: &HomeState, disk: &VmDiskState) -> HomeStatus {
        state.status(
            disk,
            false,
            &VmLifecycleState::Stopped,
            false,
            false,
            false,
            false,
            "",
        )
    }

    #[test]
    fn stopped_quarantine_always_offers_recovery_and_blocks_play() {
        let disk = VmDiskState::Quarantined {
            path: PathBuf::from("/test/disk"),
        };
        let mut home = HomeState::default();
        home.refuse_start("Quarantined: cannot start.".into());
        for _ in 0..3 {
            let view = status(&home, &disk);
            assert!(view.notice.unwrap().contains("Quarantined: cannot start."));
            assert!(view.check_disk && view.recover && !view.can_start);
        }
        home.user_acted();
        assert!(status(&home, &disk).check_disk);
        let failed = home.status(
            &disk,
            false,
            &VmLifecycleState::Failed {
                stage: FailureStage::Settings,
                message: "settings rejected".into(),
            },
            false,
            false,
            false,
            false,
            "settings rejected",
        );
        assert!(failed.check_disk && failed.recover && !failed.open_settings);
    }

    #[test]
    fn the_last_shutdown_is_not_another_app_or_a_repair() {
        let path = PathBuf::from("/test/disk");
        let view = status(
            &HomeState::default(),
            &VmDiskState::ShuttingDown { path: path.clone() },
        );
        assert_eq!(
            view.notice.as_deref(),
            Some("Portwyn is finishing its last shutdown.\nIt starts by itself when that’s done.")
        );
        assert!(!view.can_start && !view.recover && !view.check_disk);
        let other = status(&HomeState::default(), &VmDiskState::InUse { path });
        assert!(other.notice.unwrap().contains("in use by another app"));
    }

    #[test]
    fn a_disk_that_cannot_be_used_shows_no_cause_and_logs_it_once() {
        let path = PathBuf::from(concat!("/Users", "/player/runtime.ext4"));
        let link = VmDiskState::InvalidIdentity {
            path: path.clone(),
            message: format!(
                "refusing symlink as app-owned guest disk: {}",
                path.display()
            ),
        };
        let denied = VmDiskState::InspectionError {
            path: path.clone(),
            message: "Permission denied (os error 13)".into(),
        };
        let mut home = HomeState::default();
        for disk in [&link, &denied] {
            let view = status(&home, disk);
            let notice = view.notice.unwrap();
            assert!(notice.contains("Report a Problem…"), "{notice}");
            assert!(!notice.contains("symlink") && !notice.contains("os error"));
            assert!(!notice.contains("/Users"));
            assert!(!view.can_start && !view.check_disk && !view.recover);
            assert!(home.new_disk_problem(disk).is_some());
            assert!(home.new_disk_problem(disk).is_none());
        }
        assert!(
            home.new_disk_problem(&VmDiskState::Available { path })
                .is_none()
        );
        assert!(home.new_disk_problem(&denied).is_some());
    }

    #[test]
    fn an_unfinished_update_is_finished_with_start_not_a_repair() {
        let disk = VmDiskState::Quarantined {
            path: PathBuf::from("/test/disk"),
        };
        let update = |recovering| {
            HomeState::default().status(
                &disk,
                true,
                &VmLifecycleState::Stopped,
                false,
                false,
                recovering,
                false,
                "",
            )
        };
        let view = update(false);
        assert!(view.can_start && !view.check_disk && !view.recover);
        assert!(view.notice.unwrap().contains("Choose Start"));
        assert!(!update(true).can_start);
    }

    #[test]
    fn a_start_that_waited_for_the_last_shutdown_also_waits_for_cleanup() {
        assert_eq!(after_shutdown(true, false), AfterShutdown::Start);
        assert_eq!(after_shutdown(true, true), AfterShutdown::AfterCleanup);
        assert_eq!(after_shutdown(false, true), AfterShutdown::Stay);
        assert_eq!(after_shutdown(false, false), AfterShutdown::Stay);
    }

    #[test]
    fn unrelated_refreshes_cannot_dismiss_a_start_refusal() {
        let disk = VmDiskState::Available {
            path: PathBuf::from("/test/disk"),
        };
        let mut home = HomeState::default();
        home.refuse_start("Runtime is missing its VMM.".into());
        assert!(home.has_refused_start());
        assert_eq!(
            status(&home, &disk).notice.as_deref(),
            Some("Runtime is missing its VMM.")
        );
        home.user_acted();
        assert!(!home.has_refused_start());
        assert!(
            status(&home, &disk)
                .notice
                .unwrap()
                .contains("The desktop is off")
        );
    }

    #[test]
    fn home_offers_setup_before_there_is_a_desktop() {
        let disk = VmDiskState::MissingCanCreate {
            path: PathBuf::from("/test/disk"),
        };
        let notice = status(&HomeState::default(), &disk).notice.unwrap();
        assert!(notice.contains("isn’t set up yet"), "{notice}");
    }

    #[test]
    fn live_process_cannot_recover_but_can_offer_explicit_force_stop() {
        let disk = VmDiskState::Quarantined {
            path: PathBuf::from("/test/disk"),
        };
        let view = HomeState::default().status(
            &disk,
            false,
            &VmLifecycleState::Stopping,
            true,
            false,
            false,
            true,
            "",
        );
        assert!(view.force_stop);
        assert!(!view.check_disk && !view.recover && !view.can_start);
        assert!(view.notice.unwrap().contains("interrupt files being saved"));
        let recovering = HomeState::default().status(
            &disk,
            false,
            &VmLifecycleState::Stopped,
            false,
            false,
            true,
            false,
            "",
        );
        assert!(recovering.check_disk && !recovering.recover && !recovering.can_start);
        assert!(recovering.notice.unwrap().starts_with("Repairing"));
        let held_by_recovery = HomeState::default().status(
            &VmDiskState::InUse {
                path: PathBuf::from("/test/disk"),
            },
            false,
            &VmLifecycleState::Stopped,
            false,
            false,
            true,
            false,
            "",
        );
        let notice = held_by_recovery.notice.unwrap();
        assert!(notice.starts_with("Repairing") && !notice.contains("another app"));
        assert!(!held_by_recovery.can_start);
    }
}
