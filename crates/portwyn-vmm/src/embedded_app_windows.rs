#![allow(unsafe_code)]

//! Copies guest app-window captures into Home's per-window `IOSurface` pools.
//!
//! Home owns each stream's binding and slots (`portwyn_xpc::app_windows`). This
//! side caches them per pool, copies a capture into a slot Home has released
//! and that no copy is writing, and reports the frame once the GPU finished
//! reading guest memory. A pool Home retired or replaced is dropped here, and
//! Home is told once the last copy into it is done; the cache is capped like
//! Home's registry.
//!
//! The device loop never waits for Home: calls run on the sender thread, a
//! frame that needs an answer first is dropped as missed, and the device
//! presents it again once the answer is there.

use std::{
    collections::BTreeMap,
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLDevice, MTLOrigin, MTLSize, MTLTexture,
};
use portwyn_xpc::{
    PresentationClient, PresentationSurface,
    app_windows::{
        MAX_WINDOW_STREAMS, MAX_WINDOW_SURFACE_BYTES, WindowFrameRejection, WindowStreamState,
        next_window_slot,
    },
};

use crate::home_sender::HomeJobs;
use crate::virtio::{AppWindowFrame, AppWindowLayout, SourceReadCompletion};

/// How often a stream with no free slot may ask Home again.
const STATE_REFRESH: Duration = Duration::from_millis(4);
/// The same for a hidden window: its frames are dropped uncopied.
const PAUSED_REFRESH: Duration = Duration::from_millis(250);
/// How often a frame naming resources the cached stream lacks asks Home.
const RESTART_CHECK: Duration = Duration::from_millis(250);
/// A frame after this long without one checks the pool first: a static
/// window's last frame must reach a pool Home registered meanwhile.
const IDLE_CHECK: Duration = Duration::from_millis(250);
/// How often cached streams are checked against Home's registry.
const RETIRE_CHECK: Duration = Duration::from_secs(1);

/// Tells Home when the last slot of a pool is dropped, after any copy into
/// it completed, so its surfaces stop counting against the budget.
struct PoolLease {
    link: Link,
    pool: u64,
}

impl Drop for PoolLease {
    fn drop(&mut self) {
        let pool = self.pool;
        self.link.post(move |client| {
            if let Err(error) = client.release_window_pool(pool) {
                eprintln!("app window pool {pool}: release not sent: {error}");
            }
        });
    }
}

type Wake = Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>;

/// Runs calls to Home on the sender thread.
#[derive(Clone)]
struct Link {
    client: PresentationClient,
    jobs: HomeJobs,
    answers: Arc<Mutex<Vec<Answer>>>,
    wake: Wake,
}

impl Link {
    fn post(&self, job: impl FnOnce(&PresentationClient) + Send + 'static) {
        let client = self.client.clone();
        self.jobs.post(move || job(&client));
    }

    fn ask(&self, question: impl FnOnce(&PresentationClient) -> Answer + Send + 'static) {
        let (answers, wake) = (Arc::clone(&self.answers), Arc::clone(&self.wake));
        self.post(move |client| {
            let answer = question(client);
            answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(answer);
            if let Some(wake) = wake.get() {
                wake();
            }
        });
    }
}

/// Kept in the order Home gave them.
enum Answer {
    Stream(u32, Result<Option<Described>, String>),
    Pools(Result<Vec<(u32, u64)>, String>),
}

struct Described {
    state: WindowStreamState,
    /// The free mask the sender thread keeps for this pool.
    free: Arc<AtomicU32>,
    /// `None` for the pool the loop already has.
    imported: Option<Vec<PresentationSurface>>,
    lease: Option<Arc<PoolLease>>,
}

enum Question {
    Asked,
    /// Answered, and no frame has used the answer yet.
    Answered(Instant),
}

/// The masks of one pool. `free` is Home's last word, stored on the sender
/// thread so answers can't overtake each other.
#[derive(Clone)]
struct Masks {
    pool: u64,
    free: Arc<AtomicU32>,
    writing: Arc<AtomicU32>,
}

