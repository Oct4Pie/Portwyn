#![allow(unsafe_code)]

use std::{
    collections::VecDeque,
    ffi::c_void,
    ptr::NonNull,
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLEvent, MTLLibrary, MTLLoadAction,
    MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLSharedEvent,
    MTLSize, MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage, MTLViewport,
};
use objc2_quartz_core::CACurrentMediaTime;
use portwyn_core::DisplayPreferences;
use portwyn_xpc::{
    FrameDescription, InputEvent, PixelFormat, PresentationClient, PresentationSurface, VmmEvent,
    VmmEventPump,
};

use crate::home_sender::{CursorChange, Home, HomeSender, ReadyFrame, SlotOwner};
use crate::virtio::{
    CpuFrame, CursorFrame, CursorPosition, FrameSink, HostInputEvent, HostPresentationEvent,
    MetalFrame, MetalFramePath, PresentationReceipt, PresentationRectangle, SourceReadCompletion,
};

// Three shared slots normally turn over within a frame or two. A transient
// AppKit stall (Space transition, toolbar reveal, debugger pause) must not be
// misclassified as a dead renderer after only a few frames. Drop transiently
// blocked samples without blocking the coordinator; retain the longer watchdog.
const PRESENTATION_STALL_LIMIT: Duration = Duration::from_secs(2);

// The slot pool bounds the copy size, not the resolution the guest can use.
fn fit_scanout(source: PresentationRectangle, capacity: (u32, u32)) -> (u32, u32) {
    let w = u64::from(source.width);
    let h = u64::from(source.height);
    let (max_w, max_h) = (u64::from(capacity.0), u64::from(capacity.1));
    if w <= max_w && h <= max_h {
        return (source.width, source.height);
    }
    if max_w * h <= max_h * w {
        (
            capacity.0,
            u32::try_from((h * max_w / w).max(1)).expect("fitted height"),
        )
    } else {
        (
            u32::try_from((w * max_h / h).max(1)).expect("fitted width"),
            capacity.1,
        )
    }
}

fn scanout_description(
    surface: &PresentationSurface,
    source: PresentationRectangle,
    copy_size: (u32, u32),
) -> FrameDescription {
    FrameDescription {
        width: surface.width(),
        height: surface.height(),
        source_x: 0,
        source_y: 0,
        source_width: copy_size.0,
        source_height: copy_size.1,
        guest_size: (copy_size != (source.width, source.height))
            .then_some([source.width, source.height]),
        pixel_format: PixelFormat::Bgra8Unorm,
    }
}

const SCALE_SHADER: &str = r"
#include <metal_stdlib>
using namespace metal;

vertex float4 scale_vertex(uint id [[vertex_id]]) {
    return float4(id == 1 ? 3.0 : -1.0, id == 2 ? 3.0 : -1.0, 0.0, 1.0);
}

// Only ever shrinks. Bilinear at the target pixel centre averages up to 2x2
// source pixels, so moving detail doesn't shimmer as with nearest.
fragment float4 scale_fragment(float4 position [[position]],
                               texture2d<float> source [[texture(0)]],
                               constant uint *geometry [[buffer(0)]]) {
    constexpr sampler linear(coord::pixel, filter::linear, address::clamp_to_edge);
    float2 origin = float2(geometry[0], geometry[1]);
    float2 extent = float2(geometry[2], geometry[3]);
    float2 target = float2(geometry[4], geometry[5]);
    return source.sample(linear, origin + position.xy * extent / target);
}
";

fn scale_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>> {
    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(SCALE_SHADER), None)
        .context("Metal could not compile the scanout scaling shader")?;
    let descriptor = MTLRenderPipelineDescriptor::new();
    let vertex = library.newFunctionWithName(&NSString::from_str("scale_vertex"));
    let fragment = library.newFunctionWithName(&NSString::from_str("scale_fragment"));
    descriptor.setVertexFunction(vertex.as_deref());
    descriptor.setFragmentFunction(fragment.as_deref());
    let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .context("Metal could not create the scanout scaling pipeline")
}

fn encode_scaled_scanout(
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    pipeline: &ProtocolObject<dyn MTLRenderPipelineState>,
    source: &ProtocolObject<dyn MTLTexture>,
    source_rect: PresentationRectangle,
    target: &ProtocolObject<dyn MTLTexture>,
    (width, height): (u32, u32),
) -> Result<()> {
    let pass = MTLRenderPassDescriptor::renderPassDescriptor();
    let color = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(target));
    color.setLoadAction(MTLLoadAction::DontCare);
    color.setStoreAction(MTLStoreAction::Store);
    let encoder = command_buffer
        .renderCommandEncoderWithDescriptor(&pass)
        .context("Metal could not create the scanout scaling encoder")?;
    encoder.setRenderPipelineState(pipeline);
    encoder.setViewport(MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: f64::from(width),
        height: f64::from(height),
        znear: 0.0,
        zfar: 1.0,
    });
    let geometry = [
        source_rect.x,
        source_rect.y,
        source_rect.width,
        source_rect.height,
        width,
        height,
    ];
    unsafe {
        encoder.setFragmentTexture_atIndex(Some(source), 0);
        encoder.setFragmentBytes_length_atIndex(
            NonNull::from(&geometry).cast(),
            size_of_val(&geometry),
            0,
        );
        encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
    }
    encoder.endEncoding();
    Ok(())
}

