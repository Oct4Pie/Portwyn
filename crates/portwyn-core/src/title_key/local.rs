use super::adapter::{Launcher, StoreAdapter};

/// A program known only by the SHA-256 of its executable (`exe-<hash>`).
pub struct Local;

impl StoreAdapter for Local {
    fn token(&self) -> &'static str {
        "local"
    }
    fn prefix(&self) -> &'static str {
        "exe"
    }
    fn label(&self) -> &'static str {
        "Added by you"
    }
    fn valid_id(&self, id: &str) -> bool {
        id.len() == 64
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }
    fn valid_build(&self, _build: &str) -> bool {
        false
    }
    fn shareable(&self, _id: &str) -> bool {
        false
    }
    fn launcher(&self) -> Launcher {
        Launcher::Program
    }
}
