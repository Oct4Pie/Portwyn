//! Cross-process ownership and quarantine state for Portwyn guest disks.
//!
//! [`DiskSession`] is the single Rust ownership contract. Every disk use takes
//! the same path-derived OS lease. Writable sessions additionally persist an
//! active/unclean marker before mutation can begin, and only a verified clean
//! completion by the process that acquired the lease may remove that marker.
//!
//! A VMM that outlives its owner can't remove it. After a clean power-off it
//! turns the marker into a record of that ([`DiskSession::record_clean_poweroff`]),
//! which the next owner checks and removes ([`settle_clean_poweroff`]).

use anyhow::{Context, Result, bail};
use rustix::fs::{FlockOperation, flock};
#[cfg(test)]
use rustix::io::{FdFlags, fcntl_getfd};
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::os::fd::AsRawFd;
use std::{
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::{
        fd::{AsFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// Environment variable used to pass the exact writer lease through `exec`.
pub const LEASE_FD_ENV: &str = "PORTWYN_DISK_LEASE_FD";

const LOCK_DIRECTORY_NAME: &str = "portwyn-disk-locks";
const LOCK_FILE_SUFFIX: &str = ".lock";
const UNCLEAN_MARKER_SUFFIX: &str = ".portwyn-unclean";
const UNCLEAN: &str = "unclean";
const CLEAN_POWEROFF: &str = "clean-poweroff";

/// Whether this session may mutate the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskAccess {
    ReadOnly,
    Writable,
}

impl DiskAccess {
    #[must_use]
    pub const fn requires_unclean_marker(self) -> bool {
        matches!(self, Self::Writable)
    }
}

/// Which process acquired the underlying OS lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskLeaseOwnership {
    Inherited,
    Local,
}

/// Persistent state that decides whether a new writable session may begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskReuseState {
    Reusable,
    Quarantined,
}

/// Read-only snapshot of the ownership/quarantine state for one disk path.
///
/// This does not create a lock file or change quarantine state. It exists so
/// callers can present recovery/ownership state without parsing human-readable
/// errors from [`DiskSession::acquire`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskInspection {
    Available { reuse_state: DiskReuseState },
    OwnedElsewhere,
    UnsafeIdentity { message: String },
    InspectionError { message: String },
}

/// One process's complete ownership contract for a guest disk.
///
/// Local writable sessions start reserved but not active. This lets a launcher
/// serialize first creation and validation before it arms the unclean marker.
/// Call [`Self::activate_mutable`] immediately before a writer can start.
///
/// Dropping an active writable session is *not* clean completion: the marker
/// remains so crashes and uncertain exits fail closed.
#[derive(Debug)]
pub struct DiskSession {
    disk_path: PathBuf,
    access: DiskAccess,
    lease: SessionLease,
    marker_active: bool,
    /// The ID in the marker, when its owner wrote one.
    session: Option<String>,
    file_identity: Option<DiskFileIdentity>,
}

/// Exclusive ownership of an already-quarantined disk during explicit recovery.
///
/// This is narrower than a normal writable [`DiskSession`]. It can only be
/// acquired while the quarantine marker is present, keeps the same
/// cross-process lease for the entire recovery attempt, and is the only Rust
/// API that may clear an existing quarantine marker. The clear is coupled to a
/// caller-supplied durable finalization step so a record-finalization failure
/// restores quarantine before ownership is released.
#[derive(Debug)]
pub struct DiskRecoverySession {
    session: DiskSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiskFileIdentity {
    device: u64,
    inode: u64,
}

#[derive(Debug)]
enum SessionLease {
    Inherited { file: File },
    Local(DiskLease),
}

impl DiskSession {
    /// Acquire a new process-local lease for a disk.
    ///
    /// Launchers should use this constructor so an unrelated inherited-lease
    /// environment variable can never change who owns their disk session.
    ///
    /// # Errors
    ///
    /// Returns an error for a conflicting owner, unsafe path identity, or a
    /// quarantined disk requested for writable use.
    pub fn acquire(disk_path: &Path, access: DiskAccess) -> Result<Self> {
        Self::open_with_inherited_fd(disk_path, access, None)
    }

    /// Reserve a disk using the process-local lease or a validated inherited
    /// lease advertised by [`LEASE_FD_ENV`].
    ///
    /// A quarantined disk rejects a new writable owner. Read-only/validation
    /// use is allowed while quarantined, but still takes the exclusive OS lease
    /// so it cannot race a live writer.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed inherited state, a conflicting owner,
    /// or a quarantined disk requested for new writable use.
    pub fn open(disk_path: &Path, access: DiskAccess) -> Result<Self> {
        Self::open_with_inherited_fd(disk_path, access, inherited_lease_fd()?)
    }

    fn open_with_inherited_fd(
        disk_path: &Path,
        access: DiskAccess,
        inherited_fd: Option<RawFd>,
    ) -> Result<Self> {
        Self::open_with_inherited_fd_policy(disk_path, access, inherited_fd, false)
    }

    fn open_with_inherited_fd_policy(
        disk_path: &Path,
        access: DiskAccess,
        inherited_fd: Option<RawFd>,
        allow_quarantined_writable: bool,
    ) -> Result<Self> {
        let disk_path = disk_identity_path(disk_path)?;
        let file_identity = current_disk_file_identity(&disk_path)?;
        if let Some(fd) = inherited_fd {
            let inherited_file = inherited_lease_file(&disk_path, fd)?;
            let marker_active = access.requires_unclean_marker();
            if marker_active
                && disk_reuse_state_absolute(&disk_path)? != DiskReuseState::Quarantined
            {
                bail!(
                    "inherited writable lease for {} is missing its active/unclean marker",
                    disk_path.display()
                );
            }
            let session = if marker_active {
                read_marker(&disk_path)?.and_then(|marker| marker.session)
            } else {
                None
            };
            return Ok(Self {
                disk_path,
                access,
                session,
                lease: SessionLease::Inherited {
                    file: inherited_file,
                },
                marker_active,
                file_identity,
            });
        }

        let lease = DiskLease::acquire(&disk_path)?;
        if access.requires_unclean_marker()
            && disk_reuse_state_absolute(&disk_path)? == DiskReuseState::Quarantined
            && !allow_quarantined_writable
        {
            bail!(
                "disk is quarantined after an active or unclean session: {}; inspect/recover it before writable reuse",
                disk_path.display()
            );
        }
        Ok(Self {
            disk_path,
            access,
            lease: SessionLease::Local(lease),
            marker_active: false,
            session: None,
            file_identity,
        })
    }

    #[must_use]
    pub fn disk_path(&self) -> &Path {
        &self.disk_path
    }

    #[must_use]
    pub const fn access(&self) -> DiskAccess {
        self.access
    }

    #[must_use]
    pub const fn requires_unclean_marker(&self) -> bool {
        self.access.requires_unclean_marker()
    }

    #[must_use]
    pub fn lease_ownership(&self) -> DiskLeaseOwnership {
        match &self.lease {
            SessionLease::Inherited { .. } => DiskLeaseOwnership::Inherited,
            SessionLease::Local(_) => DiskLeaseOwnership::Local,
        }
    }

    #[must_use]
    pub const fn marker_active(&self) -> bool {
        self.marker_active
    }

    /// Observe the persistent marker without changing it.
    ///
    /// # Errors
    ///
    /// Returns an error when marker metadata cannot be inspected.
    pub fn reuse_state(&self) -> Result<DiskReuseState> {
        disk_reuse_state_absolute(&self.disk_path)
    }

