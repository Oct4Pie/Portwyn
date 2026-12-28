//! Signed prepared shaders. The UI and Play never wait on this worker.
use crate::network_path::Network;
use crate::refresh_schedule::Schedule;
use anyhow::{Context, Result, bail, ensure};
use portwyn_core::shader_package::{
    self, IndexEntry, PackageKey, legacy_app_id, legacy_title, local_file_stem, local_stem,
};
use portwyn_core::title_key::{Store, TitleKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Version 16 distinguishes an explicit per-game opt-in after global revocation.
pub const SHADER_PRIVACY_VERSION: u32 = 16;
static PREF_EDIT: Mutex<()> = Mutex::new(());
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    pub privacy_version: u32,
    pub download: bool,
    /// Portwyn Settings choice for games without their own Library choice.
    #[serde(default = "share_by_default")]
    pub share_default: bool,
    /// Per-game Library choices; a game absent here uses `share_default`.
    pub sharing: TitleChoices,
    /// The player answered the first-start sharing question or chose in
    /// Settings. Nothing is uploaded before that.
    #[serde(default)]
    pub share_decided: bool,
}
const fn share_by_default() -> bool {
    true
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            privacy_version: SHADER_PRIVACY_VERSION,
            download: true,
            share_default: share_by_default(),
            sharing: TitleChoices::default(),
            share_decided: false,
        }
    }
}
/// Whether Share shaders applies to this title. Steam only until the service
/// delivers v2 (store-keyed) packages and the curator accepts store keys.
#[must_use]
pub fn share_supported(title: &TitleKey) -> bool {
    title.shareable() && legacy_app_id(title).is_some()
}
impl Preferences {
    /// Whether this game's prepared shaders may be uploaded.
    #[must_use]
    pub fn shares(&self, title: &TitleKey) -> bool {
        share_supported(title)
            && self.share_decided
            && self
                .sharing
                .get(title)
                .copied()
                .unwrap_or(self.share_default)
    }
    /// Number of individually enabled games when all others are off.
    #[must_use]
    pub fn exceptions(&self) -> usize {
        if self.share_decided && !self.share_default {
            self.sharing
                .0
                .keys()
                .filter_map(|id| TitleKey::parse(id))
                .filter(|t| self.shares(t))
                .count()
        } else {
            0
        }
    }
    /// Explicit Off revokes every positive override. Explicit title exclusions survive.
    pub fn decide(&mut self, share: bool) {
        if !share {
            self.sharing.0.retain(|_, enabled| !*enabled);
        }
        self.share_default = share;
        self.share_decided = true;
    }
}
/// Per-title Library choices. On disk a Steam title keeps its bare app ID
/// (the guest and older apps read that); other stores use the title ID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TitleChoices(BTreeMap<String, bool>);
/// Something that names one title for [`TitleChoices`].
pub trait ChoiceTitle {
    fn choice_id(&self) -> Option<String>;
}
impl ChoiceTitle for TitleKey {
    fn choice_id(&self) -> Option<String> {
        Some(self.title_id())
    }
}
/// A canonical title ID.
impl ChoiceTitle for str {
    fn choice_id(&self) -> Option<String> {
        TitleKey::parse(self).map(|t| t.title_id())
    }
}
impl<T: ChoiceTitle + ?Sized> ChoiceTitle for &T {
    fn choice_id(&self) -> Option<String> {
        (**self).choice_id()
    }
}
impl TitleChoices {
    #[must_use]
    pub fn get<T: ChoiceTitle + ?Sized>(&self, title: &T) -> Option<&bool> {
        self.0.get(&title.choice_id()?)
    }
    pub fn insert<T: ChoiceTitle>(&mut self, title: T, choice: bool) {
        if let Some(id) = title.choice_id() {
            self.0.insert(id, choice);
        }
    }
    pub fn remove<T: ChoiceTitle + ?Sized>(&mut self, title: &T) -> Option<bool> {
        self.0.remove(&title.choice_id()?)
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}
impl Serialize for TitleChoices {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut titles: Vec<_> = self
            .0
            .iter()
            .filter_map(|(id, choice)| Some((TitleKey::parse(id)?, *choice)))
            .collect();
        // Steam first in app-ID order, as older apps wrote them.
        titles.sort_by_cached_key(|(t, _)| {
            (legacy_app_id(t).is_none(), legacy_app_id(t), t.title_id())
        });
        let mut map = serializer.serialize_map(Some(titles.len()))?;
        for (title, choice) in titles {
            map.serialize_entry(&local_stem(&title), &choice)?;
        }
        map.end()
    }
}
impl<'de> Deserialize<'de> for TitleChoices {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        BTreeMap::<String, bool>::deserialize(deserializer)?
            .into_iter()
            .map(|(id, choice)| {
                legacy_title(&id)
                    .or_else(|| TitleKey::parse(&id))
                    .map(|t| (t.title_id(), choice))
                    .ok_or_else(|| serde::de::Error::custom("invalid shader sharing title"))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}
/// # Errors
/// Refuses unreadable or ambiguous local preferences rather than enabling shares.
pub fn preferences(root: &Path) -> Result<Preferences> {
    Ok(consent_snapshot(root)?.0)
}

// The host atomically replaces the preferences file. Its identity identifies a consent
// period without sending a user identifier, timestamp, or new field to the service.
// Opening once binds both the decision and generation to the same file, including
// when Settings changes while an upload is in flight.
fn consent_snapshot(root: &Path) -> Result<(Preferences, String)> {
    use std::os::unix::fs::MetadataExt;
    let path = root.join("shader-preferences.json");
    if !path.try_exists()? {
        return Ok((Preferences::default(), String::new()));
    }
    crate::storage_retention::real_path(&path)?;
    let parent = portwyn_core::beneath::open_root(root)?;
    let file = portwyn_core::beneath::open_file(parent, "shader-preferences.json".as_ref())?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.len() <= 64 * 1024,
        "invalid shader preferences"
    );
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 64 * 1024, "oversize shader preferences");
    let mut p: Preferences = serde_json::from_slice(&bytes)?;
    if !p.share_default && p.privacy_version < SHADER_PRIVACY_VERSION {
        // Old Settings said Off even for retained opt-ins. Never interpret those
        // ambiguous records as permission. Players can opt in again by title.
        p.sharing.0.retain(|_, share| !*share);
    }
    if !p.share_decided && p.share_default {
        p.sharing.0.retain(|_, share| !*share);
    }
    p.share_decided |= !p.share_default;
    p.privacy_version = SHADER_PRIVACY_VERSION;
    let mut h = Sha256::new();
    h.update(m.ino().to_le_bytes());
    h.update(m.ctime().to_le_bytes());
    h.update(m.ctime_nsec().to_le_bytes());
    h.update(&bytes);
    Ok((p, format!("{:x}", h.finalize())))
}

fn refresh_handoff(root: &Path) -> Result<Preferences> {
    let _guard = PREF_EDIT
        .lock()
        .map_err(|_| anyhow::anyhow!("shader preference lock unavailable"))?;
    publish_current(root)
}

fn publish_current(root: &Path) -> Result<Preferences> {
    let (p, generation) = consent_snapshot(root)?;
    let mut guest = serde_json::to_value(&p)?;
    guest["share_generation"] = generation.into();
    crate::telemetry_store::atomic_json(&input(root).join("preferences.json"), &guest)?;
    Ok(p)
}

/// Change a single setting against the latest policy; never race an old snapshot
/// back into the guest handoff. Queued exports from the previous policy retire.
///
/// # Errors
/// Returns an error when the decision cannot be read, persisted or handed off.
pub fn edit(root: &Path, update: impl FnOnce(&mut Preferences)) -> Result<()> {
    let _edit = PREF_EDIT
        .lock()
        .map_err(|_| anyhow::anyhow!("shader preference lock unavailable"))?;
    let (mut p, before) = consent_snapshot(root)?;
    update(&mut p);
    p.privacy_version = SHADER_PRIVACY_VERSION;
    crate::telemetry_store::atomic_json(&root.join("shader-preferences.json"), &p)?;
    let (current, after) = consent_snapshot(root)?;
    // The on-disk decision is authoritative even if the guest is temporarily
    // unavailable. Try both local cleanup and guest notification even if one fails.
    wake(root);
    let published = publish_current(root);
    let cleanup = if before != after || (!current.share_default && current.exceptions() == 0) {
        discard_old_exports(root, &after)
    } else {
        Ok(())
    };
    published?;
    cleanup?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn save(root: &Path, p: &Preferences) -> Result<()> {
    edit(root, |current| current.clone_from(p))
}

fn discard_old_exports(root: &Path, generation: &str) -> Result<()> {
    let dir = shared(root).join("uploads");
    if !dir.try_exists()? {
        return Ok(());
    }
    crate::storage_retention::real_path(&dir)?;
    let prefix = format!("{generation}--");
    // A normal guest queue has at most 32 records. Anything beyond this
    // bounded eager pass is rejected individually by the uploader.
    for entry in fs::read_dir(dir)?.take(256) {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry.path().extension().is_some_and(|e| e == "upload")
            && !entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(&prefix))
        {
            unlink_share(root, &entry.file_name())?;
        }
    }
    Ok(())
}

