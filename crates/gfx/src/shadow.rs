//! Shadow maps of the scene lights: a depth map with a layer for each area of the directional
//! light, and depth cubes for up to [`MAX_POINT_SHADOWS`] point lights. Meshes are drawn into
//! them with a depth-only pipeline before the scene; `scene.wgsl` compares against them.

use wgpu::util::DeviceExt;

use crate::camera::CameraUniform;
use crate::casters::ShadowArea;
use crate::clusters::Clusters;
use crate::lights::{
    CUBE_SHADOW_SIZE, CubeKey, DIR_SHADOW_SIZE, MAX_DIRECTIONAL_SHADOWS, MAX_POINT_SHADOWS,
    ShadowViews,
};
use crate::timing::PassTimer;
use crate::transform::{Mat4, identity};

/// Format of every shadow map.
pub(crate) const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// One render pass into a shadow map: its depth view and the camera it renders with.
pub(crate) struct ShadowPass {
    pub view: wgpu::TextureView,
    buffer: wgpu::Buffer,
    pub camera: wgpu::BindGroup,
    /// What `camera` holds this frame: world to the map's clip space.
    pub view_proj: Mat4,
    /// Edge length of the map this frame, in texels: a corner of the view, or all of it.
    pub texels: u32,
    /// An area or a face of a cube kept from an earlier frame: nothing draws into it.
    pub kept: bool,
}

impl ShadowPass {
    /// Point the pass at `view_proj` this frame, or keep what it drew before.
    fn aim(&mut self, queue: &wgpu::Queue, (view_proj, texels): (Mat4, u32), kept: bool) {
        self.view_proj = view_proj;
        self.texels = texels;
        self.kept = kept;
        let uniform = CameraUniform { view_proj };
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniform));
    }
}

/// How far a frame's shadow maps are.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ShadowState {
    /// They still hold an earlier frame's shadows.
    #[default]
    Stale,
    /// Only [`Frame::cast_shadows`](crate::Frame::cast_shadows) drew into them.
    Cast,
    /// The meshes are in them, and have been shaded with them.
    Done,
}

impl ShadowState {
    /// What to load before drawing more casters into a map.
    pub fn load(self) -> wgpu::LoadOp<f32> {
        match self {
            Self::Stale => wgpu::LoadOp::Clear(1.0),
            Self::Cast | Self::Done => wgpu::LoadOp::Load,
        }
    }
}

/// Depth state of everything that draws into the shadow maps.
pub(crate) fn depth_stencil() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: SHADOW_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::Less),
        stencil: wgpu::StencilState::default(),
        // Pushes casters away from the light, against self-shadowing on lit faces.
        bias: wgpu::DepthBiasState {
            constant: 2,
            slope_scale: 2.0,
            clamp: 0.0,
        },
    }
}

/// A render pass onto the shadow map of `pass`, drawing into its corner of the view. A clear
/// clears all of the view.
pub(crate) fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    pass: &ShadowPass,
    load: wgpu::LoadOp<f32>,
    timer: &PassTimer,
) -> wgpu::RenderPass<'a> {
    let view = &pass.view;
    let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: timer.writes(label),
        multiview_mask: None,
    });
    let texels = pass.texels as f32;
    render.set_viewport(0.0, 0.0, texels, texels, 0.0, 1.0);
    render
}

