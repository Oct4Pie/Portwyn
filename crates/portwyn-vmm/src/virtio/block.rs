use std::{
    fs::{File, OpenOptions},
    os::unix::fs::FileExt,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use super::{Descriptor, DescriptorChain, GuestAddressSpace, MmioAction, MmioTransport};

const DEVICE_ID: u32 = 2;
const QUEUE_SIZE: u16 = 256;
// Without SEG_MAX Linux sends one segment per request, which cuts every read
// or write of scattered pages into 4 KiB requests. A chain also carries the
// header and the status byte.
const VIRTIO_BLK_F_SEG_MAX: u64 = 1 << 2;
const SEGMENT_LIMIT: u32 = QUEUE_SIZE as u32 - 2;
const VIRTIO_BLK_F_FLUSH: u64 = 1 << 9;
const VIRTIO_BLK_F_DISCARD: u64 = 1 << 13;
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const VIRTIO_BLK_T_DISCARD: u32 = 11;
const VIRTIO_BLK_S_OK: u8 = 0;
const VIRTIO_BLK_S_IOERR: u8 = 1;
const VIRTIO_BLK_S_UNSUPP: u8 = 2;
const SECTOR_SIZE: u64 = 512;
const SECTOR_SIZE_USIZE: usize = 512;
const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const QUEUE_SERVICE_BUDGET: usize = 16;
const QUEUE_SERVICE_TIME: Duration = Duration::from_millis(1);
// Discard frees whole APFS blocks in the disk file; Linux trims in these
// units and ranges, and the device punches holes only for whole blocks.
const DISCARD_ALIGNMENT_SECTORS: u32 = 8;
const MAX_DISCARD_SECTORS: u32 = 1 << 22;
const MAX_DISCARD_SEGMENTS: u32 = 16;
const DISCARD_SEGMENT_BYTES: usize = 16;
const READ_THREADS: usize = 8;
const READS_IN_FLIGHT: usize = 64;
const READ_BYTES_IN_FLIGHT: usize = 32 * 1024 * 1024;
/// A lone read up to this size is quicker without a trip to another thread.
const INLINE_READ_BYTES: usize = 64 * 1024;

pub(crate) struct BlockDevice {
    file: Arc<File>,
    capacity_bytes: u64,
    transport: MmioTransport,
    // Keep the descriptor and a snapshot of the payload. Never publish a used
    // entry or status byte until a storage-full operation has actually finished.
    pending: Option<PendingRequest>,
    // A flush running on the worker. This queue waits for it; the other
    // devices don't.
    flushing: Option<PendingRequest>,
    flush_worker: Option<FlushWorker>,
    // The first request taken behind that flush that isn't a read.
    after_flush: Option<PendingRequest>,
    readers: Option<Readers>,
    queue_service_pending: bool,
    // Finished reads are left over from a pass that ran out of time.
    reads_pending: bool,
    blocked_notify: Option<Instant>,
    last_space_check: Option<Instant>,
    last_report: Option<portwyn_core::DiskSpaceReport>,
    // Bytes Linux may still write before the Mac's free space reaches
    // `DISK_SPACE_RESERVE_BYTES`, sampled at most once a second and spent by
    // each write in between, so a burst can't overshoot the reserve.
    write_budget: Option<(Instant, u64)>,
    #[cfg(test)]
    io_faults: std::collections::VecDeque<i32>,
    #[cfg(test)]
    available_override: Option<u64>,
}

struct PendingRequest {
    dequeued: Option<Instant>,
    chain: DescriptorChain,
    request: Vec<u8>,
    first_writable: usize,
}

impl PendingRequest {
    fn request_type(&self) -> u32 {
        u32::from_le_bytes(self.request[0..4].try_into().unwrap())
    }

    fn sector(&self) -> u64 {
        u64::from_le_bytes(self.request[8..16].try_into().unwrap())
    }
}

/// Runs `F_FULLFSYNC` off the device loop. A guest flush takes about 8 ms on
/// an Apple SSD, and while it ran inline no device made progress: graphics,
/// input and audio all waited behind every journal commit.
struct FlushWorker {
    requests: Option<Sender<()>>,
    results: Receiver<std::io::Result<()>>,
    thread: Option<JoinHandle<()>>,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

struct ReadJob {
    request: PendingRequest,
    offset: u64,
    bytes: usize,
}

/// Runs guest reads off the device loop, several at a time. The loop copies
/// the data into guest memory, so a reset only has to wait for the threads.
struct Readers {
    jobs: Option<Sender<ReadJob>>,
    results: Receiver<(ReadJob, std::io::Result<Vec<u8>>)>,
    signalled: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    in_flight: usize,
    bytes_in_flight: usize,
}

impl Readers {
    fn spawn(file: &Arc<File>, wake: &Wake) -> Result<Self> {
        let (jobs, queue) = mpsc::channel::<ReadJob>();
        let queue = Arc::new(Mutex::new(queue));
        let (finished, results) = mpsc::channel();
        let signalled = Arc::new(AtomicBool::new(false));
        let threads = (0..READ_THREADS)
            .map(|index| {
                let (file, wake) = (Arc::clone(file), Arc::clone(wake));
                let (queue, finished) = (Arc::clone(&queue), finished.clone());
                let signalled = Arc::clone(&signalled);
                std::thread::Builder::new()
                    .name(format!("portwyn-disk-read-{index}"))
                    .spawn(move || {
                        loop {
                            let job = queue.lock().expect("disk read queue lock").recv();
                            let Ok(job) = job else { break };
                            let mut data = vec![0; job.bytes];
                            let result = file.read_exact_at(&mut data, job.offset).map(|()| data);
                            if finished.send((job, result)).is_err() {
                                break;
                            }
                            // One wake covers every result until the loop looks.
                            if !signalled.swap(true, Ordering::AcqRel) {
                                wake();
                            }
                        }
                    })
                    .context("could not start a disk read thread")
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            jobs: Some(jobs),
            results,
            signalled,
            threads,
            in_flight: 0,
            bytes_in_flight: 0,
        })
    }

    fn full(&self) -> bool {
        self.in_flight >= READS_IN_FLIGHT || self.bytes_in_flight >= READ_BYTES_IN_FLIGHT
    }

    fn start(&mut self, job: ReadJob) -> Result<()> {
        self.in_flight += 1;
        self.bytes_in_flight += job.bytes;
        self.jobs
            .as_ref()
            .expect("readers accept jobs until they are dropped")
            .send(job)
            .map_err(|_| anyhow::anyhow!("the disk read threads stopped"))
    }

    fn finished(&mut self, job: &ReadJob) {
        self.in_flight -= 1;
        self.bytes_in_flight -= job.bytes;
    }

    fn cancel(&mut self) -> Result<()> {
        while self.in_flight > 0 {
            let (job, _) = self
                .results
                .recv()
                .context("the disk read threads stopped")?;
            self.finished(&job);
        }
        Ok(())
    }
}

impl Drop for Readers {
    fn drop(&mut self) {
        self.jobs = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl FlushWorker {
    fn spawn(file: Arc<File>, wake: Wake) -> Result<Self> {
        let (requests, jobs) = mpsc::channel::<()>();
        let (finished, results) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("portwyn-disk-flush".into())
            .spawn(move || {
                while jobs.recv().is_ok() {
                    if finished.send(file.sync_data()).is_err() {
                        break;
                    }
                    wake();
                }
            })
            .context("could not start the disk flush worker")?;
        Ok(Self {
            requests: Some(requests),
            results,
            thread: Some(thread),
        })
    }

    fn start(&self) -> Result<()> {
        self.requests
            .as_ref()
            .expect("worker accepts requests until it is dropped")
            .send(())
            .map_err(|_| anyhow::anyhow!("the disk flush worker stopped"))
    }

    fn poll(&self) -> Result<Option<std::io::Result<()>>> {
        match self.results.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => bail!("the disk flush worker stopped"),
        }
    }

    fn wait(&self) -> Result<std::io::Result<()>> {
        self.results
            .recv()
            .map_err(|_| anyhow::anyhow!("the disk flush worker stopped"))
    }
}

impl Drop for FlushWorker {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl BlockDevice {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .with_context(|| format!("could not open virtio block image {}", path.display()))?;
        let capacity_bytes = file.metadata()?.len();
        if capacity_bytes == 0 || !capacity_bytes.is_multiple_of(SECTOR_SIZE) {
            bail!("virtio block image must be a non-empty multiple of 512 bytes");
        }
        Ok(Self {
            file: Arc::new(file),
            capacity_bytes,
            pending: None,
            flushing: None,
            flush_worker: None,
            after_flush: None,
            readers: None,
            queue_service_pending: false,
            reads_pending: false,
            blocked_notify: None,
            last_space_check: None,
            last_report: None,
            write_budget: None,
            #[cfg(test)]
            io_faults: std::collections::VecDeque::new(),
            #[cfg(test)]
            available_override: None,
            transport: MmioTransport::new(
                DEVICE_ID,
                VIRTIO_BLK_F_SEG_MAX | VIRTIO_BLK_F_FLUSH | VIRTIO_BLK_F_DISCARD,
                &[QUEUE_SIZE],
            ),
        })
    }

    /// Run guest flushes and reads on other threads. They call `wake` when
    /// one finishes, so the device loop can publish it.
    pub(crate) fn work_in_background(&mut self, wake: Wake) -> Result<()> {
        self.readers = Some(Readers::spawn(&self.file, &wake)?);
        self.flush_worker = Some(FlushWorker::spawn(Arc::clone(&self.file), wake)?);
        Ok(())
    }

    pub(crate) fn read(&self, offset: u64, size: usize) -> Result<u64> {
        if offset < 0x100 {
            return Ok(u64::from(self.transport.read(offset, size)?));
        }
        read_config(&self.config(), offset - 0x100, size)
    }

    /// `struct virtio_blk_config` up to the discard fields; the fields
    /// between them belong to features this device doesn't offer.
    fn config(&self) -> [u8; 48] {
        let mut config = [0_u8; 48];
        config[0..8].copy_from_slice(&self.capacity_sectors().to_le_bytes());
        config[12..16].copy_from_slice(&SEGMENT_LIMIT.to_le_bytes());
        config[36..40].copy_from_slice(&MAX_DISCARD_SECTORS.to_le_bytes());
        config[40..44].copy_from_slice(&MAX_DISCARD_SEGMENTS.to_le_bytes());
        config[44..48].copy_from_slice(&DISCARD_ALIGNMENT_SECTORS.to_le_bytes());
        config
    }

    pub(crate) fn write(
        &mut self,
        offset: u64,
        size: usize,
        value: u64,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if offset >= 0x100 {
            self.transport
                .warn_bad_request(&"virtio block configuration is read-only");
            return Ok(());
        }
        match self.transport.guest_write(offset, size, value) {
            MmioAction::None => {}
            // A driver reset explicitly cancels its outstanding descriptors.
            // Ordinary storage-full recovery never resets the device.
            MmioAction::Reset => {
                // Let a running flush finish so it cannot outlive the reset.
                if self.flushing.take().is_some()
                    && let Some(worker) = &self.flush_worker
                {
                    let _ = worker.wait()?;
                }
                if let Some(readers) = &mut self.readers {
                    readers.cancel()?;
                }
                self.after_flush = None;
                self.pending = None;
                self.reads_pending = false;
                self.queue_service_pending = false;
                self.blocked_notify = None;
            }
            MmioAction::Notify(queue_index) => {
                if self.flushing.is_some() && crate::profiling::stalls() {
                    self.blocked_notify.get_or_insert_with(Instant::now);
                }
                self.process_queue(queue_index, memory)?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn interrupt_asserted(&self) -> bool {
        self.transport.interrupt_asserted()
    }

    pub(crate) fn interrupt_line(&self) -> std::sync::Arc<super::InterruptLine> {
        std::sync::Arc::clone(self.transport.interrupt_line())
    }

    pub(crate) fn storage_paused(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        self.reads_pending || self.queue_can_go_on()
    }

    fn queue_can_go_on(&self) -> bool {
        self.queue_service_pending && !self.queue_waits()
    }

    /// True while a request in progress keeps the queue from moving on.
    fn queue_waits(&self) -> bool {
        self.pending.is_some()
            || self.after_flush.is_some()
            || match &self.readers {
                Some(readers) => readers.full(),
                None => self.flushing.is_some(),
            }
    }

    pub(crate) fn service_pending_work(
        &mut self,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        self.finish_reads(memory)?;
        self.finish_flush(memory)?;
        if self.queue_can_go_on() {
            self.process_queue(0, memory)?;
        }
        Ok(())
    }

    fn finish_reads(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        let Some(mut readers) = self.readers.take() else {
            return Ok(());
        };
        // Clear first: a read that finishes after the last look wakes again.
        readers.signalled.store(false, Ordering::Release);
        self.reads_pending = false;
        let started = Instant::now();
        let mut published = Ok(());
        while published.is_ok()
            && readers.in_flight > 0
            && let Ok((job, result)) = readers.results.try_recv()
        {
            readers.finished(&job);
            published = self.finish_read(memory, job, result);
            // Pages Linux never used before make the copy several times slower.
            if started.elapsed() >= QUEUE_SERVICE_TIME {
                self.reads_pending = readers.in_flight > 0;
                break;
            }
        }
        self.readers = Some(readers);
        published
    }

    fn finish_read(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        job: ReadJob,
        result: std::io::Result<Vec<u8>>,
    ) -> Result<()> {
        let writable = &job.request.chain.descriptors[job.request.first_writable..];
        let written = match result {
            Ok(data) => {
                let copied = write_descriptor_prefix(memory, writable, &data).map(|()| data.len());
                self.finish_request(memory, &job.request, copied)
            }
            Err(error) => {
                eprintln_limited!("virtio block read failed: {error}");
                Some(self.complete_status(memory, writable, VIRTIO_BLK_S_IOERR, 0))
            }
        };
        self.publish_or_hold(memory, job.request, written, 0)
            .map(|_| ())
    }

    /// Publish a flush the worker has finished, then take up the queue again.
    fn finish_flush(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        if self.flushing.is_none() {
            return Ok(());
        }
        let worker = self
            .flush_worker
            .as_ref()
            .expect("a flush is only handed to an existing worker");
        let Some(result) = worker.poll()? else {
            return Ok(());
        };
        let pending = self.flushing.take().expect("checked running flush");
        let result = result
            .context("could not flush virtio block image")
            .map(|()| 0);
        let outcome = self.finish_request(memory, &pending, result);
        if self.publish_or_hold(memory, pending, outcome, 0)? {
            self.resume_queue(memory)?;
        }
        Ok(())
    }

    /// Go on after a flush or a held request, in the order Linux asked.
    fn resume_queue(&mut self, memory: &mut impl GuestAddressSpace) -> Result<()> {
        if let Some(next) = self.after_flush.take()
            && !self.serve(memory, next, 0)?
        {
            return Ok(());
        }
        self.process_queue(0, memory)
    }

    fn capacity_sectors(&self) -> u64 {
        self.capacity_bytes / SECTOR_SIZE
    }

    fn process_queue(
        &mut self,
        queue_index: u16,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        if self.queue_waits() {
            self.queue_service_pending = true;
            return Ok(());
        }
        self.queue_service_pending = false;
        if let Some(start) = self.blocked_notify.take() {
            crate::profiling::slow_wait("block_queue", start.elapsed());
        }
        let started = Instant::now();
        for _ in 0..QUEUE_SERVICE_BUDGET {
            let chain = self
                .transport
                .queue_mut(queue_index)?
                .pop_available(memory)?;
            let Some(chain) = chain else {
                return Ok(());
            };
            let dequeued = crate::profiling::stalls().then(Instant::now);
            match read_request_chain(memory, &chain) {
                Ok((request, first_writable)) => {
                    let pending = PendingRequest {
                        dequeued,
                        chain,
                        request,
                        first_writable,
                    };
                    if !self.serve(memory, pending, queue_index)? {
                        self.queue_service_pending = true;
                        return Ok(());
                    }
                }
                Err(error) => {
                    self.transport.warn_bad_request(&error);
                    let written =
                        self.complete_status(memory, &chain.descriptors, VIRTIO_BLK_S_IOERR, 0);
                    self.transport
                        .complete_request(memory, queue_index, chain.head, written)?;
                }
            }
            if started.elapsed() >= QUEUE_SERVICE_TIME {
                break;
            }
        }
        // No new guest notification is needed for the remaining descriptors.
        self.queue_service_pending = true;
        Ok(())
    }

    /// Start or finish one request. False means the queue has to wait.
    fn serve(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        pending: PendingRequest,
        queue_index: u16,
    ) -> Result<bool> {
        let kind = pending.request_type();
        if kind == VIRTIO_BLK_T_IN && self.readers.is_some() {
            return self.serve_read(memory, pending, queue_index);
        }
        if self.flushing.is_some() {
            self.after_flush = Some(pending);
            return Ok(false);
        }
        if kind == VIRTIO_BLK_T_FLUSH
            && let Some(worker) = &self.flush_worker
        {
            worker.start()?;
            self.flushing = Some(pending);
            return Ok(true);
        }
        self.execute_or_hold(memory, pending, queue_index)
    }

    fn serve_read(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        request: PendingRequest,
        queue_index: u16,
    ) -> Result<bool> {
        let bytes = descriptor_bytes(&request.chain.descriptors[request.first_writable..])? - 1;
        let more = self
            .transport
            .queue_mut(queue_index)?
            .has_available(memory)?;
        let readers = self.readers.as_mut().expect("checked disk readers");
        let alone = readers.in_flight == 0 && !more && bytes <= INLINE_READ_BYTES;
        let offset =
            validate_data_length(bytes).and_then(|()| self.disk_offset(request.sector(), bytes));
        let Some(offset) = offset.ok().filter(|_| !alone) else {
            // This also answers a bad request.
            return self.execute_or_hold(memory, request, queue_index);
        };
        let readers = self.readers.as_mut().expect("checked disk readers");
        readers.start(ReadJob {
            request,
            offset,
            bytes,
        })?;
        Ok(!readers.full())
    }

    fn execute_or_hold(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        pending: PendingRequest,
        queue_index: u16,
    ) -> Result<bool> {
        let outcome = self.process_request(memory, &pending);
        self.publish_or_hold(memory, pending, outcome, queue_index)
    }

    /// Publish a finished request, or keep one the Mac had no space for.
    fn publish_or_hold(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        pending: PendingRequest,
        outcome: Option<u32>,
        queue_index: u16,
    ) -> Result<bool> {
        if let Some(written) = outcome {
            if let Some(start) = pending.dequeued {
                let kind = match pending.request_type() {
                    VIRTIO_BLK_T_FLUSH => "block_flush",
                    VIRTIO_BLK_T_IN => "block_read",
                    VIRTIO_BLK_T_OUT => "block_write",
                    _ => "block_other",
                };
                crate::profiling::slow_wait(kind, start.elapsed());
            }
            let notify = self.transport.queue_mut(queue_index)?.add_used(
                memory,
                pending.chain.head,
                written,
            )?;
            if notify {
                self.transport.raise_used_interrupt();
            }
            Ok(true)
        } else {
            self.pending = Some(pending);
            self.report_space(true);
            Ok(false)
        }
    }

    /// Sample the *open disk's volume*, including headless runs. Retry the held
    /// request before consuming any newer request, preserving flush ordering.
    pub(crate) fn service_storage(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        resume: bool,
    ) -> Result<()> {
        let now = Instant::now();
        if !resume
            && self
                .last_space_check
                .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return Ok(());
        }
        self.last_space_check = Some(now);
        let available = self.host_available_bytes();
        if self.pending.is_some()
            && (resume
                || available.is_some_and(|bytes| bytes >= portwyn_core::DISK_SPACE_RETRY_BYTES))
        {
            let pending = self.pending.take().expect("checked held request");
            if self.execute_or_hold(memory, pending, 0)? {
                eprintln!("virtio block storage resumed; held request completed");
                self.resume_queue(memory)?;
            }
        }
        self.report_space(false);
        Ok(())
    }

    fn report_space(&mut self, force: bool) {
        let report = portwyn_core::DiskSpaceReport {
            available_bytes: self.host_available_bytes(),
            paused: self.pending.is_some(),
        };
        // Report pause changes and every change of the shown notice, which
        // moves in 0.1 GB steps. Nothing is logged while the Mac has ample space.
        let changed = self
            .last_report
            .is_none_or(|last| last.paused != report.paused || last.notice() != report.notice());
        if changed || (force && self.last_report.is_none_or(|last| !last.paused)) {
            eprintln!(
                "{}{}",
                portwyn_core::DISK_SPACE_PREFIX,
                serde_json::to_string(&report).expect("disk space report serializes")
            );
            if let Some(notice) = report.notice() {
                eprintln!("{notice}");
            }
            self.last_report = Some(report);
        }
    }

    fn process_request(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        pending: &PendingRequest,
    ) -> Option<u32> {
        let writable = &pending.chain.descriptors[pending.first_writable..];
        let request = &pending.request;
        let request_type = pending.request_type();
        let sector = pending.sector();
        let writable_bytes = descriptor_bytes(writable).expect("validated request capacity");

        #[cfg(test)]
        let fault = self.io_faults.pop_front().filter(|errno| *errno != 0);
        #[cfg(not(test))]
        let fault: Option<i32> = None;
        let result = if let Some(errno) = fault {
            Err(std::io::Error::from_raw_os_error(errno).into())
        } else {
            match request_type {
                VIRTIO_BLK_T_IN => {
                    let data_bytes = writable_bytes - 1;
                    self.read_request(memory, writable, sector, data_bytes)
                }
                VIRTIO_BLK_T_OUT => self.write_request(sector, &request[16..]),
                VIRTIO_BLK_T_FLUSH => self
                    .file
                    .sync_data()
                    .context("could not flush virtio block image")
                    .map(|()| 0),
                VIRTIO_BLK_T_DISCARD => self.discard_request(&request[16..]),
                _ => {
                    return Some(self.complete_status(memory, writable, VIRTIO_BLK_S_UNSUPP, 0));
                }
            }
        };
        self.finish_request(memory, pending, result)
    }

    /// Write the status byte for `result`. `None` means the Mac is out of
    /// space and the request must be held without any guest-visible result.
    fn finish_request(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        pending: &PendingRequest,
        result: Result<usize>,
    ) -> Option<u32> {
        let writable = &pending.chain.descriptors[pending.first_writable..];
        let (request_type, sector) = (pending.request_type(), pending.sector());
        match result {
            Ok(data_written) => {
                Some(self.complete_status(memory, writable, VIRTIO_BLK_S_OK, data_written))
            }
            Err(error) if storage_full(&error) => {
                if self.last_report.is_none_or(|report| !report.paused) {
                    eprintln!(
                        "virtio block holding request type {request_type}, sector {sector}: {error:#}"
                    );
                }
                None
            }
            Err(error) => {
                if error.downcast_ref::<std::io::Error>().is_some() {
                    eprintln_limited!("virtio block I/O failed: {error:#}");
                } else {
                    self.transport.warn_bad_request(&error);
                }
                Some(self.complete_status(memory, writable, VIRTIO_BLK_S_IOERR, 0))
            }
        }
    }

    fn complete_status(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        writable: &[Descriptor],
        status: u8,
        data_written: usize,
    ) -> u32 {
        if let Err(error) = write_status(memory, writable, status) {
            self.transport.warn_bad_request(&error);
            return 0;
        }
        u32::try_from(data_written + 1).expect("bounded block request")
    }

    fn read_request(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        writable: &[Descriptor],
        sector: u64,
        data_bytes: usize,
    ) -> Result<usize> {
        validate_data_length(data_bytes)?;
        let offset = self.disk_offset(sector, data_bytes)?;
        let mut data = vec![0_u8; data_bytes];
        self.file.read_exact_at(&mut data, offset)?;
        write_descriptor_prefix(memory, writable, &data)?;
        Ok(data_bytes)
    }

    fn write_request(&mut self, sector: u64, data: &[u8]) -> Result<usize> {
        validate_data_length(data.len())?;
        let offset = self.disk_offset(sector, data.len())?;
        if !self.spend_write_budget(data.len() as u64) {
            // Held like a host ENOSPC, before the Mac itself runs out.
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
                .context("keeping the Mac's free-space reserve");
        }
        self.file.write_all_at(data, offset)?;
        Ok(0)
    }

    /// Whether a write of `bytes` leaves the Mac at least
    /// `DISK_SPACE_RESERVE_BYTES` free. Overwrites of allocated blocks are
    /// counted too: the check is conservative and costs no extra syscall.
    fn spend_write_budget(&mut self, bytes: u64) -> bool {
        let now = Instant::now();
        let (sampled, left) = match self.write_budget {
            Some((sampled, left))
                if left >= bytes && now.duration_since(sampled) < Duration::from_secs(1) =>
            {
                (sampled, left)
            }
            _ => match self.host_available_bytes() {
                Some(available) => (
                    now,
                    available.saturating_sub(portwyn_core::DISK_SPACE_RESERVE_BYTES),
                ),
                None => return true,
            },
        };
        self.write_budget = left
            .checked_sub(bytes)
            .map(|remaining| (sampled, remaining));
        self.write_budget.is_some()
    }

    fn host_available_bytes(&self) -> Option<u64> {
        #[cfg(test)]
        if let Some(bytes) = self.available_override {
            return Some(bytes);
        }
        volume_available_bytes(&self.file)
    }

    /// Return the space of discarded ranges to the Mac by punching holes in
    /// the sparse disk file. Reads of a hole return zeros.
    fn discard_request(&mut self, segments: &[u8]) -> Result<usize> {
        for (start, length) in discard_ranges(segments, self.capacity_bytes)? {
            punch_hole(&self.file, start, length)?;
        }
        Ok(0)
    }

    fn disk_offset(&self, sector: u64, bytes: usize) -> Result<u64> {
        let offset = sector
            .checked_mul(SECTOR_SIZE)
            .context("virtio block sector offset overflows")?;
        let end = offset
            .checked_add(bytes as u64)
            .context("virtio block request range overflows")?;
        if end > self.capacity_bytes {
            bail!(
                "virtio block request ends at {end}, beyond capacity {}",
                self.capacity_bytes
            );
        }
        Ok(offset)
    }
}

fn read_request_chain(
    memory: &impl GuestAddressSpace,
    chain: &DescriptorChain,
) -> Result<(Vec<u8>, usize)> {
    let first_writable = chain
        .descriptors
        .iter()
        .position(|d| d.writable)
        .context("virtio block request has no writable status byte")?;
    let request = read_descriptors(memory, &chain.descriptors[..first_writable])?;
    if request.len() < 16 {
        bail!("virtio block request header is shorter than 16 bytes");
    }
    descriptor_bytes(&chain.descriptors[first_writable..])?;
    status_address(&chain.descriptors[first_writable..])?;
    Ok((request, first_writable))
}

fn storage_full(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| {
            matches!(
                e.kind(),
                std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
            )
        })
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn volume_available_bytes(file: &File) -> Option<u64> {
    use std::os::fd::AsRawFd;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: fstatvfs initializes the supplied structure on success. The
    // open file pins the volume, so renamed paths cannot select another disk.
    if unsafe { libc::fstatvfs(file.as_raw_fd(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: successful fstatvfs initialized stats.
    let stats = unsafe { stats.assume_init() };
    u64::from(stats.f_bavail).checked_mul(stats.f_frsize)
}

#[cfg(not(target_os = "macos"))]
fn volume_available_bytes(_file: &File) -> Option<u64> {
    None
}

/// Byte ranges to free for a discard request: each segment is
/// `{le64 sector; le32 num_sectors; le32 flags}`, trimmed inward to whole
/// 4 KiB blocks. Rejects out-of-range segments and unknown flags.
fn discard_ranges(segments: &[u8], capacity_bytes: u64) -> Result<Vec<(u64, u64)>> {
    if segments.is_empty()
        || !segments.len().is_multiple_of(DISCARD_SEGMENT_BYTES)
        || segments.len() / DISCARD_SEGMENT_BYTES > MAX_DISCARD_SEGMENTS as usize
    {
        bail!(
            "virtio block discard has {} bytes of segments",
            segments.len()
        );
    }
    let block = u64::from(DISCARD_ALIGNMENT_SECTORS) * SECTOR_SIZE;
    let mut ranges = Vec::new();
    for segment in segments.as_chunks::<DISCARD_SEGMENT_BYTES>().0 {
        let sector = u64::from_le_bytes(segment[0..8].try_into().unwrap());
        let sectors = u32::from_le_bytes(segment[8..12].try_into().unwrap());
        let flags = u32::from_le_bytes(segment[12..16].try_into().unwrap());
        if flags != 0 || sectors > MAX_DISCARD_SECTORS {
            bail!("virtio block discard segment has flags {flags:#x}, {sectors} sectors");
        }
        let start = sector
            .checked_mul(SECTOR_SIZE)
            .context("virtio block discard offset overflows")?;
        let end = start
            .checked_add(u64::from(sectors) * SECTOR_SIZE)
            .context("virtio block discard range overflows")?;
        if end > capacity_bytes {
            bail!("virtio block discard ends at {end}, beyond capacity {capacity_bytes}");
        }
        let (start, end) = (start.next_multiple_of(block), end / block * block);
        if end > start {
            ranges.push((start, end - start));
        }
    }
    Ok(ranges)
}

// macOS exposes hole punching only through fcntl(F_PUNCHHOLE).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn punch_hole(file: &File, offset: u64, length: u64) -> Result<()> {
    use std::os::fd::AsRawFd;
    let argument = libc::fpunchhole_t {
        fp_flags: 0,
        reserved: 0,
        fp_offset: libc::off_t::try_from(offset)?,
        fp_length: libc::off_t::try_from(length)?,
    };
    // SAFETY: the descriptor is open for writing and `argument` outlives the
    // call; F_PUNCHHOLE only reads it.
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PUNCHHOLE, &argument) };
    if result == -1 {
        return Err(std::io::Error::last_os_error())
            .context("could not free discarded virtio block space");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn punch_hole(_file: &File, _offset: u64, _length: u64) -> Result<()> {
    Ok(())
}

fn read_config(config: &[u8], offset: u64, size: usize) -> Result<u64> {
    if !matches!(size, 1 | 2 | 4) || !offset.is_multiple_of(size as u64) {
        bail!("invalid virtio block config access: offset={offset:#x}, size={size}");
    }
    let start: usize = offset
        .try_into()
        .context("config offset does not fit usize")?;
    let end = start.checked_add(size).context("config range overflows")?;
    if end > config.len() {
        bail!("virtio block config read exceeds the device configuration");
    }
    let mut value = [0_u8; 8];
    value[..size].copy_from_slice(&config[start..end]);
    Ok(u64::from_le_bytes(value))
}

fn descriptor_bytes(descriptors: &[Descriptor]) -> Result<usize> {
    descriptors.iter().try_fold(0_usize, |total, descriptor| {
        let length: usize = descriptor.length.try_into()?;
        let total = total
            .checked_add(length)
            .context("descriptor length overflow")?;
        if total > MAX_REQUEST_BYTES {
            bail!("virtio block request exceeds {MAX_REQUEST_BYTES} bytes");
        }
        Ok(total)
    })
}

fn read_descriptors(
    memory: &impl GuestAddressSpace,
    descriptors: &[Descriptor],
) -> Result<Vec<u8>> {
    let total = descriptor_bytes(descriptors)?;
    let mut result = Vec::with_capacity(total);
    for descriptor in descriptors {
        let length: usize = descriptor.length.try_into()?;
        let start = result.len();
        result.resize(start + length, 0);
        memory.read(descriptor.address, &mut result[start..])?;
    }
    Ok(result)
}

fn write_descriptor_prefix(
    memory: &mut impl GuestAddressSpace,
    descriptors: &[Descriptor],
    bytes: &[u8],
) -> Result<()> {
    let mut consumed = 0;
    for descriptor in descriptors {
        if consumed == bytes.len() {
            break;
        }
        let length: usize = descriptor.length.try_into()?;
        let count = length.min(bytes.len() - consumed);
        memory.write(descriptor.address, &bytes[consumed..consumed + count])?;
        consumed += count;
    }
    if consumed != bytes.len() {
        bail!("virtio descriptor chain is too short for block response");
    }
    Ok(())
}

fn write_status(
    memory: &mut impl GuestAddressSpace,
    writable: &[Descriptor],
    status: u8,
) -> Result<()> {
    memory.write(status_address(writable)?, &[status])
}

fn status_address(writable: &[Descriptor]) -> Result<u64> {
    let last = writable
        .last()
        .context("virtio block request has no status descriptor")?;
    if last.length == 0 || !last.writable {
        bail!("virtio block status descriptor is empty or read-only");
    }
    last.address
        .checked_add(u64::from(last.length) - 1)
        .context("virtio block status address overflows")
}

fn validate_data_length(bytes: usize) -> Result<()> {
    if bytes > MAX_REQUEST_BYTES || !bytes.is_multiple_of(SECTOR_SIZE_USIZE) {
        bail!("virtio block data length {bytes} is not a supported sector multiple");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek, SeekFrom, Write};

    use super::*;

    struct Memory(Vec<u8>);

    impl GuestAddressSpace for Memory {
        fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
            let start = usize::try_from(address)?;
            bytes.copy_from_slice(&self.0[start..start + bytes.len()]);
            Ok(())
        }
        fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
            let start = usize::try_from(address)?;
            self.0[start..start + bytes.len()].copy_from_slice(bytes);
            Ok(())
        }
    }

    fn fixture(path: &Path, kind: u32) -> (BlockDevice, Memory) {
        File::create(path).unwrap().set_len(32 << 20).unwrap();
        let mut device = BlockDevice::open(path).unwrap();
        let queue = device.transport.queue_mut(0).unwrap();
        queue.set_size(8).unwrap();
        queue.set_descriptor_low(0x1000).unwrap();
        queue.set_driver_low(0x2000).unwrap();
        queue.set_device_low(0x3000).unwrap();
        queue.set_ready(1).unwrap();
        let mut memory = Memory(vec![0; 0x10000]);
        for (index, address, length, flags, next) in [
            (
                0_u64,
                0x4000_u64,
                if kind == VIRTIO_BLK_T_OUT {
                    528_u32
                } else {
                    16
                },
                1_u16,
                1_u16,
            ),
            (1, 0x5000, 1, 2, 0),
        ] {
            let mut descriptor = address.to_le_bytes().to_vec();
            descriptor.extend(length.to_le_bytes());
            descriptor.extend(flags.to_le_bytes());
            descriptor.extend(next.to_le_bytes());
            memory.write(0x1000 + index * 16, &descriptor).unwrap();
        }
        memory.write(0x4000, &kind.to_le_bytes()).unwrap();
        memory.write(0x4010, &[0xa5; 512]).unwrap();
        memory.write(0x5000, &[0xff]).unwrap();
        memory.write(0x2002, &1_u16.to_le_bytes()).unwrap();
        (device, memory)
    }

    #[test]
    fn storage_batches_yield_and_resume_without_another_notification() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), 99);
        let count = QUEUE_SERVICE_BUDGET + 3;
        let queue = device.transport.queue_mut(0).unwrap();
        queue.set_ready(0).unwrap();
        queue.set_size(64).unwrap();
        queue.set_ready(1).unwrap();
        for i in 0..count {
            let request = 0x4000 + u64::try_from(i).unwrap() * 32;
            for (part, address, length, flags, next) in [
                (0, request, 16_u32, 1_u16, u16::try_from(2 * i + 1).unwrap()),
                (1, request + 16, 1_u32, 2_u16, 0_u16),
            ] {
                let mut descriptor = address.to_le_bytes().to_vec();
                descriptor.extend(length.to_le_bytes());
                descriptor.extend(flags.to_le_bytes());
                descriptor.extend(next.to_le_bytes());
                memory
                    .write(
                        0x1000 + u64::try_from(2 * i + part).unwrap() * 16,
                        &descriptor,
                    )
                    .unwrap();
            }
            memory.write(request, &99_u32.to_le_bytes()).unwrap();
            memory.write(request + 16, &[0xff]).unwrap();
            memory
                .write(
                    0x2004 + u64::try_from(i).unwrap() * 2,
                    &u16::try_from(2 * i).unwrap().to_le_bytes(),
                )
                .unwrap();
        }
        memory
            .write(0x2002, &u16::try_from(count).unwrap().to_le_bytes())
            .unwrap();
        device.process_queue(0, &mut memory).unwrap();
        let used = usize::from(u16::from_le_bytes(
            memory.0[0x3002..0x3004].try_into().unwrap(),
        ));
        assert!((1..=QUEUE_SERVICE_BUDGET).contains(&used));
        assert!(used < count);
        assert!(device.has_pending_work());
        for _ in 0..=count {
            device.service_pending_work(&mut memory).unwrap();
            if !device.has_pending_work() {
                break;
            }
        }
        assert!(!device.has_pending_work());
        assert_eq!(
            usize::from(u16::from_le_bytes(
                memory.0[0x3002..0x3004].try_into().unwrap()
            )),
            count
        );
        for i in 0..count {
            assert_eq!(memory.0[0x4000 + i * 32 + 16], VIRTIO_BLK_S_UNSUPP);
            assert_eq!(
                u32::from_le_bytes(memory.0[0x3004 + i * 8..0x3008 + i * 8].try_into().unwrap()),
                u32::try_from(i * 2).unwrap()
            );
        }
    }

    #[test]
    fn writes_and_flushes_hold_status_and_used_ring_until_resume() {
        for kind in [VIRTIO_BLK_T_OUT, VIRTIO_BLK_T_FLUSH, VIRTIO_BLK_T_IN] {
            for errno in [libc::ENOSPC, libc::EDQUOT] {
                let dir = tempfile::tempdir().unwrap();
                let (mut device, mut memory) = fixture(&dir.path().join("disk"), kind);
                device.io_faults.extend([errno, errno]);
                device.process_queue(0, &mut memory).unwrap();
                assert!(device.pending.is_some());
                assert!(!device.has_pending_work());
                assert_eq!(memory.0[0x5000], 0xff);
                assert_eq!(&memory.0[0x3002..0x3004], &[0, 0]);
                assert!(!device.interrupt_asserted());
                // Notifications while stalled must neither consume another
                // descriptor nor overwrite the saved payload.
                memory.write(0x4010, &[0xbb; 512]).unwrap();
                device.process_queue(0, &mut memory).unwrap();
                device.service_storage(&mut memory, true).unwrap();
                assert!(device.pending.is_some());
                assert!(!device.has_pending_work());
                assert_eq!(memory.0[0x5000], 0xff);
                device.service_storage(&mut memory, true).unwrap();
                assert!(device.pending.is_none());
                assert_eq!(memory.0[0x5000], VIRTIO_BLK_S_OK);
                assert_eq!(&memory.0[0x3002..0x3004], &[1, 0]);
                assert!(device.interrupt_asserted());
                // A redundant Resume cannot complete it twice.
                device.service_storage(&mut memory, true).unwrap();
                assert_eq!(&memory.0[0x3002..0x3004], &[1, 0]);
                if kind == VIRTIO_BLK_T_OUT {
                    device.file.seek(SeekFrom::Start(0)).unwrap();
                    let mut data = [0; 512];
                    device.file.read_exact(&mut data).unwrap();
                    assert_eq!(data, [0xa5; 512]);
                }
            }
        }
    }

    #[test]
    fn unrelated_errors_are_still_reported_and_nested_full_errors_are_recognized() {
        let error =
            anyhow::Error::new(std::io::Error::from_raw_os_error(libc::EDQUOT)).context("flush");
        assert!(storage_full(&error));
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_OUT);
        device.io_faults.push_back(libc::EIO);
        device.process_queue(0, &mut memory).unwrap();
        assert!(device.pending.is_none());
        assert_eq!(memory.0[0x5000], VIRTIO_BLK_S_IOERR);
        assert_eq!(&memory.0[0x3002..0x3004], &[1, 0]);
    }

    #[test]
    fn held_partial_write_is_replayed_before_the_next_flush() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_OUT);
        // Emulate the prefix left by a short host write followed by ENOSPC.
        device.file.write_all(&[0xa5; 256]).unwrap();
        // Publish a second, flush request behind the write.
        for (index, address, length, flags, next) in [
            (2_u64, 0x6000_u64, 16_u32, 1_u16, 3_u16),
            (3, 0x7000, 1, 2, 0),
        ] {
            let mut descriptor = address.to_le_bytes().to_vec();
            descriptor.extend(length.to_le_bytes());
            descriptor.extend(flags.to_le_bytes());
            descriptor.extend(next.to_le_bytes());
            memory.write(0x1000 + index * 16, &descriptor).unwrap();
        }
        memory
            .write(0x6000, &VIRTIO_BLK_T_FLUSH.to_le_bytes())
            .unwrap();
        memory.write(0x7000, &[0xff]).unwrap();
        memory.write(0x2006, &2_u16.to_le_bytes()).unwrap();
        memory.write(0x2002, &2_u16.to_le_bytes()).unwrap();
        device.io_faults.push_back(libc::ENOSPC);
        device.process_queue(0, &mut memory).unwrap();
        assert_eq!(memory.0[0x7000], 0xff);
        assert_eq!(&memory.0[0x3002..0x3004], &[0, 0]);
        // Retry succeeds, then the flush stalls. Only the write is completed.
        device.io_faults.extend([0, libc::ENOSPC]);
        // Zero is a test sentinel for an actual successful host operation.
        device.service_storage(&mut memory, true).unwrap();
        assert_eq!(memory.0[0x5000], VIRTIO_BLK_S_OK);
        assert_eq!(memory.0[0x7000], 0xff);
        assert_eq!(&memory.0[0x3002..0x3004], &[1, 0]);
        device.service_storage(&mut memory, true).unwrap();
        assert_eq!(memory.0[0x7000], VIRTIO_BLK_S_OK);
        assert_eq!(&memory.0[0x3002..0x3004], &[2, 0]);
        device.file.seek(SeekFrom::Start(0)).unwrap();
        let mut data = [0; 512];
        device.file.read_exact(&mut data).unwrap();
        assert_eq!(data, [0xa5; 512]);
    }

    #[test]
    fn returning_host_space_automatically_retries_a_held_request() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_OUT);
        assert!(
            volume_available_bytes(&device.file).unwrap() >= portwyn_core::DISK_SPACE_RETRY_BYTES
        );
        device.io_faults.push_back(libc::ENOSPC);
        device.process_queue(0, &mut memory).unwrap();
        device.service_storage(&mut memory, false).unwrap();
        assert!(device.pending.is_none());
        assert_eq!(memory.0[0x5000], VIRTIO_BLK_S_OK);
        assert_eq!(&memory.0[0x3002..0x3004], &[1, 0]);
    }

    #[test]
    fn writes_pause_before_the_mac_reaches_its_free_space_reserve() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_OUT);
        // Room for less than the 512-byte write above the reserve.
        device.available_override = Some(portwyn_core::DISK_SPACE_RESERVE_BYTES + 100);
        device.process_queue(0, &mut memory).unwrap();
        assert!(device.storage_paused());
        assert_eq!(&memory.0[0x3002..0x3004], &[0, 0]);
        // Resume alone can't write into the reserve.
        device.service_storage(&mut memory, true).unwrap();
        assert!(device.storage_paused());
        // Freed space continues the write without Resume.
        device.available_override = Some(portwyn_core::DISK_SPACE_RETRY_BYTES);
        device.last_space_check = None; // skip the once-a-second sampling wait
        device.service_storage(&mut memory, false).unwrap();
        assert!(!device.storage_paused());
        assert_eq!(memory.0[0x5000], VIRTIO_BLK_S_OK);
        assert_eq!(&memory.0[0x3002..0x3004], &[1, 0]);
    }

    #[test]
    fn reads_capacity_as_little_endian_config_words() {
        let capacity = 0x0102_0304_0506_0708_u64.to_le_bytes();
        assert_eq!(read_config(&capacity, 0, 4).unwrap(), 0x0506_0708);
        assert_eq!(read_config(&capacity, 4, 4).unwrap(), 0x0102_0304);
    }

    #[test]
    fn rejects_non_sector_sized_data() {
        assert!(validate_data_length(513).is_err());
        assert!(validate_data_length(4096).is_ok());
    }

    fn segment(sector: u64, sectors: u32, flags: u32) -> Vec<u8> {
        let mut bytes = sector.to_le_bytes().to_vec();
        bytes.extend(sectors.to_le_bytes());
        bytes.extend(flags.to_le_bytes());
        bytes
    }

    #[test]
    fn discard_frees_only_whole_blocks_inside_the_disk() {
        let capacity = 1024 * 1024;
        // Sectors 1..17 cover bytes 512..8704: only block 4096..8192 is whole.
        assert_eq!(
            discard_ranges(&segment(1, 16, 0), capacity).unwrap(),
            [(4096, 4096)]
        );
        let mut two = segment(0, 8, 0);
        two.extend(segment(8, 3, 0));
        assert_eq!(discard_ranges(&two, capacity).unwrap(), [(0, 4096)]);
        assert!(discard_ranges(&segment(2040, 16, 0), capacity).is_err());
        assert!(discard_ranges(&segment(0, 8, 1), capacity).is_err());
        assert!(discard_ranges(&[], capacity).is_err());
        assert!(discard_ranges(&[0; 15], capacity).is_err());
        assert!(discard_ranges(&segment(0, 8, 0).repeat(17), capacity).is_err());
    }

    #[test]
    fn config_offers_discard_limits_after_the_capacity() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(1 << 20)
            .unwrap();
        let device = BlockDevice::open(&path).unwrap();
        assert_eq!(device.read(0x100, 4).unwrap(), 2048);
        assert_eq!(
            device.read(0x100 + 36, 4).unwrap(),
            u64::from(MAX_DISCARD_SECTORS)
        );
        assert_eq!(device.read(0x100 + 40, 4).unwrap(), 16);
        assert_eq!(device.read(0x100 + 44, 4).unwrap(), 8);
    }

    #[test]
    fn config_offers_the_segment_limit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(1 << 20)
            .unwrap();
        let device = BlockDevice::open(&path).unwrap();
        assert_ne!(device.read(0x010, 4).unwrap() & VIRTIO_BLK_F_SEG_MAX, 0);
        assert_eq!(device.read(0x100 + 12, 4).unwrap(), 254);
    }

    fn describe(memory: &mut Memory, index: u64, address: u64, length: u32, flags: u16, next: u16) {
        let mut descriptor = address.to_le_bytes().to_vec();
        descriptor.extend(length.to_le_bytes());
        descriptor.extend(flags.to_le_bytes());
        descriptor.extend(next.to_le_bytes());
        memory.write(0x1000 + index * 16, &descriptor).unwrap();
    }

    fn used_count(memory: &Memory) -> u16 {
        u16::from_le_bytes(memory.0[0x3002..0x3004].try_into().unwrap())
    }

    /// Queue a read of `sectors` into 0x8000 as request `index`.
    fn post_read(memory: &mut Memory, index: u16, sector: u64, sectors: u32) {
        let header = 0x4000 + u64::from(index) * 32;
        let status = header + 16;
        memory
            .write(header, &VIRTIO_BLK_T_IN.to_le_bytes())
            .unwrap();
        memory.write(header + 8, &sector.to_le_bytes()).unwrap();
        memory.write(status, &[0xff]).unwrap();
        let first = u64::from(index) * 3;
        let next = |offset: u64| u16::try_from(first + offset).unwrap();
        let data = 0x8000 + u64::from(index) * 0x1000;
        describe(memory, first, header, 16, 1, next(1));
        describe(memory, first + 1, data, sectors * 512, 3, next(2));
        describe(memory, first + 2, status, 1, 2, 0);
        memory
            .write(0x2004 + u64::from(index) * 2, &next(0).to_le_bytes())
            .unwrap();
        memory.write(0x2002, &(index + 1).to_le_bytes()).unwrap();
    }

    fn read_fixture(path: &Path) -> (BlockDevice, Memory) {
        let (mut device, memory) = fixture(path, VIRTIO_BLK_T_IN);
        let queue = device.transport.queue_mut(0).unwrap();
        queue.set_ready(0).unwrap();
        queue.set_size(32).unwrap();
        queue.set_ready(1).unwrap();
        for sector in 0..64 {
            let mut data = [0; 512];
            data[0] = u8::try_from(sector).unwrap();
            device.file.write_all_at(&data, sector * 512).unwrap();
        }
        (device, memory)
    }

    #[test]
    fn reads_finish_on_their_threads_even_during_a_flush() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = read_fixture(&dir.path().join("disk"));
        let (woke, woken) = mpsc::channel();
        device
            .work_in_background(Arc::new(move || {
                let _ = woke.send(());
            }))
            .unwrap();
        // A flush whose result never comes stands for a slow one.
        let (_unfinished, results) = mpsc::channel();
        device.flush_worker.as_mut().unwrap().results = results;
        post_read(&mut memory, 0, 0, 1);
        memory
            .write(0x4000, &VIRTIO_BLK_T_FLUSH.to_le_bytes())
            .unwrap();
        for index in 1..6 {
            post_read(&mut memory, index, u64::from(index), 2);
        }
        start_reads(&mut device, &mut memory);
        assert_eq!(used_count(&memory), 0, "the caller waited for a read");
        while used_count(&memory) < 5 {
            if !device.has_pending_work() {
                woken.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            device.service_pending_work(&mut memory).unwrap();
        }
        for index in 1..6_u16 {
            let at = usize::from(index);
            assert_eq!(memory.0[0x4010 + at * 32], VIRTIO_BLK_S_OK);
            assert_eq!(usize::from(memory.0[0x8000 + at * 0x1000]), at);
            assert_eq!(usize::from(memory.0[0x8200 + at * 0x1000]), at + 1);
        }
        assert_eq!(memory.0[0x4010], 0xff, "the flush is still running");
        assert!(device.interrupt_asserted());
        assert!(!device.has_pending_work());
    }

    #[test]
    fn finished_reads_share_the_loop_with_other_devices() {
        struct SlowMemory(Memory);
        impl GuestAddressSpace for SlowMemory {
            fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
                self.0.read(address, bytes)
            }
            fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
                if bytes.len() >= 512 {
                    std::thread::sleep(QUEUE_SERVICE_TIME);
                }
                self.0.write(address, bytes)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = read_fixture(&dir.path().join("disk"));
        device.work_in_background(Arc::new(|| {})).unwrap();
        for index in 0..3 {
            post_read(&mut memory, index, 0, 1);
        }
        start_reads(&mut device, &mut memory);
        let readers = device.readers.as_mut().unwrap();
        let (finished, results) = mpsc::channel();
        for _ in 0..3 {
            finished.send(readers.results.recv().unwrap()).unwrap();
        }
        readers.results = results;
        let mut memory = SlowMemory(memory);
        for count in 1..=3 {
            device.service_pending_work(&mut memory).unwrap();
            assert_eq!(used_count(&memory.0), count);
            assert_eq!(device.has_pending_work(), count < 3);
        }
    }

    #[test]
    fn a_reset_drops_running_reads() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = read_fixture(&dir.path().join("disk"));
        device.work_in_background(Arc::new(|| {})).unwrap();
        for index in 0..6 {
            post_read(&mut memory, index, 0, 1);
        }
        start_reads(&mut device, &mut memory);
        assert_eq!(device.readers.as_ref().unwrap().in_flight, 6);
        device.write(0x70, 4, 0, &mut memory).unwrap();
        assert_eq!(device.readers.as_ref().unwrap().in_flight, 0);
        device.service_pending_work(&mut memory).unwrap();
        assert_eq!(used_count(&memory), 0);
    }

    #[test]
    fn malformed_request_returns_status_and_the_queue_keeps_running() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_FLUSH);
        describe(&mut memory, 0, 0x4000, 8, 1, 1);
        describe(&mut memory, 2, 0x4000, 16, 0, 0);
        describe(&mut memory, 3, 0x4100, 16, 1, 4);
        describe(&mut memory, 4, 0x5001, 1, 2, 0);
        memory.write(0x4100, &99_u32.to_le_bytes()).unwrap();
        memory.write(0x2006, &2_u16.to_le_bytes()).unwrap();
        memory.write(0x2008, &3_u16.to_le_bytes()).unwrap();
        memory.write(0x2002, &3_u16.to_le_bytes()).unwrap();
        device.process_queue(0, &mut memory).unwrap();
        while device.has_pending_work() {
            device.service_pending_work(&mut memory).unwrap();
        }
        assert_eq!(used_count(&memory), 3);
        assert_eq!(
            &memory.0[0x5000..0x5002],
            &[VIRTIO_BLK_S_IOERR, VIRTIO_BLK_S_UNSUPP]
        );
        assert_eq!(&memory.0[0x3010..0x3014], &[0; 4]);
    }

    #[test]
    fn requests_may_span_several_data_segments() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_OUT);
        // Write sector 3 from two separate 512-byte segments...
        memory.write(0x4008, &3_u64.to_le_bytes()).unwrap();
        memory.write(0x6000, &[0x11; 512]).unwrap();
        memory.write(0x7000, &[0x22; 512]).unwrap();
        describe(&mut memory, 0, 0x4000, 16, 1, 1);
        describe(&mut memory, 1, 0x6000, 512, 1, 2);
        describe(&mut memory, 2, 0x7000, 512, 1, 3);
        describe(&mut memory, 3, 0x5000, 1, 2, 0);
        // ...and read it back into two others.
        memory
            .write(0x4100, &VIRTIO_BLK_T_IN.to_le_bytes())
            .unwrap();
        memory.write(0x4108, &3_u64.to_le_bytes()).unwrap();
        describe(&mut memory, 4, 0x4100, 16, 1, 5);
        describe(&mut memory, 5, 0x8000, 512, 3, 6);
        describe(&mut memory, 6, 0x9000, 512, 3, 7);
        describe(&mut memory, 7, 0x5001, 1, 2, 0);
        memory.write(0x5001, &[0xff]).unwrap();
        memory.write(0x2006, &4_u16.to_le_bytes()).unwrap();
        memory.write(0x2002, &2_u16.to_le_bytes()).unwrap();

        device.process_queue(0, &mut memory).unwrap();
        // A slow first request may use up the batch's time budget.
        while device.has_pending_work() {
            device.service_pending_work(&mut memory).unwrap();
        }

        assert_eq!(used_count(&memory), 2);
        assert_eq!(&memory.0[0x5000..0x5002], &[VIRTIO_BLK_S_OK; 2]);
        assert_eq!(&memory.0[0x8000..0x8200], &[0x11; 512]);
        assert_eq!(&memory.0[0x9000..0x9200], &[0x22; 512]);
    }

    /// Take up the queue until nothing more can start. One pass can run out of
    /// its time on a busy Mac.
    fn serve(device: &mut BlockDevice, memory: &mut Memory) {
        device.process_queue(0, memory).unwrap();
        while device.has_pending_work() {
            device.service_pending_work(memory).unwrap();
        }
    }

    /// Start every queued read. None looks finished before this returns.
    fn start_reads(device: &mut BlockDevice, memory: &mut Memory) {
        let (_quiet, unfinished) = mpsc::channel();
        let results = std::mem::replace(&mut device.readers.as_mut().unwrap().results, unfinished);
        serve(device, memory);
        device.readers.as_mut().unwrap().results = results;
    }

    /// Swap where flush results are read from. With a quiet channel in place
    /// the flush looks unfinished, however fast the disk is.
    fn hold_flush(
        device: &mut BlockDevice,
        results: Receiver<std::io::Result<()>>,
    ) -> Receiver<std::io::Result<()>> {
        std::mem::replace(&mut device.flush_worker.as_mut().unwrap().results, results)
    }

    #[test]
    fn a_background_flush_holds_the_queue_but_not_the_caller() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_FLUSH);
        // A second, unsupported request queued behind the flush.
        memory.write(0x4100, &99_u32.to_le_bytes()).unwrap();
        memory.write(0x5001, &[0xff]).unwrap();
        describe(&mut memory, 2, 0x4100, 16, 1, 3);
        describe(&mut memory, 3, 0x5001, 1, 2, 0);
        memory.write(0x2006, &2_u16.to_le_bytes()).unwrap();
        memory.write(0x2002, &2_u16.to_le_bytes()).unwrap();
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        device
            .work_in_background(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }))
            .unwrap();

        let (_quiet, unfinished) = mpsc::channel();
        let results = hold_flush(&mut device, unfinished);
        serve(&mut device, &mut memory);

        // Nothing is published by the call that started the flush, and the
        // request behind it has not run.
        assert_eq!(used_count(&memory), 0);
        assert_eq!(&memory.0[0x5000..0x5002], &[0xff; 2]);
        assert!(device.flushing.is_some());
        assert!(!device.has_pending_work());
        assert!(!device.storage_paused());
        // A notification during the flush changes nothing either.
        serve(&mut device, &mut memory);
        assert_eq!(used_count(&memory), 0);
        hold_flush(&mut device, results);

        let deadline = Instant::now() + Duration::from_secs(10);
        while used_count(&memory) < 2 {
            assert!(Instant::now() < deadline, "the flush never completed");
            device.service_pending_work(&mut memory).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(memory.0[0x5000], VIRTIO_BLK_S_OK);
        assert_eq!(memory.0[0x5001], VIRTIO_BLK_S_UNSUPP);
        // Used-ring order is submission order: the flush, then its follower.
        assert_eq!(&memory.0[0x3004..0x3008], &0_u32.to_le_bytes());
        assert_eq!(&memory.0[0x300c..0x3010], &2_u32.to_le_bytes());
        assert!(device.interrupt_asserted());
        assert!(!device.has_pending_work());
        drop(device); // The wake can come after the result.
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_flush_the_mac_refuses_is_not_reported_as_done() {
        for background in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_FLUSH);
            // A pipe can't be synced.
            let (_reader, writer) = std::io::pipe().unwrap();
            let pipe = Arc::new(File::from(std::os::fd::OwnedFd::from(writer)));
            assert!(pipe.sync_data().is_err());
            if background {
                device.flush_worker = Some(FlushWorker::spawn(pipe, Arc::new(|| {})).unwrap());
            } else {
                device.file = pipe;
            }
            serve(&mut device, &mut memory);

            let deadline = Instant::now() + Duration::from_secs(10);
            while used_count(&memory) < 1 {
                assert!(Instant::now() < deadline, "the flush never completed");
                device.service_pending_work(&mut memory).unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(memory.0[0x5000], VIRTIO_BLK_S_IOERR);
        }
    }

    #[test]
    fn reads_in_flight_are_limited_by_size_as_well_as_number() {
        let dir = tempfile::tempdir().unwrap();
        let (mut device, _) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_IN);
        device.work_in_background(Arc::new(|| {})).unwrap();
        let readers = device.readers.as_mut().unwrap();
        for (in_flight, bytes, full) in [
            (1, READ_BYTES_IN_FLIGHT - 1, false),
            (1, READ_BYTES_IN_FLIGHT, true),
            (READS_IN_FLIGHT, 0, true),
        ] {
            (readers.in_flight, readers.bytes_in_flight) = (in_flight, bytes);
            assert_eq!(readers.full(), full, "{in_flight} reads, {bytes} bytes");
        }
        (readers.in_flight, readers.bytes_in_flight) = (0, 0);
    }

    #[test]
    fn a_reset_waits_for_a_running_flush() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_FLUSH);
        device.work_in_background(Arc::new(|| {})).unwrap();
        let (finish, unfinished) = mpsc::channel();
        let results = hold_flush(&mut device, unfinished);
        serve(&mut device, &mut memory);
        assert!(device.flushing.is_some());

        let finished = AtomicBool::new(false);
        let done = &finished;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let result = results.recv().unwrap();
                std::thread::sleep(Duration::from_millis(50));
                done.store(true, Ordering::SeqCst);
                finish.send(result).unwrap();
            });
            device.write(0x070, 4, 0, &mut memory).unwrap();
            assert!(finished.load(Ordering::SeqCst));
        });

        assert!(device.flushing.is_none());
        // The cancelled request is never published, and a later flush starts
        // from a clean worker.
        device.service_pending_work(&mut memory).unwrap();
        assert_eq!(used_count(&memory), 0);
        assert_eq!(memory.0[0x5000], 0xff);
    }

    #[test]
    fn a_kick_during_a_flush_is_asked_for_and_served_after_it() {
        const AVAIL_EVENT: usize = 0x3000 + 4 + 8 * 8;
        let dir = tempfile::tempdir().unwrap();
        let (mut device, mut memory) = fixture(&dir.path().join("disk"), VIRTIO_BLK_T_FLUSH);
        device
            .transport
            .queue_mut(0)
            .unwrap()
            .set_notification_features(true, true);
        device.work_in_background(Arc::new(|| {})).unwrap();
        let (_quiet, unfinished) = mpsc::channel();
        let results = hold_flush(&mut device, unfinished);
        serve(&mut device, &mut memory);
        assert!(device.flushing.is_some());
        assert_eq!(used_count(&memory), 0);

        // The queue ran dry, so the next descriptor brings a kick.
        let event = u16::from_le_bytes(memory.0[AVAIL_EVENT..AVAIL_EVENT + 2].try_into().unwrap());
        assert_eq!(event, 1);
        memory.write(0x4100, &99_u32.to_le_bytes()).unwrap();
        memory.write(0x5001, &[0xff]).unwrap();
        describe(&mut memory, 2, 0x4100, 16, 1, 3);
        describe(&mut memory, 3, 0x5001, 1, 2, 0);
        memory.write(0x2006, &2_u16.to_le_bytes()).unwrap();
        memory.write(0x2002, &2_u16.to_le_bytes()).unwrap();
        serve(&mut device, &mut memory);
        assert!(device.after_flush.is_some());
        assert_eq!(used_count(&memory), 0);
        hold_flush(&mut device, results);

        let deadline = Instant::now() + Duration::from_secs(10);
        while used_count(&memory) < 2 {
            assert!(Instant::now() < deadline, "flush did not resume the queue");
            device.service_pending_work(&mut memory).unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            &memory.0[0x5000..0x5002],
            &[VIRTIO_BLK_S_OK, VIRTIO_BLK_S_UNSUPP]
        );
        assert_eq!(
            &memory.0[AVAIL_EVENT..AVAIL_EVENT + 2],
            &2_u16.to_le_bytes()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn punched_hole_reads_zeros_and_releases_space() {
        use std::os::unix::fs::MetadataExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk");
        std::fs::write(&path, vec![0xa5_u8; 4 << 20]).unwrap();
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.sync_all().unwrap();
        let before = file.metadata().unwrap().blocks();
        punch_hole(&file, 1 << 20, 2 << 20).unwrap();
        file.sync_all().unwrap();
        assert!(file.metadata().unwrap().blocks() < before);
        let mut data = vec![0_u8; 4 << 20];
        file.seek(SeekFrom::Start(0)).unwrap();
        file.read_exact(&mut data).unwrap();
        assert!(data[..1 << 20].iter().all(|byte| *byte == 0xa5));
        assert!(data[1 << 20..3 << 20].iter().all(|byte| *byte == 0));
        assert!(data[3 << 20..].iter().all(|byte| *byte == 0xa5));
    }
}
