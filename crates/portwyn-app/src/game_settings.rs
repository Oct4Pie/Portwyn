//! Small data-only launch requests on the Settings and Control shares.
//! Guest filenames never become host paths; replies are scoped to a launch nonce.
//!
//! The Control share is guest-writable. Its record directories and files are
//! read with `portwyn_core::beneath`: from the host-owned share root, one
//! no-follow component at a time, each record a regular file read with a
//! hard size limit, and each listing capped before anything is sorted. A
//! malformed record is skipped; it never stops the other records.
use anyhow::{Context, Result, ensure};
use portwyn_core::beneath;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs, io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// Largest observation or route-prompt record the guest may hand the Mac.
const MAX_RECORD_BYTES: u64 = 16 * 1024;
/// Entries read from one record directory before the rest are ignored.
const MAX_RECORD_ENTRIES: usize = 2048;

/// How long an open launch question waits for the player.
const QUESTION_WAIT: Duration = Duration::from_secs(30);
/// The same with only a controller in use: it can't answer the question.
const CONTROLLER_WAIT: Duration = Duration::from_secs(10);
/// A controller used this long ago still counts as in use.
const CONTROLLER_USE: Duration = Duration::from_secs(60);
/// How long Portwyn may take to come forward with one.
const QUESTION_COMING: Duration = Duration::from_secs(2);

/// Where a launch question would open now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuestionPlace {
    /// On a window in front.
    Ready,
    /// Portwyn is in use, but its window isn't in front yet.
    Coming,
    /// Out of the player's sight.
    Away,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuestionStep {
    Show,
    Wait,
    /// The player saw it and didn't choose.
    NoAnswer,
    /// The player can't see it, so the game doesn't wait for it.
    NotShown,
}

/// How long to wait for an answer, from the time since the controller and the
/// Mac's own keyboard or mouse were last used.
#[must_use]
pub fn question_wait(controller: Option<Duration>, mac: Duration) -> Duration {
    if controller.is_some_and(|used| used <= CONTROLLER_USE && used < mac) {
        CONTROLLER_WAIT
    } else {
        QUESTION_WAIT
    }
}

/// `waited` runs from the request, `shown` from the moment it opened, and
/// `wait` is the time from [`question_wait`].
#[must_use]
pub fn question_step(
    place: QuestionPlace,
    waited: Duration,
    shown: Option<Duration>,
    wait: Duration,
) -> QuestionStep {
    match (shown, place) {
        (Some(open), _) if open >= wait => QuestionStep::NoAnswer,
        (Some(_), _) => QuestionStep::Wait,
        (None, QuestionPlace::Ready) => QuestionStep::Show,
        (None, QuestionPlace::Coming) if waited < QUESTION_COMING => QuestionStep::Wait,
        (None, _) => QuestionStep::NotShown,
    }
}

/// Whether a launch without an answer uses the suggested option. An unseen
/// question keeps the player's setting unless the game can't start with it.
#[must_use]
pub const fn switch_without_answer(seen: bool, setting_runs: bool) -> bool {
    seen || !setting_runs
}

#[must_use]
pub fn route_question_text(name: &str, api: &str, wait: Duration) -> String {
    format!(
        "Use another graphics option for this app instead? Applies to {api}.\n\n{name} is waiting. If you don’t choose within {} seconds, it starts with the other option.",
        wait.as_secs()
    )
}

/// For a program that is already waiting and has no other option.
#[must_use]
pub fn unavailable_question_text(name: &str, wait: Duration) -> String {
    format!(
        "{UNAVAILABLE_SETTING}\n\n{name} is waiting. If you don’t choose within {} seconds, it won’t start and your settings stay the same.",
        wait.as_secs()
    )
}

pub const UNAVAILABLE_SETTING: &str =
    "This app can’t use the selected graphics settings. Change them, then try again.";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedTitle {
    pub title_id: String,
    pub name: String,
    pub apis: Vec<String>,
    #[serde(default)]
    pub process_apis: Vec<Vec<String>>,
}

#[must_use]
pub fn valid_title(id: &str) -> bool {
    portwyn_core::title_id::valid_title_id(id)
}

fn read_small<T: serde::de::DeserializeOwned>(dir: &OwnedFd, name: &OsStr) -> Result<T> {
    Ok(serde_json::from_slice(&beneath::read_file(
        dir,
        name,
        MAX_RECORD_BYTES,
    )?)?)
}

