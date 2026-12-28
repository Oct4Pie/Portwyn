//! Library grid model: tiles, sections, filters, ratings and favorites.
//! No `AppKit` here; the native grid only lays these out.

use crate::community_events::Rating;
use crate::library_model::{LibrarySnapshot, LibraryTitle};
use crate::library_presentation::{LibraryLive, STARTING_PORTWYN};
use portwyn_core::AppInstallationState as State;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

/// Steam writes its own manifests. Read them when the player returns to
/// the Library, then only during an active transfer while it stays in front.
#[derive(Default)]
pub struct SteamRefresh {
    last_request: Option<Instant>,
}

impl SteamRefresh {
    pub fn request(&mut self, now: Instant, focused: bool, downloading: bool) -> bool {
        if !focused {
            self.last_request = None;
            return false;
        }
        if self.last_request.is_some_and(|last| {
            !downloading || now.saturating_duration_since(last) < Duration::from_secs(3)
        }) {
            return false;
        }
        self.last_request = Some(now);
        true
    }
}

/// The filter buttons above the grid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LibraryFilter {
    #[default]
    All,
    Installed,
    Recent,
    Favorites,
    /// Windows files of removed apps and of apps not used for long.
    Unused,
}

/// Apps not used for this long are listed as unused.
const UNUSED_AFTER: u64 = 90 * 24 * 60 * 60;

impl LibraryFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Installed,
        Self::Recent,
        Self::Favorites,
        Self::Unused,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Installed => "Installed",
            Self::Recent => "Recent",
            Self::Favorites => "Favorites",
            Self::Unused => "Unused",
        }
    }
}

/// How well an app runs, in player terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Compatibility {
    WorksWell,
    Playable,
    HasIssues,
    DoesNotRun,
    AntiCheat,
    /// Only the project's own test Macs have results so far.
    TestedByPortwyn,
    CheckedByHand,
    NotTested,
}

/// Colour family for a status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Fair,
    Poor,
    Bad,
    Neutral,
}

impl Compatibility {
    /// The rating filter's choices, in menu order.
    pub const FILTERS: [Self; 7] = [
        Self::WorksWell,
        Self::Playable,
        Self::HasIssues,
        Self::DoesNotRun,
        Self::TestedByPortwyn,
        Self::CheckedByHand,
        Self::NotTested,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::WorksWell => "Works well",
            Self::Playable => "Playable",
            Self::HasIssues => "Has issues",
            Self::DoesNotRun => "Doesn’t run",
            Self::AntiCheat => "Blocked by anti-cheat",
            Self::TestedByPortwyn => "Tested by Portwyn",
            Self::CheckedByHand => "Checked by hand",
            Self::NotTested => "Not tested",
        }
    }

    #[must_use]
    pub fn tone(self) -> Tone {
        match self {
            Self::WorksWell => Tone::Good,
            Self::Playable => Tone::Fair,
            Self::HasIssues => Tone::Poor,
            Self::DoesNotRun | Self::AntiCheat => Tone::Bad,
            Self::TestedByPortwyn | Self::CheckedByHand | Self::NotTested => Tone::Neutral,
        }
    }

    /// Your own latest rating wins; otherwise the community status.
    #[must_use]
    pub fn from_sources(local: Option<Rating>, community: Option<&str>) -> Self {
        match local {
            Some(Rating::Perfect) => return Self::WorksWell,
            Some(Rating::Playable) => return Self::Playable,
            Some(Rating::Issues) => return Self::HasIssues,
            Some(Rating::Broken) => return Self::DoesNotRun,
            None => {}
        }
        match community {
            Some("Runs") => Self::WorksWell,
            Some("Runs with issues") => Self::HasIssues,
            Some("Fails") => Self::DoesNotRun,
            Some("Blocked by anti-cheat") => Self::AntiCheat,
            Some("Tested by Portwyn") => Self::TestedByPortwyn,
            Some("Checked by hand") => Self::CheckedByHand,
            _ => Self::NotTested,
        }
    }

    fn matches(self, wanted: Self) -> bool {
        self == wanted || (wanted == Self::DoesNotRun && self == Self::AntiCheat)
    }
}

/// What the grid asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryQuery {
    pub search: String,
    pub filter: LibraryFilter,
    pub rating: Option<Compatibility>,
}

impl LibraryQuery {
    fn is_default(&self) -> bool {
        self.search.trim().is_empty() && self.filter == LibraryFilter::All && self.rating.is_none()
    }
}

/// Per-app data from outside the guest report.
#[derive(Debug, Clone, Default)]
pub struct LibraryExtras {
    pub favorites: BTreeSet<String>,
    /// Latest local rating per Library id.
    pub ratings: BTreeMap<String, Rating>,
    /// Community status per title ID.
    pub community: BTreeMap<String, String>,
    /// Apps the player removed from the Library.
    pub removed: BTreeSet<String>,
    /// Windows folders that can be deleted, per title ID.
    pub app_data: BTreeMap<String, portwyn_protocol::AppData>,
}

