//! Home presentation pacing for capped guests.
//!
//! Home commits each guest frame when its poll picks it up. Core Animation
//! shows a commit about two refreshes later, at the first vblank whose latch
//! it made. The guest cadence, Home's poll timer and the Mac refresh share one
//! clock, so their phase is fixed for a whole session. When commits land near
//! a latch edge, small jitter alternates 1- and 3-refresh intervals at an
//! unchanged mean rate (9-19% of intervals for a 60 fps game on a 120 Hz
//! display in about a third of boots).
//!
//! The pacer gives each frame a target vblank no earlier than the previous
//! target plus the content cadence. A late frame moves the grid later; it
//! moves back once `PULL_IN_FRAMES` frames in a row could make the earlier
//! vblank with `PULL_IN_MARGIN` to spare, so commits at a latch edge stay on
//! the later grid and a single late frame costs only a few frames.
//! Hold time stays at most one refresh, except briefly while a backlog drains.
//! Content at the refresh rate is presented immediately. For a game that is
//! clearly faster, Home keeps only the newest frame and sends it once per
//! refresh.

// Vblank indices and frame counts stay far below 2^52.
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

/// Frames used to measure the content cadence.
const CADENCE_WINDOW: usize = 33;
/// Minimum intervals before pacing engages.
const CADENCE_MIN_INTERVALS: usize = 16;
/// Half a second without a frame breaks the run of commits used for pacing.
const CADENCE_GAP: f64 = 0.5;
/// Allows content measured slightly faster than a whole refresh multiple.
/// Faster than that and the targets fall behind the game: 40 fps on 75 Hz.
const CADENCE_TOLERANCE: f64 = 0.06;
/// The same for generated pairs.
const PAIR_TOLERANCE: f64 = 0.15;
/// Consecutive frames that could make an earlier vblank with this much time
/// to spare before the grid moves earlier.
const PULL_IN_FRAMES: u32 = 8;
const PULL_IN_MARGIN: f64 = 0.002;

fn pull_in_margin(period: f64) -> f64 {
    PULL_IN_MARGIN.min(period / 4.0)
}

/// Frames on target before the latch estimate relaxes.
const LATCH_DECAY_FRAMES: u32 = 120;
const LATCH_DECAY: f64 = 0.000_25;
/// Margin added above a commit-to-vblank lead that missed its target.
const LATCH_MARGIN: f64 = 0.000_5;
/// `presentDrawable:atTime:` shows a drawable this many refreshes after the
/// first vblank at or after the requested time (1 on macOS 27). Learned from
/// presented times.
const INITIAL_PRESENT_DELAY: i64 = 1;
const DELAY_WINDOW: usize = 8;
/// Paced frames per miss check. Only frames committed a refresh or more
/// before their latch count, so a game's own stutter doesn't. Half of them
/// missing in `MISS_STRIKES` windows in a row turns pacing off.
const MISS_WINDOW: u32 = 64;
const MISS_LIMIT: u32 = 32;
const MISS_STRIKES: u32 = 3;
/// About 6% of recent presentations off the grid means variable refresh.
const OFF_GRID_DECAY: f64 = 63.0 / 64.0;
const OFF_GRID_LIMIT: f64 = 4.0;

/// Frames in a row that all waited behind another one before Home skips one.
const QUEUE_RUN: u32 = 60;
/// Spare time a frame must have had for the earlier refresh, in refreshes.
/// Skipping one then never leaves a refresh without a new picture.
const QUEUE_MARGIN: f64 = 0.18;
/// At least this many seconds: Linux finishes some frames that much late.
const QUEUE_MARGIN_MIN: f64 = 0.004;
const LAG_WINDOW: usize = 64;
/// From a finished frame to the first refresh macOS can still show it in.
const SHORTEST_LEAD: f64 = 0.018;
/// A refresh left empty this soon after a skipped frame means that the wait
/// was needed. Seconds until a shorter one is tried again, doubled each time
/// until one works.
const SKIP_PROOF: f64 = 4.0;
const SKIP_AGAIN: f64 = 30.0;
const SKIP_AGAIN_MAX: f64 = 600.0;
/// Linux's own refresh makes a shorter mean uneven by more than 1%.
const ARRIVAL_WINDOW: usize = 65;
const HELD_REFRESHES: f64 = 1.5;
/// Metal's most drawables for one layer.
const MAX_SENT: usize = 3;
/// Refreshes from sending a frame to the one meant to show it, for a game
/// faster than the display. A shorter time means less delay; too short a time
/// and macOS misses the refresh. Learned from the refreshes it misses.
const AHEAD: f64 = 2.0;
const AHEAD_RANGE: (f64, f64) = (1.25, 3.0);
const AHEAD_STEP: f64 = 0.25;
/// Missed refreshes before frames are sent earlier, and the seconds until one
/// is forgotten. About seven a minute are allowed.
const LATE_LIMIT: f64 = 2.5;
const LATE_MEMORY: f64 = 20.0;
/// Right after a change, one is enough.
const TRIAL_FRAMES: u32 = 64;
/// Seconds before a shorter time is tried. Doubles when the last try failed.
const TRIAL_AFTER: f64 = 10.0;
const TRIAL_AFTER_MAX: f64 = 120.0;
/// A shorter time that lasts this long has worked.
const TRIAL_LASTS: f64 = 60.0;

/// `PORTWYN_HOME_PACING=off` (or `0`) restores present-on-arrival and the
/// guest-rate poll timer.
#[must_use]
pub fn enabled(value: Option<&str>) -> bool {
    !matches!(value, Some("0" | "off"))
}

/// Bookkeeping for one committed frame, returned to `presented`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacedFrame {
    commit_at: f64,
    target: Option<i64>,
    delay: i64,
    shift_at_commit: i64,
    epoch: u64,
    arrived_at: f64,
}

impl PacedFrame {
    /// Measure the wait from when Linux finished the frame.
    #[must_use]
    pub fn from_source(mut self, arrived_at: f64) -> Self {
        self.arrived_at = arrived_at;
        self
    }

    /// A real-only fallback still follows the last group. When the pacer
    /// shortens the interval on that same frame, its first tick can
    /// already belong to the previous group's real image.
    #[must_use]
    pub fn real_after_group(&self, pacer: &FramePacer, previous: f64) -> Option<f64> {
        let first = self.present_at(pacer)?;
        let period = pacer.period?;
        let offset = (previous - first) / period;
        let ticks = offset.round();
        // Only protect occupied refreshes on the current display grid.
        // A group can reserve at most two ticks past its first slot.
        ((0.0..=2.0).contains(&ticks) && (offset - ticks).abs() < 0.25)
            .then_some(first + (ticks + 1.0) * period)
    }

    /// Return the number of images and the first free presentation time.
    /// Keep the real image at the end of its planned group.
    #[must_use]
    pub fn interpolation_group(
        base: u16,
        (at, real): (f64, f64),
        first: f64,
        step: f64,
        count: u32,
    ) -> Option<(u32, f64)> {
        let fits = if base == 60 {
            // A pair can shrink from two refreshes per image to one.
            let ticks = (first - at) * 120.0;
            (1.5..=4.5).contains(&ticks) && first - real >= 0.5 / 120.0
        } else {
            let extra = (first - at) / step - f64::from(count);
            // A pull-in can land on the previous real image. Reserve its
            // slot and spend the remaining slots on the new real image
            // and, if there's room at 40 fps, one midpoint.
            if matches!((base, count), (30, 2) | (40, 3))
                && (extra + 1.0).abs() < 0.25
                && (first - real).abs() < 0.25 * step
            {
                return Some((count - 1, first + step));
            }
            (-0.55..=1.45).contains(&extra) && first - real >= 0.4 * step
        };
        fits.then_some((count, first))
    }

