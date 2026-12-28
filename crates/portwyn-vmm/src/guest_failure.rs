/// Incremental serial detection of boot setup failures and kernel panics.
/// Once the desktop is ready, workload/service markers cannot end Linux.
/// Serial text has no trustworthy PID provenance; keep the boot allowlist
/// restricted to setup, rather than accepting every application's FAILED tag.
#[derive(Default)]
pub(crate) struct GuestFailureMonitor {
    line: Vec<u8>,
    pub(crate) failure: Option<String>,
    pub(crate) panicked: bool,
    desktop_ready: bool,
    shutdown: DiskShutdown,
}

#[derive(Clone, Copy, Default)]
enum DiskShutdown {
    #[default]
    Missing,
    RootReadOnly,
    Requested,
    Failed,
}

impl GuestFailureMonitor {
    pub(crate) fn push(&mut self, byte: u8) -> Option<String> {
        const MAX_LINE: usize = 4096;
        if byte != b'\n' {
            if self.line.len() <= MAX_LINE {
                self.line.push(byte);
            }
            return None;
        }
        if self.line.len() > MAX_LINE {
            self.line.clear();
            if matches!(self.shutdown, DiskShutdown::RootReadOnly) {
                self.shutdown = DiskShutdown::Missing;
            }
            return None;
        }
        let line = String::from_utf8_lossy(&self.line);
        let line = line.trim().trim_start_matches("\u{1b}[0m");
        self.desktop_ready |= line == "PORTWYN_LINUX_SHELL_READY";
        // PID 1 reports its final read-only transition just before requesting
        // poweroff. An earlier success or a control acknowledgement is stale.
        self.shutdown = match (self.shutdown, line) {
            (DiskShutdown::Failed, _)
            | (
                _,
                "PORTWYN_RUNTIME_SHUTDOWN_FAILED:root-remount-failed"
                | "PORTWYN_RUNTIME_SHUTDOWN_FAILED:root-disk-errors"
                | "PORTWYN_LINUX_SHELL_FAILED:root-remount-failed",
            ) => DiskShutdown::Failed,
            (DiskShutdown::RootReadOnly, "PORTWYN_RUNTIME_POWEROFF_REQUESTED")
            | (DiskShutdown::Requested, _) => DiskShutdown::Requested,
            (_, "PORTWYN_RUNTIME_ROOT_READONLY") => DiskShutdown::RootReadOnly,
            _ => DiskShutdown::Missing,
        };
        let kernel_message = line
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .filter(|(timestamp, _)| timestamp.trim().parse::<f64>().is_ok())
            .map_or(line, |(_, message)| message.trim_start());
        self.panicked |= kernel_message.starts_with("Kernel panic - not syncing:");
        let fatal = self.panicked
            || (!self.desktop_ready
                && [
                    "PORTWYN_RUNTIME_INIT_FAILED",
                    "PORTWYN_RUNTIME_SHUTDOWN_FAILED",
                    "PORTWYN_RUNTIME_POWEROFF_RETURNED",
                    "PORTWYN_LINUX_SHELL_FAILED",
                    "PORTWYN_GRAPHICS_CACHE_FAILED",
                    "PORTWYN_FEX_CACHE_FAILED",
                    "PORTWYN_FEX_ORDERING_FAILED",
                    "PORTWYN_MEMORY_FAILED",
                ]
                .iter()
                .any(|prefix| {
                    line == *prefix
                        || line
                            .strip_prefix(prefix)
                            .is_some_and(|rest| rest.starts_with(':'))
                }));
        if fatal && self.failure.is_none() {
            self.failure = Some(line.to_owned());
        }
        let status = (is_app_serial_status(line) && !line.chars().any(char::is_control))
            .then(|| line.to_owned());
        self.line.clear();
        status
    }

    pub(crate) fn disk_poweroff_result(&self, powered_off: bool) -> Result<(), &'static str> {
        match self.shutdown {
            DiskShutdown::Failed => {
                Err("Linux found errors on the game disk or could not make it read-only")
            }
            DiskShutdown::Requested if powered_off => Ok(()),
            _ => Err("Linux did not confirm a clean game disk shutdown"),
        }
    }
}

