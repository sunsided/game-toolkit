//! Ambient occlusion and contact shadows from the depth of the scene's opaque meshes
//! ([`crate::Lights::occlusion`]).
//!
//! Before the scene's meshes are shaded, a depth prepass draws the opaque ones with their own
//! vertex stages into a depth buffer of its own. A pass over it then finds, per pixel, how much
//! of the sky around the surface the geometry nearby shuts out (ground-truth ambient
//! occlusion: the horizons along two slices through the view direction, cosine-weighted), and
//! marches a short ray towards the directional light through the depth for the small shadows
//! that the shadow maps are too coarse for. A depth-aware 4x4 blur takes out the noise of the
//! 4x4 pattern the slices and steps turn by. The scene's shaders read the result at binding 13
//! of the scene group (`scene_occlusion_at`): the ambient light by the first, the directional
//! light by the second, and only on the surface the pixel shows, so lights are not darkened
//! wholesale as by an effect over the finished picture.

use std::cell::Cell;

use bytemuck::{Pod, Zeroable};

use crate::timing::PassTimer;
use crate::transform::Mat4;

/// Format of the prepass's depth.
pub(crate) const PREPASS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Format of the result: ambient occlusion, contact shadow, the depth before the eye they
/// hold for, and 1.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Binding of the result in the scene group.
const BINDING: u32 = 13;

/// Ambient occlusion and contact shadows ([`crate::Lights::occlusion`]): the darkening of
/// creases, corners and the ground under things, where the ambient light cannot reach, and
/// small shadows where things meet the ground that the shadow maps are too coarse for. Both
/// come from the depth of the opaque meshes the camera sees, so what it does not see casts
/// neither. Needs HDR and a depth buffer.
///
/// ```ignore
/// gfx.lights.occlusion = Some(Occlusion::new(0.5).with_contact_shadows(0.3));
/// ```
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Occlusion {
    /// How far around a point other surfaces shut out its ambient light, in world units:
    /// about the size of the creases to darken.
    pub radius: f32,
    /// How dark the occlusion gets: 1 as found, more for darker.
    pub intensity: f32,
    /// How far a contact shadow reaches from a surface towards the directional light, in
    /// world units; 0 for none.
    pub contact_shadows: f32,
}

impl Occlusion {
    /// Ambient occlusion over `radius` world units, without contact shadows.
    pub const fn new(radius: f32) -> Self {
        Self {
            radius,
            intensity: 1.0,
            contact_shadows: 0.0,
        }
    }

    /// The same, `intensity` times as dark (see [`Self::intensity`]).
    #[must_use]
    pub const fn with_intensity(mut self, intensity: f32) -> Self {
        self.intensity = intensity;
        self
    }

    /// The same, with contact shadows `length` world units long.
    #[must_use]
    pub const fn with_contact_shadows(mut self, length: f32) -> Self {
        self.contact_shadows = length;
        self
    }
}

impl Default for Occlusion {
    /// Half a unit of ambient occlusion, a third of one of contact shadows.
    fn default() -> Self {
        Self::new(0.5).with_contact_shadows(0.3)
    }
}

/// What the passes read, as the shader has it. Places are relative to the eye, so that large
/// world positions stay out of `f32`.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Uniform {
    /// From a place relative to the eye to clip space, as the scene is drawn.
    clip_from_rel: Mat4,
    rel_from_clip: Mat4,
    /// The camera's unit axes: right, up (both as on screen) and forward.
    right: [f32; 4],
    up: [f32; 4],
    forward: [f32; 4],
    /// xyz: unit direction towards the directional light; w: length of the contact shadows,
    /// 0 for none.
    light: [f32; 4],
    /// x: radius; y: intensity; z: the depth of the far plane, where no mesh is.
    params: [f32; 4],
    /// xy: size of the targets in pixels.
    size: [f32; 4],
}