impl Masks {
    /// The copy into `slot` is over and Home answered for its frame.
    fn settle(&self, slot: u8, answer: &Published, retired: &AtomicBool) {
        match answer {
            Published::Shown(mask) => self.free.store(*mask, Ordering::Release),
            Published::Free => {}
            Published::Retired => retired.store(true, Ordering::Release),
            Published::Unknown => {
                self.free.fetch_and(!(1 << slot), Ordering::AcqRel);
            }
        }
        self.written(slot);
    }

    fn written(&self, slot: u8) {
        self.writing.fetch_and(!(1 << slot), Ordering::AcqRel);
    }
}

struct WindowSlot {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    _surface: PresentationSurface,
    lease: Arc<PoolLease>,
}

struct Stream {
    generation: u32,
    layout: AppWindowLayout,
    resources: Vec<u32>,
    /// A copy in flight holds its slot until the GPU is done with it.
    slots: Vec<Arc<WindowSlot>>,
    bytes: u64,
    used: Instant,
    masks: Masks,
    /// Home refused a frame for this pool: reload before the next copy.
    retired: Arc<AtomicBool>,
    /// The Mac window is hidden: ask for slots rarely.
    paused: bool,
    last_slot: u8,
    refreshed: Instant,
}

impl Stream {
    fn pick(&self) -> Option<u8> {
        // `settle` stores `free` first. Loaded the other way round, a slot Home
        // just took could look free.
        let writing = self.masks.writing.load(Ordering::Acquire);
        next_window_slot(
            self.masks.free.load(Ordering::Acquire),
            writing,
            u8::try_from(self.slots.len()).ok()?,
            self.last_slot,
        )
    }

    fn slot_question_due(&self) -> bool {
        // Home releases slots after presenting; ask for its current mask.
        self.refreshed.elapsed()
            >= if self.paused {
                PAUSED_REFRESH
            } else {
                STATE_REFRESH
            }
    }
}

pub(crate) struct AppWindowCopies {
    link: Link,
    questions: BTreeMap<u32, Question>,
    asked_pools: bool,
    streams: BTreeMap<u32, Stream>,
    /// Masks of dropped entries whose copies are still running, so a reload
    /// of the same pool never writes a slot twice.
    draining: BTreeMap<u32, Masks>,
    frames: u64,
    dropped: u64,
    checked: Option<Instant>,
}

/// Least recently used streams to drop so `incoming` bytes and one more
/// stream fit the cache.
fn evictions(mut cached: Vec<(u32, u64, Instant)>, incoming: u64) -> Vec<u32> {
    cached.sort_by_key(|(_, _, used)| *used);
    let mut bytes = cached.iter().fold(incoming, |total, (_, bytes, _)| {
        total.saturating_add(*bytes)
    });
    let mut count = cached.len() + 1;
    let mut victims = Vec::new();
    for (stream, size, _) in cached {
        if count <= MAX_WINDOW_STREAMS && bytes <= MAX_WINDOW_SURFACE_BYTES {
            break;
        }
        count -= 1;
        bytes = bytes.saturating_sub(size);
        victims.push(stream);
    }
    victims
}

/// A cached pool stays while Home registers the stream with it. A
/// transport error keeps it: dropping it could forget a running write.
fn still_registered<E>(home: &Result<Option<u64>, E>, pool: u64) -> bool {
    match home {
        Ok(current) => *current == Some(pool),
        Err(_) => true,
    }
}

/// What a frame sent to Home leaves in the local masks.
#[derive(Debug, PartialEq, Eq)]
enum Published {
    /// Home took it; its free mask follows.
    Shown(u32),
    /// The slot is free again: Home refused this frame.
    Free,
    /// The pool is retired: reload it.
    Retired,
    /// Home may hold the slot (busy, or a reply lost in transport): leave
    /// it taken until Home's mask says otherwise.
    Unknown,
}

