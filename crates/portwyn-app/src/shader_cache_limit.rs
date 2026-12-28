//! Keeps the Mac's shader caches below a total size. The games played longest
//! ago go first; a removed game prepares its shaders again when it is played.
use crate::storage_retention::{real_path, remove};
use anyhow::{Result, bail};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(crate) const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;

#[derive(Default)]
struct Game {
    folders: Vec<PathBuf>,
    bytes: u64,
    /// Every start of a game touches a lock or `.used` file in its folders.
    used: Option<SystemTime>,
}

#[cfg(test)]
thread_local! {
    pub(crate) static RUNS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Call before any renderer runs. `data` holds the records of installed
/// prepared shaders.
pub(crate) fn trim(machine: &Path, data: &Path, max_bytes: u64) -> Result<Vec<String>> {
    #[cfg(test)]
    RUNS.set(RUNS.get() + 1);
    let root = machine.join("shader-caches");
    let mut games: BTreeMap<String, Game> = BTreeMap::new();
    for kind in ["mesa", "metal", "vkr", "dxmt"] {
        let kind = root.join(kind);
        real_path(&kind)?;
        let Ok(entries) = fs::read_dir(&kind) else {
            continue;
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| name.starts_with("app-")) else {
                continue;
            };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            // An unexpected link or special file keeps the whole folder.
            let Ok((bytes, used)) = size_and_last_write(&entry.path()) else {
                continue;
            };
            let game = games.entry(name.to_owned()).or_default();
            game.bytes += bytes;
            game.used = game.used.max(used);
            game.folders.push(entry.path());
        }
    }
    let mut total: u64 = games.values().map(|game| game.bytes).sum();
    let mut games: Vec<_> = games.into_iter().collect();
    games.sort_by_key(|(_, game)| game.used);
    // The game played last always stays.
    games.pop();
    let mut removed = Vec::new();
    for (name, game) in games {
        if total <= max_bytes {
            break;
        }
        forget_prepared(data, &name)?;
        for folder in &game.folders {
            remove(folder)?;
        }
        total -= game.bytes;
        removed.push(name);
    }
    Ok(removed)
}

/// In one walk: a cache can hold tens of thousands of files.
fn size_and_last_write(path: &Path) -> Result<(u64, Option<SystemTime>)> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() && !metadata.is_dir() {
        bail!("unexpected shader cache entry: {}", path.display());
    }
    let mut bytes = metadata.blocks().saturating_mul(512);
    let mut used = metadata.modified().ok();
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            let (size, written) = size_and_last_write(&entry?.path())?;
            bytes = bytes.saturating_add(size);
            used = used.max(written);
        }
    }
    Ok((bytes, used))
}

/// Drop the records of pieces installed in this folder, or an update would
/// skip them as already there.
fn forget_prepared(data: &Path, folder: &str) -> Result<()> {
    let Ok(entries) = fs::read_dir(crate::prepared_shaders::cache(data)) else {
        return Ok(());
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "air")
            || !crate::prepared_shaders::InstalledAir::read(&path).uses(folder)
        {
            continue;
        }
        crate::prepared_shaders::wait_for_play(data, &path, folder)?;
        for record in [path.with_extension("chunks.json"), path] {
            match fs::remove_file(&record) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn one_walk_finds_the_size_and_the_last_write_and_refuses_links() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("app-1");
        let deep = folder.join("ab/cd");
        fs::create_dir_all(deep.parent().unwrap()).unwrap();
        fs::write(&deep, vec![1; 1 << 20]).unwrap();
        let newest = SystemTime::now() + Duration::from_secs(60);
        fs::File::open(&deep).unwrap().set_modified(newest).unwrap();
        let (bytes, used) = size_and_last_write(&folder).unwrap();
        assert_eq!(
            bytes,
            crate::storage_retention::tree_bytes(&folder).unwrap()
        );
        assert_eq!(used, fs::metadata(&deep).unwrap().modified().ok());
        std::os::unix::fs::symlink(&deep, folder.join("link")).unwrap();
        assert!(size_and_last_write(&folder).is_err());
    }

    #[test]
    fn the_longest_unused_games_go_first_with_their_prepared_records() {
        let temp = tempfile::tempdir().unwrap();
        let machine = temp.path().canonicalize().unwrap();
        let prepared = machine.join("cache/prepared-shaders");
        fs::create_dir_all(&prepared).unwrap();
        let start = SystemTime::now() - Duration::from_secs(1000);
        for (age, name) in ["app-old", "app-middle-fast-1", "app-new", "gpu-capture"]
            .iter()
            .enumerate()
        {
            for kind in ["mesa", "dxmt"] {
                let folder = machine.join("shader-caches").join(kind).join(name);
                fs::create_dir_all(&folder).unwrap();
                let file = folder.join("data");
                fs::write(&file, vec![1; 1 << 20]).unwrap();
                let used = start + Duration::from_secs(age as u64 * 100);
                for path in [&file, &folder] {
                    fs::File::open(path).unwrap().set_modified(used).unwrap();
                }
            }
        }
        for (record, folder) in [("570-dxvk", "app-old"), ("440-dxvk", "app-new")] {
            fs::write(
                prepared.join(format!("{record}.air")),
                format!(r#"{{"files":["{folder}/mesa_shader_cache/ab/cd"]}}"#),
            )
            .unwrap();
            fs::write(prepared.join(format!("{record}.chunks.json")), "{}").unwrap();
        }
        let limit = 5 << 20;
        assert_eq!(trim(&machine, &machine, limit).unwrap(), ["app-old"]);
        assert!(!machine.join("shader-caches/dxmt/app-old").exists());
        assert!(
            machine
                .join("shader-caches/mesa/app-middle-fast-1")
                .exists()
        );
        assert!(!prepared.join("570-dxvk.air").exists());
        assert!(!prepared.join("570-dxvk.chunks.json").exists());
        assert!(prepared.join("440-dxvk.chunks.json").exists());
        // The last game stays whatever the limit, and so does anything else.
        assert_eq!(trim(&machine, &machine, 0).unwrap(), ["app-middle-fast-1"]);
        assert!(machine.join("shader-caches/mesa/app-new").exists());
        assert!(machine.join("shader-caches/mesa/gpu-capture").exists());
    }
}