const SHADER: &str = "
struct Ao {
    clip_from_rel: mat4x4<f32>,
    rel_from_clip: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    forward: vec4<f32>,
    light: vec4<f32>,
    params: vec4<f32>,
    size: vec4<f32>,
};
@group(0) @binding(0) var<uniform> ao: Ao;
// The prepass's depth for the occlusion pass, its result for the blur.
@group(0) @binding(1) var ao_input: texture_2d<f32>;

const AO_PI: f32 = 3.14159265;
const AO_SLICES: u32 = 2u;
const AO_STEPS: u32 = 6u;
const AO_CONTACT_STEPS: u32 = 12u;
// A 4x4 ordered pattern: each pixel of a 4x4 block turns its slices and steps by another
// sixteenth, which the blur averages out.
const AO_PATTERN: array<u32, 16> = array<u32, 16>(0u, 8u, 2u, 10u, 12u, 4u, 14u, 6u, 3u, 11u, 1u, 9u, 15u, 7u, 13u, 5u);

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

// The place pixel `p` shows, relative to the eye, with w 1; all zeros where no mesh is or
// off the target.
fn ao_place(p: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(ao.size.xy);
    if any(p < vec2<i32>(0)) || any(p >= size) {
        return vec4<f32>(0.0);
    }
    let d = textureLoad(ao_input, p, 0).x;
    if d == ao.params.z {
        return vec4<f32>(0.0);
    }
    let uv = (vec2<f32>(p) + 0.5) / ao.size.xy;
    let c = ao.rel_from_clip * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, d, 1.0);
    return vec4<f32>(c.xyz / c.w, 1.0);
}

// The step from `p` along an axis of the screen, to the neighbour on the same surface: the
// one nearer in depth of `before` and `after`.
fn ao_slope(p: vec3<f32>, before: vec4<f32>, after: vec4<f32>) -> vec3<f32> {
    let f = ao.forward.xyz;
    let b = select(1e30, abs(dot(p - before.xyz, f)), before.w > 0.0);
    let a = select(1e30, abs(dot(after.xyz - p, f)), after.w > 0.0);
    if b < a {
        return p - before.xyz;
    }
    return after.xyz - p;
}

// The visible share of the sky around `p` (normal `n`, towards the eye `v`): integrated over
// the horizons that the depth around it holds in each slice.
fn ao_visibility(frag: vec2<f32>, p: vec3<f32>, n: vec3<f32>, v: vec3<f32>, noise: vec2<f32>) -> f32 {
    // The radius on screen, in pixels.
    let c0 = ao.clip_from_rel * vec4<f32>(p, 1.0);
    let c1 = ao.clip_from_rel * vec4<f32>(p + ao.right.xyz * ao.params.x, 1.0);
    let reach = min(abs(c1.x / c1.w - c0.x / c0.w) * 0.5 * ao.size.x, 0.15 * ao.size.y);
    if reach < 1.0 {
        return 1.0;
    }
    // Samples fade out over the outer part of the radius.
    let falloff = 0.6 * ao.params.x;
    let fade_mul = -1.0 / falloff;
    let fade_add = ao.params.x / falloff;
    var visible = 0.0;
    for (var s = 0u; s < AO_SLICES; s++) {
        let phi = (f32(s) + noise.x) * AO_PI / f32(AO_SLICES);
        let omega = vec2<f32>(cos(phi), sin(phi));
        // On screen +y is down.
        let dir = ao.right.xyz * omega.x - ao.up.xyz * omega.y;
        let ortho = dir - dot(dir, v) * v;
        let axis = normalize(cross(ortho, v));
        let pn = n - axis * dot(n, axis);
        let pn_len = length(pn);
        let cos_n = clamp(dot(pn, v) / max(pn_len, 1e-4), 0.0, 1.0);
        let angle_n = select(-1.0, 1.0, dot(ortho, pn) >= 0.0) * acos(cos_n);
        // The lowest horizons are the surface's own tangent.
        let low_pos = cos(angle_n + AO_PI * 0.5);
        let low_neg = cos(angle_n - AO_PI * 0.5);
        var h_pos = low_pos;
        var h_neg = low_neg;
        for (var k = 0u; k < AO_STEPS; k++) {
            let t = (f32(k) + noise.y) / f32(AO_STEPS);
            let offset = omega * max(t * t * reach, f32(k) + 1.0);
            let pos = ao_place(vec2<i32>(floor(frag + offset)));
            if pos.w > 0.0 {
                let d = pos.xyz - p;
                let len = length(d);
                let w = clamp(len * fade_mul + fade_add, 0.0, 1.0);
                h_pos = max(h_pos, mix(low_pos, dot(d, v) / max(len, 1e-6), w));
            }
            let neg = ao_place(vec2<i32>(floor(frag - offset)));
            if neg.w > 0.0 {
                let d = neg.xyz - p;
                let len = length(d);
                let w = clamp(len * fade_mul + fade_add, 0.0, 1.0);
                h_neg = max(h_neg, mix(low_neg, dot(d, v) / max(len, 1e-6), w));
            }
        }
        let h1 = angle_n + min(acos(clamp(h_pos, -1.0, 1.0)) - angle_n, AO_PI * 0.5);
        let h0 = angle_n + max(-acos(clamp(h_neg, -1.0, 1.0)) - angle_n, -AO_PI * 0.5);
        let sin_n = sin(angle_n);
        let arc0 = (cos_n + 2.0 * h0 * sin_n - cos(2.0 * h0 - angle_n)) * 0.25;
        let arc1 = (cos_n + 2.0 * h1 * sin_n - cos(2.0 * h1 - angle_n)) * 0.25;
        visible += pn_len * (arc0 + arc1);
    }
    return clamp(visible / f32(AO_SLICES), 0.0, 1.0);
}

