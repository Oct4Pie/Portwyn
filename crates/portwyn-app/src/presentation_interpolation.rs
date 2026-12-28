//! Frame generation on the Home presentation queue. History belongs to the
//! window. No broker slots or `IOSurfaces` are held across successive frames.
use super::{HomePresentationHost, PacedFrame, trace_enabled};
use anyhow::{Context, Result, ensure};
use block2::RcBlock;
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::MTLCommandQueue;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLDevice, MTLDrawable, MTLLibrary, MTLPixelFormat, MTLSize,
    MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_quartz_core::{CACurrentMediaTime, CAMetalDrawable};
use portwyn_app::telemetry::InterpolationMethod;
#[cfg(feature = "developer-tools")]
#[path = "interpolation_fidelityfx.rs"]
mod fidelityfx;
#[cfg(feature = "developer-tools")]
#[path = "interpolation_metalfx.rs"]
mod metalfx;
use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

type Texture = ProtocolObject<dyn MTLTexture>;
type Command = ProtocolObject<dyn MTLCommandBuffer>;
type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
type Device = ProtocolObject<dyn MTLDevice>;

pub(super) enum Slot {
    Normal,
    RealAt(f64),
    Timed(f64),
    Unavailable,
}

pub(super) struct Interpolator {
    #[cfg(feature = "developer-tools")]
    reference: RefCell<Option<std::path::PathBuf>>,
    base: Cell<u16>,
    per_game: bool,
    method: InterpolationMethod,
    failed: Cell<bool>,
    session: RefCell<Option<String>>,
    #[cfg(feature = "developer-tools")]
    amd: Option<fidelityfx::Kernels>,
    #[cfg(feature = "developer-tools")]
    apple: Option<metalfx::Kernels>,
    estimate: Pipeline,
    scene: Pipeline,
    warp: Pipeline,
    history: RefCell<Option<History>>,
    late: Arc<AtomicBool>,
    pub(super) generated: Arc<AtomicU64>,
    pub(super) fallbacks: Cell<u64>,
    generating: Cell<bool>,
}

struct History {
    #[cfg(feature = "developer-tools")]
    amd: Option<fidelityfx::Midpoint>,
    #[cfg(feature = "developer-tools")]
    apple: Option<metalfx::Midpoint>,
    images: [Retained<Texture>; 2],
    fields: Vec<Retained<Texture>>,
    cut: Retained<Texture>,
    // First slot and last real image. The spacing can change mid-scene.
    previous_slot: Option<(f64, f64)>,
}

