//! Driver comparison using the pinned `FidelityFX` 3 shaders.
use super::{Command, Device, Pipeline, Texture};
use anyhow::{Context, Result, ensure};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSRange;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandEncoder,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLDevice, MTLPixelFormat as Format,
    MTLResourceOptions, MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerState, MTLSize,
    MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use std::ptr::NonNull;

type Image = Retained<Texture>;
type Buffer = ProtocolObject<dyn MTLBuffer>;

pub(super) struct Kernels {
    motion_pyramid: Pipeline,
    color_pyramid: Pipeline,
    disocclusion: Pipeline,
    game_field: Pipeline,
    inpaint: Pipeline,
    flow_field: Pipeline,
    interpolate: Pipeline,
    dilate: Pipeline,
    reconstruct: Pipeline,
    setup: Pipeline,
    luma_pyramid: Pipeline,
    search: Pipeline,
    divergence: Pipeline,
    filter: Pipeline,
    histogram: Pipeline,
    luma: Pipeline,
    scale: Pipeline,
    inputs: Pipeline,
    clear: Pipeline,
    resolve: Pipeline,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

impl Kernels {
    pub(super) fn load(device: &Device, local: impl Fn(&str) -> Result<Pipeline>) -> Result<Self> {
        let root = portwyn_host_tools::env::developer_var("PORTWYN_FIDELITYFX_SHADERS")
            .context("Set PORTWYN_FIDELITYFX_SHADERS for the FSR 3 comparison")?;
        let root = std::path::Path::new(&root);
        let load = |path: &str, hash: &str| {
            super::super::presentation_spatial::pipeline(device, &root.join(path), hash)
        };
        let desc = MTLSamplerDescriptor::new();
        desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
        desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
        Ok(Self {
            motion_pyramid: load(
                "build/ffx_frameinterpolation_compute_game_vector_field_inpainting_pyramid_pass.metal",
                "041d743efd6e7c485d544efdf9dfe6b6e84c76f352bd7a6ea806c7df7a668fc3",
            )?,
            color_pyramid: load(
                "build/ffx_frameinterpolation_compute_inpainting_pyramid_pass.metal",
                "12ab405ed36d053ca13092b0b17f529b928042313c9080e340e5d57a3492848d",
            )?,
            disocclusion: load(
                "msl31/ffx_frameinterpolation_disocclusion_mask_pass.metal",
                "a0b4b303bff4e502e32fdafb31d0be8f32ebeade05581fac5913afadbdc1b270",
            )?,
            game_field: load(
                "msl31/ffx_frameinterpolation_game_motion_vector_field_pass.metal",
                "ea287ae007217a10bf54c5d04f413058dc3259e9d4fb3b718c6183ba900dea7a",
            )?,
            inpaint: load(
                "msl31/ffx_frameinterpolation_inpainting_pass.metal",
                "f5cc1bfb105722e96b5f2c1a39e0606de2a2d324859418351018aa9dfe0b6c8d",
            )?,
            flow_field: load(
                "msl31/ffx_frameinterpolation_optical_flow_vector_field_pass.metal",
                "682712dc8b1fd624c3bea082ff35938d47ba2d340d816b817206a56527019edc",
            )?,
            interpolate: load(
                "msl31/ffx_frameinterpolation_pass.metal",
                "9abd65d56178ce276abe68a354c1cdd701d6f27320fd652da6806bfbe027ed78",
            )?,
            dilate: load(
                "msl31/ffx_frameinterpolation_reconstruct_and_dilate_pass.metal",
                "fdb230b866586a606f65ca80bdcb861b5486769e0cf77a9e63254f9664b7119b",
            )?,
            reconstruct: load(
                "msl31/ffx_frameinterpolation_reconstruct_previous_depth_pass.metal",
                "af95c9a8812e2f0f6f7b68567e01ffa6bbb5dcee5232f038e2a8cba040717646",
            )?,
            setup: load(
                "msl31/ffx_frameinterpolation_setup_pass.metal",
                "4d7fcd313022c3a55656e8dbf5249e841a184f36d18be53c79e6b1e12cd7dc6c",
            )?,
            luma_pyramid: load(
                "msl31/ffx_opticalflow_compute_luminance_pyramid_pass.metal",
                "585f1d5826c4b881ca9050f57785463ef93d60e19937a2d0783e7cf9596abc85",
            )?,
            search: load(
                "msl31/ffx_opticalflow_compute_optical_flow_advanced_pass_v5.metal",
                "87c81c2a29f634b595c9d2b67443eab36180130b367ffbf75f17307e828dea54",
            )?,
            divergence: load(
                "msl31/ffx_opticalflow_compute_scd_divergence_pass.metal",
                "950d74d03e3a86c5c18ed29bc0e2768ec38118c743f2f0530fe785564f534140",
            )?,
            filter: load(
                "msl31/ffx_opticalflow_filter_optical_flow_pass_v5.metal",
                "9878e2ac23c7d0c1a492ecfdaef83901e12ec2e7a16c086e9788d933ee2b5c8f",
            )?,
            histogram: load(
                "msl31/ffx_opticalflow_generate_scd_histogram_pass.metal",
                "2e7d898efb9cc73fce1cf22491e5d31bafb03085ca5dc4ef9cb94351854946e7",
            )?,
            luma: load(
                "msl31/ffx_opticalflow_prepare_luma_pass.metal",
                "625296c06b30f4fb315ef4281e339c854e2fc445584135910fee540e91e97c20",
            )?,
            scale: load(
                "msl31/ffx_opticalflow_scale_optical_flow_advanced_pass_v5.metal",
                "0e5410be376f021eb5262087b89f02186355ea8aa49f97a6cd448f0b9928e2d9",
            )?,
            inputs: local("estimatedGameInputs")?,
            clear: local("clearSceneHistory")?,
            resolve: local("resolveFidelityFX")?,
            sampler: device
                .newSamplerStateWithDescriptor(&desc)
                .context("FidelityFX sampler")?,
        })
    }
}

pub(super) struct Midpoint {
    luma: [Vec<Image>; 2],
    vectors: Vec<Image>,
    filtered: Vec<Image>,
    histogram: Image,
    previous_histogram: Image,
    scratch: Image,
    scene: Image,
    depth: Image,
    motion: Image,
    near_previous: Image,
    near_mid: Image,
    dilated_depth: Image,
    dilated_motion: Image,
    game: [Image; 2],
    flow: [Image; 2],
    distortion: Image,
    disocclusion: Image,
    holes: Image,
    pyramid: Image,
    levels: Vec<Image>,
    output: Image,
    counters: Retained<Buffer>,
    frame: u32,
}

fn grid(width: usize, height: usize) -> MTLSize {
    MTLSize {
        width,
        height,
        depth: 1,
    }
}
fn tiles(w: usize, h: usize, n: usize) -> MTLSize {
    grid(w.div_ceil(n), h.div_ceil(n))
}

impl Midpoint {
    pub(super) fn new(device: &Device, source: &Texture) -> Result<Self> {
        let (w, h) = (source.width(), source.height());
        ensure!(w.min(h) >= 64, "FidelityFX needs seven luma levels");
        let allocate = |w, h, format, levels| {
            // SAFETY: Nonzero sizes with at most the full mip chain.
            let desc = unsafe {
                let d =
                    MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                        format, w, h, false,
                    );
                d.setMipmapLevelCount(levels);
                d
            };
            desc.setStorageMode(MTLStorageMode::Private);
            let mut usage = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
            if format == Format::R32Uint {
                usage |= MTLTextureUsage::ShaderAtomic;
            }
            desc.setUsage(usage);
            device
                .newTextureWithDescriptor(&desc)
                .context("FidelityFX private texture")
        };
        let full = |format| allocate(w, h, format, 1);
        let luma = || {
            (0..7)
                .map(|i| allocate(w >> i, h >> i, Format::R8Uint, 1))
                .collect::<Result<Vec<_>>>()
        };
        let flow = |i| {
            allocate(
                w.div_ceil(8_usize << i),
                h.div_ceil(8_usize << i),
                Format::RG16Sint,
                1,
            )
        };
        let field = || allocate(w.div_ceil(8), h.div_ceil(8), Format::R32Uint, 1);
        let count = w.max(h).ilog2().min(12) as usize;
        let pyramid = allocate(w / 2, h / 2, Format::RGBA16Float, count)?;
        let mut levels = Vec::with_capacity(12);
        for i in 0..12 {
            // FidelityFX binds all twelve UAVs, even when the size
            // needs fewer. Give unused levels separate, valid storage.
            levels.push(if i < count {
                // SAFETY: One level and one slice of the same texture type.
                unsafe {
                    pyramid.newTextureViewWithPixelFormat_textureType_levels_slices(
                        Format::RGBA16Float,
                        MTLTextureType::Type2D,
                        NSRange::new(i, 1),
                        NSRange::new(0, 1),
                    )
                }
                .context("FidelityFX pyramid view")?
            } else {
                allocate(1, 1, Format::RGBA16Float, 1)?
            });
        }
        Ok(Self {
            luma: [luma()?, luma()?],
            vectors: (0..7).map(flow).collect::<Result<_>>()?,
            filtered: (0..7).map(flow).collect::<Result<_>>()?,
            histogram: allocate(256 * 9, 1, Format::R32Uint, 1)?,
            previous_histogram: allocate(256 * 9, 1, Format::R32Float, 1)?,
            scratch: allocate(3, 1, Format::R32Uint, 1)?,
            scene: allocate(3, 1, Format::R32Uint, 1)?,
            depth: full(Format::R32Float)?,
            motion: full(Format::RG16Float)?,
            near_previous: full(Format::R32Uint)?,
            near_mid: full(Format::R32Uint)?,
            dilated_depth: full(Format::R32Float)?,
            dilated_motion: full(Format::RG16Float)?,
            game: [full(Format::R32Uint)?, full(Format::R32Uint)?],
            flow: [field()?, field()?],
            distortion: allocate(1, 1, Format::RG8Unorm, 1)?,
            disocclusion: full(Format::RG8Unorm)?,
            holes: full(Format::R8Unorm)?,
            output: full(Format::RGBA16Float)?,
            pyramid,
            levels,
            counters: device
                .newBufferWithLength_options(32, MTLResourceOptions::StorageModePrivate)
                .context("FidelityFX counters")?,
            frame: 0,
        })
    }
}