fn published<E>(home: &Result<Result<u32, WindowFrameRejection>, E>) -> Published {
    match home {
        Ok(Ok(mask)) => Published::Shown(*mask),
        Ok(Err(rejection)) if rejection.retires_pool() => Published::Retired,
        Ok(Err(WindowFrameRejection::SlotBusy)) | Err(_) => Published::Unknown,
        Ok(Err(_)) => Published::Free,
    }
}

/// Ask for `stream`, importing its pool unless the loop has it.
fn describe(link: &Link, stream: u32, known: Option<&Masks>, cached: bool) {
    let known = known.map(|masks| (masks.pool, Arc::clone(&masks.free)));
    let lender = link.clone();
    link.ask(move |client| {
        let described = client.window_stream(stream).map(|state| {
            let state = state?;
            let (free, known) = match known {
                Some((pool, free)) if pool == state.pool => (free, true),
                _ => (Arc::default(), false),
            };
            free.store(state.free, Ordering::Release);
            let mut described = Described {
                state,
                free,
                imported: None,
                lease: None,
            };
            if known && cached {
                return Some(described);
            }
            // Created before the first import so a partial pool is released
            // too.
            described.lease = Some(Arc::new(PoolLease {
                link: lender,
                pool: described.state.pool,
            }));
            let surfaces = (0..described.state.slots)
                .map(|slot| client.acquire_window_surface(stream, described.state.pool, slot));
            match surfaces.collect() {
                Ok(surfaces) => described.imported = Some(surfaces),
                Err(error) => {
                    eprintln!("app window {stream}: no surface: {error}");
                    return None;
                }
            }
            Some(described)
        });
        Answer::Stream(stream, described)
    });
}

impl AppWindowCopies {
    pub(crate) fn new(client: PresentationClient, jobs: HomeJobs) -> Self {
        Self {
            link: Link {
                client,
                jobs,
                answers: Arc::default(),
                wake: Arc::default(),
            },
            questions: BTreeMap::new(),
            asked_pools: false,
            streams: BTreeMap::new(),
            draining: BTreeMap::new(),
            frames: 0,
            dropped: 0,
            checked: None,
        }
    }

    /// Also wake the loop for Home's answers.
    pub(crate) fn share_wake(
        &self,
        wake: Box<dyn Fn() + Send + Sync>,
    ) -> Box<dyn Fn() + Send + Sync> {
        let _ = self.link.wake.set(wake);
        let wake = Arc::clone(&self.link.wake);
        Box::new(move || {
            if let Some(wake) = wake.get() {
                wake();
            }
        })
    }

    /// Home's layout for `resource`. `None` while Home is asked about a pool
    /// the guest moved past or Home may have replaced, or for a free slot.
    pub(crate) fn layout(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        stream: u32,
        generation: u32,
        resource: u32,
    ) -> Option<AppWindowLayout> {
        self.take_answers(device);
        match self.questions.get(&stream) {
            Some(Question::Asked) => return None,
            Some(Question::Answered(at)) if at.elapsed() < RESTART_CHECK => {
                self.questions.remove(&stream);
            }
            _ => {
                if self.needs_answer(stream, generation, resource) {
                    self.ask(stream);
                    return None;
                }
            }
        }
        let entry = self.streams.get_mut(&stream)?;
        entry.used = Instant::now();
        (entry.generation == generation
            && entry.resources.contains(&resource)
            && !entry.retired.load(Ordering::Acquire)
            && entry.pick().is_some())
        .then_some(entry.layout)
    }

    fn needs_answer(&self, stream: u32, generation: u32, resource: u32) -> bool {
        self.streams.get(&stream).is_none_or(|entry| {
            // A stream key used again starts over with new resources and new
            // Home surfaces; a reopened window keeps its generation but has a
            // new pool.
            entry.generation != generation
                || entry.retired.load(Ordering::Acquire)
                || (!entry.resources.contains(&resource)
                    && entry.refreshed.elapsed() >= RESTART_CHECK)
                || entry.used.elapsed() >= IDLE_CHECK
                || (entry.pick().is_none() && entry.slot_question_due())
        })
    }