struct HomeCalls {
    client: PresentationClient,
    session_id: String,
    configuration_id: String,
}

impl Home for HomeCalls {
    fn clear(&mut self) -> Result<(), String> {
        self.client.clear_presentation(&self.session_id)
    }

    fn show(&mut self, frame: &ReadyFrame) -> Result<(), String> {
        static TRACE: OnceLock<bool> = OnceLock::new();
        let trace = *TRACE.get_or_init(|| crate::trace_switch("PORTWYN_PRESENTATION_TRACE"));
        let (session_id, configuration_id) = (&self.session_id, &self.configuration_id);
        let (slot, generation) = (frame.slot, frame.generation);
        // Home compares this with the drawable's presentedTime, on the same
        // media clock. Never send process-local Instant values across XPC.
        let publish_at = CACurrentMediaTime();
        let flush_at = publish_at - frame.flush_received_at.elapsed().as_secs_f64();
        let flush_us = std::time::Duration::try_from_secs_f64(flush_at)
            .ok()
            .and_then(|d| u64::try_from(d.as_micros()).ok())
            .unwrap_or(0);
        let result = self.client.frame_ready_at(
            session_id,
            configuration_id,
            slot,
            generation,
            &frame.description,
            flush_us,
        );
        if trace {
            let returned_at = CACurrentMediaTime();
            let published = result.is_ok();
            eprintln!(
                "Embedded frame publication: session={session_id}, configuration={configuration_id}, slot={slot}, generation={generation}, flush={flush_at:.9}, publish_start={publish_at:.9}, publish_end={returned_at:.9}, published={published}"
            );
        }
        result
    }

    fn slot_available(&mut self, slot: u8) -> Result<bool, String> {
        self.client.slot_available(&self.session_id, slot)
    }

    fn cursor(&mut self, change: &CursorChange) -> Result<(), String> {
        let session = &self.session_id;
        match change {
            CursorChange::Shape {
                width,
                height,
                position,
                pixels,
            } => self.client.cursor_update(
                session,
                *width,
                *height,
                position.hot_x,
                position.hot_y,
                position.x,
                position.y,
                pixels,
            ),
            CursorChange::Move(position) => self.client.cursor_move(
                session,
                position.x,
                position.y,
                position.hot_x,
                position.hot_y,
            ),
            CursorChange::Hide => self.client.cursor_clear(session),
        }
    }
}

fn claim_available_slot<'a>(
    next_slot: &mut usize,
    slots: impl ExactSizeIterator<Item = &'a SlotOwner> + Clone,
) -> Option<usize> {
    let count = slots.len();
    let (index, _) = slots
        .enumerate()
        .cycle()
        .skip(*next_slot)
        .take(count)
        .find(|(_, owner)| owner.claim())?;
    *next_slot = (index + 1) % count;
    Some(index)
}

fn encode_diagnostic_read_wait(
    device: &ProtocolObject<dyn MTLDevice>,
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    delay: Duration,
    has_source_read: bool,
) -> Result<Option<Retained<ProtocolObject<dyn MTLSharedEvent>>>> {
    if !has_source_read || delay.is_zero() {
        return Ok(None);
    }
    let event = device
        .newSharedEvent()
        .context("Metal could not create embedded diagnostic GPU event")?;
    let metal_event: &ProtocolObject<dyn MTLEvent> = ProtocolObject::from_ref(&*event);
    command_buffer.encodeWaitForEvent_value(metal_event, 1);
    Ok(Some(event))
}

/// Between two tries at the same frame, so a failing copy isn't repeated at
/// the device loop's pace.
const REPEAT_INTERVAL: Duration = Duration::from_millis(100);

fn repeat_is_due(last: &mut Option<Instant>, now: Instant) -> bool {
    if last.is_some_and(|last| now.duration_since(last) < REPEAT_INTERVAL) {
        return false;
    }
    *last = Some(now);
    true
}

struct SharedSlot {
    surface: PresentationSurface,
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    generation: u64,
    owner: Arc<SlotOwner>,
}

/// The normal Portwyn.app sink. It has no `AppKit` ownership: it copies the
/// final scanout into Home-provisioned `IOSurface`s and exchanges only bounded
/// frame/input state through the app-private XPC service.
pub(crate) struct EmbeddedPresentationSink {
    #[cfg(feature = "venus")]
    app_windows: crate::embedded_app_windows::AppWindowCopies,
    home: HomeSender,
    events: VmmEventPump,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    scaler: Option<Retained<ProtocolObject<dyn MTLRenderPipelineState>>>,
    diagnostic_gpu_read_delay: Duration,
    slots: Vec<SharedSlot>,
    next_slot: usize,
    deferred_events: VecDeque<VmmEvent>,
    backpressure_since: Option<Instant>,
    visible: bool,
    last_repeat: Option<Instant>,
    epoch: Instant,
    frame_count: u64,
}

impl EmbeddedPresentationSink {
    pub(crate) fn create(
        configuration: &DisplayPreferences,
        session_id: String,
        configuration_id: String,
    ) -> Result<Box<dyn FrameSink>> {
        let client = PresentationClient::connect()
            .map_err(anyhow::Error::msg)
            .context("could not connect to Home's presentation broker")?;
        Ok(Box::new(Self::with_client(
            client,
            configuration,
            session_id,
            configuration_id,
        )?))
    }

