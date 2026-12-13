//! Mesh materials: the built-in lit material and your own WGSL ones
//! ([`crate::Graphics::create_material`]), and the batcher that draws mesh instances with
//! them: opaque and cut-out ones grouped by material and mesh, transparent ones sorted back to
//! front after them, and the casters into the shadow maps.

use crate::mesh::{MeshId, MeshInstance, MeshRegistry, MeshVertex};
use crate::target::Targets;
use crate::texture::{TextureId, TextureRegistry};

/// WGSL every material is compiled with, ahead of its own source: the vertex and instance
/// attributes (`MeshVertexIn`, `mesh_model`), the camera (`camera.view_proj`, group 0), the
/// scene (`scene`, `scene_light`, `scene_fog`, group 1), `srgb_to_linear`, and the toolkit's
/// vertex stage (`VsOut`, `mesh_vertex`). Here for reference: don't prepend it yourself.
pub const MATERIAL_WGSL: &str = concat!(
    include_str!("srgb.wgsl"),
    include_str!("mesh_prelude.wgsl"),
    include_str!("mesh_camera.wgsl"),
    include_str!("scene.wgsl"),
    include_str!("mesh_vs.wgsl"),
);

/// WGSL added after [`MATERIAL_WGSL`] for a textured material ([`MaterialDesc::with_texture`]):
/// `mesh_texture` and `mesh_sampler` at group 2. Here for reference, like [`MATERIAL_WGSL`].
pub const MATERIAL_TEXTURE_WGSL: &str = include_str!("mesh_texture.wgsl");

/// A mesh material from [`crate::Graphics::create_material`], for
/// [`crate::Painter::mesh_ex`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MaterialId(pub(crate) u32);

impl MaterialId {
    /// The built-in material: vertex and instance tint, lit by the scene lights and fogged.
    pub const DEFAULT: Self = Self(0);
}

/// How a material's output combines with what is behind it.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum MaterialBlend {
    /// Solid: writes depth; alpha blends over what was drawn before (keep it 1).
    #[default]
    Opaque,
    /// Cut-outs (leaves, grass cards): alpha decides how many MSAA samples a pixel covers, so
    /// the edges are smooth and the order doesn't matter. Writes depth. Needs
    /// `msaa_samples` above 1; without MSAA, `discard` below an alpha threshold in the shader.
    AlphaToCoverage,
    /// See-through (glass, steam): drawn after everything else, farthest instance first, alpha
    /// blended, depth-tested but not writing depth.
    Transparent,
}

/// A material: your fragment stage (and optionally vertex stage) for toolkit meshes.
#[derive(Clone, Debug)]
pub struct MaterialDesc<'a> {
    pub label: &'a str,
    /// WGSL compiled after [`MATERIAL_WGSL`]. It defines
    /// `@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32>` (linear colour, alpha),
    /// and may define `@vertex fn vs_main(in: MeshVertexIn) -> VsOut`, e.g. to bend `in.pos`
    /// before calling `mesh_vertex(in)`. The scene's time is `scene.eye_time.w`.
    pub wgsl: &'a str,
    pub blend: MaterialBlend,
    /// Whether instances drawn with it cast shadows, through its own vertex stage.
    pub casts_shadows: bool,
    /// Whether the fragment stage samples a texture, chosen per draw with
    /// [`crate::Painter::mesh_textured`]: `mesh_texture` and `mesh_sampler` are then in scope
    /// ([`MATERIAL_TEXTURE_WGSL`]). `mesh_ex` draws it with a white texture.
    pub textured: bool,
}

impl<'a> MaterialDesc<'a> {
    /// An opaque material casting shadows.
    pub fn new(label: &'a str, wgsl: &'a str) -> Self {
        Self {
            label,
            wgsl,
            blend: MaterialBlend::Opaque,
            casts_shadows: true,
            textured: false,
        }
    }

    /// Set the blend; cut-out and transparent materials then cast no shadows (the shadow
    /// maps hold depth only, so a cut-out would cast its whole card).
    pub fn with_blend(mut self, blend: MaterialBlend) -> Self {
        self.blend = blend;
        self.casts_shadows = blend == MaterialBlend::Opaque;
        self
    }

    pub fn with_casts_shadows(mut self, casts: bool) -> Self {
        self.casts_shadows = casts;
        self
    }

