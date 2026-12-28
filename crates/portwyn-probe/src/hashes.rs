//! SHA-256 of the installed files. A file that was read at an earlier start
//! and is still the same one isn't read again.
use portwyn_core::beneath;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{File, Metadata},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Only root can write here.
const DIRECTORY: &str = "/var/lib/portwyn";
const RECORD: &str = "checked-files.json";
const RECORD_LIMIT: u64 = 1024 * 1024;
/// Damage on the disk doesn't change a file's times, so read everything
/// again this often.
const RECHECK: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A second write soon after the first can leave the times as they were.
const SETTLED: Duration = Duration::from_secs(2);

/// When all files were read, then the identity and hash of each.
type Record = (u64, BTreeMap<String, (String, String)>);

/// Components and backends list many of the same files, so each is read once.
#[derive(Default)]
pub struct ArtifactHashes {
    seen: BTreeMap<PathBuf, String>,
    earlier: Record,
    current: Record,
    changed: bool,
}

impl ArtifactHashes {
    pub fn load() -> Self {
        Self::load_from(Path::new(DIRECTORY), 0, SystemTime::now())
    }

    fn load_from(directory: &Path, owner: u32, now: SystemTime) -> Self {
        let now = seconds(now);
        let earlier = read_record(directory, owner)
            .ok()
            .filter(|(checked, _)| {
                now.checked_sub(*checked)
                    .is_some_and(|age| age < RECHECK.as_secs())
            })
            .unwrap_or((now, BTreeMap::new()));
        Self {
            current: (earlier.0, BTreeMap::new()),
            earlier,
            ..Self::default()
        }
    }

    pub fn get(&mut self, path: &Path) -> io::Result<String> {
        if let Some(hash) = self.seen.get(path) {
            return Ok(hash.clone());
        }
        let mut file = File::open(path)?;
        let before = identity(&file.metadata()?);
        let name = path.to_string_lossy();
        let known = self
            .earlier
            .1
            .get(name.as_ref())
            .filter(|(identity, _)| *identity == before);
        let hash = if let Some((_, hash)) = known {
            hash.clone()
        } else {
            self.changed = true;
            let started = SystemTime::now();
            let hash = hash_file(&mut file)?;
            let after = file.metadata()?;
            if identity(&after) != before || !settled(&after, started) {
                self.seen.insert(path.to_owned(), hash.clone());
                return Ok(hash);
            }
            hash
        };
        self.current
            .1
            .insert(name.into_owned(), (before, hash.clone()));
        self.seen.insert(path.to_owned(), hash.clone());
        Ok(hash)
    }

    /// Without the record, the next start reads every file.
    pub fn save(&self) {
        if let Err(error) = self.save_to(Path::new(DIRECTORY)) {
            eprintln!("could not record the checked files: {error}");
        }
    }

    fn save_to(&self, directory: &Path) -> io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&serde_json::to_vec(&self.current)?)?;
        file.as_file().sync_all()?;
        file.persist(directory.join(RECORD))?;
        Ok(())
    }
}

/// The record counts only if nobody but `owner` could have written it.
fn read_record(directory: &Path, owner: u32) -> io::Result<Record> {
    let private = |metadata: Metadata| metadata.uid() == owner && metadata.mode() & 0o022 == 0;
    let directory = beneath::open_root(directory)?;
    let file = beneath::open_file(&directory, OsStr::new(RECORD))?;
    if !private(File::from(directory).metadata()?) || !private(file.metadata()?) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(serde_json::from_slice(&beneath::read_limited(
        file,
        RECORD_LIMIT,
    )?)?)
}

/// Changes with every write to the file and with every other file put in its
/// place. Programs can set the modification time, but not the change time.
fn identity(file: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}.{:09}:{}.{:09}",
        file.dev(),
        file.ino(),
        file.len(),
        file.mtime(),
        file.mtime_nsec(),
        file.ctime(),
        file.ctime_nsec()
    )
}

