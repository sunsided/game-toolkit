//! Lines in the 3D scene ([`Painter::line_3d`](crate::Painter::line_3d)): for rays, paths,
//! boxes and whatever else has to be seen while a game is made. One pixel wide, tested
//! against the depth of the meshes and not written into it.

use bytemuck::{Pod, Zeroable};

use crate::target::Targets;
use crate::timing::PassTimer;

/// An end of a line: where it is in the world and its linear colour.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct LineVertex {
    pos: [f32; 3],
    color: [f32; 4],
}

/// The lines queued for the next flush, and what draws them.
pub(crate) struct Lines {
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    /// Two for each line.
    vertices: Vec<LineVertex>,
    /// Holds `capacity` vertices.
    buffer: Option<wgpu::Buffer>,
    capacity: usize,
}

impl Lines {
    /// For targets of `formats` with `sample_count` samples and a depth buffer of
    /// `depth_format`, seen through the camera of `camera_bgl`.
    pub fn new(
        device: &wgpu::Device,
        formats: &[wgpu::TextureFormat],
        camera_bgl: &wgpu::BindGroupLayout,
        sample_count: u32,
        (depth_format, reversed_z): (Option<wgpu::TextureFormat>, bool),
    ) -> Self {
        let source = concat!(include_str!("mesh_camera.wgsl"), include_str!("lines.wgsl"));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lines.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lines.layout"),
            bind_group_layouts: &[Some(camera_bgl)],
            immediate_size: 0,
        });
        let pipeline = |format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("lines.pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<LineVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
                    })],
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
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::LineList,
                    ..Default::default()
                },
                depth_stencil: depth_format.map(|format| wgpu::DepthStencilState {
                    depth_write_enabled: Some(false),
                    ..crate::target::depth_test(format, reversed_z)
                }),
                multisample: crate::target::multisample(sample_count),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            pipelines: formats.iter().map(|&f| (f, pipeline(f))).collect(),
            vertices: Vec::new(),
            buffer: None,
            capacity: 0,
        }
    }

    /// Queue a line from `from` to `to` in the linear colour `color`.
    pub fn push(&mut self, from: [f32; 3], to: [f32; 3], color: [f32; 4]) {
        self.vertices
            .extend([from, to].map(|pos| LineVertex { pos, color }));
    }

    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty()
    }

    /// Draw the queued lines onto `targets` (of `format`) in a pass of their own, through the
    /// camera of `camera`, and forget them.
    pub fn draw(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        (targets, format): (&Targets<'_>, wgpu::TextureFormat),
        camera: &wgpu::BindGroup,
        timer: &PassTimer,
    ) {
        let pipeline = self.pipelines.iter().find(|(f, _)| *f == format);
        let (Some((_, pipeline)), false) = (pipeline, self.vertices.is_empty()) else {
            self.vertices.clear();
            return;
        };
        if self.capacity < self.vertices.len() {
            self.capacity = self.vertices.len().next_power_of_two();
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lines.vertices"),
                size: (self.capacity * size_of::<LineVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let buffer = self.buffer.as_ref().expect("made above or earlier");
        queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.vertices));
        let mut pass = targets.begin_load_pass(encoder, "lines.pass", timer);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, camera, &[]);
        pass.set_vertex_buffer(0, buffer.slice(..));
        pass.draw(0..self.vertices.len() as u32, 0..1);
        drop(pass);
        self.vertices.clear();
    }
}