    fn with_client(
        client: PresentationClient,
        configuration: &DisplayPreferences,
        session_id: String,
        configuration_id: String,
    ) -> Result<Self> {
        let device =
            MTLCreateSystemDefaultDevice().context("Metal is unavailable for embedded display")?;
        let queue = device
            .newCommandQueue()
            .context("Metal could not create the embedded presentation queue")?;

        let mut slots = Vec::new();
        for slot in 0_u8..3 {
            match client.acquire_surface(&session_id, slot) {
                Ok(surface) => {
                    if surface.width() < u32::from(configuration.width)
                        || surface.height() < u32::from(configuration.height)
                    {
                        bail!(
                            "Home IOSurface slot {slot} is {}x{}, smaller than initial {}x{}",
                            surface.width(),
                            surface.height(),
                            configuration.width,
                            configuration.height
                        );
                    }
                    let texture = wrap_surface_texture(&device, &surface)?;
                    slots.push(SharedSlot {
                        surface,
                        texture,
                        generation: 0,
                        owner: Arc::default(),
                    });
                }
                Err(error) if slots.len() >= 2 => {
                    eprintln!(
                        "embedded presentation pool contains {} slots ({error})",
                        slots.len()
                    );
                    break;
                }
                Err(error) => {
                    return Err(anyhow::Error::msg(error))
                        .context("Home did not provide the required presentation surface pool");
                }
            }
        }
        if slots.len() < 2 {
            bail!("Home presentation requires at least two IOSurface slots");
        }

        eprintln!(
            "embedded Home presentation active: session={}, slots={}, {}x{}",
            session_id,
            slots.len(),
            configuration.width,
            configuration.height
        );
        let events =
            VmmEventPump::start(client.clone(), session_id.clone()).map_err(anyhow::Error::msg)?;
        #[cfg(feature = "venus")]
        let window_client = client.clone();
        let home = HomeSender::start(HomeCalls {
            client,
            session_id,
            configuration_id,
        })?;
        Ok(Self {
            #[cfg(feature = "venus")]
            app_windows: crate::embedded_app_windows::AppWindowCopies::new(
                window_client,
                home.jobs(),
            ),
            home,
            events,
            device,
            queue,
            scaler: None,
            diagnostic_gpu_read_delay: crate::presentation::diagnostic_release_delay(
                std::env::var("PORTWYN_PRESENTATION_DIAGNOSTIC_GPU_READ_DELAY_MS")
                    .ok()
                    .as_deref(),
            )?,
            slots,
            next_slot: 0,
            deferred_events: VecDeque::new(),
            backpressure_since: None,
            visible: true,
            last_repeat: None,
            epoch: Instant::now(),
            frame_count: 0,
        })
    }

    fn take_async_error(&self) -> Result<()> {
        self.home
            .take_error()
            .map_or(Ok(()), |error| Err(anyhow::Error::msg(error)))
    }

    fn observe_slot_release(&mut self, slot: u8) -> Result<()> {
        self.slots
            .get(usize::from(slot))
            .context("presentation broker released an unknown slot")?
            .owner
            .release();
        self.backpressure_since = None;
        Ok(())
    }

    fn drain_events_for_slot_reuse(&mut self) -> Result<()> {
        for _ in 0..64 {
            let Some(event) = self.events.try_next().map_err(anyhow::Error::msg)? else {
                break;
            };
            match event {
                VmmEvent::SlotReleased { slot } => self.observe_slot_release(slot)?,
                VmmEvent::VisibilityChanged { visible } => {
                    self.visible = visible;
                    self.backpressure_since = None;
                }
                other => self.deferred_events.push_back(other),
            }
        }
        Ok(())
    }

    fn select_slot(&mut self) -> Result<Option<usize>> {
        self.take_async_error()?;
        self.drain_events_for_slot_reuse()?;
        let slot = claim_available_slot(
            &mut self.next_slot,
            self.slots.iter().map(|slot| &*slot.owner),
        );
        if slot.is_some() {
            self.home.set_missed(false);
            self.backpressure_since = None;
            return Ok(slot);
        }
        self.home.set_missed(true);
        if self.home.is_stuck() {
            // An app that answers nothing can't release a slot either.
            self.backpressure_since = None;
            return Ok(None);
        }
        let now = Instant::now();
        let pressure_started = *self.backpressure_since.get_or_insert(now);
        if now.duration_since(pressure_started) >= PRESENTATION_STALL_LIMIT {
            bail!("Home did not release a presentation slot for 2 seconds");
        }
        // Reuse remains gated by both the copy completion and Home's release.
        // Skip this sample without sleeping the device coordinator; the next
        // frame or `wants_repeat` tries again. No source read began.
        Ok(None)
    }

