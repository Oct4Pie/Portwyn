use super::adapter::{Launcher, StoreAdapter, opaque_id, version_text};

/// Installed through Heroic.
pub struct Epic;

impl StoreAdapter for Epic {
    fn token(&self) -> &'static str {
        "epic"
    }
    fn label(&self) -> &'static str {
        "Epic Games Store"
    }
    fn valid_id(&self, id: &str) -> bool {
        opaque_id(id, 64)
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