impl History {
    fn new(device: &Device, source: &Texture, method: InterpolationMethod) -> Result<Self> {
        let (w, h) = (source.width(), source.height());
        let amd = method == InterpolationMethod::Fsr3Estimated;
        let allocate = |width, height, format, levels| {
            // SAFETY: The caller checks the minimum dimensions for four mips.
            let desc = unsafe {
                let desc =
                    MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                        format, width, height, false,
                    );
                desc.setMipmapLevelCount(levels);
                desc
            };
            desc.setStorageMode(MTLStorageMode::Private);
            desc.setUsage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
            device
                .newTextureWithDescriptor(&desc)
                .context("Home motion texture")
        };
        let image = || allocate(w, h, MTLPixelFormat::BGRA8Unorm, if amd { 1 } else { 4 });
        let mut fields = Vec::with_capacity(4);
        for mip in 0_usize..if amd { 0 } else { 4 } {
            fields.push(allocate(
                (w >> mip).div_ceil(8),
                (h >> mip).div_ceil(8),
                MTLPixelFormat::RG16Float,
                1,
            )?);
        }
        let images = [image()?, image()?];
        Ok(Self {
            #[cfg(feature = "developer-tools")]
            amd: amd
                .then(|| fidelityfx::Midpoint::new(device, &images[0]))
                .transpose()?,
            #[cfg(feature = "developer-tools")]
            apple: if method == InterpolationMethod::MetalFxEstimated {
                Some(metalfx::Midpoint::new(device, &images[0])?)
            } else {
                None
            },
            images,
            fields,
            cut: allocate(1, 1, MTLPixelFormat::R8Unorm, 1)?,
            previous_slot: None,
        })
    }

    fn push(&mut self, cmd: &Command, source: &Texture) -> Result<()> {
        self.images.swap(0, 1);
        let blit = cmd.blitCommandEncoder().context("Home motion history")?;
        // SAFETY: Same format, size and queue. Copy only the top level.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_toTexture_destinationSlice_destinationLevel_sliceCount_levelCount(
                source,0,0,&self.images[1],0,0,1,1);
        }
        if !self.fields.is_empty() {
            blit.generateMipmapsForTexture(&self.images[1]);
        }
        blit.endEncoding();
        Ok(())
    }

    fn copy_real(&self, cmd: &Command, dest: &Texture) -> Result<()> {
        let blit = cmd.blitCommandEncoder().context("Home real frame")?;
        // SAFETY: push saved this frame before warping. The caller checks
        // the dimensions of each new drawable against the same source.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_toTexture_destinationSlice_destinationLevel_sliceCount_levelCount(
                &self.images[1],0,0,dest,0,0,1,1);
        }
        blit.endEncoding();
        Ok(())
    }

    fn run(
        &self,
        cmd: &Command,
        pipeline: &Pipeline,
        input: &Texture,
        output: &Texture,
        argument: u32,
        cut: bool,
    ) -> Result<()> {
        let encoder = cmd.computeCommandEncoder().context("Home motion encoder")?;
        encoder.setComputePipelineState(pipeline);
        // SAFETY: Bindings and one 32-bit constant match interpolation.metal.
        unsafe {
            encoder.setTexture_atIndex(Some(&self.images[0]), 0);
            encoder.setTexture_atIndex(Some(&self.images[1]), 1);
            encoder.setTexture_atIndex(Some(input), 2);
            encoder.setTexture_atIndex(Some(output), 3);
            if !cut && self.images[0].width() == output.width() {
                encoder.setTexture_atIndex(Some(&self.cut), 4);
            }
            if !cut {
                encoder.setBytes_length_atIndex(NonNull::from(&argument).cast(), 4, 0);
            }
        }
        let group = MTLSize {
            width: 16,
            height: 8,
            depth: 1,
        };
        let grid = if cut {
            group
        } else {
            MTLSize {
                width: output.width(),
                height: output.height(),
                depth: 1,
            }
        };
        encoder.dispatchThreads_threadsPerThreadgroup(grid, group);
        encoder.endEncoding();
        Ok(())
    }
}

impl History {
    // A window screenshot cannot identify which slot it captured. Copy
    // the exact inputs and output together, only on a diagnostic run.
    #[cfg(feature = "developer-tools")]
    fn capture(
        &self,
        cmd: &Command,
        result: &Texture,
        root: &std::path::Path,
        phase: f32,
    ) -> Result<()> {
        use objc2_metal::{
            MTLBuffer, MTLCommandBufferStatus, MTLOrigin, MTLResource, MTLResourceOptions,
        };
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let (width, height) = (result.width(), result.height());
        let row = (width * 4).next_multiple_of(256);
        let length = row * height;
        let buffer = result
            .device()
            .newBufferWithLength_options(3 * length, MTLResourceOptions::StorageModeShared)
            .context("Allocating the reference frames")?;
        let blit = cmd
            .blitCommandEncoder()
            .context("Encoding the reference frames")?;
        for (i, source) in [&*self.images[0], result, &*self.images[1]]
            .into_iter()
            .enumerate()
        {
            // SAFETY: The three equal BGRA8 frames have separate aligned
            // ranges, all inside the allocation.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                    source,0,0,MTLOrigin{x:0,y:0,z:0},MTLSize{width,height,depth:1},&buffer,i*length,row,length);
            }
        }
        blit.endEncoding();
        let root = root.to_path_buf();
        let done = RcBlock::new(move |completed: NonNull<Command>| {
            if unsafe { completed.as_ref() }.status() != MTLCommandBufferStatus::Completed {
                eprintln!("Home reference capture: GPU command failed");
                return;
            }
            // SAFETY: Completion makes the shared bytes readable. The
            // block owns the buffer and no further writes are scheduled.
            let pixels = unsafe {
                std::slice::from_raw_parts(buffer.contents().as_ptr().cast::<u8>(), 3 * length)
            };
            let save = || -> std::io::Result<()> {
                for (frame, label) in
                    pixels
                        .chunks_exact(length)
                        .zip(["previous", "generated", "current"])
                {
                    let path = root.join(format!("{label}-{phase:.4}-{width}x{height}.bgra"));
                    let file = std::fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .mode(0o600)
                        .open(path)?;
                    let mut writer = std::io::BufWriter::new(file);
                    for line in frame.chunks_exact(row) {
                        writer.write_all(&line[..width * 4])?;
                    }
                    writer.flush()?;
                }
                Ok(())
            };
            if let Err(error) = save() {
                eprintln!("Home reference capture: {error}");
            }
        });
        unsafe { cmd.addCompletedHandler(RcBlock::as_ptr(&done)) };
        Ok(())
    }
}