    /// The first slot belongs to the interpolated image. Only this slot
    /// feeds back to the pacer, so it still measures the game's cadence.
    #[must_use]
    pub fn interpolation_slots(
        &self,
        pacer: &mut FramePacer,
        base: u16,
        flush_us: u64,
    ) -> Option<(u32, f64, f64)> {
        let first = self.present_at(pacer)?;
        let period = pacer.period?;
        if !matches!(base, 30 | 40 | 60) {
            return None;
        }
        let interval = 1.0 / f64::from(base);
        // A full FIFO can look steady at 30 fps. A frame can already
        // be old on arrival, or the grid can have slipped two game
        // frames ahead before we even add a midpoint. Drain both cases.
        if (flush_us != 0 && self.commit_at - flush_us as f64 * 1e-6 >= interval)
            || first - self.commit_at >= 2.0 * interval
        {
            pacer.try_earlier_latch(period);
            return None;
        }
        let ticks = (interval / period).round();
        if !(2.0..=4.0).contains(&ticks)
            || (ticks * period - interval).abs() > interval * 0.01
            || pacer.failed
            || pacer.commits.len() < CADENCE_MIN_INTERVALS + 1
        {
            return None;
        }
        let start = pacer.commits.len() - CADENCE_MIN_INTERVALS - 1;
        let elapsed = self.commit_at - pacer.commits[start];
        let latest = self.commit_at - pacer.commits[pacer.commits.len() - 2];
        // A cap is a ceiling. The floor depends on the actual stream,
        // and a game set to 60 can still have a steady 30 fps scene.
        let observed = elapsed / CADENCE_MIN_INTERVALS as f64;
        if observed > 1.035 / 30.0
            || !(0.5 * interval..=1.5 * observed.max(interval)).contains(&latest)
        {
            return None;
        }
        let shortest_mean = interval * 0.965;
        if observed < shortest_mean {
            // Taking three drawables can stall Home, then deliver two
            // frames almost together. Reject the short interval itself,
            // but don't let it disable the next 15 normal frames.
            if base != 40 || pacer.commits.len() != CADENCE_WINDOW {
                return None;
            }
            let mean = (self.commit_at - pacer.commits[0]) / (CADENCE_WINDOW - 1) as f64;
            let shortest = (start + 1..pacer.commits.len())
                .map(|i| pacer.commits[i] - pacer.commits[i - 1])
                .fold(interval, f64::min);
            if !(shortest_mean..=interval * 1.035).contains(&mean)
                || shortest >= 0.5 * interval
                || elapsed - shortest < (CADENCE_MIN_INTERVALS - 1) as f64 * shortest_mean
            {
                return None;
            }
        }
        if pacer.below_interpolation_floor() {
            return None;
        }
        // 40 on 120 has three equal slots. 30 on 120 targets 60.
        let count = if base == 40 && ticks > 2.5 { 3 } else { 2 };
        if (ticks / f64::from(count)).fract().abs() > f64::EPSILON {
            return None;
        }
        // Once a pair has more than three refreshes on average, space
        // its images two ticks apart. Avoid a 1,3 rhythm at 30 on 120.
        let pair_step = ticks * period / f64::from(count);
        let step = if base == 60 && observed > (3.0 + PAIR_TOLERANCE) * pair_step {
            2.0 * pair_step
        } else {
            pair_step
        };
        Some((count, first, step))
    }

    /// Host time to pass to `presentDrawable:atTime:`, if the frame is paced.
    #[must_use]
    pub fn present_at(&self, pacer: &FramePacer) -> Option<f64> {
        let period = pacer.period?;
        let reference = pacer.reference?;
        let target = self.target?;
        if self.epoch != pacer.epoch {
            return None;
        }
        // Slightly early selects the vblank under either nearest or
        // first-after semantics.
        Some(reference + (target - self.delay) as f64 * period - (period / 4.0).min(0.001))
    }
}

/// Whether frames come at an even rate worth following one by one.
fn steady(times: &std::collections::VecDeque<f64>, now: f64, active: bool) -> bool {
    if times.len() <= CADENCE_MIN_INTERVALS {
        return false;
    }
    let end = times.len() - 1;
    let last = times[end];
    let first = times[end - CADENCE_MIN_INTERVALS];
    let middle = times[end - CADENCE_MIN_INTERVALS / 2];
    let fps = CADENCE_MIN_INTERVALS as f64 / (last - first);
    if !(0.0..0.100).contains(&(now - last)) || !(20.0..=260.0).contains(&fps) {
        return false;
    }
    // Tolerate a hitch and its catch-up frames once active. Before that,
    // a pause or a change of rate shows as two unequal halves.
    active || (0.75..=1.0 / 0.75).contains(&((middle - first) / (last - middle)))
}

/// Arrival times of popped-out windows' frames, which need no pacing.
#[derive(Debug, Default)]
pub struct FrameRhythm {
    times: std::collections::VecDeque<f64>,
    followed: bool,
}

impl FrameRhythm {
    pub fn arrived(&mut self, now: f64) {
        if self.times.len() == CADENCE_WINDOW {
            self.times.pop_front();
        }
        self.times.push_back(now);
    }

    /// Whether the next frame's arrival should wake Home.
    pub fn follow(&mut self, now: f64) -> bool {
        self.followed = steady(&self.times, now, self.followed);
        self.followed
    }
}

/// Repeated early targets cause judder when a display really needs the
/// extra lead. Try once per stall, or again after the workload drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EarlyProbe {
    Ready,
    Tried,
    TriedAtHighRate,
}

/// Frames shown one per refresh never drain a queue by themselves: with the
/// game a little faster than the display, or after a hitch, each one waits
/// behind the last until every buffer is full. A game that is clearly faster
/// sends its newest frame once per refresh, as late as macOS allows.
#[derive(Debug)]
struct QueueWatch {
    /// Shortest usual time from a finished frame to the display.
    lead: f64,
    lags: std::collections::VecDeque<f64>,
    observed: u32,
    /// Frames in a row that waited a refresh or more, and the shortest lag
    /// once they had settled.
    run: u32,
    run_min: f64,
    /// When the last frame was skipped, and whether a refresh was left empty
    /// since.
    skipped_at: f64,
    empty: bool,
    /// `lead` stays as it is until then.
    skip_again_at: f64,
    skip_again: f64,
    arrivals: std::collections::VecDeque<f64>,
    fast: bool,
    ahead: f64,
    late: f64,
    /// Frames shown since `ahead` changed.
    settled: u32,
    shortened_at: f64,
    trial_at: f64,
    trial_after: f64,
    last_shown: f64,
}

impl QueueWatch {
    fn new(period: f64) -> Self {
        Self {
            lead: SHORTEST_LEAD.max(period),
            lags: std::collections::VecDeque::with_capacity(LAG_WINDOW),
            observed: 0,
            run: 0,
            run_min: f64::INFINITY,
            skipped_at: f64::NEG_INFINITY,
            empty: false,
            skip_again_at: 0.0,
            skip_again: SKIP_AGAIN,
            arrivals: std::collections::VecDeque::with_capacity(ARRIVAL_WINDOW),
            fast: false,
            ahead: AHEAD,
            late: 0.0,
            settled: TRIAL_FRAMES,
            shortened_at: 0.0,
            trial_at: 0.0,
            trial_after: TRIAL_AFTER,
            last_shown: 0.0,
        }
    }

    fn restart(&mut self) {
        self.run = 0;
        self.run_min = f64::INFINITY;
        self.skipped_at = f64::NEG_INFINITY;
        self.arrivals.clear();
        self.fast = false;
        self.last_shown = 0.0;
    }

    /// Send frames earlier when they miss their refresh, and try later again
    /// after a while without a miss.
    fn shown(&mut self, commit_at: f64, at: f64, period: f64) {
        let due = self.last_shown + period;
        // A frame sent this late was the game's own delay.
        self.empty |= at - due > period / 2.0 && due - commit_at > 0.75 * SHORTEST_LEAD;
        if !self.fast || self.last_shown <= 0.0 {
            return;
        }
        if self.trial_at <= 0.0 {
            self.trial_at = at + self.trial_after;
        }
        self.settled = self.settled.saturating_add(1);
        self.late *= 1.0 - period / LATE_MEMORY;
        // A frame sent much later than planned was the game's own delay.
        if at - due > period / 4.0 && due - commit_at >= (self.ahead - 0.35) * period {
            self.late += 1.0;
        }
        let limit = if self.settled < TRIAL_FRAMES {
            1.0
        } else {
            LATE_LIMIT
        };
        let step = if self.late >= limit {
            self.trial_after = if at - self.shortened_at < TRIAL_LASTS {
                (2.0 * self.trial_after).min(TRIAL_AFTER_MAX)
            } else {
                TRIAL_AFTER
            };
            AHEAD_STEP
        } else if at >= self.trial_at {
            if at - self.shortened_at >= TRIAL_LASTS {
                self.trial_after = TRIAL_AFTER;
            }
            self.shortened_at = at;
            -AHEAD_STEP
        } else {
            return;
        };
        self.ahead = (self.ahead + step).clamp(AHEAD_RANGE.0, AHEAD_RANGE.1);
        self.trial_at = at + self.trial_after;
        self.settled = 0;
        self.late = 0.0;
    }

    fn observe(&mut self, at: f64, lag: f64, period: f64) {
        if !(0.0..0.25).contains(&lag) {
            return;
        }
        if self.lags.len() == LAG_WINDOW {
            self.lags.pop_front();
        }
        self.lags.push_back(lag);
        self.observed = self.observed.wrapping_add(1);
        if self.lags.len() == LAG_WINDOW
            && self.observed.is_multiple_of(16)
            && at >= self.skip_again_at
        {
            // Skip the few shortest: one odd time must not set the lead.
            let mut sorted = [0.0; LAG_WINDOW];
            for (slot, lag) in sorted.iter_mut().zip(&self.lags) {
                *slot = *lag;
            }
            sorted.sort_unstable_by(f64::total_cmp);
            self.lead = self.lead.min(sorted[3]);
        }
        if lag >= self.lead + period + (QUEUE_MARGIN * period).max(QUEUE_MARGIN_MIN) {
            self.run += 1;
            // The queue can still be growing in the first half.
            if self.run > QUEUE_RUN / 2 {
                self.run_min = self.run_min.min(lag);
            }
        } else {
            self.run = 0;
            self.run_min = f64::INFINITY;
        }
    }