fn currently_allowed(
    root: &Path,
    title: &TitleKey,
    generation: &str,
    stopped: &AtomicBool,
) -> bool {
    !generation.is_empty()
        && !stopped.load(Ordering::Acquire)
        && consent_snapshot(root).is_ok_and(|(p, g)| g == generation && p.shares(title))
}
pub(crate) fn input(root: &Path) -> PathBuf {
    root.join("machines/default/prepared-shaders")
}
fn read_handoff(root: &Path, relative: &Path, limit: u64) -> Result<Vec<u8>> {
    let parent = root.parent().context("missing handoff root")?;
    let trusted = portwyn_core::beneath::open_root(parent)?;
    let relative = Path::new(root.file_name().context("invalid handoff root")?).join(relative);
    let directory = portwyn_core::beneath::open_dirs(
        &trusted,
        relative.parent().context("invalid handoff name")?,
    )?;
    Ok(portwyn_core::beneath::read_file(
        &directory,
        relative.file_name().context("invalid handoff name")?,
        limit,
    )?)
}
fn shared(root: &Path) -> PathBuf {
    root.join("machines/default/dependency-downloads/prepared-shaders")
}
fn unlink_share(root: &Path, name: &std::ffi::OsStr) -> Result<()> {
    unlink_shared(root, "uploads", name)
}
fn unlink_shared(root: &Path, folder: &str, name: &std::ffi::OsStr) -> Result<()> {
    let parent = shared(root);
    let trusted = portwyn_core::beneath::open_root(parent.parent().context("missing share root")?)?;
    let directory =
        portwyn_core::beneath::open_dirs(&trusted, &Path::new("prepared-shaders").join(folder))?;
    ensure!(
        portwyn_core::beneath::is_component(name),
        "invalid share name"
    );
    rustix::fs::unlinkat(&directory, name, rustix::fs::AtFlags::empty())?;
    Ok(())
}
/// Removes a waiting share that can never be sent. The reason names a check,
/// never the share's contents.
fn retire_share(root: &Path, name: &std::ffi::OsStr, reason: &str) -> Result<()> {
    eprintln!("Shader sharing: removed a recording that can't be shared: {reason}");
    unlink_share(root, name)
}
static CHANGED: AtomicBool = AtomicBool::new(false);
#[must_use]
pub fn take_changed() -> bool {
    CHANGED.swap(false, Ordering::AcqRel)
}
pub(crate) fn cache(root: &Path) -> PathBuf {
    root.join("cache").join("prepared-shaders")
}
/// Installed builds from the guest's `builds.json`, by title ID. v1:
/// `{"schema_version":1,"games":{"570":"123"}}` (Steam only); v2:
/// `{"schema_version":2,"titles":{"steam-570":"123","epic-Sugar":"1.0.3"}}`.
#[derive(Debug, Default)]
pub(crate) struct Builds(BTreeMap<String, String>);
impl Builds {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            schema_version: u32,
            #[serde(default)]
            games: Option<BTreeMap<String, String>>,
            #[serde(default)]
            titles: Option<BTreeMap<String, String>>,
        }
        let wire: Wire = serde_json::from_slice(bytes)?;
        let (entries, title): (_, fn(&str) -> Option<TitleKey>) =
            match (wire.schema_version, wire.games, wire.titles) {
                (1, Some(games), None) => (games, legacy_title),
                (2, None, Some(titles)) => (titles, TitleKey::parse),
                _ => bail!("invalid installed game builds"),
            };
        ensure!(entries.len() <= 2000, "invalid installed game builds");
        // An entry this app can't read only means no package matches it.
        Ok(Self(
            entries
                .into_iter()
                .filter_map(|(id, build)| {
                    let title = title(&id)?.with_build(&build)?;
                    Some((title.title_id(), build))
                })
                .collect(),
        ))
    }
    fn read(root: &Path) -> Result<Self> {
        Self::parse(&read_handoff(
            &shared(root),
            Path::new("builds.json"),
            256 * 1024,
        )?)
    }
    pub(crate) fn build(&self, title: &TitleKey) -> Option<&str> {
        self.0.get(&title.title_id()).map(String::as_str)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct State {
    pub(crate) package: String,
    pub(crate) key: PackageKey,
    pub(crate) progress: u8,
    pub(crate) ready: bool,
}
/// One package per game and route: a game may run on two routes (DX11 and
/// DX12), and each needs its own package.
pub(crate) fn state_path(root: &Path, title: &TitleKey, route: &str) -> PathBuf {
    cache(root).join(format!("{}-{route}.json", local_file_stem(title)))
}
fn read_state(path: &Path) -> Option<State> {
    if fs::metadata(path).ok()?.len() > 8192 {
        return None;
    }
    let bytes = fs::read(path).ok().filter(|b| b.len() <= 8192)?;
    serde_json::from_slice(&bytes).ok()
}
pub(crate) fn state(root: &Path, title: &TitleKey, route: &str) -> Option<State> {
    let read = |path: PathBuf| {
        read_state(&path)
            .filter(|s| s.key.route == route && s.key.title.title_id() == title.title_id())
    };
    // Older apps kept one state per Steam game.
    read(state_path(root, title, route)).or_else(|| {
        legacy_app_id(title).and_then(|id| read(cache(root).join(format!("{id}.json"))))
    })
}
/// Names the cache folder a trimmed game had. Its next play makes it again.
fn trimmed_path(root: &Path, title: &TitleKey, route: &str) -> PathBuf {
    cache(root).join(format!("{}-{route}.trimmed", local_file_stem(title)))
}
/// The cache limit is about to remove the pieces in `record` from `folder`.
/// Install them again only once the game is played, or each start would
/// download and trim them.
pub(crate) fn wait_for_play(root: &Path, record: &Path, folder: &str) -> Result<()> {
    crate::telemetry_store::atomic_json(&record.with_extension("trimmed"), &folder)?;
    let path = record.with_extension("json");
    let Some(mut state) = read_state(&path) else {
        return Ok(());
    };
    // Linux skips a package with a result, and would replay one with a job.
    let name = format!("{}.json", state.package);
    let _ = fs::remove_file(input(root).join("jobs").join(&name));
    let _ = unlink_shared(root, "results", std::ffi::OsStr::new(&name));
    state.ready = false;
    state.progress = 0;
    crate::telemetry_store::atomic_json(&path, &state)
}
/// Whether this trimmed game hasn't been played since.
pub(crate) fn waits_for_play(root: &Path, title: &TitleKey, route: &str) -> bool {
    let Some(folder) = fs::read(trimmed_path(root, title, route))
        .ok()
        .filter(|bytes| bytes.len() <= 256)
        .and_then(|bytes| serde_json::from_slice::<String>(&bytes).ok())
    else {
        return false;
    };
    !["mesa", "metal", "vkr"].iter().any(|kind| {
        root.join("machines/default/shader-caches")
            .join(kind)
            .join(&folder)
            .is_dir()
    })
}
/// Whether this package is installed and its files are still there.
pub(crate) fn installed(root: &Path, title: &TitleKey, route: &str, package: &str) -> bool {
    !trimmed_path(root, title, route).exists()
        && state(root, title, route).is_some_and(|s| s.package == package && s.ready)
}
/// Save the state of a finished installation.
pub(crate) fn save_ready(root: &Path, mut state: State) -> Result<()> {
    state.progress = 90;
    state.ready = true;
    let (title, route) = (&state.key.title, &state.key.route);
    crate::telemetry_store::atomic_json(&state_path(root, title, route), &state)?;
    match fs::remove_file(trimmed_path(root, title, route)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}
/// Titles with a prepared shader record.
fn state_titles(root: &Path) -> std::collections::BTreeSet<String> {
    fs::read_dir(cache(root))
        .into_iter()
        .flatten()
        .flatten()
        .take(4096)
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.ends_with(".json") && !name.ends_with(".chunks.json")
        })
        .filter_map(|e| read_state(&e.path()))
        .map(|s| s.key.title.title_id())
        .collect()
}
/// Library status for a title: preparing while any route's package is,
/// then partly ready if any replay failed.
#[must_use]
pub fn status(root: &Path, title: &str) -> Option<String> {
    let title = TitleKey::parse(title)?;
    let states: Vec<State> = ROUTES
        .iter()
        .filter(|r| !waits_for_play(root, &title, r))
        .filter_map(|r| state(root, &title, r))
        .collect();
    if states.is_empty() || !preferences(root).ok()?.download {
        return None;
    }
    let identity = codegen()?;
    let runtime = RuntimeIdentity::read(&cache(root).join("runtime.json"))?;
    let builds = Builds::read(root).ok()?;
    states
        .iter()
        .filter(|s| matches(root, &s.key, &builds, &runtime, &identity))
        .map(|s| route_status(root, s))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, text)| text)
}
fn route_status(root: &Path, s: &State) -> (u8, String) {
    let name = PathBuf::from("results").join(format!("{}.json", s.package));
    let outcome = read_handoff(&shared(root), &name, 4096)
        .ok()
        .filter(|b| b.len() <= 4096)
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    match outcome
        .as_ref()
        .and_then(|v| v.get("status"))
        .and_then(serde_json::Value::as_str)
    {
        Some("ready") => (2, "Shaders ready".into()),
        Some("failed") => (1, "Shaders partly ready".into()),
        _ if s.ready => (0, "Preparing shaders… 90%".into()),
        _ => (0, format!("Preparing shaders… {}%", s.progress)),
    }
}
/// What a package's `runtime_sha256` may name. Older keys name the whole
/// runtime package; current keys name the route's shader runtime identity,
/// which only the graphics components that shape shaders change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeIdentity {
    pub package_sha256: String,
    /// Route → identity, from `guest-graphics-provenance.json`.
    #[serde(default)]
    pub shader: BTreeMap<String, String>,
}
impl RuntimeIdentity {
    /// The bundle's identity. A bundle without a valid shader runtime record
    /// matches only packages keyed on its exact runtime package.
    #[must_use]
    pub fn new(package_sha256: String, provenance: &Path) -> Self {
        let shader = fs::read(provenance)
            .ok()
            .filter(|b| b.len() <= 4 * 1024 * 1024)
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| Self::shader_routes(v.get("shader_runtime")?))
            .unwrap_or_default();
        Self {
            package_sha256,
            shader,
        }
    }
    fn shader_routes(value: &serde_json::Value) -> Option<BTreeMap<String, String>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Record {
            schema_version: u32,
            routes: BTreeMap<String, String>,
        }
        let record: Record = serde_json::from_value(value.clone()).ok()?;
        (record.schema_version == 1
            && record.routes.len() == ROUTES.len()
            && record.routes.iter().all(|(route, id)| {
                ROUTES.contains(&route.as_str())
                    && id.len() == 64
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }))
        .then_some(record.routes)
    }
    /// Reads the worker's record; a bare string is the older package-only form.
    fn read(path: &Path) -> Option<Self> {
        let bytes = fs::read(path).ok().filter(|b| b.len() <= 64 * 1024)?;
        serde_json::from_slice(&bytes).ok().or_else(|| {
            Some(Self {
                package_sha256: serde_json::from_slice(&bytes).ok()?,
                shader: BTreeMap::new(),
            })
        })
    }
    /// The route's shader identity, for tagging shared recordings.
    #[must_use]
    pub fn shader_for(&self, route: &str) -> Option<&str> {
        self.shader.get(route).map(String::as_str)
    }
    fn accepts(&self, key: &PackageKey) -> bool {
        key.runtime_sha256 == self.package_sha256
            || self.shader_for(&key.route) == Some(key.runtime_sha256.as_str())
    }
}
const ROUTES: [&str; 3] = [
    "dxvk-kosmickrisp",
    "vkd3d-proton-kosmickrisp",
    "venus-kosmickrisp",
];
#[derive(Deserialize)]
pub(crate) struct Codegen {
    pub(crate) codegen_identity: String,
    pub(crate) converter_sha256: String,
}
fn codegen() -> Option<Codegen> {
    serde_json::from_slice(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/shader-codegen.json"
    )))
    .ok()
}
fn route_matches(root: &Path, key: &PackageKey) -> bool {
    let file = root.join("machines/default/guest-settings/graphics-title-routes.json");
    let Some(bytes) = fs::read(file).ok().filter(|b| b.len() <= 4 * 1024 * 1024) else {
        return false;
    };
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let title = doc.get("titles").and_then(|v| {
        legacy_app_id(&key.title)
            .and_then(|id| v.get(id.to_string()))
            .or_else(|| v.get(key.title.title_id()))
    });
    let Some(profiles) = (if let Some(title) = title {
        title.get("profiles")
    } else {
        doc.get("profiles")
    }) else {
        return false;
    };
    let apis: &[&str] = match key.route.as_str() {
        "dxvk-kosmickrisp" => &["D3D8", "D3D9", "D3D10", "D3D11"],
        "vkd3d-proton-kosmickrisp" => &["D3D12"],
        "venus-kosmickrisp" => &["VULKAN"],
        _ => return false,
    };
    apis.iter().all(|api| {
        profiles
            .get(format!("PORTWYN_API_{api}_PROFILE"))
            .and_then(serde_json::Value::as_str)
            == Some(&key.route)
    })
}
/// The package fits this game build, runtime and shader compiler.
fn current(
    key: &PackageKey,
    builds: &Builds,
    runtime: &RuntimeIdentity,
    identity: &Codegen,
) -> bool {
    runtime.accepts(key)
        && key.codegen_identity == identity.codegen_identity
        && key.converter_sha256 == identity.converter_sha256
        && key
            .title
            .build()
            .is_some_and(|b| builds.build(&key.title) == Some(b))
}
pub(crate) fn matches(
    root: &Path,
    key: &PackageKey,
    builds: &Builds,
    runtime: &RuntimeIdentity,
    identity: &Codegen,
) -> bool {
    current(key, builds, runtime, identity) && route_matches(root, key)
}
fn name_key(name: &str) -> String {
    let hash = name.bytes().fold(14_695_981_039_346_656_037u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211)
    });
    format!("app-{hash:016x}")
}
/// The captured program's name selects the AIR cache directory.
pub(crate) fn application_name(profile: &[u8]) -> Result<String> {
    let profile: serde_json::Value = serde_json::from_slice(profile)?;
    let name = profile
        .get("application")
        .and_then(|v| v.get("name"))
        .and_then(serde_json::Value::as_str)
        .context("missing shader application")?;
    ensure!(
        !name.is_empty()
            && name.len() <= 255
            && name.bytes().all(|b| b.is_ascii_graphic() || b == b' '),
        "invalid shader application"
    );
    Ok(name.to_owned())
}
pub(crate) fn air_root(root: &Path, name: &str) -> Result<PathBuf> {
    let parent = root.join("machines/default/shader-caches/mesa");
    let stem = name_key(name);
    crate::private_storage::private_dir(&parent)?;
    let size = |path: &Path| -> u64 {
        fs::read_dir(path.join("mesa_shader_cache"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|d| fs::read_dir(d.path()).ok())
            .flatten()
            .flatten()
            .filter_map(|f| f.metadata().ok())
            .filter(std::fs::Metadata::is_file)
            .map(|m| m.len())
            .sum()
    };
    let mut chosen = parent.join(&stem);
    let mut bytes = size(&chosen);
    for entry in fs::read_dir(&parent)?.take(1024) {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&(stem.clone() + "-fast-")) && entry.file_type()?.is_dir() {
            let n = size(&entry.path());
            if n > bytes {
                chosen = entry.path();
                bytes = n;
            }
        }
    }
    Ok(chosen)
}
fn install(
    root: &Path,
    path: &Path,
    entry: &IndexEntry,
    public_key: &str,
    allowed: &dyn Fn() -> bool,
) -> Result<()> {
    let mut file = fs::File::open(path)?;
    let (manifest, offsets) = shader_package::verify_package(&mut file, &entry.key, public_key)?;
    ensure!(
        manifest.pipeline_count > 0 && manifest.pipeline_count == entry.pipeline_count,
        "prepared shader pipeline count mismatch"
    );
    let profile_name = format!(
        "recordings/{}/profile.json",
        entry.key.device_profile_sha256
    );
    let index = manifest
        .files
        .iter()
        .position(|f| f.path == profile_name)
        .context("missing device profile")?;
    file.seek(SeekFrom::Start(offsets[index]))?;
    let mut profile = Vec::new();
    file.by_ref()
        .take(manifest.files[index].size.min(1024 * 1024 + 1))
        .read_to_end(&mut profile)?;
    ensure!(
        profile.len() <= 1024 * 1024
            && format!("{:x}", Sha256::digest(&profile)) == entry.key.device_profile_sha256,
        "device profile mismatch"
    );
    let air = air_root(root, &application_name(&profile)?)?;
    let package = input(root).join("packages").join(&entry.sha256);
    let targets: Vec<PathBuf> = manifest
        .files
        .iter()
        .map(|member| match member.path.strip_prefix("air/") {
            Some(relative) => air.join(relative),
            None => package.join(&member.path),
        })
        .collect();
    let record = air_record_path(root, &entry.key.title, &entry.key.route);
    let previous = InstalledAir::read(&record);
    let mut owned = InstalledAir::default();
    owned.claim(root, targets.iter(), &previous);
    previous.with(&owned).save(&record)?;
    for ((member, offset), target) in manifest.files.iter().zip(offsets).zip(&targets) {
        ensure!(allowed(), "prepared shader operation cancelled");
        let parent = target.parent().context("invalid shader member")?;
        crate::private_storage::private_dir(parent)?;
        crate::storage_retention::real_path(target)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut out = tempfile::NamedTempFile::new_in(parent)?;
        ensure!(
            std::io::copy(&mut file.by_ref().take(member.size), out.as_file_mut())? == member.size,
            "shader member truncated"
        );
        if let Err(error) = out.persist_noclobber(target) {
            ensure!(
                error.error.kind() == std::io::ErrorKind::AlreadyExists,
                "shader installation failed"
            );
        }
    }
    // Recordings stay in this private job queue, never in the launch-barrier
    // recording directory. Only the native guest replayer consumes them.
    crate::telemetry_store::atomic_json(
        &input(root)
            .join("jobs")
            .join(format!("{}.json", entry.sha256)),
        &guest_job(&entry.sha256, &entry.key),
    )?;
    supersede(root, &entry.key, &entry.sha256, &previous, &owned)
}
/// AIR entries Portwyn wrote for one title and route, relative to the Mesa
/// cache root. A superseded package takes back only these, never entries the
/// game compiled itself.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InstalledAir {
    files: std::collections::BTreeSet<String>,
}
fn mesa_root(root: &Path) -> PathBuf {
    root.join("machines/default/shader-caches/mesa")
}
pub(crate) fn air_record_path(root: &Path, title: &TitleKey, route: &str) -> PathBuf {
    cache(root).join(format!("{}-{route}.air", local_file_stem(title)))
}
/// `app-…/mesa_shader_cache/xx/…`, the only shape a record may name.
fn owned_air_path(relative: &str) -> bool {
    relative.split_once('/').is_some_and(|(directory, rest)| {
        directory.starts_with("app-")
            && directory
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && shader_package::valid_path(&format!("air/{rest}"))
    })
}
impl InstalledAir {
    /// Whether any file is in this folder of the Mesa cache.
    pub(crate) fn uses(&self, folder: &str) -> bool {
        self.files
            .iter()
            .any(|file| file.split('/').next() == Some(folder))
    }
    pub(crate) fn read(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .filter(|b| b.len() <= 64 * 1024 * 1024)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        crate::telemetry_store::atomic_json(path, self)
    }
    /// Claims the AIR targets about to be written: new files, and files an
    /// earlier package of this title and route already owned.
    pub(crate) fn claim<'a>(
        &mut self,
        root: &Path,
        targets: impl Iterator<Item = &'a PathBuf>,
        previous: &Self,
    ) {
        let base = mesa_root(root);
        for target in targets {
            let Some(relative) = target
                .strip_prefix(&base)
                .ok()
                .and_then(Path::to_str)
                .filter(|r| owned_air_path(r))
            else {
                continue;
            };
            if !target.exists() || previous.files.contains(relative) {
                self.files.insert(relative.to_owned());
            }
        }
    }
    /// Both records, kept while an installation is under way.
    pub(crate) fn with(&self, other: &Self) -> Self {
        Self {
            files: self.files.union(&other.files).cloned().collect(),
        }
    }
    /// Removes the owned entries `keep` doesn't list.
    pub(crate) fn remove_except(&self, root: &Path, keep: &Self) -> usize {
        let base = mesa_root(root);
        self.files
            .difference(&keep.files)
            .filter(|r| owned_air_path(r) && fs::remove_file(base.join(r)).is_ok())
            .count()
    }
}
/// Retires what the title and route's earlier packages left: AIR entries the
/// new one doesn't carry, guest jobs and recordings.
pub(crate) fn supersede(
    root: &Path,
    key: &PackageKey,
    package: &str,
    previous: &InstalledAir,
    owned: &InstalledAir,
) -> Result<()> {
    owned.save(&air_record_path(root, &key.title, &key.route))?;
    let removed = previous.remove_except(root, owned);
    if removed > 0 {
        eprintln!(
            "Prepared shaders: game {} {} removed {removed} superseded entries",
            key.title, key.route
        );
    }
    retire_jobs(root, key, Some(package));
    Ok(())
}
fn package_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}
pub(crate) fn remove_recordings(root: &Path, package: &str) {
    if package_id(package) {
        let _ = fs::remove_dir_all(input(root).join("packages").join(package));
    }
}
/// Removes guest jobs and recordings of this title and route other than `keep`.
pub(crate) fn retire_jobs(root: &Path, key: &PackageKey, keep: Option<&str>) {
    let jobs = input(root).join("jobs");
    for item in fs::read_dir(&jobs)
        .into_iter()
        .flatten()
        .flatten()
        .take(4096)
    {
        let path = item.path();
        let Some(package) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| package_id(s))
        else {
            continue;
        };
        if path.extension().is_none_or(|e| e != "json") || keep == Some(package) {
            continue;
        }
        let Some(job) = fs::read(&path)
            .ok()
            .filter(|b| b.len() <= 4096)
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        else {
            continue;
        };
        let mine = guest_job(package, key);
        if ["steam_app_id", "title_id", "route"]
            .iter()
            .all(|f| job.get(f) == mine.get(f))
        {
            let _ = fs::remove_file(&path);
            remove_recordings(root, package);
        }
    }
}
/// Takes back packages whose game build, runtime or shader compiler no longer
/// match. A route switched in Settings keeps its package for switching back.
fn retire_stale(root: &Path, builds: &Builds, runtime: &RuntimeIdentity, identity: &Codegen) {
    let fits = |key: &PackageKey| current(key, builds, runtime, identity);
    for item in fs::read_dir(cache(root))
        .into_iter()
        .flatten()
        .flatten()
        .take(4096)
    {
        let path = item.path();
        let name = item.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".json") || name.ends_with(".chunks.json") {
            continue;
        }
        let Some(stale) = read_state(&path).filter(|s| !fits(&s.key)) else {
            continue;
        };
        let (title, route) = (&stale.key.title, &stale.key.route);
        let keep = state(root, title, route)
            .filter(|s| s.package != stale.package && fits(&s.key))
            .map(|s| s.package);
        eprintln!(
            "Prepared shaders: game {title} {route} package {} no longer matches; removing it",
            stale.package.get(..12).unwrap_or(&stale.package)
        );
        retire_jobs(root, &stale.key, keep.as_deref());
        remove_recordings(root, &stale.package);
        if path == state_path(root, title, route) {
            let record = air_record_path(root, title, route);
            InstalledAir::read(&record).remove_except(root, &InstalledAir::default());
            let _ = fs::remove_file(record);
            let _ = fs::remove_file(crate::prepared_pieces::installed_path(root, title, route));
        }
        let _ = fs::remove_file(&path);
    }
}
/// The guest replayer's job. Steam keeps schema 1 (`steam_app_id`); other
/// stores use schema 2 with the canonical `title_id`.
pub(crate) fn guest_job(package: &str, key: &PackageKey) -> serde_json::Value {
    match legacy_app_id(&key.title) {
        Some(app) => {
            serde_json::json!({"schema_version":1,"package":package,"steam_app_id":app,"build_id":key.build_id(),"route":key.route,"profile":key.device_profile_sha256})
        }
        None => {
            serde_json::json!({"schema_version":2,"package":package,"title_id":key.title.title_id(),"build_id":key.build_id(),"route":key.route,"profile":key.device_profile_sha256})
        }
    }
}
#[allow(clippy::too_many_lines)] // Authenticate index, select, stream, authenticate, then install.
fn cycle(
    root: &Path,
    runtime: &RuntimeIdentity,
    identity: &Codegen,
    stopped: &AtomicBool,
    retries: &mut Retries,
    gate: &mut Gate,
) -> Result<()> {
    let pref = refresh_handoff(root)?;
    if let Err(error) = upload_shares(root, stopped, Some(runtime)) {
        eprintln!("Shader sharing: {error:#}");
    }
    if !pref.download || !gate.open(inputs(root), Instant::now()) {
        return Ok(());
    }
    let allowed =
        || !stopped.load(Ordering::Acquire) && preferences(root).is_ok_and(|p| p.download);
    let builds = Builds::read(root)?;
    retire_stale(root, &builds, runtime, identity);
    let directory = cache(root);
    crate::private_storage::private_dir(&directory)?;
    let index_path = directory.join("index.json");
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let pieced_path = directory.join("index2.json");
    let schedule = Schedule::new(directory.join("attempt.json"), 3600);
    schedule.run(now, &allowed, || {
        // The piece index lets updates fetch only what is new; a service
        // without it keeps serving whole packages.
        let pieced = crate::service_download::fetch(
            &directory,
            "/v1/shaders/index2",
            2 * 1024 * 1024,
            &allowed,
        )
        .ok()
        .filter(|file| {
            fs::read(file.path()).is_ok_and(|bytes| {
                shader_package::verify_pieced_index(&bytes, shader_package::PUBLIC_KEY).is_ok()
            })
        });
        if let Some(file) = pieced {
            file.persist(&pieced_path)?;
        } else {
            let file = crate::service_download::fetch(
                &directory,
                "/v1/shaders/index",
                2 * 1024 * 1024,
                &allowed,
            )?;
            shader_package::verify_index(&fs::read(file.path())?, shader_package::PUBLIC_KEY)?;
            file.persist(&index_path)?;
        }
        Ok(())
    })?;
    if crate::network_path::current() == Network::Missing {
        return Ok(());
    }
    if let Ok(pieced) = fs::read(&pieced_path)
        .map_err(anyhow::Error::from)
        .and_then(|b| shader_package::verify_pieced_index(&b, shader_package::PUBLIC_KEY))
    {
        return crate::prepared_pieces::run(
            root, &directory, &pieced, &builds, runtime, identity, &allowed, retries,
        );
    }
    let index = shader_package::verify_index(&fs::read(index_path)?, shader_package::PUBLIC_KEY)?;
    // One best package per game and route. Do not alternate forever between
    // two curator captures with distinct device profiles for the same title.
    let mut selected: BTreeMap<(String, &str), &IndexEntry> = BTreeMap::new();
    for entry in index
        .packages
        .iter()
        .filter(|e| matches(root, &e.key, &builds, runtime, identity))
    {
        let slot = (entry.key.title.title_id(), entry.key.route.as_str());
        if selected.get(&slot).is_none_or(|old| {
            (entry.pipeline_count, &entry.sha256) > (old.pipeline_count, &old.sha256)
        }) {
            selected.insert(slot, entry);
        }
    }
    let mut first_error = Ok(());
    for entry in selected.values() {
        let (title, route) = (&entry.key.title, &entry.key.route);
        if installed(root, title, route, &entry.sha256) || waits_for_play(root, title, route) {
            continue;
        }
        let result = retries.attempt(&entry.sha256, &allowed, || {
            install_whole(root, &directory, entry, &allowed)
        });
        first_error = first_error.and(result);
    }
    first_error
}

