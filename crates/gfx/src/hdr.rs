//! The HDR scene target of the 3D path (`GraphicsConfig::hdr`): meshes and scene passes draw
//! into a floating-point target, whose bright parts bloom before a tonemap (ACES or AgX) writes
//! the picture into the painter's target, under the 2D layers.

use bytemuck::{Pod, Zeroable};

use crate::target::Targets;
use crate::timing::PassTimer;

/// Format of the HDR scene target: what [`crate::CustomPass::format`] reports for scene
/// passes while HDR is on.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Most levels of the bloom chain; each is half the size of the one before.
const LEVELS: usize = 6;

/// Exposure and bloom of the HDR scene ([`crate::Graphics::tonemap`]), read each frame.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Tonemap {
    /// Scales the scene before the tonemap: above 1 brightens, below 1 darkens.
    pub exposure: f32,
    /// Brightness (largest linear channel) from which the scene blooms.
    pub bloom_threshold: f32,
    /// Bloom fades in from `threshold - knee` to `threshold + knee`.
    pub bloom_knee: f32,
    /// How much of the blurred bright parts is added back; `0` turns bloom off.
    pub bloom_strength: f32,
    /// The curve that maps the scene's light onto the screen.
    pub curve: TonemapCurve,
}

/// How [`Tonemap`] rolls off highlights.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum TonemapCurve {
    /// Narkowicz's fit of the ACES filmic curve: punchy contrast, but bright saturated
    /// colours clip to their pure hue (a hot red lamp stays flat red).
    #[default]
    Aces,
    /// Troy Sobotka's AgX (Benjamin Wrensch's polynomial fit): softer contrast, and very
    /// bright colours desaturate towards white like film, so highlights keep their shape.
    Agx,
}

impl Default for Tonemap {
    fn default() -> Self {
        Self {
            exposure: 1.0,
            bloom_threshold: 1.1,
            bloom_knee: 0.5,
            bloom_strength: 0.18,
            curve: TonemapCurve::Aces,
        }
    }
}

/// `HdrParams` of `hdr.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Params {
    exposure: f32,
    threshold: f32,
    knee: f32,
    strength: f32,
    /// 0 ACES, 1 AgX.
    curve: u32,
    _pad: [u32; 3],
}

/// Why the adapter can't run the HDR target with `sample_count` samples, if it can't.
pub(crate) fn unsupported(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    sample_count: u32,
) -> Option<String> {
    let enough = |f: wgpu::TextureFormatFeatures| {
        let usages = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let mut flags = wgpu::TextureFormatFeatureFlags::FILTERABLE
            | wgpu::TextureFormatFeatureFlags::BLENDABLE;
        if sample_count > 1 {
            flags |= wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE;
        }
        f.allowed_usages.contains(usages)
            && f.flags.contains(flags)
            && f.flags.sample_count_supported(sample_count)
    };
    if !enough(adapter.get_texture_format_features(HDR_FORMAT)) {
        return Some(format!(
            "the adapter can't render, filter and blend {HDR_FORMAT:?} with {sample_count}x MSAA"
        ));
    }
    // Without this feature the device validates against the formats' guaranteed features.
    let specific = wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    if !device.features().contains(specific)
        && !enough(HDR_FORMAT.guaranteed_format_features(device.features()))
    {
        return Some(format!(
            "{HDR_FORMAT:?} with {sample_count}x MSAA needs the device feature {specific:?}"
        ));
    }
    None
}

/// The views of one HDR target size.
struct Views {
    /// Multisampled scene target, resolving into `scene`; `None` without MSAA.
    msaa: Option<wgpu::TextureView>,
    /// The resolved scene, sampled by the scene effects, bloom and the tonemap; tests upload
    /// into it.
    scene: wgpu::TextureView,
    /// Bloom levels, from half the scene's size down.
    levels: Vec<wgpu::TextureView>,
    prefilter: wgpu::BindGroup,
    /// `down[i]` reads level `i` (writes level `i + 1`).
    down: Vec<wgpu::BindGroup>,
    /// `up[i]` reads level `i + 1` (adds onto level `i`).
    up: Vec<wgpu::BindGroup>,
    tonemap: wgpu::BindGroup,
    /// Without MSAA, where `scene` is what the passes draw into: the copy of it that a custom
    /// pass reads, made when the first one asks.
    copy: std::sync::OnceLock<wgpu::TextureView>,
}