    /// Revalidate the exact file identity captured when this lease was taken.
    ///
    /// This detects a path replacement even when the replacement has the same
    /// canonical pathname. It is intended for long-running recovery and
    /// shutdown boundaries where clearing quarantine for a different inode
    /// would be unsafe.
    ///
    /// # Errors
    ///
    /// Returns an error if the pathname, device, or inode no longer matches the
    /// disk this session originally leased.
    pub fn validate_identity(&self) -> Result<()> {
        let current_path = disk_identity_path(&self.disk_path)?;
        if current_path != self.disk_path {
            bail!(
                "disk path identity changed after the lease was acquired: expected {}, found {}",
                self.disk_path.display(),
                current_path.display()
            );
        }
        let current_identity = current_disk_file_identity(&self.disk_path)?;
        if current_identity != self.file_identity {
            bail!(
                "disk file identity changed after the lease was acquired: {}",
                self.disk_path.display()
            );
        }
        Ok(())
    }

    /// Arm the persistent marker before a writable session can mutate the disk.
    ///
    /// This is idempotent for an already-active inherited or local writable
    /// session. It is invalid for a read-only/validation session.
    ///
    /// # Errors
    ///
    /// Returns an error if the session is read-only or the marker cannot be
    /// durably written.
    pub fn activate_mutable(&mut self) -> Result<()> {
        if self.access != DiskAccess::Writable {
            bail!("cannot activate mutation for a read-only disk session");
        }
        if self.marker_active {
            return Ok(());
        }
        let current_identity = disk_identity_path(&self.disk_path)?;
        if current_identity != self.disk_path {
            bail!(
                "disk path identity changed after the lease was acquired: expected {}, found {}",
                self.disk_path.display(),
                current_identity.display()
            );
        }
        let current_file_identity = current_disk_file_identity(&self.disk_path)?;
        if let Some(expected) = self.file_identity {
            if Some(expected) != current_file_identity {
                bail!(
                    "disk file identity changed before mutation began: {}",
                    self.disk_path.display()
                );
            }
        } else if let Some(current_file_identity) = current_file_identity {
            self.file_identity = Some(current_file_identity);
        }
        match &self.lease {
            SessionLease::Inherited { .. } => {
                bail!("inherited writable disk session was not marked active by its owner")
            }
            SessionLease::Local(lease) => {
                lease.lock_disk(&self.disk_path)?;
                let session = new_session_id()?;
                write_unclean_marker(&self.disk_path, Some(&session))?;
                self.session = Some(session);
                self.marker_active = true;
                Ok(())
            }
        }
    }

    /// Create a temporary child handoff for this lease.
    ///
    /// The session's primary descriptor remains `CLOEXEC`. The handoff file is
    /// mapped to the child's stdin by `Command`, avoiding a process-global
    /// window where an unrelated concurrent spawn could inherit the lease.
    ///
    /// # Errors
    ///
    /// Returns an error if descriptor flags cannot be read or changed.
    pub fn prepare_child_inheritance(&self) -> Result<ChildLeaseInheritance> {
        let file = match &self.lease {
            SessionLease::Inherited { file } => file.try_clone(),
            SessionLease::Local(lease) => {
                lease.lock_disk(&self.disk_path)?;
                lease.handed_to_child.store(true, Ordering::Relaxed);
                let disk = lease
                    .disk
                    .lock()
                    .map_err(|_| anyhow::anyhow!("disk lease lock poisoned"))?;
                disk.as_ref().unwrap_or(&lease.file).try_clone()
            }
        };
        let file = file.context("could not duplicate disk lease for child inheritance")?;
        Ok(ChildLeaseInheritance { file })
    }

    /// Finish after a verified clean teardown, or after proving that no writer
    /// process was successfully started.
    ///
    /// Only the process that locally acquired and activated a writable lease
    /// removes the marker. An inherited child never clears its parent's marker.
    ///
    /// # Errors
    ///
    /// Returns an error if an owned active marker cannot be removed.
    pub fn finish_clean(mut self) -> Result<()> {
        if self.marker_active
            && let SessionLease::Local(lease) = &self.lease
        {
            self.validate_identity()?;
            clear_unclean_marker(&self.disk_path)?;
            lease.unlock();
            self.marker_active = false;
        }
        Ok(())
    }

    /// Finalize maintenance metadata while retaining exclusive ownership.
    /// Finalization runs before marker clearing, so a crash cannot leave an
    /// update intent eligible for metadata restoration beside a bootable disk.
    /// # Errors
    /// Returns identity, marker or finalization errors.
    pub fn finish_clean_with(mut self, finalize: impl FnOnce() -> Result<()>) -> Result<()> {
        self.validate_identity()?;
        let SessionLease::Local(lease) = &self.lease else {
            bail!("maintenance finalization requires an active local writable session");
        };
        if !self.marker_active {
            bail!("maintenance finalization requires an active local writable session");
        }
        finalize()?;
        self.validate_identity()?;
        clear_unclean_marker(&self.disk_path)?;
        lease.unlock();
        self.marker_active = false;
        Ok(())
    }

    /// For a VMM whose owner is gone: record in the marker that this session's
    /// Linux powered off cleanly. The marker still blocks the disk until
    /// [`settle_clean_poweroff`] has checked the record. Call after the last
    /// write to the disk.
    ///
    /// # Errors
    ///
    /// Returns an error, and leaves the marker as it was, for a session that
    /// isn't inherited and active, a marker of another session, a replaced
    /// disk, or a failed write.
    pub fn record_clean_poweroff(self) -> Result<()> {
        if !self.marker_active || !matches!(&self.lease, SessionLease::Inherited { .. }) {
            bail!("only an inherited writable session records a clean power-off");
        }
        let session = self
            .session
            .as_deref()
            .context("the owner's disk marker has no session")?;
        self.validate_identity()?;
        let marker = read_marker(&self.disk_path)?.context("the disk marker is gone")?;
        if marker.state != UNCLEAN
            || marker.disk != self.disk_path.display().to_string()
            || marker.session.as_deref() != Some(session)
        {
            bail!("the disk marker belongs to another session");
        }
        // The disk must be on storage before anything says that it is clean.
        File::open(&self.disk_path)
            .and_then(|disk| disk.sync_all())
            .with_context(|| format!("could not sync {}", self.disk_path.display()))?;
        let owner = marker.owner;
        let marker = dirty_marker_path(&self.disk_path);
        let mut staged = marker.clone().into_os_string();
        staged.push(".new");
        let staged = PathBuf::from(staged);
        let mut file = File::create(&staged)
            .with_context(|| format!("could not write {}", staged.display()))?;
        writeln!(file, "portwyn-session-state={CLEAN_POWEROFF}")?;
        writeln!(file, "disk={}", self.disk_path.display())?;
        writeln!(file, "session={session}")?;
        if let Some(owner) = owner {
            writeln!(file, "owner={owner}")?;
        }
        writeln!(file, "contents={}", disk_contents(&self.disk_path)?)?;
        writeln!(
            file,
            "reason=Linux powered off cleanly after its owner ended"
        )?;
        file.sync_all()?;
        fs::rename(&staged, &marker)
            .with_context(|| format!("could not write {}", marker.display()))?;
        if let Some(parent) = marker.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    }

    /// Finish an uncertain, failed, or forced session without clearing
    /// quarantine. Consuming the value releases any locally owned OS lease.
    pub fn finish_uncertain(self) {
        drop(self);
    }

