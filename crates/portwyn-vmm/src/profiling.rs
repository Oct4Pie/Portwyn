//! Opt-in aggregate wall-time observations. Nested spans overlap: callers must
//! never sum them as exclusive layer costs. No clock or lock on the off path.
use std::{
    collections::BTreeMap,
    io::Write,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
struct Metric {
    count: u64,
    total_ns: u128,
    max_ns: u128,
    bytes: u64,
}
impl Metric {
    fn add(&mut self, duration: Duration, bytes: u64) {
        self.count = self.count.saturating_add(1);
        self.total_ns = self.total_ns.saturating_add(duration.as_nanos());
        self.max_ns = self.max_ns.max(duration.as_nanos());
        self.bytes = self.bytes.saturating_add(bytes);
    }
}
struct Window {
    start: Instant,
    metrics: BTreeMap<&'static str, Metric>,
}
static ENABLED: OnceLock<bool> = OnceLock::new();
static WINDOW: OnceLock<Mutex<Window>> = OnceLock::new();

pub(crate) fn enabled() -> bool {
    *ENABLED.get_or_init(|| std::env::var_os("PORTWYN_PROFILE").is_some_and(|x| x == "1"))
}

/// Avoid the aggregate profiler's shared mutex on vCPU exits.
pub(crate) fn stalls() -> bool {
    static STALLS: OnceLock<bool> = OnceLock::new();
    *STALLS.get_or_init(|| std::env::var_os("PORTWYN_PROFILE").is_some_and(|x| x == "stalls"))
}

fn epoch_us() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros()
}

pub(crate) fn slow_wait(kind: impl std::fmt::Display, elapsed: Duration) {
    if elapsed >= Duration::from_millis(5) {
        let _ = writeln!(
            std::io::stderr().lock(),
            "PORTWYN_STALL end_us={} wait={kind} duration_us={} pid={}",
            epoch_us(),
            elapsed.as_micros(),
            std::process::id()
        );
    }
}

/// Wall time in HVF includes halted guest CPUs. Compare against guest idle
/// residency and host thread states before interpreting a long run.
pub(crate) struct CpuWindow {
    since: Instant,
    last_exit: Instant,
    exits: u64,
    timers: u64,
    longest_run: Duration,
    longest_host: Duration,
}

impl CpuWindow {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            since: now,
            last_exit: now,
            exits: 0,
            timers: 0,
            longest_run: Duration::ZERO,
            longest_host: Duration::ZERO,
        }
    }

    pub(crate) fn record(&mut self, index: usize, entered: Instant, timer: bool) {
        let now = Instant::now();
        let span = self.observe(entered, now, timer);
        if span >= Duration::from_millis(100) {
            let (qos, latency) = crate::host_timing::thread_policy();
            let _ = writeln!(
                std::io::stderr().lock(),
                "PORTWYN_STALL end_us={} cpu={index} window_us={} exits={} timers={} hv_max_us={} host_max_us={} qos={qos} latency={latency:?} pid={}",
                epoch_us(),
                span.as_micros(),
                self.exits,
                self.timers,
                self.longest_run.as_micros(),
                self.longest_host.as_micros(),
                std::process::id(),
            );
            *self = Self::new();
        }
    }

    fn observe(&mut self, entered: Instant, now: Instant, timer: bool) -> Duration {
        self.exits += 1;
        self.timers += u64::from(timer);
        self.longest_run = self.longest_run.max(now - entered);
        self.longest_host = self.longest_host.max(entered - self.last_exit);
        self.last_exit = now;
        now - self.since
    }
}

pub(crate) struct Span {
    name: &'static str,
    start: Instant,
    bytes: u64,
}
pub(crate) fn span(name: &'static str, bytes: u64) -> Option<Span> {
    enabled().then(|| Span {
        name,
        start: Instant::now(),
        bytes,
    })
}
impl Drop for Span {
    fn drop(&mut self) {
        observe(self.name, self.start.elapsed(), self.bytes);
    }
}
pub(crate) fn observe(name: &'static str, duration: Duration, bytes: u64) {
    if !enabled() {
        return;
    }
    let window = WINDOW.get_or_init(|| {
        Mutex::new(Window {
            start: Instant::now(),
            metrics: BTreeMap::new(),
        })
    });
    if let Ok(mut w) = window.lock() {
        w.metrics.entry(name).or_default().add(duration, bytes);
        if w.start.elapsed() >= Duration::from_secs(1) {
            emit(&mut w);
        }
    }
}
fn emit(w: &mut Window) {
    let epoch_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let interval_ns = w.start.elapsed().as_nanos();
    for (name, m) in std::mem::take(&mut w.metrics) {
        let line = format!(
            "PORTWYN_PROFILE {{\"schema\":1,\"pid\":{},\"epoch_ns\":{epoch_ns},\"interval_ns\":{interval_ns},\"metric\":\"{name}\",\"count\":{},\"total_ns\":{},\"max_ns\":{},\"bytes\":{},\"semantics\":\"inclusive_wall_time\"}}",
            std::process::id(),
            m.count,
            m.total_ns,
            m.max_ns,
            m.bytes
        );
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
    w.start = Instant::now();
}
pub(crate) fn flush() {
    if let Some(w) = WINDOW.get()
        && let Ok(mut w) = w.lock()
    {
        emit(&mut w);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_window_separates_host_work_from_time_inside_hvf() {
        let mut window = CpuWindow::new();
        let start = window.since;
        let at = |ms| start + Duration::from_millis(ms);
        window.observe(at(12), at(17), true);
        let span = window.observe(at(18), at(135), false);
        assert_eq!(span, Duration::from_millis(135));
        assert_eq!(window.longest_host, Duration::from_millis(12));
        assert_eq!(window.longest_run, Duration::from_millis(117));
        assert_eq!((window.exits, window.timers), (2, 1));
    }

    #[test]
    fn aggregate_preserves_count_total_peak_and_bytes() {
        let mut m = Metric::default();
        m.add(Duration::from_nanos(30), 10);
        m.add(Duration::from_nanos(70), 20);
        assert_eq!((m.count, m.total_ns, m.max_ns, m.bytes), (2, 100, 70, 30));
    }
    #[test]
    fn counters_saturate_instead_of_wrapping() {
        let mut m = Metric {
            count: u64::MAX,
            total_ns: u128::MAX,
            max_ns: 0,
            bytes: u64::MAX,
        };
        m.add(Duration::from_nanos(1), 1);
        assert_eq!(
            (m.count, m.total_ns, m.max_ns, m.bytes),
            (u64::MAX, u128::MAX, 1, u64::MAX)
        );
    }
}
