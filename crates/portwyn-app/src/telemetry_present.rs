//! Bounded cumulative Venus API / Neptune WSI call snapshots, separate from scanout.
use crate::telemetry::{FrameTimeSource, Performance, TimingHistogram, WsiObservations};
use crate::telemetry_store::valid_id;
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{collections::BTreeMap, time::Duration};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Histogram {
    bins: Vec<u64>,
    total_us: u64,
    maximum_us: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WsiSnapshot {
    swapchains_created: u64,
    swapchains_replaced: u64,
    swapchains_destroyed: u64,
    last_created_present_mode: u8,
    created_present_modes: [u64; 8],
    dynamic_present_modes: [u64; 8],
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PresentSnapshot {
    schema_version: u32,
    producer: String,
    pub session_id: String,
    pid: u32,
    device: u64,
    sequence: u64,
    sample_monotonic_ns: u64,
    completed: bool,
    app_name: String,
    present_calls: u64,
    present_successes: u64,
    present_errors: u64,
    first_present_ns: u64,
    last_present_ns: u64,
    intervals: Histogram,
    durations: Histogram,
    wsi: Option<WsiSnapshot>,
}

#[derive(Debug)]
struct Stream {
    snapshot: PresentSnapshot,
    startup: Startup,
    phases: crate::telemetry::FramePhases,
    intervals: TimingHistogram,
    durations: TimingHistogram,
    received: Duration,
}

/// The launcher has no "entered level" event. Wait for sustained presents,
/// then count stalls as gameplay unless a long pause coincides with a burst
/// of pipeline creation. Menus can run smoothly before a first level load.
#[derive(Debug, Default)]
pub(crate) struct Startup {
    loading: TimingHistogram,
    before_load: Option<Box<TimingHistogram>>,
    pipelines: Option<u64>,
    preceding_creations: u64,
    playing: bool,
}

impl Startup {
    pub(crate) fn observe(
        &mut self,
        cumulative: &TimingHistogram,
    ) -> crate::telemetry::FramePhases {
        self.batch(cumulative, None, None)
    }

    fn batch(
        &mut self,
        cumulative: &TimingHistogram,
        previous: Option<&TimingHistogram>,
        pipelines: Option<u64>,
    ) -> crate::telemetry::FramePhases {
        let created = pipelines
            .zip(self.pipelines)
            .map_or(0, |(next, last)| next.saturating_sub(last));
        // Compiler reports arrive while the game is blocked. The interval
        // spanning a level load only appears with the next successful frame.
        // Keep one preceding batch and don't exhaust it on idle snapshots.
        if self.playing
            && pipelines.is_some()
            && let Some(last) = previous
            && let Some(batch) = cumulative.since(last).and_then(|h| h.summary())
        {
            if created.saturating_add(self.preceding_creations) >= 64
                && batch.maximum_us >= 500_000
                && let Some(played) = last.since(&self.loading)
            {
                // Retain earlier gameplay hitches even on exit during a load.
                self.before_load = Some(Box::new(played));
                self.playing = false;
            }
            self.preceding_creations = created;
            self.pipelines = pipelines;
        }
        if !self.playing {
            self.preceding_creations = 0;
            self.pipelines = pipelines;
            let since_load = self
                .before_load
                .as_deref()
                .map_or_else(|| Some(cumulative.clone()), |past| cumulative.since(past));
            if let Some(loading) = since_load {
                if let Some(timing) = loading.since(&self.loading).and_then(|h| h.summary()) {
                    // An animated loading screen can present smoothly for a
                    // couple of snapshots between long waits. Once we've
                    // actually seen a wait, require three such snapshots.
                    // Keep the whole settling span once it qualifies.
                    let resuming = self.loading.summary().is_some();
                    // A logo can run at the cap for ten seconds on just a
                    // few pipelines. Wait out that first scene change, but
                    // still count all frames in genuinely simple games.
                    let possible_splash = self.before_load.is_none()
                        && matches!(pipelines, Some(1..=8))
                        && cumulative
                            .summary()
                            .is_some_and(|s| s.total_us < 15_000_000);
                    let settle_us = if resuming { 6_000_000 } else { 2_000_000 };
                    let pause_us = if resuming && !possible_splash {
                        500_000
                    } else {
                        250_000
                    };
                    if timing.maximum_us >= pause_us {
                        self.loading = loading.clone();
                    } else if !possible_splash
                        && timing.total_us >= settle_us
                        && timing.samples >= 20
                    {
                        self.playing = true;
                        self.before_load = None;
                    }
                }
                if !self.playing {
                    return crate::telemetry::FramePhases {
                        loading: loading.summary(),
                        gameplay: self
                            .before_load
                            .as_deref()
                            .and_then(TimingHistogram::summary),
                        preparing: true,
                    };
                }
            }
        }
        crate::telemetry::FramePhases {
            loading: self.loading.summary(),
            gameplay: cumulative.since(&self.loading).and_then(|h| h.summary()),
            preparing: !self.playing,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct PresentStreams {
    pub(crate) pipeline_creations: Option<u64>,
    streams: BTreeMap<String, Stream>,
    selected: Option<String>,
    // A stream once matched to the focused game stays chosen over helpers
    // (launchers, overlays) that keep presenting after the game stops.
    focused_choice: Option<String>,
    // labwc reports the focused game's window class, not its executable.
    window_class: Option<String>,
}

/// Match the producer's bounded basename to labwc's focused app identity only.
/// Titles and substring matches would misattribute launchers or other windows.
fn same_app(a: &str, b: &str) -> bool {
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

impl PresentStreams {
    pub fn for_title(title: Option<&portwyn_core::title_key::TitleKey>) -> Self {
        Self {
            window_class: title.and_then(portwyn_core::title_key::TitleKey::window_class),
            ..Self::default()
        }
    }

    fn focused(&self, foreground: &str, app_name: &str) -> bool {
        same_app(foreground, app_name)
            || self
                .window_class
                .as_deref()
                .is_some_and(|id| foreground.eq_ignore_ascii_case(id))
    }

    pub fn any_app(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.streams
            .values()
            .any(|stream| matches(&stream.snapshot.app_name))
    }

    /// Names of the processes that have presented, for renderer attribution.
    pub fn app_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self
            .streams
            .values()
            .filter(|s| s.snapshot.present_calls > 0 && !s.snapshot.app_name.is_empty())
            .map(|s| s.snapshot.app_name.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The selected (game) stream's process name.
    pub fn selected_app(&self) -> Option<&str> {
        Some(
            self.streams
                .get(self.selected.as_ref()?)?
                .snapshot
                .app_name
                .as_str(),
        )
        .filter(|name| !name.is_empty())
    }

    /// The compositor sees a store window class. The shader worker sees the
    /// presenting child, which can differ from the game's launcher.
    pub fn focused_presenter(&self, class: &str, now: Duration) -> Option<&str> {
        let stream = self.streams.get(self.selected.as_ref()?)?;
        let name = stream.snapshot.app_name.as_str();
        (same_app(self.window_class.as_deref()?, class)
            && !name.is_empty()
            && !stream.snapshot.completed
            && stream.snapshot.present_successes > 0
            && now.saturating_sub(stream.received) <= Duration::from_secs(3))
        .then_some(name)
    }

    /// Only pair a fresh guest snapshot with this poll's Home counters.
    pub fn rate_sample(&self, now: Duration) -> Option<(&str, Duration, u64)> {
        let name = self.selected.as_deref()?;
        let stream = self.streams.get(name)?;
        (stream.received == now && !stream.snapshot.completed).then(|| {
            (
                name,
                Duration::from_nanos(stream.snapshot.sample_monotonic_ns),
                stream.snapshot.present_successes,
            )
        })
    }

    /// A present reached us in the last few seconds.
    pub fn presenting(&self, now: Duration) -> bool {
        self.streams.values().any(|stream| {
            !stream.snapshot.completed
                && stream.snapshot.present_successes > 0
                && now.saturating_sub(stream.received) <= Duration::from_secs(8)
        })
    }

    pub fn matches_app(&self, name: &str) -> bool {
        self.streams
            .values()
            .any(|stream| same_app(&stream.snapshot.app_name, name))
    }

    pub fn wsi(&self) -> Option<WsiObservations> {
        const MODES: [&str; 8] = [
            "immediate",
            "mailbox",
            "fifo",
            "fifo-relaxed",
            "shared-demand",
            "shared-continuous",
            "fifo-latest-ready",
            "other",
        ];
        let source = self
            .streams
            .get(self.selected.as_ref()?)?
            .snapshot
            .wsi
            .as_ref()?;
        let convert = |counts: [u64; 8]| {
            MODES
                .iter()
                .zip(counts)
                .filter(|(_, n)| *n > 0)
                .map(|(name, count)| ((*name).to_owned(), count))
                .collect()
        };
        Some(WsiObservations {
            swapchains_created: source.swapchains_created,
            swapchains_replaced: source.swapchains_replaced,
            swapchains_destroyed: source.swapchains_destroyed,
            live_swapchain_objects: source
                .swapchains_created
                .saturating_sub(source.swapchains_destroyed),
            last_created_present_mode: MODES[usize::from(source.last_created_present_mode.min(7))]
                .into(),
            created_present_modes: convert(source.created_present_modes),
            dynamic_present_modes: convert(source.dynamic_present_modes),
        })
    }

    pub fn first_present_ms(&self, started_ns: Option<u64>) -> Option<u64> {
        let first = self
            .streams
            .get(self.selected.as_ref()?)?
            .snapshot
            .first_present_ns;
        let elapsed = first.checked_sub(started_ns?)?;
        (first > 0 && elapsed <= 2_678_400_000_000_000).then_some(elapsed / 1_000_000)
    }

    pub fn observe(
        &mut self,
        name: &str,
        mut snapshot: PresentSnapshot,
        now: Duration,
    ) -> Result<()> {
        let namespace = match snapshot.producer.as_str() {
            "venus-queue-present-call" => "",
            "neptune-wsi-present-call" => {
                // Unix WSI does not observe a PE application basename or Vulkan
                // modes. Never accept an inherited/guessed foreground identity.
                ensure!(
                    snapshot.app_name.is_empty() && snapshot.wsi.is_none(),
                    "unsupported Neptune metadata"
                );
                ".npt"
            }
            _ => anyhow::bail!("unsupported present producer"),
        };
        ensure!(
            snapshot.schema_version == 1
                && valid_id(&snapshot.session_id)
                && snapshot.pid > 0
                && snapshot.device < 16
                && name
                    == format!(
                        "{}.{}{namespace}.{}.present.json",
                        snapshot.session_id, snapshot.pid, snapshot.device
                    ),
            "invalid present stream identity"
        );
        ensure!(
            snapshot.app_name.len() <= 256
                && snapshot
                    .app_name
                    .bytes()
                    .all(|b| b.is_ascii_graphic() || b == b' ')
                && !snapshot.app_name.contains(['/', '\\']),
            "invalid present application name"
        );
        ensure!(
            snapshot.sequence > 0
                && snapshot.sequence <= 1_000_000_000
                && snapshot.present_calls <= 1_000_000_000_000
                && snapshot.present_successes <= 1_000_000_000_000
                && snapshot.present_errors <= 1_000_000_000_000
                && snapshot.first_present_ns <= snapshot.last_present_ns
                && snapshot.last_present_ns <= snapshot.sample_monotonic_ns,
            "invalid present counters"
        );
        if let Some(previous) = self.streams.get(name) {
            // A repeated snapshot is not a fresh heartbeat. Reject regression.
            if snapshot.sequence == previous.snapshot.sequence {
                return Ok(());
            }
            ensure!(
                snapshot.sequence > previous.snapshot.sequence
                    && (snapshot.sample_monotonic_ns > previous.snapshot.sample_monotonic_ns
                        || (snapshot.completed
                            && !previous.snapshot.completed
                            && snapshot.sample_monotonic_ns
                                == previous.snapshot.sample_monotonic_ns))
                    && (!previous.snapshot.completed || snapshot.completed)
                    && snapshot.present_calls >= previous.snapshot.present_calls
                    && snapshot.present_successes >= previous.snapshot.present_successes
                    && snapshot.present_errors >= previous.snapshot.present_errors,
                "present stream regressed"
            );
        } else {
            ensure!(
                self.streams.len() < 16,
                "too many present streams for one launch"
            );
        }
        let intervals = TimingHistogram::from_snapshot(
            std::mem::take(&mut snapshot.intervals.bins),
            snapshot.intervals.total_us,
            snapshot.intervals.maximum_us,
        )
        .ok_or_else(|| anyhow::anyhow!("invalid present interval histogram"))?;
        let durations = TimingHistogram::from_snapshot(
            std::mem::take(&mut snapshot.durations.bins),
            snapshot.durations.total_us,
            snapshot.durations.maximum_us,
        )
        .ok_or_else(|| anyhow::anyhow!("invalid present duration histogram"))?;
        let (mut startup, previous) = self
            .streams
            .remove(name)
            .map(|s| (s.startup, Some(s.intervals)))
            .unwrap_or_default();
        let phases = startup.batch(&intervals, previous.as_ref(), self.pipeline_creations);
        self.streams.insert(
            name.to_owned(),
            Stream {
                snapshot,
                startup,
                phases,
                intervals,
                durations,
                received: now,
            },
        );
        Ok(())
    }

    pub fn apply(
        &mut self,
        performance: &mut Performance,
        unavailable: &mut Vec<String>,
        now: Duration,
        foreground: Option<&str>,
    ) -> Option<(&str, u64)> {
        let mut presenting = self
            .streams
            .iter()
            .filter(|(_, stream)| stream.snapshot.present_calls > 0)
            .collect::<Vec<_>>();
        // Some games show one launch frame on a temporary device. The device
        // can stay alive to exit, masking every subsequent frame (ScummVM).
        // Only displace it for a stream with intervals from the same process.
        if presenting.len() > 1 {
            presenting.retain(|(_, stream)| {
                let s = &stream.snapshot;
                s.present_calls > 1
                    || !self.streams.values().any(|other| {
                        let t = &other.snapshot;
                        t.pid == s.pid
                            && t.producer == s.producer
                            && same_app(&t.app_name, &s.app_name)
                            && t.device != s.device
                            && t.present_calls > 1
                    })
            });
        }
        let focused = presenting
            .iter()
            .filter(|(_, stream)| {
                foreground.is_some_and(|app| self.focused(app, &stream.snapshot.app_name))
            })
            .copied()
            .collect::<Vec<_>>();
        let live = presenting
            .iter()
            .filter(|(_, stream)| {
                !stream.snapshot.completed
                    && now.saturating_sub(stream.received) <= Duration::from_secs(3)
            })
            .copied()
            .collect::<Vec<_>>();
        if focused.len() == 1 {
            self.focused_choice = Some(focused[0].0.clone());
        }
        let kept = self
            .focused_choice
            .as_ref()
            .filter(|name| presenting.iter().any(|(candidate, _)| candidate == name));
        let choice = if focused.len() == 1 {
            Some(focused[0].0.clone())
        } else if let Some(name) = kept {
            Some(name.clone())
        } else if live.len() == 1 {
            Some(live[0].0.clone())
        } else if presenting.len() == 1 {
            Some(presenting[0].0.clone())
        } else if live.is_empty() {
            // Preserve a previously unambiguous game when all devices finish.
            self.selected.clone()
        } else {
            None
        };
        let Some(name) = choice else {
            self.selected = None;
            if presenting.len() > 1 {
                performance.frame_time_source = None;
                performance.game_frame_times = None;
                performance.frame_phases = None;
                performance.present_call_durations = None;
                performance.present_calls = None;
                performance.present_successes = None;
                performance.present_errors = None;
                if !unavailable.iter().any(|v| v == "ambiguous present streams") {
                    unavailable.push("ambiguous present streams".into());
                }
            }
            return None;
        };
        let (stream_name, stream) = self.streams.get_key_value(&name)?;
        performance.frame_phases = Some(stream.phases.clone());
        let snapshot = &stream.snapshot;
        self.selected = Some(name.clone());
        performance.frame_time_source = Some(match snapshot.producer.as_str() {
            "neptune-wsi-present-call" => FrameTimeSource::NeptuneWsiPresentCall,
            _ => FrameTimeSource::VenusQueuePresentCall, // validated during observe
        });
        unavailable
            .retain(|v| v != "Neptune foreground identity" && v != "ambiguous present streams");
        if performance.frame_time_source == Some(FrameTimeSource::NeptuneWsiPresentCall) {
            unavailable.push("Neptune foreground identity".into());
        }
        performance.game_frame_times = stream.intervals.summary();
        performance.present_call_durations = stream.durations.summary();
        performance.present_calls = Some(snapshot.present_calls);
        performance.present_successes = Some(snapshot.present_successes);
        performance.present_errors = Some(snapshot.present_errors);
        // Successful present calls; a call can carry more than one swapchain
        // (rare in games). Displayed Mac frames are counted separately.
        performance.frames_presented = Some(snapshot.present_successes);
        // Host presentation separately records whether this launch reached
        // a displayed drawable. Present-call snapshots cannot overwrite it.
        unavailable.retain(|v| v != "game-present producer" && v != "ambiguous present streams");
        let foreground = foreground.is_some_and(|app| self.focused(app, &snapshot.app_name));
        let alive =
            !snapshot.completed && now.saturating_sub(stream.received) <= Duration::from_secs(3);
        (foreground && alive).then_some((stream_name.as_str(), snapshot.present_calls))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_smooth_intro_with_a_few_pipelines_can_still_be_loading() {
        let mut phase = Startup::default();
        let mut frames = TimingHistogram::default();
        for _ in 0..311 {
            frames.observe_us(33_333);
        }
        assert!(phase.batch(&frames, None, Some(3)).preparing);
        let before = frames.clone();
        frames.observe_us(655_184);
        frames.observe_us(340_000);
        assert!(phase.batch(&frames, Some(&before), Some(6)).preparing);
        let before = frames.clone();
        for _ in 0..200 {
            frames.observe_us(33_333);
        }
        let phases = phase.batch(&frames, Some(&before), Some(26));
        assert_eq!(phases.loading.unwrap().samples, 313);
        assert_eq!(phases.gameplay.unwrap().samples, 200);
    }

    #[test]
    fn simple_games_keep_their_whole_timing_window() {
        let mut phase = Startup::default();
        let mut frames = TimingHistogram::default();
        for _ in 0..10 {
            let before = frames.clone();
            for _ in 0..60 {
                frames.observe_us(33_333);
            }
            phase.batch(&frames, Some(&before), Some(2));
        }
        let phases = phase.batch(&frames, Some(&frames), Some(2));
        assert!(phases.loading.is_none());
        assert_eq!(phases.gameplay.unwrap().samples, 600);
    }

    #[test]
    fn loading_animation_does_not_end_preparation_early() {
        let mut frames = TimingHistogram::default();
        let mut phase = Startup::default();
        frames.observe_us(8_782_000);
        assert!(phase.observe(&frames).preparing);
        for _ in 0..120 {
            frames.observe_us(33_333);
        }
        assert!(phase.observe(&frames).preparing);
        frames.observe_us(2_195_500);
        assert!(phase.observe(&frames).preparing);
        // Even a slow game with an ordinary hitch must get a rate.
        for _ in 0..60 {
            frames.observe_us(110_000);
        }
        frames.observe_us(312_000);
        let result = phase.observe(&frames);
        assert_eq!(result.loading.unwrap().samples, 122);
        let play = result.gameplay.unwrap();
        assert_eq!(play.samples, 61);
        assert_eq!(play.hitch_count, 1);
    }

    #[test]
    fn level_load_can_follow_the_compile_report_and_empty_polls() {
        let mut phase = Startup::default();
        let mut frames = TimingHistogram::default();
        for _ in 0..100 {
            frames.observe_us(33_333);
        }
        phase.batch(&frames, None, Some(284));
        let before = frames.clone();
        frames.observe_us(97_300);
        phase.batch(&frames, Some(&before), Some(435));
        phase.batch(&frames, Some(&frames), Some(576));
        phase.batch(&frames, Some(&frames), Some(576));
        let before = frames.clone();
        frames.observe_us(9_306_100);
        let phases = phase.batch(&frames, Some(&before), Some(598));
        assert_eq!(phases.loading.unwrap().maximum_us, 9_306_100);
        assert_eq!(phases.gameplay.unwrap().samples, 101);
        assert!(phases.preparing);
    }

    #[test]
    fn a_compile_burst_expires_after_another_smooth_batch() {
        let mut phase = Startup::default();
        let mut frames = TimingHistogram::default();
        for count in [284, 435, 435] {
            let before = frames.clone();
            for _ in 0..100 {
                frames.observe_us(33_333);
            }
            phase.batch(&frames, Some(&before), Some(count));
        }
        let before = frames.clone();
        frames.observe_us(900_000);
        let phases = phase.batch(&frames, Some(&before), Some(435));
        assert!(phases.loading.is_none());
        assert_eq!(phases.gameplay.unwrap().hitch_count, 1);
    }

    #[test]
    fn level_preparation_requires_both_a_pause_and_new_pipelines() {
        let mut frames = TimingHistogram::default();
        let mut phase = Startup::default();
        for _ in 0..100 {
            frames.observe_us(33_333);
        }
        phase.batch(&frames, None, Some(100));
        // Even a large isolated gameplay freeze and a compile hitch count.
        let previous = frames.clone();
        frames.observe_us(1_750_000);
        phase.batch(&frames, Some(&previous), Some(100));
        let previous = frames.clone();
        frames.observe_us(483_000);
        let played = phase.batch(&frames, Some(&previous), Some(300));
        assert_eq!(played.gameplay.unwrap().hitch_count, 2);
        let previous = frames.clone();
        frames.observe_us(6_872_000);
        let loading = phase.batch(&frames, Some(&previous), Some(468));
        assert!(loading.preparing);
        assert_eq!(loading.gameplay.unwrap().samples, 102);
        assert_eq!(loading.loading.unwrap().samples, 1);
        let previous = frames.clone();
        frames.observe_us(800_000);
        phase.batch(&frames, Some(&previous), Some(468));
        let previous = frames.clone();
        for _ in 0..190 {
            frames.observe_us(33_333);
        }
        let resumed = phase.batch(&frames, Some(&previous), Some(468));
        assert!(!resumed.preparing);
        let played = resumed.gameplay.unwrap();
        let load = resumed.loading.unwrap();
        assert_eq!(
            (played.samples, played.hitch_count, load.samples),
            (292, 2, 2)
        );
        assert_eq!(
            played.total_us + load.total_us,
            frames.summary().unwrap().total_us
        );
    }

    #[test]
    fn process_exit_completion_keeps_last_sample_and_does_not_revive() {
        let id = "0123456789abcdef0123456789abcdef";
        let name = format!("{id}.42.0.present.json");
        let mut streams = PresentStreams::default();
        let mut live = snapshot(id, 42, 100, 1);
        live.app_name = "PathOfExileSteam.exe".into();
        streams
            .observe(&name, live, Duration::from_secs(2))
            .unwrap();
        let mut final_sample = snapshot(id, 42, 100, 1);
        final_sample.app_name = "PathOfExileSteam.exe".into();
        final_sample.sequence = 2;
        final_sample.completed = true;
        streams
            .observe(&name, final_sample, Duration::from_secs(4))
            .unwrap();
        assert!(streams.streams[&name].snapshot.completed);
        assert_eq!(streams.streams[&name].snapshot.present_calls, 100);
        let mut revival = snapshot(id, 42, 100, 3);
        revival.app_name = "PathOfExileSteam.exe".into();
        assert!(
            streams
                .observe(&name, revival, Duration::from_secs(6))
                .is_err()
        );
    }
    fn snapshot(id: &str, pid: u32, calls: u64, sequence: u64) -> PresentSnapshot {
        let mut bins = vec![0_u64; 1024];
        bins[13 * 32 + 7] = calls.saturating_sub(1); // 9984..10239 us
        serde_json::from_value(serde_json::json!({
            "schema_version":1, "producer":"venus-queue-present-call",
            "session_id":id, "pid":pid, "device":0, "sequence":sequence,
            "sample_monotonic_ns":(sequence + 1) * 2_000_000_000_u64,
            "completed":false,"app_name":"Skyhaven.exe","present_calls":calls,
            "present_successes":calls,"present_errors":0,
            "first_present_ns":1,"last_present_ns":calls * 10_000_000,
            "intervals":{"bins":bins,"total_us":calls.saturating_sub(1)*10_000,"maximum_us":10_000},
            "durations":{"bins":vec![0_u64;1024],"total_us":0,"maximum_us":0}
        }))
        .unwrap()
    }
    #[test]
    fn cumulative_samples_do_not_double_count_or_claim_displayed_frames() {
        let id = "0123456789abcdef0123456789abcdef";
        let name = format!("{id}.42.0.present.json");
        let mut streams = PresentStreams::default();
        let mut performance = Performance::default();
        let mut unavailable = vec![
            "game-present producer".into(),
            "displayed-frame producer".into(),
        ];
        for second in (0..=12).step_by(2) {
            streams
                .observe(
                    &name,
                    snapshot(id, 42, 100, second / 2 + 1),
                    Duration::from_secs(second),
                )
                .unwrap();
            assert_eq!(
                streams.apply(
                    &mut performance,
                    &mut unavailable,
                    Duration::from_secs(second),
                    Some("Skyhaven.exe"),
                ),
                Some((name.as_str(), 100))
            );
            assert_eq!(
                streams.rate_sample(Duration::from_secs(second)),
                Some((name.as_str(), Duration::from_secs(second + 4), 100))
            );
            assert_eq!(streams.rate_sample(Duration::from_secs(second + 1)), None);
        }
        assert_eq!(performance.present_calls, Some(100));
        assert_eq!(performance.game_frame_times.as_ref().unwrap().samples, 99);
        assert_eq!(
            performance.frame_time_source,
            Some(FrameTimeSource::VenusQueuePresentCall)
        );
        // Present successes; the Mac side counts what it showed.
        assert_eq!(performance.frames_shown, None);
        assert_eq!(performance.frames_presented, Some(100));
        assert_eq!(
            streams.apply(
                &mut performance,
                &mut unavailable,
                Duration::from_secs(20),
                Some("Skyhaven.exe"),
            ),
            None
        );
        assert!(unavailable.contains(&"displayed-frame producer".into()));
        assert!(
            streams
                .observe(&name, snapshot(id, 42, 99, 9), Duration::from_secs(22))
                .is_err()
        );
    }
    #[test]
    fn proton_window_class_is_the_games_foreground_identity() {
        // labwc's focused class identifies just one title's stream.
        let id = "0123456789abcdef0123456789abcdef";
        let name = format!("{id}.42.0.present.json");
        let steam = portwyn_core::title_key::TitleKey::steam(230_410);
        let epic = portwyn_core::title_key::TitleKey::parse("epic-Sugar");
        let epic_class = epic.as_ref().unwrap().window_class().unwrap();
        for (title, foreground, matches) in [
            (steam.as_ref(), "steam_app_230410", true),
            (steam.as_ref(), "steam_app_570", false),
            (epic.as_ref(), epic_class.as_str(), true),
            (epic.as_ref(), "steam_app_0", false),
            (None, "steam_app_230410", false),
        ] {
            let mut streams = PresentStreams::for_title(title);
            let mut performance = Performance::default();
            let mut unavailable = Vec::new();
            for second in (0..=12).step_by(2) {
                streams
                    .observe(
                        &name,
                        snapshot(id, 42, 100, second / 2 + 1),
                        Duration::from_secs(second),
                    )
                    .unwrap();
                let observed = streams.apply(
                    &mut performance,
                    &mut unavailable,
                    Duration::from_secs(second),
                    Some(foreground),
                );
                assert_eq!(observed.is_some(), matches, "{foreground}");
                assert_eq!(
                    streams.focused_presenter(foreground, Duration::from_secs(second)),
                    matches.then_some("Skyhaven.exe")
                );
            }
            assert_eq!(
                streams.focused_presenter(foreground, Duration::from_secs(16)),
                None
            );
            let mut finished = snapshot(id, 42, 100, 8);
            finished.completed = true;
            streams
                .observe(&name, finished, Duration::from_secs(13))
                .unwrap();
            assert_eq!(
                streams.focused_presenter(foreground, Duration::from_secs(13)),
                None
            );
        }
    }
    #[test]
    fn neptune_uses_a_distinct_namespace_and_cannot_claim_foreground_or_display() {
        let id = "0123456789abcdef0123456789abcdef";
        let name = format!("{id}.42.npt.0.present.json");
        let mut streams = PresentStreams::default();
        let mut performance = Performance::default();
        let mut unavailable = vec![
            "game-present producer".into(),
            "displayed-frame producer".into(),
        ];
        for second in (0..=12).step_by(2) {
            let mut sample = snapshot(id, 42, 100, second / 2 + 1);
            sample.producer = "neptune-wsi-present-call".into();
            sample.app_name.clear();
            streams
                .observe(&name, sample, Duration::from_secs(second))
                .unwrap();
            let progress = streams.apply(
                &mut performance,
                &mut unavailable,
                Duration::from_secs(second),
                Some("Skyhaven.exe"),
            );
            assert!(progress.is_none());
        }
        assert_eq!(
            performance.frame_time_source,
            Some(FrameTimeSource::NeptuneWsiPresentCall)
        );
        assert_eq!(performance.present_calls, Some(100));
        assert_eq!(performance.game_frame_times.as_ref().unwrap().samples, 99);
        assert!(performance.frames_shown.is_none() && performance.frames_presented == Some(100));
        assert!(
            performance.present_to_display.is_none() && performance.pipeline_creations.is_none()
        );
        assert!(
            performance.compile_metal_build.is_none() && performance.pipeline_cache_hits.is_none()
        );
        assert!(streams.wsi().is_none());
        assert!(unavailable.contains(&"Neptune foreground identity".into()));
        assert!(unavailable.contains(&"displayed-frame producer".into()));

        let mut masquerading = snapshot(id, 42, 101, 8);
        masquerading.producer = "neptune-wsi-present-call".into();
        // An inherited launcher's name is not evidence about its descendants.
        assert!(
            streams
                .observe(&name, masquerading, Duration::from_secs(14))
                .is_err()
        );
        let mut wrong_name = snapshot(id, 42, 101, 8);
        wrong_name.producer = "neptune-wsi-present-call".into();
        wrong_name.app_name.clear();
        assert!(
            streams
                .observe(
                    &format!("{id}.42.0.present.json"),
                    wrong_name,
                    Duration::from_secs(14)
                )
                .is_err()
        );
        let mut unknown = snapshot(id, 42, 101, 8);
        unknown.producer = "desktop-surface-commit".into();
        assert!(
            streams
                .observe(&name, unknown, Duration::from_secs(14))
                .is_err()
        );
    }

    #[test]
    fn venus_and_neptune_in_one_process_are_never_merged() {
        let id = "0123456789abcdef0123456789abcdef";
        let mut streams = PresentStreams::default();
        streams
            .observe(
                &format!("{id}.42.0.present.json"),
                snapshot(id, 42, 100, 1),
                Duration::ZERO,
            )
            .unwrap();
        let mut sample = snapshot(id, 42, 200, 1);
        sample.producer = "neptune-wsi-present-call".into();
        sample.app_name.clear();
        streams
            .observe(
                &format!("{id}.42.npt.0.present.json"),
                sample,
                Duration::ZERO,
            )
            .unwrap();
        let mut performance = Performance::default();
        let mut unavailable = Vec::new();
        streams.apply(&mut performance, &mut unavailable, Duration::ZERO, None);
        assert!(performance.present_calls.is_none());
        assert!(unavailable.contains(&"ambiguous present streams".into()));
        streams.apply(
            &mut performance,
            &mut unavailable,
            Duration::ZERO,
            Some("Skyhaven.exe"),
        );
        assert_eq!(
            performance.frame_time_source,
            Some(FrameTimeSource::VenusQueuePresentCall)
        );
        assert_eq!(performance.present_calls, Some(100)); // never 300
    }

    #[test]
    fn a_single_startup_present_cannot_hide_the_same_games_sustained_device() {
        let id = "0123456789abcdef0123456789abcdef";
        let mut streams = PresentStreams::default();
        let mut performance = Performance::default();
        let mut unavailable = Vec::new();
        streams
            .observe(
                &format!("{id}.42.0.present.json"),
                snapshot(id, 42, 1, 1),
                Duration::ZERO,
            )
            .unwrap();
        streams.apply(
            &mut performance,
            &mut unavailable,
            Duration::ZERO,
            Some("Skyhaven.exe"),
        );
        assert_eq!(performance.present_calls, Some(1));
        let mut splash = snapshot(id, 42, 77, 2);
        splash.device = 1;
        streams
            .observe(
                &format!("{id}.42.1.present.json"),
                splash,
                Duration::from_secs(1),
            )
            .unwrap();
        streams.apply(
            &mut performance,
            &mut unavailable,
            Duration::from_secs(1),
            None,
        );
        assert_eq!(performance.present_calls, Some(77));
        assert!(
            performance
                .frame_phases
                .as_ref()
                .unwrap()
                .gameplay
                .is_none()
        );
        let mut game = snapshot(id, 42, 248, 3);
        game.device = 1;
        streams
            .observe(
                &format!("{id}.42.1.present.json"),
                game,
                Duration::from_secs(2),
            )
            .unwrap();
        streams.apply(
            &mut performance,
            &mut unavailable,
            Duration::from_secs(2),
            None,
        );
        assert_eq!(performance.present_calls, Some(248));
        assert_eq!(
            performance.frame_phases.unwrap().gameplay.unwrap().samples,
            247
        );
    }

    #[test]
    fn focused_game_is_kept_when_only_a_helper_keeps_presenting() {
        let id = "0123456789abcdef0123456789abcdef";
        let mut streams = PresentStreams::default();
        let mut helper = snapshot(id, 41, 10, 1);
        helper.app_name = "SocialClubHelper.exe".into();
        let helper_name = format!("{id}.41.0.present.json");
        let game_name = format!("{id}.42.0.present.json");
        streams
            .observe(&helper_name, helper, Duration::ZERO)
            .unwrap();
        streams
            .observe(&game_name, snapshot(id, 42, 100, 1), Duration::ZERO)
            .unwrap();
        let mut performance = Performance::default();
        let mut unavailable = Vec::new();
        streams.apply(
            &mut performance,
            &mut unavailable,
            Duration::ZERO,
            Some("Skyhaven.exe"),
        );
        assert_eq!(performance.present_calls, Some(100));
        // The game exits; its overlay keeps presenting and takes focus.
        let mut game = snapshot(id, 42, 100, 2);
        game.completed = true;
        streams
            .observe(&game_name, game, Duration::from_secs(10))
            .unwrap();
        let mut helper = snapshot(id, 41, 20, 2);
        helper.app_name = "SocialClubHelper.exe".into();
        streams
            .observe(&helper_name, helper, Duration::from_secs(10))
            .unwrap();
        streams.apply(
            &mut performance,
            &mut unavailable,
            Duration::from_secs(10),
            Some("steamwebhelper"),
        );
        assert_eq!(performance.present_calls, Some(100));
    }

    #[test]
    fn multiple_live_processes_require_an_exact_foreground_match() {
        let id = "0123456789abcdef0123456789abcdef";
        let mut streams = PresentStreams::default();
        let mut launcher = snapshot(id, 41, 10, 1);
        launcher.app_name = "Launcher.exe".into();
        streams
            .observe(&format!("{id}.41.0.present.json"), launcher, Duration::ZERO)
            .unwrap();
        streams
            .observe(
                &format!("{id}.42.0.present.json"),
                snapshot(id, 42, 100, 1),
                Duration::ZERO,
            )
            .unwrap();
        let mut performance = Performance::default();
        let mut unavailable = Vec::new();
        streams.apply(&mut performance, &mut unavailable, Duration::ZERO, None);
        assert_eq!(performance.present_calls, None);
        assert!(unavailable.contains(&"ambiguous present streams".into()));
        streams.apply(
            &mut performance,
            &mut unavailable,
            Duration::ZERO,
            Some("skyhaven.exe"),
        );
        assert_eq!(performance.present_calls, Some(100));
        let mut invalid = snapshot(id, 42, 100, 2);
        invalid.intervals.bins = vec![0; 1023];
        assert!(
            streams
                .observe(
                    &format!("{id}.42.0.present.json"),
                    invalid,
                    Duration::from_secs(2)
                )
                .is_err()
        );
        assert!(
            streams
                .observe(
                    &format!("{id}.99.0.present.json"),
                    snapshot(id, 42, 100, 2),
                    Duration::from_secs(2)
                )
                .is_err()
        );
    }
}