    #[cfg(test)]
    fn raw_fd(&self) -> RawFd {
        match &self.lease {
            SessionLease::Inherited { file } => file.as_raw_fd(),
            SessionLease::Local(lease) => lease.file.as_raw_fd(),
        }
    }
}

impl DiskRecoverySession {
    /// Keep the exclusive lease in a recovery utility even if its owner dies.
    /// # Errors
    /// Returns identity/quarantine or descriptor duplication errors.
    pub fn prepare_child_inheritance(&self) -> Result<ChildLeaseInheritance> {
        self.verify_identity_and_quarantine()?;
        self.session.prepare_child_inheritance()
    }
    /// Acquire exclusive recovery ownership of an existing quarantined disk.
    ///
    /// # Errors
    ///
    /// Returns an error for live ownership, unsafe identity, missing quarantine,
    /// or a non-regular/missing disk.
    pub fn acquire(disk_path: &Path) -> Result<Self> {
        let session = DiskSession::open_with_inherited_fd_policy(
            disk_path,
            DiskAccess::Writable,
            None,
            true,
        )?;
        if session.reuse_state()? != DiskReuseState::Quarantined {
            bail!(
                "explicit recovery requires a quarantined disk: {}",
                session.disk_path().display()
            );
        }
        let metadata = fs::metadata(session.disk_path()).with_context(|| {
            format!(
                "could not inspect quarantined disk {}",
                session.disk_path().display()
            )
        })?;
        if !metadata.is_file() {
            bail!(
                "quarantined recovery target is not a regular file: {}",
                session.disk_path().display()
            );
        }
        Ok(Self { session })
    }

    #[must_use]
    pub fn disk_path(&self) -> &Path {
        self.session.disk_path()
    }

    /// Revalidate both path identity and the original file object while the
    /// exclusive recovery lease is held.
    ///
    /// # Errors
    ///
    /// Returns an error if the path is replaced, aliased, removed, or loses its
    /// quarantine marker during recovery.
    pub fn verify_identity_and_quarantine(&self) -> Result<()> {
        self.session.validate_identity()?;
        if self.session.reuse_state()? != DiskReuseState::Quarantined {
            bail!(
                "disk quarantine state changed during recovery: {}",
                self.session.disk_path().display()
            );
        }
        Ok(())
    }

    /// Clear quarantine after verified recovery and durably finalize the
    /// caller's recovery record while this lease is still held.
    ///
    /// Finalize while quarantine still blocks all VM starts, then clear it.
    /// Failure leaves quarantine in place. There is no raw clear primitive.
    ///
    /// # Errors
    ///
    /// Returns an error if identity/quarantine changed, marker clearing fails,
    /// or finalization fails.
    pub fn complete_verified_recovery(
        self,
        finalize_recovered_record: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.verify_identity_and_quarantine()?;
        finalize_recovered_record()
            .context("recovery record finalization failed; disk remains quarantined")?;
        self.verify_identity_and_quarantine()?;
        clear_unclean_marker(self.session.disk_path())?;
        if let SessionLease::Local(lease) = &self.session.lease {
            lease.unlock();
        }
        Ok(())
    }
}

/// RAII scope for passing a duplicated disk lease through one child spawn.
#[derive(Debug)]
pub struct ChildLeaseInheritance {
    file: File,
}

impl ChildLeaseInheritance {
    /// # Errors
    /// Returns an error if the lease descriptor cannot be duplicated.
    pub fn try_clone(&self) -> Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
        })
    }
    /// Map the lease to child stdin using the shared protocol key.
    ///
    /// Consuming the handoff transfers its file into `Command`; no descriptor
    /// in the parent has `CLOEXEC` cleared.
    pub fn configure_command(self, command: &mut Command) {
        command.stdin(Stdio::from(self.file));
        command.env(LEASE_FD_ENV, rustix::stdio::raw_stdin().to_string());
    }
}

/// Inspect whether a persistent active/unclean marker exists for a disk.
///
/// # Errors
///
/// Returns an error when marker metadata cannot be inspected.
pub fn disk_reuse_state(disk_path: &Path) -> Result<DiskReuseState> {
    disk_reuse_state_absolute(&disk_identity_path(disk_path)?)
}

/// Remove the marker of a session whose owner ended, if its VMM recorded a
/// clean power-off and the disk is exactly as that VMM left it.
///
/// Returns false, without taking the lease, when there is no such record. A
/// record that doesn't match is turned back into a plain unclean marker.
///
/// # Errors
///
/// Returns an error for a record that doesn't match, a live owner, an unsafe
/// disk path or a failed read or write. The disk stays quarantined.
pub fn settle_clean_poweroff(disk_path: &Path) -> Result<bool> {
    let recorded = |path: &Path| -> Result<Option<Marker>> {
        Ok(read_marker(path)?.filter(|marker| marker.state == CLEAN_POWEROFF))
    };
    if recorded(&disk_identity_path(disk_path)?)?.is_none() {
        return Ok(false);
    }
    let session =
        DiskSession::open_with_inherited_fd_policy(disk_path, DiskAccess::Writable, None, true)?;
    let disk_path = session.disk_path();
    let Some(marker) = recorded(disk_path)? else {
        return Ok(false);
    };
    session.validate_identity()?;
    let matches = marker.session.is_some()
        && marker.disk == disk_path.display().to_string()
        && fs::metadata(disk_path).is_ok_and(|metadata| metadata.is_file())
        && marker.contents == Some(disk_contents(disk_path)?);
    if !matches {
        write_unclean_marker(disk_path, None)?;
        bail!("the recorded clean power-off isn't of this disk as it is now");
    }
    clear_unclean_marker(disk_path)?;
    Ok(true)
}

/// Whether the process that marked this disk active has ended. The disk can
/// still be in use: its VMM shuts Linux down first.
#[must_use]
pub fn owner_has_ended(disk_path: &Path) -> bool {
    disk_identity_path(disk_path)
        .and_then(|path| read_marker(&path))
        .ok()
        .flatten()
        .and_then(|marker| marker.owner)
        .and_then(rustix::process::Pid::from_raw)
        .is_some_and(|owner| {
            rustix::process::test_kill_process(owner) == Err(rustix::io::Errno::SRCH)
        })
}

/// Inspect ownership and quarantine without creating files or mutating state.
///
/// The result is typed: ownership contention and unsafe disk identity are
/// application states, not strings for callers to interpret.
#[must_use]
pub fn inspect_disk(disk_path: &Path) -> DiskInspection {
    let identity = match inspect_disk_identity(disk_path) {
        DiskIdentityInspection::Resolved(path) => path,
        DiskIdentityInspection::Unsafe(message) => {
            return DiskInspection::UnsafeIdentity { message };
        }
        DiskIdentityInspection::Error(message) => {
            return DiskInspection::InspectionError { message };
        }
    };
    let reuse_state = match disk_reuse_state_absolute(&identity) {
        Ok(state) => state,
        Err(error) => {
            return DiskInspection::InspectionError {
                message: format!("{error:#}"),
            };
        }
    };
    for path in [&lock_path_for_identity(&identity), &identity] {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return DiskInspection::InspectionError {
                    message: format!("could not inspect disk lease {}: {error}", path.display()),
                };
            }
        };
        // A shared probe never makes a concurrent inspection or owner look busy.
        match flock(file.as_fd(), FlockOperation::NonBlockingLockShared) {
            Ok(()) => {}
            Err(error)
                if error == rustix::io::Errno::WOULDBLOCK || error == rustix::io::Errno::AGAIN =>
            {
                return DiskInspection::OwnedElsewhere;
            }
            Err(error) => {
                return DiskInspection::InspectionError {
                    message: format!(
                        "could not inspect ownership of disk {}: {error}",
                        identity.display()
                    ),
                };
            }
        }
    }
    DiskInspection::Available { reuse_state }
}