/// What a [`Frame::cast_shadows`](crate::Frame::cast_shadows) closure gets, once per shadow map
/// that is drawn this frame: the frame's encoder and the map.
///
/// Draw with [`Self::begin_render_pass`], not with passes of your own onto `view`: it clears an
/// earlier frame's shadows in the first pass, and the map is cleared after the closure if it
/// began none, which would wipe your own passes.
///
/// Build the pipeline without colour targets and without multisampling, with
/// [`Graphics::shadow_depth_stencil`](crate::Graphics::shadow_depth_stencil), and with
/// [`Graphics::camera_bind_group_layout`](crate::Graphics::camera_bind_group_layout) and
/// [`Graphics::shadow_scene_bind_group_layout`](crate::Graphics::shadow_scene_bind_group_layout)
/// at groups 0 and 1. It needs a fragment stage only to `discard`, for cut-out casters.
pub struct ShadowCast<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// The depth view of the map. Its map may take only a corner of it, which
    /// [`Self::begin_render_pass`] sets as the viewport.
    pub view: &'a wgpu::TextureView,
    /// The pass it belongs to.
    pass: &'a ShadowPass,
    /// World to the map's clip space, e.g. to skip casters outside it.
    pub view_proj: Mat4,
    pub(crate) camera: &'a wgpu::BindGroup,
    pub(crate) scene: &'a wgpu::BindGroup,
    /// What the next pass loads: a clear while the map holds an earlier frame's shadows.
    load: wgpu::LoadOp<f32>,
    timer: &'a PassTimer,
}

impl ShadowCast<'_> {
    /// A render pass onto the map that keeps the casters of this frame already there, with the
    /// light's view bound at group 0 and the scene uniform at group 1.
    pub fn begin_render_pass(&mut self, label: &str) -> wgpu::RenderPass<'_> {
        let load = std::mem::replace(&mut self.load, wgpu::LoadOp::Load);
        let mut pass = begin_pass(self.encoder, label, self.pass, load, self.timer);
        pass.set_bind_group(0, self.camera, &[]);
        pass.set_bind_group(1, self.scene, &[]);
        pass
    }
}