    /// Sample a texture in the fragment stage; see [`Self::textured`].
    pub fn with_texture(mut self) -> Self {
        self.textured = true;
        self
    }
}

/// What the mesh pass binds: the colour format of its targets (picks the pipeline), the bind
/// groups, and the eye transparent instances are sorted from.
#[derive(Copy, Clone)]
pub(crate) struct MeshBinds<'a> {
    /// Colour format of the targets drawn into.
    pub format: wgpu::TextureFormat,
    /// Group 0: the 3D camera.
    pub camera: &'a wgpu::BindGroup,
    /// Group 1: lights, fog and shadow maps.
    pub scene: &'a wgpu::BindGroup,
    /// The camera position.
    pub eye: [f32; 3],
}

/// What the shadow passes bind.
#[derive(Copy, Clone)]
pub(crate) struct ShadowBinds<'a> {
    /// The maps to draw, with their cameras.
    pub passes: &'a [crate::shadow::ShadowPass],
    /// Group 1: the scene uniform only, as the maps are being drawn.
    pub scene: &'a wgpu::BindGroup,
    /// The camera position, for sorting transparent instances.
    pub eye: [f32; 3],
}

/// The layouts and target configuration every material pipeline is built for.
pub(crate) struct PipelineSetup<'a> {
    /// Colour formats meshes draw into: the painter's, and the HDR scene's.
    pub formats: &'a [wgpu::TextureFormat],
    pub camera_bgl: &'a wgpu::BindGroupLayout,
    pub scene_bgl: &'a wgpu::BindGroupLayout,
    /// The scene group of the shadow passes: the uniform only, as the maps are being drawn.
    pub scene_uniform_bgl: &'a wgpu::BindGroupLayout,
    /// Group 2 of textured materials: the texture registry's texture and sampler.
    pub texture_bgl: &'a wgpu::BindGroupLayout,
    pub sample_count: u32,
    pub depth_format: Option<wgpu::TextureFormat>,
    /// Depth test for reversed Z (`Greater`) instead of standard Z (`Less`).
    pub reversed_z: bool,
}

/// One material's pipelines.
struct Material {
    blend: MaterialBlend,
    /// Its colour pipelines bind a texture at group 2.
    textured: bool,
    /// One per colour format.
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    /// Depth-only, into the shadow maps, when it casts shadows.
    shadow: Option<wgpu::RenderPipeline>,
}

