//! What Linux writes about running games, read once a second. The files are
//! read on their own thread: Home's main thread also takes input and shows
//! frames.
use crate::{
    telemetry_load::HostSample,
    telemetry_present::PresentSnapshot,
    telemetry_runtime::GuestSession,
    telemetry_store::{TelemetryStore, valid_id},
};
use anyhow::{Context, Result};
use portwyn_core::beneath;
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, SyncSender, TryRecvError, sync_channel},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Entries read from the guest session directory per poll.
pub(crate) const MAX_HANDOFF_ENTRIES: usize = 4096;

#[derive(Debug)]
pub(crate) enum Handoff {
    Session(Box<GuestSession>),
    Present(Box<PresentSnapshot>),
}

#[derive(Debug, Default)]
pub(crate) struct Request {
    /// Sessions that ended since the last request.
    pub finished: Vec<String>,
    pub vmm_pid: Option<i32>,
    /// Whether a game is open.
    pub game_open: bool,
}

#[derive(Debug)]
pub(crate) struct Reading {
    pub out_of_memory_events: Option<u64>,
    /// New and changed files by name, or why one couldn't be read.
    pub files: Result<Vec<(String, Result<Handoff>)>>,
    pub host: Option<HostSample>,
}

type Stamp = (u64, SystemTime);

#[derive(Debug)]
pub(crate) struct Handoffs {
    /// Host-owned Logs share root; `sessions/` below it is guest-written.
    game_logs: PathBuf,
    store: TelemetryStore,
    seen: BTreeMap<String, Stamp>,
    /// Sessions from before this VM start and ended ones. Linux keeps the
    /// files of many past games, so these aren't even checked for changes.
    closed: BTreeSet<String>,
}

impl Handoffs {
    pub fn new(game_logs: &Path, store: TelemetryStore) -> Result<Self> {
        let mut handoffs = Self {
            game_logs: game_logs.to_owned(),
            store,
            seen: BTreeMap::new(),
            closed: BTreeSet::new(),
        };
        if let Some((_, names, _)) = handoffs.names()? {
            handoffs.closed = names.iter().map(|name| session_id(name).into()).collect();
        }
        Ok(handoffs)
    }

    pub fn read(&mut self, request: Request) -> Reading {
        self.closed.extend(request.finished);
        self.report_steam();
        let files = self.changed_files();
        let game_open = request.game_open
            || files.as_ref().is_ok_and(|files| {
                files
                    .iter()
                    .any(|(_, file)| matches!(file, Ok(Handoff::Session(_))))
            });
        Reading {
            out_of_memory_events: self.out_of_memory_events(),
            files,
            host: game_open.then(|| crate::telemetry_load::sample(request.vmm_pid)),
        }
    }

    /// The guest's session directory and its candidate handoff files, read
    /// from the share root without following any guest-controlled link, and
    /// whether there were too many to list.
    fn names(&self) -> Result<Option<(OwnedFd, Vec<String>, bool)>> {
        crate::storage_retention::real_path(&self.game_logs)?;
        let root = match beneath::open_root(&self.game_logs) {
            Ok(root) => root,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let source = match beneath::open_dir(&root, OsStr::new("sessions")) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let listing = beneath::list(&source, MAX_HANDOFF_ENTRIES)?;
        let names = listing
            .entries
            .iter()
            .filter_map(|entry| entry.name.to_str())
            .filter(|name| {
                valid_id(session_id(name))
                    && name.len() <= 128
                    && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.')
                    && Path::new(name).extension().is_some_and(|v| v == "json")
            })
            .map(str::to_owned)
            .collect();
        Ok(Some((source, names, listing.truncated)))
    }

    fn changed_files(&mut self) -> Result<Vec<(String, Result<Handoff>)>> {
        let listed = self.names();
        let Some((source, names, truncated)) = listed? else {
            self.seen.clear();
            return Ok(Vec::new());
        };
        // Forget what is gone, so churning names cannot grow either set past
        // one capped listing.
        if !truncated {
            let ids: BTreeSet<_> = names.iter().map(|name| session_id(name)).collect();
            self.closed.retain(|id| ids.contains(id.as_str()));
        }
        let open: BTreeSet<_> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !self.closed.contains(session_id(name)))
            .collect();
        self.seen.retain(|name, _| open.contains(name.as_str()));
        let mut changed = Vec::new();
        for name in open {
            let Ok(info) = beneath::stat(&source, OsStr::new(name)) else {
                continue;
            };
            let stamp = (info.len, info.modified);
            if info.kind != beneath::Kind::File || self.seen.get(name) == Some(&stamp) {
                continue;
            }
            // Remember malformed files too; one bad guest must not consume the
            // entire collector every poll or block other games' summaries.
            self.seen.insert(name.to_owned(), stamp);
            let handoff = if name.ends_with(".present.json") {
                read_handoff(&source, name, 65536).map(|frames| Handoff::Present(Box::new(frames)))
            } else if name.strip_suffix(".json").is_some_and(valid_id) {
                read_handoff(&source, name, 16384).map(|event| Handoff::Session(Box::new(event)))
            } else {
                continue;
            };
            changed.push((name.to_owned(), handoff));
        }
        Ok(changed)
    }

