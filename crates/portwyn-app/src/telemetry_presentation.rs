//! Plain session labels and bounded, local-only report inputs for `AppKit`.
use crate::telemetry::{Outcome, SessionRecord};
use anyhow::{Context, Result, ensure};
use portwyn_core::{
    beneath,
    title_key::{Store, TitleKey},
};
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[must_use]
pub fn length(record: &SessionRecord) -> String {
    duration(record.duration_ms)
}

fn duration(ms: u64) -> String {
    let seconds = ms / 1000;
    if seconds < 60 {
        format!("{seconds} sec")
    } else {
        format!("{} min", seconds / 60)
    }
}

#[must_use]
pub fn outcome(record: &SessionRecord) -> String {
    describe_outcome(&record.outcomes, record.finalized, record.duration_ms)
}

fn describe_outcome(
    outcomes: &[crate::telemetry::OutcomeEvent],
    finalized: bool,
    ms: u64,
) -> String {
    // A recovered interruption or an earlier graphics fault must not hide a
    // later explicit crash. All observations remain in the report.
    let has = |class| outcomes.iter().any(|v| v.class == class);
    if has(Outcome::KnownRefusal) {
        "Game activation failed".into()
    } else if has(Outcome::GameCrash) {
        "Crashed".into()
    } else if has(Outcome::Hang) {
        "Stopped responding".into()
    } else if has(Outcome::LaunchFailure) {
        "Couldn’t start".into()
    } else if has(Outcome::OutOfMemory) {
        "Ran out of memory".into()
    } else if has(Outcome::RendererFailure) {
        "Graphics stopped working".into()
    } else if has(Outcome::VmFailure) {
        "Portwyn stopped unexpectedly".into()
    } else if has(Outcome::CompileWorkerCrash) {
        "Graphics had a problem".into()
    } else if !finalized {
        format!("Playing · {}", duration(ms))
    } else if has(Outcome::Interrupted) {
        "Interrupted".into()
    } else if has(Outcome::CleanExit) {
        format!("Played {}", duration(ms))
    } else {
        "Session ended".into()
    }
}

#[must_use]
pub fn can_retry(record: &SessionRecord) -> bool {
    record
        .outcomes
        .iter()
        .any(|v| !matches!(v.class, Outcome::CleanExit | Outcome::Interrupted))
}

#[must_use]
pub fn frame_rate(record: &SessionRecord) -> String {
    average_rate(&record.performance)
}

#[allow(clippy::cast_precision_loss)] // Display-only aggregate rate.
fn average_rate(performance: &crate::telemetry::Performance) -> String {
    let Some(timing) = performance.frame_phases.as_ref().map_or_else(
        || performance.game_frame_times.as_ref(),
        |phases| phases.gameplay.as_ref(),
    ) else {
        return "Frame rate unavailable".into();
    };
    if timing.total_us == 0 || timing.samples == 0 {
        return "Frame rate unavailable".into();
    }
    // Only a labelled source is a frame rate; the source itself stays in the
    // report's details.
    if performance.frame_time_source.is_none() {
        return "Frame rate unavailable".into();
    }
    format!(
        "Average {:.0} fps",
        timing.samples as f64 * 1_000_000.0 / timing.total_us as f64
    )
}