/// Open the guest-written record directory `name` on the Control share.
/// `None` when the share or the directory does not exist yet.
fn control_records(disk: &Path, name: &str) -> Result<Option<OwnedFd>> {
    let root = match beneath::open_root(&crate::vm_service::guest_control_dir(disk)) {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    match beneath::open_dir(&root, OsStr::new(name)) {
        Ok(dir) => Ok(Some(dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            Err(anyhow::Error::from(error).context(format!("invalid {name} record directory")))
        }
    }
}

/// # Errors
/// Returns filesystem errors for the record directory itself; malformed
/// records are skipped.
pub fn observations(disk: &Path) -> Result<Vec<ObservedTitle>> {
    let Some(dir) = control_records(disk, "titles")? else {
        return Ok(Vec::new());
    };
    let mut titles = Vec::new();
    for entry in beneath::list(&dir, MAX_RECORD_ENTRIES)?.entries {
        let Ok(title) = read_small::<ObservedTitle>(&dir, &entry.name) else {
            continue;
        };
        if valid_title(&title.title_id)
            && title.name.len() <= 120
            && !title.name.chars().any(char::is_control)
            && title.apis.len() <= 7
            && title.apis.iter().all(|s| {
                matches!(
                    s.as_str(),
                    "d3d8" | "d3d9" | "d3d10" | "d3d11" | "d3d12" | "opengl" | "vulkan"
                )
            })
            && title.process_apis.len() <= 16
            && title
                .process_apis
                .iter()
                .all(|group| group.len() <= 7 && group.iter().all(|api| api_family(api).is_some()))
        {
            titles.push(title);
        }
    }
    Ok(titles)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RoutePrompt {
    pub title_id: String,
    pub requested: String,
    pub alternative: String,
    #[serde(default = "default_api")]
    pub api: String,
}

fn default_api() -> String {
    "d3d11".into()
}

#[must_use]
pub fn api_family(name: &str) -> Option<portwyn_core::GraphicsApiFamily> {
    crate::settings_model::API_FAMILIES
        .into_iter()
        .find(|api| format!("{api:?}").eq_ignore_ascii_case(name))
}

/// Shared D3D10/11 DLL family required by an observed mixed-API title.
/// This recommends a choice; it never applies one or claims it works.
#[must_use]
pub fn coherent_shared_stack(apis: &[String], p10: &str, p11: &str, p12: &str) -> Option<String> {
    let uses = |api| apis.iter().any(|s| s == api);
    if uses("d3d12") {
        if let Some(lane) = p12.strip_prefix("vkd3d-proton-") {
            Some(format!("dxvk-{lane}"))
        } else {
            p12.strip_prefix("wine-vkd3d-").map(|lane| {
                if lane == "lavapipe" {
                    "wined3d-llvmpipe".into()
                } else {
                    format!("wined3d-zink-{lane}")
                }
            })
        }
    } else if uses("d3d10") && uses("d3d11") {
        Some(if p11 == "dxmt" { p10 } else { p11 }.into())
    } else {
        None
    }
}

pub struct PendingPrompt {
    pub token: String,
    pub request: RoutePrompt,
    pub response: PathBuf,
}

/// Wine's per-process route question uses a common launch nonce, an API
/// marker and a separate PID for each child. Only that last part may differ.
#[derive(Default)]
pub struct LaunchAnswers(std::collections::VecDeque<(String, RoutePrompt, bool)>);

impl LaunchAnswers {
    fn nonce(prompt: &PendingPrompt) -> Option<&str> {
        let token = &prompt.token;
        let marker = match prompt.request.api.as_str() {
            "d3d10" => "a0",
            "d3d11" => "a1",
            _ => return None,
        };
        if token.len() != 32
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
            || !token[22..].starts_with(marker)
            || prompt.request.alternative.is_empty()
        {
            return None;
        }
        Some(&token[..24])
    }

    /// Check the current choices again before applying a previous switch.
    #[must_use]
    pub fn previous(&self, prompt: &PendingPrompt) -> Option<bool> {
        let nonce = Self::nonce(prompt)?;
        self.0.iter().rev().find_map(|(key, request, switch)| {
            (key == nonce && request == &prompt.request).then_some(*switch)
        })
    }

    /// # Errors
    /// A failed reply must not count as a choice for the other processes.
    pub fn answer(&mut self, prompt: &PendingPrompt, switch: bool, profile: &str) -> Result<()> {
        prompt.answer_profile(switch, profile)?;
        if let Some(key) = Self::nonce(prompt) {
            if self.0.len() == 32 {
                self.0.pop_front();
            }
            self.0
                .push_back((key.to_owned(), prompt.request.clone(), switch));
        }
        Ok(())
    }
}

/// Unioned title APIs don't imply a shared process (a launcher may use D3D12).
#[must_use]
pub fn conflicting_shared_stack(
    groups: &[Vec<String>],
    api: portwyn_core::GraphicsApiFamily,
    current: &str,
    p10: &str,
    p11: &str,
    p12: &str,
) -> Option<String> {
    if !matches!(
        api,
        portwyn_core::GraphicsApiFamily::D3d10 | portwyn_core::GraphicsApiFamily::D3d11
    ) {
        return None;
    }
    let name = format!("{api:?}").to_ascii_lowercase();
    groups
        .iter()
        .filter(|group| group.contains(&name))
        .find_map(|group| {
            coherent_shared_stack(group, p10, p11, p12).filter(|required| required != current)
        })
}

/// Session version key holding the runtime build a session ran on.
pub const RUNTIME_BUILD_KEY: &str = "runtime-build";

/// Session version key: a game that stopped responding drew again.
pub(crate) const HANG_RECOVERED_KEY: &str = "hang-recovered";

/// A crash code in an exit's evidence. Being closed (Force Quit, a signal,
/// shutdown) or a plain nonzero exit says nothing about graphics.
fn crash_status(evidence: &str) -> bool {
    let status = evidence
        .split_once("exit status=")
        .and_then(|(_, rest)| rest.split(';').next()?.parse::<i64>().ok());
    status.is_some_and(|status| {
        // The signals portwyn-game-diagnostics reports as a crash.
        matches!(status, -11 | -8..=-6 | -4 | 132 | 134..=136 | 139)
            // Windows exceptions, except a closed console (STATUS_CONTROL_C_EXIT).
            || matches!(status & 0xffff_ffff, 0xc000_0000..=0xc000_0139 | 0xc000_013b..=0xcfff_ffff)
    })
}

/// A failed route is a reason to ask, never evidence that another route works.
///
/// Only the newest finished session on the route counts, and only when it ran
/// on the runtime build of the newest recorded session: a later clean exit or
/// a runtime update retires an old failure, since a later build may have
/// changed the path that failed.
#[must_use]
pub fn failed_on_route(
    sessions: &[crate::telemetry::SessionRecord],
    title: &str,
    stack: &str,
    api: portwyn_core::GraphicsApiFamily,
) -> bool {
    title_failed_on_route(
        sessions
            .iter()
            .filter(|s| s.finalized && s.title_id().as_deref() == Some(title)),
        newest_build(sessions),
        stack,
        api,
    )
}

fn newest_build(sessions: &[crate::telemetry::SessionRecord]) -> Option<&String> {
    sessions
        .iter()
        .max_by_key(|s| s.started_unix_seconds)
        .and_then(|s| s.versions.get(RUNTIME_BUILD_KEY))
}

/// Whether `s` ended in a way that counts against its route.
fn route_failure(s: &crate::telemetry::SessionRecord) -> bool {
    use crate::telemetry::Outcome;
    !s.has_outcome(Outcome::KnownRefusal)
        && s.outcomes.iter().any(|e| {
            (e.class == Outcome::LaunchFailure && e.evidence.starts_with("route rejected"))
                || e.class == Outcome::RendererFailure
                || (e.class == Outcome::GameCrash
                    && (s.windows_exception.is_some() || crash_status(&e.evidence)))
                // A window that recovers or exits normally still has a
                // hang in History. That alone needn't change its driver.
                || (e.class == Outcome::Hang
                    && !s.has_outcome(Outcome::CleanExit)
                    && !s.versions.contains_key(HANG_RECOVERED_KEY))
        })
}

fn title_failed_on_route<'a>(
    sessions: impl Iterator<Item = &'a crate::telemetry::SessionRecord> + Clone,
    current_build: Option<&String>,
    stack: &str,
    api: portwyn_core::GraphicsApiFamily,
) -> bool {
    newest_on_route(sessions.clone(), stack, api).is_some_and(|failure| {
        route_failure(failure)
            && failure.versions.get(RUNTIME_BUILD_KEY) == current_build
            && !(api_needs_program_check(api) && left_api(sessions, failure, api))
    })
}

/// APIs a program can load without using, or whose setting Linux applies only
/// to a program it knows to use them. Linux checks that before it asks.
#[must_use]
pub const fn api_needs_program_check(api: portwyn_core::GraphicsApiFamily) -> bool {
    use portwyn_core::GraphicsApiFamily as Api;
    matches!(api, Api::D3d8 | Api::D3d9 | Api::OpenGl | Api::Vulkan)
}

/// The program later ran well with another API, for example after the player
/// chose another renderer in the game.
fn left_api<'a>(
    mut sessions: impl Iterator<Item = &'a crate::telemetry::SessionRecord>,
    failure: &crate::telemetry::SessionRecord,
    api: portwyn_core::GraphicsApiFamily,
) -> bool {
    sessions.any(|s| {
        s.started_unix_seconds > failure.started_unix_seconds
            && s.identity.executable_name == failure.identity.executable_name
            && s.has_outcome(crate::telemetry::Outcome::CleanExit)
            && !route_failure(s)
            && s.route.loaded.is_some()
            && program_route(s).is_none_or(|(used, _)| used != api)
    })
}

/// The one Direct3D 8/9, OpenGL or Vulkan option the launched program drew
/// with. `None` when its libraries leave another API possible.
fn program_route(
    s: &crate::telemetry::SessionRecord,
) -> Option<(portwyn_core::GraphicsApiFamily, String)> {
    use portwyn_core::GraphicsApiFamily as Api;
    let program = s.identity.executable_name.as_deref()?;
    let loaded = s.route.loaded.as_ref();
    let mut apis = Vec::new();
    let mut loaded_stack = None;
    if let Some(loaded) = loaded {
        if !crate::telemetry_actual::same_program(&loaded.program, program) {
            return None;
        }
        let record = s.route.actual.get(&format!("loaded:{}", loaded.program))?;
        apis.extend(record.split('|').nth(1)?.split(','));
        loaded_stack = loaded.route_id().and_then(|id| match id.as_str() {
            "wined3d-gl" => (loaded.transport == "virgl").then(|| "virgl-cgl".to_owned()),
            _ => Some(id),
        });
        match loaded.api.as_str() {
            "vulkan" if apis == ["vulkan"] => return Some((Api::Vulkan, loaded_stack?)),
            // DirectDraw maps WineD3D and OpenGL without being an OpenGL game.
            "opengl" if apis == ["opengl"] && loaded.translator == "opengl" => {
                return Some((Api::OpenGl, loaded_stack?));
            }
            "d3d8" | "d3d9" => {}
            _ => return None,
        }
    }
    let marker = s.route.actual.iter().find_map(|(key, value)| {
        key.strip_prefix("process:")
            .is_some_and(|name| name.eq_ignore_ascii_case(program))
            .then_some(value)
    })?;
    let mut parts = marker.split('|');
    let (family, device) = (parts.next()?, parts.next()?);
    // DXVK's Direct3D 8 loads its Direct3D 9; the marker names the program's.
    let api = match parts.next()? {
        "standalone-d3d8" => Api::D3d8,
        "standalone-d3d9" => Api::D3d9,
        _ => return None,
    };
    let stack = match (family, device) {
        ("dxvk", "") => return None,
        ("dxvk", _) => format!("dxvk-{device}"),
        // WineD3D without a Vulkan driver: only the loaded libraries tell.
        ("wined3d", "") => loaded_stack.clone()?,
        ("wined3d", _) => format!("wined3d-zink-{device}"),
        _ => return None,
    };
    let expected = |used: &&str| {
        matches!(*used, "d3d8" | "d3d9") || (*used == "opengl" && family == "wined3d")
    };
    (apis.iter().all(expected) && loaded_stack.is_none_or(|used| used == stack))
        .then_some((api, stack))
}

/// When `title` started for a run on `other` that drew and ended normally,
/// after its newest run on `setting` failed. Both on the newest runtime build.
#[must_use]
pub fn ended_normally_after(
    sessions: &[crate::telemetry::SessionRecord],
    title: &str,
    setting: &str,
    other: &str,
    api: portwyn_core::GraphicsApiFamily,
) -> Option<u64> {
    use crate::telemetry::Outcome;
    let build = newest_build(sessions);
    let newest = |stack| {
        newest_on_route(
            sessions
                .iter()
                .filter(|s| s.finalized && s.title_id().as_deref() == Some(title)),
            stack,
            api,
        )
        .filter(|s| s.versions.get(RUNTIME_BUILD_KEY) == build)
    };
    let failure = newest(setting).filter(|s| route_failure(s))?;
    let drew = |s: &crate::telemetry::SessionRecord| {
        s.performance.frames_shown.is_some_and(|frames| frames > 0)
            || s.versions.contains_key("first-displayed-frame")
    };
    newest(other)
        .filter(|s| {
            s.started_unix_seconds > failure.started_unix_seconds
                && s.has_outcome(Outcome::CleanExit)
                && s.outcomes.len() == 1
                && drew(s)
        })
        .map(|s| s.started_unix_seconds)
}

/// The newest session of one title that says something about `stack`.
fn newest_on_route<'a>(
    sessions: impl Iterator<Item = &'a crate::telemetry::SessionRecord>,
    stack: &str,
    api: portwyn_core::GraphicsApiFamily,
) -> Option<&'a crate::telemetry::SessionRecord> {
    use crate::telemetry::Outcome;
    let family = if stack.starts_with("dxvk") || stack.starts_with("vkd3d-proton") {
        "dxvk"
    } else if stack == "dxmt" {
        "dxmt"
    } else if stack.starts_with("wined3d") || stack.starts_with("wine-vkd3d") || stack == "llvmpipe"
    {
        "wined3d"
    } else {
        "unknown"
    };
    let device = if stack.contains("kosmickrisp") {
        "kosmickrisp"
    } else if stack.contains("moltenvk") {
        "moltenvk"
    } else if stack.ends_with("-lavapipe") {
        "lavapipe"
    } else {
        ""
    };
    let prefix = format!("{family}|{device}|");
    sessions
        .filter(|s| {
            // A refusal can stop before loading any graphics. It supersedes
            // a stale warning for the title even without an observed route.
            if s.has_outcome(Outcome::KnownRefusal) {
                return true;
            }
            if !s.has_outcome(Outcome::CleanExit) && !route_failure(s) {
                return false;
            }
            if api_needs_program_check(api) {
                return program_route(s).is_some_and(|(used, on)| used == api && on == stack);
            }
            s.route
                .actual
                .get("stack")
                .is_some_and(|actual| actual == stack)
                || s.route.actual.values().any(|actual| {
                    if !actual.starts_with(&prefix) {
                        return false;
                    }
                    let reason = actual.rsplit('|').next().unwrap_or_default();
                    match api {
                        portwyn_core::GraphicsApiFamily::D3d11 => {
                            reason == "d3d11-selection" || reason.starts_with("mixed-apis")
                        }
                        portwyn_core::GraphicsApiFamily::D3d10 => {
                            reason == "d3d10-selection" || reason.starts_with("mixed-apis")
                        }
                        portwyn_core::GraphicsApiFamily::D3d12 => reason == "d3d12-dxgi-rule",
                        _ => false,
                    }
                })
        })
        .max_by_key(|s| (s.started_unix_seconds, s.has_outcome(Outcome::KnownRefusal)))
}

