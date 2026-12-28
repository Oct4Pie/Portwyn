//! Bounded histograms shared by presentation and shader timing.
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Aggregate timings, using 32 buckets per power of two (under 3.125% width).
/// No allocation, clock reading, logging, or I/O in `observe()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimingHistogram {
    buckets: [u64; 1024],
    count: u64,
    total_us: u64,
    maximum_us: u64,
}

impl Default for TimingHistogram {
    fn default() -> Self {
        Self {
            buckets: [0; 1024],
            count: 0,
            total_us: 0,
            maximum_us: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimingSummary {
    pub samples: u64,
    pub total_us: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub maximum_us: u64,
    /// Reciprocal of the mean duration of the slowest 1%/0.1% of frames.
    /// Only frame-interval users should interpret these as FPS.
    pub one_percent_low_fps: f64,
    pub point_one_percent_low_fps: f64,
    /// Intervals over both 2x the final median and 50 ms.
    pub hitch_count: u64,
}

impl TimingHistogram {
    fn index(us: u64) -> usize {
        let index = if us < 32 {
            us
        } else {
            let us = us.min(u64::from(u32::MAX));
            let power = us.ilog2();
            let base = 1_u64 << power;
            (u64::from(power) * 32 + ((us - base) * 32) / base).min(1023)
        };
        usize::try_from(index).unwrap_or(1023)
    }
    fn representative(index: usize) -> u64 {
        if index < 32 {
            return index as u64;
        }
        let power = index / 32;
        let base = 1_u64 << power;
        base + (base * (index % 32) as u64 / 32) + (base / 64)
    }
    pub fn observe_us(&mut self, us: u64) {
        if us == 0 {
            return;
        }
        let bucket = Self::index(us);
        self.buckets[bucket] = self.buckets[bucket].saturating_add(1);
        self.count = self.count.saturating_add(1);
        self.total_us = self.total_us.saturating_add(us);
        self.maximum_us = self.maximum_us.max(us);
    }
    pub fn observe(&mut self, duration: Duration) {
        self.observe_us(u64::try_from(duration.as_micros()).unwrap_or(u64::MAX));
    }
    pub fn merge(&mut self, other: &Self) {
        for (a, b) in self.buckets.iter_mut().zip(other.buckets) {
            *a = a.saturating_add(b);
        }
        self.count = self.count.saturating_add(other.count);
        self.total_us = self.total_us.saturating_add(other.total_us);
        self.maximum_us = self.maximum_us.max(other.maximum_us);
    }
    pub(crate) fn merge_delta(&mut self, current: &Self, previous: &Self) {
        if current.count <= previous.count {
            return;
        }
        for ((total, new), old) in self
            .buckets
            .iter_mut()
            .zip(&current.buckets)
            .zip(&previous.buckets)
        {
            *total = total.saturating_add(new.saturating_sub(*old));
        }
        self.count = self.count.saturating_add(current.count - previous.count);
        self.total_us = self
            .total_us
            .saturating_add(current.total_us.saturating_sub(previous.total_us));
        self.maximum_us = self.maximum_us.max(current.maximum_us);
    }
    /// Subtract an earlier cumulative snapshot, including only new intervals.
    /// When the lifetime maximum predates this window, estimate the new peak
    /// from its highest occupied bin. Keep the exact full-session peak separately.
    #[must_use]
    pub fn since(&self, earlier: &Self) -> Option<Self> {
        let mut delta = Self {
            count: self.count.checked_sub(earlier.count)?,
            total_us: self.total_us.checked_sub(earlier.total_us)?,
            ..Self::default()
        };
        for (i, bucket) in delta.buckets.iter_mut().enumerate() {
            *bucket = self.buckets[i].checked_sub(earlier.buckets[i])?;
            if *bucket > 0 {
                delta.maximum_us = Self::representative(i).min(self.maximum_us);
            }
        }
        if self.maximum_us > earlier.maximum_us && delta.count > 0 {
            delta.maximum_us = self.maximum_us;
        }
        Some(delta)
    }

    /// Reconstruct a bounded cumulative histogram from the guest producer.
    /// Live snapshots use relaxed atomics: bucket/counter totals may describe
    /// adjacent instants. They are summaries, never a synchronization signal.
    #[must_use]
    pub fn from_snapshot(buckets: Vec<u64>, total_us: u64, maximum_us: u64) -> Option<Self> {
        let buckets: [u64; 1024] = buckets.try_into().ok()?;
        let count = buckets
            .iter()
            .try_fold(0_u64, |sum, n| sum.checked_add(*n))?;
        if count > 1_000_000_000_000
            || total_us > 1_000_000_000_000_000
            || maximum_us > 604_800_000_000
        {
            return None;
        }
        Some(Self {
            buckets,
            count,
            total_us,
            maximum_us,
        })
    }

    fn percentile(&self, numerator: u64, denominator: u64) -> u64 {
        let rank = self
            .count
            .saturating_mul(numerator)
            .div_ceil(denominator)
            .max(1);
        let mut count = 0_u64;
        for (index, n) in self.buckets.iter().enumerate() {
            count = count.saturating_add(*n);
            if count >= rank {
                return Self::representative(index).min(self.maximum_us);
            }
        }
        self.maximum_us
    }
    #[allow(clippy::cast_precision_loss)] // FPS statistic; sub-ulp error is irrelevant.
    fn slow_fps(&self, divisor: u64) -> f64 {
        let needed = self.count.div_ceil(divisor).max(1);
        let mut remaining = needed;
        let mut total = 0_u128;
        for (index, count) in self.buckets.iter().enumerate().rev() {
            let take = remaining.min(*count);
            total +=
                u128::from(take) * u128::from(Self::representative(index).min(self.maximum_us));
            remaining -= take;
            if remaining == 0 {
                break;
            }
        }
        if total == 0 {
            0.0
        } else {
            1_000_000.0 * needed as f64 / total as f64
        }
    }
    #[must_use]
    pub fn summary(&self) -> Option<TimingSummary> {
        if self.count == 0 {
            return None;
        }
        let median = self.percentile(1, 2);
        let threshold = median.saturating_mul(2).max(50_000);
        Some(TimingSummary {
            samples: self.count,
            total_us: self.total_us,
            p50_us: median,
            p95_us: self.percentile(95, 100),
            p99_us: self.percentile(99, 100),
            maximum_us: self.maximum_us,
            one_percent_low_fps: self.slow_fps(100),
            point_one_percent_low_fps: self.slow_fps(1000),
            hitch_count: self
                .buckets
                .iter()
                .enumerate()
                .filter(|(index, _)| Self::representative(*index) > threshold)
                .map(|(_, count)| count)
                .sum(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::cast_precision_loss)] // Error-bound check over values far below 2^52.
    fn histogram_percentiles_merge_and_slowest_fraction_are_bounded() {
        let mut first = TimingHistogram::default();
        let mut second = TimingHistogram::default();
        for _ in 0..990 {
            first.observe_us(10_000);
        }
        for _ in 0..10 {
            second.observe_us(100_000);
        }
        first.merge(&second);
        let summary = first.summary().unwrap();
        assert_eq!(summary.samples, 1000);
        assert_eq!(summary.total_us, 10_900_000);
        assert!((9800..=10200).contains(&summary.p50_us));
        assert!((9.8..=10.2).contains(&summary.one_percent_low_fps));
        assert_eq!(summary.hitch_count, 10);
        for us in 1..100_000 {
            let estimate = TimingHistogram::representative(TimingHistogram::index(us));
            assert!((estimate.abs_diff(us) as f64) <= (us as f64 * 0.032).max(1.0));
        }
    }
}
