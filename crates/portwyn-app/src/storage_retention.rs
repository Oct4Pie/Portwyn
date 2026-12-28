//! Cleanup of reproducible app data, only while the caller owns the disk lease.
//! Personal disks, shares, prefix backups and dependency requests aren't caches.

use anyhow::{Context, Result, bail};
use portwyn_core::beneath;
use rustix::fs::{AtFlags, Mode, OFlags};
use std::{
    ffi::OsStr,
    fs,
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Refuse symlinks in ancestors as well as the entry itself. Missing paths are
/// fine; callers may subsequently enumerate them if they exist.
pub(crate) fn real_path(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        // macOS exposes its system temporary roots through these fixed OS
        // aliases. App-controlled symlinks below them still fail inspection.
        #[cfg(target_os = "macos")]
        if [("/var", "private/var"), ("/tmp", "private/tmp")]
            .iter()
            .any(|(p, target)| {
                ancestor == Path::new(p)
                    && fs::read_link(ancestor).is_ok_and(|v| v == Path::new(target))
            })
        {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(m) if m.file_type().is_symlink() => {
                bail!("unsafe cleanup path: {}", ancestor.display())
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Inspect the complete tree before deleting anything. Symlinks and special
/// files make the whole candidate ineligible, including their parent directory.
pub(crate) fn tree_bytes(path: &Path) -> Result<u64> {
    let m = fs::symlink_metadata(path)?;
    if m.file_type().is_symlink() || (!m.is_file() && !m.is_dir()) {
        bail!("unsafe cleanup entry: {}", path.display());
    }
    let mut bytes = m.blocks().saturating_mul(512);
    if m.is_dir() {
        for entry in fs::read_dir(path)? {
            bytes = bytes.saturating_add(tree_bytes(&entry?.path())?);
        }
    }
    Ok(bytes)
}

pub(crate) fn remove(path: &Path) -> Result<()> {
    real_path(path)?;
    let bytes = tree_bytes(path)?;
    let before = crate::storage_capacity::available_bytes(path)?;
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    let freed = crate::storage_capacity::available_bytes(path)?.saturating_sub(before);
    eprintln!(
        "Portwyn storage cleanup: removed {}; {bytes} allocated bytes removed, {freed} bytes newly available (APFS sharing/delayed reclamation can reduce this)",
        path.display()
    );
    Ok(())
}

pub(crate) fn hash_name(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn temporary(name: &str) -> bool {
    name.strip_prefix(".tmp")
        .is_some_and(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
}

pub(crate) fn clear_inspection(path: &Path) -> Result<()> {
    real_path(path)?;
    if !path.try_exists()? {
        return Ok(());
    }
    if !fs::symlink_metadata(path)?.is_dir() {
        bail!("unsafe inspection staging");
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !entry.file_type()?.is_file()
            || !entry
                .file_name()
                .to_str()
                .is_some_and(|n| hash_name(n) || temporary(n))
        {
            bail!(
                "unknown inspection staging was preserved: {}",
                entry.path().display()
            );
        }
    }
    remove(path)
}

/// The record of which seed and ownership policy a disk's runtime files
/// match, beside its machine record. A disk made in seed staging has one too.
pub(crate) const REFRESH_RECORD: &str = "refresh-record.json";

pub(crate) fn clear_seed(path: &Path) -> Result<()> {
    real_path(path)?;
    if !seed_contents_known(path, "")? {
        bail!("unknown seed staging was preserved");
    }
    remove(path)
}

fn seed_contents_known(root: &Path, relative: &str) -> Result<bool> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Ok(false);
        };
        let path = if relative.is_empty() {
            name.to_owned()
        } else {
            format!("{relative}/{name}")
        };
        if entry.file_type()?.is_dir() {
            let allowed = path == "machines"
                || path == "machines/default"
                || (relative == "machines/default"
                    && (temporary(name)
                        || name.strip_prefix(".seed-").is_some_and(|n| {
                            n.len() == 6 && n.bytes().all(|c| c.is_ascii_alphanumeric())
                        })));
            if !allowed || !seed_contents_known(&entry.path(), &path)? {
                return Ok(false);
            }
        } else if entry.file_type()?.is_file() {
            let allowed = if relative == "machines/default" {
                ["machine.json", "runtime.ext4"].contains(&name)
                    || name == REFRESH_RECORD
                    || temporary(name)
            } else {
                relative.starts_with("machines/default/.")
                    && ["runtime-root.ext4", ".portwyn-seed-staging"].contains(&name)
            };
            if !allowed {
                return Ok(false);
            }
        } else {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn seed_staging(parent: &Path) -> Result<()> {
    real_path(parent)?;
    if !parent.try_exists()? {
        return Ok(());
    }
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || !entry.file_name().to_str().is_some_and(|n| {
                n.strip_prefix(".seed-")
                    .is_some_and(|s| s.len() == 6 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
            })
        {
            continue;
        }
        if tree_bytes(&entry.path()).is_err()
            || !fs::read(entry.path().join(".portwyn-seed-staging")).is_ok_and(|v| v == b"1\n")
        {
            continue;
        }
        let members = fs::read_dir(entry.path())?.collect::<std::io::Result<Vec<_>>>()?;
        if members.iter().all(|m| {
            m.file_type().is_ok_and(|t| t.is_file())
                && m.file_name()
                    .to_str()
                    .is_some_and(|n| [".portwyn-seed-staging", "runtime-root.ext4"].contains(&n))
        }) {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

/// No intent means preparation never wrote the disk, or commit already removed
/// the intent. Require a reusable disk at the call site; preserve unknown trees.
pub(crate) fn abandoned_update(stage: &Path) -> Result<()> {
    real_path(stage)?;
    if !stage.try_exists()? {
        return Ok(());
    }
    if !fs::symlink_metadata(stage)?.is_dir() {
        bail!("unsafe runtime staging directory");
    }
    tree_bytes(stage)?;
    for entry in fs::read_dir(stage)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Ok(());
        };
        if name == ".DS_Store" {
            continue;
        }
        if entry.file_type()?.is_dir() && ["new", "old", "current", "verified"].contains(&name) {
            for item in fs::read_dir(entry.path())? {
                let item = item?;
                if !item.file_type()?.is_file()
                    || !item
                        .file_name()
                        .to_str()
                        .is_some_and(|n| hash_name(n) || temporary(n))
                {
                    return Ok(());
                }
            }
        } else if !(entry.file_type()?.is_file()
            && ([
                "writes.blocks",
                "writes.blocks.index",
                "before.blocks",
                "metadata.qcow2",
                ".portwyn-update-staging",
            ]
            .contains(&name)
                || temporary(name)))
        {
            // Recognize both old anonymous seed extraction and new marked
            // extraction, but never accept unrelated files inside either.
            if name != "seed"
                || !entry.file_type()?.is_dir()
                || !seed_contents_known(&entry.path(), "")?
            {
                return Ok(());
            }
        }
    }
    remove(stage)
}

/// One prunable file, named relative to the pinned cleanup root.
struct Candidate {
    relative: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

/// Generous per-directory listing bound; a larger directory is left alone.
const MAX_LISTING: usize = 100_000;

/// Pin a cleanup root after checking its ancestors; later steps never
/// resolve a path through it again.
fn open_cleanup_root(root: &Path) -> Result<Option<OwnedFd>> {
    real_path(root)?;
    match rustix::fs::open(
        root,
        // real_path checked the ancestors (allowing macOS's /var alias).
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    ) {
        Ok(fd) => Ok(Some(fd)),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Directory entries, `None` if the directory is too large to judge.
fn listing(dir: &OwnedFd) -> Result<Option<Vec<beneath::Entry>>> {
    let listing = beneath::list(dir, MAX_LISTING)?;
    Ok((!listing.truncated).then_some(listing.entries))
}

fn trim(root: &OwnedFd, mut files: Vec<Candidate>, limit: u64, count: usize) -> Result<()> {
    files.sort_by(|a, b| (a.modified, &a.relative).cmp(&(b.modified, &b.relative)));
    let mut total = files.iter().fold(0_u64, |n, f| n.saturating_add(f.bytes));
    let mut remaining = files.len();
    for file in files {
        if total <= limit && remaining <= count {
            break;
        }
        unlink_file(root, &file.relative)?;
        eprintln!(
            "Portwyn storage cleanup: removed {} ({} bytes)",
            file.relative.display(),
            file.bytes
        );
        total = total.saturating_sub(file.bytes);
        remaining -= 1;
    }
    Ok(())
}

/// Walk to the parent without following links, recheck that the entry is
/// still a regular file, then unlink it relative to that descriptor.
fn unlink_file(root: &OwnedFd, relative: &Path) -> Result<()> {
    let name = relative.file_name().context("invalid cleanup entry")?;
    let parent = beneath::open_dirs(root, relative.parent().unwrap_or(Path::new("")))?;
    if beneath::stat(&parent, name)?.kind != beneath::Kind::File {
        bail!("unsafe cleanup entry: {}", relative.display());
    }
    rustix::fs::unlinkat(&parent, name, AtFlags::empty())?;
    Ok(())
}

fn candidate(dir: &OwnedFd, relative: &Path, name: &OsStr) -> Result<Option<Candidate>> {
    let info = beneath::stat(dir, name)?;
    // Cache budgets use logical bytes, so sparse or compressed files don't
    // make the policy depend on the host filesystem's allocation details.
    Ok((info.kind == beneath::Kind::File).then(|| Candidate {
        relative: relative.join(name),
        bytes: info.len,
        modified: info.modified,
    }))
}

/// Winetricks' pinned supported verbs and their prerequisite closure. Reports
/// and queued actions stay in titles/ and requests/ and are never evicted.
pub(crate) fn dependency_downloads(root: &Path) -> Result<()> {
    let Some(root) = open_cleanup_root(root)? else {
        return Ok(());
    };
    let verbs = "d3dcompiler_43 d3dcompiler_47 d3dx9 dotnet40 dotnet48 openal physx remove_mono ucrtbase2019 vcrun2005 vcrun2008 vcrun2010 vcrun2012 vcrun2013 vcrun2015 vcrun2017 vcrun2019 vcrun2022 winxp xact xact_x64 xna40";
    let mut files = Vec::new();
    let Some(entries) = listing(&root)? else {
        return Ok(());
    };
    for entry in entries {
        let Some(name) = entry.name.to_str() else {
            continue;
        };
        let d3dx = name
            .strip_prefix("d3dx9_")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| (24..=43).contains(&n));
        if !verbs.split_whitespace().any(|v| v == name) && !d3dx {
            continue;
        }
        if beneath::stat(&root, &entry.name)?.kind != beneath::Kind::Directory {
            continue;
        }
        let verb = beneath::open_dir(&root, &entry.name)?;
        let Some(downloads) = listing(&verb)? else {
            continue;
        };
        // Winetricks downloads directly into a verb directory, not a tree;
        // anything else (a link, a subdirectory) leaves the verb alone.
        let mut verb_files = Vec::new();
        for download in downloads {
            let Some(file) = candidate(&verb, Path::new(name), &download.name)? else {
                verb_files.clear();
                break;
            };
            verb_files.push(file);
        }
        files.append(&mut verb_files);
    }
    trim(&root, files, 2 * 1024 * 1024 * 1024, 128)
}

/// The log share holds 256 MiB. Keep logs to half of it, so that new logs and
/// crash copies always fit. Run only with the VM stopped.
pub(crate) fn game_logs(root: &Path) -> Result<()> {
    let Some(root) = open_cleanup_root(root)? else {
        return Ok(());
    };
    let mut files = Vec::new();
    collect_logs(&root, Path::new(""), 0, &mut files)?;
    trim(&root, files, 128 * 1024 * 1024, 200)?;
    remove_empty_log_dirs(&root, 0)
}

#[allow(clippy::case_sensitive_file_extension_comparisons)] // Only Portwyn's exact app-written names are disposable.
fn collect_logs(
    dir: &OwnedFd,
    relative: &Path,
    depth: usize,
    files: &mut Vec<Candidate>,
) -> Result<()> {
    if depth > 3 {
        return Ok(());
    }
    let Some(entries) = listing(dir)? else {
        return Ok(());
    };
    for entry in entries {
        let Some(name) = entry.name.to_str() else {
            continue;
        };
        let kind = beneath::stat(dir, &entry.name)?.kind;
        if kind == beneath::Kind::File
            && (name.ends_with(".log") || name.ends_with(".log.before-dependencies"))
        {
            files.extend(candidate(dir, relative, &entry.name)?);
        } else if kind == beneath::Kind::Directory && log_directory(name, depth) {
            let child = beneath::open_dir(dir, &entry.name)?;
            collect_logs(&child, &relative.join(name), depth + 1, files)?;
        }
    }
    Ok(())
}

fn log_directory(name: &str, depth: usize) -> bool {
    match depth {
        0 => ["proton", "launcher"].contains(&name),
        1 => {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        }
        2 => name.split_once('-').is_some_and(|(stamp, pid)| {
            stamp.len() == 16
                && stamp.ends_with('Z')
                && stamp.as_bytes()[8] == b'T'
                && stamp
                    .bytes()
                    .enumerate()
                    .all(|(i, c)| matches!(i, 8 | 15) || c.is_ascii_digit())
                && !pid.is_empty()
                && pid.bytes().all(|c| c.is_ascii_digit())
        }),
        _ => false,
    }
}

/// `unlinkat(AT_REMOVEDIR)` removes a directory only while it is empty, so a
/// writer adding a file meanwhile keeps it.
fn remove_empty_log_dirs(dir: &OwnedFd, depth: usize) -> Result<()> {
    if depth > 3 {
        return Ok(());
    }
    let Some(entries) = listing(dir)? else {
        return Ok(());
    };
    for entry in entries {
        if !entry.name.to_str().is_some_and(|n| log_directory(n, depth))
            || beneath::stat(dir, &entry.name)?.kind != beneath::Kind::Directory
        {
            continue;
        }
        let child = beneath::open_dir(dir, &entry.name)?;
        remove_empty_log_dirs(&child, depth + 1)?;
        drop(child);
        match rustix::fs::unlinkat(dir, entry.name.as_os_str(), AtFlags::REMOVEDIR) {
            Ok(()) | Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn logs_have_aggregate_count_and_byte_budgets_and_preserve_unknowns() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("proton/title/20261016T120000Z-123");
        fs::create_dir_all(&logs).unwrap();
        for n in 0..205 {
            fs::write(logs.join(format!("steam-{n}.log")), b"log").unwrap();
        }
        fs::write(logs.join("save.dat"), b"save").unwrap();
        symlink(root.path(), logs.join("linked.log")).unwrap();
        game_logs(root.path()).unwrap();
        assert_eq!(fs::read_dir(&logs).unwrap().count(), 202);
        let huge = logs.join("large.log");
        fs::File::create(&huge)
            .unwrap()
            .set_len(513 * 1024 * 1024)
            .unwrap();
        game_logs(root.path()).unwrap();
        assert!(!huge.exists());
        for (name, age) in [("older.log", 60), ("newer.log", 0)] {
            let file = fs::File::create(logs.join(name)).unwrap();
            file.set_len(100 * 1024 * 1024).unwrap();
            file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(age))
                .unwrap();
        }
        game_logs(root.path()).unwrap();
        assert!(!logs.join("older.log").exists());
        assert!(logs.join("newer.log").exists());
        assert!(logs.join("save.dat").exists());
        assert!(logs.join("linked.log").is_symlink());
        let alias = root.path().join("alias");
        symlink(&logs, &alias).unwrap();
        assert!(game_logs(&alias).is_err());
    }

    #[test]
    fn log_pruning_never_follows_linked_directories_and_drops_empty_runs() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        for n in 0..250 {
            fs::write(outside.join(format!("{n}.log")), b"keep").unwrap();
        }
        let title = root.path().join("logs/proton/title");
        fs::create_dir_all(title.join("20261016T120000Z-1")).unwrap();
        symlink(&outside, title.join("20261016T120000Z-2")).unwrap();
        game_logs(&root.path().join("logs")).unwrap();
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 250);
        assert!(!title.join("20261016T120000Z-1").exists());
        assert!(title.join("20261016T120000Z-2").is_symlink());
    }

    #[test]
    fn dependency_cache_is_bounded_without_deleting_requests_or_reports() {
        let root = tempfile::tempdir().unwrap();
        for name in ["dotnet48", "titles", "requests", "unknown", "vcrun2022"] {
            fs::create_dir(root.path().join(name)).unwrap();
        }
        for n in 0..130 {
            fs::write(root.path().join(format!("dotnet48/{n}.exe")), b"cache").unwrap();
        }
        fs::write(root.path().join("titles/123.json"), b"report").unwrap();
        fs::write(root.path().join("requests/123.json"), b"request").unwrap();
        fs::write(root.path().join("unknown/save"), b"save").unwrap();
        symlink(root.path(), root.path().join("vcrun2022/link")).unwrap();
        dependency_downloads(root.path()).unwrap();
        assert_eq!(
            fs::read_dir(root.path().join("dotnet48")).unwrap().count(),
            128
        );
        let huge = root.path().join("dotnet48/huge.exe");
        fs::File::create(&huge)
            .unwrap()
            .set_len(3 * 1024 * 1024 * 1024)
            .unwrap();
        dependency_downloads(root.path()).unwrap();
        assert!(!huge.exists());
        for path in [
            "titles/123.json",
            "requests/123.json",
            "unknown/save",
            "vcrun2022/link",
        ] {
            assert!(root.path().join(path).exists());
        }
    }

    #[test]
    fn abandoned_staging_removes_verified_temps_but_preserves_unknown_or_symlinked_trees() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("runtime-update");
        fs::create_dir_all(stage.join("verified")).unwrap();
        fs::write(stage.join("verified/.tmpABC123"), b"leftover").unwrap();
        fs::write(stage.join("writes.blocks"), b"writes").unwrap();
        let seed = stage.join("seed/machines/default/.tmpDEF456");
        fs::create_dir_all(&seed).unwrap();
        fs::write(seed.join("runtime-root.ext4"), b"partial seed").unwrap();
        fs::write(stage.join("intent.json"), b"pending").unwrap();
        abandoned_update(&stage).unwrap();
        assert!(stage.exists());
        fs::remove_file(stage.join("intent.json")).unwrap();
        symlink(root.path(), stage.join("verified/link")).unwrap();
        assert!(abandoned_update(&stage).is_err());
        fs::remove_file(stage.join("verified/link")).unwrap();
        fs::write(stage.join("verified/unknown"), b"preserve").unwrap();
        assert!(clear_inspection(&stage.join("verified")).is_err());
        abandoned_update(&stage).unwrap();
        assert!(stage.join("verified/unknown").exists());
        fs::remove_file(stage.join("verified/unknown")).unwrap();
        abandoned_update(&stage).unwrap();
        assert!(!stage.exists());
    }

    #[test]
    fn seed_extraction_cleanup_requires_ownership_and_known_members() {
        let root = tempfile::tempdir().unwrap();
        for name in [".seed-ABC123", ".seed-DEF456", ".seed-GHI789"] {
            fs::create_dir(root.path().join(name)).unwrap();
        }
        fs::write(
            root.path().join(".seed-ABC123/.portwyn-seed-staging"),
            b"1\n",
        )
        .unwrap();
        fs::write(
            root.path().join(".seed-ABC123/runtime-root.ext4"),
            b"partial seed",
        )
        .unwrap();
        fs::write(
            root.path().join(".seed-GHI789/.portwyn-seed-staging"),
            b"1\n",
        )
        .unwrap();
        fs::write(root.path().join(".seed-GHI789/save"), b"unknown").unwrap();
        seed_staging(root.path()).unwrap();
        assert!(!root.path().join(".seed-ABC123").exists());
        assert!(root.path().join(".seed-DEF456").exists());
        assert!(root.path().join(".seed-GHI789/save").exists());
    }
}