impl Interpolator {
    pub(super) fn enabled(&self) -> bool {
        self.base.get() != 0 && !self.failed.get()
    }

    pub(super) fn select(&self, controller: &portwyn_app::vm_controller::VmController) {
        if !self.per_game {
            return;
        }
        let target = controller.generation_target();
        let base = target.map_or(0, |(_, rate)| rate);
        let mut session = self.session.borrow_mut();
        if session.as_deref() == target.map(|(id, _)| id) && base == self.base.get() {
            return;
        }
        self.reset();
        *session = target.map(|(id, _)| id.to_owned());
        self.base.set(base);
        self.failed.set(false);
        eprintln!(
            "Home interpolation selection: {:?}, {base} fps base",
            self.method()
        );
    }

    pub(super) fn method(&self) -> InterpolationMethod {
        self.method
    }

    pub(super) fn load(device: &Device, framebuffer_only: bool) -> Result<Self> {
        #[cfg(not(feature = "developer-tools"))]
        let (base, method) = (0, InterpolationMethod::Portwyn);
        #[cfg(feature = "developer-tools")]
        let (base, method) =
            match portwyn_host_tools::env::developer_var("PORTWYN_HOME_INTERPOLATION")
                .as_deref()
                .and_then(std::ffi::OsStr::to_str)
            {
                None | Some("per-game") => (0, InterpolationMethod::Portwyn),
                Some("portwyn-30") => (30, InterpolationMethod::Portwyn),
                Some("portwyn-40") => (40, InterpolationMethod::Portwyn),
                Some("portwyn-60") => (60, InterpolationMethod::Portwyn),
                Some("metalfx-30") => (30, InterpolationMethod::MetalFxEstimated),
                Some("metalfx-60") => (60, InterpolationMethod::MetalFxEstimated),
                Some("fsr3-30") => (30, InterpolationMethod::Fsr3Estimated),
                Some("fsr3-60") => (60, InterpolationMethod::Fsr3Estimated),
                Some(value) => anyhow::bail!("Unknown PORTWYN_HOME_INTERPOLATION: {value}"),
            };
        ensure!(
            !framebuffer_only,
            "Interpolation requires readable Home drawables"
        );
        let shader = include_str!("interpolation.metal");
        #[cfg(feature = "developer-tools")]
        let shader = if method == InterpolationMethod::Fsr3Estimated {
            concat!(
                include_str!("interpolation.metal"),
                "\n",
                include_str!("interpolation_fidelityfx.metal")
            )
        } else {
            shader
        };
        let library = device
            .newLibraryWithSource_options_error(&NSString::from_str(shader), None)
            .context("Compiling Home interpolation")?;
        let pipeline = |name: &str| {
            let function = library
                .newFunctionWithName(&NSString::from_str(name))
                .context("Home motion function")?;
            device
                .newComputePipelineStateWithFunction_error(&function)
                .context("Home motion pipeline")
        };
        let result = Self {
            #[cfg(feature = "developer-tools")]
            reference: RefCell::new(
                portwyn_host_tools::env::developer_var("PORTWYN_INTERPOLATION_REFERENCE")
                    .map(Into::into),
            ),
            base: Cell::new(base),
            per_game: base == 0,
            method,
            failed: Cell::new(false),
            session: RefCell::new(None),
            #[cfg(feature = "developer-tools")]
            amd: (method == InterpolationMethod::Fsr3Estimated)
                .then(|| fidelityfx::Kernels::load(device, pipeline))
                .transpose()?,
            #[cfg(feature = "developer-tools")]
            apple: if method == InterpolationMethod::MetalFxEstimated {
                metalfx::Midpoint::check(device)?;
                Some(metalfx::Kernels {
                    inputs: pipeline("estimatedInputs")?,
                    resolve: pipeline("resolveEstimated")?,
                })
            } else {
                None
            },
            estimate: pipeline("estimate")?,
            scene: pipeline("scene")?,
            warp: pipeline("interpolate")?,
            history: RefCell::new(None),
            late: Arc::default(),
            generated: Arc::default(),
            fallbacks: Cell::new(0),
            generating: Cell::new(false),
        };
        eprintln!("Home interpolation: {:?}, {base} fps base", result.method());
        Ok(result)
    }