// 1 where the directional light reaches `p` past what is nearby on screen, 0 where something
// in the depth between them shuts it out.
fn ao_contact(p: vec3<f32>, n: vec3<f32>, depth: f32, jitter: f32) -> f32 {
    let length = ao.light.w;
    let l = ao.light.xyz;
    if length <= 0.0 || dot(n, l) <= 0.0 {
        return 1.0;
    }
    let start = p + n * (0.002 * depth + 0.01 * length);
    for (var k = 0u; k < AO_CONTACT_STEPS; k++) {
        let t = (f32(k) + jitter) / f32(AO_CONTACT_STEPS) * length;
        let q = start + l * t;
        let c = ao.clip_from_rel * vec4<f32>(q, 1.0);
        if c.w <= 0.0 {
            break;
        }
        let uv = vec2<f32>(c.x / c.w * 0.5 + 0.5, 0.5 - c.y * 0.5 / c.w);
        if any(uv < vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0)) {
            break;
        }
        let seen = ao_place(vec2<i32>(uv * ao.size.xy));
        if seen.w == 0.0 {
            continue;
        }
        let at = dot(q, ao.forward.xyz);
        // How far behind what the pixel shows the ray runs: within a thickness, through it.
        let behind = at - dot(seen.xyz, ao.forward.xyz);
        if behind > 0.002 * at + 0.005 && behind < length {
            return smoothstep(0.6 * length, length, t);
        }
    }
    return 1.0;
}

@fragment
fn fs_occlusion(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(frag.xy);
    let centre = ao_place(pixel);
    if centre.w == 0.0 {
        return vec4<f32>(1.0, 1.0, 0.0, 1.0);
    }
    let p = centre.xyz;
    let depth = dot(p, ao.forward.xyz);
    let v = normalize(-p);
    let dx = ao_slope(p, ao_place(pixel - vec2<i32>(1, 0)), ao_place(pixel + vec2<i32>(1, 0)));
    let dy = ao_slope(p, ao_place(pixel - vec2<i32>(0, 1)), ao_place(pixel + vec2<i32>(0, 1)));
    var n = normalize(cross(dy, dx));
    if dot(n, v) < 0.0 {
        n = -n;
    }
    let cell = u32(pixel.x & 3) + u32(pixel.y & 3) * 4u;
    let noise = (vec2<f32>(f32(AO_PATTERN[cell]), f32(AO_PATTERN[(cell * 5u + 3u) & 15u])) + 0.5) / 16.0;
    let visible = pow(ao_visibility(frag.xy, p, n, v, noise), ao.params.y);
    return vec4<f32>(visible, ao_contact(p, n, depth, noise.y), depth, 1.0);
}