fn is_app_serial_status(line: &str) -> bool {
    matches!(
        line,
        "PORTWYN_LINUX_SHELL_READY" | "PORTWYN_DESKTOP_RECOVERED"
    ) || [
        "PORTWYN_DESKTOP_RESTARTING:",
        "PORTWYN_LINUX_SHELL_FAILED:",
        "PORTWYN_SSH_FAILED:",
        "PORTWYN_CONSOLE_FAILED:",
        "PORTWYN_MEMORY_NOTICE:",
        "PORTWYN_GRAPHICS_PROFILE_REJECTED:",
        "PORTWYN_GRAPHICS_ROUTE_REJECTED:",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_root_uart_statuses_are_forwarded_to_the_app() {
        let mut monitor = GuestFailureMonitor::default();
        let lines = [
            "\x1b[0mPORTWYN_LINUX_SHELL_READY\r",
            "PORTWYN_DESKTOP_RECOVERED",
            "PORTWYN_SSH_FAILED:{}",
            "PORTWYN_STEAM_LIBRARY_REPORT:{}",
            "PORTWYN_CAPABILITIES_REPORT:{}",
            "PORTWYN_GUEST_CLEAN_POWEROFF",
            "PORTWYN_DESKTOP_FAILED:restart-limit",
            "PORTWYN_DESKTOP_RESTARTING:\x1b[2J",
        ];
        let forwarded: Vec<_> = lines
            .join("\n")
            .bytes()
            .chain(*b"\n")
            .filter_map(|byte| monitor.push(byte))
            .collect();
        assert_eq!(
            forwarded,
            [
                "PORTWYN_LINUX_SHELL_READY",
                "PORTWYN_DESKTOP_RECOVERED",
                "PORTWYN_SSH_FAILED:{}"
            ]
        );
    }

    #[test]
    fn split_rejection_is_terminal_and_chatter_cannot_replace_it() {
        let mut monitor = GuestFailureMonitor::default();
        let reason = "PORTWYN_LINUX_SHELL_FAILED:graphics-profile-rejected";
        for byte in format!("{reason}\r\nmore output\nPORTWYN_RUNTIME_INIT_FAILED:exit=2\n").bytes()
        {
            monitor.push(byte);
        }
        assert_eq!(monitor.failure.as_deref(), Some(reason));
        assert!(!monitor.panicked);
    }

    #[test]
    fn panic_after_a_rejection_is_still_detected() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"PORTWYN_RUNTIME_INIT_FAILED:exit=2\n[ 1.2] Kernel panic - not syncing: Attempted to kill init!\n" {
            monitor.push(*byte);
        }
        assert!(monitor.panicked);
        assert_eq!(
            monitor.failure.as_deref(),
            Some("PORTWYN_RUNTIME_INIT_FAILED:exit=2")
        );
    }

    #[test]
    fn optional_services_and_clean_poweroff_are_not_failures() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"PORTWYN_SHARE_FAILED:missing\nPORTWYN_DBUS_SYSTEM_FAILED\nPORTWYN_RUNTIME_POWEROFF_REQUESTED\n" {
            monitor.push(*byte);
        }
        assert!(monitor.failure.is_none());
    }

    #[test]
    fn clean_disk_needs_the_final_remount_result_and_actual_poweroff() {
        let readonly = "PORTWYN_RUNTIME_ROOT_READONLY\n";
        let poweroff = "PORTWYN_RUNTIME_POWEROFF_REQUESTED\n";
        for (markers, powered_off, clean) in [
            (format!("{readonly}{poweroff}"), true, true),
            (format!("{readonly}{poweroff}"), false, false),
            (poweroff.to_owned(), true, false),
            (
                format!("{readonly}unrelated output\n{poweroff}"),
                true,
                false,
            ),
            (
                format!(
                    "PORTWYN_RUNTIME_SHUTDOWN_FAILED:root-remount-failed\n{readonly}{poweroff}"
                ),
                true,
                false,
            ),
            (
                format!("PORTWYN_LINUX_SHELL_FAILED:root-remount-failed\n{readonly}{poweroff}"),
                true,
                false,
            ),
            (
                format!("PORTWYN_RUNTIME_SHUTDOWN_FAILED:root-disk-errors\n{poweroff}"),
                true,
                false,
            ),
        ] {
            let mut monitor = GuestFailureMonitor::default();
            for byte in format!("PORTWYN_LINUX_SHELL_READY\n{markers}").bytes() {
                monitor.push(byte);
            }
            assert_eq!(
                monitor.disk_poweroff_result(powered_off).is_ok(),
                clean,
                "{markers}"
            );
        }
    }

    #[test]
    fn running_desktop_survives_every_workload_and_service_marker() {
        let mut monitor = GuestFailureMonitor::default();
        for line in [
            "PORTWYN_LINUX_SHELL_READY",
            "PORTWYN_GRAPHICS_PROFILE_REJECTED:game-route",
            "PORTWYN_PROTON_GAME_FAILED:42",
            "PORTWYN_LINUX_SHELL_FAILED:client",
            "PORTWYN_DESKTOP_FAILED:labwc",
            "PORTWYN_MEMORY_GUARD_FAILED:disk-full",
        ] {
            for byte in format!("{line}\n").bytes() {
                monitor.push(byte);
            }
        }
        assert!(monitor.failure.is_none());
        for byte in b"[ 8.0] Kernel panic - not syncing: Attempted to kill init!\n" {
            monitor.push(*byte);
        }
        assert!(monitor.panicked);
        assert!(monitor.failure.is_some());
    }

    #[test]
    fn optional_desktop_services_are_nonfatal_even_during_boot() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"PORTWYN_GRAPHICS_PROFILE_REJECTED:game-route\nPORTWYN_DESKTOP_FAILED:labwc\nPORTWYN_MEMORY_GUARD_FAILED:disk-full\ngame log: Kernel panic - not syncing: quoted text\n" {
            monitor.push(*byte);
        }
        assert!(monitor.failure.is_none());
    }

    #[test]
    fn memory_setup_failure_is_terminal_but_recovery_notice_is_not() {
        let mut monitor = GuestFailureMonitor::default();
        for byte in b"PORTWYN_MEMORY_NOTICE:{\"program\":\"game.exe\"}\n" {
            monitor.push(*byte);
        }
        assert!(monitor.failure.is_none());
        for byte in b"PORTWYN_MEMORY_FAILED:psi-unavailable\n" {
            monitor.push(*byte);
        }
        assert_eq!(
            monitor.failure.as_deref(),
            Some("PORTWYN_MEMORY_FAILED:psi-unavailable")
        );
    }
}
