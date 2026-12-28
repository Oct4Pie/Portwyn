//! Host storage policy shared by the VMM and the native session window.

use serde::{Deserialize, Serialize};

pub const DISK_SPACE_PREFIX: &str = "PORTWYN_DISK_SPACE:";
/// Below this the window subtitle says the Mac is low on space: early enough
/// to remove a game before a download fills the Mac.
pub const DISK_SPACE_LOW_BYTES: u64 = 15_000_000_000;
/// Below this the warning becomes "almost out", shortly before Linux writes
/// would pause.
pub const DISK_SPACE_WARNING_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Linux disk writes pause while the Mac has less than this free, so the
/// Linux disk can use nearly all free space but never fills the Mac: macOS
/// still needs some room for swap and caches.
pub const DISK_SPACE_RESERVE_BYTES: u64 = 1024 * 1024 * 1024;
/// Paused writes continue on their own once this much is free; Resume
/// retries sooner, but still never writes into the reserve.
pub const DISK_SPACE_RETRY_BYTES: u64 = DISK_SPACE_RESERVE_BYTES + 512 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpaceReport {
    pub available_bytes: Option<u64>,
    pub paused: bool,
}

impl DiskSpaceReport {
    #[must_use]
    pub fn notice(self) -> Option<String> {
        if self.paused {
            return Some("Your Mac is almost out of space.\nPortwyn is paused so your Mac keeps room to work. Keep Portwyn open, free up space on your Mac, then choose Resume.".into());
        }
        let bytes = self.available_bytes?;
        let free = format!("{}.{} GB", bytes / 1_000_000_000, bytes / 100_000_000 % 10);
        if bytes < DISK_SPACE_WARNING_BYTES {
            Some(format!(
                "Your Mac is almost out of space ({free} free). Free up space soon, or games will pause."
            ))
        } else if bytes < DISK_SPACE_LOW_BYTES {
            Some(format!(
                "Your Mac is low on space ({free} free). Remove a game in Steam or free up space on your Mac."
            ))
        } else {
            None
        }
    }

    /// The Mac has less than `DISK_SPACE_LOW_BYTES` free, or Linux is paused.
    #[must_use]
    pub fn low(self) -> bool {
        self.paused
            || self
                .available_bytes
                .is_some_and(|bytes| bytes < DISK_SPACE_LOW_BYTES)
    }

    #[must_use]
    pub fn from_log_line(line: &str) -> Option<Self> {
        serde_json::from_str(line.strip_prefix(DISK_SPACE_PREFIX)?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(available: u64) -> Option<String> {
        DiskSpaceReport {
            available_bytes: Some(available),
            paused: false,
        }
        .notice()
    }

    #[test]
    fn low_space_warns_early_then_almost_out() {
        assert!(notice(DISK_SPACE_LOW_BYTES).is_none());
        assert_eq!(
            notice(DISK_SPACE_LOW_BYTES - 1).unwrap(),
            "Your Mac is low on space (14.9 GB free). Remove a game in Steam or free up space on your Mac."
        );
        assert!(
            notice(DISK_SPACE_WARNING_BYTES)
                .unwrap()
                .contains("low on space")
        );
        assert!(
            notice(DISK_SPACE_WARNING_BYTES - 1)
                .unwrap()
                .contains("almost out of space (2.1 GB free)")
        );
        assert!(
            !DiskSpaceReport {
                available_bytes: None,
                paused: false
            }
            .low()
        );
        assert!(
            DiskSpaceReport {
                available_bytes: None,
                paused: true
            }
            .low()
        );
        assert!(
            DiskSpaceReport {
                available_bytes: Some(1),
                paused: false
            }
            .low()
        );
    }

    #[test]
    fn warning_boundary_and_pause_priority() {
        assert!(
            DiskSpaceReport {
                available_bytes: Some(DISK_SPACE_WARNING_BYTES - 1),
                paused: false
            }
            .notice()
            .unwrap()
            .contains("almost out of space")
        );
        assert!(
            DiskSpaceReport {
                available_bytes: Some(u64::MAX),
                paused: true
            }
            .notice()
            .unwrap()
            .contains("Resume")
        );
        assert!(
            DiskSpaceReport {
                available_bytes: None,
                paused: true
            }
            .notice()
            .is_some()
        );
        assert!(DiskSpaceReport::from_log_line("PORTWYN_DISK_SPACE:garbage").is_none());
    }
}
