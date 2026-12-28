//! Games whose full-screen picture may go to Home without the desktop's own
//! copy. In its own file: older versions refuse game settings with new fields.
use anyhow::{Context, Result, ensure};
use portwyn_core::title_key::TitleKey;
use std::{collections::BTreeSet, path::Path};

pub const OPTION_ID: &str = "direct-full-screen";
const FILE: &str = "direct-full-screen.json";

/// A file that can't be read counts as no choices, so it can't stop a start.
#[must_use]
pub fn titles(root: &Path) -> BTreeSet<String> {
    read(root).unwrap_or_else(|error| {
        eprintln!("PORTWYN_DIRECT_FULL_SCREEN_IGNORED:{error:#}");
        BTreeSet::new()
    })
}

fn read(root: &Path) -> Result<BTreeSet<String>> {
    let path = root.join(FILE);
    if !path.try_exists()? {
        return Ok(BTreeSet::new());
    }
    crate::storage_retention::real_path(&path)?;
    let metadata = std::fs::symlink_metadata(&path)?;
    ensure!(
        metadata.is_file() && metadata.len() <= 1024 * 1024,
        "invalid full-screen choices"
    );
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

/// # Errors
/// Rejects an unknown title, or returns the failed read or write.
pub fn set(root: &Path, title_id: &str, on: bool) -> Result<()> {
    TitleKey::parse(title_id).context("invalid title")?;
    let mut titles = titles(root);
    let changed = if on {
        titles.insert(title_id.to_owned())
    } else {
        titles.remove(title_id)
    };
    if changed {
        crate::telemetry_store::atomic_json(&root.join(FILE), &titles)?;
    }
    Ok(())
}
