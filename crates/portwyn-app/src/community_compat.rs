//! Public aggregates only. Never use a developer token for player hints.
use crate::refresh_schedule::Schedule;
use anyhow::Result;
use portwyn_core::title_key::{Store, TitleKey};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
/// `/v1/compat`: `games` names Steam titles by `steam_app_id`;
/// `store_games` names any store by `store` and `store_app_id`.
#[derive(Deserialize)]
struct Catalogue {
    games: Vec<Game>,
    #[serde(default)]
    hand_checked: Vec<Game>,
    #[serde(default)]
    store_games: Vec<Game>,
    #[serde(default)]
    anti_cheat: Vec<Cheat>,
}
/// `AreWeAntiCheatYet`'s Steam games: `blocked` (Denied or Broken there) or
/// `not-blocked` (Supported, Running or Planned). Steam titles only.
#[derive(Deserialize)]
struct Cheat {
    app_id: u32,
    status: String,
}
#[derive(Deserialize)]
struct Game {
    #[serde(default)]
    steam_app_id: Option<u32>,
    /// A store this app doesn't know is skipped, not an error.
    #[serde(default)]
    store: Option<String>,
    #[serde(default)]
    store_app_id: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    newly_working: Option<Improvement>,
}
#[derive(Deserialize)]
struct Improvement {
    since_version: String,
}
impl Game {
    fn title(&self, steam_form: bool) -> Option<TitleKey> {
        match (
            steam_form,
            self.steam_app_id,
            &self.store,
            &self.store_app_id,
        ) {
            (true, Some(id), None, None) => TitleKey::steam(id),
            (false, None, Some(store), Some(id)) => TitleKey::new(Store::parse(store)?, id),
            _ => None,
        }
        .filter(TitleKey::shareable)
    }
}
impl Catalogue {
    /// Every entry by title ID; a `games` entry wins over a repeat.
    fn titles(&self) -> BTreeMap<String, &Game> {
        let mut out = BTreeMap::new();
        for (games, steam_form) in [(&self.store_games, false), (&self.games, true)] {
            for game in games {
                if let Some(title) = game.title(steam_form) {
                    out.insert(title.title_id(), game);
                }
            }
        }
        out
    }
}
fn read(root: &Path) -> Option<Arc<Catalogue>> {
    type Version = (PathBuf, u64, SystemTime, u64);
    static READ: Mutex<Option<(Version, Option<Arc<Catalogue>>)>> = Mutex::new(None);
    let path = root.join("cache").join("community.json");
    let metadata = std::fs::metadata(&path).ok()?;
    if metadata.len() > 4 * 1024 * 1024 {
        return None;
    }
    let version = (
        path,
        metadata.ino(),
        metadata.modified().ok()?,
        metadata.len(),
    );
    let mut last = READ.lock().ok()?;
    if let Some((seen, catalogue)) = &*last
        && *seen == version
    {
        return catalogue.clone();
    }
    let catalogue = std::fs::read(&version.0)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .map(Arc::new);
    *last = Some((version, catalogue.clone()));
    catalogue
}
/// Shown before a listed game's first Play and in its App Settings.
pub const ANTI_CHEAT_WARNING: &str = "This game uses anti-cheat that may not work on Portwyn. It might not start or might get you kicked online.";
/// The Library's one-line form of [`ANTI_CHEAT_WARNING`].
pub const ANTI_CHEAT_NOTE: &str = "Uses anti-cheat that may not work on Portwyn.";
const WARNED_FILE: &str = "anti-cheat-warned.json";

/// Listed as using anti-cheat, whatever its status: support under Proton
/// on a PC or Steam Deck doesn't carry over to Portwyn. A warning only.
#[must_use]
pub fn anti_cheat(root: &Path, id: &str) -> bool {
    let Some(app) = TitleKey::parse(id).and_then(|t| t.steam_app_id()) else {
        return false;
    };
    read(root).is_some_and(|d| d.anti_cheat.iter().any(|c| c.app_id == app))
}

