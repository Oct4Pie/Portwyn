use super::adapter::{Launcher, StoreAdapter, decimal_id, version_text};

/// Installed through Heroic.
pub struct Gog;

impl StoreAdapter for Gog {
    fn token(&self) -> &'static str {
        "gog"
    }
    fn label(&self) -> &'static str {
        "GOG"
    }
    fn valid_id(&self, id: &str) -> bool {
        decimal_id(id, 20)
    }
    fn valid_build(&self, build: &str) -> bool {
        version_text(build)
    }
    fn shareable(&self, _id: &str) -> bool {
        true
    }
    fn launcher(&self) -> Launcher {
        Launcher::Heroic
    }
}
