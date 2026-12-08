//! Instanced static-mesh rendering: a registry of uploaded meshes plus a depth-tested
//! pipeline. Meshes draw before the 2D layers so the 2D painter (HUD, text) sits on top.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::target::Targets;
use crate::transform::Mat4;

/// Handle to a mesh uploaded via [`crate::Graphics::create_mesh`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshId(pub u32);

/// WGSL for pipelines that draw toolkit meshes with their own shaders: the `MeshVertexIn`
/// struct with the vertex and instance attributes at the locations [`MeshVertex::LAYOUT`] and
/// [`MeshInstance::LAYOUT`] use, and `mesh_model(in)` for the instance's model matrix. Prepend
/// it to your shader source.
pub const MESH_WGSL: &str = include_str!("mesh_prelude.wgsl");

/// One mesh vertex, in model space. [`MeshVertex::new`] fills in the optional fields: `uv`
/// zero, `color` white and `data` zero.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Texture or pattern coordinates, for your own shaders.
    pub uv: [f32; 2],
    /// sRGB tint, multiplied with the instance's colour. White leaves it unchanged.
    pub color: [f32; 4],
    /// Free per-vertex values for your own shaders, e.g. a material id or how far wind bends
    /// the vertex. The built-in shader ignores them.
    pub data: [f32; 4],
}

impl MeshVertex {
    /// Vertex buffer layout: `pos`, `normal`, `uv`, `color` and `data` at shader locations
    /// 0 to 4. See [`MESH_WGSL`].
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<MeshVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x2,
            3 => Float32x4,
            4 => Float32x4,
        ],
    };

    pub fn new(pos: [f32; 3], normal: [f32; 3]) -> Self {
        Self {
            pos,
            normal,
            uv: [0.0; 2],
            color: [1.0; 4],
            data: [0.0; 4],
        }
    }

    pub fn with_uv(mut self, uv: [f32; 2]) -> Self {
        self.uv = uv;
        self
    }

    pub fn with_color(mut self, color: [f32; 4]) -> Self {
        self.color = color;
        self
    }

    pub fn with_data(mut self, data: [f32; 4]) -> Self {
        self.data = data;
        self
    }
}

/// One instance of a mesh: a column-major model matrix, a tint colour and free parameters.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
pub struct MeshInstance {
    pub model: Mat4,
    /// sRGB tint.
    pub color: [f32; 4],
    /// Free per-instance values for your own shaders, e.g. a random phase or an opacity. The
    /// built-in shader ignores them.
    pub params: [f32; 4],
}

impl MeshInstance {
    /// Instance buffer layout: the model matrix's columns at shader locations 5 to 8, `color`
    /// at 9 and `params` at 10. See [`MESH_WGSL`].
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<MeshInstance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Float32x4,
            9 => Float32x4,
            10 => Float32x4,
        ],
    };

    pub fn new(model: Mat4, color: [f32; 4]) -> Self {
        Self {
            model,
            color,
            params: [0.0; 4],
        }
    }

    pub fn with_params(mut self, params: [f32; 4]) -> Self {
        self.params = params;
        self
    }
}

/// An index type [`crate::Graphics::create_mesh`] accepts: `u16`, or `u32` for meshes with more
/// than 65,536 vertices.
pub trait MeshIndex: Pod + sealed::Sealed {
    /// The matching index buffer format.
    const FORMAT: wgpu::IndexFormat;
}

impl MeshIndex for u16 {
    const FORMAT: wgpu::IndexFormat = wgpu::IndexFormat::Uint16;
}

impl MeshIndex for u32 {
    const FORMAT: wgpu::IndexFormat = wgpu::IndexFormat::Uint32;
}

mod sealed {
    /// Keeps [`super::MeshIndex`] to the index types wgpu has.
    pub trait Sealed {}
    impl Sealed for u16 {}
    impl Sealed for u32 {}
}

