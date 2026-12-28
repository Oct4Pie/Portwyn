//! Heroic, downloaded the first time it's opened.
//!
//! The pinned `.deb` (`config/heroic.json`) is published as `<sha256>.deb` in
//! `heroic/` on the read-only Settings share, so nothing in the guest can
//! change it. The guest asks for it by writing a nonce to `heroic-request` on
//! the Control share and reads `heroic/status`: `<nonce> downloading <done>
//! <total>`, `<nonce> ready`, `<nonce> offline` or `<nonce> failed`. A root
//! service in the guest verifies the hash again against the image's pin and
//! extracts it into a root-owned versioned folder (`portwyn-heroic-package`).
use crate::{
    optional_download::{self, Requirement},
    setup_control::{SetupControl, SetupProgress},
};
use anyhow::{Context, Result, ensure};
use portwyn_core::beneath;
use std::{
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

pub const DESCRIPTION: &str =
    "Epic, GOG and Amazon games. Portwyn downloads it the first time you open Heroic.";
/// Library note for a Heroic game while Heroic isn't downloaded yet.
pub const NOT_READY: &str = "Open Heroic in Portwyn once to get it ready, then choose Play.";
pub const REQUEST_FILE: &str = "heroic-request";
const DIRECTORY: &str = "heroic";
const STATUS_FILE: &str = "status";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Downloading { received: u64, total: u64 },
    Ready,
    Offline,
    Failed,
}

impl Status {
    #[must_use]
    pub fn from_progress(progress: &SetupProgress, total: u64) -> Self {
        match progress {
            SetupProgress::Downloading { received, total } => Self::Downloading {
                received: *received,
                total: *total,
            },
            SetupProgress::Verifying | SetupProgress::Installing => Self::Downloading {
                received: total,
                total,
            },
            _ => Self::Downloading { received: 0, total },
        }
    }

    #[must_use]
    pub fn from_result(result: &Result<()>) -> Self {
        match result {
            Ok(()) => Self::Ready,
            Err(error) if optional_download::is_offline(error) => Self::Offline,
            Err(_) => Self::Failed,
        }
    }

    fn line(self, nonce: &str) -> String {
        match self {
            Self::Downloading { received, total } => {
                format!("{nonce} downloading {} {total}\n", received.min(total))
            }
            Self::Ready => format!("{nonce} ready\n"),
            Self::Offline => format!("{nonce} offline\n"),
            Self::Failed => format!("{nonce} failed\n"),
        }
    }
}

#[derive(Clone)]
pub struct HeroicPackage {
    settings: PathBuf,
    control: PathBuf,
}

impl HeroicPackage {
    #[must_use]
    pub fn for_disk(disk: &Path) -> Self {
        Self {
            settings: crate::vm_service::guest_settings_dir(disk),
            control: crate::vm_service::guest_control_dir(disk),
        }
    }

    fn directory(&self) -> PathBuf {
        self.settings.join(DIRECTORY)
    }

    fn package(&self, requirement: &Requirement) -> PathBuf {
        self.directory().join(format!("{}.deb", requirement.sha256))
    }

