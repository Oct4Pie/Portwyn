//! Bounded ingestion of one VMM child's stdout/stderr streams.
//!
//! Background pumps account every pipeline event before coalescing snapshots.
//! Diagnostic noise is bounded; reliable lifecycle reports never wait for the
//! UI to drain that queue.

use std::{
    io::{Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

/// Optional raw evidence capture, capped independently of controller buffering.
/// Recording errors disable the recorder without breaking the guest's pipes.
pub(crate) struct EvidenceReader<R> {
    inner: R,
    file: Option<std::fs::File>,
    remaining: usize,
}

impl<R> EvidenceReader<R> {
    pub(crate) fn from_environment(inner: R, key: &str) -> std::io::Result<Self> {
        let file = portwyn_host_tools::env::developer_var(key)
            .map(|path| {
                std::fs::File::options()
                    .write(true)
                    .create_new(true)
                    .open(path)
            })
            .transpose()?;
        Ok(Self {
            inner,
            file,
            remaining: 64 * 1024 * 1024,
        })
    }
}

impl<R: Read> Read for EvidenceReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buffer)?;
        if let Some(file) = self.file.as_mut() {
            let recorded = count.min(self.remaining);
            if let Err(error) = file.write_all(&buffer[..recorded]) {
                eprintln!("VMM evidence recording failed: {error}");
                self.file = None;
            } else {
                self.remaining -= recorded;
                if count > recorded {
                    eprintln!("VMM evidence recording reached its 64 MiB limit");
                    self.file = None;
                }
            }
        }
        Ok(count)
    }
}

const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
// Capability reports carry the exact Vulkan feature/extension/limit relation
// used by catalogue eligibility. Keep ordinary diagnostics at 16 KiB, but
// admit one explicitly recognized structured report up to a still-bounded size.
// Runtime 5's eight backend contracts currently serialize to about 87 KiB.
const MAX_CAPABILITY_REPORT_BYTES: usize = 128 * 1024;
// A bounded Library can contain 2,048 Steam entries and 1,024 desktop apps.
// Admit its structured records up to the existing protocol payload ceiling.
const MAX_LIBRARY_REPORT_BYTES: usize = portwyn_protocol::MAX_PAYLOAD_BYTES;
pub(crate) const MAX_RETAINED_LOG_LINES: usize = 512;
const MAX_PENDING_LOG_LINES: usize = 256;
// Control lines bypass the noise queue but are guest-produced too, so their
// pending queue is bounded as well: the UI's retained line count, and room
// for several maximum-size structured reports. Library and capability
// reports are latest-state snapshots and share one slot each; lifecycle
// evidence (readiness, poweroff, failures) is evicted only after everything
// else, and a drain reports how many control lines were discarded.
const MAX_PENDING_CONTROL_LINES: usize = MAX_RETAINED_LOG_LINES;
const MAX_PENDING_CONTROL_BYTES: usize = 8 * MAX_LIBRARY_REPORT_BYTES;
const LATEST_STATE_REPORTS: [&str; 2] = [
    "PORTWYN_STEAM_LIBRARY_REPORT:",
    "PORTWYN_CAPABILITIES_REPORT:",
];
const MAX_LOG_LINES_PER_DRAIN: usize = 128;
const POST_EXIT_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Which VMM output stream produced one controller-owned log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmLogStream {
    StandardOutput,
    StandardError,
}

/// One bounded line emitted by the VMM child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmLogLine {
    pub stream: VmLogStream,
    pub line: String,
}

#[derive(Debug, Default)]
pub(crate) struct VmOutputBatch {
    pub(crate) lines: Vec<VmLogLine>,
    pub(crate) activity: Option<crate::shader_activity::ShaderActivity>,
}

impl VmOutputBatch {
    fn append(&mut self, other: Self) {
        self.lines.extend(other.lines);
        if other.activity.is_some() {
            self.activity = other.activity;
        }
    }
}

#[derive(Debug)]
struct ReliableOutput {
    lines: portwyn_core::bounded::BoundedQueue<VmLogLine>,
    activity: crate::shader_activity::ShaderActivity,
    activity_dirty: bool,
    closed: bool,
    // Recorded by the stderr pump itself, so a full queue can't lose it.
    disk_open: DiskOpenSignal,
}

/// What the VMM's stderr has shown about its disk (`DISK_OPENING_MARKER`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DiskOpenSignal {
    #[default]
    Pending,
    Announced,
    /// Stderr reached end of file without a read error or the marker.
    NeverAnnounced,
}

impl Default for ReliableOutput {
    fn default() -> Self {
        Self {
            lines: portwyn_core::bounded::BoundedQueue::new(
                MAX_PENDING_CONTROL_LINES,
                MAX_PENDING_CONTROL_BYTES,
            ),
            activity: crate::shader_activity::ShaderActivity::default(),
            activity_dirty: false,
            closed: false,
            disk_open: DiskOpenSignal::Pending,
        }
    }
}