/// Persistent marker path for an active or unclean session.
#[must_use]
pub fn dirty_marker_path(disk_path: &Path) -> PathBuf {
    let mut name = disk_path.file_name().unwrap_or_default().to_os_string();
    name.push(UNCLEAN_MARKER_SUFFIX);
    disk_path.with_file_name(name)
}

#[derive(Debug)]
struct DiskLease {
    /// The lock older versions know. macOS deletes temporary files after
    /// three days, held or not, so the disk itself is locked as well.
    file: File,
    disk: Mutex<Option<File>>,
    /// A child may still use the disk after this lease is dropped.
    handed_to_child: AtomicBool,
}

/// Closing isn't enough: a process that another thread is starting holds a
/// copy of every descriptor until its `exec`, and with it the lock.
impl Drop for DiskLease {
    fn drop(&mut self) {
        if !*self.handed_to_child.get_mut() {
            self.unlock();
        }
    }
}

impl DiskLease {
    fn acquire(disk_path: &Path) -> Result<Self> {
        let lock_path = lock_path_for_identity(disk_path);
        let parent = lock_path
            .parent()
            .context("disk lease path has no parent directory")?;
        fs::create_dir_all(parent).with_context(|| {
            format!("could not create disk-lease directory {}", parent.display())
        })?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("could not open disk lease {}", lock_path.display()))?;
        lock_exclusive_after_release_grace(&file).with_context(|| {
            format!(
                "disk is already owned by another Portwyn process: {}",
                disk_path.display()
            )
        })?;
        let lease = Self {
            file,
            disk: Mutex::new(None),
            handed_to_child: AtomicBool::new(false),
        };
        lease.lock_disk(disk_path)?;
        Ok(lease)
    }

    /// Free the disk for every holder of these descriptors, children included.
    fn unlock(&self) {
        let disk = self
            .disk
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for file in disk.iter().chain([&self.file]) {
            let _ = flock(file.as_fd(), FlockOperation::Unlock);
        }
    }

    /// Lock the disk file now at this path. A disk still to be created, or
    /// one its owner replaced, is locked by the next call.
    fn lock_disk(&self, disk_path: &Path) -> Result<()> {
        let mut held = self
            .disk
            .lock()
            .map_err(|_| anyhow::anyhow!("disk lease lock poisoned"))?;
        if let Some(file) = &*held
            && is_file_at(file, disk_path)?
        {
            return Ok(());
        }
        loop {
            match fs::metadata(disk_path) {
                Ok(metadata) if metadata.is_file() => {}
                Ok(_) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("could not inspect {}", disk_path.display()));
                }
            }
            let mut file = File::open(disk_path)
                .with_context(|| format!("could not open {} to lock it", disk_path.display()))?;
            lock_exclusive_after_release_grace(&file).with_context(|| {
                format!(
                    "disk is already owned by another Portwyn process: {}",
                    disk_path.display()
                )
            })?;
            if is_file_at(&file, disk_path)? {
                // Children receive this as stdin. It must read as empty.
                file.seek(SeekFrom::Start(1 << 62))?;
                *held = Some(file);
                return Ok(());
            }
        }
    }
}

fn is_file_at(file: &File, path: &Path) -> Result<bool> {
    let opened = file.metadata()?;
    match fs::metadata(path) {
        Ok(current) => Ok((current.dev(), current.ino()) == (opened.dev(), opened.ino())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// How long a just-released lease may still look held.
///
/// A lease that went to a child and wasn't finished cleanly is only closed.
/// XNU copies the whole descriptor table into a child before closing its
/// `CLOEXEC` entries, so a process spawned on any thread can still hold it
/// briefly. A concurrent inspection also holds a momentary shared lock. A
/// real owner holds the lease far longer.
const RELEASE_GRACE: Duration = Duration::from_millis(250);

fn lock_exclusive_after_release_grace(file: &File) -> rustix::io::Result<()> {
    let deadline = Instant::now() + RELEASE_GRACE;
    loop {
        match flock(file.as_fd(), FlockOperation::NonBlockingLockExclusive) {
            Err(error)
                if (error == rustix::io::Errno::WOULDBLOCK
                    || error == rustix::io::Errno::AGAIN)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(1));
            }
            result => return result,
        }
    }
}

fn inherited_lease_fd() -> Result<Option<RawFd>> {
    let Some(value) = env::var_os(LEASE_FD_ENV) else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .context("inherited disk-lease fd is not valid UTF-8")?;
    let fd: RawFd = value
        .parse()
        .with_context(|| format!("invalid inherited disk-lease fd: {value}"))?;
    if fd < 0 {
        bail!("inherited disk-lease fd must be non-negative");
    }
    Ok(Some(fd))
}

fn inherited_lease_file(disk_path: &Path, fd: RawFd) -> Result<File> {
    let inherited = PathBuf::from(format!("/dev/fd/{fd}"));
    let inherited_file = File::open(&inherited)
        .with_context(|| format!("inherited disk-lease fd {fd} is not open"))?;
    // A disk that didn't exist yet is still covered by the older lock alone.
    if !is_file_at(&inherited_file, disk_path)?
        && !is_file_at(&inherited_file, &lock_path_for_identity(disk_path))?
    {
        bail!(
            "inherited disk-lease fd {fd} does not match the lease for {}",
            disk_path.display()
        );
    }
    if fd == rustix::stdio::raw_stdin() {
        let dev_null = File::open("/dev/null")
            .context("could not open /dev/null while finalizing inherited disk-lease handoff")?;
        rustix::stdio::dup2_stdin(&dev_null)
            .context("could not release inherited disk lease from VMM stdin")?;
    }
    Ok(inherited_file)
}

fn disk_reuse_state_absolute(disk_path: &Path) -> Result<DiskReuseState> {
    let marker = dirty_marker_path(disk_path);
    match fs::metadata(&marker) {
        Ok(_) => Ok(DiskReuseState::Quarantined),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DiskReuseState::Reusable),
        Err(error) => Err(error).with_context(|| {
            format!(
                "could not inspect disk quarantine marker {}",
                marker.display()
            )
        }),
    }
}

/// The fields of a marker file. Unknown lines are for people.
#[derive(Debug, Default)]
struct Marker {
    state: String,
    disk: String,
    session: Option<String>,
    owner: Option<i32>,
    contents: Option<String>,
}

fn read_marker(disk_path: &Path) -> Result<Option<Marker>> {
    let path = dirty_marker_path(disk_path);
    let mut text = Vec::new();
    match File::open(&path) {
        Ok(file) => file.take(64 * 1024).read_to_end(&mut text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => Err(error),
    }
    .with_context(|| format!("could not read disk quarantine marker {}", path.display()))?;
    let mut marker = Marker::default();
    for (key, value) in String::from_utf8_lossy(&text)
        .lines()
        .filter_map(|line| line.split_once('='))
    {
        match key {
            "portwyn-session-state" => value.clone_into(&mut marker.state),
            "disk" => value.clone_into(&mut marker.disk),
            "session" => marker.session = Some(value.to_owned()),
            "owner" => marker.owner = value.parse().ok(),
            "contents" => marker.contents = Some(value.to_owned()),
            _ => {}
        }
    }
    Ok(Some(marker))
}

fn new_session_id() -> Result<String> {
    use std::fmt::Write as _;
    let mut bytes = [0_u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .context("could not make a disk session ID")?;
    Ok(bytes.iter().fold(String::new(), |mut id, byte| {
        let _ = write!(id, "{byte:02x}");
        id
    }))
}

/// Changes with every write to the disk and with every replacement. The
/// device number isn't in it: it can change when the Mac restarts.
fn disk_contents(disk_path: &Path) -> Result<String> {
    let metadata = fs::metadata(disk_path)
        .with_context(|| format!("could not inspect {}", disk_path.display()))?;
    Ok(format!(
        "{}:{}:{}.{:09}",
        metadata.ino(),
        metadata.size(),
        metadata.mtime(),
        metadata.mtime_nsec()
    ))
}

/// `session` is None for a marker that no VMM may turn into a record.
fn write_unclean_marker(disk_path: &Path, session: Option<&str>) -> Result<()> {
    let marker = dirty_marker_path(disk_path);
    if let Some(parent) = marker.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "could not create disk marker directory {}",
                parent.display()
            )
        })?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&marker)
        .with_context(|| {
            format!(
                "could not write disk quarantine marker {}",
                marker.display()
            )
        })?;
    writeln!(file, "portwyn-session-state={UNCLEAN}")?;
    writeln!(file, "disk={}", disk_path.display())?;
    if let Some(session) = session {
        writeln!(file, "session={session}")?;
        writeln!(file, "owner={}", std::process::id())?;
    }
    writeln!(
        file,
        "reason=mutable disk session active or not yet verified clean"
    )?;
    file.sync_all()
        .with_context(|| format!("could not sync disk quarantine marker {}", marker.display()))?;
    Ok(())
}