/// The HDR scene target, its bloom chain and the tonemap pass.
pub(crate) struct Hdr {
    sample_count: u32,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    prefilter: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    tonemap: wgpu::RenderPipeline,
    views: Views,
    /// Width and height of the scene.
    size: [u32; 2],
}

impl Hdr {
    /// An HDR target of `size` pixels that tonemaps into `out_format` targets with
    /// `sample_count` samples (the painter's).
    pub fn new(
        device: &wgpu::Device,
        out_format: wgpu::TextureFormat,
        sample_count: u32,
        size: [u32; 2],
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hdr.wgsl"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(include_str!("blit.wgsl"), include_str!("hdr.wgsl")).into(),
            ),
        });
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hdr.bgl"),
            entries: &[
                texture(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(3),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hdr.layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str, format, blend, samples| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: crate::target::multisample(samples),
                multiview_mask: None,
                cache: None,
            })
        };
        let add = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::REPLACE,
        };
        let prefilter = pipeline("fs_prefilter", HDR_FORMAT, None, 1);
        let down = pipeline("fs_down", HDR_FORMAT, None, 1);
        let up = pipeline("fs_up", HDR_FORMAT, Some(add), 1);
        let tonemap = pipeline("fs_tonemap", out_format, None, sample_count);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("hdr.sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hdr.params"),
            size: size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let views = Views::new(device, &layout, &sampler, &params, sample_count, size);
        Self {
            sample_count,
            layout,
            sampler,
            params,
            prefilter,
            down,
            up,
            tonemap,
            views,
            size,
        }
    }

    /// Reallocate the targets for a new drawing size.
    pub fn resize(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        self.views = Views::new(
            device,
            &self.layout,
            &self.sampler,
            &self.params,
            self.sample_count,
            size,
        );
        self.size = size;
    }

    /// The scene targets, sharing the painter's `depth`. Passes onto them do not resolve the
    /// samples: [`Self::resolve_samples`] does that once, when the scene is complete, as every
    /// resolve reads the whole multisampled target.
    pub fn targets<'a>(&'a self, depth: Option<&'a wgpu::TextureView>) -> Targets<'a> {
        match &self.views.msaa {
            Some(msaa) => Targets {
                color: msaa,
                resolve: None,
                depth,
            },
            None => Targets {
                color: &self.views.scene,
                resolve: None,
                depth,
            },
        }
    }

    /// The resolved scene texture, for the GPU tests to fill.
    #[cfg(all(test, feature = "indexed", not(target_arch = "wasm32")))]
    pub fn scene_texture(&self) -> &wgpu::Texture {
        self.views.scene.texture()
    }

    /// The resolved scene, as the scene effects read it.
    pub fn scene_view(&self) -> &wgpu::TextureView {
        &self.views.scene
    }

    /// Width and height of the scene.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// The scene as drawn so far, in a texture that a pass onto [`Self::targets`] can read:
    /// the samples resolved into the scene texture with MSAA (they stay, for the passes that
    /// follow), else a copy of the scene texture.
    pub fn scene_so_far(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        timer: &PassTimer,
    ) -> wgpu::TextureView {
        if let Some(msaa) = &self.views.msaa {
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hdr.resolve"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: msaa,
                    depth_slice: None,
                    resolve_target: Some(&self.views.scene),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: timer.writes("hdr.resolve"),
                ..Default::default()
            }));
            return self.views.scene.clone();
        }
        let scene = self.views.scene.texture();
        let copy = self.views.copy.get_or_init(|| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("hdr.scene.copy"),
                    size: scene.size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: HDR_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        });
        encoder.copy_texture_to_texture(
            scene.as_image_copy(),
            copy.texture().as_image_copy(),
            scene.size(),
        );
        copy.clone()
    }

    /// Resolve the samples of the complete scene into the texture the scene effects, bloom and
    /// the tonemap read. Nothing without MSAA. The samples are not kept: the next frame clears
    /// them.
    pub fn resolve_samples(&self, encoder: &mut wgpu::CommandEncoder, timer: &PassTimer) {
        let Some(msaa) = &self.views.msaa else {
            return;
        };
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hdr.resolve"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: msaa,
                depth_slice: None,
                resolve_target: Some(&self.views.scene),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Discard,
                },
            })],
            timestamp_writes: timer.writes("hdr.resolve"),
            ..Default::default()
        }));
    }

    /// Bloom the scene and tonemap it into `out` (cleared first). Once per frame: the
    /// settings go through `queue.write_buffer`. `source` is the scene to read instead of the
    /// resolved one, of the same size: what the scene effects made of it.
    pub fn resolve(
        &self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        out: &Targets<'_>,
        settings: &Tonemap,
        source: Option<&wgpu::TextureView>,
        timer: &PassTimer,
    ) {
        let params = Params {
            exposure: settings.exposure,
            threshold: settings.bloom_threshold,
            knee: settings.bloom_knee.max(1e-4),
            strength: settings.bloom_strength.max(0.0),
            curve: match settings.curve {
                TonemapCurve::Aces => 0,
                TonemapCurve::Agx => 1,
            },
            _pad: [0; 3],
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));

        let v = &self.views;
        // The two passes that read the scene itself.
        let read = |bloom| {
            let shared = (&self.layout, &self.sampler, &self.params);
            source.map(|source| bind_group(device, shared, source, bloom))
        };
        let (prefilter, tonemap) = match source {
            Some(source) => (read(source), read(&v.levels[0])),
            None => (None, None),
        };
        let prefilter = prefilter.as_ref().unwrap_or(&v.prefilter);
        let tonemap = tonemap.as_ref().unwrap_or(&v.tonemap);
        if params.strength > 0.0 {
            let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
            let bloom = || timer.writes("hdr.bloom");
            let first = &v.levels[0];
            fullscreen(
                encoder,
                &self.prefilter,
                prefilter,
                first,
                None,
                clear,
                bloom(),
            );
            for (i, bg) in v.down.iter().enumerate() {
                let level = &v.levels[i + 1];
                fullscreen(encoder, &self.down, bg, level, None, clear, bloom());
            }
            for (i, bg) in v.up.iter().enumerate().rev() {
                let load = wgpu::LoadOp::Load;
                fullscreen(encoder, &self.up, bg, &v.levels[i], None, load, bloom());
            }
        }
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        fullscreen(
            encoder,
            &self.tonemap,
            tonemap,
            out.color,
            out.resolve,
            clear,
            timer.writes("hdr.tonemap"),
        );
    }
}

