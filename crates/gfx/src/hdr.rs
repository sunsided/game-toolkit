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

/// Edge of the metering chain's first level, a power of two so each level halves exactly.
const METER_SIZE: u32 = 256;

/// Exposure and bloom of the HDR scene ([`crate::Graphics::tonemap`]), read each frame.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Tonemap {
    /// Scales the scene before the tonemap: above 1 brightens, below 1 darkens. With
    /// [`Self::auto_exposure`] it scales the metered exposure, as a camera's exposure
    /// compensation does.
    pub exposure: f32,
    /// Brightness (largest linear channel) from which the scene blooms.
    pub bloom_threshold: f32,
    /// Bloom fades in from `threshold - knee` to `threshold + knee`.
    pub bloom_knee: f32,
    /// How much of the blurred bright parts is added back; `0` turns bloom off.
    pub bloom_strength: f32,
    /// The curve that maps the scene's light onto the screen.
    pub curve: TonemapCurve,
    /// Exposure that follows the scene's brightness; `None` keeps it fixed at
    /// [`Self::exposure`].
    pub auto_exposure: Option<AutoExposure>,
}

crate::with_setters!(Tonemap {
    with_exposure(exposure): f32,
    with_bloom_threshold(bloom_threshold): f32,
    with_bloom_knee(bloom_knee): f32,
    with_bloom_strength(bloom_strength): f32,
    with_curve(curve): TonemapCurve,
    with_auto_exposure(auto_exposure): Some(AutoExposure),
});

/// An exposure that follows the scene ([`Tonemap::auto_exposure`]), as an eye or a camera
/// adapts: it meters the mean brightness of the scene (the geometric mean of its luminance,
/// so a few bright lights don't darken everything) and eases the exposure towards the one
/// that brings that mean to [`Self::key`]. Runs on the GPU, a few small passes a frame.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct AutoExposure {
    /// The brightness the scene's mean is brought to: 0.18 is a mid grey; higher for a
    /// brighter picture.
    pub key: f32,
    /// Least exposure the metering may choose, e.g. 1/16: a dark scene is lifted no more.
    pub min: f32,
    /// Most exposure the metering may choose, e.g. 16: a bright scene is dimmed no more.
    pub max: f32,
    /// How fast the exposure follows, per second: after `1 / speed` seconds it has gone about
    /// two thirds of the way. The first metered frame takes it at once.
    pub speed: f32,
}

crate::with_setters!(AutoExposure {
    with_key(key): f32,
    with_min(min): f32,
    with_max(max): f32,
    with_speed(speed): f32,
});

/// A mid grey, between 1/16 and 16 times, two thirds of the way in half a second.
impl Default for AutoExposure {
    fn default() -> Self {
        Self {
            key: 0.18,
            min: 1.0 / 16.0,
            max: 16.0,
            speed: 2.0,
        }
    }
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
            auto_exposure: None,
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
    /// 1 with [`Tonemap::auto_exposure`].
    metered: u32,
    /// log2 of [`AutoExposure::key`].
    target_ev: f32,
    /// How far the metered exposure moves this frame, 0 to 1.
    adapt: f32,
    /// log2 of [`AutoExposure::min`] and [`AutoExposure::max`].
    min_ev: f32,
    max_ev: f32,
    _pad: [u32; 2],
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
    /// Reads the scene into the metering chain's first level.
    meter: wgpu::BindGroup,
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
    metering: Metering,
    /// Width and height of the scene.
    size: [u32; 2],
}

