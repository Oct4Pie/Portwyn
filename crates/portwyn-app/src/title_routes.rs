//! Complete atomic launch policies in the existing read-only Settings share.
use anyhow::{Context, Result, bail};
use portwyn_core::{
    AppPreferences, GraphicsCatalogue, GraphicsOptionValue, PreferencesStore, RetinaResolution,
    resolve_graphics_preferences,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

pub const TITLE_ROUTES_FILE: &str = "graphics-title-routes.json";
/// Steam runs a Linux version inside its own container, where only a shell is
/// certain to exist. Portwyn's Linux compatibility tool reads each app's
/// compilation choices from this flat file. The values mirror what
/// `portwyn-title-routes` exports for the same app under Proton.
pub const LINUX_TITLE_COMPILATION_FILE: &str = "linux-title-compilation.txt";

#[derive(Serialize)]
struct Snapshot {
    schema_version: u8,
    generation: u64,
    lane: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    boot_transports: Option<BTreeSet<String>>,
    compilation_defaults: portwyn_core::CompilationDefaults,
    profiles: BTreeMap<String, String>,
    route_states: BTreeMap<String, crate::vm_service::ApiRouteState>,
    compatibility_options: BTreeMap<String, GraphicsOptionValue>,
    /// Frame limit for DXVK and VKD3D-Proton games: the display's refresh
    /// rate, or 0 for unlimited (Settings > Frame rate).
    frame_rate_limit_hz: u16,
    /// The limit only follows the display, so a lower one that a game is
    /// known to need may replace it.
    frame_rate_limit_automatic: bool,
    presentation_defaults: portwyn_core::PresentationPolicy,
    presentation_apps: BTreeMap<String, portwyn_core::PresentationPolicy>,
    titles: BTreeMap<String, TitleRoute>,
    failed_routes: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// Apps that render every pixel at Retina (2×); others get Standard size.
    /// Kept apart from `titles` so it never replaces a recommended route.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    retina_full_apps: BTreeSet<String>,
    /// Apps whose full-screen picture may skip the desktop's own copy.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    direct_scanout_apps: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    upscaling_apps: BTreeMap<String, portwyn_core::Upscaling>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    frame_generation_apps: BTreeMap<String, u16>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum TitleRoute {
    Profiles {
        cold_draws: portwyn_core::ColdDrawPolicy,
        background_shaders: bool,
        background_shader_mode: portwyn_core::BackgroundShaderMode,
        compute_at_load: Option<bool>,
        faster_shader_preparation: bool,
        profiles: BTreeMap<String, String>,
        route_states: BTreeMap<String, crate::vm_service::ApiRouteState>,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        compatibility_options: BTreeMap<String, GraphicsOptionValue>,
        acknowledged_routes: BTreeMap<String, String>,
    },
    Rejected {
        error: String,
    },
}

impl Snapshot {
    fn selected_transports(
        &self,
        catalogue: &GraphicsCatalogue,
        desktop: portwyn_core::DesktopProfile,
    ) -> BTreeSet<String> {
        self.titles
            .values()
            .filter_map(|title| match title {
                TitleRoute::Profiles { profiles, .. } => Some(profiles),
                TitleRoute::Rejected { .. } => None,
            })
            .chain([&self.profiles])
            .flat_map(|profiles| transports(catalogue, desktop, profiles))
            .collect()
    }

    /// Linux reads the device's capsets when its virtio-gpu driver probes, so
    /// routes over other transports wait for a restart. Keep the routes that
    /// were published before for what waits, and publish everything else.
    fn hold_back(
        &mut self,
        catalogue: &GraphicsCatalogue,
        desktop: portwyn_core::DesktopProfile,
        published: &serde_json::Value,
    ) -> Result<Waiting> {
        let Some(boot) = self.boot_transports.clone() else {
            return Ok(Waiting::default());
        };
        let waits = |profiles: &BTreeMap<String, String>| {
            !transports(catalogue, desktop, profiles).is_subset(&boot)
        };
        let mut waiting = Waiting::default();
        if waits(&self.profiles) {
            waiting.global = true;
            self.profiles = serde_json::from_value(published["profiles"].clone())?;
            self.route_states = serde_json::from_value(published["route_states"].clone())?;
        }
        for (id, title) in &mut self.titles {
            let TitleRoute::Profiles {
                profiles,
                route_states,
                ..
            } = title
            else {
                continue;
            };
            if !waits(profiles) {
                waiting.ready.insert(id.clone());
                continue;
            }
            waiting.titles.insert(id.clone());
            let old = &published["titles"][id];
            if old["profiles"].is_object() {
                *profiles = serde_json::from_value(old["profiles"].clone())?;
                *route_states = serde_json::from_value(old["route_states"].clone())?;
            } else {
                profiles.clone_from(&self.profiles);
                route_states.clone_from(&self.route_states);
            }
        }
        Ok(waiting)
    }
}

/// Saved routes that need a restart before Linux can use them.
#[derive(Debug, Clone, Default)]
pub struct Waiting {
    global: bool,
    titles: BTreeSet<String>,
    /// Titles with routes of their own that Linux can use now.
    ready: BTreeSet<String>,
}

impl Waiting {
    /// Whether this title's next start would still use its old routes.
    #[must_use]
    pub fn includes(&self, title_id: &str) -> bool {
        snapshot_key(title_id)
            .is_some_and(|id| self.titles.contains(&id) || self.global && !self.ready.contains(&id))
    }

    /// Whether only choices made for single titles wait.
    #[must_use]
    pub fn titles_only(&self) -> bool {
        !self.global && !self.titles.is_empty()
    }
}

fn transports(
    catalogue: &GraphicsCatalogue,
    desktop: portwyn_core::DesktopProfile,
    profiles: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    catalogue
        .stacks
        .iter()
        .filter(|stack| {
            stack.launchable
                && profiles
                    .values()
                    .any(|profile| *profile == stack.graphics_profile)
                && crate::vm_service::desktop_route_compatible(desktop, stack)
        })
        .map(|stack| stack.transport.clone())
        .collect()
}

fn profiles(
    catalogue: &GraphicsCatalogue,
    preferences: &AppPreferences,
    lane: &str,
) -> BTreeMap<String, String> {
    crate::vm_service::api_profiles(catalogue, preferences, lane)
        .into_iter()
        .map(|(api, stack)| {
            (
                format!("PORTWYN_API_{}_PROFILE", api.to_ascii_uppercase()),
                stack.map_or_else(String::new, |stack| stack.graphics_profile.clone()),
            )
        })
        .collect()
}

/// The guest snapshot's key for a title: its storage key (a bare Steam app
/// ID, otherwise the title ID).
fn snapshot_key(title: &str) -> Option<String> {
    portwyn_core::title_key::TitleKey::parse(title).map(|key| key.storage_key())
}

/// Per-title present-wait and trace settings override the catalogue policy.
fn apply_title_presentation(store: &PreferencesStore, snapshot: &mut Snapshot) -> Result<()> {
    let games = store.titles_directory();
    if !games.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(games)? {
        let name = entry?.file_name();
        let Some(key) = name
            .to_str()
            .and_then(portwyn_core::title_key::TitleKey::from_file_name)
        else {
            continue;
        };
        let app_id = key.storage_key();
        let Ok(Some(title)) = store.load_title(&key.title_id()) else {
            continue;
        };
        let graphics = &title.graphics;
        if graphics.present_wait.is_none() && !graphics.present_trace {
            continue;
        }
        let defaults = snapshot.presentation_defaults.clone();
        let policy = snapshot
            .presentation_apps
            .entry(app_id.clone())
            .or_insert(defaults);
        if let Some(wait) = graphics.present_wait {
            policy.present_wait = wait;
        }
        policy.present_trace = graphics.present_trace;
    }
    Ok(())
}

#[derive(Default)]
struct RenderSettings {
    full: BTreeSet<String>,
    upscaling: BTreeMap<String, portwyn_core::Upscaling>,
    generation: BTreeSet<String>,
}

/// A fixed developer method controls its own cap. The normal player
/// path follows the foreground game's saved settings.
#[must_use]
pub fn frame_generation_available() -> bool {
    portwyn_host_tools::env::developer_var("PORTWYN_HOME_INTERPOLATION")
        .is_none_or(|value| value == "per-game")
        && !matches!(
            portwyn_host_tools::env::developer_var("PORTWYN_HOME_PRESENTATION")
                .as_deref()
                .and_then(std::ffi::OsStr::to_str),
            Some("render" | "render-opaque")
        )
}

pub(crate) fn generation_base(
    options: &BTreeMap<String, GraphicsOptionValue>,
    refresh: u16,
) -> Option<u16> {
    let limit = match options.get("frame-rate-limit") {
        None => return default_generation_base(refresh),
        Some(GraphicsOptionValue::Choice(value)) if value == "auto" || value == "display" => {
            return default_generation_base(refresh);
        }
        _ => frame_rate_limit_hz(options, refresh),
    };
    match (refresh, limit) {
        (60 | 120, 30) => Some(30),
        (120, 40) => Some(40),
        // Keep 60 → 120 available to the explicit development comparison.
        (120, 60)
            if portwyn_host_tools::env::developer_var("PORTWYN_HOME_INTERPOLATION")
                .is_some_and(|value| value == "per-game") =>
        {
            Some(60)
        }
        _ => None,
    }
}

pub(crate) fn default_generation_base(refresh: u16) -> Option<u16> {
    match refresh {
        60 => Some(30),
        120 => Some(40),
        _ => None,
    }
}

#[must_use]
pub fn upscaling_available() -> bool {
    matches!(
        portwyn_host_tools::env::developer_var("PORTWYN_HOME_PRESENTATION")
            .as_deref()
            .and_then(std::ffi::OsStr::to_str),
        None | Some("per-game" | "metalfx" | "fsr1" | "nis")
    )
}

// Little Nightmares II Demo (Steam 1443440), build 5881237: default Standard
// crops the fullscreen image to its upper-left quarter on a 2x desktop. M3
// QA matched Standard -> Full -> Standard (crop -> whole image -> crop).
// Prefer the verified Full path for this exact title, not other executables
// with a similar name. Keep the player's own choice and the 1x policy.
const FULL_RETINA_DEFAULT_TITLES: &[&str] = &["steam-1443440"];

/// Resolve the built-in default for a title without reading player settings.
#[must_use]
pub fn default_retina_resolution(title: &str) -> RetinaResolution {
    if FULL_RETINA_DEFAULT_TITLES.contains(&title) {
        RetinaResolution::Full
    } else {
        RetinaResolution::Standard
    }
}

fn render_settings(store: &PreferencesStore, spatial: bool) -> Result<RenderSettings> {
    let games = store.titles_directory();
    let mut apps = RenderSettings {
        // Include titles that have never had a Library preference record.
        full: FULL_RETINA_DEFAULT_TITLES
            .iter()
            .filter_map(|title| snapshot_key(title))
            .collect(),
        ..RenderSettings::default()
    };
    if !games.is_dir() {
        return Ok(apps);
    }
    for entry in fs::read_dir(games)? {
        let name = entry?.file_name();
        let Some(title) = name
            .to_str()
            .and_then(portwyn_core::title_key::title_id_from_file_name)
        else {
            continue;
        };
        let title = title.as_str();
        let Some(app_id) = snapshot_key(title) else {
            continue;
        };
        // An unreadable record is reported by its route; keep the title default.
        if let Ok(Some(saved)) = store.load_title(title)
            && saved.title_id == title
        {
            if spatial && !saved.graphics.upscaling.is_off() {
                apps.upscaling
                    .insert(app_id.clone(), saved.graphics.upscaling);
            }
            if saved.graphics.frame_generation {
                apps.generation.insert(app_id.clone());
            }
            match saved
                .graphics
                .retina_resolution
                .unwrap_or_else(|| default_retina_resolution(title))
            {
                RetinaResolution::Full => {
                    apps.full.insert(app_id);
                }
                RetinaResolution::Standard => {
                    apps.full.remove(&app_id);
                }
            }
        }
    }
    Ok(apps)
}

fn load_title_preferences(
    store: &PreferencesStore,
    title_id: &str,
) -> Result<Option<portwyn_core::TitlePreferences>> {
    let path = store.title_preferences_path(title_id)?;
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        anyhow::ensure!(
            metadata.file_type().is_file() && metadata.len() <= 64 * 1024,
            "title preferences must be a regular file no larger than 64 KiB"
        );
    }
    let Some(title) = store.load_title(title_id)? else {
        return Ok(None);
    };
    anyhow::ensure!(
        title.title_id == title_id,
        "title preference identity doesn't match its directory"
    );
    for option in title.graphics.option_values.keys() {
        if !matches!(
            option.as_str(),
            "reported-gpu" | "d3d12-shader-model-66" | "d3d12-claimed-feature-level"
        ) {
            bail!("The {option:?} option applies to all apps. Change it in Settings instead.");
        }
    }
    if !crate::title_recommendations::customized(Some(&title)) {
        return Ok(None);
    }
    Ok(Some(title))
}

