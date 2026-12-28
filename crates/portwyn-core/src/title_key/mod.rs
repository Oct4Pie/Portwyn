//! One identity for every game Portwyn knows. A [`TitleKey`] names a store, the
//! store's app ID and optionally the installed build; its canonical string is
//! the local title ID (`steam-570`, `epic-Sugar`, `gog-1207658924`,
//! `amazon-amzn1.adg.product.…`, `exe-<sha256>`). Store rules live in one
//! [`StoreAdapter`] per store; callers never parse title IDs themselves.
mod adapter;
mod amazon;
mod epic;
mod gog;
mod local;
mod steam;

pub use adapter::{Launcher, StoreAdapter};
use serde::{Deserialize, Serialize};

/// Where a game came from. Adding a store is a variant here, one adapter
/// module and its entry in [`Store::adapter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Store {
    Steam,
    Epic,
    Gog,
    Amazon,
    /// A program with no store identity (an added .exe, a Non-Steam shortcut).
    Local,
}

impl Store {
    pub const ALL: [Self; 5] = [
        Self::Steam,
        Self::Epic,
        Self::Gog,
        Self::Amazon,
        Self::Local,
    ];

    #[must_use]
    pub fn adapter(self) -> &'static dyn StoreAdapter {
        match self {
            Self::Steam => &steam::Steam,
            Self::Epic => &epic::Epic,
            Self::Gog => &gog::Gog,
            Self::Amazon => &amazon::Amazon,
            Self::Local => &local::Local,
        }
    }

    /// Wire and storage token.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.adapter().token()
    }

    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|store| store.as_str() == token)
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        self.adapter().label()
    }
}

/// A validated game identity. Equality includes the build; compare
/// [`TitleKey::title_id`] for "same game".
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Wire", into = "Wire")]
pub struct TitleKey {
    store: Store,
    id: String,
    build: Option<String>,
}

/// Wire form: `{"store":"epic","store_app_id":"Sugar","build":"1.0"}`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    store: Store,
    store_app_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    build: Option<String>,
}

impl TryFrom<Wire> for TitleKey {
    type Error = &'static str;
    fn try_from(wire: Wire) -> Result<Self, Self::Error> {
        let key = Self::new(wire.store, &wire.store_app_id).ok_or("invalid store app ID")?;
        match wire.build {
            Some(build) => key.with_build(&build).ok_or("invalid build"),
            None => Ok(key),
        }
    }
}

impl From<TitleKey> for Wire {
    fn from(key: TitleKey) -> Self {
        Self {
            store: key.store,
            store_app_id: key.id,
            build: key.build,
        }
    }
}

impl TitleKey {
    #[must_use]
    pub fn new(store: Store, id: &str) -> Option<Self> {
        store.adapter().valid_id(id).then(|| Self {
            store,
            id: id.to_owned(),
            build: None,
        })
    }

    #[must_use]
    pub fn steam(app_id: u32) -> Option<Self> {
        Self::new(Store::Steam, &app_id.to_string())
    }

    /// Parse a canonical local title ID.
    #[must_use]
    pub fn parse(title_id: &str) -> Option<Self> {
        let (prefix, id) = title_id.split_once('-')?;
        let store = Store::ALL
            .into_iter()
            .find(|store| store.adapter().prefix() == prefix)?;
        Self::new(store, id)
    }

    /// The same title at a recorded build.
    #[must_use]
    pub fn with_build(mut self, build: &str) -> Option<Self> {
        self.store.adapter().valid_build(build).then(|| {
            self.build = Some(build.to_owned());
            self
        })
    }

    #[must_use]
    pub fn store(&self) -> Store {
        self.store
    }

    #[must_use]
    pub fn adapter(&self) -> &'static dyn StoreAdapter {
        self.store.adapter()
    }

    /// The store's own app ID.
    #[must_use]
    pub fn store_app_id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn build(&self) -> Option<&str> {
        self.build.as_deref()
    }

    /// Canonical local title ID; the key for settings, routes and caches.
    #[must_use]
    pub fn title_id(&self) -> String {
        format!("{}-{}", self.adapter().prefix(), self.id)
    }

    /// Name for Mac files and folders keyed by this title; see
    /// [`file_name_for`].
    #[must_use]
    pub fn file_name(&self) -> String {
        file_name_for(&self.title_id())
    }

    /// The title a [`TitleKey::file_name`] names.
    #[must_use]
    pub fn from_file_name(name: &str) -> Option<Self> {
        Self::parse(&title_id_from_file_name(name)?)
    }

    /// Only for interfaces that still speak Steam (Steam's own URLs and
    /// window classes).
    #[must_use]
    pub fn steam_app_id(&self) -> Option<u32> {
        (self.store == Store::Steam)
            .then(|| self.id.parse().ok())
            .flatten()
    }

    /// May facts about this title leave the Mac (telemetry, reports, shared
    /// shaders)? Each store decides; local programs never do.
    #[must_use]
    pub fn shareable(&self) -> bool {
        self.adapter().shareable(&self.id)
    }

    #[must_use]
    pub fn launcher(&self) -> Launcher {
        self.adapter().launcher()
    }

    /// Key in per-title files and snapshots that predate other stores: a bare
    /// Steam app ID, otherwise the title ID.
    #[must_use]
    pub fn storage_key(&self) -> String {
        self.adapter()
            .storage_key(&self.id)
            .unwrap_or_else(|| self.title_id())
    }

    /// The window class the title's launcher gives its windows, if known.
    #[must_use]
    pub fn window_class(&self) -> Option<String> {
        use sha2::{Digest, Sha256};
        Some(self.adapter().window_class(&self.id).unwrap_or_else(|| {
            format!(
                "steam_app_portwyn-{:x}",
                Sha256::digest(self.title_id().as_bytes())
            )
        }))
    }
}

/// A title ID spelled for a Mac file name. Mac volumes usually ignore case
/// and Epic and Amazon IDs keep it, so each capital becomes `+` and its
/// lowercase letter. Title IDs never contain `+`, so distinct IDs keep
/// distinct names, and IDs without capitals (all Steam, GOG and local ones)
/// are unchanged. The exact spelling stays on the wire and in uploads.
#[must_use]
pub fn file_name_for(title_id: &str) -> String {
    let mut name = String::with_capacity(title_id.len() + 8);
    for c in title_id.chars() {
        if c.is_ascii_uppercase() {
            name.push('+');
            name.push(c.to_ascii_lowercase());
        } else {
            name.push(c);
        }
    }
    name
}

/// The title ID [`file_name_for`] spelled as `name`, or None for a name it
/// never produces.
#[must_use]
pub fn title_id_from_file_name(name: &str) -> Option<String> {
    let mut id = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match c {
            '+' => {
                let next = chars.next().filter(char::is_ascii_lowercase)?;
                id.push(next.to_ascii_uppercase());
            }
            c if c.is_ascii_uppercase() => return None,
            c => id.push(c),
        }
    }
    Some(id)
}

/// Whether a window class can only be a store game's.
#[must_use]
pub fn is_store_game_window(class: &str) -> bool {
    class == "steam_app_0"
        || class
            .strip_prefix("steam_app_portwyn-")
            .is_some_and(|id| Store::Local.adapter().valid_id(id))
        || Store::ALL
            .into_iter()
            .any(|store| store.adapter().owns_window_class(class))
}

impl std::fmt::Display for TitleKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.title_id())
    }
}

#[cfg(test)]
mod tests;