enum Argument<'a> {
    Bytes(&'a [u32]),
    Counters,
}

struct Passes<'a> {
    cmd: &'a Command,
    kernels: &'a Kernels,
    counters: &'a Buffer,
}

impl Passes<'_> {
    fn run(
        &self,
        pipeline: &Pipeline,
        groups: MTLSize,
        threads: MTLSize,
        textures: &[&Texture],
        args: &[Argument<'_>],
    ) -> Result<()> {
        ensure!(
            threads.width * threads.height * threads.depth
                <= pipeline.maxTotalThreadsPerThreadgroup(),
            "FidelityFX threadgroup too large"
        );
        let encoder = self
            .cmd
            .computeCommandEncoder()
            .context("FidelityFX compute encoder")?;
        encoder.setComputePipelineState(pipeline);
        // SAFETY: The shader hashes pin the buffer and texture indices.
        // Argument bytes are copied immediately, private resources are
        // retained until completion. Each encoder ends before dependent reads.
        unsafe {
            for (i, tex) in textures.iter().enumerate() {
                encoder.setTexture_atIndex(Some(*tex), i);
            }
            for (i, arg) in args.iter().enumerate() {
                match arg {
                    Argument::Bytes(data) => encoder.setBytes_length_atIndex(
                        NonNull::from(*data).cast(),
                        size_of_val(*data),
                        i,
                    ),
                    Argument::Counters => {
                        encoder.setBuffer_offset_atIndex(Some(self.counters), 0, i);
                    }
                }
            }
            encoder.setSamplerState_atIndex(Some(&self.kernels.sampler), 0);
        }
        encoder.dispatchThreadgroups_threadsPerThreadgroup(groups, threads);
        encoder.endEncoding();
        Ok(())
    }
}