impl LibraryExtras {
    #[must_use]
    pub fn compatibility(&self, id: &str) -> Compatibility {
        let community = self.community.get(id);
        Compatibility::from_sources(self.ratings.get(id).copied(), community.map(String::as_str))
    }
}

/// One cover in the grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTile {
    pub id: String,
    pub name: String,
    pub steam_app_id: Option<u32>,
    pub compatibility: Compatibility,
    /// Running, downloading and similar; `None` when nothing is happening.
    pub state: Option<TileState>,
    pub favorite: bool,
    pub last_played_unix: Option<u64>,
    /// Size of its Windows files and whether it was removed, under Unused.
    pub unused: Option<(u64, bool)>,
}

impl LibraryTile {
    #[must_use]
    pub fn tone(&self) -> Tone {
        self.state
            .map_or_else(|| self.compatibility.tone(), TileState::tone)
    }

    /// The line under the name: the state when there is one, else the rating.
    #[must_use]
    pub fn subtitle(&self) -> std::borrow::Cow<'static, str> {
        if let Some(TileState::Downloading(Some(progress))) = self.state {
            return crate::library_presentation::transfer_label(progress).into();
        }
        if let (None, Some((bytes, removed))) = (self.state, self.unused) {
            let size = crate::human_bytes(bytes);
            return if removed {
                format!("{size} · Removed")
            } else {
                size
            }
            .into();
        }
        self.state
            .map_or_else(|| self.compatibility.label(), TileState::label)
            .into()
    }
}

/// The same tiles in the same places: only the line under a name can differ.
#[must_use]
pub fn same_layout(old: &[LibrarySection], new: &[LibrarySection]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new).all(|(old, new)| {
            old.title == new.title
                && old.single_row == new.single_row
                && old.tiles.len() == new.tiles.len()
                && old.tiles.iter().zip(&new.tiles).all(|(old, new)| {
                    old.id == new.id
                        && old.name == new.name
                        && old.steam_app_id == new.steam_app_id
                        && old.favorite == new.favorite
                })
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TileState {
    Running,
    PreparingGraphics,
    /// Play waits for Portwyn itself.
    StartingPortwyn,
    Starting,
    Downloading(Option<portwyn_core::SteamInstallProgress>),
    NeedsUpdate,
    Missing,
    NeedsSetup,
    NeedsReset,
}

impl TileState {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::PreparingGraphics => "Preparing graphics…",
            Self::StartingPortwyn => STARTING_PORTWYN,
            Self::Starting => "Starting…",
            Self::Downloading(_) => "Downloading…",
            Self::NeedsUpdate => "Needs an update",
            Self::Missing => "Files missing",
            Self::NeedsSetup => "Needs setup",
            Self::NeedsReset => "Settings need a reset",
        }
    }

    #[must_use]
    pub fn tone(self) -> Tone {
        match self {
            Self::Running | Self::PreparingGraphics | Self::StartingPortwyn | Self::Starting => {
                Tone::Good
            }
            Self::Downloading(_) => Tone::Neutral,
            Self::NeedsUpdate | Self::NeedsSetup | Self::NeedsReset => Tone::Poor,
            Self::Missing => Tone::Bad,
        }
    }
}

/// A titled run of tiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibrarySection {
    pub title: Option<&'static str>,
    pub tiles: Vec<LibraryTile>,
    /// Show at most one row: the grid trims it to its column count.
    pub single_row: bool,
}

/// Most covers in the Continue Playing row.
pub const CONTINUE_LIMIT: usize = 8;

#[must_use]
pub fn steam_app_id(id: &str) -> Option<u32> {
    portwyn_core::title_id::steam_app_id(id)
}

fn tile_state(title: &LibraryTitle, live: &LibraryLive<'_>) -> Option<TileState> {
    if live.running.iter().any(|id| id == &title.title_id) {
        if live.preparing.iter().any(|id| id == &title.title_id) {
            return Some(TileState::PreparingGraphics);
        }
        return Some(TileState::Running);
    }
    if live.starting == Some(title.title_id.as_str()) {
        return Some(if live.starting_portwyn {
            TileState::StartingPortwyn
        } else {
            TileState::Starting
        });
    }
    match title.installation_state {
        State::Downloading => Some(TileState::Downloading(title.progress)),
        State::NeedsUpdate => Some(TileState::NeedsUpdate),
        State::Missing => Some(TileState::Missing),
        State::NeedsSetup => Some(TileState::NeedsSetup),
        State::Installed | State::Unknown if title.graphics.is_err() => Some(TileState::NeedsReset),
        State::Installed | State::Unknown => None,
    }
}

