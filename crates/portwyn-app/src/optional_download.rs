//! Pinned optional downloads: Linux Games and Heroic.
//!
//! Each package is one file the app bundle pins by URL, SHA-256 and size. The
//! download resumes from a `.part` file and is verified before its owner
//! publishes it. Nothing here opens the package.
use crate::setup_control::{SetupControl, SetupProgress};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub schema_version: u32,
    /// Upstream version, for packages installed in versioned folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub url: String,
    pub sha256: String,
    pub download_bytes: u64,
    pub installed_bytes: u64,
}

impl Requirement {
    /// Read an immutable requirement from the signed app bundle.
    /// # Errors
    /// Rejects unknown schemas, protocols, zero sizes and malformed checksums.
    pub fn read(path: &Path) -> Result<Self> {
        let info = fs::symlink_metadata(path)?;
        ensure!(
            info.is_file() && info.len() <= 4096,
            "invalid download requirement"
        );
        let requirement: Self =
            serde_json::from_slice(&fs::read(path)?).context("invalid download requirement")?;
        requirement.validate()?;
        Ok(requirement)
    }

    /// # Errors
    /// Rejects unknown schemas, protocols, zero sizes and malformed values.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1
                && valid_hash(&self.sha256)
                && (self.url.starts_with("https://") || self.url.starts_with("file://"))
                && self.download_bytes > 0
                && self.installed_bytes > 0
                && self.version.as_deref().is_none_or(valid_version),
            "invalid download requirement"
        );
        Ok(())
    }
}

/// The download failed because the Mac couldn't reach the server.
#[derive(Debug)]
pub struct Offline;

impl std::fmt::Display for Offline {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("no internet connection")
    }
}

impl std::error::Error for Offline {}

#[must_use]
pub fn is_offline(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Offline>().is_some()
}

/// curl exit codes for an unreachable network: DNS, connect, timeout, TLS
/// connect, empty reply, send and receive failures.
const OFFLINE_EXIT_CODES: &[i32] = &[5, 6, 7, 28, 35, 52, 55, 56];

/// Download or resume `<sha256>.part` in `directory` and verify it. Returns
/// the verified file; the caller publishes or extracts it. A mismatching file
/// is deleted.
///
/// `configure` lets tests add a private CA; production uses curl's ordinary
/// trust store and the same HTTPS redirect policy as app updates.
/// # Errors
/// Any I/O, cancellation, network or integrity failure. An unreachable
/// network carries [`Offline`].
pub fn fetch(
    requirement: &Requirement,
    directory: &Path,
    label: &str,
    control: &SetupControl,
    configure: impl Fn(&mut Command),
) -> Result<PathBuf> {
    requirement.validate()?;
    let partial = directory.join(format!("{}.part", requirement.sha256));
    if fs::symlink_metadata(&partial).is_ok() {
        regular_file(&partial)?;
    }
    let mut restarted = false;
    loop {
        let received = fs::metadata(&partial).map_or(0, |m| m.len());
        if received == requirement.download_bytes {
            break;
        }
        if received > requirement.download_bytes {
            // It can never match, and would fail every later try too.
            fs::write(&partial, [])?;
            continue;
        }
        let mut command = portwyn_host_tools::env::command("/usr/bin/curl");
        command
            .args([
                // Ignore ~/.curlrc first: it could add a proxy, output or option.
                "--disable",
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--proto",
                "=https,file",
                "--proto-redir",
                "=https",
                "--connect-timeout",
                "30",
                "--speed-time",
                "60",
                "--speed-limit",
                "1024",
                "--write-out",
                "%{http_code}",
                "--max-filesize",
            ])
            .arg(requirement.download_bytes.to_string())
            .arg("--output")
            .arg(&partial);
        if received > 0 {
            command.args(["--continue-at", "-"]);
        }
        command.arg(&requirement.url);
        configure(&mut command);
        let result = control.run(&mut command, Some((&partial, requirement.download_bytes)))?;
        if result.status.success() {
            break;
        }
        if !restarted && received > 0 && result.status.code() == Some(33) {
            fs::write(&partial, [])?;
            restarted = true;
            continue;
        }
        let error = anyhow::anyhow!(
            "{label} download failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        if result
            .status
            .code()
            .is_some_and(|code| OFFLINE_EXIT_CODES.contains(&code))
        {
            return Err(error.context(Offline));
        }
        return Err(error);
    }
    control.set_progress(SetupProgress::Verifying);
    if !matches(&partial, requirement, control)? {
        fs::remove_file(&partial)?;
        anyhow::bail!("{label} checksum mismatch");
    }
    Ok(partial)
}

/// Whether `path` has the pinned size and SHA-256.
/// # Errors
/// I/O failures and cancellation.
pub fn matches(path: &Path, requirement: &Requirement, control: &SetupControl) -> Result<bool> {
    regular_file(path)?;
    let mut file = fs::File::open(path)?;
    if file.metadata()?.len() != requirement.download_bytes {
        return Ok(false);
    }
    let mut digest = Sha256::new();
    let mut bytes = vec![0; 65536];
    loop {
        control.check_cancelled()?;
        let count = file.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        digest.update(&bytes[..count]);
    }
    Ok(format!("{:x}", digest.finalize()) == requirement.sha256)
}

pub(crate) fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".+~-".contains(&c))
}

