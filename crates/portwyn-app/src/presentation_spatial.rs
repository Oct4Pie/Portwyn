//! Spatial scaling of the active scanout rectangle on Home's Metal queue.
use super::presentation_copy::encode_drawable_copy;
use anyhow::{Context, Result, ensure};
use objc2::{
    class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
};
use objc2_metal::{
    MTLCommandBuffer, MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage,
};
use portwyn_xpc::FrameDescription;

#[link(name = "MetalFX", kind = "framework")]
unsafe extern "C" {}

type Texture = ProtocolObject<dyn MTLTexture>;
type Size = (u32, u32);

/// Consume on the presentation queue before encoding another scale on this presenter.
pub(super) struct ScaledFrame {
    pub(super) texture: Retained<Texture>,
    full: FrameDescription,
}

impl ScaledFrame {
    pub(super) fn copy_to(
        &self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        dest: &Texture,
    ) -> Result<()> {
        encode_drawable_copy(None, cmd, &self.texture, dest, &self.full)
    }
}

#[cfg(feature = "developer-tools")]
#[path = "presentation_compute.rs"]
mod compute;
#[cfg(feature = "developer-tools")]
pub(super) use compute::pipeline;

pub(super) struct SpatialPresenter {
    pub(super) method: portwyn_app::telemetry::SpatialMethod,
    pub(super) per_game: bool,
    enabled: std::cell::Cell<bool>,
    failed: std::cell::Cell<bool>,
    #[cfg(feature = "developer-tools")]
    compute: Option<compute::Compute>,
    cache: std::cell::RefCell<Option<SpatialCopy>>,
}

impl SpatialPresenter {
    /// Share compiled kernels, never mutable scaler state between windows.
    pub(super) fn for_window(&self) -> Self {
        Self {
            method: self.method,
            per_game: self.per_game,
            enabled: self.enabled.clone(),
            failed: std::cell::Cell::new(false),
            #[cfg(feature = "developer-tools")]
            compute: self.compute.clone(),
            cache: std::cell::RefCell::new(None),
        }
    }

    pub(super) fn new(device: &ProtocolObject<dyn MTLDevice>, method: &str) -> Result<Self> {
        use portwyn_app::telemetry::SpatialMethod;
        let per_game = method == "per-game";
        #[cfg(not(feature = "developer-tools"))]
        let _ = device;
        #[cfg(feature = "developer-tools")]
        let compute = matches!(method, "fsr1" | "nis")
            .then(|| compute::Compute::load(device, method))
            .transpose()?;
        let method = match method {
            "per-game" | "metalfx" => SpatialMethod::MetalFx,
            #[cfg(feature = "developer-tools")]
            "fsr1" => SpatialMethod::Fsr1,
            #[cfg(feature = "developer-tools")]
            "nis" => SpatialMethod::Nis,
            _ => anyhow::bail!("Unknown Home spatial method"),
        };
        Ok(Self {
            method,
            per_game,
            enabled: std::cell::Cell::new(!per_game),
            failed: std::cell::Cell::new(false),
            #[cfg(feature = "developer-tools")]
            compute,
            cache: std::cell::RefCell::new(None),
        })
    }