fn follows_display(options: &BTreeMap<String, GraphicsOptionValue>) -> bool {
    match options.get("frame-rate-limit") {
        None => true,
        Some(GraphicsOptionValue::Choice(choice)) => choice == "auto" || choice == "display",
        Some(_) => false,
    }
}

/// Games that draw faster than the display only waste power and heat.
fn frame_rate_limit_hz(options: &BTreeMap<String, GraphicsOptionValue>, refresh_hz: u16) -> u16 {
    match options.get("frame-rate-limit") {
        None => refresh_hz.min(60),
        Some(GraphicsOptionValue::Choice(choice)) if choice == "auto" => refresh_hz.min(60),
        Some(GraphicsOptionValue::Choice(choice)) if choice == "unlimited" => 0,
        Some(GraphicsOptionValue::Choice(choice)) if choice == "fps-30" => 30,
        Some(GraphicsOptionValue::Choice(choice)) if choice == "fps-40" => 40,
        Some(GraphicsOptionValue::Choice(choice)) if choice == "fps-60" => 60,
        _ => refresh_hz,
    }
}

fn title_route(
    recommendation: Option<&crate::title_recommendations::Recommendation>,
    store: &PreferencesStore,
    title_id: &str,
    catalogue: &GraphicsCatalogue,
    app: &AppPreferences,
    lane: &str,
    capabilities: Option<&portwyn_core::RuntimeCapabilities>,
) -> Result<Option<TitleRoute>> {
    let Some(title) = load_title_preferences(store, title_id)?.or_else(|| {
        recommendation.map(|r| portwyn_core::TitlePreferences {
            schema_version: 1,
            title_id: title_id.into(),
            graphics: r.settings.clone(),
        })
    }) else {
        return Ok(None);
    };
    // The shared resolver validates the stored types and catalogue values.
    resolve_graphics_preferences(catalogue, app, Some(&title))?;
    let mut effective = app.clone();
    effective
        .graphics
        .api_stacks
        .extend(title.graphics.api_stacks.clone());
    for id in title.graphics.api_stacks.values() {
        anyhow::ensure!(
            catalogue.stacks.iter().any(|s| &s.id == id),
            "unknown title API route"
        );
    }
    if let Some(id) = &title.graphics.stack {
        let stack = catalogue
            .stacks
            .iter()
            .find(|stack| &stack.id == id)
            .context("unknown title stack")?;
        for api in &stack.requirements.api_families {
            if !title.graphics.api_stacks.contains_key(api) && !stack.api_blockers.contains_key(api)
            {
                effective.graphics.api_stacks.insert(*api, id.clone());
            }
        }
    }
    // Known unavailable choices travel as explicit per-API denials. The guest
    // asks before replacing one; malformed records still reject the title.
    // An option-only record keeps every global per-API route. Only explicit
    // title values travel; absent values continue to inherit session settings.
    let mut selected = profiles(catalogue, &effective, lane);
    let mut states = crate::vm_service::api_route_states(catalogue, &effective, lane);
    for (api, id) in &effective.graphics.api_stacks {
        if let Some(stack) = catalogue.stacks.iter().find(|s| &s.id == id)
            && (!crate::vm_service::desktop_api_route_compatible(app.graphics.desktop, *api, stack)
                || capabilities.is_some_and(|caps| {
                    !catalogue
                        .stack_capability_rejections(stack, caps)
                        .is_empty()
                }))
        {
            let key = format!("PORTWYN_API_{}_PROFILE", format!("{api:?}").to_uppercase());
            if let Some(profile) = selected.get_mut(&key) {
                profile.clear();
            }
            if let Some(state) = states.get_mut(&key) {
                state.state = "unavailable".into();
                state.reason = Some("Choose a setting that works with Desktop graphics.".into());
            }
        }
    }
    Ok(Some(TitleRoute::Profiles {
        cold_draws: crate::cold_compilation::effective_policy(
            catalogue,
            Some(title_id),
            &title.graphics,
        ),
        background_shaders: title.graphics.shader_preparation()
            != portwyn_core::BackgroundShaderMode::Off,
        background_shader_mode: title.graphics.shader_preparation(),
        compute_at_load: title.graphics.compute_at_load,
        faster_shader_preparation: title
            .graphics
            .faster_shader_preparation
            .unwrap_or(catalogue.compilation_defaults.faster_shader_preparation),
        profiles: selected,
        route_states: states,
        compatibility_options: title.graphics.option_values,
        acknowledged_routes: title
            .graphics
            .acknowledged_routes
            .into_iter()
            .filter_map(|(api, id)| {
                catalogue
                    .stacks
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| (format!("{api:?}").to_lowercase(), s.id.clone()))
            })
            .collect(),
    }))
}

