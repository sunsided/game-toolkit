//! Motion vectors of the HDR scene for the effects of the scene stage that ask for them
//! ([`crate::PostEffect::uses_motion`]): per pixel, where it was on screen the frame before
//! minus where it is now, in pixels.
//!
//! Opaque meshes draw into a depth buffer of the pass's own with their instances' previous
//! models ([`crate::MeshInstance::previous`]); what none of them covers (the sky, cut-outs,
//! meshes with a vertex stage of their own, custom passes) then moves with the camera only,
//! from the scene's depth. Changes of [`crate::Camera3D::shift`] are left out, so a jittered
//! camera's motion carries no jitter, which is what temporal anti-aliasing wants.

use std::cell::Cell;

use bytemuck::{Pod, Zeroable};

use crate::mesh::{MeshInstance, MeshVertex};
use crate::timing::PassTimer;
use crate::transform::Mat4;

/// Format of the motion vectors.
pub(crate) const MOTION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;

/// Format of the motion pass's own depth.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// The cameras of the motion pass, as the shader reads them.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct MotionUniform {
    /// World to clip space as the scene was drawn: places the meshes on the same pixels.
    drawn: Mat4,
    /// Clip to world space of `drawn`, for the scene's depth.
    inv_drawn: Mat4,
    /// `drawn` without the lens shift, this frame and the frame before.
    now: Mat4,
    then: Mat4,
    /// Size of the scene in pixels.
    size: [f32; 2],
    _pad: [f32; 2],
}

const SHADER: &str = "
struct Motion {
    drawn: mat4x4<f32>,
    inv_drawn: mat4x4<f32>,
    now: mat4x4<f32>,
    then: mat4x4<f32>,
    size: vec2<f32>,
};
@group(0) @binding(0) var<uniform> motion: Motion;

// Where a place in clip space of `then` and of `now` lies apart on screen, in pixels: then
// minus now, down along +y. Nothing for a place behind either camera.
fn motion_between(then: vec4<f32>, now: vec4<f32>) -> vec2<f32> {
    if then.w <= 0.0 || now.w <= 0.0 {
        return vec2<f32>(0.0);
    }
    return (then.xy / then.w - now.xy / now.w) * vec2<f32>(0.5, -0.5) * motion.size;
}

struct MeshIn {
    @location(0) pos: vec3<f32>,
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
    @location(11) previous_0: vec4<f32>,
    @location(12) previous_1: vec4<f32>,
    @location(13) previous_2: vec4<f32>,
    @location(14) previous_3: vec4<f32>,
};

struct MeshOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) now: vec4<f32>,
    @location(1) then: vec4<f32>,
};

@vertex
fn vs_mesh(in: MeshIn) -> MeshOut {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    var previous = mat4x4<f32>(in.previous_0, in.previous_1, in.previous_2, in.previous_3);
    // All zeros: it did not move.
    if in.previous_3.w == 0.0 {
        previous = model;
    }
    let world = model * vec4<f32>(in.pos, 1.0);
    var out: MeshOut;
    out.clip = motion.drawn * world;
    out.now = motion.now * world;
    out.then = motion.then * previous * vec4<f32>(in.pos, 1.0);
    return out;
}

@fragment
fn fs_mesh(in: MeshOut) -> @location(0) vec4<f32> {
    return vec4<f32>(motion_between(in.then, in.now), 0.0, 0.0);
}

@group(1) @binding(0) var scene_depth: texture_2d<f32>;

struct BackOut {
    @builtin(position) clip: vec4<f32>,
};

// A triangle over the whole target at the far plane: only where no mesh is.
@vertex
fn vs_back(@builtin(vertex_index) i: u32) -> BackOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: BackOut;
    out.clip = vec4<f32>(p * 2.0 - 1.0, motion_far(), 1.0);
    return out;
}

@fragment
fn fs_back(in: BackOut) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(scene_depth));
    // A 1x1 stand-in where the scene's depth cannot be read: the far plane.
    var d = motion_far();
    if all(size == vec2<i32>(motion.size)) {
        d = textureLoad(scene_depth, vec2<i32>(in.clip.xy), 0).x;
    }
    let uv = in.clip.xy / motion.size;
    // Homogeneous all the way, so the far plane (w = 0 without one) moves too.
    let world = motion.inv_drawn * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0);
    return vec4<f32>(motion_between(motion.then * world, motion.now * world), 0.0, 0.0);
}
";

/// The motion vectors of the frame and the passes that draw them.
pub(crate) struct Motion {
    uniform: wgpu::Buffer,
    group: wgpu::BindGroup,
    depth_layout: wgpu::BindGroupLayout,
    /// Bound as the scene's depth where it cannot be read.
    no_depth: wgpu::TextureView,
    meshes: wgpu::RenderPipeline,
    back: wgpu::RenderPipeline,
    reversed_z: bool,
    /// The motion vectors and the depth of the meshes in them, at the scene's size.
    targets: Option<([u32; 2], wgpu::TextureView, wgpu::TextureView)>,
    /// `now` of the last frame, for `then` of this one.
    last: Option<Mat4>,
    /// Whether this frame's targets are cleared yet.
    begun: Cell<bool>,
    /// Whether the frame draws them: [`Self::prepare`]d, not [`Self::pause`]d.
    on: bool,
}