    /// Mean time between arrivals over the last window.
    fn arrived(&mut self, at: f64) -> Option<f64> {
        if self.arrivals.back().is_some_and(|last| at - last > 0.1) {
            self.arrivals.clear();
        }
        if self.arrivals.len() == ARRIVAL_WINDOW {
            self.arrivals.pop_front();
        }
        self.arrivals.push_back(at);
        (self.arrivals.len() == ARRIVAL_WINDOW)
            .then(|| (at - self.arrivals[0]) / (ARRIVAL_WINDOW - 1) as f64)
    }

    fn skip(&mut self, at: f64, period: f64) -> bool {
        let Some(interval) = self.arrived(at) else {
            self.fast = false;
            return false;
        };
        self.fast = interval < if self.fast { 1.0 } else { 0.985 } * period;
        if self.fast {
            return true;
        }
        if interval > 1.02 * period {
            return false;
        }
        if self.skip_again_at > 0.0 && at >= self.skip_again_at {
            self.skip_again_at = 0.0;
            self.lead = SHORTEST_LEAD.max(period);
        }
        if self.run < QUEUE_RUN {
            return false;
        }
        let lowest = self.run_min;
        self.run = 0;
        self.run_min = f64::INFINITY;
        if self.empty && at - self.skipped_at < SKIP_PROOF {
            // There was no queue: the display path itself is this long.
            self.lead = lowest - period;
            self.skipped_at = f64::NEG_INFINITY;
            self.skip_again_at = at + self.skip_again;
            self.skip_again = (2.0 * self.skip_again).min(SKIP_AGAIN_MAX);
            return false;
        }
        if self.skipped_at.is_finite() {
            // The last one worked.
            self.skip_again = SKIP_AGAIN;
        }
        self.skipped_at = at;
        self.empty = false;
        true
    }
}

#[derive(Debug)]
pub struct FramePacer {
    period: Option<f64>,
    /// A recent presented time; vblanks are `reference + k * period`.
    reference: Option<f64>,
    /// Estimated commit-to-vblank lead Core Animation needs.
    latch: f64,
    commits: std::collections::VecDeque<f64>,
    last_target: Option<i64>,
    slack_run: u32,
    on_target_run: u32,
    probe: EarlyProbe,
    /// Total vblanks the grid moved after reported misses.
    shift: i64,
    /// Changes when the display or grid is reset; stale frames are ignored.
    epoch: u64,
    /// Decaying count of presentations off the refresh grid. Variable
    /// refresh has no fixed grid, so pacing stays off there.
    off_grid: f64,
    /// Refreshes between the requested vblank and the shown one.
    delay: i64,
    delays: std::collections::VecDeque<i64>,
    checked: u32,
    misses: u32,
    strikes: u32,
    /// Set when paced frames keep missing. Only interpolation can retry.
    failed: bool,
    healthy_real_frames: usize,
    queue: QueueWatch,
    /// When the frames not yet reported as shown were sent.
    sent: std::collections::VecDeque<f64>,
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new()
    }
}

