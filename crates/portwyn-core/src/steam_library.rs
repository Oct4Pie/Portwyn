//! Bounded, guest-observed Steam library state for the native Home/Library UI.
//!
//! These records describe filesystem evidence only. In particular, a recorded
//! account is not treated as a live Steam sign-in and no Steam credentials,
//! account IDs, install paths, or prefix locations cross the host/guest control
//! boundary.

use serde::{Deserialize, Serialize};

/// Version 4 adds optional transfer progress to version 3's per-app readiness.
/// Version 2 introduced immutable-image
/// staging, distinct from a client that is genuinely absent.
pub const STEAM_LIBRARY_REPORT_SCHEMA_VERSION: u32 = 4;

/// Read-only Steam inventory returned by the unprivileged guest's control
/// agent. All title identifiers are safe Portwyn title IDs (`steam-<appid>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteamLibraryReport {
    pub schema_version: u32,
    pub client: SteamClientEvidence,
    pub titles: Vec<SteamInstalledTitle>,
    pub installed_bytes: u64,
}

impl SteamLibraryReport {
    #[must_use]
    pub fn unavailable() -> Self {
        Self {
            schema_version: STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
            client: SteamClientEvidence::NotInstalled,
            titles: Vec::new(),
            installed_bytes: 0,
        }
    }

    /// Validate Steam inventory before merging it with other kinds of titles.
    #[must_use]
    pub fn has_valid_titles(&self) -> bool {
        self.titles.len() <= 2048 && self.titles.iter().all(SteamInstalledTitle::is_valid)
    }

    /// Drop rows that aren't Steam games with a plain name, such as a driver
    /// probe a renderer saw, and keep the rest of the library.
    pub fn keep_valid_titles(&mut self) {
        self.titles.retain(SteamInstalledTitle::is_valid);
    }
}

/// Evidence the guest can safely report about its Steam client state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum SteamClientEvidence {
    NotInstalled,
    /// The verified native ARM64 client is present in the immutable image but
    /// has not yet been copied into the unprivileged desktop account. Launching
    /// the guest's Steam entry point performs that one-time initialization.
    Staged,
    Installed {
        /// Number of account records in Steam's local configuration. This is
        /// not a user identity and not a claim that the client is currently
        /// authenticated.
        recorded_account_count: u16,
    },
}

/// One installed title reported from Steam's appmanifest files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteamInstalledTitle {
    pub title_id: String,
    pub display_name: String,
    pub installed_bytes: u64,
    #[serde(default)]
    pub installation_state: AppInstallationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<SteamInstallProgress>,
}

/// Steam tracks compressed downloads and unpacked bytes separately.
/// A completed download can still need minutes to install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SteamInstallProgress {
    Downloading(u8),
    Installing(u8),
}

impl SteamInstalledTitle {
    /// Ignore stale counters after the game becomes ready. An out-of-range
    /// counter should never make a game disappear from the Library.
    #[must_use]
    pub fn active_progress(&self) -> Option<SteamInstallProgress> {
        use SteamInstallProgress::{Downloading, Installing};
        match (self.installation_state, self.progress) {
            (
                AppInstallationState::Downloading,
                Some(step @ (Downloading(0..=99) | Installing(0..=99))),
            ) => Some(step),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        crate::title_id::steam_app_id(&self.title_id).is_some()
            && self.display_name.len() <= 256
            && !self.display_name.trim().is_empty()
            && !self.display_name.chars().any(char::is_control)
    }
}

/// Filesystem-observed readiness, independent of the selected graphics route.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppInstallationState {
    /// Default keeps older reports readable; new discovery must inspect state.
    #[default]
    Installed,
    Downloading,
    NeedsUpdate,
    Missing,
    Unknown,
    /// A launcher knows this app, but no executable has been identified yet.
    NeedsSetup,
}

impl AppInstallationState {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "Installed",
            Self::Downloading => "Downloading",
            Self::NeedsUpdate => "Needs an update",
            Self::Missing => "Missing",
            Self::Unknown => "Not ready",
            Self::NeedsSetup => "Needs setup",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_manifests_have_no_percent_and_invalid_progress_does_not_hide_a_title() {
        let row = serde_json::json!({
            "title_id": "steam-42", "display_name": "Example",
            "installed_bytes": 7, "installation_state": "downloading"
        });
        let mut app: SteamInstalledTitle = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(app.active_progress(), None);
        assert_eq!(serde_json::to_value(&app).unwrap(), row);
        app.progress = Some(SteamInstallProgress::Downloading(255));
        assert!(app.is_valid());
        assert_eq!(app.active_progress(), None);
        app.progress = Some(SteamInstallProgress::Installing(22));
        assert_eq!(app.active_progress(), app.progress);
        app.installation_state = AppInstallationState::Installed;
        assert_eq!(app.active_progress(), None);
    }

    #[test]
    fn unavailable_report_never_claims_a_client_or_titles() {
        assert_eq!(
            SteamLibraryReport::unavailable(),
            SteamLibraryReport {
                schema_version: STEAM_LIBRARY_REPORT_SCHEMA_VERSION,
                client: SteamClientEvidence::NotInstalled,
                titles: Vec::new(),
                installed_bytes: 0,
            }
        );
    }
}