    /// One small file from the guest's shader helper.
    fn status<T: DeserializeOwned>(&self, name: &str) -> Result<T> {
        let machine = self.game_logs.parent().context("missing machine root")?;
        let directory = beneath::open_dirs(
            beneath::open_root(machine)?,
            Path::new("dependency-downloads/prepared-shaders"),
        )?;
        Ok(serde_json::from_slice(&beneath::read_file(
            &directory,
            OsStr::new(name),
            1024,
        )?)?)
    }

    fn report_steam(&self) {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SteamStatus {
            schema_version: u32,
            signed_in: bool,
        }
        let Ok(status) = self.status::<SteamStatus>("steam-status.json") else {
            return;
        };
        if status.schema_version != 1 {
            return;
        }
        let _ = self.store.setup_step(
            crate::community_events::SetupStep::SteamSignedIn,
            (!status.signed_in).then_some(crate::community_events::SetupFailure::Steam),
            Some(status.signed_in),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or(Duration::ZERO)
                .as_secs(),
        );
    }

    fn out_of_memory_events(&self) -> Option<u64> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Health {
            schema_version: u32,
            out_of_memory_events: u64,
        }
        let health: Health = self.status("health.json").ok()?;
        (health.schema_version == 1 && health.out_of_memory_events <= 1_000_000)
            .then_some(health.out_of_memory_events)
    }

    #[cfg(test)]
    pub fn seen(&self) -> usize {
        self.seen.len()
    }
}

fn session_id(name: &str) -> &str {
    name.split('.').next().unwrap_or_default()
}

fn read_handoff<T: DeserializeOwned>(source: &OwnedFd, name: &str, maximum: u64) -> Result<T> {
    // The share is guest-controlled: the opened descriptor must be a
    // regular file reached without links, and the read itself is bounded,
    // even if the file changes after directory enumeration.
    let bytes = beneath::read_file(source, OsStr::new(name), maximum).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            anyhow::anyhow!("oversized guest telemetry handoff {name}")
        } else {
            anyhow::anyhow!("unreadable guest telemetry handoff {name}: {error}")
        }
    })?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn lock(handoffs: &Mutex<Handoffs>) -> MutexGuard<'_, Handoffs> {
    handoffs.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads one request at a time.
#[derive(Debug)]
pub(crate) struct Worker {
    requests: SyncSender<Request>,
    readings: Receiver<Reading>,
    busy: bool,
}

impl Worker {
    pub fn start(handoffs: Arc<Mutex<Handoffs>>) -> io::Result<Self> {
        let (requests, incoming) = sync_channel::<Request>(1);
        let (outgoing, readings) = sync_channel(1);
        std::thread::Builder::new()
            .name("portwyn-session-files".into())
            .spawn(move || {
                for request in incoming {
                    let reading = lock(&handoffs).read(request);
                    if outgoing.send(reading).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            requests,
            readings,
            busy: false,
        })
    }

    pub const fn busy(&self) -> bool {
        self.busy
    }

    /// Call only when not busy.
    pub fn ask(&mut self, request: Request) {
        self.busy = self.requests.try_send(request).is_ok();
    }

    /// A finished reading. An error means the thread is gone.
    pub fn take(&mut self) -> Result<Option<Reading>> {
        match self.readings.try_recv() {
            Ok(reading) => {
                self.busy = false;
                Ok(Some(reading))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => anyhow::bail!("session file reader stopped"),
        }
    }

    /// Wait for the reading under way: its files count as seen.
    pub fn finish(self) -> Option<Reading> {
        drop(self.requests);
        self.busy.then(|| self.readings.recv().ok()).flatten()
    }
}