    fn ask(&mut self, stream: u32) {
        self.questions.retain(|_, question| match question {
            Question::Asked => true,
            Question::Answered(at) => at.elapsed() < RESTART_CHECK,
        });
        if self.questions.len() >= MAX_WINDOW_STREAMS {
            return;
        }
        let entry = self.streams.get(&stream);
        let cached = entry.is_some_and(|entry| !entry.retired.load(Ordering::Acquire));
        let known = entry
            .map(|entry| &entry.masks)
            .or_else(|| self.draining.get(&stream));
        describe(&self.link, stream, known, cached);
        self.questions.insert(stream, Question::Asked);
    }

    /// A frame just dropped is worth presenting again: Home is being asked,
    /// or a visible window had no free slot or lost its pool.
    pub(crate) fn missed(&self, stream: u32) -> bool {
        matches!(self.questions.get(&stream), Some(Question::Asked))
            || self.streams.get(&stream).is_some_and(|entry| {
                !entry.paused && (entry.pick().is_none() || entry.retired.load(Ordering::Acquire))
            })
    }

    pub(crate) fn repeat_due(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        stream: u32,
    ) -> bool {
        self.take_answers(device);
        match self.questions.get(&stream) {
            Some(Question::Asked) => false,
            Some(Question::Answered(_)) => true,
            None => self
                .streams
                .get(&stream)
                .is_none_or(|entry| entry.pick().is_some() || entry.slot_question_due()),
        }
    }