/// The GPU buffers of a mesh, for drawing it with your own pipeline: bind `vertices` at slot 0
/// (laid out as [`MeshVertex::LAYOUT`]), your instances at slot 1 ([`MeshInstance::LAYOUT`]),
/// and draw `0..index_count` from `indices` in `index_format`.
#[derive(Copy, Clone, Debug)]
pub struct MeshBuffers<'a> {
    pub vertices: &'a wgpu::Buffer,
    pub indices: &'a wgpu::Buffer,
    pub index_format: wgpu::IndexFormat,
    pub index_count: u32,
}

struct MeshGpu {
    vertex_buf: wgpu::Buffer,
    vertex_count: usize,
    index_buf: wgpu::Buffer,
    index_format: wgpu::IndexFormat,
    index_count: u32,
}

/// Owns the GPU buffers for every uploaded mesh.
pub(crate) struct MeshRegistry {
    map: HashMap<MeshId, MeshGpu>,
    next: u32,
}

impl MeshRegistry {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
            next: 1,
        }
    }

    pub fn create<I: MeshIndex>(
        &mut self,
        device: &wgpu::Device,
        vertices: &[MeshVertex],
        indices: &[I],
    ) -> MeshId {
        let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh.vertices"),
            contents: bytemuck::cast_slice(vertices),
            // COPY_DST so `update_vertices` can rewrite deforming meshes in place.
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh.indices"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let id = MeshId(self.next);
        self.next += 1;
        self.map.insert(
            id,
            MeshGpu {
                vertex_buf,
                vertex_count: vertices.len(),
                index_buf,
                index_format: I::FORMAT,
                index_count: indices.len() as u32,
            },
        );
        id
    }

    /// The buffers of `id`, if it exists.
    pub fn buffers(&self, id: MeshId) -> Option<MeshBuffers<'_>> {
        self.map.get(&id).map(|mesh| MeshBuffers {
            vertices: &mesh.vertex_buf,
            indices: &mesh.index_buf,
            index_format: mesh.index_format,
            index_count: mesh.index_count,
        })
    }

    /// Overwrite the vertices of `id` in place. Topology is fixed at creation, so the count
    /// must match; unknown ids and count mismatches are logged and skipped, like
    /// [`crate::Graphics::update_texture_rgba`].
    pub fn update_vertices(&self, queue: &wgpu::Queue, id: MeshId, vertices: &[MeshVertex]) {
        let Some(mesh) = self.map.get(&id) else {
            log::warn!("update_mesh: unknown {id:?}");
            return;
        };
        if vertices.len() != mesh.vertex_count {
            log::warn!(
                "update_mesh: {id:?} has {} vertices, got {}; skipped",
                mesh.vertex_count,
                vertices.len()
            );
            return;
        }
        queue.write_buffer(&mesh.vertex_buf, 0, bytemuck::cast_slice(vertices));
    }
}

/// What the mesh pass binds: the colour format of its targets (picks the pipeline) and the
/// bind groups.
#[derive(Copy, Clone)]
pub(crate) struct MeshBinds<'a> {
    /// Colour format of the targets drawn into.
    pub format: wgpu::TextureFormat,
    /// Group 0: the 3D camera.
    pub camera: &'a wgpu::BindGroup,
    /// Group 1: lights and fog.
    pub scene: &'a wgpu::BindGroup,
}

pub(crate) struct MeshBatcher {
    /// One pipeline per colour format meshes draw into: the painter's, and the HDR scene's.
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    /// Depth-only pipeline drawing meshes into shadow maps.
    shadow_pipeline: wgpu::RenderPipeline,
    /// Whether `pending` is sorted and in `instance_vb`.
    uploaded: bool,
    instance_vb: wgpu::Buffer,
    capacity: usize,
    pending: Vec<(MeshId, MeshInstance)>,
}