impl Views {
    fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        params: &wgpu::Buffer,
        sample_count: u32,
        size: [u32; 2],
    ) -> Self {
        let target = |label, size: [u32; 2], samples, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0].max(1),
                        height: size[1].max(1),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format: HDR_FORMAT,
                    usage,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let sampled = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let msaa = (sample_count > 1).then(|| {
            target(
                "hdr.msaa",
                size,
                sample_count,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            )
        });
        // COPY_DST lets tests upload a known scene; COPY_SRC is for `Hdr::scene_so_far`.
        let scene_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr.scene"),
            size: wgpu::Extent3d {
                width: size[0].max(1),
                height: size[1].max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: sampled | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let scene = scene_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut levels = Vec::new();
        let mut side = size;
        while levels.len() < LEVELS && (levels.is_empty() || side != [1, 1]) {
            side = [(side[0] / 2).max(1), (side[1] / 2).max(1)];
            levels.push(target("hdr.bloom", side, 1, sampled));
        }
        let bind = |src, bloom| bind_group(device, (layout, sampler, params), src, bloom);
        // Bindings 0 and 3 must differ where a pass writes level 0; the scene is never written
        // by the bloom passes.
        let prefilter = bind(&scene, &scene);
        let down = levels.windows(2).map(|w| bind(&w[0], &scene)).collect();
        let up = levels.windows(2).map(|w| bind(&w[1], &scene)).collect();
        let tonemap = bind(&scene, &levels[0]);
        Self {
            msaa,
            scene,
            levels,
            prefilter,
            down,
            up,
            tonemap,
            copy: std::sync::OnceLock::new(),
        }
    }
}

/// The bind group of a pass that reads `src`, and `bloom` at binding 3.
fn bind_group(
    device: &wgpu::Device,
    (layout, sampler, params): (&wgpu::BindGroupLayout, &wgpu::Sampler, &wgpu::Buffer),
    src: &wgpu::TextureView,
    bloom: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("hdr.bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(src),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: params.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(bloom),
            },
        ],
    })
}

/// Draw the fullscreen triangle with `pipeline` and `bind_group` into `view`.
fn fullscreen(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    bind_group: &wgpu::BindGroup,
    view: &wgpu::TextureView,
    resolve: Option<&wgpu::TextureView>,
    load: wgpu::LoadOp<wgpu::Color>,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("hdr.pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: resolve,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes,
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[]);
    pass.draw(0..3, 0..1);
}
