//! Image-based lighting: surroundings ([`Environment`]) that light the scene from all around.
//!
//! An environment is turned into two cube maps once, whenever it changes: the irradiance cube,
//! the diffuse light arriving on a surface facing each direction, and the specular cube, the
//! light arriving from each direction blurred for a rougher surface level by level (the
//! split-sum approximation). `scene.wgsl` reads both through `scene_ambient` and
//! `scene_reflected`.

use std::collections::HashMap;

use anyhow::{Result, bail};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::lights::{Lights, SCENE_WGSL, linear};

/// A loaded environment image, from [`crate::Graphics::load_environment_bytes`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct EnvironmentId(u32);

/// Surroundings that light the scene ([`Lights::environment`]): an equirectangular image, or
/// the sky's gradient. They replace [`Lights::ambient`]: a surface facing a bright part of them
/// gets more light, and physically based materials mirror them, sharp or blurred by their
/// roughness. Changing the environment redraws its light in the next frame, which takes a few
/// milliseconds; changing [`Self::intensity`] costs nothing.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Environment {
    /// The image to light with; `None` for the gradient of [`Lights::sky`] (or
    /// [`crate::Sky::default`] without one), without the sun, which is the directional light already.
    pub image: Option<EnvironmentId>,
    /// Scales the light of the environment.
    pub intensity: f32,
}

impl Environment {
    /// Light from the sky's gradient.
    pub fn sky() -> Self {
        Self {
            image: None,
            intensity: 1.0,
        }
    }

    /// Light from a loaded image.
    pub fn image(image: EnvironmentId) -> Self {
        Self {
            image: Some(image),
            intensity: 1.0,
        }
    }

    /// This environment with its light scaled by `intensity`.
    #[must_use]
    pub fn with_intensity(self, intensity: f32) -> Self {
        Self { intensity, ..self }
    }
}

/// Light from the sky's gradient.
impl Default for Environment {
    fn default() -> Self {
        Self::sky()
    }
}

/// Format of every cube and of the loaded images: HDR, filterable everywhere.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Edge of the base cube's first level, the environment as it is; `IBL_BASE` in `ibl.wgsl`.
const BASE_SIZE: u32 = 256;
/// Edge of the specular cube's first level.
const SPECULAR_SIZE: u32 = 128;
/// Levels of the specular cube: roughness 0 to 1 in even steps.
pub(crate) const SPECULAR_LEVELS: u32 = 6;
/// Edge of the irradiance cube.
const IRRADIANCE_SIZE: u32 = 32;
/// Largest value a loaded image keeps: what a half float still holds, with room.
const BRIGHTEST: f32 = 60_000.0;
/// The scene bind group's bindings of the irradiance cube, the specular cube and their sampler.
const BINDINGS: [u32; 3] = [9, 10, 11];

/// What the cubes were drawn from.
#[derive(Copy, Clone, PartialEq, Debug)]
enum Source {
    /// The sky's gradient: zenith, horizon and ground, linear.
    Sky([[f32; 4]; 3]),
    Image(EnvironmentId),
}

/// The `IblPass` uniform of `ibl.wgsl`, field for field.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct PassUniform {
    size: [f32; 2],
    face: u32,
    roughness: f32,
    sky: [[f32; 4]; 3],
}

/// The fragment entry points of `ibl.wgsl`, in the order of [`Passes::pipelines`].
const ENTRY_POINTS: [&str; 5] = [
    "fs_equirect",
    "fs_sky",
    "fs_down",
    "fs_prefilter",
    "fs_irradiance",
];

/// Indices into [`Passes::pipelines`].
const EQUIRECT: usize = 0;
const SKY: usize = 1;
const DOWN: usize = 2;
const PREFILTER: usize = 3;
const IRRADIANCE: usize = 4;

/// What drawing the cubes takes, made for the first environment.
struct Passes {
    layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::RenderPipeline; 5],
    /// The environment as it is, with all its levels, for the filters to read.
    base: wgpu::Texture,
    /// Bound as the image when a pass reads none.
    blank: wgpu::TextureView,
    /// Linear and clamped, for the cubes.
    sampler: wgpu::Sampler,
    /// Linear, around the image's width, clamped at its poles.
    image_sampler: wgpu::Sampler,
}

/// The environment's cubes and the images loaded for it.
pub(crate) struct Ibl {
    irradiance: wgpu::TextureView,
    specular: wgpu::TextureView,
    irradiance_texture: wgpu::Texture,
    specular_texture: wgpu::Texture,
    sampler: wgpu::Sampler,
    images: HashMap<EnvironmentId, wgpu::TextureView>,
    next: u32,
    /// What the cubes hold now.
    built: Option<Source>,
    passes: Option<Passes>,
}

