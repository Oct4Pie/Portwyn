//! Host-side game lifecycle ingestion; never depends on Steam's stdout routing.
use crate::{
    telemetry::{
        FrameTimeSource, HangWatchdog, Outcome, Performance, RouteSummary, SCHEMA_VERSION,
        SessionIdentity, SessionRecord, TimingHistogram, WatchdogState, WindowResponsiveness,
    },
    telemetry_handoffs::{self, Handoff, Handoffs, MAX_HANDOFF_ENTRIES, Reading, Request, Worker},
    telemetry_present::PresentStreams,
    telemetry_store::{TelemetryStore, valid_id},
};
use anyhow::{Result, ensure};
use portwyn_core::{GuestDisplayReport, beneath, title_key::TitleKey};
use portwyn_protocol::{WindowPing, WindowReport};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Guest sessions tracked at once; a further new session ID is refused
/// until one ends. Real launches are a handful at a time.
const MAX_ACTIVE_SESSIONS: usize = 64;
/// Finished session IDs remembered so a late update cannot reopen them.
/// The oldest are forgotten first; this is far above one app session's
/// real launches but keeps a guest minting IDs from growing it forever.
const MAX_FINISHED_SESSIONS: usize = 4 * MAX_HANDOFF_ENTRIES;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GuestSession {
    schema_version: u32,
    session_id: String,
    started_unix_seconds: u64,
    started_monotonic_ns: Option<u64>,
    duration_ms: u64,
    steam_app_id: Option<u32>,
    #[serde(default)]
    title_id: Option<String>,
    /// The store's build or version text, when the launcher knew it.
    #[serde(default)]
    title_build: Option<String>,
    executable_name: String,
    process_role: String,
    requested_route: String,
    lean: Option<bool>,
    graphics_pipeline_library: Option<bool>,
    #[serde(default)]
    background_shader_mode: Option<portwyn_core::BackgroundShaderMode>,
    #[serde(default)]
    compute_at_load: Option<bool>,
    #[serde(default)]
    faster_shader_preparation: Option<bool>,
    // Local diagnostic state; never copied into the shared telemetry schema.
    #[serde(default, rename = "frame_timeline")]
    _frame_timeline: Option<bool>,
    #[serde(default)]
    cold_draws: Option<portwyn_core::ColdDrawPolicy>,
    status: Option<i32>,
    #[serde(default)]
    game_exited: bool,
    #[serde(default)]
    launcher_interrupted: bool,
    windows_exception: Option<String>,
    #[serde(default)]
    launch_failure: bool,
    #[serde(default)]
    known_refusal: Option<KnownRefusal>,
    #[serde(default)]
    process_routes: Vec<ProcessRoute>,
    #[serde(default)]
    launcher_helpers_closed: Vec<ClosedLauncherHelper>,
    #[serde(default)]
    loaded_graphics: Vec<crate::telemetry_actual::GuestLoaded>,
    #[serde(default)]
    guest_load: Option<crate::telemetry_actual::GuestLoad>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum KnownRefusal {
    Securom,
    SecuromStartup,
    Activation,
}

impl KnownRefusal {
    const fn evidence(self) -> &'static str {
        match self {
            Self::Securom => "SecuROM refused to start (8016)",
            Self::SecuromStartup => "A SecuROM game stopped during startup",
            Self::Activation => "Game license or activation refused",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClosedLauncherHelper {
    program: String,
    pid: u32,
    action: String,
}

impl GuestSession {
    fn validate(&self, name: &str) -> Result<()> {
        ensure!(
            self.schema_version == SCHEMA_VERSION
                && valid_id(&self.session_id)
                && name == self.session_id,
            "invalid guest session identity"
        );
        ensure!(
            self.executable_name.len() <= 256
                && !self.executable_name.contains(['/', '\\'])
                && !self.executable_name.chars().any(char::is_control),
            "invalid executable basename"
        );
        ensure!(
            self.requested_route.len() <= 96 && self.process_role.len() <= 32,
            "oversized guest route"
        );
        ensure!(
            self.launcher_helpers_closed.len() <= 128
                && self.launcher_helpers_closed.iter().all(|helper| {
                    helper.pid > 1
                        && matches!(helper.action.as_str(), "close" | "kill")
                        && !helper.program.is_empty()
                        && helper.program.len() <= 120
                        && !helper.program.contains(['/', '\\'])
                        && !helper.program.chars().any(char::is_control)
                }),
            "invalid launcher helper cleanup"
        );
        Ok(())
    }

    /// The guest's title ID, else its Steam App ID; with the build when the
    /// store's rules accept it.
    fn title(&self) -> Option<TitleKey> {
        let title = self
            .title_id
            .as_deref()
            .and_then(TitleKey::parse)
            .or_else(|| self.steam_app_id.and_then(TitleKey::steam))?;
        Some(match self.title_build.as_deref() {
            Some(build) => title.clone().with_build(build).unwrap_or(title),
            None => title,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProcessRoute {
    program: String,
    family: String,
    device: String,
    reason: String,
}

/// `SessionRecord::versions`: the VMM's average and lowest clock in MHz and
/// its percent of time on fast cores.
pub(crate) const VMM_SPEED_KEY: &str = "vmm-clock";

#[derive(Debug)]
struct Active {
    record: SessionRecord,
    started: Instant,
    watchdog: HangWatchdog,
    frame_intervals: TimingHistogram,
    startup: crate::telemetry_present::Startup,
    flush_to_display: TimingHistogram,
    last_present: Option<Duration>,
    present_streams: PresentStreams,
    guest_started_ns: Option<u64>,
    last_checkpoint: Instant,
    /// How far the Proton log was scanned for incompatibilities, and when.
    translator_scan: Option<(u64, Instant)>,
    loaded_graphics: Vec<crate::telemetry_actual::GuestLoaded>,
    guest_load: Option<crate::telemetry_actual::GuestLoad>,
    host_load: crate::telemetry_load::LoadAccumulator,
    /// Home drawables presented while this game was in front.
    frames_shown: u64,
    display_time: Duration,
    display_intervals: u64,
    last_display: Option<Instant>,
    rates: PresentationRates,
    peak_thermal: Option<crate::telemetry::ThermalState>,
    /// Since this app session started, when this session began.
    opened_at: Duration,
    /// Incidents waiting for the loaded route, so they name the route that ran.
    pending_incidents: Vec<(
        crate::incidents::IncidentClass,
        crate::incidents::IncidentDetail,
    )>,
    /// Frames drawn when the game last stopped responding.
    hung_at_frame: Option<u64>,
}

#[derive(Debug)]
struct RateSample {
    stream: String,
    guest_at: Duration,
    presented: u64,
    host_at: Instant,
    shown: u64,
}

/// Match the same foreground spans. Guest snapshots arrive about every two
/// seconds and the two clocks have different origins. Measure each elapsed
/// time on its own clock so polling jitter doesn't change a game's rate.
#[derive(Debug, Default)]
struct PresentationRates {
    previous: Option<RateSample>,
    totals: RateTotals,
    before_pause: Option<RateTotals>,
}

#[derive(Clone, Copy, Debug, Default)]
struct RateTotals {
    game_time: Duration,
    display_time: Duration,
    presented: u64,
    shown: u64,
}

impl PresentationRates {
    fn loading(&mut self) -> Option<(f64, f64)> {
        self.previous = None;
        if let Some(prior) = self.before_pause.take() {
            self.totals = prior;
        }
        self.totals.averages()
    }

    fn observe(&mut self, sample: RateSample) -> Option<(f64, f64)> {
        let before = self.previous.replace(sample)?;
        let after = self.previous.as_ref()?;
        if before.stream != after.stream {
            return None;
        }
        let game = after.guest_at.checked_sub(before.guest_at)?;
        let display = after.host_at.checked_duration_since(before.host_at)?;
        let presented = after.presented.checked_sub(before.presented)?;
        let shown = after.shown.checked_sub(before.shown)?;
        if game.is_zero() || display.is_zero() {
            return None;
        }
        // Count a freeze immediately. If the following frame identifies
        // a level load, unwind only that pause and keep the preceding play.
        if presented == 0 {
            self.before_pause.get_or_insert(self.totals);
        } else {
            self.before_pause = None;
        }
        self.totals.game_time = self.totals.game_time.saturating_add(game);
        self.totals.display_time = self.totals.display_time.saturating_add(display);
        self.totals.presented = self.totals.presented.saturating_add(presented);
        self.totals.shown = self.totals.shown.saturating_add(shown);
        self.totals.averages()
    }
}

impl RateTotals {
    #[allow(clippy::cast_precision_loss)]
    fn averages(self) -> Option<(f64, f64)> {
        if self.game_time < Duration::from_secs(1) || self.display_time < Duration::from_secs(1) {
            return None;
        }
        Some((
            self.presented as f64 / self.game_time.as_secs_f64(),
            self.shown as f64 / self.display_time.as_secs_f64(),
        ))
    }
}

/// Monotonic Home counters. Keep synthetic frames separate from the
/// producer's calls and from real drawables even during recovery.
#[derive(Clone, Debug, Default)]
pub struct DisplaySample {
    pub real: u64,
    pub generated: u64,
    pub scaled: u64,
    pub fallbacks: u64,
    pub scaler: Option<crate::telemetry::SpatialMethod>,
    pub generator: Option<crate::telemetry::InterpolationMethod>,
    /// Unlike the counters, this covers just the interval since the last poll.
    pub timings: Option<Box<TimingHistogram>>,
}

impl DisplaySample {
    /// Real Home drawables only. Missing timestamps on older senders
    /// still count as displayed, never as zero-latency frames.
    pub fn presented(&mut self, flush_us: u64, presented_at: f64) {
        let Ok(at) = Duration::try_from_secs_f64(presented_at) else {
            return;
        };
        if at.is_zero() {
            return;
        }
        self.real = self.real.saturating_add(1);
        if flush_us > 0
            && let Some(elapsed) = at.checked_sub(Duration::from_micros(flush_us))
        {
            self.timings
                .get_or_insert_with(Box::default)
                .observe(elapsed);
        }
    }
}

/// The only match, or the newest of several that still presents. A session
/// whose wrapper was killed stays open and must not hide the next launch.
fn current<'a, K: Copy>(
    matches: impl Iterator<Item = (K, &'a Active)>,
    now: Duration,
) -> Option<(K, &'a Active)> {
    let mut only = None;
    let mut count = 0_u32;
    let mut newest: Option<(K, &Active)> = None;
    for (key, active) in matches {
        count += 1;
        only = Some((key, active));
        if active.present_streams.presenting(now)
            && newest.is_none_or(|(_, best)| active.opened_at >= best.opened_at)
        {
            newest = Some((key, active));
        }
    }
    if count == 1 { only } else { newest }
}

impl Active {
    /// Preserve elapsed evidence for History; return the host's independent watchdog clock.
    fn refresh_elapsed(&mut self) -> u64 {
        let host_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.record.duration_ms = self.record.duration_ms.max(host_ms);
        host_ms
    }

    fn uses_upscaling(&self) -> bool {
        matches!(
            self.record
                .route
                .requested
                .get("upscaling")
                .map(String::as_str),
            Some("quality" | "balanced" | "performance")
        )
    }

    fn running(&self, now: Duration, windows: Option<&WindowReport>) -> bool {
        let Some(report) = windows.filter(|report| !report.error) else {
            return true;
        };
        window_app_id(&self.record).is_none()
            || now.saturating_sub(self.opened_at) < Duration::from_secs(60)
            || self.present_streams.presenting(now)
            || report.windows.iter().any(|window| {
                matches_window(&self.record, &window.app_id)
                    || self.present_streams.matches_app(&window.app_id)
            })
    }

    fn in_front(&self, windows: Option<&WindowReport>, foreground: Option<&str>) -> bool {
        window_app_id(&self.record).is_some_and(|id| {
            windows
                .is_some_and(|r| !r.error && r.windows.iter().any(|w| w.active && w.app_id == id))
        }) || foreground.is_some_and(|app| {
            self.present_streams.matches_app(app)
                || self
                    .record
                    .identity
                    .executable_name
                    .as_deref()
                    .is_some_and(|exe| exe.eq_ignore_ascii_case(app))
        })
    }

    fn update_rates(&mut self, elapsed: Duration, now: Instant) {
        if let Some(phases) = &self.record.performance.frame_phases
            && phases.preparing
        {
            if phases.gameplay.is_none() {
                self.rates = PresentationRates::default();
            }
            let prior = self.rates.loading();
            if let Some(metrics) = self.record.performance.presentation.as_mut() {
                metrics.base_fps = prior.map(|(base, _)| base);
                metrics.displayed_fps = prior.map(|(_, displayed)| displayed);
            }
            return;
        }
        let Some(metrics) = self.record.performance.presentation.as_mut() else {
            return;
        };
        metrics.thermal_state = self.peak_thermal;
        if self.last_display.is_none() {
            return;
        }
        let sample =
            if self.record.performance.frame_time_source == Some(FrameTimeSource::GamePresent) {
                self.record
                    .performance
                    .frames_presented
                    .map(|count| ("direct", elapsed, count))
            } else {
                self.present_streams.rate_sample(elapsed)
            };
        if let Some((stream, guest_at, presented)) = sample
            && let Some((base, displayed)) = self.rates.observe(RateSample {
                stream: stream.to_owned(),
                guest_at,
                presented,
                host_at: now,
                shown: self.frames_shown,
            })
        {
            metrics.base_fps = Some(base);
            metrics.displayed_fps = Some(displayed);
        }
    }

    #[allow(clippy::cast_precision_loss)] // Session counters are below 2^53.
    fn observe_home(&mut self, delta: &DisplaySample, now: Instant) {
        use crate::telemetry::PresentationMetrics;
        // A drawable can complete just after its method was deselected.
        // Keep the same game's last known method. Never assign an orphan
        // generated frame to a new game with no evidence of generation.
        let generator = delta.generator.or_else(|| {
            self.record
                .performance
                .presentation
                .as_ref()?
                .frame_generation_method
        });
        let generated = if generator.is_some() {
            delta.generated
        } else {
            0
        };
        let shown = delta.real.saturating_add(generated);
        if shown == 0 {
            return;
        }
        self.frames_shown = self.frames_shown.saturating_add(shown);
        if let Some(previous) = self.last_display.replace(now) {
            self.display_time += now.saturating_duration_since(previous);
            self.display_intervals = self.display_intervals.saturating_add(shown);
        }
        let perf = &mut self.record.performance;
        if let Some(timings) = &delta.timings {
            self.flush_to_display.merge(timings);
            perf.present_to_display = self.flush_to_display.summary();
        }
        let metrics = perf
            .presentation
            .get_or_insert_with(|| PresentationMetrics {
                schema_version: 2,
                upscaling_mode: self
                    .record
                    .route
                    .requested
                    .get("upscaling")
                    .and_then(|mode| {
                        serde_json::from_value(serde_json::Value::String(mode.clone())).ok()
                    }),
                frame_generation: self.record.route.requested.contains_key("generation-base"),
                ..PresentationMetrics::default()
            });
        metrics.frame_generation |= delta.generator.is_some();
        if delta.scaled > 0 && delta.scaler.is_some() {
            metrics.upscaling_method = delta.scaler;
        }
        if generated > 0 {
            metrics.frame_generation_method = generator;
        }
        metrics.generated_frames = metrics.generated_frames.saturating_add(generated);
        if metrics.frame_generation {
            metrics.fallback_count = metrics.fallback_count.saturating_add(delta.fallbacks);
        }
        metrics.generated_share = metrics.generated_frames as f64 / self.frames_shown.max(1) as f64;
        metrics.thermal_state = self.peak_thermal;
        if perf.frame_phases.is_none()
            && metrics.base_fps.is_none()
            && self.display_time >= Duration::from_secs(1)
        {
            metrics.displayed_fps =
                Some(self.display_intervals as f64 / self.display_time.as_secs_f64());
        }
    }
}

#[derive(Debug)]
pub struct SessionTelemetry {
    settings_source: Option<(PathBuf, PathBuf, bool)>,
    store: TelemetryStore,
    /// Host-owned Logs share root; `sessions/` below it is guest-written.
    game_logs: PathBuf,
    active: BTreeMap<String, Active>,
    finished: BTreeSet<String>,
    /// A guest crash can arrive after its session has been finalized.
    /// Keep the host's diagnosis until the corresponding ID ages out.
    lost_renderers: BTreeSet<String>,
    finished_order: VecDeque<String>,
    /// Ended sessions whose record couldn't be written yet, and the last try.
    unsaved: VecDeque<SessionRecord>,
    unsaved_tried: Option<Instant>,
    handoffs: Arc<Mutex<Handoffs>>,
    /// Without it, `poll` reads the files itself.
    worker: Option<Worker>,
    newly_finished: Vec<String>,
    versions: BTreeMap<String, String>,
    requested: RouteSummary,
    last_poll: Option<Instant>,
    foreground: Option<(GuestDisplayReport, Duration)>,
    window_ping: Option<(WindowPing, String, Duration)>,
    started: Instant,
    pub last_error: Option<String>,
    upload_wakeup: Option<crate::telemetry_upload::UploadWakeup>,
    compile_observations: BTreeMap<(u32, u32, String), portwyn_core::CompileCounts>,
    compile_accounted: BTreeMap<(u32, u32, String), portwyn_core::CompileCounts>,
    display_sample: DisplaySample,
    guest_oom_count: u64,
    host_stopping: bool,
    /// Random per VM run; scopes problems outside any game session.
    vm_run: String,
    /// Incidents first recorded since the UI last asked, for player notices.
    new_incidents: Vec<crate::incidents::IncidentEvent>,
    vmm_pid: Option<i32>,
    /// Recent `PORTWYN_RENDERER_SETTINGS` lines, one per renderer worker.
    renderer_workers: VecDeque<crate::telemetry_actual::RendererWorker>,
    /// Whether Home's displayed-drawable counter has reported.
    displayed_observed: bool,
}

/// Save a newly detected problem, queue it with consent and wake the
/// uploader now rather than at session end. Repeats are dropped by ID.
fn send_incident(
    store: &TelemetryStore,
    wakeup: Option<&crate::telemetry_upload::UploadWakeup>,
    notices: &mut Vec<crate::incidents::IncidentEvent>,
    event: crate::incidents::IncidentEvent,
) {
    match store.record_incident(&event, unix_seconds()) {
        Ok(true) => {
            if let Some(wakeup) = wakeup {
                wakeup.notify();
            }
            if notices.len() < 16 {
                notices.push(event);
            }
        }
        Ok(false) => {}
        Err(error) => eprintln!("Problem record: {error:#}"),
    }
}

/// Send an active session's held incidents once its loaded route is known,
/// or as they are when the session ends first.
fn send_pending_incidents(
    store: &TelemetryStore,
    wakeup: Option<&crate::telemetry_upload::UploadWakeup>,
    notices: &mut Vec<crate::incidents::IncidentEvent>,
    active: &mut Active,
    ending: bool,
) {
    if active.pending_incidents.is_empty() || !(ending || active.record.loaded_route().is_some()) {
        return;
    }
    for (class, detail) in std::mem::take(&mut active.pending_incidents) {
        send_incident(
            store,
            wakeup,
            notices,
            crate::incidents::IncidentEvent::for_session(&active.record, class, detail),
        );
    }
}

fn random_run_id() -> String {
    use std::io::Read as _;
    let mut bytes = [0_u8; 16];
    let _ = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    bytes
        .iter()
        .fold(String::with_capacity(32), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn record_cold_draw_policy(route: &mut RouteSummary, event: &GuestSession) {
    if let Some(faster) = event.faster_shader_preparation {
        route
            .requested
            .insert("faster-shader-preparation".into(), faster.to_string());
        if let Some(compiler) = &mut route.compiler_policy {
            compiler.faster_shader_preparation = Some(faster);
            compiler.warm_workers = Some(faster);
            compiler.prune_emulation = Some(faster);
            compiler.observed_emulation = Some(faster);
            compiler.compile_qos = Some(faster);
            compiler.maximize_compilation = faster;
            if let Some(tasks) = &mut compiler.metal_tasks {
                tasks.asynchronous &= faster;
            }
            if let Some(futures) = &mut compiler.pipeline_futures {
                futures.enabled = faster;
                futures.guest_creation = Some(if faster {
                    portwyn_core::PipelineGuestCreation::Tracked
                } else {
                    portwyn_core::PipelineGuestCreation::Sync
                });
            }
        }
    }
    if let Some(enabled) = event.compute_at_load {
        route
            .requested
            .insert("compute-at-load".into(), enabled.to_string());
        if let Some(compiler) = &mut route.compiler_policy {
            compiler.compute_at_load = Some(enabled);
        }
    }
    if let Some(mode) = event.background_shader_mode {
        route.requested.insert(
            "background-shader-preparation".into(),
            mode.driver_value().into(),
        );
        if let Some(compiler) = &mut route.compiler_policy {
            compiler.background_shader_mode = Some(mode);
        }
    }
    let Some(policy) = event.cold_draws.filter(|p| p.wait_ms <= 100) else {
        return;
    };
    if let Some(compiler) = &mut route.compiler_policy {
        compiler.cold_draws = Some(policy);
        if policy.mode != portwyn_core::ColdDrawMode::Off
            && let Some(futures) = &mut compiler.pipeline_futures
        {
            futures.enabled = true;
            futures.guest_creation = Some(portwyn_core::PipelineGuestCreation::Tracked);
        }
    }
    route.requested.insert(
        "cold-scene-effects".into(),
        policy.mode.driver_value().into(),
    );
    route
        .requested
        .insert("cold-scene-wait-ms".into(), policy.wait_ms.to_string());
    route.requested.insert(
        "cold-scene-protect".into(),
        policy.repeated_targets_only.to_string(),
    );
    route.requested.insert(
        "cold-scene-occlusion".into(),
        policy.skip_occlusion.to_string(),
    );
}

fn record_process_routes(record: &mut SessionRecord, routes: Vec<ProcessRoute>) -> Result<()> {
    ensure!(routes.len() <= 16, "too many process routes");
    for route in routes {
        ensure!(
            route.program.len() <= 120
                && route.program.to_ascii_lowercase().ends_with(".exe")
                && route
                    .program
                    .chars()
                    .all(|c| c.is_alphanumeric() || " _.()+-".contains(c))
                && matches!(route.family.as_str(), "dxvk" | "dxmt" | "wined3d")
                && matches!(
                    route.device.as_str(),
                    "" | "kosmickrisp" | "moltenvk" | "lavapipe"
                )
                && matches!(
                    route.reason.as_str(),
                    "d3d11-selection"
                        | "d3d10-selection"
                        | "d3d12-dxgi-rule"
                        | "mixed-apis-d3d11-route-lacks-d3d10"
                        | "mixed-apis-d3d11-route-supports-d3d10"
                        | "standalone-d3d8"
                        | "standalone-d3d9"
                ),
            "invalid process route"
        );
        record.route.actual.insert(
            format!("process:{}", route.program),
            format!("{}|{}|{}", route.family, route.device, route.reason),
        );
    }
    Ok(())
}

/// The process number in a renderer's log line: `virgl_render_server[123]`
/// from its system log, `pid=123` elsewhere.
fn log_pid(line: &str) -> Option<i32> {
    let (_, rest) = line
        .split_once("virgl_render_server[")
        .or_else(|| line.split_once("pid="))?;
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok().filter(|pid| *pid > 0)
}

fn window_app_id(record: &SessionRecord) -> Option<String> {
    record
        .identity
        .title
        .as_ref()
        .and_then(crate::title_names::window_app_id)
}

fn is_game_program(active: &Active, program: &str) -> bool {
    let same = |exe| crate::telemetry_actual::same_program(exe, program);
    active
        .record
        .identity
        .executable_name
        .as_deref()
        .is_some_and(same)
        || active.present_streams.selected_app().is_some_and(same)
}

fn matches_window(record: &SessionRecord, app_id: &str) -> bool {
    window_app_id(record).is_some_and(|id| id.eq_ignore_ascii_case(app_id))
        || record
            .identity
            .executable_name
            .as_deref()
            .is_some_and(|exe| exe.eq_ignore_ascii_case(app_id))
}

fn responsiveness(ping: &WindowPing) -> WindowResponsiveness {
    if ping
        .unresponsive_since_ms
        .is_some_and(|since| ping.sample_ms.saturating_sub(since) >= 5000)
    {
        WindowResponsiveness::Unresponsive
    } else if ping.last_reply_ms.is_some() {
        WindowResponsiveness::Responsive
    } else {
        WindowResponsiveness::Unknown
    }
}

/// Linux keeps this log at 64 KiB or less.
fn guest_route_log(control: &Path) -> String {
    let read = |root| beneath::read_file(root, OsStr::new("graphics-routes.log"), 128 * 1024);
    let raw = beneath::open_root(control).and_then(read);
    String::from_utf8_lossy(&raw.unwrap_or_default()).into_owned()
}

/// Capture the host's published selection once, at the first launch handoff.
/// This is local metadata, not a new upload field. The upload additionally
/// requires matching loader evidence before using a concrete requested route.
fn captured_title_profiles(control: &Path, event: &GuestSession) -> BTreeMap<String, String> {
    let path = control
        .with_file_name("guest-settings")
        .join(crate::title_routes::TITLE_ROUTES_FILE);
    let read = || -> Option<BTreeMap<String, String>> {
        let info = std::fs::symlink_metadata(&path).ok()?;
        if !info.is_file() || info.len() > 4 * 1024 * 1024 {
            return None;
        }
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        if value["schema_version"] != 3 {
            return None;
        }
        let id = crate::title_names::record_key(&event.title()?);
        let title = &value["titles"][&id];
        let profiles = if title.is_null() {
            &value["profiles"]
        } else {
            &title["profiles"]
        };
        let mut selected: BTreeMap<_, _> = crate::settings_model::API_FAMILIES
            .into_iter()
            .filter_map(|api| {
                let name = format!("{api:?}").to_lowercase();
                let profile =
                    profiles[format!("PORTWYN_API_{}_PROFILE", name.to_uppercase())].as_str()?;
                Some((format!("api-{name}"), profile.to_owned()))
            })
            .collect();
        // The snapshot omits an empty map. That's a known Off control,
        // unlike a missing snapshot or a value we don't understand.
        let mode = match value.get("upscaling_apps") {
            None => Some("off"),
            Some(serde_json::Value::Object(modes)) => modes
                .get(&id)
                .map_or(Some("off"), serde_json::Value::as_str),
            _ => None,
        };
        if let Some(mode @ ("quality" | "balanced" | "performance" | "off")) = mode {
            selected.insert("upscaling".into(), mode.to_owned());
        }
        if let Some(base @ (30 | 40 | 60)) = value["frame_generation_apps"]
            .get(&id)
            .and_then(serde_json::Value::as_u64)
        {
            selected.insert("generation-base".into(), base.to_string());
        }
        Some(selected)
    };
    read().unwrap_or_default()
}

impl SessionTelemetry {
    /// # Errors
    ///
    /// Returns an error when the game log path or an ancestor is a symlink, or
    /// when existing session records or local summaries cannot be read or
    /// saved.
    pub fn new(
        store: TelemetryStore,
        game_logs: &Path,
        runtime_version: &str,
        route: RouteSummary,
    ) -> Result<Self> {
        crate::storage_retention::real_path(game_logs)?;
        // Do not replay records belonging to previous guest boots. Existing
        // unfinished local summaries are separately closed as interrupted.
        let handoffs = Handoffs::new(game_logs, store.clone())?;
        let telemetry = Self {
            host_stopping: false,
            settings_source: None,
            store,
            game_logs: game_logs.to_owned(),
            active: BTreeMap::new(),
            finished: BTreeSet::new(),
            lost_renderers: BTreeSet::new(),
            finished_order: VecDeque::new(),
            unsaved: VecDeque::new(),
            unsaved_tried: None,
            handoffs: Arc::new(Mutex::new(handoffs)),
            worker: None,
            newly_finished: Vec::new(),
            versions: BTreeMap::from([
                ("portwyn".into(), crate::app_version::current().into()),
                ("runtime".into(), runtime_version.into()),
                ("first-displayed-frame-observer".into(), "1".into()),
                ("force-stopped".into(), "false".into()),
            ]),
            requested: route,
            last_poll: None,
            foreground: None,
            window_ping: None,
            started: Instant::now(),
            last_error: None,
            upload_wakeup: None,
            compile_observations: BTreeMap::new(),
            compile_accounted: BTreeMap::new(),
            display_sample: DisplaySample::default(),
            guest_oom_count: 0,
            vm_run: random_run_id(),
            new_incidents: Vec::new(),
            vmm_pid: None,
            renderer_workers: VecDeque::new(),
            displayed_observed: false,
        };
        for mut record in telemetry
            .store
            .sessions()?
            .into_iter()
            .filter(|r| !r.finalized)
        {
            if crate::app_health::recorded(telemetry.store.data_root(), &record.versions) {
                record
                    .versions
                    .insert("portwyn-failed".into(), "true".into());
            }
            record.outcome(
                Outcome::Interrupted,
                record.duration_ms,
                "previous app session ended without a final game observation",
            );
            telemetry
                .store
                .save_session(&record, true, unix_seconds())?;
        }
        Ok(telemetry)
    }

    pub(crate) fn set_upload_wakeup(
        &mut self,
        wakeup: Option<crate::telemetry_upload::UploadWakeup>,
    ) {
        self.upload_wakeup = wakeup;
        // Includes unfinished records recovered/finalized by the constructor.
        if let Some(wakeup) = &self.upload_wakeup {
            wakeup.notify();
        }
    }

    pub(crate) fn focused_presenter(&self, class: &str) -> Option<&str> {
        let now = self.started.elapsed();
        let mut matches = self
            .active
            .values()
            .filter_map(|session| session.present_streams.focused_presenter(class, now));
        let presenter = matches.next()?;
        matches.next().is_none().then_some(presenter)
    }

    /// Compositor commits can clear a stall, including GDI/X11 progress.
    /// They never feed the game's Present metrics.
    pub fn observe_foreground(&mut self, report: Option<&GuestDisplayReport>) {
        self.foreground = report
            .filter(|r| !r.app_name.is_empty())
            .map(|r| (r.clone(), self.started.elapsed()));
    }

    /// Fed by the VMM's once-a-second window poll; nothing here asks for more.
    pub fn observe_windows(&mut self, report: &WindowReport) {
        let sample = report.window_ping.as_ref().filter(|ping| {
            !report.error
                && ping.sample_ms > 0
                && !ping.window_id.is_empty()
                && ping.window_id.len() <= 128
                && ping
                    .unresponsive_since_ms
                    .is_none_or(|at| at <= ping.sample_ms)
                && ping.last_reply_ms.is_none_or(|at| at <= ping.sample_ms)
                && ping
                    .unresponsive_since_ms
                    .zip(ping.last_reply_ms)
                    .is_none_or(|(sent, replied)| sent >= replied)
        });
        let mut focused = report.windows.iter().filter(|w| w.active);
        let Some((ping, window)) = sample.zip(focused.next()).filter(|(ping, w)| {
            focused.next().is_none()
                && ping.window_id == w.id
                && !w.app_id.is_empty()
                && w.app_id.len() <= 256
        }) else {
            self.window_ping = None;
            return;
        };
        if self.window_ping.as_ref().is_none_or(|(old, _, _)| {
            old.window_id != ping.window_id || ping.sample_ms > old.sample_ms
        }) {
            self.window_ping = Some((ping.clone(), window.app_id.clone(), self.started.elapsed()));
        }
    }

    fn focused_window(&self, now: Duration) -> Option<(&WindowPing, &GuestDisplayReport)> {
        let (display, display_at) = self.foreground.as_ref()?;
        let (ping, app_id, ping_at) = self.window_ping.as_ref()?;
        (now.saturating_sub(*display_at) <= Duration::from_secs(3)
            && now.saturating_sub(*ping_at) <= Duration::from_secs(3)
            && display.sample_ms.abs_diff(ping.sample_ms) <= 3000
            && app_id.eq_ignore_ascii_case(&display.app_name))
        .then_some((ping, display))
    }

    #[must_use]
    pub fn active_hang_window(&self, incident_id: &str) -> Option<&str> {
        let (ping, display) = self.focused_window(self.started.elapsed())?;
        (responsiveness(ping) == WindowResponsiveness::Unresponsive
            && self.active.values().any(|active| {
                active.watchdog.still_hung(&ping.window_id, display)
                    && crate::incidents::incident_id(
                        &active.record.session_id,
                        crate::incidents::IncidentClass::Hang,
                        crate::incidents::IncidentDetail::NoFrames,
                    ) == incident_id
            }))
        .then_some(ping.window_id.as_str())
    }

    pub(crate) fn renderer_failure_window<'a>(
        &self,
        event: &crate::incidents::IncidentEvent,
        windows: &'a WindowReport,
    ) -> Option<&'a str> {
        use crate::incidents::incident_id;
        let active = self.active.values().find(|active| {
            incident_id(&active.record.session_id, event.class, event.detail) == event.incident_id
        })?;
        let matching = windows
            .windows
            .iter()
            .filter(|window| matches_window(&active.record, &window.app_id));
        if let Some(focused) = matching.clone().find(|window| window.active) {
            return Some(&focused.id);
        }
        // Only a unique match is safe to close in the background.
        let mut matching = matching;
        let first = matching.next()?;
        matching.next().is_none().then_some(first.id.as_str())
    }

    /// Poll at most once per second, outside render/ring threads. Lifecycle
    /// reads are <=16 KiB, present snapshots <=64 KiB, and streams <=16/launch.
    ///
    /// # Errors
    ///
    /// Returns an error when the session directory cannot be listed or a
    /// session checkpoint cannot be saved.
    fn observe_host_conditions(&mut self) -> Result<()> {
        let pressure = crate::community_insights::memory_pressure();
        let thermal = crate::community_insights::thermal_state();
        for active in self.active.values_mut() {
            if let Some(pressure) = pressure {
                let was = active
                    .record
                    .versions
                    .insert("memory-pressure-active".into(), pressure.to_string())
                    .is_some_and(|s| s == "true");
                let count = active
                    .record
                    .versions
                    .get("memory-pressure-events")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0)
                    .saturating_add(u32::from(pressure && !was));
                active
                    .record
                    .versions
                    .insert("memory-pressure-events".into(), count.to_string());
            }
            if let Some(thermal) = thermal {
                active.peak_thermal = active.peak_thermal.max(Some(thermal));
                let thermal = thermal != crate::telemetry::ThermalState::Nominal;
                let mut conditions: crate::community_insights::Conditions = active
                    .record
                    .versions
                    .get("conditions")
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                conditions.thermal_pressure =
                    Some(thermal || conditions.thermal_pressure.unwrap_or(false));
                active
                    .record
                    .versions
                    .insert("conditions".into(), serde_json::to_string(&conditions)?);
            }
        }
        Ok(())
    }

    /// # Errors
    /// Returns a handoff, checkpoint or local measurement persistence error.
    pub fn poll(&mut self) -> Result<()> {
        self.poll_with_compilation(&|_| false)
    }

    /// Read Linux's files on another thread from now on. What `poll` applies
    /// is then up to one call old.
    pub(crate) fn read_in_background(&mut self) {
        match Worker::start(Arc::clone(&self.handoffs)) {
            Ok(worker) => self.worker = Some(worker),
            Err(error) => eprintln!("Session files are read on the main thread: {error}"),
        }
    }

    fn next_reading(&mut self, now: Instant) -> Option<Reading> {
        let due = self
            .last_poll
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1));
        if self.worker.is_none() {
            return due.then(|| {
                self.last_poll = Some(now);
                let request = self.request();
                telemetry_handoffs::lock(&self.handoffs).read(request)
            });
        }
        let worker = self.worker.as_mut()?;
        let reading = match worker.take() {
            Ok(reading) => reading,
            Err(error) => {
                eprintln!("{error:#}");
                self.worker = None;
                return None;
            }
        };
        if due && !worker.busy() {
            self.last_poll = Some(now);
            let request = self.request();
            if let Some(worker) = &mut self.worker {
                worker.ask(request);
            }
        }
        reading
    }

    fn request(&mut self) -> Request {
        Request {
            finished: std::mem::take(&mut self.newly_finished),
            vmm_pid: self.vmm_pid,
            game_open: !self.active.is_empty(),
        }
    }

    pub(crate) fn poll_with_compilation(&mut self, compiling: &dyn Fn(&str) -> bool) -> Result<()> {
        let now = Instant::now();
        match self.next_reading(now) {
            Some(reading) => self.apply_reading(reading, now, compiling),
            None => Ok(()),
        }
    }

    #[allow(clippy::too_many_lines)] // Read handoffs, join counters, then finalize in that order.
    fn apply_reading(
        &mut self,
        reading: Reading,
        now: Instant,
        compiling: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        self.observe_guest_health(reading.out_of_memory_events);
        self.observe_host_conditions()?;
        let mut result = self.save_unsaved(now, false);
        let mut endings = Vec::new();
        let mut snapshots = Vec::new();
        for (name, handoff) in reading.files? {
            let observed = match handoff {
                Ok(Handoff::Present(snapshot)) => {
                    snapshots.push((name, *snapshot));
                    Ok(())
                }
                Ok(Handoff::Session(event)) => {
                    let id = name.trim_end_matches(".json");
                    if event.status.is_some() || event.game_exited {
                        // A short game may start and finish between host polls.
                        // Establish identity before ingesting its final counters.
                        let mut start = event.clone();
                        start.status = None;
                        start.game_exited = false;
                        start.windows_exception = None;
                        self.observe_guest(id, *start, now)
                            .map(|()| endings.push((id.to_owned(), *event)))
                    } else {
                        self.observe_guest(id, *event, now)
                    }
                }
                Err(error) => Err(error),
            };
            if let Err(error) = observed {
                self.last_error = Some(error.to_string());
            }
        }
        let elapsed = self.started.elapsed();
        for (name, snapshot) in snapshots {
            if let Some(active) = self.active.get_mut(&snapshot.session_id)
                && let Err(error) = active.present_streams.observe(&name, snapshot, elapsed)
            {
                self.last_error = Some(error.to_string());
            }
        }
        // The child's own launch-scoped stream also supplies identity when
        // its API has no D3D loader marker. Join before closing short games.
        self.sync_compiles();
        let foreground = self
            .foreground
            .as_ref()
            .filter(|(_, at)| elapsed.saturating_sub(*at) <= Duration::from_secs(3))
            .map(|(display, _)| display.app_name.as_str());
        let watched = self.focused_window(elapsed).and_then(|(ping, display)| {
            let sessions = self
                .active
                .iter()
                .filter(|(_, active)| matches_window(&active.record, &display.app_name));
            let (id, _) = current(sessions, elapsed)?;
            Some((id.clone(), ping.clone(), display.clone()))
        });
        for (id, active) in &mut self.active {
            let presents = active.present_streams.apply(
                &mut active.record.performance,
                &mut active.record.unavailable,
                elapsed,
                foreground,
            );
            let watchdog = if let Some((_, ping, display)) =
                watched.as_ref().filter(|(target, _, _)| target == id)
            {
                active.watchdog.observe(
                    &ping.window_id,
                    elapsed,
                    display,
                    presents,
                    responsiveness(ping),
                )
            } else {
                active.watchdog = HangWatchdog::default();
                WatchdogState::Watching
            };
            active.update_rates(elapsed, now);
            if let Some(host) = &reading.host {
                let apps = Self::renderer_programs(active);
                let workers = crate::telemetry_actual::game_workers(
                    &self.renderer_workers,
                    &apps,
                    active.opened_at,
                );
                active
                    .host_load
                    .observe(host, &crate::telemetry_actual::worker_pids(&workers));
            }
            if self.displayed_observed {
                active.record.performance.frames_shown = Some(active.frames_shown);
                active
                    .record
                    .unavailable
                    .retain(|s| s != "displayed-frame producer");
            }
            if !active.record.versions.contains_key("first-displayed-frame") {
                active.record.performance.time_to_first_frame_ms = active
                    .present_streams
                    .first_present_ms(active.guest_started_ns);
            }
            active.record.wsi = active.present_streams.wsi();
            let host_ms = active.refresh_elapsed();
            // A splash can stop answering pings between compiler bursts.
            // Keep polling and leave the in-game watchdog unchanged.
            let starting = active.frames_shown < 60 && host_ms < 120_000;
            let new_hang = watchdog == WatchdogState::Hung
                && !active.record.has_outcome(Outcome::Hang)
                && !(starting
                    && active
                        .record
                        .identity
                        .executable_name
                        .as_deref()
                        .is_some_and(compiling));
            let drawn = active
                .record
                .performance
                .frames_presented
                .unwrap_or(0)
                .max(active.frames_shown);
            if watchdog == WatchdogState::Hung {
                active.hung_at_frame = Some(drawn);
                active
                    .record
                    .versions
                    .remove(crate::game_settings::HANG_RECOVERED_KEY);
            } else if active.record.has_outcome(Outcome::Hang)
                && active
                    .hung_at_frame
                    .is_some_and(|hung| drawn >= hung.saturating_add(60))
            {
                active.hung_at_frame = None;
                active.record.versions.insert(
                    crate::game_settings::HANG_RECOVERED_KEY.into(),
                    "true".into(),
                );
            }
            let new_stall = watchdog == WatchdogState::FrameStall
                && active.record.frame_stall_observed_ms.is_none();
            if new_stall {
                active.record.frame_stall_observed_ms = Some(active.record.duration_ms);
            }
            if let Some((average, lowest, fast)) = active.host_load.vmm_speed() {
                // Local only: tells a slowed Mac from a slow build.
                active
                    .record
                    .versions
                    .insert(VMM_SPEED_KEY.into(), format!("{average},{lowest},{fast}"));
            }
            Self::apply_actual(active, &self.renderer_workers);
            send_pending_incidents(
                &self.store,
                self.upload_wakeup.as_ref(),
                &mut self.new_incidents,
                active,
                false,
            );
            if new_hang {
                active.record.outcome(Outcome::Hang, active.record.duration_ms,
                    "no foreground window frame progress for at least 10 seconds; X11 ping unanswered for at least 5 seconds");
                send_incident(
                    &self.store,
                    self.upload_wakeup.as_ref(),
                    &mut self.new_incidents,
                    crate::incidents::IncidentEvent::for_session(
                        &active.record,
                        crate::incidents::IncidentClass::Hang,
                        crate::incidents::IncidentDetail::NoFrames,
                    ),
                );
            }
            if new_hang
                || new_stall
                || now.duration_since(active.last_checkpoint) >= Duration::from_secs(5)
            {
                // The next checkpoint tries again. Endings must still be read.
                result = result.and(
                    self.store
                        .save_session(&active.record, false, unix_seconds()),
                );
                active.last_checkpoint = now;
            }
        }
        self.scan_translator_logs(now, !endings.is_empty());
        // Device teardown publishes on the worker before the game wrapper
        // records exit. Ingest counters first regardless of directory order.
        for (name, event) in endings {
            result = result.and(self.observe_guest(&name, event, now));
        }
        result
    }

    /// Write an ended session. The game is over either way, so a full disk
    /// only delays its record.
    fn save_finished(&mut self, record: SessionRecord, now: Instant) -> Result<()> {
        let result = self.store.save_session(&record, true, unix_seconds());
        if result.is_ok() {
            if let Some(wakeup) = &self.upload_wakeup {
                wakeup.notify();
            }
        } else {
            self.unsaved_tried = Some(now);
            if self.unsaved.len() >= MAX_ACTIVE_SESSIONS {
                self.unsaved.pop_front();
            }
            self.unsaved.push_back(record);
        }
        result
    }

    /// Try the records that couldn't be written again, at most every 10 s.
    fn save_unsaved(&mut self, now: Instant, force: bool) -> Result<()> {
        if self.unsaved.is_empty()
            || !force
                && self
                    .unsaved_tried
                    .is_some_and(|at| now.duration_since(at) < Duration::from_secs(10))
        {
            return Ok(());
        }
        // One failure doesn't hold back the others.
        let mut result = Ok(());
        for record in std::mem::take(&mut self.unsaved) {
            let saved = self.save_finished(record, now);
            result = result.and(saved);
        }
        result
    }

    /// Graphics incompatibilities DXVK or VKD3D-Proton logged in this launch's
    /// Proton log (`game-logs/proton/<title ID>.log`, guest-written). At most
    /// every 10 s per game, or now when a game is ending; bounded reads only.
    fn scan_translator_logs(&mut self, now: Instant, force: bool) {
        const MAX_SCAN: u64 = 512 * 1024;
        let Some(machine) = self.game_logs.parent() else {
            return;
        };
        let Ok(root) = beneath::open_root(&machine.join("game-logs")) else {
            return;
        };
        let Ok(proton) = beneath::open_dir(&root, OsStr::new("proton")) else {
            return;
        };
        for active in self.active.values_mut() {
            let Some(title) = &active.record.identity.title else {
                continue;
            };
            let previous = active.translator_scan;
            if !force
                && previous.is_some_and(|(_, at)| now.duration_since(at) < Duration::from_secs(10))
            {
                continue;
            }
            let name = crate::title_names::proton_log(title);
            let Ok(info) = beneath::stat(&proton, OsStr::new(&name)) else {
                continue;
            };
            let scanned = previous.map_or(0, |(at, _)| at);
            // A shorter file was started again.
            let mut from = if scanned > info.len { 0 } else { scanned };
            active.translator_scan = Some((from, now));
            let launched = UNIX_EPOCH
                + Duration::from_secs(active.record.started_unix_seconds.saturating_sub(5));
            if info.kind != beneath::Kind::File || from == info.len || info.modified < launched {
                continue;
            }
            let Ok(mut file) = beneath::open_file(&proton, OsStr::new(&name)) else {
                continue;
            };
            // The last scan reads the end, whatever is left before it.
            if force {
                from = from.max(info.len.saturating_sub(MAX_SCAN));
            }
            let mut bytes = Vec::new();
            if std::io::Seek::seek(&mut file, io::SeekFrom::Start(from)).is_err()
                || std::io::Read::read_to_end(&mut std::io::Read::take(file, MAX_SCAN), &mut bytes)
                    .is_err()
            {
                continue;
            }
            // Leave an unfinished line for the next scan.
            let whole = match bytes.iter().rposition(|byte| *byte == b'\n') {
                Some(end) if !force => end + 1,
                None if !force && (bytes.len() as u64) < MAX_SCAN => 0,
                _ => bytes.len(),
            };
            active.translator_scan = Some((from + whole as u64, now));
            for detail in
                crate::incidents::classify_translator_log(&String::from_utf8_lossy(&bytes[..whole]))
            {
                send_incident(
                    &self.store,
                    self.upload_wakeup.as_ref(),
                    &mut self.new_incidents,
                    crate::incidents::IncidentEvent::for_session(
                        &active.record,
                        crate::incidents::IncidentClass::GraphicsIncompatibility,
                        detail,
                    ),
                );
            }
        }
    }

    /// Refuse a new session ID once `MAX_ACTIVE_SESSIONS` are open.
    fn admit(&self, name: &str) -> Result<()> {
        ensure!(
            self.active.contains_key(name) || self.active.len() < MAX_ACTIVE_SESSIONS,
            "too many concurrent guest sessions; ignoring {name}"
        );
        Ok(())
    }

    /// Remember a finished ID, forgetting the oldest past the cap.
    fn remember_finished(&mut self, name: &str) {
        if self.finished.insert(name.to_owned()) {
            self.finished_order.push_back(name.to_owned());
            self.newly_finished.push(name.to_owned());
        }
        while self.finished_order.len() > MAX_FINISHED_SESSIONS {
            if let Some(oldest) = self.finished_order.pop_front() {
                self.finished.remove(&oldest);
                self.lost_renderers.remove(&oldest);
            }
        }
    }

    /// Where the app's and each title's settings are, for the launch record,
    /// and whether this session's interface is Retina.
    pub fn set_settings_source(
        &mut self,
        application_support: &Path,
        catalogue: &Path,
        retina: bool,
    ) {
        self.settings_source = Some((application_support.to_owned(), catalogue.to_owned(), retina));
    }

    fn save_launch_settings(
        &self,
        title: Option<&TitleKey>,
        event: &GuestSession,
        routes: &BTreeMap<String, String>,
    ) {
        let (Some((root, catalogue, retina)), Some(title)) = (&self.settings_source, title) else {
            return;
        };
        let reported = crate::cold_compilation::reported(
            event.cold_draws,
            event.background_shader_mode,
            event.faster_shader_preparation,
        );
        // Linux's snapshot has the player's settings, not this launch's.
        let switches = crate::route_switch::of_launch(&self.store, title, unix_seconds());
        let mut routes = routes.clone();
        for (row, switch) in &switches {
            routes.insert(row.clone(), switch.profile.clone());
        }
        let saved = crate::library_model::LibraryModel::open(root.clone(), catalogue)
            .and_then(|model| model.launch_settings(&title.title_id(), &reported, &routes, *retina))
            .and_then(|mut settings| {
                for setting in settings.iter_mut().filter(|s| s.ran_with.is_some()) {
                    setting.why = switches.get(&setting.id).map(|switch| switch.why);
                }
                crate::launch_settings::add_guest_tuning(
                    &mut settings,
                    &guest_route_log(&self.game_logs),
                    title,
                    event.started_unix_seconds,
                );
                self.store
                    .save_launch_settings(&event.session_id, &settings)
            });
        if let Err(error) = saved {
            eprintln!("Session settings: {error:#}");
        }
    }

    #[allow(clippy::too_many_lines)] // One handoff updates its launch capture, routes and lifecycle together.
    fn observe_guest(&mut self, name: &str, event: GuestSession, now: Instant) -> Result<()> {
        event.validate(name)?;
        if self.finished.contains(name) {
            return Ok(());
        }
        self.admit(name)?;
        let title = event.title();
        if !self.active.contains_key(name) && title.as_ref().is_some_and(TitleKey::shareable) {
            let _ = self.store.setup_step(
                crate::community_events::SetupStep::FirstGameLaunched,
                None,
                None,
                unix_seconds(),
            );
            if let Some(wakeup) = &self.upload_wakeup {
                wakeup.notify();
            }
        }
        let setting_changes = if self.active.contains_key(name) {
            None
        } else {
            self.store.take_settings_changes(title.as_ref()).ok()
        };
        let requested_profiles =
            if !self.active.contains_key(name) && event.requested_route == "composed" {
                captured_title_profiles(&self.game_logs, &event)
            } else {
                BTreeMap::new()
            };
        if !self.active.contains_key(name) {
            self.save_launch_settings(title.as_ref(), &event, &requested_profiles);
        }
        let active = self.active.entry(name.to_owned()).or_insert_with(|| {
            let mut route = self.requested.clone();
            route.requested.extend(requested_profiles);
            record_cold_draw_policy(&mut route, &event);
            if let Some(title) = &title {
                route.requested.insert("title_id".into(), title.title_id());
            }
            if !event.requested_route.is_empty() {
                route
                    .requested
                    .insert("stack".into(), event.requested_route.clone());
            }
            route.lean = event.lean;
            route.graphics_pipeline_library = event.graphics_pipeline_library;
            Active {
                record: SessionRecord {
                    schema_version: 1,
                    finalized: false,
                    session_id: name.to_owned(),
                    started_unix_seconds: event.started_unix_seconds,
                    duration_ms: event.duration_ms,
                    identity: SessionIdentity {
                        title: title.clone(),
                        executable_name: Some(event.executable_name.clone()),
                        executable_sha256: None,
                        process_role: event.process_role.clone(),
                    },
                    route,
                    versions: {
                        let mut versions = self.versions.clone();
                        if let Some(id) = crate::app_health::current_run() {
                            versions.insert("portwyn-run-id".into(), id.into());
                        }
                        if let Some(changes) = setting_changes
                            && let Ok(value) = serde_json::to_string(&changes)
                        {
                            versions.insert("setting-changes".into(), value);
                        }
                        let mut conditions = crate::community_insights::conditions();
                        if let Some(display) = versions.get("display-conditions").and_then(|s| {
                            serde_json::from_str::<crate::community_insights::Conditions>(s).ok()
                        }) {
                            conditions.resolution = display.resolution;
                            conditions.refresh = display.refresh;
                            conditions.window = display.window;
                        }
                        if let Ok(value) = serde_json::to_string(&conditions) {
                            versions.insert("conditions".into(), value);
                        }
                        versions
                    },
                    outcomes: Vec::new(),
                    frame_stall_observed_ms: None,
                    windows_exception: None,
                    performance: Performance::default(),
                    wsi: None,
                    load: None,
                    unavailable: vec![
                        "game-present producer".into(),
                        "displayed-frame producer".into(),
                        "compile stage counters".into(),
                        "CPU/GPU/memory counters".into(),
                        "actual loaded graphics route".into(),
                    ],
                },
                started: now,
                watchdog: HangWatchdog::default(),
                frame_intervals: TimingHistogram::default(),
                startup: crate::telemetry_present::Startup::default(),
                flush_to_display: TimingHistogram::default(),
                last_present: None,
                present_streams: PresentStreams::for_title(title.as_ref()),
                guest_started_ns: event.started_monotonic_ns,
                last_checkpoint: now,
                translator_scan: None,
                loaded_graphics: Vec::new(),
                guest_load: None,
                host_load: crate::telemetry_load::LoadAccumulator::default(),
                frames_shown: 0,
                display_time: Duration::ZERO,
                display_intervals: 0,
                last_display: None,
                rates: PresentationRates::default(),
                peak_thermal: None,
                opened_at: self.started.elapsed(),
                pending_incidents: Vec::new(),
                hung_at_frame: None,
            }
        });
        // Live launcher heartbeats can repeat the initial zero-duration handoff.
        // Keep the most recent clock for History, but use the guest's actual
        // game-exit duration even if it is shorter than a host checkpoint.
        let ended = event.status.is_some() || event.game_exited;
        active.record.duration_ms = if ended {
            event.duration_ms
        } else {
            active.record.duration_ms.max(event.duration_ms)
        };
        for helper in &event.launcher_helpers_closed {
            // Diagnostic metadata only; the existing History layout is unchanged.
            active.record.route.actual.insert(
                format!("launcher-helper:{}:{}", helper.pid, helper.action),
                helper.program.clone(),
            );
        }
        record_process_routes(&mut active.record, event.process_routes)?;
        crate::telemetry_actual::validate(&event.loaded_graphics, event.guest_load.as_ref())?;
        if !event.loaded_graphics.is_empty() {
            active.loaded_graphics = event.loaded_graphics;
        }
        if event.guest_load.is_some() {
            active.guest_load = event.guest_load;
        }
        Self::apply_actual(active, &self.renderer_workers);
        send_pending_incidents(
            &self.store,
            self.upload_wakeup.as_ref(),
            &mut self.new_incidents,
            active,
            event.status.is_some() || event.game_exited,
        );
        active.record.windows_exception = event
            .windows_exception
            .filter(|code| code.len() == 8 && code.bytes().all(|b| b.is_ascii_hexdigit()));
        if ended {
            let has_frame = active
                .record
                .performance
                .frames_shown
                .is_some_and(|n| n > 0)
                || active.record.versions.contains_key("first-displayed-frame");
            let rejected = active.record.outcomes.iter().any(|o| {
                o.class == Outcome::LaunchFailure && o.evidence.starts_with("route rejected")
            });
            let interrupted =
                event.launcher_interrupted && event.game_exited && event.status.is_none();
            let outcome = if self.host_stopping || interrupted {
                Outcome::Interrupted
            } else if event.known_refusal.is_some() {
                Outcome::KnownRefusal
            } else if event.launch_failure
                || event.duration_ms < 30_000
                    && !has_frame
                    && (event.status != Some(0) || active.record.windows_exception.is_some())
            {
                Outcome::LaunchFailure
            } else if event.status.is_some_and(|status| status != 0)
                || active.record.windows_exception.is_some()
            {
                Outcome::GameCrash
            } else if event.status == Some(0) {
                Outcome::CleanExit
            } else {
                Outcome::Interrupted
            };
            // A copy-protection or activation refusal stays local; it isn't a
            // Portwyn launch failure.
            if !has_frame && matches!(outcome, Outcome::LaunchFailure | Outcome::GameCrash) {
                let _ = self.store.setup_step(
                    crate::community_events::SetupStep::FirstFrameShown,
                    Some(crate::community_events::SetupFailure::Launch),
                    None,
                    unix_seconds(),
                );
            }
            let exit_evidence = event.known_refusal.map_or_else(
                || if interrupted {
                    "launcher ended without an exit status and no game processes remain".into()
                } else if event.launch_failure {
                    "route rejected before launch".into()
                } else { event.status.map_or_else(
                    || "game process exited; exit status unavailable; launcher may still be running".into(),
                    |status| {
                        let source = if event.game_exited { "game process" } else { "Wine command" };
                        format!("{source} exit status={status}; exception evidence is separate")
                    },
                ) },
                |refusal| refusal.evidence().into(),
            );
            // A renderer may retry a smaller allocation successfully. Only
            // explain a refusal if that game's process failed soon after.
            if matches!(outcome, Outcome::GameCrash | Outcome::LaunchFailure)
                && !event.launch_failure
                && !rejected
                && !active.record.has_outcome(Outcome::OutOfMemory)
                && Self::recent_budget_refusal(
                    active,
                    &self.renderer_workers,
                    self.started.elapsed(),
                )
            {
                active.record.outcome(
                    Outcome::OutOfMemory,
                    event.duration_ms,
                    "Metal allocation refused shortly before game failure",
                );
                send_incident(
                    &self.store,
                    self.upload_wakeup.as_ref(),
                    &mut self.new_incidents,
                    crate::incidents::IncidentEvent::for_session(
                        &active.record,
                        crate::incidents::IncidentClass::OutOfMemory,
                        crate::incidents::IncidentDetail::HostMemory,
                    ),
                );
            }
            active
                .record
                .outcome(outcome, event.duration_ms, &exit_evidence);
            let evidence =
                if outcome == Outcome::GameCrash && active.record.windows_exception.is_some() {
                    crate::incidents::Evidence::WindowsException
                } else if outcome == Outcome::LaunchFailure && (event.launch_failure || rejected) {
                    crate::incidents::Evidence::RouteRejected
                } else {
                    crate::incidents::Evidence::None
                };
            if outcome == Outcome::LaunchFailure && event.launch_failure {
                send_incident(
                    &self.store,
                    self.upload_wakeup.as_ref(),
                    &mut self.new_incidents,
                    crate::incidents::IncidentEvent::for_session(
                        &active.record,
                        crate::incidents::IncidentClass::GraphicsIncompatibility,
                        crate::incidents::IncidentDetail::RouteRejected,
                    ),
                );
            }
            if let Some((class, detail)) = crate::incidents::for_outcome(outcome, evidence) {
                send_incident(
                    &self.store,
                    self.upload_wakeup.as_ref(),
                    &mut self.new_incidents,
                    crate::incidents::IncidentEvent::for_session(&active.record, class, detail),
                );
            }
            self.remember_finished(name);
            if let Some(ended) = self.active.remove(name) {
                self.save_finished(ended.record, now)?;
            }
        } else if let Err(error) = self
            .store
            .save_session(&active.record, false, unix_seconds())
        {
            // The next checkpoint writes it.
            self.last_error = Some(error.to_string());
        }
        Ok(())
    }

    /// Feed actual per-game API presents from an aggregate producer, using its
    /// monotonic clock. Call outside the rendering thread. Surface commits or
    /// whole-desktop frame completions must not call this method.
    pub fn observe_game_present(&mut self, session_id: &str, presented_at: Duration) {
        let Some(active) = self.active.get_mut(session_id) else {
            return;
        };
        if let Some(previous) = active.last_present
            && let Some(interval) = presented_at.checked_sub(previous)
        {
            active.frame_intervals.observe(interval);
        }
        if active
            .last_present
            .is_some_and(|previous| presented_at <= previous)
        {
            return;
        }
        active.last_present = Some(presented_at);
        let performance = &mut active.record.performance;
        performance.frames_presented =
            Some(performance.frames_presented.unwrap_or(0).saturating_add(1));
        performance
            .time_to_first_frame_ms
            .get_or_insert(u64::try_from(active.started.elapsed().as_millis()).unwrap_or(u64::MAX));
        performance.game_frame_times = active.frame_intervals.summary();
        performance.frame_phases = Some(active.startup.observe(&active.frame_intervals));
        performance.frame_time_source = Some(FrameTimeSource::GamePresent);
        active
            .record
            .unavailable
            .retain(|v| v != "game-present producer");
    }

    #[allow(clippy::too_many_lines)] // One branch for each kind of log line.
    pub fn observe_log(&mut self, line: &str) {
        use crate::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
        // A console colour reset left by earlier output can precede a marker.
        let line = line.trim_start_matches("\u{1b}[0m");
        if let Some(pid) = line.strip_prefix("PORTWYN_METAL_BUDGET_REFUSED:") {
            if let Ok(pid) = pid.parse::<i32>()
                && pid > 0
                && let Some(worker) = self
                    .renderer_workers
                    .iter_mut()
                    .rev()
                    .find(|w| w.pid == pid)
                && worker.driver == "kosmickrisp"
            {
                worker.budget_refused = Some(self.started.elapsed());
            }
            return;
        }
        if line.contains("PORTWYN_RENDERER_SETTINGS:") {
            if let Some(worker) =
                crate::telemetry_actual::renderer_worker(line, self.started.elapsed())
            {
                if self.renderer_workers.len() >= 256 {
                    self.renderer_workers.pop_front();
                }
                self.renderer_workers.push_back(worker);
            }
            return;
        }
        let Some((incident, detail)) = crate::incidents::classify_log(line) else {
            return;
        };
        let class = match incident {
            IncidentClass::RendererFailure => Some(Outcome::RendererFailure),
            IncidentClass::CompileWorkerCrash => Some(Outcome::CompileWorkerCrash),
            IncidentClass::OutOfMemory => Some(Outcome::OutOfMemory),
            IncidentClass::GraphicsIncompatibility if detail == IncidentDetail::RouteRejected => {
                Some(Outcome::LaunchFailure)
            }
            _ => None,
        };
        // Unscoped text cannot attribute a failure to one of several games;
        // it is still reported, without a game.
        let mut attributed = self.active.len() == 1;
        // A worker's line can come from the desktop, Steam or a helper. Only
        // its process number ties it to the game; `observe_context_loss`
        // covers a game that loses its renderer.
        if attributed
            && matches!(
                detail,
                IncidentDetail::DeviceLost
                    | IncidentDetail::RingError
                    | IncidentDetail::MetalError
                    | IncidentDetail::WorkerFailed
            )
        {
            attributed = log_pid(line).is_some_and(|pid| {
                self.active.values().all(|active| {
                    // A PID may serve more than one context or be reused.
                    // An older game match cannot disambiguate conflicting owners.
                    let programs = Self::renderer_programs(active);
                    let mut owners = self
                        .renderer_workers
                        .iter()
                        .filter(|w| w.pid == pid && w.seen >= active.opened_at)
                        .peekable();
                    owners.peek().is_some()
                        && owners.all(|w| {
                            programs
                                .iter()
                                .any(|p| crate::telemetry_actual::same_program(p, &w.program))
                        })
                })
            });
        }
        if attributed && let Some(active) = self.active.values_mut().next() {
            if incident == IncidentClass::OutOfMemory {
                let program = line
                    .strip_prefix("PORTWYN_MEMORY_NOTICE:")
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                    .and_then(|value| {
                        value
                            .get("program")
                            .and_then(|name| name.as_str())
                            .map(str::to_owned)
                    });
                // The guest names the process by its 15-byte comm
                // (Skyhaven.x64.ex); the session knows the launcher's name,
                // and the presenting processes' names.
                let same = |exe: &str, name: &str| {
                    exe.eq_ignore_ascii_case(name)
                        || name.len() == 15
                            && exe.len() > 15
                            && exe.is_char_boundary(15)
                            && exe[..15].eq_ignore_ascii_case(name)
                };
                attributed = program.as_ref().is_some_and(|name| {
                    active
                        .record
                        .identity
                        .executable_name
                        .as_ref()
                        .is_some_and(|exe| same(exe, name))
                        || active.present_streams.any_app(|exe| same(exe, name))
                });
            }
            if attributed {
                active.refresh_elapsed();
                let elapsed = active.record.duration_ms;
                if let Some(class) = class {
                    active.record.outcome(
                        class,
                        elapsed,
                        if detail == IncidentDetail::RouteRejected {
                            "route rejected; host failure marker"
                        } else {
                            "host failure marker; game exit tracked independently"
                        },
                    );
                }
                let event = IncidentEvent::for_session(&active.record, incident, detail);
                send_incident(
                    &self.store,
                    self.upload_wakeup.as_ref(),
                    &mut self.new_incidents,
                    event,
                );
                return;
            }
        }
        let runtime = self.versions.get("runtime").cloned();
        send_incident(
            &self.store,
            self.upload_wakeup.as_ref(),
            &mut self.new_incidents,
            IncidentEvent::unattributed(&self.vm_run, incident, detail, runtime.as_deref()),
        );
    }

    pub(crate) fn observe_compiles(
        &mut self,
        observations: &BTreeMap<(u32, u32, String), portwyn_core::CompileCounts>,
    ) {
        self.compile_observations.clone_from(observations);
        self.sync_compiles();
    }

    pub(crate) fn configure_compiler(&mut self, plan: &crate::vm_service::VmLaunchPlan) {
        let get = |key| {
            plan.environment
                .get(std::ffi::OsStr::new(key))
                .and_then(|v| v.to_str())
        };
        let compiler = match get("PORTWYN_KK_SHADER_COMPILER") {
            Some("msc") => portwyn_core::ShaderCompiler::Msc,
            Some("msl") => portwyn_core::ShaderCompiler::Msl,
            _ => return,
        };
        let Some(workers) = get("PORTWYN_KK_MSC_WORKERS")
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|v| *v <= 16)
        else {
            return;
        };
        let lean = match get("PORTWYN_KK_MSC_LEAN") {
            Some("1") => true,
            Some("0") => false,
            _ => return,
        };
        let maximize_compilation = match get("PORTWYN_KK_MAXIMIZE_COMPILATION") {
            Some("1") => true,
            Some("0") => false,
            _ => return,
        };
        let boolean = |name| match get(name) {
            Some("1") => Some(true),
            Some("0") => Some(false),
            _ => None,
        };
        let pipeline_futures = (|| {
            Some(crate::telemetry::PipelineFuturePolicy {
                enabled: boolean("PORTWYN_KK_PIPELINE_FUTURES")?,
                threads: get("PORTWYN_KK_PIPELINE_THREADS")?
                    .parse::<u8>()
                    .ok()
                    .filter(|v| *v <= 16)?,
                promote: boolean("PORTWYN_KK_PIPELINE_PROMOTE")?,
                dedupe: boolean("PORTWYN_KK_PIPELINE_DEDUPE")?,
                guest_creation: match get("VN_PORTWYN_PIPELINE_CREATE") {
                    Some("sync") => Some(portwyn_core::PipelineGuestCreation::Sync),
                    Some("upstream-async") => {
                        Some(portwyn_core::PipelineGuestCreation::UpstreamAsync)
                    }
                    Some("tracked") => Some(portwyn_core::PipelineGuestCreation::Tracked),
                    _ => None,
                },
            })
        })();
        self.requested.compiler_policy = Some(crate::telemetry::CompilerPolicy {
            background_shader_mode: None,
            compute_at_load: None,
            faster_shader_preparation: None,
            query_audit: boolean("PORTWYN_KK_QUERY_AUDIT"),
            cold_draws: None,
            observed_emulation: match get("PORTWYN_KK_MSC_OBSERVED") {
                Some("1") => Some(true),
                Some("0") => Some(false),
                _ => None,
            },
            compile_qos: match get("PORTWYN_KK_COMPILE_QOS") {
                Some("1") => Some(true),
                Some("0") => Some(false),
                _ => None,
            },
            compiler,
            workers,
            lean,
            maximize_compilation,
            pipeline_futures,
            warm_workers: match get("PORTWYN_KK_MSC_WARM_WORKERS") {
                Some("1") => Some(true),
                Some("0") => Some(false),
                _ => None,
            },
            prune_emulation: match get("PORTWYN_KK_MSC_PRUNE") {
                Some("1") => Some(true),
                Some("0") => Some(false),
                _ => None,
            },
            flexible_pipelines: match get("PORTWYN_KK_FLEXIBLE_PIPELINES") {
                Some("1") => Some(true),
                Some("0") => Some(false),
                _ => None,
            },
            metal_tasks: (|| {
                Some(crate::telemetry::MetalTaskPolicy {
                    asynchronous: match get("PORTWYN_KK_METAL_ASYNC") {
                        Some("1") => true,
                        Some("0") => false,
                        _ => return None,
                    },
                    inflight: get("PORTWYN_KK_METAL_INFLIGHT")?
                        .parse::<u8>()
                        .ok()
                        .filter(|v| *v <= 64)?,
                })
            })(),
        });
    }

    fn sync_compiles(&mut self) {
        for (key, counts) in &self.compile_observations {
            let name = &key.2;
            let matching: Vec<_> = self
                .active
                .iter_mut()
                .filter(|(_, active)| {
                    active.present_streams.matches_app(name)
                        || active
                            .record
                            .identity
                            .executable_name
                            .as_ref()
                            .is_some_and(|exe| exe.eq_ignore_ascii_case(name))
                        || active.record.route.actual.keys().any(|key| {
                            key.strip_prefix("process:")
                                .is_some_and(|exe| exe.eq_ignore_ascii_case(name))
                        })
                })
                .collect();
            if matching.len() != 1 {
                continue;
            }
            let (_, active) = matching.into_iter().next().expect("one matching session");
            let previous = self.compile_accounted.entry(key.clone()).or_default();
            if previous == counts {
                continue;
            }
            let compiler = active.record.route.compiler.get_or_insert_default();
            compiler.add_delta(counts, previous);
            active.record.performance.pipeline_creations = compiler.pipeline_creations;
            active.record.performance.pipeline_first_skips = compiler.pipeline_first_skips;
            active.present_streams.pipeline_creations = compiler.pipeline_creations;
            active.record.performance.pipeline_cache_hits = compiler.pipeline_cache_hits;
            active.record.performance.pipeline_cache_misses = compiler.pipeline_cache_misses;
            active.record.performance.compile_conversion = compiler
                .compile_conversion
                .as_deref()
                .and_then(portwyn_core::TimingHistogram::summary);
            active.record.performance.compile_metal_build = compiler
                .compile_metal_build
                .as_deref()
                .and_then(portwyn_core::TimingHistogram::summary);
            active.record.performance.msl_fallbacks = compiler.msl_fallbacks;
            let fell_back = compiler.worker_fallback
                + compiler.transform_feedback_fallback
                + compiler.unsupported_fallback
                + compiler.other_fallback
                > 0;
            previous.clone_from(counts);
            let fallback = (
                crate::incidents::IncidentClass::GraphicsIncompatibility,
                crate::incidents::IncidentDetail::ShaderFallback,
            );
            if fell_back && !active.pending_incidents.contains(&fallback) {
                active.pending_incidents.push(fallback);
            }
            send_pending_incidents(
                &self.store,
                self.upload_wakeup.as_ref(),
                &mut self.new_incidents,
                active,
                false,
            );
            active
                .record
                .unavailable
                .retain(|v| v != "compile stage counters");
        }
    }

    /// Record an explicit host shutdown before final guest exit handoffs.
    fn observe_guest_health(&mut self, out_of_memory_events: Option<u64>) {
        let Some(events) = out_of_memory_events else {
            return;
        };
        let delta = events.saturating_sub(self.guest_oom_count);
        self.guest_oom_count = events;
        for active in self.active.values_mut() {
            let previous = active
                .record
                .versions
                .get("out-of-memory-events")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            active.record.versions.insert(
                "out-of-memory-events".into(),
                previous.saturating_add(delta).min(1_000_000).to_string(),
            );
        }
    }

    /// Local only: lets an old route failure retire after a runtime update.
    /// The upload summary carries approved fields, never this key.
    pub fn set_runtime_build(&mut self, build: &str) {
        self.versions.insert(
            crate::game_settings::RUNTIME_BUILD_KEY.into(),
            build.chars().take(16).collect(),
        );
    }

    /// Settings in effect for games launched from now on.
    pub fn set_session_settings(&mut self, settings: &crate::community_insights::SessionSettings) {
        if let Ok(value) = serde_json::to_string(settings) {
            self.versions
                .insert(crate::telemetry::SESSION_SETTINGS_KEY.into(), value);
        }
    }

    /// The VMM whose process tree is sampled for host load.
    pub fn set_vmm_pid(&mut self, pid: Option<u32>) {
        self.vmm_pid = pid.and_then(|p| i32::try_from(p).ok());
    }

    fn renderer_programs(active: &Active) -> Vec<&str> {
        let mut programs = active.present_streams.app_names();
        for loaded in &active.loaded_graphics {
            let program = loaded.renderer_program();
            if !programs.contains(&program) {
                programs.push(program);
            }
        }
        programs
    }

    pub(crate) fn lost_renderer(&self, session: &str) -> bool {
        self.lost_renderers.contains(session)
    }

    /// Whether `program` belongs to a game that is running.
    pub(crate) fn runs_game(&self, program: &str) -> bool {
        self.active
            .values()
            .any(|active| is_game_program(active, program))
    }

    /// Only a typed host event can identify a disconnected game worker.
    /// A helper, the desktop or two games with the same executable must
    /// never put this failure in an unrelated game's History.
    pub(crate) fn observe_context_loss(&mut self, failure: &portwyn_core::GraphicsContextFailure) {
        use crate::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
        let Some(owner) = failure.owner.as_deref().filter(|_| !failure.desktop) else {
            return;
        };
        let mut matches = self
            .active
            .values_mut()
            .filter(|active| is_game_program(active, owner));
        let Some(active) = matches.next() else {
            return;
        };
        if matches.next().is_some()
            || Self::recent_budget_refusal(active, &self.renderer_workers, self.started.elapsed())
        {
            return;
        }
        let record = &mut active.record;
        self.lost_renderers.insert(record.session_id.clone());
        if record.has_outcome(Outcome::RendererFailure) {
            return;
        }
        let elapsed = u64::try_from(active.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        record.outcome(
            Outcome::RendererFailure,
            elapsed,
            "game renderer context lost",
        );
        record.duration_ms = record.duration_ms.max(elapsed);
        send_incident(
            &self.store,
            self.upload_wakeup.as_ref(),
            &mut self.new_incidents,
            IncidentEvent::for_session(
                record,
                IncidentClass::RendererFailure,
                IncidentDetail::SessionFailed,
            ),
        );
    }

    fn recent_budget_refusal(
        active: &Active,
        workers: &VecDeque<crate::telemetry_actual::RendererWorker>,
        now: Duration,
    ) -> bool {
        let mut programs = Self::renderer_programs(active);
        if let Some(name) = active.record.identity.executable_name.as_deref() {
            programs.push(name);
        }
        crate::telemetry_actual::game_workers(workers, &programs, active.opened_at)
            .iter()
            .any(|w| {
                w.budget_refused
                    .is_some_and(|at| now.saturating_sub(at) < Duration::from_secs(10))
            })
    }

    fn apply_actual(
        active: &mut Active,
        workers: &VecDeque<crate::telemetry_actual::RendererWorker>,
    ) {
        let programs = Self::renderer_programs(active);
        let game = crate::telemetry_actual::game_workers(workers, &programs, active.opened_at);
        let host = active
            .host_load
            .summary(active.started.elapsed().as_secs(), !game.is_empty());
        crate::telemetry_actual::apply(
            &mut active.record,
            active.present_streams.selected_app(),
            &active.loaded_graphics,
            &game,
            host,
            active.guest_load.as_ref(),
        );
    }

    pub fn mark_host_stopping(&mut self) {
        self.host_stopping = true;
    }

    pub fn mark_force_stopping(&mut self) {
        self.mark_host_stopping();
        for active in self.active.values_mut() {
            active
                .record
                .versions
                .insert("force-stopped".into(), "true".into());
        }
    }

    pub fn desktop_ready(&mut self) {
        self.versions.insert(
            "vm-start-ms".into(),
            self.started.elapsed().as_millis().to_string(),
        );
        let _ = self.store.setup_step(
            crate::community_events::SetupStep::LinuxStarted,
            None,
            None,
            unix_seconds(),
        );
        if let Some(wakeup) = &self.upload_wakeup {
            wakeup.notify();
        }
    }

    /// Home owns one display surface. Never combine the history of two games.
    fn home_target(&self, windows: Option<&WindowReport>) -> Option<(usize, &str, &Active)> {
        let foreground = self
            .foreground
            .as_ref()
            .filter(|(_, at)| self.started.elapsed().saturating_sub(*at) <= Duration::from_secs(3))
            .map(|(report, _)| report.app_name.as_str());
        let visible = self
            .active
            .iter()
            .enumerate()
            .filter(|(_, (_, a))| a.in_front(windows, foreground))
            .map(|(index, (id, a))| ((index, id.as_str()), a));
        let ((index, id), active) = current(visible, self.started.elapsed())?;
        Some((index, id, active))
    }

    #[must_use]
    pub fn scales_home(&self, windows: Option<&WindowReport>) -> bool {
        self.home_target(windows)
            .is_some_and(|(_, _, active)| active.uses_upscaling())
    }

    /// Pop Out windows keep their own scale when keyboard focus changes.
    #[must_use]
    pub fn scales_window(&self, app_id: &str) -> bool {
        let matches = self
            .active
            .values()
            .filter(|a| matches_window(&a.record, app_id))
            .map(|a| ((), a));
        current(matches, self.started.elapsed()).is_some_and(|((), a)| a.uses_upscaling())
    }

    #[must_use]
    pub fn generation_target(&self, windows: Option<&WindowReport>) -> Option<(&str, u16)> {
        let (_, id, active) = self.home_target(windows)?;
        let base = active
            .record
            .route
            .requested
            .get("generation-base")?
            .parse()
            .ok()?;
        matches!(base, 30 | 40 | 60).then_some((id, base))
    }

    /// A presented Mac drawable, an active matching Steam window and a
    /// launch-scoped game Present are all required. This attributes first
    /// display; it doesn't claim that the game drew correct pixels.
    pub fn observe_displayed(
        &mut self,
        mut sample: DisplaySample,
        windows: Option<&portwyn_protocol::WindowReport>,
    ) {
        let previous = &self.display_sample;
        let delta = DisplaySample {
            real: sample.real.saturating_sub(previous.real),
            generated: sample.generated.saturating_sub(previous.generated),
            scaled: sample.scaled.saturating_sub(previous.scaled),
            fallbacks: sample.fallbacks.saturating_sub(previous.fallbacks),
            timings: sample.timings.take(),
            ..sample
        };
        self.display_sample = sample;
        // The first report only sets the baseline.
        let first = !self.displayed_observed;
        self.displayed_observed = true;
        let unchanged = delta.real == 0 && delta.generated == 0;
        if unchanged && self.active.values().all(|a| a.last_display.is_none()) {
            return;
        }
        let now = Instant::now();
        // Avoid cloning a session ID on the per-frame path.
        let target = self.home_target(windows).map(|(index, _, _)| index);
        for (index, active) in self.active.values_mut().enumerate() {
            if first || target != Some(index) {
                active.last_display = None;
                active.rates.previous = None;
            } else if !unchanged {
                active.observe_home(&delta, now);
            }
            if unchanged {
                continue;
            }
            active.record.performance.frames_shown = Some(active.frames_shown);
            active
                .record
                .unavailable
                .retain(|s| s != "displayed-frame producer");
        }
        if delta.real == 0 {
            return;
        }
        for active in self.active.values_mut() {
            if active.record.performance.time_to_first_frame_ms.is_none()
                || active.record.versions.contains_key("first-displayed-frame")
            {
                continue;
            }
            let matching = window_app_id(&active.record).is_some_and(|id| {
                windows.is_some_and(|r| r.windows.iter().any(|w| w.active && w.app_id == id))
            });
            if !matching {
                continue;
            }
            active
                .record
                .versions
                .insert("first-displayed-frame".into(), "true".into());
            active.record.performance.time_to_first_frame_ms =
                Some(u64::try_from(active.started.elapsed().as_millis()).unwrap_or(u64::MAX));
            active
                .record
                .unavailable
                .retain(|s| s != "displayed-frame producer");
            let _ = self.store.setup_step(
                crate::community_events::SetupStep::FirstFrameShown,
                None,
                None,
                unix_seconds(),
            );
            if let Some(wakeup) = &self.upload_wakeup {
                wakeup.notify();
            }
        }
    }

    pub fn observe_display_conditions(
        &mut self,
        report: Option<&portwyn_core::GuestDisplayReport>,
        windows: Option<&portwyn_protocol::WindowReport>,
    ) {
        use crate::community_insights::{Conditions, RefreshClass, ResolutionClass, WindowClass};
        let conditions = Conditions {
            resolution: report.map(|r| {
                if u64::from(r.width) * u64::from(r.height) <= 1920 * 1080 {
                    ResolutionClass::UpTo1080p
                } else if u64::from(r.width) * u64::from(r.height) <= 2560 * 1440 {
                    ResolutionClass::P1440
                } else {
                    ResolutionClass::K4OrMore
                }
            }),
            refresh: report.map(|r| {
                if r.refresh_millihz <= 60_500 {
                    RefreshClass::UpTo60
                } else if r.refresh_millihz <= 120_500 {
                    RefreshClass::UpTo120
                } else {
                    RefreshClass::Over120
                }
            }),
            window: None,
            ..Conditions::default()
        };
        if let Ok(value) = serde_json::to_string(&conditions) {
            self.versions.insert("display-conditions".into(), value);
        }
        for active in self.active.values_mut() {
            let fullscreen = window_app_id(&active.record)
                .and_then(|id| windows.and_then(|r| r.windows.iter().find(|w| w.app_id == id)))
                .and_then(|w| w.fullscreen);
            let mut observed: Conditions = active
                .record
                .versions
                .get("conditions")
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            observed.resolution = conditions.resolution;
            observed.refresh = conditions.refresh;
            observed.window = fullscreen.map(|f| {
                if f {
                    WindowClass::Fullscreen
                } else {
                    WindowClass::Windowed
                }
            });
            if let Ok(value) = serde_json::to_string(&observed) {
                active.record.versions.insert("conditions".into(), value);
            }
        }
    }

    /// # Errors
    ///
    /// Returns an error when the final poll fails or a finished session
    /// summary cannot be saved.
    pub fn finish_vm(&mut self, clean: bool) -> Result<()> {
        // Capture a final guest exit file even when the last regular poll was
        // less than a second ago.
        self.last_poll = None;
        let mut result = Ok(());
        if let Some(reading) = self.worker.take().and_then(Worker::finish) {
            result = self.apply_reading(reading, Instant::now(), &|_| false);
        }
        result = result.and(self.poll());
        result = result.and(self.save_unsaved(Instant::now(), true));
        let failed = !clean && !self.host_stopping;
        if failed && self.active.is_empty() {
            let runtime = self.versions.get("runtime").cloned();
            send_incident(
                &self.store,
                self.upload_wakeup.as_ref(),
                &mut self.new_incidents,
                crate::incidents::IncidentEvent::unattributed(
                    &self.vm_run,
                    crate::incidents::IncidentClass::VmFailure,
                    crate::incidents::IncidentDetail::UncleanPoweroff,
                    runtime.as_deref(),
                ),
            );
        }
        for (_, mut active) in std::mem::take(&mut self.active) {
            active.refresh_elapsed();
            active.record.outcome(
                if clean || self.host_stopping {
                    Outcome::Interrupted
                } else {
                    Outcome::VmFailure
                },
                active.record.duration_ms,
                "VM ended without a final game exit observation",
            );
            if failed {
                send_incident(
                    &self.store,
                    self.upload_wakeup.as_ref(),
                    &mut self.new_incidents,
                    crate::incidents::IncidentEvent::for_session(
                        &active.record,
                        crate::incidents::IncidentClass::VmFailure,
                        crate::incidents::IncidentDetail::UncleanPoweroff,
                    ),
                );
            }
            match self
                .store
                .save_session(&active.record, true, unix_seconds())
            {
                Ok(()) => {
                    if let Some(wakeup) = &self.upload_wakeup {
                        wakeup.notify();
                    }
                }
                Err(error) => {
                    result = result.and(Err(error));
                }
            }
        }
        result
    }

    /// Problems first recorded since the last call, for a player notice.
    pub fn take_new_incidents(&mut self) -> Vec<crate::incidents::IncidentEvent> {
        std::mem::take(&mut self.new_incidents)
    }

    /// Report a problem the host saw outside the guest's handoffs (for
    /// example the VMM or renderer exiting abnormally).
    pub fn report_unattributed(
        &mut self,
        class: crate::incidents::IncidentClass,
        detail: crate::incidents::IncidentDetail,
    ) {
        let runtime = self.versions.get("runtime").cloned();
        send_incident(
            &self.store,
            self.upload_wakeup.as_ref(),
            &mut self.new_incidents,
            crate::incidents::IncidentEvent::unattributed(
                &self.vm_run,
                class,
                detail,
                runtime.as_deref(),
            ),
        );
    }

    #[must_use]
    pub fn active_records(&self) -> Vec<&SessionRecord> {
        self.active.values().map(|active| &active.record).collect()
    }

    #[must_use]
    pub fn game_drawing(&self) -> bool {
        let now = self.started.elapsed();
        self.active
            .values()
            .any(|active| active.present_streams.presenting(now))
    }

    /// Whether shutting down would close a game. An open session is one sign;
    /// it can outlive its game, so it needs another: it just started, it
    /// still presents, or its window is open. Without a window list, or for
    /// a game whose window has no known name, the session alone counts.
    #[must_use]
    pub fn game_running(&self, windows: Option<&WindowReport>) -> bool {
        let now = self.started.elapsed();
        self.active
            .values()
            .any(|active| active.running(now, windows))
    }

    /// Whether the game a problem was seen in is still open. A problem
    /// without a named session is about whichever game is open.
    pub(crate) fn incident_game_running(
        &self,
        event: &crate::incidents::IncidentEvent,
        windows: Option<&WindowReport>,
    ) -> bool {
        if event.seconds_into_session.is_none() {
            return self.game_running(windows);
        }
        let now = self.started.elapsed();
        self.active.values().any(|active| {
            crate::incidents::incident_id(&active.record.session_id, event.class, event.detail)
                == event.incident_id
                && active.running(now, windows)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_names_the_option_a_launch_used_instead_and_why() {
        use crate::route_switch::{Why, note_launch};
        use portwyn_core::GraphicsApiFamily::D3d11;
        let root = tempfile::tempdir().unwrap();
        let control = root.path().join("guest-control");
        let settings = root.path().join("guest-settings");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(
            settings.join(crate::title_routes::TITLE_ROUTES_FILE),
            br#"{"schema_version":3,"profiles":{"PORTWYN_API_D3D11_PROFILE":"dxmt"}}"#,
        )
        .unwrap();
        let prefs = portwyn_core::PreferencesStore::new(root.path().to_owned()).unwrap();
        prefs
            .save_title(&portwyn_core::TitlePreferences {
                schema_version: 1,
                title_id: "steam-7".into(),
                graphics: portwyn_core::TitleGraphicsOverrides {
                    api_stacks: BTreeMap::from([(D3d11, "dxmt".into())]),
                    ..Default::default()
                },
            })
            .unwrap();
        let store = TelemetryStore::open(root.path()).unwrap();
        let mut runtime =
            SessionTelemetry::new(store.clone(), &control, "5", RouteSummary::default()).unwrap();
        let catalogue = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../config/graphics-catalogue-product.toml");
        runtime.set_settings_source(root.path(), &catalogue, false);
        let mut used = |id: &str| {
            let event: GuestSession = serde_json::from_value(serde_json::json!({
                "schema_version":1,"session_id":id.repeat(32),"started_unix_seconds":100,
                "duration_ms":1000,"steam_app_id":7,"executable_name":"game.exe",
                "process_role":"game","requested_route":"composed","status":null
            }))
            .unwrap();
            runtime
                .observe_guest(&event.session_id, event.clone(), Instant::now())
                .unwrap();
            let rows = store.launch_settings(&event.session_id);
            // Uploads keep comparing the launch with the player's setting.
            assert_eq!(
                runtime.active[&event.session_id].record.route.requested["api-d3d11"],
                "dxmt"
            );
            rows.into_iter().find(|row| row.id == "api-d3d11").unwrap()
        };
        assert_eq!((used("a").ran_with, used("a").why), (None, None));
        let game = TitleKey::steam(7).unwrap();
        let other = Some(("dxvk-kosmickrisp", Why::Worked));
        note_launch(&store, &game, D3d11, other, unix_seconds()).unwrap();
        let row = used("b");
        assert_eq!(row.why, Some(Why::Worked));
        assert!(row.ran_with.is_some_and(|label| label.contains("DXVK")));
        note_launch(&store, &game, D3d11, None, unix_seconds()).unwrap();
        assert_eq!(used("c").ran_with, None);
    }

    #[test]
    fn captures_the_title_request_at_first_handoff_and_does_not_follow_later_edits() {
        let root = tempfile::tempdir().unwrap();
        let control = root.path().join("guest-control");
        let settings = root.path().join("guest-settings");
        std::fs::create_dir_all(&settings).unwrap();
        let path = settings.join(crate::title_routes::TITLE_ROUTES_FILE);
        std::fs::write(&path, br#"{"schema_version":3,"frame_generation_apps":{"7":40},"profiles":{"PORTWYN_API_D3D11_PROFILE":"dxvk-moltenvk"},"titles":{"7":{"profiles":{"PORTWYN_API_D3D11_PROFILE":"dxvk-kosmickrisp"}}}}"#).unwrap();
        let event: GuestSession = serde_json::from_value(serde_json::json!({
            "schema_version":1,"session_id":"a".repeat(32),"started_unix_seconds":100,
            "duration_ms":1000,"steam_app_id":7,"executable_name":"game.exe",
            "process_role":"game","requested_route":"composed","status":null
        }))
        .unwrap();
        let store = TelemetryStore::open(root.path()).unwrap();
        let mut runtime =
            SessionTelemetry::new(store, &control, "5", RouteSummary::default()).unwrap();
        runtime
            .observe_guest(&event.session_id, event.clone(), Instant::now())
            .unwrap();
        std::fs::write(
            &path,
            br#"{"schema_version":3,"profiles":{"PORTWYN_API_D3D11_PROFILE":"dxmt"}}"#,
        )
        .unwrap();
        runtime
            .observe_guest(&event.session_id, event.clone(), Instant::now())
            .unwrap();
        assert_eq!(
            runtime.active_records()[0].route.requested["api-d3d11"],
            "dxvk-kosmickrisp"
        );
        assert_eq!(
            runtime.active_records()[0].route.requested["generation-base"],
            "40"
        );
        assert_eq!(
            runtime.active_records()[0].route.requested["upscaling"],
            "off"
        );
        for (map, expected) in [
            (r#"{"8":"quality"}"#, Some("off")),
            (r#"{"7":"performance"}"#, Some("performance")),
            (r#"{"7":17}"#, None),
            (r#"{"7":"auto"}"#, None),
            ("null", None),
        ] {
            std::fs::write(
                &path,
                format!(r#"{{"schema_version":3,"upscaling_apps":{map}}}"#),
            )
            .unwrap();
            assert_eq!(
                captured_title_profiles(&control, &event)
                    .get("upscaling")
                    .map(String::as_str),
                expected
            );
        }
        std::fs::remove_file(&path).unwrap();
        assert!(captured_title_profiles(&control, &event).is_empty());
    }
    use crate::{telemetry::ConsentChoice, telemetry_present::PresentSnapshot};
    use std::fs;
    fn seen(runtime: &SessionTelemetry) -> usize {
        telemetry_handoffs::lock(&runtime.handoffs).seen()
    }

    #[test]
    fn files_of_past_games_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let write = |id: &str, status: Option<i32>| {
            let record = serde_json::json!({
                "schema_version":1,"session_id":id,"started_unix_seconds":100,
                "duration_ms":1000,"steam_app_id":7,"executable_name":"game.exe",
                "process_role":"game","requested_route":"composed","status":status
            });
            fs::write(source.join(format!("{id}.json")), record.to_string()).unwrap();
        };
        let present = |id: &str| source.join(format!("{id}.42.0.present.json"));
        for game in 1..=127 {
            let id = format!("{game:032x}");
            write(&id, Some(0));
            fs::write(present(&id), "{").unwrap();
        }
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime =
            SessionTelemetry::new(store, &logs, "test", RouteSummary::default()).unwrap();
        let mut poll = || {
            runtime.last_poll = None;
            runtime.poll().unwrap();
            let counts = (runtime.active.len(), seen(&runtime));
            (counts, runtime.last_error.take())
        };
        assert_eq!(poll(), ((0, 0), None));
        let (first, second) = ("a".repeat(32), "b".repeat(32));
        write(&first, None);
        assert_eq!(poll(), ((1, 1), None));
        write(&first, Some(0));
        assert_eq!(poll(), ((0, 1), None));
        // An ended game's files are no longer checked, a new game's are.
        fs::write(present(&first), "{").unwrap();
        assert_eq!(poll(), ((0, 0), None));
        write(&second, None);
        fs::write(present(&second), "{").unwrap();
        let (counts, error) = poll();
        assert_eq!(counts, (1, 2));
        assert!(error.is_some());
    }

    #[test]
    fn slow_session_files_never_hold_up_the_main_thread() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let id = "a".repeat(32);
        let write = |status: Option<i32>| {
            let record = serde_json::json!({
                "schema_version":1,"session_id":id,"started_unix_seconds":100,
                "duration_ms":1000,"steam_app_id":7,"executable_name":"game.exe",
                "process_role":"game","requested_route":"composed","status":status
            });
            fs::write(source.join(format!("{id}.json")), record.to_string()).unwrap();
        };
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "test", RouteSummary::default()).unwrap();
        runtime.read_in_background();
        write(None);
        let handoffs = Arc::clone(&runtime.handoffs);
        let slow_disk = telemetry_handoffs::lock(&handoffs);
        // Would deadlock if this thread read the files.
        for _ in 0..3 {
            runtime.last_poll = None;
            runtime.poll().unwrap();
        }
        assert!(runtime.active.is_empty());
        drop(slow_disk);
        let deadline = Instant::now() + Duration::from_secs(20);
        while runtime.active.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            runtime.poll().unwrap();
        }
        assert_eq!(runtime.active.len(), 1);
        // The last reading counts, also when the VM ends before it is used.
        write(Some(0));
        runtime.last_poll = None;
        runtime.poll().unwrap();
        assert!(runtime.worker.as_ref().unwrap().busy());
        runtime.finish_vm(true).unwrap();
        let sessions = store.sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(!sessions[0].has_outcome(Outcome::Interrupted));
    }

    #[test]
    fn handoff_cache_forgets_removed_files_and_never_follows_a_swapped_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let logs = dir.path().join("logs");
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let mut runtime =
            SessionTelemetry::new(store, &logs, "test", RouteSummary::default()).unwrap();
        // A guest churning distinct malformed names: each is remembered once,
        // and forgotten when it disappears.
        for round in 0..20 {
            let name = format!("{:032x}.json", round + 1);
            fs::write(source.join(&name), b"{").unwrap();
            runtime.last_poll = None;
            runtime.poll().unwrap();
            assert_eq!(seen(&runtime), 1, "round {round}");
            fs::remove_file(source.join(&name)).unwrap();
        }
        runtime.last_poll = None;
        runtime.poll().unwrap();
        assert_eq!(seen(&runtime), 0);

        // Replacing the guest-written directory with a link elsewhere is an
        // error, never a read of the other directory.
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join(format!("{}.json", "c".repeat(32))), b"{}").unwrap();
        fs::rename(&source, logs.join("old-sessions")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &source).unwrap();
        runtime.last_poll = None;
        assert!(runtime.poll().is_err());
        assert_eq!(seen(&runtime), 0);
    }

    #[test]
    fn a_guest_minting_session_ids_cannot_grow_active_or_finished_records_forever() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let logs = dir.path().join("logs");
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let mut runtime =
            SessionTelemetry::new(store, &logs, "test", RouteSummary::default()).unwrap();
        let handoff = |id: &str| {
            serde_json::json!({
                "schema_version":1,"session_id":id,"started_unix_seconds":100,
                "duration_ms":1000,"steam_app_id":12210,"executable_name":"Game.exe",
                "process_role":"game","requested_route":"composed","status":null
            })
        };
        for index in 0..MAX_ACTIVE_SESSIONS + 6 {
            let id = format!("{:032x}", index + 1);
            fs::write(
                source.join(format!("{id}.json")),
                serde_json::to_vec(&handoff(&id)).unwrap(),
            )
            .unwrap();
        }
        runtime.poll().unwrap();
        assert_eq!(runtime.active_records().len(), MAX_ACTIVE_SESSIONS);
        assert!(
            runtime
                .last_error
                .as_ref()
                .is_some_and(|error| error.contains("too many concurrent guest sessions"))
        );

        // Pretend many earlier sessions already ended (IDs unlike the active ones).
        for index in 0..MAX_FINISHED_SESSIONS + 3 {
            let id = format!("f{index:031x}");
            if runtime.finished.insert(id.clone()) {
                runtime.finished_order.push_back(id);
            }
        }
        let mut ended = handoff(&format!("{:032x}", 1));
        ended["game_exited"] = true.into();
        runtime
            .observe_guest(
                &format!("{:032x}", 1),
                serde_json::from_value(ended).unwrap(),
                Instant::now(),
            )
            .unwrap();
        assert_eq!(runtime.finished.len(), MAX_FINISHED_SESSIONS);
        assert_eq!(runtime.finished_order.len(), MAX_FINISHED_SESSIONS);
        assert!(runtime.finished.contains(&format!("{:032x}", 1)));
        assert!(!runtime.finished.contains(&format!("f{:031x}", 0)));
        assert_eq!(runtime.active_records().len(), MAX_ACTIVE_SESSIONS - 1);
    }

    #[test]
    fn gta_child_compiles_and_new_launch_survive_lingering_launcher() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let logs = dir.path().join("logs");
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "test", RouteSummary::default()).unwrap();
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let gta = "a".repeat(32);
        let tomb = "b".repeat(32);
        let mut handoff = serde_json::json!({
            "schema_version":1,"session_id":gta,"started_unix_seconds":100,
            "duration_ms":1000,"steam_app_id":12210,"executable_name":"PlayGTAIV.exe",
            "process_role":"game","requested_route":"composed","status":null,
            "frame_timeline":true,
            "process_routes":[{"program":"GTAIV.exe","family":"dxvk",
                "device":"kosmickrisp","reason":"standalone-d3d9"}]
        });
        let write = |id: &str, value: &serde_json::Value| {
            fs::write(
                source.join(format!("{id}.json")),
                serde_json::to_vec(value).unwrap(),
            )
            .unwrap();
        };
        runtime.observe_compiles(&BTreeMap::from([(
            (42, 21, "GTAIV.exe".into()),
            portwyn_core::CompileCounts {
                msc: 27,
                ..Default::default()
            },
        )]));
        write(&gta, &handoff);
        runtime.poll().unwrap();
        let record = runtime.active_records()[0];
        assert_eq!(record.route.compiler.as_ref().unwrap().msc, 27);
        assert!(crate::telemetry_presentation::graphics_choice(record).contains("GTAIV.exe"));
        // A second launch receives a record even while the first is active.
        let mut next = handoff.clone();
        next["session_id"] = tomb.clone().into();
        next["steam_app_id"] = 750_920.into();
        next["executable_name"] = "Rivergate.exe".into();
        next["process_routes"] = serde_json::json!([]);
        write(&tomb, &next);
        runtime.last_poll = None;
        runtime.poll().unwrap();
        assert_eq!(runtime.active_records().len(), 2);
        handoff["game_exited"] = true.into();
        handoff["duration_ms"] = 5000.into();
        write(&gta, &handoff);
        runtime.last_poll = None;
        runtime.poll().unwrap();
        assert_eq!(runtime.active_records().len(), 1);
        let saved = store.sessions().unwrap();
        let game = saved.iter().find(|r| r.session_id == gta).unwrap();
        assert!(game.finalized);
        assert_eq!(game.duration_ms, 5000);
        assert_eq!(game.route.compiler.as_ref().unwrap().msc, 27);
        assert_eq!(game.primary_outcome(), Some(Outcome::LaunchFailure)); // short exit, no frame
        // A late helper exit/update must not resurrect the first session.
        handoff["game_exited"] = false.into();
        handoff["status"] = 0.into();
        write(&gta, &handoff);
        runtime.last_poll = None;
        runtime.poll().unwrap();
        assert_eq!(runtime.active_records().len(), 1);
        assert_eq!(store.sessions().unwrap().len(), 2);
        assert!(runtime.last_error.is_none());
    }
    #[test]
    fn faster_preparation_does_not_enable_a_disabled_metal_api_in_history() {
        let mut route = RouteSummary {
            compiler_policy: Some(
                serde_json::from_value(serde_json::json!({
                    "compiler": "msc", "workers": 4, "lean": true,
                    "maximize_compilation": true,
                    "metal_tasks": {"asynchronous": false, "inflight": 0},
                    "pipeline_futures": {"enabled": false, "threads": 4,
                        "promote": true, "dedupe": true, "guest_creation": "sync"}
                }))
                .unwrap(),
            ),
            ..RouteSummary::default()
        };
        let mut start = event("faster", None, None);
        start.faster_shader_preparation = Some(true);
        record_cold_draw_policy(&mut route, &start);
        let policy = route.compiler_policy.unwrap();
        assert_eq!(policy.faster_shader_preparation, Some(true));
        assert!(!policy.metal_tasks.unwrap().asynchronous);
        assert!(policy.pipeline_futures.unwrap().enabled);
    }
    #[test]
    fn non_warframe_baseline_and_independent_skip_choice_reach_history() {
        let mut route = RouteSummary {
            compiler_policy: Some(
                serde_json::from_value(serde_json::json!({
                    "compiler": "msc", "workers": 4, "lean": true,
                    "maximize_compilation": true,
                    "metal_tasks": {"asynchronous": true, "inflight": 0},
                    "pipeline_futures": {"enabled": true, "threads": 4,
                        "promote": true, "dedupe": true, "guest_creation": "tracked"}
                }))
                .unwrap(),
            ),
            ..RouteSummary::default()
        };
        let mut start = event("baseline", None, None);
        start.steam_app_id = Some(231_250);
        start.title_id = Some("steam-231250".into());
        start.faster_shader_preparation = Some(false);
        start.cold_draws = Some(portwyn_core::ColdDrawPolicy::default());
        record_cold_draw_policy(&mut route, &start);
        let policy = route.compiler_policy.as_ref().unwrap();
        assert!(!policy.maximize_compilation);
        assert!(!policy.metal_tasks.as_ref().unwrap().asynchronous);
        assert!(!policy.pipeline_futures.as_ref().unwrap().enabled);
        assert_eq!(
            policy.pipeline_futures.as_ref().unwrap().guest_creation,
            Some(portwyn_core::PipelineGuestCreation::Sync)
        );
        start.cold_draws.as_mut().unwrap().mode = portwyn_core::ColdDrawMode::SkipUntilReady;
        record_cold_draw_policy(&mut route, &start);
        let policy = route.compiler_policy.unwrap();
        assert_eq!(policy.faster_shader_preparation, Some(false));
        assert!(!policy.maximize_compilation);
        assert!(policy.pipeline_futures.as_ref().unwrap().enabled);
        assert_eq!(route.requested["faster-shader-preparation"], "false");
        assert_eq!(route.requested["cold-scene-effects"], "skip-until-ready");
    }
    fn json_files_in(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "json"))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn event(id: &str, status: Option<i32>, exception: Option<&str>) -> GuestSession {
        GuestSession {
            schema_version: 1,
            session_id: id.into(),
            started_unix_seconds: 100,
            started_monotonic_ns: Some(1000),
            duration_ms: 120_000,
            steam_app_id: Some(230_410),
            title_id: Some("steam-230410".into()),
            title_build: None,
            executable_name: "Skyhaven.exe".into(),
            process_role: "game".into(),
            requested_route: "dxvk-kosmickrisp".into(),
            lean: Some(true),
            graphics_pipeline_library: Some(false),
            background_shader_mode: None,
            compute_at_load: None,
            faster_shader_preparation: None,
            cold_draws: None,
            status,
            _frame_timeline: None,
            game_exited: false,
            launcher_interrupted: false,
            windows_exception: exception.map(str::to_owned),
            launch_failure: false,
            known_refusal: None,
            process_routes: Vec::new(),
            launcher_helpers_closed: Vec::new(),
            loaded_graphics: Vec::new(),
            guest_load: None,
        }
    }
    #[test]
    fn live_guest_handoff_cannot_rewind_a_checkpoint_but_the_final_duration_is_authoritative() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("share"),
            "test",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let now = Instant::now();
        let mut first = event(id, None, None);
        first.duration_ms = 0;
        runtime.observe_guest(id, first, now).unwrap();
        // A host sampling checkpoint while the launcher keeps its original start record.
        runtime.active.get_mut(id).unwrap().record.duration_ms = 531_488;
        for duration_ms in [0, 531_200, 532_000] {
            let mut running = event(id, None, None);
            running.duration_ms = duration_ms;
            runtime.observe_guest(id, running, now).unwrap();
            let saved = store.sessions().unwrap().remove(0);
            assert!(!saved.finalized);
            assert_eq!(saved.duration_ms, 531_488.max(duration_ms));
            // The host observer may have attached after the guest's clock began.
            let active = runtime.active.get_mut(id).unwrap();
            assert!(active.refresh_elapsed() < saved.duration_ms);
            assert_eq!(active.record.duration_ms, saved.duration_ms);
        }
        let mut end = event(id, Some(0), None);
        end.duration_ms = 531_900;
        runtime.observe_guest(id, end, now).unwrap();
        let saved = store.sessions().unwrap().remove(0);
        assert!(saved.finalized);
        assert_eq!(saved.duration_ms, 531_900);
    }

    #[test]
    fn stopping_heroic_while_loading_is_an_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("share"),
            "test",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "a".repeat(32);
        let mut stop = event(&id, None, None);
        stop.game_exited = true;
        stop.launcher_interrupted = true;
        stop.duration_ms = 9000;
        runtime.observe_guest(&id, stop, Instant::now()).unwrap();
        let saved = store.sessions().unwrap().remove(0);
        assert!(saved.finalized);
        assert_eq!(saved.outcomes[0].class, Outcome::Interrupted);
        assert_eq!(saved.duration_ms, 9000);
    }

    #[test]
    fn launcher_cleanup_keeps_game_exit_and_helper_names_in_final_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("share"),
            "test",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "a".repeat(32);
        let now = Instant::now();
        let mut final_event = event(&id, Some(37), None);
        final_event.game_exited = true;
        final_event.launcher_helpers_closed = vec![ClosedLauncherHelper {
            program: "SocialClubHelper.exe".into(),
            pid: 43,
            action: "kill".into(),
        }];
        runtime
            .observe_guest(&id, final_event.clone(), now)
            .unwrap();
        let saved = store.sessions().unwrap().remove(0);
        assert!(saved.finalized);
        assert_eq!(
            saved.route.actual["launcher-helper:43:kill"],
            "SocialClubHelper.exe"
        );
        assert!(
            saved.outcomes[0]
                .evidence
                .contains("game process exit status=37")
        );
        final_event.status = Some(1); // late helper status cannot replace the game
        runtime
            .observe_guest(&id, final_event.clone(), now)
            .unwrap();
        assert_eq!(store.sessions().unwrap().remove(0), saved);
        final_event.launcher_helpers_closed[0].program = "../steam.exe".into();
        assert!(final_event.validate(&id).is_err());
    }

    #[test]
    fn compiler_policy_and_launcher_child_counts_reach_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "test-build",
            RouteSummary::default(),
        )
        .unwrap();
        let plan = crate::vm_service::VmLaunchPlan {
            executable: "unused".into(),
            arguments: Vec::new(),
            environment: [
                ("PORTWYN_KK_SHADER_COMPILER", "msc"),
                ("PORTWYN_KK_MSC_WORKERS", "0"),
                ("PORTWYN_KK_MSC_LEAN", "1"),
                ("PORTWYN_KK_MSC_WARM_WORKERS", "1"),
                ("PORTWYN_KK_MSC_PRUNE", "1"),
                ("PORTWYN_KK_MAXIMIZE_COMPILATION", "0"),
                ("PORTWYN_KK_COMPILE_QOS", "1"),
                ("PORTWYN_KK_MSC_OBSERVED", "1"),
                ("PORTWYN_KK_METAL_ASYNC", "1"),
                ("PORTWYN_KK_METAL_INFLIGHT", "4"),
                ("PORTWYN_KK_FLEXIBLE_PIPELINES", "1"),
                ("PORTWYN_KK_PIPELINE_FUTURES", "1"),
                ("PORTWYN_KK_PIPELINE_THREADS", "8"),
                ("PORTWYN_KK_PIPELINE_PROMOTE", "0"),
                ("PORTWYN_KK_PIPELINE_DEDUPE", "1"),
                ("VN_PORTWYN_PIPELINE_CREATE", "tracked"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
        };
        runtime.configure_compiler(&plan);
        let id = "a".repeat(32);
        let mut start = event(&id, None, None);
        start.cold_draws = Some(portwyn_core::ColdDrawPolicy {
            mode: portwyn_core::ColdDrawMode::Bounded,
            skip_occlusion: true,
            ..portwyn_core::ColdDrawPolicy::default()
        });
        start.executable_name = "Launcher.exe".into();
        start.background_shader_mode = Some(portwyn_core::BackgroundShaderMode::Auto);
        start.compute_at_load = Some(true);
        start.process_routes.push(ProcessRoute {
            program: "Skyhaven.x64.exe".into(),
            family: "dxvk".into(),
            device: "kosmickrisp".into(),
            reason: "d3d12-dxgi-rule".into(),
        });
        runtime
            .observe_guest(&id, start.clone(), Instant::now())
            .unwrap();
        runtime.observe_compiles(&BTreeMap::from([(
            (42, 21, "skyhaven.X64.exe".into()),
            portwyn_core::CompileCounts {
                msc: 7,
                ..Default::default()
            },
        )]));
        start.status = Some(0);
        runtime.observe_guest(&id, start, Instant::now()).unwrap();
        let saved = store.sessions().unwrap().remove(0);
        let upload = saved.upload_event().unwrap();
        assert_eq!(upload.compiler.unwrap().msc, 7);
        let policy = upload.compiler_policy.unwrap();
        assert_eq!(policy.compute_at_load, Some(true));
        assert_eq!(
            policy.background_shader_mode,
            Some(portwyn_core::BackgroundShaderMode::Auto)
        );
        assert_eq!(policy.compiler, portwyn_core::ShaderCompiler::Msc);
        assert_eq!(policy.workers, 0);
        assert!(policy.lean);
        assert!(!policy.maximize_compilation);
        let metal = policy.metal_tasks.unwrap();
        assert!(metal.asynchronous);
        assert_eq!(metal.inflight, 4);
        assert_eq!(policy.flexible_pipelines, Some(true));
        assert_eq!(policy.warm_workers, Some(true));
        assert_eq!(policy.prune_emulation, Some(true));
        assert_eq!(policy.compile_qos, Some(true));
        assert_eq!(policy.observed_emulation, Some(true));
        assert_eq!(
            policy.cold_draws.map(|p| p.mode),
            Some(portwyn_core::ColdDrawMode::Bounded)
        );
        assert_eq!(policy.cold_draws.map(|p| p.skip_occlusion), Some(true));
        let futures = policy.pipeline_futures.unwrap();
        assert!(futures.enabled);
        assert_eq!(futures.threads, 8);
        assert!(!futures.promote && futures.dedupe);
        assert_eq!(
            futures.guest_creation,
            Some(portwyn_core::PipelineGuestCreation::Tracked)
        );
    }

    #[test]
    fn compiler_counts_wait_for_identity_and_are_not_recounted_after_exit() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "test-build",
            RouteSummary::default(),
        )
        .unwrap();
        let mut observations = BTreeMap::from([
            (
                (42, 21, "Skyhaven.exe".into()),
                portwyn_core::CompileCounts {
                    msc: 4,
                    pipeline_creations: Some(2),
                    pipeline_first_skips: Some(1),
                    pipeline_cache_hits: Some(0),
                    pipeline_cache_misses: Some(2),
                    msl_fallbacks: Some(0),
                    ..Default::default()
                },
            ),
            (
                (43, 22, "steam.exe".into()),
                portwyn_core::CompileCounts {
                    msc: 50,
                    pipeline_creations: Some(25),
                    pipeline_first_skips: Some(9),
                    pipeline_cache_hits: Some(21),
                    pipeline_cache_misses: Some(4),
                    msl_fallbacks: Some(4),
                    ..Default::default()
                },
            ),
        ]);
        runtime.observe_compiles(&observations);
        let first = "a".repeat(32);
        runtime
            .observe_guest(&first, event(&first, None, None), Instant::now())
            .unwrap();
        runtime.observe_compiles(&observations);
        runtime.observe_compiles(&observations);
        let performance = &runtime.active_records()[0].performance;
        assert_eq!(performance.pipeline_creations, Some(2));
        assert_eq!(performance.pipeline_first_skips, Some(1));
        assert_eq!(performance.pipeline_cache_hits, Some(0));
        assert_eq!(performance.pipeline_cache_misses, Some(2));
        assert_eq!(performance.msl_fallbacks, Some(0));
        assert_eq!(
            runtime.active_records()[0]
                .route
                .compiler
                .as_ref()
                .unwrap()
                .msc,
            4
        );
        observations
            .get_mut(&(42, 21, "Skyhaven.exe".into()))
            .unwrap()
            .msc += 2;
        runtime.observe_compiles(&observations);
        let record = &runtime.active_records()[0];
        assert_eq!(record.route.compiler.as_ref().unwrap().msc, 6);
        assert_eq!(record.upload_event().map(|e| e.compiler), None); // No outcome yet.
        runtime
            .observe_guest(&first, event(&first, Some(0), None), Instant::now())
            .unwrap();
        let saved = store.sessions().unwrap();
        let saved = saved.iter().find(|r| r.session_id == first).unwrap();
        assert_eq!(
            saved.upload_event().unwrap().compiler.as_ref().unwrap().msc,
            6
        );
        let second = "b".repeat(32);
        runtime
            .observe_guest(&second, event(&second, None, None), Instant::now())
            .unwrap();
        runtime.observe_compiles(&observations);
        assert!(runtime.active_records()[0].route.compiler.is_none());
    }

    #[test]
    fn process_choices_reach_history_without_claiming_loaded_drivers() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let logs = dir.path().join("logs");
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "test-build", RouteSummary::default())
                .unwrap();
        let id = "a".repeat(32);
        let mut ended = event(&id, Some(0), None);
        ended.process_routes.push(ProcessRoute {
            program: "Skyhaven.x64.exe".into(),
            family: "dxvk".into(),
            device: "kosmickrisp".into(),
            reason: "d3d12-dxgi-rule".into(),
        });
        ended.process_routes.push(ProcessRoute {
            program: "game_win64.exe".into(),
            family: "dxvk".into(),
            device: "kosmickrisp".into(),
            reason: "standalone-d3d9".into(),
        });
        runtime.observe_guest(&id, ended, Instant::now()).unwrap();
        let record = store
            .sessions()
            .unwrap()
            .into_iter()
            .find(|r| r.session_id == id)
            .unwrap();
        assert_eq!(
            record.route.actual["process:Skyhaven.x64.exe"],
            "dxvk|kosmickrisp|d3d12-dxgi-rule"
        );
        assert!(!record.route.actual.contains_key("stack"));
        assert!(
            record
                .unavailable
                .iter()
                .any(|v| v == "actual loaded graphics route")
        );
        assert!(crate::telemetry_presentation::graphics_choice(&record).contains("Direct3D 12"));
    }

    #[test]
    fn final_guest_and_present_snapshots_join_before_finalizing() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Declined, 1).unwrap();
        let logs = dir.path().join("logs");
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "test-build", RouteSummary::default())
                .unwrap();
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let event = serde_json::json!({
            "schema_version":1,"session_id":id,"started_unix_seconds":100,
            "started_monotonic_ns":1_000_000,"duration_ms":1234,"steam_app_id":230_410,
            "executable_name":"Launcher.exe","process_role":"game",
            "requested_route":"dxvk-kosmickrisp","lean":true,
            "graphics_pipeline_library":false,"status":0,"windows_exception":null
        });
        let mut bins = vec![0; 1024];
        bins[13 * 32 + 7] = 999;
        let present = serde_json::json!({
            "schema_version":1,"producer":"venus-queue-present-call","session_id":id,
            "pid":42,"device":0,"sequence":2,"sample_monotonic_ns":12_000_000_000_u64,
            "completed":true,"app_name":"Skyhaven.x64.exe","present_calls":1000,
            "present_successes":1000,"present_errors":0,
            "first_present_ns":1_000_000_000,"last_present_ns":11_000_000_000_u64,
            "intervals":{"bins":bins,"total_us":9_990_000,"maximum_us":10_000},
            "durations":{"bins":vec![0;1024],"total_us":0,"maximum_us":0},
            "wsi":{"swapchains_created":2,"swapchains_replaced":1,"swapchains_destroyed":2,
                "last_created_present_mode":0,"created_present_modes":[1,0,1,0,0,0,0,0],
                "dynamic_present_modes":[0,1,0,0,0,0,0,0]}
        });
        // Intentionally write the final lifecycle first, then the counters.
        fs::write(
            source.join(format!("{id}.json")),
            serde_json::to_vec(&event).unwrap(),
        )
        .unwrap();
        fs::write(
            source.join(format!("{id}.42.0.present.json")),
            serde_json::to_vec(&present).unwrap(),
        )
        .unwrap();
        fs::write(
            source.join("1123456789abcdef0123456789abcdef.44.0.present.json"),
            vec![b'x'; 65537],
        )
        .unwrap();
        runtime.observe_compiles(&BTreeMap::from([(
            (42, 21, "Skyhaven.x64.exe".into()),
            portwyn_core::CompileCounts {
                msc: 5,
                ..Default::default()
            },
        )]));
        runtime.poll().unwrap();
        assert!(runtime.active_records().is_empty());
        assert!(
            runtime
                .last_error
                .as_ref()
                .is_some_and(|s| s.contains("oversized"))
        );
        let record = store.sessions().unwrap().remove(0);
        assert!(record.finalized);
        // A tool or launcher can finish quickly without a displayed frame.
        assert_eq!(record.primary_outcome(), Some(Outcome::CleanExit));
        assert_eq!(record.duration_ms, 1234);
        assert_eq!(record.route.compiler.as_ref().unwrap().msc, 5);
        assert_eq!(record.performance.present_calls, Some(1000));
        assert_eq!(record.performance.time_to_first_frame_ms, Some(999));
        assert_eq!(
            record
                .performance
                .game_frame_times
                .as_ref()
                .unwrap()
                .samples,
            999
        );
        assert_eq!(record.performance.frames_shown, None);
        let wsi = record.wsi.as_ref().unwrap();
        assert_eq!(wsi.last_created_present_mode, "immediate");
        assert_eq!(wsi.live_swapchain_objects, 0);
        assert_eq!(wsi.created_present_modes.get("fifo"), Some(&1));
        assert_eq!(wsi.dynamic_present_modes.get("mailbox"), Some(&1));
        let automatic = serde_json::to_string(&record.upload_event().unwrap()).unwrap();
        assert!(!automatic.contains("swapchain"));
        assert!(!automatic.contains("Skyhaven.exe"));
    }

    #[test]
    fn unfinished_session_with_an_earlier_failure_is_recovered() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Declined, 1).unwrap();
        let logs = dir.path().join("logs");
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "test-build", RouteSummary::default())
                .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(id, event(id, None, None), Instant::now())
            .unwrap();
        runtime.active.get_mut(id).unwrap().record.outcome(
            Outcome::CompileWorkerCrash,
            1,
            "fixture",
        );
        store
            .save_session(runtime.active_records()[0], false, 200)
            .unwrap();
        drop(runtime);
        SessionTelemetry::new(store.clone(), &logs, "test-build", RouteSummary::default()).unwrap();
        let record = store.sessions().unwrap().remove(0);
        assert!(record.finalized);
        assert_eq!(record.primary_outcome(), Some(Outcome::CompileWorkerCrash));
        assert_eq!(record.outcomes[1].class, Outcome::Interrupted);
        assert_eq!(
            record
                .upload_event()
                .unwrap()
                .health
                .unwrap()
                .portwyn_failed,
            None
        );
    }

    #[test]
    fn recovered_positive_app_failure_is_coarse_and_keeps_the_game_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Declined, 1).unwrap();
        let logs = dir.path().join("logs");
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "test-build", RouteSummary::default())
                .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(id, event(id, None, None), Instant::now())
            .unwrap();
        let mut record = runtime.active_records()[0].clone();
        record
            .versions
            .insert("portwyn-run-id".into(), "a".repeat(32));
        store.save_session(&record, false, 200).unwrap();
        let directory = dir.path().join("app-health");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(
            directory.join("a".repeat(32)),
            b"portwyn-main-thread-panic-v1\n",
        )
        .unwrap();
        drop(runtime);
        SessionTelemetry::new(store.clone(), &logs, "test-build", RouteSummary::default()).unwrap();
        let record = store.sessions().unwrap().remove(0);
        assert_eq!(record.primary_outcome(), Some(Outcome::Interrupted));
        let upload = record.upload_event().unwrap();
        assert_eq!(upload.health.as_ref().unwrap().portwyn_failed, Some(true));
        assert!(
            !serde_json::to_string(&upload)
                .unwrap()
                .contains("portwyn-run-id")
        );
    }

    #[test]
    fn only_the_lost_workers_game_keeps_the_graphics_diagnosis_after_exit() {
        use crate::incidents::{IncidentClass, IncidentDetail};
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Declined, 1).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "test-build",
            RouteSummary::default(),
        )
        .unwrap();
        let game = "0123456789abcdef0123456789abcdef";
        let other = "1123456789abcdef0123456789abcdef";
        let retry = "2123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(game, event(game, None, None), Instant::now())
            .unwrap();
        runtime
            .observe_guest(other, event(other, None, None), Instant::now())
            .unwrap();
        let mut failure = portwyn_core::GraphicsContextFailure {
            context: 18,
            message: "untrusted worker diagnostic".into(),
            owner: Some("SKYHAVEN.EXE".into()),
            desktop: false,
        };
        // Two identical executable names cannot identify a single game.
        runtime.observe_context_loss(&failure);
        assert!(runtime.lost_renderers.is_empty());
        runtime
            .active
            .get_mut(other)
            .unwrap()
            .record
            .identity
            .executable_name = Some("another.exe".into());
        failure.desktop = true;
        runtime.observe_context_loss(&failure);
        failure.desktop = false;
        failure.owner = Some("explorer.exe".into());
        runtime.observe_context_loss(&failure);
        failure.owner = None;
        runtime.observe_context_loss(&failure);
        assert!(runtime.lost_renderers.is_empty());
        assert!(runtime.take_new_incidents().is_empty());
        failure.owner = Some("skyhaven.exe".into());
        runtime.observe_context_loss(&failure);
        runtime.observe_context_loss(&failure);
        let incidents = runtime.take_new_incidents();
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].class, IncidentClass::RendererFailure);
        assert_eq!(incidents[0].detail, IncidentDetail::SessionFailed);
        assert!(runtime.active[other].record.outcomes.is_empty());
        runtime
            .observe_guest(game, event(game, Some(-11), None), Instant::now())
            .unwrap();
        let record = store
            .sessions()
            .unwrap()
            .into_iter()
            .find(|r| r.session_id == game)
            .unwrap();
        assert_eq!(record.primary_outcome(), Some(Outcome::RendererFailure));
        assert_eq!(record.outcomes[1].class, Outcome::GameCrash);
        assert!(
            !serde_json::to_string(&record)
                .unwrap()
                .contains("untrusted worker")
        );
        assert!(runtime.lost_renderer(game));
        runtime
            .observe_guest(retry, event(retry, None, None), Instant::now())
            .unwrap();
        assert!(!runtime.lost_renderer(retry));
        for n in 0..MAX_FINISHED_SESSIONS {
            runtime.remember_finished(&format!("{n:032x}"));
        }
        assert!(!runtime.lost_renderer(game));
    }

    #[test]
    fn game_exit_renderer_failure_and_vm_failure_remain_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Declined, 1).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "test-build",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(id, event(id, None, None), Instant::now())
            .unwrap();
        assert!(runtime.active_records()[0].route.actual.is_empty());
        assert!(
            runtime.active_records()[0]
                .performance
                .game_frame_times
                .is_none()
        );
        runtime.observe_log("PORTWYN_GRAPHICS_SESSION_FAILED:device lost");
        runtime
            .observe_guest(id, event(id, Some(5), Some("c000001d")), Instant::now())
            .unwrap();
        let record = store.sessions().unwrap().remove(0);
        assert_eq!(record.primary_outcome(), Some(Outcome::RendererFailure));
        assert_eq!(record.outcomes[1].class, Outcome::GameCrash);
        let second = "1123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(second, event(second, None, None), Instant::now())
            .unwrap();
        runtime.finish_vm(false).unwrap();
        assert!(
            store
                .sessions()
                .unwrap()
                .iter()
                .any(|r| r.primary_outcome() == Some(Outcome::VmFailure))
        );
    }
    #[test]
    fn guest_handoff_names_the_title_from_its_title_id_and_build() {
        let mut start = event("a", None, None);
        assert_eq!(start.title(), TitleKey::steam(230_410));
        start.title_id = None;
        assert_eq!(start.title(), TitleKey::steam(230_410));
        start.title_id = Some("epic-Sugar".into());
        start.steam_app_id = None;
        start.title_build = Some("1.0.3+CL-9".into());
        let title = start.title().unwrap();
        assert_eq!(title.title_id(), "epic-Sugar");
        assert_eq!(title.build(), Some("1.0.3+CL-9"));
        start.title_build = Some("../bad".into());
        assert_eq!(start.title().unwrap().build(), None);
        start.title_id = Some("heroic-epic-Sugar".into());
        assert_eq!(start.title(), None);
        let parsed: GuestSession = serde_json::from_value(serde_json::json!({
            "schema_version":1,"session_id":"a".repeat(32),"started_unix_seconds":100,
            "started_monotonic_ns":null,"duration_ms":1000,"steam_app_id":null,
            "title_id":"gog-1207658924","title_build":"2.1","executable_name":"game.exe",
            "process_role":"game","requested_route":"","lean":null,
            "graphics_pipeline_library":null,"status":null,"windows_exception":null
        }))
        .unwrap();
        assert_eq!(
            parsed.title(),
            TitleKey::parse("gog-1207658924").and_then(|t| t.with_build("2.1"))
        );
    }
    #[test]
    fn other_store_sessions_upload_schema_two_and_read_their_proton_log() {
        use crate::incidents::IncidentDetail as D;
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 1).unwrap();
        let machine = dir.path().join("machine");
        let control = machine.join("guest-control");
        std::fs::create_dir_all(machine.join("game-logs/proton")).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &control,
            "test-build",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut start = event(id, None, None);
        start.started_unix_seconds = unix_seconds();
        start.steam_app_id = None;
        start.title_id = Some("epic-Sugar".into());
        start.title_build = Some("1.0".into());
        runtime
            .observe_guest(id, start.clone(), Instant::now())
            .unwrap();
        let record = &runtime.active_records()[0].clone();
        assert_eq!(record.identity.title_id().as_deref(), Some("epic-Sugar"));
        assert_eq!(record.route.requested["title_id"], "epic-Sugar");
        assert_eq!(
            window_app_id(record),
            TitleKey::parse("epic-Sugar").and_then(|title| title.window_class())
        );
        std::fs::write(
            machine.join("game-logs/proton/epic-+sugar.log"),
            "0130:err:vkd3d-proton:vkd3d_check_extensions: Required device extension VK_EXT_foo is not supported.\n",
        )
        .unwrap();
        runtime.scan_translator_logs(Instant::now(), true);
        let found = store.incidents().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].detail, D::MissingVulkanExtension);
        assert_eq!(found[0].schema_version, 2);
        assert_eq!(found[0].game(), TitleKey::parse("epic-Sugar"));
        runtime
            .observe_guest(
                id,
                GuestSession {
                    status: Some(0),
                    ..start
                },
                Instant::now(),
            )
            .unwrap();
        let event = store.sessions().unwrap()[0].upload_event().unwrap();
        let wire = serde_json::to_value(&event).unwrap();
        assert_eq!(wire["schema_version"], 2);
        assert_eq!(wire["store"], "epic");
        assert_eq!(wire["store_app_id"], "Sugar");
        assert!(wire.get("steam_app_id").is_none());
    }
    #[test]
    fn problems_are_recorded_and_queued_when_detected_once_each_with_consent() {
        use crate::incidents::{IncidentClass as C, IncidentDetail as D};
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 1).unwrap();
        let machine = dir.path().join("machine");
        let control = machine.join("guest-control");
        std::fs::create_dir_all(machine.join("game-logs/proton")).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &control,
            "test-build",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut start = event(id, None, None);
        start.started_unix_seconds = unix_seconds();
        runtime
            .observe_guest(id, start.clone(), Instant::now())
            .unwrap();
        let queued = |store: &TelemetryStore| {
            json_files_in(&store.data_root().join("CommunityPending")).len()
        };
        // Renderer failure: recorded and queued before the game exits.
        runtime.observe_log("vkr: VK_ERROR_DEVICE_LOST during submit");
        runtime.observe_log("vkr: VK_ERROR_DEVICE_LOST during submit");
        assert_eq!(queued(&store), 1);
        assert!(!store.sessions().unwrap()[0].finalized);
        // A translator incompatibility in this launch's Proton log.
        std::fs::write(
            machine.join("game-logs/proton/steam-230410.log"),
            "0130:err:vkd3d-proton:vkd3d_check_extensions: Required device extension VK_EXT_foo is not supported.\n",
        )
        .unwrap();
        runtime.last_poll = None;
        runtime.scan_translator_logs(Instant::now(), true);
        // The game then crashes with a Windows exception.
        runtime
            .observe_guest(
                id,
                GuestSession {
                    status: Some(3),
                    ..event(id, Some(3), Some("C0000005"))
                },
                Instant::now(),
            )
            .unwrap();
        let mut seen: Vec<_> = store
            .incidents()
            .unwrap()
            .iter()
            .map(|e| (e.class, e.detail))
            .collect();
        seen.sort();
        assert_eq!(
            seen,
            [
                (C::GameCrash, D::WindowsException),
                (C::RendererFailure, D::DeviceLost),
                (C::GraphicsIncompatibility, D::MissingVulkanExtension),
            ]
        );
        let crash = store
            .incidents()
            .unwrap()
            .into_iter()
            .find(|e| e.class == C::GameCrash)
            .unwrap();
        assert_eq!(crash.game(), TitleKey::steam(230_410));
        assert_eq!(crash.windows_exception.as_deref(), Some("c0000005"));
        assert!(crash.valid());
        assert_eq!(queued(&store), 3);
        assert_eq!(runtime.take_new_incidents().len(), 3);
        // Outside a game: an unclean VM end is still reported, once.
        runtime.finish_vm(false).unwrap();
        assert!(
            store
                .incidents()
                .unwrap()
                .iter()
                .any(|e| e.class == C::VmFailure && e.game().is_none())
        );
        let text = std::fs::read_dir(store.data_root().join("CommunityPending"))
            .unwrap()
            .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
            .collect::<String>();
        assert!(!text.contains("Skyhaven.exe") && !text.contains(dir.path().to_str().unwrap()));
    }
    #[test]
    fn declined_consent_keeps_incidents_local_and_sends_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        store.set_consent(ConsentChoice::Declined, 1).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "b",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(id, event(id, None, None), Instant::now())
            .unwrap();
        runtime.observe_log(
            "PORTWYN_KK_MSC worker_failed pid=4 errno=0 (abort) reason=MSC compiler worker lost",
        );
        runtime.observe_log("PORTWYN_GRAPHICS_SESSION_FAILED:{}");
        assert_eq!(store.incidents().unwrap().len(), 2);
        assert!(!store.data_root().join("CommunityPending").exists());
    }
    #[test]
    fn true_present_producer_is_required_for_frame_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store,
            &dir.path().join("logs"),
            "test-build",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(id, event(id, None, None), Instant::now())
            .unwrap();
        assert!(
            runtime.active_records()[0]
                .performance
                .frames_presented
                .is_none()
        );
        for frame in 0..100 {
            runtime.observe_game_present(id, Duration::from_micros(frame * 10_000));
        }
        let performance = &runtime.active_records()[0].performance;
        assert_eq!(performance.frames_presented, Some(100));
        assert_eq!(performance.game_frame_times.as_ref().unwrap().samples, 99);
    }

    #[test]
    fn only_a_recent_refusal_for_the_failing_renderer_explains_a_game_exit() {
        for (program, status, stale, expected) in [
            ("Skyhaven.exe", 5, false, Outcome::OutOfMemory),
            ("Skyhaven.exe", 0, false, Outcome::CleanExit),
            ("labwc", 5, false, Outcome::GameCrash),
            ("Skyhaven.exe", 5, true, Outcome::GameCrash),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = TelemetryStore::open(dir.path()).unwrap();
            let mut runtime = SessionTelemetry::new(
                store.clone(),
                &dir.path().join("logs"),
                "fixture",
                RouteSummary::default(),
            )
            .unwrap();
            let id = "0123456789abcdef0123456789abcdef";
            runtime
                .observe_guest(id, event(id, None, None), Instant::now())
                .unwrap();
            runtime.observe_log(&format!(
                r#"PORTWYN_RENDERER_SETTINGS:{{"pid":42,"context":"portwyn-lane=kosmickrisp:{program}","driver_id":28,"driver_name":"KosmicKrisp"}}"#,
            ));
            runtime.observe_log("PORTWYN_METAL_BUDGET_REFUSED:42");
            if stale {
                runtime.started -= Duration::from_secs(11);
            }
            runtime
                .observe_guest(id, event(id, Some(status), None), Instant::now())
                .unwrap();
            let record = store.sessions().unwrap().remove(0);
            assert_eq!(record.primary_outcome(), Some(expected));
            assert_eq!(record.has_outcome(Outcome::GameCrash), status != 0);
            assert_eq!(
                record.has_outcome(Outcome::OutOfMemory),
                expected == Outcome::OutOfMemory
            );
        }
    }

    #[test]
    fn forced_outcome_fixtures_keep_failures_separate_from_exit_status() {
        for (marker, expected) in [
            (
                "PORTWYN_GRAPHICS_PROFILE_REJECTED:test",
                Outcome::LaunchFailure,
            ),
            (
                "PORTWYN_GRAPHICS_SESSION_FAILED:{}",
                Outcome::RendererFailure,
            ),
            (
                // As seen live: a console colour reset precedes the marker.
                "\u{1b}[0mPORTWYN_MEMORY_NOTICE:{\"program\":\"Skyhaven.exe\"}",
                Outcome::OutOfMemory,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = TelemetryStore::open(dir.path()).unwrap();
            let mut runtime = SessionTelemetry::new(
                store.clone(),
                &dir.path().join("logs"),
                "fixture",
                RouteSummary::default(),
            )
            .unwrap();
            let id = "0123456789abcdef0123456789abcdef";
            runtime
                .observe_guest(id, event(id, None, None), Instant::now())
                .unwrap();
            runtime.observe_log(marker);
            runtime
                .observe_guest(id, event(id, Some(0), None), Instant::now())
                .unwrap();
            let record = store.sessions().unwrap().remove(0);
            assert_eq!(record.primary_outcome(), Some(expected));
            assert_eq!(record.outcomes[1].class, Outcome::CleanExit);
            assert!(record.finalized);
        }
        for (status, exception, launch_failure, expected) in [
            (0, None, false, Outcome::CleanExit),
            (5, Some("c0000005"), false, Outcome::GameCrash),
            (137, None, false, Outcome::GameCrash),
            (2, None, true, Outcome::LaunchFailure),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = TelemetryStore::open(dir.path()).unwrap();
            let mut runtime = SessionTelemetry::new(
                store.clone(),
                &dir.path().join("logs"),
                "fixture",
                RouteSummary::default(),
            )
            .unwrap();
            let id = "0123456789abcdef0123456789abcdef";
            let mut ending = event(id, Some(status), exception);
            ending.launch_failure = launch_failure;
            runtime.observe_guest(id, ending, Instant::now()).unwrap();
            assert_eq!(
                store.sessions().unwrap()[0].primary_outcome(),
                Some(expected)
            );
        }
    }

    #[test]
    fn only_a_crash_or_a_lasting_hang_counts_against_the_graphics_setting() {
        const DEVICE_LOST: &str = "PORTWYN_GRAPHICS_SESSION_FAILED:{}";
        // Exit status, Windows exception, a hang (and whether it recovered),
        // a graphics error, shutdown.
        for (status, exception, hang, error, stopping, expected) in [
            (Some(137), None, None, false, false, false),
            (Some(143), None, None, false, false, false),
            (Some(-9), None, None, false, false, false),
            (Some(-15), None, None, false, false, false),
            (Some(-1), None, None, false, false, false),
            (Some(1), None, None, false, false, false),
            (Some(3), None, None, false, false, false),
            (Some(-1_073_741_510), None, None, false, false, false), // console closed
            (Some(139), None, None, false, true, false),
            (None, None, None, false, true, false),
            (None, None, None, false, false, false), // no exit status
            (Some(137), None, Some(true), false, false, false),
            (Some(0), None, Some(false), false, false, false),
            (Some(137), None, Some(false), false, false, true),
            (Some(-1_073_741_819), None, None, false, false, true),
            (Some(139), None, None, false, false, true),
            (Some(134), None, None, false, false, true),
            (Some(5), Some("c0000005"), None, false, false, true),
            (Some(1), None, None, true, false, true),
            (Some(0), None, None, true, false, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = TelemetryStore::open(dir.path()).unwrap();
            let mut runtime = SessionTelemetry::new(
                store.clone(),
                &dir.path().join("logs"),
                "fixture",
                RouteSummary::default(),
            )
            .unwrap();
            let id = "0123456789abcdef0123456789abcdef";
            runtime
                .observe_guest(id, event(id, None, None), Instant::now())
                .unwrap();
            let active = runtime.active.get_mut(id).unwrap();
            active.record.route.actual.insert(
                "process:Skyhaven.exe".into(),
                "dxvk|kosmickrisp|d3d11-selection".into(),
            );
            if let Some(recovers) = hang {
                active.record.outcome(Outcome::Hang, 1, "fixture");
                active.hung_at_frame = Some(100);
                active.frames_shown = if recovers { 160 } else { 159 };
                runtime.last_poll = None;
                runtime.poll_with_compilation(&|_| false).unwrap();
            }
            if error {
                runtime.observe_log(DEVICE_LOST);
            }
            if stopping {
                runtime.mark_host_stopping();
            }
            let mut ending = event(id, status, exception);
            ending.duration_ms = 300_000;
            ending.game_exited = true;
            runtime.observe_guest(id, ending, Instant::now()).unwrap();
            let sessions = store.sessions().unwrap();
            assert!(sessions[0].finalized);
            let title = sessions[0].title_id().unwrap();
            assert_eq!(
                crate::game_settings::failed_on_route(
                    &sessions,
                    &title,
                    "dxvk-kosmickrisp",
                    portwyn_core::GraphicsApiFamily::D3d11,
                ),
                expected,
                "status {status:?} exception {exception:?} hang {hang:?} error {error} stopping {stopping}: {:?}",
                sessions[0].outcomes
            );
        }
    }

    #[test]
    fn explicit_protection_refusal_is_local_and_never_an_incident() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut ending = event(id, Some(139), Some("c000001d"));
        ending.known_refusal = Some(KnownRefusal::Securom);
        ending.duration_ms = 1_000;
        runtime.observe_guest(id, ending, Instant::now()).unwrap();
        let record = store.sessions().unwrap().remove(0);
        assert_eq!(record.primary_outcome(), Some(Outcome::KnownRefusal));
        assert_eq!(
            crate::telemetry_presentation::outcome(&record),
            "Game activation failed"
        );
        assert!(record.upload_event().is_none());
        assert!(runtime.new_incidents.is_empty());
    }

    #[test]
    fn self_abort_short_no_frame_and_host_stop_are_different() {
        for (status, duration, stopped, expected) in [
            (3, 300_000, false, Outcome::GameCrash),
            (3, 6_000, false, Outcome::LaunchFailure),
            (0, 6_000, false, Outcome::CleanExit),
            (0, 30_000, false, Outcome::CleanExit),
            (3, 6_000, true, Outcome::Interrupted),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = TelemetryStore::open(dir.path()).unwrap();
            let mut runtime = SessionTelemetry::new(
                store.clone(),
                &dir.path().join("logs"),
                "fixture",
                RouteSummary::default(),
            )
            .unwrap();
            let id = "0123456789abcdef0123456789abcdef";
            let mut ending = event(id, Some(status), None);
            ending.duration_ms = duration;
            if stopped {
                runtime.mark_host_stopping();
            }
            runtime.observe_guest(id, ending, Instant::now()).unwrap();
            assert_eq!(
                store.sessions().unwrap()[0].primary_outcome(),
                Some(expected)
            );
        }
    }

    #[test]
    fn another_programs_graphics_failure_is_not_the_games() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut start = event(id, None, None);
        start.loaded_graphics = serde_json::from_value(serde_json::json!([{
            "program":"Skyhaven.exe","mapped_executable":null,"api":"d3d11","apis":["d3d11"],
            "translator":"dxvk","transport":"venus","gl":null
        }]))
        .unwrap();
        runtime.observe_guest(id, start, Instant::now()).unwrap();
        runtime.observe_log("PORTWYN_RENDERER_SETTINGS:{\"pid\":42,\"context\":\"portwyn-lane=kosmickrisp:Skyhaven.exe\",\"driver_id\":28,\"driver_name\":\"KosmicKrisp\"}");
        let line = |pid| {
            format!(
                "Dec 17 03:02:48  virgl_render_server[{pid}] <Debug>: vkr: fatal ring command stream error; terminating worker"
            )
        };
        runtime.observe_log("MESA: error: VK_ERROR_DEVICE_LOST: queue lost: (kk_queue.c:1)");
        runtime.observe_log(&line(43));
        assert!(runtime.active[id].record.outcomes.is_empty());
        // Still reported, without a game.
        assert!(store.incidents().unwrap()[0].game().is_none());
        runtime.observe_log(&line(42));
        assert_eq!(
            runtime.active[id].record.primary_outcome(),
            Some(Outcome::RendererFailure)
        );
    }

    #[test]
    fn deferred_compile_loss_needs_one_consistent_owner_for_the_worker() {
        use crate::incidents::{IncidentClass, IncidentDetail};

        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut start = event(id, None, None);
        start.loaded_graphics = serde_json::from_value(serde_json::json!([{
            "program":"Skyhaven.exe","mapped_executable":null,"api":"d3d11","apis":["d3d11"],
            "translator":"dxvk","transport":"venus","gl":null
        }]))
        .unwrap();
        runtime.observe_guest(id, start, Instant::now()).unwrap();
        for (pid, program) in [
            (41, "Skyhaven.exe"),
            (42, "fossilize_replay"),
            (43, "Skyhaven.exe"),
            (43, "fossilize_replay"),
        ] {
            runtime.observe_log(&format!(
                r#"PORTWYN_RENDERER_SETTINGS:{{"pid":{pid},"context":"portwyn-lane=kosmickrisp:{program}","driver_id":28,"driver_name":"KosmicKrisp"}}"#,
            ));
        }
        let error = "[stderr] MESA: error: VK_ERROR_DEVICE_LOST: deferred pipeline compilation failed (-13)";
        for suffix in ["", " pid=42", " pid=43", " pid=44"] {
            runtime.observe_log(&format!("{error}{suffix} (driver.c:331)"));
            assert!(runtime.active[id].record.outcomes.is_empty());
        }
        let recorded = store.incidents().unwrap();
        assert!(recorded.iter().any(|e| {
            e.class == IncidentClass::RendererFailure
                && e.detail == IncidentDetail::DeviceLost
                && e.game().is_none()
                && e.seconds_into_session.is_none()
        }));
        runtime.observe_log(&format!("{error} pid=41 (driver.c:331)"));
        assert_eq!(
            runtime.active[id].record.primary_outcome(),
            Some(Outcome::RendererFailure)
        );
    }

    fn drawing(runtime: &mut SessionTelemetry, id: &str, pid: u32) {
        let elapsed = runtime.started.elapsed();
        let snapshot: PresentSnapshot = serde_json::from_value(serde_json::json!({
            "schema_version":1, "producer":"venus-queue-present-call",
            "session_id":id, "pid":pid, "device":0, "sequence":1,
            "sample_monotonic_ns":2_000_000_000_u64, "completed":false,
            "app_name":"Skyhaven.exe", "present_calls":1, "present_successes":1,
            "present_errors":0, "first_present_ns":1, "last_present_ns":1,
            "intervals":{"bins":vec![0_u64;1024],"total_us":0,"maximum_us":0},
            "durations":{"bins":vec![0_u64;1024],"total_us":0,"maximum_us":0}
        }))
        .unwrap();
        runtime
            .active
            .get_mut(id)
            .unwrap()
            .present_streams
            .observe(&format!("{id}.{pid}.0.present.json"), snapshot, elapsed)
            .unwrap();
    }

    #[test]
    fn a_failed_save_never_keeps_an_ended_game_open() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let logs = dir.path().join("logs");
        let source = logs.join("sessions");
        std::fs::create_dir_all(&source).unwrap();
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "fixture", RouteSummary::default())
                .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let other = "0123456789abcdef0123456789abcdea";
        for id in [id, other] {
            runtime
                .observe_guest(id, event(id, None, None), Instant::now())
                .unwrap();
        }
        // A file where the folder belongs fails every save.
        let sessions = store.sessions_path();
        std::fs::remove_dir_all(&sessions).unwrap();
        std::fs::write(&sessions, "").unwrap();
        for active in runtime.active.values_mut() {
            active.last_checkpoint -= Duration::from_secs(6);
        }
        let ending = serde_json::json!({
            "schema_version":1,"session_id":id,"started_unix_seconds":100,"duration_ms":120_000,
            "steam_app_id":230_410,"title_id":"steam-230410","executable_name":"Skyhaven.exe",
            "process_role":"game","requested_route":"dxvk-kosmickrisp","lean":true,
            "graphics_pipeline_library":false,"status":0
        });
        std::fs::write(source.join(format!("{id}.json")), ending.to_string()).unwrap();
        assert!(runtime.poll().is_err());
        assert_eq!(runtime.active_records().len(), 1);
        assert_eq!(runtime.active_records()[0].session_id, other);
        // The disk works again: the record arrives without a new guest file.
        std::fs::remove_file(&sessions).unwrap();
        runtime.last_poll = None;
        runtime.unsaved_tried = None;
        runtime.poll().unwrap();
        let record = store
            .sessions()
            .unwrap()
            .into_iter()
            .find(|record| record.session_id == id)
            .unwrap();
        assert!(record.finalized);
        assert_eq!(record.primary_outcome(), Some(Outcome::CleanExit));
    }

    #[test]
    fn a_graphics_problem_ends_with_the_game_it_was_seen_in() {
        use crate::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
        let dir = tempfile::tempdir().unwrap();
        let mut runtime = SessionTelemetry::new(
            TelemetryStore::open(dir.path()).unwrap(),
            &dir.path().join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let (game, other) = (
            "0123456789abcdef0123456789abcdef",
            "1123456789abcdef0123456789abcdef",
        );
        for id in [game, other] {
            runtime
                .observe_guest(id, event(id, None, None), Instant::now())
                .unwrap();
        }
        let (class, detail) = (
            IncidentClass::RendererFailure,
            IncidentDetail::SessionFailed,
        );
        let seen = IncidentEvent::for_session(&runtime.active[game].record, class, detail);
        let unnamed = IncidentEvent::unattributed("vm", class, detail, None);
        assert!(runtime.incident_game_running(&seen, None));
        runtime
            .observe_guest(game, event(game, Some(0), None), Instant::now())
            .unwrap();
        // The other game doesn't keep it open.
        assert!(!runtime.incident_game_running(&seen, None));
        assert!(runtime.incident_game_running(&unnamed, None));
        // A game that left without a record is closed with its window.
        let seen = IncidentEvent::for_session(&runtime.active[other].record, class, detail);
        runtime.started -= Duration::from_secs(600);
        let no_windows = WindowReport::default();
        assert!(runtime.incident_game_running(&seen, None));
        assert!(!runtime.incident_game_running(&seen, Some(&no_windows)));
        assert!(!runtime.incident_game_running(&unnamed, Some(&no_windows)));
    }

    #[test]
    fn a_stale_session_neither_blocks_the_next_launch_nor_counts_as_a_game() {
        let dir = tempfile::tempdir().unwrap();
        let mut runtime = SessionTelemetry::new(
            TelemetryStore::open(dir.path()).unwrap(),
            &dir.path().join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let app = "steam_app_230410";
        let windows = |open: bool| -> WindowReport {
            serde_json::from_value(serde_json::json!({
                "message":"","windows": if open { serde_json::json!([{"id":"fixture:1",
                "title":"Game","app_id":app,"active":true,"can_terminate":false}]) }
                else { serde_json::json!([]) }
            }))
            .unwrap()
        };
        let stale = "0123456789abcdef0123456789abcdef";
        runtime
            .observe_guest(stale, event(stale, None, None), Instant::now())
            .unwrap();
        drawing(&mut runtime, stale, 41);
        // A new session counts, whatever else is known.
        assert!(runtime.game_running(Some(&windows(false))));
        runtime.started -= Duration::from_secs(600);
        assert!(!runtime.game_running(Some(&windows(false))));
        assert!(runtime.game_running(Some(&windows(true))));
        assert!(runtime.game_running(None));
        let next = "0123456789abcdef0123456789abcdea";
        runtime
            .observe_guest(next, event(next, None, None), Instant::now())
            .unwrap();
        for id in [stale, next] {
            let route = &mut runtime.active.get_mut(id).unwrap().record.route;
            route.requested.insert("upscaling".into(), "quality".into());
            route
                .requested
                .insert("generation-base".into(), "60".into());
        }
        let open = windows(true);
        assert!(!runtime.scales_home(Some(&open)));
        drawing(&mut runtime, next, 42);
        assert!(runtime.scales_home(Some(&open)));
        assert!(runtime.scales_window(app));
        assert_eq!(runtime.generation_target(Some(&open)), Some((next, 60)));
    }

    #[test]
    fn a_late_graphics_warning_in_a_long_log_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let machine = dir.path().join("machine");
        std::fs::create_dir_all(machine.join("game-logs/proton")).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &machine.join("guest-control"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut start = event(id, None, None);
        start.started_unix_seconds = unix_seconds();
        let now = Instant::now();
        runtime.observe_guest(id, start, now).unwrap();
        let log = machine.join("game-logs/proton/steam-230410.log");
        let mut text = "info:  a line of no interest\n".repeat(600 * 1024 / 29);
        std::fs::write(&log, &text).unwrap();
        runtime.scan_translator_logs(now, false);
        text.push_str("err:   DxvkAdapter: Device does not support required feature");
        std::fs::write(&log, &text).unwrap();
        runtime.scan_translator_logs(now + Duration::from_secs(11), false);
        assert!(store.incidents().unwrap().is_empty()); // The line isn't whole yet.
        text.push_str(" 'x'\n");
        std::fs::write(&log, &text).unwrap();
        runtime.scan_translator_logs(now + Duration::from_secs(22), false);
        assert_eq!(store.incidents().unwrap().len(), 1);
    }

    #[test]
    fn scaling_follows_one_title_and_pop_out_does_not_require_focus() {
        let dir = tempfile::tempdir().unwrap();
        let mut runtime = SessionTelemetry::new(
            TelemetryStore::open(dir.path()).unwrap(),
            &dir.path().join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let app = "steam_app_230410";
        let mut windows: WindowReport = serde_json::from_value(serde_json::json!({
            "message":"","windows":[{"id":"fixture:1","title":"Game",
            "app_id":app,"active":true,"can_terminate":false}]
        }))
        .unwrap();
        runtime
            .observe_guest(id, event(id, None, None), Instant::now())
            .unwrap();
        for mode in ["off", "unknown", "balanced", "performance", "quality"] {
            runtime
                .active
                .get_mut(id)
                .unwrap()
                .record
                .route
                .requested
                .insert("upscaling".into(), mode.into());
            let enabled = matches!(mode, "balanced" | "performance" | "quality");
            assert_eq!(runtime.scales_home(Some(&windows)), enabled);
            assert_eq!(runtime.scales_window(app), enabled);
            assert!(!runtime.scales_window("steam_app_570"));
            assert_eq!(runtime.generation_target(Some(&windows)), None);
        }
        windows.windows[0].active = false;
        assert!(!runtime.scales_home(Some(&windows)));
        assert!(runtime.scales_window(app));
        windows.windows[0].active = true;
        let other = "0123456789abcdef0123456789abcdea";
        runtime
            .observe_guest(other, event(other, None, None), Instant::now())
            .unwrap();
        assert!(!runtime.scales_home(Some(&windows)));
        assert!(!runtime.scales_window(app));
    }

    #[test]
    fn display_timing_requires_both_timestamps_in_order() {
        let mut sample = DisplaySample::default();
        sample.presented(1, 0.0);
        sample.presented(1, f64::NAN);
        sample.presented(0, 10.0);
        sample.presented(10_000_001, 10.0);
        assert_eq!(sample.real, 2);
        assert!(sample.timings.is_none());
        sample.presented(9_990_000, 10.0);
        sample.presented(9_980_000, 10.0);
        let summary = sample.timings.unwrap().summary().unwrap();
        assert_eq!((summary.samples, summary.total_us), (2, 30_000));
    }

    #[test]
    fn loading_undoes_idle_polls_and_keeps_both_sides_of_play() {
        let mut rates = PresentationRates::default();
        let start = Instant::now();
        let point = |seconds, presented| RateSample {
            stream: "game".into(),
            guest_at: Duration::from_secs(seconds),
            presented,
            host_at: start + Duration::from_secs(seconds),
            shown: presented * 2,
        };
        rates.observe(point(0, 0));
        rates.observe(point(2, 60));
        rates.observe(point(4, 60));
        assert_eq!(rates.observe(point(6, 60)), Some((10.0, 20.0)));
        assert_eq!(rates.loading(), Some((30.0, 60.0)));
        assert_eq!(rates.loading(), Some((30.0, 60.0)));
        assert_eq!(rates.observe(point(18, 130)), None);
        assert_eq!(rates.observe(point(20, 170)), Some((25.0, 50.0)));
    }

    #[test]
    fn presentation_rates_measure_the_same_foreground_spans() {
        let mut rates = PresentationRates::default();
        let start = Instant::now();
        let point = |stream: &str, guest_ms, presented, host_ms, shown| RateSample {
            stream: stream.into(),
            guest_at: Duration::from_millis(guest_ms),
            presented,
            host_at: start + Duration::from_millis(host_ms),
            shown,
        };
        // The game spent 15 seconds loading before we saw its first image.
        assert_eq!(rates.observe(point("game", 15000, 2, 0, 1)), None);
        // Polling ran 100 ms late. Each clock still measures its own frames.
        assert_eq!(
            rates.observe(point("game", 17000, 122, 2100, 253)),
            Some((60.0, 120.0))
        );
        // Keep a stall in both averages and skip time in the background.
        assert_eq!(
            rates.observe(point("game", 19000, 122, 4000, 253)),
            Some((30.0, 63.0))
        );
        rates.previous = None;
        assert_eq!(rates.observe(point("game", 59000, 500, 44000, 253)), None);
        assert_eq!(
            rates.observe(point("game", 61000, 560, 46000, 373)),
            Some((30.0, 62.0))
        );
        assert_eq!(rates.observe(point("other", 63000, 800, 48000, 613)), None);
    }

    #[test]
    fn displayed_frame_requires_a_new_drawable_and_matching_active_game() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.path().join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let sample = |real| DisplaySample {
            real,
            ..DisplaySample::default()
        };
        runtime.observe_displayed(sample(10), None);
        runtime
            .observe_guest(id, event(id, None, None), Instant::now())
            .unwrap();
        runtime
            .active
            .get_mut(id)
            .unwrap()
            .record
            .performance
            .time_to_first_frame_ms = Some(1);
        let windows:portwyn_protocol::WindowReport=serde_json::from_value(serde_json::json!({"message":"","windows":[{"id":"fixture:1","title":"Game","app_id":"steam_app_230410","active":true,"can_terminate":false}]})).unwrap();
        assert_eq!(runtime.generation_target(Some(&windows)), None);
        runtime
            .active
            .get_mut(id)
            .unwrap()
            .record
            .route
            .requested
            .insert("generation-base".into(), "40".into());
        assert_eq!(runtime.generation_target(Some(&windows)), Some((id, 40)));
        assert_eq!(runtime.generation_target(None), None);
        runtime.observe_displayed(sample(10), Some(&windows));
        assert_eq!(runtime.active[id].record.performance.frames_shown, None);
        runtime.observe_displayed(sample(11), None);
        assert_eq!(runtime.active[id].record.performance.frames_shown, Some(0));
        runtime.observe_displayed(sample(12), Some(&windows));
        assert_eq!(
            runtime.active[id]
                .record
                .versions
                .get("first-displayed-frame")
                .map(String::as_str),
            Some("true")
        );
        // Only drawables shown while the game was the active window count.
        assert_eq!(runtime.active[id].record.performance.frames_shown, Some(1));
        runtime.observe_displayed(sample(20), Some(&windows));
        assert_eq!(runtime.active[id].record.performance.frames_shown, Some(9));
        check_presentation_changes(&mut runtime, id, &windows);
        let now = Instant::now();
        let active = runtime.active.get_mut(id).unwrap();
        active.record.performance.frame_time_source = Some(FrameTimeSource::GamePresent);
        active.record.performance.frames_presented = Some(1);
        active.update_rates(Duration::from_secs(15), now);
        assert!(active.rates.previous.is_some());
        // Losing focus without another drawable still breaks the interval.
        runtime.observe_displayed(
            DisplaySample {
                real: 21,
                generated: 11,
                ..DisplaySample::default()
            },
            None,
        );
        assert!(runtime.active[id].rates.previous.is_none());
        runtime
            .observe_guest(id, event(id, Some(0), None), Instant::now())
            .unwrap();
        assert_eq!(
            store.sessions().unwrap()[0].primary_outcome(),
            Some(Outcome::CleanExit)
        );
    }

    fn check_presentation_changes(
        runtime: &mut SessionTelemetry,
        id: &str,
        windows: &WindowReport,
    ) {
        let mut enhanced = DisplaySample {
            real: 20,
            generated: 10,
            scaled: 1,
            fallbacks: 1,
            scaler: Some(crate::telemetry::SpatialMethod::MetalFx),
            generator: Some(crate::telemetry::InterpolationMethod::Portwyn),
            timings: None,
        };
        enhanced.presented(1_975_000, 2.0);
        runtime.observe_displayed(enhanced.clone(), Some(windows));
        runtime.observe_displayed(enhanced, Some(windows));
        let perf = &runtime.active[id].record.performance;
        let timing = perf.present_to_display.as_ref().unwrap();
        assert_eq!((timing.samples, timing.total_us), (1, 25_000));
        assert_eq!(perf.frames_shown, Some(20));
        let metrics = perf.presentation.as_ref().unwrap();
        assert_eq!(metrics.generated_frames, 10);
        assert_eq!(metrics.fallback_count, 1);
        assert_eq!(
            metrics.upscaling_method,
            Some(crate::telemetry::SpatialMethod::MetalFx)
        );
        assert!((metrics.generated_share - 0.5).abs() < f64::EPSILON);
        assert_eq!(metrics.base_fps, None);
        runtime.observe_displayed(
            DisplaySample {
                real: 20,
                generated: 11,
                scaled: 2,
                ..DisplaySample::default()
            },
            Some(windows),
        );
        let metrics = runtime.active[id]
            .record
            .performance
            .presentation
            .as_ref()
            .unwrap();
        assert_eq!(
            metrics.frame_generation_method,
            Some(crate::telemetry::InterpolationMethod::Portwyn)
        );
        assert_eq!(
            metrics.upscaling_method,
            Some(crate::telemetry::SpatialMethod::MetalFx)
        );
        assert_eq!(metrics.generated_frames, 11);
        assert!((metrics.generated_share - 11.0 / 21.0).abs() < f64::EPSILON);
    }

    #[test]
    fn summary_names_the_loaded_route_renderer_driver_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let logs = dir.path().join("logs");
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "fixture", RouteSummary::default())
                .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut start = event(id, None, None);
        start.requested_route = "composed".into();
        runtime.observe_guest(id, start, Instant::now()).unwrap();
        runtime.observe_log(r#"PORTWYN_RENDERER_SETTINGS:{"pid":4242,"context":"portwyn-lane=kosmickrisp:Skyhaven.x64.exe","device":"Apple M4","driver_id":28,"driver_name":"KosmicKrisp","driver_info":"Mesa 26.3.0-devel","library":"/x","driver":"/x","outside":[],"env":{},"driver_sha256":"ab"}"#);
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let mut update = event(id, None, None);
        update.requested_route = "composed".into();
        update.loaded_graphics = serde_json::from_value(serde_json::json!([
            {"program":"Launcher.exe","api":"d3d11","apis":["d3d11"],"translator":"dxvk","transport":"venus","gl":null},
            {"program":"Sky Haven","mapped_executable":"Skyhaven.x64.exe","api":"d3d12","apis":["d3d12","d3d11"],"translator":"vkd3d-proton","transport":"venus","gl":null}
        ])).unwrap();
        update.guest_load = serde_json::from_value(serde_json::json!({
            "game_cpu_ms":240_000,"game_memory_peak_kb":6_000_000,"guest_memory_total_kb":16_000_000,
            "guest_memory_peak_kb":12_000_000,"guest_cpu_busy_ms":200_000,"guest_cpu_total_ms":480_000,"guest_cpus":4
        })).unwrap();
        runtime.observe_guest(id, update, Instant::now()).unwrap();
        runtime.active.get_mut(id).unwrap().started = Instant::now()
            .checked_sub(Duration::from_secs(120))
            .unwrap();
        for sequence in 1..=2_u64 {
            runtime.last_poll = None;
            let snapshot = serde_json::json!({
                "schema_version":1,"producer":"venus-queue-present-call","session_id":id,
                "pid":42,"device":0,"sequence":sequence,"sample_monotonic_ns":sequence*1_000_000_000,
                "completed":false,"app_name":"Sky Haven","present_calls":10 * sequence,
                "present_successes":10 * sequence,"present_errors":0,"first_present_ns":1,"last_present_ns":2,
                "intervals":{"bins":vec![0;1024],"total_us":0,"maximum_us":0},
                "durations":{"bins":vec![0;1024],"total_us":0,"maximum_us":0}
            });
            fs::write(
                source.join(format!("{id}.42.0.present.json")),
                serde_json::to_vec(&snapshot).unwrap(),
            )
            .unwrap();
            runtime.poll().unwrap();
        }
        let record = &runtime.active_records()[0];
        let loaded = record.route.loaded.as_ref().unwrap();
        assert_eq!(
            (
                loaded.program.as_str(),
                loaded.api.as_str(),
                loaded.translator.as_str()
            ),
            ("Sky Haven", "d3d12", "vkd3d-proton")
        );
        assert_eq!(loaded.host_driver.as_deref(), Some("kosmickrisp"));
        assert_eq!(
            loaded.route_id().as_deref(),
            Some("vkd3d-proton-kosmickrisp")
        );
        let load = record.load.as_ref().unwrap();
        assert!(matches!(load.game_cpu_percent, Some(199 | 200)));
        assert_eq!(load.guest_cpu_percent, Some(41));
        assert!(load.home_cpu_percent.is_some() && load.home_memory_mb.is_some());
        assert_eq!(load.vmm_cpu_percent, None); // no VMM in this test
        assert_eq!(record.performance.frames_presented, Some(20));
        assert!(
            !record
                .unavailable
                .iter()
                .any(|v| v == "actual loaded graphics route" || v == "CPU/GPU/memory counters"),
            "{:?}",
            record.unavailable
        );
        let mut ended = (*record).clone();
        ended.outcome(Outcome::CleanExit, 1, "fixture");
        let event = ended.upload_event().unwrap();
        assert_eq!(
            event.actual_route.as_deref(),
            Some("vkd3d-proton-kosmickrisp")
        );
        assert_eq!(event.actual_api.as_deref(), Some("d3d12"));
    }

    fn fallback_session(dir: &Path) -> (TelemetryStore, SessionTelemetry, GuestSession) {
        let store = TelemetryStore::open(dir).unwrap();
        let mut runtime = SessionTelemetry::new(
            store.clone(),
            &dir.join("logs"),
            "fixture",
            RouteSummary::default(),
        )
        .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut start = event(id, None, None);
        start.requested_route = "composed".into();
        runtime
            .observe_guest(id, start.clone(), Instant::now())
            .unwrap();
        runtime.observe_log(r#"PORTWYN_RENDERER_SETTINGS:{"pid":4242,"context":"portwyn-lane=kosmickrisp:Skyhaven.exe","device":"Apple M4","driver_id":28,"driver_name":"KosmicKrisp","driver_info":"Mesa 26.3.0-devel","library":"/x","driver":"/x","outside":[],"env":{},"driver_sha256":"ab"}"#);
        runtime.observe_compiles(&BTreeMap::from([(
            (42, 21, "Skyhaven.exe".into()),
            portwyn_core::CompileCounts {
                msl: 3,
                unsupported_fallback: 3,
                ..Default::default()
            },
        )]));
        (store, runtime, start)
    }

    #[test]
    fn shader_fallback_incident_waits_for_and_names_the_route_that_ran() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mut runtime, start) = fallback_session(dir.path());
        assert!(store.incidents().unwrap().is_empty());
        let mut update = start.clone();
        update.loaded_graphics = serde_json::from_value(serde_json::json!([
            {"program":"Skyhaven.exe","api":"opengl","apis":["opengl"],"translator":"opengl","transport":"venus","gl":"zink"}
        ]))
        .unwrap();
        runtime
            .observe_guest(&start.session_id, update, Instant::now())
            .unwrap();
        let incidents = store.incidents().unwrap();
        assert_eq!(incidents.len(), 1);
        assert_eq!(
            incidents[0].detail,
            crate::incidents::IncidentDetail::ShaderFallback
        );
        assert_eq!(
            incidents[0].route.as_deref(),
            Some("wined3d-zink-kosmickrisp")
        );
        // Later counts in the same session add nothing.
        runtime.observe_compiles(&BTreeMap::from([(
            (42, 21, "Skyhaven.exe".into()),
            portwyn_core::CompileCounts {
                msl: 5,
                unsupported_fallback: 5,
                ..Default::default()
            },
        )]));
        assert_eq!(store.incidents().unwrap().len(), 1);
    }

    #[test]
    fn held_shader_fallback_is_sent_when_the_session_ends_first() {
        let dir = tempfile::tempdir().unwrap();
        let (store, mut runtime, start) = fallback_session(dir.path());
        runtime
            .observe_guest(
                &start.session_id,
                GuestSession {
                    status: Some(0),
                    ..start.clone()
                },
                Instant::now(),
            )
            .unwrap();
        let incidents = store.incidents().unwrap();
        assert_eq!(incidents.len(), 1);
        assert_eq!(incidents[0].route.as_deref(), Some("composed"));
    }

    fn watchdog_window(app_id: &str, second: u64, sample_ms: u64) -> WindowReport {
        if second < 13 {
            return WindowReport::default();
        }
        WindowReport {
            windows: vec![portwyn_protocol::GuestWindow {
                id: "epoch:1".into(),
                title: "Beneath a Steel Sky".into(),
                app_id: app_id.into(),
                active: true,
                fullscreen: None,
                absolute_pointer: false,
                can_terminate: false,
            }],
            // The window answers pings, stops pumping them, recovers, and hangs again.
            window_ping: Some(WindowPing {
                window_id: "epoch:1".into(),
                sample_ms,
                unresponsive_since_ms: match second {
                    34..=39 => Some(30_000),
                    50.. => Some(46_000),
                    _ => None,
                },
                last_reply_ms: Some(match second {
                    29..=39 => 29_000,
                    45.. => 45_000,
                    _ => sample_ms,
                }),
            }),
            ..WindowReport::default()
        }
    }

    #[test]
    fn watchdog_checkpoints_stalls_and_only_notifies_for_a_hung_window() {
        check_hang_timing(false, 0);
        check_hang_timing(true, 5);
        check_hang_timing(true, 60);
    }

    fn check_hang_timing(compiling_at_first_timeout: bool, shown: u64) {
        use crate::incidents::{IncidentClass, IncidentDetail, incident_id};
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let logs = dir.path().join("logs");
        let mut runtime =
            SessionTelemetry::new(store.clone(), &logs, "fixture", RouteSummary::default())
                .unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let mut launch = event(id, None, None);
        launch.steam_app_id = None;
        launch.title_id = Some("gog-1207658695".into());
        launch.executable_name = "scummvm.exe".into();
        runtime.observe_guest(id, launch, Instant::now()).unwrap();
        let app_id = window_app_id(runtime.active_records()[0]).unwrap();
        let source = logs.join("sessions");
        fs::create_dir_all(&source).unwrap();
        let hang_id = incident_id(id, IncidentClass::Hang, IncidentDetail::NoFrames);
        runtime.active.get_mut(id).unwrap().frames_shown = shown;
        let defer = compiling_at_first_timeout && shown == 5;
        for second in 0..=56_u64 {
            runtime.started = Instant::now()
                .checked_sub(Duration::from_secs(second))
                .unwrap();
            runtime.last_poll = None;
            let sample_ms = (second + 1) * 1000;
            runtime.observe_foreground(Some(&GuestDisplayReport {
                compositor_pid: 123,
                sample_ms,
                width: 800,
                height: 600,
                refresh_millihz: 60_000,
                flip_pacing: false,
                focus_generation: 1,
                app_name: app_id.clone(),
                buffer_commits: 1,
            }));
            runtime.observe_windows(&watchdog_window(&app_id, second, sample_ms));
            if second == 40 {
                assert!(
                    runtime.active_hang_window(&hang_id).is_none(),
                    "pong clears a queued notice"
                );
            }
            runtime
                .poll_with_compilation(&|exe| {
                    compiling_at_first_timeout && second == 34 && exe == "scummvm.exe"
                })
                .unwrap();
            let notices = runtime.take_new_incidents();
            match second {
                0..=23 => {
                    let record = runtime.active_records()[0];
                    assert!(record.outcomes.is_empty());
                    if second < 13 {
                        assert_eq!(record.frame_stall_observed_ms, None);
                    }
                    assert!(notices.is_empty());
                }
                24..=33 => {
                    assert!(
                        runtime.active_records()[0]
                            .frame_stall_observed_ms
                            .is_some()
                    );
                    assert!(runtime.active_records()[0].outcomes.is_empty());
                    assert!(store.incidents().unwrap().is_empty());
                    assert!(notices.is_empty());
                }
                34 if defer => {
                    assert!(runtime.active_records()[0].outcomes.is_empty());
                    assert!(store.incidents().unwrap().is_empty());
                    assert!(notices.is_empty());
                }
                n if n == 34 + u64::from(defer) => {
                    assert_eq!(notices.len(), 1);
                    assert_eq!(notices[0].class, IncidentClass::Hang);
                }
                _ => assert!(notices.is_empty()),
            }
            assert_eq!(
                runtime.active_hang_window(&hang_id).is_some(),
                matches!(second, 34..=39 | 50..),
                "at second {second}"
            );
        }
        let record = store.sessions().unwrap().remove(0);
        assert_eq!(record.primary_outcome(), Some(Outcome::Hang));
        assert!(record.frame_stall_observed_ms.is_some());
        assert_eq!(store.incidents().unwrap().len(), 1);
        assert!(!record.finalized);
        assert_eq!(record.performance.frames_shown, None);
        assert_eq!(record.performance.frames_presented, None);
    }
}