/// A replacement for a failed route that keeps every shared D3D10/11 DLL
/// family coherent with the title's other routes. A D3D12 game's secondary
/// D3D11 device must stay on the D3D12 lane, so no D3D11-only switch is offered.
#[must_use]
pub fn coherent_alternative<'a>(
    choices: &'a [(String, String)],
    requested: &str,
    api: portwyn_core::GraphicsApiFamily,
    process_apis: &[Vec<String>],
    current: [&str; 3],
) -> Option<&'a str> {
    use portwyn_core::GraphicsApiFamily as Api;
    let fits = |id: &str| {
        let [mut p10, mut p11, mut p12] = current;
        match api {
            Api::D3d10 => p10 = id,
            Api::D3d11 => p11 = id,
            Api::D3d12 => p12 = id,
            _ => {}
        }
        conflicting_shared_stack(process_apis, Api::D3d10, p10, p10, p11, p12).is_none()
            && conflicting_shared_stack(process_apis, Api::D3d11, p11, p10, p11, p12).is_none()
    };
    let usable = |(id, label): &&(String, String)| {
        !id.is_empty() && id != requested && label != "Saved Choice Unavailable" && fits(id)
    };
    choices
        .iter()
        .filter(usable)
        .find(|(id, _)| id.starts_with("dxvk"))
        .or_else(|| choices.iter().find(usable))
        .map(|(id, _)| id.as_str())
}

/// # Errors
/// Returns a history read error. Only actually observed routes enter this map.
pub fn failed_routes(
    root: &Path,
    catalogue: &portwyn_core::GraphicsCatalogue,
) -> Result<std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>>> {
    let sessions = crate::telemetry_store::TelemetryStore::open(root)?.sessions()?;
    Ok(failed_routes_in(&sessions, catalogue))
}

pub(crate) fn failed_routes_in(
    sessions: &[crate::telemetry::SessionRecord],
    catalogue: &portwyn_core::GraphicsCatalogue,
) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<String>>> {
    // The newest runtime applies across titles. Only the per-route lookup
    // can be narrowed to the finished sessions for one game.
    let current_build = newest_build(sessions);
    let mut titles = std::collections::BTreeMap::new();
    for session in sessions.iter().filter(|s| s.finalized) {
        if let Some(id) = session.title_id() {
            titles.entry(id).or_insert_with(Vec::new).push(session);
        }
    }
    let mut failed = std::collections::BTreeMap::new();
    for (id, records) in titles {
        let mut apis = std::collections::BTreeMap::new();
        for api in crate::settings_model::API_FAMILIES {
            let routes: Vec<_> = catalogue
                .stacks
                .iter()
                .filter(|s| {
                    s.requirements.api_families.contains(&api)
                        && title_failed_on_route(records.iter().copied(), current_build, &s.id, api)
                })
                .map(|s| s.graphics_profile.clone())
                .collect();
            if !routes.is_empty() {
                apis.insert(format!("{api:?}").to_uppercase(), routes);
            }
        }
        if !apis.is_empty() {
            failed.insert(id, apis);
        }
    }
    failed
}

const ONCE_SECONDS: u64 = 120;

/// A one-launch choice waiting for its launch.
#[derive(Debug)]
pub struct QueuedOnce {
    dir: PathBuf,
    name: String,
    value: serde_json::Value,
}

impl QueuedOnce {
    /// Count the time limit from now: Portwyn, Steam or an update can take
    /// longer to start than the limit. A newer or removed choice stays so.
    /// # Errors
    /// Returns a preference-share read or write error.
    pub fn renew(&mut self) -> Result<()> {
        let directory = beneath::open_root(&self.dir)?;
        let Ok(current) = read_small::<serde_json::Value>(&directory, OsStr::new(&self.name))
        else {
            return Ok(());
        };
        if current["token"] == self.value["token"] {
            self.write(tempfile::NamedTempFile::new_in(&self.dir)?)?;
        }
        Ok(())
    }

