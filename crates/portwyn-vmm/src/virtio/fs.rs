//! virtio-fs device: shares Mac folders with the guest as a FUSE
//! passthrough filesystem.
//!
//! The guest kernel's `virtiofs` driver sends FUSE requests over the request
//! queue. One thread (`FuseServer::run`) answers them against the host folders in
//! the order Linux sent them and publishes the replies itself. The device lock
//! is never held during file work, so a slow or sleeping volume holds up
//! shared folders but not the device loop.
//!
//! One device carries every share. Its root is a synthetic, read-only
//! directory with one entry per share, so shares are added and removed while
//! the guest runs by replacing the table (`FuseServer::set_shares`); the guest
//! sees the change once its one-second entry cache expires. Nothing can be
//! created, removed or renamed in that root, so the guest can never delete a
//! shared Mac folder itself.
//!
//! Containment: every node is `<share>/<path>`. When a share is resolved its
//! canonical root is opened once and that directory descriptor is pinned.
//! Every operation walks from the pinned descriptor one component at a time
//! (`portwyn_core::beneath`: `openat` with `O_DIRECTORY | O_NOFOLLOW`, plus
//! macOS `O_NOFOLLOW_ANY`) to the parent directory, then acts on the final
//! name relative to that parent descriptor: `fstatat(AT_SYMLINK_NOFOLLOW)`,
//! `openat(O_NOFOLLOW)`, `mkdirat`, `unlinkat`, `renameat`, `linkat`,
//! `symlinkat`, `readlinkat` and a no-follow chmod. No host path name is
//! resolved twice, so a symlink the guest created, or a parent a host tool
//! swaps for one between a check and the operation, cannot redirect it
//! outside the share; the swap fails with `ELOOP`. Symlinks inside the share
//! still work: the guest kernel resolves them itself, in its own namespace.
//!
//! Share roots: the pinned descriptor follows the selected folder if it is
//! renamed on the Mac. `ShareWatcher` re-checks each root path's identity
//! twice a second, on threads of its own: a volume that is gone holds up shared
//! folders only once Linux uses it. When the path now names another directory (the folder was
//! deleted, replaced or moved away) the share is resolved again and treated
//! exactly like repointing it in Settings: open handles and nodes of the old
//! root are revoked, so no operation crosses from one root to another.
//!
//! User shares (any share Portwyn doesn't serve itself) refuse guest symlinks
//! whose target is absolute, climbs above the share root, or climbs after a
//! normal component (which may itself be a link), so a Mac program following
//! them stays inside the folder. Renames and hard links that move a link to
//! a shallower directory re-check it. They also refuse writes and
//! creates that would leave the Mac volume with less than
//! [`USER_SHARE_RESERVE`] free; app-owned shares have their own quotas.
//!
//! Ownership: Mac owners have no meaning in the guest, so every file is
//! presented as owned by the desktop account (uid/gid 1000); ownership
//! changes are accepted and ignored. Setuid and setgid bits are masked, and
//! a read-only share clears the write bits it reports.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    ffi::{OsStr, OsString},
    fs::{self, File},
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileExt, MetadataExt},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use portwyn_core::{SHARED_FOLDERS_TAG, SharedFolder, beneath, is_reserved_share_name};
use rustix::fs::{AtFlags, Mode, OFlags};

use super::queue::read_descriptor_prefix;
use super::{Descriptor, DescriptorChain, GuestAddressSpace, MmioAction, MmioTransport};

#[path = "fs_nodes.rs"]
mod nodes;
#[path = "fs_quota.rs"]
mod quota;

const DEVICE_ID: u32 = 26;
const HIPRIO_QUEUE_SIZE: u16 = 128;
// The guest bounds each request's page count by the request-queue size, so a
// larger queue allows larger reads and writes per request.
const REQUEST_QUEUE_SIZE: u16 = 1024;
const TAG_BYTES: usize = 36;
const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const MAX_WRITE: u32 = 1024 * 1024;
const QUEUE_SERVICE_BUDGET: usize = 16;
const QUEUE_SERVICE_TIME: Duration = Duration::from_millis(1);
/// Requests handed to the share thread and not yet answered.
const REQUESTS_IN_FLIGHT: usize = 16;
const BYTES_IN_FLIGHT: usize = 8 * 1024 * 1024;
/// How long a stopping VM waits for writes Linux already handed over.
const STOP_WAIT: Duration = Duration::from_secs(2);

const GUEST_OWNER: u32 = 1000;
const ROOT_NODE: u64 = 1;
const TTL: Duration = Duration::from_secs(1);

const IN_HEADER: usize = 40;
const OUT_HEADER: usize = 16;

/// Free space a write or create in a user share leaves on the Mac volume.
const USER_SHARE_RESERVE: u64 = 2 << 30;
/// Entries a rename to a shallower directory scans for links before `EXDEV`.
const LINK_SCAN_BUDGET: usize = 4096;
/// How long a user share's free-space reading is reused; growth in between is
/// debited from it.
const USER_SPACE_REFRESH: Duration = Duration::from_secs(1);

// FUSE opcodes (include/uapi/linux/fuse.h).
const LOOKUP: u32 = 1;
const FORGET: u32 = 2;
const GETATTR: u32 = 3;
const SETATTR: u32 = 4;
const READLINK: u32 = 5;
const SYMLINK: u32 = 6;
const MKNOD: u32 = 8;
const MKDIR: u32 = 9;
const UNLINK: u32 = 10;
const RMDIR: u32 = 11;
const RENAME: u32 = 12;
const LINK: u32 = 13;
const OPEN: u32 = 14;
const READ: u32 = 15;
const WRITE: u32 = 16;
const STATFS: u32 = 17;
const RELEASE: u32 = 18;
const FSYNC: u32 = 20;
const FLUSH: u32 = 25;
const INIT: u32 = 26;
const OPENDIR: u32 = 27;
const READDIR: u32 = 28;
const RELEASEDIR: u32 = 29;
const FSYNCDIR: u32 = 30;
const ACCESS: u32 = 34;
const CREATE: u32 = 35;
const INTERRUPT: u32 = 36;
const DESTROY: u32 = 38;
const BATCH_FORGET: u32 = 42;
const RENAME2: u32 = 45;
const SYNCFS: u32 = 50;

const FUSE_KERNEL_VERSION: u32 = 7;
const FUSE_KERNEL_MINOR_VERSION: u32 = 31;
const FUSE_ASYNC_READ: u32 = 1 << 0;
const FUSE_BIG_WRITES: u32 = 1 << 5;
const FUSE_AUTO_INVAL_DATA: u32 = 1 << 12;
const FUSE_MAX_PAGES: u32 = 1 << 22;
const FOPEN_KEEP_CACHE: u32 = 1 << 1;
const FUSE_GETATTR_FH: u32 = 1 << 0;

const FATTR_MODE: u32 = 1 << 0;
const FATTR_SIZE: u32 = 1 << 3;
const FATTR_ATIME: u32 = 1 << 4;
const FATTR_MTIME: u32 = 1 << 5;
const FATTR_FH: u32 = 1 << 6;
const FATTR_ATIME_NOW: u32 = 1 << 7;
const FATTR_MTIME_NOW: u32 = 1 << 8;

// Linux open(2) flags as the guest encodes them (arm64 uses the generic set).
const LINUX_O_ACCMODE: u32 = 0o3;
const LINUX_O_WRONLY: u32 = 0o1;
const LINUX_O_RDWR: u32 = 0o2;
const LINUX_O_EXCL: u32 = 0o200;
const LINUX_O_TRUNC: u32 = 0o1000;
const RENAME_NOREPLACE: u32 = 1 << 0;
const LINUX_W_OK: u32 = 2;

const S_IFMT: u32 = 0o170_000;
const S_IFREG: u32 = 0o100_000;
const S_IFDIR: u32 = 0o040_000;
const S_IFLNK: u32 = 0o120_000;

// Linux errno values sent back to the guest.
const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const EIO: i32 = 5;
const ENXIO: i32 = 6;
const EBADF: i32 = 9;
const ENOMEM: i32 = 12;
const EMFILE: i32 = 24;
const EEXIST: i32 = 17;
const EXDEV: i32 = 18;
const EINVAL: i32 = 22;
const EFBIG: i32 = 27;
const ENOSPC: i32 = 28;
const EROFS: i32 = 30;
const ENOSYS: i32 = 38;
const EPROTO: i32 = 71;
const EOVERFLOW: i32 = 75;

type Reply = std::result::Result<Vec<u8>, i32>;
type SyncResult = std::result::Result<(), i32>;
type Wake = Box<dyn Fn() + Send + Sync>;

struct FileSync {
    file: File,
    datasync: bool,
}

impl FileSync {
    fn run(self) -> SyncResult {
        let result = if self.datasync {
            self.file.sync_data()
        } else {
            self.file.sync_all()
        };
        result.map_err(|error| errno(&error))
    }
}

enum FuseReply {
    Immediate(Vec<u8>),
    Sync { unique: u64, job: FileSync },
}

type Shares = BTreeMap<OsString, Share>;

enum ShareJob {
    Request { id: u64, request: Vec<u8> },
    Reset,
    Shares(Shares),
}

/// A request the share thread has, in the order it was handed over.
struct InFlight {
    id: u64,
    queue: u16,
    head: u16,
    writable: Vec<Descriptor>,
    /// Set when Linux expects a reply.
    unique: Option<u64>,
    bytes: usize,
}

/// The device, shared by the device loop and the share thread.
pub(crate) struct SharedFolders {
    device: Arc<Mutex<FsDevice>>,
    /// Closes when the share thread ends.
    ended: Receiver<()>,
}

impl SharedFolders {
    pub(crate) fn lock(&self) -> MutexGuard<'_, FsDevice> {
        lock(&self.device)
    }
}

fn lock(device: &Mutex<FsDevice>) -> MutexGuard<'_, FsDevice> {
    device.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for SharedFolders {
    /// Not joined: the thread may be waiting for a volume that is gone.
    fn drop(&mut self) {
        self.lock().jobs = None;
        let _ = self.ended.recv_timeout(STOP_WAIT);
        // Guest memory goes away next.
        self.lock().in_flight.clear();
    }
}

/// Fails the requests of a share thread that stopped.
struct FailRest<M: GuestAddressSpace>(Arc<Mutex<FsDevice>>, M);

impl<M: GuestAddressSpace> Drop for FailRest<M> {
    fn drop(&mut self) {
        lock(&self.0).fail_all(&mut self.1);
    }
}

impl SharedFolders {
    /// Run `serve` on the share thread. It gives each request's reply to the
    /// function it is passed.
    fn start(
        memory: impl GuestAddressSpace + Send + 'static,
        serve: impl FnOnce(&Receiver<ShareJob>, &mut dyn FnMut(u64, Option<Vec<u8>>)) + Send + 'static,
    ) -> Result<Self> {
        let (jobs, queue) = mpsc::channel();
        let (running, ended) = mpsc::channel();
        let device = Arc::new(Mutex::new(FsDevice::new(jobs)));
        let shared = Arc::clone(&device);
        std::thread::Builder::new()
            .name("portwyn-shares".into())
            .spawn(move || {
                let _running = running;
                let mut rest = FailRest(shared, memory);
                serve(&queue, &mut |id, reply| {
                    lock(&rest.0).answer(&mut rest.1, id, reply.as_deref());
                });
            })
            .context("could not start the shared-folder thread")?;
        Ok(Self { device, ended })
    }
}

impl FuseServer {
    fn start(self, memory: impl GuestAddressSpace + Send + 'static) -> Result<SharedFolders> {
        SharedFolders::start(memory, move |jobs, answer| self.run(jobs, answer))
    }

    fn run(mut self, jobs: &Receiver<ShareJob>, answer: &mut dyn FnMut(u64, Option<Vec<u8>>)) {
        for job in jobs {
            match job {
                ShareJob::Request { id, request } => answer(id, self.serve(&request)),
                ShareJob::Reset => self.reset(),
                ShareJob::Shares(shares) => self.set_shares(shares),
            }
        }
    }

    fn serve(&mut self, request: &[u8]) -> Option<Vec<u8>> {
        Some(match self.handle(request)? {
            FuseReply::Immediate(response) => response,
            FuseReply::Sync { unique, job } => reply(unique, -job.run().err().unwrap_or(0), &[]),
        })
    }
}

pub(crate) struct FsDevice {
    transport: MmioTransport,
    config: [u8; TAG_BYTES + 4],
    jobs: Option<Sender<ShareJob>>,
    wake: Option<Wake>,
    in_flight: VecDeque<InFlight>,
    next_id: u64,
    queue_service_pending: [bool; 2],
}

impl SharedFolders {
    /// Share `folders` under the one shared-folders tag. Every folder must
    /// exist at boot; each is canonicalized so containment checks never
    /// depend on symlinks above a share. `list` is the file Portwyn.app
    /// rewrites when Settings change.
    pub(crate) fn new(
        folders: &[SharedFolder],
        list: Option<&Path>,
        guest_page_bytes: u32,
        memory: impl GuestAddressSpace + Send + 'static,
    ) -> Result<Self> {
        let (shares, problems) = resolve_shares(folders);
        if let Some(problem) = problems.first() {
            bail!("{problem}");
        }
        let mut server = FuseServer::new(guest_page_bytes);
        server.set_shares(shares.clone());
        let started = server.start(memory)?;
        if let Some(list) = list {
            let device = Arc::downgrade(&started.device);
            ShareWatcher::new(list, folders, shares)
                .start(move |shares| submit(&device, shares))?;
        }
        Ok(started)
    }
}

impl FsDevice {
    fn new(jobs: Sender<ShareJob>) -> Self {
        let tag = SHARED_FOLDERS_TAG.as_bytes();
        let mut config = [0_u8; TAG_BYTES + 4];
        config[..tag.len()].copy_from_slice(tag);
        config[TAG_BYTES..].copy_from_slice(&1_u32.to_le_bytes());
        Self {
            transport: MmioTransport::new(DEVICE_ID, 0, &[HIPRIO_QUEUE_SIZE, REQUEST_QUEUE_SIZE]),
            config,
            jobs: Some(jobs),
            wake: None,
            in_flight: VecDeque::new(),
            next_id: 0,
            queue_service_pending: [false; 2],
        }
    }

    /// Called on the share thread when a full queue can go on.
    pub(crate) fn install_wake(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }

    pub(crate) fn read(&self, offset: u64, size: usize) -> Result<u64> {
        if offset < 0x100 {
            return Ok(u64::from(self.transport.read(offset, size)?));
        }
        let start = usize::try_from(offset - 0x100).context("config offset does not fit")?;
        if !matches!(size, 1 | 2 | 4) || start + size > self.config.len() {
            bail!("invalid virtio-fs config read: offset={offset:#x}, size={size}");
        }
        let mut value = [0_u8; 8];
        value[..size].copy_from_slice(&self.config[start..start + size]);
        Ok(u64::from_le_bytes(value))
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
                .warn_bad_request(&"virtio-fs configuration is read-only");
            return Ok(());
        }
        match self.transport.guest_write(offset, size, value) {
            MmioAction::None => {}
            MmioAction::Reset => {
                self.in_flight.clear();
                let _ = self.submit(ShareJob::Reset);
                self.queue_service_pending = [false; 2];
            }
            MmioAction::Notify(queue_index) => self.process_queue(queue_index, memory)?,
        }
        if offset == 0x044 && size == 4 && value == 0 {
            for queue in 0..2 {
                if !self.transport.queue_ready(queue)? {
                    self.queue_service_pending[usize::from(queue)] = false;
                    self.in_flight.retain(|request| request.queue != queue);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn interrupt_line(&self) -> std::sync::Arc<super::InterruptLine> {
        std::sync::Arc::clone(self.transport.interrupt_line())
    }

    pub(crate) fn has_pending_work(&self) -> bool {
        self.queue_service_pending.contains(&true) && !self.full()
    }

    fn full(&self) -> bool {
        self.in_flight.len() >= REQUESTS_IN_FLIGHT
            || self
                .in_flight
                .iter()
                .map(|request| request.bytes)
                .sum::<usize>()
                >= BYTES_IN_FLIGHT
    }

    fn submit(&self, job: ShareJob) -> bool {
        self.jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(job).is_ok())
    }

    pub(crate) fn service_pending_work(
        &mut self,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        for queue in 0..2 {
            if self.queue_service_pending[usize::from(queue)] {
                self.process_queue(queue, memory)?;
            }
        }
        Ok(())
    }

    /// Publish the reply to the oldest request, unless a reset or a stopped
    /// queue dropped it.
    fn answer(&mut self, memory: &mut impl GuestAddressSpace, id: u64, reply: Option<&[u8]>) {
        if self
            .in_flight
            .front()
            .is_none_or(|request| request.id != id)
        {
            return;
        }
        let request = self.in_flight.pop_front().expect("checked request");
        let written = reply.map_or(0, |reply| {
            self.write_reply(memory, &request.writable, reply)
        });
        if let Err(error) =
            self.transport
                .complete_request(memory, request.queue, request.head, written)
        {
            self.transport.warn_bad_request(&error);
        }
        if self.has_pending_work()
            && let Some(wake) = &self.wake
        {
            wake();
        }
    }

    fn fail_all(&mut self, memory: &mut impl GuestAddressSpace) {
        while let Some(request) = self.in_flight.front() {
            let (id, unique) = (request.id, request.unique);
            let failed = unique.map(|unique| reply(unique, -EIO, &[]));
            self.answer(memory, id, failed.as_deref());
        }
    }

    fn process_queue(
        &mut self,
        queue_index: u16,
        memory: &mut impl GuestAddressSpace,
    ) -> Result<()> {
        let index = usize::from(queue_index);
        *self
            .queue_service_pending
            .get_mut(index)
            .context("unknown virtio-fs queue")? = false;
        let started = Instant::now();
        for _ in 0..QUEUE_SERVICE_BUDGET {
            if self.full() {
                break;
            }
            let Some(chain) = self
                .transport
                .queue_mut(queue_index)?
                .pop_available(memory)?
            else {
                return Ok(());
            };
            if let Some(written) = self.process_chain(queue_index, memory, &chain) {
                self.transport
                    .complete_request(memory, queue_index, chain.head, written)?;
            }
            if started.elapsed() >= QUEUE_SERVICE_TIME {
                break;
            }
        }
        self.queue_service_pending[index] = true;
        Ok(())
    }

    /// Hand a request to the share thread, or answer a bad one with the
    /// number of bytes written.
    fn process_chain(
        &mut self,
        queue: u16,
        memory: &mut impl GuestAddressSpace,
        chain: &DescriptorChain,
    ) -> Option<u32> {
        let split = chain
            .descriptors
            .iter()
            .position(|descriptor| descriptor.writable)
            .unwrap_or(chain.descriptors.len());
        let (readable, writable) = chain.descriptors.split_at(split);
        let capacity: u64 = writable.iter().map(|d| u64::from(d.length)).sum();
        let request = match read_descriptors(memory, readable) {
            Ok(request) => request,
            Err(error) => {
                self.transport.warn_bad_request(&error);
                let mut header = [0; IN_HEADER];
                let written = if read_descriptor_prefix(memory, readable, &mut header).is_ok()
                    && !no_reply(u32::from_le_bytes(header[4..8].try_into().unwrap()))
                {
                    let unique = u64::from_le_bytes(header[8..16].try_into().unwrap());
                    self.write_reply(memory, writable, &reply(unique, -EIO, &[]))
                } else {
                    0
                };
                return Some(written);
            }
        };
        let expects_reply = request.len() >= IN_HEADER
            && !no_reply(u32::from_le_bytes(request[4..8].try_into().unwrap()));
        if request.len() < IN_HEADER || (capacity < OUT_HEADER as u64 && expects_reply) {
            self.transport
                .warn_bad_request(&"missing FUSE request or reply header");
            return Some(0);
        }
        let unique = expects_reply.then(|| u64::from_le_bytes(request[8..16].try_into().unwrap()));
        let bytes = request.len()
            + usize::try_from(capacity)
                .map_or(MAX_REQUEST_BYTES, |bytes| bytes.min(MAX_REQUEST_BYTES));
        let id = self.next_id;
        self.next_id += 1;
        if !self.submit(ShareJob::Request { id, request }) {
            return Some(unique.map_or(0, |unique| {
                self.write_reply(memory, writable, &reply(unique, -EIO, &[]))
            }));
        }
        self.in_flight.push_back(InFlight {
            id,
            queue,
            head: chain.head,
            writable: writable.to_vec(),
            unique,
            bytes,
        });
        None
    }

    fn write_reply(
        &mut self,
        memory: &mut impl GuestAddressSpace,
        writable: &[Descriptor],
        response: &[u8],
    ) -> u32 {
        let capacity: u64 = writable.iter().map(|d| u64::from(d.length)).sum();
        let fallback;
        let response = if response.len() as u64 > capacity {
            self.transport
                .warn_bad_request(&"FUSE reply exceeds guest buffer");
            if capacity < OUT_HEADER as u64 {
                return 0;
            }
            let unique = u64::from_le_bytes(response[8..16].try_into().expect("reply header"));
            fallback = reply(unique, -EIO, &[]);
            &fallback
        } else {
            response
        };
        if let Err(error) = write_descriptors(memory, writable, response) {
            self.transport.warn_bad_request(&error);
            return 0;
        }
        u32::try_from(response.len()).expect("bounded FUSE reply")
    }
}

fn no_reply(opcode: u32) -> bool {
    matches!(opcode, FORGET | BATCH_FORGET | INTERRUPT)
}

fn descriptor_bytes(descriptors: &[Descriptor]) -> Result<usize> {
    descriptors.iter().try_fold(0_usize, |total, descriptor| {
        let total = total
            .checked_add(usize::try_from(descriptor.length)?)
            .context("descriptor length overflow")?;
        if total > MAX_REQUEST_BYTES {
            bail!("virtio-fs request exceeds {MAX_REQUEST_BYTES} bytes");
        }
        Ok(total)
    })
}

fn read_descriptors(
    memory: &impl GuestAddressSpace,
    descriptors: &[Descriptor],
) -> Result<Vec<u8>> {
    let mut bytes = vec![0_u8; descriptor_bytes(descriptors)?];
    read_descriptor_prefix(memory, descriptors, &mut bytes)?;
    Ok(bytes)
}

fn write_descriptors(
    memory: &mut impl GuestAddressSpace,
    descriptors: &[Descriptor],
    bytes: &[u8],
) -> Result<()> {
    let mut consumed = 0;
    for descriptor in descriptors {
        if consumed == bytes.len() {
            break;
        }
        let count = usize::try_from(descriptor.length)?.min(bytes.len() - consumed);
        memory.write(descriptor.address, &bytes[consumed..consumed + count])?;
        consumed += count;
    }
    Ok(())
}

/// Hand over a new table, if there is one. False once the device is gone.
fn submit(device: &Weak<Mutex<FsDevice>>, shares: Option<Shares>) -> bool {
    device.upgrade().is_some_and(|device| {
        let device = lock(&device);
        match shares {
            Some(shares) => device.submit(ShareJob::Shares(shares)),
            None => device.jobs.is_some(),
        }
    })
}

/// Follows the share-list file Portwyn.app rewrites when Settings change, and
/// folders that are moved, replaced or back on the Mac. Looks twice a second. A
/// look at the folders has its own thread, because it can wait for a volume that
/// is gone. The next look waits for it; a change in Settings does not.
struct ShareWatcher {
    path: PathBuf,
    seen: Option<(SystemTime, u64)>,
    /// A list observed but temporarily unreadable, and when to retry it.
    retry: Option<((SystemTime, u64), Instant)>,
    folders: Vec<SharedFolder>,
    /// What `folders` last resolved to.
    shares: Shares,
    /// `folders` has changed since.
    changed: bool,
    looking: Option<Receiver<Option<Shares>>>,
}

impl ShareWatcher {
    const INTERVAL: Duration = Duration::from_millis(500);

    fn new(path: &Path, folders: &[SharedFolder], shares: Shares) -> Self {
        Self {
            path: path.to_owned(),
            seen: Self::stamp(path),
            retry: None,
            folders: folders.to_vec(),
            shares,
            changed: false,
            looking: None,
        }
    }

    /// `submit` gets each new table, and says whether to go on.
    fn start(mut self, submit: impl Fn(Option<Shares>) -> bool + Send + 'static) -> Result<()> {
        std::thread::Builder::new()
            .name("portwyn-share-list".into())
            .spawn(move || {
                while submit(self.look()) {
                    std::thread::sleep(Self::INTERVAL);
                }
            })
            .context("could not start the shared-folder watcher")?;
        Ok(())
    }

    fn look(&mut self) -> Option<Shares> {
        if let Some(folders) = self.changed_list() {
            self.folders = folders;
            self.changed = true;
            self.looking = None;
        }
        if self.looking.is_none() {
            let (found, looking) = mpsc::channel();
            let (folders, shares) = (self.folders.clone(), self.shares.clone());
            let changed = self.changed;
            std::thread::Builder::new()
                .name("portwyn-share-look".into())
                .spawn(move || found.send(look_at_folders(&folders, &shares, changed)))
                .ok()?;
            self.looking = Some(looking);
        }
        let found = match self.looking.as_ref()?.recv_timeout(Self::INTERVAL) {
            Err(RecvTimeoutError::Timeout) => return None,
            found => found.ok().flatten(),
        };
        self.looking = None;
        let shares = found?;
        self.changed = false;
        self.shares = shares.clone();
        Some(shares)
    }

    fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
        let metadata = fs::metadata(path).ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    }

    fn changed_list(&mut self) -> Option<Vec<SharedFolder>> {
        self.read_changed_list(Instant::now(), |path| fs::read_to_string(path))
    }

    fn read_changed_list(
        &mut self,
        now: Instant,
        read: impl FnOnce(&Path) -> io::Result<String>,
    ) -> Option<Vec<SharedFolder>> {
        let stamp = Self::stamp(&self.path)?;
        if Some(stamp) == self.seen
            || self
                .retry
                .is_some_and(|(failed, until)| stamp == failed && now < until)
        {
            return None;
        }
        let source = match read(&self.path) {
            Ok(source) => source,
            Err(error) => {
                if self.retry.is_none_or(|(failed, _)| failed != stamp) {
                    eprintln!(
                        "shared folders: could not read {}: {error}; will retry",
                        self.path.display()
                    );
                }
                self.retry = Some((stamp, now + Duration::from_secs(3)));
                return None;
            }
        };
        self.seen = Some(stamp);
        self.retry = None;
        SharedFolder::parse_live_list(&source)
            .inspect_err(|error| {
                eprintln!("shared folders: ignoring {}: {error}", self.path.display());
            })
            .ok()
    }
}

/// Identity of a share root: its canonical path and the directory it named
/// when it was opened. Handles and nodes remember it, so a root replaced at
/// the same path counts as a different share.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RootKey {
    path: PathBuf,
    id: (u64, u64),
}