use Argument::{Bytes, Counters};

impl Midpoint {
    fn optical_flow(&self, p: &Passes<'_>, images: &[Image; 2], reset: bool) -> Result<()> {
        let k = p.kernels;
        let (w, h) = (self.depth.width(), self.depth.height());
        let hist: [&Texture; 4] = [
            &self.histogram,
            &self.previous_histogram,
            &self.scratch,
            &self.scene,
        ];
        if reset {
            p.run(&k.clear, grid(9, 1), grid(256, 1), &hist, &[])?;
        }
        let mut constants = [
            u32::try_from(w)?,
            u32::try_from(h)?,
            0,
            7,
            self.frame,
            0,
            0,
            1.0f32.to_bits(),
        ];
        let groups = tiles(w, h, 64);
        let blocks = u32::try_from(groups.width * groups.height)?;
        let spd = [4, blocks, 0, 0, blocks, 0, 0, 0];
        // A new sequence needs the preceding color as well. On successive
        // frames the previous pyramid and histogram are already resident.
        for (i, image) in images.iter().enumerate().skip(usize::from(!reset)) {
            let levels = &self.luma[i];
            p.run(
                &k.luma,
                tiles(w, h, 32),
                grid(16, 16),
                &[image, &levels[0]],
                &[Bytes(&constants)],
            )?;
            let textures: [&Texture; 7] = std::array::from_fn(|j| &*levels[j]);
            p.run(
                &k.luma_pyramid,
                groups,
                grid(256, 1),
                &textures,
                &[Bytes(&spd)],
            )?;
            p.run(
                &k.histogram,
                MTLSize {
                    width: (w / 12).div_ceil(32),
                    height: 16,
                    depth: 9,
                },
                grid(32, 8),
                &[&levels[0], &self.histogram],
                &[Bytes(&constants)],
            )?;
            p.run(&k.divergence, grid(9, 3), grid(256, 1), &hist, &[])?;
            if i == 0 {
                constants[4] = 1;
            }
        }
        for level in (0..7).rev() {
            constants[2] = u32::try_from(level)?;
            let cur = &self.luma[1][level];
            let prev = &self.luma[0][level];
            let field = &self.vectors[level];
            let filtered = &self.filtered[level];
            let args = [Bytes(&constants)];
            p.run(
                &k.search,
                tiles(cur.width(), cur.height(), 16),
                grid(64, 1),
                &[&self.scene, field, cur, prev],
                &args,
            )?;
            p.run(
                &k.filter,
                grid(field.width().div_ceil(16), field.height().div_ceil(4)),
                grid(16, 4),
                &[field, filtered],
                &[],
            )?;
            if level > 0 {
                let next = &self.vectors[level - 1];
                p.run(
                    &k.scale,
                    tiles(next.width(), next.height(), 4),
                    MTLSize {
                        width: 4,
                        height: 4,
                        depth: 4,
                    },
                    &[&self.scene, next, filtered, cur, prev],
                    &args,
                )?;
            }
        }
        Ok(())
    }

