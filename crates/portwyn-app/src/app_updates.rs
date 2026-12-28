//! Read signed release feeds and fetch offered disk images into a private
//! folder, checked against the signed size and SHA-256. Nothing downloaded is
//! opened or executed here; `app_install` checks and installs it.
use anyhow::{Context, Result, bail};
use portwyn_core::updates::{
    UpdateChannel, UpdateFeed, UpdateHistory, release_tag, verify_download, verify_feed,
};
use serde::Deserialize;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateConfig {
    pub repository: String,
    pub public_key: String,
    pub key_id: String,
    pub current_version: String,
}

fn channel_of(version: &str) -> Option<UpdateChannel> {
    release_tag(&format!("v{version}"))
        .ok()
        .map(|(_, channel)| channel)
}

/// A verified offer and its release notes. The notes come from the unsigned
/// release list, so they are shown as plain text and never trusted.
#[derive(Debug, Clone)]
pub struct UpdateOffer {
    pub feed: UpdateFeed,
    pub notes: String,
    pub page: Option<String>,
}

/// The installed build's release channel, when it has an update config.
#[must_use]
pub fn installed_channel(config_path: &Path) -> Option<UpdateChannel> {
    let config: UpdateConfig = serde_json::from_slice(&fs::read(config_path).ok()?).ok()?;
    channel_of(&config.current_version)
}

/// The release channel of the running build.
#[must_use]
pub fn build_channel() -> Option<UpdateChannel> {
    channel_of(crate::app_version::current())
}

/// The public repository from the update config, for Help links.
#[must_use]
pub fn repository(config_path: &Path) -> Option<String> {
    let config: UpdateConfig = serde_json::from_slice(&fs::read(config_path).ok()?).ok()?;
    Some(config.repository)
}

/// Private per-user folder for the update record and verified disk images.
fn updates_dir(application_support: &Path) -> Result<PathBuf> {
    let directory = application_support.join("app-updates");
    crate::private_storage::private_dir(&directory)?;
    Ok(directory)
}

fn fetch(url: &str, limit: u64) -> Result<Vec<u8>> {
    let file = tempfile::NamedTempFile::new()?;
    if !curl(url, limit, file.path(), "30")? || file.as_file().metadata()?.len() > limit {
        bail!("update feed download failed");
    }
    Ok(fs::read(file.path())?)
}

/// HTTPS-only download with bounded size; a stalled transfer is abandoned.
fn curl(url: &str, limit: u64, output: &Path, max_time: &str) -> Result<bool> {
    let mut command = portwyn_host_tools::env::command("/usr/bin/curl");
    command
        .args([
            // Ignore ~/.curlrc first: it could add a proxy, output or option.
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "--speed-limit",
            "1024",
            "--speed-time",
            "60",
            "--max-time",
        ])
        .arg(max_time)
        .arg("--max-filesize")
        .arg(limit.to_string())
        .arg("--user-agent")
        .arg("Portwyn-Update-Check")
        .arg("--output")
        .arg(output)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(run(&mut command)?.success())
}

static STOPPED: AtomicBool = AtomicBool::new(false);
static WORKING: AtomicUsize = AtomicUsize::new(0);

/// Held while an update is downloaded or unpacked.
pub struct Work(());