/// The loader's process choice is separate from a dynamically loaded-library
/// observation. Keep that distinction in the label and retain each child.
#[must_use]
pub fn graphics_choice(record: &SessionRecord) -> String {
    let rows: Vec<_> = record
        .route
        .actual
        .iter()
        .filter_map(|(key, value)| {
            let name = key.strip_prefix("process:")?;
            let mut fields = value.split('|');
            let family = match fields.next()? {
                "dxvk" => "DXVK",
                "dxmt" => "DXMT",
                "wined3d" => "WineD3D",
                _ => return None,
            };
            let driver = match fields.next()? {
                "kosmickrisp" => " · KosmicKrisp",
                "moltenvk" => " · MoltenVK",
                "lavapipe" => " · Software",
                "" => "",
                _ => return None,
            };
            let reason = match fields.next()? {
                "d3d12-dxgi-rule" => {
                    " It also requests Direct3D 12, which needs this graphics setting."
                }
                "mixed-apis-d3d11-route-lacks-d3d10" => {
                    " It also requests Direct3D 10, which needs this graphics setting."
                }
                "d3d10-selection"
                | "d3d11-selection"
                | "mixed-apis-d3d11-route-supports-d3d10"
                | "standalone-d3d8"
                | "standalone-d3d9" => "",
                _ => return None,
            };
            Some(format!(
                "{name}: selected {family}{driver} at launch.{reason}"
            ))
        })
        .collect();
    let mut rows = rows;
    if let Some(ran) = loaded_route(record) {
        rows.insert(0, ran);
    } else if !rows.is_empty() {
        rows.insert(0, "The graphics actually loaded weren’t recorded.".into());
    }
    if rows.is_empty() {
        "The graphics used weren’t recorded.".into()
    } else {
        rows.join("\n")
    }
}

/// What the game's process actually loaded, e.g.
/// "Ran Direct3D 12 with VKD3D-Proton on `KosmicKrisp`."
fn loaded_route(record: &SessionRecord) -> Option<String> {
    let loaded = record.route.loaded.as_ref()?;
    let api = match loaded.api.as_str() {
        "d3d8" => "Direct3D 8",
        "d3d9" => "Direct3D 9",
        "d3d10" => "Direct3D 10",
        "d3d11" => "Direct3D 11",
        "d3d12" => "Direct3D 12",
        "opengl" => "OpenGL",
        "vulkan" => "Vulkan",
        _ => return None,
    };
    let translator = match (loaded.translator.as_str(), loaded.gl.as_deref()) {
        ("dxvk", _) => Some("DXVK"),
        ("vkd3d-proton", _) => Some("VKD3D-Proton"),
        ("wine-vkd3d", _) => Some("Wine vkd3d"),
        ("dxmt", _) => Some("DXMT"),
        ("wined3d", Some("zink")) => Some("WineD3D and Zink"),
        ("wined3d", _) => Some("WineD3D"),
        ("opengl", Some("zink")) => Some("Zink"),
        _ => None,
    };
    let driver = match loaded.host_driver.as_deref() {
        Some("kosmickrisp") => Some("KosmicKrisp"),
        Some("moltenvk") => Some("MoltenVK"),
        _ => None,
    };
    let with = translator.map(|t| format!(" with {t}")).unwrap_or_default();
    let on = driver.map(|d| format!(" on {d}")).unwrap_or_default();
    Some(format!("Ran {api}{with}{on}."))
}

/// Shader preparation counts and first-use waits, for developers.
#[must_use]
pub fn graphics_preparation(record: &SessionRecord) -> Option<String> {
    let counts = record.route.compiler.as_ref()?;
    let mut rows = vec![format!(
        "Graphics preparation: {} converted, {} compatibility, {} internal stages; {} failed.",
        counts.msc, counts.msl, counts.meta_msl, counts.failed
    )];
    for (reason, wait) in &counts.first_use_waits {
        use portwyn_core::PipelineWaitReason as Reason;
        let label = match reason {
            Reason::OcclusionPrecise => "Counted visibility checks",
            Reason::OcclusionBoolean => "Visibility checks",
            Reason::PipelineStatistics => "Graphics counters",
            Reason::Compute => "Compute effects",
            Reason::Meta => "Internal graphics work",
            Reason::Xfb => "Geometry capture",
            Reason::BoundedTimeout => "Brief effect waits",
            Reason::SkipDisabled => "Effects with skipping off",
            Reason::TargetNotRepeated => "Protected one-off effects",
            Reason::Ready => "Effects ready within the wait limit",
            _ => "Other effect waits",
        };
        rows.push(format!(
            "{label}: {} waits, {:.1} ms total, {:.1} ms longest; {} over 50 ms.",
            wait.count,
            std::time::Duration::from_nanos(wait.total_ns).as_secs_f64() * 1000.0,
            std::time::Duration::from_nanos(wait.max_ns).as_secs_f64() * 1000.0,
            wait.over_50_ms
        ));
    }
    Some(rows.join("\n"))
}

