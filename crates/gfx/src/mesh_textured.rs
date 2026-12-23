//! Instanced textured-mesh rendering: a depth-tested 3D pass that samples an atlas texture,
//! a sibling to the flat-colour [`crate::mesh`] path. Draws before the 2D layers so the HUD
//! sits on top, and shares the perspective [`crate::Camera3D`] and the sprite texture layout.
//!
//! Each instance carries a model matrix, an atlas sub-rect `(uv_min, uv_max)` and a tint. The
//! vertex UV is remapped as `mix(uv_min, uv_max, vertex.uv)`, so a unit quad with 0..1 UVs
//! samples the sub-rect (billboards), while a mesh that bakes absolute atlas UVs into its
//! vertices passes an identity `(0,0)-(1,1)` rect (static world geometry). Transparent texels
//! are discarded, keeping cutout sprites' depth correct.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::target::Targets;
use crate::texture::{TextureId, TextureRegistry};
use crate::transform::Mat4;

/// Handle to a textured mesh uploaded via [`crate::Graphics::create_textured_mesh`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TexMeshId(pub u32);

/// One textured vertex: position and UV, both in model space. UV is remapped per instance.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug)]
pub struct TexVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
}

impl TexVertex {
    pub fn new(pos: [f32; 3], uv: [f32; 2]) -> Self {
        Self { pos, uv }
    }
}

/// One instance: a column-major model matrix, an atlas sub-rect `(uv_min, uv_max)` the vertex
/// UV is remapped into, and a tint multiplied into the sampled colour.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug)]
pub struct TexMeshInstance {
    pub model: Mat4,
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub color: [f32; 4],
}

impl TexMeshInstance {
    /// Draw the mesh's baked UVs unchanged (identity sub-rect), white tint.
    pub fn new(model: Mat4) -> Self {
        Self {
            model,
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
            color: [1.0; 4],
        }
    }

    pub fn with_uv(mut self, uv_min: [f32; 2], uv_max: [f32; 2]) -> Self {
        self.uv_min = uv_min;
        self.uv_max = uv_max;
        self
    }

    pub fn with_color(mut self, color: [f32; 4]) -> Self {
        self.color = color;
        self
    }
}

struct TexMeshGpu {
    vertex_buf: wgpu::Buffer,
    index_buf: wgpu::Buffer,
    vcap: usize,
    icap: usize,
    index_count: u32,
}

/// Owns the GPU buffers for every uploaded textured mesh.
pub(crate) struct TexMeshRegistry {
    map: HashMap<TexMeshId, TexMeshGpu>,
    next: u32,
}

impl TexMeshRegistry {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
            next: 1,
        }
    }

    pub fn create(
        &mut self,
        device: &wgpu::Device,
        vertices: &[TexVertex],
        indices: &[u16],
    ) -> TexMeshId {
        let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tex_mesh.vertices"),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tex_mesh.indices"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        });
        let id = TexMeshId(self.next);
        self.next += 1;
        self.map.insert(
            id,
            TexMeshGpu {
                vertex_buf,
                index_buf,
                vcap: vertices.len(),
                icap: indices.len(),
                index_count: indices.len() as u32,
            },
        );
        id
    }

    /// Replace a mesh's geometry in place. Reuses the buffers when the new data fits (the
    /// common case for a room re-baked on transition), else reallocates. No-op for an unknown
    /// id.
    pub fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: TexMeshId,
        vertices: &[TexVertex],
        indices: &[u16],
    ) {
        let Some(m) = self.map.get_mut(&id) else {
            return;
        };
        if vertices.len() <= m.vcap && indices.len() <= m.icap {
            queue.write_buffer(&m.vertex_buf, 0, bytemuck::cast_slice(vertices));
            queue.write_buffer(&m.index_buf, 0, bytemuck::cast_slice(indices));
        } else {
            m.vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tex_mesh.vertices"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            });
            m.index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tex_mesh.indices"),
                contents: bytemuck::cast_slice(indices),
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            });
            m.vcap = vertices.len();
            m.icap = indices.len();
        }
        m.index_count = indices.len() as u32;
    }
}

