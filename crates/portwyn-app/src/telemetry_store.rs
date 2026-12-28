//! Private telemetry persistence, strict upload consent, and tester-reviewed reports.
use crate::telemetry::{
    ConsentChoice, ConsentRecord, ConsentRequired, PRIVACY_VERSION, SCHEMA_VERSION, SessionRecord,
    UploadEvent,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_JSON: u64 = 256 * 1024;
const QUEUE_AGE_SECONDS: u64 = 7 * 24 * 60 * 60;
const MAX_PENDING: usize = 256;

// Separate store instances share these short queue-edit critical sections.
// No filesystem edit lock is held while transport is running.
static QUEUE_EDITS: Mutex<()> = Mutex::new(());
// Two threads report steps. Take it before `QUEUE_EDITS`.
static SETUP_EDITS: Mutex<()> = Mutex::new(());
static QUEUE_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Default)]
struct StoreCoordination {
    upload_active: AtomicBool,
    consent_generation: AtomicU64,
}

fn store_coordination(root: &Path) -> Result<Arc<StoreCoordination>> {
    static STORES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<StoreCoordination>>>> = OnceLock::new();
    let mut stores = STORES
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .map_err(|_| anyhow::anyhow!("telemetry store registry poisoned"))?;
    stores.retain(|_, state| state.strong_count() > 0);
    let state = stores.get(root).and_then(Weak::upgrade).unwrap_or_default();
    stores.insert(root.to_owned(), Arc::downgrade(&state));
    Ok(state)
}

// Resolve accepted OS aliases before selecting the in-process coordinator. The
// data directory need not exist yet: resolve its deepest existing ancestor and
// preserve only the missing normal path components. Opening a store stays read-only.
fn physical_store_root(path: &Path) -> Result<PathBuf> {
    crate::storage_retention::real_path(path)?;
    let mut ancestor = path.to_owned();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(&ancestor) {
            Ok(mut root) => {
                for component in missing.into_iter().rev() {
                    root.push(component);
                }
                crate::storage_retention::real_path(&root)?;
                return Ok(root);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let component = ancestor
                    .file_name()
                    .context("telemetry root has an unresolved parent component")?
                    .to_owned();
                missing.push(component);
                ensure!(ancestor.pop(), "telemetry root has no existing ancestor");
            }
            Err(error) => return Err(error.into()),
        }
    }
}

struct UploadAttempt<'a>(&'a AtomicBool);
impl<'a> UploadAttempt<'a> {
    fn acquire(active: &'a AtomicBool) -> Option<Self> {
        active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(active))
    }
}
impl Drop for UploadAttempt<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone)]
pub struct TelemetryStore {
    root: PathBuf,
    coordination: Arc<StoreCoordination>,
}

#[derive(PartialEq, Eq)]
enum RouteRecord {
    Active { started: u64, build: Option<String> },
    Stored { inode: u64, changed: (i64, i64) },
}

/// An active game replaces its record every five seconds. Only its start
/// time and build enter `game_settings::newest_build`. Route failures and
/// recommendations otherwise consider finished sessions exclusively.
#[derive(Default)]
pub struct RouteHistory {
    previous: Option<BTreeMap<PathBuf, RouteRecord>>,
}

impl RouteHistory {
    /// Called when the Sessions directory changes. If we can't account
    /// for a change, let the normal publisher read the full history.
    pub fn changed(&mut self, store: &TelemetryStore, active: &[&SessionRecord]) -> bool {
        let next = if active.is_empty() {
            None
        } else {
            Self::inputs(store, active).ok()
        };
        let changed = next.is_none() || self.previous != next;
        self.previous = next;
        changed
    }

