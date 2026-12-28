//! When a launch used another graphics option than the player's setting, and
//! why. Kept beside the local session records; never uploaded.
use crate::telemetry_store::TelemetryStore;
use anyhow::Result;
use portwyn_core::{GraphicsApiFamily, title_key::TitleKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FILE: &str = "graphics-switches.json";
/// A launch starts its session well within this time of the choice.
const LAUNCH_WAIT: u64 = 600;
const MAX_ENTRIES: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    /// It ended normally after the player's setting failed.
    Worked,
    NoAnswer,
    Chosen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub profile: String,
    pub why: Why,
    at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Records {
    /// When the player last chose a setting by hand, per app and API.
    chosen: BTreeMap<String, u64>,
    switched: BTreeMap<String, Switch>,
}

fn key(title: Option<&TitleKey>, api: GraphicsApiFamily) -> String {
    let title = title.map_or_else(|| "all".into(), crate::title_names::record_key);
    format!("{title}|{}", row(api))
}

/// The ID of this API's row in a launch's settings.
fn row(api: GraphicsApiFamily) -> String {
    format!("api-{api:?}").to_lowercase()
}

fn load(store: &TelemetryStore) -> Result<Records> {
    let path = store.data_root().join(FILE);
    if !path.try_exists()? {
        return Ok(Records::default());
    }
    crate::telemetry_store::read_json(&path)
}

fn change(store: &TelemetryStore, change: impl FnOnce(&mut Records)) -> Result<()> {
    // Only hints: a damaged file starts again.
    let mut records = load(store).unwrap_or_default();
    change(&mut records);
    while records.chosen.len() > MAX_ENTRIES {
        let oldest = records.chosen.iter().min_by_key(|(_, at)| **at);
        let Some(oldest) = oldest.map(|(key, _)| key.clone()) else {
            break;
        };
        records.chosen.remove(&oldest);
    }
    crate::telemetry_store::atomic_json_with_durability(
        &store.data_root().join(FILE),
        &records,
        false,
    )
}

/// The player chose a setting for `apis`; `None` is the setting for all apps.
/// # Errors
/// Returns a write error.
pub fn note_choice(
    store: &TelemetryStore,
    title: Option<&TitleKey>,
    apis: &[GraphicsApiFamily],
    now: u64,
) -> Result<()> {
    change(store, |records| {
        for api in apis {
            let key = key(title, *api);
            records.switched.remove(&key);
            records.chosen.insert(key, now);
        }
    })
}

/// What this launch uses: another option, or with `None` the player's own.
/// # Errors
/// Returns a write error.
pub fn note_launch(
    store: &TelemetryStore,
    title: &TitleKey,
    api: GraphicsApiFamily,
    switch: Option<(&str, Why)>,
    now: u64,
) -> Result<()> {
    change(store, |records| {
        records
            .switched
            .retain(|_, switch| now.saturating_sub(switch.at) <= LAUNCH_WAIT);
        let key = key(Some(title), api);
        if let Some((profile, why)) = switch {
            let profile = profile.to_owned();
            let at = now;
            records.switched.insert(key, Switch { profile, why, at });
        } else {
            records.switched.remove(&key);
        }
    })
}

/// The options that replaced settings of a launch of `title` starting now, by
/// row.
pub(crate) fn of_launch(
    store: &TelemetryStore,
    title: &TitleKey,
    now: u64,
) -> BTreeMap<String, Switch> {
    let records = load(store).unwrap_or_default();
    crate::settings_model::API_FAMILIES
        .into_iter()
        .filter_map(|api| {
            let switch = records.switched.get(&key(Some(title), api))?;
            (now.saturating_sub(switch.at) <= LAUNCH_WAIT).then(|| (row(api), switch.clone()))
        })
        .collect()
}

/// The option the newest launch in `sessions` used in place of the setting.
#[must_use]
pub fn last_used(
    store: &TelemetryStore,
    sessions: &[crate::telemetry::SessionRecord],
    title: &TitleKey,
    api: GraphicsApiFamily,
) -> Option<String> {
    let id = title.title_id();
    let started = sessions
        .iter()
        .filter(|s| s.title_id().as_deref() == Some(id.as_str()))
        .map(|s| s.started_unix_seconds)
        .max()?;
    let switch = of_launch(store, title, started).remove(&row(api))?;
    Some(switch.profile)
}

/// Whether to start `title` with `other` without a question: it failed with
/// `setting`, ended normally with `other` afterwards, and the player hasn't
/// chosen a setting since.
/// # Errors
/// Returns a history read error.
pub fn worked_since(
    store: &TelemetryStore,
    title: &str,
    setting: &str,
    other: &str,
    api: GraphicsApiFamily,
) -> Result<bool> {
    let records = load(store).unwrap_or_default();
    let game = TitleKey::parse(title);
    let chosen = [game.as_ref(), None]
        .into_iter()
        .filter_map(|title| records.chosen.get(&key(title, api)))
        .max()
        .copied()
        .unwrap_or(0);
    let ended =
        crate::game_settings::ended_normally_after(&store.sessions()?, title, setting, other, api);
    Ok(ended.is_some_and(|started| started >= chosen))
}

#[cfg(test)]
mod tests {
    use super::*;
    use GraphicsApiFamily::{D3d11, D3d12};

    #[test]
    fn a_switch_belongs_to_the_launch_it_was_made_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let game = TitleKey::steam(480).unwrap();
        let other = TitleKey::steam(10).unwrap();
        let used = Some(("dxvk-kosmickrisp", Why::Worked));
        note_launch(&store, &game, D3d11, used, 1_000).unwrap();
        let rows = of_launch(&store, &game, 1_060);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows["api-d3d11"].profile, "dxvk-kosmickrisp");
        assert!(of_launch(&store, &other, 1_060).is_empty());
        assert!(of_launch(&store, &game, 1_601).is_empty());
        let session = |start| {
            crate::game_settings::test_session(480, start, "", crate::telemetry::Outcome::GameCrash)
        };
        let last = |sessions: &[_], api| last_used(&store, sessions, &game, api);
        let mut sessions = vec![session(1_060)];
        assert_eq!(last(&sessions, D3d11).as_deref(), Some("dxvk-kosmickrisp"));
        assert_eq!(last(&sessions, D3d12), None);
        // A later start without a switch.
        sessions.push(session(9_000));
        assert_eq!(last(&sessions, D3d11), None);
        // The next launch runs with the player's own setting.
        note_launch(&store, &game, D3d11, None, 1_100).unwrap();
        assert!(of_launch(&store, &game, 1_100).is_empty());
        note_launch(&store, &game, D3d11, used, 1_200).unwrap();
        note_choice(&store, Some(&game), &[D3d12], 1_201).unwrap();
        assert_eq!(of_launch(&store, &game, 1_202).len(), 1);
        note_choice(&store, Some(&game), &[D3d11], 1_203).unwrap();
        assert!(of_launch(&store, &game, 1_204).is_empty());
    }

    #[test]
    fn a_damaged_file_starts_again_and_choices_stay_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        std::fs::write(store.data_root().join(FILE), "{").unwrap();
        let records = Records {
            chosen: (0..MAX_ENTRIES as u64)
                .map(|at| (format!("old{at}"), at))
                .collect(),
            switched: BTreeMap::new(),
        };
        change(&store, |found| *found = records).unwrap();
        note_choice(&store, None, &[D3d11], 9_999).unwrap();
        let kept = load(&store).unwrap().chosen;
        assert_eq!(kept.len(), MAX_ENTRIES);
        assert!(!kept.contains_key("old0") && kept.contains_key("all|api-d3d11"));
    }
}