    fn take_answers(&mut self, device: &ProtocolObject<dyn MTLDevice>) {
        let answers = std::mem::take(
            &mut *self
                .link
                .answers
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        for answer in answers {
            match answer {
                Answer::Pools(home) => {
                    self.asked_pools = false;
                    self.retire_unregistered(&home);
                }
                Answer::Stream(stream, described) => {
                    if let Some(question) = self.questions.get_mut(&stream) {
                        *question = Question::Answered(Instant::now());
                    }
                    match described {
                        Ok(Some(described)) => self.update(device, stream, described),
                        Ok(None) => self.remove(stream),
                        Err(error) => {
                            eprintln_limited!(
                                "app window {stream}: Home did not describe the stream: {error}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Drop pools Home unregistered or replaced, e.g. a closed window or an
    /// ended session, with one query for every stream. Frames for a live
    /// stream load it again.
    pub(crate) fn retire_closed(&mut self, device: &ProtocolObject<dyn MTLDevice>) {
        self.take_answers(device);
        if (self.streams.is_empty() && self.draining.is_empty())
            || self.checked.is_some_and(|at| at.elapsed() < RETIRE_CHECK)
        {
            return;
        }
        self.checked = Some(Instant::now());
        self.draining
            .retain(|_, masks| masks.writing.load(Ordering::Acquire) != 0);
        if self.streams.is_empty() || self.asked_pools {
            return;
        }
        self.asked_pools = true;
        self.link.ask(|client| Answer::Pools(client.window_pools()));
    }

    fn retire_unregistered(&mut self, home: &Result<Vec<(u32, u64)>, String>) {
        let retired: Vec<u32> = self
            .streams
            .iter()
            .filter(|(stream, entry)| {
                let current = home.as_ref().map(|pools| {
                    pools
                        .iter()
                        .find(|(key, _)| key == *stream)
                        .map(|(_, pool)| *pool)
                });
                entry.retired.load(Ordering::Acquire)
                    || !still_registered(&current, entry.masks.pool)
            })
            .map(|(stream, _)| *stream)
            .collect();
        for stream in retired {
            eprintln!("PORTWYN_APP_WINDOW_STREAM_RETIRED:stream={stream}");
            self.remove(stream);
        }
    }

    /// Forget a cached pool; running copies keep its surfaces and write mask.
    fn remove(&mut self, stream: u32) {
        if let Some(entry) = self.streams.remove(&stream)
            && entry.masks.writing.load(Ordering::Acquire) != 0
        {
            self.draining.insert(stream, entry.masks);
        }
    }

    fn update(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        stream: u32,
        described: Described,
    ) {
        let Described {
            state,
            free,
            imported,
            lease,
        } = described;
        let (Some(surfaces), Some(lease)) = (imported, lease) else {
            if let Some(entry) = self
                .streams
                .get_mut(&stream)
                .filter(|entry| entry.masks.pool == state.pool)
            {
                entry.paused = state.paused;
                entry.refreshed = Instant::now();
            }
            return;
        };
        self.remove(stream);
        let Some((slots, bytes)) = Self::wrap(device, stream, &state, surfaces, &lease) else {
            return;
        };
        let binding = state.binding;
        // Copies into this pool from a dropped entry still own their slots.
        let writing = match self.draining.remove(&stream) {
            Some(masks) if masks.pool == state.pool => masks.writing,
            Some(other) => {
                self.draining.insert(stream, other);
                Arc::default()
            }
            None => Arc::default(),
        };
        let cached = self
            .streams
            .iter()
            .map(|(key, entry)| (*key, entry.bytes, entry.used))
            .collect();
        for victim in evictions(cached, bytes) {
            self.remove(victim);
        }
        eprintln!(
            "PORTWYN_APP_WINDOW_STREAM:stream={stream},pool={},generation={},size={}x{},slots={}",
            state.pool,
            binding.generation,
            binding.width,
            binding.height,
            slots.len()
        );
        self.streams.insert(
            stream,
            Stream {
                generation: binding.generation,
                layout: AppWindowLayout {
                    width: binding.width,
                    height: binding.height,
                    stride: binding.stride,
                    format: binding.format,
                },
                resources: binding.resources,
                slots,
                bytes,
                used: Instant::now(),
                masks: Masks {
                    pool: state.pool,
                    free,
                    writing,
                },
                retired: Arc::new(AtomicBool::new(false)),
                paused: state.paused,
                last_slot: state.slots.saturating_sub(1),
                refreshed: Instant::now(),
            },
        );
    }

    /// Wrap every slot of Home's pool, with its real size.
    fn wrap(
        device: &ProtocolObject<dyn MTLDevice>,
        stream: u32,
        state: &WindowStreamState,
        surfaces: Vec<PresentationSurface>,
        lease: &Arc<PoolLease>,
    ) -> Option<(Vec<Arc<WindowSlot>>, u64)> {
        let binding = &state.binding;
        let mut slots = Vec::with_capacity(surfaces.len());
        let mut bytes = 0_u64;
        for (slot, surface) in surfaces.into_iter().enumerate() {
            if surface.width() < binding.width || surface.height() < binding.height {
                eprintln!(
                    "app window {stream}: slot {slot} is {}x{}, smaller than {}x{}",
                    surface.width(),
                    surface.height(),
                    binding.width,
                    binding.height
                );
                return None;
            }
            bytes = bytes.saturating_add(surface.alloc_size());
            let texture = crate::embedded_presentation::wrap_surface_texture(device, &surface)
                .map_err(|error| eprintln!("app window {stream}: {error:#}"))
                .ok()?;
            // Completion handlers drop their reference on a Metal thread.
            #[allow(clippy::arc_with_non_send_sync)]
            slots.push(Arc::new(WindowSlot {
                texture,
                _surface: surface,
                lease: Arc::clone(lease),
            }));
        }
        Some((slots, bytes))
    }

    fn claim_slot(&mut self, stream: u32) -> Option<u8> {
        let entry = self.streams.get_mut(&stream)?;
        let slot = entry.pick()?;
        entry.last_slot = slot;
        entry.masks.writing.fetch_or(1 << slot, Ordering::AcqRel);
        Some(slot)
    }

    /// Copy one capture. `Ok(false)`: dropped, `completion` already finished.
    pub(crate) fn present(
        &mut self,
        queue: &ProtocolObject<dyn MTLCommandQueue>,
        frame: &AppWindowFrame,
        completion: SourceReadCompletion,
    ) -> Result<bool> {
        if frame.texture.is_null() {
            completion.finish(true);
            bail!("renderer returned a null app window texture");
        }
        let current = self.streams.get(&frame.stream).is_some_and(|entry| {
            entry.generation == frame.generation
                && entry.resources.contains(&frame.resource_id)
                && !entry.retired.load(Ordering::Acquire)
        });
        let Some(slot) = current.then(|| self.claim_slot(frame.stream)).flatten() else {
            self.dropped = self.dropped.saturating_add(1);
            completion.finish(true);
            return Ok(false);
        };
        let entry = &self.streams[&frame.stream];
        let owner = Arc::clone(&entry.slots[usize::from(slot)]);
        let target = &owner.texture;
        // SAFETY: the device keeps the handle alive until `completion` ends.
        let source = unsafe { &*frame.texture.cast::<ProtocolObject<dyn MTLTexture>>() };
        let masks = entry.masks.clone();
        let retired = Arc::clone(&entry.retired);
        let Some(command_buffer) = queue.commandBuffer() else {
            masks.written(slot);
            completion.finish(true);
            bail!("Metal could not create an app window command buffer");
        };
        let Some(encoder) = command_buffer.blitCommandEncoder() else {
            masks.written(slot);
            completion.finish(true);
            bail!("Metal could not create an app window blit encoder");
        };
        unsafe {
            encoder.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                source,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize {
                    width: frame.width as usize,
                    height: frame.height as usize,
                    depth: 1,
                },
                target,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
            );
        }
        encoder.endEncoding();
        let link = self.link.clone();
        let (stream, resource, sequence) = (frame.stream, frame.resource_id, frame.sequence);
        let block = RcBlock::new(
            move |buffer: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let copied =
                    unsafe { buffer.as_ref() }.status() == MTLCommandBufferStatus::Completed;
                // The guest may reuse its buffer from here on.
                completion.finish(copied);
                if !copied {
                    masks.written(slot);
                    return;
                }
                let masks = masks.clone();
                let retired = Arc::clone(&retired);
                let lease = Arc::clone(&owner.lease);
                link.post(move |client| {
                    // The pool is released only after its last frame went out.
                    let _lease = lease;
                    let home =
                        client.window_frame_ready(stream, masks.pool, resource, slot, sequence);
                    match &home {
                        Err(error) => {
                            eprintln!("app window {stream}: frame {sequence} not shown: {error}");
                        }
                        Ok(Err(rejection)) => {
                            eprintln!(
                                "app window {stream}: frame {sequence} not shown: {rejection}"
                            );
                        }
                        Ok(Ok(_)) => {}
                    }
                    masks.settle(slot, &published(&home), &retired);
                });
            },
        );
        unsafe { command_buffer.addCompletedHandler(RcBlock::as_ptr(&block)) };
        command_buffer.commit();
        self.frames = self.frames.saturating_add(1);
        if self.frames == 1 || self.frames.is_power_of_two() {
            eprintln!(
                "PORTWYN_APP_WINDOW_FRAMES:copied={},dropped={}",
                self.frames, self.dropped
            );
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use objc2_metal::{
        MTLClearColor, MTLCreateSystemDefaultDevice, MTLLoadAction, MTLRenderPassDescriptor,
        MTLStoreAction,
    };
    use portwyn_xpc::{
        app_windows::WindowBinding,
        home_window_streams,
        test_home::{Seen, TestHome},
    };

    use super::*;
    use crate::home_sender::{CursorChange, Home, HomeSender, ReadyFrame};

    #[test]
    #[allow(clippy::too_many_lines)]
    fn a_frozen_app_holds_no_window_calls_and_then_gets_the_newest_frame() {
        const STREAM: u32 = 9001;
        let home = TestHome::new(16, 16);
        let sender = HomeSender::start(NoDisplay).unwrap();
        let mut windows = AppWindowCopies::new(home.client(), sender.jobs());
        let device = MTLCreateSystemDefaultDevice().expect("native Metal device");
        let queue = device.newCommandQueue().unwrap();
        let surfaces = (0..3)
            .map(|_| Arc::new(PresentationSurface::new_bgra(16, 16).unwrap()))
            .collect();
        let binding = WindowBinding {
            stream: STREAM,
            generation: 1,
            width: 16,
            height: 16,
            stride: 64,
            format: u32::from_le_bytes(*b"XR24"),
            resources: vec![7],
        };
        let pool = home_window_streams()
            .lock()
            .unwrap()
            .register(binding, surfaces, 3072)
            .unwrap();
        let sources: Vec<_> = (0..=40_u8)
            .map(|shade| {
                let surface = PresentationSurface::new_bgra(16, 16).unwrap();
                let texture =
                    crate::embedded_presentation::wrap_surface_texture(&device, &surface).unwrap();
                fill(&queue, &texture, shade);
                texture
            })
            .collect();
        // What the device does with a doorbell. True: present it again later.
        let slowest = std::cell::Cell::new(Duration::ZERO);
        let ring = |windows: &mut AppWindowCopies, shade: u8| {
            let started = Instant::now();
            let shown = windows.layout(&device, STREAM, 1, 7).is_some()
                && windows
                    .present(
                        &queue,
                        &AppWindowFrame {
                            stream: STREAM,
                            generation: 1,
                            resource_id: 7,
                            sequence: u32::from(shade),
                            texture: std::ptr::from_ref(&*sources[usize::from(shade)])
                                .cast_mut()
                                .cast(),
                            width: 16,
                            height: 16,
                        },
                        SourceReadCompletion::unobserved(),
                    )
                    .unwrap();
            windows.retire_closed(&device);
            slowest.set(slowest.get().max(started.elapsed()));
            !shown && windows.missed(STREAM)
        };
        let last = || match home.seen().last() {
            Some(Seen::Window {
                sequence, pixel, ..
            }) => Some((*sequence, pixel[0])),
            _ => None,
        };
        // Home presents what it has.
        let present = || {
            let mut streams = home_window_streams().lock().unwrap();
            let mut ready = Vec::new();
            streams.take_ready_into(&mut ready);
            for frame in ready.iter().filter(|frame| frame.stream == STREAM) {
                streams.release(STREAM, pool, frame.slot);
            }
        };
        let settle = |windows: &mut AppWindowCopies, shade: u8, mut missed: bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while last() != Some((u32::from(shade), shade)) {
                assert!(Instant::now() < deadline, "{:?}", home.seen());
                present();
                if missed && windows.repeat_due(&device, STREAM) {
                    missed = ring(windows, shade);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let missed = ring(&mut windows, 1);
        assert!(missed, "the first frame waits for Home's answer");
        settle(&mut windows, 1, missed);

        std::thread::sleep(IDLE_CHECK);
        home.freeze();
        let mut missed = false;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(1500));
                home.thaw();
            });
            for shade in 2..=40 {
                missed = ring(&mut windows, shade);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let held = slowest.get();
        assert!(held < Duration::from_millis(500), "held for {held:?}");
        settle(&mut windows, 40, missed);
        std::thread::sleep(Duration::from_millis(100));
        let sequences: Vec<_> = home
            .seen()
            .iter()
            .filter_map(|seen| match seen {
                Seen::Window { sequence, .. } => Some(*sequence),
                _ => None,
            })
            .collect();
        assert!(sequences.is_sorted_by(|a, b| a < b), "{sequences:?}");
        assert!(sequences.len() <= 5, "frames were queued: {sequences:?}");

        // A frame waits for a slot while Home shows the others.
        let mut missed = false;
        for shade in 30..=36 {
            missed = ring(&mut windows, shade);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(missed);
        settle(&mut windows, 36, missed);

        // Home hears about a closed window's pool.
        home_window_streams().lock().unwrap().retire(STREAM, pool);
        let deadline = Instant::now() + Duration::from_secs(10);
        while home_window_streams().lock().unwrap().draining() != 0 {
            assert!(Instant::now() < deadline, "the pool was never released");
            windows.retire_closed(&device);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    struct NoDisplay;

    impl Home for NoDisplay {
        fn clear(&mut self) -> Result<(), String> {
            Ok(())
        }

        fn show(&mut self, _: &ReadyFrame) -> Result<(), String> {
            Ok(())
        }

        fn slot_available(&mut self, _: u8) -> Result<bool, String> {
            Ok(true)
        }

        fn cursor(&mut self, _: &CursorChange) -> Result<(), String> {
            Ok(())
        }
    }

    fn fill(
        queue: &ProtocolObject<dyn MTLCommandQueue>,
        texture: &ProtocolObject<dyn MTLTexture>,
        shade: u8,
    ) {
        let pass = MTLRenderPassDescriptor::renderPassDescriptor();
        let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color.setTexture(Some(texture));
        color.setLoadAction(MTLLoadAction::Clear);
        color.setStoreAction(MTLStoreAction::Store);
        let value = f64::from(shade) / 255.0;
        color.setClearColor(MTLClearColor {
            red: value,
            green: value,
            blue: value,
            alpha: 1.0,
        });
        let buffer = queue.commandBuffer().unwrap();
        buffer
            .renderCommandEncoderWithDescriptor(&pass)
            .unwrap()
            .endEncoding();
        buffer.commit();
        buffer.waitUntilCompleted();
    }

    #[test]
    fn cache_drops_least_recent_streams_past_its_caps() {
        let now = Instant::now();
        let at = |seconds| now + Duration::from_secs(seconds);
        let quarter = MAX_WINDOW_SURFACE_BYTES / 4;
        let cached = vec![
            (1, quarter, at(3)),
            (2, quarter, at(1)),
            (3, quarter, at(2)),
        ];
        assert!(evictions(cached.clone(), quarter).is_empty());
        assert_eq!(evictions(cached.clone(), quarter + 1), vec![2]);
        assert_eq!(evictions(cached, 3 * quarter), vec![2, 3]);
        let full: Vec<_> = (1..=u32::try_from(MAX_WINDOW_STREAMS).unwrap())
            .map(|stream| (stream, 1, at(u64::from(stream))))
            .collect();
        assert_eq!(evictions(full, 1), vec![1]);
        assert!(evictions(Vec::new(), u64::MAX).is_empty());
    }

    #[test]
    fn closed_or_replaced_pools_are_retired_but_transport_errors_keep_them() {
        assert!(still_registered::<()>(&Ok(Some(4)), 4));
        // Reopened with the same guest generation: a new pool.
        assert!(!still_registered::<()>(&Ok(Some(5)), 4));
        assert!(!still_registered::<()>(&Ok(None), 4));
        assert!(still_registered(&Err("relay busy"), 4));
    }

    #[test]
    fn sent_frames_keep_their_slot_unless_home_gives_it_back() {
        type Home = Result<Result<u32, WindowFrameRejection>, ()>;
        let refused = |rejection| published::<()>(&Ok(Err(rejection)));
        assert_eq!(published::<()>(&Ok(Ok(0b101))), Published::Shown(0b101));
        assert_eq!(refused(WindowFrameRejection::StalePool), Published::Retired);
        assert_eq!(
            refused(WindowFrameRejection::UnknownStream),
            Published::Retired
        );
        assert_eq!(
            refused(WindowFrameRejection::WrongResource),
            Published::Free
        );
        assert_eq!(refused(WindowFrameRejection::SlotBusy), Published::Unknown);
        let lost: Home = Err(());
        assert_eq!(published(&lost), Published::Unknown);
    }
}