/// The exposure that follows the scene: a chain that reduces the log-luminance of the scene to
/// its mean, and the exposure of the last frame and this one, a texel each. Never resized, so
/// the exposure carries over a resize.
struct Metering {
    meter: wgpu::RenderPipeline,
    mean: wgpu::RenderPipeline,
    adapt: wgpu::RenderPipeline,
    /// The chain's levels, from [`METER_SIZE`] down to one texel.
    levels: Vec<wgpu::TextureView>,
    /// `means[i]` reads level `i` (writes level `i + 1`).
    means: Vec<wgpu::BindGroup>,
    /// Reads the last level and the last frame's exposure.
    adapting: wgpu::BindGroup,
    /// The last frame's exposure, a copy of `current`.
    last: wgpu::TextureView,
    /// This frame's exposure, which the tonemap reads.
    current: wgpu::TextureView,
    /// When the exposure was last metered; `None` takes the next metered frame at once.
    metered_at: std::sync::Mutex<Option<web_time::Instant>>,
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
                texture(4),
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
        let one_texel = |label| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d::default(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: HDR_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let (last, current) = (one_texel("hdr.exposure.last"), one_texel("hdr.exposure"));
        let chain = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr.meter"),
            size: wgpu::Extent3d {
                width: METER_SIZE,
                height: METER_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: METER_SIZE.ilog2() + 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let levels: Vec<_> = (0..chain.mip_level_count())
            .map(|level| {
                chain.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let shared = (&layout, &sampler, &params);
        // Every pass but the tonemap binds the last exposure at 4: none of them draws into it.
        let means = levels
            .windows(2)
            .map(|w| bind_group(device, shared, &w[0], &last, &last))
            .collect();
        let last_level = levels.last().expect("at least one level");
        let metering = Metering {
            meter: pipeline("fs_meter", HDR_FORMAT, None, 1),
            mean: pipeline("fs_mean", HDR_FORMAT, None, 1),
            adapt: pipeline("fs_adapt", HDR_FORMAT, None, 1),
            adapting: bind_group(device, shared, last_level, &last, &last),
            means,
            levels,
            last,
            current,
            metered_at: std::sync::Mutex::new(None),
        };
        let views = Views::new(device, shared, &metering, sample_count, size);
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
            metering,
            size,
        }
    }

    /// Reallocate the targets for a new drawing size.
    pub fn resize(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        self.views = Views::new(
            device,
            (&self.layout, &self.sampler, &self.params),
            &self.metering,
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
                    texture_binding_view_dimension: None,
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
        let auto = settings.auto_exposure;
        let params = Params {
            exposure: settings.exposure,
            threshold: settings.bloom_threshold,
            knee: settings.bloom_knee.max(1e-4),
            strength: settings.bloom_strength.max(0.0),
            curve: match settings.curve {
                TonemapCurve::Aces => 0,
                TonemapCurve::Agx => 1,
            },
            metered: u32::from(auto.is_some()),
            target_ev: auto.map_or(0.0, |a| a.key.max(1e-4).log2()),
            adapt: self.metering.adapt(auto.map(|a| a.speed)),
            min_ev: auto.map_or(0.0, |a| a.min.max(1e-4).log2()),
            max_ev: auto.map_or(0.0, |a| a.max.max(a.min).max(1e-4).log2()),
            _pad: [0; 2],
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));

        let v = &self.views;
        let m = &self.metering;
        if auto.is_some() {
            let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
            let metering = || timer.writes("hdr.exposure");
            fullscreen(
                encoder,
                &m.meter,
                &v.meter,
                &m.levels[0],
                None,
                clear,
                metering(),
            );
            for (bg, level) in m.means.iter().zip(&m.levels[1..]) {
                fullscreen(encoder, &m.mean, bg, level, None, clear, metering());
            }
            fullscreen(
                encoder,
                &m.adapt,
                &m.adapting,
                &m.current,
                None,
                clear,
                metering(),
            );
        }
        // The two passes that read the scene itself.
        let read = |bloom| {
            let shared = (&self.layout, &self.sampler, &self.params);
            source.map(|source| bind_group(device, shared, source, bloom, &m.current))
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
        if auto.is_some() {
            encoder.copy_texture_to_texture(
                m.current.texture().as_image_copy(),
                m.last.texture().as_image_copy(),
                wgpu::Extent3d::default(),
            );
        }
    }
}

impl Metering {
    /// How far this frame's exposure moves towards the wanted one at `speed` (`None`: not
    /// metered): all the way on the first metered frame, else by the time since the last.
    fn adapt(&self, speed: Option<f32>) -> f32 {
        let mut metered_at = self
            .metered_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(speed) = speed else {
            *metered_at = None;
            return 1.0;
        };
        let now = web_time::Instant::now();
        let adapt = metered_at.map_or(1.0, |at| {
            let dt = now.duration_since(at).as_secs_f32();
            1.0 - (-speed.max(0.0) * dt).exp()
        });
        *metered_at = Some(now);
        adapt
    }
}

impl Views {
    fn new(
        device: &wgpu::Device,
        shared: (&wgpu::BindGroupLayout, &wgpu::Sampler, &wgpu::Buffer),
        metering: &Metering,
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
                    texture_binding_view_dimension: None,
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
            texture_binding_view_dimension: None,
        });
        let scene = scene_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut levels = Vec::new();
        let mut side = size;
        while levels.len() < LEVELS && (levels.is_empty() || side != [1, 1]) {
            side = [(side[0] / 2).max(1), (side[1] / 2).max(1)];
            levels.push(target("hdr.bloom", side, 1, sampled));
        }
        let last = &metering.last;
        let bind = |src, bloom| bind_group(device, shared, src, bloom, last);
        // Bindings 0 and 3 must differ where a pass writes level 0; the scene is never written
        // by the bloom passes.
        let prefilter = bind(&scene, &scene);
        let down = levels.windows(2).map(|w| bind(&w[0], &scene)).collect();
        let up = levels.windows(2).map(|w| bind(&w[1], &scene)).collect();
        let tonemap = bind_group(device, shared, &scene, &levels[0], &metering.current);
        let meter = bind(&scene, &scene);
        Self {
            msaa,
            scene,
            levels,
            prefilter,
            down,
            up,
            tonemap,
            meter,
            copy: std::sync::OnceLock::new(),
        }
    }
}

/// The bind group of a pass that reads `src`, `bloom` at binding 3 and `exposure` at 4.
fn bind_group(
    device: &wgpu::Device,
    (layout, sampler, params): (&wgpu::BindGroupLayout, &wgpu::Sampler, &wgpu::Buffer),
    src: &wgpu::TextureView,
    bloom: &wgpu::TextureView,
    exposure: &wgpu::TextureView,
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
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(exposure),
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