impl MeshBatcher {
    pub fn new(
        device: &wgpu::Device,
        formats: &[wgpu::TextureFormat],
        camera_bgl: &wgpu::BindGroupLayout,
        scene_bgl: &wgpu::BindGroupLayout,
        sample_count: u32,
        depth_format: Option<wgpu::TextureFormat>,
    ) -> Self {
        let capacity = 256usize;
        let instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh.instances"),
            size: (capacity * size_of::<MeshInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh.shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("srgb.wgsl"),
                    include_str!("mesh_prelude.wgsl"),
                    include_str!("scene.wgsl"),
                    include_str!("mesh.wgsl")
                )
                .into(),
            ),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh.layout"),
            bind_group_layouts: &[Some(camera_bgl), Some(scene_bgl)],
            immediate_size: 0,
        });

        let pipeline = |format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("mesh.pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(MeshVertex::LAYOUT), Some(MeshInstance::LAYOUT)],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                // No backface culling: an opaque mesh relies on the depth test to hide its back
                // faces, which keeps callers from having to match a specific winding order.
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: depth_format.map(crate::target::depth_test),
                multisample: crate::target::multisample(sample_count),
                multiview_mask: None,
                cache: None,
            })
        };

        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh.shadow.layout"),
            bind_group_layouts: &[Some(camera_bgl)],
            immediate_size: 0,
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mesh.shadow.pipeline"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(MeshVertex::LAYOUT), Some(MeshInstance::LAYOUT)],
            },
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
        });

        Self {
            pipelines: formats.iter().map(|&f| (f, pipeline(f))).collect(),
            shadow_pipeline,
            uploaded: false,
            instance_vb,
            capacity,
            pending: Vec::new(),
        }
    }

    pub fn push(&mut self, id: MeshId, instance: MeshInstance) {
        self.pending.push((id, instance));
        self.uploaded = false;
    }

    /// Sort the queued instances by mesh and upload them, once per flush: the shadow passes
    /// and the scene pass read the same buffer.
    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.uploaded {
            return;
        }
        self.uploaded = true;
        // Group instances by mesh so each mesh's vertex/index buffers bind once.
        self.pending.sort_by_key(|(id, _)| *id);
        if self.pending.len() > self.capacity {
            self.capacity = self.pending.len().next_power_of_two();
            self.instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mesh.instances"),
                size: (self.capacity * size_of::<MeshInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let flat: Vec<MeshInstance> = self.pending.iter().map(|(_, i)| *i).collect();
        queue.write_buffer(&self.instance_vb, 0, bytemuck::cast_slice(&flat));
    }

    /// Draw the uploaded instances into `pass`, whose pipeline and bind groups are set.
    fn record(&self, pass: &mut wgpu::RenderPass<'_>, registry: &MeshRegistry) {
        pass.set_vertex_buffer(1, self.instance_vb.slice(..));
        let mut i = 0;
        while i < self.pending.len() {
            let id = self.pending[i].0;
            let start = i;
            while i < self.pending.len() && self.pending[i].0 == id {
                i += 1;
            }
            let Some(mesh) = registry.map.get(&id) else {
                continue;
            };
            pass.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
            pass.set_index_buffer(mesh.index_buf.slice(..), mesh.index_format);
            pass.draw_indexed(0..mesh.index_count, 0, (start as u32)..(i as u32));
        }
    }

    /// Draw the queued meshes into the shadow maps of `passes`, clearing each first.
    pub fn draw_shadows(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registry: &MeshRegistry,
        encoder: &mut wgpu::CommandEncoder,
        passes: &[crate::shadow::ShadowPass],
    ) {
        if self.pending.is_empty() || passes.is_empty() {
            return;
        }
        self.upload(device, queue);
        for shadow in passes {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow.pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &shadow.view,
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
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, &shadow.camera, &[]);
            self.record(&mut pass, registry);
        }
    }

    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registry: &MeshRegistry,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets<'_>,
        binds: MeshBinds<'_>,
    ) {
        let format = binds.format;
        if self.pending.is_empty() {
            return;
        }
        let Some(pipeline) = self.pipelines.iter().position(|(f, _)| *f == format) else {
            log::error!("no mesh pipeline for {format:?}; meshes skipped");
            return;
        };
        self.upload(device, queue);

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh.pass"),
            color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Load))],
            depth_stencil_attachment: targets.depth_attachment(wgpu::LoadOp::Load),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipelines[pipeline].1);
        pass.set_bind_group(0, binds.camera, &[]);
        pass.set_bind_group(1, binds.scene, &[]);
        self.record(&mut pass, registry);
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.uploaded = false;
    }

    /// No instances queued since the last [`Self::clear`].
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}