fn settled(file: &Metadata, now: SystemTime) -> bool {
    u64::try_from(file.ctime().max(file.mtime()))
        .is_ok_and(|changed| changed + SETTLED.as_secs() < seconds(now))
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn hash_file(file: &mut File) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Disk {
        root: tempfile::TempDir,
        owner: u32,
    }

    impl Disk {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir(root.path().join("state")).unwrap();
            fs::write(root.path().join("file"), "one").unwrap();
            let owner = fs::metadata(root.path()).unwrap().uid();
            Self { root, owner }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.root.path().join(name)
        }

        fn load(&self, now: SystemTime) -> ArtifactHashes {
            ArtifactHashes::load_from(&self.path("state"), self.owner, now)
        }

        /// One start: the hash, and whether the file was read for it.
        fn start(&self, now: SystemTime) -> (String, bool) {
            let mut hashes = self.load(now);
            let hash = hashes.get(&self.path("file")).unwrap();
            hashes.save_to(&self.path("state")).unwrap();
            (hash, hashes.changed)
        }
    }

    fn sha(text: &str) -> String {
        format!("{:x}", Sha256::digest(text))
    }

    fn settle() {
        std::thread::sleep(SETTLED + Duration::from_millis(1100));
    }

    #[test]
    fn a_file_is_read_again_only_when_it_may_have_changed() {
        let disk = Disk::new();
        let now = SystemTime::now();
        // Written a moment ago: read, but not relied on.
        assert_eq!(disk.start(now), (sha("one"), true));
        assert_eq!(disk.start(now), (sha("one"), true));
        settle();
        assert_eq!(disk.start(now), (sha("one"), true));
        assert_eq!(disk.start(now), (sha("one"), false));

        // Same size, with the old modification time put back.
        let file = disk.path("file");
        let modified = fs::metadata(&file).unwrap().modified().unwrap();
        fs::write(&file, "two").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(disk.start(now), (sha("two"), true));
        settle();
        disk.start(now);
        assert_eq!(disk.start(now), (sha("two"), false));

        // Another file in its place, by rename and by link.
        fs::write(disk.path("new"), "six").unwrap();
        fs::rename(disk.path("new"), &file).unwrap();
        assert_eq!(disk.start(now), (sha("six"), true));
        fs::write(disk.path("other"), "ten").unwrap();
        fs::rename(&file, disk.path("old")).unwrap();
        symlink(disk.path("other"), &file).unwrap();
        assert_eq!(disk.start(now), (sha("ten"), true));

        fs::remove_file(&file).unwrap();
        assert!(disk.load(now).get(&file).is_err());
    }

    #[test]
    fn everything_is_read_again_after_a_week_or_without_a_trusted_record() {
        let disk = Disk::new();
        let now = SystemTime::now();
        settle();
        disk.start(now);
        assert!(!disk.start(now).1);
        assert!(!disk.start(now + RECHECK - SETTLED).1);
        // The clock went back.
        assert!(disk.load(now - RECHECK).earlier.1.is_empty());
        assert!(disk.load(now + RECHECK).earlier.1.is_empty());

        let (state, record) = (disk.path("state"), disk.path("state").join(RECORD));
        let trusted = || !disk.load(now).earlier.1.is_empty();
        assert!(trusted());
        for path in [&state, &record] {
            let mode = fs::metadata(path).unwrap().permissions();
            fs::set_permissions(path, fs::Permissions::from_mode(0o777)).unwrap();
            assert!(!trusted());
            fs::set_permissions(path, mode).unwrap();
            assert!(trusted());
        }
        let other = ArtifactHashes::load_from(&state, disk.owner + 1, now);
        assert!(other.earlier.1.is_empty());
        fs::rename(&record, disk.path("moved")).unwrap();
        symlink(disk.path("moved"), &record).unwrap();
        assert!(!trusted());
        fs::remove_file(&record).unwrap();
        fs::write(&record, "{").unwrap();
        assert!(!trusted());
    }
}
