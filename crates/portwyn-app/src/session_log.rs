//! Private, rotating diagnostics. Never serialize launch environments or control tokens.
use anyhow::{Context, Result};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufWriter, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const PART_BYTES: u64 = 2 * 1024 * 1024;
const PARTS: usize = 4;
/// Setup and the VM each make one per start.
const SESSIONS: usize = 20;
const MARKER_BYTES: u64 = 512 * 1024;
/// Renderer-loss lines go to `failures.log` as well. Per-pipeline markers can
/// push them out of both `output.log` and the marker tail within a minute.
const FAILURE_BYTES: u64 = 256 * 1024;
/// Status lines the app parses at a high rate (every pipeline, every
/// second). `output.log` keeps them; the marker summary would otherwise be
/// rewritten for each one once it is full.
const STATUS_MARKERS: [&str; 6] = [
    "PORTWYN_SHADER_COMPILE:",
    "PORTWYN_PIPELINE_EVENT:",
    "PORTWYN_METAL_CACHE:",
    "PORTWYN_GPL:",
    "PORTWYN_WINDOW_REPORT:",
    "PORTWYN_DISPLAY_REPORT:",
];

#[derive(Debug, Clone)]
pub(crate) struct SessionLog {
    path: PathBuf,
    writer: Arc<Mutex<Writer>>,
}
#[derive(Debug)]
struct Writer {
    file: BufWriter<File>,
    bytes: u64,
    limit: u64,
    private_block: bool,
    markers: BufWriter<File>,
    marker_bytes: u64,
    marker_head: Vec<u8>,
    marker_tail: std::collections::VecDeque<Vec<u8>>,
    marker_head_sealed: bool,
    marker_rewrites: u64,
    failures: File,
    failure_bytes: u64,
    last_window_report: u64,
    last_display_report: Option<std::time::Instant>,
    /// The newest display report not written.
    held_display_report: Option<String>,
}

/// Omit whole lines containing credential fields. Arbitrary user text isn't
/// collected by the app; input tracing is not enabled for ordinary sessions.
pub(crate) fn redact(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if [
        "token",
        "password",
        "passwd",
        "secret",
        "authorization",
        "cookie",
        "private key",
        "private_key",
        "api_key",
        "apikey",
        "credential",
    ]
    .iter()
    .any(|word| lower.contains(word))
        || line.split_whitespace().any(|part| {
            part.split_once("://").is_some_and(|(_, rest)| {
                rest.split('/')
                    .next()
                    .is_some_and(|authority| authority.contains('@'))
            })
        })
    {
        "[credential-bearing diagnostic omitted]".into()
    } else {
        line.to_owned()
    }
}

impl SessionLog {
    pub(crate) fn create(root: &Path) -> Result<Self> {
        crate::private_storage::private_dir(root)?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = root.join(format!("session-{stamp:020}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let file = private_file(&path.join("output.log"))?;
        let markers = private_file(&path.join("markers.log"))?;
        let failures = private_file(&path.join("failures.log"))?;
        prune_sessions(root)?;
        Ok(Self {
            path,
            writer: Arc::new(Mutex::new(Writer {
                file: BufWriter::new(file),
                bytes: 0,
                limit: PART_BYTES,
                private_block: false,
                markers: BufWriter::new(markers),
                marker_bytes: 0,
                marker_head: Vec::new(),
                marker_tail: std::collections::VecDeque::new(),
                marker_head_sealed: false,
                marker_rewrites: 0,
                failures,
                failure_bytes: 0,
                last_window_report: 0,
                last_display_report: None,
                held_display_report: None,
            })),
        })
    }
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
    /// Only host producers use this private directory. Guest rings stay in
    /// the shared diagnostics folder, which renderer workers cannot access.
    pub(crate) fn create_frame_timeline(&self) -> Result<PathBuf> {
        let dir = self.path.join("frame-timeline");
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(dir)
    }
    pub(crate) fn capabilities(
        &self,
        capabilities: &portwyn_core::RuntimeCapabilities,
    ) -> Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(self.path.join("capabilities.json"))?;
        let mut writer = BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, capabilities)?;
        writer.flush()?;
        Ok(())
    }
    pub(crate) fn line(&self, stream: &str, line: &str) -> Result<()> {
        self.lines(stream, &[line])
    }