    pub(super) fn select(&self, enabled: bool) {
        if self.enabled.replace(enabled) != enabled {
            self.failed.set(false);
            self.cache.borrow_mut().take();
            eprintln!(
                "Home upscaling selection: {:?}, enabled={enabled}",
                self.method
            );
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled.get() && !self.failed.get()
    }

    pub(super) fn disable(&self) {
        self.failed.set(true);
        self.cache.borrow_mut().take();
    }

    pub(super) fn encode(
        &self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        source: &Texture,
        dest: &Texture,
        frame: &FrameDescription,
    ) -> Result<()> {
        self.scale(cmd, source, dest, frame)?.copy_to(cmd, dest)
    }

    pub(super) fn scale(
        &self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        source: &Texture,
        dest: &Texture,
        frame: &FrameDescription,
    ) -> Result<ScaledFrame> {
        let size = (frame.source_width, frame.source_height);
        let target = (u32::try_from(dest.width())?, u32::try_from(dest.height())?);
        let mut cache = self.cache.borrow_mut();
        if cache.as_ref().is_none_or(|copy| !copy.fits(size, target)) {
            // Avoid holding two large scaler outputs during a size change.
            cache.take();
            *cache = Some(SpatialCopy::new(
                &cmd.device(),
                size,
                target,
                #[cfg(feature = "developer-tools")]
                self.compute.clone(),
            )?);
        }
        cache
            .as_mut()
            .context("Missing spatial scaler")?
            .scale(cmd, source, dest, frame)
    }
}

/// A window can move between displays without changing the source surface.
/// Avoid compiling a scaler for every intermediate size of a live drag.
pub(super) fn target_size(source: Size, backing: Size, resizing: bool) -> Size {
    let (w, h) = source;
    if resizing || w == 0 || h == 0 || backing.0 <= w || backing.1 <= h {
        return source;
    }
    // Use a single scale even when the window has fractional backing pixels.
    let (w, h) = (u64::from(w), u64::from(h));
    let (bw, bh) = (u64::from(backing.0), u64::from(backing.1));
    let (numerator, denominator) = if bw * h <= bh * w { (bw, w) } else { (bh, h) };
    let numerator = numerator.min(2 * denominator);
    let target = (
        u32::try_from(w * numerator / denominator),
        u32::try_from(h * numerator / denominator),
    );
    match target {
        (Ok(x), Ok(y)) if x > source.0 && y > source.1 => (x, y),
        _ => source,
    }
}

enum Scaler {
    MetalFx(Retained<AnyObject>),
    #[cfg(feature = "developer-tools")]
    Compute(compute::Compute, Option<Retained<Texture>>),
}

struct SpatialCopy {
    scaler: Scaler,
    input_size: Size,
    input_usage: MTLTextureUsage,
    staging: Option<Retained<Texture>>,
    output: Retained<Texture>,
}

impl SpatialCopy {
    fn new(
        device: &ProtocolObject<dyn MTLDevice>,
        size: Size,
        target: Size,
        #[cfg(feature = "developer-tools")] compute: Option<compute::Compute>,
    ) -> Result<Self> {
        ensure!(
            size.0 > 0 && size.1 > 0 && target.0 > size.0 && target.1 > size.1,
            "Spatial scaling needs a larger output in both dimensions"
        );
        let (w, h) = (size.0 as usize, size.1 as usize);
        let (out_w, out_h) = (target.0 as usize, target.1 as usize);
        #[cfg(feature = "developer-tools")]
        if let Some(filter) = compute {
            let usage = MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead;
            let scratch = filter
                .two_pass()
                .then(|| Self::texture(device, target, usage))
                .transpose()?;
            let method = if filter.two_pass() { "FSR 1" } else { "NIS" };
            eprintln!("Home {method}: {w}x{h} to {out_w}x{out_h}");
            return Ok(Self {
                scaler: Scaler::Compute(filter, scratch),
                input_size: size,
                input_usage: MTLTextureUsage::ShaderRead,
                staging: None,
                output: Self::texture(device, target, MTLTextureUsage::ShaderWrite)?,
            });
        }
        let format = MTLPixelFormat::BGRA8Unorm;
        // SAFETY: MTLFXSpatialScaler.h declares the class methods and NSUInteger
        // dimensions. Both textures use perceptual BGRA, the descriptor default.
        let (scaler, read, write) = unsafe {
            let class = class!(MTLFXSpatialScalerDescriptor);
            let supported: bool = msg_send![class, supportsDevice: device];
            ensure!(supported, "MetalFX Spatial is unavailable on this GPU");
            let desc: Retained<AnyObject> = msg_send![class, new];
            let _: () = msg_send![&*desc, setInputWidth: w];
            let _: () = msg_send![&*desc, setInputHeight: h];
            let _: () = msg_send![&*desc, setOutputWidth: out_w];
            let _: () = msg_send![&*desc, setOutputHeight: out_h];
            let _: () = msg_send![&*desc, setColorTextureFormat: format];
            let _: () = msg_send![&*desc, setOutputTextureFormat: format];
            let scaler: Option<Retained<AnyObject>> =
                msg_send![&*desc, newSpatialScalerWithDevice: device];
            let scaler = scaler.context("MetalFX could not create the spatial scaler")?;
            let read: MTLTextureUsage = msg_send![&*scaler, colorTextureUsage];
            let write: MTLTextureUsage = msg_send![&*scaler, outputTextureUsage];
            (scaler, read, write)
        };
        // MetalFX requires private output storage. The drawable may also
        // lack shader-write usage.
        let output = Self::texture(device, target, write)?;
        // SAFETY: Dimensions and output texture match the descriptor above.
        unsafe {
            let _: () = msg_send![&*scaler, setInputContentWidth: w];
            let _: () = msg_send![&*scaler, setInputContentHeight: h];
            let _: () = msg_send![&*scaler, setOutputTexture: &*output];
        }
        eprintln!("Home MetalFX Spatial: {w}x{h} to {out_w}x{out_h}");
        Ok(Self {
            scaler: Scaler::MetalFx(scaler),
            input_size: size,
            input_usage: read,
            staging: None,
            output,
        })
    }

