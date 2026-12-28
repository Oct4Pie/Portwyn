//! `MetalFX` midpoint with screen-space motion and a flat depth plane.
//! No camera or depth information is available from Home's color scanout.
use super::{Command, Device, History, Pipeline, Texture};
use anyhow::{Context, Result, ensure};
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandEncoder, MTLComputeCommandEncoder, MTLDevice, MTLPixelFormat,
    MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};

pub(super) struct Kernels {
    pub inputs: Pipeline,
    pub resolve: Pipeline,
}

pub(super) struct Midpoint {
    effect: Retained<AnyObject>,
    motion: Retained<Texture>,
    depth: Retained<Texture>,
    output: Retained<Texture>,
}

impl Midpoint {
    pub(super) fn check(device: &Device) -> Result<&'static AnyClass> {
        let class = AnyClass::get(c"MTLFXFrameInterpolatorDescriptor")
            .context("Frame interpolation requires MetalFX on macOS 26 or newer")?;
        // SAFETY: MTLFXFrameInterpolator.h declares +supportsDevice:.
        let supported: bool = unsafe { msg_send![class, supportsDevice:device] };
        ensure!(
            supported,
            "MetalFX frame interpolation is unavailable on this GPU"
        );
        Ok(class)
    }

    pub(super) fn new(device: &Device, color: &Texture) -> Result<Self> {
        let class = Self::check(device)?;
        let (w, h) = (color.width(), color.height());
        let bgra = MTLPixelFormat::BGRA8Unorm;
        let vector = MTLPixelFormat::RG16Float;
        let plane = MTLPixelFormat::R32Float;
        // SAFETY: MTLFXFrameInterpolator.h declares NSUInteger dimensions,
        // MTLPixelFormat descriptors and MTLTextureUsage accessors.
        let (effect, read, motion_usage, depth_usage, write) = unsafe {
            let desc: Retained<AnyObject> = msg_send![class, new];
            let _: () = msg_send![&*desc,setInputWidth:w];
            let _: () = msg_send![&*desc,setInputHeight:h];
            let _: () = msg_send![&*desc,setOutputWidth:w];
            let _: () = msg_send![&*desc,setOutputHeight:h];
            let _: () = msg_send![&*desc,setColorTextureFormat:bgra];
            let _: () = msg_send![&*desc,setOutputTextureFormat:bgra];
            let _: () = msg_send![&*desc,setMotionTextureFormat:vector];
            let _: () = msg_send![&*desc,setDepthTextureFormat:plane];
            let fx: Option<Retained<AnyObject>> =
                msg_send![&*desc,newFrameInterpolatorWithDevice:device];
            let fx = fx.context("MetalFX declined the color-only configuration")?;
            let read: MTLTextureUsage = msg_send![&*fx, colorTextureUsage];
            let motion: MTLTextureUsage = msg_send![&*fx, motionTextureUsage];
            let depth: MTLTextureUsage = msg_send![&*fx, depthTextureUsage];
            let write: MTLTextureUsage = msg_send![&*fx, outputTextureUsage];
            (fx, read, motion, depth, write)
        };
        ensure!(
            color.usage().contains(read),
            "Incompatible MetalFX color usage"
        );
        let texture = |format, usage| {
            // SAFETY: Dimensions and usage match this descriptor.
            let desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    format, w, h, false,
                )
            };
            desc.setStorageMode(MTLStorageMode::Private);
            desc.setUsage(usage);
            device
                .newTextureWithDescriptor(&desc)
                .context("MetalFX interpolation texture")
        };
        let motion = texture(vector, motion_usage | MTLTextureUsage::ShaderWrite)?;
        let depth = texture(plane, depth_usage | MTLTextureUsage::ShaderWrite)?;
        let output = texture(bgra, write | MTLTextureUsage::ShaderRead)?;
        let aspect = f32::from(u16::try_from(w)?) / f32::from(u16::try_from(h)?);
        // SAFETY: The plane uses normalized depth. Use fixed projection values
        // for this comparison. The actual game camera is unavailable.
        unsafe {
            let _: () = msg_send![&*effect,setMotionTexture:&*motion];
            let _: () = msg_send![&*effect,setDepthTexture:&*depth];
            let _: () = msg_send![&*effect,setOutputTexture:&*output];
            let _: () = msg_send![&*effect,setMotionVectorScaleX:1.0_f32];
            let _: () = msg_send![&*effect,setMotionVectorScaleY:1.0_f32];
            let _: () = msg_send![&*effect,setNearPlane:0.1_f32];
            let _: () = msg_send![&*effect,setFarPlane:1000.0_f32];
            let _: () = msg_send![&*effect,setFieldOfView:60.0_f32];
            let _: () = msg_send![&*effect,setAspectRatio:aspect];
        }
        eprintln!("Home MetalFX interpolation: {w}x{h}, estimated motion, flat depth");
        Ok(Self {
            effect,
            motion,
            depth,
            output,
        })
    }

    pub(super) fn encode(
        &self,
        cmd: &Command,
        kernels: &Kernels,
        history: &History,
        dest: &Texture,
        base: u16,
        reset: bool,
    ) -> Result<()> {
        let run = |pipeline: &Pipeline, textures: &[&Texture]| -> Result<()> {
            let encoder = cmd
                .computeCommandEncoder()
                .context("MetalFX motion encoder")?;
            encoder.setComputePipelineState(pipeline);
            for (index, texture) in textures.iter().enumerate() {
                // SAFETY: Texture indices match interpolation.metal on the same queue.
                unsafe { encoder.setTexture_atIndex(Some(texture), index) };
            }
            encoder.dispatchThreads_threadsPerThreadgroup(
                MTLSize {
                    width: dest.width(),
                    height: dest.height(),
                    depth: 1,
                },
                MTLSize {
                    width: 16,
                    height: 8,
                    depth: 1,
                },
            );
            encoder.endEncoding();
            Ok(())
        };
        run(
            &kernels.inputs,
            &[&history.fields[0], &self.motion, &self.depth],
        )?;
        // SAFETY: Two retained, consecutive BGRA textures and a command
        // buffer on the same device. The SDK expresses deltaTime in seconds.
        unsafe {
            let _: () = msg_send![&*self.effect,setPrevColorTexture:&*history.images[0]];
            let _: () = msg_send![&*self.effect,setColorTexture:&*history.images[1]];
            let _: () = msg_send![&*self.effect,setDeltaTime:1.0_f32/f32::from(base)];
            let _: () = msg_send![&*self.effect,setShouldResetHistory:reset];
            let _: () = msg_send![&*self.effect,encodeToCommandBuffer:cmd];
        }
        run(
            &kernels.resolve,
            &[&history.images[0], &self.output, &history.cut, dest],
        )
    }
}