impl FramePacer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            period: None,
            reference: None,
            latch: 0.0,
            sent: std::collections::VecDeque::with_capacity(MAX_SENT),
            commits: std::collections::VecDeque::with_capacity(CADENCE_WINDOW),
            last_target: None,
            slack_run: 0,
            on_target_run: 0,
            probe: EarlyProbe::Ready,
            shift: 0,
            epoch: 0,
            off_grid: 0.0,
            delay: INITIAL_PRESENT_DELAY,
            delays: std::collections::VecDeque::with_capacity(DELAY_WINDOW),
            checked: 0,
            misses: 0,
            strikes: 0,
            failed: false,
            healthy_real_frames: 0,
            queue: QueueWatch::new(0.0),
        }
    }

    /// Set the display refresh interval in seconds. A changed display resets
    /// the grid and the latch estimate.
    pub fn set_refresh_interval(&mut self, period: f64) {
        if !(period.is_finite() && period > 0.001) {
            return;
        }
        if self
            .period
            .is_some_and(|current| (current - period).abs() <= current * 0.000_1)
        {
            return;
        }
        self.period = Some(period);
        self.queue = QueueWatch::new(period);
        self.latch = 2.0 * period;
        self.reference = None;
        self.off_grid = 0.0;
        self.delay = INITIAL_PRESENT_DELAY;
        self.delays.clear();
        self.checked = 0;
        self.misses = 0;
        self.strikes = 0;
        self.failed = false;
        self.reset_grid();
    }

    /// True once paced frames kept missing their targets on this display.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Test for persistent drift below 30 fps. A 24-interval window at
    /// 29 fps leaves 170 ms for queued images to reach the screen.
    fn below_interpolation_floor(&self) -> bool {
        const SAMPLES: usize = 25;
        const PAIRS: usize = SAMPLES * (SAMPLES - 1) / 2;
        let Some(start) = self.commits.len().checked_sub(SAMPLES) else {
            return false;
        };
        // Compare each pair's rate to 29.8 fps without dividing per pair.
        // Two changes of phase split steady delivery into three runs.
        // At most 8×8 + 8×9 + 8×9 = 208 spans cross their boundaries.
        // Leave some room for jitter within each run.
        let mut offsets = [0.0; SAMPLES];
        let mut slow = 0;
        for (i, &at) in self.commits.range(start..).enumerate() {
            let offset = at - i as f64 / 29.8;
            slow += offsets[..i].iter().filter(|&&x| x < offset).count();
            offsets[i] = offset;
        }
        slow * 4 > PAIRS * 3
    }

    /// Only the interpolator retries after overload. Require real images to
    /// reach the display promptly and the game to sustain its requested cap.
    pub fn retry_interpolation(&mut self, base: u16) {
        if !self.failed
            || self.healthy_real_frames < CADENCE_MIN_INTERVALS
            || self.off_grid > OFF_GRID_LIMIT
            || self.commits.len() <= CADENCE_MIN_INTERVALS
        {
            return;
        }
        let end = self.commits.len() - 1;
        // A transition from 60 to 24 fps can briefly average 40.
        let half = CADENCE_MIN_INTERVALS / 2;
        let steady = |i: usize| {
            let elapsed = self.commits[i] - self.commits[i - half];
            (0.94..=1.06).contains(&(elapsed * f64::from(base) / half as f64))
        };
        if !steady(end) || !steady(end - half) {
            return;
        }
        self.failed = false;
        self.strikes = 0;
        self.delays.clear();
        self.reset_grid();
    }

    /// Estimated commit-to-vblank lead in seconds, for presentation traces.
    #[must_use]
    pub fn latch_lead(&self) -> f64 {
        self.latch
    }

    /// Whether frames come steadily enough to pick each one up when it
    /// arrives instead of at the next poll, which costs half a refresh on
    /// average. Pacing can be off: the pickup doesn't depend on it.
    #[must_use]
    pub fn prefers_frame_wake(&self, now: f64, active: bool) -> bool {
        self.period.is_some() && steady(&self.commits, now, active)
    }

    /// Whether to keep back a frame that finished at `arrived_at` because it
    /// would only wait behind another, or a newer one may replace it. Call once
    /// for each frame. Show it after all once `held_long_enough`.
    pub fn skip(&mut self, arrived_at: f64, picked_up_on_arrival: bool) -> bool {
        let (Some(period), Some(_)) = (self.period, self.reference) else {
            return false;
        };
        if !picked_up_on_arrival {
            self.queue.restart();
            return false;
        }
        self.queue.skip(arrived_at, period)
    }

    /// Whether a frame held since `since` has waited long enough for a newer
    /// one. For a fast game, no newer one waiting is enough.
    #[must_use]
    pub fn held_long_enough(&self, since: f64, now: f64) -> bool {
        self.queue.fast || now - since >= HELD_REFRESHES * self.period.unwrap_or_default()
    }

    /// Whether the game is faster than the display. Its frames are picked up
    /// before the next can be sent, so that the newest goes. Slower games show
    /// every frame.
    #[must_use]
    pub fn takes_newest(&self) -> bool {
        self.queue.fast
    }

    /// Seconds to wait before sending a fast game's newest frame.
    #[must_use]
    pub fn wait(&self, now: f64) -> f64 {
        let last = self.queue.last_shown;
        let Some(period) = self
            .period
            .filter(|_| self.queue.fast && last > 0.0 && self.off_grid <= OFF_GRID_LIMIT)
        else {
            return 0.0;
        };
        // Each frame on its way takes a refresh.
        let refresh = last + (self.sent.len() + 1) as f64 * period;
        (refresh - self.queue.ahead * period - now).clamp(0.0, AHEAD_RANGE.1 * period)
    }

    /// Forget the grid, for example after the layer was hidden or resized.
    pub fn reset(&mut self) {
        self.commits.clear();
        self.queue.restart();
        self.reset_grid();
    }

    fn reset_grid(&mut self) {
        self.healthy_real_frames = 0;
        self.last_target = None;
        self.slack_run = 0;
        self.on_target_run = 0;
        self.probe = EarlyProbe::Ready;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Whole refreshes per content frame, or 0 when not measurable. Intervals
    /// over three times the median are hitches and do not count.
    fn cadence(&self, period: f64) -> i64 {
        if self.commits.len() <= CADENCE_MIN_INTERVALS {
            return 0;
        }
        // This runs on every commit, even when the guest is uncapped.
        let mut scratch = [0.0; CADENCE_WINDOW - 1];
        let intervals = &mut scratch[..self.commits.len() - 1];
        for (slot, (a, b)) in intervals
            .iter_mut()
            .zip(self.commits.iter().zip(self.commits.iter().skip(1)))
        {
            *slot = b - a;
        }
        intervals.sort_unstable_by(f64::total_cmp);
        let median = intervals[intervals.len() / 2];
        let kept = &intervals[..intervals.partition_point(|&dt| dt <= 3.0 * median)];
        if kept.len() < CADENCE_MIN_INTERVALS {
            return 0;
        }
        let mean = kept.iter().sum::<f64>() / kept.len() as f64;
        (mean / period + CADENCE_TOLERANCE).floor() as i64
    }

    fn vblank_at_or_after(reference: f64, period: f64, time: f64) -> i64 {
        ((time - reference) / period - 1e-6).ceil() as i64
    }

    fn vblank_time(reference: f64, period: f64, index: i64) -> f64 {
        reference + index as f64 * period
    }

    /// Plan a frame committed at `commit_at` (`CACurrentMediaTime`).
    pub fn plan(&mut self, commit_at: f64) -> PacedFrame {
        if let Some(period) = self.period
            && let Some(last) = self.commits.back()
            && commit_at - last >= CADENCE_GAP
        {
            // A new burst shouldn't inherit a stalled game's extra latency.
            // Keep the measured display delay and variable-refresh checks.
            self.reset();
            self.latch = self.latch.min(2.0 * period);
        }
        if self.commits.len() == CADENCE_WINDOW {
            self.commits.pop_front();
        }
        self.commits.push_back(commit_at);
        if self.sent.len() == MAX_SENT {
            self.sent.pop_front();
        }
        self.sent.push_back(commit_at);
        let (shift_at_commit, epoch, delay) = (self.shift, self.epoch, self.delay);
        let frame = |target| PacedFrame {
            commit_at,
            target,
            delay,
            shift_at_commit,
            epoch,
            arrived_at: commit_at,
        };
        let (Some(period), Some(reference)) = (self.period, self.reference) else {
            return frame(None);
        };
        let cadence = if self.failed || self.off_grid > OFF_GRID_LIMIT {
            0
        } else {
            self.cadence(period)
        };
        if cadence < 2 {
            // Refresh-rate or faster content: Core Animation's FIFO already
            // keeps one frame per refresh.
            self.last_target = None;
            self.slack_run = 0;
            return frame(None);
        }
        let earliest = Self::vblank_at_or_after(reference, period, commit_at + self.latch);
        let target = match self.last_target {
            None => earliest,
            Some(last) => {
                let next = last + cadence;
                let target = if earliest > next {
                    self.slack_run = 0;
                    earliest
                } else {
                    match next - earliest {
                        0 => {
                            self.slack_run = 0;
                            next
                        }
                        1 => {
                            let spare = Self::vblank_time(reference, period, earliest)
                                - commit_at
                                - self.latch;
                            self.slack_run = if spare >= pull_in_margin(period) {
                                self.slack_run + 1
                            } else {
                                0
                            };
                            if self.slack_run >= PULL_IN_FRAMES {
                                self.slack_run = 0;
                                earliest
                            } else {
                                next
                            }
                        }
                        // A backlog after a hitch: keep one refresh of slack.
                        _ => {
                            self.slack_run = 0;
                            earliest + 1
                        }
                    }
                };
                target.max(last + 1)
            }
        };
        self.last_target = Some(target);
        // A retry can fail under load at 60 fps and leave lighter scenes
        // waiting an extra refresh. Rearm the usual single retry only once
        // per downshift. Keep waiting for on-time presentations as before.
        if self.probe != EarlyProbe::Ready {
            let start = self.commits[self.commits.len() - 1 - CADENCE_MIN_INTERVALS];
            if commit_at - start < CADENCE_MIN_INTERVALS as f64 / 48.0 {
                self.probe = EarlyProbe::TriedAtHighRate;
            } else if self.probe == EarlyProbe::TriedAtHighRate
                && commit_at - start >= CADENCE_MIN_INTERVALS as f64 / 32.0
                && self.prefers_frame_wake(commit_at, false)
            {
                self.probe = EarlyProbe::Ready;
            }
        }
        frame(Some(target))
    }

    /// Report a frame's Metal presented time; zero means it was not shown.
    pub fn presented(&mut self, frame: &PacedFrame, presented_at: f64) {
        let Some(period) = self.period else {
            return;
        };
        self.sent.retain(|at| *at > frame.commit_at);
        // Old drawables can finish after the display or layer changed.
        // They must not set the phase or count as variable refresh.
        if frame.epoch != self.epoch {
            return;
        }
        if self.failed {
            let lag = presented_at - frame.commit_at;
            let timely = (0.0..=3.0 * period).contains(&lag);
            self.healthy_real_frames = if frame.target.is_none() && timely {
                self.healthy_real_frames.saturating_add(1)
            } else {
                0
            };
        }
        if !(presented_at.is_finite() && presented_at > 0.0) {
            return;
        }
        if frame.target.is_none() {
            self.queue
                .observe(presented_at, presented_at - frame.arrived_at, period);
            self.queue.shown(frame.commit_at, presented_at, period);
        }
        self.queue.last_shown = presented_at;
        let Some(reference) = self.reference else {
            self.reference = Some(presented_at);
            return;
        };
        // Index on the grid. Track slow drift; re-anchor on a jump. Variable
        // refresh keeps jumping, which turns pacing off.
        let shown = ((presented_at - reference) / period).round() as i64;
        let residual = presented_at - reference - shown as f64 * period;
        let jumped = residual.abs() > period / 10.0;
        self.off_grid = self.off_grid * OFF_GRID_DECAY + if jumped { 1.0 } else { 0.0 };
        self.reference = Some(if jumped {
            reference + residual
        } else {
            reference + residual / 8.0
        });
        let Some(target) = frame.target else {
            return;
        };
        // Learn the present delay first: a shorter one is proven by one
        // frame, a longer one by a full window.
        let observed = shown - (target - frame.delay);
        if self.delays.len() == DELAY_WINDOW {
            self.delays.pop_front();
        }
        self.delays.push_back(observed);
        let floor = self.delays.iter().copied().min().unwrap_or(observed);
        if observed < self.delay || (self.delays.len() == DELAY_WINDOW && floor > self.delay) {
            self.delay = floor.clamp(0, 3);
            self.delays.clear();
            self.reset_grid();
            return;
        }
        if self.delays.len() < DELAY_WINDOW || frame.delay != self.delay {
            return;
        }
        let missed = shown - target;
        let lead = reference + target as f64 * period - frame.commit_at;
        if lead >= self.latch + period {
            self.checked += 1;
            self.misses += u32::from(missed > 0);
            if self.checked == MISS_WINDOW {
                self.strikes = if self.misses > MISS_LIMIT {
                    self.strikes + 1
                } else {
                    0
                };
                self.failed = self.strikes >= MISS_STRIKES;
                self.checked = 0;
                self.misses = 0;
            }
        }
        if missed > 0 {
            // Each reduction tests a shorter lead. A miss soon afterwards
            // is evidence about that new estimate, just as at startup.
            let learning = self.on_target_run % LATCH_DECAY_FRAMES < CADENCE_WINDOW as u32;
            self.on_target_run = 0;
            // Rounding can add almost a full refresh. After a steady run,
            // treat an isolated large overrun as a stall.
            if lead < self.latch + period / 2.0 || (learning && lead < self.latch + period) {
                self.latch = (lead + LATCH_MARGIN).clamp(self.latch, 3.0 * period);
            }
            let already = self.shift - frame.shift_at_commit;
            let extra = missed - already;
            if extra > 0
                && let Some(last) = self.last_target.as_mut()
            {
                *last += extra;
                self.shift += extra;
            }
        } else {
            self.on_target_run = self.on_target_run.saturating_add(1);
            if self.on_target_run.is_multiple_of(LATCH_DECAY_FRAMES) {
                if self.try_earlier_latch(period) {
                    return;
                }
                self.latch = (self.latch - LATCH_DECAY).max(period);
                // Do not rearm on a persistently slow display.
                if self.latch <= 2.0 * period - pull_in_margin(period) {
                    self.probe = EarlyProbe::Ready;
                }
            }
        }
    }

    /// A backed-up interpolator can spend the same single attempt as
    /// normal recovery without waiting for 120 on-time presentations.
    /// Only future targets change. The current real frame keeps its slot.
    fn try_earlier_latch(&mut self, period: f64) -> bool {
        let normal = 2.0 * period;
        if self.probe != EarlyProbe::Ready || self.latch <= normal + pull_in_margin(period) {
            return false;
        }
        self.latch = (self.latch - 0.75 * period).max(normal);
        self.probe = EarlyProbe::Tried;
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn generation_does_not_drop_a_steady_game_just_below_its_cap() {
        for (cap, rate, expected) in [
            (60, 55, true),
            (60, 45, true),
            (60, 35, true),
            (60, 30, true),
            (60, 29, false),
            (40, 36, true),
            (40, 29, false),
            (30, 24, false),
        ] {
            let mut pacer = FramePacer::new();
            pacer.set_refresh_interval(P120);
            pacer.reference = Some(1.0);
            for i in 0..100 {
                let frame = pacer.plan(1.0 + f64::from(i) / f64::from(rate));
                if i > 32 {
                    assert_eq!(
                        frame.interpolation_slots(&mut pacer, cap, 0).is_some(),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn a_sixty_cap_can_follow_a_thirty_fps_scene_without_uneven_pairs() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.reference = Some(1.0);
        let mut time = 1.0;
        for rate in [60, 45, 35, 30, 60] {
            for i in 0..80 {
                time += 1.0 / f64::from(rate);
                let frame = pacer.plan(time);
                if i > 32 {
                    let (slots, _, step) = frame.interpolation_slots(&mut pacer, 60, 0).unwrap();
                    assert_eq!(slots, 2);
                    let expected = if rate >= 40 { P120 } else { 2.0 * P120 };
                    assert!((step - expected).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn jitter_at_forty_five_uses_the_measured_interval_under_a_sixty_cap() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.reference = Some(1.0);
        for i in 0..100 {
            let late = if i == 60 { 0.004 } else { 0.0 };
            let frame = pacer.plan(1.0 + f64::from(i) / 45.0 + late);
            if i > 32 {
                assert!(frame.interpolation_slots(&mut pacer, 60, 0).is_some());
            }
        }
    }

    #[test]
    fn a_late_notification_at_thirty_is_not_a_sustained_base_drop() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.reference = Some(1.0);
        for i in 0..120 {
            let jitter = if i % 11 == 0 { 0.014 } else { 0.0 };
            let frame = pacer.plan(1.0 + f64::from(i) / 30.0 + jitter);
            if i > 32 {
                assert!(frame.interpolation_slots(&mut pacer, 30, 0).is_some());
            }
        }
    }

    #[test]
    fn queued_groups_use_the_early_probe_once_and_keep_the_real_target() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P60);
        pacer.reference = Some(1.0);
        pacer.delay = 0;
        for i in 0..60 {
            pacer.plan(1.0 + f64::from(i) / 30.0);
        }
        pacer.latch = 3.0 * P60;
        // A prior overrun can move the grid ahead of the next free slot.
        // Another midpoint here would put the real image five ticks out.
        let at = 3.0 + 0.002;
        pacer.last_target = Some(123);
        let frame = pacer.plan(at);
        let real = frame.present_at(&pacer).unwrap();
        assert!(real - at > 4.0 * P60);
        assert!(
            frame
                .interpolation_slots(&mut pacer, 30, 3_001_000)
                .is_none()
        );
        assert_eq!(frame.present_at(&pacer), Some(real));
        assert_eq!(pacer.probe, EarlyProbe::Tried);
        assert!((pacer.latch - 2.25 * P60).abs() < 1e-8);
        // On a genuinely slow display do not keep probing every frame.
        pacer.latch = 3.0 * P60;
        let next = pacer.plan(at + 2.0 * P60);
        assert!(
            next.interpolation_slots(&mut pacer, 30, 2_990_000)
                .is_none()
        );
        assert!((pacer.latch - 3.0 * P60).abs() < 1e-8);
    }

    #[test]
    fn a_full_queue_can_look_steady_but_must_drain_before_generating() {
        for (base, period) in [(30_u16, P60), (30, P120), (40, P120)] {
            let mut pacer = FramePacer::new();
            pacer.set_refresh_interval(period);
            pacer.reference = Some(1.0);
            for i in 0_u32..120 {
                let at = 1.0 + f64::from(i) / f64::from(base);
                let frame = pacer.plan(at);
                if i < 33 {
                    continue;
                }
                // The first KSl frames on the Air arrived 67–84 ms
                // behind the VM. The same game then caught up to 1 ms.
                let queued = i < 70;
                let delay_us = if queued { 67_000 } else { 1_000 };
                let flush_us = 1_000_000 + u64::from(i) * 1_000_000 / u64::from(base) - delay_us;
                assert_eq!(
                    frame
                        .interpolation_slots(&mut pacer, base, flush_us)
                        .is_some(),
                    !queued
                );
                assert!(frame.present_at(&pacer).is_some());
            }
        }
    }

    #[test]
    fn falling_back_on_a_pull_in_never_overwrites_the_last_real_frame() {
        for (base, period) in [(30, P60), (40, P120)] {
            let mut pacer = FramePacer::new();
            pacer.set_refresh_interval(period);
            pacer.reference = Some(1.0);
            for i in 0..60 {
                pacer.plan(1.0 + f64::from(i) / f64::from(base));
            }
            let frame = pacer.plan(1.0 + 60.0 / f64::from(base));
            let first = frame.present_at(&pacer).unwrap();
            // Even with no slot for generation, keep consecutive real
            // images distinct. A tiny phase correction must not matter.
            assert!(
                frame
                    .interpolation_slots(&mut pacer, base, 1_000_000)
                    .is_none()
            );
            for last in [first, first - 0.000_01, first + 0.000_01] {
                let at = frame.real_after_group(&pacer, last).unwrap();
                assert!((at - first - period).abs() < 1e-9);
            }
            assert!(frame.real_after_group(&pacer, first - period).is_none());
            assert!(
                frame
                    .real_after_group(&pacer, first + period / 2.0)
                    .is_none()
            );
            assert!(
                frame
                    .real_after_group(&pacer, first + 3.0 * period)
                    .is_none()
            );
            pacer.reset();
            assert!(frame.real_after_group(&pacer, first).is_none());
        }
    }

    #[test]
    fn a_pacer_correction_must_leave_the_previous_real_image_a_tick() {
        let pair = (0.0, 2.0 * P120);
        assert!(PacedFrame::interpolation_group(30, pair, 3.0 * P120, P60, 2).is_some());
        assert_eq!(
            PacedFrame::interpolation_group(30, pair, 2.0 * P120, P60, 2),
            Some((1, 4.0 * P120))
        );
        assert!(PacedFrame::interpolation_group(60, pair, 2.0 * P120, P120, 2).is_none());
    }

    #[test]
    fn thirty_fps_pull_in_shows_both_real_images_on_different_refreshes() {
        let prior = (0.0, P60);
        let grid = P60 + 0.000_01;
        let (count, at) = PacedFrame::interpolation_group(30, prior, grid, P60, 2).unwrap();
        assert_eq!(count, 1);
        assert!((at - prior.1 - P60).abs() < 0.000_02);
        let next = grid + 2.0 * P60;
        assert_eq!(
            PacedFrame::interpolation_group(30, (grid, at), next, P60, 2),
            Some((2, next))
        );
        // No generated image was shown for the previous group.
        assert!(PacedFrame::interpolation_group(30, (0.0, 0.0), grid, P60, 2).is_none());
        assert!(PacedFrame::interpolation_group(30, prior, 0.0, P60, 2).is_none());
    }

    #[test]
    fn forty_fps_pull_in_uses_the_remaining_ticks_then_restores_thirds() {
        let prev = (0.0, 2.0 * P120);
        let grid = prev.1 + 0.000_01;
        let (count, first) = PacedFrame::interpolation_group(40, prev, grid, P120, 3).unwrap();
        assert_eq!(count, 2);
        assert!((first - prev.1 - P120).abs() < 0.000_02);
        let real = first + P120;
        let next = grid + 3.0 * P120;
        assert!((next - real - P120).abs() < 1e-9);
        assert_eq!(
            PacedFrame::interpolation_group(40, (grid, real), next, P120, 3),
            Some((3, next))
        );
        assert!(PacedFrame::interpolation_group(40, prev, P120, P120, 3).is_none());
        assert!(PacedFrame::interpolation_group(40, prev, 5.0 * P120, P120, 3).is_none());
    }

    #[test]
    fn forty_fps_recovers_after_a_compressed_pair_but_rejects_a_faster_stream() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.reference = Some(1.0);
        for i in 0..=90 {
            let delay = if (40..56).contains(&i) {
                2.0 * P120
            } else {
                0.0
            };
            let frame = pacer.plan(1.0 + f64::from(i) / 40.0 + delay);
            if i >= 32 {
                assert_eq!(
                    frame.interpolation_slots(&mut pacer, 40, 0).is_some(),
                    !matches!(i, 40 | 56),
                    "frame {i}"
                );
            }
        }
        for i in 1..=40 {
            let frame = pacer.plan(3.25 + f64::from(i) / 45.0);
            if i >= 6 {
                assert!(frame.interpolation_slots(&mut pacer, 40, 0).is_none());
            }
        }
    }

    #[test]
    fn delayed_commits_at_thirty_differ_from_a_sustained_slowdown() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.reference = Some(1.0);
        for i in 0..=90 {
            // A shift longer than eight frames used to fool every window.
            let delay = if (40..56).contains(&i) { 0.007 } else { 0.0 };
            let frame = pacer.plan(1.0 + f64::from(i) / 30.0 + delay);
            if i > 32 {
                assert!(frame.interpolation_slots(&mut pacer, 30, 0).is_some());
            }
        }
        for i in 1..=29 {
            let frame = pacer.plan(4.0 + f64::from(i) / 29.75);
            if i == 29 {
                assert!(frame.interpolation_slots(&mut pacer, 30, 0).is_none());
            }
        }
    }

    #[test]
    fn repeated_phase_shifts_at_thirty_do_not_toggle_generation() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P60);
        pacer.reference = Some(1.0);
        for i in 0..180 {
            // The Air sometimes delivers two consecutive frames a few
            // milliseconds later before returning to the same grid.
            let jitter = if i % 11 >= 9 { 0.004 } else { 0.0 };
            let frame = pacer.plan(1.0 + f64::from(i) / 30.0 + jitter);
            if i > 32 {
                assert!(
                    frame.interpolation_slots(&mut pacer, 30, 0).is_some(),
                    "frame {i}"
                );
            }
        }
    }

    #[test]
    fn uneven_bursts_of_late_frames_do_not_look_like_a_slower_game() {
        for (rate, generate) in [(30.0, true), (29.0, false)] {
            let mut pacer = FramePacer::new();
            pacer.set_refresh_interval(P60);
            pacer.reference = Some(1.0);
            for i in 0..150 {
                // A 30 fps DX11 game on the Air arrived in clusters a
                // fraction of a refresh late, then returned to the grid.
                let delay = match i % 25 {
                    5 | 6 | 11..=13 => 0.006,
                    21..=24 => 0.008,
                    _ => 0.0,
                };
                let frame = pacer.plan(1.0 + f64::from(i) / rate + delay);
                if i >= 24 {
                    assert_eq!(
                        frame.interpolation_slots(&mut pacer, 30, 0).is_some(),
                        generate,
                        "frame {i} at {rate}"
                    );
                }
            }
        }
    }

    #[test]
    fn two_changes_in_delivery_phase_are_not_a_sustained_slowdown() {
        for (fps, generate) in [(30.0, true), (29.0, false)] {
            let mut pacer = FramePacer::new();
            pacer.set_refresh_interval(P60);
            pacer.reference = Some(1.0);
            for i in 0..96 {
                // A steady stream can move to a later phase in two
                // steps and then return to its original grid.
                let delay = match i {
                    40..=47 => 0.006,
                    48..=55 => 0.012,
                    _ => 0.0,
                };
                let frame = pacer.plan(1.0 + f64::from(i) / fps + delay);
                if i >= 24 {
                    assert_eq!(
                        frame.interpolation_slots(&mut pacer, 30, 0).is_some(),
                        generate,
                        "frame {i} at {fps}"
                    );
                }
            }
        }
    }

    #[test]
    fn sustained_twenty_nine_does_not_restart_on_a_delayed_drawable() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.reference = Some(1.0);
        for i in 0..=80 {
            pacer.plan(1.0 + f64::from(i) / 40.0);
        }
        for i in 1..=220 {
            // Leave enough time for the first slot to reach the screen
            // within a second, including a queue of several refreshes.
            let delay = if i % 17 == 0 { 0.014 } else { 0.0 };
            let frame = pacer.plan(3.0 + f64::from(i) / 29.0 + delay);
            if i >= 25 {
                assert!(
                    frame.interpolation_slots(&mut pacer, 40, 0).is_none(),
                    "frame {i}"
                );
            }
        }
    }

    #[test]
    fn interpolation_stops_under_thirty_and_resumes_within_a_second() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.reference = Some(1.0);
        let mut time = 1.0;
        for rate in [30, 29, 30, 24, 30, 15, 30] {
            let mut last = None;
            for _ in 0..rate - 1 {
                time += 1.0 / f64::from(rate);
                last = pacer.plan(time).interpolation_slots(&mut pacer, 30, 0);
            }
            assert_eq!(last.is_some(), rate == 30);
        }
    }

    #[test]
    fn interpolation_needs_a_divisor_and_recovers_after_a_gap() {
        for (base, hz, count) in [
            (60, 120, 2),
            (40, 120, 3),
            (30, 120, 2),
            (30, 60, 2),
            (40, 60, 0),
            (60, 60, 0),
            (30, 100, 0),
        ] {
            let mut pacer = super::FramePacer::new();
            pacer.set_refresh_interval(1.0 / f64::from(hz));
            pacer.reference = Some(1.0);
            let mut time = 1.0;
            for i in 0..80 {
                time += 1.0 / f64::from(base);
                if i == 40 {
                    time += 0.1;
                }
                let frame = pacer.plan(time);
                let plan = frame.interpolation_slots(&mut pacer, base, 0);
                if i == 40 || i < 16 || count == 0 {
                    assert!(plan.is_none());
                } else if i == 39 || i == 79 {
                    let (slots, _, step) = plan.unwrap();
                    assert_eq!(slots, count);
                    assert!((step * f64::from(slots * u32::from(base)) - 1.0).abs() < 1e-6);
                }
            }
        }
    }
    use super::*;

    const P120: f64 = 1.0 / 120.0;
    const P60: f64 = 1.0 / 60.0;

    #[test]
    fn steady_motion_is_picked_up_on_arrival_at_any_rate() {
        for display in [P120, P60, 1.0 / 59.94, 1.0 / 75.0, 1.0 / 144.0] {
            for (fps, expected) in [
                (15.0, false),
                (24.0, true),
                (30.0, true),
                (45.0, true),
                (60.0, true),
                (90.0, true),
                (120.0, true),
            ] {
                let mut pacer = FramePacer::new();
                pacer.set_refresh_interval(display);
                pacer.reference = Some(0.0);
                for i in 0..=32 {
                    let t = f64::from(i) / fps;
                    pacer.plan(t);
                    assert_eq!(pacer.prefers_frame_wake(t, false), expected && i >= 16);
                }
                let t = 32.0 / fps;
                assert!(!pacer.prefers_frame_wake(t + 0.110, true));
                // Neither changes when a frame arrives.
                pacer.failed = true;
                pacer.off_grid = OFF_GRID_LIMIT + 1.0;
                assert_eq!(pacer.prefers_frame_wake(t, false), expected);
                pacer.reset();
                assert!(!pacer.prefers_frame_wake(t, true));
            }
        }
    }

    #[test]
    fn popped_out_windows_follow_steady_frames_and_stop_after_them() {
        let mut rhythm = FrameRhythm::default();
        for i in 0..40 {
            let t = f64::from(i) / 60.0;
            rhythm.arrived(t);
            assert_eq!(rhythm.follow(t), i >= 16);
        }
        assert!(rhythm.follow(39.0 / 60.0 + 0.09));
        assert!(!rhythm.follow(39.0 / 60.0 + 0.11));
    }

    #[test]
    fn a_change_of_rate_or_pause_does_not_start_forty_fps_wakes() {
        for (first, second, pause) in [(30, 60, 0), (60, 30, 0), (60, 60, 8)] {
            let mut pacer = FramePacer::new();
            pacer.set_refresh_interval(P120);
            let mut t = 0.0;
            for i in 0..=32 {
                if i > 0 {
                    t += 1.0 / f64::from(if i <= 24 { first } else { second });
                }
                if i == 25 {
                    t += f64::from(pause) * P60;
                }
                let frame = pacer.plan(t);
                pacer.presented(&frame, t + 2.0 * P120);
            }
            assert!(pacer.last_target.is_some());
            assert!(!pacer.prefers_frame_wake(t, false));
        }
    }

    #[test]
    fn a_pause_in_fast_motion_does_not_look_like_thirty_fps() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.probe = EarlyProbe::Tried;
        for i in 0..64 {
            let t = f64::from(i) * P60 + if i < 32 { 0.0 } else { 16.0 * P60 };
            let frame = pacer.plan(t);
            pacer.presented(&frame, t + 2.0 * P120);
            if (32..48).contains(&i) {
                assert!(!pacer.prefers_frame_wake(t, false));
            }
        }
        assert_eq!(pacer.probe, EarlyProbe::TriedAtHighRate);
    }

    #[test]
    fn one_late_frame_and_catch_up_do_not_restart_the_timer() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        for i in 0..=32 {
            let t = f64::from(i) / 30.0;
            let frame = pacer.plan(t);
            pacer.presented(&frame, t + 2.0 * P120);
        }
        let t = 32.0 / 30.0;
        for ms in [91, 96, 102, 134] {
            let now = t + f64::from(ms) / 1000.0;
            pacer.plan(now);
            assert!(pacer.prefers_frame_wake(now, true));
        }
        pacer.reset();
        assert!(!pacer.prefers_frame_wake(t + 0.134, true));
    }

    /// Core Animation model: shown at the first vblank at or after both the
    /// requested time and the commit plus the true latch lead, after the
    /// previous frame.
    struct Display {
        period: f64,
        latch: f64,
        previous: Option<i64>,
    }

    /// `presentDrawable:atTime:` shows this many refreshes after the
    /// requested vblank.
    const CA_DELAY: i64 = 1;

    impl Display {
        fn show(&mut self, commit: f64, at: Option<f64>) -> f64 {
            self.show_with_delay(commit, at, CA_DELAY)
        }

        fn show_with_delay(&mut self, commit: f64, at: Option<f64>, delay: i64) -> f64 {
            let feasible = ((commit + self.latch) / self.period - 1e-9).ceil() as i64;
            let requested = at.map_or(i64::MIN, |at| {
                (at / self.period - 1e-9).ceil() as i64 + delay
            });
            let mut index = feasible.max(requested);
            if let Some(previous) = self.previous {
                index = index.max(previous + 1);
            }
            self.previous = Some(index);
            index as f64 * self.period
        }
    }

    struct Run {
        intervals: Vec<i64>,
        holds: Vec<f64>,
        paced: usize,
    }

    /// Feed commits through the pacer and display; feedback is delivered
    /// once a frame's presented time has passed.
    fn run(period: f64, latch: f64, commits: &[f64]) -> Run {
        run_with(period, latch, commits, |_| CA_DELAY).0
    }

    /// As `run`, with Core Animation's delay chosen per frame.
    fn run_with(
        period: f64,
        latch: f64,
        commits: &[f64],
        delay: impl Fn(usize) -> i64,
    ) -> (Run, FramePacer) {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(period);
        let mut display = Display {
            period,
            latch,
            previous: None,
        };
        let mut unpaced = Display {
            period,
            latch,
            previous: None,
        };
        let mut pending: Vec<(f64, PacedFrame)> = Vec::new();
        let mut shown = Vec::new();
        let mut holds = Vec::new();
        let mut paced_frames = 0;
        for (index, &commit) in commits.iter().enumerate() {
            pending.sort_by(|a, b| a.0.total_cmp(&b.0));
            while pending.first().is_some_and(|(at, _)| *at <= commit) {
                let (at, frame) = pending.remove(0);
                pacer.presented(&frame, at);
            }
            let frame = pacer.plan(commit);
            let at = frame.present_at(&pacer);
            paced_frames += usize::from(at.is_some());
            let time = display.show_with_delay(commit, at, delay(index));
            holds.push(time - unpaced.show(commit, None));
            shown.push(time);
            pending.push((time, frame));
        }
        let intervals = shown
            .windows(2)
            .map(|pair| ((pair[1] - pair[0]) / period).round() as i64)
            .collect();
        (
            Run {
                intervals,
                holds,
                paced: paced_frames,
            },
            pacer,
        )
    }

    /// Deterministic jitter in [-amplitude, amplitude].
    fn jitter(index: usize, amplitude: f64) -> f64 {
        let x = (index as u64)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((x >> 11) as f64 / (1_u64 << 53) as f64 * 2.0 - 1.0) * amplitude
    }

    fn capped(count: usize, interval: f64, phase: f64, amplitude: f64) -> Vec<f64> {
        (0..count)
            .map(|i| 10.0 + phase + i as f64 * interval + jitter(i, amplitude))
            .collect()
    }

    #[test]
    fn edge_phase_at_60_on_120_keeps_two_refresh_intervals() {
        // Commits straddle the latch edge by +-0.4 ms; presenting as soon as
        // possible gave 15% 1-refresh intervals here.
        let latch = 2.0 * P120 - 0.000_3;
        let commits = capped(3600, P60, 0.000_3, 0.000_4);
        let unpaced_short = {
            let mut display = Display {
                period: P120,
                latch,
                previous: None,
            };
            let shown: Vec<f64> = commits.iter().map(|c| display.show(*c, None)).collect();
            shown
                .windows(2)
                .filter(|pair| pair[1] - pair[0] < 1.5 * P120)
                .count()
        };
        assert!(
            unpaced_short > 500,
            "model reproduces the judder: {unpaced_short}"
        );
        let run = run(P120, latch, &commits);
        let settled = &run.intervals[100..];
        let off = settled.iter().filter(|interval| **interval != 2).count();
        assert!(off <= settled.len() / 100, "{off} irregular intervals");
        assert!(run.holds.iter().all(|hold| *hold <= P120 + 1e-9));
    }

    #[test]
    fn any_phase_holds_at_most_one_refresh_and_stays_regular() {
        let latch = 2.0 * P120 - 0.000_3;
        for step in 0_u8..32 {
            let phase = f64::from(step) * P60 / 32.0;
            let run = run(P120, latch, &capped(1200, P60, phase, 0.000_8));
            let settled = &run.intervals[100..];
            let off = settled.iter().filter(|interval| **interval != 2).count();
            assert!(off <= settled.len() / 50, "phase {phase}: {off} irregular");
            let hold = run.holds[100..].iter().copied().fold(0.0, f64::max);
            assert!(hold <= P120 + 1e-9, "phase {phase}: hold {hold}");
        }
    }

    #[test]
    fn uncapped_and_refresh_rate_content_is_not_paced() {
        let latch = 2.0 * P120;
        assert_eq!(
            run(P120, latch, &capped(600, 1.0 / 200.0, 0.0, 0.0002)).paced,
            0
        );
        assert_eq!(run(P120, latch, &capped(600, P120, 0.0, 0.0002)).paced, 0);
        assert_eq!(
            run(P120, latch, &capped(600, 1.0 / 90.0, 0.0, 0.0002)).paced,
            0
        );
        // 60 fps on a 60 Hz display: one frame per refresh, unchanged.
        let run60 = run(P60, P60, &capped(600, P60, 0.004, 0.0005));
        assert_eq!(run60.paced, 0);
        assert!(run60.intervals[50..].iter().all(|interval| *interval == 1));
    }

    #[test]
    fn non_integer_cadence_is_not_slowed() {
        // 45 fps on 120 Hz needs a mix of 2- and 3-refresh intervals.
        let commits = capped(900, 1.0 / 45.0, 0.002, 0.0005);
        let run = run(P120, 2.0 * P120, &commits);
        assert!(run.paced > 800);
        let shown: i64 = run.intervals[100..].iter().sum();
        let expected = ((commits[commits.len() - 1] - commits[101]) / P120).round() as i64;
        assert!((shown - expected).abs() <= 3, "{shown} vs {expected}");
        assert!(run.holds[100..].iter().all(|hold| *hold <= P120 + 1e-9));
        assert!(run.intervals[100..].iter().all(|interval| *interval >= 2));
    }

    #[test]
    fn hitch_backlog_drains_and_cadence_ignores_it() {
        let mut commits = capped(1200, P60, 0.003, 0.0004);
        // One frame 60 ms late, the next four delivered right behind it.
        for (offset, commit) in commits[600..605].iter_mut().enumerate() {
            *commit = 10.003 + 604.0 * P60 + offset as f64 * 0.001;
        }
        let run = run(P120, 2.0 * P120, &commits);
        assert!(run.paced > 1100);
        let hold = run.holds[640..].iter().copied().fold(0.0, f64::max);
        assert!(hold <= P120 + 1e-9, "latency recovered: hold {hold}");
        let after = &run.intervals[640..];
        assert!(after.iter().all(|interval| *interval == 2));
    }

    #[test]
    fn slack_pulls_in_after_a_long_run() {
        // A one-refresh late burst moves the grid; clean frames afterwards
        // eventually move it back so latency does not stay one refresh high.
        let mut commits = capped(1200, P60, 0.004, 0.0002);
        commits[300] += P120 + 0.001;
        let run = run(P120, 2.0 * P120, &commits);
        let late_holds = run.holds[300 + PULL_IN_FRAMES as usize + 20..]
            .iter()
            .filter(|hold| **hold > 1e-9)
            .count();
        assert_eq!(late_holds, 0);
    }

    #[test]
    fn frequent_hitches_do_not_hold_the_grid_late() {
        // A frame 9 ms late every 20 frames; the rest have 2.5 ms to spare.
        let mut commits = capped(2400, P60, 0.0025, 0.0003);
        for commit in commits.iter_mut().skip(300).step_by(20) {
            *commit += 0.009;
        }
        let run = run(P120, 2.0 * P120 - 0.000_4, &commits);
        let held = run.holds[300..].iter().filter(|hold| **hold > 1e-9).count();
        assert!(held < (2400 - 300) / 4, "{held} frames held");
    }

    #[test]
    fn edge_commits_stay_on_the_later_grid() {
        // Commits within half a millisecond of the latch edge.
        let latch = 2.0 * P120;
        let commits = capped(2400, P60, latch - 2.0 * P120 + 0.000_1, 0.000_4);
        let run = run(P120, latch, &commits);
        let settled = &run.intervals[300..];
        let off = settled.iter().filter(|interval| **interval != 2).count();
        assert!(off <= settled.len() / 100, "{off} irregular");
    }

    #[test]
    fn recovers_after_a_slow_scene_at_thirty_fps() {
        // At this phase an estimate of 2.4 refreshes misses the earlier
        // target despite over 2 ms of spare time on the recovered display.
        check_recovery(2.4, 0.0059);
        check_recovery(3.0, 0.003);
    }

    fn check_recovery(lead: f64, phase: f64) {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.latch = lead * P120;
        let mut display = Display {
            period: P120,
            latch: 2.0 * P120,
            previous: None,
        };
        let commits = capped(240, 4.0 * P120, phase, 0.0002);
        for (index, now) in commits.into_iter().enumerate() {
            let frame = pacer.plan(now);
            let target = frame.present_at(&pacer);
            let shown = display.show(now, target);
            pacer.presented(&frame, shown);
            if index >= 180 {
                assert!(target.is_some());
                assert!(shown - now < 3.0 * P120);
            }
        }
    }

    #[test]
    fn slower_scene_retries_even_if_the_fast_scene_already_tried() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        let mut display = Display {
            period: P120,
            latch: 2.0 * P120,
            previous: None,
        };
        for now in capped(90, P60, 0.003, 0.0002) {
            let frame = pacer.plan(now);
            pacer.presented(&frame, display.show(now, frame.present_at(&pacer)));
        }
        // A retry under load already missed. No idle gap on the way back.
        pacer.latch = 3.0 * P120;
        pacer.probe = EarlyProbe::Tried;
        let slower = capped(240, 4.0 * P120, 0.003, 0.0002);
        for (i, now) in slower.into_iter().enumerate() {
            let now = now + 90.0 * P60;
            let frame = pacer.plan(now);
            let target = frame.present_at(&pacer);
            let shown = display.show(now, target);
            pacer.presented(&frame, shown);
            if i >= 180 {
                assert!(target.is_some());
                assert!(shown - now < 3.0 * P120);
            }
        }
    }

    #[test]
    fn callbacks_from_previous_display_cannot_seed_the_new_grid() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        let old = pacer.plan(1.0);
        let later = pacer.plan(1.0 + P120);
        pacer.set_refresh_interval(P60);
        pacer.presented(&old, 1.0 + 3.0 * P120);
        assert_eq!(pacer.reference, None);
        let new = pacer.plan(1.1);
        let shown = 1.1 + 2.0 * P60;
        pacer.presented(&new, shown);
        pacer.presented(&later, 1.0 + 5.0 * P120);
        assert_eq!(pacer.reference, Some(shown));
        assert!(pacer.off_grid.abs() < f64::EPSILON);
    }

    #[test]
    fn idle_gap_forgets_stall_but_keeps_display_characteristics() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        pacer.plan(1.0);
        pacer.latch = 3.0 * P120;
        pacer.probe = EarlyProbe::Tried;
        pacer.delay = 2;
        pacer.off_grid = 5.0;
        pacer.plan(1.1);
        assert_eq!(pacer.probe, EarlyProbe::Tried);
        pacer.plan(2.0);
        assert_eq!(pacer.probe, EarlyProbe::Ready);
        assert_eq!(pacer.commits.len(), 1);
        assert!((pacer.latch - 2.0 * P120).abs() < 1e-9);
        assert_eq!(pacer.delay, 2);
        assert!(pacer.off_grid > OFF_GRID_LIMIT);
    }

    #[test]
    fn persistent_long_latches_do_not_trigger_repeated_early_retries() {
        for cadence in [2, 4] {
            for lead in [2.2, 2.24, 2.35, 2.55, 2.85, 2.96] {
                for phase in 0..32 {
                    let commits: Vec<_> = (0..3600)
                        .map(|i| {
                            let jitter = (f64::from(i * 137 % 337) / 336.0 - 0.5) * 0.0012;
                            (f64::from(i * cadence) + f64::from(phase) / 32.0) * P120 + jitter
                        })
                        .collect();
                    let (result, pacer) = run_with(P120, lead * P120, &commits, |_| CA_DELAY);
                    assert!(!pacer.failed());
                    let late = result.intervals[599..]
                        .iter()
                        .filter(|gap| **gap > i64::from(cadence))
                        .count();
                    assert!(
                        late < 15,
                        "cadence {cadence}, lead {lead}, phase {phase}: {late}"
                    );
                }
            }
        }
    }

    #[test]
    fn latch_estimate_learns_from_misses() {
        // True lead is 2.6 ms longer than the initial estimate.
        let latch = 2.0 * P120 + 0.002_6;
        let run = run(P120, latch, &capped(2400, P60, 0.001, 0.0008));
        let settled = &run.intervals[300..];
        let off = settled.iter().filter(|interval| **interval != 2).count();
        assert!(off <= settled.len() / 100, "{off} irregular");
    }

    #[test]
    fn variable_refresh_turns_pacing_off() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        let mut time = 10.0;
        let mut late_paced = 0;
        for index in 0..200 {
            let frame = pacer.plan(time);
            late_paced += usize::from(frame.present_at(&pacer).is_some() && index >= 100);
            // Presented 17.1 ms apart: not a whole number of 120 Hz refreshes.
            pacer.presented(&frame, time + 0.020);
            time += 0.017_1;
        }
        assert_eq!(late_paced, 0);
    }

    #[test]
    fn present_delay_is_learned() {
        let latch = 2.0 * P120 - 0.000_3;
        let commits = capped(1800, P60, 0.000_3, 0.000_4);
        for delay in [0, 2] {
            let (run, pacer) = run_with(P120, latch, &commits, |_| delay);
            assert_eq!(pacer.delay, delay);
            assert!(!pacer.failed());
            let settled = &run.intervals[300..];
            let off = settled.iter().filter(|interval| **interval != 2).count();
            assert!(off <= settled.len() / 100, "delay {delay}: {off} irregular");
        }
    }

    #[test]
    fn unreliable_presents_turn_pacing_off() {
        let commits = capped(1200, P60, 0.004, 0.0002);
        let (run, pacer) = run_with(P120, 2.0 * P120, &commits, |index| {
            [1, 2, 3, 1, 2][index % 5]
        });
        assert!(pacer.failed());
        assert!(run.paced < 600);
    }

    #[test]
    fn interpolation_retries_only_after_fresh_real_frames_at_the_cap() {
        let commits = capped(1200, P60, 0.004, 0.0002);
        let (_, mut pacer) = run_with(P120, 2.0 * P120, &commits, |index| {
            [1, 2, 3, 1, 2][index % 5]
        });
        assert!(pacer.failed());
        let mut now = commits[1199];
        for (ticks, delay) in [(5, 2), (3, 5)] {
            for _ in 0..40 {
                now += f64::from(ticks) * P120;
                let frame = pacer.plan(now);
                pacer.presented(&frame, now + f64::from(delay) * P120);
                pacer.retry_interpolation(40);
                assert!(pacer.failed());
            }
        }
        for i in 0..=CADENCE_MIN_INTERVALS {
            now += 3.0 * P120;
            let frame = pacer.plan(now);
            pacer.presented(&frame, if i == 0 { 0.0 } else { now + 2.0 * P120 });
            pacer.retry_interpolation(40);
            assert_eq!(pacer.failed(), i < CADENCE_MIN_INTERVALS);
        }
        let next = pacer.plan(now + 3.0 * P120);
        assert!(next.interpolation_slots(&mut pacer, 40, 0).is_some());
    }

    #[test]
    fn game_stutter_does_not_turn_pacing_off() {
        // Five seconds of a stuttering guest: every other frame 9 ms late.
        let mut commits = capped(1800, P60, 0.004, 0.0003);
        for (index, commit) in commits.iter_mut().enumerate().skip(600).take(300) {
            if index % 2 == 0 {
                *commit += 0.009;
            }
        }
        let (run, pacer) = run_with(P120, 2.0 * P120, &commits, |_| CA_DELAY);
        assert!(!pacer.failed());
        assert!(run.paced > 1700);
    }

    #[test]
    fn switch_defaults_on() {
        assert!(enabled(None));
        assert!(enabled(Some("1")));
        assert!(!enabled(Some("0")));
        assert!(!enabled(Some("off")));
    }

    #[test]
    fn display_change_resets_the_grid() {
        let mut pacer = FramePacer::new();
        pacer.set_refresh_interval(P120);
        let mut time = 10.0;
        for _ in 0..40 {
            let frame = pacer.plan(time);
            pacer.presented(&frame, (time / P120).ceil() * P120 + 2.0 * P120);
            time += P60;
        }
        let frame = pacer.plan(time);
        assert!(frame.present_at(&pacer).is_some());
        pacer.set_refresh_interval(P60);
        assert!(frame.present_at(&pacer).is_none());
        assert!(pacer.plan(time + P60).present_at(&pacer).is_none());
    }
}