impl Motion {
    pub fn new(device: &wgpu::Device, reversed_z: bool) -> Self {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("motion.uniform"),
            size: size_of::<MotionUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motion.uniform"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("motion.uniform"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let depth_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("motion.depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let no_depth = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("motion.no_depth"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let far = crate::target::depth_clear(reversed_z);
        let source = format!("fn motion_far() -> f32 {{ return {far:.1}; }}\n{SHADER}");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("motion"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = |entry: (&str, &str), groups: &[Option<&wgpu::BindGroupLayout>]| {
            let buffers: &[Option<wgpu::VertexBufferLayout<'_>>] = if entry.0 == "vs_mesh" {
                &[Some(MeshVertex::LAYOUT), Some(MeshInstance::LAYOUT)]
            } else {
                &[]
            };
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("motion"),
                bind_group_layouts: groups,
                immediate_size: 0,
            });
            // The background passes where the depth is still the far plane's.
            let compare = match (entry.0, reversed_z) {
                ("vs_mesh", _) => crate::target::depth_test(DEPTH_FORMAT, reversed_z),
                (_, true) => wgpu::DepthStencilState {
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    ..crate::target::depth_test(DEPTH_FORMAT, reversed_z)
                },
                (_, false) => wgpu::DepthStencilState {
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    ..crate::target::depth_test(DEPTH_FORMAT, reversed_z)
                },
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("motion"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(entry.0),
                    compilation_options: Default::default(),
                    buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry.1),
                    compilation_options: Default::default(),
                    targets: &[Some(MOTION_FORMAT.into())],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(compare),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            meshes: pipeline(("vs_mesh", "fs_mesh"), &[Some(&layout)]),
            back: pipeline(
                ("vs_back", "fs_back"),
                &[Some(&layout), Some(&depth_layout)],
            ),
            uniform,
            group,
            depth_layout,
            no_depth,
            reversed_z,
            targets: None,
            last: None,
            begun: Cell::new(false),
            on: false,
        }
    }

    /// Draw nothing this frame, and start over from the camera of the next one drawn.
    pub fn pause(&mut self) {
        self.on = false;
        self.last = None;
    }

    /// Start a frame drawn with `camera` into a scene of `size` pixels.
    pub fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        camera: &crate::Camera3D,
        size: [u32; 2],
    ) {
        let drawn = crate::post::SceneCamera::new(camera, self.reversed_z, None).view_proj;
        let centred = crate::Camera3D {
            shift: [0.0; 2],
            ..*camera
        };
        let now = crate::post::SceneCamera::new(&centred, self.reversed_z, None).view_proj;
        let then = self.last.replace(now).unwrap_or(now);
        let uniform = MotionUniform {
            drawn,
            inv_drawn: crate::transform::inverse(&drawn).unwrap_or_default(),
            now,
            then,
            size: size.map(|s| s as f32),
            _pad: [0.0; 2],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        if self.targets.as_ref().is_none_or(|t| t.0 != size) {
            let texture = |format, label| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0].max(1),
                            height: size[1].max(1),
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        // Copied for reading back in tests.
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_SRC,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            let vectors = texture(MOTION_FORMAT, "motion.vectors");
            let depth = texture(DEPTH_FORMAT, "motion.depth");
            self.targets = Some((size, vectors, depth));
        }
        self.begun.set(false);
        self.on = true;
    }

    /// A pass onto the motion vectors, clearing them first in the frame; `None` before
    /// [`Self::prepare`].
    fn begin<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
        timer: &PassTimer,
    ) -> Option<wgpu::RenderPass<'e>> {
        let (_, vectors, depth) = self.targets.as_ref().filter(|_| self.on)?;
        let (color, depth_load) = if self.begun.replace(true) {
            (wgpu::LoadOp::Load, wgpu::LoadOp::Load)
        } else {
            let far = crate::target::depth_clear(self.reversed_z);
            (
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                wgpu::LoadOp::Clear(far),
            )
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: vectors,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: color,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: depth_load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: timer.writes(label),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &self.group, &[]);
        Some(pass)
    }

    /// A pass for the meshes, with the pipeline to draw the instances of every material it
    /// can draw with.
    pub fn begin_meshes<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        timer: &PassTimer,
    ) -> Option<(wgpu::RenderPass<'e>, &wgpu::RenderPipeline)> {
        let pass = self.begin(encoder, "motion.meshes", timer)?;
        Some((pass, &self.meshes))
    }

    /// Fill in what no mesh covers from the scene's `depth` (the far plane where it is
    /// `None`), and return the motion vectors of the frame.
    pub fn finish(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: Option<&wgpu::TextureView>,
        timer: &PassTimer,
    ) -> Option<&wgpu::TextureView> {
        let (_, vectors, _) = self.targets.as_ref()?;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("motion.depth"),
            layout: &self.depth_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(depth.unwrap_or(&self.no_depth)),
            }],
        });
        let mut pass = self.begin(encoder, "motion.back", timer)?;
        pass.set_pipeline(&self.back);
        pass.set_bind_group(1, &group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        Some(vectors)
    }
}
