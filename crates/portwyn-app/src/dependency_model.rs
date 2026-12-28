//! Per-title component reports and next-launch requests on the dependency share.
//!
//! Only a hash of the guest prefix identity crosses the share. Requests cannot
//! name a guest path. A guest consumes one only for that observed title/prefix.
use anyhow::{Context, Result, ensure};
use portwyn_core::beneath;
use portwyn_core::title_key::TitleKey;
use rustix::fs::{AtFlags, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

pub const COMPONENTS: &[&str] = &["vcrun2022", "d3dx9", "dotnet48", "xna40", "physx"];

/// Confirmed installer blockers in the pinned native ARM64 Runtime 5.
/// The product name a player recognises for a component verb.
#[must_use]
pub fn component_label(verb: &str) -> String {
    if let Some(version) = verb.strip_prefix("vcrun") {
        return format!("Microsoft Visual C++ {version}");
    }
    if verb.starts_with("d3dx9") {
        return "DirectX 9".to_owned();
    }
    match verb {
        "d3dcompiler_43" | "d3dcompiler_47" => "DirectX Shader Compiler",
        "dotnet40" => ".NET Framework 4.0",
        "dotnet48" => ".NET Framework 4.8",
        "xna40" => "XNA Framework 4.0",
        "physx" => "NVIDIA PhysX",
        "openal" => "OpenAL",
        "xact" | "xact_x64" => "DirectX Audio (XACT)",
        other => other,
    }
    .to_owned()
}

/// A game's last component change, in plain words.
#[must_use]
pub fn last_result_label(result: &str) -> &str {
    match result {
        "Prefix observed" => "No changes yet",
        other => other,
    }
}

#[must_use]
pub fn component_blocker(verb: &str) -> Option<&'static str> {
    match verb {
        "physx" => Some("NVIDIA’s PhysX installer doesn’t support Apple silicon yet."),
        _ => None,
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyReport {
    pub format: u32,
    pub appid: Option<u32>,
    pub title_id: Option<String>,
    pub prefix_id: String,
    pub installed: Vec<String>,
    pub last_result: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyRequest {
    pub format: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
    pub prefix_id: String,
    pub action: &'static str,
    pub verbs: Vec<String>,
}

pub struct DependencyModel {
    root: PathBuf,
}

fn report_name(title: &TitleKey) -> String {
    let key = title
        .steam_app_id()
        .map_or_else(|| title.file_name(), |id| id.to_string());
    format!("{key}.json")
}

impl DependencyModel {
    #[must_use]
    pub fn for_disk(disk: &Path) -> Self {
        Self {
            root: disk.with_file_name("dependency-downloads"),
        }
    }

    fn open_share(&self) -> io::Result<OwnedFd> {
        let parent = self
            .root
            .parent()
            .filter(|path| !path.as_os_str().is_empty());
        let parent = beneath::open_root(parent.unwrap_or_else(|| Path::new(".")))?;
        beneath::open_dir(parent, OsStr::new("dependency-downloads"))
    }

    fn read_report(&self, name: &str) -> io::Result<Vec<u8>> {
        let directory = beneath::open_dir(self.open_share()?, OsStr::new("titles"))?;
        beneath::read_file(directory, OsStr::new(name), 32 * 1024)
    }

    /// Read a capped, validated guest component report.
    ///
    /// # Errors
    /// Rejects unsafe files, malformed reports and title/prefix mismatches.
    pub fn report(&self, title: &str) -> Result<Option<DependencyReport>> {
        let key = TitleKey::parse(title).context("invalid title ID")?;
        let bytes = match self.read_report(&report_name(&key)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let report: DependencyReport = serde_json::from_slice(&bytes)?;
        let matches = match key.steam_app_id() {
            Some(appid) => {
                report.format == 1 && report.appid == Some(appid) && report.title_id.is_none()
            }
            None => {
                report.format == 2
                    && report.appid.is_none()
                    && report.title_id.as_deref() == Some(title)
            }
        };
        ensure!(matches, "dependency report identity mismatch");
        ensure!(
            report.prefix_id.len() == 64 && report.prefix_id.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid prefix identity"
        );
        ensure!(
            report.installed.len() <= 128
                && report
                    .installed
                    .iter()
                    .all(|item| item.len() <= 128 && !item.chars().any(char::is_control)),
            "invalid component list"
        );
        ensure!(
            report.last_result.len() <= 512 && !report.last_result.chars().any(char::is_control),
            "invalid dependency result"
        );
        Ok(Some(report))
    }

    /// Queue a visible action for the next launch of the observed prefix.
    /// Reset backs up the prefix in the guest; it never erases the old pfx.
    ///
    /// # Errors
    /// Requires an observed prefix, an allowed verb and no pending request.
    pub fn queue(&self, title: &str, verb: Option<&str>, expected_prefix: &str) -> Result<()> {
        let report = self
            .report(title)?
            .context("Play this game once, then try again.")?;
        ensure!(
            report.prefix_id == expected_prefix,
            "This game’s setup changed. Review the action and try again."
        );
        if let Some(verb) = verb {
            ensure!(COMPONENTS.contains(&verb), "unsupported component");
            if let Some(reason) = component_blocker(verb) {
                anyhow::bail!("{reason}");
            }
        }
        let share = self.open_share()?;
        match rustix::fs::mkdirat(&share, "requests", Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let directory = beneath::open_dir(share, OsStr::new("requests"))?;
        let target = report_name(&TitleKey::parse(title).context("invalid title ID")?);
        let request = DependencyRequest {
            format: report.format,
            appid: report.appid,
            title_id: report.title_id,
            prefix_id: report.prefix_id,
            action: if verb.is_some() { "install" } else { "reset" },
            verbs: verb.into_iter().map(str::to_owned).collect(),
        };
        let bytes = serde_json::to_vec(&request)?;
        let temporary = format!(".{target}-{}.tmp", std::process::id());
        let mut file = std::fs::File::from(rustix::fs::openat(
            &directory,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | beneath::no_follow(),
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = (|| -> Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            // Publish only if there is no request waiting.
            rustix::fs::linkat(
                &directory,
                temporary.as_str(),
                &directory,
                target.as_str(),
                AtFlags::empty(),
            )
            .context("A change is already waiting for this game’s next launch.")?;
            Ok(())
        })();
        let cleanup = rustix::fs::unlinkat(&directory, temporary.as_str(), AtFlags::empty());
        result?;
        cleanup?;
        Ok(())
    }
}

impl DependencyModel {
    /// Cancel an unclaimed next-launch action.
    ///
    /// # Errors
    /// Rejects unsafe directories, invalid titles and nonregular requests.
    pub fn cancel(&self, title: &str) -> Result<()> {
        let title = TitleKey::parse(title).context("invalid title ID")?;
        let directory = self
            .open_share()
            .and_then(|share| beneath::open_dir(share, OsStr::new("requests")));
        let directory = match directory {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let name = report_name(&title);
        match beneath::stat(&directory, OsStr::new(&name)) {
            Ok(info) => ensure!(
                info.kind == beneath::Kind::File,
                "unsafe dependency request"
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        match rustix::fs::unlinkat(&directory, name.as_str(), AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_share_never_follows_files_or_directories() {
        let temp = tempfile::tempdir().unwrap();
        let model = DependencyModel::for_disk(&temp.path().join("runtime.ext4"));
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let record = br#"{"format":1,"appid":123,"prefix_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","installed":[],"last_result":"ready"}"#;
        std::fs::write(outside.join("123.json"), record).unwrap();
        std::fs::create_dir_all(&model.root).unwrap();
        let titles = model.root.join("titles");
        std::os::unix::fs::symlink(&outside, &titles).unwrap();
        assert!(model.report("steam-123").is_err());
        std::fs::remove_file(&titles).unwrap();
        std::fs::create_dir(&titles).unwrap();
        let path = titles.join("123.json");
        std::os::unix::fs::symlink(outside.join("123.json"), &path).unwrap();
        assert!(model.report("steam-123").is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, record).unwrap();
        assert!(model.report("steam-123").unwrap().is_some());

        std::os::unix::fs::symlink(&outside, model.root.join("requests")).unwrap();
        assert!(model.queue("steam-123", None, &"a".repeat(64)).is_err());
        assert!(model.cancel("steam-123").is_err());
        assert_eq!(std::fs::read(outside.join("123.json")).unwrap(), record);
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn requests_require_a_valid_observed_prefix_and_never_name_a_guest_path() {
        let temp = tempfile::tempdir().unwrap();
        let model = DependencyModel::for_disk(&temp.path().join("runtime.ext4"));
        assert!(
            model
                .queue("steam-123", Some("physx"), &"a".repeat(64))
                .is_err()
        );
        std::fs::create_dir_all(model.root.join("titles")).unwrap();
        let report = serde_json::json!({"format":1,"appid":123,"prefix_id":"a".repeat(64),"installed":["physx"],"last_result":"installed"});
        std::fs::write(
            model.root.join("titles/123.json"),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
        assert!(
            model
                .queue("steam-123", Some("renderer=gdi"), &"a".repeat(64))
                .is_err()
        );
        assert!(model.queue("steam-123", None, &"b".repeat(64)).is_err());
        model.queue("steam-123", None, &"a".repeat(64)).unwrap();
        let request = std::fs::read_to_string(model.root.join("requests/123.json")).unwrap();
        assert!(request.contains("\"reset\""));
        assert!(!request.contains("/home/"));
        assert!(
            model
                .queue("steam-123", Some("physx"), &"a".repeat(64))
                .is_err()
        );
        model.cancel("steam-123").unwrap();
        for verb in ["dotnet48", "xna40"] {
            model
                .queue("steam-123", Some(verb), &"a".repeat(64))
                .unwrap();
            model.cancel("steam-123").unwrap();
        }
        let error = model
            .queue("steam-123", Some("physx"), &"a".repeat(64))
            .unwrap_err();
        assert!(error.to_string().contains("PhysX"));
        assert!(!model.root.join("requests/123.json").exists());
        model
            .queue("steam-123", Some("vcrun2022"), &"a".repeat(64))
            .unwrap();
        assert!(model.report("steam-../123").is_err());
    }

    #[test]
    fn heroic_requests_are_bound_to_the_title_and_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let model = DependencyModel::for_disk(&temp.path().join("runtime.ext4"));
        let prefix = "a".repeat(64);
        std::fs::create_dir_all(model.root.join("titles")).unwrap();
        let name = "epic-+sugar.json";
        let path = model.root.join("titles").join(name);
        let report = serde_json::json!({
            "format":2,"title_id":"epic-Sugar","prefix_id":prefix,
            "installed":["vcrun2022"],"last_result":"installed"
        });
        std::fs::write(&path, serde_json::to_vec(&report).unwrap()).unwrap();
        model.queue("epic-Sugar", Some("xna40"), &prefix).unwrap();
        let request: serde_json::Value =
            serde_json::from_slice(&std::fs::read(model.root.join("requests").join(name)).unwrap())
                .unwrap();
        assert_eq!(request["format"], 2);
        assert_eq!(request["title_id"], "epic-Sugar");
        assert_eq!(request["prefix_id"], prefix);
        assert!(request.get("appid").is_none());
        assert!(model.report("epic-sugar").unwrap().is_none());
        model.cancel("epic-Sugar").unwrap();
    }
}
