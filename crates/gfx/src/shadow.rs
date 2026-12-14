//! Shadow maps of the scene lights: a depth map with a layer for each area of the directional
//! light, and depth cubes for up to [`MAX_POINT_SHADOWS`] point lights. Meshes are drawn into
//! them with a depth-only pipeline before the scene; `scene.wgsl` compares against them.

use wgpu::util::DeviceExt;

use crate::camera::CameraUniform;
use crate::casters::ShadowArea;
use crate::clusters::Clusters;
use crate::lights::{CUBE_SHADOW_SIZE, DIR_SHADOW_SIZE, MAX_POINT_SHADOWS, ShadowViews};
use crate::transform::identity;

/// Format of every shadow map.
pub(crate) const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// One render pass into a shadow map: its depth view and the camera it renders with.
pub(crate) struct ShadowPass {
    pub view: wgpu::TextureView,
    buffer: wgpu::Buffer,
    pub camera: wgpu::BindGroup,
}

/// Fewest layers of the directional map. wgpu's OpenGL backend takes a texture with one layer
/// for a plain 2D one (and one with six for a cube), which cannot be bound as an array.
const MIN_LAYERS: u32 = 2;

/// A depth texture with `layers` layers of `size` pixels; 1 x 1 while unused.
fn depth_texture(device: &wgpu::Device, size: u32, layers: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shadow.map"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SHADOW_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// The shadow maps and the scene bind group that reads them.
pub(crate) struct ShadowMaps {
    /// A layer per area.
    directional: wgpu::Texture,
    /// This frame's areas, one for each of the first passes.
    areas: Vec<ShadowArea>,
    cubes: [wgpu::Texture; MAX_POINT_SHADOWS],
    sampler: wgpu::Sampler,
    /// Passes of this frame: the directional areas first, then six per cube.
    passes: Vec<ShadowPass>,
    /// What the passes were last built for: number of areas, number of cubes.
    shape: (usize, usize),
}

impl ShadowMaps {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            directional: depth_texture(device, 1, MIN_LAYERS),
            areas: Vec::new(),
            cubes: std::array::from_fn(|_| depth_texture(device, 1, 6)),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("shadow.sampler"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                compare: Some(wgpu::CompareFunction::LessEqual),
                ..Default::default()
            }),
            passes: Vec::new(),
            shape: (0, 0),
        }
    }

    /// The scene bind group layout entries for the maps, from binding 1 on.
    pub fn layout_entries() -> [wgpu::BindGroupLayoutEntry; MAX_POINT_SHADOWS + 2] {
        let depth = |binding, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let cube = wgpu::TextureViewDimension::Cube;
        [
            depth(1, wgpu::TextureViewDimension::D2Array),
            depth(2, cube),
            depth(3, cube),
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
        ]
    }

    /// The scene bind group: `scene` at binding 0, the maps after it, then the `clusters`.
    pub fn bind_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        scene: &wgpu::Buffer,
        clusters: &Clusters,
    ) -> wgpu::BindGroup {
        let dir = self.directional.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let cube = |t: &wgpu::Texture| {
            t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::Cube),
                ..Default::default()
            })
        };
        let [c0, c1] = [cube(&self.cubes[0]), cube(&self.cubes[1])];
        let [lights, lists] = clusters.texture_views();
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene.bg"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scene.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&dir),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&c0),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&c1),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&lights),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&lists),
                },
            ],
        })
    }

    /// Make room for this frame's `views` and upload their cameras. Returns `true` when the
    /// maps were reallocated, so the scene bind group must be rebuilt.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        camera_bgl: &wgpu::BindGroupLayout,
        views: &ShadowViews,
    ) -> bool {
        let shape = (views.directional.len(), views.cubes.len());
        self.areas.clone_from(&views.directional);
        let mut reallocated = false;
        if shape != self.shape {
            // Grow on demand; a map once allocated stays at full size.
            let layers = (shape.0 as u32).max(MIN_LAYERS);
            let is_unused = self.directional.width() == 1;
            if shape.0 > 0 && (is_unused || self.directional.depth_or_array_layers() < layers) {
                self.directional = depth_texture(device, DIR_SHADOW_SIZE, layers);
                reallocated = true;
            }
            for cube in self.cubes.iter_mut().take(shape.1) {
                if cube.width() == 1 {
                    *cube = depth_texture(device, CUBE_SHADOW_SIZE, 6);
                    reallocated = true;
                }
            }
            self.passes = self.build_passes(device, camera_bgl, shape);
            self.shape = shape;
        }
        let areas = views.directional.iter().map(|area| &area.view_proj);
        let matrices = areas.chain(views.cubes.iter().flatten());
        for (pass, view_proj) in self.passes.iter().zip(matrices) {
            let uniform = CameraUniform {
                view_proj: *view_proj,
            };
            queue.write_buffer(&pass.buffer, 0, bytemuck::bytes_of(&uniform));
        }
        reallocated
    }

    fn build_passes(
        &self,
        device: &wgpu::Device,
        camera_bgl: &wgpu::BindGroupLayout,
        (areas, cubes): (usize, usize),
    ) -> Vec<ShadowPass> {
        let pass = |texture: &wgpu::Texture, layer| {
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("shadow.camera"),
                contents: bytemuck::bytes_of(&CameraUniform {
                    view_proj: identity(),
                }),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            let camera = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("shadow.camera"),
                layout: camera_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: layer,
                array_layer_count: Some(1),
                ..Default::default()
            });
            ShadowPass {
                view,
                buffer,
                camera,
            }
        };
        let layers = 0..areas as u32;
        let mut passes: Vec<_> = layers.map(|layer| pass(&self.directional, layer)).collect();
        for cube in self.cubes.iter().take(cubes) {
            passes.extend((0..6).map(|face| pass(cube, face)));
        }
        passes
    }

    /// This frame's passes, empty when no light casts shadows.
    pub fn passes(&self) -> &[ShadowPass] {
        &self.passes
    }

    /// The directional areas the first of [`Self::passes`] draw.
    pub fn areas(&self) -> &[ShadowArea] {
        &self.areas
    }
}