    /// Flush each pipe read before handing the messages to the controller.
    /// A quiet session must not need another line to make its last log visible.
    pub(crate) fn lines(&self, stream: &str, lines: &[impl AsRef<str>]) -> Result<()> {
        let mut w = self
            .writer
            .lock()
            .map_err(|_| anyhow::anyhow!("session log lock poisoned"))?;
        let result = lines
            .iter()
            .try_for_each(|line| self.write_line(&mut w, stream, line.as_ref()));
        let output = w.file.flush();
        let markers = w.markers.flush();
        result?;
        output?;
        markers?;
        Ok(())
    }

    fn write_line(&self, w: &mut Writer, stream: &str, line: &str) -> Result<()> {
        // The VMM polls window reports every second; keep only those that
        // change more than the ping sample time.
        if let Some(key) = window_report_key(line) {
            if key == w.last_window_report {
                return Ok(());
            }
            w.last_window_report = key;
        }
        // One display report a minute, and the newest one before a renderer
        // failure. The profiler reads them all, from a developer build.
        if !cfg!(feature = "developer-tools")
            && !w.private_block
            && line.trim_start().starts_with("PORTWYN_DISPLAY_REPORT:")
        {
            if w.last_display_report
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60))
            {
                w.held_display_report = Some(line.to_owned());
                return Ok(());
            }
            w.last_display_report = Some(std::time::Instant::now());
            w.held_display_report = None;
        } else if is_renderer_failure(line)
            && let Some(report) = w.held_display_report.take()
        {
            self.write_output(w, &format!("[{stream}] {}\n", redact(&report)))?;
        }
        if line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----") {
            w.private_block = true;
        }
        let safe = if w.private_block {
            "[private key material omitted]".into()
        } else {
            redact(line)
        };
        if line.contains("-----END ") && line.contains("PRIVATE KEY-----") {
            w.private_block = false;
        }
        let text = format!("[{stream}] {safe}\n");
        if is_marker(line) {
            persist_marker(w, text.as_bytes())?;
        }
        if is_renderer_failure(line) && w.failure_bytes + text.len() as u64 <= FAILURE_BYTES {
            w.failures.write_all(text.as_bytes())?;
            w.failure_bytes += text.len() as u64;
        }
        self.write_output(w, &text)
    }

    fn write_output(&self, w: &mut Writer, text: &str) -> Result<()> {
        if w.bytes + text.len() as u64 > w.limit {
            w.file.flush()?;
            let last = self.path.join(format!("output.{}.log", PARTS - 1));
            if last.exists() {
                fs::remove_file(last)?;
            }
            for part in (1..PARTS - 1).rev() {
                let from = self.path.join(format!("output.{part}.log"));
                if from.exists() {
                    fs::rename(from, self.path.join(format!("output.{}.log", part + 1)))?;
                }
            }
            fs::rename(self.path.join("output.log"), self.path.join("output.1.log"))?;
            w.file = BufWriter::new(private_file(&self.path.join("output.log"))?);
            w.bytes = 0;
        }
        w.file
            .write_all(text.as_bytes())
            .context("could not persist session output")?;
        w.bytes += text.len() as u64;
        Ok(())
    }
    pub(crate) fn summary(&self, text: &str) -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(self.path.join("session.txt"))?;
        let mut private_block = false;
        let safe = text
            .lines()
            .map(|line| {
                if line.contains("-----BEGIN ") && line.contains("PRIVATE KEY-----") {
                    private_block = true;
                }
                let safe = if private_block {
                    "[private key material omitted]".into()
                } else {
                    redact(line)
                };
                if line.contains("-----END ") && line.contains("PRIVATE KEY-----") {
                    private_block = false;
                }
                safe
            })
            .collect::<Vec<_>>()
            .join("\n");
        file.write_all(safe.as_bytes())?;
        file.sync_data()?;
        Ok(())
    }
}

pub(crate) fn prune_sessions(root: &Path) -> Result<()> {
    crate::storage_retention::real_path(root)?;
    if !root.try_exists()? {
        return Ok(());
    }
    let mut sessions = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && known_session(&entry.path())? {
            sessions.push(entry);
        }
    }
    sessions.sort_by_key(std::fs::DirEntry::file_name);
    let remove = sessions.len().saturating_sub(SESSIONS);
    for entry in sessions.into_iter().take(remove) {
        crate::storage_retention::remove(&entry.path())?;
    }
    Ok(())
}

