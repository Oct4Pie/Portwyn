//! Application-facing VM disk availability and recovery state.
//!
//! This module combines app-owned file policy with the shared lease/quarantine
//! contract. It never repairs a filesystem, and clears quarantine only for a
//! recorded clean power-off.

use crate::disk_store::{DefaultDiskFileState, DiskStore};
use portwyn_disk_lease::{
    DiskInspection, DiskReuseState, inspect_disk, owner_has_ended, settle_clean_poweroff,
};
use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
};

/// State a native UI can present before attempting to start the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmDiskState {
    Available {
        path: PathBuf,
    },
    MissingCanCreate {
        path: PathBuf,
    },
    Quarantined {
        path: PathBuf,
    },
    InUse {
        path: PathBuf,
    },
    /// The Portwyn that started Linux crashed or was force-quit, and its VMM
    /// is still shutting Linux down.
    ShuttingDown {
        path: PathBuf,
    },
    InvalidIdentity {
        path: PathBuf,
        message: String,
    },
    InspectionError {
        path: PathBuf,
        message: String,
    },
}

impl VmDiskState {
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Available { path }
            | Self::MissingCanCreate { path }
            | Self::Quarantined { path }
            | Self::InUse { path }
            | Self::ShuttingDown { path }
            | Self::InvalidIdentity { path, .. }
            | Self::InspectionError { path, .. } => path,
        }
    }

    /// Text for a disk Portwyn can't use and can't repair. The cause is in
    /// the state's own message, for the log.
    #[must_use]
    pub const fn unusable_notice(&self) -> Option<&'static str> {
        match self {
            Self::InvalidIdentity { .. } => {
                Some("Portwyn can’t safely use its disk. Choose Help → Report a Problem… for help.")
            }
            Self::InspectionError { .. } => Some(
                "Couldn’t check Portwyn’s disk. Quit Portwyn and open it again. If this keeps happening, choose Help → Report a Problem…",
            ),
            _ => None,
        }
    }

    #[must_use]
    pub const fn requires_recovery(&self) -> bool {
        matches!(self, Self::Quarantined { .. })
    }
}

/// Typed launch refusal used when normal start is blocked by quarantine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskRecoveryRequired {
    path: PathBuf,
}

impl DiskRecoveryRequired {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Display for DiskRecoveryRequired {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(
            "Portwyn’s disk needs repair before it can start. Choose Check Disk or Recover.",
        )
    }
}

impl Error for DiskRecoveryRequired {}

/// Opaque handoff token for a future explicit recovery backend.
///
/// Constructing this token proves only that the controller was stopped and the
/// disk was quarantined at inspection time. It performs no filesystem work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmDiskRecoveryTarget {
    path: PathBuf,
}