    // cbFI's std140 layout, pinned together with the SPIR-V translation.
    fn constants(&self, base: u16, reset: bool) -> Result<[u32; 48]> {
        let (w, h) = (
            u32::try_from(self.depth.width())?,
            u32::try_from(self.depth.height())?,
        );
        let [x, y] = [u16::try_from(w)?, u16::try_from(h)?].map(|n| 1.0 / f32::from(n));
        let tan = (std::f32::consts::PI / 6.0).tan();
        let depth_scale = 1000.0f32 / (0.1 - 1000.0);
        let mut data = [0; 48];
        for i in [0, 2, 8, 24, 30] {
            data[i..i + 2].copy_from_slice(&[w, h]);
        }
        data[4..8].copy_from_slice(&[x, y, 0.1, 1000.0].map(f32::to_bits));
        data[11] = u32::from(reset);
        data[12..17].copy_from_slice(
            &[
                -depth_scale,
                depth_scale * 0.1,
                tan * y / x,
                tan,
                1000.0 / f32::from(base),
            ]
            .map(f32::to_bits),
        );
        data[18..23].copy_from_slice(&[1, 1, x.to_bits(), y.to_bits(), 8]);
        data[27] = 1;
        data[37] = 1f32.to_bits();
        data[38] = (tan * y / x).to_bits();
        data[42..44].copy_from_slice(&[x.to_bits(), y.to_bits()]);
        Ok(data)
    }