/// A cube map of `size` with `levels` levels that passes draw into and shaders read.
fn cube(device: &wgpu::Device, label: &str, size: u32, levels: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 6,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        // Six layers would infer D2Array; this texture is bound as a cube (see cube_view),
        // which downlevel devices refuse unless the binding view dimension says Cube.
        texture_binding_view_dimension: Some(wgpu::TextureViewDimension::Cube),
    })
}

/// `texture` seen as a cube, from level `first` on, `count` levels (all for `None`).
fn cube_view(texture: &wgpu::Texture, first: u32, count: Option<u32>) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        base_mip_level: first,
        mip_level_count: count,
        ..Default::default()
    })
}

/// One face of one level of `texture`, to draw into.
fn face_view(texture: &wgpu::Texture, level: u32, face: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        base_mip_level: level,
        mip_level_count: Some(1),
        base_array_layer: face,
        array_layer_count: Some(1),
        ..Default::default()
    })
}

/// A linear sampler with mipmaps, `u` wrapping as `around`.
fn linear_sampler(device: &wgpu::Device, label: &str, around: wgpu::AddressMode) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: around,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..Default::default()
    })
}

impl Ibl {
    /// Black cubes, for a scene without an environment.
    pub fn new(device: &wgpu::Device) -> Self {
        let irradiance_texture = cube(device, "ibl.irradiance", IRRADIANCE_SIZE, 1);
        let specular_texture = cube(device, "ibl.specular", SPECULAR_SIZE, SPECULAR_LEVELS);
        Self {
            irradiance: cube_view(&irradiance_texture, 0, None),
            specular: cube_view(&specular_texture, 0, None),
            irradiance_texture,
            specular_texture,
            sampler: linear_sampler(device, "ibl.sampler", wgpu::AddressMode::ClampToEdge),
            images: HashMap::new(),
            next: 0,
            built: None,
            passes: None,
        }
    }