/// True once per game: the first time a listed game is about to be played
/// or downloaded. Records that the player has seen the warning.
#[must_use]
pub fn take_anti_cheat_warning(root: &Path, id: &str) -> bool {
    if !anti_cheat(root, id) {
        return false;
    }
    let path = root.join("cache").join(WARNED_FILE);
    let mut warned: std::collections::BTreeSet<String> = std::fs::read(&path)
        .ok()
        .filter(|b| b.len() <= 1024 * 1024)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if !warned.insert(id.to_owned()) {
        return false;
    }
    if let Err(error) = crate::telemetry_store::atomic_json(&path, &warned) {
        eprintln!("anti-cheat warning record: {error:#}");
    }
    true
}

#[must_use]
pub fn blocked(root: &Path, id: &str) -> bool {
    let Some(app) = TitleKey::parse(id).and_then(|t| t.steam_app_id()) else {
        return false;
    };
    read(root).is_some_and(|d| {
        d.anti_cheat
            .iter()
            .any(|c| c.app_id == app && c.status == "blocked")
    })
}
/// Community status by title ID, e.g. `Runs`.
#[must_use]
pub fn title_statuses(root: &Path) -> BTreeMap<String, String> {
    read(root)
        .map(|d| {
            let mut statuses: BTreeMap<_, _> = d
                .titles()
                .into_iter()
                .filter_map(|(id, g)| Some((id, g.status.clone()?)))
                .collect();
            for game in &d.hand_checked {
                if let Some(title) = game.title(true) {
                    statuses
                        .entry(title.title_id())
                        .or_insert_with(|| "Checked by hand".into());
                }
            }
            // Blocked titles often have no public session totals at all.
            for cheat in &d.anti_cheat {
                if cheat.status == "blocked"
                    && let Some(title) = TitleKey::steam(cheat.app_id).filter(TitleKey::shareable)
                {
                    statuses.insert(title.title_id(), "Blocked by anti-cheat".into());
                }
            }
            statuses
        })
        .unwrap_or_default()
}
#[must_use]
pub fn improved(root: &Path, id: &str) -> bool {
    let Some(title) = TitleKey::parse(id) else {
        return false;
    };
    let id = title.title_id();
    let played = crate::telemetry_store::TelemetryStore::open(root)
        .and_then(|s| s.sessions())
        .is_ok_and(|sessions| {
            sessions.iter().any(|s| {
                s.identity
                    .title
                    .as_ref()
                    .is_some_and(|t| t.title_id() == id)
                    && s.versions
                        .get("portwyn")
                        .is_some_and(|v| v != env!("CARGO_PKG_VERSION"))
            })
        });
    played
        && read(root).is_some_and(|d| {
            d.titles().get(&id).is_some_and(|g| {
                g.newly_working
                    .as_ref()
                    .is_some_and(|i| i.since_version == env!("CARGO_PKG_VERSION"))
            })
        })
}
fn check(bytes: &[u8]) -> Result<Catalogue> {
    let parsed: Catalogue = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        parsed.games.len() <= 2000
            && parsed.store_games.len() <= 2000
            && parsed.hand_checked.len() <= 2000
            && parsed.anti_cheat.len() <= 10000,
        "community catalogue too large"
    );
    Ok(parsed)
}
fn refresh(root: &Path, now: u64) -> Result<()> {
    let cache = root.join("cache");
    let schedule = Schedule::new(cache.join("community-attempt.json"), 86_400);
    schedule.run(now, &|| true, || {
        let file = crate::service_download::fetch(&cache, "/v1/compat", 4 * 1024 * 1024, &|| true)?;
        check(&std::fs::read(file.path())?)?;
        file.persist(cache.join("community.json"))?;
        Ok(())
    })?;
    Ok(())
}
pub fn start(root: PathBuf) {
    if crate::service_download::base().is_none() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("portwyn-community".into())
        .spawn(move || {
            loop {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                let _ = refresh(&root, now.as_secs());
                std::thread::sleep(Duration::from_secs(60));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_refresh_does_not_wait_until_tomorrow() {
        let root = tempfile::tempdir().unwrap();
        let body = br#"{"games":[{"steam_app_id":570,"status":"Runs"}]}"#.to_vec();
        let server = crate::service_download::tests::serve(vec![(0, Vec::new()), (200, body)]);
        let now = 1_700_000_000;
        assert!(refresh(root.path(), now).is_err());
        refresh(root.path(), now + 59).unwrap();
        assert_eq!(crate::service_download::tests::unanswered(), 1);
        refresh(root.path(), now + 60).unwrap();
        assert_eq!(crate::service_download::tests::unanswered(), 0);
        server.join().unwrap();
        assert_eq!(title_statuses(root.path())["steam-570"], "Runs");
    }

    #[test]
    fn steam_games_and_store_games_key_by_title_id() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let document = serde_json::json!({
            "games": [
                {"steam_app_id": 570, "status": "Runs", "chips": []},
                {"steam_app_id": 480, "status": "Runs"},
                {"store": "epic", "store_app_id": "Sugar", "status": "Wrong list"}
            ],
            "store_games": [
                {"store": "epic", "store_app_id": "Sugar", "status": "Runs with issues"},
                {"store": "gog", "store_app_id": "1207658924", "status": "Fails"},
                {"store": "steam", "store_app_id": "570", "status": "Superseded"},
                {"store": "epic", "store_app_id": "../x", "status": "Runs"},
                {"store": "local", "store_app_id": "a", "status": "Runs"},
                {"store": "itch", "store_app_id": "a", "status": "Runs"},
                {"steam_app_id": 730, "status": "Wrong list"}
            ],
            "hand_checked": [{"steam_app_id":440}, {"steam_app_id":570}],
            "anti_cheat": [{"app_id":730, "status":"blocked"}, {"app_id":570, "status":"not-blocked"}],
            "buyer_view": []
        });
        let bytes = serde_json::to_vec(&document).unwrap();
        assert!(check(&bytes).is_ok());
        std::fs::write(cache.join("community.json"), bytes).unwrap();
        assert_eq!(
            title_statuses(root.path()),
            BTreeMap::from([
                ("epic-Sugar".to_owned(), "Runs with issues".to_owned()),
                ("gog-1207658924".to_owned(), "Fails".to_owned()),
                ("steam-440".to_owned(), "Checked by hand".to_owned()),
                ("steam-570".to_owned(), "Runs".to_owned()),
                ("steam-730".to_owned(), "Blocked by anti-cheat".to_owned()),
            ])
        );
        assert!(blocked(root.path(), "steam-730"));
        assert!(!blocked(root.path(), "epic-Sugar"));
        assert!(!blocked(root.path(), "steam-x"));
        assert!(anti_cheat(root.path(), "steam-570"));
        assert!(!anti_cheat(root.path(), "steam-480"));
        // An older document without store_games still reads.
        std::fs::write(
            cache.join("community.json"),
            br#"{"games":[{"steam_app_id":440,"status":"Runs"}]}"#,
        )
        .unwrap();
        assert_eq!(title_statuses(root.path()).len(), 1);
        assert!(!improved(root.path(), "steam-440"));
    }

    #[test]
    fn every_listed_game_is_warned_once() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let document = serde_json::json!({
            "games": [],
            "anti_cheat": [
                {"app_id": 570, "status": "blocked"},
                {"app_id": 4000, "status": "not-blocked"}
            ]
        });
        std::fs::write(
            cache.join("community.json"),
            serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();
        // Working under Proton elsewhere still gets the warning here.
        assert!(anti_cheat(root.path(), "steam-4000"));
        assert!(!blocked(root.path(), "steam-4000"));
        assert!(take_anti_cheat_warning(root.path(), "steam-4000"));
        assert!(!take_anti_cheat_warning(root.path(), "steam-4000"));
        assert!(take_anti_cheat_warning(root.path(), "steam-570"));
        assert!(!take_anti_cheat_warning(root.path(), "steam-440"));
        assert!(!take_anti_cheat_warning(root.path(), "epic-Sugar"));
    }
}