// The occlusion averaged over the 4x4 block around the pixel that the pattern repeats in,
// from neighbours of about the same depth.
@fragment
fn fs_blur(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(frag.xy);
    let size = vec2<i32>(ao.size.xy);
    let centre = textureLoad(ao_input, pixel, 0);
    if centre.z == 0.0 {
        return centre;
    }
    var sum = vec2<f32>(0.0);
    var weight = 0.0;
    for (var y = -2; y < 2; y++) {
        for (var x = -2; x < 2; x++) {
            let at = clamp(pixel + vec2<i32>(x, y), vec2<i32>(0), size - 1);
            let s = textureLoad(ao_input, at, 0);
            let w = max(1.0 - abs(s.z - centre.z) / (0.05 * centre.z), 0.0);
            sum += s.xy * w;
            weight += w;
        }
    }
    return vec4<f32>(sum / max(weight, 1e-4), centre.z, 1.0);
}
";

/// The targets of a scene of one size.
struct Targets {
    size: [u32; 2],
    depth: wgpu::TextureView,
    raw: wgpu::TextureView,
    done: wgpu::TextureView,
    /// The texture of `done`, for tests to read.
    #[cfg(all(test, feature = "indexed", not(target_arch = "wasm32")))]
    done_texture: wgpu::Texture,
    /// The uniform and the depth, for the occlusion pass.
    occlusion_group: wgpu::BindGroup,
    /// The uniform and `raw`, for the blur.
    blur_group: wgpu::BindGroup,
}

/// The passes of [`Occlusion`] and what they draw into.
pub(crate) struct Ao {
    uniform: wgpu::Buffer,
    layout: wgpu::BindGroupLayout,
    occlusion: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    /// Bound in the scene group while there are no targets; the shader does not read it then.
    none: wgpu::TextureView,
    targets: Option<Targets>,
    reversed_z: bool,
    /// On for this frame.
    on: bool,
    /// Whether the prepass has cleared its depth this frame.
    begun: Cell<bool>,
}