    fn write(&mut self, mut file: tempfile::NamedTempFile) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_secs();
        self.value["expires"] = (now + ONCE_SECONDS).into();
        std::io::Write::write_all(&mut file, &serde_json::to_vec(&self.value)?)?;
        file.persist(self.dir.join(&self.name))?;
        Ok(())
    }
}

/// One-launch choices expire and are consumed once in the guest. They don't
/// turn an unchecked Remember box into a persistent title override.
/// # Errors
/// Returns a preference-share write error.
pub fn queue_once(
    disk: &Path,
    title: &str,
    api: portwyn_core::GraphicsApiFamily,
    profile: &str,
) -> Result<QueuedOnce> {
    ensure!(valid_title(title), "invalid title");
    let dir = crate::vm_service::guest_settings_dir(disk);
    fs::create_dir_all(&dir)?;
    let file = tempfile::NamedTempFile::new_in(&dir)?;
    let token = file
        .path()
        .file_name()
        .context("missing nonce")?
        .to_string_lossy()
        .into_owned();
    let mut choice = QueuedOnce {
        dir,
        name: format!(
            "route-once-{}.json",
            portwyn_core::title_key::file_name_for(title)
        ),
        value: serde_json::json!({"token":token,"profile":profile,"api":format!("{api:?}").to_uppercase()}),
    };
    choice.write(file)?;
    Ok(choice)
}

pub(crate) fn queued_profiles(settings: &Path) -> Result<BTreeSet<String>> {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs();
    let directory = beneath::open_root(settings)?;
    let mut profiles = BTreeSet::new();
    for entry in beneath::list(&directory, MAX_RECORD_ENTRIES)?.entries {
        if !entry
            .name
            .to_str()
            .and_then(|name| name.strip_prefix("route-once-")?.strip_suffix(".json"))
            .and_then(portwyn_core::title_key::title_id_from_file_name)
            .is_some_and(|title| valid_title(&title))
        {
            continue;
        }
        if let Ok(value) = read_small::<serde_json::Value>(&directory, &entry.name)
            && let Some(profile) = value["profile"].as_str()
            && value["expires"]
                .as_u64()
                .is_some_and(|expiry| (now..=now + ONCE_SECONDS).contains(&expiry))
        {
            profiles.insert(profile.to_owned());
        }
    }
    Ok(profiles)
}

/// A question nobody answered in this time is over; Linux has stopped waiting.
const PROMPT_WAIT: Duration = Duration::from_secs(120);
/// Closed questions deleted per look. The caller is the main thread.
const MAX_PROMPTS_DELETED: usize = 8;

/// Linux's graphics questions, looked for a few times a second.
#[derive(Default)]
pub struct PromptFolder {
    /// The folder as it was when it last had no open question. Every new
    /// question changes it.
    quiet: Option<(i32, u64, i64, i64)>,
}

impl PromptFolder {
    /// The newest open question. Deletes answered and expired ones.
    ///
    /// # Errors
    /// Returns filesystem errors for the prompt directory itself. Malformed,
    /// oversized or unscoped requests are skipped.
    pub fn pending(&mut self, disk: &Path) -> Result<Option<PendingPrompt>> {
        let Some(directory) = control_records(disk, "route-prompts")? else {
            return Ok(None);
        };
        // Taken before the listing, so a question that comes during it counts.
        let info = rustix::fs::fstat(&directory)?;
        let now = (info.st_dev, info.st_ino, info.st_mtime, info.st_mtime_nsec);
        if self.quiet == Some(now) {
            return Ok(None);
        }
        self.quiet = None;
        let (prompt, open) = look(&directory, disk)?;
        if !open {
            self.quiet = Some(now);
        }
        Ok(prompt)
    }
}

/// The newest question to ask, and whether another look can find one without
/// a change to the folder.
fn look(directory: &OwnedFd, disk: &Path) -> Result<(Option<PendingPrompt>, bool)> {
    // Cap the listing, keep only well-formed names, and only then stat and
    // sort, newest first.
    let listing = beneath::list(directory, MAX_RECORD_ENTRIES)?;
    let mut candidates = Vec::new();
    for entry in listing.entries {
        let Some(token) = entry.name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(info) = beneath::stat(directory, &entry.name) else {
            continue;
        };
        if info.kind == beneath::Kind::File {
            candidates.push((info.modified, token.to_owned()));
        }
    }
    candidates.sort_by(|left, right| right.cmp(left));
    let mut open = listing.truncated;
    let mut deleted = 0;
    for (modified, token) in candidates {
        let response =
            crate::vm_service::guest_settings_dir(disk).join(format!("route-answer-{token}"));
        let expired = SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age > PROMPT_WAIT);
        if expired || response.exists() {
            if deleted == MAX_PROMPTS_DELETED {
                return Ok((None, true));
            }
            deleted += 1;
            // Beneath the opened folder. Of a link that took the file's place
            // only the link itself goes.
            let _ = rustix::fs::unlinkat(
                directory,
                format!("{token}.json"),
                rustix::fs::AtFlags::empty(),
            );
            continue;
        }
        // Wine creates the file before it writes it, so one that can't be read
        // yet may be a question at the next look.
        open = true;
        if modified > SystemTime::now() {
            continue;
        }
        let Ok(request) =
            read_small::<RoutePrompt>(directory, OsStr::new(&format!("{token}.json")))
        else {
            continue;
        };
        if !valid_title(&request.title_id)
            || request.requested.len() > 80
            || request.alternative.len() > 80
        {
            continue;
        }
        return Ok((
            Some(PendingPrompt {
                token,
                request,
                response,
            }),
            true,
        ));
    }
    Ok((None, open))
}

impl PendingPrompt {
    /// # Errors
    /// Returns a filesystem error; never writes a partial answer.
    pub fn answer(&self, switch: bool) -> Result<()> {
        self.answer_profile(switch, "")
    }

    /// # Errors
    /// Returns a share write failure; profile comes only from the catalogue.
    pub fn answer_profile(&self, switch: bool, profile: &str) -> Result<()> {
        let dir = self.response.parent().context("answer has no directory")?;
        delete_old_answers(dir, SystemTime::now());
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let response = if switch && !profile.is_empty() {
            format!("S\n{profile}")
        } else if switch {
            "S".into()
        } else {
            "K".into()
        };
        std::io::Write::write_all(&mut file, response.as_bytes())?;
        file.persist(&self.response)?;
        Ok(())
    }
}