#[derive(Debug, Clone)]
struct Share {
    root: PathBuf,
    read_only: bool,
    id: (u64, u64),
    /// The pinned root directory every operation in the share starts from.
    dir: Arc<OwnedFd>,
}

impl PartialEq for Share {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root && self.read_only == other.read_only && self.id == other.id
    }
}

impl Eq for Share {}

impl Share {
    /// Pin `root`, which must already be canonical. Opening it no-follow
    /// fails if it was replaced by a symlink after canonicalization.
    fn open(root: PathBuf, read_only: bool) -> io::Result<Self> {
        let dir = rustix::fs::open(
            &root,
            OFlags::RDONLY | OFlags::DIRECTORY | beneath::no_follow(),
            Mode::empty(),
        )?;
        let id = Attr::of(&dir)?.id();
        Ok(Self {
            root,
            read_only,
            id,
            dir: Arc::new(dir),
        })
    }

    fn key(&self) -> RootKey {
        RootKey {
            path: self.root.clone(),
            id: self.id,
        }
    }

    /// Whether the root path still names the pinned directory.
    fn root_moved(&self) -> bool {
        fs::symlink_metadata(&self.root)
            .ok()
            .is_none_or(|metadata| (metadata.dev(), metadata.ino()) != self.id)
    }
}

fn resolve_share(folder: &SharedFolder) -> std::result::Result<Share, String> {
    fs::canonicalize(&folder.path)
        .and_then(|root| Share::open(root, folder.read_only))
        .map_err(|error| {
            let (name, path) = (&folder.name, folder.path.display());
            if error.raw_os_error() == Some(rustix::io::Errno::NOTDIR.raw_os_error()) {
                format!("shared folder {name:?} is not a directory: {path}")
            } else {
                format!("shared folder {name:?} is not available at {path}: {error}")
            }
        })
}

fn resolve_shares(folders: &[SharedFolder]) -> (Shares, Vec<String>) {
    let mut shares = Shares::new();
    let mut problems = Vec::new();
    for folder in folders {
        match resolve_share(folder) {
            Ok(share) => {
                shares.insert(OsString::from(&folder.name), share);
            }
            Err(problem) => problems.push(problem),
        }
    }
    (shares, problems)
}

/// The new table if the list changed, a root path no longer names the pinned
/// directory, or a folder that was missing is back. A folder that is missing now
/// is left out, so a replaced folder is revoked like a repointed one.
fn look_at_folders(folders: &[SharedFolder], shares: &Shares, changed: bool) -> Option<Shares> {
    let moved = shares.iter().find(|(_, share)| share.root_moved());
    if let Some((name, _)) = moved {
        eprintln!(
            "shared folders: {:?} no longer names the folder that was shared; resolving it again",
            name.to_string_lossy()
        );
    }
    let back = || {
        folders.iter().any(|folder| {
            !shares.contains_key(OsStr::new(&folder.name)) && resolve_share(folder).is_ok()
        })
    };
    if !changed && moved.is_none() && !back() {
        return None;
    }
    let (shares, problems) = resolve_shares(folders);
    for problem in problems {
        eprintln!("shared folders: {problem}; leaving it out");
    }
    let names: Vec<_> = shares.keys().map(|name| name.to_string_lossy()).collect();
    eprintln!("shared folders now: [{}]", names.join(", "));
    Some(shares)
}

struct DirectoryEntry {
    name: OsString,
    ino: u64,
    kind: u32,
}

#[derive(Clone, Copy)]
struct FuseResourceLimits {
    handles: usize,
    directory_bytes: usize,
}

impl Default for FuseResourceLimits {
    fn default() -> Self {
        Self {
            handles: 2_048,
            directory_bytes: 32 * 1024 * 1024,
        }
    }
}

fn directory_entry_bytes(entry: &DirectoryEntry) -> usize {
    std::mem::size_of::<DirectoryEntry>() + entry.name.len()
}

enum Handle {
    File {
        /// The node it was opened from.
        node: u64,
        file: File,
        share_name: OsString,
        share_root: RootKey,
        read_only: bool,
        quota_id: Option<quota::FileId>,
    },
    Directory {
        entries: Vec<DirectoryEntry>,
        share: Option<(OsString, RootKey)>,
        bytes: usize,
    },
}

impl Handle {
    fn is_of(&self, from: u64) -> bool {
        matches!(self, Self::File { node, .. } if *node == from)
    }

    fn can_write(&self) -> bool {
        matches!(self, Self::File { file, .. } if rustix::fs::fcntl_getfl(file)
            .is_ok_and(|flags| flags.intersects(OFlags::WRONLY | OFlags::RDWR)))
    }
}

/// Attributes of one host entry, read from a descriptor (`fstat`) or
/// relative to its parent descriptor without following it (`fstatat`).
/// Conversions match the ones `std::os::unix::fs::MetadataExt` uses, so an
/// identity read either way compares equal.
#[derive(Debug, Clone, Copy)]
struct Attr {
    dev: u64,
    ino: u64,
    mode: u32,
    nlink: u64,
    rdev: u64,
    size: u64,
    blocks: u64,
    blksize: u64,
    atime: (i64, i64),
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Attr {
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unnecessary_cast,
        clippy::useless_conversion
    )]
    fn from_stat(stat: &rustix::fs::Stat) -> Self {
        Self {
            dev: stat.st_dev as u64,
            ino: stat.st_ino as u64,
            mode: u32::from(stat.st_mode),
            nlink: u64::from(stat.st_nlink),
            rdev: stat.st_rdev as u64,
            size: stat.st_size as u64,
            blocks: stat.st_blocks as u64,
            blksize: stat.st_blksize as u64,
            atime: (stat.st_atime as i64, stat.st_atime_nsec as i64),
            mtime: (stat.st_mtime as i64, stat.st_mtime_nsec as i64),
            ctime: (stat.st_ctime as i64, stat.st_ctime_nsec as i64),
        }
    }

    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            mode: metadata.mode(),
            nlink: metadata.nlink(),
            rdev: metadata.rdev(),
            size: metadata.size(),
            blocks: metadata.blocks(),
            blksize: metadata.blksize(),
            atime: (metadata.atime(), metadata.atime_nsec()),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    fn of(file: impl AsFd) -> io::Result<Self> {
        Ok(Self::from_stat(&rustix::fs::fstat(file)?))
    }

    const fn id(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }

    const fn kind(&self) -> u32 {
        self.mode & S_IFMT
    }

    const fn is_file(&self) -> bool {
        self.kind() == S_IFREG
    }

    const fn is_dir(&self) -> bool {
        self.kind() == S_IFDIR
    }

    const fn is_symlink(&self) -> bool {
        self.kind() == S_IFLNK
    }

    const fn len(&self) -> u64 {
        self.size
    }
}

/// One guest-named entry: its parent directory, already reached without
/// following any component, and the final name (`.` for a share root).
struct Target {
    dir: OwnedFd,
    name: OsString,
}

impl Target {
    fn stat(&self) -> io::Result<Attr> {
        Ok(Attr::from_stat(&rustix::fs::statat(
            &self.dir,
            &self.name,
            AtFlags::SYMLINK_NOFOLLOW,
        )?))
    }

    fn openat(&self, flags: OFlags, mode: u32) -> io::Result<File> {
        Ok(File::from(rustix::fs::openat(
            &self.dir,
            &self.name,
            flags | beneath::no_follow(),
            raw_mode(mode),
        )?))
    }
}

/// Permission bits the guest may set on the Mac.
#[allow(clippy::cast_possible_truncation, clippy::unnecessary_cast)]
fn raw_mode(mode: u32) -> Mode {
    Mode::from_raw_mode((mode & 0o1777) as rustix::fs::RawMode)
}

#[cfg(target_os = "macos")]
fn quarantine_created(file: impl std::os::fd::AsFd) {
    static WARN: std::sync::Once = std::sync::Once::new();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let value = format!("0081;{:x};Portwyn;", now.as_secs());
    if let Err(error) = rustix::fs::fsetxattr(
        file,
        "com.apple.quarantine",
        value.as_bytes(),
        rustix::fs::XattrFlags::empty(),
    ) {
        // External volumes may not support quarantine. The save is still usable.
        WARN.call_once(|| {
            eprintln!("virtio-fs: could not quarantine a new file or folder: {error}");
        });
    }
}

#[cfg(not(target_os = "macos"))]
fn quarantine_created(_file: impl std::os::fd::AsFd) {}

fn sys(error: rustix::io::Errno) -> i32 {
    errno(&error.into())
}

struct FuseServer {
    shares: Shares,
    /// Changes whenever the share list does, so the guest refreshes the root.
    root_mtime: SystemTime,
    nodes: nodes::Nodes,
    handles: HashMap<u64, Handle>,
    next_handle: u64,
    limits: FuseResourceLimits,
    directory_bytes: usize,
    quotas: HashMap<OsString, quota::Quota>,
    /// Cached free bytes per user share: (read at, bytes).
    user_space: HashMap<OsString, (Instant, u64)>,
    user_share_reserve: u64,
    max_pages: u16,
}

/// A little-endian cursor over a request body.
struct Body<'a>(&'a [u8]);

impl<'a> Body<'a> {
    fn take(&mut self, count: usize) -> std::result::Result<&'a [u8], i32> {
        if self.0.len() < count {
            return Err(EINVAL);
        }
        let (head, tail) = self.0.split_at(count);
        self.0 = tail;
        Ok(head)
    }

    fn u32(&mut self) -> std::result::Result<u32, i32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> std::result::Result<u64, i32> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn skip(&mut self, count: usize) -> std::result::Result<(), i32> {
        self.take(count).map(|_| ())
    }

    /// A NUL-terminated single path component.
    fn name(&mut self) -> std::result::Result<&'a OsStr, i32> {
        let end = self.0.iter().position(|&byte| byte == 0).ok_or(EINVAL)?;
        let name = &self.0[..end];
        self.0 = &self.0[end + 1..];
        if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
            return Err(EINVAL);
        }
        Ok(OsStr::from_bytes(name))
    }

    /// A NUL-terminated byte string with no component rules (symlink target).
    fn bytes_until_nul(&mut self) -> std::result::Result<&'a [u8], i32> {
        let end = self.0.iter().position(|&byte| byte == 0).ok_or(EINVAL)?;
        let value = &self.0[..end];
        self.0 = &self.0[end + 1..];
        Ok(value)
    }
}

impl FuseServer {
    fn new(guest_page_bytes: u32) -> Self {
        let mut server = Self {
            shares: BTreeMap::new(),
            root_mtime: SystemTime::now(),
            nodes: nodes::Nodes::new(),
            handles: HashMap::new(),
            next_handle: 1,
            limits: FuseResourceLimits::default(),
            directory_bytes: 0,
            quotas: HashMap::new(),
            user_space: HashMap::new(),
            user_share_reserve: USER_SHARE_RESERVE,
            max_pages: u16::try_from(MAX_WRITE / guest_page_bytes)
                .expect("ARM64 FUSE page count fits u16"),
        };
        server.reset();
        server
    }

    fn reset(&mut self) {
        self.nodes.clear();
        let handles: Vec<_> = self.handles.keys().copied().collect();
        for handle in handles {
            self.release_handle(handle);
        }
        self.directory_bytes = 0;
    }

    fn set_shares(&mut self, shares: Shares) {
        // Removing or repointing a share revokes already-open host authority.
        // A sync already submitted may finish on its pinned descriptor.
        let unchanged = shares == self.shares;
        self.handles.retain(|_, handle| match handle {
            Handle::File {
                share_name,
                share_root,
                read_only,
                ..
            } => {
                let Some(share) = shares.get(share_name.as_os_str()) else {
                    return false;
                };
                if share.key() != *share_root {
                    return false;
                }
                *read_only = share.read_only;
                true
            }
            Handle::Directory {
                share: Some((name, root)),
                ..
            } => shares
                .get(name.as_os_str())
                .is_some_and(|share| share.key() == *root),
            // A root listing is a snapshot of the old share table.
            Handle::Directory { share: None, .. } => unchanged,
        });
        self.directory_bytes = self
            .handles
            .values()
            .map(|handle| match handle {
                Handle::Directory { bytes, .. } => *bytes,
                Handle::File { .. } => 0,
            })
            .sum();
        // Nodes of a share that is gone or now points elsewhere must not
        // reach the new folder.
        let changed: Vec<OsString> = self
            .shares
            .iter()
            .filter(|(name, share)| {
                shares
                    .get(*name)
                    .is_none_or(|replacement| replacement.key() != share.key())
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in changed {
            self.nodes.detach(ROOT_NODE, &name);
        }
        if shares != self.shares {
            self.root_mtime = SystemTime::now();
        }
        let previous = &self.shares;
        self.quotas.retain(|name, quota| {
            shares.get(name).is_some_and(|share| {
                share.root == quota.root
                    && previous
                        .get(name)
                        .is_some_and(|old| old.key() == share.key())
            })
        });
        self.user_space.clear();
        for (name, share) in &shares {
            if let Some(limits) = name.to_str().and_then(SharedFolder::storage_limits) {
                self.quotas
                    .entry(name.clone())
                    .or_insert_with(|| quota::Quota::new(share.root.clone(), limits));
            }
        }
        self.shares = shares;
    }

    /// Serve one request; `None` means the opcode takes no reply.
    fn handle(&mut self, request: &[u8]) -> Option<FuseReply> {
        if request.len() < IN_HEADER {
            return None;
        }
        let length = u32::from_le_bytes(request[0..4].try_into().unwrap()) as usize;
        let opcode = u32::from_le_bytes(request[4..8].try_into().unwrap());
        let unique = u64::from_le_bytes(request[8..16].try_into().unwrap());
        let node = u64::from_le_bytes(request[16..24].try_into().unwrap());
        let extension_bytes =
            usize::from(u16::from_le_bytes(request[36..38].try_into().unwrap())) * 8;
        let body_end = length.saturating_sub(extension_bytes);
        if length > request.len() || body_end < IN_HEADER {
            return (!no_reply(opcode)).then(|| FuseReply::Immediate(reply(unique, -EINVAL, &[])));
        }
        let mut body = Body(&request[IN_HEADER..body_end]);
        let result = match opcode {
            FORGET => {
                if let Ok(count) = body.u64() {
                    self.nodes.forget(node, count);
                }
                return None;
            }
            BATCH_FORGET => {
                self.batch_forget(&mut body);
                return None;
            }
            INTERRUPT => return None,
            INIT => self.init(&mut body),
            DESTROY => {
                self.reset();
                Ok(Vec::new())
            }
            LOOKUP => body.name().and_then(|name| self.lookup(node, name)),
            GETATTR => self.getattr(node, &mut body),
            SETATTR => self.setattr(node, &mut body),
            READLINK => self.readlink(node),
            SYMLINK => self.symlink(node, &mut body),
            MKNOD => self.mknod(node, &mut body),
            MKDIR => self.mkdir(node, &mut body),
            UNLINK => body.name().and_then(|name| self.remove(node, name, false)),
            RMDIR => body.name().and_then(|name| self.remove(node, name, true)),
            RENAME => self.rename(node, &mut body, false),
            RENAME2 => self.rename(node, &mut body, true),
            LINK => self.link(node, &mut body),
            OPEN => self.open(node, &mut body),
            CREATE => self.create(node, &mut body),
            READ => match self.read(unique, &mut body) {
                Ok(response) => return Some(FuseReply::Immediate(response)),
                Err(error) => Err(error),
            },
            WRITE => self.write(&mut body),
            RELEASE | RELEASEDIR => body.u64().map(|handle| {
                self.release_handle(handle);
                Vec::new()
            }),
            // SYNCFS only hands the data to macOS; a file sync forces it to disk.
            FLUSH | SYNCFS => Ok(Vec::new()),
            FSYNC | FSYNCDIR => match if opcode == FSYNC {
                self.prepare_sync(&mut body)
            } else {
                self.prepare_directory_sync(node)
            } {
                Ok(job) => return Some(FuseReply::Sync { unique, job }),
                Err(error) => Err(error),
            },
            STATFS => self.statfs(node),
            OPENDIR => self.opendir(node),
            READDIR => self.readdir(&mut body),
            ACCESS => self.access(node, &mut body),
            // Extended attributes, locks, fallocate, lseek, copy_file_range,
            // DAX mappings and statx: the guest kernel caches ENOSYS and
            // falls back to its generic behaviour.
            _ => Err(ENOSYS),
        };
        Some(FuseReply::Immediate(match result {
            Ok(payload) => reply(unique, 0, &payload),
            Err(errno) => reply(unique, -errno, &[]),
        }))
    }

    fn init(&self, body: &mut Body<'_>) -> Reply {
        let major = body.u32()?;
        let minor = body.u32()?;
        let max_readahead = body.u32()?;
        let flags = body.u32()?;
        if major != FUSE_KERNEL_VERSION {
            eprintln!("virtio-fs: guest speaks FUSE {major}.{minor}; only 7.x is supported");
            return Err(EPROTO);
        }
        let supported = FUSE_ASYNC_READ | FUSE_BIG_WRITES | FUSE_AUTO_INVAL_DATA | FUSE_MAX_PAGES;
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&FUSE_KERNEL_VERSION.to_le_bytes());
        out.extend_from_slice(&minor.min(FUSE_KERNEL_MINOR_VERSION).to_le_bytes());
        out.extend_from_slice(&max_readahead.to_le_bytes());
        out.extend_from_slice(&(flags & supported).to_le_bytes());
        out.extend_from_slice(&64_u16.to_le_bytes()); // max_background
        out.extend_from_slice(&48_u16.to_le_bytes()); // congestion_threshold
        out.extend_from_slice(&MAX_WRITE.to_le_bytes());
        out.extend_from_slice(&1_u32.to_le_bytes()); // time_gran: nanoseconds
        out.extend_from_slice(&self.max_pages.to_le_bytes());
        out.resize(64, 0);
        Ok(out)
    }

    fn batch_forget(&mut self, body: &mut Body<'_>) {
        let Ok(count) = body.u32() else { return };
        if body.skip(4).is_err() {
            return;
        }
        for _ in 0..count {
            let (Ok(node), Ok(lookups)) = (body.u64(), body.u64()) else {
                return;
            };
            self.nodes.forget(node, lookups);
        }
    }

    fn node_path(&self, node: u64) -> std::result::Result<PathBuf, i32> {
        self.nodes.path(node)
    }

    /// The share a `<share>/<path>` node belongs to and the path inside it.
    /// The synthetic root has no share.
    fn split<'p>(&self, relative: &'p Path) -> std::result::Result<(&Share, &'p Path), i32> {
        let mut components = relative.iter();
        let name = components.next().ok_or(EPERM)?;
        let share = self.shares.get(name).ok_or(ENOENT)?;
        Ok((share, components.as_path()))
    }

