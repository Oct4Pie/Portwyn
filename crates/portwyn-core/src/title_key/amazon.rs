use super::adapter::{Launcher, StoreAdapter, opaque_id, version_text};

/// Installed through Heroic.
pub struct Amazon;

impl StoreAdapter for Amazon {
    fn token(&self) -> &'static str {
        "amazon"
    }
    fn label(&self) -> &'static str {
        "Amazon Games"
    }
    fn valid_id(&self, id: &str) -> bool {
        opaque_id(id, 96)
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