fn clear_unclean_marker(disk_path: &Path) -> Result<()> {
    let marker = dirty_marker_path(disk_path);
    match fs::remove_file(&marker) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| {
            format!(
                "could not clear disk quarantine marker {}",
                marker.display()
            )
        }),
    }
}

fn lock_path_for_identity(disk_path: &Path) -> PathBuf {
    let bytes = disk_path.as_os_str().as_encoded_bytes();
    let digest = Sha256::digest(bytes);
    let mut name = String::with_capacity(digest.len() * 2 + LOCK_FILE_SUFFIX.len());
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut name, "{byte:02x}").expect("writing to String cannot fail");
    }
    name.push_str(LOCK_FILE_SUFFIX);
    env::temp_dir().join(LOCK_DIRECTORY_NAME).join(name)
}

fn disk_identity_path(path: &Path) -> Result<PathBuf> {
    match inspect_disk_identity(path) {
        DiskIdentityInspection::Resolved(path) => Ok(path),
        DiskIdentityInspection::Unsafe(message) | DiskIdentityInspection::Error(message) => {
            bail!(message)
        }
    }
}

#[derive(Debug)]
enum DiskIdentityInspection {
    Resolved(PathBuf),
    Unsafe(String),
    Error(String),
}

fn inspect_disk_identity(path: &Path) -> DiskIdentityInspection {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        let current = match env::current_dir() {
            Ok(current) => current,
            Err(error) => {
                return DiskIdentityInspection::Error(format!(
                    "could not resolve current directory for disk lease: {error}"
                ));
            }
        };
        current.join(path)
    };
    match fs::canonicalize(&absolute) {
        Ok(canonical) => match unsafe_identity_reason(&canonical) {
            Ok(Some(message)) => DiskIdentityInspection::Unsafe(message),
            Ok(None) => DiskIdentityInspection::Resolved(canonical),
            Err(error) => DiskIdentityInspection::Error(format!("{error:#}")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match canonicalize_missing_path(&absolute) {
                Ok(path) => DiskIdentityInspection::Resolved(path),
                Err(error) => DiskIdentityInspection::Error(format!("{error:#}")),
            }
        }
        Err(error) => DiskIdentityInspection::Error(format!(
            "could not resolve disk path {}: {error}",
            absolute.display()
        )),
    }
}

fn canonicalize_missing_path(path: &Path) -> Result<PathBuf> {
    let mut ancestor = path;
    let mut missing = Vec::<OsString>::new();
    loop {
        match fs::canonicalize(ancestor) {
            Ok(mut canonical) => {
                for component in missing.iter().rev() {
                    canonical.push(component);
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let component = ancestor.file_name().with_context(|| {
                    format!("could not resolve missing disk path {}", path.display())
                })?;
                missing.push(component.to_os_string());
                ancestor = ancestor.parent().with_context(|| {
                    format!("could not resolve missing disk path {}", path.display())
                })?;
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "could not resolve disk path ancestor {}",
                        ancestor.display()
                    )
                });
            }
        }
    }
}

fn unsafe_identity_reason(path: &Path) -> Result<Option<String>> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("could not inspect disk path identity {}", path.display()))?;
    if metadata.is_file() && metadata.nlink() > 1 {
        return Ok(Some(format!(
            "refusing disk path with multiple hard-link aliases: {}",
            path.display()
        )));
    }
    Ok(None)
}

fn current_disk_file_identity(path: &Path) -> Result<Option<DiskFileIdentity>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(DiskFileIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error)
            .with_context(|| format!("could not inspect disk file identity {}", path.display())),
    }
}