    #[allow(clippy::too_many_lines)]
    fn enqueue_copy(
        &mut self,
        source: &ProtocolObject<dyn MTLTexture>,
        source_rect: PresentationRectangle,
        flush_received_at: Instant,
        source_read: Option<SourceReadCompletion>,
    ) -> Result<PresentationReceipt> {
        if source_rect.width == 0
            || source_rect.height == 0
            || u64::from(source_rect.x) + u64::from(source_rect.width) > source.width() as u64
            || u64::from(source_rect.y) + u64::from(source_rect.height) > source.height() as u64
        {
            bail!("embedded frame rectangle is outside the source texture");
        }
        if source.pixelFormat() != MTLPixelFormat::BGRA8Unorm {
            bail!(
                "embedded presentation requires a BGRA8 final scanout, got {:?}",
                source.pixelFormat()
            );
        }

        let Some(index) = self.select_slot()? else {
            if let Some(completion) = source_read {
                // A skipped sample never reads the guest's backing.
                completion.finish(true);
            }
            self.frame_count = self.frame_count.saturating_add(1);
            return Ok(PresentationReceipt {
                frame_number: self.frame_count,
                enqueued_after: self.epoch.elapsed(),
            });
        };
        let submitted =
            self.submit_copy(index, source, source_rect, flush_received_at, source_read);
        if submitted.is_err() {
            self.home.set_missed(true);
            self.slots[index].owner.unclaim();
        }
        let command_buffer = submitted?;
        if cfg!(feature = "virgl-cgl") {
            // CGL can reuse the source as soon as the dispatcher returns.
            command_buffer.waitUntilCompleted();
            if command_buffer.status() != MTLCommandBufferStatus::Completed {
                bail!("CGL IOSurface embedded Metal copy failed");
            }
        }
        self.frame_count = self.frame_count.saturating_add(1);
        Ok(PresentationReceipt {
            frame_number: self.frame_count,
            enqueued_after: self.epoch.elapsed(),
        })
    }

    #[allow(clippy::too_many_lines)]
    fn submit_copy(
        &mut self,
        index: usize,
        source: &ProtocolObject<dyn MTLTexture>,
        source_rect: PresentationRectangle,
        flush_received_at: Instant,
        source_read: Option<SourceReadCompletion>,
    ) -> Result<Retained<ProtocolObject<dyn MTLCommandBuffer>>> {
        let slot = &mut self.slots[index];
        let copy_size = fit_scanout(source_rect, (slot.surface.width(), slot.surface.height()));
        slot.generation = slot.generation.saturating_add(1);

        let command_buffer = self
            .queue
            .commandBuffer()
            .context("Metal could not create an embedded presentation command buffer")?;
        if source_read.is_some() && !command_buffer.retainedReferences() {
            bail!("scanout source read requires Metal to retain its backing resources");
        }
        let delayed_read_event = encode_diagnostic_read_wait(
            &self.device,
            &command_buffer,
            self.diagnostic_gpu_read_delay,
            source_read.is_some(),
        )?;
        if copy_size == (source_rect.width, source_rect.height) {
            let encoder = command_buffer
                .blitCommandEncoder()
                .context("Metal could not create an embedded presentation blit encoder")?;
            unsafe {
                encoder.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                source,
                0,
                0,
                MTLOrigin {
                    x: source_rect.x as usize,
                    y: source_rect.y as usize,
                    z: 0,
                },
                MTLSize {
                    width: source_rect.width as usize,
                    height: source_rect.height as usize,
                    depth: 1,
                },
                &slot.texture,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
            );
            }
            encoder.endEncoding();
        } else {
            if self.scaler.is_none() {
                self.scaler = Some(scale_pipeline(&self.device)?);
            }
            encode_scaled_scanout(
                &command_buffer,
                self.scaler.as_deref().expect("scaler initialized"),
                source,
                source_rect,
                &slot.texture,
                copy_size,
            )?;
        }

        let completion = self.copy_completion(
            index,
            source_rect,
            copy_size,
            flush_received_at,
            source_read,
        )?;
        let block = RcBlock::new(
            move |buffer: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                let status = unsafe { buffer.as_ref() }.status();
                completion(if status == MTLCommandBufferStatus::Completed {
                    Ok(())
                } else {
                    Err(format!(
                        "embedded presentation Metal copy ended with {status:?}"
                    ))
                });
            },
        );
        unsafe { command_buffer.addCompletedHandler(RcBlock::as_ptr(&block)) };
        if let Some(event) = delayed_read_event {
            let delay = self.diagnostic_gpu_read_delay;
            let frame_number = self.frame_count.saturating_add(1);
            // Spawn before commit: failure must never strand a GPU wait. The
            // signal survives clear/worker death; only actual GPU completion
            // releases the source, and the publication epoch suppresses it.
            thread::Builder::new()
                .name("embedded-gpu-read-probe".into())
                .spawn(move || {
                    thread::sleep(delay);
                    eprintln!("embedded GPU-read diagnostic signal: frame={frame_number}");
                    event.setSignaledValue(1);
                })
                .context("cannot start embedded diagnostic GPU-read signal thread")?;
            command_buffer.commit();
            eprintln!(
                "embedded GPU-read diagnostic pending: frame={frame_number}, delay_ms={}, command_status={:?}",
                delay.as_millis(),
                command_buffer.status()
            );
        } else {
            command_buffer.commit();
        }

        Ok(command_buffer)
    }

    fn copy_completion(
        &self,
        index: usize,
        source_rect: PresentationRectangle,
        copy_size: (u32, u32),
        flush_received_at: Instant,
        source_read: Option<SourceReadCompletion>,
    ) -> Result<impl Fn(Result<(), String>) + use<>> {
        let slot = &self.slots[index];
        let frame = ReadyFrame {
            number: self.frame_count.saturating_add(1),
            epoch: self.home.epoch(),
            owner: Arc::clone(&slot.owner),
            slot: u8::try_from(index).context("presentation slot index overflowed")?,
            generation: slot.generation,
            description: scanout_description(&slot.surface, source_rect, copy_size),
            flush_received_at,
        };
        let outlet = self.home.frames();
        Ok(move |status: Result<(), String>| {
            if let Some(completion) = &source_read {
                // The app owns the destination slot. Once this copy ends,
                // it can display that slot without reading guest backing.
                completion.finish(status.is_ok());
            }
            match status {
                Ok(()) => outlet.finished(frame.clone()),
                Err(error) => outlet.failed(&frame, &error),
            }
        })
    }
}

