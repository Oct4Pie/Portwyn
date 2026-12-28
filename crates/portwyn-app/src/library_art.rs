//! Steam cover art for the Library, cached on this Mac.
//!
//! Covers come from Steam's public store image host by app id. A miss is
//! remembered for a week so a demo without art is not asked for again.
use anyhow::{Result, ensure};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant, SystemTime};

use portwyn_core::guest_png::{MAX_ICON_BYTES, Rgba, decode_icon};

const HOST: &str = "https://shared.steamstatic.com/store_item_assets/steam/apps";
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const RETRY_AFTER: Duration = Duration::from_secs(7 * 86_400);
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(600);

fn exported_icon(machine: &Path, id: &str) -> Option<Rgba> {
    if !portwyn_core::title_id::valid_title_id(id)
        && !portwyn_core::title_id::valid_discovery_id(id)
    {
        return None;
    }
    let root = portwyn_core::beneath::open_root(machine).ok()?;
    ["guest-control/title-icons", "game-logs/title-icons"]
        .iter()
        .filter_map(|directory| portwyn_core::beneath::open_dirs(&root, Path::new(directory)).ok())
        .find_map(|directory| {
            let bytes = portwyn_core::beneath::read_file(
                &directory,
                OsStr::new(&format!(
                    "{}.png",
                    portwyn_core::title_key::file_name_for(id)
                )),
                MAX_ICON_BYTES as u64,
            )
            .ok()?;
            decode_icon(&bytes)
        })
}

pub const ICON_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(test)]
pub(crate) fn test_png() -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(concat!(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwAB",
            "BAEAX+XDSwAAAABJRU5ErkJggg=="
        ))
        .unwrap()
}

struct IconRequest {
    machine: PathBuf,
    id: String,
    deadline: Instant,
}

impl IconRequest {
    fn read(&self) -> Option<Rgba> {
        if Instant::now() >= self.deadline {
            return None;
        }
        let icon = exported_icon(&self.machine, &self.id)?;
        (Instant::now() < self.deadline).then_some(icon)
    }
}

pub struct IconFetcher {
    requests: SyncSender<IconRequest>,
    pub finished: Receiver<(String, Instant, Option<Rgba>)>,
}

impl IconFetcher {
    #[must_use]
    pub fn start() -> Option<Self> {
        let (requests, incoming) = sync_channel::<IconRequest>(16);
        let (done, finished) = channel();
        std::thread::Builder::new()
            .name("portwyn-library-icons".into())
            .spawn(move || {
                for request in incoming {
                    let icon = request.read();
                    if done.send((request.id, request.deadline, icon)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { requests, finished })
    }

    #[must_use]
    pub fn request(&self, machine: PathBuf, id: String, deadline: Instant) -> bool {
        self.requests
            .try_send(IconRequest {
                machine,
                id,
                deadline,
            })
            .is_ok()
    }
}

/// What a cached cover is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtKind {
    /// Portrait library cover (2:3).
    Cover,
    /// Wide store header, used when a game has no cover.
    Header,
}

fn directory(root: &Path) -> PathBuf {
    root.join("cache").join("library-art")
}

fn path(root: &Path, appid: u32, kind: ArtKind) -> PathBuf {
    directory(root).join(match kind {
        ArtKind::Cover => format!("{appid}.jpg"),
        ArtKind::Header => format!("{appid}-header.jpg"),
    })
}

fn miss_marker(root: &Path, appid: u32) -> PathBuf {
    directory(root).join(format!("{appid}.missing"))
}

/// A cached picture for this app, cover first.
#[must_use]
pub fn cached(root: &Path, appid: u32) -> Option<(PathBuf, ArtKind)> {
    [ArtKind::Cover, ArtKind::Header]
        .into_iter()
        .map(|kind| (path(root, appid, kind), kind))
        .find(|(path, _)| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|m| m.file_type().is_file() && m.len() > 0 && m.len() <= MAX_BYTES)
        })
}

/// Whether a download should be tried now.
#[must_use]
pub fn wanted(root: &Path, appid: u32) -> bool {
    if cached(root, appid).is_some() {
        return false;
    }
    std::fs::metadata(miss_marker(root, appid))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|time| SystemTime::now().duration_since(time).ok())
        .is_none_or(|age| age > RETRY_AFTER)
}

fn image_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF]) || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// False when the server says it has no such picture.
fn download(root: &Path, appid: u32, kind: ArtKind) -> Result<bool> {
    let name = match kind {
        ArtKind::Cover => "library_600x900.jpg",
        ArtKind::Header => "header.jpg",
    };
    let dir = directory(root);
    crate::private_storage::private_dir(&dir)?;
    let file = tempfile::NamedTempFile::new_in(&dir)?;
    let mut command = portwyn_host_tools::env::command("/usr/bin/curl");
    command
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--proto",
            "=https",
            "--connect-timeout",
            "5",
            "--max-time",
            "20",
            "--max-redirs",
            "0",
            "--max-filesize",
            &MAX_BYTES.to_string(),
            "--output",
        ])
        .arg(file.path())
        .args(["--write-out", "%{http_code}"])
        .arg(format!("{HOST}/{appid}/{name}"));
    let status =
        crate::telemetry_store::run_curl(&mut command, &[], &|| true, Duration::from_secs(21))?;
    if matches!(status, 404 | 410) {
        return Ok(false);
    }
    ensure!(status == 200, "{name} for {appid} not downloaded");
    let bytes = std::fs::read(file.path())?;
    ensure!(
        image_bytes(&bytes) && bytes.len() as u64 <= MAX_BYTES,
        "not an image"
    );
    file.persist(path(root, appid, kind))?;
    Ok(true)
}