#[cfg(test)]
fn fd_flags(file: &File) -> Result<FdFlags> {
    fcntl_getfd(file.as_fd()).context("could not read disk-lease fd flags")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::{
        thread,
        time::{Duration, Instant},
    };
    use tempfile::tempdir;

    const INHERITED_STDIO_HELPER_DISK_ENV: &str = "PORTWYN_DISK_LEASE_TEST_HELPER_DISK";

    fn reacquire_after_concurrent_forks_quiesce(disk: &Path) -> DiskSession {
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            match DiskSession::open_with_inherited_fd(disk, DiskAccess::Writable, None) {
                Ok(session) => return session,
                Err(_error) if Instant::now() < deadline => {
                    // macOS flock state is inherited across fork. A different
                    // test thread spawning a child may transiently retain this
                    // CLOEXEC fd until that child reaches exec.
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("lease did not release after fork/exec quiesced: {error:#}"),
            }
        }
    }

    #[test]
    fn a_deleted_lock_file_does_not_admit_a_second_owner() {
        use std::io::Read;
        let directory = tempfile::tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        // The disk can be made after the lease is taken.
        let mut first = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        fs::write(&disk, "disk").unwrap();
        first.activate_mutable().unwrap();
        let lock = lock_path_for_identity(first.disk_path());
        fs::remove_file(&lock).unwrap();
        assert_eq!(inspect_disk(&disk), DiskInspection::OwnedElsewhere);
        assert!(DiskSession::acquire(&disk, DiskAccess::ReadOnly).is_err());
        assert!(DiskRecoverySession::acquire(&disk).is_err());
        // The owner can die: its child's descriptor keeps the disk locked.
        let mut child = first.prepare_child_inheritance().unwrap();
        let mut input = String::new();
        child.file.read_to_string(&mut input).unwrap();
        assert_eq!(input, "");
        drop(first);
        let _ = fs::remove_file(&lock);
        assert_eq!(inspect_disk(&disk), DiskInspection::OwnedElsewhere);
        assert!(DiskRecoverySession::acquire(&disk).is_err());
        drop(child);
        DiskRecoverySession::acquire(&disk).unwrap();
    }

    #[test]
    fn a_replaced_disk_is_locked_before_a_child_gets_it() {
        let directory = tempfile::tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        fs::write(&disk, "old").unwrap();
        let first = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap();
        fs::write(directory.path().join("new"), "new").unwrap();
        fs::rename(directory.path().join("new"), &disk).unwrap();
        let _child = first.prepare_child_inheritance().unwrap();
        fs::remove_file(lock_path_for_identity(first.disk_path())).unwrap();
        assert_eq!(inspect_disk(&disk), DiskInspection::OwnedElsewhere);
    }

    #[test]
    fn rejects_a_second_owner_for_the_same_disk_path() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let first = DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).unwrap();
        let SessionLease::Local(first_lease) = &first.lease else {
            unreachable!("locally opened test session must own its lease")
        };
        assert!(
            fd_flags(&first_lease.file)
                .unwrap()
                .contains(FdFlags::CLOEXEC),
            "primary lease fd must never be inherited across exec"
        );
        assert!(DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).is_err());
        drop(first);
        reacquire_after_concurrent_forks_quiesce(&disk);
    }

    #[test]
    fn a_finished_lease_is_free_while_another_process_is_still_starting() {
        // What a child has between fork and exec: a copy of each descriptor.
        fn copies(session: &DiskSession) -> Vec<File> {
            let SessionLease::Local(lease) = &session.lease else {
                unreachable!("locally opened test session must own its lease")
            };
            let disk = lease.disk.lock().unwrap();
            [disk.as_ref().unwrap(), &lease.file]
                .map(|file| file.try_clone().unwrap())
                .into()
        }
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        fs::write(&disk, "disk").unwrap();
        let free = DiskInspection::Available {
            reuse_state: DiskReuseState::Reusable,
        };
        let active = || {
            let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
            session.activate_mutable().unwrap();
            drop(session.prepare_child_inheritance().unwrap());
            session
        };

        let session = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap();
        let _dropped = copies(&session);
        drop(session);
        assert_eq!(inspect_disk(&disk), free);

        let session = active();
        let _clean = copies(&session);
        session.finish_clean().unwrap();
        assert_eq!(inspect_disk(&disk), free);

        let session = active();
        let _finalized = copies(&session);
        session.finish_clean_with(|| Ok(())).unwrap();
        assert_eq!(inspect_disk(&disk), free);

        write_unclean_marker(&disk_identity_path(&disk).unwrap(), None).unwrap();
        let recovery = DiskRecoverySession::acquire(&disk).unwrap();
        drop(recovery.prepare_child_inheritance().unwrap());
        let _recovered = copies(&recovery.session);
        recovery.complete_verified_recovery(|| Ok(())).unwrap();
        assert_eq!(inspect_disk(&disk), free);
    }

    #[test]
    fn a_child_keeps_the_disk_when_its_owner_does_not_finish() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        fs::write(&disk, "disk").unwrap();
        let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        session.activate_mutable().unwrap();
        let child = session.prepare_child_inheritance().unwrap();
        session.finish_uncertain();
        assert_eq!(inspect_disk(&disk), DiskInspection::OwnedElsewhere);
        drop(child);
    }

    #[test]
    fn a_lease_released_moments_ago_can_be_acquired() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let first = DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).unwrap();
        // Inspection must never make the owner or a waiting acquirer look busy.
        assert_eq!(inspect_disk(&disk), DiskInspection::OwnedElsewhere);
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(first);
        });
        DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).unwrap();
        release.join().unwrap();
    }

    #[test]
    fn uncertain_writable_completion_quarantines_but_read_only_can_inspect() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let mut session =
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).unwrap();
        assert_eq!(session.reuse_state().unwrap(), DiskReuseState::Reusable);
        session.activate_mutable().unwrap();
        assert_eq!(session.reuse_state().unwrap(), DiskReuseState::Quarantined);
        session.finish_uncertain();

        assert!(DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).is_err());
        let read_only =
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::ReadOnly, None).unwrap();
        assert_eq!(
            read_only.reuse_state().unwrap(),
            DiskReuseState::Quarantined
        );
        read_only.finish_clean().unwrap();
        assert_eq!(
            disk_reuse_state(&disk).unwrap(),
            DiskReuseState::Quarantined
        );
    }

    #[test]
    fn verified_clean_local_completion_clears_quarantine() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let mut session =
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).unwrap();
        session.activate_mutable().unwrap();
        session.finish_clean().unwrap();
        assert_eq!(disk_reuse_state(&disk).unwrap(), DiskReuseState::Reusable);
    }

    #[test]
    fn inherited_writable_session_requires_parent_marker_and_never_clears_it() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let mut parent =
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, None).unwrap();
        let fd = parent.raw_fd();

        assert!(
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, Some(fd)).is_err()
        );
        parent.activate_mutable().unwrap();
        let child =
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, Some(fd)).unwrap();
        assert_eq!(child.lease_ownership(), DiskLeaseOwnership::Inherited);
        assert!(child.marker_active());
        child.finish_clean().unwrap();
        assert_eq!(
            disk_reuse_state(&disk).unwrap(),
            DiskReuseState::Quarantined
        );

        parent.finish_clean().unwrap();
        assert_eq!(disk_reuse_state(&disk).unwrap(), DiskReuseState::Reusable);
    }

    /// An app that started a VMM and ended: only the VMM's session is left.
    fn orphan(disk: &Path) -> DiskSession {
        let mut app = DiskSession::acquire(disk, DiskAccess::Writable).unwrap();
        app.activate_mutable().unwrap();
        let handoff = app.prepare_child_inheritance().unwrap();
        let fd = handoff.file.as_raw_fd();
        DiskSession::open_with_inherited_fd(disk, DiskAccess::Writable, Some(fd)).unwrap()
    }

    fn orphan_disk() -> (tempfile::TempDir, PathBuf) {
        let directory = tempdir().unwrap();
        // As sessions name it, so that a marker written here differs only
        // where a test wants it to.
        let disk = directory
            .path()
            .canonicalize()
            .unwrap()
            .join("runtime.ext4");
        fs::write(&disk, "linux").unwrap();
        (directory, disk)
    }

    /// Other tests' children can hold a closing lease until they exec.
    fn settle(disk: &Path) -> Result<bool> {
        let deadline = Instant::now() + RELEASE_GRACE;
        while inspect_disk(disk) == DiskInspection::OwnedElsewhere && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        settle_clean_poweroff(disk)
    }

    fn assert_blocked(disk: &Path) {
        assert_eq!(disk_reuse_state(disk).unwrap(), DiskReuseState::Quarantined);
        assert!(DiskSession::acquire(disk, DiskAccess::Writable).is_err());
    }

    #[test]
    fn a_clean_poweroff_without_its_owner_frees_the_disk_once() {
        let (_directory, disk) = orphan_disk();
        let vmm = orphan(&disk);
        fs::write(&disk, "linux wrote this").unwrap();
        vmm.record_clean_poweroff().unwrap();
        // The record alone frees nothing.
        assert_blocked(&disk);
        assert!(settle(&disk).unwrap());
        assert_eq!(disk_reuse_state(&disk).unwrap(), DiskReuseState::Reusable);
        // The next session is killed: the old record must not free the disk.
        drop(orphan(&disk));
        assert!(!settle(&disk).unwrap());
        assert_blocked(&disk);
    }

    #[test]
    fn a_vmm_that_was_killed_or_not_clean_leaves_no_record() {
        let (_directory, disk) = orphan_disk();
        drop(orphan(&disk));
        assert!(!settle(&disk).unwrap());
        assert_blocked(&disk);
        let (_directory, disk) = orphan_disk();
        orphan(&disk).finish_clean().unwrap();
        assert!(!settle(&disk).unwrap());
        assert_blocked(&disk);
    }

    #[test]
    fn a_record_waits_for_the_vmm_to_let_go_of_the_disk() {
        let (_directory, disk) = orphan_disk();
        let vmm = orphan(&disk);
        let held = vmm.prepare_child_inheritance().unwrap();
        vmm.record_clean_poweroff().unwrap();
        assert!(settle_clean_poweroff(&disk).is_err());
        assert_eq!(
            disk_reuse_state(&disk).unwrap(),
            DiskReuseState::Quarantined
        );
        drop(held);
        assert!(settle(&disk).unwrap());
    }

    #[test]
    fn a_record_never_frees_a_disk_that_changed_since() {
        type Change<'a> = (&'a str, &'a dyn Fn(&Path));
        let copy_times = |from: &Path, to: &Path| {
            let modified = fs::metadata(from).unwrap().modified().unwrap();
            let file = OpenOptions::new().write(true).open(to).unwrap();
            file.set_modified(modified).unwrap();
        };
        let changes: [Change; 6] = [
            ("written", &|disk| {
                let mut file = OpenOptions::new().append(true).open(disk).unwrap();
                file.write_all(b"!").unwrap();
            }),
            ("written in place", &|disk| {
                let mut file = OpenOptions::new().write(true).open(disk).unwrap();
                file.write_all(b"L").unwrap();
            }),
            ("grown with its old time", &|disk| {
                let modified = fs::metadata(disk).unwrap().modified().unwrap();
                let mut file = OpenOptions::new().append(true).open(disk).unwrap();
                file.write_all(b"!").unwrap();
                file.set_modified(modified).unwrap();
            }),
            ("a record without a session", &|disk| {
                let marker = dirty_marker_path(disk);
                let text = fs::read_to_string(&marker).unwrap();
                fs::write(&marker, text.replace("\nsession=", "\nold-session=")).unwrap();
            }),
            ("replaced by a copy", &|disk| {
                let copy = disk.with_extension("copy");
                fs::copy(disk, &copy).unwrap();
                copy_times(disk, &copy);
                fs::rename(&copy, disk).unwrap();
            }),
            ("removed", &|disk| fs::remove_file(disk).unwrap()),
        ];
        for (name, change) in changes {
            let (_directory, disk) = orphan_disk();
            orphan(&disk).record_clean_poweroff().unwrap();
            change(&disk);
            assert!(settle(&disk).is_err(), "{name}");
            assert_blocked(&disk);
            // Refused once, the record is gone.
            assert!(!settle(&disk).unwrap(), "{name}");
            assert_blocked(&disk);
        }
    }

    #[test]
    fn a_record_never_frees_another_disk() {
        let (directory, disk) = orphan_disk();
        orphan(&disk).record_clean_poweroff().unwrap();
        let other = directory.path().join("other.ext4");
        fs::write(&other, "linux").unwrap();
        drop(orphan(&other));
        fs::copy(dirty_marker_path(&disk), dirty_marker_path(&other)).unwrap();
        assert!(settle(&other).is_err());
        assert_blocked(&other);
        // Even the same file under another name.
        let moved = directory.path().join("moved.ext4");
        fs::rename(&disk, &moved).unwrap();
        fs::rename(dirty_marker_path(&disk), dirty_marker_path(&moved)).unwrap();
        assert!(settle(&moved).is_err());
        assert_blocked(&moved);
    }

    #[test]
    fn a_vmm_records_only_its_own_session() {
        type Marker<'a> = (&'a str, &'a dyn Fn(&Path));
        let markers: [Marker; 4] = [
            ("another session", &|disk| {
                write_unclean_marker(disk, Some("another")).unwrap();
            }),
            ("no session", &|disk| {
                write_unclean_marker(disk, None).unwrap();
            }),
            ("gone", &|disk| clear_unclean_marker(disk).unwrap()),
            ("another disk", &|disk| {
                let marker = dirty_marker_path(disk);
                let text = fs::read_to_string(&marker).unwrap();
                fs::write(&marker, text.replace("runtime.ext4", "other.ext4")).unwrap();
            }),
        ];
        for (name, change) in markers {
            let (_directory, disk) = orphan_disk();
            let vmm = orphan(&disk);
            change(&disk);
            let before = fs::read(dirty_marker_path(&disk)).ok();
            assert!(vmm.record_clean_poweroff().is_err(), "{name}");
            assert_eq!(fs::read(dirty_marker_path(&disk)).ok(), before, "{name}");
            assert!(!settle(&disk).unwrap(), "{name}");
        }
        // A replaced disk, and sessions that aren't a VMM's.
        let (directory, disk) = orphan_disk();
        let vmm = orphan(&disk);
        let copy = directory.path().join("copy");
        fs::copy(&disk, &copy).unwrap();
        fs::rename(&copy, &disk).unwrap();
        assert!(vmm.record_clean_poweroff().is_err());
        assert!(!settle(&disk).unwrap());
        assert_blocked(&disk);
        let (_directory, disk) = orphan_disk();
        let mut local = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        local.activate_mutable().unwrap();
        assert!(local.record_clean_poweroff().is_err());
        assert!(!settle(&disk).unwrap());
    }

    #[test]
    fn an_app_that_did_not_write_a_session_gets_no_record() {
        let (_directory, disk) = orphan_disk();
        let app = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        // As the Python launchers and older versions write it.
        write_unclean_marker(&disk, None).unwrap();
        let vmm =
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::Writable, Some(app.raw_fd()))
                .unwrap();
        assert!(vmm.record_clean_poweroff().is_err());
        drop(app);
        assert!(!settle(&disk).unwrap());
        assert_blocked(&disk);
    }

    #[test]
    fn knows_an_owner_that_ended_from_one_that_runs() {
        let (_directory, disk) = orphan_disk();
        assert!(!owner_has_ended(&disk));
        let vmm = orphan(&disk);
        assert!(!owner_has_ended(&disk));
        let mut ended = Command::new("/usr/bin/true").spawn().unwrap();
        ended.wait().unwrap();
        let marker = dirty_marker_path(&disk);
        let text = fs::read_to_string(&marker).unwrap().replace(
            &format!("owner={}", std::process::id()),
            &format!("owner={}", ended.id()),
        );
        fs::write(&marker, text).unwrap();
        assert!(owner_has_ended(&disk));
        // Still known while the VMM that recorded its power-off exits.
        vmm.record_clean_poweroff().unwrap();
        assert!(owner_has_ended(&disk));
    }

    #[test]
    fn inherited_fd_must_match_the_exact_path_lease() {
        let directory = tempdir().unwrap();
        let first_disk = directory.path().join("first.ext4");
        let second_disk = directory.path().join("second.ext4");
        let first =
            DiskSession::open_with_inherited_fd(&first_disk, DiskAccess::ReadOnly, None).unwrap();
        let _second =
            DiskSession::open_with_inherited_fd(&second_disk, DiskAccess::ReadOnly, None).unwrap();
        assert!(
            DiskSession::open_with_inherited_fd(
                &second_disk,
                DiskAccess::ReadOnly,
                Some(first.raw_fd())
            )
            .is_err()
        );
    }

    #[test]
    fn child_inheritance_never_changes_the_primary_descriptor_flags() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let session =
            DiskSession::open_with_inherited_fd(&disk, DiskAccess::ReadOnly, None).unwrap();
        let SessionLease::Local(lease) = &session.lease else {
            unreachable!("test session must own its lease")
        };
        let original = fd_flags(&lease.file).unwrap();
        let inheritance = session.prepare_child_inheritance().unwrap();
        assert_eq!(fd_flags(&lease.file).unwrap(), original);
        assert!(
            fd_flags(&inheritance.file)
                .unwrap()
                .contains(FdFlags::CLOEXEC)
        );
        drop(inheritance);
        assert_eq!(fd_flags(&lease.file).unwrap(), original);
    }

    #[test]
    fn symlink_aliases_resolve_to_one_lock_identity() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let alias = directory.path().join("runtime-alias.ext4");
        fs::write(&disk, b"disk").unwrap();
        symlink(&disk, &alias).unwrap();

        let _owner = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap();
        assert!(DiskSession::acquire(&alias, DiskAccess::ReadOnly).is_err());
    }

    #[test]
    fn missing_disk_under_a_symlinked_parent_has_one_lock_identity() {
        let directory = tempdir().unwrap();
        let real_parent = directory.path().join("real");
        let alias_parent = directory.path().join("alias");
        fs::create_dir(&real_parent).unwrap();
        symlink(&real_parent, &alias_parent).unwrap();
        let real_disk = real_parent.join("runtime.ext4");
        let alias_disk = alias_parent.join("runtime.ext4");

        let _owner = DiskSession::acquire(&alias_disk, DiskAccess::ReadOnly).unwrap();
        assert!(DiskSession::acquire(&real_disk, DiskAccess::ReadOnly).is_err());
    }

    #[test]
    fn hard_link_aliases_are_rejected_fail_closed() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let alias = directory.path().join("runtime-hardlink.ext4");
        fs::write(&disk, b"disk").unwrap();
        fs::hard_link(&disk, &alias).unwrap();

        let error = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap_err();
        assert!(error.to_string().contains("hard-link aliases"));
    }

    #[test]
    fn mutable_activation_rejects_a_hard_link_added_after_reservation() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let alias = directory.path().join("runtime-hardlink.ext4");
        let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        fs::write(&disk, b"disk").unwrap();
        fs::hard_link(&disk, &alias).unwrap();

        let error = session.activate_mutable().unwrap_err();

        assert!(error.to_string().contains("hard-link aliases"));
        assert!(!dirty_marker_path(&disk).exists());
    }

    #[test]
    fn mutable_activation_rejects_a_symlink_replacement_after_reservation() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let replacement = directory.path().join("replacement.ext4");
        let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        fs::write(&replacement, b"disk").unwrap();
        symlink(&replacement, &disk).unwrap();

        let error = session.activate_mutable().unwrap_err();

        assert!(error.to_string().contains("disk path identity changed"));
        assert!(!dirty_marker_path(&disk).exists());
    }

    #[test]
    fn child_inheritance_survives_exec_without_exporting_the_primary_fd() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let session = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap();
        let SessionLease::Local(lease) = &session.lease else {
            unreachable!("test session must own its lease")
        };
        let primary_flags = fd_flags(&lease.file).unwrap();
        let inheritance = session.prepare_child_inheritance().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "test \"$PORTWYN_DISK_LEASE_FD\" = 0 && test -e /dev/fd/0",
        ]);
        inheritance.configure_command(&mut command);

        let status = command.status().unwrap();

        assert!(status.success());
        assert_eq!(fd_flags(&lease.file).unwrap(), primary_flags);
    }

    #[test]
    fn inherited_child_fd_keeps_the_lease_alive_after_parent_session_drop() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let session = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap();
        let inheritance = session.prepare_child_inheritance().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 1"]);
        inheritance.configure_command(&mut command);
        let mut child = command.spawn().unwrap();
        drop(command);

        drop(session);
        assert!(DiskSession::acquire(&disk, DiskAccess::ReadOnly).is_err());

        assert!(child.wait().unwrap().success());
        reacquire_after_concurrent_forks_quiesce(&disk);
    }

    #[test]
    fn inherited_stdio_handoff_does_not_leak_lease_to_descendant() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let session = DiskSession::acquire(&disk, DiskAccess::ReadOnly).unwrap();
        let inheritance = session.prepare_child_inheritance().unwrap();
        let mut helper = Command::new(std::env::current_exe().unwrap());
        helper
            .args([
                "--ignored",
                "--exact",
                "tests::inherited_stdio_helper_rearms_cloexec_before_descendant_spawn",
            ])
            .env(INHERITED_STDIO_HELPER_DISK_ENV, &disk);
        inheritance.configure_command(&mut helper);

        let status = helper.status().unwrap();
        drop(helper);
        assert!(status.success());
        drop(session);

        // The helper leaves a one-second descendant alive. If fd 0 or the
        // helper's owned duplicate leaked across that exec, this bounded
        // reacquire would remain blocked until the descendant exited.
        reacquire_after_concurrent_forks_quiesce(&disk);
    }

    #[test]
    #[ignore = "subprocess helper for inherited_stdio_handoff_does_not_leak_lease_to_descendant"]
    fn inherited_stdio_helper_rearms_cloexec_before_descendant_spawn() {
        let Some(disk) = std::env::var_os(INHERITED_STDIO_HELPER_DISK_ENV) else {
            return;
        };
        let session = DiskSession::open(Path::new(&disk), DiskAccess::ReadOnly).unwrap();
        let SessionLease::Inherited { file } = &session.lease else {
            panic!("stdio helper must consume the inherited lease")
        };
        assert!(
            fd_flags(file).unwrap().contains(FdFlags::CLOEXEC),
            "VMM-owned duplicate must not leak to helper processes"
        );

        let status = Command::new("/bin/sh")
            .args(["-c", "sleep 1 </dev/null >/dev/null 2>&1 &"])
            .status()
            .unwrap();
        assert!(status.success());
        drop(session);
    }

    #[test]
    fn read_only_inspection_does_not_create_a_lock_file() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let identity = disk_identity_path(&disk).unwrap();
        let lock = lock_path_for_identity(&identity);
        let _ = fs::remove_file(&lock);

        assert_eq!(
            inspect_disk(&disk),
            DiskInspection::Available {
                reuse_state: DiskReuseState::Reusable
            }
        );
        assert!(!lock.exists());
        assert!(!disk.exists());
    }

    #[test]
    fn inspection_distinguishes_live_owner_from_quarantine() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        session.activate_mutable().unwrap();

        assert_eq!(inspect_disk(&disk), DiskInspection::OwnedElsewhere);
        session.finish_uncertain();
        // A concurrent test's child can hold the closing descriptor until exec.
        let deadline = Instant::now() + RELEASE_GRACE;
        let mut state = inspect_disk(&disk);
        while state == DiskInspection::OwnedElsewhere && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
            state = inspect_disk(&disk);
        }
        assert_eq!(
            state,
            DiskInspection::Available {
                reuse_state: DiskReuseState::Quarantined
            }
        );
    }

    #[test]
    fn inspection_reports_unsafe_identity_without_acquiring_it() {
        let directory = tempdir().unwrap();
        let disk = directory.path().join("runtime.ext4");
        let alias = directory.path().join("runtime-alias.ext4");
        fs::write(&disk, b"disk").unwrap();
        fs::hard_link(&disk, &alias).unwrap();

        assert!(matches!(
            inspect_disk(&disk),
            DiskInspection::UnsafeIdentity { .. }
        ));
    }

    #[test]
    fn maintenance_finalization_retains_lease_and_restores_quarantine_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        fs::write(&disk, vec![0; 4096]).unwrap();
        let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        session.activate_mutable().unwrap();
        assert!(
            session
                .finish_clean_with(|| {
                    assert!(DiskSession::acquire(&disk, DiskAccess::ReadOnly).is_err());
                    bail!("metadata sync failed")
                })
                .is_err()
        );
        assert_eq!(
            disk_reuse_state(&disk).unwrap(),
            DiskReuseState::Quarantined
        );
        DiskRecoverySession::acquire(&disk)
            .unwrap()
            .complete_verified_recovery(|| Ok(()))
            .unwrap();
        let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        session.activate_mutable().unwrap();
        session
            .finish_clean_with(|| {
                assert!(DiskSession::acquire(&disk, DiskAccess::ReadOnly).is_err());
                Ok(())
            })
            .unwrap();
        assert_eq!(disk_reuse_state(&disk).unwrap(), DiskReuseState::Reusable);
    }
}