    fn inputs(
        store: &TelemetryStore,
        active: &[&SessionRecord],
    ) -> Result<BTreeMap<PathBuf, RouteRecord>> {
        use portwyn_core::beneath;
        use std::os::unix::fs::MetadataExt;
        let directory = store.sessions_path();
        let dir = beneath::open_dirs(
            beneath::open_root(Path::new("/"))?,
            directory.strip_prefix("/")?,
        )?;
        let mut records = BTreeMap::new();
        for path in json_files(&directory)? {
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .context("missing session id")?;
            let input = if active.iter().any(|r| r.session_id == id) {
                // Verify what the publisher would see even if a save failed.
                let name = path.file_name().context("missing session file name")?;
                let record: SessionRecord =
                    serde_json::from_slice(&beneath::read_file(&dir, name, MAX_JSON)?)?;
                ensure!(
                    record.schema_version == SCHEMA_VERSION
                        && !record.finalized
                        && record.session_id == id,
                    "unexpected active session"
                );
                RouteRecord::Active {
                    started: record.started_unix_seconds,
                    build: record
                        .versions
                        .get(crate::game_settings::RUNTIME_BUILD_KEY)
                        .cloned(),
                }
            } else {
                let meta = fs::symlink_metadata(&path)?;
                ensure!(meta.is_file(), "unexpected session file");
                RouteRecord::Stored {
                    inode: meta.ino(),
                    changed: (meta.ctime(), meta.ctime_nsec()),
                }
            };
            records.insert(path, input);
        }
        Ok(records)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QueuedEvent {
    #[serde(default)]
    generation: u64,
    queued_unix_seconds: u64,
    event: UploadEvent,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QueuedCommunityEvent {
    generation: u64,
    queued_unix_seconds: u64,
    event: crate::community_events::CommunityEvent,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupIdentity {
    month: u64,
    install_id: String,
    started: u64,
    completed: std::collections::BTreeSet<crate::community_events::SetupStep>,
}

impl TelemetryStore {
    /// Counts only the three fixed setting categories, never typed values.
    /// # Errors
    /// Returns an error if the local counter cannot be read or saved.
    pub fn note_settings_change(
        &self,
        title: Option<&portwyn_core::title_key::TitleKey>,
        category: &str,
    ) -> Result<()> {
        let path = self.root.join("setting-changes.json");
        let mut counts: std::collections::BTreeMap<
            String,
            crate::community_insights::SettingChanges,
        > = if path.try_exists()? {
            read_json(&path)?
        } else {
            std::collections::BTreeMap::default()
        };
        ensure!(counts.len() <= 2000, "too many setting counters");
        let count = counts
            .entry(title.map_or_else(|| "all".into(), crate::title_names::record_key))
            .or_default();
        let value = match category {
            "graphics" => &mut count.graphics,
            "compilation" => &mut count.compilation,
            "display" => &mut count.display,
            _ => anyhow::bail!("invalid setting category"),
        };
        *value = value.saturating_add(1).min(1_000_000);
        atomic_json(&path, &counts)
    }
    pub(crate) fn take_settings_changes(
        &self,
        title: Option<&portwyn_core::title_key::TitleKey>,
    ) -> Result<crate::community_insights::SettingChanges> {
        let path = self.root.join("setting-changes.json");
        if !path.try_exists()? {
            return Ok(crate::community_insights::SettingChanges::default());
        }
        let mut counts: std::collections::BTreeMap<
            String,
            crate::community_insights::SettingChanges,
        > = read_json(&path)?;
        let mut total = counts.remove("all").unwrap_or_default();
        if let Some(title) = title
            && let Some(c) = counts.remove(&crate::title_names::record_key(title))
        {
            total.graphics = total.graphics.saturating_add(c.graphics).min(1_000_000);
            total.compilation = total
                .compilation
                .saturating_add(c.compilation)
                .min(1_000_000);
            total.display = total.display.saturating_add(c.display).min(1_000_000);
        }
        atomic_json(&path, &counts)?;
        Ok(total)
    }
    /// Does not create directories or contact a server.
    ///
    /// # Errors
    ///
    /// Returns an error when the root is not absolute or its physical store
    /// path cannot be resolved.
    pub fn open(data_root: &Path) -> Result<Self> {
        ensure!(data_root.is_absolute(), "telemetry root must be absolute");
        let root = physical_store_root(data_root)?;
        Ok(Self {
            coordination: store_coordination(&root)?,
            root,
        })
    }
    #[must_use]
    pub fn sessions_path(&self) -> PathBuf {
        self.root.join("Sessions")
    }
    /// Beside the session, not in it or as `.json`: older versions skip a
    /// session with a field they don't know.
    fn launch_settings_path(&self, session_id: &str) -> Result<PathBuf> {
        ensure!(valid_id(session_id), "invalid session identity");
        Ok(self.sessions_path().join(format!("{session_id}.settings")))
    }
    /// # Errors
    /// Returns an error for an invalid session or a failed write.
    pub fn save_launch_settings(
        &self,
        session_id: &str,
        settings: &[crate::launch_settings::LaunchSetting],
    ) -> Result<()> {
        atomic_json_with_durability(&self.launch_settings_path(session_id)?, &settings, false)
    }
    /// The settings a session started with; empty when none were saved.
    #[must_use]
    pub fn launch_settings(&self, session_id: &str) -> Vec<crate::launch_settings::LaunchSetting> {
        self.launch_settings_path(session_id)
            .and_then(|path| read_json(&path))
            .unwrap_or_default()
    }
    pub(crate) fn data_root(&self) -> &Path {
        &self.root
    }
    fn consent_path(&self) -> PathBuf {
        self.root.join("telemetry-consent.json")
    }
    fn queue_path(&self) -> PathBuf {
        self.root.join("TelemetryPending")
    }
    fn community_queue_path(&self) -> PathBuf {
        self.root.join("CommunityPending")
    }
    /// Save the local rating even when sharing is off; queue only a current,
    /// finalized known-title session within the service's seven-day window.
    /// # Errors
    /// Returns an error for an invalid session, poisoned queue or failed write.
    pub fn rate_session(
        &self,
        record: &SessionRecord,
        rating: crate::community_events::Rating,
        now: u64,
    ) -> Result<()> {
        ensure!(
            valid_id(&record.session_id) && record.finalized,
            "invalid rated session"
        );
        let event = crate::community_events::RatingEvent {
            schema_version: SCHEMA_VERSION,
            event_id: record.session_id.clone(),
            rating,
        };
        private_dir(&self.root.join("Ratings"))?;
        atomic_json(
            &self
                .root
                .join("Ratings")
                .join(format!("{}.json", record.session_id)),
            &event,
        )?;
        if record.identity.shared_title().is_some()
            && record.started_unix_seconds >= self.consent()?.decided_unix_seconds
            && now.saturating_sub(
                record
                    .started_unix_seconds
                    .saturating_add(record.duration_ms / 1000),
            ) <= QUEUE_AGE_SECONDS
        {
            self.queue_community(crate::community_events::CommunityEvent::Rating(event), now)?;
        }
        Ok(())
    }
    /// Day each title last showed the rating prompt, by
    /// [`crate::title_names::record_key`].
    /// # Errors
    /// Returns an error when the local daily prompt history cannot be read.
    pub fn rating_prompt_days(&self) -> Result<std::collections::BTreeMap<String, u64>> {
        let path = self.root.join("rating-prompts.json");
        if path.try_exists()? {
            read_json(&path)
        } else {
            Ok(std::collections::BTreeMap::new())
        }
    }
    /// # Errors
    /// Returns an error when the local daily prompt history cannot be saved.
    pub fn record_rating_prompt(
        &self,
        title: &portwyn_core::title_key::TitleKey,
        day: u64,
    ) -> Result<()> {
        let mut shown = self.rating_prompt_days()?;
        shown.insert(crate::title_names::record_key(title), day);
        shown.retain(|_, v| *v >= day.saturating_sub(2));
        atomic_json(&self.root.join("rating-prompts.json"), &shown)
    }
    /// # Errors
    /// Returns an error when a local rating is malformed or unreadable.
    pub fn session_rating(&self, id: &str) -> Result<Option<crate::community_events::Rating>> {
        ensure!(valid_id(id), "invalid session");
        let path = self.root.join("Ratings").join(format!("{id}.json"));
        if !path.try_exists()? {
            return Ok(None);
        }
        Ok(Some(
            read_json::<crate::community_events::RatingEvent>(&path)?.rating,
        ))
    }
    fn queue_community(
        &self,
        event: crate::community_events::CommunityEvent,
        now: u64,
    ) -> Result<()> {
        let _edit = QUEUE_EDITS
            .lock()
            .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
        if self.consent()?.choice != ConsentChoice::Granted {
            return Ok(());
        }
        private_dir(&self.community_queue_path())?;
        let key = event.key();
        let path = self.community_queue_path().join(format!("{key}.json"));
        if let Some(queued) = read_queued::<QueuedCommunityEvent>(&path)? {
            QUEUE_GENERATION.fetch_max(queued.generation, Ordering::Relaxed);
        }
        let generation = QUEUE_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let mut retained = Vec::new();
        for existing in json_files(&self.community_queue_path())? {
            let Some(queued) = read_queued::<QueuedCommunityEvent>(&existing)? else {
                continue;
            };
            if now.saturating_sub(queued.queued_unix_seconds) > QUEUE_AGE_SECONDS {
                fs::remove_file(existing)?;
            } else {
                retained.push((queued.queued_unix_seconds, existing));
            }
        }
        retained.sort();
        let dropped = retained.len().saturating_sub(MAX_PENDING - 1);
        for (_, existing) in retained.into_iter().take(dropped) {
            fs::remove_file(existing)?;
        }
        atomic_json(
            &path,
            &QueuedCommunityEvent {
                generation,
                queued_unix_seconds: now,
                event,
            },
        )
    }
    /// Save a detected problem locally and, with consent, queue it for the
    /// next upload attempt. Returns false when this incident was already
    /// recorded, so one problem is sent once however often it is observed.
    /// # Errors
    /// Returns an error for an invalid event or a failed local write.
    pub fn record_incident(
        &self,
        event: &crate::incidents::IncidentEvent,
        now: u64,
    ) -> Result<bool> {
        ensure!(event.valid(), "invalid incident");
        let directory = self.root.join("Incidents");
        private_dir(&directory)?;
        let path = directory.join(format!("{}.json", event.incident_id));
        if fs::symlink_metadata(&path).is_ok() {
            return Ok(false);
        }
        let mut retained = Vec::new();
        for existing in json_files(&directory)? {
            let modified = fs::metadata(&existing)?
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            if now.saturating_sub(modified) > 30 * 86400 {
                fs::remove_file(existing)?;
            } else {
                retained.push((modified, existing));
            }
        }
        retained.sort();
        for (_, existing) in retained.iter().take(retained.len().saturating_sub(255)) {
            fs::remove_file(existing)?;
        }
        atomic_json(&path, event)?;
        self.queue_community(
            crate::community_events::CommunityEvent::Incident(event.clone()),
            now,
        )?;
        Ok(true)
    }
    /// Locally recorded incidents, newest first (for diagnostics and tests).
    /// # Errors
    /// Returns an error when the folder cannot be listed.
    pub fn incidents(&self) -> Result<Vec<crate::incidents::IncidentEvent>> {
        let mut result = Vec::new();
        for path in json_files(&self.root.join("Incidents"))? {
            if let Ok(event) = read_json::<crate::incidents::IncidentEvent>(&path) {
                let modified = fs::metadata(&path)?.modified()?;
                result.push((modified, event));
            }
        }
        result.sort_by_key(|a| std::cmp::Reverse(a.0));
        Ok(result.into_iter().map(|(_, e)| e).collect())
    }
    /// First-run progress is opt-in only. An existing installation without a
    /// funnel record isn't retroactively treated as a new setup after upgrade.
    /// # Errors
    /// Returns an error when consent/identity persistence or queueing fails.
    pub fn setup_step(
        &self,
        step: crate::community_events::SetupStep,
        failure_kind: Option<crate::community_events::SetupFailure>,
        steam_signed_in: Option<bool>,
        now: u64,
    ) -> Result<()> {
        use crate::community_events::{CommunityEvent, SetupEvent, SetupStep, month_id};
        let _edit = SETUP_EDITS
            .lock()
            .map_err(|_| anyhow::anyhow!("setup progress lock poisoned"))?;
        if self.consent()?.choice != ConsentChoice::Granted {
            return Ok(());
        }
        let path = self.root.join("setup-progress.json");
        let mut identity = if path.try_exists()? {
            read_json::<SetupIdentity>(&path)?
        } else {
            if step != SetupStep::SetupStarted
                || self
                    .root
                    .join("machines/default/runtime.ext4")
                    .try_exists()?
            {
                return Ok(());
            }
            SetupIdentity {
                month: month_id(now),
                install_id: random_hex_id()?,
                started: now,
                completed: std::collections::BTreeSet::default(),
            }
        };
        if identity.month != month_id(now) {
            identity.month = month_id(now);
            identity.install_id = random_hex_id()?;
        }
        let first = identity.completed.insert(step);
        // A later success replaces a failure, never the other way round.
        // Failures have their own file: older versions refuse new fields.
        let failures = self.root.join("setup-failures.json");
        let mut failed = if failures.try_exists()? {
            read_json::<std::collections::BTreeSet<SetupStep>>(&failures)?
        } else {
            std::collections::BTreeSet::default()
        };
        let recovered = failure_kind.is_none() && failed.remove(&step);
        if !first && !recovered {
            return atomic_json(&path, &identity);
        }
        if failure_kind.is_some() {
            failed.insert(step);
        }
        self.queue_community(
            CommunityEvent::Setup(SetupEvent {
                schema_version: SCHEMA_VERSION,
                install_id: identity.install_id.clone(),
                step,
                elapsed_seconds: now.saturating_sub(identity.started).min(31 * 86400),
                failure_kind,
                steam_signed_in,
            }),
            now,
        )?;
        if recovered || failure_kind.is_some() {
            atomic_json(&failures, &failed)?;
        }
        atomic_json(&path, &identity)
    }
    /// # Errors
    ///
    /// Returns an error when the consent file cannot be read or has an
    /// unsupported format.
    pub fn consent(&self) -> Result<ConsentRecord> {
        if uploads_disabled(&self.root) {
            return Ok(ConsentRecord {
                choice: ConsentChoice::Declined,
                ..ConsentRecord::default()
            });
        }
        let path = self.consent_path();
        if !path.try_exists()? {
            return Ok(ConsentRecord::default());
        }
        // Ask again, and share nothing until then.
        let record = match read_json::<ConsentRecord>(&path) {
            Ok(record) if record.schema_version == SCHEMA_VERSION => record,
            Ok(_) => return Ok(ConsentRecord::default()),
            Err(error) => {
                eprintln!("PORTWYN_SHARING_CHOICE_IGNORED:{error:#}");
                return Ok(ConsentRecord::default());
            }
        };
        // A changed disclosure requires another decision rather than silently
        // expanding an earlier permission.
        if record.privacy_version != PRIVACY_VERSION {
            return Ok(ConsentRecord::default());
        }
        Ok(record)
    }
    /// # Errors
    ///
    /// Returns [`ConsentRequired`] when the player has not decided yet, or an
    /// error when the consent file cannot be read.
    pub fn require_decision(&self) -> Result<ConsentRecord> {
        let record = self.consent()?;
        if record.choice == ConsentChoice::Undecided {
            return Err(ConsentRequired.into());
        }
        Ok(record)
    }
    /// The caller must obtain an explicit Yes or No from the player. Revocation
    /// deletes unsent automatic summaries; local session history is retained.
    ///
    /// # Errors
    ///
    /// Returns an error when the choice is undecided, the queue lock is
    /// poisoned, or the consent record or queue cannot be written.
    pub fn set_consent(&self, choice: ConsentChoice, now: u64) -> Result<()> {
        ensure!(
            choice != ConsentChoice::Undecided,
            "consent needs an explicit choice"
        );
        let _edit = QUEUE_EDITS
            .lock()
            .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
        private_dir(&self.root)?;
        atomic_json(
            &self.consent_path(),
            &ConsentRecord {
                schema_version: SCHEMA_VERSION,
                privacy_version: PRIVACY_VERSION,
                choice,
                decided_unix_seconds: now,
            },
        )?;
        // Cancels even a revoke/regrant within one wall-clock second, including
        // through a separately opened store in this app process.
        self.coordination
            .consent_generation
            .fetch_add(1, Ordering::AcqRel);
        if choice == ConsentChoice::Declined {
            self.clear_pending_locked()?;
        }
        Ok(())
    }
    /// Persist a completed or hang-checkpointed record, and queue only a
    /// finalized known-title session collected after consent was granted.
    ///
    /// # Errors
    ///
    /// Returns an error when the record identity or schema is invalid, or the
    /// record or its queued summary cannot be written.
    pub fn save_session(&self, record: &SessionRecord, final_record: bool, now: u64) -> Result<()> {
        ensure!(valid_id(&record.session_id), "invalid session identity");
        ensure!(
            record.schema_version == SCHEMA_VERSION,
            "unsupported session schema"
        );
        let mut saved_record = record.clone();
        saved_record.finalized = final_record;
        atomic_json_with_durability(
            &self
                .sessions_path()
                .join(format!("{}.json", record.session_id)),
            &saved_record,
            final_record,
        )?;
        // A live checkpoint is local only. Don't wait behind upload queue
        // edits on the game timer or read consent until the session ends.
        if !final_record {
            return Ok(());
        }
        let _edit = QUEUE_EDITS
            .lock()
            .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
        let consent = self.consent()?;
        if consent.choice == ConsentChoice::Granted
            && record.started_unix_seconds >= consent.decided_unix_seconds
            && let Some(event) = record.upload_event()
        {
            private_dir(&self.queue_path())?;
            let path = self
                .queue_path()
                .join(format!("{}.json", record.session_id));
            let previous = read_queued::<QueuedEvent>(&path)?.map_or(0, |queued| queued.generation);
            let generation = previous
                .max(QUEUE_GENERATION.load(Ordering::Relaxed))
                .checked_add(1)
                .context("telemetry queue generation exhausted")?;
            QUEUE_GENERATION.store(generation, Ordering::Relaxed);
            atomic_json(
                &path,
                &QueuedEvent {
                    generation,
                    queued_unix_seconds: now,
                    event,
                },
            )?;
            self.prune_pending(now)?;
        }
        Ok(())
    }
    /// Session records, newest first. An unreadable or unsupported record is
    /// skipped, so one bad file never hides the rest of History.
    ///
    /// # Errors
    ///
    /// Returns an error when the sessions folder cannot be listed.
    pub fn sessions(&self) -> Result<Vec<SessionRecord>> {
        use portwyn_core::beneath;
        let directory = self.sessions_path();
        let files = json_files(&directory)?;
        if files.is_empty() {
            return Ok(Vec::new());
        }
        // Walk the physical path once per refresh. Keep using the same
        // directory even if a name changes while reading the history.
        let root = beneath::open_root(Path::new("/"))?;
        let dir = beneath::open_dirs(root, directory.strip_prefix("/")?)?;
        let read = |path: &Path| -> Result<SessionRecord> {
            let name = path.file_name().context("missing session file name")?;
            let bytes = beneath::read_file(&dir, name, MAX_JSON)?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let mut cache = SESSIONS
            .lock()
            .map_err(|_| anyhow::anyhow!("session history lock poisoned"))?;
        // Keep only what this folder still holds.
        let mut old = cache.remove(&directory).unwrap_or_default();
        let known = cache.entry(directory.clone()).or_default();
        let mut result = Vec::new();
        for path in files {
            // Read before the file, so a later save is always noticed.
            let version = fs::symlink_metadata(&path)
                .ok()
                .map(|m| (m.ino(), m.mtime(), m.mtime_nsec(), m.len()));
            if let Some((seen, record)) = old.remove(&path)
                && Some(seen) == version
            {
                result.push(record.clone());
                known.insert(path, (seen, record));
                continue;
            }
            match read(&path) {
                Ok(record) if record.schema_version == SCHEMA_VERSION => {
                    if let Some(version) = version {
                        known.insert(path, (version, record.clone()));
                    }
                    result.push(record);
                }
                Ok(_) => eprintln!(
                    "Session history: skipped {}: unsupported record",
                    path.display()
                ),
                Err(error) => eprintln!("Session history: skipped {}: {error:#}", path.display()),
            }
        }
        result.sort_by_key(|record| std::cmp::Reverse(record.started_unix_seconds));
        Ok(result)
    }
    /// # Errors
    ///
    /// Returns an error when the queue lock is poisoned or a pending summary
    /// cannot be removed.
    pub fn clear_pending(&self) -> Result<()> {
        let _edit = QUEUE_EDITS
            .lock()
            .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
        self.clear_pending_locked()
    }
    fn clear_pending_locked(&self) -> Result<()> {
        for path in json_files(&self.queue_path())? {
            fs::remove_file(path)?;
        }
        for path in json_files(&self.community_queue_path())? {
            fs::remove_file(path)?;
        }
        Ok(())
    }
    pub(crate) fn has_pending(&self) -> Result<bool> {
        let _edit = QUEUE_EDITS
            .lock()
            .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
        Ok(!json_files(&self.queue_path())?.is_empty()
            || !json_files(&self.community_queue_path())?.is_empty())
    }
    fn prune_pending(&self, now: u64) -> Result<()> {
        let mut retained = Vec::new();
        for path in json_files(&self.queue_path())? {
            let Some(event) = read_queued::<QueuedEvent>(&path)? else {
                continue;
            };
            if now.saturating_sub(event.queued_unix_seconds) > QUEUE_AGE_SECONDS
                || event.queued_unix_seconds > now.saturating_add(300)
            {
                fs::remove_file(path)?;
            } else {
                retained.push((event.queued_unix_seconds, path));
            }
        }
        retained.sort();
        let drop_count = retained.len().saturating_sub(MAX_PENDING);
        for (_, path) in retained.into_iter().take(drop_count) {
            fs::remove_file(path)?;
        }
        Ok(())
    }
    /// Upload through the bounded system HTTPS transport. The native app calls
    /// this on its worker only after a deployment endpoint has been approved.
    ///
    /// # Errors
    ///
    /// Returns an error under the same conditions as [`Self::upload_pending`].
    pub fn upload_pending_https(&self, endpoint: &str, now: u64) -> Result<usize> {
        self.upload_pending(endpoint, &HttpsSummaryTransport::for_root(&self.root), now)
    }

    /// Call from a background worker at session end or an explicit retry.
    /// Without current consent this returns before validating the endpoint or
    /// invoking the transport (including DNS). No historical backfill.
    ///
    /// # Errors
    ///
    /// Returns an error when consent cannot be read, the endpoint is invalid,
    /// or the pending queue or the transport fails.
    pub fn upload_pending(
        &self,
        endpoint: &str,
        transport: &impl SummaryTransport,
        now: u64,
    ) -> Result<usize> {
        self.upload_pending_controlled(endpoint, transport, now, &|| true)
    }

    pub(crate) fn upload_pending_controlled(
        &self,
        endpoint: &str,
        transport: &impl SummaryTransport,
        now: u64,
        keep_running: &dyn Fn() -> bool,
    ) -> Result<usize> {
        let consent = self.consent()?;
        let consent_generation = self.coordination.consent_generation.load(Ordering::Acquire);
        let allowed = || {
            keep_running()
                && consent.choice == ConsentChoice::Granted
                && self.coordination.consent_generation.load(Ordering::Acquire)
                    == consent_generation
                && self.consent().is_ok_and(|record| record == consent)
        };
        if !allowed() {
            return Ok(0);
        }
        // A second worker/manual retry never overlaps an existing attempt.
        // This permit does not prevent finalization or consent revocation.
        let Some(_attempt) = UploadAttempt::acquire(&self.coordination.upload_active) else {
            return Ok(0);
        };
        validate_endpoint(endpoint)?;
        let mut sent = 0;
        let mut refused = None;
        let paths = {
            let _edit = QUEUE_EDITS
                .lock()
                .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
            self.prune_pending(now)?;
            json_files(&self.queue_path())?
        };
        for chunk in paths.chunks(32) {
            if !allowed() {
                break;
            }
            let batch = {
                let _edit = QUEUE_EDITS
                    .lock()
                    .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
                let mut batch = Vec::new();
                for path in chunk {
                    if let Some(queued) = read_queued::<QueuedEvent>(path)? {
                        QUEUE_GENERATION.fetch_max(queued.generation, Ordering::Relaxed);
                        batch.push((path.clone(), queued));
                    }
                }
                batch
            };
            if batch.is_empty() {
                continue;
            }
            let events: Vec<_> = batch.iter().map(|(_, queued)| &queued.event).collect();
            let body = serde_json::to_vec(
                &serde_json::json!({"schema_version": SCHEMA_VERSION, "events": events}),
            )?;
            // The production transport rechecks permission before spawn/DNS
            // and while its child runs, as well as at every batch boundary.
            if let Err(error) = transport.post_controlled(endpoint, &body, &allowed) {
                refused = Some(error);
                break;
            }
            let _edit = QUEUE_EDITS
                .lock()
                .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
            for (path, uploaded) in batch {
                if path.try_exists()?
                    && read_json::<QueuedEvent>(&path)?.generation == uploaded.generation
                {
                    fs::remove_file(path)?;
                    sent += 1;
                }
            }
        }
        // A refused summary must not hold back ratings and setup steps. When
        // the service is out of reach, one more try shows it.
        let (community, failure) =
            self.upload_community(endpoint, transport, now, &allowed, refused.is_some())?;
        if let Some(error) = refused {
            return Err(error);
        }
        sent += community;
        match failure {
            Some(error) if sent == 0 => Err(error),
            _ => Ok(sent),
        }
    }

    /// Ratings, setup steps and incidents, one request each. Returns how many
    /// were sent and the last refusal.
    fn upload_community(
        &self,
        endpoint: &str,
        transport: &impl SummaryTransport,
        now: u64,
        allowed: &dyn Fn() -> bool,
        after_refusal: bool,
    ) -> Result<(usize, Option<anyhow::Error>)> {
        let mut sent = 0;
        let mut community_paths = json_files(&self.community_queue_path())?;
        // Incidents last: a service without their route must not hold back
        // ratings and setup steps.
        community_paths.sort_by_key(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("incident-"))
        });
        // One refused event (a service without that route yet, a rate limit)
        // must not hold back the others; two failures in a row end the attempt.
        let mut failure = None;
        let mut failures_in_row = u32::from(after_refusal);
        for path in community_paths.iter().take(MAX_PENDING) {
            if !allowed() || failures_in_row >= 2 {
                break;
            }
            let Some(queued) = community_for_upload(path)? else {
                continue;
            };
            if now.saturating_sub(queued.queued_unix_seconds) > QUEUE_AGE_SECONDS {
                fs::remove_file(path)?;
                continue;
            }
            let base = endpoint
                .strip_suffix("/v1/events")
                .context("community events need the approved service")?;
            if let Err(error) = transport.post_controlled(
                &format!("{base}/v1/{}", queued.event.endpoint()),
                &queued.event.body()?,
                allowed,
            ) {
                failure = Some(error);
                failures_in_row += 1;
                continue;
            }
            failures_in_row = 0;
            let _edit = QUEUE_EDITS
                .lock()
                .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
            if path.try_exists()?
                && read_json::<QueuedCommunityEvent>(path)?.generation == queued.generation
            {
                fs::remove_file(path)?;
                sent += 1;
            }
        }
        Ok((sent, failure))
    }
}

// The queue filename and the local Incident record use a deterministic key
// for deduplication. Give the service an independent ID before the first
// attempt, including for queues written by older builds. Persist it for retries.
fn community_for_upload(path: &Path) -> Result<Option<QueuedCommunityEvent>> {
    let _edit = QUEUE_EDITS
        .lock()
        .map_err(|_| anyhow::anyhow!("telemetry queue lock poisoned"))?;
    let Some(mut queued) = read_queued::<QueuedCommunityEvent>(path)? else {
        return Ok(None);
    };
    if path.file_stem() == Some(std::ffi::OsStr::new(&queued.event.key()))
        && let crate::community_events::CommunityEvent::Incident(note) = &mut queued.event
    {
        note.incident_id = random_hex_id()?;
        atomic_json(path, &queued)?;
    }
    Ok(Some(queued))
}

fn random_hex_id() -> Result<String> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut result = String::with_capacity(32);
    for byte in bytes {
        result.push(char::from(DIGITS[usize::from(byte >> 4)]));
        result.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    Ok(result)
}

/// The shipped default is no endpoint. HTTPS and an explicit consent check are
/// required by `TelemetryStore` before a transport sees any data.
pub trait SummaryTransport {
    /// # Errors
    ///
    /// Returns an error when the summary cannot be delivered.
    fn post(&self, endpoint: &str, body: &[u8]) -> Result<()>;
    /// A transport which can block must observe cancellation while in flight.
    ///
    /// # Errors
    ///
    /// Returns an error when the upload is cancelled or delivery fails.
    fn post_controlled(
        &self,
        endpoint: &str,
        body: &[u8],
        keep_running: &dyn Fn() -> bool,
    ) -> Result<()> {
        ensure!(keep_running(), "telemetry upload cancelled");
        self.post(endpoint, body)
    }
}

/// Marker a test harness puts in a disposable app-state root. Such a root
/// never sends summaries, community events or shared shaders, whatever its
/// copied consent says. Downloads still work.
pub const NO_UPLOADS_MARKER: &str = ".portwyn-no-uploads";
#[must_use]
pub fn uploads_disabled(root: &Path) -> bool {
    fs::symlink_metadata(root.join(NO_UPLOADS_MARKER)).is_ok()
}

/// One line of 32–256 URL-safe characters in this file marks the app-state
/// root as one of the project's test Macs: its summaries and ratings carry
/// [`TESTER_HEADER`], which the service uses only to label them. Never logged.
pub const TESTER_TOKEN_FILE: &str = "tester-token";
pub(crate) const TESTER_HEADER: &str = "X-Portwyn-Tester";

/// The tester token in `root`, or `None` when absent or malformed.
pub(crate) fn tester_token(root: &Path) -> Option<String> {
    let path = root.join(TESTER_TOKEN_FILE);
    crate::private_storage::private_file(&path).ok()?;
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > 512 {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let token = text.strip_suffix('\n').unwrap_or(&text);
    ((32..=256).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then(|| token.to_owned())
}

/// Only summaries and ratings are labelled.
fn tester_labelled(endpoint: &str) -> bool {
    endpoint.ends_with("/v1/events") || endpoint.ends_with("/v1/ratings")
}

/// curl arguments for one upload. The tester header is read from a private
/// file (`--header @file`), so the token never appears in argv.
fn upload_args(endpoint: &str, header_file: Option<&Path>) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = [
        "--disable",
        "--silent",
        "--show-error",
        "--fail",
        "--proto",
        crate::telemetry_upload::curl_protocol(endpoint),
        "--connect-timeout",
        "5",
        "--max-time",
        "15",
        "--max-redirs",
        "0",
        "--request",
        "POST",
        "--header",
        "Content-Type: application/json",
        "--data-binary",
        "@-",
        "--output",
        "/dev/null",
        "--write-out",
        "%{http_code}",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if let Some(file) = header_file {
        let mut at = std::ffi::OsString::from("@");
        at.push(file);
        args.extend(["--header".into(), at]);
    }
    args.push(endpoint.into());
    args
}

/// macOS ships curl; keep its config, redirects, cookies and credentials out.
/// Call only on a worker thread. It makes at most one bounded attempt; queue
/// retention/retry is controlled above rather than by a hidden curl loop.
pub(crate) struct HttpsSummaryTransport {
    root: PathBuf,
}
impl HttpsSummaryTransport {
    /// Uploads for the app-state `root`, which may hold [`TESTER_TOKEN_FILE`].
    pub(crate) fn for_root(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }
}
impl SummaryTransport for HttpsSummaryTransport {
    fn post(&self, endpoint: &str, body: &[u8]) -> Result<()> {
        self.post_controlled(endpoint, body, &|| true)
    }
    fn post_controlled(
        &self,
        endpoint: &str,
        body: &[u8],
        keep_running: &dyn Fn() -> bool,
    ) -> Result<()> {
        validate_endpoint(endpoint)?;
        ensure!(body.len() <= 1024 * 1024, "telemetry batch too large");
        let header = match tester_labelled(endpoint)
            .then(|| tester_token(&self.root))
            .flatten()
        {
            Some(token) => {
                // tempfile creates it 0600; removed when dropped after curl.
                let mut file = tempfile::NamedTempFile::new()?;
                writeln!(file, "{TESTER_HEADER}: {token}")?;
                file.flush()?;
                Some(file)
            }
            None => None,
        };
        run_upload_command(
            portwyn_host_tools::env::command("/usr/bin/curl").args(upload_args(
                endpoint,
                header.as_ref().map(tempfile::NamedTempFile::path),
            )),
            body,
            keep_running,
        )
    }
}

struct UploadChild(Child);
impl Drop for UploadChild {
    fn drop(&mut self) {
        // Runs only on the upload worker, never in controller/UI Drop.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run_upload_command(
    command: &mut Command,
    body: &[u8],
    keep_running: &dyn Fn() -> bool,
) -> Result<()> {
    let status = run_curl(command, body, keep_running, Duration::from_secs(16))?;
    ensure!(
        (200..300).contains(&status),
        "telemetry upload failed; retained for a later retry"
    );
    Ok(())
}

/// Runs one bounded curl whose `--write-out` is the HTTP status, and returns it.
pub(crate) fn run_curl(
    command: &mut Command,
    body: &[u8],
    keep_running: &dyn Fn() -> bool,
    timeout: Duration,
) -> Result<u16> {
    // curl --fail exits 22 on an HTTP error but still writes the status.
    match run_curl_with_exit(command, body, keep_running, timeout)? {
        (Some(0 | 22), Some(code)) => Ok(code),
        _ => bail!("telemetry upload failed; retained for a later retry"),
    }
}

/// [`run_curl`], with curl's exit code and any HTTP status it wrote.
pub(crate) fn run_curl_with_exit(
    command: &mut Command,
    body: &[u8],
    keep_running: &dyn Fn() -> bool,
    timeout: Duration,
) -> Result<(Option<i32>, Option<u16>)> {
    ensure!(keep_running(), "telemetry upload cancelled");
    // An unlinked private file avoids an uncancellable pipe write when the
    // child is waiting on DNS/TLS or does not consume its input.
    let mut input = tempfile::tempfile()?;
    input.write_all(body)?;
    input.rewind()?;
    ensure!(keep_running(), "telemetry upload cancelled");
    let mut child = UploadChild(
        command
            .stdin(Stdio::from(input))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        ensure!(keep_running(), "telemetry upload cancelled");
        ensure!(Instant::now() < deadline, "telemetry upload timed out");
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut output = Vec::new();
    child
        .0
        .stdout
        .take()
        .context("upload result pipe missing")?
        .take(16)
        .read_to_end(&mut output)?;
    let http_status = std::str::from_utf8(&output)
        .ok()
        .and_then(|s| s.parse::<u16>().ok());
    Ok((status.code(), http_status))
}

pub(crate) fn validate_endpoint(endpoint: &str) -> Result<()> {
    // Plain HTTP only to this Mac's loopback (developer local service).
    let Some(rest) = endpoint.strip_prefix("https://").or_else(|| {
        crate::telemetry_upload::loopback_url(endpoint)
            .then(|| endpoint.strip_prefix("http://"))
            .flatten()
    }) else {
        bail!("telemetry endpoint must use HTTPS");
    };
    ensure!(
        !rest.is_empty()
            && rest.len() <= 512
            && !rest.contains(['@', '?', '#', '\\'])
            && !rest.chars().any(char::is_whitespace),
        "invalid telemetry endpoint"
    );
    let host = rest.split('/').next().unwrap_or_default();
    ensure!(
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)),
        "invalid telemetry host"
    );
    Ok(())
}

pub(crate) fn valid_id(id: &str) -> bool {
    (32..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
}
pub(crate) use crate::private_storage::private_dir;
pub(crate) fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    atomic_json_with_durability(path, value, true)
}
pub(crate) fn atomic_json_with_durability(
    path: &Path,
    value: &impl Serialize,
    durable: bool,
) -> Result<()> {
    crate::storage_retention::real_path(path)?;
    let parent = path.parent().context("telemetry path has no parent")?;
    private_dir(parent)?;
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    // Several callers save on a timer. Unchanged content costs no flush.
    if unchanged(path, &bytes) {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(&bytes)?;
    // Active session and scan checkpoints can replay after power loss.
    // Avoid forcing filesystem synchronization during gameplay; explicit consent,
    // completed records and upload queue changes remain durable.
    if durable {
        file.as_file().sync_data()?;
    }
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}
fn unchanged(path: &Path, bytes: &[u8]) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_file()
            && meta.len() == bytes.len() as u64
            && meta.permissions().mode() & 0o777 == 0o600
    }) && fs::read(path).is_ok_and(|old| old == bytes)
}
/// A queued upload. None when it is gone, or was damaged and is now removed:
/// one bad file must not stop the others.
fn read_queued<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    match read_json(path) {
        Ok(queued) => Ok(Some(queued)),
        Err(error)
            if meta.is_file() && (meta.len() > MAX_JSON || error.is::<serde_json::Error>()) =>
        {
            eprintln!("Sharing: removed a damaged file from the queue: {error:#}");
            fs::remove_file(path)?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    crate::storage_retention::real_path(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_JSON,
        "invalid or oversized telemetry file"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
type SessionFiles = std::collections::BTreeMap<PathBuf, ((u64, i64, i64, u64), SessionRecord)>;
/// Parsed session files by folder. A save replaces its file, so an unchanged
/// inode and time mean unchanged content.
static SESSIONS: std::sync::Mutex<std::collections::BTreeMap<PathBuf, SessionFiles>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn json_files(root: &Path) -> Result<Vec<PathBuf>> {
    crate::storage_retention::real_path(root)?;
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry.path().extension().is_some_and(|v| v == "json")
            && entry
                .path()
                .file_stem()
                .and_then(|v| v.to_str())
                .is_some_and(|name| {
                    if root.file_name().is_some_and(|v| v == "CommunityPending") {
                        name.strip_prefix("rating-").is_some_and(valid_id)
                            || name.strip_prefix("incident-").is_some_and(valid_id)
                            || name
                                .strip_prefix("setup-")
                                .and_then(|v| v.split_once('-'))
                                .is_some_and(|(id, step)| {
                                    valid_id(id)
                                        && [
                                            "SetupStarted",
                                            "RuntimeDownloaded",
                                            "LinuxStarted",
                                            "SteamSignedIn",
                                            "FirstGameLaunched",
                                            "FirstFrameShown",
                                        ]
                                        .contains(&step)
                                })
                    } else {
                        valid_id(name)
                    }
                })
        {
            result.push(entry.path());
        }
    }
    result.sort();
    Ok(result)
}

/// Immutable exact JSON preview. The caller displays `contents()`, then saves or
/// sends these exact bytes only after a separate user action.
pub struct ReportPreview {
    json: String,
    id: String,
    files: Vec<String>,
}
impl ReportPreview {
    /// Attach only a user-selected, metadata-free PNG produced by the native UI.
    /// The full JSON, including these exact bytes, is previewed before export.
    /// # Errors
    /// Rejects oversized/non-PNG attachments or serialization errors.
    pub fn with_screenshot(mut self, png: &[u8]) -> Result<Self> {
        use base64::Engine;
        ensure!(
            png.len() <= 4 * 1024 * 1024 && png.starts_with(b"\x89PNG\r\n\x1a\n"),
            "invalid report screenshot"
        );
        let mut value: serde_json::Value = serde_json::from_str(&self.json)?;
        value["screenshot"] = serde_json::json!({
            "format": "png", "base64": base64::engine::general_purpose::STANDARD.encode(png),
        });
        self.json = serde_json::to_string_pretty(&value)?;
        Ok(self)
    }
    /// Name the Mac, its macOS and memory in the summary, so whoever reads
    /// the report doesn't have to ask.
    ///
    /// # Errors
    /// Returns an error when the report can't be serialized.
    pub fn with_mac(mut self, mac: &crate::mac_info::MacInfo) -> Result<Self> {
        let mut value: serde_json::Value = serde_json::from_str(&self.json)?;
        value["summary"]["mac"] = serde_json::to_value(mac)?;
        self.json = serde_json::to_string_pretty(&value)?;
        Ok(self)
    }
    /// # Errors
    ///
    /// Returns an error when there are too many log tails or the report cannot
    /// be serialized.
    pub fn create(
        record: &SessionRecord,
        log_tails: &[(String, String)],
        description: &str,
        personal_values: &[String],
    ) -> Result<Self> {
        ensure!(log_tails.len() <= 8, "too many report log tails");
        // A diagnostic can repeat the same identifiers in a log or route.
        // Keep them out of the preview as well as the serialized record.
        let mut private = personal_values.to_vec();
        private.push(record.session_id.clone());
        if record.started_unix_seconds >= 1_000_000_000 {
            private.push(record.started_unix_seconds.to_string());
        }
        if let Some(name) = &record.identity.executable_name {
            private.push(name.rsplit(['/', '\\']).next().unwrap_or(name).to_owned());
        }
        private.extend(record.identity.executable_sha256.iter().cloned());
        if let Some(loaded) = &record.route.loaded {
            private.push(loaded.program.clone());
        }
        private.extend(record.versions.get("portwyn-run-id").cloned());
        for key in record.route.actual.keys() {
            if let Some(program) = key
                .strip_prefix("process:")
                .or_else(|| key.strip_prefix("loaded:"))
                .or_else(|| key.strip_prefix("renderer:"))
            {
                private.push(program.to_owned());
            }
        }
        if let Some(title) = record
            .title_id()
            .and_then(|id| portwyn_core::title_key::TitleKey::parse(&id))
            && !title.shareable()
        {
            private.push(title.title_id());
            if title.store_app_id().len() == 64 {
                private.push(title.store_app_id().to_owned());
            }
        }
        let logs = log_tails
            .iter()
            .enumerate()
            .map(|(index, (_, text))| {
                // File paths/names are not copied into the report.
                (
                    format!("log-{}", index + 1),
                    scrub_log(&tail(text, 64 * 1024), &private),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut summary = serde_json::to_value(record)?;
        let fields = summary.as_object_mut().context("invalid session record")?;
        fields.remove("session_id");
        fields.remove("started_unix_seconds");
        if let Some(versions) = summary["versions"].as_object_mut() {
            versions.remove("portwyn-run-id");
        }
        if let Some(requested) = summary["route"]["requested"].as_object_mut() {
            requested.remove("title_id");
        }
        if let Some(loaded) = summary["route"]["loaded"].as_object_mut() {
            loaded.remove("program");
        }
        if let Some(actual) = summary["route"]["actual"].as_object_mut() {
            // Preserve the graphics choices without sending process names as JSON keys.
            for (index, (key, value)) in std::mem::take(actual).into_iter().enumerate() {
                let label = match key.split_once(':') {
                    Some((kind @ ("process" | "loaded" | "renderer"), _)) => {
                        format!("{kind}:{}", index + 1)
                    }
                    _ => key,
                };
                actual.insert(label, value);
            }
        }
        summary["identity"] = serde_json::json!({
            "title": record.identity.shared_title(),
            "process_role": record.identity.process_role,
        });
        let id = report_id()?;
        let mut value = serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "report_id": id,
            "summary": summary,
            "description": scrub_text(&description.chars().take(8192).collect::<String>(), &private),
            "logs": logs,
        });
        scrub_json(&mut value, &private);
        let json = serde_json::to_string_pretty(&value)?;
        let files = log_tails
            .iter()
            .filter(|(name, _)| !name.is_empty())
            .map(|(name, _)| name.clone())
            .collect();
        Ok(Self { json, id, files })
    }
    /// Local filenames shown in the review. These stay out of the JSON.
    #[must_use]
    pub fn files(&self) -> &[String] {
        &self.files
    }
    #[must_use]
    pub fn contents(&self) -> &str {
        &self.json
    }
    /// The ID a tester quotes, as `XXXXX-XXXXX`.
    #[must_use]
    pub fn display_id(&self) -> String {
        format!("{}-{}", &self.id[..5], &self.id[5..])
    }
    /// Sends exactly `contents()` to the report endpoint. Call off the main
    /// thread, only after the tester chose Send Report. A report the service
    /// already holds under this ID counts as sent, so retrying is safe.
    ///
    /// # Errors
    ///
    /// Returns an error when the endpoint is invalid, the upload is cancelled
    /// or times out, or the service refuses the report.
    pub fn send(&self, endpoint: &str, keep_running: &dyn Fn() -> bool) -> Result<()> {
        validate_endpoint(endpoint)?;
        ensure!(self.json.len() <= MAX_REPORT_BYTES, "report too large");
        let status = run_curl(
            portwyn_host_tools::env::command("/usr/bin/curl").args([
                "--disable",
                "--silent",
                "--show-error",
                "--fail",
                "--proto",
                crate::telemetry_upload::curl_protocol(endpoint),
                "--connect-timeout",
                "10",
                "--max-time",
                "90",
                "--max-redirs",
                "0",
                "--request",
                "POST",
                "--header",
                "Content-Type: application/json",
                "--data-binary",
                "@-",
                "--output",
                "/dev/null",
                "--write-out",
                "%{http_code}",
                endpoint,
            ]),
            self.json.as_bytes(),
            keep_running,
            Duration::from_secs(92),
        )?;
        ensure!(
            status == 201 || status == 409,
            "the report service answered {status}"
        );
        Ok(())
    }
    /// Writes the report beside `path` and renames it into place, so a file
    /// the player chose to replace is swapped whole and a symlink at `path` is
    /// replaced, never followed.
    ///
    /// # Errors
    ///
    /// Returns an error when an ancestor is a symlink, or the report cannot
    /// be written, synced or moved into place.
    pub fn save(&self, path: &Path) -> Result<()> {
        let parent = path.parent().context("report path has no parent")?;
        crate::storage_retention::real_path(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(self.json.as_bytes())?;
        file.as_file().sync_data()?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

/// The service's limit (services/telemetry/src/reports.ts).
const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;

/// Ten characters from an alphabet without 0, O, 1 or I (about 50 bits).
fn report_id() -> Result<String> {
    const ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut bytes = [0_u8; 10];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .context("could not read the system random source")?;
    Ok(bytes
        .iter()
        .map(|b| char::from(ALPHABET[usize::from(b % 32)]))
        .collect())
}

fn tail(text: &str, bytes: usize) -> String {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}
fn scrub_json(value: &mut serde_json::Value, personal_values: &[String]) {
    match value {
        serde_json::Value::String(s) => *s = scrub_text(s, personal_values),
        serde_json::Value::Array(values) => {
            for value in values {
                scrub_json(value, personal_values);
            }
        }
        serde_json::Value::Object(values) => {
            for value in values.values_mut() {
                scrub_json(value, personal_values);
            }
        }
        _ => {}
    }
}
/// Also takes out e-mail addresses. A player's own note keeps them: they may
/// have left one to be answered at.
#[must_use]
pub fn scrub_log(text: &str, personal_values: &[String]) -> String {
    let scrubbed = scrub_text(text, personal_values);
    let in_address = |ch: char| ch.is_alphanumeric() || "@._%+-".contains(ch);
    let mut output = String::with_capacity(scrubbed.len());
    let mut rest = scrubbed.as_str();
    while let Some(start) = rest.find(in_address) {
        output.push_str(&rest[..start]);
        let word = &rest[start..];
        let end = word.find(|ch| !in_address(ch)).unwrap_or(word.len());
        output.push_str(if is_email(&word[..end]) {
            "[private]"
        } else {
            &word[..end]
        });
        rest = &word[end..];
    }
    output.push_str(rest);
    output
}

/// Not `name@1.2` or `symbol@GLIBC_2.17`.
fn is_email(word: &str) -> bool {
    word.trim_end_matches('.')
        .split_once('@')
        .is_some_and(|(name, host)| {
            !name.is_empty()
                && host.rsplit_once('.').is_some_and(|(domain, top)| {
                    !domain.is_empty() && top.len() > 1 && top.chars().all(char::is_alphabetic)
                })
        })
}

/// An IP address, with or without a port, or a Steam ID. `text` is a run of hex
/// digits, `.` and `:`, so a label or extension beside the value can leave letters
/// in it: "e:192.0.2.1" of "remote:192.0.2.1", "….cf" of "….cfg".
fn is_address_or_account(text: &str) -> bool {
    use std::net::{IpAddr, Ipv4Addr};
    let is_ip = |text: &str| text.parse::<IpAddr>().is_ok();
    let bare = text.trim_end_matches(['.', ':']);
    is_ip(text)
        || std::iter::once(bare)
            .chain(bare.match_indices(':').map(|(at, _)| &bare[at + 1..]))
            .any(|text| {
                is_ip(text)
                    || text
                        .rsplit_once(':')
                        .is_some_and(|(host, port)| is_ip(host) && port.parse::<u16>().is_ok())
            })
        || text
            .split(|ch: char| !ch.is_ascii_digit() && ch != '.')
            .any(|text| text.trim_matches('.').parse::<Ipv4Addr>().is_ok())
        || text
            .split(|ch: char| !ch.is_ascii_digit())
            .any(|digits| digits.len() == 17 && digits.starts_with("7656119"))
}

#[must_use]
pub fn scrub_text(text: &str, personal_values: &[String]) -> String {
    let mut output = String::new();
    let mut private_block = false;
    for line in text.lines() {
        if !output.is_empty() {
            output.push('\n');
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("-----begin ") && lower.contains("private key-----") {
            private_block = true;
        }
        let in_private_block = private_block;
        if lower.contains("-----end ") && lower.contains("private key-----") {
            private_block = false;
        }
        if in_private_block
            || [
                "password",
                "passwd",
                "token",
                "secret",
                "authorization",
                "cookie",
                "steamid",
                "steam_id",
                "accountname",
                "account_name",
                "accountid",
                "account_id",
                "serialnumber",
                "serial_number",
                "private key",
                "username",
                "user_name",
                "loginusers",
                "ipaddress",
                "ip_address",
                "[u:1:",
                "steam_0:",
                "steam_1:",
                // The folder's name is the account number.
                "userdata/",
                "userdata\\",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            output.push_str("[private diagnostic omitted]");
            continue;
        }
        let mut safe = line.to_owned();
        for value in personal_values.iter().filter(|v| !v.is_empty()) {
            let needle = value.to_ascii_lowercase();
            let mut position = 0;
            while let Some(found) = safe[position..].to_ascii_lowercase().find(&needle) {
                let start = position + found;
                safe.replace_range(start..start + value.len(), "[private]");
                position = start + "[private]".len();
            }
        }
        // Paths with spaces are redacted through end-of-line rather than
        // guessing where a user's home path stops.
        let folded = safe.to_ascii_lowercase();
        if let Some(at) = ["/users/", "/home/", "c:\\users\\", "z:\\home\\"]
            .iter()
            .filter_map(|needle| folded.find(needle))
            .min()
        {
            safe.truncate(at);
            safe.push_str("[home path omitted]");
        }
        let mut scrubbed = String::new();
        let mut candidate = String::new();
        let flush = |candidate: &mut String, output: &mut String| {
            output.push_str(if is_address_or_account(candidate) {
                "[private]"
            } else {
                candidate
            });
            candidate.clear();
        };
        for ch in safe.chars() {
            if ch.is_ascii_hexdigit() || ch == '.' || ch == ':' {
                candidate.push(ch);
            } else {
                flush(&mut candidate, &mut scrubbed);
                scrubbed.push(ch);
            }
        }
        flush(&mut candidate, &mut scrubbed);
        output.push_str(&scrubbed);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::{Outcome, OutcomeEvent, Performance, RouteSummary, SessionIdentity};
    use std::cell::Cell;
    #[test]
    fn ratings_are_local_with_sharing_off_and_retry_as_separate_events_with_current_consent() {
        use crate::community_events::Rating;
        struct RatingOnly(Cell<usize>);
        impl SummaryTransport for RatingOnly {
            fn post(&self, endpoint: &str, body: &[u8]) -> Result<()> {
                assert_eq!(endpoint, "https://example.invalid/v1/ratings");
                let event: crate::community_events::RatingEvent = serde_json::from_slice(body)?;
                assert_eq!(event.rating, Rating::Playable);
                self.0.set(self.0.get() + 1);
                Ok(())
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(temp.path()).unwrap();
        let mut rec = record();
        rec.finalized = true;
        store.set_consent(ConsentChoice::Declined, 1).unwrap();
        store.rate_session(&rec, Rating::Perfect, 101).unwrap();
        assert_eq!(
            store.session_rating(&rec.session_id).unwrap(),
            Some(Rating::Perfect)
        );
        assert!(!store.has_pending().unwrap());
        store.set_consent(ConsentChoice::Granted, 1).unwrap();
        store.rate_session(&rec, Rating::Playable, 102).unwrap();
        let failing = Fake {
            calls: Cell::new(0),
            fail: true,
        };
        assert!(
            store
                .upload_pending("https://example.invalid/v1/events", &failing, 103)
                .is_err()
        );
        assert!(store.has_pending().unwrap());
        let transport = RatingOnly(Cell::new(0));
        assert_eq!(
            store
                .upload_pending("https://example.invalid/v1/events", &transport, 104)
                .unwrap(),
            1
        );
        assert!(!store.has_pending().unwrap());
        store.rate_session(&rec, Rating::Issues, 105).unwrap();
        store.set_consent(ConsentChoice::Declined, 106).unwrap();
        assert_eq!(
            store
                .upload_pending("bad endpoint", &transport, 107)
                .unwrap(),
            0
        );
        assert_eq!(transport.0.get(), 1);
        assert!(!store.has_pending().unwrap());
    }
    #[test]
    fn incidents_are_deduplicated_sent_to_their_route_and_a_refusal_does_not_block_others() {
        use crate::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
        struct Service(std::cell::RefCell<Vec<String>>);
        impl SummaryTransport for Service {
            fn post(&self, endpoint: &str, body: &[u8]) -> Result<()> {
                self.0
                    .borrow_mut()
                    .push(endpoint.rsplit('/').next().unwrap().to_owned());
                // An older service without the incidents route answers 404.
                ensure!(
                    !endpoint.ends_with("/v1/incidents") || body.is_empty(),
                    "404"
                );
                Ok(())
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(temp.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 1).unwrap();
        let mut rec = record();
        rec.finalized = true;
        let event = IncidentEvent::for_session(&rec, IncidentClass::Hang, IncidentDetail::NoFrames);
        assert!(store.record_incident(&event, 101).unwrap());
        assert!(!store.record_incident(&event, 102).unwrap());
        store
            .rate_session(&rec, crate::community_events::Rating::Issues, 103)
            .unwrap();
        let service = Service(std::cell::RefCell::default());
        assert_eq!(
            store
                .upload_pending("https://example.invalid/v1/events", &service, 104)
                .unwrap(),
            1
        );
        let mut calls = service.0.borrow().clone();
        calls.sort();
        assert_eq!(calls, ["incidents", "ratings"]);
        // The refused incident stays queued for a later attempt.
        assert!(store.has_pending().unwrap());
        let queue = json_files(&store.community_queue_path()).unwrap();
        assert_eq!(queue.len(), 1);
        let first: QueuedCommunityEvent = read_json(&queue[0]).unwrap();
        let crate::community_events::CommunityEvent::Incident(first) = first.event else {
            panic!("expected a queued incident")
        };
        assert!(first.valid());
        assert_ne!(first.incident_id, event.incident_id);
        assert_eq!(
            community_for_upload(&queue[0]).unwrap().unwrap().event,
            crate::community_events::CommunityEvent::Incident(first)
        );
        let mut bad = event.clone();
        bad.windows_exception = Some("c0000005".into());
        assert!(store.record_incident(&bad, 105).is_err());
        let local = std::fs::read_to_string(
            temp.path()
                .join("Incidents")
                .join(format!("{}.json", event.incident_id)),
        )
        .unwrap();
        assert!(
            !local.contains("alice")
                && !local.contains("Skyhaven")
                && local.contains("\"no-frames\"")
        );
    }
    #[test]
    fn a_refused_summary_or_damaged_file_does_not_hold_back_the_rest() {
        struct Service(std::cell::RefCell<Vec<String>>, bool);
        impl SummaryTransport for Service {
            fn post(&self, endpoint: &str, _body: &[u8]) -> Result<()> {
                self.0
                    .borrow_mut()
                    .push(endpoint.rsplit('/').next().unwrap().to_owned());
                ensure!(self.1 || !endpoint.ends_with("/v1/events"), "400");
                Ok(())
            }
        }
        const URL: &str = "https://example.invalid/v1/events";
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(temp.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 1).unwrap();
        let mut rec = record();
        store.save_session(&rec, true, 101).unwrap();
        rec.finalized = true;
        store
            .rate_session(&rec, crate::community_events::Rating::Issues, 103)
            .unwrap();
        let service = Service(std::cell::RefCell::default(), false);
        assert!(store.upload_pending(URL, &service, 104).is_err());
        assert_eq!(*service.0.borrow(), ["events", "ratings"]);
        assert_eq!(json_files(&store.queue_path()).unwrap().len(), 1);
        assert!(
            json_files(&store.community_queue_path())
                .unwrap()
                .is_empty()
        );

        let id = "f".repeat(32);
        let damaged = [
            store.queue_path().join(format!("{id}.json")),
            store
                .community_queue_path()
                .join(format!("rating-{id}.json")),
        ];
        for path in &damaged {
            fs::write(path, b"{\"generation\":").unwrap();
        }
        let service = Service(std::cell::RefCell::default(), true);
        assert_eq!(store.upload_pending(URL, &service, 105).unwrap(), 1);
        assert!(!store.has_pending().unwrap());
        fs::write(&damaged[0], b"{").unwrap();
        fs::write(&damaged[1], b"{").unwrap();
        store.save_session(&rec, true, 106).unwrap();
        store
            .rate_session(&rec, crate::community_events::Rating::Issues, 106)
            .unwrap();
        assert!(damaged.iter().all(|path| !path.exists()));
    }
    #[test]
    fn launch_settings_stay_out_of_what_older_versions_read() {
        use crate::launch_settings::{LaunchSetting, Source};
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(temp.path()).unwrap();
        let record = record();
        store.save_session(&record, false, 1).unwrap();
        let settings = [LaunchSetting {
            id: "upscaling".into(),
            name: "Upscaling".into(),
            value: "Off".into(),
            source: Source::Default,
            ran_with: None,
            why: None,
        }];
        store
            .save_launch_settings(&record.session_id, &settings)
            .unwrap();
        assert_eq!(store.launch_settings(&record.session_id), settings);
        assert!(store.launch_settings(&"0".repeat(32)).is_empty());
        // The folder's readers, old and new, take only `.json`.
        assert_eq!(json_files(&store.sessions_path()).unwrap().len(), 1);
        assert_eq!(store.sessions().unwrap().len(), 1);
    }

    #[test]
    fn a_repeated_setup_step_is_not_written_again_and_a_later_sign_in_counts() {
        use crate::community_events::{CommunityEvent, SetupFailure, SetupStep};
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(temp.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 1).unwrap();
        store
            .setup_step(SetupStep::SetupStarted, None, None, 100)
            .unwrap();
        let progress = temp.path().join("setup-progress.json");
        let signed_in = || {
            json_files(&store.community_queue_path())
                .unwrap()
                .iter()
                .filter_map(
                    |p| match read_json::<QueuedCommunityEvent>(p).unwrap().event {
                        CommunityEvent::Setup(s) if s.step == SetupStep::SteamSignedIn => {
                            Some((s.steam_signed_in, s.failure_kind))
                        }
                        _ => None,
                    },
                )
                .collect::<Vec<_>>()
        };
        let refused = Some(SetupFailure::Steam);
        store
            .setup_step(SetupStep::SteamSignedIn, refused, Some(false), 101)
            .unwrap();
        let inode = fs::metadata(&progress).unwrap().ino();
        store
            .setup_step(SetupStep::SteamSignedIn, refused, Some(false), 102)
            .unwrap();
        assert_eq!(fs::metadata(&progress).unwrap().ino(), inode);
        assert_eq!(signed_in(), [(Some(false), refused)]);
        store
            .setup_step(SetupStep::SteamSignedIn, None, Some(true), 103)
            .unwrap();
        assert_eq!(signed_in(), [(Some(true), None)]);
        // Signing out later doesn't undo it.
        store
            .setup_step(SetupStep::SteamSignedIn, refused, Some(false), 104)
            .unwrap();
        assert_eq!(signed_in(), [(Some(true), None)]);
    }
    /// The real curl transport and payloads against a local service
    /// (`wrangler dev`), never the live one: only a loopback URL is accepted.
    #[test]
    #[ignore = "needs PORTWYN_TEST_LOCAL_SERVICE, a loopback /v1/events URL"]
    fn local_service_accepts_summary_incident_and_rating() {
        use crate::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
        let endpoint = std::env::var("PORTWYN_TEST_LOCAL_SERVICE").unwrap();
        assert!(
            crate::telemetry_upload::loopback_url(&endpoint) && endpoint.ends_with("/v1/events")
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(temp.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, now - 60).unwrap();
        let mut rec = record();
        rec.session_id = random_hex_id().unwrap();
        rec.started_unix_seconds = now - 30;
        rec.versions.insert("portwyn".into(), "0.1.0".into());
        rec.outcomes[0].class = Outcome::Hang;
        store.save_session(&rec, true, now).unwrap();
        rec.finalized = true;
        let event = IncidentEvent::for_session(&rec, IncidentClass::Hang, IncidentDetail::NoFrames);
        assert!(store.record_incident(&event, now).unwrap());
        store
            .rate_session(&rec, crate::community_events::Rating::Issues, now)
            .unwrap();
        assert_eq!(store.upload_pending_https(&endpoint, now).unwrap(), 3);
        assert!(!store.has_pending().unwrap());
        println!(
            "LOCAL_SERVICE_OK session={} incident={}",
            rec.session_id, event.incident_id
        );
    }
    #[test]
    fn setup_progress_is_new_install_only_idempotent_coarse_and_rotates_monthly() {
        use crate::community_events::{CommunityEvent, SetupStep};
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(temp.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 1).unwrap();
        store
            .setup_step(SetupStep::SetupStarted, None, None, 100)
            .unwrap();
        let progress = temp.path().join("setup-progress.json");
        let saved = |path: &Path| {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(path).unwrap().ino()
        };
        let first = saved(&progress);
        store
            .setup_step(SetupStep::SetupStarted, None, None, 101)
            .unwrap();
        assert_eq!(saved(&progress), first, "an unchanged step was saved again");
        assert_eq!(json_files(&store.community_queue_path()).unwrap().len(), 1);
        let initial: SetupIdentity = read_json(&temp.path().join("setup-progress.json")).unwrap();
        assert_eq!(initial.install_id.len(), 32);
        store
            .setup_step(SetupStep::SteamSignedIn, None, Some(false), 32 * 86400)
            .unwrap();
        let next: SetupIdentity = read_json(&temp.path().join("setup-progress.json")).unwrap();
        assert_ne!(initial.install_id, next.install_id);
        let events = json_files(&store.community_queue_path())
            .unwrap()
            .into_iter()
            .map(|p| read_json::<QueuedCommunityEvent>(&p).unwrap().event)
            .collect::<Vec<_>>();
        assert!(events.iter().any(|e|matches!(e,CommunityEvent::Setup(s) if s.step==SetupStep::SteamSignedIn && s.steam_signed_in==Some(false))));
        let upgraded = tempfile::tempdir().unwrap();
        fs::create_dir_all(upgraded.path().join("machines/default")).unwrap();
        fs::write(upgraded.path().join("machines/default/runtime.ext4"), []).unwrap();
        let existing = TelemetryStore::open(upgraded.path()).unwrap();
        existing.set_consent(ConsentChoice::Granted, 1).unwrap();
        existing
            .setup_step(SetupStep::SetupStarted, None, None, 100)
            .unwrap();
        assert!(!existing.has_pending().unwrap());
    }
    #[test]
    fn per_title_files_keep_steam_keys_and_name_other_stores_by_title_id() {
        use portwyn_core::title_key::TitleKey;
        let dir = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(dir.path()).unwrap();
        let steam = TitleKey::steam(230_410).unwrap();
        let epic = TitleKey::parse("epic-Sugar").unwrap();
        store
            .note_settings_change(Some(&steam), "graphics")
            .unwrap();
        store.note_settings_change(Some(&epic), "display").unwrap();
        store.note_settings_change(None, "compilation").unwrap();
        let counts: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("setting-changes.json")).unwrap())
                .unwrap();
        assert_eq!(counts["230410"]["graphics"], 1);
        assert_eq!(counts["epic-Sugar"]["display"], 1);
        let taken = store.take_settings_changes(Some(&epic)).unwrap();
        assert_eq!(
            (taken.display, taken.compilation, taken.graphics),
            (1, 1, 0)
        );
        // Files written before other stores still count.
        let taken = store.take_settings_changes(Some(&steam)).unwrap();
        assert_eq!(taken.graphics, 1);
        store.record_rating_prompt(&steam, 10).unwrap();
        store.record_rating_prompt(&epic, 10).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("rating-prompts.json"))
                .unwrap()
                .replace([' ', '\n'], ""),
            r#"{"230410":10,"epic-Sugar":10}"#
        );
        assert_eq!(store.rating_prompt_days().unwrap()["230410"], 10);
    }
    fn record() -> SessionRecord {
        SessionRecord {
            schema_version: 1,
            finalized: false,
            session_id: "0123456789abcdef0123456789abcdef".into(),
            started_unix_seconds: 100,
            duration_ms: 9000,
            identity: SessionIdentity {
                title: portwyn_core::title_key::TitleKey::steam(230_410),
                executable_name: Some(concat!("/", "home/alice/Skyhaven.exe").into()),
                executable_sha256: None,
                process_role: "game".into(),
            },
            route: RouteSummary::default(),
            versions: BTreeMap::default(),
            outcomes: vec![OutcomeEvent {
                class: Outcome::CleanExit,
                elapsed_ms: 9000,
                evidence: "exit=0".into(),
            }],
            frame_stall_observed_ms: None,
            windows_exception: None,
            performance: Performance::default(),
            wsi: None,
            load: None,
            unavailable: vec!["frame timestamps".into()],
        }
    }
    struct Fake {
        calls: Cell<usize>,
        fail: bool,
    }
    impl SummaryTransport for Fake {
        fn post(&self, _endpoint: &str, body: &[u8]) -> Result<()> {
            self.calls.set(self.calls.get() + 1);
            let text = String::from_utf8_lossy(body);
            assert!(
                !text.contains("alice")
                    && !text.contains("Skyhaven.exe")
                    && !text.contains("started_unix")
            );
            if self.fail {
                bail!("offline");
            }
            Ok(())
        }
    }
    #[test]
    fn live_checkpoint_is_local_even_when_consent_is_unreadable() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        fs::write(store.consent_path(), b"{").unwrap();
        let mut game = record();
        game.unavailable.push("x".repeat(16 * 1024));
        store.save_session(&game, false, 101).unwrap();
        assert_eq!(store.sessions().unwrap(), [game.clone()]);
        store.save_session(&game, true, 102).unwrap();
        assert!(store.sessions().unwrap()[0].finalized);
        assert!(!store.has_pending().unwrap());
    }

    #[test]
    fn route_history_skips_live_counters_but_observes_policy_changes() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        let mut history = RouteHistory::default();
        let mut game = record();
        let save = |history: &mut RouteHistory, game: &SessionRecord| {
            store.save_session(game, false, 101).unwrap();
            history.changed(&store, &[game])
        };
        assert!(save(&mut history, &game));
        game.duration_ms += 5000;
        assert!(!save(&mut history, &game));
        game.versions
            .insert(crate::game_settings::RUNTIME_BUILD_KEY.into(), "new".into());
        assert!(save(&mut history, &game));
        game.started_unix_seconds += 1;
        assert!(save(&mut history, &game));
        assert!(!save(&mut history, &game));
        let mut other = record();
        other.session_id = "fedcba9876543210fedcba9876543210".into();
        store.save_session(&other, true, 102).unwrap();
        assert!(history.changed(&store, &[&game]));
        assert!(!save(&mut history, &game));
        other.outcomes.clear();
        store.save_session(&other, true, 103).unwrap();
        assert!(history.changed(&store, &[&game]));
        fs::remove_file(
            store
                .sessions_path()
                .join(format!("{}.json", other.session_id)),
        )
        .unwrap();
        assert!(history.changed(&store, &[&game]));
        store.save_session(&game, true, 104).unwrap();
        assert!(history.changed(&store, &[&game]));
        assert!(history.changed(&store, &[]));
    }

    #[test]
    fn route_history_rechecks_unreadable_and_recovered_checkpoints() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        let mut history = RouteHistory::default();
        let game = record();
        store.save_session(&game, false, 101).unwrap();
        assert!(history.changed(&store, &[&game]));
        fs::write(
            store
                .sessions_path()
                .join(format!("{}.json", game.session_id)),
            b"{",
        )
        .unwrap();
        assert!(history.changed(&store, &[&game]));
        store.save_session(&game, false, 102).unwrap();
        assert!(history.changed(&store, &[&game]));
        assert!(!history.changed(&store, &[&game]));
    }

    #[test]
    fn history_skips_unreadable_session_files() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        store.save_session(&record(), true, 101).unwrap();
        let sessions = store.sessions_path();
        fs::write(
            sessions.join("fedcba9876543210fedcba9876543210.json"),
            "{ not json",
        )
        .unwrap();
        let mut future = serde_json::to_value(record()).unwrap();
        future["schema_version"] = 99.into();
        future["session_id"] = "11111111111111111111111111111111".into();
        fs::write(
            sessions.join("11111111111111111111111111111111.json"),
            serde_json::to_vec(&future).unwrap(),
        )
        .unwrap();
        let mut oversized = serde_json::to_vec(&record()).unwrap();
        oversized.resize(usize::try_from(MAX_JSON + 1).unwrap(), b' ');
        fs::write(
            sessions.join("22222222222222222222222222222222.json"),
            oversized,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            sessions.join(format!("{}.json", record().session_id)),
            sessions.join("33333333333333333333333333333333.json"),
        )
        .unwrap();
        let readable = store.sessions().unwrap();
        assert_eq!(readable.len(), 1);
        assert_eq!(readable[0].session_id, record().session_id);
    }
    #[test]
    fn undecided_and_declined_never_invoke_transport_or_retroactively_upload() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        assert!(
            store
                .require_decision()
                .unwrap_err()
                .is::<ConsentRequired>()
        );
        let transport = Fake {
            calls: Cell::new(0),
            fail: false,
        };
        assert_eq!(store.upload_pending("invalid", &transport, 100).unwrap(), 0);
        store.save_session(&record(), true, 101).unwrap();
        store.set_consent(ConsentChoice::Declined, 102).unwrap();
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &transport, 102)
                .unwrap(),
            0
        );
        store.set_consent(ConsentChoice::Granted, 103).unwrap();
        store.save_session(&record(), true, 104).unwrap();
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &transport, 104)
                .unwrap(),
            0
        );
        assert_eq!(transport.calls.get(), 0);
    }
    #[test]
    fn no_uploads_marker_overrides_copied_consent_and_keeps_queued_records() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 99).unwrap();
        store.save_session(&record(), true, 101).unwrap();
        fs::write(directory.path().join(NO_UPLOADS_MARKER), b"").unwrap();
        assert_eq!(store.consent().unwrap().choice, ConsentChoice::Declined);
        let transport = Fake {
            calls: Cell::new(0),
            fail: false,
        };
        store.save_session(&record(), true, 102).unwrap();
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &transport, 103)
                .unwrap(),
            0
        );
        assert_eq!(transport.calls.get(), 0);
        // Removing the marker restores the root's own choice and queue.
        fs::remove_file(directory.path().join(NO_UPLOADS_MARKER)).unwrap();
        assert_eq!(store.consent().unwrap().choice, ConsentChoice::Granted);
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &transport, 104)
                .unwrap(),
            1
        );
    }
    #[test]
    fn retry_expiry_revocation_and_anonymous_allowlist() {
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 99).unwrap();
        store.save_session(&record(), true, 101).unwrap();
        let failing = Fake {
            calls: Cell::new(0),
            fail: true,
        };
        assert!(
            store
                .upload_pending("https://example.invalid/events", &failing, 102)
                .is_err()
        );
        let success = Fake {
            calls: Cell::new(0),
            fail: false,
        };
        assert_eq!(
            store
                .upload_pending("https://example.invalid/events", &success, 103)
                .unwrap(),
            1
        );
        store.save_session(&record(), true, 104).unwrap();
        assert_eq!(
            store
                .upload_pending(
                    "https://example.invalid/events",
                    &success,
                    105 + QUEUE_AGE_SECONDS
                )
                .unwrap(),
            0
        );
        store.save_session(&record(), true, 106).unwrap();
        store.set_consent(ConsentChoice::Declined, 107).unwrap();
        assert!(json_files(&store.queue_path()).unwrap().is_empty());
        assert_eq!(store.sessions().unwrap().len(), 1);
    }
    #[test]
    fn in_flight_ack_preserves_a_newer_event_from_another_store() {
        struct Replace<'a> {
            other: &'a TelemetryStore,
            regrant: bool,
        }
        impl SummaryTransport for Replace<'_> {
            fn post(&self, _endpoint: &str, _body: &[u8]) -> Result<()> {
                if self.regrant {
                    self.other.set_consent(ConsentChoice::Declined, 99)?;
                    self.other.set_consent(ConsentChoice::Granted, 99)?;
                }
                let mut newer = record();
                newer.duration_ms = 99_000;
                self.other.save_session(&newer, true, 102)
            }
        }
        for regrant in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let first = TelemetryStore::open(directory.path()).unwrap();
            let other = TelemetryStore::open(directory.path()).unwrap();
            first.set_consent(ConsentChoice::Granted, 99).unwrap();
            first.save_session(&record(), true, 101).unwrap();
            assert_eq!(
                first
                    .upload_pending(
                        "https://example.invalid/events",
                        &Replace {
                            other: &other,
                            regrant
                        },
                        102,
                    )
                    .unwrap(),
                0
            );
            let queued: QueuedEvent =
                read_json(&json_files(&first.queue_path()).unwrap()[0]).unwrap();
            assert_eq!(queued.event.duration_seconds, 99);
            let success = Fake {
                calls: Cell::new(0),
                fail: false,
            };
            assert_eq!(
                other
                    .upload_pending("https://example.invalid/events", &success, 103)
                    .unwrap(),
                1
            );
            assert!(!first.has_pending().unwrap());
        }
    }

    #[test]
    fn same_second_revoke_regrant_invalidates_the_inflight_permission() {
        struct Regrant<'a>(&'a TelemetryStore);
        impl SummaryTransport for Regrant<'_> {
            fn post(&self, _endpoint: &str, _body: &[u8]) -> Result<()> {
                unreachable!()
            }
            fn post_controlled(
                &self,
                _endpoint: &str,
                _body: &[u8],
                allowed: &dyn Fn() -> bool,
            ) -> Result<()> {
                assert!(allowed());
                self.0.set_consent(ConsentChoice::Declined, 99)?;
                self.0.set_consent(ConsentChoice::Granted, 99)?;
                assert!(!allowed());
                bail!("cancelled");
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let first = TelemetryStore::open(directory.path()).unwrap();
        let other = TelemetryStore::open(directory.path()).unwrap();
        first.set_consent(ConsentChoice::Granted, 99).unwrap();
        first.save_session(&record(), true, 101).unwrap();
        assert!(
            first
                .upload_pending("https://example.invalid/events", &Regrant(&other), 102)
                .is_err()
        );
        other.set_consent(ConsentChoice::Declined, 102).unwrap();
        first.save_session(&record(), true, 103).unwrap();
        assert!(!first.has_pending().unwrap());
    }

    #[test]
    fn transport_cancels_and_reaps_a_local_nonreading_child() {
        let started = Instant::now();
        let result = run_upload_command(
            Command::new("/bin/sleep").arg("30"),
            &vec![b'x'; 1024 * 1024],
            &|| started.elapsed() < Duration::from_millis(150),
        );
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        run_upload_command(Command::new("/usr/bin/printf").arg("204"), b"{}", &|| true).unwrap();
    }

    #[test]
    fn native_termination_gate_waits_for_worker_cleanup_without_blocking() {
        use crate::{telemetry_upload::UploadWorker, vm_controller::VmController};
        use std::{
            sync::mpsc,
            thread,
            time::{SystemTime, UNIX_EPOCH},
        };
        struct LocalChild {
            pid_path: PathBuf,
            cleanup_started: mpsc::Sender<()>,
            cleanup_release: mpsc::Receiver<()>,
        }
        impl SummaryTransport for LocalChild {
            fn post(&self, _endpoint: &str, _body: &[u8]) -> Result<()> {
                unreachable!()
            }
            fn post_controlled(
                &self,
                _endpoint: &str,
                body: &[u8],
                allowed: &dyn Fn() -> bool,
            ) -> Result<()> {
                let result = run_upload_command(
                    Command::new("/bin/sh")
                        .args([
                            "-c",
                            "printf '%s' \"$$\" > \"$1\"; exec /bin/sleep 30",
                            "portwyn-test",
                        ])
                        .arg(&self.pid_path),
                    body,
                    allowed,
                );
                // Hold the worker after actual child reaping to prove that the
                // native gate waits for completion, not just a stop request.
                self.cleanup_started.send(())?;
                self.cleanup_release.recv_timeout(Duration::from_secs(3))?;
                result
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(directory.path()).unwrap();
        store.set_consent(ConsentChoice::Granted, 99).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        store.save_session(&record(), true, now).unwrap();
        let pid_path = directory.path().join("local-child.pid");
        let (cleanup_started, cleanup_rx) = mpsc::channel();
        let (release, cleanup_release) = mpsc::channel();
        let worker = UploadWorker::with_transport(
            store.clone(),
            Some("https://example.invalid/events"),
            LocalChild {
                pid_path: pid_path.clone(),
                cleanup_started,
                cleanup_release,
            },
            Duration::from_secs(60),
        )
        .unwrap()
        .unwrap();
        let mut controller = VmController::new();
        controller.set_telemetry_upload_for_test(worker);
        let deadline = Instant::now() + Duration::from_secs(3);
        let pid = loop {
            if let Some(pid) = fs::read_to_string(&pid_path)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "local child did not start");
            thread::sleep(Duration::from_millis(1));
        };
        let started = Instant::now();
        assert!(!controller.poll_telemetry_shutdown());
        assert!(started.elapsed() < Duration::from_millis(100));
        cleanup_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!controller.poll_telemetry_shutdown());
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !controller.poll_telemetry_shutdown() {
            assert!(Instant::now() < deadline, "worker did not finish cleanup");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(controller.poll_telemetry_shutdown());
        let status = Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .output()
            .unwrap();
        assert!(
            status.stdout.is_empty(),
            "local child still alive or unreaped"
        );
        assert!(store.has_pending().unwrap());
    }

    #[test]
    fn logs_lose_addresses_and_accounts_beside_hex_letters() {
        for line in [
            "remote:192.0.2.5:27036",
            "interface:192.0.2.5",
            "source:192.0.2.5.",
            "192.0.2.5.bak",
            "id:76561198012345678",
            "UserId:76561198012345678.",
            "76561198012345678.cfg",
            "AccountID=52079950",
        ] {
            let text = scrub_text(line, &[]);
            assert!(text.contains("[private"), "{line}");
            for secret in ["192.0.2", "7656119", "52079950"] {
                assert!(!text.contains(secret), "{line}");
            }
        }
        for line in [
            "12:30:45.123 fps 59.9, version 1.2.3",
            "at 0x7f3a9c:12, Direct3D:11.4.0",
            "sha 76561190000000000000abcdef",
        ] {
            assert_eq!(scrub_text(line, &[]), line);
        }
    }

    #[test]
    fn logs_lose_email_addresses_but_a_note_keeps_them() {
        assert_eq!(
            scrub_log(
                "to <a.b+c@mail.example.org>, d@example.com. memcpy@GLIBC_2.17 pkg@1.2 @x é@",
                &[]
            ),
            "to <[private]>, [private] memcpy@GLIBC_2.17 pkg@1.2 @x é@"
        );
        let note = "Answer me at d@example.com";
        assert_eq!(scrub_text(note, &[]), note);
    }

    #[test]
    fn report_preview_scrubs_paths_names_accounts_addresses_and_credentials() {
        let preview = ReportPreview::create(&record(), &[("secret/path.log".into(),
            concat!("name ALICE\nSteamID=76561198012345678\nLogged on [U:1:52079950]\nremote=192.168.1.4:80\nremote=[::1]\nudp:192.0.2.5:27036 to 192.0.2.6.\nC:\\Steam\\userdata\\41118822\\730\nSTEAM_0:1:20559411\n76561198000000001.vdf\nserial_number=xyz\npassword=hunter2\nfile /", "Users/Alice/My Games/test\n-----BEGIN ", "RSA PRIVATE KEY-----\nabcSECRETxyz\n-----END RSA PRIVATE KEY-----\n").into())],
            "My account Alice", &["Alice".into(), "alice".into()]).unwrap();
        for secret in [
            "Alice",
            "alice",
            "ALICE",
            "76561198012345678",
            "52079950",
            "192.168.1.4",
            "192.0.2.",
            "41118822",
            "20559411",
            "76561198000000001",
            "::1",
            "xyz",
            "hunter2",
            concat!("/", "Users/"),
            "/home/",
            "secret/path",
            "abcSECRET",
        ] {
            assert!(!preview.contents().contains(secret), "{secret}");
        }
    }
    #[test]
    fn report_omits_local_identifiers_even_when_repeated_in_game_logs() {
        let mut session = record();
        session.started_unix_seconds = 1_798_765_432;
        let digest = "ab".repeat(32);
        let title = format!("exe-{digest}");
        session.identity.title = Some(portwyn_core::title_key::TitleKey::parse(&title).unwrap());
        session.identity.executable_sha256 = Some(digest.clone());
        session
            .versions
            .insert("portwyn-run-id".into(), "run1234".into());
        session.route.actual.insert(
            "loaded:Sky World".into(),
            "vulkan|vulkan|none|venus|".into(),
        );
        session
            .route
            .actual
            .insert("process:Launcher.exe".into(), "dxmt".into());
        session
            .route
            .actual
            .insert("renderer:Child.exe".into(), "kosmickrisp|28|Mesa".into());
        session.route.loaded = Some(crate::telemetry::LoadedRoute {
            program: "Other.exe".into(),
            ..Default::default()
        });
        session
            .route
            .requested
            .insert("title_id".into(), title.clone());
        let text = format!(
            "{} SKYHAVEN.EXE child.exe {title} {}",
            session.session_id, session.started_unix_seconds
        );
        let report =
            ReportPreview::create(&session, &[("log".into(), text.clone())], &text, &[]).unwrap();
        let json = report.contents().to_ascii_lowercase();
        for secret in [
            "session_id",
            "started_unix_seconds",
            "executable_name",
            "executable_sha256",
            "1798765432",
            "skyhaven.exe",
            "launcher.exe",
            "child.exe",
            "other.exe",
            "sky world",
            "run1234",
            &session.session_id,
            &digest,
        ] {
            assert!(!json.contains(secret), "{secret}");
        }
        assert!(json.contains("clean-exit"));
        assert!(json.contains("duration_ms"));
        assert!(json.contains("vulkan|vulkan|none|venus|"));
    }

    #[test]
    fn a_report_carries_the_shape_and_id_the_report_service_accepts() {
        let preview = ReportPreview::create(&record(), &[(String::new(), "log".into())], "", &[])
            .unwrap()
            .with_screenshot(b"\x89PNG\r\n\x1a\nrest")
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(preview.contents()).unwrap();
        // services/telemetry/src/reports.ts rejects any other top-level key.
        let keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            [
                "description",
                "logs",
                "report_id",
                "schema_version",
                "screenshot",
                "summary"
            ]
        );
        let id = value["report_id"].as_str().unwrap();
        assert!(
            id.len() == 10
                && id
                    .bytes()
                    .all(|b| b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ".contains(&b))
        );
        assert_eq!(preview.display_id(), format!("{}-{}", &id[..5], &id[5..]));
        assert_eq!(
            value["logs"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["log-1"]
        );
        let other = ReportPreview::create(&record(), &[], "", &[]).unwrap();
        assert_ne!(other.display_id(), preview.display_id());
    }
    #[test]
    fn curl_reports_the_http_status_of_a_refused_request() {
        let status = |code: &str, exit: &str| {
            run_curl(
                Command::new("/bin/sh").args(["-c", &format!("printf {code}; exit {exit}")]),
                b"{}",
                &|| true,
                Duration::from_secs(5),
            )
        };
        assert_eq!(status("201", "0").unwrap(), 201);
        assert_eq!(status("409", "22").unwrap(), 409);
        assert!(status("000", "7").is_err());
        assert_eq!(
            crate::telemetry::report_endpoint().is_some(),
            crate::telemetry::uploads_built_in()
        );
    }
    #[test]
    fn tester_token_adds_its_header_only_when_the_file_is_valid() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(TESTER_TOKEN_FILE);
        assert_eq!(tester_token(root.path()), None);
        let token = "Abc-_0123456789abcdefghijklmnopqrstuvwxyz";
        fs::write(&path, format!("{token}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(tester_token(root.path()).as_deref(), Some(token));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for bad in [
            "short",
            "has space in it 0123456789abcdefghijkl",
            "a/b+0123456789abcdefghijklmnopqrstuv",
        ] {
            fs::write(&path, bad).unwrap();
            assert_eq!(tester_token(root.path()), None);
        }
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(root.path().join("elsewhere"), &path).unwrap();
        assert_eq!(tester_token(root.path()), None);

        let plain = upload_args("https://host/v1/events", None);
        assert!(
            !plain
                .iter()
                .any(|a| a.to_string_lossy().starts_with('@') && a != "@-")
        );
        let file = Path::new("/private/tmp/header");
        let labelled = upload_args("https://host/v1/events", Some(file));
        let at = labelled
            .iter()
            .position(|a| a == "@/private/tmp/header")
            .unwrap();
        assert_eq!(labelled[at - 1], "--header");
        assert_eq!(labelled.last().unwrap(), "https://host/v1/events");
        assert!(!labelled.iter().any(|a| a.to_string_lossy().contains(token)));
        assert!(tester_labelled("https://host/v1/ratings"));
        assert!(!tester_labelled("https://host/v1/incidents"));
    }
    #[test]
    fn history_notices_a_changed_new_or_removed_session_file() {
        let temp = tempfile::tempdir().unwrap();
        let store = TelemetryStore::open(&temp.path().canonicalize().unwrap()).unwrap();
        fs::create_dir_all(store.sessions_path()).unwrap();
        let mut record = record();
        let path = store
            .sessions_path()
            .join(format!("{}.json", record.session_id));
        atomic_json(&path, &record).unwrap();
        assert_eq!(store.sessions().unwrap(), [record.clone()]);
        assert_eq!(store.sessions().unwrap(), [record.clone()]);
        record.started_unix_seconds += 1;
        atomic_json(&path, &record).unwrap();
        assert_eq!(store.sessions().unwrap(), [record]);
        fs::remove_file(path).unwrap();
        assert!(store.sessions().unwrap().is_empty());
    }
    #[test]
    fn endpoint_and_symlink_refusals_are_non_destructive() {
        for bad in [
            "http://host/",
            "https://user@host/",
            "https://host/?token=x",
            "https://host/\n",
        ] {
            assert!(validate_endpoint(bad).is_err());
        }
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("alias");
        std::os::unix::fs::symlink(directory.path(), &link).unwrap();
        assert!(TelemetryStore::open(&link).is_err());
    }
}
