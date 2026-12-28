/// How Portwyn starts a title from the Mac Library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launcher {
    Steam,
    /// Heroic's `heroic://launch` URL.
    Heroic,
    /// The program itself, through the guest's app launcher.
    Program,
}

/// Rules one store owns. Implementations are stateless.
pub trait StoreAdapter: Sync {
    /// Wire and storage token (`store` field in uploads).
    fn token(&self) -> &'static str;
    /// Local title ID prefix, before the `-`.
    fn prefix(&self) -> &'static str {
        self.token()
    }
    /// What players see.
    fn label(&self) -> &'static str;
    /// The store's app ID in its canonical spelling; always one safe path
    /// component.
    fn valid_id(&self, id: &str) -> bool;
    /// Build or version text recorded at install.
    fn valid_build(&self, build: &str) -> bool;
    /// Privacy rule: may facts about this title leave the Mac?
    fn shareable(&self, id: &str) -> bool;
    fn launcher(&self) -> Launcher;
    /// The X11 window class this store's launcher gives the title's windows
    /// (Proton names them `steam_app_$SteamAppId`).
    fn window_class(&self, _id: &str) -> Option<String> {
        None
    }
    /// Key in per-title files that predate other stores. None: the title ID.
    fn storage_key(&self, _id: &str) -> Option<String> {
        None
    }
    /// Whether a window class can only belong to a game this store launched.
    fn owns_window_class(&self, _class: &str) -> bool {
        false
    }
}

/// An opaque store ID: ASCII letters, digits, `.`, `_`, `-`; starts with a
/// letter or digit; no `..`.
pub(super) fn opaque_id(id: &str, maximum: usize) -> bool {
    (1..=maximum).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// A decimal number without leading zeros, at most `digits` long.
pub(super) fn decimal_id(id: &str, digits: usize) -> bool {
    (1..=digits).contains(&id.len())
        && !id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
}

/// Version text a store client recorded: `1.0.3`, `++UE4+Release-4.27`.
pub(super) fn version_text(build: &str) -> bool {
    (1..=64).contains(&build.len())
        && (build.as_bytes()[0].is_ascii_alphanumeric() || build.starts_with('+'))
        && build
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}
