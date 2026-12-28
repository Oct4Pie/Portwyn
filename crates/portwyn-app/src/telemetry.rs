//! Local session records and anonymous, explicitly consented summaries (report consent policy).
//!
//! This module has no network or render-thread I/O. Unknown measurements remain
//! absent; desktop repaints must never be relabeled as game presents.

use crate::upload_identity::UploadIdentity;
use portwyn_core::title_key::TitleKey;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

pub const SCHEMA_VERSION: u32 = 1;
/// `SessionRecord::versions` key holding the launch's `SessionSettings` JSON.
pub(crate) const SESSION_SETTINGS_KEY: &str = "session-settings";
/// Bump when the notice changes. A new version asks everyone again about summaries.
pub const PRIVACY_VERSION: u32 = 15;
pub const PRIVACY_NOTICE: &str = "If you share summaries, Portwyn sends one after each game session. It has the game’s store and its ID in that store \
    (a Steam App ID, or an Epic, GOG or Amazon game ID), how long it ran, whether it started, crashed or hung (with any Windows error code), \
    its frame rate and timing, shader preparation counts and shader cache use, the graphics settings and the graphics that actually ran, \
    upscaling and frame generation methods, displayed frame rate, share of generated frames and how often generation stopped, \
    CPU, GPU and memory use by Portwyn and the game, power estimates, the CPU cores and memory given to Portwyn, \
    the versions of Portwyn and its Linux system, and a random ID so no summary is counted twice. \
    It also has your Mac’s model, its chip, memory size and macOS major version, its CPU and GPU core counts, the frame rate limit, \
    whether games slow down while hidden, whether the chip’s speed-up for Windows game code is on, how long the desktop took to start, \
    failures of Portwyn or its Linux system, whether the game was forced to quit, low memory, time waiting for shaders, \
    approximate display size and refresh rate, full screen or window, battery or plugged in, Low Power Mode, heat, \
    whether the game used other graphics than you chose, and how often you changed settings. \
    Measurements Portwyn couldn’t take stay empty.\n\n\
    When a game crashes, hangs, runs out of memory or doesn’t start, its graphics stop working or aren’t supported, or Portwyn or its \
    Linux system quits unexpectedly, Portwyn sends a short problem note right away: the kind of problem, the game’s store, its ID \
    in that store and any Windows error code, the graphics settings, the versions of Portwyn and its Linux system, how long the game \
    had been running, your Mac’s chip, memory size and macOS major version, and a random ID so it’s counted once.\n\n\
    If you rate a session, Portwyn sends the rating with that summary’s random ID. Setup events send the step reached, elapsed \
    time, any failure kind and, for the Steam sign-in step, whether you were signed in, with a random install ID that changes monthly. \
    Summaries, problem notes, ratings and setup events carry no account details, serial numbers, logs, file names or screenshots. \
    Memory size is rounded.\n\n\
    To limit misuse, the service turns your internet address into a pseudonymous sender code that changes every day and discards the \
    address. For problem reports and shader uploads it also makes codes for your home and your wider network. Codes are deleted the \
    next day, except those stored with a shader upload.\n\n\
    The service keeps each summary for 90 days with the time it arrived, in one file with others your Mac sent at once. Its \
    measurements are kept for a year with the day only. Setup IDs are deleted after 30 days, problem note IDs after 14 days, \
    and problem reports you send after 30 days. Daily totals, with the game IDs they count, are kept for two years, and game totals \
    can appear publicly. Cloudflare, which stores the data, can restore deleted database entries for up to 30 more days.\n\n\
    Even if you don’t share summaries, Portwyn downloads recommended settings and compatibility results for all games. While \
    Download prepared shaders is on, it also downloads a list of prepared shaders and those for your games; the service sees which \
    ones you ask for. It sees your internet address to limit requests and doesn’t keep it.\n\n\
    Others see your internet address too: GitHub, when Portwyn checks for updates or downloads them, its Linux system or Heroic; \
    Steam’s servers, for game covers and a connection check every five minutes while the desktop is on; and the publishers \
    of Windows components you install. Programs on the desktop connect to their own servers.\n\n\
    Share shaders is a separate choice. Portwyn asks before it first starts Linux. Choose Share to enable uploads in Portwyn \
    Settings, or Don’t Share to leave them off. You can change the setting later, or override it for a game in the Library. \
    Only Steam games’ recordings are shared for now. Shared recordings include the game’s program name, enabled graphics \
    features, and game build and graphics versions. \
    Portwyn checks for common signs of personal information before sending, but the check can miss some. The developers use \
    recordings to prepare shaders for other players. They keep the uploads private and delete them, with their codes, from the \
    service after 30 days.\n\n\
    Portwyn keeps a short Linux crash summary on your Mac. Detailed app logs also saves copies of crashed Linux programs’ \
    memory, which can contain account information. These copies stay on your Mac when you send a problem report.";

/// Whether this build was given the service's address (`PORTWYN_TELEMETRY_ENDPOINT`).
/// Without it, sharing is recorded but nothing is ever sent.
#[must_use]
pub fn uploads_built_in() -> bool {
    crate::telemetry_upload::summary_endpoint().is_some()
}

/// The same service's `/v1/reports` address, for reports a tester chooses to
/// send. None when the build has no service address.
#[must_use]
pub fn report_endpoint() -> Option<String> {
    crate::telemetry_upload::summary_endpoint()
        .and_then(|events| events.strip_suffix("/v1/events"))
        .map(|base| format!("{base}/v1/reports"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConsentChoice {
    #[default]
    Undecided,
    Declined,
    Granted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentRecord {
    pub schema_version: u32,
    pub privacy_version: u32,
    pub choice: ConsentChoice,
    pub decided_unix_seconds: u64,
}

impl Default for ConsentRecord {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            privacy_version: PRIVACY_VERSION,
            choice: ConsentChoice::Undecided,
            decided_unix_seconds: 0,
        }
    }
}

#[derive(Debug)]
pub struct ConsentRequired;

impl std::fmt::Display for ConsentRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Choose whether to share anonymous summaries, then start Portwyn.")
    }
}
impl std::error::Error for ConsentRequired {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    CleanExit,
    GameCrash,
    LaunchFailure,
    /// Local History only. A game or launcher explicitly refused to start.
    KnownRefusal,
    Hang,
    RendererFailure,
    CompileWorkerCrash,
    OutOfMemory,
    VmFailure,
    /// A stopped VM or interrupted app is not evidence that a game crashed.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutcomeEvent {
    pub class: Outcome,
    pub elapsed_ms: u64,
    pub evidence: String,
}