fn title_overrides(
    recommendations: &BTreeMap<String, crate::title_recommendations::Recommendation>,
    store: &PreferencesStore,
    catalogue: &GraphicsCatalogue,
    app: &portwyn_core::AppPreferences,
    lane: &str,
    capabilities: Option<&portwyn_core::RuntimeCapabilities>,
) -> Result<BTreeMap<String, TitleRoute>> {
    let mut titles = BTreeMap::new();
    let games = store.titles_directory();
    if games.exists() {
        anyhow::ensure!(
            fs::symlink_metadata(&games)?.file_type().is_dir(),
            "title preference root isn't a regular directory"
        );
        for entry in fs::read_dir(games)? {
            let entry = entry?;
            let title = entry.file_name();
            let Some(title) = title
                .to_str()
                .and_then(portwyn_core::title_key::title_id_from_file_name)
            else {
                continue;
            };
            let title = title.as_str();
            let Some(app_id) = snapshot_key(title) else {
                continue;
            };
            let route = if entry.file_type()?.is_dir() {
                match title_route(
                    recommendations.get(title),
                    store,
                    title,
                    catalogue,
                    app,
                    lane,
                    capabilities,
                ) {
                    Ok(Some(route)) => route,
                    Ok(None) => continue,
                    Err(error) => TitleRoute::Rejected {
                        error: format!("{error:#}"),
                    },
                }
            } else {
                TitleRoute::Rejected {
                    error: "title preference directory isn't a regular directory".into(),
                }
            };
            titles.insert(app_id, route);
        }
    }
    for title in recommendations.keys() {
        let Some(id) = snapshot_key(title) else {
            continue;
        };
        if !titles.contains_key(&id)
            && let Some(route) = title_route(
                recommendations.get(title),
                store,
                title,
                catalogue,
                app,
                lane,
                capabilities,
            )?
        {
            titles.insert(id, route);
        }
    }
    Ok(titles)
}

fn compilation_lines(
    out: &mut String,
    id: &str,
    faster: bool,
    background: portwyn_core::BackgroundShaderMode,
    cold: portwyn_core::ColdDrawPolicy,
) {
    use portwyn_core::ColdDrawMode;
    use std::fmt::Write as _;
    let skip = cold.mode != ColdDrawMode::Off;
    let flag = |on: bool| if on { "1" } else { "0" };
    let mut values = vec![
        ("PORTWYN_FASTER_SHADER_PREPARATION", flag(faster).to_owned()),
        (
            "VN_PORTWYN_PIPELINE_CREATE",
            if faster || skip { "tracked" } else { "sync" }.to_owned(),
        ),
        (
            "PORTWYN_BACKGROUND_SHADER_MODE",
            background.driver_value().to_owned(),
        ),
        ("VN_PORTWYN_DRAW_SKIP", flag(skip).to_owned()),
        (
            "PORTWYN_COLD_DRAW_MODE",
            cold.mode.driver_value().to_owned(),
        ),
        ("PORTWYN_COLD_DRAW_WAIT_MS", cold.wait_ms.to_string()),
        (
            "PORTWYN_COLD_DRAW_MIN_FRAMES",
            if cold.repeated_targets_only { "2" } else { "0" }.to_owned(),
        ),
        (
            "PORTWYN_COLD_DRAW_SKIP_OCCLUSION",
            flag(cold.skip_occlusion).to_owned(),
        ),
    ];
    // Both create pipelines that may still fail after the game has them.
    if faster || skip {
        values.push(("VN_PORTWYN_PIPELINE_STATUS", "1".to_owned()));
    }
    for (key, value) in values {
        let _ = writeln!(out, "{id} {key}={value}");
    }
}

/// One `<app ID> <KEY>=<value>` line per choice; `default` lines apply to apps
/// without saved settings, and an app's own lines replace them.
fn linux_title_compilation(
    defaults: &portwyn_core::CompilationDefaults,
    titles: &BTreeMap<String, TitleRoute>,
    frame_rate_limit_hz: u16,
) -> String {
    // Native Steam tools run inside containers with only a shell guaranteed.
    // Carry the same display limit as the JSON consumed by proton-run.
    let mut out = format!("default PORTWYN_FRAME_RATE_LIMIT={frame_rate_limit_hz}\n");
    let off = portwyn_core::BackgroundShaderMode::Off;
    compilation_lines(
        &mut out,
        "default",
        defaults.faster_shader_preparation,
        off,
        defaults.cold_draws,
    );
    if defaults.warframe_skip_occlusion && !titles.contains_key("230410") {
        let cold = portwyn_core::ColdDrawPolicy {
            skip_occlusion: true,
            ..defaults.cold_draws
        };
        compilation_lines(
            &mut out,
            "230410",
            defaults.faster_shader_preparation,
            off,
            cold,
        );
    }
    for (id, route) in titles {
        if let TitleRoute::Profiles {
            cold_draws,
            background_shader_mode,
            faster_shader_preparation,
            ..
        } = route
            && id.bytes().all(|c| c.is_ascii_digit())
        {
            compilation_lines(
                &mut out,
                id,
                *faster_shader_preparation,
                *background_shader_mode,
                *cold_draws,
            );
        }
    }
    out
}

fn policy_matches(path: &Path, source: &[u8], mode: u32) -> std::io::Result<bool> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.mode() & 0o7777 != mode
        || metadata.nlink() != 1
        || metadata.len() != source.len() as u64
    {
        return Ok(false);
    }
    let mut old = Vec::with_capacity(source.len());
    file.take(metadata.len() + 1).read_to_end(&mut old)?;
    Ok(old == source)
}

pub(crate) fn publish_file(dir: &Path, name: &str, source: &[u8], mode: u32) -> Result<()> {
    let destination = dir.join(name);
    if policy_matches(&destination, source, mode).unwrap_or(false) {
        return Ok(());
    }
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(source)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&destination)
        .map_err(|error| error.error)?;
    Ok(())
}

fn publish_linux_title_compilation(dir: &Path, snapshot: &Snapshot) -> Result<()> {
    let source = linux_title_compilation(
        &snapshot.compilation_defaults,
        &snapshot.titles,
        snapshot.frame_rate_limit_hz,
    );
    publish_file(dir, LINUX_TITLE_COMPILATION_FILE, source.as_bytes(), 0o644)
}

#[must_use]
pub fn valid_executable_id(id: &str) -> bool {
    portwyn_core::title_id::valid_executable_id(id)
}

/// Publish global routes plus all saved Steam overrides as one complete file.
/// Invalid title records reject that title's launch, never select another route.
///
/// # Errors
/// Returns an error on invalid global preferences or snapshot I/O failure.
pub fn publish(
    data_root: &Path,
    disk: &Path,
    catalogue: &GraphicsCatalogue,
) -> Result<crate::vm_service::LiveRoutes> {
    publish_with_capabilities(data_root, disk, catalogue, None).map(|(delivery, _)| delivery)
}

/// Also returns which saved routes wait for a restart.
///
/// # Errors
/// Returns a preference or publication error. Capabilities come from this session.
pub fn publish_with_capabilities(
    data_root: &Path,
    disk: &Path,
    catalogue: &GraphicsCatalogue,
    capabilities: Option<&portwyn_core::RuntimeCapabilities>,
) -> Result<(crate::vm_service::LiveRoutes, Waiting)> {
    publish_snapshot(data_root, disk, catalogue, capabilities, None)
}

pub(crate) fn publish_for_boot(
    data_root: &Path,
    disk: &Path,
    catalogue: &GraphicsCatalogue,
    transports: &mut BTreeSet<String>,
) -> Result<()> {
    publish_snapshot(data_root, disk, catalogue, None, Some(transports))?;
    Ok(())
}

/// The transports advertised at boot. Older sessions have no saved inventory.
#[must_use]
pub fn running_transports(disk: &Path) -> Option<BTreeSet<String>> {
    let source =
        fs::read(crate::vm_service::guest_settings_dir(disk).join(TITLE_ROUTES_FILE)).ok()?;
    let mut value: serde_json::Value = serde_json::from_slice(&source).ok()?;
    serde_json::from_value(value.get_mut("boot_transports")?.take()).ok()
}