    pub(super) fn reset(&self) {
        self.generating.set(false);
        self.history.borrow_mut().take();
        self.late.store(false, Ordering::Release);
    }

    pub(super) fn observe_schedule(&self, active: bool) {
        if self.generating.replace(active) && !active {
            self.fallbacks.set(self.fallbacks.get().saturating_add(1));
        }
    }

    fn track(
        &self,
        home: &HomePresentationHost,
        metal: &ProtocolObject<dyn MTLDrawable>,
        frame: Option<PacedFrame>,
        phase: f32,
        target: f64,
        tolerance: f64,
    ) {
        let trace = trace_enabled("PORTWYN_PRESENTED_TIMING_TRACE")
            || trace_enabled("PORTWYN_PRESENTATION_TRACE");
        let displayed = Arc::clone(&self.generated);
        let feedback = Arc::clone(&home.presented_frames);
        let late = Arc::clone(&self.late);
        let handler = RcBlock::new(move |d: NonNull<ProtocolObject<dyn MTLDrawable>>| {
            let at = unsafe { d.as_ref() }.presentedTime();
            if at > 0.0 {
                displayed.fetch_add(1, Ordering::Release);
            }
            if at <= 0.0 || at > target + tolerance {
                late.store(true, Ordering::Release);
            }
            if let Some(frame) = frame
                && let Ok(mut queue) = feedback.lock()
            {
                queue.push((frame, at));
            }
            if trace {
                eprintln!(
                    "Home interpolation presented: phase={phase:.4}, time={at:.9}, target={target:.9}"
                );
            }
        });
        unsafe { metal.addPresentedHandler(RcBlock::as_ptr(&handler)) };
    }

    fn track_gpu(&self, cmd: &Command, phase: f32) {
        let trace = trace_enabled("PORTWYN_PRESENTATION_TRACE");
        let failed = Arc::clone(&self.late);
        let done = RcBlock::new(move |buffer: NonNull<Command>| {
            let buffer = unsafe { buffer.as_ref() };
            if let Some(error) = buffer.error() {
                failed.store(true, Ordering::Release);
                eprintln!("Home interpolation error: {}", error.localizedDescription());
            } else if trace {
                eprintln!(
                    "Home interpolation completed: phase={phase:.4}, gpu_ms={:.4}",
                    (buffer.GPUEndTime() - buffer.GPUStartTime()) * 1000.0
                );
            }
        });
        unsafe { cmd.addCompletedHandler(RcBlock::as_ptr(&done)) };
    }

    fn estimate_field(&self, h: &History, cmd: &Command) -> Result<()> {
        for mip in (0..4).rev() {
            let prior = h.fields.get(mip + 1).unwrap_or(&h.images[0]);
            h.run(
                cmd,
                &self.estimate,
                prior,
                &h.fields[mip],
                u32::try_from(mip)?,
                false,
            )?;
        }
        h.run(cmd, &self.scene, &h.fields[0], &h.cut, 0, true)
    }

    fn write_phase(
        &self,
        h: &mut History,
        cmd: &Command,
        dest: &Texture,
        phase: f32,
    ) -> Result<()> {
        #[cfg(feature = "developer-tools")]
        {
            if let Some(kernels) = &self.amd {
                h.amd.as_mut().context("FidelityFX history")?.encode(
                    cmd,
                    kernels,
                    &h.images,
                    dest,
                    self.base.get(),
                    !self.generating.get(),
                )?;
            } else if let (Some(effect), Some(kernels)) = (&h.apple, &self.apple) {
                effect.encode(
                    cmd,
                    kernels,
                    h,
                    dest,
                    self.base.get(),
                    !self.generating.get(),
                )?;
            } else {
                h.run(cmd, &self.warp, &h.fields[0], dest, phase.to_bits(), false)?;
            }
            let mut reference = self.reference.borrow_mut();
            if let Some(root) = reference
                .as_ref()
                .filter(|root| root.join("capture").is_file())
            {
                if let Err(error) = h.capture(cmd, dest, root, phase) {
                    eprintln!("Home reference capture: {error:#}");
                }
                *reference = None;
            }
        }
        #[cfg(not(feature = "developer-tools"))]
        h.run(cmd, &self.warp, &h.fields[0], dest, phase.to_bits(), false)?;
        Ok(())
    }

