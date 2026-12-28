use super::adapter::{Launcher, StoreAdapter, decimal_id};

pub struct Steam;

/// Spacewar: Steam's stand-in for games it doesn't know.
pub const UNKNOWN_APP_ID: u32 = 480;

impl StoreAdapter for Steam {
    fn token(&self) -> &'static str {
        "steam"
    }
    fn label(&self) -> &'static str {
        "Steam"
    }
    fn valid_id(&self, id: &str) -> bool {
        decimal_id(id, 10) && id.parse::<u32>().is_ok()
    }
    fn valid_build(&self, build: &str) -> bool {
        (1..=24).contains(&build.len()) && build.bytes().all(|b| b.is_ascii_digit())
    }
    fn shareable(&self, id: &str) -> bool {
        id.parse::<u32>().is_ok_and(|id| id != UNKNOWN_APP_ID)
    }
    fn launcher(&self) -> Launcher {
        Launcher::Steam
    }
    /// Steam-only files and the guest's route snapshot use the bare app ID.
    fn storage_key(&self, id: &str) -> Option<String> {
        Some(id.to_owned())
    }
    fn window_class(&self, id: &str) -> Option<String> {
        Some(format!("steam_app_{id}"))
    }
    fn owns_window_class(&self, class: &str) -> bool {
        class
            .strip_prefix("steam_app_")
            .is_some_and(|id| self.valid_id(id))
    }
}