/// The VM session log folder a game session ran in: the newest kept folder
/// created at or before `started_unix_seconds`. `None` once it was pruned.
pub(crate) fn folder_for(root: &Path, started_unix_seconds: u64) -> Result<Option<PathBuf>> {
    crate::storage_retention::real_path(root)?;
    if !root.try_exists()? {
        return Ok(None);
    }
    let limit = u128::from(started_unix_seconds).saturating_add(1) * 1_000_000_000;
    let mut best: Option<(u128, PathBuf)> = None;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !known_session(&entry.path())? {
            continue;
        }
        let stamp = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_prefix("session-"))
            .and_then(|n| n.split_once('-'))
            .and_then(|(stamp, _)| stamp.parse::<u128>().ok());
        if let Some(stamp) = stamp.filter(|stamp| *stamp < limit)
            && best.as_ref().is_none_or(|(newest, _)| stamp > *newest)
        {
            best = Some((stamp, entry.path()));
        }
    }
    Ok(best.map(|(_, path)| path))
}

fn timeline_ring(name: &str) -> bool {
    let Some((id, slot)) = name.strip_suffix(".bin").and_then(|s| s.split_once(".ft")) else {
        return false;
    };
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && matches!(slot.as_bytes(), [b'0'..=b'9'] | [b'1', b'0' | b'1'])
}

fn known_session(path: &Path) -> Result<bool> {
    let Some(name) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("session-"))
    else {
        return Ok(false);
    };
    if !name.split_once('-').is_some_and(|(stamp, pid)| {
        stamp.len() >= 20
            && stamp.bytes().all(|c| c.is_ascii_digit())
            && !pid.is_empty()
            && pid.bytes().all(|c| c.is_ascii_digit())
    }) {
        return Ok(false);
    }
    // Finder leaves one in a folder the player opened.
    let finder = |entry: &fs::DirEntry| entry.file_name() == ".DS_Store";
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && finder(&entry) {
            continue;
        }
        if entry.file_type()?.is_dir() && entry.file_name() == "frame-timeline" {
            for ring in fs::read_dir(entry.path())? {
                let ring = ring?;
                if ring.file_type()?.is_file() && finder(&ring) {
                    continue;
                }
                if !ring.file_type()?.is_file()
                    || !ring.file_name().to_str().is_some_and(timeline_ring)
                {
                    return Ok(false);
                }
            }
            continue;
        }
        if !entry.file_type()?.is_file()
            || !entry.file_name().to_str().is_some_and(|n| {
                [
                    "output.log",
                    "output.1.log",
                    "output.2.log",
                    "output.3.log",
                    "markers.log",
                    "failures.log",
                    "session.txt",
                    "capabilities.json",
                ]
                .contains(&n)
            })
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn persist_marker(w: &mut Writer, text: &[u8]) -> std::io::Result<()> {
    if text.len() as u64 > MARKER_BYTES / 2 {
        return Ok(());
    }
    if !w.marker_head_sealed && (w.marker_head.len() + text.len()) as u64 <= MARKER_BYTES / 4 {
        w.marker_head.extend_from_slice(text);
    } else {
        w.marker_head_sealed = true;
        w.marker_tail.push_back(text.to_vec());
    }
    w.marker_bytes += text.len() as u64;
    if w.marker_bytes > MARKER_BYTES {
        // Trim a quarter at once: one rewrite per 128 KiB of markers, not one
        // per line on the thread that drains the VMM's output pipe.
        while w.marker_bytes > MARKER_BYTES * 3 / 4 {
            let Some(old) = w.marker_tail.pop_front() else {
                break;
            };
            w.marker_bytes -= old.len() as u64;
        }
        let mut retained = w.marker_head.clone();
        for line in &w.marker_tail {
            retained.extend_from_slice(line);
        }
        w.marker_rewrites += 1;
        // Seek flushes any earlier lines from this batch before truncation.
        w.markers.seek(SeekFrom::Start(0))?;
        w.markers.get_ref().set_len(0)?;
        w.markers.write_all(&retained)
    } else {
        w.markers.write_all(text)
    }
}