/// How a report names its game: the store and the game's ID there. Local
/// programs have neither.
#[must_use]
pub fn store_line(title: &TitleKey) -> Option<String> {
    match title.store() {
        Store::Local => None,
        Store::Steam => Some(format!("Steam App ID: {}", title.store_app_id())),
        store => Some(format!(
            "{} game ID: {}",
            store.label(),
            title.store_app_id()
        )),
    }
}

/// The Mac fields `ReportPreview::with_mac` adds.
#[derive(serde::Deserialize)]
struct MacLine {
    model: Option<String>,
    chip: Option<String>,
    macos: Option<String>,
    memory_gb: Option<u64>,
}

impl MacLine {
    fn line(self) -> String {
        crate::mac_info::MacInfo {
            model: self.model,
            chip: self.chip,
            macos: self.macos,
            memory_gb: self.memory_gb,
        }
        .line()
    }
}

// Read only the fields shown here. A report has no local session identity.
#[derive(serde::Deserialize)]
struct ReportSummary {
    outcomes: Vec<crate::telemetry::OutcomeEvent>,
    finalized: bool,
    duration_ms: u64,
    performance: crate::telemetry::Performance,
    identity: crate::telemetry::SessionIdentity,
    #[serde(default)]
    unavailable: Vec<String>,
}

/// A plain overview of the frozen report; full technical fields and exact
/// bytes remain available through Details. No unsanitized source text enters.
#[must_use]
pub fn report_overview(preview: &crate::telemetry_store::ReportPreview) -> String {
    use std::fmt::Write;
    let Ok(value) = serde_json::from_str::<serde_json::Value>(preview.contents()) else {
        return String::new();
    };
    let mut output = String::new();
    let mut summary = value["summary"].clone();
    let mac = summary
        .as_object_mut()
        .and_then(|summary| summary.remove("mac"))
        .and_then(|mac| serde_json::from_value::<MacLine>(mac).ok());
    if let Some(mac) = mac.map(MacLine::line).filter(|line| !line.is_empty()) {
        let _ = writeln!(output, "Your Mac: {mac}");
    }
    if let Ok(record) = serde_json::from_value::<ReportSummary>(summary) {
        if record
            .unavailable
            .iter()
            .any(|value| value == "No session selected")
        {
            let _ = writeln!(output, "No session selected");
        } else {
            let _ = writeln!(
                output,
                "{} · {}\n{}",
                describe_outcome(&record.outcomes, record.finalized, record.duration_ms),
                duration(record.duration_ms),
                average_rate(&record.performance)
            );
            if let Some(line) = record.identity.title.as_ref().and_then(store_line) {
                let _ = writeln!(output, "{line}");
            }
        }
        let _ = writeln!(output);
    }
    let description = value["description"].as_str().unwrap_or_default();
    if !description.is_empty() {
        let _ = writeln!(output, "Description\n{description}\n");
    }
    if !preview.files().is_empty() {
        let _ = writeln!(output, "Included files\n{}\n", preview.files().join("\n"));
    }
    if let Some(logs) = value["logs"].as_object() {
        let _ = writeln!(output, "Recent logs");
        if logs.is_empty() {
            let _ = writeln!(output, "No logs available.");
        }
        for (index, (name, text)) in logs.iter().enumerate() {
            let name = if name.is_empty() {
                format!("Log {}", index + 1)
            } else {
                name.clone()
            };
            let _ = writeln!(output, "\n{name}\n{}", text.as_str().unwrap_or_default());
        }
    }
    if value.get("screenshot").is_some() {
        let _ = writeln!(output, "\nScreenshot included below.");
    }
    let _ = writeln!(
        output,
        "\nDetails shows the app’s settings and all technical information included in the report."
    );
    output
}