impl ReliableOutput {
    fn push(&mut self, line: VmLogLine) {
        use portwyn_core::bounded::Retention;
        let retention = if is_lifecycle_evidence(&line.line) {
            Retention::Keep
        } else {
            Retention::Ordinary
        };
        let weight = line.line.len();
        if let Some(prefix) = LATEST_STATE_REPORTS
            .into_iter()
            .find(|prefix| line.line.starts_with(prefix))
        {
            self.lines
                .replace_or_push(line, retention, weight, |queued| {
                    queued.line.starts_with(prefix)
                });
        } else {
            self.lines.push(line, retention, weight);
        }
    }

    fn take_lines(&mut self) -> Vec<VmLogLine> {
        let dropped = self.lines.take_dropped();
        let mut lines = self.lines.drain();
        if dropped != 0 {
            lines.push(VmLogLine {
                stream: VmLogStream::StandardError,
                line: format!("[dropped {dropped} VMM control lines while Home was busy]"),
            });
        }
        lines
    }
}

#[derive(Clone)]
struct OutputSender {
    noise: SyncSender<VmLogLine>,
    reliable: Arc<Mutex<ReliableOutput>>,
    dropped: Arc<AtomicUsize>,
}

impl OutputSender {
    fn send(&self, line: VmLogLine) -> bool {
        let mut state = self
            .reliable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closed {
            return false;
        }
        let mut activity_only = false;
        if line.stream == VmLogStream::StandardError
            && line.line == portwyn_core::DISK_OPENING_MARKER
        {
            state.disk_open = DiskOpenSignal::Announced;
        }
        if line.stream == VmLogStream::StandardError
            && !is_agent_log_line(&line.line)
            && !line
                .line
                .starts_with(portwyn_core::GUEST_SERIAL_STATUS_PREFIX)
        {
            let now = Instant::now();
            if let Some(event) = portwyn_core::PipelineEvent::from_log_line(&line.line) {
                state.activity.pipeline(event, now);
                state.activity_dirty = true;
                // A failed end remains in the reliable diagnostic tail too.
                activity_only = event.begin || event.result == 0;
            } else if let Some(event) = portwyn_core::PipelineFutureEvent::from_log_line(&line.line)
            {
                state.activity.future(event, now);
                state.activity_dirty = true;
                activity_only = event.result >= 0;
            } else if let Some(event) = portwyn_core::ShaderCompileEvent::from_log_line(&line.line)
            {
                state.activity.compile(event);
                state.activity_dirty = true;
                activity_only = true;
            } else if let Some(event) = portwyn_core::RendererActivity::from_log_line(&line.line) {
                activity_only = !matches!(
                    event.kind,
                    portwyn_core::RendererActivityKind::Created
                        | portwyn_core::RendererActivityKind::Destroyed
                );
                state.activity.renderer(event, now);
                state.activity_dirty = true;
            } else if let Some(failure) =
                portwyn_core::GraphicsContextFailure::from_log_line(&line.line)
            {
                state.activity.lost(failure.context);
                state.activity_dirty = true;
            }
        }
        if activity_only {
            return true;
        }
        if line.stream == VmLogStream::StandardError && is_control_log_line(&line.line) {
            state.push(line);
            return true;
        }
        drop(state);
        match self.noise.try_send(line) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

#[derive(Debug)]
pub(crate) struct VmOutputIngress {
    receiver: Receiver<VmLogLine>,
    dropped_lines: Arc<AtomicUsize>,
    reliable: Arc<Mutex<ReliableOutput>>,
    workers: Vec<thread::JoinHandle<()>>,
}

impl VmOutputIngress {
    #[cfg(test)]
    pub(crate) fn new(
        stdout: impl Read + Send + 'static,
        stderr: impl Read + Send + 'static,
    ) -> Self {
        Self::with_log(stdout, stderr, None)
    }

    pub(crate) fn with_log(
        stdout: impl Read + Send + 'static,
        stderr: impl Read + Send + 'static,
        log: Option<crate::session_log::SessionLog>,
    ) -> Self {
        let (sender, receiver) = sync_channel(MAX_PENDING_LOG_LINES);
        let dropped_lines = Arc::new(AtomicUsize::new(0));
        let reliable = Arc::new(Mutex::new(ReliableOutput::default()));
        let sender = OutputSender {
            noise: sender,
            reliable: Arc::clone(&reliable),
            dropped: Arc::clone(&dropped_lines),
        };
        let stdout_worker = pump_log_stream(
            stdout,
            VmLogStream::StandardOutput,
            sender.clone(),
            log.clone(),
        );
        let stderr_worker = pump_log_stream(stderr, VmLogStream::StandardError, sender, log);
        Self {
            receiver,
            dropped_lines,
            reliable,
            workers: vec![stdout_worker, stderr_worker],
        }
    }

    /// Home can use a focus receipt on the next frame. Never wait on a
    /// log writer or move an activation ahead of another control event.
    pub(crate) fn try_take_window_reports(&self) -> Vec<VmLogLine> {
        let Ok(mut state) = self.reliable.try_lock() else {
            return Vec::new();
        };
        if state.lines.is_empty()
            || !state.lines.iter().all(|line| {
                line.stream == VmLogStream::StandardError
                    && line.line.starts_with("PORTWYN_WINDOW_REPORT:")
            })
        {
            return Vec::new();
        }
        state.lines.drain()
    }

    pub(crate) fn drain_batch_bounded(&self) -> VmOutputBatch {
        let mut batch = self.take_reliable();
        let lines = &mut batch.lines;
        let dropped = self.dropped_lines.swap(0, Ordering::Relaxed);
        if dropped != 0 {
            lines.push(VmLogLine {
                stream: VmLogStream::StandardError,
                line: format!("[dropped {dropped} non-control VMM log lines]"),
            });
        }
        for _ in 0..MAX_LOG_LINES_PER_DRAIN {
            let Ok(line) = self.receiver.try_recv() else {
                break;
            };
            lines.push(line);
        }
        batch
    }

    #[cfg(test)]
    pub(crate) fn drain_bounded(&self) -> Vec<VmLogLine> {
        self.drain_batch_bounded().lines
    }

    fn take_reliable(&self) -> VmOutputBatch {
        let mut state = self
            .reliable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        VmOutputBatch {
            lines: state.take_lines(),
            activity: std::mem::take(&mut state.activity_dirty).then(|| state.activity.snapshot()),
        }
    }

    /// Drain final output after the owning child has been reaped.
    ///
    /// Collect reliable reports and the final activity snapshot as pumps finish.
    /// The wait is bounded because a descendant could retain a copied pipe.
    pub(crate) fn drain_batch_after_process_exit(&mut self) -> VmOutputBatch {
        let deadline = Instant::now() + POST_EXIT_DRAIN_TIMEOUT;
        let mut batch = VmOutputBatch::default();
        loop {
            batch.append(self.drain_available());
            if self.pumps_finished() {
                self.join_finished_pumps();
                batch.append(self.drain_available());
                return batch;
            }
            if Instant::now() >= deadline {
                batch.lines.push(VmLogLine {
                    stream: VmLogStream::StandardError,
                    line: "[VMM log pumps did not finish after child exit]".to_owned(),
                });
                return batch;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[cfg(test)]
    pub(crate) fn drain_after_process_exit(&mut self) -> Vec<VmLogLine> {
        self.drain_batch_after_process_exit().lines
    }

    fn drain_available(&self) -> VmOutputBatch {
        let mut batch = self.take_reliable();
        let lines = &mut batch.lines;
        let dropped = self.dropped_lines.swap(0, Ordering::Relaxed);
        if dropped != 0 {
            lines.push(VmLogLine {
                stream: VmLogStream::StandardError,
                line: format!("[dropped {dropped} non-control VMM log lines]"),
            });
        }
        while let Ok(line) = self.receiver.try_recv() {
            lines.push(line);
        }
        batch
    }

    /// True only after the VMM's stderr reached end of file without a read
    /// error and never carried the disk-opening marker: that VMM never
    /// opened its disk.
    pub(crate) fn vmm_never_opened_disk(&self) -> bool {
        let state = self
            .reliable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.disk_open == DiskOpenSignal::NeverAnnounced
    }

    fn pumps_finished(&self) -> bool {
        self.workers.iter().all(thread::JoinHandle::is_finished)
    }

    fn join_finished_pumps(&mut self) {
        for worker in self.workers.drain(..) {
            debug_assert!(worker.is_finished());
            let _ = worker.join();
        }
    }
}

impl Drop for VmOutputIngress {
    fn drop(&mut self) {
        self.reliable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed = true;
        for worker in self.workers.drain(..) {
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
        // A still-running worker is detached. VmmProcess normally drops this
        // ingress only after child teardown, but a descendant may still hold a
        // copied pipe; controller teardown must not block indefinitely on it.
    }
}

fn pump_log_stream(
    mut stream: impl Read + Send + 'static,
    log_stream: VmLogStream,
    sender: OutputSender,
    log: Option<crate::session_log::SessionLog>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut gap = LogGap::default();
        let mut chunk = [0_u8; 4096];
        let mut lines = Vec::new();
        let stream_name = match log_stream {
            VmLogStream::StandardOutput => "stdout",
            VmLogStream::StandardError => "stderr",
        };
        let mut pending = Vec::new();
        let mut discarding_oversized_line = false;
        let mut ended = false;
        loop {
            let read = match stream.read(&mut chunk) {
                Ok(0) => {
                    ended = true;
                    break;
                }
                Ok(read) => read,
                Err(error) => {
                    let _ = sender.send(VmLogLine {
                        stream: VmLogStream::StandardError,
                        line: format!("VMM log capture failed: {error}"),
                    });
                    break;
                }
            };
            for part in chunk[..read].split_inclusive(|byte| *byte == b'\n') {
                let complete = part.ends_with(b"\n");
                let data = part.strip_suffix(b"\n").unwrap_or(part);
                if !discarding_oversized_line {
                    // A read is smaller than the ordinary limit. The entire
                    // prefix is already buffered before a larger limit matters.
                    let length = pending.len() + data.len();
                    if length > MAX_LOG_LINE_BYTES
                        && (log_stream != VmLogStream::StandardError
                            || length > log_line_byte_limit(&pending))
                    {
                        pending.clear();
                        discarding_oversized_line = true;
                    } else {
                        pending.extend_from_slice(data);
                    }
                }
                if complete {
                    let line = if discarding_oversized_line {
                        "[VMM log line truncated]".to_owned()
                    } else {
                        String::from_utf8_lossy(&pending)
                            .trim_end_matches('\r')
                            .to_owned()
                    };
                    lines.push(line);
                    pending.clear();
                    discarding_oversized_line = false;
                }
            }
            if !lines.is_empty()
                && let Some(session_log) = &log
                && let Some(error) = gap.write(Instant::now(), &lines, |lines| {
                    session_log.lines(stream_name, lines)
                })
            {
                let _ = sender.send(VmLogLine {
                    stream: VmLogStream::StandardError,
                    line: format!("Session log write failed: {error}"),
                });
            }
            for line in lines.drain(..) {
                if !sender.send(VmLogLine {
                    stream: log_stream,
                    line,
                }) {
                    return;
                }
            }
        }
        if !pending.is_empty() && !discarding_oversized_line {
            if let Some(log) = &log {
                let _ = log.line(stream_name, &String::from_utf8_lossy(&pending));
            }
            let _ = sender.send(VmLogLine {
                stream: log_stream,
                line: String::from_utf8_lossy(&pending)
                    .trim_end_matches('\r')
                    .to_owned(),
            });
        }
        if ended && log_stream == VmLogStream::StandardError {
            let mut state = sender
                .reliable
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.disk_open == DiskOpenSignal::Pending {
                state.disk_open = DiskOpenSignal::NeverAnnounced;
            }
        }
    })
}

/// A log that can't be written, for example on a full disk, is tried again
/// every five seconds. The log then says how much is missing.
#[derive(Default)]
struct LogGap {
    lines: usize,
    retry: Option<Instant>,
}

impl LogGap {
    /// Returns the error that started a gap.
    fn write(
        &mut self,
        now: Instant,
        lines: &[String],
        mut write: impl FnMut(&[String]) -> anyhow::Result<()>,
    ) -> Option<anyhow::Error> {
        if self.retry.is_some_and(|at| now < at) {
            self.lines += lines.len();
            return None;
        }
        let result = if self.retry.is_some() {
            write(&[format!("[{} log lines missing here]", self.lines)]).and_then(|()| write(lines))
        } else {
            write(lines)
        };
        let first = self.retry.is_none();
        match result {
            Ok(()) => {
                *self = Self::default();
                None
            }
            Err(error) => {
                self.lines += lines.len();
                self.retry = Some(now + Duration::from_secs(5));
                first.then_some(error)
            }
        }
    }
}

#[cfg(test)]
#[test]
fn a_failed_log_write_is_tried_again_and_the_gap_is_named() {
    let mut gap = LogGap::default();
    let now = Instant::now();
    let line = [String::from("one")];
    assert!(
        gap.write(now, &line, |_| anyhow::bail!("disk full"))
            .is_some()
    );
    assert!(gap.write(now, &line, |_| panic!("too soon")).is_none());
    let later = now + Duration::from_secs(5);
    assert!(
        gap.write(later, &line, |_| anyhow::bail!("disk full"))
            .is_none()
    );
    let mut written = Vec::new();
    let later = later + Duration::from_secs(5);
    for _ in 0..2 {
        let none = gap.write(later, &line, |lines| {
            written.extend(lines.to_vec());
            Ok(())
        });
        assert!(none.is_none());
    }
    assert_eq!(written, ["[3 log lines missing here]", "one", "one"]);
}

fn log_line_byte_limit(pending: &[u8]) -> usize {
    const LIBRARY_PREFIXES: [&[u8]; 2] =
        [b"PORTWYN_STEAM_LIBRARY_REPORT:", b"PORTWYN_WINDOW_REPORT:"];
    if LIBRARY_PREFIXES
        .iter()
        .any(|prefix| pending.starts_with(prefix))
    {
        MAX_LIBRARY_REPORT_BYTES
    } else if pending.starts_with(b"PORTWYN_CAPABILITIES_REPORT:") {
        MAX_CAPABILITY_REPORT_BYTES
    } else {
        MAX_LOG_LINE_BYTES
    }
}

pub(crate) fn is_agent_log_line(line: &str) -> bool {
    [
        "PORTWYN_STEAM_LIBRARY_REPORT:",
        "PORTWYN_CAPABILITIES_REPORT:",
        "PORTWYN_WINDOW_REPORT:",
        "PORTWYN_DISPLAY_REPORT:",
        "PORTWYN_GAMEPAD_ERROR:",
        "direct control connected:",
        "direct guest capabilities:",
        "direct guest backend unavailable:",
        "guest control ",
        "Error: guest control ",
        "guest clipboard ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

pub(crate) fn is_serial_telemetry_line(line: &str) -> bool {
    line.starts_with("PORTWYN_MEMORY_NOTICE:")
        || line.starts_with("PORTWYN_GRAPHICS_PROFILE_REJECTED:")
        || line.starts_with("PORTWYN_GRAPHICS_ROUTE_REJECTED:")
}

/// Control lines that record how the VM or a renderer started or ended.
/// They outlive ordinary control lines when the pending queue is full.
fn is_lifecycle_evidence(line: &str) -> bool {
    line.starts_with(portwyn_core::GUEST_SERIAL_STATUS_PREFIX)
        // A worker identifies its driver only once, often in the middle
        // of a burst of loader diagnostics.
        || line.starts_with("PORTWYN_RENDERER_SETTINGS:")
        || line.starts_with("PORTWYN_METAL_BUDGET_REFUSED:")
        || line == portwyn_core::CLEAN_GUEST_POWEROFF_MARKER
        || line.starts_with(portwyn_core::GUEST_FAILURE_PREFIX)
        || line.starts_with("direct guest backend unavailable:")
        || line.starts_with(portwyn_core::GRAPHICS_FAILURE_PREFIX)
        || line.starts_with(portwyn_core::GRAPHICS_CONTEXT_FAILURE_PREFIX)
        || line.starts_with(portwyn_core::GRAPHICS_IMPORT_FAILURE_PREFIX)
        || line.contains("PORTWYN_KK_MSC worker_failed ")
        || line.starts_with("VMM log capture failed:")
        || line.starts_with("Session log write failed:")
}

fn is_control_log_line(line: &str) -> bool {
    is_lifecycle_evidence(line)
        || line.starts_with(portwyn_core::DISK_SPACE_PREFIX)
        || line.starts_with("PORTWYN_STEAM_LIBRARY_REPORT:")
        || line.starts_with("PORTWYN_CAPABILITIES_REPORT:")
        || line.starts_with("PORTWYN_WINDOW_REPORT:")
        || line.contains(portwyn_core::PIPELINE_EVENT_PREFIX)
        || line.contains(portwyn_core::RENDERER_ACTIVITY_PREFIX)
        || line.starts_with("PORTWYN_DISPLAY_REPORT:")
}

#[cfg(test)]
mod tests {
    #[test]
    fn stalled_ui_does_not_block_pipeline_writer_or_lose_accounting_and_errors() {
        use std::io::Write as _;
        use std::sync::mpsc::channel;
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut ingress = VmOutputIngress::new(std::io::empty(), reader);
        let (written, done) = channel();
        let (resume, continued) = channel();
        let failure =
            "PORTWYN_GRAPHICS_SESSION_FAILED:{\"stage\":\"renderer\",\"message\":\"worker died\"}";
        let producer = thread::spawn(move || {
            let mut source = "renderer noise\n".repeat(1000);
            for operation in 1..=6000 {
                for begin in [true, false] {
                    let event = portwyn_core::PipelineEvent {
                        context: 7,
                        worker: 42,
                        operation,
                        count: 2,
                        begin,
                        host_ns: if begin { 0 } else { 11 },
                        result: if !begin && operation == 17 { -1 } else { 0 },
                        thread: Some(99),
                        ring: None,
                        cache_hits: None,
                        timestamp_ns: None,
                    };
                    writeln!(
                        source,
                        "{}{}",
                        portwyn_core::PIPELINE_EVENT_PREFIX,
                        serde_json::to_string(&event).unwrap()
                    )
                    .unwrap();
                    if begin {
                        source.push_str("PORTWYN_SHADER_COMPILE:{\"worker\":42,\"thread\":99,\"path\":\"msc\",\"stages\":2,\"reason\":\"none\"}\n");
                    }
                }
            }
            source.push_str("PORTWYN_PIPELINE_EVENT:{\"context\":7,\"worker\":42,\"operation\":7000,\"count\":5,\"begin\":true,\"host_ns\":0,\"result\":0}\n");
            writeln!(source, "{failure}").unwrap();
            writer.write_all(source.as_bytes()).unwrap();
            written.send(()).unwrap();
            continued.recv().unwrap();
            writer.write_all(b"PORTWYN_PIPELINE_EVENT:{\"context\":7,\"worker\":42,\"operation\":7000,\"count\":5,\"begin\":false,\"host_ns\":77,\"result\":0}\n").unwrap();
        });
        // No UI drain: more than a pipe and the old 256-line queue must pass.
        done.recv_timeout(Duration::from_secs(5))
            .expect("writer blocked on stalled UI");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let accounted = {
                let state = ingress.reliable.lock().unwrap();
                state.activity.pipeline_totals() == (5, 12000, 66000)
                    && state.lines.iter().any(|line| line.line == failure)
            };
            if accounted {
                break;
            }
            assert!(Instant::now() < deadline, "pump did not account the burst");
            thread::sleep(Duration::from_millis(1));
        }
        let batch = ingress.drain_batch_bounded();
        assert!(batch.lines.iter().any(|line| line.line == failure));
        assert!(
            batch
                .lines
                .iter()
                .any(|line| line.line.contains("\"result\":-1"))
        );
        assert!(batch.lines.len() <= MAX_LOG_LINES_PER_DRAIN + 3);
        let mut activity = batch.activity.unwrap();
        assert_eq!(activity.pipeline_totals(), (5, 12000, 66000));
        assert_eq!(activity.compiles[&(42, 7, String::new())].msc, 12000);
        resume.send(()).unwrap();
        producer.join().unwrap();
        let final_batch = ingress.drain_batch_after_process_exit();
        activity.apply_ingress_snapshot(final_batch.activity.unwrap());
        assert_eq!(activity.pipeline_totals(), (0, 12005, 66077));
        assert!(ingress.pumps_finished());
    }

    #[test]
    fn control_line_flood_is_bounded_and_keeps_lifecycle_evidence_and_latest_reports() {
        use std::fmt::Write as _;
        let ready = "PORTWYN_GUEST_SERIAL_STATUS:PORTWYN_LINUX_SHELL_READY";
        let driver = r#"PORTWYN_RENDERER_SETTINGS:{"pid":42,"driver_name":"KosmicKrisp"}"#;
        let mut stderr = format!("{ready}\n{driver}\n");
        for index in 0..3 * MAX_PENDING_CONTROL_LINES {
            writeln!(stderr, "PORTWYN_DISK_SPACE:{index}").unwrap();
            writeln!(
                stderr,
                "PORTWYN_STEAM_LIBRARY_REPORT:{{\"revision\":{index}}}"
            )
            .unwrap();
        }
        writeln!(stderr, "{}", portwyn_core::CLEAN_GUEST_POWEROFF_MARKER).unwrap();
        let stdout = "PORTWYN_STEAM_LIBRARY_REPORT:fake\n".repeat(3 * MAX_PENDING_CONTROL_LINES);
        let ingress =
            super::VmOutputIngress::new(std::io::Cursor::new(stdout), std::io::Cursor::new(stderr));
        // Home is busy: nothing drains until the guest has written everything.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ingress.pumps_finished() {
            assert!(Instant::now() < deadline, "pump did not finish");
            thread::sleep(Duration::from_millis(1));
        }
        let lines: Vec<String> = ingress
            .drain_bounded()
            .into_iter()
            .filter(|line| line.stream == VmLogStream::StandardError)
            .map(|line| line.line)
            .collect();
        let retained = lines
            .iter()
            .filter(|line| !line.starts_with("[dropped "))
            .count();
        assert!(retained <= MAX_PENDING_CONTROL_LINES, "{retained}");
        assert_eq!(lines.first().unwrap(), ready);
        assert!(lines.iter().any(|line| line == driver));
        assert!(lines.contains(&portwyn_core::CLEAN_GUEST_POWEROFF_MARKER.to_owned()));
        let last = 3 * MAX_PENDING_CONTROL_LINES - 1;
        let reports: Vec<_> = lines
            .iter()
            .filter(|line| line.starts_with("PORTWYN_STEAM_LIBRARY_REPORT:"))
            .collect();
        assert_eq!(
            reports,
            [&format!(
                "PORTWYN_STEAM_LIBRARY_REPORT:{{\"revision\":{last}}}"
            )]
        );
        assert!(lines.contains(&format!("PORTWYN_DISK_SPACE:{last}")));
        assert!(
            lines
                .iter()
                .any(|line| line.ends_with(" VMM control lines while Home was busy]"))
        );
    }

    #[test]
    fn early_window_poll_never_waits_or_overtakes_lifecycle_evidence() {
        let ingress = VmOutputIngress::with_log(std::io::empty(), std::io::empty(), None);
        let line = |name: &str| VmLogLine {
            stream: VmLogStream::StandardError,
            line: name.to_owned(),
        };
        let report = "PORTWYN_WINDOW_REPORT:{}";
        {
            let mut state = ingress.reliable.lock().unwrap();
            state.push(line(report));
            assert!(ingress.try_take_window_reports().is_empty());
        }
        assert_eq!(ingress.try_take_window_reports(), [line(report)]);
        assert!(ingress.drain_bounded().is_empty());
        let shutdown = portwyn_core::CLEAN_GUEST_POWEROFF_MARKER;
        {
            let mut state = ingress.reliable.lock().unwrap();
            state.push(line(shutdown));
            state.push(line(report));
        }
        assert!(ingress.try_take_window_reports().is_empty());
        assert_eq!(ingress.drain_bounded(), [line(shutdown), line(report)]);
    }

    #[test]
    fn persistence_precedes_dropping_diagnostic_queue_noise() {
        let root = tempfile::tempdir().unwrap();
        let log = crate::session_log::SessionLog::create(root.path()).unwrap();
        let noise = "renderer worker noise\n".repeat(1000);
        let mut output = super::VmOutputIngress::with_log(
            std::io::Cursor::new(noise),
            std::io::empty(),
            Some(log.clone()),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !output.pumps_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(output.pumps_finished());
        let lines = output.drain_after_process_exit();
        assert!(lines.iter().any(|line| line.line.contains("dropped")));
        let saved = std::fs::read_to_string(log.path().join("output.log")).unwrap();
        assert_eq!(saved.matches("renderer worker noise").count(), 1000);
    }
    use super::*;

    #[test]
    fn graphics_failure_is_never_classified_as_discardable_noise() {
        assert!(is_control_log_line("PORTWYN_DISK_SPACE:{}"));
        assert!(is_control_log_line("PORTWYN_GRAPHICS_SESSION_FAILED:{}"));
        assert!(is_control_log_line(
            portwyn_core::CLEAN_GUEST_POWEROFF_MARKER
        ));
        assert!(is_control_log_line(
            portwyn_core::GRAPHICS_CONTEXT_FAILURE_PREFIX
        ));
        for line in [
            "PORTWYN_GRAPHICS_IMPORT_UNSUPPORTED:{}",
            "PORTWYN_GUEST_SERIAL_STATUS:PORTWYN_DESKTOP_RESTARTING:waiting-for-output",
        ] {
            assert!(is_control_log_line(line));
            assert!(is_lifecycle_evidence(line));
        }
    }
    use std::{
        fmt::Write as _,
        io::Cursor,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn evidence_limit_does_not_truncate_controller_input() {
        let path = std::env::temp_dir().join(format!("portwyn-evidence-{}", std::process::id()));
        let file = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut reader = EvidenceReader {
            inner: Cursor::new(b"first-second"),
            file: Some(file),
            remaining: 5,
        };
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"first-second");
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn bounded_ingress_drops_noise_but_preserves_control_evidence() {
        let mut source = String::new();
        for index in 0..2_000 {
            writeln!(source, "noise-{index}").unwrap();
        }
        let ready = "PORTWYN_GUEST_SERIAL_STATUS:PORTWYN_LINUX_SHELL_READY";
        let ingress = VmOutputIngress::new(Cursor::new(source), Cursor::new(format!("{ready}\n")));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut seen_control = false;
        let mut seen_drop = false;
        while Instant::now() < deadline && !(seen_control && seen_drop) {
            for line in ingress.drain_bounded() {
                seen_control |= line.line == ready;
                seen_drop |= line.line.starts_with("[dropped ");
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(seen_control);
        assert!(seen_drop);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && !ingress.pumps_finished() {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(ingress.pumps_finished());
    }

    #[test]
    fn split_prefixes_and_line_limits_survive_read_boundaries() {
        let ordinary = "a".repeat(MAX_LOG_LINE_BYTES);
        let cap = "PORTWYN_CAPABILITIES_REPORT:";
        let report = format!(
            "{cap}{}",
            "x".repeat(MAX_CAPABILITY_REPORT_BYTES - cap.len())
        );
        // Only the first two bytes of the report prefix fit in this read.
        let pad = "b".repeat(4093);
        let input = format!("{pad}\n{report}\n{report}x\n{ordinary}\n{ordinary}x\n\nlast\r\nend");
        let mut ingress = VmOutputIngress::new(std::io::empty(), Cursor::new(input));
        let mut lines: Vec<_> = ingress
            .drain_after_process_exit()
            .into_iter()
            .map(|line| line.line)
            .collect();
        // The control queue drains independently of ordinary lines.
        let position = lines.iter().position(|line| line == &report).unwrap();
        lines.remove(position);
        assert_eq!(
            lines,
            [
                pad,
                "[VMM log line truncated]".into(),
                ordinary,
                "[VMM log line truncated]".into(),
                String::new(),
                "last".into(),
                "end".into(),
            ]
        );
    }

    #[test]
    fn oversized_capability_report_is_rejected_without_losing_the_next_control_line() {
        let source = format!(
            "PORTWYN_CAPABILITIES_REPORT:{}\nPORTWYN_GUEST_SERIAL_STATUS:PORTWYN_LINUX_SHELL_READY\n",
            "x".repeat(MAX_CAPABILITY_REPORT_BYTES)
        );
        let mut ingress = VmOutputIngress::new(std::io::empty(), Cursor::new(source));
        let lines = ingress.drain_after_process_exit();
        assert!(
            lines
                .iter()
                .any(|line| line.line == "[VMM log line truncated]")
        );
        assert!(
            lines
                .iter()
                .any(|line| line.line == "PORTWYN_GUEST_SERIAL_STATUS:PORTWYN_LINUX_SHELL_READY")
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.line.starts_with("PORTWYN_CAPABILITIES_REPORT:"))
        );
    }

    #[test]
    fn capability_control_report_can_exceed_the_diagnostic_line_limit() {
        let payload = "x".repeat(MAX_LOG_LINE_BYTES + 1);
        let source = format!("PORTWYN_CAPABILITIES_REPORT:{payload}\n");
        let mut ingress = VmOutputIngress::new(std::io::empty(), Cursor::new(source));
        let lines = ingress.drain_after_process_exit();
        assert!(lines.iter().any(|line| {
            line.line.starts_with("PORTWYN_CAPABILITIES_REPORT:")
                && line.line.len() > MAX_LOG_LINE_BYTES
        }));
    }

    #[test]
    fn window_report_survives_large_titles_and_diagnostic_queue_noise() {
        let payload = "x".repeat(MAX_CAPABILITY_REPORT_BYTES + 1);
        for prefix in ["PORTWYN_WINDOW_REPORT:", "PORTWYN_STEAM_LIBRARY_REPORT:"] {
            let source = format!("{}{prefix}{payload}\n", "renderer noise\n".repeat(2000));
            let mut ingress =
                VmOutputIngress::new(Cursor::new(Vec::<u8>::new()), Cursor::new(source));
            let lines = ingress.drain_after_process_exit();
            assert!(lines.iter().any(|line| line.line.starts_with(prefix)
                && line.line.len() > MAX_CAPABILITY_REPORT_BYTES));
        }
    }

    #[test]
    fn oversized_library_report_does_not_hide_the_next_control_line() {
        let source = format!(
            "PORTWYN_WINDOW_REPORT:{}\nPORTWYN_GUEST_SERIAL_STATUS:PORTWYN_LINUX_SHELL_READY\n",
            "x".repeat(MAX_LIBRARY_REPORT_BYTES)
        );
        let mut ingress = VmOutputIngress::new(Cursor::new(Vec::<u8>::new()), Cursor::new(source));
        let lines = ingress.drain_after_process_exit();
        assert!(
            lines
                .iter()
                .any(|line| line.line == "[VMM log line truncated]")
        );
        assert!(
            lines
                .iter()
                .any(|line| line.line == "PORTWYN_GUEST_SERIAL_STATUS:PORTWYN_LINUX_SHELL_READY")
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.line.starts_with("PORTWYN_WINDOW_REPORT:"))
        );
    }

    #[test]
    fn post_exit_drain_preserves_renderer_failure_after_stderr_noise() {
        let mut source = String::new();
        for index in 0..2_000 {
            writeln!(source, "noise-{index}").unwrap();
        }
        let failure =
            "PORTWYN_GRAPHICS_SESSION_FAILED:{\"stage\":\"renderer\",\"message\":\"worker died\"}";
        writeln!(source, "{failure}").unwrap();
        let mut ingress = VmOutputIngress::new(Cursor::new(Vec::<u8>::new()), Cursor::new(source));
        let lines = ingress.drain_after_process_exit();
        assert!(lines.iter().any(|line| line.line == failure));
        assert!(ingress.pumps_finished());
    }

    #[test]
    fn post_exit_drain_preserves_final_control_line_behind_full_noise_queue() {
        let mut source = String::new();
        for index in 0..2_000 {
            writeln!(source, "noise-{index}").unwrap();
        }
        source.push_str("PORTWYN_CAPABILITIES_REPORT:{}\n");
        let mut ingress = VmOutputIngress::new(std::io::empty(), Cursor::new(source));

        let lines = ingress.drain_after_process_exit();

        assert!(
            lines
                .iter()
                .any(|line| line.line == "PORTWYN_CAPABILITIES_REPORT:{}")
        );
        assert!(ingress.pumps_finished());
    }
}
