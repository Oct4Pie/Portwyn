//! **Remove Portwyn Data…**: what Portwyn keeps on the Mac, grouped the way a
//! player thinks about it, with the space each part really uses.
use anyhow::{Context, Result, ensure};
use portwyn_core::beneath;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io,
    os::unix::ffi::OsStrExt,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Games,
    System,
    Caches,
    Logs,
    Settings,
}

impl Part {
    pub const ALL: [Self; 5] = [
        Self::Games,
        Self::System,
        Self::Caches,
        Self::Logs,
        Self::Settings,
    ];

    /// The part in the note a failed removal leaves for the next start.
    const fn id(self) -> &'static str {
        match self {
            Self::Games => "games",
            Self::System => "system",
            Self::Caches => "caches",
            Self::Logs => "logs",
            Self::Settings => "settings",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Games => "Games and saves",
            Self::System => "Portwyn’s Linux system",
            Self::Caches => "Caches",
            Self::Logs => "Logs",
            Self::Settings => "Settings and play history",
        }
    }

    #[must_use]
    pub const fn detail(self) -> &'static str {
        match self {
            Self::Games => "Installed games, unsynced saves and your Linux desktop",
            Self::System => "Downloaded again the next time you open Portwyn",
            Self::Caches => "Shader caches, downloads and update files. Games may stutter at first",
            Self::Logs => "Logs and crash details",
            Self::Settings => "Portwyn’s settings, ratings and play history",
        }
    }
}

/// Where each part lives under the data root.
#[derive(Debug, Clone)]
pub struct Layout {
    root: PathBuf,
    opened: Arc<File>,
    /// Runtime downloads, kept in `~/Library/Caches` for the default root.
    download_cache: Option<(PathBuf, Arc<File>)>,
}

const CACHES: [&str; 6] = [
    "cache",
    "app-updates",
    "Apps",
    "machines/default/shader-caches",
    "machines/default/prepared-shaders",
    "machines/default/dependency-downloads",
];
const LOGS: [&str; 4] = [
    "Logs",
    "Incidents",
    "app-health",
    "machines/default/game-logs",
];
const GAMES: [&str; 2] = ["machines", "recovery"];
const SYSTEM: [&str; 1] = ["runtime"];

// Names only Portwyn creates at the top of its data folder. In particular,
// a player's backup and the running instance's owner.lock are not settings.
const SETTINGS_DIRS: &[&str] = &[
    "games",
    "Sessions",
    "Ratings",
    "TelemetryPending",
    "CommunityPending",
    "DeveloperAccess",
];
const SETTINGS_FILES: &[&str] = &[
    "preferences.toml",
    "display-refresh.toml",
    "library-favorites.json",
    "library-removed.json",
    "library-inventory.json",
    "telemetry-consent.json",
    "shader-preferences.json",
    "rating-prompts.json",
    "setting-changes.json",
    "setup-failures.json",
    "setup-progress.json",
];

fn open_folder(path: &Path) -> io::Result<File> {
    // The caller has checked the lexical name and allowed only fixed system
    // aliases. Open the physical name without following replacement links.
    let physical = fs::canonicalize(path)?;
    Ok(rustix::fs::open(
        &physical,
        OFlags::RDONLY | OFlags::DIRECTORY | beneath::no_follow(),
        Mode::empty(),
    )?
    .into())
}

fn same_folder(path: &Path, opened: &File) -> Result<()> {
    crate::storage_retention::real_path(path)?;
    let actual = fs::symlink_metadata(path)?;
    let expected = opened.metadata()?;
    ensure!(
        actual.is_dir() && (actual.dev(), actual.ino()) == (expected.dev(), expected.ino()),
        "data folder changed; select it again"
    );
    Ok(())
}

fn damaged_preferences(name: &str) -> bool {
    name.strip_prefix("preferences.damaged-")
        .and_then(|n| n.strip_suffix(".toml"))
        .is_some_and(|stamp| !stamp.is_empty() && stamp.bytes().all(|b| b.is_ascii_digit()))
}