    /// The scene bind group layout's entries for the cubes and their sampler, at [`BINDINGS`].
    pub fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 3] {
        let cube = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::Cube,
                multisampled: false,
            },
            count: None,
        };
        let [irradiance, specular, sampler] = BINDINGS;
        [
            cube(irradiance),
            cube(specular),
            wgpu::BindGroupLayoutEntry {
                binding: sampler,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ]
    }

    /// The scene bind group's entries for [`Self::layout_entries`]. The cubes never change,
    /// only what is drawn into them.
    pub fn bind_group_entries(&self) -> [wgpu::BindGroupEntry<'_>; 3] {
        let [irradiance, specular, sampler] = BINDINGS;
        [
            wgpu::BindGroupEntry {
                binding: irradiance,
                resource: wgpu::BindingResource::TextureView(&self.irradiance),
            },
            wgpu::BindGroupEntry {
                binding: specular,
                resource: wgpu::BindingResource::TextureView(&self.specular),
            },
            wgpu::BindGroupEntry {
                binding: sampler,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            },
        ]
    }

    /// Upload an equirectangular image (`.hdr` or any other format the toolkit decodes; one
    /// that is not floating point is taken as sRGB colours) to light scenes with.
    pub fn load(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        image: &image::DynamicImage,
        label: Option<&str>,
    ) -> Result<EnvironmentId> {
        let is_linear = matches!(
            image,
            image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_)
        );
        let pixels = image.to_rgb32f();
        let (width, height) = pixels.dimensions();
        let largest = device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width.max(height) > largest {
            bail!("an environment of {width}x{height} texels does not fit (at most {largest})");
        }
        let value = |c: f32| {
            let c = if is_linear {
                c
            } else {
                crate::graphics::srgb_to_linear(c) as f32
            };
            half::f16::from_f32(c.clamp(0.0, BRIGHTEST)).to_le_bytes()
        };
        let one = half::f16::ONE.to_le_bytes();
        let texels: Vec<u8> = pixels
            .pixels()
            .flat_map(|p| {
                let [r, g, b] = p.0.map(value);
                [r, g, b, one]
            })
            .flatten()
            .collect();
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &texels,
        );
        let id = EnvironmentId(self.next);
        self.next += 1;
        self.images.insert(
            id,
            texture.create_view(&wgpu::TextureViewDescriptor::default()),
        );
        Ok(id)
    }

    /// Draw the cubes again if `lights` has a new environment. Returns its brightness for the
    /// scene uniform: 0 without one.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, lights: &Lights) -> f32 {
        let Some(environment) = lights.environment else {
            return 0.0;
        };
        let source = match environment.image {
            Some(id) if self.images.contains_key(&id) => Source::Image(id),
            // Another `Graphics`'s image.
            Some(_) => return 0.0,
            None => {
                let sky = lights.sky.unwrap_or_default();
                Source::Sky([sky.zenith, sky.horizon, sky.ground].map(|c| linear(c, 1.0)))
            }
        };
        if self.built != Some(source) {
            self.draw(device, queue, source);
            self.built = Some(source);
        }
        environment.intensity.max(0.0)
    }

    /// Draw the base cube from `source`, then the specular and irradiance cubes from it.
    fn draw(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, source: Source) {
        let passes = self.passes.get_or_insert_with(|| Passes::new(device));
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("ibl") });
        let (first, image, sky) = match source {
            Source::Sky(sky) => (SKY, &passes.blank, sky),
            Source::Image(id) => (EQUIRECT, &self.images[&id], [[0.0; 4]; 3]),
        };
        let draw = |encoder: &mut wgpu::CommandEncoder,
                    pipeline: usize,
                    (target, level): (&wgpu::Texture, u32),
                    (cube, image): (&wgpu::TextureView, &wgpu::TextureView),
                    roughness: f32| {
            let size = (target.width() >> level).max(1) as f32;
            for face in 0..6 {
                passes.draw(
                    device,
                    encoder,
                    pipeline,
                    &face_view(target, level, face),
                    (cube, image),
                    PassUniform {
                        size: [size; 2],
                        face,
                        roughness,
                        sky,
                    },
                );
            }
        };
        // The irradiance cube stands in as the cube for the passes that read none: it is not
        // drawn into then.
        draw(
            &mut encoder,
            first,
            (&passes.base, 0),
            (&self.irradiance, image),
            0.0,
        );
        for level in 1..passes.base.mip_level_count() {
            let above = cube_view(&passes.base, level - 1, Some(1));
            draw(
                &mut encoder,
                DOWN,
                (&passes.base, level),
                (&above, &passes.blank),
                0.0,
            );
        }
        let base = cube_view(&passes.base, 0, None);
        for level in 0..SPECULAR_LEVELS {
            let roughness = level as f32 / (SPECULAR_LEVELS - 1) as f32;
            draw(
                &mut encoder,
                PREFILTER,
                (&self.specular_texture, level),
                (&base, &passes.blank),
                roughness,
            );
        }
        draw(
            &mut encoder,
            IRRADIANCE,
            (&self.irradiance_texture, 0),
            (&base, &passes.blank),
            0.0,
        );
        queue.submit([encoder.finish()]);
    }
}

impl Passes {
    fn new(device: &wgpu::Device) -> Self {
        let texture = |binding, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let sampler = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ibl.pass"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture(1, wgpu::TextureViewDimension::Cube),
                texture(2, wgpu::TextureViewDimension::D2),
                sampler(3),
                sampler(4),
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ibl"),
            source: wgpu::ShaderSource::Wgsl(
                [SCENE_WGSL, include_str!("ibl.wgsl")].concat().into(),
            ),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ibl"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipelines = ENTRY_POINTS.map(|entry_point| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry_point),
                    targets: &[Some(FORMAT.into())],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        let base = cube(device, "ibl.base", BASE_SIZE, BASE_SIZE.ilog2() + 1);
        let blank = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("ibl.blank"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            layout,
            pipelines,
            base,
            blank,
            // Clamped: GL's cube maps wrap at the edges of a face as the sampler says, where
            // other backends always go on into the next face.
            sampler: linear_sampler(device, "ibl.pass", wgpu::AddressMode::ClampToEdge),
            image_sampler: linear_sampler(device, "ibl.image", wgpu::AddressMode::Repeat),
        }
    }

    /// Record `pipeline` drawing `target` from `cube` and `image`.
    fn draw(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: usize,
        target: &wgpu::TextureView,
        (cube, image): (&wgpu::TextureView, &wgpu::TextureView),
        uniform: PassUniform,
    ) {
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("ibl.pass"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ibl.pass"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(cube),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(image),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ibl"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipelines[pipeline]);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_uniform_matches_ibl_wgsl() {
        // size, face, roughness: 16 bytes; three colours: 48.
        assert_eq!(size_of::<PassUniform>(), 64);
    }

    #[test]
    fn specular_levels_end_at_four_texels() {
        assert_eq!(SPECULAR_SIZE >> (SPECULAR_LEVELS - 1), 4);
    }
}