    fn texture(
        device: &ProtocolObject<dyn MTLDevice>,
        size: Size,
        usage: MTLTextureUsage,
    ) -> Result<Retained<Texture>> {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                size.0 as usize,
                size.1 as usize,
                false,
            )
        };
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setUsage(usage);
        device
            .newTextureWithDescriptor(&desc)
            .context("Spatial texture allocation failed")
    }

    pub(super) fn fits(&self, size: Size, target: Size) -> bool {
        self.input_size == size
            && (self.output.width(), self.output.height()) == (target.0 as usize, target.1 as usize)
    }

    fn scale(
        &mut self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        source: &Texture,
        dest: &Texture,
        frame: &FrameDescription,
    ) -> Result<ScaledFrame> {
        ensure!(
            self.output.width() == dest.width() && self.output.height() == dest.height(),
            "Spatial drawable changed size"
        );
        let (width, height) = self.input_size;
        ensure!(
            (frame.source_width, frame.source_height) == self.input_size
                && frame.source_x as usize + width as usize <= source.width()
                && frame.source_y as usize + height as usize <= source.height(),
            "Spatial source rectangle changed"
        );
        // Home holds the IOSurface lease until this command buffer completes.
        // Read it directly when the full texture matches the scaler.
        let input = if source.width() == width as usize
            && source.height() == height as usize
            && source.usage().contains(self.input_usage)
        {
            source
        } else {
            if self.staging.is_none() {
                self.staging = Some(Self::texture(
                    &cmd.device(),
                    self.input_size,
                    self.input_usage,
                )?);
            }
            let staging = self.staging.as_deref().context("Missing spatial input")?;
            encode_drawable_copy(None, cmd, source, staging, frame)?;
            staging
        };
        match &self.scaler {
            // SAFETY: Only the Home queue encodes this scaler. Both textures
            // match the descriptor and are retained by the command buffer.
            Scaler::MetalFx(scaler) => unsafe {
                let _: () = msg_send![&**scaler, setColorTexture: input];
                let _: () = msg_send![&**scaler, encodeToCommandBuffer: cmd];
            },
            #[cfg(feature = "developer-tools")]
            Scaler::Compute(filter, scratch) => {
                filter.encode(cmd, input, &self.output, scratch.as_deref())?;
            }
        }
        let width = u32::try_from(dest.width())?;
        let height = u32::try_from(dest.height())?;
        let full = FrameDescription {
            source_x: 0,
            source_y: 0,
            source_width: width,
            source_height: height,
            width,
            height,
            guest_size: None,
            pixel_format: frame.pixel_format,
        };
        Ok(ScaledFrame {
            texture: self.output.clone(),
            full,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_metal::{
        MTLCommandBufferStatus, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLOrigin,
        MTLRegion, MTLSize,
    };
    use portwyn_xpc::{PixelFormat, PresentationSurface};
    use std::ptr::NonNull;

    #[test]
    fn follows_backing_pixels_without_stretching_or_rebuilding_during_a_drag() {
        let src = (1280, 720);
        assert_eq!(target_size(src, (1920, 1080), false), (1920, 1080));
        assert_eq!(target_size(src, (1920, 1200), false), (1920, 1080));
        assert_eq!(target_size(src, (2400, 1080), false), (1920, 1080));
        assert_eq!(target_size(src, (3840, 2160), false), (2560, 1440));
        assert_eq!(target_size(src, (2560, 1440), true), src);
        assert_eq!(target_size(src, (1280, 800), false), src);
        assert_eq!(target_size(src, (640, 360), false), src);
        assert_eq!(target_size((2560, 1440), (3840, 2160), false), (3840, 2160));
    }

    fn region(width: usize, height: usize) -> MTLRegion {
        MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width,
                height,
                depth: 1,
            },
        }
    }

    #[cfg(feature = "developer-tools")]
    #[test]
    #[ignore = "compares Home's GPU commands on a real device with pinned shader inputs"]
    fn spatial_gpu_cost() -> Result<()> {
        let device = MTLCreateSystemDefaultDevice().context("Metal device")?;
        let queue = device.newCommandQueue().context("Metal queue")?;
        // Exercise Home's larger IOSurface pool and source crop. This measures
        // GPU work only. A game also pays for rendering and display scheduling.
        let surface = PresentationSurface::new_bgra(2048, 1152).map_err(anyhow::Error::msg)?;
        let source = super::super::wrap_surface_texture(&device, &surface)?;
        let mut data = vec![0_u8; 2048 * 1152 * 4];
        for (index, pixel) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (index % 2048, index / 2048);
            let detail = if (x + y) % 41 < 2 { 255 } else { 0 };
            *pixel = [x.to_le_bytes()[0], y.to_le_bytes()[0], detail, 255];
        }
        // SAFETY: The buffer has 1152 complete rows of 2048 BGRA pixels.
        unsafe {
            source.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(2048, 1152),
                0,
                NonNull::from(data.as_slice()).cast(),
                8192,
            );
        }
        let dest = SpatialCopy::texture(&device, (1920, 1080), MTLTextureUsage::RenderTarget)?;
        // Interleave all sizes and the copy control so GPU clock changes
        // during a run don't disproportionately affect one resolution.
        let mut cases = Vec::new();
        for (width, height) in [(1920, 1080), (1472, 828), (1280, 720), (960, 540)] {
            let frame = FrameDescription {
                width: 2048,
                height: 1152,
                source_width: width,
                source_height: height,
                source_x: 0,
                source_y: 0,
                guest_size: None,
                pixel_format: PixelFormat::Bgra8Unorm,
            };
            if width == 1920 {
                cases.push(("off", frame, None, Vec::new()));
            } else {
                for name in ["metalfx", "fsr1", "nis"] {
                    let presenter = SpatialPresenter::new(&device, name)?;
                    cases.push((name, frame.clone(), Some(presenter), Vec::new()));
                }
            }
        }
        let count = cases.len();
        for round in 0..130 {
            for slot in 0..count {
                let (_, frame, presenter, times) = &mut cases[(round + slot) % count];
                let cmd = queue.commandBuffer().context("Metal command buffer")?;
                if let Some(presenter) = presenter {
                    presenter.encode(&cmd, &source, &dest, frame)?;
                } else {
                    encode_drawable_copy(None, &cmd, &source, &dest, frame)?;
                }
                cmd.commit();
                cmd.waitUntilCompleted();
                ensure!(
                    cmd.status() == MTLCommandBufferStatus::Completed,
                    "GPU command failed"
                );
                let elapsed = (cmd.GPUEndTime() - cmd.GPUStartTime()) * 1000.0;
                ensure!(elapsed.is_finite() && elapsed > 0.0, "Invalid GPU time");
                if round >= 30 {
                    times.push(elapsed);
                }
            }
        }
        for (method, frame, _, mut values) in cases {
            values.sort_by(f64::total_cmp);
            eprintln!(
                "spatial {method} {}x{} -> 1920x1080 GPU ms p50={:.4} p95={:.4}",
                frame.source_width, frame.source_height, values[49], values[94]
            );
        }
        Ok(())
    }

    #[cfg(feature = "developer-tools")]
    #[test]
    #[ignore = "requires a captured BGRA frame and the pinned comparison shaders"]
    fn spatial_compare_capture() -> Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("PORTWYN_SPATIAL_REFERENCE").context("Missing reference directory")?,
        );
        let device = MTLCreateSystemDefaultDevice().context("Metal device")?;
        let queue = device.newCommandQueue().context("Metal queue")?;
        let input = std::fs::read(root.join("input.bgra"))?;
        ensure!(
            input.len() == 1280 * 720 * 4,
            "Expected a 1280x720 BGRA image"
        );
        let surface = PresentationSurface::new_bgra(1280, 720).map_err(anyhow::Error::msg)?;
        let source = super::super::wrap_surface_texture(&device, &surface)?;
        // SAFETY: Input length matches the whole texture and stride.
        unsafe {
            source.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region(1280, 720),
                0,
                NonNull::from(input.as_slice()).cast(),
                1280 * 4,
            );
        }
        let frame = FrameDescription {
            width: 1280,
            height: 720,
            source_x: 0,
            source_y: 0,
            source_width: 1280,
            source_height: 720,
            guest_size: None,
            pixel_format: PixelFormat::Bgra8Unorm,
        };
        for method in ["metalfx", "fsr1", "nis"] {
            let presenter = SpatialPresenter::new(&device, method)?;
            for (width, height) in [(1664, 936), (1920, 1080), (2560, 1440)] {
                let display =
                    PresentationSurface::new_bgra(width, height).map_err(anyhow::Error::msg)?;
                let dest = super::super::wrap_surface_texture(&device, &display)?;
                let cmd = queue.commandBuffer().context("Metal command buffer")?;
                presenter.encode(&cmd, &source, &dest, &frame)?;
                cmd.commit();
                cmd.waitUntilCompleted();
                ensure!(
                    cmd.status() == MTLCommandBufferStatus::Completed,
                    "GPU command failed"
                );
                let (w, h) = (width as usize, height as usize);
                let mut bytes = vec![0_u8; w * h * 4];
                // SAFETY: The GPU has finished, and bytes covers the complete display.
                unsafe {
                    dest.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                        NonNull::from(bytes.as_mut_slice()).cast(),
                        w * 4,
                        region(w, h),
                        0,
                    );
                }
                ensure!(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0),
                    "Black output"
                );
                std::fs::write(root.join(format!("{method}-{width}x{height}.bgra")), bytes)?;
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a real MetalFX device"]
    fn a_failed_effect_stays_off_until_a_new_selection() -> Result<()> {
        let device = MTLCreateSystemDefaultDevice().context("Metal device")?;
        let selected = SpatialPresenter::new(&device, "per-game")?;
        assert!(!selected.enabled());
        selected.select(true);
        assert!(selected.enabled());
        selected.disable();
        selected.select(true);
        assert!(!selected.enabled(), "don't retry every frame");
        selected.select(false);
        selected.select(true);
        assert!(selected.enabled(), "retry for a new selection");
        Ok(())
    }

    #[test]
    #[ignore = "requires a real MetalFX device"]
    fn spatial_copy_tracks_crop_and_output_size() -> Result<()> {
        let device = MTLCreateSystemDefaultDevice().context("Metal device")?;
        let queue = device.newCommandQueue().context("Metal queue")?;
        let method =
            std::env::var("PORTWYN_HOME_PRESENTATION").unwrap_or_else(|_| "metalfx".to_owned());
        let presenter = SpatialPresenter::new(&device, &method)?;
        assert_eq!(presenter.enabled(), method != "per-game");
        for out in [(416, 234), (480, 270), (537, 303), (640, 360)] {
            let mut copy = SpatialCopy::new(
                &device,
                (320, 180),
                out,
                #[cfg(feature = "developer-tools")]
                presenter.compute.clone(),
            )?;
            assert!(copy.fits((320, 180), out));
            assert!(!copy.fits((320, 180), (out.0 + 1, out.1)));
            assert!(!copy.fits((321, 180), out));
            let (ow, oh) = (out.0 as usize, out.1 as usize);
            // Pop Out shares the finished frame with the helper via IOSurface.
            let display =
                PresentationSurface::new_bgra(out.0, out.1).map_err(anyhow::Error::msg)?;
            let dest = super::super::wrap_surface_texture(&device, &display)?;
            for (pad, channel) in [(0, 2), (32, 1), (0, 0)] {
                let (w, h) = (320 + pad, 180 + pad);
                let surface = PresentationSurface::new_bgra(w, h).map_err(anyhow::Error::msg)?;
                let src = super::super::wrap_surface_texture(&device, &surface)?;
                let stride = w as usize * 4;
                let mut pixels = vec![0_u8; stride * h as usize];
                for row in pixels.chunks_exact_mut(stride).skip(pad as usize) {
                    for (x, pixel) in row
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .skip(pad as usize)
                        .enumerate()
                    {
                        pixel[(channel + usize::from(x >= 160)) % 3] = 255;
                        pixel[3] = 255;
                    }
                }
                // SAFETY: The pixel buffer covers the complete BGRA texture.
                unsafe {
                    src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                        region(w as usize, h as usize),
                        0,
                        NonNull::from(pixels.as_slice()).cast(),
                        stride,
                    );
                }
                let frame = FrameDescription {
                    width: w,
                    height: h,
                    source_width: 320,
                    source_height: 180,
                    source_x: pad,
                    source_y: pad,
                    guest_size: None,
                    pixel_format: PixelFormat::Bgra8Unorm,
                };
                let cmd = queue.commandBuffer().context("test command buffer")?;
                copy.scale(&cmd, &src, &dest, &frame)?
                    .copy_to(&cmd, &dest)?;
                if pad == 0 && channel == 2 && src.usage().contains(copy.input_usage) {
                    assert!(copy.staging.is_none());
                }
                cmd.commit();
                cmd.waitUntilCompleted();
                assert_eq!(cmd.status(), MTLCommandBufferStatus::Completed);
                let mut data = vec![0_u8; ow * oh * 4];
                // SAFETY: The GPU has finished writing, and data covers every row.
                unsafe {
                    dest.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                        NonNull::from(data.as_mut_slice()).cast(),
                        ow * 4,
                        region(ow, oh),
                        0,
                    );
                }
                // Check both sides of the scaled edge and the partial tiles.
                for (x, y) in [
                    (0, 0),
                    (8, 8),
                    (ow / 2 - 5, oh / 2),
                    (ow / 2 + 5, oh / 2),
                    (ow - 1, oh - 1),
                ] {
                    let start = 4 * (y * ow + x);
                    let channel = (channel + usize::from(x >= ow / 2)) % 3;
                    let rgb = &data[start..start + 3];
                    assert!(rgb[channel] >= 245, "{out:?} pad={pad} at {x},{y}: {rgb:?}");
                    assert!(rgb[(channel + 1) % 3] <= 10 && rgb[(channel + 2) % 3] <= 10);
                }
            }
        }
        Ok(())
    }
}