/// Run `f` for each of `passes` but the kept ones, clearing the maps if they are stale: in the
/// first pass `f` begins, or after it if it begins none. Does nothing, and logs an error, once
/// meshes have been shaded with them. Returns the maps' new state.
pub(crate) fn cast(
    (device, queue, timer): (&wgpu::Device, &wgpu::Queue, &PassTimer),
    encoder: &mut wgpu::CommandEncoder,
    (passes, scene): (&[ShadowPass], &wgpu::BindGroup),
    state: ShadowState,
    mut f: impl FnMut(&mut ShadowCast<'_>),
) -> ShadowState {
    if state == ShadowState::Done {
        log::error!("cast_shadows ignored: meshes were already drawn this frame; call it before");
        return state;
    }
    for pass in passes.iter().filter(|pass| !pass.kept) {
        let mut cast = ShadowCast {
            device,
            queue,
            encoder: &mut *encoder,
            view: &pass.view,
            pass,
            view_proj: pass.view_proj,
            camera: &pass.camera,
            scene,
            load: state.load(),
            timer,
        };
        f(&mut cast);
        if let load @ wgpu::LoadOp::Clear(_) = cast.load {
            drop(begin_pass(encoder, "shadow.clear", pass, load, timer));
        }
    }
    ShadowState::Cast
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
    /// What each cube was last drawn for, if it may be kept.
    held: [Option<CubeKey>; MAX_POINT_SHADOWS],
    /// What each layer of `directional` was last drawn for, if it may be kept.
    held_areas: [Option<ShadowArea>; MAX_DIRECTIONAL_SHADOWS],
}

/// Where the shadow cubes are in the scene bind group. The third and fourth came later and
/// sit behind the cluster textures, so that no binding of `SCENE_WGSL` moved.
const CUBE_BINDINGS: [u32; MAX_POINT_SHADOWS] = [2, 3, 7, 8];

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
            held: [None; MAX_POINT_SHADOWS],
            held_areas: [None; MAX_DIRECTIONAL_SHADOWS],
        }
    }

    /// The scene bind group layout entries for the maps: binding 1, the cubes at
    /// [`CUBE_BINDINGS`], the sampler at 4.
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
        let [c0, c1, c2, c3] = CUBE_BINDINGS;
        [
            depth(1, wgpu::TextureViewDimension::D2Array),
            depth(c0, cube),
            depth(c1, cube),
            depth(c2, cube),
            depth(c3, cube),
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
        (clusters, ibl, probes, occlusion): (
            &Clusters,
            &crate::ibl::Ibl,
            &crate::probes::Probes,
            &crate::occlusion::Ao,
        ),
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
        let cubes = self.cubes.each_ref().map(cube);
        let [lights, lists] = clusters.texture_views();
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: scene.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&dir),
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
        ];
        entries.extend(CUBE_BINDINGS.iter().zip(&cubes).map(|(&binding, cube)| {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(cube),
            }
        }));
        entries.extend(ibl.bind_group_entries());
        entries.push(probes.bind_group_entry());
        entries.push(occlusion.bind_group_entry());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene.bg"),
            layout,
            entries: &entries,
        })
    }

    /// Make room for this frame's `views`, give each of their cubes a cube map (in
    /// `views.slots`), and upload their cameras. Returns `true` when the maps were reallocated,
    /// so the scene bind group must be rebuilt.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        camera_bgl: &wgpu::BindGroupLayout,
        views: &mut ShadowViews,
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
                self.held_areas = [None; MAX_DIRECTIONAL_SHADOWS];
                reallocated = true;
            }
            for (cube, held) in self.cubes.iter_mut().zip(&mut self.held).take(shape.1) {
                if cube.width() == 1 {
                    *cube = depth_texture(device, CUBE_SHADOW_SIZE, 6);
                    *held = None;
                    reallocated = true;
                }
            }
            self.passes = self.build_passes(device, camera_bgl, shape);
            self.shape = shape;
        }
        views.slots = self.assign(&views.keys);
        let (areas, faces) = self.passes.split_at_mut(shape.0);
        let areas = areas.iter_mut().zip(&views.directional);
        for ((pass, area), held) in areas.zip(&mut self.held_areas) {
            let key = area.keep.map(|_| *area);
            let kept = key.is_some() && *held == key;
            *held = key;
            pass.aim(queue, (area.view_proj, area.texels), kept);
        }
        let cubes = views.cubes.iter().zip(&views.keys).zip(&views.slots);
        for ((matrices, key), &slot) in cubes {
            let kept = key.is_some() && self.held[slot] == *key;
            self.held[slot] = *key;
            for (pass, view_proj) in faces[slot * 6..][..6].iter_mut().zip(matrices) {
                pass.aim(queue, (*view_proj, CUBE_SHADOW_SIZE), kept);
            }
        }
        reallocated
    }

    /// The cube map for each of `keys`: the one it was drawn into before if it may be kept and
    /// that is still in use, else the first one left. Without keys, in order.
    fn assign(&self, keys: &[Option<CubeKey>]) -> Vec<usize> {
        let mut taken = [false; MAX_POINT_SHADOWS];
        let found: Vec<_> = keys
            .iter()
            .map(|key| {
                let held =
                    (0..keys.len()).find(|&s| key.is_some() && !taken[s] && self.held[s] == *key);
                if let Some(s) = held {
                    taken[s] = true;
                }
                held
            })
            .collect();
        let mut left = (0..keys.len()).filter(|&s| !taken[s]);
        found
            .into_iter()
            .map(|slot| {
                slot.or_else(|| left.next())
                    .expect("a cube map for each shadowed light")
            })
            .collect()
    }

    /// Forget what the maps not kept this frame were to be drawn for, when nothing drew into
    /// them after all: they hold something else.
    pub fn forget_undrawn(&mut self) {
        for (pass, held) in self.passes[..self.areas.len()]
            .iter()
            .zip(&mut self.held_areas)
        {
            if !pass.kept {
                *held = None;
            }
        }
        let cubes = self.passes.get(self.areas.len()..).unwrap_or_default();
        for (slot, held) in self.held.iter_mut().enumerate() {
            if !cubes.get(slot * 6).is_some_and(|pass| pass.kept) {
                *held = None;
            }
        }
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
                view_proj: identity(),
                texels: texture.width(),
                kept: false,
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