fn window_report_key(line: &str) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let report = line.trim_start().strip_prefix("PORTWYN_WINDOW_REPORT:")?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let key = "\"window_ping\":{";
    match report.find(key) {
        Some(start) => {
            let body = start + key.len() - 1;
            let end = report[body..]
                .find('}')
                .map_or(report.len(), |end| body + end + 1);
            (&report[..start], &report[end..]).hash(&mut hasher);
            // Ping state changes are kept; only the sample and reply times move.
            match serde_json::from_str::<portwyn_protocol::WindowPing>(&report[body..end]) {
                Ok(ping) => (
                    ping.window_id,
                    ping.unresponsive_since_ms,
                    ping.last_reply_ms.is_some(),
                )
                    .hash(&mut hasher),
                Err(_) => report[body..end].hash(&mut hasher),
            }
        }
        None => report.hash(&mut hasher),
    }
    Some(hasher.finish() | 1)
}

fn is_marker(line: &str) -> bool {
    let line = line.trim_start();
    // Ordinary future progress is accounted for by the pipe reader and
    // retained in output.log. Keep failures, skips and uncommon results here.
    if line.starts_with("PORTWYN_PIPELINE_FUTURE:")
        && portwyn_core::PipelineFutureEvent::from_log_line(line).is_some_and(|event| {
            use portwyn_core::PipelineFuturePhase as Phase;
            event.result == 0
                && matches!(
                    event.phase,
                    Phase::Enqueue
                        | Phase::Begin
                        | Phase::End
                        | Phase::Ready
                        | Phase::Wait
                        | Phase::Retire
                )
        })
    {
        return false;
    }
    (line.starts_with("PORTWYN_") && !STATUS_MARKERS.iter().any(|status| line.starts_with(status)))
        || portwyn_core::GuestSessionFailure::from_log_line(line).is_some()
}
/// Renderer worker exits and context losses, with the vkr error that caused
/// them. These are rare; ordinary vkr chatter stays in `output.log`.
fn is_renderer_failure(line: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with(portwyn_core::GRAPHICS_CONTEXT_FAILURE_PREFIX)
        || line.starts_with("PORTWYN_GRAPHICS_CONTEXT_DESTROYED_AFTER_LOSS:")
        || line.starts_with("virtio-gpu renderer worker for context ")
    {
        return true;
    }
    line.contains("virgl_render_server[")
        && [
            "exited with status",
            "DIED on signal",
            "resulted in CS error",
            "fatal ring command stream error",
            "failed to set reply stream",
        ]
        .iter()
        .any(|needle| line.contains(needle))
}
/// Graphics and VM switches only; the rest of the launch environment stays out.
const SETTINGS_PREFIXES: [&str; 16] = [
    "PORTWYN_KK_",
    "PORTWYN_VKR_",
    "PORTWYN_VENUS_",
    "PORTWYN_NPT_",
    "PORTWYN_MVK_",
    "PORTWYN_RENDERER_",
    "PORTWYN_VIRTIO_",
    "PORTWYN_EXPERIMENTAL_",
    "PORTWYN_DEBUG_",
    "MESA_",
    "MVK_",
    "MTL_",
    "VN_",
    "VK_",
    "VIRGL_",
    "DYLD_",
];

/// `PORTWYN_HOST_SETTINGS`: the switches the VMM child gets, and those Home has
/// that never reach it (the VMM environment is rebuilt from an allowlist).
pub(crate) fn host_settings_line(
    child: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    home: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> String {
    let selected = |key: &std::ffi::OsStr| {
        key.to_str()
            .is_some_and(|key| SETTINGS_PREFIXES.iter().any(|p| key.starts_with(p)))
    };
    let child: std::collections::BTreeMap<_, _> =
        child.into_iter().filter(|(key, _)| selected(key)).collect();
    let home_only: std::collections::BTreeSet<_> = home
        .into_iter()
        .filter(|(key, value)| selected(key) && child.get(key) != Some(value))
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();
    let child: serde_json::Map<_, _> = child
        .iter()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into(),
            )
        })
        .collect();
    format!(
        "PORTWYN_HOST_SETTINGS:{}",
        serde_json::json!({"vmm": child, "home_only": home_only})
    )
}

