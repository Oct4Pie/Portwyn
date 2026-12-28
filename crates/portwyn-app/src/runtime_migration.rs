//! Resumable in-place runtime updates (storage update policy).
//!
//! Only runtime-owned paths are copied from the verified seed. Home directories,
//! /var (including Steam and Proton state, but not the package database),
//! accounts, machine identity and host
//! preferences are outside this policy. A durable host intent and replacement
//! payload survive interruption; the disk is never bootable mid-update.

#[cfg(test)]
#[path = "runtime_migration_large_tests.rs"]
mod large_tests;

use crate::{
    disk_store::{DiskStore, PreparedDisk},
    setup_control::{SetupControl, SetupProgress},
};
use anyhow::{Context, Result, bail};
use portwyn_disk_lease::{
    DiskAccess, DiskRecoverySession, DiskReuseState, DiskSession, disk_reuse_state,
};
use portwyn_host_tools::{
    debugfs::{self, InodeKind, quote},
    env::parser_command,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

/// What a refresh replaces. Whole folders, so a fix in any package reaches
/// existing disks; the longest match here or in [`NOT_REFRESHED`] decides.
const ROOTS: &[&str] = &[
    "/usr",
    "/etc",
    "/opt/portwyn",
    // Early images carried Heroic here; the current one downloads it into /var.
    "/opt/Heroic",
    // Describes the packages in /usr, so it must move with them.
    "/var/lib/dpkg",
    "/var/lib/ghostscript",
    "/etc/ssh/ssh_config",
    "/usr/share/icons/hicolor",
    // Stray files at the top of early images.
    "/.dockerenv",
    "/ConfigTemplate.json",
    "/FEXCompatTool",
    "/VERSIONS.txt",
    "/emulator.json",
    "/toolmanifest.vdf",
];

/// Paths inside [`ROOTS`] that stay the disk's own.
const NOT_REFRESHED: &[&str] = &[
    // Accounts. The seed's file owners must exist on every disk; see SEED_OWNERS.
    "/etc/.pwd.lock",
    "/etc/group",
    "/etc/group-",
    "/etc/gshadow",
    "/etc/gshadow-",
    "/etc/passwd",
    "/etc/passwd-",
    "/etc/shadow",
    "/etc/shadow-",
    "/etc/subgid",
    "/etc/subgid-",
    "/etc/subuid",
    "/etc/subuid-",
    // This machine's identity, and files written at boot.
    "/etc/adjtime",
    "/etc/hostname",
    "/etc/hosts",
    "/etc/localtime",
    "/etc/machine-id",
    "/etc/mtab",
    "/etc/resolv.conf",
    // Early disks may hold host keys here.
    "/etc/ssh",
    // 100,000 theme icons: looks only, and most of the time a refresh takes.
    "/usr/share/icons",
];

/// Everything else at the top of an image. A new entry has to be put in one
/// of the lists before its seed can ship.
const DISK_TOP_LEVEL: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/home",
    "/lib",
    "/lost+found",
    "/media",
    "/mnt",
    "/opt",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/srv",
    "/sys",
    "/tmp",
    "/var",
];

/// Owners a refreshed file may have besides root. Accounts aren't refreshed,
/// so each of these numbers has to mean the same on every disk.
const SEED_OWNERS: &[(u32, u32)] = &[
    (0, 4),   // adm
    (0, 8),   // mail
    (0, 42),  // shadow
    (0, 43),  // utmp
    (0, 101), // _ssh
    (0, 997), // messagebus
    (42, 0),  // _apt in the x86 files
];

#[derive(Debug, Clone)]
pub struct MigrationTools {
    pub debugfs: PathBuf,
    pub e2fsck: PathBuf,
}

/// Names the paths a refresh owns. Any edit to either list changes it, so an
/// app that owns more paths refreshes existing disks even when the seed is the
/// same, and a seed index made for other paths is never used.
#[must_use]
pub fn ownership_policy() -> String {
    let mut hash = Sha256::new();
    hash.update(b"portwyn-runtime-ownership-v2\n");
    for list in [ROOTS, NOT_REFRESHED] {
        for path in list {
            hash.update(path.as_bytes());
            hash.update(b"\n");
        }
        hash.update(b"\n");
    }
    format!("{:x}", hash.finalize())
}

/// Beside the machine record: the seed and ownership policy the disk's
/// runtime files last fully match. A separate file, because older apps reject
/// machine records with fields they don't know. Fresh disks are written
/// whole from the seed, so they match any policy.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct RefreshRecord {
    seed_sha256: String,
    ownership_policy: String,
    /// The lists behind the policy, so a later app can tell what this one
    /// replaced. Older apps ignore them.
    #[serde(default)]
    roots: Vec<String>,
    #[serde(default)]
    kept: Vec<String>,
}

fn refresh_record_path(disks: &DiskStore) -> PathBuf {
    disks
        .default_machine_record_path()
        .with_file_name(crate::storage_retention::REFRESH_RECORD)
}

/// True only when the disk's runtime files were made or refreshed from this
/// seed under this app's ownership policy. Anything unreadable means no.
fn runtime_files_current(disks: &DiskStore, seed_sha256: &str) -> bool {
    refresh_record(disks).is_some_and(|record| {
        record.seed_sha256 == seed_sha256 && record.ownership_policy == ownership_policy()
    })
}

fn refresh_record(disks: &DiskStore) -> Option<RefreshRecord> {
    let path = refresh_record_path(disks);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 4096 {
        return None;
    }
    serde_json::from_slice(&fs::read(&path).ok()?).ok()
}

/// Record that the disk's runtime files match `seed_sha256` under this app's
/// ownership policy. Call only after the disk was created from that seed or a
/// refresh to it completed in this process.
///
/// # Errors
/// Fails if the record can't be written; the next start then refreshes again.
pub(crate) fn record_runtime_files(disks: &DiskStore, seed_sha256: &str) -> Result<()> {
    write_json(
        &refresh_record_path(disks),
        &RefreshRecord {
            seed_sha256: seed_sha256.into(),
            ownership_policy: ownership_policy(),
            roots: ROOTS.iter().map(|path| (*path).into()).collect(),
            kept: NOT_REFRESHED.iter().map(|path| (*path).into()).collect(),
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Entry {
    Directory,
    File { sha256: String, mode: u32 },
    Symlink(PathBuf),
}

/// An inode's numeric owner, which `Entry` leaves out: a file whose bytes and
/// mode are unchanged must not be rewritten just to correct its ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Owner {
    uid: u32,
    gid: u32,
}

/// The seed's owner for one path. A seed inspected before owners were
/// recorded has none, and root is then what a packaged runtime file is.
fn new_owner(owners: &BTreeMap<String, Owner>, name: &str) -> Owner {
    owners
        .get(name)
        .copied()
        .unwrap_or(Owner { uid: 0, gid: 0 })
}

/// One image's runtime contents: what each path is, and who owns it.
#[derive(Debug, Default, Clone)]
struct Inspection {
    entries: BTreeMap<String, Entry>,
    owners: BTreeMap<String, Owner>,
    /// Modification times of regular files, in seconds.
    times: BTreeMap<String, u32>,
}

/// The time in one `stat` reply. Times after 2038 are left out.
fn mtime_of(stat: &str) -> Option<u32> {
    let value = stat
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("mtime: 0x"))?;
    let seconds = value
        .split(|c: char| !c.is_ascii_hexdigit())
        .next()
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())?;
    i32::try_from(seconds).is_ok().then_some(seconds)
}

/// Whether an unchanged file still needs the seed's time. Python recompiles a
/// source whose time isn't the one in its compiled copy.
fn needs_time(old: &Inspection, new: &Inspection, name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e == "py")
        && owned(name)
        && new
            .times
            .get(name)
            .is_some_and(|time| old.times.get(name) != Some(time))
}