pub use portwyn_core::{TimingHistogram, TimingSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FrameTimeSource {
    VenusQueuePresentCall,
    /// Neptune's queued Unix WSI dispatch, not the game's DXGI call or scanout.
    NeptuneWsiPresentCall,
    /// Reserved for a caller with explicit per-game present identity.
    GamePresent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpatialMethod {
    MetalFx,
    Fsr1,
    Nis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterpolationMethod {
    Portwyn,
    MetalFxEstimated,
    Fsr3Estimated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThermalState {
    Nominal,
    Fair,
    Serious,
    Critical,
}

/// Versioned separately from the store identity. Missing methods mean
/// Home never displayed a frame processed by that method during this game.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresentationMetrics {
    pub schema_version: u32,
    pub upscaling_mode: Option<portwyn_core::Upscaling>,
    pub upscaling_method: Option<SpatialMethod>,
    pub frame_generation: bool,
    pub frame_generation_method: Option<InterpolationMethod>,
    pub game_integrated: bool,
    pub base_fps: Option<f64>,
    pub displayed_fps: Option<f64>,
    pub generated_frames: u64,
    pub generated_share: f64,
    pub fallback_count: u64,
    pub thermal_state: Option<ThermalState>,
}

/// Local breakdown. A missing breakdown identifies a legacy session.
/// Only sustained intervals go into the existing anonymous frame summary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FramePhases {
    pub loading: Option<TimingSummary>,
    pub gameplay: Option<TimingSummary>,
    #[serde(skip)]
    pub(crate) preparing: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Performance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_phases: Option<FramePhases>,
    /// Local diagnostic. A first skip counts a pipeline, not the number of
    /// draws or visibly incomplete frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_first_skips: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<PresentationMetrics>,
    /// Per-game producer call intervals, never compositor surface commits.
    pub game_frame_times: Option<TimingSummary>,
    /// Always display this source beside frame timing. API or Unix WSI call
    /// cadence is not swapchain image count or display/scanout cadence.
    pub frame_time_source: Option<FrameTimeSource>,
    pub present_call_durations: Option<TimingSummary>,
    pub present_calls: Option<u64>,
    pub present_successes: Option<u64>,
    pub present_errors: Option<u64>,
    pub present_to_display: Option<TimingSummary>,
    pub frames_presented: Option<u64>,
    pub frames_shown: Option<u64>,
    pub time_to_first_frame_ms: Option<u64>,
    pub pipeline_creations: Option<u64>,
    pub compile_conversion: Option<TimingSummary>,
    pub compile_metal_build: Option<TimingSummary>,
    pub pipeline_cache_hits: Option<u64>,
    pub pipeline_cache_misses: Option<u64>,
    pub msl_fallbacks: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredIdentity")]
pub struct SessionIdentity {
    /// Any title, Spacewar and local programs included; only
    /// [`SessionIdentity::shared_title`] may leave the Mac.
    pub title: Option<TitleKey>,
    /// Local only. Never part of `UploadEvent`.
    pub executable_name: Option<String>,
    pub executable_sha256: Option<String>,
    pub process_role: String,
}

impl SessionIdentity {
    /// The title, when its store lets facts about it leave the Mac.
    #[must_use]
    pub fn shared_title(&self) -> Option<&TitleKey> {
        self.title.as_ref().filter(|title| title.shareable())
    }

    #[must_use]
    pub fn title_id(&self) -> Option<String> {
        self.title.as_ref().map(TitleKey::title_id)
    }
}

/// Session records written before other stores carry `steam_app_id`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredIdentity {
    #[serde(default)]
    title: Option<TitleKey>,
    #[serde(default)]
    steam_app_id: Option<u32>,
    executable_name: Option<String>,
    executable_sha256: Option<String>,
    process_role: String,
}

impl From<StoredIdentity> for SessionIdentity {
    fn from(stored: StoredIdentity) -> Self {
        Self {
            title: stored
                .title
                .or_else(|| stored.steam_app_id.and_then(TitleKey::steam)),
            executable_name: stored.executable_name,
            executable_sha256: stored.executable_sha256,
            process_role: stored.process_role,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteSummary {
    pub requested: BTreeMap<String, String>,
    /// Filled only from an observed loader/route report, never copied from `requested`.
    pub actual: BTreeMap<String, String>,
    pub spoofs: BTreeMap<String, String>,
    pub lean: Option<bool>,
    pub graphics_pipeline_library: Option<bool>,
    /// Host-observed stage selections, attributed by renderer worker/thread
    /// and an exact executable name match. None means unobserved, never zero.
    #[serde(default)]
    pub compiler: Option<portwyn_core::CompileCounts>,
    #[serde(default)]
    /// Requested KK configuration for the VM; path counts above are actual
    /// observations. Other lanes can run in the same VM.
    pub compiler_policy: Option<CompilerPolicy>,
    /// What the game's presenting process had mapped (guest `/proc/<pid>/maps`)
    /// and the driver its renderer worker loaded. Never from configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded: Option<LoadedRoute>,
}

/// The graphics stack that actually ran the game. `api`, `translator`,
/// `transport` and `gl` are fixed tokens from the guest; `host_driver` comes
/// from the renderer worker's `VkPhysicalDeviceDriverProperties`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadedRoute {
    /// Local only: the presenting process's name.
    pub program: String,
    pub api: String,
    pub translator: String,
    pub transport: String,
    #[serde(default)]
    pub gl: Option<String>,
    #[serde(default)]
    pub host_driver_id: Option<u32>,
    /// `kosmickrisp`, `moltenvk` or `other`.
    #[serde(default)]
    pub host_driver: Option<String>,
    /// Local only: the driver's own version text.
    #[serde(default)]
    pub host_driver_info: Option<String>,
}

impl LoadedRoute {
    /// The catalogue route this stack corresponds to, when it has one.
    #[must_use]
    pub fn route_id(&self) -> Option<String> {
        let driver = self.host_driver.as_deref();
        let device = || driver.filter(|d| matches!(*d, "kosmickrisp" | "moltenvk"));
        let id = match (self.translator.as_str(), self.transport.as_str()) {
            ("dxmt", "neptune") => "dxmt".to_owned(),
            ("dxvk", "venus") => format!("dxvk-{}", device()?),
            ("vkd3d-proton", "venus") => format!("vkd3d-proton-{}", device()?),
            ("wine-vkd3d", "venus") => format!("wine-vkd3d-{}", device()?),
            ("none", "venus") if self.api == "vulkan" => format!("venus-{}", device()?),
            ("wined3d" | "opengl", "venus") if self.gl.as_deref() == Some("zink") => {
                format!("wined3d-zink-{}", device()?)
            }
            ("wined3d" | "opengl", "virgl" | "none") => "wined3d-gl".to_owned(),
            (_, "lavapipe") => "lavapipe".to_owned(),
            _ => return None,
        };
        approved_route(Some(&id))
    }
}

/// Session averages and peaks. CPU is percent of one core; power is the
/// average of `ri_energy_nj` (CPU and GPU work each process caused); memory
/// is the peak physical footprint (host) or resident set (guest) in MiB.
/// `mac_gpu_*` is the whole Mac's GPU, not the game's share.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadSummary {
    pub sampled_seconds: u32,
    pub home_cpu_percent: Option<u32>,
    pub vmm_cpu_percent: Option<u32>,
    /// Every renderer process: the desktop's, Steam's and the game's.
    pub renderer_cpu_percent: Option<u32>,
    /// Renderer workers serving the game's presenting processes.
    pub game_renderer_cpu_percent: Option<u32>,
    /// Home, VMM and every renderer process.
    pub portwyn_power_mw: Option<u32>,
    pub game_renderer_power_mw: Option<u32>,
    pub home_memory_mb: Option<u32>,
    /// What Linux uses. The VMM's own few megabytes aren't included.
    pub vmm_memory_mb: Option<u32>,
    pub renderer_memory_mb: Option<u32>,
    pub mac_gpu_busy_percent: Option<u32>,
    pub mac_gpu_busy_max_percent: Option<u32>,
    /// The game's Linux processes, percent of one guest CPU.
    pub game_cpu_percent: Option<u32>,
    /// All guest CPUs, percent of their capacity.
    pub guest_cpu_percent: Option<u32>,
    pub guest_cpus: Option<u32>,
    pub game_memory_mb: Option<u32>,
    pub guest_memory_mb: Option<u32>,
    pub guest_memory_total_mb: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilerPolicy {
    pub compiler: portwyn_core::ShaderCompiler,
    /// Zero selects the driver's automatic CPU budget.
    pub workers: u8,
    pub lean: bool,
    pub maximize_compilation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_futures: Option<PipelineFuturePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metal_tasks: Option<MetalTaskPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flexible_pipelines: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_workers: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prune_emulation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_emulation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compile_qos: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_audit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_shader_mode: Option<portwyn_core::BackgroundShaderMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute_at_load: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faster_shader_preparation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_draws: Option<portwyn_core::ColdDrawPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetalTaskPolicy {
    pub asynchronous: bool,
    /// Zero uses the Metal device's advertised count when async is enabled.
    pub inflight: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineFuturePolicy {
    pub enabled: bool,
    pub threads: u8,
    pub promote: bool,
    pub dedupe: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_creation: Option<portwyn_core::PipelineGuestCreation>,
}

/// Local pacing diagnostics, absent from `UploadEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WsiObservations {
    pub swapchains_created: u64,
    /// Successful creates with `oldSwapchain != VK_NULL_HANDLE`.
    pub swapchains_replaced: u64,
    pub swapchains_destroyed: u64,
    /// Created minus destroyed, including retired objects not yet destroyed.
    pub live_swapchain_objects: u64,
    pub last_created_present_mode: String,
    pub created_present_modes: BTreeMap<String, u64>,
    /// `VkSwapchainPresentModeInfoKHR` overrides, counted separately from creates.
    pub dynamic_present_modes: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRecord {
    pub schema_version: u32,
    /// An earlier hang/failure can be recorded while the game is still alive.
    #[serde(default)]
    pub finalized: bool,
    pub session_id: String,
    pub started_unix_seconds: u64,
    pub duration_ms: u64,
    pub identity: SessionIdentity,
    pub route: RouteSummary,
    pub versions: BTreeMap<String, String>,
    pub outcomes: Vec<OutcomeEvent>,
    /// First frame stall observed while the window still answered pings. Local only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_stall_observed_ms: Option<u64>,
    pub windows_exception: Option<String>,
    pub performance: Performance,
    /// Selected stream's WSI diagnostics; raw per-stream files stay local too.
    pub wsi: Option<WsiObservations>,
    /// Host and guest CPU, GPU and memory while the game ran.
    #[serde(default)]
    pub load: Option<LoadSummary>,
    /// Missing producers are explicit so dashboards cannot interpret null as zero.
    pub unavailable: Vec<String>,
}

impl SessionRecord {
    /// The session's title ID: its key, else the routed title the guest named.
    #[must_use]
    pub fn title_id(&self) -> Option<String> {
        self.identity.title_id().or_else(|| {
            self.route
                .requested
                .get("title_id")
                .filter(|id| portwyn_core::title_id::valid_title_id(id))
                .cloned()
        })
    }

    #[must_use]
    pub fn primary_outcome(&self) -> Option<Outcome> {
        self.outcomes.first().map(|v| v.class)
    }
    pub(crate) fn has_outcome(&self, class: Outcome) -> bool {
        self.outcomes.iter().any(|event| event.class == class)
    }
    pub fn outcome(&mut self, class: Outcome, elapsed_ms: u64, evidence: &str) {
        if !self.has_outcome(class) {
            self.outcomes.push(OutcomeEvent {
                class,
                elapsed_ms,
                evidence: evidence.chars().take(256).collect(),
            });
        }
    }
    /// Strict allowlist: no arbitrary string maps, local IDs, names, paths,
    /// logs or executable hashes can enter automatic network payloads.
    #[must_use]
    pub fn upload_event(&self) -> Option<UploadEvent> {
        if self.has_outcome(Outcome::KnownRefusal) {
            return None;
        }
        let title = UploadIdentity::shared(self.identity.title.as_ref()?)?;
        let primary = self.primary_outcome()?;
        Some(UploadEvent {
            schema_version: title.schema_version(),
            event_id: self.session_id.clone(),
            title,
            duration_seconds: self.duration_ms / 1000,
            outcome: primary,
            outcomes: self.outcomes.iter().map(|v| v.class).collect(),
            app_version: self.uploaded_app_version(),
            runtime_version: self.uploaded_runtime_version(),
            requested_route: recommendation_route(
                &self.route,
                self.identity.executable_name.as_deref(),
            ),
            actual_route: self
                .route
                .loaded
                .as_ref()
                .and_then(LoadedRoute::route_id)
                .or_else(|| approved_route(self.route.actual.get("stack"))),
            actual_api: self
                .route
                .loaded
                .as_ref()
                .map(|l| l.api.clone())
                .filter(|api| API_TOKENS.contains(&api.as_str())),
            host_driver: self
                .route
                .loaded
                .as_ref()
                .and_then(|l| l.host_driver.clone())
                .filter(|d| matches!(d.as_str(), "kosmickrisp" | "moltenvk" | "other")),
            load: self.load.clone(),
            lean: self.route.lean,
            graphics_pipeline_library: self.route.graphics_pipeline_library,
            compiler: self.route.compiler.clone(),
            compiler_policy: self
                .route
                .compiler_policy
                .clone()
                .filter(|p| p.workers <= 16),
            windows_exception: self
                .windows_exception
                .clone()
                .filter(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            performance: self.uploaded_performance(),
            mac_class: crate::community_insights::mac_class(),
            hardware: crate::community_insights::hardware(),
            session_settings: self.uploaded_session_settings(),
            health: Some(crate::community_insights::SessionHealth {
                portwyn_failed: self.versions.get("portwyn-failed").map(|v| v == "true"),
                vm_start_ms: self
                    .versions
                    .get("vm-start-ms")
                    .and_then(|v| v.parse().ok()),
                vm_failed: Some(self.outcomes.iter().any(|o| o.class == Outcome::VmFailure)),
                force_stopped: self.versions.get("force-stopped").map(|v| v == "true"),
                memory_pressure_events: self
                    .versions
                    .get("memory-pressure-events")
                    .and_then(|v| v.parse().ok()),
                out_of_memory_events: self
                    .versions
                    .get("out-of-memory-events")
                    .and_then(|s| s.parse().ok())
                    .or_else(|| {
                        self.outcomes
                            .iter()
                            .any(|o| o.class == Outcome::OutOfMemory)
                            .then_some(1)
                    }),
                shader_wait_us: self
                    .route
                    .compiler
                    .as_ref()
                    .map(|c| c.first_use_waits.values().map(|v| v.total_ns / 1000).sum()),
            }),
            conditions: self
                .versions
                .get("conditions")
                .and_then(|v| serde_json::from_str(v).ok()),
            route_mismatch: route_mismatch(&self.route, self.identity.executable_name.as_deref()),
            setting_changes: self
                .versions
                .get("setting-changes")
                .and_then(|v| serde_json::from_str(v).ok()),
        })
    }
}

impl SessionRecord {
    fn uploaded_performance(&self) -> Performance {
        let mut performance = self.performance.clone();
        performance.pipeline_first_skips = None;
        if let Some(phases) = performance.frame_phases.take() {
            performance.game_frame_times = phases.gameplay;
        }
        if self.versions.contains_key("first-displayed-frame-observer")
            && !self.versions.contains_key("first-displayed-frame")
        {
            performance.time_to_first_frame_ms = None;
        }
        performance
    }

    /// The route the game's presenting process actually used, once observed.
    pub(crate) fn loaded_route(&self) -> Option<String> {
        self.route.loaded.as_ref().and_then(LoadedRoute::route_id)
    }
    /// An incident names the route that ran; before that is observed, the
    /// summary's requested route.
    pub(crate) fn incident_route(&self) -> Option<String> {
        self.loaded_route()
            .or_else(|| recommendation_route(&self.route, self.identity.executable_name.as_deref()))
    }
    fn uploaded_session_settings(&self) -> Option<crate::community_insights::SessionSettings> {
        let value = self.versions.get(SESSION_SETTINGS_KEY)?;
        let settings: crate::community_insights::SessionSettings =
            serde_json::from_str(value).ok()?;
        matches!(settings.schema_version, None | Some(2)).then_some(settings)
    }
    pub(crate) fn uploaded_app_version(&self) -> Option<String> {
        approved_app_version(self.versions.get("portwyn").map(String::as_str))
    }

    pub(crate) fn uploaded_runtime_version(&self) -> Option<String> {
        approved_runtime_version(self.versions.get("runtime").map(String::as_str))
    }
}

fn release_number(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 9
        && (value == "0" || !value.starts_with('0'))
        && value.bytes().all(|b| b.is_ascii_digit())
}

// These formats also gate uploads at the service.
pub(crate) fn approved_app_version(value: Option<&str>) -> Option<String> {
    let version = value?;
    let (base, prerelease) = version
        .split_once('-')
        .map_or((version, None), |(base, pre)| (base, Some(pre)));
    let mut parts = base.split('.');
    if !(0..3).all(|_| parts.next().is_some_and(release_number)) || parts.next().is_some() {
        return None;
    }
    if let Some(pre) = prerelease {
        let (channel, number) = pre
            .split_once('.')
            .map_or((pre, None), |(c, n)| (c, Some(n)));
        if !matches!(channel, "alpha" | "beta" | "rc") || !number.is_none_or(release_number) {
            return None;
        }
    }
    Some(version.to_owned())
}

pub(crate) fn approved_runtime_version(value: Option<&str>) -> Option<String> {
    value.filter(|s| release_number(s)).map(str::to_owned)
}
/// Graphics APIs a loaded route can report.
pub(crate) const API_TOKENS: &[&str] = &[
    "d3d8", "d3d9", "d3d10", "d3d11", "d3d12", "opengl", "vulkan",
];

/// The launch's requested route for the API the game actually used.
fn requested_for_loaded(route: &RouteSummary) -> Option<String> {
    let api = &route.loaded.as_ref()?.api;
    approved_route(route.requested.get(&format!("api-{api}")))
}

fn approved_route(value: Option<&String>) -> Option<String> {
    const ROUTES: &[&str] = &[
        "dxmt",
        "dxvk-kosmickrisp",
        "dxvk-moltenvk",
        "vkd3d-proton-kosmickrisp",
        "vkd3d-proton-moltenvk",
        "wine-vkd3d-kosmickrisp",
        "wine-vkd3d-moltenvk",
        "venus-kosmickrisp",
        "venus-moltenvk",
        "wined3d-gl",
        "wined3d-zink-kosmickrisp",
        "wined3d-zink-moltenvk",
        "opengl-zink-kosmickrisp",
        "opengl-zink-moltenvk",
        "opengl-virgl",
        "virgl-cgl",
        "llvmpipe",
        "lavapipe",
        "composed",
    ];
    value.filter(|s| ROUTES.contains(&s.as_str())).cloned()
}

/// Compare a known loader observation with that API's captured launch choice.
fn process_route(route: &RouteSummary, value: &str) -> Option<(&'static str, String, bool)> {
    let (family, tail) = value.split_once('|')?;
    let (device, reason) = tail.split_once('|')?;
    let api = match reason {
        "standalone-d3d8" => "d3d8",
        "standalone-d3d9" => "d3d9",
        "d3d10-selection" => "d3d10",
        "d3d11-selection" => "d3d11",
        "d3d12-dxgi-rule" => "d3d12",
        _ => return None,
    };
    let requested = approved_route(route.requested.get(&format!("api-{api}")))?;
    if family != "dxmt" && !matches!(device, "kosmickrisp" | "moltenvk" | "lavapipe") {
        return None;
    }
    let matches = match family {
        "dxmt" => requested == "dxmt" && device.is_empty(),
        "dxvk" => {
            requested
                == format!(
                    "{}-{device}",
                    if api == "d3d12" {
                        "vkd3d-proton"
                    } else {
                        "dxvk"
                    }
                )
        }
        "wined3d" => {
            requested
                == format!(
                    "{}-{device}",
                    if api == "d3d12" {
                        "wine-vkd3d"
                    } else {
                        "wined3d-zink"
                    }
                )
        }
        _ => return None,
    };
    Some((api, requested, matches))
}

fn route_mismatch(route: &RouteSummary, main: Option<&str>) -> Option<bool> {
    let requested = approved_route(route.requested.get("stack"))?;
    if let Some(actual) = route.loaded.as_ref().and_then(LoadedRoute::route_id) {
        let wanted = if requested == "composed" {
            requested_for_loaded(route)?
        } else {
            requested
        };
        return Some(actual != wanted);
    }
    if requested != "composed" {
        return approved_route(route.actual.get("stack"))
            .filter(|a| a != "composed")
            .map(|a| a != requested);
    }
    let mut main_seen = false;
    let mut known = false;
    let mut unknown = false;
    for (key, value) in route
        .actual
        .iter()
        .filter(|(k, _)| k.starts_with("process:"))
    {
        main_seen |= main.is_some_and(|m| key[8..].eq_ignore_ascii_case(m));
        match process_route(route, value) {
            Some((_, _, false)) => return Some(true),
            Some((_, _, true)) => known = true,
            None => unknown = true,
        }
    }
    (known && main_seen && !unknown).then_some(false)
}

/// A composed launch can supply a single requested route only when every
/// observed D3D consumer uses the same API and matches that API's captured
/// launch selection. Mixed APIs, one-launch replacements and missing evidence
/// stay `composed`; never reconstruct old uploads from a guessed actual route.
fn recommendation_route(route: &RouteSummary, main_program: Option<&str>) -> Option<String> {
    let original = approved_route(route.requested.get("stack"));
    if original.as_deref() != Some("composed") {
        return original;
    }
    if let Some(requested) = requested_for_loaded(route) {
        return Some(requested);
    }
    let mut selected = None;
    let mut selected_api = None;
    let mut saw_main = false;
    for (key, value) in &route.actual {
        if !key.starts_with("process:") {
            continue;
        }
        saw_main |= main_program.is_some_and(|program| key[8..].eq_ignore_ascii_case(program));
        let Some((api, requested, matches)) = process_route(route, value) else {
            return original;
        };
        if !matches
            || selected_api.is_some_and(|previous| previous != api)
            || selected
                .as_ref()
                .is_some_and(|previous| previous != &requested)
        {
            return original;
        }
        selected_api = Some(api);
        selected = Some(requested);
    }
    if saw_main {
        selected.or(original)
    } else {
        original
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadEvent {
    /// Follows `title`: see [`UploadIdentity`].
    pub schema_version: u32,
    pub event_id: String,
    #[serde(flatten)]
    pub title: UploadIdentity,
    pub duration_seconds: u64,
    pub outcome: Outcome,
    pub outcomes: Vec<Outcome>,
    pub app_version: Option<String>,
    pub runtime_version: Option<String>,
    pub requested_route: Option<String>,
    pub actual_route: Option<String>,
    pub lean: Option<bool>,
    pub graphics_pipeline_library: Option<bool>,
    #[serde(default)]
    pub compiler: Option<portwyn_core::CompileCounts>,
    #[serde(default)]
    pub compiler_policy: Option<CompilerPolicy>,
    pub windows_exception: Option<String>,
    pub performance: Performance,
    #[serde(default)]
    pub mac_class: Option<crate::community_insights::MacClass>,
    #[serde(default)]
    pub health: Option<crate::community_insights::SessionHealth>,
    #[serde(default)]
    pub conditions: Option<crate::community_insights::Conditions>,
    #[serde(default)]
    pub route_mismatch: Option<bool>,
    #[serde(default)]
    pub setting_changes: Option<crate::community_insights::SettingChanges>,
    #[serde(default)]
    pub actual_api: Option<String>,
    #[serde(default)]
    pub host_driver: Option<String>,
    #[serde(default)]
    pub load: Option<LoadSummary>,
    #[serde(default)]
    pub hardware: Option<crate::community_insights::Hardware>,
    #[serde(default)]
    pub session_settings: Option<crate::community_insights::SessionSettings>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowResponsiveness {
    Unknown,
    Responsive,
    Unresponsive,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WatchdogState {
    #[default]
    Watching,
    FrameStall,
    Hung,
}

/// Watch one focused window using fresh compositor and X11 samples.
#[derive(Debug, Default)]
pub struct HangWatchdog {
    window_id: String,
    focus: (u32, u64),
    last_sample: Option<Duration>,
    last_frame_at: Duration,
    commits: u64,
    presents: Option<(String, u64)>,
    state: WatchdogState,
}
impl HangWatchdog {
    pub fn observe(
        &mut self,
        window_id: &str,
        at: Duration,
        display: &portwyn_core::GuestDisplayReport,
        presents: Option<(&str, u64)>,
        responsiveness: WindowResponsiveness,
    ) -> WatchdogState {
        let focus = (display.compositor_pid, display.focus_generation);
        let new_window = self.window_id != window_id || self.focus != focus;
        let new_presents = presents.is_some_and(|(key, calls)| {
            self.presents
                .as_ref()
                .is_none_or(|(old_key, old_calls)| key != old_key || calls != *old_calls)
        });
        if new_window
            || display.buffer_commits != self.commits
            || new_presents
            || self.last_sample.is_none_or(|previous| {
                at < previous || at.saturating_sub(previous) > Duration::from_secs(3)
            })
        {
            self.last_frame_at = at;
        }
        if new_window {
            window_id.clone_into(&mut self.window_id);
            self.focus = focus;
        }
        if let Some((key, calls)) = presents
            && (new_window || new_presents)
        {
            self.presents = Some((key.to_owned(), calls));
        } else if new_window {
            self.presents = None;
        }
        self.commits = display.buffer_commits;
        self.last_sample = Some(at);
        self.state = if at.saturating_sub(self.last_frame_at) < Duration::from_secs(10) {
            WatchdogState::Watching
        } else {
            match responsiveness {
                WindowResponsiveness::Unknown => WatchdogState::Watching,
                WindowResponsiveness::Responsive => WatchdogState::FrameStall,
                WindowResponsiveness::Unresponsive => WatchdogState::Hung,
            }
        };
        self.state
    }

    #[must_use]
    pub fn still_hung(&self, window_id: &str, display: &portwyn_core::GuestDisplayReport) -> bool {
        self.state == WatchdogState::Hung
            && self.window_id == window_id
            && self.focus == (display.compositor_pid, display.focus_generation)
            && self.commits == display.buffer_commits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn composed_summaries_need_matching_main_loader_and_captured_request() {
        let mut route = RouteSummary {
            requested: BTreeMap::from([
                ("stack".into(), "composed".into()),
                ("api-d3d11".into(), "dxvk-kosmickrisp".into()),
            ]),
            actual: BTreeMap::from([(
                "process:game.exe".into(),
                "dxvk|kosmickrisp|d3d11-selection".into(),
            )]),
            ..Default::default()
        };
        assert_eq!(
            recommendation_route(&route, Some("Game.exe")).as_deref(),
            Some("dxvk-kosmickrisp")
        );
        assert_eq!(
            recommendation_route(&route, Some("launcher.exe")).as_deref(),
            Some("composed")
        );
        assert_eq!(route_mismatch(&route, Some("game.exe")), Some(false));
        route.requested.insert("api-d3d11".into(), "dxmt".into());
        assert_eq!(route_mismatch(&route, Some("game.exe")), Some(true));
        assert_eq!(
            recommendation_route(&route, Some("game.exe")).as_deref(),
            Some("composed")
        );
        route
            .requested
            .insert("api-d3d11".into(), "dxvk-kosmickrisp".into());
        route
            .requested
            .insert("api-d3d12".into(), "vkd3d-proton-kosmickrisp".into());
        route.actual.insert(
            "process:child.exe".into(),
            "dxvk|kosmickrisp|d3d12-dxgi-rule".into(),
        );
        assert_eq!(
            recommendation_route(&route, Some("game.exe")).as_deref(),
            Some("composed")
        );
        assert_eq!(route_mismatch(&route, Some("game.exe")), Some(false));
        route.actual.clear();
        assert_eq!(route_mismatch(&route, Some("game.exe")), None);
        assert_eq!(
            recommendation_route(&route, Some("game.exe")).as_deref(),
            Some("composed")
        );
    }
    /// Identity fields of each wire form, with the words the notice uses.
    const STEAM_FIELDS: &[(&str, &str)] = &[("steam_app_id", "Steam App ID")];
    const STORE_FIELDS: &[(&str, &str)] = &[
        ("store", "the game’s store"),
        ("store_app_id", "ID in that store"),
    ];
    /// Every other field of an upload, with the words the notice uses for it.
    const NOTICE_FIELDS: &[(&str, &str)] = &[
        ("schema_version", ""),
        ("event_id", "random ID"),
        ("duration_seconds", "how long it ran"),
        ("outcome", "started, crashed or hung"),
        ("outcomes", "started, crashed or hung"),
        ("windows_exception", "Windows error code"),
        ("performance", "frame rate"),
        ("compiler", "shader preparation counts"),
        ("compiler_policy", "graphics settings"),
        ("requested_route", "graphics settings"),
        ("actual_route", "graphics settings"),
        ("lean", "graphics settings"),
        ("graphics_pipeline_library", "graphics settings"),
        ("app_version", "versions of Portwyn and its Linux system"),
        (
            "runtime_version",
            "versions of Portwyn and its Linux system",
        ),
        ("mac_class", "chip, memory size and macOS major version"),
        ("health", "how long the desktop took to start"),
        ("conditions", "approximate display size"),
        ("route_mismatch", "used other graphics than you chose"),
        ("setting_changes", "how often you changed settings"),
        ("actual_api", "graphics that actually ran"),
        ("host_driver", "graphics that actually ran"),
        ("load", "CPU, GPU and memory use"),
        ("hardware", "CPU and GPU core counts"),
        (
            "session_settings",
            "whether games slow down while hidden, whether the chip’s speed-up for Windows game code is on",
        ),
    ];
    const PROBLEM_FIELDS: &[(&str, &str)] = &[
        ("schema_version", "problem note"),
        ("incident_id", "random ID so it’s counted once"),
        ("class", "the kind of problem"),
        ("detail", "the kind of problem"),
        ("windows_exception", "Windows error code"),
        ("route", "graphics settings"),
        ("app_version", "versions of Portwyn and its Linux system"),
        (
            "runtime_version",
            "versions of Portwyn and its Linux system",
        ),
        ("seconds_into_session", "how long the game had been running"),
        (
            "mac_class",
            "your Mac’s chip, memory size and macOS major version",
        ),
    ];
    /// The notice promises the exact list; a new upload field must be added
    /// here and to the notice (and `PRIVACY_VERSION` bumped).
    fn assert_notice_covers(sent: &serde_json::Value, fields: &[&[(&str, &str)]]) {
        let mut sent: Vec<_> = sent.as_object().unwrap().keys().cloned().collect();
        let mut listed: Vec<_> = fields
            .iter()
            .flat_map(|list| list.iter())
            .map(|(field, _)| (*field).to_owned())
            .collect();
        sent.sort();
        listed.sort();
        assert_eq!(sent, listed);
        for (field, words) in fields.iter().flat_map(|list| list.iter()) {
            assert!(PRIVACY_NOTICE.contains(words), "{field}: {words}");
        }
    }
    #[test]
    fn privacy_notice_names_every_uploaded_field() {
        for (fixture, identity, schema) in [
            (
                include_str!("../../../services/telemetry/test/fixtures/upload-event-full.json"),
                STEAM_FIELDS,
                1,
            ),
            (
                include_str!("../../../services/telemetry/test/fixtures/upload-event-store.json"),
                STORE_FIELDS,
                2,
            ),
        ] {
            let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
            let event: UploadEvent = serde_json::from_value(fixture.clone()).unwrap();
            assert_eq!(event.schema_version, schema);
            assert!(event.title.valid(schema));
            let uploaded = serde_json::to_value(event).unwrap();
            assert_notice_covers(&uploaded, &[NOTICE_FIELDS, identity]);
        }
    }
    #[test]
    fn privacy_notice_names_every_problem_report_field() {
        for (fixture, identity, schema) in [
            (
                include_str!("../../../services/telemetry/test/fixtures/incident-hang.json"),
                STEAM_FIELDS,
                1,
            ),
            (
                include_str!("../../../services/telemetry/test/fixtures/incident-store.json"),
                STORE_FIELDS,
                2,
            ),
        ] {
            let fixture: serde_json::Value = serde_json::from_str(fixture).unwrap();
            let event: crate::incidents::IncidentEvent =
                serde_json::from_value(fixture.clone()).unwrap();
            assert_eq!(event.schema_version, schema);
            assert!(event.valid());
            let sent = serde_json::to_value(event).unwrap();
            assert_eq!(sent, fixture);
            assert_notice_covers(&sent, &[PROBLEM_FIELDS, identity]);
        }
    }
    fn record(identity: &serde_json::Value) -> SessionRecord {
        serde_json::from_value(serde_json::json!({
            "schema_version":1,"finalized":true,"session_id":"a".repeat(32),
            "started_unix_seconds":100,"duration_ms":120_000,"identity":identity,
            "route":{"requested":{},"actual":{},"spoofs":{}},"versions":{},
            "outcomes":[{"class":"clean-exit","elapsed_ms":1,"evidence":""}],
            "windows_exception":null,"performance":{},"wsi":null,"unavailable":[]
        }))
        .unwrap()
    }
    #[test]
    fn only_sustained_presents_contribute_to_the_uploaded_rate() {
        let mut session = record(&serde_json::json!({"steam_app_id":570,"process_role":"game"}));
        let mut startup = crate::telemetry_present::Startup::default();
        let mut all = TimingHistogram::default();
        all.observe_us(6_700_000);
        session.performance.frame_phases = Some(startup.observe(&all));
        session.performance.game_frame_times = all.summary();
        session.performance.time_to_first_frame_ms = Some(410);
        assert!(
            session
                .upload_event()
                .unwrap()
                .performance
                .game_frame_times
                .is_none()
        );
        for _ in 0..200 {
            all.observe_us(33_333);
        }
        let steady = startup.observe(&all);
        assert_eq!(steady.loading.unwrap().maximum_us, 6_700_000);
        let gameplay = steady.gameplay.unwrap();
        assert_eq!(gameplay.samples, 200);
        assert!(gameplay.one_percent_low_fps > 29.0);
        all.observe_us(483_000);
        session.performance.pipeline_first_skips = Some(3);
        let saved = serde_json::to_value(&session).unwrap();
        assert_eq!(saved["performance"]["pipeline_first_skips"], 3);
        session.performance.frame_phases = Some(startup.observe(&all));
        session.performance.game_frame_times = all.summary();
        let event = session.upload_event().unwrap();
        assert_eq!(event.performance.time_to_first_frame_ms, Some(410));
        let sent = serde_json::to_value(&event).unwrap();
        assert!(sent["performance"].get("frame_phases").is_none());
        assert!(sent["performance"].get("pipeline_first_skips").is_none());
        let timing = event.performance.game_frame_times.unwrap();
        assert_eq!((timing.samples, timing.hitch_count), (201, 1));
        assert!(timing.maximum_us.abs_diff(483_000) < 10_000);
        assert_eq!(
            session.performance.game_frame_times.unwrap().maximum_us,
            6_700_000
        );
    }
    #[test]
    fn uploads_carry_launch_settings_and_model_hardware() {
        let mut session = record(&serde_json::json!({
            "steam_app_id":570,"executable_name":null,"executable_sha256":null,
            "process_role":"game"
        }));
        assert_eq!(session.upload_event().unwrap().session_settings, None);
        let settings = crate::community_insights::SessionSettings {
            schema_version: Some(2),
            frame_rate_limit: Some(crate::community_insights::FrameRateLimit::Fps40),
            background_throttle: Some(false),
            hardware_tso: Some(true),
        };
        session.versions.insert(
            SESSION_SETTINGS_KEY.into(),
            serde_json::to_string(&settings).unwrap(),
        );
        let event = session.upload_event().unwrap();
        assert_eq!(event.session_settings, Some(settings));
        assert_eq!(event.hardware, crate::community_insights::hardware());
        let sent = serde_json::to_value(&event).unwrap();
        assert_eq!(sent["session_settings"]["frame_rate_limit"], "fps-40");
        assert_eq!(sent["session_settings"]["schema_version"], 2);
    }
    #[test]
    fn records_before_other_stores_load_as_steam_titles() {
        let old = record(&serde_json::json!({
            "steam_app_id":570,"executable_name":"dota2.exe","executable_sha256":null,
            "process_role":"game"
        }));
        assert_eq!(old.identity.title, TitleKey::steam(570));
        assert_eq!(old.identity.title_id().as_deref(), Some("steam-570"));
        let none = record(&serde_json::json!({
            "steam_app_id":null,"executable_name":null,"executable_sha256":null,
            "process_role":"game"
        }));
        assert_eq!(none.identity.title, None);
        let saved = serde_json::to_value(&old).unwrap();
        assert_eq!(
            saved["identity"]["title"],
            serde_json::json!({"store":"steam","store_app_id":"570"})
        );
        assert!(saved["identity"].get("steam_app_id").is_none());
        assert_eq!(serde_json::from_value::<SessionRecord>(saved).unwrap(), old);
        let epic = TitleKey::parse("epic-Sugar")
            .unwrap()
            .with_build("1.0.3")
            .unwrap();
        let mut current = old.clone();
        current.identity.title = Some(epic);
        let round: SessionRecord =
            serde_json::from_value(serde_json::to_value(&current).unwrap()).unwrap();
        assert_eq!(round, current);
        assert!(
            serde_json::from_value::<SessionIdentity>(serde_json::json!({
                "steam_app_id":570,"executable_name":null,"executable_sha256":null,
                "process_role":"game","extra":1
            }))
            .is_err()
        );
    }
    #[test]
    fn steam_uploads_keep_schema_one_and_other_stores_use_schema_two() {
        let steam = record(&serde_json::json!({
            "steam_app_id":570,"executable_name":null,"executable_sha256":null,
            "process_role":"game"
        }));
        let bytes = serde_json::to_string(&steam.upload_event().unwrap()).unwrap();
        assert!(bytes.starts_with(&format!(
            r#"{{"schema_version":1,"event_id":"{}","steam_app_id":570,"duration_seconds":120,"#,
            "a".repeat(32)
        )));
        let event: serde_json::Value = serde_json::from_str(&bytes).unwrap();
        assert_eq!(event["schema_version"], 1);
        assert_eq!(event["steam_app_id"], 570);
        assert!(event.get("store").is_none() && event.get("store_app_id").is_none());
        for (title, store, id) in [
            ("epic-Sugar", "epic", "Sugar"),
            ("gog-1207658924", "gog", "1207658924"),
            (
                "amazon-amzn1.adg.product.0001",
                "amazon",
                "amzn1.adg.product.0001",
            ),
        ] {
            let mut session = steam.clone();
            session.identity.title = TitleKey::parse(title);
            let event = serde_json::to_value(session.upload_event().unwrap()).unwrap();
            assert_eq!(event["schema_version"], 2, "{title}");
            assert_eq!(event["store"], store);
            assert_eq!(event["store_app_id"], id);
            assert!(event.get("steam_app_id").is_none());
        }
    }
    #[test]
    fn local_programs_and_spacewar_are_never_uploaded() {
        let mut session = record(&serde_json::json!({
            "steam_app_id":480,"executable_name":null,"executable_sha256":null,
            "process_role":"game"
        }));
        assert_eq!(session.identity.title, TitleKey::steam(480));
        assert!(session.identity.shared_title().is_none());
        assert!(session.upload_event().is_none());
        session.identity.title = TitleKey::parse(&format!("exe-{}", "b".repeat(64)));
        assert!(session.upload_event().is_none());
        session.identity.title = None;
        assert!(session.upload_event().is_none());
    }
    #[test]
    fn privacy_notice_discloses_daily_sender_code() {
        // The service derives a daily sender code from the address; the
        // notice must say so, and the version must ask earlier answers again.
        assert!(PRIVACY_NOTICE.contains("pseudonymous sender code that changes every day"));
        const { assert!(PRIVACY_VERSION >= 12) };
    }
    #[test]
    fn privacy_notice_states_how_long_the_service_keeps_data() {
        let service = include_str!("../../../services/telemetry/wrangler.jsonc");
        for (setting, days, words) in [
            (
                "RAW_RETENTION_DAYS",
                90,
                "each summary for 90 days with the time it arrived",
            ),
            (
                "REPORT_RETENTION_DAYS",
                30,
                "problem reports you send after 30 days",
            ),
            ("AGGREGATE_RETENTION_DAYS", 730, "kept for two years"),
        ] {
            assert!(
                service.contains(&format!("\"{setting}\": \"{days}\"")),
                "{setting}"
            );
            assert!(PRIVACY_NOTICE.contains(words), "{words}");
        }
    }
    #[test]
    fn privacy_notice_names_who_else_sees_the_address() {
        for name in ["GitHub", "Steam’s servers", "Cloudflare", "publishers"] {
            assert!(PRIVACY_NOTICE.contains(name), "{name}");
        }
    }
    #[test]
    fn watchdog_requires_ten_seconds_of_frame_stall_and_a_failed_ping() {
        use WatchdogState::{FrameStall, Hung, Watching};
        use WindowResponsiveness::{Responsive, Unresponsive};
        let mut watch = HangWatchdog::default();
        let mut display = watchdog_display();
        for second in 0..10 {
            assert_eq!(
                watch.observe(
                    "game",
                    Duration::from_secs(second),
                    &display,
                    None,
                    Unresponsive
                ),
                Watching
            );
        }
        assert_eq!(
            watch.observe("game", Duration::from_secs(10), &display, None, Responsive),
            FrameStall
        );
        assert_eq!(
            watch.observe(
                "game",
                Duration::from_secs(11),
                &display,
                None,
                Unresponsive
            ),
            Hung
        );
        assert!(watch.still_hung("game", &display));
        assert_eq!(
            watch.observe("game", Duration::from_secs(12), &display, None, Responsive),
            FrameStall
        );
        assert!(!watch.still_hung("game", &display));
        assert_eq!(
            watch.observe(
                "game",
                Duration::from_secs(13),
                &display,
                None,
                Unresponsive
            ),
            Hung
        );
        display.buffer_commits += 1;
        assert!(!watch.still_hung("game", &display));
        assert_eq!(
            watch.observe(
                "game",
                Duration::from_secs(14),
                &display,
                None,
                Unresponsive
            ),
            Watching
        );
    }

    #[test]
    fn watchdog_restarts_after_a_gap_clock_regression_or_focus_change() {
        use WatchdogState::{Hung, Watching};
        use WindowResponsiveness::Unresponsive;
        let mut watch = HangWatchdog::default();
        let mut display = watchdog_display();
        let mut observe = |second, display: &_| {
            watch.observe(
                "game",
                Duration::from_secs(second),
                display,
                Some(("stream", 10)),
                Unresponsive,
            )
        };
        for second in 0..=10 {
            assert_eq!(
                observe(second, &display),
                if second == 10 { Hung } else { Watching }
            );
        }
        assert_eq!(observe(15, &display), Watching);
        assert_eq!(observe(14, &display), Watching);
        for second in 15..=23 {
            assert_eq!(observe(second, &display), Watching);
        }
        display.focus_generation += 1;
        assert_eq!(observe(24, &display), Watching);
    }

    fn watchdog_display() -> portwyn_core::GuestDisplayReport {
        portwyn_core::GuestDisplayReport {
            compositor_pid: 42,
            sample_ms: 0,
            width: 800,
            height: 600,
            refresh_millihz: 60_000,
            flip_pacing: false,
            focus_generation: 1,
            app_name: "game.exe".into(),
            buffer_commits: 1,
        }
    }
}
