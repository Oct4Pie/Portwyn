//! String checks over [`crate::title_key::TitleKey`] for callers that hold
//! a title ID.
use crate::title_key::{Store, TitleKey};

/// The Steam app ID of a `steam-<id>` title ID.
#[must_use]
pub fn steam_app_id(id: &str) -> Option<u32> {
    TitleKey::parse(id)?.steam_app_id()
}

#[must_use]
pub fn valid_executable_id(id: &str) -> bool {
    TitleKey::parse(id).is_some_and(|key| key.store() == Store::Local)
}

#[must_use]
pub fn valid_discovery_id(id: &str) -> bool {
    id.strip_prefix("discovery-")
        .is_some_and(|hash| Store::Local.adapter().valid_id(hash))
}

/// IDs that can name a launchable app or its settings.
#[must_use]
pub fn valid_title_id(id: &str) -> bool {
    TitleKey::parse(id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrappers_follow_the_key() {
        assert_eq!(steam_app_id("steam-570"), Some(570));
        assert_eq!(steam_app_id("steam-0570"), None);
        assert_eq!(steam_app_id("epic-Sugar"), None);
        assert!(valid_title_id("gog-1207658924"));
        assert!(!valid_title_id("heroic-epic-Sugar"));
        let hash = "c".repeat(64);
        assert!(valid_executable_id(&format!("exe-{hash}")));
        assert!(valid_discovery_id(&format!("discovery-{hash}")));
        assert!(!valid_executable_id("steam-570"));
    }
}