/// Read a fixed log below a trusted directory without following links.
/// # Errors
/// Returns read errors for an existing input or rejects an unsafe input.
pub fn log_tail(root: &Path, path: &Path) -> Result<Option<(String, String)>> {
    Ok(read_log_tail(root, path)?.map(|(_, text)| (log_filename(path), text)))
}

fn log_filename(path: &Path) -> String {
    path.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default()
        .to_owned()
}

fn read_log_tail(root: &Path, path: &Path) -> Result<Option<(bool, String)>> {
    const LIMIT: u64 = 64 * 1024;
    let parent = path.parent().context("missing log directory")?;
    let name = path.file_name().context("missing log filename")?;
    let open = || {
        let directory = beneath::open_dirs(beneath::open_root(root)?, parent)?;
        beneath::open_file(directory, name)
    };
    let mut file = match open() {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let start = file.metadata()?.len().saturating_sub(LIMIT);
    let mut partial = false;
    if start != 0 {
        file.seek(SeekFrom::Start(start - 1))?;
        let mut previous = [0];
        file.read_exact(&mut previous)?;
        partial = previous[0] != b'\n';
    }
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes)?;
    Ok(Some((
        partial,
        String::from_utf8_lossy(&bytes).into_owned(),
    )))
}

fn utc_timestamp(seconds: u64) -> Option<String> {
    let (year, month, day) = crate::community_events::utc_date(seconds);
    let hours = seconds / 3600 % 24;
    let minutes = seconds / 60 % 60;
    let seconds = seconds % 60;
    (year <= 9999)
        .then(|| format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}Z"))
}

fn route_timestamp(line: &str) -> Option<&str> {
    let (timestamp, _) = line
        .split_once(" appid=")
        .or_else(|| line.split_once(" title_id="))?;
    let shape = b"0000-00-00T00:00:00Z";
    (timestamp.len() == shape.len()
        && timestamp.bytes().zip(shape).all(|(actual, expected)| {
            if *expected == b'0' {
                actual.is_ascii_digit()
            } else {
                actual == *expected
            }
        }))
    .then_some(timestamp)
}

/// Returns only complete, timestamped route records within the session.
///
/// # Errors
/// Returns read errors for an existing input or rejects an unsafe input.
pub fn session_route_log(
    root: &Path,
    path: &Path,
    record: &SessionRecord,
) -> Result<Option<(String, String)>> {
    let start = record.started_unix_seconds;
    let Some((from, until)) = utc_timestamp(start).zip(
        start
            .checked_add(record.duration_ms.div_ceil(1000))
            .and_then(utc_timestamp),
    ) else {
        return Ok(None);
    };
    if from == until {
        return Ok(None);
    }
    let Some((partial, text)) = read_log_tail(root, path)? else {
        return Ok(None);
    };
    // Older Wine route lines have no timestamp, so they can't be scoped.
    let selected: String = text
        .split_inclusive('\n')
        .skip(usize::from(partial))
        .filter(|line| {
            line.ends_with('\n')
                && route_timestamp(line)
                    .is_some_and(|stamp| (from.as_str()..until.as_str()).contains(&stamp))
        })
        .collect();
    Ok((!selected.is_empty()).then(|| (log_filename(path), selected)))
}