/// Packages that failed, and when each may be tried again.
#[derive(Default)]
pub(crate) struct Retries(BTreeMap<String, (u32, Instant)>);
impl Retries {
    /// Run `work` unless this package failed too recently. A failure waits a
    /// minute, then twice as long each time, up to an hour.
    pub(crate) fn attempt(
        &mut self,
        package: &str,
        allowed: &dyn Fn() -> bool,
        work: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let failures = match self.0.get(package) {
            Some((_, after)) if Instant::now() < *after => return Ok(()),
            Some((failures, _)) => *failures,
            None => 0,
        };
        let result = work();
        if result.is_ok() {
            self.0.remove(package);
        } else if allowed() {
            let wait = Duration::from_secs((60u64 << failures.min(6)).min(3600));
            self.0
                .insert(package.to_owned(), (failures + 1, Instant::now() + wait));
        }
        result
    }
}

type Stamp = Option<(SystemTime, u64)>;
fn inputs(root: &Path) -> [Stamp; 4] {
    let stamp = |path: &Path| {
        let metadata = fs::metadata(path).ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    };
    let newest_session = fs::read_dir(root.join("Logs"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .max();
    [
        stamp(&root.join("shader-preferences.json")),
        stamp(&shared(root).join("builds.json")),
        stamp(&cache(root)),
        newest_session.and_then(|path| stamp(&path)),
    ]
}

/// Skips the package check while nothing it reads has changed. It still runs
/// once a minute for the hourly index, retries and route choices.
#[derive(Default)]
struct Gate(Option<([Stamp; 4], Instant)>);
impl Gate {
    fn open(&mut self, inputs: [Stamp; 4], now: Instant) -> bool {
        if self.0.is_some_and(|(seen, at)| {
            seen == inputs && now.duration_since(at) < Duration::from_secs(60)
        }) {
            return false;
        }
        self.0 = Some((inputs, now));
        true
    }
}

fn install_whole(
    root: &Path,
    directory: &Path,
    entry: &IndexEntry,
    allowed: &dyn Fn() -> bool,
) -> Result<()> {
    crate::storage_capacity::require_available_bytes(
        root,
        entry
            .size
            .saturating_mul(3)
            .saturating_add(512 * 1024 * 1024),
        "prepare shaders",
    )?;
    let replaced = state(root, &entry.key.title, &entry.key.route)
        .map(|s| s.package)
        .filter(|p| *p != entry.sha256);
    let mut state = State {
        package: entry.sha256.clone(),
        key: entry.key.clone(),
        progress: 0,
        ready: false,
    };
    crate::telemetry_store::atomic_json(
        &state_path(root, &entry.key.title, &entry.key.route),
        &state,
    )?;
    let file = crate::service_download::fetch(
        directory,
        &format!("/v1/shaders/packages/{}", entry.sha256),
        entry.size,
        allowed,
    )?;
    ensure!(
        file.as_file().metadata()?.len() == entry.size,
        "shader package size mismatch"
    );
    let mut hash = Sha256::new();
    std::io::copy(&mut file.reopen()?, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()) == entry.sha256,
        "shader package hash mismatch"
    );
    state.progress = 60;
    crate::telemetry_store::atomic_json(
        &state_path(root, &entry.key.title, &entry.key.route),
        &state,
    )?;
    install(
        root,
        file.path(),
        entry,
        shader_package::PUBLIC_KEY,
        allowed,
    )?;
    if let Some(old) = replaced {
        remove_recordings(root, &old);
    }
    save_ready(root, state)
}

/// Explicit curator installation into a separately named test root. Production
/// downloads use the same verifier and installer, with the signed index key.
/// # Errors
/// Refuses personal roots, mismatched builds/routes/components or bad packages.
pub fn install_package(root: &Path, path: &Path, runtime: &RuntimeIdentity) -> Result<()> {
    ensure!(
        root.is_absolute() && root.is_dir() && !root.join(".portwyn-personal-state").exists(),
        "curator installation requires a disposable application-support root"
    );
    let identity = codegen().context("this app has no prepared shader identity")?;
    let mut source = fs::File::open(path)?;
    let size = source.metadata()?.len();
    ensure!(
        size <= shader_package::MAX_PACKAGE,
        "shader package too large"
    );
    let mut header = [0u8; 12];
    source.read_exact(&mut header)?;
    ensure!(
        &header[..8] == shader_package::MAGIC,
        "invalid shader package"
    );
    let length = usize::try_from(u32::from_le_bytes(header[8..].try_into()?))?;
    ensure!(
        length <= shader_package::MAX_MANIFEST * 2,
        "shader package manifest too large"
    );
    let mut bytes = vec![0u8; length];
    source.read_exact(&mut bytes)?;
    let manifest: shader_package::PackageManifest = serde_json::from_slice(
        &shader_package::verify_document(&bytes, shader_package::PUBLIC_KEY)?,
    )?;
    source.rewind()?;
    let mut hash = Sha256::new();
    std::io::copy(&mut source, &mut hash)?;
    let entry = IndexEntry {
        key: manifest.key,
        size,
        sha256: format!("{:x}", hash.finalize()),
        pipeline_count: manifest.pipeline_count,
    };
    let builds = Builds::read(root)?;
    ensure!(
        matches(root, &entry.key, &builds, runtime, &identity),
        "shader package doesn't match this game build, route or runtime"
    );
    install(root, path, &entry, shader_package::PUBLIC_KEY, &|| true)?;
    crate::telemetry_store::atomic_json(
        &state_path(root, &entry.key.title, &entry.key.route),
        &State {
            package: entry.sha256,
            key: entry.key,
            progress: 90,
            ready: true,
        },
    )
}

/// Upload header. Schema 1: `steam_app_id`, `build_id`; schema 2:
/// `store`, `store_app_id`, `build_id`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareWire {
    schema_version: u32,
    #[serde(default)]
    steam_app_id: Option<u32>,
    #[serde(default)]
    store: Option<Store>,
    #[serde(default)]
    store_app_id: Option<String>,
    build_id: String,
    route: String,
    profile_sha256: String,
    files: Vec<shader_package::PackageFile>,
}
struct Share {
    /// With the build the recording was made on.
    title: TitleKey,
    route: String,
    profile_sha256: String,
    files: Vec<shader_package::PackageFile>,
}
fn uncompressed_recording(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.starts_with(b"\x81FOSSILIZEDB\0\0\0\x06"),
        "invalid shared recording"
    );
    let mut at = 16usize;
    let mut keys = std::collections::BTreeSet::new();
    let mut applications = 0;
    while at < bytes.len() {
        let header = bytes
            .get(at..at + 56)
            .context("truncated shared recording")?;
        ensure!(
            header[..40].iter().all(u8::is_ascii_hexdigit),
            "invalid recording entry"
        );
        let tag = u128::from_str_radix(std::str::from_utf8(&header[..24])?, 16)?;
        let word = |offset| {
            u32::from_le_bytes(header[offset..offset + 4].try_into().expect("fixed header"))
        };
        ensure!(
            tag < 11
                && word(44) == 1
                && word(48) == 0
                && word(40) == word(52)
                && keys.len() < 250_000
                && keys.insert(header[..40].to_vec()),
            "shared recording must be uncompressed, bounded and unique"
        );
        applications += usize::from(tag == 0);
        at = at
            .checked_add(56)
            .and_then(|n| n.checked_add(word(40) as usize))
            .context("recording overflow")?;
        ensure!(at <= bytes.len(), "truncated shared recording payload");
    }
    ensure!(
        applications == 1,
        "shared recording must have one captured device"
    );
    Ok(())
}
fn share_metadata(bytes: &[u8]) -> Result<Share> {
    ensure!(
        bytes.len() >= 12 && bytes.len() <= 64 * 1024 * 1024 && &bytes[..8] == b"PWYSUPL1",
        "invalid shader share"
    );
    let length = usize::try_from(u32::from_le_bytes(bytes[8..12].try_into()?))?;
    ensure!(
        length <= 16384 && 12 + length <= bytes.len(),
        "invalid shader share metadata"
    );
    let wire: ShareWire = serde_json::from_slice(&bytes[12..12 + length])?;
    let title = match (
        wire.schema_version,
        wire.steam_app_id,
        wire.store,
        wire.store_app_id,
    ) {
        (1, Some(id), None, None) => TitleKey::steam(id),
        (2, None, Some(store), Some(id)) => TitleKey::new(store, &id),
        _ => None,
    }
    .and_then(|t| t.with_build(&wire.build_id))
    .filter(TitleKey::shareable);
    let metadata = Share {
        title: title.context("invalid shader share identity")?,
        route: wire.route,
        profile_sha256: wire.profile_sha256,
        files: wire.files,
    };
    ensure!(metadata.files.len() == 3, "invalid shader share identity");
    ensure!(
        matches!(
            metadata.route.as_str(),
            "dxvk-kosmickrisp" | "vkd3d-proton-kosmickrisp" | "venus-kosmickrisp"
        ),
        "invalid shader share build/route"
    );
    let mut offset = 12 + length;
    for (member, name) in
        metadata
            .files
            .iter()
            .zip(["profile.json", "complete.json", "recording.foz"])
    {
        ensure!(
            member.path == name && member.size > 0 && member.size <= 64 * 1024 * 1024,
            "invalid shader share member"
        );
        let end = offset
            .checked_add(usize::try_from(member.size)?)
            .context("shader share overflow")?;
        ensure!(
            end <= bytes.len()
                && format!("{:x}", Sha256::digest(&bytes[offset..end])) == member.sha256,
            "shader share hash mismatch"
        );
        if name == "profile.json" {
            ensure!(
                member.sha256 == metadata.profile_sha256,
                "shader share profile mismatch"
            );
        }
        if name == "recording.foz" {
            uncompressed_recording(&bytes[offset..end])?;
        }
        offset = end;
    }
    ensure!(offset == bytes.len(), "shader share trailing bytes");
    Ok(metadata)
}
/// One bounded upload of a shared recording, tagged with the sender's shader
/// runtime identity for its route when known.
fn share_command(endpoint: &str, tag: Option<&str>) -> std::process::Command {
    let mut command = portwyn_host_tools::env::command("/usr/bin/curl");
    command.args([
        "--disable",
        "--silent",
        "--fail",
        "--proto",
        crate::telemetry_upload::curl_protocol(endpoint),
        "--connect-timeout",
        "5",
        "--max-time",
        "120",
        "--max-redirs",
        "0",
        "--request",
        "POST",
        "--header",
        "Content-Type: application/octet-stream",
        "--data-binary",
        "@-",
        "--write-out",
        "%{http_code}",
        "--output",
        "/dev/null",
    ]);
    // The curator keeps recordings whose translator matches the runtime
    // it prepares for; untagged ones are left out by default.
    if let Some(id) = tag {
        command
            .arg("--header")
            .arg(format!("X-Portwyn-Shader-Runtime: {id}"));
    }
    command.arg(endpoint);
    command
}
fn upload_shares(
    root: &Path,
    stopped: &AtomicBool,
    runtime: Option<&RuntimeIdentity>,
) -> Result<()> {
    let directory = shared(root).join("uploads");
    if crate::telemetry_store::uploads_disabled(root) || !directory.try_exists()? {
        return Ok(());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let attempt = cache(root).join("share-attempt.json");
    let last = fs::read(&attempt)
        .ok()
        .and_then(|b| serde_json::from_slice::<u64>(&b).ok())
        .unwrap_or(0);
    if now.saturating_sub(last) < 60 {
        return Ok(());
    }
    for item in fs::read_dir(directory)?.take(32) {
        let item = item?;
        let path = item.path();
        if !item.file_type()?.is_file() || path.extension().is_none_or(|s| s != "upload") {
            continue;
        }
        crate::storage_retention::real_path(&path)?;
        // A share that can never be sent is removed so later ones still go.
        if item.metadata()?.len() > 64 * 1024 * 1024 {
            retire_share(root, &item.file_name(), "too large")?;
            continue;
        }
        let (pref, generation) = consent_snapshot(root)?;
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let Some((epoch, claimed)) = stem.split_once("--") else {
            unlink_share(root, &item.file_name())?;
            continue;
        };
        if !pref.share_decided || epoch != generation || generation.is_empty() {
            unlink_share(root, &item.file_name())?;
            continue;
        }
        let bytes = read_handoff(
            &shared(root),
            &PathBuf::from("uploads").join(item.file_name()),
            64 * 1024 * 1024,
        )?;
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let metadata = match share_metadata(&bytes) {
            Ok(_) if claimed != hash => {
                retire_share(root, &item.file_name(), "file name doesn't match contents")?;
                continue;
            }
            Ok(metadata) => metadata,
            Err(_) => {
                retire_share(root, &item.file_name(), "invalid recording")?;
                continue;
            }
        };
        let allowed = || currently_allowed(root, &metadata.title, &generation, stopped);
        if stopped.load(Ordering::Acquire) {
            break;
        }
        if !allowed() {
            unlink_share(root, &item.file_name())?;
            continue;
        }
        let receipt = cache(root).join("shared").join(format!("{hash}.json"));
        if receipt.try_exists()? {
            unlink_share(root, &item.file_name())?;
            continue;
        }
        if let Some(rule) = crate::shader_hygiene::scan(bytes.as_slice())? {
            retire_share(root, &item.file_name(), &format!("privacy check: {rule}"))?;
            continue;
        }
        crate::telemetry_store::atomic_json(&attempt, &now)?;
        let endpoint = format!(
            "{}/v1/shaders/uploads",
            crate::service_download::base().context("service unavailable")?
        );
        let mut command = share_command(
            &endpoint,
            runtime.and_then(|r| r.shader_for(&metadata.route)),
        );
        let status = crate::telemetry_store::run_curl(
            &mut command,
            &bytes,
            &allowed,
            Duration::from_secs(121),
        )?;
        // The service refuses this share for good; keep the queue moving.
        if (400..500).contains(&status) && ![408, 425, 429].contains(&status) {
            retire_share(root, &item.file_name(), &format!("refused ({status})"))?;
            continue;
        }
        ensure!(status == 201, "shader share retained for retry");
        crate::telemetry_store::atomic_json(&receipt, &now)?;
        unlink_share(root, &item.file_name())?;
        break;
    }
    Ok(())
}
#[derive(Default)]
struct Control {
    stop: AtomicBool,
    finished: AtomicBool,
    woken: Mutex<bool>,
    signal: Condvar,
}
impl Control {
    fn wake(&self) {
        if let Ok(mut woken) = self.woken.lock() {
            *woken = true;
        }
        self.signal.notify_all();
    }
    fn wait(&self, time: Duration) {
        let Ok(woken) = self.woken.lock() else {
            std::thread::sleep(time);
            return;
        };
        if let Ok((mut woken, _)) = self.signal.wait_timeout_while(woken, time, |woken| !*woken) {
            *woken = false;
        }
    }
}
/// Only a running machine changes what the worker reads every few seconds.
static MACHINE_RUNNING: AtomicBool = AtomicBool::new(false);
pub fn set_machine_running(root: &Path, running: bool) {
    if MACHINE_RUNNING.swap(running, Ordering::AcqRel) != running {
        wake(root);
    }
}
fn wake(root: &Path) {
    if let Some(control) = WORKERS
        .get()
        .and_then(|workers| workers.lock().ok()?.get(root).cloned())
    {
        control.wake();
    }
}
static WORKERS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Control>>>> = OnceLock::new();
pub fn start(root: PathBuf, runtime: RuntimeIdentity) {
    let Some(identity) = codegen() else { return };
    // Without the service only the games' own shaders are prepared.
    let online = crate::service_download::base().is_some();
    let control = Arc::new(Control::default());
    let Ok(mut workers) = WORKERS.get_or_init(Mutex::default).lock() else {
        return;
    };
    if workers.contains_key(&root) {
        return;
    }
    workers.insert(root.clone(), control.clone());
    drop(workers);
    let failed_control = control.clone();
    let spawned = std::thread::Builder::new()
        .name("portwyn-prepared-shaders".into())
        .spawn(move || {
            let _ =
                crate::telemetry_store::atomic_json(&cache(&root).join("runtime.json"), &runtime);
            if let Err(error) = refresh_handoff(&root).and_then(|_| {
                let (_, epoch) = consent_snapshot(&root)?;
                discard_old_exports(&root, &epoch)
            }) {
                eprintln!("Shader sharing: {error:#}");
            }
            let mut previous = Vec::new();
            let mut last_error = String::new();
            let mut retries = Retries::default();
            let mut gate = Gate::default();
            let mut idle = crate::idle_preparation::Publisher::default();
            while !control.stop.load(Ordering::Acquire) {
                if MACHINE_RUNNING.load(Ordering::Acquire) {
                    idle.publish(&root, &runtime, &identity);
                } else {
                    idle = crate::idle_preparation::Publisher::default();
                }
                // Report each new failure once; offline retries stay quiet.
                let checked = if online {
                    cycle(
                        &root,
                        &runtime,
                        &identity,
                        &control.stop,
                        &mut retries,
                        &mut gate,
                    )
                } else {
                    Ok(())
                };
                match checked {
                    Ok(()) => last_error.clear(),
                    // Quitting cancels transfers; that isn't a failure.
                    Err(_) if control.stop.load(Ordering::Acquire) => {}
                    Err(error) => {
                        let message = format!("{error:#}");
                        if message != last_error {
                            eprintln!("Prepared shaders: {message}");
                            last_error = message;
                        }
                    }
                }
                let current: Vec<_> = state_titles(&root)
                    .into_iter()
                    .map(|t| {
                        let s = status(&root, &t);
                        (t, s)
                    })
                    .collect();
                if current != previous {
                    CHANGED.store(true, Ordering::Release);
                    previous = current;
                }
                control.wait(if MACHINE_RUNNING.load(Ordering::Acquire) {
                    Duration::from_secs(5)
                } else {
                    Duration::from_secs(60)
                });
            }
            control.finished.store(true, Ordering::Release);
        });
    if spawned.is_err() {
        failed_control.finished.store(true, Ordering::Release);
    }
}
#[must_use]
pub fn shutdown_complete(root: &Path) -> bool {
    WORKERS
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|m| m.get(root).cloned())
        .is_none_or(|c| {
            c.stop.store(true, Ordering::Release);
            c.wake();
            c.finished.load(Ordering::Acquire)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_bad_package_waits_and_does_not_hold_back_the_next_game() {
        let mut retries = Retries::default();
        let mut requests = Vec::new();
        for _ in 0..10 {
            for package in ["bad", "good"] {
                let _ = retries.attempt(package, &|| true, || {
                    requests.push(package);
                    ensure!(package == "good", "hash mismatch");
                    Ok(())
                });
            }
        }
        assert_eq!(requests.iter().filter(|name| **name == "bad").count(), 1);
        assert_eq!(requests.iter().filter(|name| **name == "good").count(), 10);
        // Later failures wait longer, at most an hour. Quitting isn't one.
        retries.0.get_mut("bad").unwrap().0 = 40;
        retries.0.get_mut("bad").unwrap().1 = Instant::now();
        assert!(retries.attempt("bad", &|| true, || bail!("again")).is_err());
        let wait = retries.0["bad"].1 - Instant::now();
        assert!(wait > Duration::from_secs(3500) && wait <= Duration::from_secs(3600));
        assert!(
            retries
                .attempt("other", &|| false, || bail!("stop"))
                .is_err()
        );
        assert!(!retries.0.contains_key("other"));
    }
    #[test]
    fn unchanged_files_skip_the_package_check_for_a_minute() {
        let root = tempfile::tempdir().unwrap();
        let mut gate = Gate::default();
        let now = Instant::now();
        assert!(gate.open(inputs(root.path()), now));
        assert!(!gate.open(inputs(root.path()), now));
        assert!(gate.open(inputs(root.path()), now + Duration::from_secs(60)));
        fs::write(root.path().join("shader-preferences.json"), "{}").unwrap();
        assert!(gate.open(inputs(root.path()), now + Duration::from_secs(60)));
    }
    #[test]
    fn a_failed_package_list_is_fetched_again_within_the_hour() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(shared(root.path())).unwrap();
        fs::write(
            shared(root.path()).join("builds.json"),
            r#"{"schema_version":2,"titles":{}}"#,
        )
        .unwrap();
        let runtime = RuntimeIdentity::default();
        let identity = Codegen {
            codegen_identity: String::new(),
            converter_sha256: String::new(),
        };
        let run = || {
            cycle(
                root.path(),
                &runtime,
                &identity,
                &AtomicBool::new(false),
                &mut Retries::default(),
                &mut Gate::default(),
            )
        };
        let server = crate::service_download::tests::serve(vec![(0, Vec::new()); 4]);
        assert!(run().is_err());
        let attempt = cache(root.path()).join("attempt.json");
        let mut last: serde_json::Value =
            serde_json::from_slice(&fs::read(&attempt).unwrap()).unwrap();
        // Not again at once.
        let _ = run();
        assert_eq!(crate::service_download::tests::unanswered(), 2);
        last["at"] = (last["at"].as_u64().unwrap() - 60).into();
        fs::write(&attempt, last.to_string()).unwrap();
        assert!(run().is_err());
        assert_eq!(crate::service_download::tests::unanswered(), 0);
        server.join().unwrap();
    }
    #[test]
    fn a_waiting_worker_wakes_at_once() {
        let control = Arc::new(Control::default());
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| control.wait(Duration::from_secs(30)));
            control.wake();
        });
        assert!(started.elapsed() < Duration::from_secs(10));
    }
    fn steam(app: u32) -> TitleKey {
        TitleKey::steam(app).unwrap()
    }
    fn share_fixture() -> Vec<u8> {
        share_bytes(&serde_json::json!({"schema_version":1,"steam_app_id":570,"build_id":"123"}))
    }
    /// An upload with this identity (schema, title and build fields).
    fn share_bytes(identity: &serde_json::Value) -> Vec<u8> {
        share_with_profile(identity, b"{}")
    }
    fn share_with_profile(identity: &serde_json::Value, profile: &[u8]) -> Vec<u8> {
        let mut recording = b"\x81FOSSILIZEDB\0\0\0\x06".to_vec();
        recording.extend([b'0'; 40]);
        for value in [2u32, 1, 0, 2] {
            recording.extend(value.to_le_bytes());
        }
        recording.extend(b"{}");
        let bodies = [profile.to_vec(), b"{}".to_vec(), recording];
        let files:Vec<_>=bodies.iter().zip(["profile.json","complete.json","recording.foz"]).map(|(b,name)|serde_json::json!({"path":name,"size":b.len(),"sha256":format!("{:x}",Sha256::digest(b))})).collect();
        let mut header = serde_json::json!({"route":"dxvk-kosmickrisp","profile_sha256":files[0]["sha256"],"files":files});
        for (k, v) in identity.as_object().unwrap() {
            header[k] = v.clone();
        }
        let header = serde_json::to_vec(&header).unwrap();
        let mut bytes = b"PWYSUPL1".to_vec();
        bytes.extend(u32::try_from(header.len()).unwrap().to_le_bytes());
        bytes.extend(header);
        for b in bodies {
            bytes.extend(b);
        }
        bytes
    }
    #[test]
    fn sharing_revocation_cancels_inflight_and_rejects_old_or_preconsent_queue() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = shared(root).join("uploads");
        fs::create_dir_all(&dir).unwrap();
        let bytes = share_fixture();
        let hash = format!("{:x}", Sha256::digest(&bytes));
        assert_eq!(
            share_metadata(&bytes).unwrap().title,
            steam(570).with_build("123").unwrap()
        );
        let stopped = AtomicBool::new(false);
        let legacy = dir.join(format!("{hash}.upload"));
        fs::write(&legacy, &bytes).unwrap();
        upload_shares(root, &stopped, None).unwrap();
        assert!(!legacy.exists());
        edit(root, |p| {
            p.decide(true);
            p.sharing.insert(steam(730), false);
            p.sharing.insert(steam(570), true);
        })
        .unwrap();
        let (_, epoch) = consent_snapshot(root).unwrap();
        let active = || currently_allowed(root, &steam(570), &epoch, &stopped);
        assert!(active());
        let pending = dir.join(format!("{epoch}--{hash}.upload"));
        fs::write(&pending, &bytes).unwrap();
        let local = root.join("personal-shader-cache");
        fs::write(&local, b"keep").unwrap();
        edit(root, |p| p.decide(false)).unwrap();
        assert!(!active() && !pending.exists());
        let off = preferences(root).unwrap();
        assert_eq!(off.sharing.get(&steam(570)), None);
        assert_eq!(off.sharing.get(&steam(730)), Some(&false));
        assert_eq!(off.exceptions(), 0);
        // A new individual opt-in must not revive a transfer started under a prior consent.
        edit(root, |p| p.sharing.insert(steam(570), true)).unwrap();
        let (new, new_epoch) = consent_snapshot(root).unwrap();
        assert_ne!(new_epoch, epoch);
        assert_eq!(new.exceptions(), 1);
        assert!(new.shares(&steam(570)) && !new.shares(&steam(730)));
        assert!(!active() && currently_allowed(root, &steam(570), &new_epoch, &stopped));
        fs::write(&pending, &bytes).unwrap(); // late completion by the old guest
        upload_shares(root, &stopped, None).unwrap();
        assert!(!pending.exists() && !cache(root).join("share-attempt.json").exists());
        assert_eq!(fs::read(local).unwrap(), b"keep");
        // A stale legacy global Off with positive overrides is not an opt-in.
        fs::write(root.join("shader-preferences.json"),br#"{"privacy_version":15,"download":true,"share_default":false,"sharing":{"570":true,"730":false},"share_decided":true}"#).unwrap();
        let old = preferences(root).unwrap();
        assert_eq!(old.exceptions(), 0);
        assert!(!old.shares(&steam(570)) && old.sharing.get(&steam(730)) == Some(&false));
        assert_eq!(old.privacy_version, SHADER_PRIVACY_VERSION);
        let mut compressed = b"\x81FOSSILIZEDB\0\0\0\x06".to_vec();
        compressed.extend([b'0'; 40]);
        for n in [0u32, 2, 0, 0] {
            compressed.extend(n.to_le_bytes());
        }
        assert!(uncompressed_recording(&compressed).is_err());
    }
    #[test]
    fn running_shader_sender_cancels_after_off_and_immediate_regrant_without_network() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        edit(root, |p| p.decide(true)).unwrap();
        let (_, epoch) = consent_snapshot(root).unwrap();
        let stopped = AtomicBool::new(false);
        let calls = std::cell::Cell::new(0);
        let allowed = || {
            calls.set(calls.get() + 1);
            if calls.get() == 3 {
                // First in-flight check, after spawn. Use no transport or private data.
                edit(root, |p| p.decide(false)).unwrap();
                edit(root, |p| p.decide(true)).unwrap();
            }
            currently_allowed(root, &steam(570), &epoch, &stopped)
        };
        let mut waits = std::process::Command::new("/bin/sleep");
        waits.arg("8");
        let start = Instant::now();
        let result = crate::telemetry_store::run_curl_with_exit(
            &mut waits,
            b"fixture",
            &allowed,
            Duration::from_secs(10),
        );
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        assert_eq!(calls.get(), 3);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn unsendable_shares_are_removed_and_later_ones_still_go() {
        let root = tempfile::tempdir().unwrap();
        let directory = shared(root.path()).join("uploads");
        fs::create_dir_all(&directory).unwrap();
        edit(root.path(), |p| p.decide(true)).unwrap();
        let (_, epoch) = consent_snapshot(root.path()).unwrap();
        let write = |bytes: &[u8], name: Option<String>| {
            let hash = name.unwrap_or_else(|| format!("{:x}", Sha256::digest(bytes)));
            let path = directory.join(format!("{epoch}--{hash}.upload"));
            fs::write(&path, bytes).unwrap();
            path
        };
        let garbage = write(b"PWYSUPL1garbage", None);
        let misnamed = write(&share_fixture(), Some("0".repeat(64)));
        let stopped = AtomicBool::new(false);
        upload_shares(root.path(), &stopped, None).unwrap();
        assert!(!garbage.exists() && !misnamed.exists());
        let identity = serde_json::json!({"schema_version":1,"steam_app_id":570,"build_id":"123"});
        let private = [
            concat!(r#"{"path":"/Us"#, r#"ers/someone/game"}"#),
            concat!(r#"{"path":"/ho"#, r#"me/someone/game"}"#),
        ]
        .map(|profile| write(&share_with_profile(&identity, profile.as_bytes()), None));
        upload_shares(root.path(), &stopped, None).unwrap();
        assert!(private.iter().all(|path| !path.exists()));
        assert!(!cache(root.path()).join("share-attempt.json").exists());
    }
    #[test]
    fn shares_carry_the_route_identity_when_known() {
        let args = |tag| {
            share_command("https://example.invalid/v1/shaders/uploads", tag)
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let tag = "7".repeat(64);
        let tagged = args(Some(&tag));
        assert!(tagged.contains(&format!("X-Portwyn-Shader-Runtime: {tag}")));
        assert_eq!(
            tagged.last().map(String::as_str),
            Some("https://example.invalid/v1/shaders/uploads")
        );
        assert!(!args(None).iter().any(|a| a.starts_with("X-Portwyn")));
    }
    #[test]
    fn no_uploads_marker_keeps_shares_local() {
        let root = tempfile::tempdir().unwrap();
        let directory = shared(root.path()).join("uploads");
        fs::create_dir_all(&directory).unwrap();
        let bytes = share_fixture();
        edit(root.path(), |p| p.decide(true)).unwrap();
        let (_, epoch) = consent_snapshot(root.path()).unwrap();
        let path = directory.join(format!("{epoch}--{:x}.upload", Sha256::digest(&bytes)));
        fs::write(&path, bytes).unwrap();
        fs::write(
            root.path().join(crate::telemetry_store::NO_UPLOADS_MARKER),
            b"",
        )
        .unwrap();
        upload_shares(root.path(), &AtomicBool::new(false), None).unwrap();
        assert!(path.exists());
        assert!(!cache(root.path()).join("share-attempt.json").exists());
    }
    fn entry() -> IndexEntry {
        serde_json::from_str(include_str!(
            "../tests/fixtures/shader-installer-entry.json"
        ))
        .unwrap()
    }
    fn profiles(root: &Path, title: Option<serde_json::Value>) {
        let defaults = serde_json::json!({"PORTWYN_API_D3D8_PROFILE":"dxvk-kosmickrisp","PORTWYN_API_D3D9_PROFILE":"dxvk-kosmickrisp","PORTWYN_API_D3D10_PROFILE":"dxvk-kosmickrisp","PORTWYN_API_D3D11_PROFILE":"dxvk-kosmickrisp"});
        crate::telemetry_store::atomic_json(&root.join("machines/default/guest-settings/graphics-title-routes.json"),&serde_json::json!({"profiles":defaults,"titles":title.map_or_else(||serde_json::json!({}),|t|serde_json::json!({"570":t}))})).unwrap();
    }
    #[test]
    fn sharing_defaults_on_after_an_answer_and_a_new_notice_keeps_explicit_off() {
        let root = tempfile::tempdir().unwrap();
        let mut p = preferences(root.path()).unwrap();
        assert!(p.download && p.share_default && !p.share_decided && p.sharing.is_empty());
        p.decide(true);
        p.download = false;
        p.sharing.insert(steam(570), false);
        p.privacy_version = crate::telemetry::PRIVACY_VERSION - 1;
        save(root.path(), &p).unwrap();
        let p = preferences(root.path()).unwrap();
        assert!(!p.download && !p.shares(&steam(570)) && p.shares(&steam(730)));
        let path = root.path().join("shader-preferences.json");
        fs::write(
            &path,
            br#"{"privacy_version":6,"download":true,"sharing":{"730":true}}"#,
        )
        .unwrap();
        let old = preferences(root.path()).unwrap();
        assert!(old.share_default && !old.share_decided && !old.shares(&steam(730)));
        fs::write(
            &path,
            br#"{"privacy_version":7,"download":true,"share_default":false,"sharing":{}}"#,
        )
        .unwrap();
        let off = preferences(root.path()).unwrap();
        assert!(off.share_decided && !off.shares(&steam(570)));
        assert!(shutdown_complete(root.path()));
    }
    #[test]
    fn game_build_runtime_codegen_converter_and_numeric_title_override_all_gate_packages() {
        let root = tempfile::tempdir().unwrap();
        profiles(root.path(), None);
        let mut e = entry();
        let builds = Builds::parse(br#"{"schema_version":1,"games":{"570":"123"}}"#).unwrap();
        let identity = Codegen {
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
        };
        let legacy = RuntimeIdentity {
            package_sha256: "1".repeat(64),
            shader: BTreeMap::new(),
        };
        let other = RuntimeIdentity {
            package_sha256: "2".repeat(64),
            shader: BTreeMap::new(),
        };
        assert!(matches(root.path(), &e.key, &builds, &legacy, &identity));
        assert!(!matches(root.path(), &e.key, &builds, &other, &identity));
        e.key.codegen_identity = "c".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &legacy, &identity));
        e.key.codegen_identity = "a".repeat(64);
        e.key.converter_sha256 = "d".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &legacy, &identity));
        e.key.converter_sha256 = "b".repeat(64);
        e.key.title = e.key.title.with_build("124").unwrap();
        assert!(!matches(root.path(), &e.key, &builds, &legacy, &identity));
        e.key.title = e.key.title.with_build("123").unwrap();
        profiles(
            root.path(),
            Some(serde_json::json!({"error":"saved route rejected"})),
        );
        assert!(!route_matches(root.path(), &e.key));
        profiles(
            root.path(),
            Some(serde_json::json!({"profiles":{"PORTWYN_API_D3D11_PROFILE":"dxvk-moltenvk"}})),
        );
        assert!(!route_matches(root.path(), &e.key));
    }
    #[test]
    fn shader_runtime_identity_matches_its_route_and_keeps_package_keys() {
        let root = tempfile::tempdir().unwrap();
        profiles(root.path(), None);
        let builds = Builds::parse(br#"{"schema_version":1,"games":{"570":"123"}}"#).unwrap();
        let identity = Codegen {
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
        };
        let routes = serde_json::json!({
            "dxvk-kosmickrisp": "7".repeat(64),
            "vkd3d-proton-kosmickrisp": "8".repeat(64),
            "venus-kosmickrisp": "9".repeat(64),
        });
        let provenance = root.path().join("guest-graphics-provenance.json");
        let write = |value: serde_json::Value| {
            fs::write(
                &provenance,
                serde_json::to_vec(&serde_json::json!({"components":{},"shader_runtime":value}))
                    .unwrap(),
            )
            .unwrap();
        };
        write(serde_json::json!({"schema_version":1,"routes":routes}));
        // A rebuilt runtime package with the same graphics components.
        let runtime = RuntimeIdentity::new("5".repeat(64), &provenance);
        let mut e = entry();
        e.key.runtime_sha256 = "7".repeat(64);
        assert!(matches(root.path(), &e.key, &builds, &runtime, &identity));
        // Another route's identity never stands in.
        e.key.runtime_sha256 = "8".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &runtime, &identity));
        // Older keys still match the exact runtime package.
        e.key.runtime_sha256 = "5".repeat(64);
        assert!(matches(root.path(), &e.key, &builds, &runtime, &identity));
        // Codegen still gates an identity match.
        e.key.runtime_sha256 = "7".repeat(64);
        e.key.codegen_identity = "c".repeat(64);
        assert!(!matches(root.path(), &e.key, &builds, &runtime, &identity));
        e.key.codegen_identity = "a".repeat(64);
        // Malformed or partial records fall back to package-only matching.
        for bad in [
            serde_json::json!({"schema_version":2,"routes":routes}),
            serde_json::json!({"schema_version":1,"routes":{"dxvk-kosmickrisp":"7".repeat(64)}}),
            serde_json::json!({"schema_version":1,"routes":routes,"extra":1}),
            serde_json::json!({"schema_version":1,"routes":{"dxvk-kosmickrisp":"short","vkd3d-proton-kosmickrisp":"8".repeat(64),"venus-kosmickrisp":"9".repeat(64)}}),
        ] {
            write(bad);
            let runtime = RuntimeIdentity::new("5".repeat(64), &provenance);
            assert!(runtime.shader.is_empty());
            assert!(!matches(root.path(), &e.key, &builds, &runtime, &identity));
        }
        // The worker's record round-trips; the older bare string still reads.
        let path = root.path().join("runtime.json");
        write(serde_json::json!({"schema_version":1,"routes":routes}));
        let runtime = RuntimeIdentity::new("5".repeat(64), &provenance);
        crate::telemetry_store::atomic_json(&path, &runtime).unwrap();
        assert_eq!(RuntimeIdentity::read(&path), Some(runtime));
        fs::write(&path, format!("\"{}\"", "5".repeat(64))).unwrap();
        let old = RuntimeIdentity::read(&path).unwrap();
        assert!(old.package_sha256 == "5".repeat(64) && old.shader.is_empty());
    }
    #[test]
    fn installs_verified_bytes_outside_launch_barrier_and_rejects_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("fixture.package");
        fs::write(
            &package,
            include_bytes!("../tests/fixtures/shader-installer.package"),
        )
        .unwrap();
        let e = entry();
        let public = include_str!("../tests/fixtures/shader-installer.pub");
        assert!(install(root.path(), &package, &e, public, &|| false).is_err());
        assert!(!input(root.path()).join("jobs").exists());
        install(root.path(), &package, &e, public, &|| true).unwrap();
        assert!(
            input(root.path())
                .join("jobs")
                .join(format!("{}.json", e.sha256))
                .is_file()
        );
        assert!(
            !root
                .path()
                .join("machines/default/guest-control/shaders")
                .exists()
        );
        assert!(
            air_root(root.path(), "fixture-game.exe")
                .unwrap()
                .join(format!("mesa_shader_cache/ab/{}", "c".repeat(62)))
                .is_file()
        );
        let other = tempfile::tempdir().unwrap();
        let mut bytes = include_bytes!("../tests/fixtures/shader-installer.package").to_vec();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&package, bytes).unwrap();
        assert!(install(other.path(), &package, &e, public, &|| true).is_err());
        assert!(!input(other.path()).exists());
    }
    #[test]
    fn trimmed_shaders_come_back_once_the_game_is_played() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let package = root.join("fixture.package");
        fs::write(
            &package,
            include_bytes!("../tests/fixtures/shader-installer.package"),
        )
        .unwrap();
        let e = entry();
        let public = include_str!("../tests/fixtures/shader-installer.pub");
        let (title, route) = (&e.key.title, &e.key.route);
        let put_in = || {
            install(&root, &package, &e, public, &|| true).unwrap();
            let state = State {
                package: e.sha256.clone(),
                key: e.key.clone(),
                progress: 60,
                ready: false,
            };
            save_ready(&root, state).unwrap();
        };
        put_in();
        assert!(installed(&root, title, route, &e.sha256));
        let result = shared(&root).join(format!("results/{}.json", e.sha256));
        fs::create_dir_all(result.parent().unwrap()).unwrap();
        fs::write(&result, "{}").unwrap();

        let machine = root.join("machines/default");
        let newer = machine.join("shader-caches/mesa/app-newer");
        fs::create_dir_all(&newer).unwrap();
        fs::File::open(&newer)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(60))
            .unwrap();
        let removed = crate::shader_cache_limit::trim(&machine, &root, 0).unwrap();
        assert_eq!(removed.len(), 1);
        assert!(!state(&root, title, route).unwrap().ready);
        assert!(!installed(&root, title, route, &e.sha256));
        assert!(waits_for_play(&root, title, route));
        let job = input(&root).join(format!("jobs/{}.json", e.sha256));
        assert!(!job.exists() && !result.exists());

        // Playing makes the game's cache folder.
        fs::create_dir_all(machine.join("shader-caches/metal").join(&removed[0])).unwrap();
        assert!(!waits_for_play(&root, title, route));
        assert!(!installed(&root, title, route, &e.sha256));
        put_in();
        assert!(installed(&root, title, route, &e.sha256) && job.exists());
    }
    #[test]
    fn superseded_and_stale_packages_take_back_only_their_own_files() {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("fixture.package");
        fs::write(
            &package,
            include_bytes!("../tests/fixtures/shader-installer.package"),
        )
        .unwrap();
        let e = entry();
        let mesa = mesa_root(root.path());
        let air = |directory: &str, prefix: &str| {
            format!(
                "{directory}/mesa_shader_cache/{prefix}/{}",
                prefix.repeat(31)
            )
        };
        let file = |relative: &str| {
            let path = mesa.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"AIR").unwrap();
            path
        };
        // The previous package for this title and route owned one entry; the
        // game compiled another itself.
        let old_entry = file(&air("app-0000000000000000", "aa"));
        let game_entry = file(&air("app-0000000000000000", "bb"));
        InstalledAir {
            files: [air("app-0000000000000000", "aa")].into(),
        }
        .save(&air_record_path(root.path(), &e.key.title, &e.key.route))
        .unwrap();
        let jobs = input(root.path()).join("jobs");
        let job = |id: char, key: &PackageKey| {
            let id = id.to_string().repeat(64);
            fs::create_dir_all(input(root.path()).join("packages").join(&id)).unwrap();
            crate::telemetry_store::atomic_json(
                &jobs.join(format!("{id}.json")),
                &guest_job(&id, key),
            )
            .unwrap();
            jobs.join(format!("{id}.json"))
        };
        let mut older = e.key.clone();
        older.title = older.title.with_build("100").unwrap();
        let replaced = job('1', &older);
        let mut dx12 = e.key.clone();
        dx12.route = "vkd3d-proton-kosmickrisp".into();
        let other_route = job('2', &dx12);
        let public = include_str!("../tests/fixtures/shader-installer.pub");
        install(root.path(), &package, &e, public, &|| true).unwrap();
        let installed = air_root(root.path(), "fixture-game.exe")
            .unwrap()
            .join(format!("mesa_shader_cache/ab/{}", "c".repeat(62)));
        assert!(installed.is_file() && !old_entry.exists() && game_entry.exists());
        assert!(!replaced.exists() && other_route.exists());
        assert!(
            !input(root.path())
                .join("packages")
                .join("1".repeat(64))
                .exists()
        );
        assert!(jobs.join(format!("{}.json", e.sha256)).is_file());
        // Once the game updates, the package's own files go; the game's stay.
        crate::telemetry_store::atomic_json(
            &state_path(root.path(), &e.key.title, &e.key.route),
            &State {
                package: e.sha256.clone(),
                key: e.key.clone(),
                progress: 90,
                ready: true,
            },
        )
        .unwrap();
        let identity = Codegen {
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
        };
        let runtime = RuntimeIdentity {
            package_sha256: "1".repeat(64),
            shader: BTreeMap::new(),
        };
        // No route settings here: a route change alone keeps the package.
        let same = Builds::parse(br#"{"schema_version":1,"games":{"570":"123"}}"#).unwrap();
        retire_stale(root.path(), &same, &runtime, &identity);
        assert!(installed.is_file());
        let updated = Builds::parse(br#"{"schema_version":1,"games":{"570":"124"}}"#).unwrap();
        retire_stale(root.path(), &updated, &runtime, &identity);
        assert!(!installed.exists() && game_entry.exists());
        assert!(!jobs.join(format!("{}.json", e.sha256)).exists() && other_route.exists());
        assert!(state(root.path(), &e.key.title, &e.key.route).is_none());
        assert!(!air_record_path(root.path(), &e.key.title, &e.key.route).exists());
    }
    #[test]
    fn share_headers_name_steam_by_app_id_and_other_stores_by_store() {
        let epic = TitleKey::parse("epic-Sugar").unwrap();
        let v2 = share_bytes(
            &serde_json::json!({"schema_version":2,"store":"epic","store_app_id":"Sugar","build_id":"1.0.3"}),
        );
        assert_eq!(
            share_metadata(&v2).unwrap().title,
            epic.clone().with_build("1.0.3").unwrap()
        );
        let steam_v2 = share_bytes(
            &serde_json::json!({"schema_version":2,"store":"steam","store_app_id":"570","build_id":"123"}),
        );
        assert_eq!(
            share_metadata(&steam_v2).unwrap().title.title_id(),
            "steam-570"
        );
        for bad in [
            serde_json::json!({"schema_version":1,"steam_app_id":480,"build_id":"1"}),
            serde_json::json!({"schema_version":1,"steam_app_id":0,"build_id":"1"}),
            serde_json::json!({"schema_version":1,"steam_app_id":570,"build_id":"1.0"}),
            serde_json::json!({"schema_version":2,"steam_app_id":570,"build_id":"1"}),
            serde_json::json!({"schema_version":1,"store":"epic","store_app_id":"Sugar","build_id":"1"}),
            serde_json::json!({"schema_version":2,"store":"local","store_app_id":"a".repeat(64),"build_id":"1"}),
            serde_json::json!({"schema_version":2,"store":"epic","store_app_id":"../x","build_id":"1"}),
            serde_json::json!({"schema_version":2,"store":"epic","store_app_id":"Sugar","build_id":"a b"}),
            serde_json::json!({"schema_version":3,"store":"epic","store_app_id":"Sugar","build_id":"1"}),
        ] {
            assert!(share_metadata(&share_bytes(&bad)).is_err(), "{bad}");
        }
        // Library choices key by title; Steam keeps its bare app ID on disk.
        let mut p = Preferences::default();
        p.decide(true);
        p.sharing.insert(&epic, false);
        p.sharing.insert(steam(730), true);
        p.sharing.insert(steam(99), false);
        assert!(!p.shares(&epic) && p.shares(&steam(730)) && !p.shares(&steam(99)));
        // Other stores wait for v2 delivery, even when sharing is on.
        p.sharing.insert(TitleKey::parse("gog-1").unwrap(), true);
        assert!(!p.shares(&TitleKey::parse("gog-1").unwrap()));
        assert!(!p.shares(&TitleKey::parse("amazon-a").unwrap()));
        assert!(!p.shares(&steam(480)));
        assert!(!p.shares(&TitleKey::parse(&format!("exe-{}", "a".repeat(64))).unwrap()));
        assert_eq!(p.sharing.get("epic-Sugar"), Some(&false));
        assert_eq!(
            serde_json::to_string(&p.sharing).unwrap(),
            r#"{"99":false,"730":true,"epic-Sugar":false,"gog-1":true}"#
        );
        let root = tempfile::tempdir().unwrap();
        save(root.path(), &p).unwrap();
        assert_eq!(preferences(root.path()).unwrap().sharing, p.sharing);
        // Older files and their exact Steam-only bytes are unchanged.
        let old = br#"{"privacy_version":7,"download":true,"share_default":true,"sharing":{"99":true,"570":false},"share_decided":true}"#;
        let loaded: Preferences = serde_json::from_slice(old).unwrap();
        assert!(!loaded.shares(&steam(570)) && loaded.shares(&steam(99)));
        assert_eq!(serde_json::to_vec(&loaded).unwrap(), old);
        for bad in [
            r#"{"steam-x":true}"#,
            r#"{"0570":true}"#,
            r#"{"local-a":true}"#,
        ] {
            assert!(serde_json::from_str::<TitleChoices>(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn guest_builds_read_v1_steam_and_v2_title_ids() {
        let epic = TitleKey::parse("epic-Sugar").unwrap();
        let v1 = Builds::parse(br#"{"schema_version":1,"games":{"570":"123","730":"9"}}"#).unwrap();
        assert_eq!(v1.build(&steam(570)), Some("123"));
        assert_eq!(v1.build(&epic), None);
        let v2 = Builds::parse(
            br#"{"schema_version":2,"titles":{"steam-570":"123","epic-Sugar":"1.0.3+CL-12","gog-5":"bad build","itch-x":"1"}}"#,
        )
        .unwrap();
        assert_eq!(v2.build(&steam(570)), Some("123"));
        assert_eq!(v2.build(&epic), Some("1.0.3+CL-12"));
        assert_eq!(v2.build(&TitleKey::parse("gog-5").unwrap()), None);
        for bad in [
            r#"{"schema_version":1,"titles":{"steam-570":"1"}}"#.to_owned(),
            r#"{"schema_version":2,"games":{"570":"1"}}"#.to_owned(),
            r#"{"schema_version":2,"titles":{},"games":{}}"#.to_owned(),
            r#"{"schema_version":3,"titles":{}}"#.to_owned(),
            format!(
                r#"{{"schema_version":2,"titles":{{{}}}}}"#,
                (1..=2001)
                    .map(|n| format!(r#""steam-{n}":"1""#))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ] {
            assert!(Builds::parse(bad.as_bytes()).is_err(), "{bad}");
        }
        // A store package matches its title's recorded version only.
        let root = tempfile::tempdir().unwrap();
        crate::telemetry_store::atomic_json(
            &root.path().join("machines/default/guest-settings/graphics-title-routes.json"),
            &serde_json::json!({"profiles":{},"titles":{"epic-Sugar":{"profiles":{"PORTWYN_API_D3D8_PROFILE":"dxvk-kosmickrisp","PORTWYN_API_D3D9_PROFILE":"dxvk-kosmickrisp","PORTWYN_API_D3D10_PROFILE":"dxvk-kosmickrisp","PORTWYN_API_D3D11_PROFILE":"dxvk-kosmickrisp"}}}}),
        )
        .unwrap();
        let identity = Codegen {
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
        };
        let runtime = RuntimeIdentity {
            package_sha256: "1".repeat(64),
            shader: BTreeMap::new(),
        };
        let mut key = entry().key;
        key.title = epic.with_build("1.0.3+CL-12").unwrap();
        assert!(matches(root.path(), &key, &v2, &runtime, &identity));
        key.title = key.title.with_build("1.0.4").unwrap();
        assert!(!matches(root.path(), &key, &v2, &runtime, &identity));
    }
    #[test]
    fn steam_state_paths_and_jobs_are_unchanged_and_stores_use_title_ids() {
        let root = Path::new("/r");
        let steam_key = entry().key;
        assert_eq!(
            state_path(root, &steam_key.title, "dxvk-kosmickrisp"),
            Path::new("/r/cache/prepared-shaders/570-dxvk-kosmickrisp.json")
        );
        let epic = TitleKey::parse("epic-Sugar").unwrap();
        assert_eq!(
            state_path(root, &epic, "vkd3d-proton-kosmickrisp"),
            Path::new("/r/cache/prepared-shaders/epic-+sugar-vkd3d-proton-kosmickrisp.json")
        );
        let profile = &steam_key.device_profile_sha256;
        assert_eq!(
            serde_json::to_string(&guest_job("p", &steam_key)).unwrap(),
            format!(
                r#"{{"build_id":"123","package":"p","profile":"{profile}","route":"dxvk-kosmickrisp","schema_version":1,"steam_app_id":570}}"#
            )
        );
        let mut store_key = steam_key.clone();
        store_key.title = epic.clone().with_build("1.0.3").unwrap();
        assert_eq!(
            serde_json::to_string(&guest_job("p", &store_key)).unwrap(),
            format!(
                r#"{{"build_id":"1.0.3","package":"p","profile":"{profile}","route":"dxvk-kosmickrisp","schema_version":2,"title_id":"epic-Sugar"}}"#
            )
        );
        // State records keep the v1 key for Steam and read back per title.
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(cache(root.path())).unwrap();
        for key in [&steam_key, &store_key] {
            crate::telemetry_store::atomic_json(
                &state_path(root.path(), &key.title, &key.route),
                &State {
                    package: key.title.title_id(),
                    key: key.clone(),
                    progress: 90,
                    ready: true,
                },
            )
            .unwrap();
        }
        let written = fs::read_to_string(state_path(
            root.path(),
            &steam_key.title,
            "dxvk-kosmickrisp",
        ))
        .unwrap();
        assert!(written.contains(r#""steam_app_id": 570"#) && !written.contains("store"));
        assert_eq!(
            state(root.path(), &epic, "dxvk-kosmickrisp")
                .unwrap()
                .package,
            "epic-Sugar"
        );
        assert!(state(root.path(), &steam(730), "dxvk-kosmickrisp").is_none());
        assert_eq!(
            state_titles(root.path()),
            ["epic-Sugar".to_owned(), "steam-570".to_owned()].into()
        );
    }
    #[test]
    fn guest_handoffs_reject_symlinks_growing_or_oversized_files() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let handoff = shared(root.path());
        fs::create_dir_all(&handoff).unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, b"private").unwrap();
        symlink(&outside, handoff.join("builds.json")).unwrap();
        assert!(read_handoff(&handoff, Path::new("builds.json"), 1024).is_err());
        fs::remove_file(handoff.join("builds.json")).unwrap();
        fs::write(handoff.join("builds.json"), vec![0; 4096]).unwrap();
        assert!(read_handoff(&handoff, Path::new("builds.json"), 1024).is_err());
    }
}