impl FrameSink for EmbeddedPresentationSink {
    fn install_input_wake(&self, wake: Box<dyn Fn() + Send + Sync>) -> bool {
        #[cfg(feature = "venus")]
        let wake = self.app_windows.share_wake(wake);
        self.events.install_input_wake(wake)
    }

    fn wants_repeat(&mut self) -> bool {
        self.visible
            && self.home.missed()
            && self.slots.iter().any(|slot| slot.owner.is_free())
            && repeat_is_due(&mut self.last_repeat, Instant::now())
    }

    fn present_cpu(&mut self, frame: CpuFrame<'_>) -> Result<PresentationReceipt> {
        if !self.visible {
            self.home.set_missed(true);
            self.frame_count = self.frame_count.saturating_add(1);
            return Ok(PresentationReceipt {
                frame_number: self.frame_count,
                enqueued_after: self.epoch.elapsed(),
            });
        }
        if !matches!(frame.format, 1..=4) {
            bail!(
                "embedded CPU presentation requires a BGRA8 scanout, format {} is unsupported",
                frame.format
            );
        }
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                frame.width as usize,
                frame.height as usize,
                false,
            )
        };
        let texture = self
            .device
            .newTextureWithDescriptor(&descriptor)
            .context("Metal could not allocate the embedded CPU scanout texture")?;
        let bytes = NonNull::new(frame.pixels.as_ptr().cast_mut().cast::<c_void>())
            .context("CPU frame has a null pixel pointer")?;
        unsafe {
            texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: frame.width as usize,
                        height: frame.height as usize,
                        depth: 1,
                    },
                },
                0,
                bytes,
                frame.stride,
            );
        }
        self.enqueue_copy(&texture, frame.source, frame.flush_received_at, None)
    }

    fn present_metal(&mut self, frame: MetalFrame) -> Result<PresentationReceipt> {
        if !self.visible {
            self.home.set_missed(true);
            self.frame_count = self.frame_count.saturating_add(1);
            return Ok(PresentationReceipt {
                frame_number: self.frame_count,
                enqueued_after: self.epoch.elapsed(),
            });
        }
        if frame.texture.is_null() {
            bail!("renderer returned a null Metal scanout texture");
        }
        let texture = unsafe { &*frame.texture.cast::<ProtocolObject<dyn MTLTexture>>() };
        self.enqueue_copy(texture, frame.source, frame.flush_received_at, None)
    }

    fn present_metal_with_release(
        &mut self,
        frame: MetalFrame,
        completion: SourceReadCompletion,
    ) -> Result<PresentationReceipt> {
        if !self.visible {
            completion.finish(true);
            self.home.set_missed(true);
            self.frame_count = self.frame_count.saturating_add(1);
            return Ok(PresentationReceipt {
                frame_number: self.frame_count,
                enqueued_after: self.epoch.elapsed(),
            });
        }
        if frame.texture.is_null() {
            bail!("renderer returned a null Metal scanout texture");
        }
        if frame.path != MetalFramePath::Direct {
            bail!("source-release presentation requires a native Metal blob texture");
        }
        // SAFETY: The VMM retains the source handle until our callback; the
        // default command buffer also retains its encoded source texture.
        let texture = unsafe { &*frame.texture.cast::<ProtocolObject<dyn MTLTexture>>() };
        self.enqueue_copy(
            texture,
            frame.source,
            frame.flush_received_at,
            Some(completion),
        )
    }

    #[cfg(feature = "venus")]
    fn app_window_layout(
        &mut self,
        stream: u32,
        generation: u32,
        resource: u32,
    ) -> Option<crate::virtio::AppWindowLayout> {
        self.app_windows
            .layout(&self.device, stream, generation, resource)
    }

    #[cfg(feature = "venus")]
    fn present_app_window(
        &mut self,
        frame: crate::virtio::AppWindowFrame,
        completion: SourceReadCompletion,
    ) -> Result<bool> {
        self.app_windows.present(&self.queue, &frame, completion)
    }

    #[cfg(feature = "venus")]
    fn app_window_missed(&self, stream: u32) -> bool {
        self.app_windows.missed(stream)
    }

    #[cfg(feature = "venus")]
    fn app_window_repeat_due(&mut self, stream: u32) -> bool {
        self.app_windows.repeat_due(&self.device, stream)
    }

    fn update_cursor(&mut self, frame: CursorFrame<'_>) -> Result<()> {
        if !matches!(frame.format, 1 | 2) {
            bail!(
                "virtio-gpu cursor format {} is not a supported BGRA8 layout",
                frame.format
            );
        }
        let byte_len = usize::try_from(frame.width)
            .ok()
            .and_then(|width| width.checked_mul(4))
            .and_then(|stride| stride.checked_mul(frame.height as usize))
            .context("cursor byte length overflows")?;
        if frame.pixels.len() < byte_len {
            bail!("virtio-gpu cursor pixel buffer is too short");
        }
        self.home.move_cursor(CursorChange::Shape {
            width: frame.width,
            height: frame.height,
            position: CursorPosition {
                x: frame.x,
                y: frame.y,
                hot_x: frame.hot_x,
                hot_y: frame.hot_y,
            },
            pixels: frame.pixels[..byte_len].to_vec(),
        });
        Ok(())
    }

    fn move_cursor(&mut self, position: CursorPosition) -> Result<()> {
        self.home.move_cursor(CursorChange::Move(position));
        Ok(())
    }

    fn clear_cursor(&mut self) -> Result<()> {
        self.home.move_cursor(CursorChange::Hide);
        Ok(())
    }

    fn clear(&mut self) -> Result<()> {
        // Never cancel the actual GPU read or release its source backing early.
        self.home.clear();
        Ok(())
    }

    fn pump_events(
        &mut self,
        input: &mut VecDeque<HostInputEvent>,
    ) -> Result<HostPresentationEvent> {
        const DRAIN_LIMIT: usize = 64;
        self.take_async_error()?;
        #[cfg(feature = "venus")]
        self.app_windows.retire_closed(&self.device);
        let mut resize = None;
        let mut clipboard_mode = None;
        let mut refresh_rate = None;
        for index in 0..DRAIN_LIMIT {
            let event = if let Some(event) = self.deferred_events.pop_front() {
                Some(event)
            } else {
                self.events.try_next().map_err(anyhow::Error::msg)?
            };
            let Some(event) = event else {
                break;
            };
            if index + 1 == DRAIN_LIMIT {
                self.events.wake_for_backlog();
            }
            match event {
                VmmEvent::Input(event) => input.push_back(match event {
                    InputEvent::Key { code, value } => HostInputEvent::Key {
                        code,
                        value: i32::from(value),
                    },
                    InputEvent::PointerMotion { dx, dy } => {
                        HostInputEvent::PointerMotion { dx, dy }
                    }
                    InputEvent::PointerAbsolute { x, y } => {
                        HostInputEvent::PointerAbsolute { x, y }
                    }
                    InputEvent::PointerButton { button, pressed } => {
                        HostInputEvent::PointerButton { button, pressed }
                    }
                    InputEvent::PointerWheel { value, horizontal } => {
                        HostInputEvent::PointerWheel { value, horizontal }
                    }
                }),
                VmmEvent::FocusChanged {
                    focused,
                    pointer_captured,
                } => {
                    // Home releases what it knows is held before reporting
                    // focus loss. Releasing again here is the authoritative
                    // backstop if any of those releases were lost (VM-07).
                    if !focused {
                        input.push_back(HostInputEvent::ReleaseAll);
                    }
                    input.push_back(HostInputEvent::PointerMode {
                        captured: pointer_captured,
                    });
                }
                VmmEvent::VisibilityChanged { visible } => {
                    if !visible {
                        input.push_back(HostInputEvent::ReleaseAll);
                    }
                    self.visible = visible;
                    self.backpressure_since = None;
                }
                VmmEvent::SlotReleased { slot } => self.observe_slot_release(slot)?,
                VmmEvent::Resize { width, height } => resize = Some((width, height)),
                VmmEvent::RefreshRate { hz } => refresh_rate = Some(hz),
                VmmEvent::ClipboardMode { mode } => clipboard_mode = Some(mode),
                VmmEvent::CloseRequested => return Ok(HostPresentationEvent::CloseRequested),
            }
        }
        if let Some(hz) = refresh_rate {
            if let Some((width, height)) = resize {
                self.deferred_events
                    .push_back(VmmEvent::Resize { width, height });
            }
            if let Some(mode) = clipboard_mode {
                self.deferred_events
                    .push_back(VmmEvent::ClipboardMode { mode });
            }
            return Ok(HostPresentationEvent::RefreshRate { hz });
        }
        if let Some(mode) = clipboard_mode {
            if let Some((width, height)) = resize {
                self.deferred_events
                    .push_back(VmmEvent::Resize { width, height });
            }
            return Ok(HostPresentationEvent::ClipboardMode { mode });
        }
        Ok(
            resize.map_or(HostPresentationEvent::Continue, |(width, height)| {
                HostPresentationEvent::Resize { width, height }
            }),
        )
    }
}