    /// Whether the pinned package is published, by size. Hashes are checked
    /// before publishing, on a guest request and again in the guest.
    /// # Errors
    /// Rejects an unsafe package directory or file.
    pub fn installed(&self, requirement: &Requirement) -> Result<bool> {
        let path = self.package(requirement);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
            Ok(info) => {
                ensure!(info.is_file(), "unsafe Heroic package");
                Ok(info.len() == requirement.download_bytes)
            }
        }
    }

    /// Any published package, including one an earlier app version pinned.
    #[must_use]
    pub fn has_any_package(&self) -> bool {
        fs::read_dir(self.directory()).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_suffix(".deb"))
                    .is_some_and(optional_download::valid_hash)
            })
        })
    }

    /// An earlier package or an interrupted download: resume it at launch so
    /// an app update brings the new Heroic before it's needed.
    #[must_use]
    pub fn needs_download(&self, requirement: &Requirement) -> bool {
        if self.installed(requirement).unwrap_or(true) {
            return false;
        }
        self.has_any_package()
            || self
                .directory()
                .join(format!("{}.part", requirement.sha256))
                .exists()
    }

    /// Download or resume, verify and publish atomically.
    /// # Errors
    /// Any I/O, cancellation, capacity, network or integrity failure.
    pub fn install(&self, requirement: &Requirement, control: &SetupControl) -> Result<()> {
        self.install_with_download_config(requirement, control, |_| {})
    }

    fn install_with_download_config(
        &self,
        requirement: &Requirement,
        control: &SetupControl,
        configure: impl Fn(&mut Command),
    ) -> Result<()> {
        requirement.validate()?;
        crate::storage_retention::real_path(&self.settings)?;
        let directory = self.directory();
        fs::create_dir_all(&directory)?;
        regular_directory(&self.settings)?;
        regular_directory(&directory)?;
        crate::storage_capacity::require_available_bytes(
            &directory,
            requirement.download_bytes.saturating_add(16 * 1024 * 1024),
            "download Heroic",
        )?;
        let partial =
            optional_download::fetch(requirement, &directory, "Heroic", control, configure)?;
        fs::rename(partial, self.package(requirement))?;
        Ok(())
    }

    /// Re-hash the published package; delete it if it no longer matches.
    /// # Errors
    /// I/O failures and cancellation.
    pub fn verify(&self, requirement: &Requirement, control: &SetupControl) -> Result<bool> {
        if !self.installed(requirement)? {
            return Ok(false);
        }
        let path = self.package(requirement);
        if optional_download::matches(&path, requirement, control)? {
            return Ok(true);
        }
        fs::remove_file(path)?;
        Ok(false)
    }

    /// Remove every download. The guest removes its copy at its next start
    /// when no package is published.
    /// # Errors
    /// Refuses a running VM or an unsafe directory.
    pub fn remove(&self, vm_stopped: bool) -> Result<()> {
        ensure!(vm_stopped, "Heroic is in use");
        let directory = self.directory();
        if fs::symlink_metadata(&directory).is_ok() {
            regular_directory(&directory)?;
            fs::remove_dir_all(directory)?;
        }
        Ok(())
    }

    /// Delete packages and partial downloads other than the pinned one once
    /// the guest can no longer be reading them.
    /// # Errors
    /// Rejects unsafe entries or a failed deletion.
    pub fn prune(&self, requirement: &Requirement, vm_stopped: bool) -> Result<()> {
        let directory = self.directory();
        if !vm_stopped || !directory.exists() {
            return Ok(());
        }
        regular_directory(&directory)?;
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some((hash, extension)) = name.split_once('.') else {
                continue;
            };
            if optional_download::valid_hash(hash)
                && hash != requirement.sha256
                && matches!(extension, "deb" | "part")
            {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// Consume the guest's request, returning its nonce.
    /// # Errors
    /// Rejects an unsafe Control share; a malformed request is discarded.
    pub fn take_request(&self) -> Result<Option<String>> {
        let control = match beneath::open_root(&self.control) {
            Ok(control) => control,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let name = OsStr::new(REQUEST_FILE);
        let bytes = match beneath::read_file(&control, name, 256) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            // A link, FIFO or oversized file is still removed below.
            Err(_) => None,
        };
        match rustix::fs::unlinkat(&control, name, rustix::fs::AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        Ok(bytes.and_then(|bytes| {
            let nonce = std::str::from_utf8(&bytes).ok()?.trim();
            valid_nonce(nonce).then(|| nonce.to_owned())
        }))
    }

    /// Publish a status line for the request with `nonce`.
    /// # Errors
    /// Rejects an invalid nonce or a failed write.
    pub fn write_status(&self, nonce: &str, status: Status) -> Result<()> {
        ensure!(valid_nonce(nonce), "invalid Heroic request");
        crate::storage_retention::real_path(&self.settings)?;
        let directory = self.directory();
        fs::create_dir_all(&directory)?;
        regular_directory(&directory)?;
        let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
        temporary.write_all(status.line(nonce).as_bytes())?;
        temporary.flush()?;
        temporary
            .persist(directory.join(STATUS_FILE))
            .context("could not publish Heroic status")?;
        Ok(())
    }
}

fn valid_nonce(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn regular_directory(path: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_dir(),
        "unsafe Heroic directory"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn pin(root: &Path, name: &str, bytes: &[u8]) -> Requirement {
        let path = root.join(name);
        fs::write(&path, bytes).unwrap();
        Requirement {
            schema_version: 1,
            version: Some("2.22.4".into()),
            url: format!("file://{}", path.display()),
            sha256: format!("{:x}", Sha256::digest(bytes)),
            download_bytes: bytes.len() as u64,
            installed_bytes: 4096,
        }
    }

    fn package(root: &Path) -> HeroicPackage {
        HeroicPackage::for_disk(&root.join("machine/runtime.ext4"))
    }

    #[test]
    fn checked_in_pin_is_valid_and_names_its_version() {
        let pin = Requirement::read(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/heroic.json"),
        )
        .unwrap();
        let version = pin.version.as_deref().unwrap();
        assert!(
            pin.url
                .starts_with("https://github.com/Heroic-Games-Launcher/")
        );
        assert!(
            pin.url
                .contains(&format!("/v{version}/Heroic-{version}-linux-arm64.deb"))
        );
        assert!(pin.installed_bytes > pin.download_bytes);
    }

    #[test]
    fn install_update_prune_and_remove() {
        let temp = tempfile::tempdir().unwrap();
        let heroic = package(temp.path());
        let first = pin(temp.path(), "first.deb", b"first package");
        assert!(!heroic.installed(&first).unwrap());
        assert!(!heroic.needs_download(&first));
        heroic.install(&first, &SetupControl::default()).unwrap();
        assert!(heroic.installed(&first).unwrap());
        assert!(heroic.verify(&first, &SetupControl::default()).unwrap());
        assert_eq!(
            fs::read(heroic.directory().join(format!("{}.deb", first.sha256))).unwrap(),
            b"first package"
        );
        // An app update pins a new package; the old one stays until the VM stops.
        let second = pin(temp.path(), "second.deb", b"second package!");
        assert!(heroic.needs_download(&second));
        heroic.install(&second, &SetupControl::default()).unwrap();
        heroic.prune(&second, false).unwrap();
        assert!(heroic.package(&first).exists());
        heroic.prune(&second, true).unwrap();
        assert!(!heroic.package(&first).exists());
        assert!(heroic.installed(&second).unwrap());
        assert!(heroic.remove(false).is_err());
        heroic.remove(true).unwrap();
        assert!(!heroic.installed(&second).unwrap());
        assert!(!heroic.has_any_package());
    }

    #[test]
    fn hash_mismatch_is_rejected_and_never_published() {
        let temp = tempfile::tempdir().unwrap();
        let heroic = package(temp.path());
        let mut bad = pin(temp.path(), "bad.deb", b"tampered");
        bad.sha256 = "a".repeat(64);
        let error = heroic.install(&bad, &SetupControl::default()).unwrap_err();
        assert!(error.to_string().contains("checksum mismatch"), "{error:#}");
        assert!(!heroic.installed(&bad).unwrap());
        assert!(!heroic.has_any_package());
        // A published file that changed later fails verification and goes.
        let good = pin(temp.path(), "good.deb", b"good package");
        heroic.install(&good, &SetupControl::default()).unwrap();
        fs::write(heroic.package(&good), b"bad package!").unwrap();
        assert!(!heroic.verify(&good, &SetupControl::default()).unwrap());
        assert!(!heroic.package(&good).exists());
    }

    #[test]
    fn unsafe_package_paths_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let heroic = package(temp.path());
        let good = pin(temp.path(), "good.deb", b"good package");
        fs::create_dir_all(&heroic.settings).unwrap();
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, heroic.directory()).unwrap();
        assert!(heroic.install(&good, &SetupControl::default()).is_err());
        assert!(heroic.remove(true).is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        fs::remove_file(heroic.directory()).unwrap();
        fs::create_dir(heroic.directory()).unwrap();
        std::os::unix::fs::symlink(temp.path().join("good.deb"), heroic.package(&good)).unwrap();
        assert!(heroic.installed(&good).is_err());
    }

    #[test]
    fn requests_are_consumed_once_and_statuses_carry_their_nonce() {
        let temp = tempfile::tempdir().unwrap();
        let heroic = package(temp.path());
        assert_eq!(heroic.take_request().unwrap(), None);
        fs::create_dir_all(&heroic.control).unwrap();
        let nonce = "0123456789abcdef0123456789abcdef";
        fs::write(heroic.control.join(REQUEST_FILE), format!("{nonce}\n")).unwrap();
        assert_eq!(heroic.take_request().unwrap().as_deref(), Some(nonce));
        assert_eq!(heroic.take_request().unwrap(), None);
        for bad in ["../../etc", "ABCDEF", ""] {
            fs::write(heroic.control.join(REQUEST_FILE), bad).unwrap();
            assert_eq!(heroic.take_request().unwrap(), None, "{bad}");
            assert!(!heroic.control.join(REQUEST_FILE).exists());
        }
        // A planted link is removed, never followed.
        let target = temp.path().join("host-file");
        fs::write(&target, nonce).unwrap();
        std::os::unix::fs::symlink(&target, heroic.control.join(REQUEST_FILE)).unwrap();
        assert_eq!(heroic.take_request().unwrap(), None);
        assert!(target.exists());

        let status = heroic.directory().join(STATUS_FILE);
        for (value, line) in [
            (
                Status::from_progress(
                    &SetupProgress::Downloading {
                        received: 50,
                        total: 200,
                    },
                    200,
                ),
                "downloading 50 200",
            ),
            (
                Status::from_progress(&SetupProgress::Verifying, 200),
                "downloading 200 200",
            ),
            (Status::from_result(&Ok(())), "ready"),
            (
                Status::from_result(&Err(
                    anyhow::anyhow!("x").context(optional_download::Offline)
                )),
                "offline",
            ),
            (
                Status::from_result(&Err(anyhow::anyhow!("checksum"))),
                "failed",
            ),
        ] {
            heroic.write_status(nonce, value).unwrap();
            assert_eq!(
                fs::read_to_string(&status).unwrap(),
                format!("{nonce} {line}\n")
            );
        }
        assert!(heroic.write_status("bad", Status::Ready).is_err());
    }
}