impl VmDiskRecoveryTarget {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[must_use]
pub fn inspect_default_vm_disk(disks: &DiskStore) -> VmDiskState {
    let file_state = disks.inspect_default_disk();
    let (path, missing) = match file_state {
        DefaultDiskFileState::Missing(path) => (path, true),
        DefaultDiskFileState::Ready(path) => (path, false),
        DefaultDiskFileState::Invalid { path, message } => {
            return VmDiskState::InvalidIdentity { path, message };
        }
        DefaultDiskFileState::InspectionError { path, message } => {
            return VmDiskState::InspectionError { path, message };
        }
    };

    match inspect_disk(&path) {
        DiskInspection::OwnedElsewhere if owner_has_ended(&path) => {
            VmDiskState::ShuttingDown { path }
        }
        DiskInspection::OwnedElsewhere => VmDiskState::InUse { path },
        DiskInspection::UnsafeIdentity { message } => {
            VmDiskState::InvalidIdentity { path, message }
        }
        DiskInspection::InspectionError { message } => {
            VmDiskState::InspectionError { path, message }
        }
        DiskInspection::Available {
            reuse_state: DiskReuseState::Quarantined,
        } => VmDiskState::Quarantined { path },
        DiskInspection::Available {
            reuse_state: DiskReuseState::Reusable,
        } if missing => VmDiskState::MissingCanCreate { path },
        DiskInspection::Available {
            reuse_state: DiskReuseState::Reusable,
        } => VmDiskState::Available { path },
    }
}

/// The disk's state after freeing it from a session that shut down cleanly
/// once its Portwyn was gone.
#[must_use]
pub fn settled_default_vm_disk(disks: &DiskStore) -> VmDiskState {
    let state = inspect_default_vm_disk(disks);
    let VmDiskState::Quarantined { path } = &state else {
        return state;
    };
    match settle_clean_poweroff(path) {
        Ok(true) => {
            eprintln!("Portwyn's last session shut down cleanly after the app was gone");
            inspect_default_vm_disk(disks)
        }
        Ok(false) => state,
        Err(error) => {
            eprintln!("Portwyn's disk stays quarantined: {error:#}");
            state
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portwyn_disk_lease::{DiskAccess, DiskSession, dirty_marker_path};
    use std::fs;
    use std::{
        thread,
        time::{Duration, Instant},
    };
    use tempfile::tempdir;

    fn store() -> (tempfile::TempDir, DiskStore) {
        let directory = tempdir().unwrap();
        let store = DiskStore::new(directory.path().join("Application Support")).unwrap();
        (directory, store)
    }

    fn write_disk(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7_u8; 512]).unwrap();
    }

    fn wait_for_disk_state(store: &DiskStore, expected: &VmDiskState) {
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            let actual = inspect_default_vm_disk(store);
            if actual == *expected {
                return;
            }
            if Instant::now() >= deadline {
                assert_eq!(&actual, expected);
            }
            // macOS flock ownership is inherited across fork. A parallel test
            // spawning a child can transiently retain a CLOEXEC lease until
            // that child reaches exec, so wait for that safe transient to
            // quiesce rather than weakening production ownership semantics.
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn missing_default_disk_is_creatable_without_creating_it() {
        let (_directory, store) = store();
        let disk = store.default_disk_path();

        assert_eq!(
            inspect_default_vm_disk(&store),
            VmDiskState::MissingCanCreate { path: disk.clone() }
        );
        assert!(!disk.exists());
    }

    #[test]
    fn quarantine_and_live_ownership_are_distinct_states() {
        let (_directory, store) = store();
        let disk = store.default_disk_path();
        write_disk(&disk);
        let mut session = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        session.activate_mutable().unwrap();

        assert_eq!(
            inspect_default_vm_disk(&store),
            VmDiskState::InUse { path: disk.clone() }
        );
        session.finish_uncertain();
        wait_for_disk_state(&store, &VmDiskState::Quarantined { path: disk });
    }

    fn wait_for_file(path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !path.exists() {
            assert!(Instant::now() < deadline, "no {}", path.display());
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Runs in a child process that inherits the disk, as the VMM does.
    #[test]
    fn a_disk_left_by_a_crashed_app_frees_itself_after_a_clean_shutdown() {
        const DISK: &str = "PORTWYN_TEST_ORPHAN_DISK";
        if let Some(disk) = std::env::var_os(DISK) {
            let disk = PathBuf::from(disk);
            let vmm = DiskSession::open(&disk, DiskAccess::Writable).unwrap();
            fs::write(disk.with_extension("running"), "").unwrap();
            wait_for_file(&disk.with_extension("power-off"));
            vmm.record_clean_poweroff().unwrap();
            return;
        }
        let (_directory, store) = store();
        let disk = store.default_disk_path();
        write_disk(&disk);
        let mut app = DiskSession::acquire(&disk, DiskAccess::Writable).unwrap();
        app.activate_mutable().unwrap();
        let mut vmm = std::process::Command::new(std::env::current_exe().unwrap());
        vmm.args([
            "--exact",
            "disk_recovery::tests::a_disk_left_by_a_crashed_app_frees_itself_after_a_clean_shutdown",
        ])
        .env(DISK, &disk);
        app.prepare_child_inheritance()
            .unwrap()
            .configure_command(&mut vmm);
        let mut child = vmm.spawn().unwrap();
        drop((vmm, app));
        wait_for_file(&disk.with_extension("running"));
        // While its owner runs, the disk is another app's.
        assert_eq!(
            settled_default_vm_disk(&store),
            VmDiskState::InUse { path: disk.clone() }
        );
        let mut ended = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        ended.wait().unwrap();
        let marker = dirty_marker_path(&disk);
        let text = fs::read_to_string(&marker).unwrap().replace(
            &format!("owner={}", std::process::id()),
            &format!("owner={}", ended.id()),
        );
        fs::write(&marker, text).unwrap();
        assert_eq!(
            settled_default_vm_disk(&store),
            VmDiskState::ShuttingDown { path: disk.clone() }
        );
        fs::write(disk.with_extension("power-off"), "").unwrap();
        assert!(child.wait().unwrap().success());
        // Another test's child can hold the closing lease until it execs.
        let free = VmDiskState::Available { path: disk };
        let deadline = Instant::now() + Duration::from_secs(10);
        while settled_default_vm_disk(&store) != free && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(settled_default_vm_disk(&store), free);
    }

    #[test]
    fn hard_link_alias_is_invalid_not_owned_or_quarantined() {
        let (_directory, store) = store();
        let disk = store.default_disk_path();
        write_disk(&disk);
        fs::hard_link(&disk, disk.with_file_name("alias.ext4")).unwrap();

        assert!(matches!(
            inspect_default_vm_disk(&store),
            VmDiskState::InvalidIdentity { .. }
        ));
    }
}