/// Installers, crash reporters, driver probes and runtime helpers that a
/// guest scan or a renderer observation can pick up. Not games.
#[must_use]
pub fn helper_program(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "setup",
        "install",
        "installer",
        "uninstall",
        "launcherhelper",
        "steam",
        "steamservice",
        "steamerrorreporter",
        "steamerrorreporter64",
        "dxsetup",
        "dxwebsetup",
        "oalinst",
        "crashreportclient",
    ];
    const PREFIX: &[&str] = &[
        "d3ddriverquery",
        "vc_redist",
        "vcredist",
        "dotnetfx",
        "ndp4",
        "windowsdesktop-runtime",
        "dotnet-runtime",
        "unins",
        "physx",
        "easyanticheat",
        "directx",
        "ue4prereq",
        "ueprereq",
    ];
    const CONTAINS: &[&str] = &[
        "redist",
        "prereqsetup",
        "crashhandler",
        "crashreport",
        "crashpad",
        "webhelper",
        "browsersubprocess",
        "webengineprocess",
    ];
    let name = name.trim().to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    EXACT.contains(&name)
        || PREFIX.iter().any(|prefix| name.starts_with(prefix))
        || CONTAINS.iter().any(|part| name.contains(part))
}

/// Steam titles come from Steam's own game list; anything you added stays.
fn hidden_helper(title: &LibraryTitle) -> bool {
    portwyn_core::title_key::TitleKey::parse(&title.title_id)
        .is_none_or(|key| key.store() == portwyn_core::title_key::Store::Local)
        && !title
            .sources
            .iter()
            .any(|source| source == portwyn_protocol::AppSource::Added.label())
        && helper_program(&title.display_name)
}

fn installed(title: &LibraryTitle) -> bool {
    !matches!(
        title.installation_state,
        State::Downloading | State::Missing | State::NeedsSetup
    )
}

fn by_name(a: &LibraryTile, b: &LibraryTile) -> std::cmp::Ordering {
    a.name
        .to_lowercase()
        .cmp(&b.name.to_lowercase())
        .then_with(|| a.id.cmp(&b.id))
}

fn by_recent(a: &LibraryTile, b: &LibraryTile) -> std::cmp::Ordering {
    b.last_played_unix
        .cmp(&a.last_played_unix)
        .then_with(|| by_name(a, b))
}

/// The size of an app's Windows files and whether it was removed, when it was
/// removed or hasn't been used for long.
fn unused(id: &str, live: &LibraryLive<'_>, extras: &LibraryExtras) -> Option<(u64, bool)> {
    let data = extras.app_data.get(id)?;
    let removed = extras.removed.contains(id);
    let played = live.stats.get(id).and_then(|stats| stats.last_played_unix);
    let last = data.last_used_unix.max(played.unwrap_or(0));
    (removed || last.saturating_add(UNUSED_AFTER) < live.now_unix).then_some((data.bytes, removed))
}

/// Grid sections for a query. With no search or filter, recently played apps
/// get a Continue Playing row above every app by name.
#[must_use]
pub fn library_sections(
    snapshot: &LibrarySnapshot,
    live: &LibraryLive<'_>,
    extras: &LibraryExtras,
    query: &LibraryQuery,
) -> Vec<LibrarySection> {
    let LibrarySnapshot::Reported(report) = snapshot else {
        return Vec::new();
    };
    let needle = query.search.trim().to_lowercase();
    let mut tiles: Vec<LibraryTile> = report
        .titles
        .iter()
        .filter(|title| !hidden_helper(title))
        .filter(|title| needle.is_empty() || title.display_name.to_lowercase().contains(&needle))
        .filter(|title| query.filter != LibraryFilter::Installed || installed(title))
        .map(|title| LibraryTile {
            id: title.title_id.clone(),
            name: title.display_name.clone(),
            steam_app_id: steam_app_id(&title.title_id),
            compatibility: extras.compatibility(&title.title_id),
            state: tile_state(title, live),
            favorite: extras.favorites.contains(&title.title_id),
            last_played_unix: live
                .stats
                .get(&title.title_id)
                .and_then(|stats| stats.last_played_unix),
            unused: (query.filter == LibraryFilter::Unused)
                .then(|| unused(&title.title_id, live, extras))
                .flatten(),
        })
        .filter(|tile| match query.filter {
            LibraryFilter::All | LibraryFilter::Installed => true,
            LibraryFilter::Recent => tile.last_played_unix.is_some(),
            LibraryFilter::Favorites => tile.favorite,
            LibraryFilter::Unused => tile.unused.is_some(),
        })
        .filter(|tile| {
            query
                .rating
                .is_none_or(|wanted| tile.compatibility.matches(wanted))
        })
        .collect();
    if query.filter == LibraryFilter::Recent {
        tiles.sort_by(by_recent);
        return vec![LibrarySection {
            title: None,
            tiles,
            single_row: false,
        }];
    }
    tiles.sort_by(by_name);
    if query.filter == LibraryFilter::Unused {
        tiles.sort_by_key(|tile| std::cmp::Reverse(tile.unused));
    }
    let mut recent: Vec<LibraryTile> = tiles
        .iter()
        .filter(|tile| tile.last_played_unix.is_some())
        .cloned()
        .collect();
    if !query.is_default() || recent.is_empty() || tiles.len() < 2 {
        return vec![LibrarySection {
            title: None,
            tiles,
            single_row: false,
        }];
    }
    recent.sort_by(by_recent);
    recent.truncate(CONTINUE_LIMIT);
    vec![
        LibrarySection {
            title: Some("Continue Playing"),
            tiles: recent,
            single_row: true,
        },
        LibrarySection {
            title: Some("All Apps"),
            tiles,
            single_row: false,
        },
    ]
}