/// Linux reads an answer once, but can't delete it: the folder is read-only
/// there.
fn delete_old_answers(dir: &Path, now: SystemTime) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let answer = name.to_str().and_then(|n| n.strip_prefix("route-answer-"));
        let old = entry
            .metadata()
            .and_then(|info| info.modified())
            .is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > PROMPT_WAIT));
        if old && answer.is_some_and(|t| t.len() == 32 && t.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
pub(crate) use tests::session as test_session;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_answers_nobody_waits_for_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let answer = dir.path().join(format!("route-answer-{}", "a".repeat(32)));
        let other = dir.path().join("graphics-routes.env");
        fs::write(&answer, "K").unwrap();
        fs::write(&other, "").unwrap();
        delete_old_answers(dir.path(), SystemTime::now());
        assert!(answer.exists());
        delete_old_answers(dir.path(), SystemTime::now() + PROMPT_WAIT * 2);
        assert!(!answer.exists() && other.exists());
    }

    #[test]
    fn a_launch_waits_only_for_a_question_the_player_can_see() {
        use QuestionPlace::{Away, Coming, Ready};
        let ms = Duration::from_millis;
        let wait = QUESTION_WAIT;
        assert_eq!(question_step(Ready, ms(0), None, wait), QuestionStep::Show);
        assert_eq!(
            question_step(Away, ms(0), None, wait),
            QuestionStep::NotShown
        );
        assert_eq!(
            question_step(Coming, ms(1_999), None, wait),
            QuestionStep::Wait
        );
        assert_eq!(
            question_step(Coming, ms(2_000), None, wait),
            QuestionStep::NotShown
        );
        assert_eq!(
            question_step(Ready, ms(1_999), None, wait),
            QuestionStep::Show
        );
        // Once open, it has its full time, also behind another app.
        for place in [Ready, Coming, Away] {
            assert_eq!(
                question_step(place, ms(31_000), Some(ms(29_999)), wait),
                QuestionStep::Wait
            );
            assert_eq!(
                question_step(place, ms(31_000), Some(ms(30_000)), wait),
                QuestionStep::NoAnswer
            );
        }
    }

    #[test]
    fn a_question_only_a_controller_could_answer_ends_sooner() {
        let s = Duration::from_secs;
        assert_eq!(question_wait(None, s(500)), QUESTION_WAIT);
        assert_eq!(question_wait(Some(s(2)), s(500)), CONTROLLER_WAIT);
        // The mouse or keyboard was used last, or the controller lies there.
        assert_eq!(question_wait(Some(s(2)), s(1)), QUESTION_WAIT);
        assert_eq!(question_wait(Some(s(61)), s(500)), QUESTION_WAIT);
        let at = |seconds| {
            question_step(
                QuestionPlace::Ready,
                s(20),
                Some(s(seconds)),
                CONTROLLER_WAIT,
            )
        };
        assert_eq!(at(9), QuestionStep::Wait);
        assert_eq!(at(10), QuestionStep::NoAnswer);
        assert!(route_question_text("Skyhaven", "Vulkan", CONTROLLER_WAIT).contains("10 seconds"));
    }

    #[test]
    fn an_unseen_question_keeps_a_setting_the_game_can_start_with() {
        assert!(!switch_without_answer(false, true));
        assert!(switch_without_answer(false, false));
        assert!(switch_without_answer(true, true));
    }

    #[test]
    fn launch_questions_say_the_game_waits_and_for_how_long() {
        for text in [
            route_question_text("Skyhaven", "Direct3D 12", QUESTION_WAIT),
            unavailable_question_text("Skyhaven", QUESTION_WAIT),
        ] {
            assert!(text.contains("Skyhaven is waiting."), "{text}");
            assert!(text.contains("within 30 seconds"), "{text}");
            assert!(text.len() < 240, "{text}");
        }
    }

    #[test]
    fn mixed_api_recommendations_keep_the_selected_d3d12_family_and_driver() {
        use portwyn_core::GraphicsApiFamily::D3d11;
        let separate = vec![vec!["d3d11".into()], vec!["d3d12".into()]];
        assert!(
            conflicting_shared_stack(
                &separate,
                D3d11,
                "dxmt",
                "dxvk-kosmickrisp",
                "dxmt",
                "vkd3d-proton-kosmickrisp"
            )
            .is_none()
        );
        let mixed = vec![vec!["d3d11".into(), "d3d12".into()]];
        assert_eq!(
            conflicting_shared_stack(
                &mixed,
                D3d11,
                "dxmt",
                "dxvk-kosmickrisp",
                "dxmt",
                "vkd3d-proton-kosmickrisp"
            )
            .as_deref(),
            Some("dxvk-kosmickrisp")
        );
        let apis = vec!["d3d11".into(), "d3d12".into()];
        assert_eq!(
            coherent_shared_stack(&apis, "dxvk-kosmickrisp", "dxmt", "wine-vkd3d-kosmickrisp")
                .as_deref(),
            Some("wined3d-zink-kosmickrisp")
        );
        assert_eq!(
            coherent_shared_stack(
                &apis,
                "dxvk-kosmickrisp",
                "dxvk-kosmickrisp",
                "vkd3d-proton-moltenvk"
            )
            .as_deref(),
            Some("dxvk-moltenvk")
        );
        assert_eq!(
            coherent_shared_stack(&apis, "dxvk-kosmickrisp", "dxmt", "wine-vkd3d-lavapipe")
                .as_deref(),
            Some("wined3d-llvmpipe")
        );
    }
    #[test]
    fn a_requested_route_never_counts_as_a_failed_actual_route() {
        use crate::telemetry::{
            Outcome, OutcomeEvent, Performance, RouteSummary, SessionIdentity, SessionRecord,
        };
        use portwyn_core::GraphicsApiFamily;
        use std::collections::BTreeMap;
        let mut record = SessionRecord {
            schema_version: 1,
            finalized: true,
            session_id: "12345678123456781234567812345678".into(),
            started_unix_seconds: 1,
            duration_ms: 1,
            identity: SessionIdentity {
                title: portwyn_core::title_key::TitleKey::steam(480),
                executable_name: Some("game.exe".into()),
                executable_sha256: None,
                process_role: "game".into(),
            },
            route: RouteSummary {
                requested: BTreeMap::from([("stack".into(), "dxmt".into())]),
                ..Default::default()
            },
            versions: BTreeMap::new(),
            outcomes: vec![OutcomeEvent {
                class: Outcome::GameCrash,
                elapsed_ms: 1,
                evidence: "exception".into(),
            }],
            frame_stall_observed_ms: None,
            windows_exception: Some("c0000005".into()),
            performance: Performance::default(),
            wsi: None,
            load: None,
            unavailable: Vec::new(),
        };
        assert!(!failed_on_route(
            &[record.clone()],
            "steam-480",
            "dxmt",
            GraphicsApiFamily::D3d11
        ));
        record.route.actual.insert(
            "process:game.exe".into(),
            "dxvk|kosmickrisp|d3d12-dxgi-rule".into(),
        );
        assert!(!failed_on_route(
            &[record.clone()],
            "steam-480",
            "dxmt",
            GraphicsApiFamily::D3d11
        ));
        assert!(!failed_on_route(
            &[record.clone()],
            "steam-480",
            "dxvk-kosmickrisp",
            GraphicsApiFamily::D3d11
        ));
        assert!(failed_on_route(
            &[record.clone()],
            "steam-480",
            "vkd3d-proton-kosmickrisp",
            GraphicsApiFamily::D3d12
        ));
        for (actual, stack, api) in [
            (
                "wined3d|kosmickrisp|d3d12-dxgi-rule",
                "wine-vkd3d-kosmickrisp",
                GraphicsApiFamily::D3d12,
            ),
            (
                "wined3d|lavapipe|d3d12-dxgi-rule",
                "wine-vkd3d-lavapipe",
                GraphicsApiFamily::D3d12,
            ),
            (
                "dxvk|lavapipe|d3d11-selection",
                "dxvk-lavapipe",
                GraphicsApiFamily::D3d11,
            ),
        ] {
            record
                .route
                .actual
                .insert("process:game.exe".into(), actual.into());
            assert!(failed_on_route(&[record.clone()], "steam-480", stack, api));
            assert!(!failed_on_route(
                &[record.clone()],
                "steam-480",
                "dxvk-moltenvk",
                api
            ));
        }
        record.outcomes[0].class = Outcome::CleanExit;
        assert!(!failed_on_route(
            &[record],
            "steam-480",
            "vkd3d-proton-kosmickrisp",
            GraphicsApiFamily::D3d12
        ));
    }
    pub(crate) fn session(
        appid: u32,
        start: u64,
        build: &str,
        class: crate::telemetry::Outcome,
    ) -> crate::telemetry::SessionRecord {
        use crate::telemetry::{
            OutcomeEvent, Performance, RouteSummary, SessionIdentity, SessionRecord,
        };
        use std::collections::BTreeMap;
        SessionRecord {
            schema_version: 1,
            finalized: true,
            session_id: format!("{start:032}"),
            started_unix_seconds: start,
            duration_ms: 1,
            identity: SessionIdentity {
                title: portwyn_core::title_key::TitleKey::steam(appid),
                executable_name: Some("game.exe".into()),
                executable_sha256: None,
                process_role: "game".into(),
            },
            route: RouteSummary {
                actual: BTreeMap::from([(
                    "process:game.exe".into(),
                    "dxvk|kosmickrisp|d3d11-selection".into(),
                )]),
                ..Default::default()
            },
            versions: BTreeMap::from([(RUNTIME_BUILD_KEY.into(), build.into())]),
            outcomes: vec![OutcomeEvent {
                class,
                elapsed_ms: 1,
                evidence: String::new(),
            }],
            frame_stall_observed_ms: None,
            windows_exception: None,
            performance: Performance::default(),
            wsi: None,
            load: None,
            unavailable: Vec::new(),
        }
    }

    /// A session of `game.exe`: its loader marker and `api|apis|translator|
    /// transport|gl` with the Mac's driver, as Linux and the worker report them.
    fn drew(
        start: u64,
        class: crate::telemetry::Outcome,
        marker: &str,
        loaded: Option<(&str, &str)>,
    ) -> crate::telemetry::SessionRecord {
        let mut record = session(480, start, "new", class);
        record.route.actual.clear();
        if !marker.is_empty() {
            record
                .route
                .actual
                .insert("process:game.exe".into(), marker.into());
        }
        if let Some((line, driver)) = loaded {
            let part: Vec<_> = line.split('|').collect();
            record.route.loaded = Some(crate::telemetry::LoadedRoute {
                program: "game.exe".into(),
                api: part[0].into(),
                translator: part[2].into(),
                transport: part[3].into(),
                gl: (!part[4].is_empty()).then(|| part[4].into()),
                host_driver: Some(driver.into()),
                ..Default::default()
            });
            record
                .route
                .actual
                .insert("loaded:game.exe".into(), line.into());
        }
        record.performance.frames_shown = Some(100);
        record
    }

    /// API, setting, its marker and libraries, then the same for the other option.
    type Evidence = (
        &'static str,
        &'static str,
        Option<(&'static str, &'static str)>,
    );
    const EVIDENCE: [(portwyn_core::GraphicsApiFamily, Evidence, Evidence); 6] = {
        use portwyn_core::GraphicsApiFamily as Api;
        const KK: &str = "kosmickrisp";
        const MVK: &str = "moltenvk";
        [
            (
                Api::D3d8,
                (
                    "dxvk-kosmickrisp",
                    "dxvk|kosmickrisp|standalone-d3d8",
                    Some(("d3d9|d3d9,d3d8|dxvk|venus|", KK)),
                ),
                (
                    "wined3d-zink-kosmickrisp",
                    "wined3d|kosmickrisp|standalone-d3d8",
                    Some(("d3d8|d3d8,opengl|wined3d|venus|zink", KK)),
                ),
            ),
            (
                Api::D3d9,
                (
                    "dxvk-kosmickrisp",
                    "dxvk|kosmickrisp|standalone-d3d9",
                    Some(("d3d9|d3d9|dxvk|venus|", KK)),
                ),
                (
                    "dxvk-moltenvk",
                    "dxvk|moltenvk|standalone-d3d9",
                    Some(("d3d9|d3d9|dxvk|venus|", MVK)),
                ),
            ),
            // Stopped before it drew: the marker is all there is, as for D3D11.
            (
                Api::D3d9,
                ("dxvk-moltenvk", "dxvk|moltenvk|standalone-d3d9", None),
                (
                    "virgl-cgl",
                    "wined3d||standalone-d3d9",
                    Some(("d3d9|d3d9,opengl|wined3d|virgl|virgl", "other")),
                ),
            ),
            (
                Api::D3d10,
                ("dxvk-kosmickrisp", "dxvk|kosmickrisp|d3d10-selection", None),
                ("dxvk-moltenvk", "dxvk|moltenvk|d3d10-selection", None),
            ),
            (
                Api::OpenGl,
                (
                    "virgl-cgl",
                    "",
                    Some(("opengl|opengl|opengl|virgl|virgl", "other")),
                ),
                (
                    "wined3d-zink-kosmickrisp",
                    "",
                    Some(("opengl|opengl|opengl|venus|zink", KK)),
                ),
            ),
            (
                Api::Vulkan,
                (
                    "venus-kosmickrisp",
                    "",
                    Some(("vulkan|vulkan|none|venus|", KK)),
                ),
                (
                    "venus-moltenvk",
                    "",
                    Some(("vulkan|vulkan|none|venus|", MVK)),
                ),
            ),
        ]
    };

    #[test]
    fn every_api_asks_after_a_failure_and_stops_once_the_other_option_worked() {
        use crate::telemetry::{Outcome, SessionRecord};
        let catalogue = crate::bundle_resources::product_catalogue().unwrap();
        for (api, (stack, marker, loaded), (other, other_marker, other_loaded)) in EVIDENCE {
            let label = format!("{api:?} {stack}");
            let on = |start, class| drew(start, class, marker, loaded);
            let failed = |sessions: &[SessionRecord], stack: &str| {
                let failed = failed_on_route(sessions, "steam-480", stack, api);
                let row = catalogue.stacks.iter().find(|s| s.id == stack).unwrap();
                let listed = failed_routes_in(sessions, &catalogue)
                    .get("steam-480")
                    .and_then(|apis| apis.get(&format!("{api:?}").to_uppercase()))
                    .is_some_and(|routes| routes.contains(&row.graphics_profile));
                assert_eq!(failed, listed, "{label}");
                failed
            };
            let worked = |sessions: &[SessionRecord]| {
                ended_normally_after(sessions, "steam-480", stack, other, api)
            };
            let crash = on(1, Outcome::RendererFailure);
            assert!(failed(std::slice::from_ref(&crash), stack), "{label}");
            assert!(!failed(std::slice::from_ref(&crash), other), "{label}");
            // An ordinary nonzero exit and a closed game don't ask.
            for class in [Outcome::GameCrash, Outcome::Interrupted] {
                assert!(!failed(&[on(1, class)], stack), "{label}");
            }
            assert!(
                !failed(&[crash.clone(), on(2, Outcome::CleanExit)], stack),
                "{label}"
            );
            let clean = drew(2, Outcome::CleanExit, other_marker, other_loaded);
            let both = [crash.clone(), clean];
            assert!(failed(&both, stack), "{label}");
            assert_eq!(worked(&both), Some(2), "{label}");
            assert_eq!(worked(std::slice::from_ref(&crash)), None, "{label}");
            // The failure is only this API's.
            for (wrong, ..) in EVIDENCE.iter().filter(|(wrong, ..)| *wrong != api) {
                assert!(
                    !failed_on_route(std::slice::from_ref(&crash), "steam-480", stack, *wrong),
                    "{label} {wrong:?}"
                );
            }
        }
    }

    #[test]
    fn unclear_graphics_never_lead_to_a_question() {
        use crate::telemetry::Outcome::{CleanExit, RendererFailure};
        let kk = "kosmickrisp";
        let asks = |sessions: &[crate::telemetry::SessionRecord]| {
            let catalogue = crate::bundle_resources::product_catalogue().unwrap();
            !failed_routes_in(sessions, &catalogue).is_empty()
        };
        let d3d9 = "dxvk|kosmickrisp|standalone-d3d9";
        for (marker, loaded) in [
            // Nothing drawn yet, and no Direct3D import.
            ("", None),
            // More than one API is loaded.
            ("", Some(("opengl|opengl,vulkan|opengl|venus|zink", kk))),
            (d3d9, Some(("d3d9|d3d9,vulkan|dxvk|venus|", kk))),
            (d3d9, Some(("d3d9|d3d9,opengl|dxvk|venus|", kk))),
            (d3d9, Some(("d3d11|d3d11,d3d9|dxvk|venus|", kk))),
            // DirectDraw.
            ("", Some(("opengl|opengl|wined3d|venus|zink", kk))),
            // Direct3D 9 loaded at run time: its setting's driver isn't used.
            ("", Some(("d3d9|d3d9|dxvk|venus|", kk))),
            // Not the option the loader was given.
            (d3d9, Some(("d3d9|d3d9|dxvk|venus|", "moltenvk"))),
            // The Mac's driver isn't known.
            ("", Some(("vulkan|vulkan|none|venus|", "other"))),
            ("", Some(("vulkan|vulkan|none|lavapipe|", "other"))),
        ] {
            let crash = drew(1, RendererFailure, marker, loaded);
            assert!(!asks(&[crash]), "{marker} {loaded:?}");
        }
        let vulkan = Some(("vulkan|vulkan|none|venus|", kk));
        let crash = drew(1, RendererFailure, "", vulkan);
        assert!(asks(std::slice::from_ref(&crash)));
        // A launcher drew, not the program that was started.
        let mut launcher = crash.clone();
        launcher.identity.executable_name = Some("launcher.exe".into());
        assert!(!asks(&[launcher]));
        // The player chose another renderer in the game.
        let mut later = drew(
            2,
            CleanExit,
            "dxvk|kosmickrisp|d3d11-selection",
            Some(("d3d11|d3d11|dxvk|venus|", kk)),
        );
        assert!(!asks(&[crash.clone(), later.clone()]));
        later.identity.executable_name = Some("editor.exe".into());
        assert!(asks(&[crash, later]));
    }

    #[test]
    fn an_old_route_failure_retires_after_a_runtime_update_or_clean_run() {
        use crate::telemetry::{Outcome, SessionRecord};
        use portwyn_core::GraphicsApiFamily;
        let catalogue = crate::bundle_resources::product_catalogue().unwrap();
        let profile = &catalogue
            .stacks
            .iter()
            .find(|s| s.id == "dxvk-kosmickrisp")
            .unwrap()
            .graphics_profile;
        let failed = |sessions: &[SessionRecord]| {
            let single = failed_on_route(
                sessions,
                "steam-480",
                "dxvk-kosmickrisp",
                GraphicsApiFamily::D3d11,
            );
            let batch = failed_routes_in(sessions, &catalogue);
            assert_eq!(
                single,
                batch
                    .get("steam-480")
                    .and_then(|apis| apis.get("D3D11"))
                    .is_some_and(|routes| routes.contains(profile))
            );
            single
        };
        let failure = session(480, 1, "old", Outcome::RendererFailure);
        assert!(failed(std::slice::from_ref(&failure)));
        let mut stalled = session(480, 2, "old", Outcome::Hang);
        assert!(failed(std::slice::from_ref(&stalled)));
        stalled.outcome(Outcome::CleanExit, 74_000, "exit status 0");
        assert!(!failed(&[failure.clone(), stalled.clone()]));
        assert_eq!(stalled.primary_outcome(), Some(Outcome::Hang));
        stalled.outcome(Outcome::RendererFailure, 60_000, "device lost");
        assert!(failed(&[stalled]));
        // Another game ran on a newer runtime: the old failure no longer asks.
        assert!(!failed(&[
            failure.clone(),
            session(10, 2, "new", Outcome::CleanExit)
        ]));
        // A failure on the current runtime still asks.
        let current = session(480, 3, "new", Outcome::RendererFailure);
        assert!(failed(&[failure.clone(), current.clone()]));
        let mut launch = session(480, 3, "new", Outcome::LaunchFailure);
        assert!(!failed(std::slice::from_ref(&launch)));
        launch.outcomes[0].evidence = "route rejected by guest".into();
        assert!(failed(&[launch]));
        let mut refusal = session(480, 4, "new", Outcome::KnownRefusal);
        refusal.route.actual.clear();
        assert!(!failed(&[current.clone(), refusal.clone()]));
        assert!(failed(&[
            refusal.clone(),
            session(480, 5, "new", Outcome::RendererFailure)
        ]));
        assert!(failed(&[
            current.clone(),
            session(999, 4, "new", Outcome::KnownRefusal)
        ]));
        let mut refusal_with_earlier_outcome = current.clone();
        refusal_with_earlier_outcome
            .outcomes
            .extend(refusal.outcomes);
        assert!(!failed(&[refusal_with_earlier_outcome]));
        // A later clean exit on the same route retires it; an interrupted
        // session is not evidence either way.
        assert!(!failed(&[
            current.clone(),
            session(480, 4, "new", Outcome::CleanExit)
        ]));
        assert!(failed(&[
            current,
            session(480, 4, "new", Outcome::Interrupted)
        ]));
    }

    #[test]
    fn a_failed_route_is_replaced_only_within_the_shared_dll_family() {
        use portwyn_core::GraphicsApiFamily;
        let choices: Vec<(String, String)> = [
            "dxvk-kosmickrisp",
            "dxvk-moltenvk",
            "dxmt",
            "wined3d-zink-kosmickrisp",
        ]
        .map(|id| (id.to_string(), id.to_string()))
        .into();
        let current = [
            "dxvk-kosmickrisp",
            "dxvk-kosmickrisp",
            "vkd3d-proton-kosmickrisp",
        ];
        // A D3D12 process that also opens D3D11: no D3D11-only switch exists.
        let mixed = vec![vec!["d3d11".to_string(), "d3d12".to_string()]];
        assert_eq!(
            coherent_alternative(
                &choices,
                "dxvk-kosmickrisp",
                GraphicsApiFamily::D3d11,
                &mixed,
                current
            ),
            None
        );
        // A D3D11-only process may move to the other lane.
        let alone = vec![vec!["d3d11".to_string()]];
        assert_eq!(
            coherent_alternative(
                &choices,
                "dxvk-kosmickrisp",
                GraphicsApiFamily::D3d11,
                &alone,
                current
            ),
            Some("dxvk-moltenvk")
        );
    }

    #[test]
    fn guest_records_are_bounded_regular_files_reached_without_links() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        let control = crate::vm_service::guest_control_dir(&disk);
        let titles = control.join("titles");
        fs::create_dir_all(&titles).unwrap();
        let record = |id: &str| {
            format!(r#"{{"title_id":"{id}","name":"Game","apis":["d3d11"]}}"#).into_bytes()
        };
        fs::write(titles.join("good.json"), record("steam-480")).unwrap();
        let mut large = record("steam-481");
        large.resize(usize::try_from(MAX_RECORD_BYTES).unwrap() + 1, b' ');
        fs::write(titles.join("large.json"), large).unwrap();
        let outside = root.path().join("outside.json");
        fs::write(&outside, record("steam-482")).unwrap();
        std::os::unix::fs::symlink(&outside, titles.join("link.json")).unwrap();
        fs::write(titles.join("broken.json"), b"{").unwrap();
        let ids: Vec<_> = observations(&disk)
            .unwrap()
            .into_iter()
            .map(|title| title.title_id)
            .collect();
        assert_eq!(ids, ["steam-480"]);

        // A guest that swaps the record directory for a link to elsewhere
        // gets an error, not a read of the other directory.
        let elsewhere = root.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("other.json"), record("steam-483")).unwrap();
        fs::rename(&titles, control.join("old-titles")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &titles).unwrap();
        assert!(observations(&disk).is_err());
        fs::remove_file(&titles).unwrap();
        assert!(observations(&disk).unwrap().is_empty());
    }

    #[test]
    fn one_launch_choices_use_case_stable_names() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        let dir = crate::vm_service::guest_settings_dir(&disk);
        for (title, profile) in [("epic-Sugar", "dxmt"), ("steam-570", "dxvk-kosmickrisp")] {
            queue_once(
                &disk,
                title,
                portwyn_core::GraphicsApiFamily::D3d11,
                profile,
            )
            .unwrap();
        }
        assert!(dir.join("route-once-epic-+sugar.json").is_file());
        assert!(dir.join("route-once-steam-570.json").is_file());
        assert_eq!(
            queued_profiles(&dir).unwrap(),
            BTreeSet::from(["dxmt".to_owned(), "dxvk-kosmickrisp".to_owned()])
        );
    }

    #[test]
    fn a_one_launch_choice_outlasts_a_slow_start() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        let dir = crate::vm_service::guest_settings_dir(&disk);
        let path = dir.join("route-once-steam-570.json");
        let api = portwyn_core::GraphicsApiFamily::D3d11;
        let expire = || {
            let mut value: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            value["expires"] = 1.into();
            fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        };
        let mut choice = queue_once(&disk, "steam-570", api, "dxmt").unwrap();
        expire();
        assert!(queued_profiles(&dir).unwrap().is_empty());
        choice.renew().unwrap();
        assert_eq!(
            queued_profiles(&dir).unwrap(),
            BTreeSet::from(["dxmt".to_owned()])
        );

        // Only the choice itself: not a newer one, and not one that is gone.
        let _newer = queue_once(&disk, "steam-570", api, "dxvk-kosmickrisp").unwrap();
        expire();
        choice.renew().unwrap();
        assert!(queued_profiles(&dir).unwrap().is_empty());
        fs::remove_file(&path).unwrap();
        choice.renew().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn malformed_prompts_are_skipped_without_hiding_a_valid_one() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        fs::create_dir_all(crate::vm_service::guest_settings_dir(&disk)).unwrap();
        let queue = crate::vm_service::guest_control_dir(&disk).join("route-prompts");
        fs::create_dir_all(&queue).unwrap();
        let valid = "12345678123456781234567812345678";
        fs::write(
            queue.join(format!("{valid}.json")),
            br#"{"title_id":"steam-480","requested":"dxmt","alternative":"dxvk-kosmickrisp"}"#,
        )
        .unwrap();
        // Written later, so examined first: an invalid title must not fail
        // the whole poll.
        std::thread::sleep(Duration::from_millis(20));
        fs::write(
            queue.join("ffffffffffffffffffffffffffffffff.json"),
            br#"{"title_id":"../../preferences","requested":"dxmt","alternative":"dxvk"}"#,
        )
        .unwrap();
        fs::create_dir(queue.join("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee.json")).unwrap();
        for index in 0..100 {
            fs::write(queue.join(format!("noise-{index}")), b"").unwrap();
        }
        let mut folder = PromptFolder::default();
        for _ in 0..2 {
            assert_eq!(folder.pending(&disk).unwrap().unwrap().token, valid);
        }
    }

    #[test]
    fn wine_child_retries_share_only_the_same_launch_and_graphics_choice() {
        let root = tempfile::tempdir().unwrap();
        let prompt = |token: &str| PendingPrompt {
            token: token.into(),
            request: RoutePrompt {
                title_id: "steam-480".into(),
                requested: "dxmt".into(),
                alternative: "dxvk-kosmickrisp".into(),
                api: "d3d11".into(),
            },
            response: root.path().join(token),
        };
        let mut answers = LaunchAnswers::default();
        let first = prompt("a71318df92c64125ab0001a100000004");
        let mut retry = prompt("a71318df92c64125ab0001a100000008");
        assert_eq!(answers.previous(&retry), None);
        answers.answer(&first, true, "dxvk-kosmickrisp").unwrap();
        assert_eq!(answers.previous(&retry), Some(true));
        assert!(!retry.response.exists());
        retry.request.api = "d3d10".into();
        assert_eq!(answers.previous(&retry), None);
        retry.request = first.request.clone();
        retry.request.title_id = "steam-481".into();
        assert_eq!(answers.previous(&retry), None);
        retry.request = first.request.clone();
        retry.request.alternative = "dxvk-moltenvk".into();
        assert_eq!(answers.previous(&retry), None);
        retry.request = first.request.clone();
        retry.request.requested = "dxvk-moltenvk".into();
        assert_eq!(answers.previous(&retry), None);
        let mut next = prompt("a71318df92c64125ab0002a100000004");
        assert_eq!(answers.previous(&next), None);
        answers.answer(&next, false, "").unwrap();
        next.token = "a71318df92c64125ab0002a100000008".into();
        assert_eq!(answers.previous(&next), Some(false));
        next.request.alternative.clear();
        answers.answer(&next, true, "dxvk-moltenvk").unwrap();
        assert_eq!(answers.previous(&next), None);
    }

    #[test]
    fn prompt_answers_are_nonce_scoped_and_never_implicit() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        fs::create_dir_all(crate::vm_service::guest_settings_dir(&disk)).unwrap();
        let queue = crate::vm_service::guest_control_dir(&disk).join("route-prompts");
        fs::create_dir_all(&queue).unwrap();
        let token = "12345678123456781234567812345678";
        fs::write(
            queue.join(format!("{token}.json")),
            br#"{"title_id":"steam-480","requested":"dxmt","alternative":"dxvk-kosmickrisp"}"#,
        )
        .unwrap();
        let mut folder = PromptFolder::default();
        let prompt = folder.pending(&disk).unwrap().unwrap();
        assert!(!prompt.response.exists());
        prompt.answer(false).unwrap();
        assert_eq!(fs::read(&prompt.response).unwrap(), b"K");
        assert!(folder.pending(&disk).unwrap().is_none());
        prompt.answer(true).unwrap();
        assert_eq!(fs::read(&prompt.response).unwrap(), b"S");
        assert!(!valid_title("../../preferences"));
    }

    #[test]
    fn closed_questions_are_deleted_and_a_quiet_folder_is_not_listed() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        let settings = crate::vm_service::guest_settings_dir(&disk);
        fs::create_dir_all(&settings).unwrap();
        let queue = crate::vm_service::guest_control_dir(&disk).join("route-prompts");
        fs::create_dir_all(&queue).unwrap();
        let path = |token: &str| queue.join(format!("{token}.json"));
        let body = br#"{"title_id":"steam-480","requested":"dxmt","alternative":"dxvk"}"#;
        let age = |path: &Path, seconds: u64| {
            let then = SystemTime::now() - Duration::from_secs(seconds);
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(then).unwrap();
        };
        // More than one look may delete.
        let old: Vec<_> = (0..70).map(|n| path(&format!("{n:032x}"))).collect();
        for old in &old {
            fs::write(old, body).unwrap();
            age(old, 121);
        }
        // Not ours to delete, whatever their age.
        let outside = root.path().join("outside.json");
        fs::write(&outside, body).unwrap();
        age(&outside, 500);
        let (link, folder_name) = (path(&"d".repeat(32)), path(&"e".repeat(32)));
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        fs::create_dir(&folder_name).unwrap();
        let other = queue.join("notes.json");
        fs::write(&other, body).unwrap();
        age(&other, 500);

        let mut folder = PromptFolder::default();
        assert!(folder.pending(&disk).unwrap().is_none());
        assert_eq!(
            old.iter().filter(|p| p.exists()).count(),
            70 - MAX_PROMPTS_DELETED
        );
        for _ in 0..9 {
            assert!(folder.pending(&disk).unwrap().is_none());
        }
        assert!(!old.iter().any(|p| p.exists()));
        for kept in [&outside, &link, &folder_name, &other] {
            assert!(fs::symlink_metadata(kept).is_ok(), "{}", kept.display());
        }
        assert!(folder.quiet.is_some());

        // The folder isn't listed while its time stays the same.
        let token = "12345678123456781234567812345678";
        let time = fs::metadata(&queue).unwrap().modified().unwrap();
        fs::write(path(token), body).unwrap();
        fs::File::open(&queue).unwrap().set_modified(time).unwrap();
        assert!(folder.pending(&disk).unwrap().is_none());
        fs::remove_file(path(token)).unwrap();
        assert!(folder.pending(&disk).unwrap().is_none());

        // Wine's file is empty for a moment. Writing it doesn't change the
        // folder, so the empty one must not make it quiet.
        fs::write(path(token), b"").unwrap();
        assert!(folder.pending(&disk).unwrap().is_none());
        fs::write(path(token), body).unwrap();
        let prompt = folder.pending(&disk).unwrap().unwrap();
        assert_eq!(prompt.token, token);
        prompt.answer(false).unwrap();
        assert!(folder.pending(&disk).unwrap().is_none());
        assert!(!path(token).exists() && prompt.response.exists());
    }

    #[test]
    fn questions_are_never_read_or_deleted_through_a_link() {
        let root = tempfile::tempdir().unwrap();
        let disk = root.path().join("disk.ext4");
        fs::create_dir_all(crate::vm_service::guest_settings_dir(&disk)).unwrap();
        let control = crate::vm_service::guest_control_dir(&disk);
        fs::create_dir_all(&control).unwrap();
        let elsewhere = root.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let file = elsewhere.join(format!("{}.json", "a".repeat(32)));
        fs::write(&file, b"{}").unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(500))
            .unwrap();
        std::os::unix::fs::symlink(&elsewhere, control.join("route-prompts")).unwrap();
        assert!(PromptFolder::default().pending(&disk).is_err());
        assert!(file.exists());
    }
}