impl Work {
    #[must_use]
    pub fn begin() -> Self {
        WORKING.fetch_add(1, Ordering::AcqRel);
        Self(())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        WORKING.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Portwyn is about to exit: end the helpers and let the work clean up.
pub fn stop(wait: Duration) {
    STOPPED.store(true, Ordering::Release);
    let deadline = Instant::now() + wait;
    while WORKING.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Run a helper, or end it when Portwyn exits.
pub(crate) fn run(command: &mut Command) -> Result<ExitStatus> {
    run_until(command, &STOPPED)
}

fn run_until(command: &mut Command, stopped: &AtomicBool) -> Result<ExitStatus> {
    let mut child = command.spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if stopped.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("update stopped");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn load_history(path: &Path) -> Result<UpdateHistory> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).context("invalid update history")?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(UpdateHistory::default()),
        Err(error) => Err(error.into()),
    }
}

fn save_history(path: &Path, history: &UpdateHistory) -> Result<()> {
    let directory = path.parent().context("invalid update history path")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json::to_vec(history)?)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Download a verified offer into Portwyn's private update folder and check its
/// exact signed size and SHA-256 before returning the path to reveal. A
/// mismatching or partial file is deleted and never shown to the player.
///
/// # Errors
/// Returns an error on network failure, when the bytes differ from the offer,
/// or when the Mac has no room for the image and a copy of the app.
pub fn download(application_support: &Path, offer: &UpdateFeed, app: &Path) -> Result<PathBuf> {
    // The version is SemVer-checked against the signed tag, so it is a safe
    // file name component.
    release_tag(&offer.tag).map_err(anyhow::Error::msg)?;
    let directory = updates_dir(application_support)?;
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Earlier verified images and partial files left by an interrupted run.
        if (name.starts_with("Portwyn-") && name.ends_with(".dmg")) || name.starts_with(".tmp") {
            fs::remove_file(entry.path())?;
        }
    }
    crate::storage_capacity::require_available_bytes(
        &directory,
        room_needed(offer.size, app_bytes(app)),
        "update Portwyn",
    )?;
    let partial = tempfile::NamedTempFile::new_in(&directory)?;
    if !curl(&offer.download_url, offer.size, partial.path(), "7200")? {
        bail!("update download failed");
    }
    verify_download(offer, fs::File::open(partial.path())?).map_err(anyhow::Error::msg)?;
    let target = directory.join(format!("Portwyn-{}.dmg", offer.version));
    partial.persist(&target)?;
    Ok(target)
}

/// The image, the new app beside this one, and the room Linux needs to run.
fn room_needed(image: u64, app: u64) -> u64 {
    image
        .saturating_add(app)
        .saturating_add(portwyn_core::DISK_SPACE_RESERVE_BYTES)
}

fn app_bytes(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !metadata.is_dir() {
        return metadata.len();
    }
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| app_bytes(&entry.path()))
        .sum()
}

struct Release {
    tag: String,
    channel: UpdateChannel,
    notes: String,
}

/// The newest published release `channel` accepts, if it is newer than `installed`.
fn newest_release(
    rows: &[serde_json::Value],
    channel: UpdateChannel,
    installed: &str,
) -> Result<Option<Release>> {
    let installed = release_tag(&format!("v{installed}"))
        .map_err(anyhow::Error::msg)?
        .0;
    Ok(rows
        .iter()
        .filter(|row| row["draft"] == false)
        .filter_map(|row| {
            let tag = row["tag_name"].as_str()?;
            let (version, actual) = release_tag(tag).ok()?;
            let release = Release {
                tag: tag.to_owned(),
                channel: actual,
                notes: row["body"].as_str().unwrap_or_default().to_owned(),
            };
            (channel.accepts(actual) && version > installed).then_some((version, release))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, release)| release))
}