pub(crate) struct TexMeshBatcher {
    pipeline: wgpu::RenderPipeline,
    instance_vb: wgpu::Buffer,
    capacity: usize,
    pending: Vec<(TexMeshId, TextureId, TexMeshInstance)>,
}

impl TexMeshBatcher {
    pub fn new(
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        camera_bgl: &wgpu::BindGroupLayout,
        texture_bgl: &wgpu::BindGroupLayout,
        sample_count: u32,
        depth_format: Option<wgpu::TextureFormat>,
    ) -> Self {
        let capacity = 256usize;
        let instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tex_mesh.instances"),
            size: (capacity * std::mem::size_of::<TexMeshInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tex_mesh.shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mesh_textured.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tex_mesh.layout"),
            bind_group_layouts: &[Some(camera_bgl), Some(texture_bgl)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("tex_mesh.pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[
                    wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<TexVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2],
                    },
                    wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<TexMeshInstance>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![
                            2 => Float32x4,
                            3 => Float32x4,
                            4 => Float32x4,
                            5 => Float32x4,
                            6 => Float32x2,
                            7 => Float32x2,
                            8 => Float32x4,
                        ],
                    },
                ],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            // No backface culling: callers (walls facing either way, billboards) do not commit
            // to a winding order; the depth test resolves occlusion.
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: depth_format.map(crate::target::depth_test),
            multisample: crate::target::multisample(sample_count),
            multiview_mask: None,
            cache: None,
        });

        Self {
            pipeline,
            instance_vb,
            capacity,
            pending: Vec::new(),
        }
    }

    pub fn push(&mut self, id: TexMeshId, tex: TextureId, instance: TexMeshInstance) {
        self.pending.push((id, tex, instance));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registry: &TexMeshRegistry,
        textures: &TextureRegistry,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets,
        camera_bg: &wgpu::BindGroup,
    ) {
        if self.pending.is_empty() {
            return;
        }
        // Group instances by mesh then texture so each pair binds once.
        self.pending.sort_by_key(|(id, tex, _)| (id.0, tex.0));
        if self.pending.len() > self.capacity {
            self.capacity = self.pending.len().next_power_of_two();
            self.instance_vb = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("tex_mesh.instances"),
                size: (self.capacity * std::mem::size_of::<TexMeshInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        let flat: Vec<TexMeshInstance> = self.pending.iter().map(|(_, _, i)| *i).collect();
        queue.write_buffer(&self.instance_vb, 0, bytemuck::cast_slice(&flat));

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("tex_mesh.pass"),
            color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Load))],
            depth_stencil_attachment: targets.depth_attachment(wgpu::LoadOp::Load),
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, camera_bg, &[]);
        pass.set_vertex_buffer(1, self.instance_vb.slice(..));

        let mut i = 0;
        while i < self.pending.len() {
            let (id, tex, _) = self.pending[i];
            let start = i;
            while i < self.pending.len() && self.pending[i].0 == id && self.pending[i].1 == tex {
                i += 1;
            }
            let Some(mesh) = registry.map.get(&id) else {
                continue;
            };
            pass.set_bind_group(1, textures.bind_group(tex), &[]);
            pass.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
            pass.set_index_buffer(mesh.index_buf.slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(0..mesh.index_count, 0, (start as u32)..(i as u32));
        }
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_layout_matches_vertex_attrs() {
        // model (64) + uv_min (8) + uv_max (8) + color (16). The instance vertex-attr offsets
        // in `TexMeshBatcher::new` assume exactly this packing.
        assert_eq!(std::mem::size_of::<TexMeshInstance>(), 96);
        assert_eq!(std::mem::size_of::<TexVertex>(), 20);
    }

    #[test]
    fn new_instance_is_identity_rect() {
        let inst = TexMeshInstance::new(crate::transform::identity());
        assert_eq!(inst.uv_min, [0.0, 0.0]);
        assert_eq!(inst.uv_max, [1.0, 1.0]);
        assert_eq!(inst.color, [1.0; 4]);
    }
}