/// Every distinct tile, in first-shown order.
#[must_use]
pub fn unique_tiles(sections: &[LibrarySection]) -> Vec<LibraryTile> {
    let mut seen = BTreeSet::new();
    sections
        .iter()
        .flat_map(|section| &section.tiles)
        .filter(|tile| seen.insert(tile.id.clone()))
        .cloned()
        .collect()
}

/// What to say when a query leaves nothing to show but the Library has apps.
#[must_use]
pub fn no_results(query: &LibraryQuery) -> (String, String) {
    let search = query.search.trim();
    if !search.is_empty() {
        return ("No matches".into(), format!("No app matches “{search}”."));
    }
    match (query.filter, query.rating) {
        (LibraryFilter::Favorites, _) => (
            "No favorites yet".into(),
            "Right-click an app and choose Add to Favorites.".into(),
        ),
        (LibraryFilter::Recent, _) => (
            "Nothing played yet".into(),
            "Apps you play appear here.".into(),
        ),
        (LibraryFilter::Unused, _) => (
            "No unused apps".into(),
            "While Portwyn is running, this shows Windows apps you removed or haven’t used for 90 days."
                .into(),
        ),
        (_, Some(rating)) => (
            "No apps".into(),
            format!("No app is rated “{}”.", rating.label()),
        ),
        _ => ("No apps".into(), "No app is installed yet.".into()),
    }
}

/// The latest local rating per Library id, from newest session to oldest.
#[must_use]
pub fn latest_ratings(
    sessions: &[crate::telemetry::SessionRecord],
    ratings: &BTreeMap<String, Rating>,
) -> BTreeMap<String, Rating> {
    let mut ordered: Vec<_> = sessions
        .iter()
        .filter(|session| ratings.contains_key(&session.session_id))
        .collect();
    ordered.sort_by_key(|session| std::cmp::Reverse(session.started_unix_seconds));
    let mut latest = BTreeMap::new();
    for session in ordered {
        let Some(id) = session.title_id() else {
            continue;
        };
        latest
            .entry(id)
            .or_insert(ratings[session.session_id.as_str()]);
    }
    latest
}

/// Every saved session rating, by session id. Unreadable files are skipped.
#[must_use]
pub fn saved_ratings(root: &Path) -> BTreeMap<String, Rating> {
    let Ok(entries) = std::fs::read_dir(root.join("Ratings")) else {
        return BTreeMap::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let id = path.file_stem()?.to_str()?.to_owned();
            let bytes = std::fs::read(&path).ok().filter(|b| b.len() <= 4096)?;
            let event: crate::community_events::RatingEvent =
                serde_json::from_slice(&bytes).ok()?;
            Some((id, event.rating))
        })
        .collect()
}

const FAVORITES: &str = "library-favorites.json";
const REMOVED: &str = "library-removed.json";
const REMOVED_LIMIT: u64 = 512 * 1024;

/// What else the player loses with an app's Windows files.
#[must_use]
pub fn delete_warning(data: &portwyn_protocol::AppData) -> String {
    let mut others: Vec<&str> = data
        .others
        .iter()
        .map(String::as_str)
        .filter(|name| !helper_program(name))
        .collect();
    others.dedup();
    let mut text = "Saves, settings and everything else in them are deleted for good.".to_owned();
    if !others.is_empty() {
        text.push_str(" This also deletes ");
        text.push_str(&others.join(", "));
        text.push('.');
    }
    text
}

/// Apps the player removed from the Library; none if the list can't be read.
#[must_use]
pub fn load_removed(root: &Path) -> BTreeSet<String> {
    removed_apps(root).unwrap_or_default()
}

fn removed_apps(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    use portwyn_core::beneath;
    let dir = beneath::open_root(root)?;
    match beneath::read_file(dir, std::ffi::OsStr::new(REMOVED), REMOVED_LIMIT) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(error) => Err(error.into()),
    }
}

/// Only filter the grid's copy. History, launch policy and the guest's
/// discovery records must still work for apps started outside the Library.
pub fn retain_grid_apps(root: &Path, snapshot: &mut LibrarySnapshot) {
    if let LibrarySnapshot::Reported(report) = snapshot {
        let mut removed = removed_apps(root).unwrap_or_default();
        removed.retain(|id| portwyn_core::title_id::valid_executable_id(id));
        report
            .titles
            .retain(|title| !removed.contains(&title.title_id));
    }
}

/// The installed apps the Library shows, by name, for the Dock menu.
#[must_use]
pub fn dock_apps(root: &Path, mut snapshot: LibrarySnapshot, limit: usize) -> Vec<LibraryTitle> {
    retain_grid_apps(root, &mut snapshot);
    let LibrarySnapshot::Reported(report) = snapshot else {
        return Vec::new();
    };
    let mut titles: Vec<_> = report
        .titles
        .into_iter()
        .filter(|title| title.installation_state == State::Installed && !hidden_helper(title))
        .collect();
    titles.sort_by_cached_key(|title| title.display_name.to_lowercase());
    titles.truncate(limit);
    titles
}

