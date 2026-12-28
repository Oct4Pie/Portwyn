//! Comparison kernels for Home. Only developer builds load external, pinned
//! shader sources. Both implementations use the normal presentation queue.
use super::Texture;
use anyhow::{Context, Result, ensure};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandEncoder, MTLComputeCommandEncoder, MTLComputePipelineState,
    MTLDevice, MTLLibrary, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSamplerDescriptor,
    MTLSamplerMinMagFilter, MTLSamplerState, MTLSize, MTLTexture, MTLTextureDescriptor,
};
use sha2::{Digest, Sha256};
use std::{path::Path, ptr::NonNull};

type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
type Device = ProtocolObject<dyn MTLDevice>;

#[derive(Clone)]
enum Filter {
    Fsr1 {
        easu: Pipeline,
        rcas: Pipeline,
    },
    Nis {
        scaler: Pipeline,
        weights: [Retained<Texture>; 2],
    },
}

#[derive(Clone)]
pub(super) struct Compute {
    filter: Filter,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

fn pinned(path: &Path, expected: &str) -> Result<String> {
    let text = std::fs::read_to_string(path).with_context(|| path.display().to_string())?;
    ensure!(
        format!("{:x}", Sha256::digest(text.as_bytes())) == expected,
        "Unexpected spatial shader input {}",
        path.display()
    );
    Ok(text)
}

pub(in super::super) fn pipeline(device: &Device, path: &Path, hash: &str) -> Result<Pipeline> {
    let source = pinned(path, hash)?;
    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(&source), None)
        .with_context(|| format!("Compiling {}", path.display()))?;
    let function = library
        .newFunctionWithName(&NSString::from_str("main0"))
        .context("Missing compute entry point")?;
    device
        .newComputePipelineStateWithFunction_error(&function)
        .with_context(|| format!("Creating pipeline for {}", path.display()))
}

fn coefficients(device: &Device, header: &str, table: &str) -> Result<Retained<Texture>> {
    let values = header
        .split_once(table)
        .and_then(|(_, tail)| tail.split_once("};"))
        .context("Missing NIS coefficients")?
        .0;
    let bits = values
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(str::parse::<u16>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(bits.len() == 64 * 8, "Unexpected NIS coefficient count");
    // SAFETY: Two RGBA half-float texels per phase, 64 phases.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA16Float,
            2,
            64,
            false,
        )
    };
    let texture = device
        .newTextureWithDescriptor(&desc)
        .context("NIS coefficient texture")?;
    // SAFETY: The checked table fills the entire region at 16 bytes per row.
    unsafe {
        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            MTLRegion {
                origin: MTLOrigin { x: 0, y: 0, z: 0 },
                size: grid(2, 64),
            },
            0,
            NonNull::from(bits.as_slice()).cast(),
            16,
        );
    }
    Ok(texture)
}

fn grid(width: usize, height: usize) -> MTLSize {
    MTLSize {
        width,
        height,
        depth: 1,
    }
}

impl Compute {
    pub(super) fn load(device: &Device, method: &str) -> Result<Self> {
        let root = portwyn_host_tools::env::developer_var("PORTWYN_SPATIAL_SHADERS")
            .context("Set PORTWYN_SPATIAL_SHADERS to the pinned Metal sources")?;
        let root = Path::new(&root);
        let filter = match method {
            "fsr1" => Filter::Fsr1 {
                easu: pipeline(
                    device,
                    &root.join("easu.metal"),
                    "1766d6841b4c688160e0b080862fa47fec2c0e06d3fcff510977dbeeaf8ff8c3",
                )?,
                rcas: pipeline(
                    device,
                    &root.join("rcas.metal"),
                    "f39491b2962a79cae07f33ecd054e1246a73cd2a1d3fea08cc1c31cf16dd5b67",
                )?,
            },
            "nis" => {
                let header = pinned(
                    &root.join("nis/NIS_Config.h"),
                    "f33c5dd82bb63f3c1cc7cefd86690053de0bd3fe0e730463a5e63e90e7778754",
                )?;
                Filter::Nis {
                    scaler: pipeline(
                        device,
                        &root.join("nis.metal"),
                        "24e049152a103f20f5595e9a8d4f2394ebca357076749e18634d4317af43b584",
                    )?,
                    weights: [
                        coefficients(device, &header, "coef_scale_fp16[")?,
                        coefficients(device, &header, "coef_usm_fp16[")?,
                    ],
                }
            }
            _ => anyhow::bail!("Unknown spatial filter {method}"),
        };
        let desc = MTLSamplerDescriptor::new();
        desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
        desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
        let sampler = device
            .newSamplerStateWithDescriptor(&desc)
            .context("Spatial sampler")?;
        Ok(Self { filter, sampler })
    }