impl Ao {
    pub fn new(device: &wgpu::Device, reversed_z: bool) -> Self {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("occlusion.uniform"),
            size: size_of::<Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("occlusion.layout"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("occlusion"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("occlusion"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_full"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(FORMAT.into())],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            uniform,
            occlusion: pipeline("fs_occlusion"),
            blur: pipeline("fs_blur"),
            layout,
            none: texture(device, [1, 1], FORMAT, "occlusion.none"),
            targets: None,
            reversed_z,
            on: false,
            begun: Cell::new(false),
        }
    }

    /// The scene group's layout entry for the result.
    pub fn layout_entry() -> wgpu::BindGroupLayoutEntry {
        wgpu::BindGroupLayoutEntry {
            binding: BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }
    }

    /// The scene group's entry for the result.
    pub fn bind_group_entry(&self) -> wgpu::BindGroupEntry<'_> {
        let view = self.targets.as_ref().map_or(&self.none, |t| &t.done);
        wgpu::BindGroupEntry {
            binding: BINDING,
            resource: wgpu::BindingResource::TextureView(view),
        }
    }

    /// Start a frame: on with `settings` for a scene of `size` pixels seen by `camera` (whose
    /// meshes are drawn with `view_proj`), lit from `light` (towards it); off with `None`.
    /// Returns `true` when the targets were made anew, so the scene group must be too.
    pub fn prepare(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        settings: Option<(&Occlusion, [u32; 2])>,
        (camera, view_proj): (&crate::Camera3D, &Mat4),
        light: Option<[f32; 3]>,
    ) -> bool {
        self.begun.set(false);
        let Some((settings, size)) = settings else {
            self.on = false;
            return false;
        };
        self.on = true;
        let [right, up, forward] = axes(camera);
        let mut eye = crate::transform::identity().map(|col| col.map(f64::from));
        eye[3] = [
            f64::from(camera.eye[0]),
            f64::from(camera.eye[1]),
            f64::from(camera.eye[2]),
            1.0,
        ];
        let clip_from_rel = crate::transform::mul_f64(view_proj, &eye);
        let light = light.map_or([0.0; 4], |l| {
            let [x, y, z] = normalize(l);
            [x, y, z, settings.contact_shadows.max(0.0)]
        });
        let uniform = Uniform {
            clip_from_rel,
            rel_from_clip: crate::transform::inverse(&clip_from_rel).unwrap_or_default(),
            right: [right[0], right[1], right[2], 0.0],
            up: [up[0], up[1], up[2], 0.0],
            forward: [forward[0], forward[1], forward[2], 0.0],
            light,
            params: [
                settings.radius.max(1e-4),
                settings.intensity.max(0.0),
                crate::target::depth_clear(self.reversed_z),
                0.0,
            ],
            size: [size[0] as f32, size[1] as f32, 0.0, 0.0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return false;
        }
        let depth = texture(device, size, PREPASS_FORMAT, "occlusion.depth");
        let raw = texture(device, size, FORMAT, "occlusion.raw");
        let group = |input: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("occlusion.group"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(input),
                    },
                ],
            })
        };
        let done = new_texture(device, size, FORMAT, "occlusion.done");
        self.targets = Some(Targets {
            size,
            occlusion_group: group(&depth),
            blur_group: group(&raw),
            done: done.create_view(&Default::default()),
            #[cfg(all(test, feature = "indexed", not(target_arch = "wasm32")))]
            done_texture: done,
            depth,
            raw,
        });
        true
    }

    /// The result, for tests to read.
    #[cfg(all(test, feature = "indexed", not(target_arch = "wasm32")))]
    pub fn texture(&self) -> Option<&wgpu::Texture> {
        self.targets.as_ref().map(|t| &t.done_texture)
    }

    /// Whether the passes run this frame.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// The depth prepass, cleared first in the frame; `None` while off. Its meshes go in with
    /// their prepass pipelines, the scene camera at group 0 and the scene uniform at group 1.
    pub fn begin_prepass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        timer: &PassTimer,
    ) -> Option<wgpu::RenderPass<'e>> {
        let targets = self.targets.as_ref().filter(|_| self.on)?;
        let load = if self.begun.replace(true) {
            wgpu::LoadOp::Load
        } else {
            wgpu::LoadOp::Clear(crate::target::depth_clear(self.reversed_z))
        };
        Some(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("occlusion.prepass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &targets.depth,
                depth_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: timer.writes("occlusion.prepass"),
            occlusion_query_set: None,
            multiview_mask: None,
        }))
    }

    /// Find the occlusion from the prepass's depth, then blur it into the result.
    pub fn finish(&self, encoder: &mut wgpu::CommandEncoder, timer: &PassTimer) {
        let Some(targets) = self.targets.as_ref().filter(|_| self.on) else {
            return;
        };
        let passes = [
            (
                "occlusion.pass",
                &targets.raw,
                &self.occlusion,
                &targets.occlusion_group,
            ),
            (
                "occlusion.blur",
                &targets.done,
                &self.blur,
                &targets.blur_group,
            ),
        ];
        for (label, view, pipeline, group) in passes {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.writes(label),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// A view of a new 2D texture of `size` that passes draw into and read.
fn texture(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    new_texture(device, size, format, label).create_view(&Default::default())
}

/// A new 2D texture of `size` that passes draw into and read.
fn new_texture(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// `v` at unit length; `v` itself if it has none.
fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = v.iter().map(|c| c * c).sum::<f32>().sqrt();
    if len > 0.0 { v.map(|c| c / len) } else { v }
}

/// The camera's right, up and forward, unit length.
fn axes(camera: &crate::Camera3D) -> [[f32; 3]; 3] {
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let forward = normalize(std::array::from_fn(|i| camera.target[i] - camera.eye[i]));
    let right = normalize(cross(forward, camera.up));
    [right, cross(right, forward), forward]
}