#[allow(clippy::too_many_lines)] // Validate and publish one graphics policy generation.
fn publish_snapshot(
    data_root: &Path,
    disk: &Path,
    catalogue: &GraphicsCatalogue,
    capabilities: Option<&portwyn_core::RuntimeCapabilities>,
    boot_transports: Option<&mut BTreeSet<String>>,
) -> Result<(crate::vm_service::LiveRoutes, Waiting)> {
    use crate::vm_service::{GRAPHICS_ROUTES_FILE, LiveRoutes, guest_settings_dir};
    crate::cold_compilation::publish(data_root, disk)?;
    let store = PreferencesStore::new(data_root.to_owned())?;
    let app = store.load_app()?;
    let dir = guest_settings_dir(disk);
    let everything = || Waiting {
        global: true,
        ..Waiting::default()
    };
    let Ok(current) = fs::read_to_string(dir.join(GRAPHICS_ROUTES_FILE)) else {
        return Ok((LiveRoutes::NeedsRestart, everything()));
    };
    if !current
        .lines()
        .any(|line| line == format!("# desktop={:?}", app.graphics.desktop))
    {
        return Ok((LiveRoutes::NeedsRestart, everything()));
    }
    let lane = current
        .lines()
        .find_map(|line| line.strip_prefix("# lane="))
        .context("running routes have no Vulkan lane")?;
    let resolved = resolve_graphics_preferences(catalogue, &app, None)?;
    let stack = catalogue
        .stacks
        .iter()
        .find(|stack| stack.id == resolved.stack)
        .context("unknown global graphics stack")?;
    portwyn_core::resolve_session_host_vulkan_lane(catalogue, &app, stack)?;
    crate::vm_service::validate_desktop_stack(&app, stack, catalogue)?;
    let destination = dir.join(TITLE_ROUTES_FILE);
    let current_snapshot = match fs::read(&destination) {
        Ok(raw) => Some(raw),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let current_metadata: Option<serde_json::Value> = current_snapshot
        .as_ref()
        .and_then(|raw| serde_json::from_slice(raw).ok());
    let generation = current_metadata
        .as_ref()
        .and_then(|value| value["generation"].as_u64())
        .unwrap_or(0);
    // Carry explicit defaults as well as overrides: a live change to actual/off
    // must clear a spoof inherited from the boot environment.
    let mut compatibility_options = BTreeMap::from([
        (
            "reported-gpu".to_owned(),
            GraphicsOptionValue::Choice("actual".into()),
        ),
        (
            "d3d12-shader-model-66".to_owned(),
            GraphicsOptionValue::Boolean(false),
        ),
        (
            "d3d12-claimed-feature-level".to_owned(),
            GraphicsOptionValue::Choice("actual".into()),
        ),
    ]);
    let frame_rate_limit_automatic = follows_display(&resolved.option_values);
    let frame_rate_limit_hz =
        frame_rate_limit_hz(&resolved.option_values, app.display.refresh_hz());
    let base = generation_base(&resolved.option_values, app.display.refresh_hz())
        .filter(|_| frame_generation_available());
    compatibility_options.extend(resolved.option_values.into_iter().filter(|(id, _)| {
        matches!(
            id.as_str(),
            "reported-gpu" | "d3d12-shader-model-66" | "d3d12-claimed-feature-level"
        )
    }));
    // Recommendations and warnings must describe the same history, even
    // when another session finishes during publication.
    let sessions = crate::telemetry_store::TelemetryStore::open(data_root)
        .and_then(|store| store.sessions())
        .unwrap_or_else(|error| {
            eprintln!("PORTWYN_HISTORY_IGNORED:{error:#}");
            Vec::new()
        });
    let recommendations =
        crate::title_recommendations::all(data_root, catalogue, capabilities, &app, &sessions)?;
    // Never request a smaller scanout with a driver override that bypasses the filter.
    let render = render_settings(&store, upscaling_available())?;
    let mut snapshot = Snapshot {
        schema_version: 3,
        generation,
        lane: lane.to_owned(),
        boot_transports: current_metadata
            .as_ref()
            .and_then(|value| value.get("boot_transports").cloned())
            .and_then(|value| serde_json::from_value(value).ok()),
        compilation_defaults: catalogue.compilation_defaults.clone(),
        profiles: profiles(catalogue, &app, lane),
        route_states: crate::vm_service::api_route_states(catalogue, &app, lane),
        compatibility_options,
        frame_rate_limit_hz,
        frame_rate_limit_automatic,
        presentation_defaults: catalogue.presentation_defaults.clone(),
        presentation_apps: catalogue.presentation_apps.clone(),
        titles: title_overrides(
            &recommendations,
            &store,
            catalogue,
            &app,
            lane,
            capabilities,
        )?,
        failed_routes: crate::game_settings::failed_routes_in(&sessions, catalogue),
        retina_full_apps: render.full,
        direct_scanout_apps: crate::direct_scanout::titles(data_root)
            .iter()
            .filter_map(|title| snapshot_key(title))
            .collect(),
        upscaling_apps: render.upscaling,
        frame_generation_apps: render
            .generation
            .into_iter()
            .filter_map(|id| base.map(|fps| (id, fps)))
            .collect(),
    };
    let mut waiting = Waiting::default();
    if let Some(transports) = boot_transports {
        transports.extend(snapshot.selected_transports(catalogue, app.graphics.desktop));
        let queued = crate::game_settings::queued_profiles(&dir)?;
        transports.extend(
            catalogue
                .stacks
                .iter()
                .filter(|stack| {
                    stack.launchable
                        && queued.contains(&stack.graphics_profile)
                        && crate::vm_service::desktop_route_compatible(app.graphics.desktop, stack)
                })
                .map(|stack| stack.transport.clone()),
        );
        snapshot.boot_transports = Some(transports.clone());
    } else if let Some(published) = &current_metadata {
        waiting = snapshot.hold_back(catalogue, app.graphics.desktop, published)?;
    }
    let delivered = |delivery| {
        if waiting.global {
            LiveRoutes::NeedsRestart
        } else {
            delivery
        }
    };
    apply_title_presentation(&store, &mut snapshot)?;
    publish_linux_title_compilation(&dir, &snapshot)?;
    if current_snapshot
        .as_ref()
        .is_some_and(|old| serde_json::to_vec_pretty(&snapshot).is_ok_and(|source| *old == source))
    {
        return Ok((delivered(LiveRoutes::Unchanged), waiting));
    }
    snapshot.generation = generation
        .checked_add(1)
        .context("graphics policy generation exhausted")?;
    let source = serde_json::to_vec_pretty(&snapshot)?;
    // All validation and fallible preparation precede the single publication.
    let directory = fs::File::open(&dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(&dir)?;
    temporary.write_all(&source)?;
    temporary
        .as_file()
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&destination)
        .map_err(|error| error.error)?;
    if let Err(error) = directory.sync_all() {
        // Rename already delivered the complete generation. Do not report that
        // the running guest retained the old one after a durability warning.
        eprintln!("graphics policy published, but directory sync failed: {error}");
    }
    Ok((delivered(LiveRoutes::Applied), waiting))
}

/// Publish a Library edit and surface that selected title's rejection to Cocoa.
///
/// # Errors
/// Returns the rejected title's reason or a snapshot publication error.
pub fn publish_selected(
    data_root: &Path,
    disk: &Path,
    title_id: &str,
    catalogue: &GraphicsCatalogue,
) -> Result<crate::vm_service::LiveRoutes> {
    publish_selected_with_capabilities(data_root, disk, title_id, catalogue, None)
        .map(|(delivery, _)| delivery)
}

/// The delivery is this title's: another choice that waits doesn't hold it.
///
/// # Errors
/// Returns a malformed title policy or share publication failure.
pub fn publish_selected_with_capabilities(
    data_root: &Path,
    disk: &Path,
    title_id: &str,
    catalogue: &GraphicsCatalogue,
    capabilities: Option<&portwyn_core::RuntimeCapabilities>,
) -> Result<(crate::vm_service::LiveRoutes, Waiting)> {
    let app_id = snapshot_key(title_id).context("Route delivery requires a recognized title ID")?;
    let (mut delivery, waiting) = publish_snapshot(data_root, disk, catalogue, capabilities, None)?;
    if waiting.includes(title_id) {
        delivery = crate::vm_service::LiveRoutes::NeedsRestart;
    } else if delivery == crate::vm_service::LiveRoutes::NeedsRestart {
        delivery = crate::vm_service::LiveRoutes::Applied;
    }
    if delivery != crate::vm_service::LiveRoutes::NeedsRestart {
        let snapshot: serde_json::Value = serde_json::from_slice(&fs::read(
            crate::vm_service::guest_settings_dir(disk).join(TITLE_ROUTES_FILE),
        )?)?;
        if let Some(error) = snapshot["titles"][&app_id]["error"].as_str() {
            eprintln!("Game settings refused: {error}");
            bail!(crate::player_message::tell(
                "This app can’t start with its settings. Change them, or choose Reset to Defaults."
            ));
        }
    }
    Ok((delivery, waiting))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm_service::{GRAPHICS_ROUTES_FILE, LiveRoutes, guest_settings_dir};
    use portwyn_core::{DesktopProfile, TitleGraphicsOverrides, TitlePreferences};

    fn catalogue() -> GraphicsCatalogue {
        GraphicsCatalogue::from_toml(include_str!(
            "../../../config/graphics-catalogue-product.toml"
        ))
        .unwrap()
    }

    fn publish(root: &Path, disk: &Path) -> Result<LiveRoutes> {
        super::publish(root, disk, &catalogue())
    }

    fn publish_with_capabilities(
        root: &Path,
        disk: &Path,
        caps: Option<&portwyn_core::RuntimeCapabilities>,
    ) -> Result<LiveRoutes> {
        super::publish_with_capabilities(root, disk, &catalogue(), caps)
            .map(|(delivery, _)| delivery)
    }

    fn publish_selected(root: &Path, disk: &Path, title: &str) -> Result<LiveRoutes> {
        super::publish_selected(root, disk, title, &catalogue())
    }

    #[test]
    fn title_present_wait_and_trace_override_the_catalogue_policy() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        store.save_app(&app).unwrap();
        let disk = root.path().join("disk.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop),
        )
        .unwrap();
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-230410".into(),
                graphics: TitleGraphicsOverrides {
                    present_wait: Some(true),
                    present_trace: true,
                    ..TitleGraphicsOverrides::default()
                },
            })
            .unwrap();
        publish(root.path(), &disk).unwrap();
        let routes: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        let policy = &routes["presentation_apps"]["230410"];
        assert_eq!(policy["present_wait"], true);
        assert_eq!(policy["present_trace"], true);
        assert_eq!(
            policy["d3d12_overlap"],
            routes["presentation_defaults"]["d3d12_overlap"]
        );
        assert!(
            routes["presentation_defaults"]
                .get("present_trace")
                .is_none()
        );
    }

    #[test]
    fn a_damaged_state_file_never_stops_a_start() {
        let catalogue_path = crate::settings_model::default_catalogue_path().unwrap();
        for name in [
            "direct-full-screen.json",
            "preferences.toml",
            "display-refresh.toml",
            "detailed-app-logs.json",
            "telemetry-consent.json",
            "titles/steam-230410/preferences.toml",
            "titles/steam-480/preferences.toml",
            "Sessions/0123456789abcdef0123456789abcdef.json",
            "Sessions",
            "machines/default/storage-policy.json",
            "machines/default/guest-settings/graphics-title-routes.json",
            "cache/community.json",
        ] {
            for damage in [&b"{"[..], b"", b"3", b"\xff\xfe", b"[]"] {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().canonicalize().unwrap();
                let disks = crate::disk_store::DiskStore::new(root.clone()).unwrap();
                let disk = disks.default_disk_path();
                let share = guest_settings_dir(&disk);
                fs::create_dir_all(&share).unwrap();
                let file = root.join(name);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, damage).unwrap();
                let context = format!("{name}: {}", String::from_utf8_lossy(damage));

                let mut model =
                    crate::settings_model::SettingsModel::open(root.clone(), &catalogue_path)
                        .unwrap_or_else(|error| panic!("{context}: {error:#}"));
                model.end_game_logs(1).expect(&context);
                assert_eq!(
                    crate::telemetry_store::TelemetryStore::open(&root)
                        .unwrap()
                        .consent()
                        .expect(&context)
                        .choice,
                    crate::telemetry::ConsentChoice::Undecided,
                    "{context}"
                );
                assert!(
                    !crate::machine_storage::keeps_update_backup(&disks).expect(&context),
                    "{context}"
                );
                fs::write(
                    share.join(GRAPHICS_ROUTES_FILE),
                    format!(
                        "# desktop={:?}\n# lane=kosmickrisp\n",
                        model.preferences().graphics.desktop
                    ),
                )
                .unwrap();
                super::publish_for_boot(&root, &disk, &catalogue(), &mut BTreeSet::new())
                    .unwrap_or_else(|error| panic!("{context}: {error:#}"));
                let routes: serde_json::Value =
                    serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap())
                        .unwrap();
                assert!(routes["profiles"].is_object(), "{context}");
            }
        }
    }

    #[test]
    fn a_game_saved_on_angle_follows_the_app() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        fs::write(
            store.app_preferences_path(),
            "schema_version = 2\n[graphics]\ndesktop = 'virgl-angle'\n\
             [graphics.api_stacks]\nopen-gl = 'wined3d-gl'\n",
        )
        .unwrap();
        for (title, stacks) in [
            ("steam-10", "open-gl = 'wined3d-gl'"),
            (
                "steam-20",
                "open-gl = 'wined3d-gl'\nd3d9 = 'dxvk-kosmickrisp'",
            ),
        ] {
            let path = store.title_preferences_path(title).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                path,
                format!(
                    "schema_version = 1\ntitle_id = '{title}'\n[graphics.api_stacks]\n{stacks}\n"
                ),
            )
            .unwrap();
        }
        let disk = root.path().join("disk.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            "# desktop=ZinkVenusKosmickrisp\n# lane=kosmickrisp\n",
        )
        .unwrap();
        publish(root.path(), &disk).unwrap();
        let routes: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert!(!routes.to_string().contains("wined3d-gl"), "{routes:#}");
        assert!(routes["titles"].get("10").is_none(), "{routes:#}");
        let profiles = &routes["titles"]["20"]["profiles"];
        assert_eq!(profiles["PORTWYN_API_D3D9_PROFILE"], "dxvk-kosmickrisp");
        assert_eq!(
            profiles["PORTWYN_API_OPENGL_PROFILE"],
            "wined3d-zink-kosmickrisp"
        );
    }

    #[test]
    fn failed_shaders_are_checked_whenever_preparation_can_fail_late() {
        use portwyn_core::{BackgroundShaderMode, ColdDrawMode, ColdDrawPolicy};
        for (faster, mode, checked) in [
            (true, ColdDrawMode::Off, true),
            (false, ColdDrawMode::SkipUntilReady, true),
            (false, ColdDrawMode::Off, false),
        ] {
            let mut out = String::new();
            let cold = ColdDrawPolicy {
                mode,
                ..ColdDrawPolicy::default()
            };
            compilation_lines(&mut out, "480", faster, BackgroundShaderMode::Off, cold);
            assert_eq!(out.contains("480 VN_PORTWYN_PIPELINE_STATUS=1\n"), checked);
        }
    }

    #[test]
    fn lnii_full_retina_default_and_explicit_overrides_reach_all_launch_paths() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        store.save_app(&app).unwrap();
        let disk = root.path().join("disk.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop),
        )
        .unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap()
        };
        let target = "steam-1443440";
        // Boot publication and Library launch/edit publication use the same
        // title-specific default, even with no per-game preference directory.
        publish(root.path(), &disk).unwrap();
        assert_eq!(read()["retina_full_apps"], serde_json::json!(["1443440"]));
        for title in ["steam-1443441", "gog-1443440", "steam-480"] {
            let saved = TitlePreferences {
                schema_version: 1,
                title_id: title.into(),
                graphics: TitleGraphicsOverrides::default(),
            };
            store.save_title(&saved).unwrap();
            assert_eq!(default_retina_resolution(title), RetinaResolution::Standard);
        }
        publish_selected(root.path(), &disk, target).unwrap();
        assert_eq!(read()["retina_full_apps"], serde_json::json!(["1443440"]));
        assert!(read()["titles"].get("1443440").is_none());
        for choice in [
            Some(RetinaResolution::Standard),
            Some(RetinaResolution::Full),
            None,
        ] {
            let saved = TitlePreferences {
                schema_version: 1,
                title_id: target.into(),
                graphics: TitleGraphicsOverrides {
                    retina_resolution: choice,
                    ..TitleGraphicsOverrides::default()
                },
            };
            store.save_title(&saved).unwrap();
            assert_eq!(
                store
                    .load_title(target)
                    .unwrap()
                    .unwrap()
                    .graphics
                    .retina_resolution,
                choice
            );
            publish_selected(root.path(), &disk, target).unwrap();
            let after = read();
            if choice == Some(RetinaResolution::Standard) {
                assert!(after.get("retina_full_apps").is_none());
            } else {
                assert_eq!(after["retina_full_apps"], serde_json::json!(["1443440"]));
            }
            publish(root.path(), &disk).unwrap();
            assert_eq!(read()["retina_full_apps"], after["retina_full_apps"]);
        }
        store.remove_title(target).unwrap();
        publish_selected(root.path(), &disk, target).unwrap();
        assert_eq!(read()["retina_full_apps"], serde_json::json!(["1443440"]));
    }

    #[test]
    fn full_retina_resolution_travels_apart_from_the_route() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.display.fixed_refresh_hz = Some(120);
        store.save_app(&app).unwrap();
        let disk = root.path().join("disk.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop),
        )
        .unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap()
        };
        let executable = format!("exe-{}", "a".repeat(64));
        for (title, value) in [
            ("steam-7654321", portwyn_core::RetinaResolution::Full),
            (executable.as_str(), portwyn_core::RetinaResolution::Full),
            ("steam-480", portwyn_core::RetinaResolution::Standard),
        ] {
            store
                .save_title(&TitlePreferences {
                    schema_version: 1,
                    title_id: title.into(),
                    graphics: TitleGraphicsOverrides {
                        retina_resolution: Some(value),
                        frame_generation: title == "steam-480",
                        upscaling: if title == "steam-480" {
                            portwyn_core::Upscaling::Balanced
                        } else {
                            portwyn_core::Upscaling::Off
                        },
                        ..TitleGraphicsOverrides::default()
                    },
                })
                .unwrap();
        }
        publish(root.path(), &disk).unwrap();
        let routes = read();
        assert_eq!(
            routes["retina_full_apps"],
            serde_json::json!(["1443440", "7654321", executable])
        );
        // A size choice alone isn't a route choice.
        assert!(routes["titles"].get("7654321").is_none());
        assert!(render_settings(&store, false).unwrap().upscaling.is_empty());
        assert_eq!(
            render_settings(&store, true).unwrap().generation,
            BTreeSet::from(["480".to_owned()])
        );
        assert_eq!(
            routes["frame_generation_apps"],
            serde_json::json!({"480": 40})
        );
        assert_eq!(
            routes["upscaling_apps"],
            serde_json::json!({"480": "balanced"})
        );
        assert_eq!(
            render_settings(&store, true).unwrap().upscaling,
            BTreeMap::from([("480".to_owned(), portwyn_core::Upscaling::Balanced)])
        );
        assert!(routes["titles"].get("480").is_none());
        assert!(routes.get("direct_scanout_apps").is_none());
        crate::direct_scanout::set(root.path(), "steam-480", true).unwrap();
        publish(root.path(), &disk).unwrap();
        assert_eq!(read()["direct_scanout_apps"], serde_json::json!(["480"]));
        crate::direct_scanout::set(root.path(), "steam-480", false).unwrap();
        store.remove_title("steam-7654321").unwrap();
        store.remove_title(&executable).unwrap();
        store.remove_title("steam-480").unwrap();
        publish(root.path(), &disk).unwrap();
        let cleared = read();
        assert_eq!(cleared["retina_full_apps"], serde_json::json!(["1443440"]));
        for key in [
            "direct_scanout_apps",
            "upscaling_apps",
            "frame_generation_apps",
        ] {
            assert!(cleared.get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn publication_keeps_selected_catalogue_presentation_policy_on_every_path() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        store.save_app(&app).unwrap();
        let disk = root.path().join("disk.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop),
        )
        .unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap()
        };
        let mut selected = catalogue();
        selected.presentation_defaults.d3d12_overlap = false;
        let mut title = selected.presentation_defaults.clone();
        title.d3d12_overlap = true;
        selected.presentation_apps.insert("2231770".into(), title);
        super::publish(root.path(), &disk, &selected).unwrap();
        assert_eq!(read()["presentation_defaults"]["d3d12_overlap"], false);
        assert_eq!(
            read()["presentation_apps"]["2231770"]["d3d12_overlap"],
            true
        );
        selected.presentation_defaults.d3d12_overlap = true;
        selected
            .presentation_apps
            .get_mut("2231770")
            .unwrap()
            .d3d12_overlap = false;
        super::publish_with_capabilities(root.path(), &disk, &selected, None).unwrap();
        assert_eq!(read()["presentation_defaults"]["d3d12_overlap"], true);
        assert_eq!(
            read()["presentation_apps"]["2231770"]["d3d12_overlap"],
            false
        );
        let generation = read()["generation"].clone();
        assert_eq!(
            super::publish_selected_with_capabilities(
                root.path(),
                &disk,
                "steam-2231770",
                &selected,
                None
            )
            .unwrap()
            .0,
            LiveRoutes::Unchanged
        );
        assert_eq!(read()["generation"], generation);
        assert_eq!(
            read()["presentation_apps"]["2231770"]["d3d12_overlap"],
            false
        );
    }

    #[test]
    fn unavailable_title_route_keeps_the_choice_for_the_launch_question() {
        use portwyn_core::{GraphicsApiFamily, RuntimeCapabilities};
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        store.save_app(&app).unwrap();
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-480".into(),
                graphics: TitleGraphicsOverrides {
                    api_stacks: BTreeMap::from([(GraphicsApiFamily::D3d11, "dxmt".into())]),
                    ..Default::default()
                },
            })
            .unwrap();
        let disk = root.path().join("disk.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop),
        )
        .unwrap();
        let caps =
            RuntimeCapabilities::from_toml(include_str!("../../../examples/capabilities.toml"))
                .unwrap()
                .selection_projection();
        publish_with_capabilities(root.path(), &disk, Some(&caps)).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(
            snapshot["titles"]["480"]["profiles"]["PORTWYN_API_D3D11_PROFILE"],
            ""
        );
        assert_eq!(
            snapshot["titles"]["480"]["route_states"]["PORTWYN_API_D3D11_PROFILE"]["requested"],
            "dxmt"
        );
        assert_eq!(
            store
                .load_title("steam-480")
                .unwrap()
                .unwrap()
                .graphics
                .api_stacks[&GraphicsApiFamily::D3d11],
            "dxmt"
        );
    }

    #[test]
    fn steam_snapshot_applies_override_and_live_revert_without_changing_global_routes() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.graphics.api_stacks.insert(
            portwyn_core::GraphicsApiFamily::D3d11,
            "dxvk-moltenvk".into(),
        );
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4"); // Never opened or mounted.
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        let global = format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop);
        fs::write(share.join(GRAPHICS_ROUTES_FILE), &global).unwrap();
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-12210".into(),
                graphics: TitleGraphicsOverrides {
                    stack: Some("dxvk-kosmickrisp".into()),
                    ..TitleGraphicsOverrides::default()
                },
            })
            .unwrap();
        assert_eq!(publish(root.path(), &disk).unwrap(), LiveRoutes::Applied);
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(
            snapshot["titles"]["12210"]["profiles"]["PORTWYN_API_D3D11_PROFILE"],
            "dxvk-kosmickrisp"
        );
        assert_eq!(
            snapshot["profiles"]["PORTWYN_API_D3D11_PROFILE"],
            "dxvk-moltenvk"
        );
        assert_eq!(snapshot["schema_version"], 3);
        assert_eq!(snapshot["generation"], 1);
        assert_eq!(snapshot["lane"], "kosmickrisp");
        assert_eq!(
            snapshot["route_states"]["PORTWYN_API_D3D11_PROFILE"]["state"],
            "selected"
        );
        // Older preferences inherited D3D8-10 from D3D11.
        for api in ["D3D8", "D3D9", "D3D10"] {
            let key = format!("PORTWYN_API_{api}_PROFILE");
            assert_eq!(snapshot["profiles"][&key], "dxvk-moltenvk");
            assert_eq!(snapshot["route_states"][&key]["state"], "inherited");
        }
        assert_eq!(
            snapshot["route_states"]["PORTWYN_API_OPENGL_PROFILE"]["state"],
            "inherited"
        );
        assert_eq!(publish(root.path(), &disk).unwrap(), LiveRoutes::Unchanged);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            global
        );
        store.remove_title("steam-12210").unwrap();
        publish(root.path(), &disk).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(
            snapshot["titles"]["12210"]["profiles"]["PORTWYN_API_D3D9_PROFILE"],
            "dxvk-kosmickrisp"
        );
        assert_eq!(snapshot["generation"], 2);
        let mut changed = app;
        changed.graphics.desktop = DesktopProfile::VirglCgl;
        store.save_app(&changed).unwrap();
        assert_eq!(
            publish(root.path(), &disk).unwrap(),
            LiveRoutes::NeedsRestart
        );
    }

    #[test]
    fn linux_title_compilation_matches_what_proton_launches_receive() {
        use portwyn_core::{BackgroundShaderMode, ColdDrawMode, ColdDrawPolicy};
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        let global = format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop);
        fs::write(share.join(GRAPHICS_ROUTES_FILE), &global).unwrap();
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-440".into(),
                graphics: TitleGraphicsOverrides {
                    faster_shader_preparation: Some(false),
                    background_shader_mode: Some(BackgroundShaderMode::Auto),
                    cold_draws: Some(ColdDrawPolicy {
                        mode: ColdDrawMode::Bounded,
                        wait_ms: 20,
                        repeated_targets_only: true,
                        skip_occlusion: false,
                    }),
                    ..TitleGraphicsOverrides::default()
                },
            })
            .unwrap();
        publish(root.path(), &disk).unwrap();
        let flat = fs::read_to_string(share.join(LINUX_TITLE_COMPILATION_FILE)).unwrap();
        assert!(flat.contains(&format!(
            "default PORTWYN_FRAME_RATE_LIMIT={}\n",
            app.display.refresh_hz()
        )));
        let routes =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../guest/runtime/portwyn-title-routes");
        for id in ["440", "380840", "230410"] {
            let mut expected = BTreeMap::new();
            for owner in ["default", id] {
                for line in flat.lines() {
                    let (line_id, assignment) = line.split_once(' ').unwrap();
                    if line_id == owner {
                        let (key, value) = assignment.split_once('=').unwrap();
                        expected.insert(key.to_owned(), value.to_owned());
                    }
                }
            }
            let output = std::process::Command::new("python3")
                .arg("-I")
                .arg(&routes)
                .arg(share.join(TITLE_ROUTES_FILE))
                .arg(id)
                .env("HOME", root.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let mut actual = BTreeMap::new();
            for line in String::from_utf8(output.stdout).unwrap().lines() {
                let (key, value) = line
                    .strip_prefix("export ")
                    .unwrap_or(line)
                    .split_once('=')
                    .unwrap();
                if expected.contains_key(key) {
                    actual.insert(key.to_owned(), value.trim_matches('\'').to_owned());
                }
            }
            assert_eq!(actual, expected, "app {id}");
        }
        assert!(flat.contains("440 PORTWYN_COLD_DRAW_MODE=bounded\n"));
        assert!(flat.contains("default PORTWYN_COLD_DRAW_MODE=skip-until-ready\n"));
        app.graphics.option_values.insert(
            "frame-rate-limit".to_owned(),
            GraphicsOptionValue::Choice("unlimited".to_owned()),
        );
        store.save_app(&app).unwrap();
        publish(root.path(), &disk).unwrap();
        let flat = fs::read_to_string(share.join(LINUX_TITLE_COMPILATION_FILE)).unwrap();
        assert!(flat.contains("default PORTWYN_FRAME_RATE_LIMIT=0\n"));
    }

    #[test]
    fn steam_title_compatibility_options_do_not_require_a_stack_or_change_session_defaults() {
        use portwyn_core::{GraphicsApiFamily, GraphicsOptionValue};

        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxvk-moltenvk".into());
        app.graphics.option_values.insert(
            "reported-gpu".into(),
            GraphicsOptionValue::Choice("amd-rx-6800".into()),
        );
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        let global = format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop);
        fs::write(share.join(GRAPHICS_ROUTES_FILE), &global).unwrap();
        let mut title = TitlePreferences {
            schema_version: 1,
            title_id: "steam-7".into(),
            graphics: TitleGraphicsOverrides {
                keep_full_speed_in_background: false,
                stack: None,
                cold_draws: None,
                background_shaders: false,
                background_shader_mode: None,
                compute_at_load: None,
                faster_shader_preparation: None,
                api_stacks: BTreeMap::new(),
                acknowledged_routes: BTreeMap::new(),
                present_wait: None,
                present_trace: false,
                retina_resolution: None,
                upscaling: portwyn_core::Upscaling::Off,
                frame_generation: false,
                option_values: BTreeMap::from([
                    (
                        "reported-gpu".into(),
                        GraphicsOptionValue::Choice("actual".into()),
                    ),
                    (
                        "d3d12-shader-model-66".into(),
                        GraphicsOptionValue::Boolean(false),
                    ),
                    (
                        "d3d12-claimed-feature-level".into(),
                        GraphicsOptionValue::Choice("12_1".into()),
                    ),
                ]),
            },
        };
        store.save_title(&title).unwrap();
        publish_selected(root.path(), &disk, "steam-7").unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(snapshot["schema_version"], 3);
        assert_eq!(
            snapshot["compatibility_options"]["reported-gpu"],
            "amd-rx-6800"
        );
        assert_eq!(
            snapshot["compatibility_options"]["d3d12-shader-model-66"],
            false
        );
        assert_eq!(
            snapshot["compatibility_options"]["d3d12-claimed-feature-level"],
            "actual"
        );
        let selected = &snapshot["titles"]["7"];
        assert_eq!(selected["profiles"], snapshot["profiles"]);
        assert_eq!(selected["compatibility_options"]["reported-gpu"], "actual");
        assert_eq!(
            selected["compatibility_options"]["d3d12-shader-model-66"],
            false
        );
        assert_eq!(
            selected["compatibility_options"]["d3d12-claimed-feature-level"],
            "12_1"
        );
        assert_eq!(store.load_app().unwrap(), app);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            global
        );

        // Per-title process options cannot smuggle a session renderer setting
        // through this launch-only delivery path.
        title.title_id = "steam-8".into();
        title
            .graphics
            .option_values
            .insert("drawable-count".into(), GraphicsOptionValue::Integer(3));
        store.save_title(&title).unwrap();
        assert!(publish_selected(root.path(), &disk, "steam-8").is_err());
        store.remove_title("steam-7").unwrap();
        publish(root.path(), &disk).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(snapshot["schema_version"], 3);
        assert!(snapshot["titles"]["7"].is_null());
        assert!(snapshot["titles"]["8"]["error"].is_string());
    }

    #[test]
    fn invalid_or_failed_policy_preparation_keeps_the_complete_published_generation() {
        use portwyn_core::GraphicsApiFamily;

        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxvk-moltenvk".into());
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4");
        assert_eq!(
            publish(root.path(), &disk).unwrap(),
            LiveRoutes::NeedsRestart
        );
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        let boot = format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop);
        fs::write(share.join(GRAPHICS_ROUTES_FILE), &boot).unwrap();
        publish(root.path(), &disk).unwrap();
        let destination = share.join(TITLE_ROUTES_FILE);
        let previous = fs::read(&destination).unwrap();

        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::OpenGl, "virgl-cgl".into());
        store.save_app(&app).unwrap();
        assert!(publish(root.path(), &disk).is_err());
        assert_eq!(fs::read(&destination).unwrap(), previous);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            boot
        );

        app.graphics.api_stacks.remove(&GraphicsApiFamily::OpenGl);
        store.save_app(&app).unwrap();
        // A later title enumeration failure cannot publish globals separately.
        fs::write(store.titles_directory(), "not a directory").unwrap();
        assert!(publish(root.path(), &disk).is_err());
        assert_eq!(fs::read(&destination).unwrap(), previous);
        fs::remove_file(store.titles_directory()).unwrap();

        let mut exhausted: serde_json::Value = serde_json::from_slice(&previous).unwrap();
        exhausted["generation"] = u64::MAX.into();
        let exhausted = serde_json::to_vec_pretty(&exhausted).unwrap();
        fs::write(&destination, &exhausted).unwrap();
        app.graphics
            .api_stacks
            .insert(GraphicsApiFamily::D3d11, "dxvk-kosmickrisp".into());
        store.save_app(&app).unwrap();
        assert!(publish(root.path(), &disk).is_err());
        assert_eq!(fs::read(&destination).unwrap(), exhausted);
        assert_eq!(
            fs::read_to_string(share.join(GRAPHICS_ROUTES_FILE)).unwrap(),
            boot
        );
    }

    #[test]
    fn malformed_title_is_a_rejection_record_and_cannot_replace_another_titles_route() {
        let root = tempfile::tempdir().unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        store.save_app(&app).unwrap();
        let disk = root.path().join("machine.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            format!("# desktop={:?}\n# lane=kosmickrisp\n", app.graphics.desktop),
        )
        .unwrap();
        for name in [
            "steam-7",
            "steam-0007",
            "steam-0",
            "steam-4294967296",
            "portable-title",
        ] {
            let dir = root.path().join("games").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("preferences.toml"), "bad syntax").unwrap();
        }
        publish(root.path(), &disk).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(share.join(TITLE_ROUTES_FILE)).unwrap()).unwrap();
        assert_eq!(
            snapshot["titles"].as_object().unwrap().len(),
            1 + crate::title_recommendations::title_ids(root.path()).len()
        );
        assert!(snapshot["titles"]["7"]["error"].is_string());
        assert!(publish_selected(root.path(), &disk, "steam-7").is_err());
        assert_eq!(
            publish_selected(root.path(), &disk, "steam-8").unwrap(),
            LiveRoutes::Unchanged
        );
    }

    #[test]
    fn generation_uses_tested_display_pairs_and_respects_fixed_caps() {
        let choice = |s: &str| {
            BTreeMap::from([(
                "frame-rate-limit".to_owned(),
                GraphicsOptionValue::Choice(s.to_owned()),
            )])
        };
        for (hz, base) in [(120, 40), (60, 30)] {
            assert_eq!(generation_base(&BTreeMap::new(), hz), Some(base));
            assert_eq!(generation_base(&choice("display"), hz), Some(base));
            assert_eq!(generation_base(&choice("unlimited"), hz), None);
            assert_eq!(generation_base(&choice("fps-30"), hz), Some(30));
        }
        assert_eq!(generation_base(&choice("fps-40"), 120), Some(40));
        assert_eq!(generation_base(&choice("fps-40"), 60), None);
        assert_eq!(generation_base(&choice("fps-60"), 60), None);
        assert_eq!(generation_base(&choice("fps-60"), 120), None);
        assert_eq!(generation_base(&choice("display"), 75), None);
    }

    #[test]
    fn frame_rate_limit_can_be_independent_of_the_display() {
        let mut options = BTreeMap::new();
        assert_eq!(frame_rate_limit_hz(&options, 60), 60);
        assert!(follows_display(&options));
        options.insert(
            "frame-rate-limit".to_owned(),
            GraphicsOptionValue::Choice("display".into()),
        );
        assert_eq!(frame_rate_limit_hz(&options, 120), 120);
        assert!(follows_display(&options));
        options.insert(
            "frame-rate-limit".to_owned(),
            GraphicsOptionValue::Choice("unlimited".into()),
        );
        assert_eq!(frame_rate_limit_hz(&options, 60), 0);
        for fps in [30, 40, 60] {
            options.insert(
                "frame-rate-limit".to_owned(),
                GraphicsOptionValue::Choice(format!("fps-{fps}")),
            );
            assert_eq!(frame_rate_limit_hz(&options, 120), fps);
            assert_eq!(frame_rate_limit_hz(&options, 60), fps);
            assert!(!follows_display(&options));
        }
    }

    #[test]
    fn adding_dxmt_requires_a_restart_and_boot_includes_saved_title_routes() {
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        store.save_app(&app).unwrap();
        let disk = root.path().join("disk.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            "# desktop=ZinkVenusKosmickrisp\n# lane=kosmickrisp\n",
        )
        .unwrap();
        let catalogue = catalogue();
        let mut transports = BTreeSet::from(["venus".into()]);
        publish_for_boot(root.path(), &disk, &catalogue, &mut transports).unwrap();
        assert!(!transports.contains("neptune"));
        let path = share.join(TITLE_ROUTES_FILE);
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();

        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-480".into(),
                graphics: TitleGraphicsOverrides {
                    api_stacks: BTreeMap::from([(
                        portwyn_core::GraphicsApiFamily::D3d11,
                        "dxmt".into(),
                    )]),
                    ..Default::default()
                },
            })
            .unwrap();
        assert_eq!(
            super::publish_selected(root.path(), &disk, "steam-480", &catalogue).unwrap(),
            LiveRoutes::NeedsRestart
        );
        // Other games keep getting their changes, and can start.
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-440".into(),
                graphics: TitleGraphicsOverrides {
                    faster_shader_preparation: Some(false),
                    ..Default::default()
                },
            })
            .unwrap();
        assert_eq!(
            super::publish_selected(root.path(), &disk, "steam-440", &catalogue).unwrap(),
            LiveRoutes::Applied
        );
        let running: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(running["titles"]["440"]["faster_shader_preparation"], false);
        assert_eq!(running["titles"]["480"]["profiles"], original["profiles"]);
        assert_eq!(running["boot_transports"], serde_json::json!(["venus"]));

        publish_for_boot(root.path(), &disk, &catalogue, &mut transports).unwrap();
        assert_eq!(
            transports,
            BTreeSet::from(["neptune".into(), "venus".into()])
        );
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            snapshot["titles"]["480"]["profiles"]["PORTWYN_API_D3D11_PROFILE"],
            "dxmt"
        );
    }

    #[test]
    fn a_waiting_choice_for_all_games_holds_only_the_games_that_follow_it() {
        let d3d11 = portwyn_core::GraphicsApiFamily::D3d11;
        let root = tempfile::tempdir().unwrap();
        let store = PreferencesStore::new(root.path().to_owned()).unwrap();
        let mut app = AppPreferences::default();
        app.graphics.desktop = DesktopProfile::ZinkVenusKosmickrisp;
        app.graphics
            .api_stacks
            .insert(d3d11, "dxvk-kosmickrisp".into());
        store.save_app(&app).unwrap();
        // Direct3D 8 to 10 follow 11, so this game needs its own for each.
        store
            .save_title(&TitlePreferences {
                schema_version: 1,
                title_id: "steam-440".into(),
                graphics: TitleGraphicsOverrides {
                    api_stacks: [
                        portwyn_core::GraphicsApiFamily::D3d8,
                        portwyn_core::GraphicsApiFamily::D3d9,
                        portwyn_core::GraphicsApiFamily::D3d10,
                        d3d11,
                    ]
                    .map(|api| (api, "dxvk-kosmickrisp".into()))
                    .into(),
                    ..Default::default()
                },
            })
            .unwrap();
        let disk = root.path().join("machine.ext4");
        let share = guest_settings_dir(&disk);
        fs::create_dir_all(&share).unwrap();
        fs::write(
            share.join(GRAPHICS_ROUTES_FILE),
            "# desktop=ZinkVenusKosmickrisp\n# lane=kosmickrisp\n",
        )
        .unwrap();
        let catalogue = catalogue();
        let mut transports = BTreeSet::from(["venus".into()]);
        publish_for_boot(root.path(), &disk, &catalogue, &mut transports).unwrap();

        app.graphics.api_stacks.insert(d3d11, "dxmt".into());
        store.save_app(&app).unwrap();
        let (delivery, waiting) =
            super::publish_with_capabilities(root.path(), &disk, &catalogue, None).unwrap();
        assert_eq!(delivery, LiveRoutes::NeedsRestart);
        assert!(waiting.includes("steam-480"));
        assert!(!waiting.includes("steam-440"));
        assert!(!waiting.titles_only());
        assert_ne!(
            publish_selected(root.path(), &disk, "steam-440").unwrap(),
            LiveRoutes::NeedsRestart
        );
        assert_eq!(
            publish_selected(root.path(), &disk, "steam-480").unwrap(),
            LiveRoutes::NeedsRestart
        );

        app.graphics
            .api_stacks
            .insert(d3d11, "dxvk-kosmickrisp".into());
        store.save_app(&app).unwrap();
        let (_, waiting) =
            super::publish_with_capabilities(root.path(), &disk, &catalogue, None).unwrap();
        assert!(!waiting.includes("steam-480"));
        assert!(!waiting.titles_only());

        for (stack, waits) in [("dxmt", true), ("dxvk-kosmickrisp", false)] {
            store
                .save_title(&TitlePreferences {
                    schema_version: 1,
                    title_id: "steam-440".into(),
                    graphics: TitleGraphicsOverrides {
                        api_stacks: [(d3d11, stack.into())].into(),
                        ..Default::default()
                    },
                })
                .unwrap();
            let (delivery, waiting) =
                super::publish_with_capabilities(root.path(), &disk, &catalogue, None).unwrap();
            assert_ne!(delivery, LiveRoutes::NeedsRestart);
            assert_eq!(waiting.includes("steam-440"), waits);
            assert!(!waiting.includes("steam-480"));
            assert_eq!(waiting.titles_only(), waits);
        }
    }
}