    fn prepare(&self, p: &Passes<'_>, images: &[Image; 2], constants: &[u32; 48]) -> Result<()> {
        let k = p.kernels;
        let [prev, cur] = images;
        let args = [Bytes(constants)];
        let groups = tiles(cur.width(), cur.height(), 8);
        let threads = grid(8, 8);
        let [gx, gy] = &self.game;
        let [fx, fy] = &self.flow;
        let flow = &self.filtered[0];
        p.run(
            &k.inputs,
            groups,
            threads,
            &[
                flow,
                &self.depth,
                &self.motion,
                &self.near_previous,
                &self.near_mid,
                gx,
                gy,
                fx,
                fy,
                &self.distortion,
            ],
            &[],
        )?;
        p.run(
            &k.dilate,
            groups,
            threads,
            &[
                &self.depth,
                &self.motion,
                &self.dilated_depth,
                &self.dilated_motion,
                &self.near_previous,
            ],
            &args,
        )?;
        p.run(
            &k.setup,
            groups,
            threads,
            &[&self.scene, &self.disocclusion],
            &[Counters, Bytes(constants)],
        )?;
        p.run(
            &k.reconstruct,
            groups,
            threads,
            &[
                &self.distortion,
                &self.dilated_motion,
                &self.dilated_depth,
                &self.near_mid,
            ],
            &args,
        )?;
        p.run(
            &k.game_field,
            groups,
            threads,
            &[
                &self.distortion,
                &self.dilated_depth,
                &self.dilated_motion,
                prev,
                cur,
                gx,
                gy,
            ],
            &args,
        )?;

        Ok(())
    }
    fn downsample(
        &self,
        p: &Passes<'_>,
        constants: &[u32; 48],
        pipeline: &Pipeline,
        left: &Texture,
        right: &Texture,
    ) -> Result<()> {
        let groups = tiles(self.depth.width(), self.depth.height(), 64);
        let spd = [
            u32::try_from(self.pyramid.mipmapLevelCount())?,
            u32::try_from(groups.width * groups.height)?,
            0,
            0,
        ];
        let inputs: [&Texture; 14] = std::array::from_fn(|i| match i {
            0 => left,
            1 => right,
            _ => &self.levels[i - 2],
        });
        p.run(
            pipeline,
            groups,
            grid(256, 1),
            &inputs,
            &[Bytes(&spd), Bytes(constants), Counters],
        )
    }
    pub(super) fn encode(
        &mut self,
        cmd: &Command,
        k: &Kernels,
        images: &[Image; 2],
        target: &Texture,
        base: u16,
        reset: bool,
    ) -> Result<()> {
        let (w, h) = (target.width(), target.height());
        let prev = &images[0];
        let cur = &images[1];
        let groups = tiles(w, h, 8);
        let threads = grid(8, 8);
        if reset {
            self.frame = 0;
            let blit = cmd.blitCommandEncoder().context("FidelityFX reset")?;
            blit.fillBuffer_range_value(&self.counters, NSRange::new(0, 32), 0);
            blit.endEncoding();
        }
        self.luma.swap(0, 1);
        let p = Passes {
            cmd,
            kernels: k,
            counters: &self.counters,
        };
        self.optical_flow(&p, images, reset)?;
        let constants = self.constants(base, reset)?;
        let args = [Bytes(&constants)];
        let [gx, gy] = &self.game;
        let [fx, fy] = &self.flow;
        let flow = &self.filtered[0];
        self.prepare(&p, images, &constants)?;
        self.downsample(&p, &constants, &k.motion_pyramid, gx, gy)?;
        p.run(
            &k.flow_field,
            tiles(flow.width(), flow.height(), 8),
            threads,
            &[flow, prev, cur, fx, fy],
            &args,
        )?;
        p.run(
            &k.disocclusion,
            groups,
            threads,
            &[
                &self.near_mid,
                gx,
                gy,
                &self.pyramid,
                &self.distortion,
                &self.near_previous,
                &self.dilated_depth,
                &self.disocclusion,
            ],
            &args,
        )?;
        p.run(
            &k.interpolate,
            groups,
            threads,
            &[
                cur,
                gx,
                gy,
                &self.pyramid,
                fx,
                fy,
                &self.disocclusion,
                prev,
                &self.output,
                &self.holes,
            ],
            &[Bytes(&constants), Counters],
        )?;
        self.downsample(&p, &constants, &k.color_pyramid, &self.output, &self.holes)?;
        p.run(
            &k.inpaint,
            groups,
            threads,
            &[
                &self.output,
                &self.holes,
                &self.pyramid,
                cur,
                cur,
                &self.scene,
            ],
            &args,
        )?;
        p.run(
            &k.resolve,
            groups,
            threads,
            &[&self.output, &self.scene, prev, target],
            &[],
        )?;
        self.frame = self.frame.saturating_add(if reset { 2 } else { 1 });
        Ok(())
    }
}