    fn slots(
        &self,
        home: &HomePresentationHost,
        frame: PacedFrame,
        flush_us: u64,
        source: &Texture,
    ) -> Option<(u32, f64, f64)> {
        let plan = home.pacer.as_ref().and_then(|p| {
            let mut pacer = p.borrow_mut();
            pacer.retry_interpolation(self.base.get());
            frame.interpolation_slots(&mut pacer, self.base.get(), flush_us)
        });
        plan.filter(|_| {
            !home.picture_in_picture.get()
                && source.width().min(source.height())
                    >= if self.method == InterpolationMethod::Fsr3Estimated {
                        64
                    } else {
                        8
                    }
                && home
                    .last_view_resize_at
                    .get()
                    .is_none_or(|t| t.elapsed().as_millis() > 250)
        })
    }

    fn ensure_history(
        &self,
        home: &HomePresentationHost,
        source: &Texture,
        history: &mut Option<History>,
    ) -> Result<()> {
        if history.as_ref().is_some_and(|h| {
            h.images[0].width() == source.width() && h.images[0].height() == source.height()
        }) {
            return Ok(());
        }
        history.take();
        match History::new(&home.device, source, self.method()) {
            Ok(value) => *history = Some(value),
            Err(error) if self.per_game => {
                // The real frame can still be presented without motion textures.
                eprintln!("Home motion history unavailable, showing real frames: {error:#}");
                self.failed.set(true);
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub(super) fn schedule(
        &self,
        home: &HomePresentationHost,
        cmd: &mut Retained<Command>,
        drawable: &mut Retained<ProtocolObject<dyn CAMetalDrawable>>,
        frame: PacedFrame,
        flush_us: u64,
        source: &Texture,
    ) -> Result<Slot> {
        let mut history = self.history.borrow_mut();
        let slots = self.slots(home, frame, flush_us, source);
        // Check the last real target before discarding motion history.
        // A missed deadline and a pacing correction can coincide.
        let real_only = history
            .as_ref()
            .and_then(|h| h.previous_slot)
            .and_then(|(_, last)| frame.real_after_group(&home.pacer.as_ref()?.borrow(), last));
        let fallback = || real_only.map_or(Slot::Normal, Slot::RealAt);
        let Some((count, first, step)) = slots else {
            if let Some(h) = history.as_mut() {
                h.previous_slot = None;
            }
            return Ok(fallback());
        };
        self.ensure_history(home, source, &mut history)?;
        let Some(h) = history.as_mut() else {
            return Ok(fallback());
        };
        h.push(cmd, source)?;
        let previous = h.previous_slot.replace((first, real_only.unwrap_or(first)));
        if self.late.swap(false, Ordering::AcqRel) {
            return Ok(fallback());
        }
        let planned = count;
        let Some((count, first)) = previous.and_then(|slot| {
            PacedFrame::interpolation_group(self.base.get(), slot, first, step, planned)
        }) else {
            return Ok(fallback());
        };
        if count == 1 {
            // No space for a midpoint. The original target is occupied,
            // so the real frame must use the next free refresh.
            if let Some((_, last)) = &mut h.previous_slot {
                *last = first;
            }
            return Ok(Slot::RealAt(first));
        }
        // Let Core Animation recycle the last drawable before taking another.
        home.last_drawable.borrow_mut().take();
        let mut real_at = None;
        for index in 1..count {
            let target = first + f64::from(index - 1) * step;
            let dest = drawable.texture();
            if !dest.usage().contains(MTLTextureUsage::ShaderWrite)
                || CACurrentMediaTime() > target + 0.001
            {
                h.previous_slot = None;
                break;
            }
            if index == 1 && !h.fields.is_empty() {
                self.estimate_field(h, cmd)?;
            }
            let phase = f32::from(u16::try_from(index)?) / f32::from(u16::try_from(count)?);
            self.write_phase(h, cmd, &dest, phase)?;
            let metal: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&**drawable);
            self.track(
                home,
                metal,
                // The midpoint of a shortened group targets the second
                // tick. Reporting it as the first would teach a false miss.
                (index == 1 && count == planned).then_some(frame),
                phase,
                target,
                1.5 * step,
            );
            // Two presents in one command buffer can collapse into one
            // display callback. Use a command buffer per slot, in order.
            let next = home.queue.commandBuffer().context("Home continuation")?;
            self.track_gpu(cmd, phase);
            cmd.presentDrawable_atTime(metal, target);
            cmd.commit();
            *cmd = next;
            // Never hold an unsubmitted drawable while waiting for another.
            // All subsequent reads use private history, so the GPU can
            // return the guest surface even if the layer is out of space.
            let wait_start = CACurrentMediaTime();
            let Some(next_drawable) = home.layer.nextDrawable().filter(|d| {
                let texture = d.texture();
                texture.width() == source.width() && texture.height() == source.height()
            }) else {
                h.previous_slot = None;
                eprintln!("Home interpolation: no matching drawable for real frame");
                return Ok(Slot::Unavailable);
            };
            let wait = CACurrentMediaTime() - wait_start;
            if wait > step && trace_enabled("PORTWYN_PRESENTATION_TRACE") {
                eprintln!(
                    "Home interpolation acquisition: wait_ms={:.3}",
                    wait * 1000.0
                );
            }
            *drawable = next_drawable;
            real_at = Some(target + step);
        }
        if let Some(at) = real_at {
            if let Some((_, last)) = &mut h.previous_slot {
                *last = at;
            }
            self.track_gpu(cmd, 1.0);
            h.copy_real(cmd, &drawable.texture())?;
        }
        Ok(real_at.map_or_else(fallback, Slot::Timed))
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a real MetalFX device"]
fn scaled_history_preserves_real_pixels_across_reuse() -> Result<()> {
    use super::presentation_spatial::SpatialPresenter;
    use objc2_metal::{MTLCommandBufferStatus, MTLCreateSystemDefaultDevice, MTLRegion};
    use portwyn_xpc::{FrameDescription, PixelFormat};

    let device = MTLCreateSystemDefaultDevice().context("Metal device")?;
    let queue = device.newCommandQueue().context("Metal queue")?;
    let presenter = SpatialPresenter::new(&device, "metalfx")?;
    let texture = |w, h| {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                w,
                h,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Shared);
        device
            .newTextureWithDescriptor(&desc)
            .context("test texture")
    };
    let input = texture(320, 180)?;
    let normal = texture(640, 360)?;
    let restored = texture(640, 360)?;
    let mut history = History::new(&device, &normal, InterpolationMethod::Portwyn)?;
    let frame = FrameDescription {
        width: 320,
        height: 180,
        source_width: 320,
        source_height: 180,
        source_x: 0,
        source_y: 0,
        guest_size: None,
        pixel_format: PixelFormat::Bgra8Unorm,
    };
    let region = |t: &Texture| MTLRegion {
        origin: objc2_metal::MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width: t.width(),
            height: t.height(),
            depth: 1,
        },
    };
    for channel in [0, 1, 2] {
        let mut pixels = vec![0_u8; 320 * 180 * 4];
        for p in pixels.as_chunks_mut::<4>().0 {
            p[channel] = 255;
            p[3] = 255;
        }
        // SAFETY: Each transfer covers one complete shared BGRA texture.
        unsafe {
            input.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(&input),
                0,
                NonNull::from(pixels.as_slice()).cast(),
                320 * 4,
            );
        }
        let cmd = queue.commandBuffer().context("scale")?;
        let scaled = presenter.scale(&cmd, &input, &normal, &frame)?;
        history.push(&cmd, &scaled.texture)?;
        scaled.copy_to(&cmd, &normal)?;
        cmd.commit();
        let real = queue.commandBuffer().context("restore")?;
        history.copy_real(&real, &restored)?;
        real.commit();
        real.waitUntilCompleted();
        assert_eq!(cmd.status(), MTLCommandBufferStatus::Completed);
        assert_eq!(real.status(), MTLCommandBufferStatus::Completed);
        let read_pixels = |t: &Texture| {
            let mut bytes = vec![0_u8; 640 * 360 * 4];
            // SAFETY: Both writes completed before the CPU reads either image.
            unsafe {
                t.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                    NonNull::from(bytes.as_mut_slice()).cast(),
                    640 * 4,
                    region(t),
                    0,
                );
            }
            bytes
        };
        let expected = read_pixels(&normal);
        assert!(expected[channel] > 240);
        assert_eq!(
            expected
                .iter()
                .zip(read_pixels(&restored))
                .position(|(&a, b)| a != b),
            None
        );
    }
    Ok(())
}