/// Remove a local cover or restore it after a successful Add App.
///
/// # Errors
/// Rejects store titles, unresolved records and unreadable or full lists.
pub fn set_app_removed(root: &Path, id: &str, remove: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        portwyn_core::title_id::valid_executable_id(id),
        "Expected a local app"
    );
    let mut ids = removed_apps(root)?;
    let changed = if remove {
        ids.insert(id.to_owned())
    } else {
        ids.remove(id)
    };
    if changed {
        let path = root.join(REMOVED);
        anyhow::ensure!(
            u64::try_from(serde_json::to_vec_pretty(&ids)?.len())? < REMOVED_LIMIT,
            "Library list full"
        );
        crate::telemetry_store::atomic_json(&path, &ids)?;
    }
    Ok(())
}

/// Favorites saved in Portwyn's application support folder.
#[must_use]
pub fn load_favorites(root: &Path) -> BTreeSet<String> {
    std::fs::read(root.join(FAVORITES))
        .ok()
        .filter(|bytes| bytes.len() <= 256 * 1024)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Add or remove a favorite; returns whether it is now a favorite.
///
/// # Errors
/// Returns an error when the favorites file can't be written.
pub fn toggle_favorite(root: &Path, id: &str) -> anyhow::Result<bool> {
    let mut favorites = load_favorites(root);
    let now = if favorites.remove(id) {
        false
    } else {
        favorites.insert(id.to_owned());
        true
    };
    crate::telemetry_store::atomic_json(&root.join(FAVORITES), &favorites)?;
    Ok(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_model::{LibraryReport, LibraryTitle};
    use crate::library_presentation::PlayStats;
    use portwyn_core::{ResolvedGraphicsPreferences, SelectionObjective, SteamClientEvidence};

    #[test]
    fn steam_refresh_stops_on_completion_or_focus_loss() {
        let t = Instant::now();
        let mut refresh = SteamRefresh::default();
        assert!(!refresh.request(t, false, true));
        assert!(refresh.request(t, true, false));
        assert!(!refresh.request(t + Duration::from_secs(1), true, true));
        assert!(refresh.request(t + Duration::from_secs(3), true, true));
        assert!(!refresh.request(t + Duration::from_secs(20), true, false));
        assert!(!refresh.request(t + Duration::from_secs(25), false, true));
        assert!(refresh.request(t + Duration::from_secs(26), true, false));
    }

    fn title(id: &str, name: &str, state: State) -> LibraryTitle {
        LibraryTitle {
            title_id: id.into(),
            display_name: name.into(),
            installed_bytes: 1,
            installation_state: state,
            progress: None,
            sources: vec![],
            graphics: Ok(ResolvedGraphicsPreferences {
                stack: "dxvk-kosmickrisp".into(),
                objective: SelectionObjective::Compatibility,
                option_values: BTreeMap::default(),
            }),
            uses_title_override: false,
            requested_stack: None,
            api_routes: vec![],
        }
    }

    fn snapshot() -> LibrarySnapshot {
        LibrarySnapshot::Reported(LibraryReport {
            client: SteamClientEvidence::Installed {
                recorded_account_count: 1,
            },
            installed_bytes: 0,
            graphics_stacks: vec![],
            titles: vec![
                title("steam-3", "gamma", State::Installed),
                title("steam-1", "Alpha", State::Installed),
                title("steam-2", "Beta", State::Downloading),
                title("exe-4", "Delta Tool", State::Installed),
            ],
        })
    }

    const NOW: u64 = 1_800_000_000;

    fn live() -> LibraryLive<'static> {
        let mut live = LibraryLive {
            now_unix: NOW,
            ..LibraryLive::default()
        };
        for (id, ago) in [("steam-3", 86_400), ("exe-4", 3_600)] {
            live.stats.insert(
                id.into(),
                PlayStats {
                    last_played_unix: Some(NOW - ago),
                    total_seconds: 600,
                },
            );
        }
        live
    }

    fn data(bytes: u64, last_used_unix: u64, others: &[&str]) -> portwyn_protocol::AppData {
        portwyn_protocol::AppData {
            title_id: String::new(),
            bytes,
            last_used_unix,
            others: others.iter().map(|&name| name.into()).collect(),
        }
    }

    #[test]
    fn unused_lists_removed_and_long_unused_apps_by_size() {
        let mut snapshot = snapshot();
        let LibrarySnapshot::Reported(report) = &mut snapshot else {
            unreachable!()
        };
        for (id, name) in [("exe-5", "Old"), ("exe-6", "Removed"), ("exe-7", "Unknown")] {
            report.titles.push(title(id, name, State::Installed));
        }
        let old = NOW - UNUSED_AFTER - 1;
        let mut extras = LibraryExtras::default();
        extras.removed.insert("exe-6".into());
        extras.removed.insert("exe-7".into());
        // Played an hour ago, though its folder looks old.
        extras
            .app_data
            .insert("exe-4".into(), data(9_000_000_000, old, &[]));
        extras
            .app_data
            .insert("exe-5".into(), data(2_000_000_000, old, &[]));
        extras
            .app_data
            .insert("exe-6".into(), data(5_000_000_000, NOW, &[]));
        let query = LibraryQuery {
            filter: LibraryFilter::Unused,
            ..LibraryQuery::default()
        };
        let sections = library_sections(&snapshot, &live(), &extras, &query);
        assert_eq!(sections.len(), 1);
        assert_eq!(names(&sections[0]), ["Removed", "Old"]);
        let lines: Vec<_> = sections[0]
            .tiles
            .iter()
            .map(LibraryTile::subtitle)
            .collect();
        assert_eq!(lines, ["5.0 GB · Removed", "2.0 GB"]);
        let all = library_sections(&snapshot, &live(), &extras, &LibraryQuery::default());
        assert!(
            all.iter()
                .flat_map(|s| &s.tiles)
                .all(|t| t.unused.is_none())
        );
    }

    #[test]
    fn deleting_names_the_other_apps_but_not_helpers() {
        assert!(!delete_warning(&data(1, 1, &["unins000", "vc_redist.x64"])).contains("This also"));
        assert!(
            delete_warning(&data(1, 1, &["Editor", "unins000", "Server"]))
                .ends_with("This also deletes Editor, Server.")
        );
    }

    fn names(section: &LibrarySection) -> Vec<&str> {
        section.tiles.iter().map(|t| t.name.as_str()).collect()
    }

    #[test]
    fn default_view_has_continue_row_then_every_app_by_name() {
        let sections = library_sections(
            &snapshot(),
            &live(),
            &LibraryExtras::default(),
            &LibraryQuery::default(),
        );
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].title, Some("Continue Playing"));
        assert!(sections[0].single_row);
        assert_eq!(names(&sections[0]), ["Delta Tool", "gamma"]);
        assert_eq!(
            names(&sections[1]),
            ["Alpha", "Beta", "Delta Tool", "gamma"]
        );
        assert_eq!(unique_tiles(&sections).len(), 4);
    }

    #[test]
    fn search_and_filters_drop_the_continue_row() {
        let extras = LibraryExtras {
            favorites: BTreeSet::from(["steam-1".to_owned()]),
            ..LibraryExtras::default()
        };
        let run = |query: LibraryQuery| library_sections(&snapshot(), &live(), &extras, &query);
        let search = run(LibraryQuery {
            search: " ALP".into(),
            ..LibraryQuery::default()
        });
        assert_eq!(search.len(), 1);
        assert_eq!(names(&search[0]), ["Alpha"]);
        let installed = run(LibraryQuery {
            filter: LibraryFilter::Installed,
            ..LibraryQuery::default()
        });
        assert_eq!(names(&installed[0]), ["Alpha", "Delta Tool", "gamma"]);
        let recent = run(LibraryQuery {
            filter: LibraryFilter::Recent,
            ..LibraryQuery::default()
        });
        assert_eq!(names(&recent[0]), ["Delta Tool", "gamma"]);
        let favorites = run(LibraryQuery {
            filter: LibraryFilter::Favorites,
            ..LibraryQuery::default()
        });
        assert_eq!(names(&favorites[0]), ["Alpha"]);
        assert!(favorites[0].tiles[0].favorite);
    }

    #[test]
    fn ratings_prefer_your_own_and_filter_by_label() {
        assert_eq!(
            Compatibility::from_sources(Some(Rating::Playable), Some("Runs")),
            Compatibility::Playable
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Runs")),
            Compatibility::WorksWell
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Runs with issues")),
            Compatibility::HasIssues
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Blocked by anti-cheat")),
            Compatibility::AntiCheat
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Tested by Portwyn")),
            Compatibility::TestedByPortwyn
        );
        assert_eq!(Compatibility::TestedByPortwyn.label(), "Tested by Portwyn");
        assert_eq!(
            Compatibility::from_sources(None, Some("Checked by hand")).label(),
            "Checked by hand"
        );
        assert_eq!(
            Compatibility::from_sources(None, Some("Not enough reports")),
            Compatibility::NotTested
        );
        let extras = LibraryExtras {
            community: BTreeMap::from([
                ("steam-1".to_owned(), "Runs".to_owned()),
                ("steam-3".to_owned(), "Fails".to_owned()),
            ]),
            ratings: BTreeMap::from([("exe-4".to_owned(), Rating::Issues)]),
            ..LibraryExtras::default()
        };
        let rated = |rating| {
            library_sections(
                &snapshot(),
                &live(),
                &extras,
                &LibraryQuery {
                    rating: Some(rating),
                    ..LibraryQuery::default()
                },
            )
            .remove(0)
        };
        assert_eq!(names(&rated(Compatibility::WorksWell)), ["Alpha"]);
        assert_eq!(names(&rated(Compatibility::HasIssues)), ["Delta Tool"]);
        assert_eq!(names(&rated(Compatibility::DoesNotRun)), ["gamma"]);
        assert_eq!(names(&rated(Compatibility::NotTested)), ["Beta"]);
    }

    #[test]
    fn state_line_wins_over_rating() {
        let mut live = live();
        live.running.push("steam-1".into());
        let sections = library_sections(
            &snapshot(),
            &live,
            &LibraryExtras::default(),
            &LibraryQuery {
                search: "a".into(),
                ..LibraryQuery::default()
            },
        );
        let subtitle = |name: &str| {
            sections[0]
                .tiles
                .iter()
                .find(|t| t.name == name)
                .map(LibraryTile::subtitle)
        };
        assert_eq!(subtitle("Alpha").as_deref(), Some("Running"));
        assert_eq!(subtitle("Beta").as_deref(), Some("Downloading…"));
        assert_eq!(subtitle("gamma").as_deref(), Some("Not tested"));
        live.preparing.push("steam-1".into());
        let sections = library_sections(
            &snapshot(),
            &live,
            &LibraryExtras::default(),
            &LibraryQuery {
                search: "alpha".into(),
                ..LibraryQuery::default()
            },
        );
        assert_eq!(sections[0].tiles[0].subtitle(), "Preparing graphics…");
    }

    fn session(id: char, appid: u32, started: u64) -> crate::telemetry::SessionRecord {
        serde_json::from_value(serde_json::json!({"schema_version":1,"finalized":true,"session_id":id.to_string().repeat(32),"started_unix_seconds":started,"duration_ms":60_000,
            "identity":{"steam_app_id":appid,"executable_name":"game.exe","executable_sha256":null,"process_role":"game"},
            "route":{"requested":{},"actual":{},"spoofs":{},"lean":null,"graphics_pipeline_library":null},"versions":{},"outcomes":[],"windows_exception":null,"performance":{},"wsi":null,"unavailable":[]})).unwrap()
    }

    #[test]
    fn newest_rated_session_decides_and_files_round_trip() {
        let sessions = [
            session('a', 1, 100),
            session('b', 1, 300),
            session('c', 2, 200),
            session('d', 1, 400),
        ];
        let ratings = BTreeMap::from([
            ("a".repeat(32), Rating::Broken),
            ("b".repeat(32), Rating::Perfect),
            ("c".repeat(32), Rating::Issues),
        ]);
        let latest = latest_ratings(&sessions, &ratings);
        assert_eq!(latest.get("steam-1"), Some(&Rating::Perfect));
        assert_eq!(latest.get("steam-2"), Some(&Rating::Issues));
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("Ratings")).unwrap();
        std::fs::write(
            root.path()
                .join("Ratings")
                .join(format!("{}.json", "b".repeat(32))),
            serde_json::json!({"schema_version":1,"event_id":"b".repeat(32),"rating":"playable"})
                .to_string(),
        )
        .unwrap();
        std::fs::write(root.path().join("Ratings/bad.json"), b"{").unwrap();
        let saved = saved_ratings(root.path());
        assert_eq!(saved.len(), 1);
        assert_eq!(saved.get(&"b".repeat(32)), Some(&Rating::Playable));
    }

    #[test]
    fn removed_apps_stay_out_of_fresh_inventory_and_can_be_added_again() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let local = format!("exe-{}", "a".repeat(64));
        let mut original = snapshot();
        let LibrarySnapshot::Reported(report) = &mut original else {
            unreachable!()
        };
        report.titles = vec![title(&local, "Added app", State::Installed)];
        toggle_favorite(root, &local).unwrap();
        for id in [
            "steam-1",
            "epic-Sugar",
            "gog-1207658924",
            "exe-1",
            "discovery-1",
        ] {
            assert!(set_app_removed(root, id, true).is_err());
        }
        for removed in [true, true, false, false] {
            set_app_removed(root, &local, removed).unwrap();
            let mut visible = original.clone();
            retain_grid_apps(root, &mut visible);
            let LibrarySnapshot::Reported(grid) = &visible else {
                unreachable!()
            };
            assert_eq!(grid.titles.is_empty(), removed);
            assert_eq!(dock_apps(root, original.clone(), 24).is_empty(), removed);
            if !removed {
                assert_eq!(visible, original);
            }
            assert!(load_favorites(root).contains(&local));
        }
    }

    #[test]
    fn the_dock_lists_the_librarys_installed_apps_by_name() {
        let root = tempfile::tempdir().unwrap();
        let mut shown = snapshot();
        let LibrarySnapshot::Reported(report) = &mut shown else {
            unreachable!()
        };
        report
            .titles
            .push(title("exe-9", "vc_redist.x64.exe", State::Installed));
        let names = |limit| -> Vec<String> {
            dock_apps(root.path(), shown.clone(), limit)
                .into_iter()
                .map(|title| title.display_name)
                .collect()
        };
        assert_eq!(names(24), ["Alpha", "Delta Tool", "gamma"]);
        assert_eq!(names(2), ["Alpha", "Delta Tool"]);
        assert!(dock_apps(root.path(), LibrarySnapshot::NotReported, 24).is_empty());
    }

    #[test]
    fn a_game_waiting_for_portwyn_says_so() {
        let live = LibraryLive {
            starting: Some("steam-1"),
            starting_portwyn: true,
            ..LibraryLive::default()
        };
        let waiting = title("steam-1", "Alpha", State::Installed);
        assert_eq!(
            tile_state(&waiting, &live).unwrap().label(),
            "Starting Portwyn…"
        );
        let sent = LibraryLive {
            starting_portwyn: false,
            ..live
        };
        assert_eq!(tile_state(&waiting, &sent), Some(TileState::Starting));
    }

    #[test]
    fn damaged_removal_list_cannot_hide_store_games_or_be_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut visible = snapshot();
        std::fs::write(root.join(REMOVED), br#"["steam-1"]"#).unwrap();
        retain_grid_apps(root, &mut visible);
        assert_eq!(visible, snapshot());
        std::fs::write(root.join(REMOVED), b"{").unwrap();
        assert!(set_app_removed(root, &format!("exe-{}", "a".repeat(64)), true).is_err());
        assert_eq!(std::fs::read(root.join(REMOVED)).unwrap(), b"{");
    }

    #[test]
    fn tile_distinguishes_steam_progress_from_playable_or_running_games() {
        let mut data = snapshot();
        let LibrarySnapshot::Reported(report) = &mut data else {
            unreachable!()
        };
        report.titles[2].progress = Some(portwyn_core::SteamInstallProgress::Installing(29));
        let subtitle = |live: &LibraryLive<'_>| {
            let sections = library_sections(
                &data,
                live,
                &LibraryExtras::default(),
                &LibraryQuery::default(),
            );
            unique_tiles(&sections)
                .iter()
                .find(|t| t.id == "steam-2")
                .unwrap()
                .subtitle()
        };
        let mut playing = live();
        assert_eq!(subtitle(&playing), "Installing 29%");
        playing.running.push("steam-2".into());
        assert_eq!(subtitle(&playing), "Running");
    }

    #[test]
    fn download_progress_keeps_the_tiles_in_place() {
        let tile = |id: &str, state| LibraryTile {
            id: id.to_owned(),
            name: id.to_owned(),
            steam_app_id: None,
            compatibility: Compatibility::NotTested,
            state,
            favorite: false,
            last_played_unix: None,
            unused: None,
        };
        let sections = |tiles| {
            vec![LibrarySection {
                title: None,
                tiles,
                single_row: false,
            }]
        };
        let old = sections(vec![tile("a", None), tile("b", None)]);
        let state = Some(TileState::Downloading(None));
        assert!(same_layout(
            &old,
            &sections(vec![tile("a", None), tile("b", state)])
        ));
        assert!(!same_layout(
            &old,
            &sections(vec![tile("b", None), tile("a", None)])
        ));
        assert!(!same_layout(&old, &sections(vec![tile("a", None)])));
        let mut favorite = old.clone();
        favorite[0].tiles[1].favorite = true;
        assert!(!same_layout(&old, &favorite));
    }

    #[test]
    fn helper_programs_stay_out_of_the_library() {
        for name in [
            "d3ddriverquery64",
            "VC_redist.x64.exe",
            "UnityCrashHandler64",
            "UE4PrereqSetup_x64",
            "DXSETUP",
            "unins000",
            "EasyAntiCheat_EOS_Setup",
            "steamwebhelper",
        ] {
            assert!(helper_program(name), "{name}");
        }
        for name in ["Teeworlds", "Setup Wizard Simulator", "Redfall", "Skyhaven"] {
            assert!(!helper_program(name), "{name}");
        }
        let LibrarySnapshot::Reported(mut report) = snapshot() else {
            unreachable!()
        };
        report
            .titles
            .push(title("exe-5", "d3ddriverquery64", State::Unknown));
        let mut added = title("exe-6", "vcredist_tool", State::Installed);
        added.sources = vec![portwyn_protocol::AppSource::Added.label().into()];
        report.titles.push(added);
        // Steam's own list is trusted even when a name looks like a helper.
        report
            .titles
            .push(title("steam-7", "Crashpad Racer", State::Installed));
        let tiles = unique_tiles(&library_sections(
            &LibrarySnapshot::Reported(report),
            &live(),
            &LibraryExtras::default(),
            &LibraryQuery::default(),
        ));
        let ids: Vec<_> = tiles.iter().map(|t| t.id.as_str()).collect();
        assert!(!ids.contains(&"exe-5"));
        assert!(ids.contains(&"exe-6") && ids.contains(&"steam-7"));
    }

    #[test]
    fn favorites_round_trip_and_empty_texts() {
        let root = tempfile::tempdir().unwrap();
        assert!(toggle_favorite(root.path(), "steam-1").unwrap());
        assert!(load_favorites(root.path()).contains("steam-1"));
        assert!(!toggle_favorite(root.path(), "steam-1").unwrap());
        assert!(load_favorites(root.path()).is_empty());
        assert_eq!(
            no_results(&LibraryQuery {
                filter: LibraryFilter::Favorites,
                ..LibraryQuery::default()
            })
            .0,
            "No favorites yet"
        );
        assert_eq!(
            no_results(&LibraryQuery {
                search: "zz".into(),
                ..LibraryQuery::default()
            })
            .1,
            "No app matches “zz”."
        );
    }
}