    /// Resolve a node path to its parent directory descriptor and final
    /// name, walking from the share's pinned root without following any
    /// component. The share root itself resolves to (`root`, `.`).
    fn host_path(&self, relative: &Path) -> std::result::Result<Target, i32> {
        let (share, inner) = self.split(relative)?;
        let parent = inner.parent().unwrap_or(Path::new(""));
        let dir = beneath::open_dirs(share.dir.as_fd(), parent).map_err(|error| errno(&error))?;
        let name = inner
            .file_name()
            .map_or_else(|| OsString::from("."), OsStr::to_owned);
        Ok(Target { dir, name })
    }

    fn child(&self, parent: u64, name: &OsStr) -> std::result::Result<(PathBuf, Target), i32> {
        let relative = self.node_path(parent)?.join(name);
        let host = self.host_path(&relative)?;
        Ok((relative, host))
    }

    /// Like `child`, for creating, removing or renaming an entry: refused in
    /// the synthetic root (whose entries are the shares themselves) and in
    /// a read-only share.
    fn child_to_change(
        &self,
        parent: u64,
        name: &OsStr,
    ) -> std::result::Result<(PathBuf, Target), i32> {
        if self.node_path(parent)?.as_os_str().is_empty() {
            return Err(EPERM);
        }
        let (relative, host) = self.child(parent, name)?;
        self.require_writable(&relative)?;
        Ok((relative, host))
    }

    fn share_name(relative: &Path) -> Option<&OsStr> {
        relative.iter().next()
    }

    /// Guest links in user shares must resolve inside the share for Mac
    /// programs; Portwyn's own shares are laid out by the guest.
    fn checks_links(relative: &Path) -> bool {
        Self::share_name(relative)
            .and_then(OsStr::to_str)
            .is_none_or(|share| !is_reserved_share_name(share))
    }

    /// Keep links inside a user share when an entry is renamed or hard
    /// linked from `old` to `new`. Link targets climb only with leading `..`,
    /// so only a shallower destination can break one, and only then is a
    /// moved directory scanned; one too large to scan gets `EXDEV`, so the
    /// guest copies it and each copied link is checked as it is created.
    fn check_moved_links(
        old: &Path,
        old_host: &Target,
        new: &Path,
    ) -> std::result::Result<(), i32> {
        let depth = link_dir_depth(new);
        if !Self::checks_links(new) || depth >= link_dir_depth(old) {
            return Ok(());
        }
        let attr = old_host.stat().map_err(|error| errno(&error))?;
        if attr.is_symlink() {
            let target =
                rustix::fs::readlinkat(&old_host.dir, &old_host.name, Vec::new()).map_err(sys)?;
            return moved_link_stays_inside(depth, OsStr::from_bytes(target.as_bytes()))
                .then_some(())
                .ok_or(EPERM);
        }
        if !attr.is_dir() {
            return Ok(());
        }
        let top =
            beneath::open_dir(&old_host.dir, &old_host.name).map_err(|error| errno(&error))?;
        let mut pending = vec![(PathBuf::new(), depth + 1)];
        let mut budget = LINK_SCAN_BUDGET;
        while let Some((path, depth)) = pending.pop() {
            let dir = beneath::open_dirs(&top, &path).map_err(|error| errno(&error))?;
            let listing = beneath::list(&dir, budget).map_err(|error| errno(&error))?;
            if listing.truncated {
                return Err(EXDEV);
            }
            budget -= listing.entries.len();
            for entry in listing.entries {
                let kind = match entry.kind {
                    beneath::Kind::Other => {
                        beneath::stat(&dir, &entry.name)
                            .map_err(|error| errno(&error))?
                            .kind
                    }
                    kind => kind,
                };
                match kind {
                    beneath::Kind::Directory => pending.push((path.join(&entry.name), depth + 1)),
                    beneath::Kind::Symlink => {
                        let target =
                            rustix::fs::readlinkat(&dir, &entry.name, Vec::new()).map_err(sys)?;
                        if !moved_link_stays_inside(depth, OsStr::from_bytes(target.as_bytes())) {
                            return Err(EPERM);
                        }
                    }
                    beneath::Kind::File | beneath::Kind::Other => {}
                }
            }
        }
        Ok(())
    }