pub(crate) fn wrap_surface_texture(
    device: &ProtocolObject<dyn MTLDevice>,
    surface: &PresentationSurface,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>> {
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::BGRA8Unorm,
            surface.width() as usize,
            surface.height() as usize,
            false,
        )
    };
    descriptor.setUsage(MTLTextureUsage::RenderTarget);
    let typed_surface = unsafe { &*surface.as_ptr().cast::<IOSurfaceRef>() };
    device
        .newTextureWithDescriptor_iosurface_plane(&descriptor, typed_surface, 0)
        .context("Metal could not wrap Home's IOSurface")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use portwyn_xpc::test_home::{Seen, TestHome};

    use super::*;

    /// Longer than any call may take, shorter than `FREEZE`.
    const PROMPT: Duration = Duration::from_millis(500);
    const FREEZE: Duration = Duration::from_millis(1500);
    const SIZE: u32 = 16;

    struct Loop {
        sink: EmbeddedPresentationSink,
        last: u8,
        slowest: Duration,
    }

    impl Loop {
        fn new(home: &TestHome) -> Self {
            let configuration = DisplayPreferences {
                width: 16,
                height: 16,
                ..DisplayPreferences::default()
            };
            let sink = EmbeddedPresentationSink::with_client(
                home.client(),
                &configuration,
                "session".into(),
                "configuration".into(),
            )
            .unwrap();
            Self {
                sink,
                last: 0,
                slowest: Duration::ZERO,
            }
        }

        fn timed<T>(&mut self, call: impl FnOnce(&mut Self) -> T) -> T {
            let started = Instant::now();
            let result = call(self);
            self.slowest = self.slowest.max(started.elapsed());
            result
        }

        fn present(&mut self, shade: u8) {
            self.last = shade;
            let pixels = [shade; (SIZE * SIZE * 4) as usize];
            self.timed(|this| {
                this.sink.present_cpu(CpuFrame {
                    width: SIZE,
                    height: SIZE,
                    stride: SIZE as usize * 4,
                    format: 1,
                    source: PresentationRectangle {
                        x: 0,
                        y: 0,
                        width: SIZE,
                        height: SIZE,
                    },
                    pixels: &pixels,
                    flush_received_at: Instant::now(),
                    path: crate::virtio::PresentationPath::TwoDimensional,
                })
            })
            .unwrap();
        }

        fn clear(&mut self) {
            self.last = 0;
            self.timed(|this| this.sink.clear()).unwrap();
        }

        /// One pass of the device loop.
        fn pass(&mut self) {
            self.timed(|this| this.sink.pump_events(&mut VecDeque::new()))
                .unwrap();
            if self.last != 0 && self.timed(|this| this.sink.wants_repeat()) {
                self.present(self.last);
            }
            thread::sleep(Duration::from_millis(2));
        }

        fn run_until(&mut self, home: &TestHome, done: impl Fn(&[Seen]) -> bool) -> Vec<Seen> {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !done(&home.seen()) {
                assert!(Instant::now() < deadline, "{:?}", home.seen());
                self.pass();
            }
            // Anything late or repeated shows up here.
            for _ in 0..100 {
                self.pass();
            }
            home.seen()
        }
    }

    fn shades(seen: &[Seen]) -> Vec<u8> {
        seen.iter()
            .map(|seen| match seen {
                Seen::Frame(_, pixel) => pixel[0],
                _ => 0,
            })
            .collect()
    }

    #[test]
    fn a_frozen_app_holds_nothing_and_then_gets_the_newest_frame_once() {
        let home = TestHome::new(SIZE, SIZE);
        let mut device = Loop::new(&home);
        device.present(1);
        device.run_until(&home, |seen| !seen.is_empty());
        home.freeze();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(FREEZE);
                home.thaw();
            });
            for shade in 2..=60 {
                device.present(shade);
                device.pass();
                if shade == 30 {
                    device.clear();
                }
            }
        });
        assert!(device.slowest < PROMPT, "held for {:?}", device.slowest);
        let seen = shades(&device.run_until(&home, |seen| shades(seen).last() == Some(&60)));
        let clear = seen.iter().position(|shade| *shade == 0).unwrap();
        assert!(seen[..clear].iter().all(|shade| *shade <= 30), "{seen:?}");
        assert!(
            seen[clear + 1..].iter().all(|shade| *shade > 30),
            "{seen:?}"
        );
        assert!(seen[clear + 1..].is_sorted_by(|a, b| a < b), "{seen:?}");
        assert!(seen.len() <= 6, "frames were queued: {seen:?}");
    }

    #[test]
    fn nothing_from_before_a_clear_shows_after_a_stall() {
        let home = TestHome::new(SIZE, SIZE);
        let mut device = Loop::new(&home);
        home.freeze();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(FREEZE);
                home.thaw();
            });
            for shade in 1..=20 {
                device.present(shade);
                device.pass();
            }
            device.clear();
        });
        assert!(device.slowest < PROMPT, "held for {:?}", device.slowest);
        let seen = shades(&device.run_until(&home, |seen| seen.contains(&Seen::Clear)));
        assert_eq!(seen.last(), Some(&0), "{seen:?}");
    }

    #[test]
    fn a_frame_home_took_without_answering_keeps_its_slot() {
        let home = TestHome::new(SIZE, SIZE);
        let mut device = Loop::new(&home);
        home.keep_slots(true);
        home.lose_answers(1);
        device.present(1);
        let seen = device.run_until(&home, |seen| !seen.is_empty());
        let Some(Seen::Frame(slot, _)) = seen.first() else {
            panic!("{seen:?}");
        };
        for shade in 2..=6 {
            device.present(shade);
            device.pass();
        }
        assert_eq!(home.pixel(*slot)[0], 1);
        home.keep_slots(false);
        device.run_until(&home, |seen| shades(seen).last() == Some(&6));
    }

    #[test]
    fn guest_scanout_fits_pool_without_upscaling_or_cropping() {
        let capacity = (2560, 1440);
        for (width, height, expected) in [
            (2560, 1440, (2560, 1440)),
            (5120, 2880, (2560, 1440)),
            (1280, 720, (1280, 720)),
            (1920, 1200, (1920, 1200)),
            (3840, 2400, (2304, 1440)),
            (8192, 2048, (2560, 640)),
            (1, 16_384, (1, 1440)),
        ] {
            assert_eq!(
                fit_scanout(
                    PresentationRectangle {
                        x: 2,
                        y: 3,
                        width,
                        height
                    },
                    capacity
                ),
                expected
            );
        }
    }

    #[test]
    fn a_missed_frame_is_not_repeated_at_the_loops_pace() {
        let (mut last, start) = (None, Instant::now());
        assert!(repeat_is_due(&mut last, start));
        assert!(!repeat_is_due(&mut last, start + REPEAT_INTERVAL / 2));
        assert!(repeat_is_due(&mut last, start + REPEAT_INTERVAL));
    }

    #[test]
    fn slots_are_claimed_in_turn_and_only_when_free() {
        let slots: [SlotOwner; 3] = Default::default();
        let mut next = 0;
        let mut claim = || claim_available_slot(&mut next, slots.iter());
        assert_eq!([claim(), claim(), claim()], [Some(0), Some(1), Some(2)]);
        assert_eq!(claim(), None);
        slots[1].unclaim();
        assert_eq!(claim(), Some(1));
        slots[2].unclaim();
        slots[0].unclaim();
        assert_eq!(claim(), Some(2));
        assert_eq!(claim(), Some(0));
    }

    #[test]
    fn scanout_shrink_averages_instead_of_picking_pixels() {
        let device = MTLCreateSystemDefaultDevice().expect("native Metal device");
        let texture = |width: usize, usage| {
            let descriptor = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::BGRA8Unorm,
                    width,
                    2,
                    false,
                )
            };
            descriptor.setUsage(usage);
            descriptor.setStorageMode(objc2_metal::MTLStorageMode::Shared);
            device.newTextureWithDescriptor(&descriptor).unwrap()
        };
        let region = |width: usize| MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width,
                height: 2,
                depth: 1,
            },
        };
        // Alternate black and white columns; one source pixel row pair.
        let source = texture(4, MTLTextureUsage::ShaderRead);
        let stripes: Vec<u8> = (0..8)
            .flat_map(|index| {
                let value = if index % 2 == 0 { 0 } else { 255 };
                [value, value, value, 255]
            })
            .collect();
        unsafe {
            source.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(4),
                0,
                NonNull::from_ref(&stripes[0]).cast(),
                16,
            );
        }
        let target = texture(2, MTLTextureUsage::RenderTarget);
        let queue = device.newCommandQueue().unwrap();
        let buffer = queue.commandBuffer().unwrap();
        let rect = PresentationRectangle {
            x: 0,
            y: 0,
            width: 4,
            height: 2,
        };
        encode_scaled_scanout(
            &buffer,
            &scale_pipeline(&device).unwrap(),
            &source,
            rect,
            &target,
            (2, 1),
        )
        .unwrap();
        buffer.commit();
        buffer.waitUntilCompleted();
        let mut output = [0_u8; 8];
        unsafe {
            target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(output.as_mut_ptr()).unwrap().cast(),
                8,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 2,
                        height: 1,
                        depth: 1,
                    },
                },
                0,
            );
        }
        for pixel in output.chunks(4) {
            assert!((126..=129).contains(&pixel[0]), "{output:?}");
        }
    }

    #[test]
    fn embedded_gpu_read_wait_requires_signal_and_survives_owner_drop() {
        let device = MTLCreateSystemDefaultDevice().expect("native Metal device");
        let queue = device.newCommandQueue().unwrap();
        let buffer = queue.commandBuffer().unwrap();
        assert!(
            encode_diagnostic_read_wait(&device, &buffer, Duration::ZERO, true)
                .unwrap()
                .is_none()
        );
        assert!(
            encode_diagnostic_read_wait(&device, &buffer, Duration::from_millis(750), false)
                .unwrap()
                .is_none()
        );
        let event = encode_diagnostic_read_wait(&device, &buffer, Duration::from_millis(750), true)
            .unwrap()
            .unwrap();
        let completed = Arc::new(AtomicBool::new(false));
        let callback_completed = completed.clone();
        let callback = RcBlock::new(
            move |command: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                assert_eq!(
                    unsafe { command.as_ref() }.status(),
                    MTLCommandBufferStatus::Completed
                );
                callback_completed.store(true, Ordering::Release);
            },
        );
        unsafe { buffer.addCompletedHandler(RcBlock::as_ptr(&callback)) };
        buffer.commit();
        thread::sleep(Duration::from_millis(30));
        assert!(!completed.load(Ordering::Acquire));
        assert_ne!(buffer.status(), MTLCommandBufferStatus::Completed);
        // Clear/teardown may drop the sink; the signalling capability remains
        // independent of it and the command buffer retains the dependency.
        drop(device);
        drop(queue);
        event.setSignaledValue(1);
        buffer.waitUntilCompleted();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !completed.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::yield_now();
        }
        assert!(completed.load(Ordering::Acquire));
    }
}