/// Expiring one-game request. The guest claims its nonce once before enabling
/// diagnostics; it never changes Steam's compatibility selection or the prefix.
/// # Errors
/// Returns an error for the Steam test ID or an unwritable settings share.
pub fn request_diagnostics(disk: &Path, title: &TitleKey, now: u64) -> Result<()> {
    use std::io::Write;
    ensure!(
        title.steam_app_id() != Some(480),
        "invalid diagnostics game"
    );
    let directory = crate::vm_service::guest_settings_dir(disk);
    crate::storage_retention::real_path(&directory)?;
    fs::create_dir_all(&directory)?;
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    let nonce = file
        .path()
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let request = if let Some(app_id) = title.steam_app_id() {
        serde_json::json!({"version":1,"app_id":app_id,"created":now,"nonce":nonce})
    } else {
        serde_json::json!({"version":2,"title_id":title.title_id(),"created":now,"nonce":nonce})
    };
    serde_json::to_writer(&mut file, &request)?;
    file.flush()?;
    file.persist(directory.join("diagnostics-next-launch.json"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn record() -> SessionRecord {
        serde_json::from_value(serde_json::json!({"schema_version":1,"finalized":true,"session_id":"0".repeat(32),"started_unix_seconds":100,"duration_ms":2_520_000,
            "identity":{"steam_app_id":230_410,"executable_name":"game.exe","executable_sha256":null,"process_role":"game"},
            "route":{"requested":{},"actual":{},"spoofs":{},"lean":null,"graphics_pipeline_library":null},"versions":{},"outcomes":[],"windows_exception":null,"performance":{},"wsi":null,"unavailable":[]})).unwrap()
    }
    #[test]
    fn reports_name_the_store_and_its_game_id() {
        let line = |id: &str| store_line(&TitleKey::parse(id).unwrap());
        assert_eq!(line("steam-570").as_deref(), Some("Steam App ID: 570"));
        assert_eq!(
            line("epic-Sugar").as_deref(),
            Some("Epic Games Store game ID: Sugar")
        );
        assert_eq!(
            line("gog-1207658924").as_deref(),
            Some("GOG game ID: 1207658924")
        );
        assert_eq!(line(&format!("exe-{}", "d".repeat(64))), None);
        let mut session = record();
        session.identity.title = TitleKey::parse("gog-1207658924");
        let preview =
            crate::telemetry_store::ReportPreview::create(&session, &[], "", &[]).unwrap();
        assert!(report_overview(&preview).contains("\nGOG game ID: 1207658924\n"));
    }
    #[test]
    fn report_overview_distinguishes_no_session_from_an_ended_session() {
        use crate::telemetry_store::ReportPreview;

        let mut session = record();
        session.duration_ms = 0;
        session.identity = crate::telemetry::SessionIdentity::default();
        let preview = ReportPreview::create(&session, &[], "", &[]).unwrap();
        assert!(report_overview(&preview).contains("Session ended · 0 sec"));

        session.unavailable = vec!["No session selected".into()];
        let logs = vec![("steam-launch.log".into(), "Steam failed to start".into())];
        let preview = ReportPreview::create(&session, &logs, "", &[]).unwrap();
        let overview = report_overview(&preview);
        assert!(overview.contains("No session selected"));
        assert!(!overview.contains("Session ended"));
        assert!(!overview.contains("0 sec"));
        assert!(overview.contains("Included files\nsteam-launch.log"));
        assert!(overview.contains("Steam failed to start"));
    }

    #[test]
    fn history_explains_the_d3d12_child_without_claiming_the_launcher_route() {
        let mut record = record();
        assert_eq!(
            graphics_choice(&record),
            "The graphics used weren’t recorded."
        );
        record.route.actual.insert(
            "process:Launcher.exe".into(),
            "dxmt||d3d11-selection".into(),
        );
        record.route.actual.insert(
            "process:Skyhaven.x64.exe".into(),
            "dxvk|kosmickrisp|d3d12-dxgi-rule".into(),
        );
        assert_eq!(
            graphics_choice(&record),
            "The graphics actually loaded weren’t recorded.\nLauncher.exe: selected DXMT at launch.\nSkyhaven.x64.exe: selected DXVK · KosmicKrisp at launch. It also requests Direct3D 12, which needs this graphics setting."
        );
        record.route.loaded = Some(crate::telemetry::LoadedRoute {
            program: "Skyhaven.x64.exe".into(),
            api: "d3d12".into(),
            translator: "vkd3d-proton".into(),
            transport: "venus".into(),
            host_driver: Some("kosmickrisp".into()),
            ..Default::default()
        });
        assert!(
            graphics_choice(&record)
                .starts_with("Ran Direct3D 12 with VKD3D-Proton on KosmicKrisp.\n")
        );
    }

    #[test]
    fn a_static_d3d11_choice_does_not_prove_a_d3d12_translator_ran() {
        let mut record = record();
        record
            .route
            .requested
            .insert("stack".into(), "composed".into());
        record
            .route
            .requested
            .insert("api-d3d11".into(), "dxvk-kosmickrisp".into());
        record
            .route
            .requested
            .insert("api-d3d12".into(), "wine-vkd3d-moltenvk".into());
        record.route.actual.insert(
            "process:Game.exe".into(),
            "dxvk|kosmickrisp|d3d11-selection".into(),
        );
        // The static import closure found D3D11, but the game might choose
        // D3D12 at runtime. Do not report a translator or test result as loaded.
        assert_eq!(
            graphics_choice(&record),
            "The graphics actually loaded weren’t recorded.\nGame.exe: selected DXVK · KosmicKrisp at launch."
        );
    }

    #[test]
    fn history_uses_plain_outcomes_and_only_labelled_game_rates() {
        let mut record = record();
        record.outcome(Outcome::CleanExit, 0, "fixture");
        assert_eq!(outcome(&record), "Played 42 min");
        assert!(!can_retry(&record));
        for (class, text) in [
            (Outcome::GameCrash, "Crashed"),
            (Outcome::Hang, "Stopped responding"),
            (Outcome::LaunchFailure, "Couldn’t start"),
            (Outcome::OutOfMemory, "Ran out of memory"),
            (Outcome::RendererFailure, "Graphics stopped working"),
            (Outcome::CompileWorkerCrash, "Graphics had a problem"),
            (Outcome::VmFailure, "Portwyn stopped unexpectedly"),
            (Outcome::Interrupted, "Interrupted"),
        ] {
            record.outcomes.clear();
            record.outcome(class, 0, "fixture");
            assert_eq!(outcome(&record), text);
            assert_eq!(can_retry(&record), class != Outcome::Interrupted);
        }
        record.finalized = false;
        assert!(!can_retry(&record));
        record.outcome(Outcome::Hang, 0, "fixture");
        assert!(can_retry(&record));
        let mut histogram = crate::telemetry::TimingHistogram::default();
        for _ in 0..100 {
            histogram.observe_us(10_000);
        }
        record.performance.game_frame_times = histogram.summary();
        assert_eq!(frame_rate(&record), "Frame rate unavailable");
        record.performance.frame_time_source =
            Some(crate::telemetry::FrameTimeSource::VenusQueuePresentCall);
        assert_eq!(frame_rate(&record), "Average 100 fps");
    }
    #[test]
    fn reports_save_the_frozen_preview_and_optional_attachment_without_transport() {
        use crate::telemetry_store::ReportPreview;
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("output.log");
        std::fs::write(
            &log,
            concat!(
                "Alice /",
                "Users/Alice/Game\n76561198012345678\n192.168.1.4\ntoken=secret"
            ),
        )
        .unwrap();
        let logs = vec![
            log_tail(dir.path(), Path::new("output.log"))
                .unwrap()
                .unwrap(),
        ];
        let png = b"\x89PNG\r\n\x1a\nfixture";
        let preview = ReportPreview::create(&record(), &logs, "Alice’s problem", &["Alice".into()])
            .unwrap()
            .with_screenshot(png)
            .unwrap();
        for private in [
            "Alice",
            concat!("/", "Users/"),
            "76561198012345678",
            "192.168.1.4",
            "secret",
        ] {
            assert!(!preview.contents().contains(private), "{private}");
            assert!(!report_overview(&preview).contains(private), "{private}");
        }
        assert!(report_overview(&preview).contains(" · 42 min"));
        assert!(report_overview(&preview).contains("Steam App ID: 230410\n"));
        assert!(report_overview(&preview).contains("Included files\noutput.log"));
        assert!(!preview.contents().contains("output.log"));
        assert!(!report_overview(&preview).contains("schema_version"));
        let path = dir.path().join("report.json");
        preview.save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), preview.contents());
        // Saving again replaces the file the player chose in the save panel.
        std::fs::write(&path, "older report").unwrap();
        preview.save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), preview.contents());
        // A symlink at the destination is replaced, never written through.
        let elsewhere = dir.path().join("elsewhere.txt");
        std::fs::write(&elsewhere, "untouched").unwrap();
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        preview.save(&link).unwrap();
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "untouched");
        assert!(
            !std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let value: serde_json::Value = serde_json::from_str(preview.contents()).unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(value["screenshot"]["base64"].as_str().unwrap())
                .unwrap(),
            png
        );
        assert!(
            ReportPreview::create(&record(), &[], "", &[])
                .unwrap()
                .with_screenshot(b"not png")
                .is_err()
        );
    }
    #[test]
    fn reports_include_only_complete_route_lines_in_the_selected_window() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("graphics-routes.log");
        let mut session = record();
        session.started_unix_seconds = 1_709_251_198;
        session.duration_ms = 3_100;
        std::fs::write(
            &log,
            concat!(
                "2024-02-29T23:59:57Z appid=1 previous session\n",
                "2024-02-29T23:59:58Z appid=1 selected start\n",
                "PORTWYN_PROCESS_ROUTE:untimed legacy line\n",
                "2024-03-01T00:00:01Z appid=1 selected end\n",
                "2024-03-01T00:00:02Z appid=1 later session\n",
                "2024-03-01T00:00:00Z appid=1 incomplete line"
            ),
        )
        .unwrap();
        let log = Path::new("graphics-routes.log");
        let (file, text) = session_route_log(dir.path(), log, &session)
            .unwrap()
            .unwrap();
        assert_eq!(file, "graphics-routes.log");
        assert_eq!(
            text,
            "2024-02-29T23:59:58Z appid=1 selected start\n2024-03-01T00:00:01Z appid=1 selected end\n"
        );
        session.started_unix_seconds = 100;
        assert!(
            session_route_log(dir.path(), log, &session)
                .unwrap()
                .is_none()
        );
        session.started_unix_seconds = 1_709_251_198;
        session.duration_ms = 0;
        assert!(
            session_route_log(dir.path(), log, &session)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn log_tails_are_bounded_and_diagnostics_requests_are_game_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("output.log");
        std::fs::write(&log, vec![b'a'; 100_000]).unwrap();
        assert_eq!(
            log_tail(dir.path(), Path::new("output.log"))
                .unwrap()
                .unwrap()
                .1
                .len(),
            65536
        );
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&log, &link).unwrap();
        assert!(log_tail(dir.path(), Path::new("link")).is_err());
        std::os::unix::fs::symlink(dir.path(), dir.path().join("proton")).unwrap();
        assert!(log_tail(dir.path(), Path::new("proton/output.log")).is_err());
        assert!(log_tail(dir.path(), Path::new(".")).is_err());
        let disk = dir.path().join("disk.ext4");
        request_diagnostics(&disk, &TitleKey::steam(230_410).unwrap(), 100).unwrap();
        let value: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                crate::vm_service::guest_settings_dir(&disk).join("diagnostics-next-launch.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(value["app_id"], 230_410);
        assert_eq!(value["created"], 100);
        assert!(request_diagnostics(&disk, &TitleKey::steam(480).unwrap(), 100).is_err());
        let epic = TitleKey::parse("epic-Sugar").unwrap();
        request_diagnostics(&disk, &epic, 101).unwrap();
        let value: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                crate::vm_service::guest_settings_dir(&disk).join("diagnostics-next-launch.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(value["version"], 2);
        assert_eq!(value["title_id"], "epic-Sugar");
        assert!(value.get("app_id").is_none());
    }
}
