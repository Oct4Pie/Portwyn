//! The version players see. Release builds carry the full version, for
//! example `0.1.0-alpha.1`, in their signed update config; local builds fall
//! back to the crate version.
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The release version named by an update config, if it is a valid one.
#[must_use]
pub fn from_config(config_path: &Path) -> Option<String> {
    let bytes = std::fs::read(config_path).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let version = value["current_version"].as_str()?;
    portwyn_core::updates::release_tag(&format!("v{version}"))
        .ok()
        .map(|(parsed, _)| parsed.to_string())
}

fn bundle_config() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    // Contents/MacOS/Portwyn -> Contents/Resources/config/app-updates.json
    Some(
        executable
            .parent()?
            .parent()?
            .join("Resources/config/app-updates.json"),
    )
}

/// This build's version, as shown in About, updates and problem reports.
#[must_use]
pub fn current() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        bundle_config()
            .and_then(|path| from_config(&path))
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
    })
}

/// The release tag of this build; None for local builds.
#[must_use]
pub fn release_tag() -> Option<String> {
    static TAG: OnceLock<Option<String>> = OnceLock::new();
    TAG.get_or_init(|| {
        bundle_config()
            .and_then(|path| from_config(&path))
            .map(|version| format!("v{version}"))
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_full_release_version() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("app-updates.json");
        std::fs::write(&config, r#"{"current_version":"0.2.0-alpha.4"}"#).unwrap();
        assert_eq!(from_config(&config).as_deref(), Some("0.2.0-alpha.4"));
        std::fs::write(&config, r#"{"current_version":"0.2.0-rc.1"}"#).unwrap();
        assert_eq!(from_config(&config), None);
        assert_eq!(from_config(&directory.path().join("absent.json")), None);
        assert!(!current().is_empty());
    }
}