    pub(super) fn two_pass(&self) -> bool {
        matches!(self.filter, Filter::Fsr1 { .. })
    }

    pub(super) fn encode(
        &self,
        cmd: &ProtocolObject<dyn MTLCommandBuffer>,
        source: &Texture,
        target: &Texture,
        scratch: Option<&Texture>,
    ) -> Result<()> {
        let w = target.width();
        let h = target.height();
        let run = |state: &Pipeline,
                   textures: &[&Texture],
                   constants: Option<&[u32; 28]>,
                   groups: MTLSize,
                   threads: MTLSize|
         -> Result<()> {
            ensure!(
                threads.width * threads.height <= state.maxTotalThreadsPerThreadgroup(),
                "Spatial kernel exceeds device threadgroup size"
            );
            let encoder = cmd.computeCommandEncoder().context("Spatial encoder")?;
            encoder.setComputePipelineState(state);
            // SAFETY: Shader digests pin the argument indices, texture types,
            // thread layout and constant buffer size. Metal copies the constants.
            unsafe {
                for (index, texture) in textures.iter().enumerate() {
                    encoder.setTexture_atIndex(Some(texture), index);
                }
                encoder.setSamplerState_atIndex(Some(&self.sampler), 0);
                if let Some(data) = constants {
                    encoder.setBytes_length_atIndex(
                        NonNull::from(data).cast(),
                        size_of_val(data),
                        0,
                    );
                }
            }
            encoder.dispatchThreadgroups_threadsPerThreadgroup(groups, threads);
            encoder.endEncoding();
            Ok(())
        };
        match &self.filter {
            Filter::Fsr1 { easu, rcas } => {
                let intermediate = scratch.context("Missing FSR 1 intermediate")?;
                let groups = grid(w.div_ceil(8), h.div_ceil(8));
                run(easu, &[source, intermediate], None, groups, grid(8, 8))?;
                run(rcas, &[intermediate, target], None, groups, grid(8, 8))
            }
            Filter::Nis { scaler, weights } => {
                let data = nis_parameters(source, target)?;
                run(
                    scaler,
                    &[&weights[0], &weights[1], source, target],
                    Some(&data),
                    grid(w.div_ceil(32), h.div_ceil(24)),
                    grid(256, 1),
                )
            }
        }
    }
}

fn nis_parameters(input: &Texture, output: &Texture) -> Result<[u32; 28]> {
    let dimensions = [
        u16::try_from(input.width())?,
        u16::try_from(input.height())?,
        u16::try_from(output.width())?,
        u16::try_from(output.height())?,
    ];
    let [x, y, w, h] = dimensions.map(f32::from);
    // SDR, neutral slider (0.5). NIS 1.0.3 compares viewport coordinates
    // with >, so pass the last valid index for partial threadgroups.
    let values = [
        2254.0 / 1024.0,
        0.0625,
        2.0,
        0.125,
        1.0,
        1.0 / 255.0,
        0.45,
        1.0 / 0.45,
        0.4,
        1.2,
        0.14,
        0.36,
        x / w,
        y / h,
        1.0 / w,
        1.0 / h,
        1.0 / x,
        1.0 / y,
    ];
    let mut result = [0; 28];
    result[..18].copy_from_slice(&values.map(f32::to_bits));
    let indices = dimensions.map(|value| u32::from(value) - 1);
    result[20..22].copy_from_slice(&indices[..2]);
    result[24..26].copy_from_slice(&indices[2..]);
    Ok(result)
}
