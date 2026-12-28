//! Names a title has in files and interfaces Portwyn must keep stable.
use portwyn_core::title_key::TitleKey;

/// Key in per-title local files (`setting-changes.json`,
/// `rating-prompts.json`) and the guest's title routes. Steam keeps its bare
/// app ID so existing files stay valid.
#[must_use]
pub fn record_key(title: &TitleKey) -> String {
    title.storage_key()
}

/// The labwc app ID Proton gives this title's windows.
#[must_use]
pub fn window_app_id(title: &TitleKey) -> Option<String> {
    title.window_class()
}

/// The guest's Proton log for a launch: `<PORTWYN_ROUTE_TITLE_ID>.log`, spelled
/// as [`TitleKey::file_name`].
#[must_use]
pub fn proton_log(title: &TitleKey) -> String {
    format!("{}.log", title.file_name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_names_are_unchanged_and_other_stores_use_the_title_id() {
        let steam = TitleKey::steam(230_410).unwrap();
        assert_eq!(record_key(&steam), "230410");
        assert_eq!(window_app_id(&steam).as_deref(), Some("steam_app_230410"));
        assert_eq!(proton_log(&steam), "steam-230410.log");
        let epic = TitleKey::parse("epic-Sugar").unwrap();
        assert_eq!(record_key(&epic), "epic-Sugar");
        assert_eq!(window_app_id(&epic), epic.window_class());
        assert_eq!(proton_log(&epic), "epic-+sugar.log");
    }
}