/// All network locations are derived from signed-in-app configuration and tags.
/// The release-list response only discovers candidates; it cannot authorize one.
/// A verified offer below the highest one already seen for this channel is
/// refused (see `UpdateHistory`); a higher one is recorded first.
///
/// # Errors
/// Returns an error on network, trust, configuration or feed validation failures.
pub fn check(
    config_path: &Path,
    application_support: &Path,
    preferences: &portwyn_core::updates::UpdatePreferences,
) -> Result<Option<UpdateOffer>> {
    let config: UpdateConfig = serde_json::from_slice(&fs::read(config_path)?)?;
    let channel = preferences.selected(channel_of(&config.current_version));
    if config.repository.split('/').count() != 2
        || !config
            .repository
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
    {
        bail!("invalid update repository");
    }
    let mut releases = Vec::new();
    for page in 1..=10 {
        let response = fetch(
            &format!(
                "https://api.github.com/repos/{}/releases?per_page=100&page={page}",
                config.repository
            ),
            // 100 releases with long notes.
            8 * 1024 * 1024,
        )?;
        let document: serde_json::Value = serde_json::from_slice(&response)?;
        let rows = document.as_array().context("invalid release list")?;
        releases.extend(rows.iter().cloned());
        if rows.len() < 100 {
            break;
        }
        if page == 10 {
            bail!("release catalogue exceeds the update check limit");
        }
    }
    let Some(Release {
        tag,
        channel: actual,
        notes,
    }) = newest_release(&releases, channel, &config.current_version)?
    else {
        return Ok(None);
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let base = format!(
        "https://github.com/{}/releases/download/{tag}/{}",
        config.repository,
        actual.name()
    );
    let bytes = fetch(&format!("{base}.json"), 65536)?;
    let signature = String::from_utf8(fetch(&format!("{base}.json.sig"), 4096)?)?;
    let feed = verify_feed(
        &bytes,
        &signature,
        &config.public_key,
        &config.key_id,
        &config.repository,
        channel,
        &config.current_version,
        now,
    )
    .map_err(anyhow::Error::msg)?;
    if let Some(offer) = &feed
        && offer.tag != tag
    {
        bail!("feed does not match discovered release");
    }
    if let Some(offer) = &feed {
        let path = updates_dir(application_support)?.join("history.json");
        let mut history = load_history(&path)?;
        if history.admit(channel, offer).map_err(anyhow::Error::msg)? {
            save_history(&path, &history)?;
        }
    }
    Ok(feed.map(|feed| UpdateOffer {
        page: crate::help_links::release_page(&config.repository, &feed.tag),
        notes: plain_notes(&notes),
        feed,
    }))
}

/// The private folder where verified images and the install record live.
///
/// # Errors
/// Returns an error when the folder can't be created privately.
pub fn work_dir(application_support: &Path) -> Result<PathBuf> {
    updates_dir(application_support)
}

/// Release notes as short plain text: no Markdown, HTML comments, or the
/// download header written for the release page.
#[must_use]
pub fn plain_notes(markdown: &str) -> String {
    let mut text = String::new();
    let mut rest = markdown;
    while let Some(start) = rest.find("<!--") {
        text.push_str(&rest[..start]);
        rest = rest[start..]
            .find("-->")
            .map_or("", |end| &rest[start + end + 3..]);
    }
    text.push_str(rest);
    let header = |line: &str| {
        line.contains("/releases/download/")
            || line.contains("/releases/tag/sources-")
            || line.starts_with("You only need Portwyn.dmg")
            || line.starts_with("Free ·")
            || line.starts_with("This is an early test version")
    };
    let mut lines = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if header(line.trim()) {
            continue;
        }
        let line = line.trim_start_matches('#').trim_start();
        let line = strip_links(line).replace("**", "").replace('`', "");
        if line.is_empty() && lines.last().is_none_or(String::is_empty) {
            continue;
        }
        lines.push(line);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let joined = lines.join("\n");
    if joined.chars().count() > 4000 {
        joined.chars().take(4000).collect::<String>() + "…"
    } else {
        joined
    }
}

/// `[text](url)` becomes `text`.
fn strip_links(line: &str) -> String {
    let mut output = String::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else {
            break;
        };
        let Some(end) = rest[close..].find(')').map(|i| close + i) else {
            break;
        };
        output.push_str(&rest[..open]);
        output.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    output.push_str(rest);
    output
}

/// A download size in decimal units, rounded as the release notes are: "54 MB".
#[must_use]
pub fn size_label(bytes: u64) -> String {
    const MB: u64 = 1_000_000;
    if bytes >= 1000 * MB {
        crate::human_bytes(bytes)
    } else {
        format!("{} MB", (bytes + MB / 2).div_euclid(MB).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quitting_ends_a_running_helper() {
        let stopped = AtomicBool::new(false);
        let started = Instant::now();
        std::thread::scope(|scope| {
            let run = scope.spawn(|| run_until(Command::new("/bin/sleep").arg("30"), &stopped));
            std::thread::sleep(Duration::from_millis(100));
            stopped.store(true, Ordering::Release);
            assert!(run.join().unwrap().is_err());
        });
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn an_update_needs_room_for_the_image_the_app_and_the_reserve() {
        let app = tempfile::tempdir().unwrap();
        fs::create_dir(app.path().join("Contents")).unwrap();
        fs::write(app.path().join("Contents/a"), vec![0; 3000]).unwrap();
        assert_eq!(
            room_needed(2000, app_bytes(app.path())),
            5000 + portwyn_core::DISK_SPACE_RESERVE_BYTES
        );
    }

    #[test]
    fn only_a_newer_published_release_of_the_channel_is_offered() {
        let rows = |list: &[(&str, bool)]| {
            list.iter()
                .map(|(tag, draft)| {
                    serde_json::json!({"tag_name": tag, "draft": draft, "body": format!("notes {tag}")})
                })
                .collect::<Vec<_>>()
        };
        let newest = |list, channel, installed| {
            newest_release(&rows(list), channel, installed)
                .unwrap()
                .map(|release| {
                    assert_eq!(release.notes, format!("notes {}", release.tag));
                    release.tag
                })
        };
        let list = [
            ("v0.2.0", false),
            ("v0.10.0", false),
            ("v0.9.0", false),
            ("v0.11.0-alpha.2", false),
            ("v0.12.0", true),
            ("nightly", false),
        ];
        let (stable, alpha) = (UpdateChannel::Stable, UpdateChannel::Alpha);
        assert_eq!(newest(&list, stable, "0.2.0").as_deref(), Some("v0.10.0"));
        assert_eq!(
            newest(&list, alpha, "0.2.0").as_deref(),
            Some("v0.11.0-alpha.2")
        );
        // The same version, or a newer one than was published.
        assert_eq!(newest(&list, stable, "0.10.0"), None);
        assert_eq!(newest(&list, stable, "0.10.1"), None);
        assert_eq!(newest(&[], stable, "0.1.0"), None);
        assert!(newest_release(&[], stable, "unknown").is_err());
    }

    #[test]
    fn an_alpha_build_checks_the_alpha_channel() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("app-updates.json");
        fs::write(
            &config,
            r#"{"repository":"Owner/Portwyn","public_key":"k","key_id":"i","current_version":"0.2.0-alpha.3"}"#,
        )
        .unwrap();
        assert_eq!(installed_channel(&config), Some(UpdateChannel::Alpha));
        assert_eq!(repository(&config).as_deref(), Some("Owner/Portwyn"));
        assert_eq!(
            UpdateChannel::Stable.effective(installed_channel(&config)),
            UpdateChannel::Alpha
        );
        assert_eq!(channel_of("0.2.0"), Some(UpdateChannel::Stable));
        assert_eq!(channel_of("0.2.0-beta.1"), Some(UpdateChannel::Beta));
        assert_eq!(
            installed_channel(&directory.path().join("absent.json")),
            None
        );
    }

    #[test]
    fn release_notes_become_plain_text() {
        let body = "**[Download Portwyn.dmg](https://github.com/o/r/releases/download/v1.0.0/Portwyn.dmg)** (54 MB)\n\n\
                    Free · Mac with Apple silicon (M1 or later) · macOS 26 or later\n\n\
                    You only need Portwyn.dmg. Portwyn downloads the other files itself.\n\n\
                    Source code for this release: [sources-v1.0.0](https://github.com/o/r/releases/tag/sources-v1.0.0)\n\n\
                    <!-- Review before publishing.\nWrite below. -->\n\n\
                    ## What’s new\n\n- **Faster** start, see [the guide](https://x/y).\n- `Retina` is automatic.\n";
        assert_eq!(
            plain_notes(body),
            "What’s new\n\n- Faster start, see the guide.\n- Retina is automatic."
        );
        assert_eq!(plain_notes(""), "");
        assert!(plain_notes(&"a".repeat(5000)).ends_with('…'));
        assert_eq!(size_label(54_147_891), "54 MB");
        assert_eq!(size_label(1), "1 MB");
    }
}