/// Fetch one app's picture: the cover, else the header. A miss is remembered
/// only when the server has neither; a poor connection is tried again.
/// Returns whether a picture is now cached.
fn fetch(root: &Path, appid: u32) -> bool {
    fetch_with(root, appid, &|kind| download(root, appid, kind))
}

fn fetch_with(root: &Path, appid: u32, get: &dyn Fn(ArtKind) -> Result<bool>) -> bool {
    let mut absent = true;
    for kind in [ArtKind::Cover, ArtKind::Header] {
        match get(kind) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(_) => absent = false,
        }
    }
    if absent {
        let _ = std::fs::write(miss_marker(root, appid), b"");
    }
    false
}

/// A background downloader. Send app ids; each comes back with whether a
/// picture is now cached.
pub struct ArtFetcher {
    requests: Sender<u32>,
    asked: RefCell<BTreeMap<u32, Instant>>,
    pub finished: Receiver<(u32, bool)>,
}

impl ArtFetcher {
    #[must_use]
    pub fn start(root: PathBuf) -> Option<Self> {
        let (requests, incoming) = channel::<u32>();
        let (done, finished) = channel();
        std::thread::Builder::new()
            .name("portwyn-library-art".into())
            .spawn(move || {
                for appid in incoming {
                    let ok = cached(&root, appid).is_some()
                        || (wanted(&root, appid) && fetch(&root, appid));
                    if done.send((appid, ok)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            requests,
            asked: RefCell::default(),
            finished,
        })
    }

    /// Ask for a picture, at most once in ten minutes. Returns whether an
    /// answer will come.
    pub fn request(&self, appid: u32) -> bool {
        let mut asked = self.asked.borrow_mut();
        if asked
            .get(&appid)
            .is_some_and(|at| at.elapsed() < ASK_AGAIN_AFTER)
        {
            return false;
        }
        asked.insert(appid, Instant::now());
        self.requests.send(appid).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_server_can_say_a_picture_does_not_exist() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(directory(temp.path())).unwrap();
        assert!(!fetch_with(temp.path(), 440, &|_| anyhow::bail!("offline")));
        assert!(wanted(temp.path(), 440));
        assert!(!fetch_with(temp.path(), 440, &|_| Ok(false)));
        assert!(!wanted(temp.path(), 440));
    }

    #[test]
    fn exported_icons_refuse_symlinks_and_invalid_ids() {
        let temp = tempfile::tempdir().unwrap();
        let host = temp.path().join("host");
        let share = temp.path().join("guest-control");
        std::fs::create_dir(&host).unwrap();
        std::fs::create_dir(&share).unwrap();
        let png = test_png();
        std::fs::write(host.join("steam-480.png"), &png).unwrap();
        let icons = share.join("title-icons");
        std::os::unix::fs::symlink(&host, &icons).unwrap();
        let read = |id| exported_icon(temp.path(), id).is_some();
        assert!(!read("steam-480"));
        std::fs::remove_file(&icons).unwrap();
        std::fs::create_dir(&icons).unwrap();
        std::os::unix::fs::symlink(host.join("steam-480.png"), icons.join("steam-480.png"))
            .unwrap();
        assert!(!read("steam-480"));
        std::fs::write(icons.join("steam-480.ico"), &png).unwrap();
        assert!(!read("steam-480"));
        std::fs::remove_file(icons.join("steam-480.png")).unwrap();
        std::fs::write(icons.join("steam-480.png"), &png).unwrap();
        assert!(read("steam-480"));
        std::fs::write(share.join("x.png"), &png).unwrap();
        assert!(!read("../x"));
        // Case-stable names: epic-Sugar is epic-+sugar on the share.
        std::fs::write(icons.join("epic-Sugar.png"), &png).unwrap();
        assert!(!read("epic-Sugar"));
        std::fs::write(icons.join("epic-+sugar.png"), &png).unwrap();
        assert!(read("epic-Sugar"));
        let request = IconRequest {
            machine: temp.path().to_path_buf(),
            id: "steam-480".into(),
            deadline: Instant::now(),
        };
        assert!(request.read().is_none());
        let long_id = format!("exe-{}", "f".repeat(65));
        for id in ["..", ".", "", &long_id] {
            std::fs::write(icons.join(format!("{id}.png")), b"guest").unwrap();
            assert!(!read(id), "{id:?}");
        }
        assert!(!read("/"));
    }

    #[test]
    fn cache_prefers_cover_and_remembers_misses() {
        let root = tempfile::tempdir().unwrap();
        assert!(wanted(root.path(), 10));
        std::fs::create_dir_all(directory(root.path())).unwrap();
        std::fs::write(miss_marker(root.path(), 10), b"").unwrap();
        assert!(!wanted(root.path(), 10));
        std::fs::write(path(root.path(), 20, ArtKind::Header), b"\xFF\xD8\xFFx").unwrap();
        assert_eq!(cached(root.path(), 20).unwrap().1, ArtKind::Header);
        std::fs::write(path(root.path(), 20, ArtKind::Cover), b"\xFF\xD8\xFFx").unwrap();
        assert_eq!(cached(root.path(), 20).unwrap().1, ArtKind::Cover);
        assert!(!wanted(root.path(), 20));
        assert!(image_bytes(b"\x89PNG\r\n\x1a\nrest"));
        assert!(!image_bytes(b"<html>"));
    }
}