fn private_file(path: &Path) -> std::io::Result<File> {
    crate::private_storage::create_private_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn host_settings_line_lists_child_switches_and_home_only_ones() {
        let pairs = |items: &[(&str, &str)]| -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
            items
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect()
        };
        let line = host_settings_line(
            pairs(&[
                ("PORTWYN_KK_MSC_LEAN", "1"),
                ("VK_DRIVER_FILES", "/a/kk.json"),
                ("HOME", "/Users/portwyn"),
            ]),
            pairs(&[
                ("PORTWYN_KK_MSC_LEAN", "1"),
                ("PORTWYN_KK_DRAW_SKIP", "1"),
                ("VK_DRIVER_FILES", "/opt/homebrew/mvk.json"),
                ("PATH", "/usr/bin"),
            ]),
        );
        let json: serde_json::Value =
            serde_json::from_str(line.strip_prefix("PORTWYN_HOST_SETTINGS:").unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "vmm": {"PORTWYN_KK_MSC_LEAN": "1", "VK_DRIVER_FILES": "/a/kk.json"},
                "home_only": ["PORTWYN_KK_DRAW_SKIP", "VK_DRIVER_FILES"],
            })
        );
        assert!(is_marker(&line));
    }
    #[test]
    fn window_reports_that_differ_only_by_ping_are_written_once() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        let report = |ping: u64, title: &str| {
            format!(
                r#"PORTWYN_WINDOW_REPORT:{{"windows":[{{"title":"{title}"}}],"window_ping":{{"sample_ms":{ping},"window_id":"a:1"}},"error":false}}"#
            )
        };
        for line in [
            report(1, "Game"),
            report(2, "Game"),
            report(3, "Menu"),
            report(4, "Menu"),
        ] {
            log.line("stderr", &line).unwrap();
        }
        log.line("stderr", "PORTWYN_WINDOW_REPORT:{\"windows\":[]}")
            .unwrap();
        let output = fs::read_to_string(log.path().join("output.log")).unwrap();
        assert_eq!(output.matches("PORTWYN_WINDOW_REPORT").count(), 3);
        assert!(output.contains("\"sample_ms\":1,") && output.contains("\"sample_ms\":3,"));
    }

    #[test]
    #[cfg(not(feature = "developer-tools"))]
    fn display_reports_are_written_once_a_minute_and_before_a_failure() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        for fps in 1..=20 {
            log.line("stderr", &format!("PORTWYN_DISPLAY_REPORT:{{\"n\":{fps}}}"))
                .unwrap();
        }
        log.line("stderr", "virtio-gpu renderer worker for context 3 ended")
            .unwrap();
        let text = fs::read_to_string(log.path().join("output.log")).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].ends_with("{\"n\":1}") && lines[1].ends_with("{\"n\":20}"));
    }

    #[test]
    fn window_reports_keep_ping_state_changes() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        let report = |sample: u64, since: Option<u64>, reply: u64| {
            let since = since.map_or("null".to_owned(), |at| at.to_string());
            format!(
                r#"PORTWYN_WINDOW_REPORT:{{"windows":[],"window_ping":{{"window_id":"a:1","sample_ms":{sample},"unresponsive_since_ms":{since},"last_reply_ms":{reply}}}}}"#
            )
        };
        for line in [
            report(1000, None, 1000),
            report(2000, None, 2000),
            report(8000, Some(2500), 2000),
            report(9000, Some(2500), 2000),
            report(10_000, None, 10_000),
        ] {
            log.line("stderr", &line).unwrap();
        }
        let output = fs::read_to_string(log.path().join("output.log")).unwrap();
        assert_eq!(output.matches("PORTWYN_WINDOW_REPORT").count(), 3);
        for sample in ["1000", "8000", "10000"] {
            assert!(output.contains(&format!("\"sample_ms\":{sample},")));
        }
    }

    #[test]
    fn rotation_only_accepts_known_private_timeline_rings() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        let dir = log.create_frame_timeline().unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        fs::write(dir.join(format!("{id}.ft11.bin")), []).unwrap();
        assert!(known_session(log.path()).unwrap());
        for name in [
            format!("{id}.ft12.bin"),
            "other.ft0.bin".into(),
            "note".into(),
        ] {
            let file = dir.join(name);
            fs::write(&file, []).unwrap();
            assert!(!known_session(log.path()).unwrap());
            fs::remove_file(file).unwrap();
        }
        std::os::unix::fs::symlink("elsewhere", dir.join(format!("{id}.ft0.bin"))).unwrap();
        assert!(!known_session(log.path()).unwrap());
    }

    #[test]
    fn a_session_folder_opened_in_finder_still_rotates() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..SESSIONS + 2 {
            let path = root.path().join(format!("session-{n:020}-123"));
            fs::create_dir_all(path.join("frame-timeline")).unwrap();
            fs::write(path.join(".DS_Store"), b"finder").unwrap();
            fs::write(path.join("frame-timeline/.DS_Store"), b"finder").unwrap();
        }
        prune_sessions(root.path()).unwrap();
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), SESSIONS);
    }

    #[test]
    fn session_rotation_preserves_unknown_and_symlinked_entries() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..SESSIONS + 2 {
            let path = root.path().join(format!("session-{n:020}-123"));
            fs::create_dir(&path).unwrap();
            fs::write(path.join("output.log"), b"diagnostic").unwrap();
        }
        let unknown = root.path().join("session-unknown");
        fs::create_dir(&unknown).unwrap();
        let malformed = root.path().join("session-00000000000000000000-456");
        fs::create_dir(&malformed).unwrap();
        fs::write(malformed.join("save.dat"), b"save").unwrap();
        let linked = root.path().join("session-00000000000000000000-789");
        std::os::unix::fs::symlink(&unknown, &linked).unwrap();
        prune_sessions(root.path()).unwrap();
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), SESSIONS + 3);
        assert!(unknown.exists());
        assert!(malformed.join("save.dat").exists());
        assert!(linked.is_symlink());
    }
    #[test]
    fn a_game_session_finds_the_log_folder_it_ran_in() {
        let root = tempfile::tempdir().unwrap();
        for (seconds, pid) in [(1_000_u128, 1), (2_000, 2), (3_000, 3)] {
            let path = root
                .path()
                .join(format!("session-{:020}-{pid}", seconds * 1_000_000_000 + 5));
            fs::create_dir(&path).unwrap();
            fs::write(path.join("output.log"), b"diagnostic").unwrap();
        }
        let found = |started| {
            folder_for(root.path(), started)
                .unwrap()
                .map(|p| p.file_name().unwrap().to_owned())
        };
        assert_eq!(found(2_500).unwrap(), "session-00000002000000000005-2");
        assert_eq!(found(2_000).unwrap(), "session-00000002000000000005-2");
        assert_eq!(found(9_000).unwrap(), "session-00000003000000000005-3");
        assert_eq!(found(999), None);
        assert_eq!(
            folder_for(&root.path().join("missing"), 2_500).unwrap(),
            None
        );
    }
    #[test]
    fn batches_match_line_writes_across_marker_trim_and_output_rotation() {
        let root = tempfile::tempdir().unwrap();
        let single = SessionLog::create(root.path()).unwrap();
        let batch = SessionLog::create(root.path()).unwrap();
        for log in [&single, &batch] {
            log.writer.lock().unwrap().limit = 160 * 1024;
        }
        let mut lines = (0..580)
            .map(|i| format!("PORTWYN_TEST:{i} {}", "x".repeat(1000)))
            .collect::<Vec<_>>();
        lines.extend([
            "PORTWYN_GRAPHICS_CONTEXT_LOST:late failure".into(),
            "PORTWYN_TEST:password=omitted".into(),
            "last".into(),
        ]);
        for line in &lines {
            single.line("stderr", line).unwrap();
        }
        for group in lines.chunks(4) {
            batch.lines("stderr", group).unwrap();
        }
        assert_eq!(batch.writer.lock().unwrap().marker_rewrites, 1);
        for name in [
            "output.log",
            "output.1.log",
            "output.2.log",
            "output.3.log",
            "markers.log",
            "failures.log",
        ] {
            let expected = fs::read(single.path.join(name)).unwrap();
            assert!(!expected.is_empty(), "{name}");
            assert!(
                fs::read(batch.path.join(name)).unwrap() == expected,
                "{name}"
            );
        }
    }

    #[test]
    fn markers_survive_frame_rotation_and_have_a_separate_size_cap() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        log.writer.lock().unwrap().limit = 80;
        log.line("stdout", "PORTWYN_MEMORY_READY:zram=1").unwrap();
        log.line("stdout", "PORTWYN_WARNING:password=hidden")
            .unwrap();
        for _ in 0..40 {
            log.line("stdout", "frame presented").unwrap();
        }
        let text = fs::read_to_string(log.path.join("markers.log")).unwrap();
        assert!(text.contains("PORTWYN_MEMORY_READY"));
        assert!(text.contains("omitted"));
        assert!(!text.contains("hidden"));
        assert!(!text.contains("frame presented"));
        for _ in 0..200 {
            log.line("stdout", &format!("PORTWYN_TEST:{}", "x".repeat(4096)))
                .unwrap();
        }
        log.line("stdout", "PORTWYN_LINUX_SHELL_FAILED:late failure")
            .unwrap();
        let markers = fs::read_to_string(log.path.join("markers.log")).unwrap();
        assert!(markers.contains("PORTWYN_MEMORY_READY"));
        assert!(markers.contains("late failure"));
        assert!(fs::metadata(log.path.join("markers.log")).unwrap().len() <= MARKER_BYTES);
    }
    #[test]
    fn renderer_failures_survive_per_pipeline_marker_floods() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        log.writer.lock().unwrap().limit = 4096;
        let lost = r#"PORTWYN_GRAPHICS_CONTEXT_LOST:{"context":19,"owner":"portwyn-fossilize-replay-exact"}"#;
        let host = [
            "Dec  2 03:02:48  virgl_render_server[23886] <Debug>: vkr: failed to set reply stream: invalid res_id 683",
            "Dec  2 03:02:48  virgl_render_server[23378] <Debug>: worker 23886 exited with status 1",
        ];
        for line in host {
            log.line("stderr", line).unwrap();
        }
        log.line("stderr", lost).unwrap();
        log.line(
            "stderr",
            "Dec  2 03:02:49  virgl_render_server[23886] <Debug>: vkr: ring idle",
        )
        .unwrap();
        let future = format!(
            r#"PORTWYN_PIPELINE_FUTURE:{{"worker":1,"pad":"{}"}}"#,
            "x".repeat(900)
        );
        for _ in 0..2000 {
            log.line("stderr", &future).unwrap();
        }
        let failures = fs::read_to_string(log.path.join("failures.log")).unwrap();
        assert_eq!(failures.lines().count(), 3, "{failures}");
        assert!(host.iter().all(|line| failures.contains(line)));
        assert!(failures.contains(lost));
        assert!(!failures.contains("ring idle"));
        // A session folder with this file is still recognized and pruned.
        assert!(known_session(&log.path).unwrap());
    }
    #[test]
    fn a_flood_of_renderer_failures_keeps_the_first_ones_within_the_limit() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        let lost = |context| {
            format!(
                r#"PORTWYN_GRAPHICS_CONTEXT_LOST:{{"context":{context},"owner":"{}"}}"#,
                "x".repeat(900)
            )
        };
        for context in 0..600 {
            log.line("stderr", &lost(context)).unwrap();
        }
        let failures = fs::read_to_string(log.path.join("failures.log")).unwrap();
        assert!(failures.contains(&lost(0)));
        let bytes = failures.len() as u64;
        assert!((FAILURE_BYTES * 9 / 10..=FAILURE_BYTES).contains(&bytes));
    }
    #[test]
    fn a_full_marker_log_is_rewritten_rarely_and_skips_status_lines() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        let line = format!("PORTWYN_TEST:{}", "x".repeat(1000));
        for _ in 0..2000 {
            log.line("stderr", &line).unwrap();
        }
        // ~2 MB of markers through a 512 KiB cap: a handful of rewrites.
        let rewrites = log.writer.lock().unwrap().marker_rewrites;
        assert!((1..=16).contains(&rewrites), "{rewrites} rewrites");
        for status in STATUS_MARKERS {
            log.line("stderr", &format!("{status}{{}}")).unwrap();
        }
        let markers = fs::read_to_string(log.path.join("markers.log")).unwrap();
        assert!(
            STATUS_MARKERS
                .iter()
                .all(|status| !markers.contains(status))
        );
        let output = fs::read_to_string(log.path.join("output.log")).unwrap();
        assert!(STATUS_MARKERS.iter().all(|status| output.contains(status)));
    }
    #[test]
    fn successful_futures_do_not_rewrite_markers_but_failures_survive() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        let progress = r#"PORTWYN_PIPELINE_FUTURE:{"worker":7,"id":12,"creator_thread":9,"thread":11,"phase":"end","count":2,"result":0,"elapsed_ns":9000000,"timestamp_ns":123,"conversion_ns":5200000,"metal_build_ns":700000}"#;
        let failure = progress.replace(r#""result":0"#, r#""result":-4"#);
        let positive_result = progress.replace(r#""result":0"#, r#""result":1"#);
        let skipped = progress.replace(r#""phase":"end""#, r#""phase":"first-skip""#);
        let discarded = progress.replace(r#""phase":"end""#, r#""phase":"discard""#);
        let unknown = progress.replace(r#""phase":"end""#, r#""phase":"unknown""#);
        let malformed = "PORTWYN_PIPELINE_FUTURE:{}";
        let start = "PORTWYN_BOOT_PHASE:ready";
        log.line("stderr", start).unwrap();
        log.line("stderr", &failure).unwrap();
        log.lines("stderr", &vec![progress; 4000]).unwrap();
        for line in [&positive_result, &skipped, &discarded, &unknown, malformed] {
            log.line("stderr", line).unwrap();
        }
        assert_eq!(log.writer.lock().unwrap().marker_rewrites, 0);
        let markers = fs::read_to_string(log.path.join("markers.log")).unwrap();
        assert!(markers.contains(start));
        assert!(markers.contains(&failure));
        for line in [&positive_result, &skipped, &discarded, &unknown, malformed] {
            assert!(markers.contains(line));
        }
        assert!(!markers.contains(progress));
        let output = fs::read_to_string(log.path.join("output.log")).unwrap();
        assert_eq!(output.matches(progress).count(), 4000);
        assert!(output.contains(&failure));
        for line in [&positive_result, &skipped, &discarded, &unknown, malformed] {
            assert!(output.contains(line));
        }
    }

    #[test]
    fn capability_refresh_replaces_the_previous_json_report() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        let mut capabilities = portwyn_core::RuntimeCapabilities::from_toml(include_str!(
            "../../../examples/capabilities.toml"
        ))
        .unwrap();
        log.capabilities(&capabilities).unwrap();
        capabilities.backends.clear();
        log.capabilities(&capabilities).unwrap();
        let saved: portwyn_core::RuntimeCapabilities =
            serde_json::from_slice(&fs::read(log.path.join("capabilities.json")).unwrap()).unwrap();
        assert!(saved.backends.is_empty());
    }
    #[test]
    fn rotates_streams_retains_final_failure_and_redacts_secrets() {
        let root = tempfile::tempdir().unwrap();
        let log = SessionLog::create(root.path()).unwrap();
        log.writer.lock().unwrap().limit = 80;
        for _ in 0..10 {
            log.line("stderr", "renderer worker diagnostic repeated")
                .unwrap();
        }
        log.line("stdout", "password=do-not-save").unwrap();
        log.summary("Renderer failed: worker disconnected").unwrap();
        let text = fs::read_to_string(log.path.join("output.log")).unwrap();
        assert!(text.contains("omitted"));
        assert!(!text.contains("do-not-save"));
        assert!(log.path.join("output.3.log").exists());
        assert!(!log.path.join("output.4.log").exists());
        assert!(
            fs::read_to_string(log.path.join("session.txt"))
                .unwrap()
                .contains("worker disconnected")
        );
        assert_eq!(
            fs::metadata(log.path.join("output.log"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    #[test]
    fn retains_recent_sessions_without_removing_unrelated_files() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("keep"), "user").unwrap();
        for _ in 0..SESSIONS + 2 {
            SessionLog::create(root.path()).unwrap();
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), SESSIONS + 1);
        assert!(root.path().join("keep").exists());
        assert_eq!(
            redact("Authorization: Bearer abc"),
            "[credential-bearing diagnostic omitted]"
        );
        assert_eq!(
            redact("https://alice:hunter2@server/path"),
            "[credential-bearing diagnostic omitted]"
        );
        let log = SessionLog::create(root.path()).unwrap();
        for line in [
            concat!("-----BEGIN ", "PRIVATE KEY-----"),
            "keybody",
            "-----END PRIVATE KEY-----",
        ] {
            log.line("stderr", line).unwrap();
        }
        assert!(
            !fs::read_to_string(log.path.join("output.log"))
                .unwrap()
                .contains("keybody")
        );
        log.summary(concat!(
            "failure\n-----BEGIN ",
            "PRIVATE KEY-----\nkeybody\n-----END PRIVATE KEY-----"
        ))
        .unwrap();
        assert!(
            !fs::read_to_string(log.path.join("session.txt"))
                .unwrap()
                .contains("keybody")
        );
    }
}
