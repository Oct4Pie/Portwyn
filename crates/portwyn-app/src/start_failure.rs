//! What the player reads when Portwyn can't open at all.
use crate::player_message::player_message;
use anyhow::Error;
use std::{io, path::Path};

pub const TITLE: &str = "Portwyn Couldn’t Open";
const FULL: &str = "Your Mac’s storage is full. Free up some space, then open Portwyn again.";
const OTHER: &str = "Open Portwyn again. If that doesn’t help, install Portwyn again or choose Get Help. Your games and saves stay on your Mac.";

/// Below this, saving a small file can already fail.
const FULL_BELOW_BYTES: u64 = 64 * 1024 * 1024;

/// The alert's text for `error`, with the free space where Portwyn keeps its data.
#[must_use]
pub fn text(error: &Error, free_bytes: Option<u64>) -> &str {
    if let Some(message) = player_message(error) {
        return message;
    }
    let refused = error.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|error| error.kind() == io::ErrorKind::StorageFull)
    });
    if refused || free_bytes.is_some_and(|free| free < FULL_BELOW_BYTES) {
        FULL
    } else {
        OTHER
    }
}

#[must_use]
pub fn free_bytes(path: &Path) -> Option<u64> {
    crate::storage_capacity::available_bytes(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    #[test]
    fn a_full_mac_is_named_and_other_causes_point_to_help() {
        let full = Error::new(io::Error::from_raw_os_error(libc::ENOSPC)).context("save");
        assert_eq!(text(&full, None), FULL);
        let hidden = anyhow!("could not save settings");
        assert_eq!(text(&hidden, Some(4096)), FULL);
        for free in [None, Some(20_000_000_000)] {
            assert_eq!(text(&hidden, free), OTHER);
        }
        let told = crate::player_message::tell("Wait a moment.").context("open");
        assert_eq!(text(&told, Some(0)), "Wait a moment.");
    }

    #[test]
    fn the_alert_never_shows_the_cause() {
        let error = anyhow!("could not read preferences.toml: Permission denied (os error 13)");
        assert_eq!(text(&error, None), OTHER);
        assert!(OTHER.contains("Get Help"));
    }
}