impl Material {
    fn new(device: &wgpu::Device, setup: &PipelineSetup<'_>, desc: &MaterialDesc<'_>) -> Self {
        let mut source = String::from(MATERIAL_WGSL);
        if desc.textured {
            source.push_str(MATERIAL_TEXTURE_WGSL);
        }
        source.push_str(desc.wgsl);
        // shortcut: a text search, so a `vs_main` in a comment counts; parse with naga if
        // that ever bites.
        if !desc.wgsl.contains("fn vs_main") {
            source.push_str(include_str!("mesh_vs_main.wgsl"));
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(desc.label),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let mut groups = vec![Some(setup.camera_bgl), Some(setup.scene_bgl)];
        if desc.textured {
            groups.push(Some(setup.texture_bgl));
        }
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(desc.label),
            bind_group_layouts: &groups,
            immediate_size: 0,
        });
        let vertex = wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(MeshVertex::LAYOUT), Some(MeshInstance::LAYOUT)],
        };
        let (blend, depth_write, a2c) = match desc.blend {
            MaterialBlend::Opaque => (Some(wgpu::BlendState::ALPHA_BLENDING), true, false),
            MaterialBlend::AlphaToCoverage => (None, true, setup.sample_count > 1),
            MaterialBlend::Transparent => (Some(wgpu::BlendState::ALPHA_BLENDING), false, false),
        };
        let pipeline = |format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(desc.label),
                layout: Some(&layout),
                vertex: vertex.clone(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                // No backface culling: an opaque mesh relies on the depth test to hide its
                // back faces, which keeps callers from having to match a winding order.
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: setup.depth_format.map(|format| wgpu::DepthStencilState {
                    depth_write_enabled: Some(depth_write),
                    ..crate::target::depth_test(format, setup.reversed_z)
                }),
                multisample: wgpu::MultisampleState {
                    alpha_to_coverage_enabled: a2c,
                    ..crate::target::multisample(setup.sample_count)
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow = desc.casts_shadows.then(|| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("mesh.shadow.layout"),
                bind_group_layouts: &[Some(setup.camera_bgl), Some(setup.scene_uniform_bgl)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("mesh.shadow.pipeline"),
                layout: Some(&layout),
                vertex: vertex.clone(),
                fragment: None,
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: crate::shadow::SHADOW_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: wgpu::StencilState::default(),
                    // Pushes casters away from the light, against self-shadowing on lit faces.
                    bias: wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 2.0,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        Self {
            blend: desc.blend,
            textured: desc.textured,
            pipelines: setup.formats.iter().map(|&f| (f, pipeline(f))).collect(),
            shadow,
        }
    }
}

/// Which of a material's pipelines a pass uses.
#[derive(Copy, Clone)]
enum Stage {
    Shadow,
    Colour(wgpu::TextureFormat),
}

impl Material {
    /// The pipeline for `stage`; `None` for a shadow pass of a material that casts none.
    fn pipeline(&self, stage: Stage) -> Option<&wgpu::RenderPipeline> {
        match stage {
            Stage::Shadow => self.shadow.as_ref(),
            Stage::Colour(format) => {
                let found = self.pipelines.iter().find(|(f, _)| *f == format);
                if found.is_none() {
                    log::error!("no mesh pipeline for {format:?}; meshes skipped");
                }
                found.map(|(_, p)| p)
            }
        }
    }
}

/// One queued mesh instance.
pub(crate) struct Draw {
    pub material: MaterialId,
    pub mesh: MeshId,
    /// What a textured material samples; `None` for white. Ignored by the others.
    pub texture: Option<TextureId>,
    pub instance: MeshInstance,
}

impl Draw {
    /// Draws with the same key share pipeline, texture and buffers, so they form one call.
    fn key(&self) -> (MaterialId, Option<u32>, MeshId) {
        (self.material, self.texture.map(|t| t.0), self.mesh)
    }
}

/// The meshes and textures queued draws name.
#[derive(Copy, Clone)]
pub(crate) struct Registries<'a> {
    pub meshes: &'a MeshRegistry,
    pub textures: &'a TextureRegistry,
}

pub(crate) struct MeshBatcher {
    materials: Vec<Material>,
    /// Whether the queue is sorted and in `instance_vb`.
    uploaded: bool,
    instance_vb: wgpu::Buffer,
    capacity: usize,
    /// Opaque and cut-out instances; sorted by material and mesh on upload.
    solid: Vec<Draw>,
    /// Transparent instances; sorted back to front on upload. In `instance_vb` after `solid`.
    transparent: Vec<Draw>,
    /// Scratch for the flattened `solid` then `transparent` instances on upload, kept to
    /// reuse its allocation across frames.
    flat: Vec<MeshInstance>,
}

impl MeshBatcher {
    pub fn new(device: &wgpu::Device, setup: &PipelineSetup<'_>) -> Self {
        let capacity = 256usize;
        let instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh.instances"),
            size: (capacity * size_of::<MeshInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let builtin = MaterialDesc::new("mesh.material", include_str!("mesh.wgsl"));
        Self {
            materials: vec![Material::new(device, setup, &builtin)],
            uploaded: false,
            instance_vb,
            capacity,
            solid: Vec::new(),
            transparent: Vec::new(),
            flat: Vec::new(),
        }
    }

    pub fn add_material(
        &mut self,
        device: &wgpu::Device,
        setup: &PipelineSetup<'_>,
        desc: &MaterialDesc<'_>,
    ) -> MaterialId {
        self.materials.push(Material::new(device, setup, desc));
        MaterialId(self.materials.len() as u32 - 1)
    }

    pub fn push(&mut self, draw: Draw) {
        let Some(m) = self.materials.get(draw.material.0 as usize) else {
            log::warn!("unknown {:?}; mesh skipped", draw.material);
            return;
        };
        let queue = if m.blend == MaterialBlend::Transparent {
            &mut self.transparent
        } else {
            &mut self.solid
        };
        queue.push(draw);
        self.uploaded = false;
    }

    /// Sort the queued instances and upload them, once per flush: the shadow passes and the
    /// scene pass read the same buffer.
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, eye: [f32; 3]) {
        if self.uploaded {
            return;
        }
        self.uploaded = true;
        // Group by material, texture and mesh so each binds once per group.
        self.solid.sort_by_key(Draw::key);
        // Farthest first, by the distance of the instance's origin.
        let distance = |i: &MeshInstance| {
            let [x, y, z, _] = i.model[3];
            (x - eye[0]).powi(2) + (y - eye[1]).powi(2) + (z - eye[2]).powi(2)
        };
        self.transparent
            .sort_by(|a, b| distance(&b.instance).total_cmp(&distance(&a.instance)));
        let total = self.solid.len() + self.transparent.len();
        if total > self.capacity {
            self.capacity = total.next_power_of_two();
            self.instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mesh.instances"),
                size: (self.capacity * size_of::<MeshInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        self.flat.clear();
        self.flat.extend(
            self.solid
                .iter()
                .chain(&self.transparent)
                .map(|d| d.instance),
        );
        queue.write_buffer(&self.instance_vb, 0, bytemuck::cast_slice(&self.flat));
    }

    /// Draw `draws` (whose instances start at `first` in the buffer) into `pass`, with each
    /// material's pipeline for `stage`.
    fn record(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        registries: Registries<'_>,
        draws: &[Draw],
        first: usize,
        stage: Stage,
    ) {
        pass.set_vertex_buffer(1, self.instance_vb.slice(..));
        let mut bound = None;
        let mut bound_texture = None;
        let mut i = 0;
        while i < draws.len() {
            let Draw {
                material,
                mesh: id,
                texture,
                ..
            } = draws[i];
            let start = i;
            while i < draws.len() && draws[i].key() == draws[start].key() {
                i += 1;
            }
            let m = &self.materials[material.0 as usize];
            let Some(p) = m.pipeline(stage) else {
                continue;
            };
            if bound != Some(material) {
                pass.set_pipeline(p);
                bound = Some(material);
            }
            // Shadow pipelines have no fragment stage, so no texture group either.
            if m.textured && matches!(stage, Stage::Colour(_)) {
                let texture = texture.unwrap_or(registries.textures.white());
                if bound_texture != Some(texture) {
                    pass.set_bind_group(2, registries.textures.bind_group(texture), &[]);
                    bound_texture = Some(texture);
                }
            }
            let Some(mesh) = registries.meshes.map.get(&id) else {
                continue;
            };
            pass.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
            pass.set_index_buffer(mesh.index_buf.slice(..), mesh.index_format);
            let instances = (first + start) as u32..(first + i) as u32;
            pass.draw_indexed(0..mesh.index_count, 0, instances);
        }
    }

    /// Draw the queued shadow casters into the shadow maps of `binds.passes`, clearing each
    /// first.
    pub fn draw_shadows(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registries: Registries<'_>,
        encoder: &mut wgpu::CommandEncoder,
        binds: ShadowBinds<'_>,
    ) {
        let ShadowBinds { passes, scene, eye } = binds;
        if self.is_empty() || passes.is_empty() {
            return;
        }
        self.upload(device, queue, eye);
        for target in passes {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow.pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &target.camera, &[]);
            pass.set_bind_group(1, scene, &[]);
            self.record(&mut pass, registries, &self.solid, 0, Stage::Shadow);
            let first = self.solid.len();
            self.record(
                &mut pass,
                registries,
                &self.transparent,
                first,
                Stage::Shadow,
            );
        }
    }

    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registries: Registries<'_>,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets<'_>,
        binds: MeshBinds<'_>,
    ) {
        if self.is_empty() {
            return;
        }
        self.upload(device, queue, binds.eye);
        let stage = Stage::Colour(binds.format);

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh.pass"),
            color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Load))],
            depth_stencil_attachment: targets.depth_attachment(wgpu::LoadOp::Load),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, binds.camera, &[]);
        pass.set_bind_group(1, binds.scene, &[]);
        self.record(&mut pass, registries, &self.solid, 0, stage);
        let first = self.solid.len();
        self.record(&mut pass, registries, &self.transparent, first, stage);
    }

    pub fn clear(&mut self) {
        self.solid.clear();
        self.transparent.clear();
        self.uploaded = false;
    }

    /// No instances queued since the last [`Self::clear`].
    pub fn is_empty(&self) -> bool {
        self.solid.is_empty() && self.transparent.is_empty()
    }
}