    /// Only regular files and directories can back guest file operations.
    /// A no-follow stat avoids opening known devices; the descriptor check is
    /// the authority if a host actor replaces the entry before open. NONBLOCK
    /// prevents a replacement FIFO from parking the share's thread while we
    /// check its type, and is cleared again for ordinary I/O.
    fn open_file(target: &Target, flags: OFlags, mode: u32) -> std::result::Result<File, i32> {
        match target.stat() {
            Ok(attr) if !attr.is_file() && !attr.is_dir() && !attr.is_symlink() => {
                return Err(ENXIO);
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(errno(&error)),
            _ => {}
        }
        let file = target
            .openat(flags | OFlags::NONBLOCK, mode)
            .map_err(|error| errno(&error))?;
        let attr = Attr::of(&file).map_err(|error| errno(&error))?;
        if !attr.is_file() && !attr.is_dir() {
            return Err(ENXIO);
        }
        let status = rustix::fs::fcntl_getfl(&file).map_err(sys)?;
        rustix::fs::fcntl_setfl(&file, status - OFlags::NONBLOCK).map_err(sys)?;
        Ok(file)
    }

    fn require_writable(&self, relative: &Path) -> std::result::Result<(), i32> {
        let (share, _) = self.split(relative).map_err(|error| {
            // The synthetic root is read-only.
            if error == EPERM { EROFS } else { error }
        })?;
        if share.read_only { Err(EROFS) } else { Ok(()) }
    }

    fn read_only(&self, relative: &Path) -> bool {
        self.split(relative)
            .map_or(true, |(share, _)| share.read_only)
    }

    /// Refuse `growth` bytes in a user share if the Mac volume would drop
    /// below the reserve. `statvfs` runs at most once per
    /// [`USER_SPACE_REFRESH`]; app-owned shares are left to their quotas.
    fn user_share_space(
        shares: &BTreeMap<OsString, Share>,
        quotas: &HashMap<OsString, quota::Quota>,
        cache: &mut HashMap<OsString, (Instant, u64)>,
        reserve: u64,
        name: &OsStr,
        growth: u64,
    ) -> std::result::Result<(), i32> {
        if quotas.contains_key(name) || name.to_str().is_some_and(is_reserved_share_name) {
            return Ok(());
        }
        let Some(share) = shares.get(name) else {
            return Ok(());
        };
        let (at, available) = match cache.get(name) {
            Some(&(at, available)) if at.elapsed() < USER_SPACE_REFRESH => (at, available),
            _ => {
                let stats =
                    VolumeStats::from(rustix::fs::fstatvfs(share.dir.as_fd()).map_err(sys)?);
                let available = stats
                    .available
                    .checked_mul(u64::from(stats.fragment_size))
                    .ok_or(EIO)?;
                (Instant::now(), available)
            }
        };
        let remaining = available
            .checked_sub(growth)
            .filter(|remaining| *remaining >= reserve);
        cache.insert(name.to_owned(), (at, remaining.unwrap_or(available)));
        remaining.map(|_| ()).ok_or(ENOSPC)
    }

    fn quota_before_create(
        &mut self,
        parent: u64,
        relative: &Path,
        host: &Target,
        bytes: u64,
    ) -> std::result::Result<(), i32> {
        self.nodes
            .check_room(parent, relative.file_name().ok_or(EPERM)?)?;
        let name = Self::share_name(relative).ok_or(EPERM)?;
        Self::user_share_space(
            &self.shares,
            &self.quotas,
            &mut self.user_space,
            self.user_share_reserve,
            name,
            bytes,
        )?;
        if let Some(quota) = self.quotas.get_mut(name) {
            let existing = match host.stat() {
                Ok(attr) => Some(attr),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(errno(&error)),
            };
            quota.check_create(
                relative.strip_prefix(name).map_err(|_| EINVAL)?,
                existing.as_ref(),
                bytes,
            )?;
        }
        Ok(())
    }

    fn quota_observe_path(&mut self, relative: &Path, metadata: &Attr) {
        if let Some(name) = Self::share_name(relative)
            && let Some(quota) = self.quotas.get_mut(name)
            && let Ok(path) = relative.strip_prefix(name)
        {
            quota.created(path, metadata);
        }
    }

    fn resize_file(
        &mut self,
        name: &OsStr,
        path: Option<&Path>,
        file: &File,
        size: u64,
    ) -> std::result::Result<(), i32> {
        let mut quota = self.quotas.get_mut(name);
        if let Some(quota) = quota.as_mut() {
            let metadata = Attr::of(file).map_err(|error| errno(&error))?;
            if let Some(path) = path {
                quota.observe_path(path, &metadata);
            }
            quota.check_size(&metadata, size)?;
        }
        let result = file.set_len(size);
        if let Some(quota) = quota
            && let Ok(metadata) = Attr::of(file)
        {
            quota.observe(&metadata);
        }
        result.map_err(|error| errno(&error))
    }

    fn entry(&mut self, parent: u64, relative: &Path, host: &Target) -> Reply {
        let metadata = host.stat().map_err(|error| errno(&error))?;
        self.quota_observe_path(relative, &metadata);
        let read_only = self.read_only(relative);
        let node = self
            .nodes
            .remember(parent, relative.file_name().ok_or(EPERM)?)?;
        let mut out = Vec::with_capacity(128);
        out.extend_from_slice(&node.to_le_bytes());
        out.extend_from_slice(&0_u64.to_le_bytes()); // generation
        out.extend_from_slice(&TTL.as_secs().to_le_bytes());
        out.extend_from_slice(&TTL.as_secs().to_le_bytes());
        out.extend_from_slice(&TTL.subsec_nanos().to_le_bytes());
        out.extend_from_slice(&TTL.subsec_nanos().to_le_bytes());
        Self::push_attr(&mut out, &metadata, read_only);
        Ok(out)
    }

    fn attr_header() -> Vec<u8> {
        let mut out = Vec::with_capacity(104);
        out.extend_from_slice(&TTL.as_secs().to_le_bytes());
        out.extend_from_slice(&TTL.subsec_nanos().to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        out
    }

    fn attr_reply(metadata: &Attr, read_only: bool) -> Vec<u8> {
        let mut out = Self::attr_header();
        Self::push_attr(&mut out, metadata, read_only);
        out
    }

    /// Attributes of the synthetic root: a read-only directory whose mtime
    /// moves whenever the share list changes.
    fn root_attr_reply(&self) -> Vec<u8> {
        let since = self
            .root_mtime
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let mut out = Self::attr_header();
        out.extend_from_slice(&ROOT_NODE.to_le_bytes()); // ino
        out.extend_from_slice(&0_u64.to_le_bytes()); // size
        out.extend_from_slice(&0_u64.to_le_bytes()); // blocks
        for _ in 0..3 {
            out.extend_from_slice(&since.as_secs().to_le_bytes());
        }
        for _ in 0..3 {
            out.extend_from_slice(&since.subsec_nanos().to_le_bytes());
        }
        out.extend_from_slice(&(0o040_000_u32 | 0o555).to_le_bytes());
        let links = u32::try_from(self.shares.len() + 2).unwrap_or(u32::MAX);
        out.extend_from_slice(&links.to_le_bytes());
        out.extend_from_slice(&GUEST_OWNER.to_le_bytes());
        out.extend_from_slice(&GUEST_OWNER.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes()); // rdev
        out.extend_from_slice(&4096_u32.to_le_bytes()); // blksize
        out.extend_from_slice(&0_u32.to_le_bytes()); // flags
        out
    }

    fn push_attr(out: &mut Vec<u8>, metadata: &Attr, read_only: bool) {
        let mut mode = metadata.mode & !0o6000;
        if read_only {
            mode &= !0o222;
        }
        let (atime, atime_nanos) = fuse_timestamp_fields(metadata.atime.0, metadata.atime.1);
        let (mtime, mtime_nanos) = fuse_timestamp_fields(metadata.mtime.0, metadata.mtime.1);
        let (ctime, ctime_nanos) = fuse_timestamp_fields(metadata.ctime.0, metadata.ctime.1);
        out.extend_from_slice(&metadata.ino.to_le_bytes());
        out.extend_from_slice(&metadata.size.to_le_bytes());
        out.extend_from_slice(&metadata.blocks.to_le_bytes());
        out.extend_from_slice(&atime.to_le_bytes());
        out.extend_from_slice(&mtime.to_le_bytes());
        out.extend_from_slice(&ctime.to_le_bytes());
        out.extend_from_slice(&atime_nanos.to_le_bytes());
        out.extend_from_slice(&mtime_nanos.to_le_bytes());
        out.extend_from_slice(&ctime_nanos.to_le_bytes());
        out.extend_from_slice(&mode.to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(metadata.nlink)
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        out.extend_from_slice(&GUEST_OWNER.to_le_bytes());
        out.extend_from_slice(&GUEST_OWNER.to_le_bytes());
        out.extend_from_slice(&u32::try_from(metadata.rdev).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(metadata.blksize)
                .unwrap_or(4096)
                .to_le_bytes(),
        );
        out.extend_from_slice(&0_u32.to_le_bytes()); // flags
    }

    fn lookup(&mut self, parent: u64, name: &OsStr) -> Reply {
        let (relative, host) = self.child(parent, name)?;
        self.entry(parent, &relative, &host)
    }

    /// The file handle Linux sent, which decides alone, as for reads and writes.
    fn sent_handle(&self, sent: Option<u64>) -> Option<&Handle> {
        self.handles
            .get(&sent?)
            .filter(|handle| matches!(handle, Handle::File { .. }))
    }

    /// Any open handle of a file whose name is gone, preferably one that can
    /// resize it. Linux sends none for `fstat`, `fchmod` and `futimens`. A
    /// revoked share has no handles left.
    fn any_handle(&self, node: u64) -> Option<&Handle> {
        self.handles
            .values()
            .filter(|handle| handle.is_of(node))
            .max_by_key(|handle| handle.can_write())
    }

    fn metadata(&self, node: u64) -> std::result::Result<Attr, i32> {
        let host = self.host_path(&self.node_path(node)?)?;
        host.stat().map_err(|error| errno(&error))
    }

    fn file_handle(&self, handle: u64) -> std::result::Result<&File, i32> {
        match self.handles.get(&handle) {
            Some(Handle::File { file, .. }) => Ok(file),
            _ => Err(EBADF),
        }
    }

    fn check_handle_size(&self, handle: u64, size: u64) -> std::result::Result<(), i32> {
        let Some(Handle::File { share_name, .. }) = self.handles.get(&handle) else {
            return Err(EBADF);
        };
        check_share_file_size(share_name, size)
    }

    fn new_file_handle(
        &mut self,
        node: u64,
        file: File,
        relative: &Path,
    ) -> std::result::Result<Handle, i32> {
        let (share, _) = self.split(relative)?;
        let share_root = share.key();
        let read_only = share.read_only;
        let share_name = relative.iter().next().ok_or(EPERM)?.to_owned();
        let quota_id = if let Some(quota) = self.quotas.get_mut(&share_name) {
            let metadata = Attr::of(&file).map_err(|error| errno(&error))?;
            quota.observe_path(
                relative.strip_prefix(&share_name).map_err(|_| EINVAL)?,
                &metadata,
            );
            Some(quota.opened(&metadata))
        } else {
            None
        };
        Ok(Handle::File {
            node,
            file,
            share_name,
            share_root,
            read_only,
            quota_id,
        })
    }

    fn getattr(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        let flags = body.u32().unwrap_or(0);
        body.skip(4).ok();
        let handle = body.u64().unwrap_or(0);
        if node == ROOT_NODE {
            return Ok(self.root_attr_reply());
        }
        let sent = (flags & FUSE_GETATTR_FH != 0).then_some(handle);
        if let Some(open) = self.sent_handle(sent) {
            return Self::handle_attr_reply(open);
        }
        match self.metadata(node) {
            Ok(metadata) => {
                let read_only = self.read_only(&self.node_path(node)?);
                Ok(Self::attr_reply(&metadata, read_only))
            }
            Err(ENOENT) => self
                .any_handle(node)
                .map_or(Err(ENOENT), Self::handle_attr_reply),
            Err(error) => Err(error),
        }
    }

    fn handle_attr_reply(handle: &Handle) -> Reply {
        let Handle::File {
            file, read_only, ..
        } = handle
        else {
            return Err(EBADF);
        };
        let metadata = Attr::of(file).map_err(|error| errno(&error))?;
        Ok(Self::attr_reply(&metadata, *read_only))
    }

    fn setattr(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        let change = AttrChange::read(body)?;
        if node == ROOT_NODE {
            return if change.touches() {
                Err(EROFS)
            } else {
                Ok(self.root_attr_reply())
            };
        }
        let sent = (change.valid & FATTR_FH != 0).then_some(change.handle);
        let resize = change.valid & FATTR_SIZE != 0;
        if resize && let Some(handle) = sent {
            self.file_handle(handle)?;
        }
        // `open(O_RDONLY | O_TRUNC)` sends a handle that can't resize.
        let open = self
            .sent_handle(sent)
            .filter(|open| !resize || open.can_write())
            .or_else(|| match self.metadata(node) {
                Err(ENOENT) => self.any_handle(node),
                _ => None,
            });
        if let Some(open) = open {
            let Handle::File {
                file,
                share_name,
                read_only,
                ..
            } = open
            else {
                return Err(EBADF);
            };
            let read_only = *read_only;
            if read_only && change.touches() {
                return Err(EROFS);
            }
            let owner = share_name.clone();
            let file = file.try_clone().map_err(|error| errno(&error))?;
            return self.change_open_file(&change, &owner, &file, read_only);
        }
        let relative = self.node_path(node)?;
        if change.touches() {
            self.require_writable(&relative)?;
        }
        let host = self.host_path(&relative)?;
        let is_link = host.stat().is_ok_and(|attr| attr.is_symlink());
        // Validate requested timestamps before chmod/truncate can change the file.
        let times = if is_link { None } else { change.times()? };
        if change.valid & FATTR_MODE != 0 && !is_link {
            chmod_no_follow(&host, change.mode)?;
        }
        if resize {
            let owner = Self::share_name(&relative).ok_or(EPERM)?;
            check_share_file_size(owner, change.size)?;
            let file = Self::open_file(&host, OFlags::WRONLY, 0)?;
            self.resize_file(
                owner,
                Some(relative.strip_prefix(owner).map_err(|_| EINVAL)?),
                &file,
                change.size,
            )?;
        }
        if let Some(times) = times {
            Self::open_file(&host, OFlags::RDONLY, 0)?
                .set_times(times)
                .map_err(|error| errno(&error))?;
        }
        let metadata = host.stat().map_err(|error| errno(&error))?;
        Ok(Self::attr_reply(&metadata, self.read_only(&relative)))
    }

    fn change_open_file(
        &mut self,
        change: &AttrChange,
        owner: &OsStr,
        file: &File,
        read_only: bool,
    ) -> Reply {
        let times = change.times()?;
        if change.valid & FATTR_MODE != 0 {
            rustix::fs::fchmod(file, raw_mode(change.mode)).map_err(sys)?;
        }
        if change.valid & FATTR_SIZE != 0 {
            check_share_file_size(owner, change.size)?;
            self.resize_file(owner, None, file, change.size)?;
        }
        if let Some(times) = times {
            file.set_times(times).map_err(|error| errno(&error))?;
        }
        let metadata = Attr::of(file).map_err(|error| errno(&error))?;
        Ok(Self::attr_reply(&metadata, read_only))
    }

    fn readlink(&mut self, node: u64) -> Reply {
        let host = self.host_path(&self.node_path(node)?)?;
        let target = rustix::fs::readlinkat(&host.dir, &host.name, Vec::new()).map_err(sys)?;
        Ok(target.into_bytes())
    }

    fn symlink(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        let name = body.name()?;
        let target = OsStr::from_bytes(body.bytes_until_nul()?);
        let (relative, host) = self.child_to_change(parent, name)?;
        if Self::checks_links(&relative) && !symlink_stays_inside(&relative, target) {
            return Err(EPERM);
        }
        self.quota_before_create(parent, &relative, &host, target.len() as u64)?;
        rustix::fs::symlinkat(target, &host.dir, &host.name).map_err(sys)?;
        self.entry(parent, &relative, &host)
    }

    fn mknod(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        let mode = body.u32()?;
        body.skip(4)?; // rdev
        let umask = body.u32()?;
        body.skip(4)?;
        let name = body.name()?;
        let (relative, host) = self.child_to_change(parent, name)?;
        if mode & S_IFMT != S_IFREG {
            return Err(EPERM);
        }
        self.quota_before_create(parent, &relative, &host, 0)?;
        let file = host
            .openat(
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
                mode & !umask,
            )
            .map_err(|error| errno(&error))?;
        quarantine_created(&file);
        self.entry(parent, &relative, &host)
    }

    fn mkdir(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        let mode = body.u32()?;
        let umask = body.u32()?;
        let name = body.name()?;
        let (relative, host) = self.child_to_change(parent, name)?;
        self.quota_before_create(parent, &relative, &host, 0)?;
        rustix::fs::mkdirat(&host.dir, &host.name, raw_mode(mode & !umask)).map_err(sys)?;
        // An app is a folder, so the mark matters here too.
        if let Ok(folder) = beneath::open_dir(&host.dir, &host.name) {
            quarantine_created(&folder);
        }
        self.entry(parent, &relative, &host)
    }

    fn remove(&mut self, parent: u64, name: &OsStr, directory: bool) -> Reply {
        let (relative, host) = self.child_to_change(parent, name)?;
        let flags = if directory {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        rustix::fs::unlinkat(&host.dir, &host.name, flags).map_err(sys)?;
        self.nodes.detach(parent, name);
        if let Some(name) = Self::share_name(&relative)
            && let Some(quota) = self.quotas.get_mut(name)
        {
            quota.remove_path(relative.strip_prefix(name).map_err(|_| EINVAL)?);
        }
        Ok(Vec::new())
    }

    fn rename(&mut self, parent: u64, body: &mut Body<'_>, with_flags: bool) -> Reply {
        let new_parent = body.u64()?;
        let flags = if with_flags {
            let flags = body.u32()?;
            body.skip(4)?;
            flags
        } else {
            0
        };
        let old_name = body.name()?;
        let new_name = body.name()?;
        if flags & !RENAME_NOREPLACE != 0 {
            // RENAME_EXCHANGE and RENAME_WHITEOUT are not offered.
            return Err(EINVAL);
        }
        let (old_relative, old_host) = self.child_to_change(parent, old_name)?;
        let (new_relative, new_host) = self.child_to_change(new_parent, new_name)?;
        if Self::share_name(&old_relative) != Self::share_name(&new_relative) {
            return Err(EXDEV);
        }
        Self::check_moved_links(&old_relative, &old_host, &new_relative)?;
        let same_inode = old_host
            .stat()
            .ok()
            .zip(new_host.stat().ok())
            .is_some_and(|(old, new)| old.id() == new.id());
        rename_at(&old_host, &new_host, flags & RENAME_NOREPLACE != 0)?;
        if old_relative == new_relative || same_inode {
            return Ok(Vec::new());
        }
        if let Some(name) = Self::share_name(&old_relative)
            && let Some(quota) = self.quotas.get_mut(name)
        {
            quota.renamed(
                old_relative.strip_prefix(name).map_err(|_| EINVAL)?,
                new_relative.strip_prefix(name).map_err(|_| EINVAL)?,
            );
        }
        self.nodes.rename(parent, old_name, new_parent, new_name);
        Ok(Vec::new())
    }

    fn link(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        let source = body.u64()?;
        let name = body.name()?;
        let source_relative = self.node_path(source)?;
        let source_host = self.host_path(&source_relative)?;
        let (relative, host) = self.child_to_change(parent, name)?;
        if Self::share_name(&source_relative) != Self::share_name(&relative) {
            return Err(EXDEV);
        }
        Self::check_moved_links(&source_relative, &source_host, &relative)?;
        self.quota_before_create(parent, &relative, &host, 0)?;
        // linkat without AT_SYMLINK_FOLLOW links a symlink itself, never its target.
        rustix::fs::linkat(
            &source_host.dir,
            &source_host.name,
            &host.dir,
            &host.name,
            AtFlags::empty(),
        )
        .map_err(sys)?;
        self.entry(parent, &relative, &host)
    }

    fn ensure_handle_capacity(&self) -> std::result::Result<(), i32> {
        if self.handles.len() >= self.limits.handles {
            Err(EMFILE)
        } else if self.next_handle == u64::MAX {
            Err(EOVERFLOW)
        } else {
            Ok(())
        }
    }

    fn check_directory_bytes(&self, bytes: usize) -> std::result::Result<(), i32> {
        if self
            .directory_bytes
            .checked_add(bytes)
            .is_none_or(|total| total > self.limits.directory_bytes)
        {
            Err(ENOMEM)
        } else {
            Ok(())
        }
    }

    fn release_handle(&mut self, id: u64) {
        match self.handles.remove(&id) {
            Some(Handle::Directory { bytes, .. }) => self.directory_bytes -= bytes,
            Some(Handle::File {
                share_name,
                quota_id: Some(id),
                ..
            }) => {
                if let Some(quota) = self.quotas.get_mut(&share_name) {
                    quota.closed(id);
                }
            }
            _ => {}
        }
    }

    fn open_reply(&mut self, handle: Handle, keep_cache: bool) -> Reply {
        self.ensure_handle_capacity()?;
        let id = self.next_handle;
        self.next_handle = self.next_handle.checked_add(1).ok_or(EOVERFLOW)?;
        if let Handle::Directory { bytes, .. } = &handle {
            self.check_directory_bytes(*bytes)?;
            self.directory_bytes += bytes;
        }
        self.handles.insert(id, handle);
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&(if keep_cache { FOPEN_KEEP_CACHE } else { 0 }).to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        Ok(out)
    }

    fn access_flags(&self, relative: &Path, flags: u32) -> std::result::Result<OFlags, i32> {
        match flags & LINUX_O_ACCMODE {
            LINUX_O_WRONLY => {
                self.require_writable(relative)?;
                Ok(OFlags::WRONLY)
            }
            LINUX_O_RDWR => {
                self.require_writable(relative)?;
                Ok(OFlags::RDWR)
            }
            _ => Ok(OFlags::RDONLY),
        }
    }

    fn open(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        self.ensure_handle_capacity()?;
        let flags = body.u32()?;
        let relative = self.node_path(node)?;
        let host = self.host_path(&relative)?;
        let file = Self::open_file(&host, self.access_flags(&relative, flags)?, 0)?;
        if flags & LINUX_O_TRUNC != 0 {
            file.set_len(0).map_err(|error| errno(&error))?;
        }
        // FUSE_AUTO_INVAL_DATA drops cached pages when the file's mtime or
        // size changes, so keeping the page cache across opens is safe.
        let handle = self.new_file_handle(node, file, &relative)?;
        self.open_reply(handle, true)
    }

    fn create(&mut self, parent: u64, body: &mut Body<'_>) -> Reply {
        self.ensure_handle_capacity()?;
        let flags = body.u32()?;
        let mode = body.u32()?;
        let umask = body.u32()?;
        body.skip(4)?; // open_flags
        let name = body.name()?;
        let (relative, host) = self.child_to_change(parent, name)?;
        self.quota_before_create(parent, &relative, &host, 0)?;
        let mut access = self.access_flags(&relative, flags)?;
        if flags & LINUX_O_ACCMODE == 0 {
            // O_CREAT|O_RDONLY still has to create the file; std's
            // create(true) required write access the same way.
            access = OFlags::RDWR;
        }
        let file =
            match Self::open_file(&host, access | OFlags::CREATE | OFlags::EXCL, mode & !umask) {
                Ok(file) => {
                    quarantine_created(&file);
                    file
                }
                Err(EEXIST) if flags & LINUX_O_EXCL == 0 => Self::open_file(&host, access, 0)?,
                Err(error) => return Err(error),
            };
        // Do not truncate until the opened descriptor has passed its type check.
        if flags & LINUX_O_TRUNC != 0 {
            file.set_len(0).map_err(|error| errno(&error))?;
        }
        let mut out = self.entry(parent, &relative, &host)?;
        let node = u64::from_le_bytes(out[..8].try_into().expect("entry reply"));
        let handle = self.new_file_handle(node, file, &relative)?;
        out.extend_from_slice(&self.open_reply(handle, true)?);
        Ok(out)
    }

    /// The whole reply, so the data is not copied again.
    fn read(&mut self, unique: u64, body: &mut Body<'_>) -> Reply {
        let handle = body.u64()?;
        let offset = body.u64()?;
        let size = body.u32()?;
        if size > MAX_WRITE {
            return Err(ENOMEM);
        }
        let size = size as usize;
        let file = self.file_handle(handle)?;
        let mut out = vec![0_u8; OUT_HEADER + size];
        let data = &mut out[OUT_HEADER..];
        let mut filled = 0;
        while filled < size {
            let position = offset.checked_add(filled as u64).ok_or(EOVERFLOW)?;
            match file.read_at(&mut data[filled..], position) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(errno(&error)),
            }
        }
        out.truncate(OUT_HEADER + filled);
        let length = u32::try_from(out.len()).expect("FUSE reply fits u32");
        out[..4].copy_from_slice(&length.to_le_bytes());
        out[8..OUT_HEADER].copy_from_slice(&unique.to_le_bytes());
        Ok(out)
    }

    fn write(&mut self, body: &mut Body<'_>) -> Reply {
        let handle = body.u64()?;
        let offset = body.u64()?;
        let size = body.u32()? as usize;
        body.skip(4 + 8 + 4 + 4)?; // write_flags, lock_owner, flags, padding
        let data = body.take(size)?;
        let end = offset.checked_add(size as u64).ok_or(EFBIG)?;
        self.check_handle_size(handle, end)?;
        let Some(Handle::File {
            file,
            share_name,
            read_only,
            ..
        }) = self.handles.get(&handle)
        else {
            return Err(EBADF);
        };
        if *read_only {
            return Err(EROFS);
        }
        // APFS copies on write, so even an overwrite can need new blocks.
        Self::user_share_space(
            &self.shares,
            &self.quotas,
            &mut self.user_space,
            self.user_share_reserve,
            share_name,
            size as u64,
        )?;
        let mut quota = self.quotas.get_mut(share_name);
        if let Some(quota) = quota.as_mut() {
            let metadata = Attr::of(file).map_err(|error| errno(&error))?;
            quota.check_size(&metadata, end.max(metadata.len()))?;
        }
        let result = file.write_all_at(data, offset);
        // Even an error can follow a partial write: charge the actual size.
        if let Some(quota) = quota
            && let Ok(metadata) = Attr::of(file)
        {
            quota.observe(&metadata);
        }
        result.map_err(|error| errno(&error))?;
        let mut out = Vec::with_capacity(8);
        out.extend_from_slice(&u32::try_from(size).map_err(|_| EINVAL)?.to_le_bytes());
        out.extend_from_slice(&0_u32.to_le_bytes());
        Ok(out)
    }

    fn prepare_sync(&self, body: &mut Body<'_>) -> std::result::Result<FileSync, i32> {
        let handle = body.u64()?;
        let datasync = body.u32()? & 1 != 0;
        let file = self
            .file_handle(handle)?
            .try_clone()
            .map_err(|error| errno(&error))?;
        Ok(FileSync { file, datasync })
    }

    /// Makes a rename or a new name in the folder survive a Mac power loss.
    fn prepare_directory_sync(&self, node: u64) -> std::result::Result<FileSync, i32> {
        let relative = self.node_path(node)?;
        if relative.as_os_str().is_empty() {
            return Err(EINVAL);
        }
        let directory = self.open_directory(&relative)?;
        Ok(FileSync {
            file: directory.into(),
            datasync: false,
        })
    }

    /// Opens the folder itself; a symlink in its place is refused.
    fn open_directory(&self, relative: &Path) -> std::result::Result<std::os::fd::OwnedFd, i32> {
        let host = self.host_path(relative)?;
        if host.name == "." {
            beneath::open_dirs(&host.dir, Path::new(""))
        } else {
            beneath::open_dir(&host.dir, &host.name)
        }
        .map_err(|error| errno(&error))
    }

    fn statfs(&mut self, node: u64) -> Reply {
        // The synthetic root reports the first share's volume.
        let relative = self.node_path(node)?;
        let share = match self.split(&relative) {
            Ok((share, _)) => Some(share),
            Err(_) => self.shares.values().next(),
        };
        let stats = match share {
            Some(share) => rustix::fs::fstatvfs(share.dir.as_fd()).map(VolumeStats::from),
            None => rustix::fs::statvfs("/").map(VolumeStats::from),
        }
        .map_err(sys)?;
        let mut out = Vec::with_capacity(80);
        for value in [
            stats.blocks,
            stats.free,
            stats.available,
            stats.files,
            stats.free_files,
        ] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&stats.block_size.to_le_bytes());
        out.extend_from_slice(&255_u32.to_le_bytes()); // namelen
        out.extend_from_slice(&stats.fragment_size.to_le_bytes());
        out.resize(80, 0);
        Ok(out)
    }

    fn opendir(&mut self, node: u64) -> Reply {
        self.ensure_handle_capacity()?;
        let relative = self.node_path(node)?;
        let dot = |name: &str| DirectoryEntry {
            name: OsString::from(name),
            ino: 0,
            kind: 4,
        };
        if relative.as_os_str().is_empty() {
            let entries: Vec<_> = [dot("."), dot("..")]
                .into_iter()
                .chain(self.shares.keys().map(|name| DirectoryEntry {
                    name: name.clone(),
                    ino: 0,
                    kind: 4,
                }))
                .collect();
            let bytes = entries.iter().map(directory_entry_bytes).sum();
            return self.open_reply(
                Handle::Directory {
                    entries,
                    share: None,
                    bytes,
                },
                false,
            );
        }
        // List the opened descriptor, never the path.
        let directory = self.open_directory(&relative)?;
        let mut entries = vec![dot("."), dot("..")];
        let mut bytes: usize = entries.iter().map(directory_entry_bytes).sum();
        self.check_directory_bytes(bytes)?;
        for entry in rustix::fs::Dir::read_from(&directory).map_err(sys)? {
            let entry = entry.map_err(sys)?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            let kind = match entry.file_type() {
                rustix::fs::FileType::Directory => 4,
                rustix::fs::FileType::RegularFile => 8,
                rustix::fs::FileType::Symlink => 10,
                rustix::fs::FileType::Fifo => 1,
                rustix::fs::FileType::CharacterDevice => 2,
                rustix::fs::FileType::BlockDevice => 6,
                rustix::fs::FileType::Socket => 12,
                rustix::fs::FileType::Unknown => 0,
            };
            let entry = DirectoryEntry {
                name: name.to_owned(),
                ino: entry.ino(),
                kind,
            };
            bytes = bytes
                .checked_add(directory_entry_bytes(&entry))
                .ok_or(ENOMEM)?;
            self.check_directory_bytes(bytes)?;
            entries.push(entry);
        }
        let (share, _) = self.split(&relative)?;
        let owner = (relative.iter().next().ok_or(EPERM)?.to_owned(), share.key());
        self.open_reply(
            Handle::Directory {
                entries,
                share: Some(owner),
                bytes,
            },
            false,
        )
    }

    fn readdir(&mut self, body: &mut Body<'_>) -> Reply {
        let handle = body.u64()?;
        let offset = usize::try_from(body.u64()?).map_err(|_| EINVAL)?;
        let size = body.u32()?.min(MAX_WRITE) as usize;
        let Some(Handle::Directory { entries, .. }) = self.handles.get(&handle) else {
            return Err(EBADF);
        };
        let mut out = Vec::with_capacity(size.min(64 * 1024));
        for (index, entry) in entries.iter().enumerate().skip(offset) {
            let name = entry.name.as_bytes();
            let record = (24 + name.len()).next_multiple_of(8);
            if out.len() + record > size {
                break;
            }
            out.extend_from_slice(&entry.ino.to_le_bytes());
            out.extend_from_slice(&(index as u64 + 1).to_le_bytes());
            out.extend_from_slice(&u32::try_from(name.len()).map_err(|_| EINVAL)?.to_le_bytes());
            out.extend_from_slice(&entry.kind.to_le_bytes());
            out.extend_from_slice(name);
            out.resize(out.len().next_multiple_of(8), 0);
        }
        Ok(out)
    }

    fn access(&mut self, node: u64, body: &mut Body<'_>) -> Reply {
        let mask = body.u32()?;
        let relative = self.node_path(node)?;
        if mask & LINUX_W_OK != 0 && self.read_only(&relative) {
            return Err(EROFS);
        }
        if relative.as_os_str().is_empty() {
            return Ok(Vec::new());
        }
        // Existence is the check; the host enforces permissions on use, and
        // the guest kernel checks execute bits itself.
        self.metadata(node)?;
        Ok(Vec::new())
    }
}

/// The fields of a `SETATTR` request. Ownership changes (`FATTR_UID`/`GID`)
/// are accepted and ignored.
struct AttrChange {
    valid: u32,
    handle: u64,
    size: u64,
    atime: (u64, u32),
    mtime: (u64, u32),
    mode: u32,
}

impl AttrChange {
    fn read(body: &mut Body<'_>) -> std::result::Result<Self, i32> {
        let valid = body.u32()?;
        body.skip(4)?;
        let handle = body.u64()?;
        let size = body.u64()?;
        body.skip(8)?; // lock_owner
        let atime = body.u64()?;
        let mtime = body.u64()?;
        body.skip(8)?; // ctime
        let atime_nanos = body.u32()?;
        let mtime_nanos = body.u32()?;
        body.skip(4)?; // ctimensec
        let mode = body.u32()?;
        Ok(Self {
            valid,
            handle,
            size,
            atime: (atime, atime_nanos),
            mtime: (mtime, mtime_nanos),
            mode,
        })
    }

    fn touches(&self) -> bool {
        self.valid
            & (FATTR_MODE
                | FATTR_SIZE
                | FATTR_ATIME
                | FATTR_MTIME
                | FATTR_ATIME_NOW
                | FATTR_MTIME_NOW)
            != 0
    }

    /// Fields omitted by the valid mask are ignored, including their nanoseconds.
    fn times(&self) -> std::result::Result<Option<fs::FileTimes>, i32> {
        let valid = self.valid;
        if valid & (FATTR_ATIME | FATTR_MTIME) == 0 {
            return Ok(None);
        }
        let mut times = fs::FileTimes::new();
        if valid & FATTR_ATIME != 0 {
            let now = valid & FATTR_ATIME_NOW != 0;
            times = times.set_accessed(fuse_timestamp(self.atime.0, self.atime.1, now)?);
        }
        if valid & FATTR_MTIME != 0 {
            let now = valid & FATTR_MTIME_NOW != 0;
            times = times.set_modified(fuse_timestamp(self.mtime.0, self.mtime.1, now)?);
        }
        Ok(Some(times))
    }
}

/// FUSE carries signed Unix seconds in a u64 wire field. Nanoseconds are a
/// positive fraction of that second, even before the epoch.
fn fuse_timestamp(seconds: u64, nanos: u32, now: bool) -> std::result::Result<SystemTime, i32> {
    if now {
        return Ok(SystemTime::now());
    }
    if nanos >= 1_000_000_000 {
        return Err(EINVAL);
    }
    let seconds = i64::from_ne_bytes(seconds.to_ne_bytes());
    let time = if seconds < 0 {
        let magnitude = seconds.unsigned_abs();
        let before_epoch = if nanos == 0 {
            Duration::from_secs(magnitude)
        } else {
            Duration::new(magnitude - 1, 1_000_000_000 - nanos)
        };
        UNIX_EPOCH.checked_sub(before_epoch)
    } else {
        UNIX_EPOCH.checked_add(Duration::new(seconds.unsigned_abs(), nanos))
    };
    time.ok_or(EOVERFLOW)
}

/// Darwin can report pre-epoch fractions with negative `tv_nsec`. Normalize to
/// FUSE's floor seconds and positive nanoseconds without clamping negative dates.
fn fuse_timestamp_fields(seconds: i64, nanos: i64) -> (u64, u32) {
    let seconds = i128::from(seconds) + i128::from(nanos.div_euclid(1_000_000_000));
    let Ok(seconds) = i64::try_from(seconds) else {
        return (0, 0);
    };
    (
        u64::from_ne_bytes(seconds.to_ne_bytes()),
        u32::try_from(nanos.rem_euclid(1_000_000_000)).unwrap_or(0),
    )
}

fn check_share_file_size(name: &OsStr, size: u64) -> std::result::Result<(), i32> {
    if name
        .to_str()
        .and_then(SharedFolder::file_size_limit)
        .is_some_and(|limit| size > limit)
    {
        Err(EFBIG)
    } else {
        Ok(())
    }
}

fn reply(unique: u64, error: i32, payload: &[u8]) -> Vec<u8> {
    let length = u32::try_from(OUT_HEADER + payload.len()).expect("FUSE reply fits u32");
    let mut out = Vec::with_capacity(OUT_HEADER + payload.len());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&error.to_le_bytes());
    out.extend_from_slice(&unique.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Translate a macOS errno into the Linux value the guest expects. The
/// classic values 1-34 agree; most later ones differ. A Linux host (used
/// only to run these tests) already speaks the guest's numbering.
#[cfg(not(target_vendor = "apple"))]
fn errno(error: &io::Error) -> i32 {
    error.raw_os_error().unwrap_or(EIO)
}

/// Translate a macOS errno into the Linux value the guest expects. The
/// classic values 1-34 agree; most later ones differ.
#[cfg(target_vendor = "apple")]
fn errno(error: &io::Error) -> i32 {
    match error.raw_os_error() {
        Some(code @ 1..=34) => code,
        Some(35) => 11,       // EAGAIN
        Some(36) => 115,      // EINPROGRESS
        Some(45 | 102) => 95, // ENOTSUP, EOPNOTSUPP
        Some(60) => 110,      // ETIMEDOUT
        Some(62) => 40,       // ELOOP (O_NOFOLLOW_ANY met a symlink)
        Some(63) => 36,       // ENAMETOOLONG
        Some(66) => 39,       // ENOTEMPTY
        Some(69) => 122,      // EDQUOT
        Some(78) => 38,       // ENOSYS
        Some(84) => 75,       // EOVERFLOW
        Some(89) => 125,      // ECANCELED
        Some(93) => 61,       // ENOATTR -> ENODATA
        _ => EIO,
    }
}

struct VolumeStats {
    blocks: u64,
    free: u64,
    available: u64,
    files: u64,
    free_files: u64,
    block_size: u32,
    fragment_size: u32,
}

impl From<rustix::fs::StatVfs> for VolumeStats {
    fn from(stats: rustix::fs::StatVfs) -> Self {
        Self {
            blocks: stats.f_blocks,
            free: stats.f_bfree,
            available: stats.f_bavail,
            files: stats.f_files,
            free_files: stats.f_ffree,
            block_size: u32::try_from(stats.f_bsize).unwrap_or(4096),
            fragment_size: u32::try_from(stats.f_frsize).unwrap_or(4096),
        }
    }
}

/// Whether a symlink at `link` (`<share>/<path>`) to `target` resolves inside
/// its share.
fn symlink_stays_inside(link: &Path, target: &OsStr) -> bool {
    symlink_climb(target).is_some_and(|climb| climb <= link_dir_depth(link))
}

/// Like [`symlink_stays_inside`] for an existing link moved to a directory
/// `depth` below the share root. An absolute target (only a Mac program can
/// make one in a user share) resolves the same wherever the link moves.
fn moved_link_stays_inside(depth: usize, target: &OsStr) -> bool {
    Path::new(target).has_root() || symlink_climb(target).is_some_and(|climb| climb <= depth)
}

/// How many levels a relative target climbs from the link's directory: its
/// leading `..` components. `None` for an absolute target, or for a `..`
/// after a normal component, which may be a link to anywhere in the share.
fn symlink_climb(target: &OsStr) -> Option<usize> {
    let mut climb = 0;
    let mut descended = false;
    for component in Path::new(target).components() {
        match component {
            std::path::Component::ParentDir if !descended => climb += 1,
            std::path::Component::Normal(_) => descended = true,
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(climb)
}

/// Depth below the share root of the directory holding `entry`
/// (`<share>/<path>`).
fn link_dir_depth(entry: &Path) -> usize {
    entry.components().count().saturating_sub(2)
}

fn host_statvfs(path: &Path) -> io::Result<VolumeStats> {
    Ok(rustix::fs::statvfs(path)?.into())
}

/// Change permission bits without following a symlink that replaced the
/// entry after its type was checked. macOS supports `AT_SYMLINK_NOFOLLOW`
/// for `fchmodat`; Linux (used only to run these tests) does not, so there
/// the entry is opened no-follow and changed through its descriptor.
fn chmod_no_follow(target: &Target, mode: u32) -> std::result::Result<(), i32> {
    #[cfg(target_vendor = "apple")]
    {
        rustix::fs::chmodat(
            &target.dir,
            &target.name,
            raw_mode(mode),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(sys)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let file = target
            .openat(OFlags::RDONLY | OFlags::NONBLOCK, 0)
            .map_err(|error| errno(&error))?;
        rustix::fs::fchmod(&file, raw_mode(mode)).map_err(sys)
    }
}

/// Rename between two already-resolved parents. `RENAME_NOREPLACE` maps to
/// the atomic exclusive rename (`renameatx_np(RENAME_EXCL)` on macOS); a
/// volume that cannot do that falls back to check-then-rename, as before.
fn rename_at(old: &Target, new: &Target, no_replace: bool) -> std::result::Result<(), i32> {
    if no_replace {
        match rustix::fs::renameat_with(
            &old.dir,
            &old.name,
            &new.dir,
            &new.name,
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            Err(
                rustix::io::Errno::NOTSUP | rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS,
            ) => {
                if new.stat().is_ok() {
                    return Err(EEXIST);
                }
            }
            result => return result.map_err(sys),
        }
    }
    rustix::fs::renameat(&old.dir, &old.name, &new.dir, &new.name).map_err(sys)
}

/// Shared folders with one request open, which ends `after` it was handed
/// over. The receiver hears when the reply has been given.
#[cfg(test)]
pub(crate) fn slow_shared_folders(
    memory: &mut impl GuestAddressSpace,
    thread_memory: impl GuestAddressSpace + Send + 'static,
    after: Duration,
) -> (SharedFolders, Receiver<()>) {
    let (answered, done) = mpsc::channel();
    let shares = SharedFolders::start(thread_memory, move |jobs, answer| {
        let Ok(ShareJob::Request { id, .. }) = jobs.recv() else {
            return;
        };
        std::thread::sleep(after);
        answer(id, Some(reply(7, 0, &[])));
        let _ = answered.send(());
    })
    .unwrap();
    tests::configure_request_queue(&mut shares.lock());
    tests::post_request(memory, 0, &tests::request(FSYNC, 1, &[0; 16]), 16);
    shares.lock().process_queue(1, memory).unwrap();
    (shares, done)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct QueueMemory(Vec<u8>);

    impl GuestAddressSpace for QueueMemory {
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

    pub(super) fn configure_request_queue(device: &mut FsDevice) {
        let queue = device.transport.queue_mut(1).unwrap();
        queue.set_size(8).unwrap();
        queue.set_descriptor_low(0x1000).unwrap();
        queue.set_driver_low(0x2000).unwrap();
        queue.set_device_low(0x3000).unwrap();
        queue.set_ready(1).unwrap();
    }

    pub(super) fn post_request(
        memory: &mut impl GuestAddressSpace,
        slot: u16,
        payload: &[u8],
        capacity: u32,
    ) {
        let head = slot * 2;
        let start = 0x4000 + u64::from(slot) * 256;
        let result = 0x5000 + u64::from(slot) * 256;
        let table = 0x1000 + u64::from(head) * 16;
        let mut input = start.to_le_bytes().to_vec();
        input.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
        input.extend_from_slice(&u16::from(capacity != 0).to_le_bytes());
        input.extend_from_slice(&(head + 1).to_le_bytes());
        let mut output = result.to_le_bytes().to_vec();
        output.extend_from_slice(&capacity.to_le_bytes());
        output.extend_from_slice(&[2, 0, 0, 0]);
        memory.write(start, payload).unwrap();
        memory.write(table, &input).unwrap();
        memory.write(table + 16, &output).unwrap();
        memory
            .write(0x2004 + u64::from(slot) * 2, &head.to_le_bytes())
            .unwrap();
        memory.write(0x2002, &(slot + 1).to_le_bytes()).unwrap();
    }

    /// Guest memory the share thread and the test both use.
    #[derive(Clone)]
    struct SharedMemory(Arc<Mutex<QueueMemory>>);

    impl SharedMemory {
        fn new(bytes: usize) -> Self {
            Self(Arc::new(Mutex::new(QueueMemory(vec![0; bytes]))))
        }

        fn bytes<const N: usize>(&self, address: u64) -> [u8; N] {
            let mut bytes = [0; N];
            self.read(address, &mut bytes).unwrap();
            bytes
        }

        fn used(&self) -> usize {
            usize::from(u16::from_le_bytes(self.bytes(0x3002)))
        }

        fn wait_for(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.used() < count {
                assert!(Instant::now() < deadline, "no reply");
                std::thread::yield_now();
            }
        }
    }

    impl GuestAddressSpace for SharedMemory {
        fn read(&self, address: u64, bytes: &mut [u8]) -> Result<()> {
            self.0.lock().unwrap().read(address, bytes)
        }

        fn write(&mut self, address: u64, bytes: &[u8]) -> Result<()> {
            self.0.lock().unwrap().write(address, bytes)
        }
    }

    fn start(server: FuseServer, memory: &SharedMemory) -> SharedFolders {
        server.start(memory.clone()).unwrap()
    }

    /// A device whose share thread is the test.
    fn stuck_device() -> (FsDevice, Receiver<ShareJob>) {
        let (jobs, queue) = mpsc::channel();
        let mut device = FsDevice::new(jobs);
        configure_request_queue(&mut device);
        (device, queue)
    }

    #[test]
    fn a_stuck_volume_does_not_hold_the_device_loop() {
        let (mut device, jobs) = stuck_device();
        let mut memory = SharedMemory::new(0x6000);
        for slot in 0..3 {
            post_request(&mut memory, slot, &request(FSYNC, 1, &[0; 16]), 16);
        }
        device.process_queue(1, &mut memory).unwrap();
        device.service_pending_work(&mut memory).unwrap();
        assert_eq!(memory.used(), 0);

        let device = Arc::new(Mutex::new(device));
        for error in [0, -EIO] {
            let Ok(ShareJob::Request { id, .. }) = jobs.try_recv() else {
                panic!("request not handed over");
            };
            lock(&device).answer(&mut memory, id, Some(&reply(7, error, &[])));
        }
        assert_eq!(memory.used(), 2);
        assert_eq!(memory.bytes::<16>(0x5000), *reply(7, 0, &[]));
        assert_eq!(memory.bytes::<16>(0x5100), *reply(7, -EIO, &[]));

        // The thread is gone: the rest fails.
        drop(FailRest(device, memory.clone()));
        assert_eq!(memory.used(), 3);
        assert_eq!(memory.bytes::<16>(0x5200), *reply(7, -EIO, &[]));
    }

    #[test]
    fn a_reset_drops_replies_that_come_later() {
        let (mut device, jobs) = stuck_device();
        let mut memory = SharedMemory::new(0x6000);
        post_request(&mut memory, 0, &request(FSYNC, 1, &[0; 16]), 16);
        device.process_queue(1, &mut memory).unwrap();
        device.write(0x070, 4, 0, &mut memory).unwrap();
        configure_request_queue(&mut device);
        memory.write(0x2002, &[0; 2]).unwrap();
        post_request(&mut memory, 0, &request(FSYNC, 1, &[0; 16]), 16);
        device.process_queue(1, &mut memory).unwrap();

        let Ok(ShareJob::Request { id: old, .. }) = jobs.try_recv() else {
            panic!("first request");
        };
        assert!(matches!(jobs.try_recv(), Ok(ShareJob::Reset)));
        let Ok(ShareJob::Request { id: new, .. }) = jobs.try_recv() else {
            panic!("second request");
        };
        device.answer(&mut memory, old, Some(&reply(7, -EIO, &[])));
        assert_eq!(memory.used(), 0);
        device.answer(&mut memory, new, Some(&reply(7, 0, &[])));
        assert_eq!(memory.used(), 1);
        assert_eq!(memory.bytes::<16>(0x5000), *reply(7, 0, &[]));
    }

    #[test]
    fn a_stopped_device_leaves_guest_memory_alone() {
        let (mut device, jobs) = stuck_device();
        let mut memory = SharedMemory::new(0x6000);
        post_request(&mut memory, 0, &request(FSYNC, 1, &[0; 16]), 16);
        device.process_queue(1, &mut memory).unwrap();
        let device = Arc::new(Mutex::new(device));
        let (_stuck, ended) = mpsc::channel();
        drop(SharedFolders {
            device: Arc::clone(&device),
            ended,
        });
        let Ok(ShareJob::Request { id, .. }) = jobs.try_recv() else {
            panic!("request not handed over");
        };
        lock(&device).answer(&mut memory, id, Some(&reply(7, 0, &[])));
        assert_eq!(memory.used(), 0);
    }

    #[test]
    fn a_full_queue_goes_on_after_a_reply() {
        let (mut device, jobs) = stuck_device();
        let (woke, woken) = mpsc::channel();
        device.install_wake(Box::new(move || woke.send(()).unwrap()));
        let mut memory = SharedMemory::new(0x6000);
        for slot in 0..4 {
            post_request(&mut memory, slot, &request(READ, 1, &[0; 40]), 3 << 20);
        }
        device.process_queue(1, &mut memory).unwrap();
        let Ok(ShareJob::Request { id, .. }) = jobs.try_recv() else {
            panic!("request not handed over");
        };
        assert!(woken.try_recv().is_err());
        device.answer(&mut memory, id, Some(&reply(7, 0, &[])));
        woken
            .try_recv()
            .expect("the loop sleeps on a waiting request");
        device.service_pending_work(&mut memory).unwrap();
        assert_eq!(jobs.try_iter().count(), 3);
    }

    #[test]
    fn requests_in_flight_are_bounded() {
        let (mut device, jobs) = stuck_device();
        let mut memory = QueueMemory(vec![0; 0x6000]);
        for slot in 0..4 {
            post_request(&mut memory, slot, &request(READ, 1, &[0; 40]), 3 << 20);
        }
        device.process_queue(1, &mut memory).unwrap();
        assert_eq!(jobs.try_iter().count(), 3);
        assert!(!device.has_pending_work(), "the loop would spin");
    }

    #[test]
    fn a_replaced_folder_is_noticed_without_the_device_loop() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("share");
        let list = directory.path().join("list");
        fs::create_dir(&root).unwrap();
        fs::write(&list, "").unwrap();
        let folders = [SharedFolder {
            name: "s".into(),
            path: root.clone(),
            read_only: false,
        }];
        let mut memory = SharedMemory::new(0x6000);
        let shares = SharedFolders::new(&folders, Some(&list), 4096, memory.clone()).unwrap();
        configure_request_queue(&mut shares.lock());
        fs::rename(&root, directory.path().join("old")).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("new"), b"").unwrap();
        std::thread::sleep(ShareWatcher::INTERVAL * 3);

        post_request(&mut memory, 0, &request(LOOKUP, ROOT_NODE, b"s\0"), 200);
        shares.lock().process_queue(1, &mut memory).unwrap();
        memory.wait_for(1);
        let node = u64::from_le_bytes(memory.bytes(0x5010));
        post_request(&mut memory, 1, &request(LOOKUP, node, b"new\0"), 200);
        shares.lock().process_queue(1, &mut memory).unwrap();
        memory.wait_for(2);
        assert_eq!(memory.bytes::<4>(0x5104), [0; 4]);
    }

    #[test]
    fn temporarily_unreadable_shared_folder_list_is_retried_without_another_edit() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("list");
        let mut watcher = ShareWatcher::new(&list, &[], Shares::new());
        fs::write(&list, "").unwrap();
        let now = Instant::now();
        assert!(
            watcher
                .read_changed_list(now, |_| Err(io::ErrorKind::Interrupted.into()))
                .is_none()
        );
        assert!(
            watcher
                .read_changed_list(now + Duration::from_secs(1), |_| panic!("retry too soon"))
                .is_none()
        );
        assert_eq!(
            watcher
                .read_changed_list(now + Duration::from_secs(4), |p| fs::read_to_string(p))
                .unwrap()
                .len(),
            0
        );
        assert!(
            watcher
                .read_changed_list(now + Duration::from_secs(6), |_| panic!("already applied"))
                .is_none()
        );

        fs::write(&list, "not valid TOML [[").unwrap();
        assert!(
            watcher
                .read_changed_list(now + Duration::from_secs(8), |p| fs::read_to_string(p))
                .is_none()
        );
        assert!(
            watcher
                .read_changed_list(now + Duration::from_secs(15), |_| panic!(
                    "malformed list reread"
                ))
                .is_none()
        );
    }

    #[test]
    fn settings_change_while_a_look_waits_for_a_volume() {
        let directory = tempfile::tempdir().unwrap();
        let list = directory.path().join("list");
        let entry = |name: &str| SharedFolder {
            name: name.into(),
            path: directory.path().join(name),
            read_only: false,
        };
        let folders = [entry("gone"), entry("here"), entry("late")];
        for folder in &folders[..2] {
            fs::create_dir(&folder.path).unwrap();
        }
        fs::write(&list, "").unwrap();
        let (shares, problems) = resolve_shares(&folders);
        assert_eq!(problems.len(), 1);
        let mut watcher = ShareWatcher::new(&list, &folders, shares);
        let names = |shares: Option<Shares>| {
            shares.map(|shares| {
                let names = shares.into_keys();
                names
                    .map(|name| name.into_string().unwrap())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(names(watcher.look()), None);

        // A folder that was missing is back.
        fs::create_dir(&folders[2].path).unwrap();
        let all = ["gone", "here", "late"].map(String::from).to_vec();
        assert_eq!(names(watcher.look()), Some(all));
        assert_eq!(names(watcher.look()), None);

        // A look that never ends holds back the next one, but not Settings.
        let (stuck, looking) = mpsc::channel();
        watcher.looking = Some(looking);
        fs::remove_dir(&folders[2].path).unwrap();
        assert_eq!(names(watcher.look()), None);
        fs::write(
            &list,
            format!(
                "[[shared_folders]]\nname = \"here\"\npath = {:?}\nread_only = false\n",
                folders[1].path
            ),
        )
        .unwrap();
        assert_eq!(names(watcher.look()), Some(vec!["here".into()]));
        assert!(stuck.send(None).is_err());
        assert_eq!(names(watcher.look()), None);
    }

    #[test]
    fn a_folder_sync_reaches_the_folder() {
        let (_directory, mut server, share, _root) = server(false);
        let body = [0; 16];
        let sync = server.handle(&request(FSYNCDIR, share, &body));
        let Some(FuseReply::Sync { job, .. }) = sync else {
            panic!("answered without a sync");
        };
        assert!(job.file.metadata().unwrap().is_dir());
        job.run().unwrap();
    }

    #[test]
    fn bad_buffers_do_not_stop_shared_folder_reads() {
        let (_directory, mut server, share, root) = server(false);
        let (node, handle) = create(&mut server, share, "save.dat");
        fs::write(root.join("save.dat"), b"save").unwrap();
        let mut memory = SharedMemory::new(0x6000);
        let shares = start(server, &memory);
        configure_request_queue(&mut shares.lock());
        let read = request(READ, node, &io_body(handle, 0, 4));
        let oversized = request(READ, node, &io_body(handle, 0, 4 * 1024 * 1024));
        post_request(&mut memory, 0, &read, 0);
        post_request(&mut memory, 1, &oversized, 4 * 1024 * 1024 + 16);
        post_request(&mut memory, 2, &read, 4 * 1024 * 1024 + 16);
        shares.lock().process_queue(1, &mut memory).unwrap();
        while memory.used() < 3 {
            shares.lock().service_pending_work(&mut memory).unwrap();
        }
        assert_eq!(memory.bytes::<4>(0x3008), [0; 4]);
        assert_eq!(memory.bytes::<16>(0x5100), *reply(7, -ENOMEM, &[]));
        assert_eq!(memory.bytes::<20>(0x5200), *reply(7, 0, b"save"));
    }

    #[test]
    fn filesystem_batches_yield_and_resume_both_queues_without_new_notifications() {
        for index in 0..2 {
            let mut memory = SharedMemory::new(0x10000);
            let shares = start(FuseServer::new(4096), &memory);
            let mut device = shares.lock();
            let queue = device.transport.queue_mut(index).unwrap();
            queue.set_size(64).unwrap();
            queue.set_descriptor_low(0x1000).unwrap();
            queue.set_driver_low(0x2000).unwrap();
            queue.set_device_low(0x3000).unwrap();
            queue.set_ready(1).unwrap();
            let count = QUEUE_SERVICE_BUDGET + 3;
            for i in 0..count {
                let address = 0x4000 + u64::try_from(i).unwrap() * 64;
                let request = request(FORGET, 99, &1_u64.to_le_bytes());
                let mut descriptor = address.to_le_bytes().to_vec();
                descriptor.extend(u32::try_from(request.len()).unwrap().to_le_bytes());
                descriptor.extend([0_u8; 4]);
                memory
                    .write(0x1000 + u64::try_from(i).unwrap() * 16, &descriptor)
                    .unwrap();
                memory.write(address, &request).unwrap();
                memory
                    .write(
                        0x2004 + u64::try_from(i).unwrap() * 2,
                        &u16::try_from(i).unwrap().to_le_bytes(),
                    )
                    .unwrap();
            }
            memory
                .write(0x2002, &u16::try_from(count).unwrap().to_le_bytes())
                .unwrap();
            device.process_queue(index, &mut memory).unwrap();
            assert!(memory.used() < count);
            assert!(device.queue_service_pending[usize::from(index)]);
            drop(device);
            while memory.used() < count {
                shares.lock().service_pending_work(&mut memory).unwrap();
            }
            shares.lock().service_pending_work(&mut memory).unwrap();
            assert!(!shares.lock().has_pending_work());
            for i in 0..count {
                assert_eq!(
                    u32::from_le_bytes(memory.bytes(0x3004 + i as u64 * 8)),
                    u32::try_from(i).unwrap()
                );
            }
        }
    }

    pub(super) fn request(opcode: u32, node: u64, body: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let length = u32::try_from(IN_HEADER + body.len()).unwrap();
        bytes.extend_from_slice(&length.to_le_bytes());
        bytes.extend_from_slice(&opcode.to_le_bytes());
        bytes.extend_from_slice(&7_u64.to_le_bytes());
        bytes.extend_from_slice(&node.to_le_bytes());
        bytes.resize(IN_HEADER, 0);
        bytes.extend_from_slice(body);
        bytes
    }

    fn call(server: &mut FuseServer, opcode: u32, node: u64, body: &[u8]) -> Reply {
        let Some(FuseReply::Immediate(out)) = server.handle(&request(opcode, node, body)) else {
            panic!("expected immediate reply");
        };
        let error = i32::from_le_bytes(out[4..8].try_into().unwrap());
        assert_eq!(
            u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize,
            out.len()
        );
        if error == 0 {
            Ok(out[OUT_HEADER..].to_vec())
        } else {
            Err(-error)
        }
    }

    fn name(value: &str) -> Vec<u8> {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        bytes
    }

    fn u64_at(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    fn create(server: &mut FuseServer, parent: u64, file: &str) -> (u64, u64) {
        let mut body = Vec::new();
        for value in [LINUX_O_RDWR, 0o644, 0o022, 0] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.extend_from_slice(&name(file));
        let out = call(server, CREATE, parent, &body).unwrap();
        (u64_at(&out, 0), u64_at(&out, 128))
    }

    fn io_body(handle: u64, offset: u64, size: u32) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&handle.to_le_bytes());
        body.extend_from_slice(&offset.to_le_bytes());
        body.extend_from_slice(&size.to_le_bytes());
        body.resize(40, 0);
        body
    }

    /// A server with one share named `s`; returns its node and Mac folder.
    fn server(read_only: bool) -> (tempfile::TempDir, FuseServer, u64, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap().join("share");
        fs::create_dir(&root).unwrap();
        let mut server = FuseServer::new(4096);
        // Tests must not depend on the free space of the machine running them.
        server.user_share_reserve = 0;
        server.set_shares(BTreeMap::from([(
            OsString::from("s"),
            Share::open(root.clone(), read_only).unwrap(),
        )]));
        let share = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("s")).unwrap(),
            0,
        );
        (directory, server, share, root)
    }

    fn quota_server(bytes: u64, entries: usize) -> (tempfile::TempDir, FuseServer, u64, PathBuf) {
        let (directory, mut server, _, root) = server(false);
        server.set_shares(BTreeMap::from([(
            OsString::from(portwyn_core::GAME_LOGS_SHARE),
            Share::open(root.clone(), false).unwrap(),
        )]));
        server
            .quotas
            .get_mut(OsStr::new(portwyn_core::GAME_LOGS_SHARE))
            .unwrap()
            .limits = quota::Limits {
            bytes,
            entries,
            reserve: 0,
        };
        let share = u64_at(
            &call(
                &mut server,
                LOOKUP,
                ROOT_NODE,
                &name(portwyn_core::GAME_LOGS_SHARE),
            )
            .unwrap(),
            0,
        );
        (directory, server, share, root)
    }

    fn create_body(file: &str) -> Vec<u8> {
        let mut body = Vec::new();
        for value in [LINUX_O_RDWR, 0o644, 0o022, 0] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.extend_from_slice(&name(file));
        body
    }

    fn write_bytes(
        server: &mut FuseServer,
        node: u64,
        handle: u64,
        offset: u64,
        data: &[u8],
    ) -> Reply {
        let mut body = io_body(handle, offset, data.len().try_into().unwrap());
        body.extend_from_slice(data);
        call(server, WRITE, node, &body)
    }

    fn truncate_body(handle: Option<u64>, size: u64) -> Vec<u8> {
        let flags = FATTR_SIZE | if handle.is_some() { FATTR_FH } else { 0 };
        let mut body = flags.to_le_bytes().to_vec();
        body.extend_from_slice(&0_u32.to_le_bytes());
        body.extend_from_slice(&handle.unwrap_or(0).to_le_bytes());
        body.extend_from_slice(&size.to_le_bytes());
        body.resize(88, 0);
        body
    }

    #[test]
    fn live_node_and_handle_caps_recover_after_forget_and_release() {
        let (_directory, mut server, share, root) = server(false);
        assert!(server.quotas.is_empty());
        fs::write(root.join("a"), b"a").unwrap();
        fs::write(root.join("b"), b"b").unwrap();
        server.nodes.limit = 3; // root, share and one file
        server.limits.handles = 1;
        let first = u64_at(&call(&mut server, LOOKUP, share, &name("a")).unwrap(), 0);
        assert_eq!(call(&mut server, LOOKUP, share, &name("b")), Err(ENOMEM));
        assert_eq!(
            call(&mut server, CREATE, share, &create_body("new")),
            Err(ENOMEM)
        );
        assert!(!root.join("new").exists());
        assert!(
            server
                .handle(&request(FORGET, first, &1_u64.to_le_bytes()))
                .is_none()
        );
        let second = u64_at(&call(&mut server, LOOKUP, share, &name("b")).unwrap(), 0);
        let handle = u64_at(
            &call(&mut server, OPEN, second, &0_u32.to_le_bytes()).unwrap(),
            0,
        );
        assert_eq!(
            call(&mut server, OPEN, second, &0_u32.to_le_bytes()),
            Err(EMFILE)
        );
        assert_eq!(
            call(&mut server, CREATE, share, &create_body("new")),
            Err(EMFILE)
        );
        assert!(!root.join("new").exists());
        call(&mut server, RELEASE, second, &handle.to_le_bytes()).unwrap();
        let directory = u64_at(&call(&mut server, OPENDIR, share, &[]).unwrap(), 0);
        assert_eq!(
            call(&mut server, OPEN, second, &0_u32.to_le_bytes()),
            Err(EMFILE)
        );
        call(&mut server, RELEASEDIR, share, &directory.to_le_bytes()).unwrap();
        assert!(call(&mut server, OPEN, second, &0_u32.to_le_bytes()).is_ok());
    }

    #[test]
    fn directory_budget_is_aggregate_and_released_on_close_or_revocation() {
        let (_directory, mut server, share, root) = server(false);
        fs::write(root.join("a"), b"").unwrap();
        let listing_bytes = 3 * std::mem::size_of::<DirectoryEntry>() + 4;
        server.limits.directory_bytes = listing_bytes * 2 - 1;
        let handle = u64_at(&call(&mut server, OPENDIR, share, &[]).unwrap(), 0);
        assert_eq!(server.directory_bytes, listing_bytes);
        assert_eq!(call(&mut server, OPENDIR, share, &[]), Err(ENOMEM));
        assert_eq!(server.directory_bytes, listing_bytes);
        assert_eq!(server.handles.len(), 1);
        call(&mut server, RELEASEDIR, share, &handle.to_le_bytes()).unwrap();
        assert_eq!(server.directory_bytes, 0);
        assert!(call(&mut server, OPENDIR, share, &[]).is_ok());
        server.set_shares(BTreeMap::new());
        assert_eq!(server.directory_bytes, 0);
        assert!(server.handles.is_empty());
    }

    #[test]
    fn aggregate_quota_covers_writes_and_both_truncate_paths() {
        let (_directory, mut server, share, root) = quota_server(8, 8);
        let (a, ah) = create(&mut server, share, "a");
        let (b, bh) = create(&mut server, share, "b");
        write_bytes(&mut server, a, ah, 0, b"12345").unwrap();
        write_bytes(&mut server, b, bh, 0, b"678").unwrap();
        assert_eq!(write_bytes(&mut server, b, bh, 3, b"9"), Err(ENOSPC));
        call(&mut server, SETATTR, a, &truncate_body(None, 4)).unwrap();
        write_bytes(&mut server, b, bh, 3, b"9").unwrap();
        assert_eq!(
            call(&mut server, SETATTR, b, &truncate_body(Some(bh), 5)),
            Err(ENOSPC)
        );
        call(&mut server, SETATTR, b, &truncate_body(Some(bh), 2)).unwrap();
        write_bytes(&mut server, a, ah, 4, b"ab").unwrap();
        assert_eq!(fs::read(root.join("a")).unwrap(), b"1234ab");
        assert_eq!(fs::read(root.join("b")).unwrap(), b"67");
    }

    #[test]
    fn handle_truncate_uses_the_handle_owner_quota() {
        let (directory, mut server, share, root) = quota_server(4, 8);
        let (node, handle) = create(&mut server, share, "log");
        write_bytes(&mut server, node, handle, 0, b"full").unwrap();
        let ordinary = fs::canonicalize(directory.path()).unwrap().join("ordinary");
        fs::create_dir(&ordinary).unwrap();
        let mut shares = server.shares.clone();
        shares.insert(
            OsString::from("ordinary"),
            Share::open(ordinary.clone(), false).unwrap(),
        );
        server.set_shares(shares);
        let other_share = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("ordinary")).unwrap(),
            0,
        );
        let (other_node, _) = create(&mut server, other_share, "save");
        assert_eq!(
            call(
                &mut server,
                SETATTR,
                other_node,
                &truncate_body(Some(handle), 5)
            ),
            Err(ENOSPC)
        );
        assert_eq!(fs::read(root.join("log")).unwrap(), b"full");
        assert_eq!(fs::metadata(ordinary.join("save")).unwrap().len(), 0);
        assert_eq!(
            call(
                &mut server,
                SETATTR,
                node,
                &truncate_body(Some(u64::MAX), 0)
            ),
            Err(EBADF)
        );
    }

    #[test]
    fn unlinked_files_keep_their_charge_until_release_or_device_reset() {
        let (_directory, mut server, share, _root) = quota_server(4, 8);
        let (a, ah) = create(&mut server, share, "a");
        write_bytes(&mut server, a, ah, 0, b"full").unwrap();
        call(&mut server, UNLINK, share, &name("a")).unwrap();
        let (b, bh) = create(&mut server, share, "b");
        assert_eq!(write_bytes(&mut server, b, bh, 0, b"x"), Err(ENOSPC));
        call(&mut server, RELEASE, a, &ah.to_le_bytes()).unwrap();
        write_bytes(&mut server, b, bh, 0, b"next").unwrap();
        call(&mut server, UNLINK, share, &name("b")).unwrap();
        server.reset();
        assert!(server.handles.is_empty());
        let share = u64_at(
            &call(
                &mut server,
                LOOKUP,
                ROOT_NODE,
                &name(portwyn_core::GAME_LOGS_SHARE),
            )
            .unwrap(),
            0,
        );
        let (c, ch) = create(&mut server, share, "c");
        write_bytes(&mut server, c, ch, 0, b"last").unwrap();
    }

    #[test]
    fn hard_links_and_rename_replacement_keep_live_inode_charges() {
        let (_directory, mut server, share, root) = quota_server(8, 3);
        let (a, ah) = create(&mut server, share, "a");
        let (b, bh) = create(&mut server, share, "b");
        write_bytes(&mut server, a, ah, 0, b"1234").unwrap();
        write_bytes(&mut server, b, bh, 0, b"5678").unwrap();
        let mut link = a.to_le_bytes().to_vec();
        link.extend_from_slice(&name("alias"));
        call(&mut server, LINK, share, &link).unwrap();
        let rename = |old: &str, new: &str| {
            let mut body = share.to_le_bytes().to_vec();
            body.extend_from_slice(&name(old));
            body.extend_from_slice(&name(new));
            body
        };
        call(&mut server, RENAME, share, &rename("a", "alias")).unwrap();
        assert!(root.join("a").exists() && root.join("alias").exists());
        assert_eq!(
            call(&mut server, CREATE, share, &create_body("c")),
            Err(ENOSPC)
        );
        call(&mut server, RENAME, share, &rename("a", "b")).unwrap();
        assert_eq!(write_bytes(&mut server, a, ah, 4, b"x"), Err(ENOSPC));
        call(&mut server, RELEASE, b, &bh.to_le_bytes()).unwrap();
        write_bytes(&mut server, a, ah, 4, b"abcd").unwrap();
        call(&mut server, UNLINK, share, &name("alias")).unwrap();
        call(&mut server, UNLINK, share, &name("b")).unwrap();
        let (c, ch) = create(&mut server, share, "c");
        assert_eq!(write_bytes(&mut server, c, ch, 0, b"x"), Err(ENOSPC));
        call(&mut server, RELEASE, a, &ah.to_le_bytes()).unwrap();
        write_bytes(&mut server, c, ch, 0, b"12345678").unwrap();
    }

    #[test]
    fn entry_quota_covers_directories_symlinks_and_regular_creation() {
        let (_directory, mut server, share, root) = quota_server(100, 2);
        let mkdir = |file: &str| {
            let mut body = 0o755_u32.to_le_bytes().to_vec();
            body.extend_from_slice(&0_u32.to_le_bytes());
            body.extend_from_slice(&name(file));
            body
        };
        call(&mut server, MKDIR, share, &mkdir("cache")).unwrap();
        let mut symlink = name("pointer");
        symlink.extend_from_slice(&name("cache"));
        call(&mut server, SYMLINK, share, &symlink).unwrap();
        assert_eq!(
            call(&mut server, CREATE, share, &create_body("file")),
            Err(ENOSPC)
        );
        assert_eq!(
            call(&mut server, MKDIR, share, &mkdir("extra")),
            Err(ENOSPC)
        );
        let mut regular = (S_IFREG | 0o644).to_le_bytes().to_vec();
        regular.resize(16, 0);
        regular.extend_from_slice(&name("regular"));
        assert_eq!(call(&mut server, MKNOD, share, &regular), Err(ENOSPC));
        call(&mut server, UNLINK, share, &name("pointer")).unwrap();
        create(&mut server, share, "file");
        assert!(root.join("file").exists());
        assert!(!root.join("regular").exists());
    }

    fn create_body_with_flags(flags: u32, filename: &str) -> Vec<u8> {
        let mut body = Vec::new();
        for value in [flags, 0o644, 0o022, 0] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.extend_from_slice(&name(filename));
        body
    }

    fn assert_regular_file_behavior(server: &mut FuseServer, share: u64, root: &Path) {
        let (node, handle) = create(server, share, "ordinary");
        let flags = rustix::fs::fcntl_getfl(server.file_handle(handle).unwrap()).unwrap();
        assert!(!flags.contains(OFlags::NONBLOCK));
        let mut write = io_body(handle, 0, 4);
        write.extend_from_slice(b"data");
        call(server, WRITE, node, &write).unwrap();
        let opened = call(server, OPEN, node, &0_u32.to_le_bytes()).unwrap();
        assert_eq!(
            call(server, READ, node, &io_body(u64_at(&opened, 0), 0, 4)).unwrap(),
            b"data",
        );
        std::os::unix::fs::symlink("ordinary", root.join("link")).unwrap();
        let link = u64_at(&call(server, LOOKUP, share, &name("link")).unwrap(), 0);
        assert_eq!(call(server, OPEN, link, &0_u32.to_le_bytes()), Err(40));
        assert_eq!(
            call(
                server,
                CREATE,
                share,
                &create_body_with_flags(LINUX_O_RDWR | LINUX_O_TRUNC, "link")
            ),
            Err(40)
        );
        assert_eq!(fs::read(root.join("ordinary")).unwrap(), b"data");

        call(
            server,
            CREATE,
            share,
            &create_body_with_flags(LINUX_O_RDWR | LINUX_O_TRUNC, "ordinary"),
        )
        .unwrap();
        assert_eq!(fs::metadata(root.join("ordinary")).unwrap().len(), 0);
        fs::create_dir(root.join("directory")).unwrap();
        let directory = u64_at(&call(server, LOOKUP, share, &name("directory")).unwrap(), 0);
        assert_eq!(list(server, directory), [".", ".."]);
        let mut body = vec![0; 88];
        body[0..4].copy_from_slice(&FATTR_MTIME.to_le_bytes());
        call(server, SETATTR, directory, &body).unwrap();
        assert_eq!(
            fs::metadata(root.join("directory"))
                .unwrap()
                .modified()
                .unwrap(),
            UNIX_EPOCH
        );
    }

    #[test]
    fn special_file_opens_return_promptly_without_changing_regular_file_behavior() {
        let (_directory, mut server, share, root) = server(false);
        let fifo = root.join("pipe");
        assert!(
            std::process::Command::new("/usr/bin/mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let _socket = std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
        let (completed, completion) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            for filename in ["pipe", "socket"] {
                let node = u64_at(
                    &call(&mut server, LOOKUP, share, &name(filename)).unwrap(),
                    0,
                );
                let handles = server.handles.len();
                for flags in [
                    0,
                    LINUX_O_WRONLY,
                    LINUX_O_RDWR,
                    LINUX_O_RDWR | LINUX_O_TRUNC,
                ] {
                    assert_eq!(
                        call(&mut server, OPEN, node, &flags.to_le_bytes()),
                        Err(ENXIO)
                    );
                    assert_eq!(
                        call(
                            &mut server,
                            CREATE,
                            share,
                            &create_body_with_flags(flags, filename)
                        ),
                        Err(ENXIO)
                    );
                }
                for flag in [FATTR_SIZE, FATTR_MTIME] {
                    let mut body = vec![0; 88];
                    body[0..4].copy_from_slice(&flag.to_le_bytes());
                    assert_eq!(call(&mut server, SETATTR, node, &body), Err(ENXIO));
                }
                assert_eq!(server.handles.len(), handles);
            }

            assert_regular_file_behavior(&mut server, share, &root);
            completed.send(()).unwrap();
        });
        let result = completion.recv_timeout(Duration::from_secs(2));
        // A regression must fail without abandoning a thread stuck in FIFO open.
        // Only on failure, open an owned peer and keep it alive until reaping.
        let _rescue_peer = if matches!(result, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
            Some(rustix::fs::open(&fifo, OFlags::RDWR | OFlags::NONBLOCK, Mode::empty()).unwrap())
        } else {
            None
        };
        worker.join().unwrap();
        assert!(
            result.is_ok(),
            "special-file request blocked with no FIFO peer"
        );
    }

    fn timestamp_setattr_body(valid: u32, seconds: i64, nanos: u32) -> Vec<u8> {
        let mut body = vec![0; 88];
        body[0..4].copy_from_slice(&valid.to_le_bytes());
        body[32..40].copy_from_slice(&seconds.to_le_bytes());
        body[40..48].copy_from_slice(&seconds.to_le_bytes());
        body[56..60].copy_from_slice(&nanos.to_le_bytes());
        body[60..64].copy_from_slice(&nanos.to_le_bytes());
        body[68..72].copy_from_slice(&0o777_u32.to_le_bytes());
        body
    }

    fn assert_timestamp_flags(
        server: &mut FuseServer,
        node: u64,
        host: &Path,
        unchanged: &fs::Metadata,
    ) {
        // An omitted field is not validated or written, and NOW ignores its payload.
        call(
            server,
            SETATTR,
            node,
            &timestamp_setattr_body(0, i64::MIN, u32::MAX),
        )
        .unwrap();
        assert_eq!(
            fs::metadata(host).unwrap().modified().unwrap(),
            unchanged.modified().unwrap()
        );
        for (flag, now) in [
            (FATTR_ATIME, FATTR_ATIME_NOW),
            (FATTR_MTIME, FATTR_MTIME_NOW),
        ] {
            let previous = fs::metadata(host).unwrap();
            let before = SystemTime::now();
            call(
                server,
                SETATTR,
                node,
                &timestamp_setattr_body(flag | now, i64::MIN, u32::MAX),
            )
            .unwrap();
            let after = SystemTime::now();
            let metadata = fs::metadata(host).unwrap();
            let (changed, omitted) = if flag == FATTR_ATIME {
                (metadata.accessed().unwrap(), metadata.modified().unwrap())
            } else {
                (metadata.modified().unwrap(), metadata.accessed().unwrap())
            };
            assert!(changed >= before && changed <= after);
            assert_eq!(
                omitted,
                if flag == FATTR_ATIME {
                    previous.modified().unwrap()
                } else {
                    previous.accessed().unwrap()
                }
            );
        }
    }

    fn assert_timestamp_endpoints(server: &mut FuseServer, node: u64, root: &Path, host: &Path) {
        // Signed endpoints must not overflow while converting. A filesystem may
        // clamp or reject dates beyond its own range; forward its real errno.
        let control = File::create(root.join("timestamp-control")).unwrap();
        for (seconds, nanos, expected) in [
            (
                i64::MIN,
                0,
                UNIX_EPOCH.checked_sub(Duration::from_secs(1_u64 << 63)),
            ),
            (
                i64::MIN,
                999_999_999,
                UNIX_EPOCH.checked_sub(Duration::new((1_u64 << 63) - 1, 1)),
            ),
            (
                i64::MAX,
                0,
                UNIX_EPOCH.checked_add(Duration::from_secs((1_u64 << 63) - 1)),
            ),
            (
                i64::MAX,
                999_999_999,
                UNIX_EPOCH.checked_add(Duration::new((1_u64 << 63) - 1, 999_999_999)),
            ),
        ] {
            let wire_seconds = u64::from_ne_bytes(seconds.to_ne_bytes());
            assert_eq!(
                fuse_timestamp(wire_seconds, nanos, false),
                expected.ok_or(EOVERFLOW)
            );
            let expected_result = expected.ok_or(EOVERFLOW).and_then(|time| {
                control
                    .set_times(fs::FileTimes::new().set_modified(time))
                    .map_err(|error| errno(&error))
            });
            assert_eq!(
                call(
                    server,
                    SETATTR,
                    node,
                    &timestamp_setattr_body(FATTR_MTIME, seconds, nanos)
                )
                .map(|_| ()),
                expected_result,
            );
            if expected_result.is_ok() {
                assert_eq!(
                    fs::metadata(host).unwrap().modified().unwrap(),
                    control.metadata().unwrap().modified().unwrap(),
                );
            }
        }
    }

    #[test]
    fn setattr_timestamps_preserve_signed_values_flags_and_reject_invalid_fields() {
        let (_directory, mut server, share, root) = server(false);
        let (node, _) = create(&mut server, share, "timestamps");
        let host = root.join("timestamps");
        fs::write(&host, b"unchanged").unwrap();
        for (seconds, nanos, expected) in [
            (0, 0, UNIX_EPOCH),
            (
                1_000_000_000,
                999_999_999,
                UNIX_EPOCH + Duration::new(1_000_000_000, 999_999_999),
            ),
            (-1, 0, UNIX_EPOCH - Duration::from_secs(1)),
            (-1, 250_000_000, UNIX_EPOCH - Duration::from_millis(750)),
            (
                -31_536_000,
                125_000_000,
                UNIX_EPOCH - Duration::new(31_535_999, 875_000_000),
            ),
        ] {
            let out = call(
                &mut server,
                SETATTR,
                node,
                &timestamp_setattr_body(FATTR_ATIME | FATTR_MTIME, seconds, nanos),
            )
            .unwrap();
            let metadata = fs::metadata(&host).unwrap();
            assert_eq!(metadata.accessed().unwrap(), expected);
            assert_eq!(metadata.modified().unwrap(), expected);
            for offset in [40, 48] {
                assert_eq!(
                    u64_at(&out, offset),
                    u64::from_ne_bytes(seconds.to_ne_bytes())
                );
            }
            for offset in [64, 68] {
                assert_eq!(
                    u32::from_le_bytes(out[offset..offset + 4].try_into().unwrap()),
                    nanos
                );
            }
        }

        let unchanged = fs::metadata(&host).unwrap();
        for flag in [FATTR_ATIME, FATTR_MTIME] {
            for (seconds, nanos) in [
                (-1, 1_000_000_000),
                (i64::MAX, 1_000_000_000),
                (i64::MIN, u32::MAX),
                (-1, u32::MAX),
            ] {
                assert_eq!(
                    call(
                        &mut server,
                        SETATTR,
                        node,
                        &timestamp_setattr_body(flag | FATTR_SIZE | FATTR_MODE, seconds, nanos)
                    ),
                    Err(EINVAL),
                );
                let metadata = fs::metadata(&host).unwrap();
                assert_eq!(metadata.len(), unchanged.len());
                assert_eq!(metadata.mode(), unchanged.mode());
                assert_eq!(metadata.accessed().unwrap(), unchanged.accessed().unwrap());
                assert_eq!(metadata.modified().unwrap(), unchanged.modified().unwrap());
            }
        }
        assert_timestamp_flags(&mut server, node, &host, &unchanged);

        assert_timestamp_endpoints(&mut server, node, &root, &host);
    }

    #[test]
    fn diagnostic_share_caps_writes_and_both_truncate_paths_without_limiting_user_shares() {
        let (_directory, mut server, _, root) = server(false);
        let ordinary = server.shares[OsStr::new("s")].clone();
        let logs = portwyn_core::GAME_LOGS_SHARE;
        server.set_shares(BTreeMap::from([
            (OsString::from("s"), ordinary.clone()),
            (OsString::from(logs), ordinary),
        ]));
        let log_share = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name(logs)).unwrap(),
            0,
        );
        server
            .quotas
            .get_mut(OsStr::new(logs))
            .unwrap()
            .limits
            .reserve = 0;
        let (node, handle) = create(&mut server, log_share, "steam-123.log");
        let limit = SharedFolder::file_size_limit(logs).unwrap();
        let mut write = io_body(handle, limit - 1, 1);
        write.push(b'x');
        assert!(call(&mut server, WRITE, node, &write).is_ok());
        let mut write = io_body(handle, limit, 1);
        write.push(b'y');
        assert_eq!(call(&mut server, WRITE, node, &write), Err(EFBIG));
        assert_eq!(
            fs::metadata(root.join("steam-123.log")).unwrap().len(),
            limit
        );
        for flags in [FATTR_SIZE, FATTR_SIZE | FATTR_FH] {
            let mut body = flags.to_le_bytes().to_vec();
            body.extend_from_slice(&0_u32.to_le_bytes());
            body.extend_from_slice(&handle.to_le_bytes());
            body.extend_from_slice(&(limit + 1).to_le_bytes());
            body.resize(88, 0);
            assert_eq!(call(&mut server, SETATTR, node, &body), Err(EFBIG));
            body[16..24].copy_from_slice(&0_u64.to_le_bytes());
            assert!(call(&mut server, SETATTR, node, &body).is_ok());
        }
        let ordinary_share = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("s")).unwrap(),
            0,
        );
        let (ordinary_node, ordinary_handle) = create(&mut server, ordinary_share, "save.dat");
        let mut write = io_body(ordinary_handle, limit + 1, 1);
        write.push(b'z');
        assert!(call(&mut server, WRITE, ordinary_node, &write).is_ok());
    }

    #[test]
    fn negotiates_init_within_the_guest_version() {
        let mut body = Vec::new();
        for value in [
            7_u32,
            44,
            128 * 1024,
            FUSE_ASYNC_READ | FUSE_MAX_PAGES | (1 << 30),
        ] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.resize(64, 0);
        for pages in [4 * 1024, 16 * 1024, 64 * 1024] {
            let out = call(&mut FuseServer::new(pages), INIT, 0, &body).unwrap();
            assert_eq!(out.len(), 64);
            assert_eq!(u32::from_le_bytes(out[0..4].try_into().unwrap()), 7);
            assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()), 31);
            assert_eq!(
                u32::from_le_bytes(out[12..16].try_into().unwrap()),
                FUSE_ASYNC_READ | FUSE_MAX_PAGES
            );
            assert_eq!(
                u32::from(u16::from_le_bytes(out[28..30].try_into().unwrap())) * pages,
                MAX_WRITE
            );
        }
    }

    #[test]
    fn create_and_chmod_mask_set_id_bits() {
        let (_directory, mut server, share, root) = server(false);
        let mut body = create_body("program");
        body[4..8].copy_from_slice(&0o6755_u32.to_le_bytes());
        let entry = call(&mut server, CREATE, share, &body).unwrap();
        let path = root.join("program");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o755);
        let mut setattr = timestamp_setattr_body(FATTR_MODE, 0, 0);
        setattr[68..72].copy_from_slice(&0o6700_u32.to_le_bytes());
        call(&mut server, SETATTR, u64_at(&entry, 0), &setattr).unwrap();
        assert_eq!(fs::metadata(path).unwrap().mode() & 0o7777, 0o700);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quarantines_new_saves_without_relabeling_existing_files() {
        let (_directory, mut server, share, root) = server(false);
        let (node, handle) = create(&mut server, share, "save.dat");
        let mut data = io_body(handle, 0, 4);
        data.extend_from_slice(b"save");
        call(&mut server, WRITE, node, &data).unwrap();
        assert_eq!(
            call(&mut server, READ, node, &io_body(handle, 0, 4)).unwrap(),
            b"save"
        );
        let mut value = [0; 128];
        let attr = "com.apple.quarantine";
        let file = File::open(root.join("save.dat")).unwrap();
        let count = rustix::fs::fgetxattr(&file, attr, &mut value[..]).unwrap();
        assert!(
            std::str::from_utf8(&value[..count])
                .unwrap()
                .ends_with(";Portwyn;")
        );

        let mut body = 0o755_u32.to_le_bytes().to_vec();
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(&name("Game.app"));
        call(&mut server, MKDIR, share, &body).unwrap();
        let folder = File::open(root.join("Game.app")).unwrap();
        assert!(rustix::fs::fgetxattr(&folder, attr, &mut value[..]).is_ok());

        fs::write(root.join("existing.dat"), b"existing").unwrap();
        create(&mut server, share, "existing.dat");
        let existing = File::open(root.join("existing.dat")).unwrap();
        assert_eq!(
            rustix::fs::fgetxattr_query(existing, attr),
            Err(rustix::io::Errno::NOATTR)
        );
    }

    #[test]
    fn creates_writes_reads_and_lists_files() {
        let (_directory, mut server, share, root) = server(false);
        let (node, handle) = create(&mut server, share, "save.dat");
        let mut write = io_body(handle, 0, 5);
        write.extend_from_slice(b"hello");
        let out = call(&mut server, WRITE, node, &write).unwrap();
        assert_eq!(u32::from_le_bytes(out[0..4].try_into().unwrap()), 5);
        assert_eq!(
            call(&mut server, READ, node, &io_body(handle, 1, 64)).unwrap(),
            b"ello"
        );
        assert_eq!(fs::read(root.join("save.dat")).unwrap(), b"hello");

        let mut mkdir = Vec::new();
        mkdir.extend_from_slice(&0o755_u32.to_le_bytes());
        mkdir.extend_from_slice(&0o022_u32.to_le_bytes());
        mkdir.extend_from_slice(&name("Saves"));
        call(&mut server, MKDIR, share, &mkdir).unwrap();

        let opened = call(&mut server, OPENDIR, share, &[0; 8]).unwrap();
        let listing = call(
            &mut server,
            READDIR,
            share,
            &io_body(u64_at(&opened, 0), 0, 4096),
        )
        .unwrap();
        let mut names = Vec::new();
        let mut offset = 0;
        while offset < listing.len() {
            let length = u32::from_le_bytes(listing[offset + 16..offset + 20].try_into().unwrap());
            names.push(
                String::from_utf8(listing[offset + 24..offset + 24 + length as usize].to_vec())
                    .unwrap(),
            );
            offset += (24 + length as usize).next_multiple_of(8);
        }
        names.sort();
        assert_eq!(names, [".", "..", "Saves", "save.dat"]);
        // Resuming after the last entry returns nothing more.
        assert!(
            call(
                &mut server,
                READDIR,
                share,
                &io_body(u64_at(&opened, 0), 4, 4096)
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn rename_moves_nodes_beneath_the_renamed_directory() {
        let (_directory, mut server, share, root) = server(false);
        fs::create_dir_all(root.join("game/data")).unwrap();
        fs::write(root.join("game/data/level.pak"), b"pak").unwrap();
        let game = u64_at(&call(&mut server, LOOKUP, share, &name("game")).unwrap(), 0);
        let data = u64_at(&call(&mut server, LOOKUP, game, &name("data")).unwrap(), 0);
        let level = u64_at(
            &call(&mut server, LOOKUP, data, &name("level.pak")).unwrap(),
            0,
        );

        let mut rename = share.to_le_bytes().to_vec();
        rename.extend_from_slice(&name("game"));
        rename.extend_from_slice(&name("renamed"));
        call(&mut server, RENAME, share, &rename).unwrap();

        let attr = call(&mut server, GETATTR, level, &[0; 16]).unwrap();
        assert_eq!(u64_at(&attr, 16 + 8), 3, "size of the moved file");
        assert_eq!(
            server.node_path(level).unwrap(),
            Path::new("s/renamed/data/level.pak")
        );
    }

    #[test]
    fn refuses_to_follow_symlinks_out_of_the_share() {
        let (directory, mut server, share, root) = server(false);
        let outside = fs::canonicalize(directory.path()).unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret"), b"x").unwrap();

        // A link made on the Mac side; the guest can't create this one.
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        let link = u64_at(
            &call(&mut server, LOOKUP, share, &name("escape")).unwrap(),
            0,
        );
        assert_eq!(
            call(&mut server, READLINK, link, &[]).unwrap(),
            outside.as_os_str().as_bytes()
        );
        // Neither a lookup through the link nor opening it reaches the target.
        assert_eq!(call(&mut server, LOOKUP, link, &name("secret")), Err(40));
        assert_eq!(call(&mut server, OPEN, link, &[0; 8]), Err(40));
        assert_eq!(call(&mut server, OPENDIR, link, &[0; 8]), Err(40));
        for bad in ["..", ".", "a/b"] {
            assert_eq!(call(&mut server, LOOKUP, share, &name(bad)), Err(EINVAL));
        }
    }

    #[test]
    fn user_shares_refuse_symlinks_that_leave_the_share() {
        let (_directory, mut server, share, root) = server(false);
        let symlink = |link: &str, target: &str| {
            let mut body = name(link);
            body.extend_from_slice(&name(target));
            body
        };
        call(&mut server, MKDIR, share, &{
            let mut body = Vec::new();
            body.extend_from_slice(&0o755_u32.to_le_bytes());
            body.extend_from_slice(&0o022_u32.to_le_bytes());
            body.extend_from_slice(&name("sub"));
            body
        })
        .unwrap();
        let sub = u64_at(&call(&mut server, LOOKUP, share, &name("sub")).unwrap(), 0);
        for (parent, link, target) in [
            (share, "e", "sub/file"),
            (share, "x", "."),
            (sub, "g", "../e"),
            (sub, "h", "./../x/sub"),
        ] {
            call(&mut server, SYMLINK, parent, &symlink(link, target)).unwrap();
        }
        // `x/..` would leave the share through the link `x -> .`.
        for (parent, link, target) in [
            (share, "a", "/etc/passwd"),
            (share, "b", ".."),
            (share, "c", "x/../../y"),
            (share, "f", "./x/../sub"),
            (sub, "d", "../../share"),
        ] {
            assert_eq!(
                call(&mut server, SYMLINK, parent, &symlink(link, target)),
                Err(EPERM),
                "{target}"
            );
        }
        assert!(!root.join("a").exists() && fs::symlink_metadata(root.join("sub/g")).is_ok());

        // Portwyn's own shares keep their links (the guest owns their layout).
        let (_directory, mut server, logs, _root) = quota_server(1 << 20, 64);
        call(&mut server, SYMLINK, logs, &symlink("abs", "/run/x")).unwrap();
    }

    #[test]
    fn user_shares_keep_a_free_space_reserve() {
        let (_directory, mut server, share, root) = server(false);
        let (node, handle) = create(&mut server, share, "data");
        write_bytes(&mut server, node, handle, 0, b"ok").unwrap();
        server.user_share_reserve = u64::MAX;
        assert_eq!(write_bytes(&mut server, node, handle, 2, b"x"), Err(ENOSPC));
        assert_eq!(
            call(&mut server, CREATE, share, &create_body("more")),
            Err(ENOSPC)
        );
        assert_eq!(fs::read(root.join("data")).unwrap(), b"ok");
        assert!(!root.join("more").exists());
    }

    #[test]
    fn malformed_mutations_leave_symlink_targets_and_read_only_shares_intact() {
        let (directory, mut server, share, root) = server(false);
        let parent = fs::canonicalize(directory.path()).unwrap();
        let outside = parent.join("outside");
        let read_only = parent.join("read-only");
        fs::create_dir(&outside).unwrap();
        fs::create_dir(&read_only).unwrap();
        fs::write(outside.join("canary"), b"keep").unwrap();
        fs::hard_link(outside.join("canary"), read_only.join("canary")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        let mut shares = server.shares.clone();
        shares.insert(
            OsString::from("ro"),
            Share::open(read_only.clone(), true).unwrap(),
        );
        server.set_shares(shares);
        let link = u64_at(
            &call(&mut server, LOOKUP, share, &name("escape")).unwrap(),
            0,
        );
        let ro = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("ro")).unwrap(),
            0,
        );
        let canary = u64_at(&call(&mut server, LOOKUP, ro, &name("canary")).unwrap(), 0);
        let mode = fs::metadata(outside.join("canary")).unwrap().mode();

        for parent in [link, ro] {
            for leaf in ["canary", "new", ".", "..", "..namedfork", &"x".repeat(256)] {
                for (opcode, body) in [(CREATE, create_body(leaf)), (UNLINK, name(leaf))] {
                    for end in 0..=body.len() {
                        assert!(call(&mut server, opcode, parent, &body[..end]).is_err());
                    }
                }
            }
        }
        let change = timestamp_setattr_body(FATTR_MODE, 0, 0);
        for end in 0..=change.len() {
            assert!(call(&mut server, SETATTR, canary, &change[..end]).is_err());
        }
        for path in [&outside, &read_only] {
            assert_eq!(fs::read_dir(path).unwrap().count(), 1);
            assert_eq!(fs::read(path.join("canary")).unwrap(), b"keep");
            assert_eq!(fs::metadata(path.join("canary")).unwrap().mode(), mode);
        }
    }

    #[test]
    fn a_replaced_parent_directory_cannot_redirect_a_stale_node() {
        let (directory, mut server, share, root) = server(false);
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("dir/file"), b"x").unwrap();
        let dir = u64_at(&call(&mut server, LOOKUP, share, &name("dir")).unwrap(), 0);
        let file = u64_at(&call(&mut server, LOOKUP, dir, &name("file")).unwrap(), 0);
        // The host side swaps the directory for a symlink to elsewhere.
        let outside = fs::canonicalize(directory.path()).unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), b"secret").unwrap();
        fs::rename(root.join("dir"), root.join("old")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();
        assert_eq!(call(&mut server, GETATTR, file, &[0; 16]), Err(40));
        assert_eq!(call(&mut server, OPEN, file, &[0; 8]), Err(40));
    }

    #[test]
    fn metadata_changes_through_a_swapped_parent_never_reach_outside() {
        let (directory, mut server, share, root) = server(false);
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("dir/victim"), b"x").unwrap();
        let dir = u64_at(&call(&mut server, LOOKUP, share, &name("dir")).unwrap(), 0);
        let victim = u64_at(&call(&mut server, LOOKUP, dir, &name("victim")).unwrap(), 0);
        let source = create(&mut server, share, "source").0;
        // A host tool replaces the directory with a symlink to elsewhere after
        // the guest looked it up. A path re-resolved by name would now act on
        // `outside`; every operation must fail with ELOOP instead.
        let outside = fs::canonicalize(directory.path()).unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("victim"), b"keep").unwrap();
        fs::rename(root.join("dir"), root.join("old")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();

        let mut mkdir = 0o755_u32.to_le_bytes().to_vec();
        mkdir.extend_from_slice(&0_u32.to_le_bytes());
        mkdir.extend_from_slice(&name("made"));
        let mut symlink = name("made-link");
        symlink.extend_from_slice(&name("anywhere"));
        let mut link = source.to_le_bytes().to_vec();
        link.extend_from_slice(&name("made-hard"));
        let mut rename_in = dir.to_le_bytes().to_vec();
        rename_in.extend_from_slice(&name("source"));
        rename_in.extend_from_slice(&name("moved"));
        let mut rename_out = share.to_le_bytes().to_vec();
        rename_out.extend_from_slice(&name("victim"));
        rename_out.extend_from_slice(&name("taken"));
        let mut chmod = vec![0; 88];
        chmod[0..4].copy_from_slice(&FATTR_MODE.to_le_bytes());
        chmod[68..72].copy_from_slice(&0o777_u32.to_le_bytes());
        for (opcode, node, body) in [
            (MKDIR, dir, mkdir),
            (SYMLINK, dir, symlink),
            (LINK, dir, link),
            (CREATE, dir, create_body("made-file")),
            (UNLINK, dir, name("victim")),
            (RENAME, share, rename_in),
            (RENAME, dir, rename_out),
            (SETATTR, victim, chmod),
            (SETATTR, victim, truncate_body(None, 0)),
            (GETATTR, victim, vec![0; 16]),
            (READLINK, victim, Vec::new()),
            (OPENDIR, dir, vec![0; 8]),
        ] {
            assert_eq!(
                call(&mut server, opcode, node, &body),
                Err(40),
                "opcode {opcode}"
            );
        }
        let names: Vec<_> = fs::read_dir(&outside)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsString::from("victim")]);
        assert_eq!(fs::read(outside.join("victim")).unwrap(), b"keep");
        assert_eq!(
            fs::metadata(outside.join("victim")).unwrap().mode() & 0o777,
            fs::metadata(root.join("source")).unwrap().mode() & 0o777
        );
        assert!(root.join("source").exists());
    }

    #[test]
    fn a_parent_swapped_after_resolution_cannot_redirect_the_operation() {
        // The window the review describes: the parent is checked, then a host
        // tool swaps it for a symlink before the operation runs. The resolved
        // target holds the parent descriptor, so the operation still lands in
        // the directory that was checked (now `old`), never in `outside`.
        let (directory, server, _share, root) = server(false);
        fs::create_dir(root.join("dir")).unwrap();
        fs::write(root.join("dir/victim"), b"x").unwrap();
        fs::write(root.join("dir/doomed"), b"x").unwrap();
        let outside = fs::canonicalize(directory.path()).unwrap().join("outside");
        fs::create_dir(&outside).unwrap();
        for file in ["victim", "doomed"] {
            fs::write(outside.join(file), b"keep").unwrap();
        }
        let victim = server.host_path(Path::new("s/dir/victim")).unwrap();
        let doomed = server.host_path(Path::new("s/dir/doomed")).unwrap();
        let renamed = server.host_path(Path::new("s/dir/renamed")).unwrap();
        let made = server.host_path(Path::new("s/dir/made")).unwrap();
        fs::rename(root.join("dir"), root.join("old")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();
        assert!(
            root.join("dir/victim")
                .canonicalize()
                .unwrap()
                .starts_with(&outside),
            "fixture: the old host path now names the outside file"
        );

        chmod_no_follow(&victim, 0o600).unwrap();
        rustix::fs::unlinkat(&doomed.dir, &doomed.name, AtFlags::empty()).unwrap();
        rename_at(&victim, &renamed, true).unwrap();
        rustix::fs::mkdirat(&made.dir, &made.name, raw_mode(0o755)).unwrap();

        assert_eq!(fs::read(outside.join("victim")).unwrap(), b"keep");
        assert_eq!(fs::read(outside.join("doomed")).unwrap(), b"keep");
        assert!(!outside.join("renamed").exists() && !outside.join("made").exists());
        assert_eq!(
            fs::metadata(root.join("old/renamed")).unwrap().mode() & 0o777,
            0o600
        );
        assert!(!root.join("old/doomed").exists());
        assert!(root.join("old/made").is_dir());
    }

    #[test]
    fn a_replaced_share_root_is_detected_and_revoked_like_a_repointed_share() {
        let (directory, mut server, share, root) = server(false);
        fs::write(root.join("kept"), b"old").unwrap();
        let (file, handle) = create(&mut server, share, "open.dat");
        assert!(!server.shares[OsStr::new("s")].root_moved());
        // Renaming the root on the Mac keeps serving the pinned folder...
        let moved = fs::canonicalize(directory.path()).unwrap().join("moved");
        fs::rename(&root, &moved).unwrap();
        assert!(call(&mut server, LOOKUP, share, &name("kept")).is_ok());
        // ...until the path names a different directory, which is detected
        // and resolved again like repointing the share in Settings.
        fs::create_dir(&root).unwrap();
        fs::write(root.join("new"), b"new").unwrap();
        assert!(server.shares[OsStr::new("s")].root_moved());
        let (shares, problems) = resolve_shares(&[SharedFolder {
            name: "s".into(),
            path: root.clone(),
            read_only: false,
        }]);
        assert!(problems.is_empty());
        server.set_shares(shares);
        assert!(!server.shares[OsStr::new("s")].root_moved());
        assert_eq!(call(&mut server, GETATTR, file, &[0; 16]), Err(ENOENT));
        let mut write = io_body(handle, 0, 1);
        write.push(b'x');
        assert_eq!(call(&mut server, WRITE, share, &write), Err(EBADF));
        let share = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("s")).unwrap(),
            0,
        );
        assert_eq!(list(&mut server, share), [".", "..", "new"]);
        assert!(fs::read(moved.join("open.dat")).unwrap().is_empty());
    }

    #[test]
    fn exclusive_rename_refuses_an_existing_name() {
        let (_directory, mut server, share, root) = server(false);
        create(&mut server, share, "a");
        create(&mut server, share, "b");
        let mut rename = share.to_le_bytes().to_vec();
        rename.extend_from_slice(&RENAME_NOREPLACE.to_le_bytes());
        rename.extend_from_slice(&0_u32.to_le_bytes());
        rename.extend_from_slice(&name("a"));
        rename.extend_from_slice(&name("b"));
        assert_eq!(call(&mut server, RENAME2, share, &rename), Err(EEXIST));
        assert!(root.join("a").exists() && root.join("b").exists());
        let mut rename = share.to_le_bytes().to_vec();
        rename.extend_from_slice(&RENAME_NOREPLACE.to_le_bytes());
        rename.extend_from_slice(&0_u32.to_le_bytes());
        rename.extend_from_slice(&name("a"));
        rename.extend_from_slice(&name("c"));
        assert!(call(&mut server, RENAME2, share, &rename).is_ok());
        assert!(!root.join("a").exists() && root.join("c").exists());
    }

    #[test]
    fn read_only_shares_refuse_changes_and_report_no_write_bits() {
        let (_directory, mut server, share, root) = server(true);
        fs::write(root.join("game.exe"), b"MZ").unwrap();
        let entry = call(&mut server, LOOKUP, share, &name("game.exe")).unwrap();
        let mode = u32::from_le_bytes(entry[40 + 60..40 + 64].try_into().unwrap());
        assert_eq!(mode & 0o222, 0);
        let node = u64_at(&entry, 0);
        assert_eq!(
            call(&mut server, OPEN, node, &LINUX_O_RDWR.to_le_bytes()),
            Err(EROFS)
        );
        assert!(call(&mut server, OPEN, node, &[0; 8]).is_ok());
        assert_eq!(
            call(&mut server, UNLINK, share, &name("game.exe")),
            Err(EROFS)
        );
        let mut access = LINUX_W_OK.to_le_bytes().to_vec();
        access.extend_from_slice(&[0; 4]);
        assert_eq!(call(&mut server, ACCESS, node, &access), Err(EROFS));
    }

    #[test]
    fn forget_releases_nodes_and_unlink_detaches_them() {
        let (_directory, mut server, share, _root) = server(false);
        let (node, handle) = create(&mut server, share, "temp");
        call(&mut server, UNLINK, share, &name("temp")).unwrap();
        call(&mut server, RELEASE, node, &io_body(handle, 0, 0)).unwrap();
        assert_eq!(call(&mut server, GETATTR, node, &[0; 16]), Err(ENOENT));
        // A new file with the same name is a different node.
        let (fresh, _) = create(&mut server, share, "temp");
        assert_ne!(fresh, node);
        assert!(
            server
                .handle(&request(FORGET, node, &1_u64.to_le_bytes()))
                .is_none()
        );
        assert!(!server.nodes.contains(node));
        assert!(server.nodes.contains(fresh));
    }

    fn attr_body(handle: Option<u64>) -> Vec<u8> {
        let mut body = handle.map_or(0, |_| FUSE_GETATTR_FH).to_le_bytes().to_vec();
        body.extend([0; 4]);
        body.extend(handle.unwrap_or(0).to_le_bytes());
        body
    }

    fn rename_body(parent: u64, from: &str, to: &str) -> Vec<u8> {
        [parent.to_le_bytes().to_vec(), name(from), name(to)].concat()
    }

    const ATTR_SIZE: usize = 16 + 8;

    #[test]
    fn an_open_file_keeps_working_without_its_name() {
        for how in ["unlinked", "replaced", "deleted on the Mac"] {
            let (_directory, mut server, share, root) = server(false);
            let server = &mut server;
            let (node, handle) = create(server, share, "tmp");
            write_bytes(server, node, handle, 0, b"data").unwrap();
            match how {
                "unlinked" => {
                    call(server, UNLINK, share, &name("tmp")).unwrap();
                }
                "replaced" => {
                    fs::write(root.join("new"), b"other file").unwrap();
                    call(server, RENAME, share, &rename_body(share, "new", "tmp")).unwrap();
                }
                _ => fs::remove_file(root.join("tmp")).unwrap(),
            }

            // `read` asks with the handle, `fstat` without one.
            for sent in [Some(handle), None] {
                let attr = call(server, GETATTR, node, &attr_body(sent)).expect(how);
                assert_eq!(u64_at(&attr, ATTR_SIZE), 4, "{how}");
            }
            assert_eq!(
                call(server, READ, node, &io_body(handle, 0, 9)).unwrap(),
                b"data"
            );
            for sent in [Some(handle), None] {
                let size = 2 + u64::from(sent.is_some());
                let attr = call(server, SETATTR, node, &truncate_body(sent, size)).expect(how);
                assert_eq!(u64_at(&attr, ATTR_SIZE), size, "{how}");
            }
            let changed = FATTR_MODE | FATTR_MTIME;
            let body = timestamp_setattr_body(changed, 1_000, 0);
            call(server, SETATTR, node, &body).expect(how);
            let Some(FuseReply::Sync { job, .. }) =
                server.handle(&request(FSYNC, node, &io_body(handle, 0, 0)))
            else {
                panic!("{how}: no sync");
            };
            job.run().unwrap();
            let open = server.file_handle(handle).unwrap().metadata().unwrap();
            assert_eq!((open.len(), open.mode() & 0o777), (2, 0o777), "{how}");
            assert_eq!(open.mtime(), 1_000, "{how}");
            if how == "replaced" {
                assert_eq!(fs::read(root.join("tmp")).unwrap(), b"other file");
            }

            call(server, RELEASE, node, &io_body(handle, 0, 0)).unwrap();
            let closed = call(server, GETATTR, node, &attr_body(Some(handle)));
            assert_eq!(closed, Err(ENOENT), "{how}");
        }
    }

    #[test]
    fn an_open_handle_gives_no_way_around_the_share_rules() {
        let (_directory, mut server, share, root) = server(false);
        let (node, handle) = create(&mut server, share, "a");
        write_bytes(&mut server, node, handle, 0, b"data").unwrap();
        call(&mut server, UNLINK, share, &name("a")).unwrap();
        let repoint = |read_only: bool, root: &Path| {
            BTreeMap::from([(
                OsString::from("s"),
                Share::open(root.to_owned(), read_only).unwrap(),
            )])
        };
        server.set_shares(repoint(true, &root));
        for sent in [Some(handle), None] {
            let body = truncate_body(sent, 1);
            assert_eq!(call(&mut server, SETATTR, node, &body), Err(EROFS));
        }
        let attr = call(&mut server, GETATTR, node, &attr_body(Some(handle))).unwrap();
        assert_eq!(
            attr[16 + 60] & 0o222,
            0,
            "a read-only share clears write bits"
        );

        let elsewhere = tempfile::tempdir().unwrap();
        server.set_shares(repoint(false, &fs::canonicalize(elsewhere.path()).unwrap()));
        assert_eq!(
            call(&mut server, GETATTR, node, &attr_body(Some(handle))),
            Err(ENOENT)
        );
        assert_eq!(
            call(&mut server, SETATTR, node, &truncate_body(Some(handle), 1)),
            Err(EBADF)
        );
    }

    #[test]
    fn a_read_only_handle_can_empty_the_file_it_opened() {
        let (_directory, mut server, share, root) = server(false);
        fs::write(root.join("log"), b"old").unwrap();
        let node = u64_at(&call(&mut server, LOOKUP, share, &name("log")).unwrap(), 0);
        let handle = u64_at(&call(&mut server, OPEN, node, &[0; 8]).unwrap(), 0);
        // What Linux sends for open(O_RDONLY | O_TRUNC).
        let body = truncate_body(Some(handle), 0);
        call(&mut server, SETATTR, node, &body).unwrap();
        assert_eq!(fs::metadata(root.join("log")).unwrap().len(), 0);
    }

    #[test]
    fn a_hundred_thousand_known_files_leave_room_and_rename_quickly() {
        let (_directory, mut server, share, root) = server(false);
        fs::create_dir(root.join("folder")).unwrap();
        fs::write(root.join("folder/a"), b"file").unwrap();
        let folder = u64_at(
            &call(&mut server, LOOKUP, share, &name("folder")).unwrap(),
            0,
        );
        for i in 0..100_000 {
            server
                .nodes
                .remember(share, OsStr::new(&format!("file-{i}")))
                .unwrap();
        }
        let file = u64_at(&call(&mut server, LOOKUP, folder, &name("a")).unwrap(), 0);
        let started = Instant::now();
        for i in 0..1_000 {
            let names = if i % 2 == 0 { ["a", "b"] } else { ["b", "a"] };
            server
                .nodes
                .rename(folder, OsStr::new(names[0]), folder, OsStr::new(names[1]));
        }
        // Looking through every known path took several milliseconds each.
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(server.node_path(file).unwrap(), Path::new("s/folder/a"));
    }

    #[test]
    fn translates_macos_errno_values() {
        assert_eq!(errno(&io::Error::from_raw_os_error(libc::ENOTEMPTY)), 39);
        assert_eq!(errno(&io::Error::from_raw_os_error(libc::ELOOP)), 40);
        assert_eq!(errno(&io::Error::from_raw_os_error(libc::ENOENT)), ENOENT);
        assert_eq!(errno(&io::Error::other("no code")), EIO);
    }

    #[test]
    fn exposes_the_shared_tag_and_one_request_queue_in_config_space() {
        let memory = SharedMemory::new(0);
        let shares = SharedFolders::new(&[], None, 4096, memory.clone()).unwrap();
        let device = shares.lock();
        assert_eq!(device.read(0x008, 4).unwrap(), u64::from(DEVICE_ID));
        let tag: Vec<u8> = (0..TAG_BYTES as u64)
            .map(|index| u8::try_from(device.read(0x100 + index, 1).unwrap()).unwrap())
            .take_while(|&byte| byte != 0)
            .collect();
        assert_eq!(tag, SHARED_FOLDERS_TAG.as_bytes());
        assert_eq!(device.read(0x100 + TAG_BYTES as u64, 4).unwrap(), 1);
        let missing = SharedFolder {
            name: "gone".to_owned(),
            path: PathBuf::from("/nonexistent/portwyn-share"),
            read_only: false,
        };
        assert!(SharedFolders::new(&[missing], None, 4096, memory).is_err());
    }

    fn list(server: &mut FuseServer, node: u64) -> Vec<String> {
        let opened = call(server, OPENDIR, node, &[0; 8]).unwrap();
        let listing = call(server, READDIR, node, &io_body(u64_at(&opened, 0), 0, 4096)).unwrap();
        let mut names = Vec::new();
        let mut offset = 0;
        while offset < listing.len() {
            let length =
                u32::from_le_bytes(listing[offset + 16..offset + 20].try_into().unwrap()) as usize;
            names.push(
                String::from_utf8(listing[offset + 24..offset + 24 + length].to_vec()).unwrap(),
            );
            offset += (24 + length).next_multiple_of(8);
        }
        names.sort();
        names
    }

    #[test]
    fn the_root_lists_shares_and_refuses_changes() {
        let (_directory, mut server, share, root) = server(false);
        assert_eq!(list(&mut server, ROOT_NODE), [".", "..", "s"]);
        let attr = call(&mut server, GETATTR, ROOT_NODE, &[0; 16]).unwrap();
        let mode = u32::from_le_bytes(attr[16 + 60..16 + 64].try_into().unwrap());
        assert_eq!(mode, 0o040_555);
        // Removing or renaming a share entry must never touch the Mac folder.
        assert_eq!(call(&mut server, RMDIR, ROOT_NODE, &name("s")), Err(EPERM));
        let mut mkdir = 0o755_u32.to_le_bytes().to_vec();
        mkdir.extend_from_slice(&0_u32.to_le_bytes());
        mkdir.extend_from_slice(&name("new"));
        assert_eq!(call(&mut server, MKDIR, ROOT_NODE, &mkdir), Err(EPERM));
        let mut rename = ROOT_NODE.to_le_bytes().to_vec();
        rename.extend_from_slice(&name("s"));
        rename.extend_from_slice(&name("t"));
        assert_eq!(call(&mut server, RENAME, ROOT_NODE, &rename), Err(EPERM));
        assert!(root.is_dir());
        assert_eq!(
            call(&mut server, LOOKUP, ROOT_NODE, &name("other")),
            Err(ENOENT)
        );
        assert!(call(&mut server, GETATTR, share, &[0; 16]).is_ok());
    }

    #[test]
    fn shares_appear_and_disappear_live() {
        let (directory, mut server, share, root) = server(false);
        fs::write(root.join("save.dat"), b"old").unwrap();
        let file = u64_at(
            &call(&mut server, LOOKUP, share, &name("save.dat")).unwrap(),
            0,
        );
        let (_, handle) = create(&mut server, share, "open.dat");
        let directory_handle = u64_at(&call(&mut server, OPENDIR, share, &[0; 8]).unwrap(), 0);
        let root_handle = u64_at(&call(&mut server, OPENDIR, ROOT_NODE, &[0; 8]).unwrap(), 0);

        let other = fs::canonicalize(directory.path()).unwrap().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("save.dat"), b"new").unwrap();
        server.set_shares(BTreeMap::from([(
            OsString::from("t"),
            Share::open(other.clone(), true).unwrap(),
        )]));
        assert_eq!(list(&mut server, ROOT_NODE), [".", "..", "t"]);
        // Both stale nodes and existing file/directory handles are revoked.
        assert_eq!(call(&mut server, GETATTR, file, &[0; 16]), Err(ENOENT));
        assert_eq!(
            call(&mut server, LOOKUP, ROOT_NODE, &name("s")),
            Err(ENOENT)
        );
        let mut write = io_body(handle, 0, 2);
        write.extend_from_slice(b"ok");
        assert_eq!(call(&mut server, WRITE, share, &write), Err(EBADF));
        assert_eq!(
            call(&mut server, READ, share, &io_body(handle, 0, 2)),
            Err(EBADF)
        );
        assert_eq!(
            call(
                &mut server,
                READDIR,
                share,
                &io_body(directory_handle, 0, 4096)
            ),
            Err(EBADF)
        );
        assert_eq!(
            call(
                &mut server,
                READDIR,
                ROOT_NODE,
                &io_body(root_handle, 0, 4096)
            ),
            Err(EBADF)
        );
        assert!(fs::read(root.join("open.dat")).unwrap().is_empty());

        // Re-pointing a name at another folder never reuses its old nodes.
        server.set_shares(BTreeMap::from([(
            OsString::from("s"),
            Share::open(other, false).unwrap(),
        )]));
        let share = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("s")).unwrap(),
            0,
        );
        let fresh = u64_at(
            &call(&mut server, LOOKUP, share, &name("save.dat")).unwrap(),
            0,
        );
        assert_ne!(fresh, file);
    }

    #[test]
    fn read_only_flip_blocks_an_existing_writer_without_losing_reads() {
        let (_directory, mut server, share, root) = server(false);
        let (file, handle) = create(&mut server, share, "open.dat");
        fs::write(root.join("open.dat"), b"old").unwrap();
        server.set_shares(BTreeMap::from([(
            OsString::from("s"),
            Share::open(root.clone(), true).unwrap(),
        )]));
        // Linux refreshes attributes before reading through an existing fd.
        // A policy change must preserve both file and parent inode identities.
        assert!(call(&mut server, GETATTR, file, &[0; 16]).is_ok());
        assert!(call(&mut server, GETATTR, share, &[0; 16]).is_ok());
        assert_eq!(
            u64_at(
                &call(&mut server, LOOKUP, share, &name("open.dat")).unwrap(),
                0
            ),
            file
        );
        let mut write = io_body(handle, 0, 3);
        write.extend_from_slice(b"new");
        assert_eq!(call(&mut server, WRITE, share, &write), Err(EROFS));
        assert_eq!(fs::read(root.join("open.dat")).unwrap(), b"old");
        assert_eq!(
            call(&mut server, READ, share, &io_body(handle, 0, 3)).unwrap(),
            b"old"
        );
        server.set_shares(BTreeMap::new());
        assert_eq!(call(&mut server, WRITE, share, &write), Err(EBADF));
        server.set_shares(BTreeMap::from([(
            OsString::from("s"),
            Share::open(root.clone(), false).unwrap(),
        )]));
        assert_eq!(call(&mut server, WRITE, share, &write), Err(EBADF));
        assert_eq!(fs::read(root.join("open.dat")).unwrap(), b"old");
    }

    #[test]
    fn repointing_a_share_does_not_restore_an_old_handles_write_permission() {
        let (_directory, mut server, share, root) = server(false);
        let (_, handle) = create(&mut server, share, "open.dat");
        server.set_shares(BTreeMap::from([(
            OsString::from("s"),
            Share::open(root.clone(), true).unwrap(),
        )]));
        let other = root.with_file_name("other");
        fs::create_dir(&other).unwrap();
        server.set_shares(BTreeMap::from([(
            OsString::from("s"),
            Share::open(other, false).unwrap(),
        )]));
        let mut write = io_body(handle, 0, 3);
        write.extend_from_slice(b"new");
        assert_eq!(call(&mut server, WRITE, share, &write), Err(EBADF));
        assert_eq!(
            call(&mut server, READ, share, &io_body(handle, 0, 3)),
            Err(EBADF)
        );
        assert!(fs::read(root.join("open.dat")).unwrap().is_empty());
    }

    #[test]
    fn moving_links_shallower_rechecks_their_targets() {
        let (_directory, mut server, share, root) = server(false);
        let mkdir = |server: &mut FuseServer, parent: u64, dir: &str| {
            let mut body = Vec::new();
            body.extend_from_slice(&0o755_u32.to_le_bytes());
            body.extend_from_slice(&0o022_u32.to_le_bytes());
            body.extend_from_slice(&name(dir));
            u64_at(&call(server, MKDIR, parent, &body).unwrap(), 0)
        };
        let symlink = |server: &mut FuseServer, parent: u64, link: &str, target: &str| {
            let mut body = name(link);
            body.extend_from_slice(&name(target));
            call(server, SYMLINK, parent, &body).unwrap();
        };
        let rename = |server: &mut FuseServer, from: u64, old: &str, to: u64, new: &str| {
            let mut body = to.to_le_bytes().to_vec();
            body.extend_from_slice(&name(old));
            body.extend_from_slice(&name(new));
            call(server, RENAME, from, &body)
        };
        let sub = mkdir(&mut server, share, "sub");
        let deep = mkdir(&mut server, sub, "deep");
        symlink(&mut server, sub, "up", "../file");
        symlink(&mut server, deep, "up2", "../../file");

        // A link moved to the share root would climb out of it.
        assert_eq!(rename(&mut server, sub, "up", share, "up"), Err(EPERM));
        let up = u64_at(&call(&mut server, LOOKUP, sub, &name("up")).unwrap(), 0);
        let mut link = up.to_le_bytes().to_vec();
        link.extend_from_slice(&name("alias"));
        assert_eq!(call(&mut server, LINK, share, &link), Err(EPERM));
        call(&mut server, LINK, deep, &link).unwrap();
        rename(&mut server, sub, "up", deep, "up").unwrap();

        // So would `deep/up2` if `deep` moved to the root; a same-depth move
        // keeps every link inside.
        assert_eq!(rename(&mut server, sub, "deep", share, "deep"), Err(EPERM));
        rename(&mut server, sub, "deep", sub, "kept").unwrap();
        assert!(fs::symlink_metadata(root.join("sub/kept/up2")).is_ok());
        assert!(fs::symlink_metadata(root.join("deep")).is_err());

        // A Mac program's absolute link resolves the same anywhere.
        std::os::unix::fs::symlink("/etc", root.join("sub/abs")).unwrap();
        rename(&mut server, sub, "abs", share, "abs").unwrap();

        // A directory too large to scan is refused with EXDEV so the guest
        // copies it and each link is checked as it is created.
        let big = root.join("sub/big");
        fs::create_dir(&big).unwrap();
        for index in 0..=LINK_SCAN_BUDGET {
            File::create(big.join(index.to_string())).unwrap();
        }
        assert_eq!(rename(&mut server, sub, "big", share, "big"), Err(EXDEV));
        rename(&mut server, sub, "big", sub, "big2").unwrap();
    }

    #[test]
    fn renames_and_links_stay_inside_one_share() {
        let (directory, mut server, share, _root) = server(false);
        let other = fs::canonicalize(directory.path()).unwrap().join("other");
        fs::create_dir(&other).unwrap();
        let mut shares = server.shares.clone();
        shares.insert(OsString::from("t"), Share::open(other, false).unwrap());
        server.set_shares(shares);
        let target = u64_at(
            &call(&mut server, LOOKUP, ROOT_NODE, &name("t")).unwrap(),
            0,
        );
        create(&mut server, share, "file");
        let mut rename = target.to_le_bytes().to_vec();
        rename.extend_from_slice(&name("file"));
        rename.extend_from_slice(&name("moved"));
        assert_eq!(call(&mut server, RENAME, share, &rename), Err(EXDEV));
    }
}