fn owner_of(stat: &debugfs::Stat) -> Owner {
    Owner {
        uid: stat.uid,
        gid: stat.gid,
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateIntent {
    format_version: u32,
    disk: PathBuf,
    device: u64,
    inode: u64,
    seed_archive_sha256: String,
    metadata_sha256: String,
    #[serde(default)]
    writes_sha256: Option<String>,
    zero_metadata: Vec<crate::metadata_undo::ZeroRange>,
    original: BTreeMap<String, Entry>,
    replacement: BTreeMap<String, Entry>,
    // Absent in an intent saved before ownership was repaired; an empty map
    // then disables the ownership pass instead of claiming root for everything.
    #[serde(default)]
    original_owners: BTreeMap<String, Owner>,
    #[serde(default)]
    replacement_owners: BTreeMap<String, Owner>,
}

pub(crate) fn digest(path: &Path, control: &SetupControl) -> Result<String> {
    hash_file(path, control, false)
}

fn hash_file(path: &Path, control: &SetupControl, progress: bool) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    // Inspection hashes many tiny files. Don't zero a MiB for each inode;
    // retain the large streaming buffer for archives and complete disk images.
    let capacity = usize::try_from(file.metadata()?.len().min(1024 * 1024))?.max(1);
    let mut bytes = vec![0; capacity];
    let mut completed = 0;
    loop {
        control.check_cancelled()?;
        let size = file.read(&mut bytes)?;
        if size == 0 {
            break;
        }
        hash.update(&bytes[..size]);
        completed += size as u64;
        if progress {
            control.advance(completed);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn hash_phase(
    path: &Path,
    control: &SetupControl,
    phase: &'static str,
) -> Result<String> {
    control.phase(phase, fs::metadata(path)?.len(), true);
    hash_file(path, control, true)
}

fn check(tools: &MigrationTools, disk: &Path, control: &SetupControl) -> Result<()> {
    let output = control.run(
        parser_command(&tools.e2fsck)
            .args(["-f", "-n", "-E", "no_optimize_extents"])
            .arg(disk),
        None,
    )?;
    if !crate::disk_recovery_service::filesystem_clean(disk, &output) {
        control.log(&format!(
            "Filesystem check failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
        bail!(
            "runtime update requires a clean, fully checked filesystem: {}; use Disk Recovery",
            disk.display()
        );
    }
    Ok(())
}
fn payload(tree: &Path, name: &str) -> PathBuf {
    tree.join(format!("{:x}", Sha256::digest(name.as_bytes())))
}

fn dump_request(tree: &Path, name: &str) -> Result<String> {
    Ok(format!(
        "dump {} {}",
        quote(Path::new(name))?,
        quote(&payload(tree, name))?
    ))
}

fn inspect_batch(
    tools: &MigrationTools,
    disk: &Path,
    requests: &[String],
    work: &Path,
    control: &SetupControl,
) -> Result<Vec<String>> {
    let mut results = Vec::new();
    // stat/dump replies are small, but each debugfs process opens the image
    // and reloads its metadata. Amortize that work over more inodes. Directory
    // listings can be large, so keep their existing capture bound unchanged.
    let batch_size = if requests.iter().any(|request| request.starts_with("ls ")) {
        32
    } else {
        256
    };
    for chunk in requests.chunks(batch_size) {
        let mut batch = NamedTempFile::new_in(work)?;
        for request in chunk {
            writeln!(batch, "{request}")?;
        }
        batch.flush()?;
        let output = control.run(
            parser_command(&tools.debugfs)
                .arg("-f")
                .arg(batch.path())
                .arg(disk),
            None,
        )?;
        if !output.status.success() {
            bail!("runtime image inspection failed");
        }
        // The guest wrote these names and inodes: parse them with the bounded
        // parsers, which reject a reply that doesn't match its requests.
        results.extend(debugfs::split_responses(
            &String::from_utf8(output.stdout)?,
            chunk,
        )?);
        if let Some(line) = debugfs::unexpected_stderr(&String::from_utf8_lossy(&output.stderr)) {
            bail!("runtime inspection: {line}");
        }
    }
    Ok(results)
}

fn inspect_ancestors(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
) -> Result<Inspection> {
    let mut output = Inspection::default();
    // Inspect all scaffolding ancestors before resolving owned roots. Never
    // traverse an image symlink, including one outside the ownership policy.
    let ancestors: std::collections::BTreeSet<_> = ROOTS
        .iter()
        .flat_map(|root| Path::new(root).ancestors().skip(1))
        .filter(|path| *path != Path::new("/"))
        .collect();
    let requests = ancestors
        .iter()
        .map(|p| Ok(format!("stat {}", quote(p)?)))
        .collect::<Result<Vec<_>>>()?;
    for (path, stat) in ancestors
        .iter()
        .zip(inspect_batch(tools, disk, &requests, tree, control)?)
    {
        if let Some(stat) = debugfs::parse_stat(&stat)? {
            if stat.kind != InodeKind::Directory {
                bail!("migration ancestor isn't a directory: {}", path.display());
            }
            let name = path.to_string_lossy().into_owned();
            output.owners.insert(name.clone(), owner_of(&stat));
            output.entries.insert(name, Entry::Directory);
        }
    }
    Ok(output)
}

#[allow(clippy::too_many_lines)] // One breadth-first walk keeps path validation beside inode decoding.
/// Which extracted files an inspection keeps. Updates write only files that
/// differ from the installed runtime, so only those need to stay on the Mac.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep<'a> {
    /// Tests inspect complete trees.
    #[cfg(test)]
    Payload,
    HashesOnly,
    /// Keep a file only if it differs from this installed-runtime entry.
    ChangedFrom(&'a BTreeMap<String, Entry>),
}

/// Free space every staging step leaves on the Mac: the level where Linux
/// disk writes pause, so an update never takes the Mac below it.
const STAGING_FLOOR_BYTES: u64 = portwyn_core::DISK_SPACE_RESERVE_BYTES;

/// Files extracted per debugfs run, so free space is checked against what
/// one run writes rather than a whole directory level.
const DUMP_GROUP: usize = 256;

/// Pick the longest ordered prefix that fits while preserving the reserve.
/// With normal headroom this is exactly the existing 256-file group. A small
/// result is possible even when the remaining group's full sum cannot fit.
fn dump_prefix(files: &[(String, u32, u64)], available: u64) -> Result<(usize, u64)> {
    let Some(budget) = available.checked_sub(STAGING_FLOOR_BYTES) else {
        return Ok((0, 0));
    };
    let mut count = 0;
    let mut bytes = 0_u64;
    for (_, _, size) in files.iter().take(DUMP_GROUP) {
        let next = bytes
            .checked_add(*size)
            .context("runtime dump size overflow")?;
        if next > budget {
            break;
        }
        bytes = next;
        count += 1;
    }
    Ok((count, bytes))
}

/// A binary cat may succeed with stderr from debugfs that actually reports
/// failure. Permit only its normal version banner (or no diagnostics).
fn check_cat_stderr(stderr: &str) -> Result<()> {
    let mut lines = stderr.lines().filter(|line| !line.trim().is_empty());
    let Some(banner) = lines.next() else {
        return Ok(());
    };
    let valid = banner
        .strip_prefix("debugfs ")
        .and_then(|s| s.split_once(" ("))
        .and_then(|(version, date)| date.strip_suffix(')').map(|date| (version, date)))
        .is_some_and(|(version, date)| {
            let date_parts: Vec<_> = date.split('-').collect();
            date_parts.len() == 3
                && date_parts[0]
                    .parse::<u8>()
                    .is_ok_and(|day| (1..=31).contains(&day))
                && date_parts[1].len() == 3
                && date_parts[1].bytes().all(|b| b.is_ascii_alphabetic())
                && date_parts[2].len() == 4
                && date_parts[2].bytes().all(|b| b.is_ascii_digit())
                && version.contains('.')
                && version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        });
    if !valid || lines.next().is_some() {
        bail!("runtime file stream reported unexpected debugfs diagnostics");
    }
    Ok(())
}

/// Hash exactly the inode length with constant host memory, rejecting partial
/// or excess output. Recheck the reserve as the sink drains the stream; the
/// callback also makes low-space and read errors testable without filling disk.
fn hash_exact_stream(
    mut reader: impl Read,
    expected: u64,
    control: &SetupControl,
    check_space: impl Fn() -> Result<()>,
) -> Result<String> {
    let mut remaining = expected;
    let mut hash = Sha256::new();
    let mut buffer = vec![0_u8; usize::try_from(expected.min(1024 * 1024))?.max(1)];
    while remaining > 0 {
        control.check_cancelled()?;
        check_space()?;
        let limit = usize::try_from(remaining.min(buffer.len() as u64))?;
        let size = reader.read(&mut buffer[..limit])?;
        if size == 0 {
            bail!("runtime file stream returned fewer bytes than its inode size");
        }
        if size > limit {
            bail!("runtime file stream returned an invalid read size");
        }
        hash.update(&buffer[..size]);
        remaining -= size as u64;
    }
    control.check_cancelled()?;
    check_space()?;
    if reader.read(&mut buffer[..1])? != 0 {
        bail!("runtime file stream returned more bytes than its inode size");
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// An oversized hash-only file does not need temporary disk payload. The
/// caller owns the inspection lease; verify the regular inode again and
/// stream from the pinned debugfs, never from a shell or a guest path.
fn stream_inspected_hash(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
    name: &str,
    mode: u32,
    size: u64,
) -> Result<Entry> {
    let check_space = || {
        crate::storage_capacity::require_available_bytes(
            tree,
            STAGING_FLOOR_BYTES,
            "update Portwyn",
        )
    };
    control.check_cancelled()?;
    check_space()?;
    if !owned(name) {
        bail!("cannot stream a file outside the owned runtime");
    }
    let path = quote(Path::new(name))?;
    let request = format!("stat {path}");
    let stats = inspect_batch(tools, disk, &[request], tree, control)?;
    let stat = debugfs::parse_stat(stats.first().context("missing runtime stat response")?)?
        .context("missing runtime inode for stream")?;
    if stat.kind != InodeKind::Regular || stat.size != size || stat.mode != mode {
        bail!("runtime inode changed before streaming");
    }
    control.log(&format!(
        "Hashing an installed runtime file without temporary payload: {size} bytes"
    ));
    let mut command = parser_command(&tools.debugfs);
    command.arg("-R").arg(format!("cat {path}")).arg(disk);
    let sha256 = control.stream_stdout_checked(
        &mut command,
        |reader| hash_exact_stream(reader, size, control, check_space),
        check_cat_stderr,
    )?;
    Ok(Entry::File { sha256, mode })
}

/// Extract regular files in independent groups and check available space at
/// each batch. Keep only changed files when replacing a runtime; a hash-only
/// pass releases all temporary data and may stream a single oversized file.
fn dump_and_hash(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
    keep: Keep<'_>,
    files: &[(String, u32, u64)],
    entries: &mut BTreeMap<String, Entry>,
) -> Result<()> {
    dump_and_hash_with_capacity(tools, disk, tree, control, keep, files, entries, &|| {
        crate::storage_capacity::available_bytes(tree)
    })
}

#[allow(clippy::too_many_arguments)] // Inject only the measured free bytes when testing.
fn dump_and_hash_with_capacity(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
    keep: Keep<'_>,
    files: &[(String, u32, u64)],
    entries: &mut BTreeMap<String, Entry>,
    available: &dyn Fn() -> Result<u64>,
) -> Result<()> {
    for group in files.chunks(DUMP_GROUP) {
        let mut pending = group;
        while !pending.is_empty() {
            control.check_cancelled()?;
            let free = available()?;
            let (count, bytes) = dump_prefix(pending, free)?;
            // A constrained one-file batch has no amortization benefit.
            // Stream it rather than allocating almost all remaining headroom.
            let stream_single =
                keep == Keep::HashesOnly && (count == 0 || (count == 1 && pending.len() > 1));
            if count == 0 || stream_single {
                let (name, mode, size) = &pending[0];
                if stream_single {
                    crate::storage_capacity::require_capacity(
                        free,
                        STAGING_FLOOR_BYTES,
                        "update Portwyn",
                        tree,
                    )?;
                    let entry =
                        stream_inspected_hash(tools, disk, tree, control, name, *mode, *size)?;
                    entries.insert(name.clone(), entry);
                    pending = &pending[1..];
                    continue;
                }
                // A needed payload must actually fit. Never stream it away or
                // weaken the original reserve just to finish preparing an update.
                crate::storage_capacity::require_capacity(
                    free,
                    size.saturating_add(STAGING_FLOOR_BYTES),
                    "update Portwyn",
                    tree,
                )?;
                bail!("runtime dump could not select a file within its storage budget");
            }
            let (group, rest) = pending.split_at(count);
            crate::storage_capacity::require_capacity(
                free,
                bytes.saturating_add(STAGING_FLOOR_BYTES),
                "update Portwyn",
                tree,
            )?;
            let requests = group
                .iter()
                .map(|(name, _, _)| dump_request(tree, name))
                .collect::<Result<Vec<_>>>()?;
            inspect_batch(tools, disk, &requests, tree, control)?;
            for (name, mode, _) in group {
                let path = payload(tree, name);
                let entry = Entry::File {
                    sha256: digest(&path, control)?,
                    mode: *mode,
                };
                let discard = match keep {
                    #[cfg(test)]
                    Keep::Payload => false,
                    Keep::HashesOnly => true,
                    Keep::ChangedFrom(installed) => installed.get(name) == Some(&entry),
                };
                if discard {
                    fs::remove_file(&path)?;
                }
                entries.insert(name.clone(), entry);
            }
            pending = rest;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // One level of the tree per pass.
fn inspect(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
    keep: Keep<'_>,
) -> Result<Inspection> {
    fs::create_dir_all(tree)?;
    let mut output = inspect_ancestors(tools, disk, tree, control)?;
    let mut payload_bytes = 0_u64;
    // A root inside another one is reached by walking the outer one.
    let mut pending: Vec<String> = ROOTS
        .iter()
        .filter(|root| {
            Path::new(root)
                .parent()
                .is_none_or(|parent| !owned(&parent.to_string_lossy()))
        })
        .map(|root| (*root).into())
        .collect();
    let mut queued = pending.len();
    while !pending.is_empty() {
        control.advance(output.entries.len() as u64);
        let requests = pending
            .iter()
            .map(|p| Ok(format!("stat {}", quote(Path::new(p))?)))
            .collect::<Result<Vec<_>>>()?;
        let stats = inspect_batch(tools, disk, &requests, tree, control)?;
        let mut directories = Vec::new();
        let mut files = Vec::new();
        let mut links = Vec::new();
        for (name, reply) in pending.iter().zip(stats) {
            let Some(stat) = debugfs::parse_stat(&reply)? else {
                if ROOTS.contains(&name.as_str()) {
                    continue;
                }
                bail!("missing runtime inode {name}");
            };
            // Include host allocation rounding, inode/directory entries and
            // manifest overhead in the staging bound, even for empty files.
            payload_bytes = payload_bytes
                .checked_add(ENTRY_OVERHEAD_BYTES)
                .context("runtime metadata overflow")?;
            if payload_bytes > MAX_PAYLOAD_BYTES {
                bail!("runtime staging exceeds its 8 GiB limit");
            }
            output.owners.insert(name.clone(), owner_of(&stat));
            let entry = match stat.kind {
                InodeKind::Directory => {
                    directories.push(name.clone());
                    Entry::Directory
                }
                InodeKind::Symlink => {
                    if let Some(target) = stat.fast_link {
                        Entry::Symlink(PathBuf::from(target))
                    } else {
                        if stat.size == 0 || stat.size > debugfs::MAX_LINK_BYTES {
                            bail!("runtime symlink target length is unsupported at {name}");
                        }
                        links.push(name.as_str());
                        continue;
                    }
                }
                InodeKind::Regular => {
                    payload_bytes = payload_bytes
                        .checked_add(stat.size)
                        .context("runtime size overflow")?;
                    if payload_bytes > MAX_PAYLOAD_BYTES {
                        bail!("runtime files exceed the 8 GiB staging limit; no update can start");
                    }
                    if let Some(time) = mtime_of(&reply) {
                        output.times.insert(name.clone(), time);
                    }
                    files.push((name.clone(), stat.mode, stat.size));
                    continue;
                }
                InodeKind::Other(kind) => bail!("unsupported runtime inode {name} ({kind})"),
            };
            output.entries.insert(name.clone(), entry);
        }
        dump_links(tools, disk, tree, control, &links, &mut output.entries)?;
        dump_and_hash(
            tools,
            disk,
            tree,
            control,
            keep,
            &files,
            &mut output.entries,
        )?;
        let requests = directories
            .iter()
            .map(|name| Ok(format!("ls -p {}", quote(Path::new(name))?)))
            .collect::<Result<Vec<_>>>()?;
        pending.clear();
        for (directory, listing) in directories
            .iter()
            .zip(inspect_batch(tools, disk, &requests, tree, control)?)
        {
            for entry in debugfs::parse_listing(&listing)? {
                // Stop before stat-ing a listing that can only exceed the
                // staging bound; depth and path length are bounded per path.
                queued += 1;
                if queued > MAX_ENTRIES {
                    bail!("runtime tree has more than {MAX_ENTRIES} entries");
                }
                let child = debugfs::child_path(directory, &entry.name)?;
                if owned(&child) {
                    pending.push(child);
                }
            }
        }
    }
    Ok(output)
}

/// Read block-backed symlinks together. Each target passed the inode size
/// check before queuing. Limit the actual read independently of that size.
fn dump_links(
    tools: &MigrationTools,
    disk: &Path,
    tree: &Path,
    control: &SetupControl,
    links: &[&str],
    entries: &mut BTreeMap<String, Entry>,
) -> Result<()> {
    for group in links.chunks(DUMP_GROUP) {
        let requests = group
            .iter()
            .map(|name| dump_request(tree, name))
            .collect::<Result<Vec<_>>>()?;
        inspect_batch(tools, disk, &requests, tree, control)?;
        for &name in group {
            let path = payload(tree, name);
            let mut bytes = Vec::new();
            fs::File::open(&path)?
                .take(debugfs::MAX_LINK_BYTES + 1)
                .read_to_end(&mut bytes)?;
            let target =
                debugfs::link_target(&bytes).with_context(|| format!("runtime symlink {name}"))?;
            fs::remove_file(path)?;
            entries.insert(name.to_owned(), Entry::Symlink(target.into()));
        }
    }
    Ok(())
}

/// Whether `path` is `root` or inside it.
fn within(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
}

fn owned(name: &str) -> bool {
    let longest = |list: &[&str]| {
        list.iter()
            .filter(|root| within(name, root))
            .map(|root| root.len())
            .max()
    };
    !Path::new(name)
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
        && longest(ROOTS) > longest(NOT_REFRESHED)
}

fn swaps_directory(old: &BTreeMap<String, Entry>, name: &str, entry: &Entry) -> bool {
    old.get(name).is_some_and(|previous| {
        matches!(previous, Entry::Directory) != matches!(entry, Entry::Directory)
    })
}

/// Ownership sits outside the content comparison, so a disk sealed by an
/// earlier builder keeps the Mac user's UID on every path whose bytes and mode
/// still match. Correct those in place: rewriting their contents to change an
/// owner would turn a small update into a whole-disk write. Paths this update
/// created are included, because debugfs's `mkdir` and `symlink` make their
/// inodes root-owned whatever the seed says, so comparing them against the
/// replaced inode's owner would be meaningless. `set_inode_field` does not
/// follow a symlink, so a link's own inode is repaired without touching its
/// target. Scaffolding outside the ownership policy is left alone, as
/// everywhere else here. A seed inspected before owners were recorded has
/// none, which disables the pass rather than claiming root for everything.
///
/// Returns the paths repaired without being rewritten.
fn repair_owners(
    commands: &mut String,
    old: &BTreeMap<String, Entry>,
    new: &BTreeMap<String, Entry>,
    old_owners: &BTreeMap<String, Owner>,
    new_owners: &BTreeMap<String, Owner>,
    changed: &[String],
) -> Result<Vec<String>> {
    let mut repaired = Vec::new();
    if new_owners.is_empty() {
        return Ok(repaired);
    }
    let written: std::collections::HashSet<&String> = changed.iter().collect();
    for name in new.keys() {
        if !owned(name) {
            continue;
        }
        let created = written.contains(name) || !old.contains_key(name);
        let want = new_owner(new_owners, name);
        if !created && old_owners.get(name) == Some(&want) {
            continue;
        }
        let guest = quote(Path::new(name))?;
        writeln!(
            commands,
            "set_inode_field {guest} uid {}\nset_inode_field {guest} gid {}",
            want.uid, want.gid
        )?;
        if !created {
            repaired.push(name.clone());
        }
    }
    Ok(repaired)
}

#[allow(clippy::too_many_lines)] // One ordered command stream: removals, directories, contents, owners.
fn apply(
    tools: &MigrationTools,
    disk: &Path,
    source: &Path,
    old: &Inspection,
    new: &Inspection,
    control: &SetupControl,
) -> Result<Vec<String>> {
    let mut commands = String::new();
    let mut changed = Vec::new();
    let (old_owners, new_owners) = (&old.owners, &new.owners);
    let times: Vec<_> = new
        .times
        .iter()
        .filter(|(name, _)| {
            owned(name)
                && (old.entries.get(*name) != new.entries.get(*name) || needs_time(old, new, name))
        })
        .collect();
    let (old, new) = (&old.entries, &new.entries);
    // A path that changes between folder and file goes first, with the
    // folder's contents, and is then created like a new one.
    validate_types(old, new)?;
    let swapped: std::collections::BTreeSet<&String> = new
        .iter()
        .filter(|(name, entry)| swaps_directory(old, name, entry))
        .map(|(name, _)| name)
        .collect();
    let mut removed: Vec<_> = old
        .iter()
        .filter(|(name, _)| owned(name) && (!new.contains_key(*name) || swapped.contains(name)))
        .collect();
    removed.sort_by_key(|(name, _)| std::cmp::Reverse(name.matches('/').count()));
    for (name, entry) in removed {
        writeln!(
            commands,
            "{} {}",
            if *entry == Entry::Directory {
                "rmdir"
            } else {
                "rm"
            },
            quote(Path::new(name))?
        )?;
        changed.push(name.clone());
    }
    let directories: Vec<_> = new
        .iter()
        .filter(|(name, entry)| {
            **entry == Entry::Directory && (!owned(name) || old.get(*name) != Some(*entry))
        })
        .map(|(name, _)| name)
        .collect();
    let requests = directories
        .iter()
        .map(|name| Ok(format!("stat {}", quote(Path::new(name))?)))
        .collect::<Result<Vec<_>>>()?;
    let stats = inspect_batch(tools, disk, &requests, source, control)?;
    let directory_stats: BTreeMap<_, _> = directories.into_iter().zip(stats).collect();
    for (name, entry) in new {
        // Extraction creates scaffolding parents; only directory creation is
        // allowed there. It must never replace a pre-existing symlink/file.
        if !owned(name) && *entry != Entry::Directory {
            bail!("unowned runtime path {name}");
        }
        let guest = quote(Path::new(name))?;
        if matches!(entry, Entry::Directory) {
            if owned(name) && old.get(name) == Some(entry) {
                continue;
            }
            // Verify every scaffolding ancestor inside the image, rather than
            // trusting host directories produced by rdump.
            match debugfs::parse_stat(&directory_stats[name])? {
                Some(_) if swapped.contains(name) => writeln!(commands, "mkdir {guest}")?,
                Some(stat) if stat.kind != InodeKind::Directory => {
                    bail!("migration ancestor isn't a directory: {name}");
                }
                Some(_) => {}
                None => writeln!(commands, "mkdir {guest}")?,
            }
            continue;
        }
        if old.get(name) == Some(entry) {
            continue;
        }
        if !swapped.contains(name) {
            changed.push(name.clone());
            if old.contains_key(name) {
                writeln!(commands, "rm {guest}")?;
            }
        }
        match entry {
            Entry::File { mode, .. } => {
                // `write` creates the inode as the extracting user would,
                // so mode and owner are both set from the seed explicitly.
                let owner = new_owner(new_owners, name);
                writeln!(
                    commands,
                    "write {} {guest}\nset_inode_field {guest} mode 0{:o}\nset_inode_field {guest} uid {}\nset_inode_field {guest} gid {}",
                    quote(&payload(source, name))?,
                    0o100_000 | mode,
                    owner.uid,
                    owner.gid
                )?;
            }
            Entry::Symlink(target) => {
                writeln!(commands, "symlink {guest} {}", quote(target)?)?;
            }
            Entry::Directory => unreachable!(),
        }
    }
    changed.extend(repair_owners(
        &mut commands,
        old,
        new,
        old_owners,
        new_owners,
        &changed,
    )?);
    // `write` gives a file the current time.
    for (name, time) in times {
        writeln!(
            commands,
            "set_inode_field {} mtime @{time}",
            quote(Path::new(name))?
        )?;
    }
    apply_commands(tools, disk, source, &commands, control)?;
    // debugfs can report individual failures with exit zero. In-image
    // comparison below checks every file, link and deletion, not exit alone.
    Ok(changed)
}

/// Each batch starts debugfs, which reads the whole disk's group table first.
const WRITE_BATCH_BYTES: usize = 256 * 1024;

fn apply_commands(
    tools: &MigrationTools,
    disk: &Path,
    source: &Path,
    commands: &str,
    control: &SetupControl,
) -> Result<()> {
    #[cfg(test)]
    if control.injects_interruptions() && !disk.to_string_lossy().starts_with("portwyn-overlay-v1:")
    {
        // Exercise interruption after each debugfs mutation, including the gap
        // between unlink/write and every inode-field write.
        for command in commands.split_inclusive('\n') {
            write_batch(tools, disk, source, command, control)?;
        }
        return Ok(());
    }
    control.phase(
        if disk.to_string_lossy().starts_with("portwyn-overlay-v1:") {
            "Preparing changes"
        } else {
            "Installing the update"
        },
        commands.lines().count() as u64,
        false,
    );
    let mut completed = 0;
    let mut pending = String::new();
    for command in commands.split_inclusive('\n') {
        if pending.len() + command.len() > WRITE_BATCH_BYTES {
            write_batch(tools, disk, source, &pending, control)?;
            completed += pending.lines().count() as u64;
            control.advance(completed);
            pending.clear();
        }
        pending.push_str(command);
    }
    if !pending.is_empty() {
        write_batch(tools, disk, source, &pending, control)?;
        completed += pending.lines().count() as u64;
        control.advance(completed);
    }
    Ok(())
}

fn write_batch(
    tools: &MigrationTools,
    disk: &Path,
    work: &Path,
    text: &str,
    control: &SetupControl,
) -> Result<()> {
    let mut batch = NamedTempFile::new_in(work)?;
    batch.write_all(text.as_bytes())?;
    batch.flush()?;
    let output = control.run(
        parser_command(&tools.debugfs)
            .args(["-w", "-f"])
            .arg(batch.path())
            .arg(disk),
        None,
    )?;
    if !output.status.success() {
        bail!("runtime update failed");
    }
    control.checkpoint("runtime write batch completed")?;
    Ok(())
}

/// Refresh the selected Runtime-4 disk in place using validated native tools.
///
/// # Errors
/// Before intent publication, failure leaves disk contents unchanged. After
/// publication, failure leaves quarantine and a durable re-apply journal.
/// The runtime selection changes only after filesystem/file verification.
pub fn migrate_4_to_5(
    disks: &DiskStore,
    archive: &Path,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<PreparedDisk> {
    migrate_4_to_5_with_seed(disks, archive, tools, control, None)
}

pub(crate) fn migrate_4_to_5_with_seed(
    disks: &DiskStore,
    archive: &Path,
    tools: &MigrationTools,
    control: &SetupControl,
    expected_seed: Option<&str>,
) -> Result<PreparedDisk> {
    update_runtime5(disks, archive, tools, control, expected_seed, None)
}

/// Refresh Runtime 5 from a verified seed on the same selected disk.
/// The expected hash comes from the installed package's verified manifest.
///
/// # Errors
/// Rejects changed seeds, live disks and unrelated quarantine. An interrupted
/// update resumes from its saved payload before checking the requested seed.
pub fn refresh_5(
    disks: &DiskStore,
    archive: &Path,
    expected_seed_sha256: &str,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<PreparedDisk> {
    refresh_5_indexed(disks, archive, expected_seed_sha256, None, tools, control)
}

/// [`refresh_5`] with the seed's file index, when the app ships one.
///
/// With an index for exactly this seed the update never unpacks the image:
/// it compares the installed runtime with the index and copies only the
/// changed files out of the compressed seed. Without one, or if anything
/// about it fails to verify before the disk is written, the seed is unpacked
/// as before.
///
/// # Errors
/// As [`refresh_5`].
pub fn refresh_5_indexed(
    disks: &DiskStore,
    archive: &Path,
    expected_seed_sha256: &str,
    seed_index: Option<&Path>,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<PreparedDisk> {
    resume_pending_update(disks, tools, control)?;
    if disks.recorded_runtime_version()?.as_deref() != Some("5") {
        bail!("runtime refresh requires a recorded Runtime-5 machine");
    }
    control.check_cancelled()?;
    if disks.recorded_seed_sha256()?.as_deref() == Some(expected_seed_sha256) {
        let disk = disks.default_disk_path();
        let lease = DiskSession::acquire(&disk, DiskAccess::ReadOnly)?;
        if lease.reuse_state()? != DiskReuseState::Reusable {
            bail!(crate::player_message::tell(
                "Portwyn’s disk needs repair before it can start. Choose Check Disk or Recover."
            ));
        }
        let stage = journal_dir(disks);
        if stage.try_exists()? {
            if has_pending_update(disks) {
                bail!("runtime update intent changed during preparation");
            }
            let metadata = fs::symlink_metadata(&stage)?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                bail!("unsafe runtime staging directory");
            }
            crate::storage_retention::abandoned_update(&stage)?;
            fs::File::open(stage.parent().context("staging has no parent")?)?.sync_all()?;
        }
        if runtime_files_current(disks, expected_seed_sha256) {
            return Ok(PreparedDisk::Existing(disks.default_disk_path()));
        }
        // Same seed, but the disk was last refreshed by an app that owned
        // fewer paths (or recorded none): bring those paths up to date too.
        drop(lease);
        control
            .log("Runtime files predate this app's update rules; checking them against the seed");
    }
    update_runtime5(
        disks,
        archive,
        tools,
        control,
        Some(expected_seed_sha256),
        seed_index,
    )
}

/// True while a durable update must finish before the machine may boot.
#[must_use]
pub fn has_pending_update(disks: &DiskStore) -> bool {
    // A broken symlink, unreadable entry or symlinked stage is ambiguous,
    // never evidence that an interrupted update has finished.
    let stage = journal_dir(disks);
    if crate::storage_retention::real_path(&stage).is_err() {
        return true;
    }
    !matches!(fs::symlink_metadata(stage.join("intent.json")), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn journal_dir(disks: &DiskStore) -> PathBuf {
    disks
        .default_machine_record_path()
        .with_file_name("runtime-update")
}

// Fixed limits make the storage estimate a maximum rather than a guess based
// on APFS clone sharing. Inspection rejects oversized runtime payloads.
const MAX_PAYLOAD_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Staging charge for every inode, whatever its size.
const ENTRY_OVERHEAD_BYTES: u64 = 16 * 1024;
/// The most inodes one walk can stage within [`MAX_PAYLOAD_BYTES`].
#[allow(clippy::cast_possible_truncation)] // 524 288 fits every usize Portwyn targets.
const MAX_ENTRIES: usize = (MAX_PAYLOAD_BYTES / ENTRY_OVERHEAD_BYTES) as usize;

enum UpdateLease {
    New(DiskSession),
    Resume(DiskRecoverySession),
}

impl UpdateLease {
    fn child_lease(&self) -> Result<portwyn_disk_lease::ChildLeaseInheritance> {
        match self {
            Self::New(lease) => lease.prepare_child_inheritance(),
            Self::Resume(lease) => lease.prepare_child_inheritance(),
        }
    }
    fn validate(&self) -> Result<()> {
        match self {
            Self::New(lease) => lease.validate_identity(),
            Self::Resume(lease) => lease.verify_identity_and_quarantine(),
        }
    }

    fn activate(&mut self) -> Result<()> {
        match self {
            Self::New(lease) => lease.activate_mutable(),
            Self::Resume(lease) => lease.verify_identity_and_quarantine(),
        }
    }

    fn finish(self, finalize: impl FnOnce() -> Result<()>) -> Result<()> {
        match self {
            Self::New(lease) => lease.finish_clean_with(finalize),
            Self::Resume(lease) => lease.complete_verified_recovery(finalize),
        }
    }
}

/// Resume the saved payload even when a newer package has since been installed.
/// No package or old runtime can be pruned until this returns successfully.
///
/// # Errors
/// A changed disk identity, damaged intent/payload or failed verification leaves
/// the disk unavailable. Filesystem repair is limited to a previously armed intent.
pub fn resume_pending_update(
    disks: &DiskStore,
    tools: &MigrationTools,
    control: &SetupControl,
) -> Result<()> {
    if !has_pending_update(disks) {
        return Ok(());
    }
    let stage = journal_dir(disks);
    control.checkpoint("begin runtime preparation")?;
    for (path, directory) in [
        (&stage, true),
        (&stage.join("new"), true),
        (&stage.join("intent.json"), false),
    ] {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink()
            || metadata.is_dir() != directory
            || (!directory && !metadata.is_file())
        {
            bail!("unsafe interrupted update path");
        }
    }
    if fs::metadata(stage.join("intent.json"))?.len() > 64 * 1024 * 1024 {
        bail!("update intent exceeds its size limit");
    }
    let intent: UpdateIntent =
        serde_json::from_slice(&fs::read(stage.join("intent.json"))?).map_err(damaged_update)?;
    let disk = disks.default_disk_path();
    let metadata = fs::symlink_metadata(&disk)?;
    if !matches!(intent.format_version, 1 | 2)
        || intent.disk != disk
        || metadata.ino() != intent.inode
        || metadata.file_type().is_symlink()
    {
        bail!("interrupted update belongs to a different disk; refusing to write");
    }
    // st_dev is mount-specific and may change across a host reboot. Keep it in
    // the record for diagnostics, but persist the APFS file identity by path
    // and inode. The newly acquired lease pins current device/inode for this
    // maintenance session.
    let lease = if disk_reuse_state(&disk)? == DiskReuseState::Quarantined {
        UpdateLease::Resume(DiskRecoverySession::acquire(&disk)?)
    } else {
        UpdateLease::New(DiskSession::acquire(&disk, DiskAccess::Writable)?)
    };
    let _child_lease = control.bind_disk_lease(lease.child_lease()?)?;
    complete_update(disks, tools, control, &intent, lease, true)
}

// One transaction owns the exclusive disk lease from inspection to publication.
#[allow(clippy::too_many_lines)]
/// The runtime contents an index records, as an inspection of its seed would
/// report them.
///
/// # Errors
/// Rejects a path outside the update's owned roots and their ancestors, an
/// unsafe symlink target or an out-of-range mode, so an index can never make
/// an update touch more than an inspection of the seed could.
fn indexed_inspection(index: &crate::seed_index::SeedIndex) -> Result<Inspection> {
    let ancestors: std::collections::BTreeSet<_> = ROOTS
        .iter()
        .flat_map(|root| Path::new(root).ancestors().skip(1))
        .filter(|path| *path != Path::new("/"))
        .collect();
    let mut output = Inspection::default();
    for entry in &index.entries {
        let entry_path = Path::new(&entry.path);
        quote(entry_path)?;
        let entry_kind = match entry.kind.as_str() {
            "d" => Entry::Directory,
            "l" => Entry::Symlink(PathBuf::from(debugfs::link_target(
                entry
                    .target
                    .as_deref()
                    .context("runtime seed index symlink has no target")?
                    .as_bytes(),
            )?)),
            _ => Entry::File {
                sha256: entry
                    .sha256
                    .clone()
                    .context("runtime seed index file has no hash")?,
                mode: entry
                    .mode
                    .filter(|mode| *mode <= debugfs::MAX_MODE)
                    .context("runtime seed index file mode is invalid")?,
            },
        };
        let scaffolding = entry_kind == Entry::Directory && ancestors.contains(entry_path);
        if !(owned(&entry.path) || scaffolding) {
            bail!(
                "runtime seed index names a path outside the runtime: {}",
                entry.path
            );
        }
        output.owners.insert(
            entry.path.clone(),
            Owner {
                uid: entry.uid,
                gid: entry.gid,
            },
        );
        if let Some(time) = entry.mtime {
            output.times.insert(entry.path.clone(), time);
        }
        output.entries.insert(entry.path.clone(), entry_kind);
    }
    Ok(output)
}

/// An index lists only the paths its maker owned, and an update removes
/// owned paths an index doesn't list. Use one only if it was made for exactly
/// this app's paths.
fn check_index_policy(index: &crate::seed_index::SeedIndex) -> Result<()> {
    if index.ownership_policy.as_deref() != Some(ownership_policy().as_str()) {
        bail!("the seed index was made for other runtime paths");
    }
    Ok(())
}

/// The update's contents from the seed index, with the files that differ from
/// the installed runtime copied out of the compressed seed into `tree`.
#[allow(clippy::too_many_arguments)] // One call site; each argument is a distinct verified input.
fn replacement_from_index(
    archive: &Path,
    index: &Path,
    seed_archive_sha256: &str,
    old: &Inspection,
    tree: &Path,
    disk: &Path,
    backup_size: u64,
    control: &SetupControl,
) -> Result<Inspection> {
    control.phase("Reading the update", 0, false);
    let index = crate::seed_index::load(index, seed_archive_sha256)?;
    check_index_policy(&index)?;
    let replacement = indexed_inspection(&index)?;
    let changed: Vec<_> = index
        .entries
        .iter()
        .filter(|entry| {
            entry.kind == "f"
                && old.entries.get(&entry.path) != replacement.entries.get(&entry.path)
        })
        .collect();
    let mut bytes = 0_u64;
    for entry in &changed {
        bytes = bytes
            .checked_add(entry.size.unwrap_or(0))
            .and_then(|n| n.checked_add(ENTRY_OVERHEAD_BYTES))
            .context("runtime size overflow")?;
    }
    if bytes > MAX_PAYLOAD_BYTES {
        bail!("runtime files exceed the 8 GiB staging limit; no update can start");
    }
    crate::storage_capacity::require_available_bytes(
        disk,
        bytes
            .saturating_add(backup_size)
            .saturating_add(STAGING_FLOOR_BYTES),
        "update Portwyn",
    )?;
    fs::create_dir_all(tree)?;
    let wanted: Vec<_> = changed
        .iter()
        .map(|entry| (payload(tree, &entry.path), *entry))
        .collect();
    crate::seed_index::extract(archive, &index, &wanted, control)?;
    for (path, entry) in &wanted {
        if Some(digest(path, control)?) != entry.sha256 {
            bail!(
                "a file read from the seed doesn't match its index: {}",
                entry.path
            );
        }
    }
    control.log(&format!(
        "Update read from the compressed seed without unpacking it: {} changed files, {bytes} bytes staged",
        wanted.len()
    ));
    Ok(replacement)
}

/// A file's size and its `[file block, image block, blocks]` runs.
type FileMap = (u64, Vec<[u64; 3]>);

/// Each regular file's size and extent map, checked against the hash the
/// filesystem reader gave for it.
fn extent_maps<'a>(
    tools: &MigrationTools,
    image: &Path,
    handle: &fs::File,
    (block_bytes, image_bytes): (u64, u64),
    inspection: &'a Inspection,
    work: &Path,
    control: &SetupControl,
) -> Result<BTreeMap<&'a String, FileMap>> {
    let files: Vec<&String> = inspection
        .entries
        .iter()
        .filter(|(_, entry)| matches!(entry, Entry::File { .. }))
        .map(|(name, _)| name)
        .collect();
    let mut maps: BTreeMap<&String, FileMap> = BTreeMap::new();
    for group in files.chunks(DUMP_GROUP) {
        let requests = group
            .iter()
            .map(|name| Ok(format!("stat {}", quote(Path::new(name))?)))
            .collect::<Result<Vec<_>>>()?;
        for (name, reply) in group
            .iter()
            .zip(inspect_batch(tools, image, &requests, work, control)?)
        {
            let stat = debugfs::parse_stat(&reply)?
                .with_context(|| format!("missing runtime inode {name}"))?;
            if stat.kind != InodeKind::Regular {
                bail!("runtime inode changed type during indexing: {name}");
            }
            let extents: Vec<[u64; 3]> = debugfs::parse_extents(&reply)
                .with_context(|| format!("no extent map for {name}"))?
                .into_iter()
                .map(|extent| [extent.logical, extent.physical, extent.blocks])
                .collect();
            let through_map = crate::seed_index::hash_through_extents(
                handle,
                block_bytes,
                stat.size,
                &extents,
                image_bytes,
            )
            .with_context(|| format!("extent map of {name}"))?;
            let Some(Entry::File { sha256, .. }) = inspection.entries.get(*name) else {
                bail!("runtime inode changed type during indexing: {name}");
            };
            if &through_map != sha256 {
                bail!("extent map of {name} doesn't give the bytes the filesystem reader gives");
            }
            maps.insert(*name, (stat.size, extents));
        }
    }
    Ok(maps)
}

/// Write the file index for a sealed seed image; see [`crate::seed_index`].
///
/// The image is inspected exactly as an update inspects a seed, so the index
/// records what that inspection would report. Each file is then read a second
/// time through its extent map from the raw image, and the two hashes must
/// agree: the hash the index carries comes from the filesystem reader, never
/// from the map it is later used to check.
///
/// Returns the number of entries, and how many files were then copied out
/// of the compressed archive and verified.
///
/// # Errors
/// Fails if the image cannot be inspected, a file has no plain extent map, or
/// the two reads of any file differ.
pub fn write_seed_index(
    tools: &MigrationTools,
    image: &Path,
    seed_archive: &Path,
    output: &Path,
    control: &SetupControl,
) -> Result<(usize, usize)> {
    use std::os::unix::fs::FileExt;
    let directory = output.parent().context("seed index has no directory")?;
    let work = tempfile::tempdir_in(directory)?;
    let inspection = inspect(
        tools,
        image,
        &work.path().join("tree"),
        control,
        Keep::HashesOnly,
    )?;
    check_seed_coverage(tools, image, &inspection, work.path(), control)?;
    let handle = fs::File::open(image)?;
    let image_bytes = handle.metadata()?.len();
    let mut superblock = [0_u8; 64];
    handle.read_exact_at(&mut superblock, 1024)?;
    let log_block = u32::from_le_bytes([
        superblock[24],
        superblock[25],
        superblock[26],
        superblock[27],
    ]);
    if superblock[56..58] != [0x53, 0xef] || log_block > 6 {
        bail!("seed image is not an ext4 filesystem");
    }
    let block_bytes = 1024_u64 << log_block;
    let mut maps = extent_maps(
        tools,
        image,
        &handle,
        (block_bytes, image_bytes),
        &inspection,
        work.path(),
        control,
    )?;
    let mut entries = Vec::with_capacity(inspection.entries.len());
    for (name, entry) in &inspection.entries {
        let owner = inspection
            .owners
            .get(name)
            .with_context(|| format!("no owner recorded for {name}"))?;
        let mut record = crate::seed_index::IndexEntry {
            path: name.clone(),
            uid: owner.uid,
            gid: owner.gid,
            kind: "d".into(),
            target: None,
            mode: None,
            size: None,
            sha256: None,
            mtime: None,
            extents: Vec::new(),
        };
        match entry {
            Entry::Directory => {}
            Entry::Symlink(target) => {
                record.kind = "l".into();
                record.target = Some(target.to_string_lossy().into_owned());
            }
            Entry::File { sha256, mode } => {
                let (size, extents) = maps.remove(name).context("file has no extent map")?;
                record.kind = "f".into();
                record.mode = Some(*mode);
                record.size = Some(size);
                record.sha256 = Some(sha256.clone());
                record.mtime = inspection.times.get(name).copied();
                record.extents = extents;
            }
        }
        entries.push(record);
    }
    let seed_archive_sha256 = digest(seed_archive, control)?;
    let index = crate::seed_index::SeedIndex {
        format_version: crate::seed_index::FORMAT_VERSION,
        seed_archive_sha256: seed_archive_sha256.clone(),
        image_bytes,
        block_bytes,
        ownership_policy: Some(ownership_policy()),
        entries,
    };
    index.validate(&seed_archive_sha256)?;
    // What an update will derive from this index must be what the inspection saw.
    let derived = indexed_inspection(&index)?;
    if derived.entries != inspection.entries
        || derived.owners != inspection.owners
        || derived.times != inspection.times
    {
        bail!("seed index doesn't reproduce the seed's inspection");
    }
    let checked = verify_extraction(seed_archive, &index, work.path(), control)?;
    crate::seed_index::store(&index, output)?;
    Ok((index.entries.len(), checked))
}

/// Fail the build when the seed holds something a refresh would miss or could
/// not reproduce on an existing disk.
fn check_seed_coverage(
    tools: &MigrationTools,
    image: &Path,
    inspection: &Inspection,
    work: &Path,
    control: &SetupControl,
) -> Result<()> {
    let listing = inspect_batch(tools, image, &["ls -p \"/\"".to_owned()], work, control)?;
    for entry in debugfs::parse_listing(&listing[0])? {
        let path = debugfs::child_path("", &entry.name)?;
        if !owned(&path) && !DISK_TOP_LEVEL.contains(&path.as_str()) {
            bail!("{path} is new in the seed: add it to ROOTS or DISK_TOP_LEVEL");
        }
    }
    for (path, owner) in &inspection.owners {
        if owned(path) && (owner.uid, owner.gid) != (0, 0) {
            check_seed_owner(path, *owner)?;
        }
    }
    Ok(())
}

fn check_seed_owner(path: &str, owner: Owner) -> Result<()> {
    if !SEED_OWNERS.contains(&(owner.uid, owner.gid)) {
        bail!(
            "{path} belongs to {}:{}, which older disks may not have",
            owner.uid,
            owner.gid
        );
    }
    Ok(())
}

/// Prove on this seed what an update will do with its index: copy a spread of
/// files (every 37th, and every file with a hole, up to 512 MiB) out of the
/// compressed archive and compare each with its recorded hash. This reads the
/// real archive framing, so a seed packed in a way the app cannot stream
/// fails the build instead of an update.
fn verify_extraction(
    seed_archive: &Path,
    index: &crate::seed_index::SeedIndex,
    work: &Path,
    control: &SetupControl,
) -> Result<usize> {
    let tree = work.join("extraction-check");
    fs::create_dir_all(&tree)?;
    let mut budget = 512_u64 * 1024 * 1024;
    let mut wanted = Vec::new();
    for (number, entry) in index
        .entries
        .iter()
        .filter(|entry| entry.kind == "f")
        .enumerate()
    {
        let size = entry.size.unwrap_or(0);
        let mut next = 0_u64;
        let holes = entry.extents.iter().any(|[logical, _, blocks]| {
            let gap = *logical != next;
            next = logical + blocks;
            gap
        });
        if (number % 37 == 0 || holes) && size <= budget {
            budget -= size;
            wanted.push((payload(&tree, &entry.path), entry));
        }
    }
    crate::seed_index::extract(seed_archive, index, &wanted, control)?;
    for (path, entry) in &wanted {
        if Some(digest(path, control)?) != entry.sha256 {
            bail!(
                "{} read from the compressed seed doesn't match its index",
                entry.path
            );
        }
    }
    Ok(wanted.len())
}

#[allow(clippy::too_many_lines)] // One ordered preparation: each step's checkpoint depends on the one before.
fn update_runtime5(
    disks: &DiskStore,
    archive: &Path,
    tools: &MigrationTools,
    control: &SetupControl,
    refresh_seed: Option<&str>,
    seed_index: Option<&Path>,
) -> Result<PreparedDisk> {
    resume_pending_update(disks, tools, control)?;
    let source_version = disks
        .recorded_runtime_version()?
        .context("missing machine record")?;
    if source_version != "4" && source_version != "5" {
        bail!("runtime update requires a Runtime-4 or Runtime-5 machine");
    }
    for tool in [&tools.debugfs, &tools.e2fsck] {
        let metadata = fs::symlink_metadata(tool)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("invalid native migration tool");
        }
    }
    let original = disks.default_disk_path();
    let mut lease = DiskSession::acquire(&original, DiskAccess::Writable)?;
    let _child_lease = control.bind_disk_lease(lease.prepare_child_inheritance()?)?;
    let stage = journal_dir(disks);
    control.set_progress(SetupProgress::MigratingMachine {
        source: if source_version == "4" { 4 } else { 5 },
        target: 5,
    });
    let seed_archive_sha256 = hash_phase(archive, control, "Verifying the download")?;
    if refresh_seed.is_some_and(|hash| hash != seed_archive_sha256) {
        bail!(crate::runtime_store::RuntimeDamaged(archive.to_owned()));
    }
    control.phase("Checking your disk", 0, false);
    check(tools, &original, control)?;
    let seed_logical = crate::disk_store::guest_seed_logical_size(archive, control)?;
    // The seed unpacks with holes; stage what its filesystem holds.
    let seed_size =
        crate::disk_store::guest_seed_space_estimate(archive, seed_logical, &original, control)?;
    let backup_size = crate::machine_storage::new_backup_budget(disks, &original)?;
    // Each later extraction checks its own real size before writing, and
    // only the replacement payload is kept: the old runtime and the
    // verification passes keep hashes. A fixed payload bound would ask a
    // small Mac for far more space than an update needs. Without a seed
    // index the unpacked seed must also fit; with one the seed is never
    // unpacked, and the changed files are sized once they are known.
    let seed_requirement = seed_size
        .checked_add(backup_size)
        .and_then(|n| n.checked_add(STAGING_FLOOR_BYTES))
        .context("runtime update storage estimate overflow")?;
    crate::storage_capacity::require_available_bytes(
        &original,
        if seed_index.is_some() {
            backup_size.saturating_add(STAGING_FLOOR_BYTES)
        } else {
            seed_requirement
        },
        "update Portwyn",
    )?;
    // An interrupted preparation has no intent and has never written the disk.
    // Its fixed staging directory is safe to replace under the disk lease.
    if stage.try_exists()? {
        let metadata = fs::symlink_metadata(&stage)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            bail!("unsafe runtime staging directory");
        }
        crate::storage_retention::abandoned_update(&stage)?;
        if stage.try_exists()? {
            bail!("unknown update staging was preserved; inspect it before retrying");
        }
    }
    crate::private_storage::private_dir(&stage)?;
    fs::write(stage.join(".portwyn-update-staging"), b"1\n")?;
    let applied_seed = seed_archive_sha256.clone();
    // A refresh to the seed the disk already records, whose files all match
    // it, has nothing to write: no backup, journal or quarantine.
    let same_seed = source_version == "5"
        && refresh_seed.is_some()
        && disks.recorded_seed_sha256()?.as_deref() == Some(applied_seed.as_str());
    let preparation = (|| -> Result<Option<UpdateIntent>> {
        // Hash the installed runtime first, keeping no files; then keep only
        // the update's files that differ from it. Apply writes nothing else.
        control.phase("Reading installed files", 0, false);
        let old = inspect(
            tools,
            &original,
            &stage.join("old"),
            control,
            Keep::HashesOnly,
        )?;
        control.checkpoint("existing runtime inspected")?;
        crate::storage_retention::clear_inspection(&stage.join("old"))?;
        let indexed = match seed_index {
            Some(index) => match replacement_from_index(
                archive,
                index,
                &seed_archive_sha256,
                &old,
                &stage.join("new"),
                &original,
                backup_size,
                control,
            ) {
                Ok(replacement) => Some(replacement),
                Err(error) => {
                    control.check_cancelled()?;
                    // Nothing but staging was written. Unpack the seed instead.
                    control.log(&format!("Seed index not used: {error:#}"));
                    if stage.join("new").try_exists()? {
                        fs::remove_dir_all(stage.join("new"))?;
                    }
                    None
                }
            },
            None => None,
        };
        let replacement = if let Some(replacement) = indexed {
            replacement
        } else {
            crate::storage_capacity::require_available_bytes(
                &original,
                seed_requirement,
                "update Portwyn",
            )?;
            let seed_store = DiskStore::new(stage.join("seed"))?;
            let seed = match seed_store.prepare_default_disk_with_control(archive, "5", control)? {
                PreparedDisk::Created(path) | PreparedDisk::Existing(path) => path,
            };
            control.phase("Checking the update", 0, false);
            check(tools, &seed, control)?;
            control.phase("Reading the update", 0, false);
            let replacement = inspect(
                tools,
                &seed,
                &stage.join("new"),
                control,
                Keep::ChangedFrom(&old.entries),
            )?;
            crate::storage_retention::clear_seed(&stage.join("seed"))?;
            replacement
        };
        control.checkpoint("replacement payload extracted")?;
        if !replacement
            .entries
            .contains_key("/usr/sbin/portwyn-runtime-init")
            || !replacement.entries.contains_key("/opt/portwyn/zink")
        {
            bail!("Runtime-5 seed lacks required runtime update content");
        }
        // Fail unsafe paths/type transitions before publishing intent or writing.
        validate_types(&old.entries, &replacement.entries)?;
        if same_seed
            && old.entries == replacement.entries
            && old.owners == replacement.owners
            && !replacement
                .times
                .keys()
                .any(|name| needs_time(&old, &replacement, name))
        {
            return Ok(None);
        }
        for entry in fs::read_dir(stage.join("new"))? {
            fs::File::open(entry?.path())?.sync_all()?;
        }
        fs::File::open(stage.join("new"))?.sync_all()?;
        control.checkpoint("replacement payload synced")?;
        let metadata = fs::metadata(&original)?;
        control.phase("Preparing changes", 0, false);
        let writes = stage.join("writes.blocks");
        crate::metadata_undo::create_overlay(&writes, metadata.len())?;
        let overlay = crate::metadata_undo::overlay_device(&writes, &original)?;
        apply(
            tools,
            &overlay,
            &stage.join("new"),
            &old,
            &replacement,
            control,
        )?;
        control.checkpoint("runtime block writes staged")?;
        control.phase("Checking prepared changes", 0, false);
        let verified = inspect(
            tools,
            &overlay,
            &stage.join("verified"),
            control,
            Keep::HashesOnly,
        )?;
        verify_replacement(&replacement.entries, &verified.entries)?;
        verify_owners(&replacement.owners, &verified.owners)?;
        crate::storage_retention::clear_inspection(&stage.join("verified"))?;
        control.checkpoint("staged block payload verified")?;
        control.phase("Saving a recovery point", 0, false);
        let preimage = stage.join("before.blocks");
        let changed_bytes =
            crate::metadata_undo::seal_blocks(&writes, &preimage, &original, control)?;
        crate::storage_capacity::require_available_bytes(
            &original,
            changed_bytes + backup_size + STAGING_FLOOR_BYTES,
            "finish updating Portwyn",
        )?;
        control.log(&format!("Update write set: {changed_bytes} bytes; before-images: {} bytes; staged writes: {} bytes", fs::metadata(&preimage)?.len(), fs::metadata(&writes)?.len()));
        control.checkpoint("update block journals synced")?;
        let metadata_sha256 = digest(&preimage, control)?;
        let writes_sha256 = Some(digest(&writes, control)?);
        let intent = UpdateIntent {
            format_version: 2,
            disk: original.clone(),
            device: metadata.dev(),
            inode: metadata.ino(),
            seed_archive_sha256,
            metadata_sha256,
            writes_sha256,
            zero_metadata: Vec::new(),
            original: old.entries,
            replacement: replacement.entries,
            original_owners: old.owners,
            replacement_owners: replacement.owners,
        };
        crate::machine_storage::ensure_update_backup(
            disks,
            &original,
            refresh_record(disks)
                .is_none_or(|record| record.ownership_policy != ownership_policy()),
            lease.prepare_child_inheritance()?,
        )?;
        control.checkpoint("optional backup prepared")?;
        // Quarantine is durable before intent publication. No VMM can boot
        // between a crash and resume and make the metadata snapshot stale.
        lease.activate_mutable()?;
        control.checkpoint("quarantine armed before intent")?;
        write_json(&stage.join("intent.json"), &intent)?;
        control.checkpoint("update intent published")?;
        Ok(Some(intent))
    })();
    let intent = match preparation {
        Ok(Some(intent)) => intent,
        Ok(None) => {
            crate::storage_retention::abandoned_update(&stage)?;
            lease.finish_clean()?;
            control.log("Runtime files already match the update");
            note_runtime_files(disks, &applied_seed, control);
            return Ok(PreparedDisk::Existing(original));
        }
        Err(error) => {
            if !has_pending_update(disks) {
                // Only host staging/marker writes occurred; the disk itself
                // hasn't been opened by a writer and is still the checked old runtime.
                crate::storage_retention::abandoned_update(&stage)?;
                lease.finish_clean()?;
            }
            return Err(error);
        }
    };
    complete_update(
        disks,
        tools,
        control,
        &intent,
        UpdateLease::New(lease),
        false,
    )?;
    note_runtime_files(disks, &applied_seed, control);
    Ok(PreparedDisk::Existing(original))
}

/// The update itself succeeded; a record that can't be written only means
/// the next start checks the files again.
fn note_runtime_files(disks: &DiskStore, seed_sha256: &str, control: &SetupControl) {
    if let Err(error) = record_runtime_files(disks, seed_sha256) {
        control.log(&format!(
            "Couldn't record the runtime file check: {error:#}"
        ));
    }
}

fn validate_types(old: &BTreeMap<String, Entry>, new: &BTreeMap<String, Entry>) -> Result<()> {
    for (name, entry) in new {
        if !owned(name) && *entry != Entry::Directory {
            bail!("unowned runtime path {name}");
        }
        quote(Path::new(name))?;
        if !owned(name) && swaps_directory(old, name, entry) {
            bail!("runtime inode type changed at {name}; migration requires inspection");
        }
    }
    // Never remove a folder that may hold the disk's own files.
    for (name, entry) in old {
        if *entry == Entry::Directory
            && owned(name)
            && new.get(name) != Some(entry)
            && NOT_REFRESHED.iter().any(|kept| within(kept, name))
        {
            bail!("the update has no folder {name}, which holds files it must keep");
        }
    }
    Ok(())
}

fn verify_replacement(
    replacement: &BTreeMap<String, Entry>,
    verified: &BTreeMap<String, Entry>,
) -> Result<()> {
    if replacement
        .iter()
        .any(|(name, entry)| verified.get(name) != Some(entry))
        || verified
            .keys()
            .any(|name| owned(name) && !replacement.contains_key(name))
    {
        bail!("installed runtime files differ from the saved update payload");
    }
    Ok(())
}

/// Every owned path must end up with the seed's owner. Scaffolding outside
/// the ownership policy belongs to the player's disk and isn't compared.
fn verify_owners(
    replacement: &BTreeMap<String, Owner>,
    verified: &BTreeMap<String, Owner>,
) -> Result<()> {
    if replacement.is_empty() {
        return Ok(());
    }
    if let Some((name, owner)) = replacement
        .iter()
        .filter(|(name, _)| owned(name))
        .find(|(name, owner)| verified.get(*name) != Some(*owner))
    {
        bail!(
            "installed runtime ownership differs at {name}: expected {}:{}, found {}",
            owner.uid,
            owner.gid,
            verified.get(name).map_or_else(
                || "nothing".to_owned(),
                |have| format!("{}:{}", have.uid, have.gid)
            )
        );
    }
    Ok(())
}

/// Trying again can't help. The saved files stay: they may be the only copy.
fn damaged_update(detail: impl std::fmt::Display) -> anyhow::Error {
    crate::player_message::tell(
        "Portwyn’s last update didn’t finish, and its saved files are damaged. Choose Help → Report a Problem… for help.",
    )
    .context(format!("damaged update files: {detail}"))
}

fn verify_saved(path: &Path, sha256: Option<&str>, control: &SetupControl) -> Result<()> {
    if sha256 != Some(digest(path, control)?.as_str()) {
        return Err(damaged_update(path.display()));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn complete_update(
    disks: &DiskStore,
    tools: &MigrationTools,
    control: &SetupControl,
    intent: &UpdateIntent,
    mut lease: UpdateLease,
    restore_metadata: bool,
) -> Result<()> {
    let stage = journal_dir(disks);
    let disk = &intent.disk;
    lease.validate()?;
    let blocks = intent.format_version == 2;
    let preimage = stage.join(if blocks {
        "before.blocks"
    } else {
        "metadata.qcow2"
    });
    let writes = stage.join("writes.blocks");
    for path in std::iter::once(&preimage).chain(blocks.then_some(&writes)) {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("unsafe interrupted update block journal");
        }
    }
    verify_saved(&preimage, Some(&intent.metadata_sha256), control)?;
    let changed_bytes = if blocks {
        verify_saved(&writes, intent.writes_sha256.as_deref(), control)?;
        crate::metadata_undo::validate_block_pair(&preimage, &writes, fs::metadata(disk)?.len())?
    } else {
        crate::metadata_undo::validate(&preimage, fs::metadata(disk)?.len())?;
        crate::metadata_undo::LEGACY_LIMIT
    };
    // Check all saved files before any write, including on restart. This
    // compares only runtime bytes, never the complete machine disk.
    for (name, entry) in &intent.replacement {
        if !owned(name) && *entry != Entry::Directory {
            bail!("unowned journal path");
        }
        quote(Path::new(name))?;
        // Only changed files were saved; unchanged ones are never rewritten.
        if intent.original.get(name) == Some(entry) {
            continue;
        }
        if let Entry::File { sha256, .. } = entry {
            verify_saved(&payload(&stage.join("new"), name), Some(sha256), control)?;
        }
    }
    crate::storage_capacity::require_available_bytes(
        disk,
        changed_bytes + STAGING_FLOOR_BYTES,
        "finish the interrupted update",
    )?;
    control.checkpoint("saved payload checked")?;
    lease.activate()?;
    control.checkpoint("disk mutation armed")?;
    if restore_metadata {
        control.phase("Undoing an interrupted update", 0, false);
        if blocks {
            crate::metadata_undo::replay_blocks(&preimage, disk, control)?;
        } else {
            crate::metadata_undo::restore(&preimage, disk, &intent.zero_metadata, control)?;
        }
    }
    if restore_metadata {
        check(tools, disk, control)?;
    }
    control.checkpoint("resume filesystem checked")?;
    for name in ["current", "verified"] {
        let path = stage.join(name);
        if path.try_exists()? {
            crate::storage_retention::clear_inspection(&path)?;
        }
    }
    // Old runtime contents may already have been overwritten. Their saved
    // manifest, together with restored directory/allocator metadata, decides
    // replacements. Unchanged files were never freed or overwritten.
    validate_types(&intent.original, &intent.replacement)?;
    control.checkpoint("current runtime inspected")?;
    if blocks {
        control.phase("Installing the update", changed_bytes, true);
        crate::metadata_undo::replay_blocks(&writes, disk, control)?;
        control.advance(changed_bytes);
    } else {
        apply(
            tools,
            disk,
            &stage.join("new"),
            &Inspection {
                entries: intent.original.clone(),
                owners: intent.original_owners.clone(),
                times: BTreeMap::new(),
            },
            &Inspection {
                entries: intent.replacement.clone(),
                owners: intent.replacement_owners.clone(),
                times: BTreeMap::new(),
            },
            control,
        )?;
    }
    fs::File::open(disk)?.sync_all()?;
    control.checkpoint("runtime writes synced")?;
    control.phase("Checking the updated disk", 0, false);
    check(tools, disk, control)?;
    control.checkpoint("updated filesystem checked")?;
    control.phase("Verifying installed files", 0, false);
    let verified = inspect(
        tools,
        disk,
        &stage.join("verified"),
        control,
        Keep::HashesOnly,
    )?;
    // The staged result already passed the full comparison. An older app may
    // have started this update, so paths only this one refreshes aren't extra.
    verify_replacement(
        &intent.replacement,
        &verified
            .entries
            .into_iter()
            .filter(|(name, _)| {
                intent.replacement.contains_key(name) || intent.original.contains_key(name)
            })
            .collect(),
    )?;
    verify_owners(&intent.replacement_owners, &verified.owners)?;
    lease.validate()?;
    control.checkpoint("installed payload verified")?;
    control.phase("Finishing up", 1, false);
    disks.record_in_place_runtime5(disk, &intent.seed_archive_sha256)?;
    control.checkpoint("machine metadata published")?;
    // Remove intent before making the disk bootable. A crash during final
    // cleanup leaves a fully checked updated disk quarantined for Check Disk,
    // never a stale metadata preimage beside a disk that could have been booted.
    lease.finish(|| {
        fs::remove_file(stage.join("intent.json"))?;
        fs::File::open(&stage)?.sync_all()?;
        crate::storage_retention::abandoned_update(&stage)?;
        fs::File::open(disk.parent().context("disk has no parent")?)?.sync_all()?;
        Ok(())
    })?;
    control.checkpoint("update committed")?;
    control.advance(1);
    control.log("Runtime update completed in place");
    Ok(())
}

pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("record has no directory")?;
    let file = NamedTempFile::new_in(parent)?;
    crate::private_storage::write_pretty_json(file.as_file(), value)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn runtime_dump_prefix_keeps_the_reserve_and_original_batch_cap() {
        let floor = STAGING_FLOOR_BYTES;
        let files: Vec<_> = (0..DUMP_GROUP + 10)
            .map(|i| (format!("/usr/file-{i}"), 0o644, 10))
            .collect();
        assert_eq!(
            dump_prefix(&files, floor + 10000).unwrap(),
            (DUMP_GROUP, 2560)
        );
        assert_eq!(dump_prefix(&files, floor + 95).unwrap(), (9, 90));
        assert_eq!(dump_prefix(&files, floor + 10).unwrap(), (1, 10));
        assert_eq!(dump_prefix(&files, floor + 9).unwrap(), (0, 0));
        assert_eq!(dump_prefix(&files, floor - 1).unwrap(), (0, 0));
        let zeros = vec![
            ("/usr/empty".into(), 0o644, 0),
            ("/usr/big".into(), 0o644, 1),
        ];
        assert_eq!(dump_prefix(&zeros, floor).unwrap(), (1, 0));
        assert_eq!(dump_prefix(&zeros, floor - 1).unwrap(), (0, 0));
        let impossible = vec![
            ("/usr/big".into(), 0o644, u64::MAX - floor),
            ("/usr/overflow".into(), 0o644, floor + 1),
        ];
        assert!(dump_prefix(&impossible, u64::MAX).is_err());
    }

    #[test]
    fn binary_runtime_stream_hashes_exactly_and_refuses_partial_or_damaged_output() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("fixture read failed"))
            }
        }
        let control = SetupControl::default();
        for data in [&b""[..], &b"\0abc\xff\0\n"[..]] {
            let hash = hash_exact_stream(data, data.len() as u64, &control, || Ok(())).unwrap();
            assert_eq!(hash, format!("{:x}", Sha256::digest(data)));
        }
        assert!(hash_exact_stream(&b"a"[..], 2, &control, || Ok(())).is_err());
        assert!(hash_exact_stream(&b"ab"[..], 1, &control, || Ok(())).is_err());
        assert!(hash_exact_stream(&b"x"[..], 0, &control, || Ok(())).is_err());
        assert!(hash_exact_stream(Broken, 1, &control, || Ok(())).is_err());
        let checks = std::cell::Cell::new(0);
        let low = || {
            let n = checks.get();
            checks.set(n + 1);
            if n > 0 {
                bail!("reserve vanished");
            }
            Ok(())
        };
        assert!(hash_exact_stream(&b"x"[..], 1, &control, low).is_err());
        control.cancel();
        assert!(hash_exact_stream(&b""[..], 0, &control, || Ok(())).is_err());
    }

    #[test]
    fn debugfs_cat_diagnostics_must_be_empty_or_the_version_banner() {
        for good in [
            "",
            "debugfs 1.47.4 (6-Mar-2025)\n",
            "debugfs 1.47.0 (5-Feb-2023)\r\n",
        ] {
            assert!(check_cat_stderr(good).is_ok(), "{good}");
        }
        for bad in [
            "debugfs 1.47.4 (6-Mar-2025)\ncat: File not found by ext2_lookup\n",
            "cat: Attempt to read block from filesystem resulted in short read",
            "debugfs 1.47.4 (not-a-date)",
            "debugfs 1.47.4 (6-Mar-2025)\nother diagnostic",
            "debugfs 1.47.4 (6-Mar-2025)\ndebugfs 1.47.4 (6-Mar-2025)",
        ] {
            assert!(check_cat_stderr(bad).is_err(), "{bad}");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One complete fixture exercises read, failure and disk integrity.
    fn real_ext4_hash_only_splits_and_streams_without_altering_files_or_retaining_payload() {
        let Some((tools, mke2fs)) = ext4_tools() else {
            return;
        };
        let work = tempfile::tempdir().unwrap();
        let disk = work.path().join("disk.ext4");
        let tree = work.path().join("fixture");
        fs::create_dir_all(tree.join("usr/dir")).unwrap();
        let data = [
            b"first".repeat(4096),
            b"\0\xff\r\n".repeat(8192),
            Vec::new(),
        ];
        for (name, content) in ["a", "b", "empty"].iter().zip(&data) {
            fs::write(tree.join("usr").join(name), content).unwrap();
        }
        std::os::unix::fs::symlink("b", tree.join("usr/link")).unwrap();
        fs::File::create(&disk)
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
        assert!(
            Command::new(mke2fs)
                .args(["-q", "-t", "ext4", "-F", "-d"])
                .arg(&tree)
                .arg(&disk)
                .status()
                .unwrap()
                .success()
        );
        let control = SetupControl::default();
        let before = digest(&disk, &control).unwrap();
        let files: Vec<_> = ["a", "b", "empty"]
            .iter()
            .zip(&data)
            .map(|(name, content)| (format!("/usr/{name}"), 0o644, content.len() as u64))
            .collect();
        let high = work.path().join("high");
        fs::create_dir(&high).unwrap();
        let mut expected = BTreeMap::new();
        dump_and_hash_with_capacity(
            &tools,
            &disk,
            &high,
            &control,
            Keep::HashesOnly,
            &files,
            &mut expected,
            &|| Ok(STAGING_FLOOR_BYTES + 100_000),
        )
        .unwrap();
        for (name, content) in files.iter().map(|x| &x.0).zip(&data) {
            assert_eq!(
                expected[name],
                Entry::File {
                    sha256: format!("{:x}", Sha256::digest(content)),
                    mode: 0o644
                }
            );
        }
        assert!(high.read_dir().unwrap().next().is_none());
        for (label, headroom) in [("medium", 40_000), ("tiny", 1), ("zero", 0)] {
            let path = work.path().join(label);
            fs::create_dir(&path).unwrap();
            let mut result = BTreeMap::new();
            dump_and_hash_with_capacity(
                &tools,
                &disk,
                &path,
                &control,
                Keep::HashesOnly,
                &files,
                &mut result,
                &|| Ok(STAGING_FLOOR_BYTES + headroom),
            )
            .unwrap();
            assert_eq!(result, expected, "{label}");
            assert!(path.read_dir().unwrap().next().is_none(), "{label}");
        }
        // ChangedFrom never streams away needed payload. With enough live
        // headroom it preserves only the changed file, accounting for an
        // already retained payload when measuring the next independent batch.
        let changed = work.path().join("changed");
        fs::create_dir(&changed).unwrap();
        let unchanged = BTreeMap::from([
            ("/usr/a".to_owned(), expected["/usr/a"].clone()),
            ("/usr/empty".to_owned(), expected["/usr/empty"].clone()),
        ]);
        let mut result = BTreeMap::new();
        dump_and_hash_with_capacity(
            &tools,
            &disk,
            &changed,
            &control,
            Keep::ChangedFrom(&unchanged),
            &files,
            &mut result,
            &|| {
                let retained = changed
                    .read_dir()?
                    .map(|e| e?.metadata().map(|m| m.len()))
                    .collect::<std::io::Result<Vec<_>>>()?
                    .into_iter()
                    .sum::<u64>();
                Ok(STAGING_FLOOR_BYTES + 40_000 - retained)
            },
        )
        .unwrap();
        assert_eq!(result, expected);
        assert_eq!(fs::read(payload(&changed, "/usr/b")).unwrap(), data[1]);
        assert!(!payload(&changed, "/usr/a").exists());
        assert!(!payload(&changed, "/usr/empty").exists());
        let refused = work.path().join("refused");
        fs::create_dir(&refused).unwrap();
        let mut result = BTreeMap::new();
        assert!(
            dump_and_hash_with_capacity(
                &tools,
                &disk,
                &refused,
                &control,
                Keep::ChangedFrom(&unchanged),
                &files,
                &mut result,
                &|| Ok(STAGING_FLOOR_BYTES + 1)
            )
            .is_err()
        );
        assert!(result.is_empty());
        assert!(refused.read_dir().unwrap().next().is_none());
        assert!(
            dump_and_hash_with_capacity(
                &tools,
                &disk,
                &refused,
                &control,
                Keep::HashesOnly,
                &files,
                &mut result,
                &|| Ok(STAGING_FLOOR_BYTES - 1)
            )
            .is_err()
        );
        let unowned = Path::new("/").join("home").join("unknown");
        for (name, mode, size) in [
            ("/usr/link", 0o777, 1),
            ("/usr/dir", 0o755, 1024),
            ("/usr/a", 0o755, data[0].len() as u64),
            ("/usr/a", 0o644, 1),
            (unowned.to_str().unwrap(), 0o644, 0),
            ("/usr/missing", 0o644, 0),
        ] {
            assert!(
                stream_inspected_hash(&tools, &disk, &refused, &control, name, mode, size).is_err(),
                "{name}"
            );
        }
        assert_eq!(digest(&disk, &control).unwrap(), before);
        check(&tools, &disk, &control).unwrap();
    }

    // A disk without the codec packages lacks these paths.
    const CODEC_FILES: &[&str] = &[
        "usr/lib/aarch64-linux-gnu/gstreamer-1.0/libgstlibav.so",
        "usr/lib/aarch64-linux-gnu/gstreamer-1.0/libgstvideoparsersbad.so",
        "usr/lib/aarch64-linux-gnu/gstreamer1.0/gstreamer-1.0/gst-plugin-scanner",
        "usr/lib/aarch64-linux-gnu/libgstreamer-1.0.so.0.2602.0",
        "usr/lib/aarch64-linux-gnu/libgstbase-1.0.so.0.2602.0",
        "usr/lib/aarch64-linux-gnu/libgstvideo-1.0.so.0.2602.0",
        "usr/lib/aarch64-linux-gnu/libavcodec.so.61.19.101",
        "usr/lib/aarch64-linux-gnu/libavformat.so.61.7.103",
        "usr/lib/aarch64-linux-gnu/libavfilter.so.10.5.100",
        "usr/lib/aarch64-linux-gnu/libswresample.so.5.3.100",
        "usr/lib/aarch64-linux-gnu/liborc-0.4.so.0.41.0",
    ];
    // A seed can contain factory Steam state. It must never replace the
    // player's library, credentials, game files, prefixes or local saves.
    const PLAYER_FILES: &[&str] = &[
        "home/portwyn/.local/share/Steam/config/loginusers.vdf",
        "home/portwyn/.local/share/Steam/steamapps/libraryfolders.vdf",
        "home/portwyn/.local/share/Steam/steamapps/appmanifest_230410.acf",
        "home/portwyn/.local/share/Steam/steamapps/common/Skyhaven/game.dat",
        "home/portwyn/.local/share/Steam/steamapps/compatdata/230410/pfx/user.reg",
        "home/portwyn/.local/share/Steam/userdata/123/230410/remote/save.dat",
        "var/lib/portwyn/steam/steamapps/appmanifest_570.acf",
    ];
    #[test]
    fn damaged_update_files_tell_the_player_where_to_get_help() {
        let directory = tempfile::tempdir().unwrap();
        let saved = directory.path().join("before.blocks");
        let control = SetupControl::default();
        fs::write(&saved, b"blocks").unwrap();
        let sha256 = digest(&saved, &control).unwrap();
        verify_saved(&saved, Some(&sha256), &control).unwrap();
        fs::write(&saved, b"blocKs").unwrap();
        let error = verify_saved(&saved, Some(&sha256), &control).unwrap_err();
        assert!(
            crate::player_message::player_message(&error)
                .is_some_and(|text| text.contains("Report a Problem…"))
        );
        assert!(saved.is_file());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // Complete interruption scenario, with fresh filesystems per checkpoint.
    fn every_update_checkpoint_resumes_in_place_and_preserves_user_data() {
        let runtime = std::env::var_os("PORTWYN_TEST_EXT4_RUNTIME").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/runtime/ext4-tools"),
            PathBuf::from,
        );
        let bin = runtime.join("dev-bin");
        if !runtime.join("bin/e2image").exists() || !bin.join("mke2fs").exists() {
            eprintln!(
                "pinned real-ext4 interruption fixture unavailable; run scripts/build/host/build-ext4-tools-host"
            );
            return;
        }
        let tools = MigrationTools {
            debugfs: bin.join("debugfs"),
            e2fsck: runtime.join("bin/e2fsck"),
        };
        let mut completed = false;
        for fail_at in 0..100 {
            let work = tempfile::tempdir().unwrap();
            let disks = DiskStore::new(work.path().join("support")).unwrap();
            let disk = disks.default_disk_path();
            fs::create_dir_all(disk.parent().unwrap()).unwrap();
            let seed = work.path().join("runtime-root.ext4");
            for (path, version) in [(&disk, "old"), (&seed, "new")] {
                let tree = work.path().join(version);
                for name in ["opt/portwyn/zink", "usr/sbin", "home"] {
                    fs::create_dir_all(tree.join(name)).unwrap();
                }
                fs::write(tree.join("opt/portwyn/zink/driver"), version).unwrap();
                fs::write(tree.join("usr/sbin/portwyn-runtime-init"), version).unwrap();
                fs::write(tree.join("home/save"), b"user game save").unwrap();
                for name in PLAYER_FILES {
                    let file = tree.join(name);
                    fs::create_dir_all(file.parent().unwrap()).unwrap();
                    fs::write(file, version).unwrap();
                }
                // Refresh must add the missing codecs, not just verify the /opt
                // payload it already knows about. Keep unrelated system and
                // package state different in the seed to catch overreach.
                for name in ["var/lib/dpkg/status", "usr/lib/player-library.so"] {
                    let file = tree.join(name);
                    fs::create_dir_all(file.parent().unwrap()).unwrap();
                    fs::write(file, version).unwrap();
                }
                if version == "new" {
                    for name in CODEC_FILES {
                        let file = tree.join(name);
                        fs::create_dir_all(file.parent().unwrap()).unwrap();
                        fs::write(file, b"codec payload").unwrap();
                    }
                    std::os::unix::fs::symlink(
                        "libavcodec.so.61.19.101",
                        tree.join("usr/lib/aarch64-linux-gnu/libavcodec.so.61"),
                    )
                    .unwrap();
                }
                if version == "old" {
                    fs::create_dir_all(tree.join("opt/portwyn/dropped")).unwrap();
                    fs::write(tree.join("opt/portwyn/dropped/file"), b"removed").unwrap();
                }
                fs::File::create(path)
                    .unwrap()
                    .set_len(16 * 1024 * 1024)
                    .unwrap();
                assert!(
                    Command::new(bin.join("mke2fs"))
                        .args(["-q", "-F", "-t", "ext4", "-b", "4096", "-d"])
                        .arg(&tree)
                        .arg(path)
                        .output()
                        .unwrap()
                        .status
                        .success()
                );
            }
            fs::write(
                disks.default_machine_record_path(),
                b"{\"format_version\":1,\"source_runtime_version\":\"5\"}",
            )
            .unwrap();
            let archive = work.path().join("seed.tar");
            assert!(
                Command::new("/usr/bin/tar")
                    .args(["-cf"])
                    .arg(&archive)
                    .arg("-C")
                    .arg(work.path())
                    .arg("runtime-root.ext4")
                    .status()
                    .unwrap()
                    .success()
            );
            let hash = digest(&archive, &SetupControl::default()).unwrap();
            let inode = fs::metadata(&disk).unwrap().ino();
            let before = digest(&disk, &SetupControl::default()).unwrap();
            let outcome = refresh_5(
                &disks,
                &archive,
                &hash,
                &tools,
                &SetupControl::fail_at_checkpoint(fail_at),
            );
            if let Err(error) = &outcome {
                assert!(
                    format!("{error:#}").contains("injected interruption"),
                    "checkpoint {fail_at}: {error:#}"
                );
                if !has_pending_update(&disks) && disks.recorded_seed_sha256().unwrap().is_none() {
                    assert_eq!(digest(&disk, &SetupControl::default()).unwrap(), before);
                }
                if has_pending_update(&disks) {
                    // Host remounts may change st_dev without replacing the file.
                    let path = journal_dir(&disks).join("intent.json");
                    let mut intent: UpdateIntent =
                        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                    intent.device = intent.device.wrapping_add(1);
                    write_json(&path, &intent).unwrap();
                }
                refresh_5(&disks, &archive, &hash, &tools, &SetupControl::default()).unwrap();
            }
            assert_eq!(disk, disks.default_disk_path());
            assert_eq!(inode, fs::metadata(&disk).unwrap().ino());
            assert_eq!(disk_reuse_state(&disk).unwrap(), DiskReuseState::Reusable);
            assert!(!has_pending_update(&disks));
            assert!(!journal_dir(&disks).exists());
            let tree = work.path().join("verified-user");
            fs::create_dir_all(&tree).unwrap();
            let out = inspect_batch(
                &tools,
                &disk,
                &[concat!("cat /", "home/save").into()],
                &tree,
                &SetupControl::default(),
            )
            .unwrap();
            assert_eq!(out[0].trim(), "user game save");
            let commands: Vec<_> = PLAYER_FILES
                .iter()
                .map(|name| format!("cat /{name}"))
                .collect();
            let out =
                inspect_batch(&tools, &disk, &commands, &tree, &SetupControl::default()).unwrap();
            assert_eq!(out.len(), PLAYER_FILES.len());
            for (name, bytes) in PLAYER_FILES.iter().zip(&out) {
                assert_eq!(bytes.trim(), "old", "player state replaced: {name}");
            }
            let out = inspect_batch(
                &tools,
                &disk,
                &["cat /opt/portwyn/zink/driver".into()],
                &tree,
                &SetupControl::default(),
            )
            .unwrap();
            assert_eq!(out[0].trim(), "new");
            let mut commands: Vec<_> = CODEC_FILES
                .iter()
                .map(|name| format!("cat /{name}"))
                .collect();
            commands.extend([
                "stat /usr/lib/aarch64-linux-gnu/libavcodec.so.61".into(),
                "cat /var/lib/dpkg/status".into(),
                "cat /usr/lib/player-library.so".into(),
            ]);
            let out =
                inspect_batch(&tools, &disk, &commands, &tree, &SetupControl::default()).unwrap();
            for bytes in &out[..CODEC_FILES.len()] {
                assert_eq!(bytes.trim(), "codec payload");
            }
            assert!(out[CODEC_FILES.len()].contains("libavcodec.so.61.19.101"));
            assert_eq!(out[CODEC_FILES.len() + 1].trim(), "new");
            // Nothing the seed lacks stays in /usr.
            assert!(!out[CODEC_FILES.len() + 2].contains("old"));
            if outcome.is_ok() {
                assert!(fail_at > 20);
                completed = true;
                break;
            }
        }
        assert!(completed, "all interruption checkpoints must be exercised");
    }

    #[test]
    fn desktop_files_installed_by_the_runtime_builder_reach_existing_disks() {
        // Each of these regressed on refreshed disks while fresh disks had it.
        let builder = include_str!("../../../scripts/build-runtime-guest");
        for path in [
            "/usr/bin/labwc",
            "/usr/bin/Xwayland",
            "/usr/share/doc/xwayland/portwyn-build",
            "/usr/share/applications/portwyn-apps.desktop",
            "/usr/local/share/icons",
            "/opt/Heroic",
            "/usr/share/applications/heroic.desktop",
        ] {
            assert!(owned(path), "{path}");
        }
        // Heroic's one new Debian library is in the image; Heroic itself isn't.
        let dockerfile = include_str!("../../../tools/containers/runtime-arm64.Dockerfile");
        assert!(dockerfile.contains("libnotify4=0.8.6-1"));
        assert!(!dockerfile.contains("Heroic-2.22.4-linux-arm64.deb"));
        // Its install lives in /var, which refresh doesn't touch.
        assert!(!owned("/var/lib/portwyn/heroic"));
        assert!(builder.contains("\"$stage/usr/local/share/portwyn/heroic.json\""));
        // The app_id icon aliases must land under an owned, unindexed root.
        assert!(
            builder.contains("\"$stage/usr/local/share/icons/hicolor/scalable/apps/$app_id.svg\"")
        );
    }

    #[test]
    fn debian_package_fixes_reach_existing_disks() {
        // Fresh disks had these while refreshed disks kept old or no copies.
        // Each is a same-release update; a new Debian release or Qt minor
        // version needs a different plan than copying files.
        let dockerfile = include_str!("../../../tools/containers/runtime-arm64.Dockerfile");
        for pin in [
            "qt6-svg-plugins=6.8.2-3",
            "openssh-client=1:10.0p1-7+deb13u4",
            "libssl3t64=3.5.10-1~deb13u1",
        ] {
            assert!(dockerfile.contains(pin), "{pin}");
        }
        assert!(dockerfile.contains("COPY containers/debian-trixie.sources"));
        for path in [
            "/usr/lib/aarch64-linux-gnu/qt6/plugins/iconengines/libqsvgicon.so",
            "/usr/lib/aarch64-linux-gnu/qt6/plugins/imageformats/libqsvg.so",
            "/usr/lib/aarch64-linux-gnu/libQt6Svg.so.6.8.2",
            "/usr/bin/ssh",
            "/usr/bin/scp",
            "/usr/bin/sftp",
            "/etc/ssh/ssh_config",
            "/usr/lib/aarch64-linux-gnu/libssl.so.3",
            "/usr/lib/aarch64-linux-gnu/libcrypto.so.3",
            "/usr/lib/aarch64-linux-gnu/engines-3/afalg.so",
            "/usr/lib/aarch64-linux-gnu/ossl-modules/legacy.so",
            "/usr/lib/aarch64-linux-gnu/libOpenEXR-3_1.so.30.3.2.12",
            "/usr/lib/aarch64-linux-gnu/libc.so.6",
            "/usr/bin/ssh-agent",
            "/etc/ld.so.cache",
            "/etc/ssl/certs/ca-certificates.crt",
            "/usr/share/icons/hicolor/index.theme",
            "/var/lib/dpkg/status",
        ] {
            assert!(owned(path), "{path}");
        }
        for path in [
            "/etc/ssh/ssh_host_ed25519_key",
            "/usr/share/icons/Papirus/index.theme",
            "/var/lib/dpkg-other",
        ] {
            assert!(!owned(path), "{path}");
        }
    }

    #[test]
    fn streamed_hash_covers_empty_small_and_multiple_buffer_files() {
        let work = tempfile::tempdir().unwrap();
        let path = work.path().join("payload");
        for size in [0, 1, 4096, 1024 * 1024 + 17] {
            let mut bytes = vec![0x41; size];
            if let Some(last) = bytes.last_mut() {
                *last = 0x7f;
            }
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                digest(&path, &SetupControl::default()).unwrap(),
                format!("{:x}", Sha256::digest(&bytes))
            );
        }
    }
    fn inode_of(tools: &MigrationTools, disk: &Path, path: &str) -> u64 {
        let output = Command::new(&tools.debugfs)
            .args(["-R", &format!("stat {path}")])
            .arg(disk)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .split("Inode:")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap()
            .parse()
            .unwrap()
    }

    fn inspect_kept(
        tools: &MigrationTools,
        disk: &Path,
        tree: &Path,
        control: &SetupControl,
    ) -> Inspection {
        inspect(tools, disk, tree, control, Keep::Payload).unwrap()
    }

    #[test]
    fn refresh_repairs_ownership_without_rewriting_unchanged_files() {
        let bin = Path::new("/opt/homebrew/opt/e2fsprogs/sbin");
        if !bin.join("mke2fs").exists() {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let disk = work.path().join("fixture.ext4");
        fs::File::create(&disk)
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
        assert!(
            Command::new(bin.join("mke2fs"))
                .args(["-q", "-t", "ext4", "-F"])
                .arg(&disk)
                .status()
                .unwrap()
                .success()
        );
        let tools = MigrationTools {
            debugfs: bin.join("debugfs"),
            e2fsck: bin.join("e2fsck"),
        };
        let control = SetupControl::default();
        let content = work.path().join("content");
        fs::write(&content, b"payload").unwrap();
        // A disk sealed by an older builder: the Mac user owns the runtime
        // payload, and a path outside the ownership policy shares that owner.
        let owned_file = "/opt/portwyn/zink";
        let kept = concat!("/", "home/keep");
        write_batch(
            &tools,
            &disk,
            work.path(),
            &format!(
                "mkdir /opt\nmkdir /opt/portwyn\nwrite {content} {owned_file}\nmkdir /home\nwrite {content} {kept}\n\
                 set_inode_field {owned_file} uid 501\nset_inode_field {owned_file} gid 20\n\
                 set_inode_field /opt/portwyn uid 501\nset_inode_field {kept} uid 501\n",
                content = content.display()
            ),
            &control,
        )
        .unwrap();

        let stale = inspect_kept(&tools, &disk, &work.path().join("old"), &control);
        assert_eq!(stale.owners[owned_file], Owner { uid: 501, gid: 20 });
        let inode_before = inode_of(&tools, &disk, owned_file);

        // The seed has the same bytes and mode, and the correct owner.
        let mut seed = stale.clone();
        for name in [owned_file, "/opt/portwyn", kept] {
            seed.owners
                .insert(name.to_owned(), Owner { uid: 0, gid: 0 });
        }
        let changed = apply(
            &tools,
            &disk,
            &work.path().join("old"),
            &stale,
            &seed,
            &control,
        )
        .unwrap();

        assert!(changed.contains(&owned_file.to_owned()));
        let repaired = inspect_kept(&tools, &disk, &work.path().join("new"), &control);
        assert_eq!(repaired.owners[owned_file], Owner { uid: 0, gid: 0 });
        assert_eq!(repaired.owners["/opt/portwyn"], Owner { uid: 0, gid: 0 });
        // Unchanged content keeps its inode: ownership alone must never cause
        // a remove-and-rewrite.
        assert_eq!(inode_of(&tools, &disk, owned_file), inode_before);
        assert_eq!(repaired.entries[owned_file], stale.entries[owned_file]);
        // A path the ownership policy doesn't own is never rechowned.
        assert!(!changed.contains(&kept.to_owned()));
        let output = Command::new(&tools.debugfs)
            .args(["-R", &format!("stat {kept}")])
            .arg(&disk)
            .output()
            .unwrap();
        assert_eq!(
            owner_of(
                &debugfs::parse_stat(&String::from_utf8_lossy(&output.stdout))
                    .unwrap()
                    .unwrap()
            ),
            Owner { uid: 501, gid: 0 }
        );
        // A seed inspected before owners were recorded disables the pass.
        let blind = Inspection {
            entries: seed.entries.clone(),
            owners: BTreeMap::new(),
            times: BTreeMap::new(),
        };
        assert!(
            apply(
                &tools,
                &disk,
                &work.path().join("old"),
                &repaired,
                &blind,
                &control
            )
            .unwrap()
            .is_empty()
        );
        assert!(verify_owners(&seed.owners, &repaired.owners).is_ok());
        assert!(verify_owners(&stale.owners, &repaired.owners).is_err());
        assert!(verify_owners(&BTreeMap::new(), &repaired.owners).is_ok());
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One fixture covers drops, case renames and type swaps.
    fn refresh_removes_dropped_inodes_and_case_rename_without_host_collisions() {
        let bin = Path::new("/opt/homebrew/opt/e2fsprogs/sbin");
        if !bin.join("mke2fs").exists() {
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let disk = work.path().join("fixture.ext4");
        fs::File::create(&disk)
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
        assert!(
            Command::new(bin.join("mke2fs"))
                .args(["-q", "-t", "ext4", "-F"])
                .arg(&disk)
                .status()
                .unwrap()
                .success()
        );
        let tools = MigrationTools {
            debugfs: bin.join("debugfs"),
            e2fsck: bin.join("e2fsck"),
        };
        let control = SetupControl::default();
        let content = work.path().join("content");
        fs::write(&content, b"payload").unwrap();
        let commands = work.path().join("commands");
        fs::write(&commands, format!(concat!("mkdir /opt\nmkdir /opt/portwyn\nmkdir /opt/portwyn/DriverStore\nmkdir /opt/portwyn/driverstore\nwrite {} /opt/portwyn/DriverStore/old\nwrite {} /opt/portwyn/driverstore/current\nsymlink /opt/portwyn/dropped-link /", "home/user\nmkdir /home\nwrite {} /", "home/keep\nwrite {} /opt/portwyn/to-link\nsymlink /opt/portwyn/to-file /opt/portwyn/driverstore/current\nmkdir /opt/portwyn/folder-to-link\nmkdir /opt/portwyn/folder-to-link/sub\nwrite {} /opt/portwyn/folder-to-link/sub/file\nwrite {} /opt/portwyn/file-to-folder\n"), content.display(), content.display(), content.display(), content.display(), content.display(), content.display())).unwrap();
        assert!(
            Command::new(&tools.debugfs)
                .args(["-w", "-f"])
                .arg(&commands)
                .arg(&disk)
                .output()
                .unwrap()
                .status
                .success()
        );
        let old_tree = work.path().join("old");
        let mut links = String::new();
        let stem = "x".repeat(100);
        for i in 0..=DUMP_GROUP {
            writeln!(links, "symlink /opt/portwyn/long-link-{i} /home/{stem}-{i}").unwrap();
        }
        write_batch(&tools, &disk, work.path(), &links, &control).unwrap();
        let old = inspect_kept(&tools, &disk, &old_tree, &control);
        for i in 0..=DUMP_GROUP {
            let name = format!("/opt/portwyn/long-link-{i}");
            assert_eq!(
                old.entries[&name],
                Entry::Symlink(PathBuf::from(format!("/home/{stem}-{i}")))
            );
            assert!(old.owners.contains_key(&name));
            assert!(!payload(&old_tree, &name).exists());
        }
        assert!(old.entries.contains_key("/opt/portwyn/DriverStore/old"));
        assert!(old.entries.contains_key("/opt/portwyn/driverstore/current"));
        let mut new = old.clone();
        new.entries
            .retain(|name, _| !name.contains("DriverStore") && !name.ends_with("dropped-link"));
        new.owners
            .retain(|name, _| !name.contains("DriverStore") && !name.ends_with("dropped-link"));
        // A true case-only rename also creates a destination that didn't
        // exist in the original image (and a new file payload).
        let renamed = "/opt/portwyn/driverstore/Renamed";
        let target = "/opt/portwyn/driverstore/renamed";
        write_batch(
            &tools,
            &disk,
            &old_tree,
            &format!(
                "write {} {}\n",
                quote(&content).unwrap(),
                quote(Path::new(renamed)).unwrap()
            ),
            &control,
        )
        .unwrap();
        let old = inspect_kept(&tools, &disk, &work.path().join("before"), &control);
        let renamed_entry = old.entries[renamed].clone();
        fs::copy(
            payload(&work.path().join("before"), renamed),
            payload(&old_tree, target),
        )
        .unwrap();
        new.entries.insert(target.into(), renamed_entry);
        // Releases swap runtime files and symlinks in both directions.
        new.entries.insert(
            "/opt/portwyn/to-link".into(),
            Entry::Symlink("/opt/portwyn/driverstore/current".into()),
        );
        new.entries.insert(
            "/opt/portwyn/to-file".into(),
            old.entries["/opt/portwyn/driverstore/current"].clone(),
        );
        fs::write(payload(&old_tree, "/opt/portwyn/to-file"), b"payload").unwrap();
        // And folders for links or files.
        new.entries.remove("/opt/portwyn/folder-to-link/sub/file");
        new.entries.remove("/opt/portwyn/folder-to-link/sub");
        new.entries.insert(
            "/opt/portwyn/folder-to-link".into(),
            Entry::Symlink("/opt/portwyn/driverstore".into()),
        );
        new.entries
            .insert("/opt/portwyn/file-to-folder".into(), Entry::Directory);
        new.entries.insert(
            "/opt/portwyn/file-to-folder/inside".into(),
            old.entries["/opt/portwyn/driverstore/current"].clone(),
        );
        fs::write(
            payload(&old_tree, "/opt/portwyn/file-to-folder/inside"),
            b"payload",
        )
        .unwrap();
        let changed = apply(&tools, &disk, &old_tree, &old, &new, &control).unwrap();
        assert!(changed.contains(&"/opt/portwyn/DriverStore".to_owned()));
        let verified = inspect_kept(&tools, &disk, &work.path().join("verified"), &control);
        // A hashes-only pass keeps neither file nor symlink payloads.
        let hashed = inspect(
            &tools,
            &disk,
            &work.path().join("hashed"),
            &control,
            Keep::HashesOnly,
        )
        .unwrap();
        assert_eq!(hashed.entries, verified.entries);
        let kept = fs::read_dir(work.path().join("hashed"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.metadata().unwrap().len())
            .sum::<u64>();
        assert_eq!(kept, 0);
        assert_eq!(new.entries, verified.entries);
        let output = Command::new(&tools.debugfs)
            .args(["-R", concat!("stat /home", "/keep")])
            .arg(&disk)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("Inode:"));
        check(&tools, &disk, &control).unwrap();
        write_batch(&tools, &disk, &old_tree, "symlink /usr /home\n", &control).unwrap();
        let error = inspect(
            &tools,
            &disk,
            &work.path().join("unsafe"),
            &control,
            Keep::Payload,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("ancestor isn't a directory: /usr")
        );
    }
    fn ext4_tools() -> Option<(MigrationTools, PathBuf)> {
        let runtime = std::env::var_os("PORTWYN_TEST_EXT4_RUNTIME").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/runtime/ext4-tools"),
            PathBuf::from,
        );
        let bin = runtime.join("dev-bin");
        if !runtime.join("bin/e2fsck").exists() || !bin.join("mke2fs").exists() {
            eprintln!(
                "pinned real-ext4 fixture unavailable; run scripts/build/host/build-ext4-tools-host"
            );
            return None;
        }
        Some((
            MigrationTools {
                debugfs: bin.join("debugfs"),
                e2fsck: runtime.join("bin/e2fsck"),
            },
            bin.join("mke2fs"),
        ))
    }

    fn ext4_from(mke2fs: &Path, tree: &Path, files: &[(&str, &str)], image: &Path) {
        for (name, contents) in files {
            let file = tree.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, contents).unwrap();
        }
        fs::File::create(image)
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
        assert!(
            Command::new(mke2fs)
                .args(["-q", "-F", "-t", "ext4", "-b", "4096", "-d"])
                .arg(tree)
                .arg(image)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn ownership_policy_names_every_root() {
        let policy = ownership_policy();
        assert_eq!(policy.len(), 64);
        assert!(policy.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(policy, ownership_policy());
        // Recomputed over one root fewer, as an older app would have had.
        let mut hash = Sha256::new();
        hash.update(b"portwyn-runtime-ownership-v2\n");
        for list in [&ROOTS[..ROOTS.len() - 1], NOT_REFRESHED] {
            for path in list {
                hash.update(path.as_bytes());
                hash.update(b"\n");
            }
            hash.update(b"\n");
        }
        assert_ne!(format!("{:x}", hash.finalize()), policy);
    }

    #[test]
    fn runtime_files_record_needs_this_seed_and_this_policy() {
        use crate::storage_retention::REFRESH_RECORD;
        let work = tempfile::tempdir().unwrap();
        let disks = DiskStore::new(work.path().join("support")).unwrap();
        let record = refresh_record_path(&disks);
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        let seed = "a".repeat(64);
        assert!(!runtime_files_current(&disks, &seed));
        record_runtime_files(&disks, &seed).unwrap();
        assert!(runtime_files_current(&disks, &seed));
        assert!(!runtime_files_current(&disks, &"b".repeat(64)));
        // Written by an app that owned other paths.
        let older = serde_json::json!({"seed_sha256": seed, "ownership_policy": "0".repeat(64)});
        fs::write(&record, serde_json::to_vec(&older).unwrap()).unwrap();
        assert!(!runtime_files_current(&disks, &seed));
        // Damaged or replaced records never vouch for the disk.
        fs::write(&record, b"{").unwrap();
        assert!(!runtime_files_current(&disks, &seed));
        fs::remove_file(&record).unwrap();
        let elsewhere = work.path().join("elsewhere.json");
        record_runtime_files(&disks, &seed).unwrap();
        fs::rename(&record, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &record).unwrap();
        assert!(!runtime_files_current(&disks, &seed));
        // Never confused with a machine or old-generation record.
        assert!(
            !REFRESH_RECORD.starts_with("runtime-")
                && !["machine.json", "update-backup.json"].contains(&REFRESH_RECORD)
        );
    }

    #[test]
    fn a_seed_index_made_for_other_paths_is_not_used() {
        let mut index = crate::seed_index::SeedIndex {
            format_version: crate::seed_index::FORMAT_VERSION,
            seed_archive_sha256: "a".repeat(64),
            image_bytes: 4096,
            block_bytes: 4096,
            ownership_policy: None,
            entries: Vec::new(),
        };
        assert!(check_index_policy(&index).is_err());
        index.ownership_policy = Some("0".repeat(64));
        assert!(check_index_policy(&index).is_err());
        index.ownership_policy = Some(ownership_policy());
        check_index_policy(&index).unwrap();
    }

    #[test]
    fn refreshed_files_get_the_seeds_time() {
        let Some((tools, mke2fs)) = ext4_tools() else {
            return;
        };
        let work = tempfile::tempdir().unwrap();
        let control = SetupControl::default();
        let image = |name: &str, files: &[(&str, &str)], seconds: u64| {
            let tree = work.path().join(name);
            let image = work.path().join(format!("{name}.ext4"));
            for (path, contents) in files {
                let file = tree.join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, contents).unwrap();
                // Another test changes the umask, and modes are compared.
                let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
                fs::set_permissions(&file, mode).unwrap();
                fs::File::options()
                    .write(true)
                    .open(&file)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
                    .unwrap();
            }
            ext4_from(&mke2fs, &tree, &[], &image);
            image
        };
        let disk = image(
            "disk",
            &[("usr/a.py", "same"), ("usr/b.py", "old"), ("usr/c", "same")],
            1_500_000_000,
        );
        let seed = image(
            "seed",
            &[
                ("usr/a.py", "same"),
                ("usr/b.py", "new"),
                ("usr/c", "same"),
                ("usr/d", "new"),
            ],
            1_600_000_000,
        );
        let trees = work.path().join("trees");
        let old = inspect_kept(&tools, &disk, &trees.join("old"), &control);
        let new = inspect_kept(&tools, &seed, &trees.join("new"), &control);
        apply(&tools, &disk, &trees.join("new"), &old, &new, &control).unwrap();
        let now = inspect_kept(&tools, &disk, &trees.join("now"), &control);
        assert_eq!(now.entries, new.entries);
        for (path, seconds) in [
            ("/usr/a.py", 1_600_000_000),
            ("/usr/b.py", 1_600_000_000),
            // Equal, and nothing compares its time: no write.
            ("/usr/c", 1_500_000_000),
            ("/usr/d", 1_600_000_000),
        ] {
            assert_eq!(now.times.get(path), Some(&seconds), "{path}");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One disk through three refreshes.
    fn same_seed_refresh_reaches_paths_an_older_app_did_not_own() {
        let Some((tools, mke2fs)) = ext4_tools() else {
            return;
        };
        let work = tempfile::tempdir().unwrap();
        let disks = DiskStore::new(work.path().join("support")).unwrap();
        let disk = disks.default_disk_path();
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        let runtime = [
            ("opt/portwyn/zink/driver", "driver"),
            ("usr/sbin/portwyn-runtime-init", "init"),
        ];
        let seed_image = work.path().join("runtime-root.ext4");
        let mut seed_files = runtime.to_vec();
        seed_files.extend([
            ("usr/bin/labwc", "new compositor"),
            ("home/portwyn/save", "factory save"),
            (
                "var/lib/portwyn/steam/steamapps/appmanifest_570.acf",
                "factory",
            ),
        ]);
        ext4_from(&mke2fs, &work.path().join("new"), &seed_files, &seed_image);
        // Refreshed to this seed by an app whose list didn't own labwc: the
        // seed record matches, but labwc is still the old build.
        let mut disk_files = runtime.to_vec();
        disk_files.extend([
            ("usr/bin/labwc", "old compositor"),
            ("home/portwyn/save", "player save"),
            (
                "var/lib/portwyn/steam/steamapps/appmanifest_570.acf",
                "player",
            ),
        ]);
        ext4_from(&mke2fs, &work.path().join("old"), &disk_files, &disk);
        let archive = work.path().join("seed.tar");
        assert!(
            Command::new("/usr/bin/tar")
                .arg("-cf")
                .arg(&archive)
                .arg("-C")
                .arg(work.path())
                .arg("runtime-root.ext4")
                .status()
                .unwrap()
                .success()
        );
        let hash = digest(&archive, &SetupControl::default()).unwrap();
        fs::write(
            disks.default_machine_record_path(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": 4, "source_runtime_version": "5",
                "disk_filename": "runtime.ext4", "seed_sha256": hash,
            }))
            .unwrap(),
        )
        .unwrap();
        let read = |path: &str| {
            let tree = tempfile::tempdir().unwrap();
            inspect_batch(
                &tools,
                &disk,
                &[format!("cat /{path}")],
                tree.path(),
                &SetupControl::default(),
            )
            .unwrap()
            .remove(0)
            .trim()
            .to_owned()
        };

        refresh_5(&disks, &archive, &hash, &tools, &SetupControl::default()).unwrap();
        assert_eq!(read("usr/bin/labwc"), "new compositor");
        assert_eq!(read("home/portwyn/save"), "player save");
        assert_eq!(
            read("var/lib/portwyn/steam/steamapps/appmanifest_570.acf"),
            "player"
        );
        assert!(runtime_files_current(&disks, &hash));
        assert!(
            refresh_record(&disks)
                .unwrap()
                .roots
                .contains(&"/usr".to_owned())
        );
        assert!(fs::metadata(refresh_record_path(&disks)).unwrap().len() < 4096);
        assert_eq!(disk_reuse_state(&disk).unwrap(), DiskReuseState::Reusable);
        assert!(!journal_dir(&disks).exists());

        // Recorded: the next start leaves the disk alone.
        let refreshed = digest(&disk, &SetupControl::default()).unwrap();
        refresh_5(&disks, &archive, &hash, &tools, &SetupControl::default()).unwrap();
        assert_eq!(digest(&disk, &SetupControl::default()).unwrap(), refreshed);

        // A record from an app with other paths is checked again, but files
        // that already match need no write, backup or quarantine.
        fs::write(
            refresh_record_path(&disks),
            serde_json::to_vec(&serde_json::json!({
                "seed_sha256": hash, "ownership_policy": "0".repeat(64),
            }))
            .unwrap(),
        )
        .unwrap();
        refresh_5(&disks, &archive, &hash, &tools, &SetupControl::default()).unwrap();
        assert_eq!(digest(&disk, &SetupControl::default()).unwrap(), refreshed);
        assert!(runtime_files_current(&disks, &hash));
        assert!(!disk.with_file_name("update-backup.ext4").exists());
        assert_eq!(disk_reuse_state(&disk).unwrap(), DiskReuseState::Reusable);
        assert!(!journal_dir(&disks).exists());
    }

    #[test]
    fn folders_holding_kept_files_are_never_removed() {
        let entries = |names: &[&str]| -> BTreeMap<String, Entry> {
            names
                .iter()
                .map(|name| ((*name).to_owned(), Entry::Directory))
                .collect()
        };
        let old = entries(&["/usr", "/usr/share", "/usr/lib"]);
        validate_types(&old, &entries(&["/usr", "/usr/share"])).unwrap();
        assert!(validate_types(&old, &entries(&["/usr", "/usr/lib"])).is_err());
        let mut link = old.clone();
        link.insert("/usr/share".into(), Entry::Symlink("/usr/lib".into()));
        assert!(validate_types(&old, &link).is_err());
    }

    #[test]
    fn ownership_policy_excludes_persistent_state() {
        for name in [
            "/home/portwyn",
            "/var/lib/portwyn/proton-prefix",
            "/etc/passwd",
            "/etc/shadow-",
            "/etc/machine-id",
            "/etc/localtime",
            "/opt/portwyn-extra/data",
            "/usr/../home/portwyn",
            "/",
        ] {
            assert!(!owned(name));
        }
        assert!(owned("/opt/portwyn/proton/proton"));
        assert!(owned("/usr/sbin/portwyn-runtime-init"));
        // An exception has to sit inside a root to mean anything.
        for path in NOT_REFRESHED {
            assert!(ROOTS.iter().any(|root| within(path, root)), "{path}");
        }
        let owner = |uid, gid| check_seed_owner("/usr/bin/tool", Owner { uid, gid });
        assert!(owner(0, 42).is_ok());
        assert!(owner(1000, 1000).is_err());
    }
    #[test]
    fn command_paths_reject_debugfs_injection() {
        for text in ["/file\nrm /home", "/a\"b", "/a\\b"] {
            assert!(quote(Path::new(text)).is_err());
        }
        assert_eq!(quote(Path::new("/with space")).unwrap(), "\"/with space\"");
    }
    #[test]
    fn refresh_progress_hides_internal_versions() {
        let text = SetupProgress::MigratingMachine {
            source: 5,
            target: 5,
        }
        .message();
        assert_eq!(text, "Updating Portwyn…");
    }
}