fn regular_file(path: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_file(),
        "unsafe download file"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requirement(root: &Path, bytes: &[u8]) -> Requirement {
        let path = root.join("package.deb");
        fs::write(&path, bytes).unwrap();
        Requirement {
            schema_version: 1,
            version: Some("2.22.4".into()),
            url: format!("file://{}", path.display()),
            sha256: format!("{:x}", Sha256::digest(bytes)),
            download_bytes: bytes.len() as u64,
            installed_bytes: 1024,
        }
    }

    #[test]
    fn pins_parse_and_reject_bad_values() {
        let temp = tempfile::tempdir().unwrap();
        let pin = temp.path().join("pin.json");
        let good = serde_json::json!({
            "schema_version": 1, "version": "2.22.4",
            "url": "https://example.org/Heroic-2.22.4-linux-arm64.deb",
            "sha256": "b".repeat(64), "download_bytes": 120, "installed_bytes": 380
        });
        fs::write(&pin, good.to_string()).unwrap();
        let read = Requirement::read(&pin).unwrap();
        assert_eq!(read.version.as_deref(), Some("2.22.4"));
        assert_eq!((read.download_bytes, read.installed_bytes), (120, 380));
        // Linux Games pins carry no version.
        let mut unversioned = good.clone();
        unversioned.as_object_mut().unwrap().remove("version");
        fs::write(&pin, unversioned.to_string()).unwrap();
        assert!(Requirement::read(&pin).unwrap().version.is_none());
        for (key, value) in [
            ("schema_version", serde_json::json!(2)),
            ("url", serde_json::json!("http://example.org/x.deb")),
            ("sha256", serde_json::json!("B".repeat(64))),
            ("sha256", serde_json::json!("b".repeat(63))),
            ("download_bytes", serde_json::json!(0)),
            ("installed_bytes", serde_json::json!(0)),
            ("version", serde_json::json!("../2")),
            ("version", serde_json::json!("")),
            ("extra", serde_json::json!(1)),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            fs::write(&pin, bad.to_string()).unwrap();
            assert!(Requirement::read(&pin).is_err(), "{key}");
        }
        std::os::unix::fs::symlink(temp.path().join("pin.json"), temp.path().join("link.json"))
            .unwrap();
        assert!(Requirement::read(&temp.path().join("link.json")).is_err());
    }

    #[test]
    fn fetch_verifies_size_and_hash_and_resumes() {
        let temp = tempfile::tempdir().unwrap();
        let bytes = vec![7_u8; 100_000];
        let pin = requirement(temp.path(), &bytes);
        let directory = temp.path().join("downloads");
        fs::create_dir(&directory).unwrap();
        // A partial file is resumed.
        fs::write(
            directory.join(format!("{}.part", pin.sha256)),
            &bytes[..4096],
        )
        .unwrap();
        let path = fetch(&pin, &directory, "Test", &SetupControl::default(), |_| {}).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(matches(&path, &pin, &SetupControl::default()).unwrap());

        // One that is too long starts again.
        fs::write(&path, vec![7_u8; 100_001]).unwrap();
        let path = fetch(&pin, &directory, "Test", &SetupControl::default(), |_| {}).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);

        let mut wrong = pin.clone();
        wrong.sha256 = "a".repeat(64);
        let error = fetch(&wrong, &directory, "Test", &SetupControl::default(), |_| {})
            .unwrap_err()
            .to_string();
        assert!(error.contains("checksum mismatch"), "{error}");
        assert!(!directory.join(format!("{}.part", wrong.sha256)).exists());

        let mut short = pin.clone();
        short.download_bytes += 1;
        short.sha256 = "c".repeat(64);
        assert!(fetch(&short, &directory, "Test", &SetupControl::default(), |_| {}).is_err());
        assert!(!matches(&path, &short, &SetupControl::default()).unwrap());
    }

    #[test]
    fn unreachable_servers_are_offline_and_other_failures_are_not() {
        let temp = tempfile::tempdir().unwrap();
        let mut pin = requirement(temp.path(), b"payload");
        // A reserved name that never resolves.
        pin.url = "https://heroic.invalid/Heroic.deb".into();
        let error = fetch(&pin, temp.path(), "Test", &SetupControl::default(), |_| {}).unwrap_err();
        assert!(is_offline(&error), "{error:#}");
        pin.url = format!("file://{}/missing.deb", temp.path().display());
        let error = fetch(&pin, temp.path(), "Test", &SetupControl::default(), |_| {}).unwrap_err();
        assert!(!is_offline(&error), "{error:#}");
    }
}