impl Layout {
    /// # Errors
    /// Refuses roots that could name something other than Portwyn's own folder.
    pub fn new(root: &Path, home: Option<&Path>) -> Result<Self> {
        ensure!(
            root.is_absolute()
                && root.parent().is_some()
                && home.is_none_or(|home| root != home && !home.starts_with(root)),
            "refusing to manage data at {}",
            root.display()
        );
        ensure!(
            root.components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_))),
            "invalid data root"
        );
        crate::storage_retention::real_path(root)?;
        let opened = Arc::new(open_folder(root)?);
        same_folder(root, &opened)?;
        let physical = fs::canonicalize(root)?;
        if let Some(home) = home.and_then(|h| fs::canonicalize(h).ok()) {
            ensure!(
                physical != home && !home.starts_with(&physical),
                "refusing home or its ancestor"
            );
        }
        ensure!(
            beneath::stat(&*opened, OsStr::new("preferences.toml"))
                .is_ok_and(|v| v.kind == beneath::Kind::File)
                || beneath::stat(&*opened, OsStr::new("machines"))
                    .is_ok_and(|v| v.kind == beneath::Kind::Directory),
            "{} is not a Portwyn data folder",
            root.display()
        );
        let mut download_cache = None;
        if let Some(home) =
            home.filter(|home| root == home.join("Library/Application Support/Portwyn"))
        {
            let folder = home.join("Library/Caches/Portwyn");
            crate::storage_retention::real_path(&folder)?;
            match open_folder(&folder) {
                Ok(fd) => {
                    same_folder(&folder, &fd)?;
                    download_cache = Some((folder, Arc::new(fd)));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Self {
            root: root.to_owned(),
            opened,
            download_cache,
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    // Absolute paths used for display only. Removal walks descriptor-relative
    // from the folder opened when the player saw the confirmation.
    fn paths(&self, part: Part) -> Result<Vec<PathBuf>> {
        same_folder(&self.root, &self.opened)?;
        let relative: &[&str] = match part {
            Part::Games => &GAMES,
            Part::System => &SYSTEM,
            Part::Caches => &CACHES,
            Part::Logs => &LOGS,
            Part::Settings => SETTINGS_DIRS,
        };
        let mut result: Vec<_> = relative.iter().map(|p| self.root.join(p)).collect();
        if part == Part::Settings {
            result.extend(SETTINGS_FILES.iter().map(|p| self.root.join(p)));
            for entry in Dir::read_from(&*self.opened)? {
                let entry = entry?;
                if let Ok(name) = entry.file_name().to_str()
                    && damaged_preferences(name)
                {
                    result.push(self.root.join(name));
                }
            }
        }
        if part == Part::Caches
            && let Some((folder, fd)) = &self.download_cache
        {
            same_folder(folder, fd)?;
            result.push(folder.join("runtime-downloads"));
        }
        Ok(result)
    }

    fn remove_owned(&self, part: Part, path: &Path) -> Result<()> {
        same_folder(&self.root, &self.opened)?;
        let (root, relative) = if let Ok(rel) = path.strip_prefix(&self.root) {
            (&self.opened, rel)
        } else {
            let (folder, fd) = self
                .download_cache
                .as_ref()
                .context("unknown cache folder")?;
            same_folder(folder, fd)?;
            (fd, path.strip_prefix(folder)?)
        };
        let parent = match beneath::open_dirs(&**root, relative.parent().context("missing parent")?)
        {
            Ok(fd) => fd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let name = relative.file_name().context("missing name")?;
        let expect_file = part == Part::Settings
            && name
                .to_str()
                .is_some_and(|s| SETTINGS_FILES.contains(&s) || damaged_preferences(s));
        remove_entry(&File::from(parent), name, Some(!expect_file))
    }
    /// Space each part uses on disk. Sparse game disks count only the
    /// blocks they hold.
    #[must_use]
    pub fn sizes(&self) -> Vec<(Part, u64)> {
        let mut separate = self.paths(Part::Caches).unwrap_or_default();
        separate.extend(self.paths(Part::Logs).unwrap_or_default());
        Part::ALL
            .iter()
            .map(|&part| {
                let skip: &[PathBuf] = if part == Part::Games { &separate } else { &[] };
                let bytes = self
                    .paths(part)
                    .unwrap_or_default()
                    .iter()
                    .filter(|path| {
                        path.parent()
                            .is_some_and(|p| crate::storage_retention::real_path(p).is_ok())
                    })
                    .map(|path| allocated(path, skip))
                    .sum();
                (part, bytes)
            })
            .collect()
    }

    /// Delete the chosen parts. Removing games also removes their caches.
    /// Run only while Linux is stopped. Returns the parts that couldn't be
    /// removed; the others are still attempted.
    #[must_use]
    pub fn remove(&self, parts: &[Part]) -> Vec<Part> {
        let mut left = Vec::new();
        for &part in parts {
            let result = self.paths(part).and_then(|paths| {
                for path in paths {
                    self.remove_owned(part, &path)?;
                }
                Ok(())
            });
            if let Err(error) = result {
                eprintln!("Portwyn couldn't remove {}: {error:#}", part.label());
                if !left.contains(&part) {
                    left.push(part);
                }
            }
        }
        // Never recursively delete the enclosing root. Unknown files and the
        // GUI lock must survive even if every checkbox was selected.
        left
    }
}

/// What a removal that left something keeps for the next start.
#[must_use]
pub fn failure_note(left: &[Part]) -> Option<String> {
    (!left.is_empty()).then(|| {
        left.iter()
            .map(|part| part.id())
            .collect::<Vec<_>>()
            .join(",")
    })
}

/// Title and text of the alert at the next start.
#[must_use]
pub fn failure_alert(note: &str) -> Option<(&'static str, String)> {
    let left: Vec<&str> = Part::ALL
        .iter()
        .filter(|part| note.split(',').any(|id| id == part.id()))
        .map(|part| part.label())
        .collect();
    (!left.is_empty()).then(|| {
        (
            "Portwyn Couldn’t Remove All of Its Data",
            format!(
                "Still on this Mac: {}. To try again, choose Portwyn → Remove Portwyn Data….",
                left.join(", ")
            ),
        )
    })
}

/// Walk an owned directory tree using directory descriptors. A replaced
/// name never redirects a deletion into a different directory or mount.
fn remove_entry(parent: &File, name: &OsStr, directory: Option<bool>) -> Result<()> {
    let stat = match rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let kind = FileType::from_raw_mode(stat.st_mode);
    if kind == FileType::Directory {
        ensure!(
            directory != Some(false),
            "expected a file; preserving unexpected directory"
        );
        let child = File::from(beneath::open_dir(parent, name)?);
        let m = rustix::fs::fstat(&child)?;
        ensure!(
            m.st_dev == rustix::fs::fstat(parent)?.st_dev
                && (m.st_dev, m.st_ino) == (stat.st_dev, stat.st_ino),
            "directory changed or is mounted separately"
        );
        for entry in Dir::read_from(&child)? {
            let entry = entry?;
            let sub = OsStr::from_bytes(entry.file_name().to_bytes());
            if beneath::is_component(sub) {
                remove_entry(&child, sub, None)?;
            }
        }
        let now = rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        ensure!(
            (now.st_dev, now.st_ino) == (stat.st_dev, stat.st_ino),
            "directory changed during removal"
        );
        rustix::fs::unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    } else {
        ensure!(
            directory != Some(true) || kind == FileType::Symlink,
            "expected a directory; preserving unexpected file"
        );
        rustix::fs::unlinkat(parent, name, AtFlags::empty())?;
    }
    Ok(())
}

/// Allocated bytes below `path`, never following links.
fn allocated(path: &Path, skip: &[PathBuf]) -> u64 {
    if skip.iter().any(|skipped| skipped == path) {
        return 0;
    }
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    let own = metadata.blocks() * 512;
    if !metadata.is_dir() {
        return own;
    }
    own + fs::read_dir(path).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| allocated(&entry.path(), skip))
            .sum::<u64>()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1_u8; bytes]).unwrap();
    }

    #[test]
    fn groups_sizes_and_removes_only_the_chosen_parts() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("Library/Application Support/Portwyn");
        file(&root.join("machines/default/runtime.ext4"), 64 * 1024);
        file(
            &root.join("machines/default/shader-caches/mesa/a"),
            32 * 1024,
        );
        file(&root.join("runtime/runtime-5/kernel"), 16 * 1024);
        file(&root.join("Logs/session.txt"), 4096);
        file(
            &root.join("machines/default/game-logs/crash/game.dmp"),
            64 * 1024,
        );
        file(&root.join("preferences.toml"), 100);
        let downloads = home
            .path()
            .join("Library/Caches/Portwyn/runtime-downloads/part");
        file(&downloads, 8 * 1024);
        let layout = Layout::new(&root, Some(home.path())).unwrap();
        let sizes: std::collections::BTreeMap<_, _> = layout.sizes().into_iter().collect();
        assert!(sizes[&Part::Games] >= 64 * 1024 && sizes[&Part::Games] < 96 * 1024);
        assert!(sizes[&Part::Caches] >= 40 * 1024);
        assert!(sizes[&Part::System] >= 16 * 1024);
        assert!(sizes[&Part::Settings] > 0);
        assert!(sizes[&Part::Logs] >= 68 * 1024);
        assert!(layout.remove(&[Part::Logs]).is_empty());
        assert!(!root.join("machines/default/game-logs").exists());
        assert!(root.join("machines/default/shader-caches").exists());
        assert!(layout.remove(&[Part::Caches]).is_empty());
        assert!(!root.join("machines/default/shader-caches").exists());
        assert!(!downloads.exists());
        assert!(!root.join("Logs").exists());
        assert!(root.join("machines/default/runtime.ext4").exists());
        assert!(root.join("preferences.toml").exists());
        assert!(layout.remove(&[Part::Settings]).is_empty());
        assert!(!root.join("preferences.toml").exists());
        assert!(root.join("runtime").exists());
        assert!(layout.remove(&Part::ALL).is_empty());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn a_part_that_could_not_be_removed_is_named_at_the_next_start() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Portwyn");
        file(&root.join("machines/default/runtime.ext4"), 10);
        file(&root.join("Logs/locked/session.txt"), 10);
        file(&root.join("preferences.toml"), 10);
        let locked = root.join("Logs/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        let layout = Layout::new(&root, None).unwrap();
        let left = layout.remove(&Part::ALL);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(left, [Part::Logs]);
        assert!(!root.join("machines/default/runtime.ext4").exists());
        assert!(!root.join("preferences.toml").exists());
        let (_, text) = failure_alert(&failure_note(&left).unwrap()).unwrap();
        assert_eq!(
            text,
            "Still on this Mac: Logs. To try again, choose Portwyn → Remove Portwyn Data…."
        );
        assert!(failure_note(&[]).is_none());
        assert!(failure_alert("").is_none());
        let all = failure_alert(&failure_note(&Part::ALL).unwrap()).unwrap().1;
        assert!(Part::ALL.iter().all(|part| all.contains(part.label())));
    }

    #[test]
    fn removing_logs_does_not_follow_a_linked_machine() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Portwyn");
        let other = temp.path().join("other");
        file(&other.join("game-logs/keep.txt"), 4096);
        fs::create_dir_all(root.join("machines")).unwrap();
        std::os::unix::fs::symlink(&other, root.join("machines/default")).unwrap();
        let layout = Layout::new(&root, None).unwrap();
        assert_eq!(layout.remove(&[Part::Logs]), [Part::Logs]);
        assert!(other.join("game-logs/keep.txt").exists());
    }

    #[test]
    fn settings_and_full_removal_preserve_unrecognized_entries_and_the_live_lock() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Portwyn");
        for name in [
            "preferences.toml",
            "preferences.damaged-123.toml",
            "Sessions/past.json",
            "machines/default/runtime.ext4",
            "my backup/unique-save",
            "my own notes",
            "preferences.damaged-not-my-date.toml",
            "owner.lock",
        ] {
            file(&root.join(name), 20);
        }
        let lock = File::open(root.join("owner.lock")).unwrap();
        let layout = Layout::new(&root, None).unwrap();
        assert!(layout.remove(&[Part::Settings]).is_empty());
        assert!(root.join("machines/default/runtime.ext4").is_file());
        assert!(!root.join("Sessions").exists());
        assert!(!root.join("preferences.damaged-123.toml").exists());
        assert!(layout.remove(&Part::ALL).is_empty());
        for name in [
            "my backup/unique-save",
            "my own notes",
            "preferences.damaged-not-my-date.toml",
        ] {
            assert_eq!(fs::read(root.join(name)).unwrap(), vec![1_u8; 20]);
        }
        assert_eq!(
            lock.metadata().unwrap().ino(),
            fs::metadata(root.join("owner.lock")).unwrap().ino()
        );
    }

    #[test]
    fn confirmation_cannot_be_used_after_the_root_changes() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Portwyn");
        let moved = t.path().join("old");
        file(&root.join("preferences.toml"), 10);
        let layout = Layout::new(&root, None).unwrap();
        fs::rename(&root, &moved).unwrap();
        file(&root.join("preferences.toml"), 30);
        assert_eq!(layout.remove(&[Part::Settings]), [Part::Settings]);
        assert_eq!(
            fs::metadata(root.join("preferences.toml")).unwrap().len(),
            30
        );
        assert_eq!(
            fs::metadata(moved.join("preferences.toml")).unwrap().len(),
            10
        );
        let alias = t.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(Layout::new(&alias, None).is_err());
    }

    #[test]
    fn a_directory_named_like_preferences_is_not_a_settings_file() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Portwyn");
        file(&root.join("machines/default/runtime.ext4"), 20);
        file(&root.join("preferences.toml/notes"), 20);
        let layout = Layout::new(&root, None).unwrap();
        assert_eq!(layout.remove(&[Part::Settings]), [Part::Settings]);
        assert!(root.join("preferences.toml/notes").is_file());
    }

    #[test]
    fn refuses_roots_that_are_not_portwyn_folders() {
        let home = Path::new("/Volumes/Mac/player");
        assert!(Layout::new(home, Some(home)).is_err());
        assert!(Layout::new(Path::new("/Volumes/Mac"), Some(home)).is_err());
        assert!(Layout::new(Path::new("/"), Some(home)).is_err());
        assert!(Layout::new(Path::new("relative"), Some(home)).is_err());
        // Even when they hold what a Portwyn folder holds.
        let users = tempfile::tempdir().unwrap();
        let player = users.path().join("player");
        for folder in [users.path(), &player] {
            file(&folder.join("preferences.toml"), 10);
            assert!(Layout::new(folder, Some(&player)).is_err());
            assert!(Layout::new(folder, None).is_ok());
        }
        let other = tempfile::tempdir().unwrap();
        file(&other.path().join("notes.txt"), 10);
        assert!(Layout::new(other.path(), Some(home)).is_err());
        file(&other.path().join("preferences.toml"), 10);
        let custom = Layout::new(other.path(), Some(home)).unwrap();
        assert!(custom.download_cache.is_none());
    }
}
