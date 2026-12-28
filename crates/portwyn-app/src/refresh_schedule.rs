//! When a background fetch is due: at a fixed interval after a success, sooner
//! after a failure. Kept in a file, so restarting Portwyn doesn't hurry it.

use crate::network_path::{Network, current};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Seconds to wait after the first, second and later failures in a row.
const RETRY: [u64; 4] = [60, 300, 900, 3600];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Last {
    at: u64,
    failures: usize,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    Last(Last),
    /// Before failures were counted: when the last fetch started.
    At(u64),
}

pub(crate) struct Schedule {
    path: PathBuf,
    every: u64,
}

impl Schedule {
    pub(crate) fn new(path: PathBuf, every: u64) -> Self {
        Self { path, every }
    }

    fn last(&self) -> Last {
        match std::fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        {
            Some(Stored::Last(last)) => last,
            Some(Stored::At(at)) => Last { at, failures: 0 },
            None => Last::default(),
        }
    }

    fn due(&self, last: Last, now: u64, network: Network) -> bool {
        let wait = match (last.failures, network) {
            (_, Network::Missing) => return false,
            (0, _) => self.every,
            (_, Network::Metered) => RETRY[RETRY.len() - 1],
            (failures, Network::Open) => RETRY[failures.min(RETRY.len()) - 1],
        };
        // A clock set back must not stop it.
        now < last.at || now - last.at >= wait.min(self.every)
    }

    /// Runs `fetch` if it is due; false if it isn't. A fetch that `allowed`
    /// cancelled counts as neither.
    pub(crate) fn run(
        &self,
        now: u64,
        allowed: &dyn Fn() -> bool,
        fetch: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        self.run_on(current(), now, allowed, fetch)
    }

    fn run_on(
        &self,
        network: Network,
        now: u64,
        allowed: &dyn Fn() -> bool,
        fetch: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        let last = self.last();
        if !self.due(last, now, network) {
            return Ok(false);
        }
        // Counted as failed until it succeeds, in case Portwyn ends first.
        let failures = last.failures.saturating_add(1).min(RETRY.len());
        self.save(Last { at: now, failures })?;
        let result = fetch();
        if result.is_ok() {
            self.save(Last {
                at: now,
                failures: 0,
            })?;
        } else if !allowed() {
            self.save(last)?;
        }
        result.map(|()| true)
    }

    fn save(&self, last: Last) -> Result<()> {
        if let Some(directory) = self.path.parent().filter(|path| *path != Path::new("")) {
            crate::private_storage::private_dir(directory)?;
        }
        crate::telemetry_store::atomic_json(&self.path, &last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    const HOUR: u64 = 3600;
    const START: u64 = 1_700_000_000;

    /// When a fetch that always fails ran, looking once a minute.
    fn attempts(network: Network, every: u64, minutes: u64) -> Vec<u64> {
        let root = tempfile::tempdir().unwrap();
        (0..minutes)
            .filter(|minute| {
                // A new one each time, as after a restart.
                Schedule::new(root.path().join("attempt.json"), every)
                    .run_on(network, START + minute * 60, &|| true, || bail!("offline"))
                    .is_err()
            })
            .collect()
    }

    #[test]
    fn a_failure_is_tried_again_after_1_5_15_and_then_60_minutes() {
        let expected = [0, 1, 6, 21, 81, 141];
        assert_eq!(attempts(Network::Open, 24 * HOUR, 200), expected);
        assert_eq!(attempts(Network::Open, HOUR, 200), expected);
        assert_eq!(
            attempts(Network::Metered, 24 * HOUR, 200),
            [0, 60, 120, 180]
        );
        assert!(attempts(Network::Missing, HOUR, 200).is_empty());
    }

    #[test]
    fn a_success_waits_the_whole_interval() {
        let root = tempfile::tempdir().unwrap();
        let schedule = Schedule::new(root.path().join("attempt.json"), HOUR);
        let run =
            |now, fetch: fn() -> Result<()>| schedule.run_on(Network::Open, now, &|| true, fetch);
        assert!(run(START, || bail!("offline")).is_err());
        assert!(run(START + 60, || Ok(())).unwrap());
        assert!(!run(START + HOUR, || panic!("too soon")).unwrap());
        assert!(run(START + 60 + HOUR, || Ok(())).unwrap());
        // The clock went back.
        assert!(run(START, || Ok(())).unwrap());
    }

    #[test]
    fn a_cancelled_fetch_is_not_a_failure() {
        let root = tempfile::tempdir().unwrap();
        let schedule = Schedule::new(root.path().join("attempt.json"), HOUR);
        let cancelled = schedule.run_on(Network::Open, START, &|| false, || bail!("stopped"));
        assert!(cancelled.is_err());
        assert_eq!(schedule.last(), Last::default());
    }

    #[test]
    fn reads_the_time_an_earlier_version_saved() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("attempt.json");
        std::fs::write(&path, START.to_string()).unwrap();
        let schedule = Schedule::new(path, HOUR);
        assert!(!schedule.due(schedule.last(), START + 60, Network::Open));
        assert!(schedule.due(schedule.last(), START + HOUR, Network::Open));
    }
}
