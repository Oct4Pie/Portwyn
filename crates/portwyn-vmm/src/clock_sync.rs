//! When to send the guest the Mac's time.
//!
//! The guest sets its clock once at boot (`portwyn.host_epoch`). Its counter
//! stops while the Mac sleeps, so it falls behind by every sleep. `Instant`
//! also stops during sleep, so a jump between wall time and `Instant` means
//! the Mac slept or its clock was changed: resync then, and every few
//! minutes as a backstop.

use std::time::{Duration, Instant, SystemTime};

/// Wall time moving this much against `Instant` counts as a jump.
const JUMP: Duration = Duration::from_secs(2);
/// Resync even without a jump this often.
const PERIOD: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Default)]
pub(crate) struct ClockSync {
    /// Wall-clock milliseconds minus `Instant` milliseconds since `base`.
    offset_ms: Option<i128>,
    base: Option<Instant>,
    last_sent: Option<Instant>,
}

impl ClockSync {
    /// The Mac's Unix time in milliseconds when the guest should be told it.
    pub(crate) fn due(&mut self, wall: SystemTime, now: Instant) -> Option<u64> {
        let unix_ms = wall
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()
            .and_then(|since| u64::try_from(since.as_millis()).ok())?;
        let base = *self.base.get_or_insert(now);
        let elapsed = i128::try_from(now.saturating_duration_since(base).as_millis()).ok()?;
        let offset = i128::from(unix_ms) - elapsed;
        let jumped = self
            .offset_ms
            .replace(offset)
            .is_some_and(|previous| (offset - previous).unsigned_abs() > JUMP.as_millis());
        let stale = self
            .last_sent
            .is_none_or(|sent| now.saturating_duration_since(sent) >= PERIOD);
        (jumped || stale).then(|| {
            self.last_sent = Some(now);
            unix_ms
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncs_at_start_after_a_jump_and_periodically() {
        let mut sync = ClockSync::default();
        let start = Instant::now();
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_400_000);
        assert_eq!(sync.due(wall, start), Some(1_765_400_000_000));
        // Time passing normally is quiet.
        let second = Duration::from_secs(1);
        assert_eq!(sync.due(wall + second, start + second), None);
        let minute = Duration::from_secs(60);
        assert_eq!(sync.due(wall + minute, start + minute), None);
        // The Mac slept an hour: wall time moved, Instant didn't.
        let slept = wall + minute + Duration::from_secs(3600);
        assert!(sync.due(slept, start + minute).is_some());
        assert_eq!(sync.due(slept + second, start + minute + second), None);
        // Small wall-clock slews stay quiet; the period still resyncs.
        let later = start + minute + PERIOD;
        let slewed = slept + PERIOD + Duration::from_millis(1500);
        assert!(sync.due(slewed, later).is_some());
        // Someone set the Mac's clock back.
        assert!(
            sync.due(slewed - Duration::from_secs(30), later + second)
                .is_some()
        );
    }

    #[test]
    fn a_wall_clock_before_1970_is_ignored() {
        let mut sync = ClockSync::default();
        let before = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(sync.due(before, Instant::now()), None);
    }
}
