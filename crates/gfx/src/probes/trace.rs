//! Light probes caught by tracing rays ([`super::PROBE_TRACING`]) instead of drawing the scene
//! around each one. Every probe traces each frame: from each of its six directions, rays spread
//! over the half of the sphere around it. Where a ray meets a mesh, the light leaving that
//! place is the instance's tint times what arrives there: the directional light, if a second
//! ray towards it is not blocked, the point lights, and what the probes caught the frame before,
//! which is how the light bounces on. Where it meets none, the sky or the environment.
//!
//! The rays also measure how far each direction is open. The scene shader uses that to keep a
//! probe's light off surfaces it cannot see, so light does not leak through walls.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

use super::{LIGHT_ROWS, ProbeVolume, ROW};
use crate::material::MeshBatcher;
use crate::mesh::{DrawnInstance, MeshId, MeshRegistry, MeshVertex};

/// Rays each probe traces into each of its six directions.
const RAYS: u32 = 64;

/// The trace pass's uniform.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct TraceUniform {
    /// x: probes in the volume; y: rays per direction.
    counts: [u32; 4],
    /// x: the farthest depth the probes keep.
    reach: [f32; 4],
}

const SHADER: &str = "
struct Trace {
    counts: vec4<u32>,
    reach: vec4<f32>,
};
@group(0) @binding(0) var<uniform> trace: Trace;
@group(0) @binding(1) var trace_scene: acceleration_structure<vertex_return>;
// The linear tint of each instance in `trace_scene`, by its custom data.
@group(0) @binding(2) var<storage, read> trace_albedo: array<vec4<f32>>;

struct TraceOut {
    @location(0) light: vec4<f32>,
    // x: mean depth along the direction; y: mean of its square.
    @location(1) depth: vec4<f32>,
};

// How far a ray goes, and the light coming back along it.
struct TraceHit {
    t: f32,
    light: vec3<f32>,
};

// Whether nothing is in the way from `origin` along the unit direction `d`.
fn trace_open(origin: vec3<f32>, d: vec3<f32>) -> bool {
    var q: ray_query<vertex_return>;
    rayQueryInitialize(&q, trace_scene, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, 0xffu, 0.0, 1e4, origin, d));
    rayQueryProceed(&q);
    return rayQueryGetCommittedIntersection(&q).kind == RAY_QUERY_INTERSECTION_NONE;
}

// The light arriving at `world` on a surface facing `n` (unit length): the directional light
// where nothing blocks it, the point lights, and what the probes caught there before.
fn trace_light(world: vec3<f32>, n: vec3<f32>, t: f32) -> vec3<f32> {
    var light = scene_points_light(world, n) + scene_ambient_at(world, n);
    let l = scene.dir_direction.xyz;
    let facing = dot(n, l);
    if facing > 0.0 && trace_open(world + n * max(1e-3, t * 1e-4), l) {
        light += scene.dir_color.rgb * facing;
    }
    return light;
}

// What the ray from `origin` along the unit direction `d` meets first.
fn trace_ray(origin: vec3<f32>, d: vec3<f32>) -> TraceHit {
    var q: ray_query<vertex_return>;
    rayQueryInitialize(&q, trace_scene, RayDesc(RAY_FLAG_NONE, 0xffu, 0.01, 1e4, origin, d));
    rayQueryProceed(&q);
    let hit = rayQueryGetCommittedIntersection(&q);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        return TraceHit(-1.0, probe_sky(d));
    }
    let p = getCommittedHitVertexPositions(&q);
    let m = hit.object_to_world;
    let a = m * vec4<f32>(p[0], 1.0);
    let across = cross(m * vec4<f32>(p[1], 1.0) - a, m * vec4<f32>(p[2], 1.0) - a);
    // Both sides of a triangle are surfaces: the one the ray comes from is lit.
    var n = -d;
    if dot(across, across) > 1e-20 {
        n = normalize(across);
        n = select(n, -n, dot(n, d) > 0.0);
    }
    let albedo = trace_albedo[hit.instance_custom_data].rgb;
    return TraceHit(hit.t, albedo * trace_light(origin + d * hit.t, n, hit.t));
}

@vertex
fn vs_trace(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return probe_full_screen(i);
}

// For a probe and one of its six directions, as the probe texture lays them out: the light
// arriving on a surface facing it, and how far it is open, from rays spread over the half of the
// sphere around it as densely as light from there counts on such a surface.
@fragment
fn fs_trace(@builtin(position) frag: vec4<f32>) -> TraceOut {
    let probe = u32(frag.x) + u32(frag.y) / 6u * 256u;
    if probe >= trace.counts.x {
        discard;
    }
    let row = u32(frag.y) % 6u;
    var axis = vec3<f32>(0.0);
    axis[row / 2u] = select(1.0, -1.0, (row & 1u) == 1u);
    let counts = scene.probes_counts.xyz;
    let at = vec3<u32>(probe % counts.x, probe / counts.x % counts.y, probe / (counts.x * counts.y));
    let origin = scene.probes_min.xyz + (vec3<f32>(at) + 0.5) * scene.probes_cell.xyz;
    let u = normalize(cross(axis, select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(axis.x) > 0.5)));
    let v = cross(axis, u);
    let rays = trace.counts.y;
    var light = vec3<f32>(0.0);
    // How far along the axis the rays near it get before they meet a mesh: a wall across the
    // axis gives its distance for each, a floor or a ceiling along it none.
    var depth = vec2<f32>(0.0);
    var near = 0.0;
    for (var k = 0u; k < rays; k++) {
        let s = (f32(k) + 0.5) / f32(rays);
        let r = sqrt(s);
        let phi = f32(k) * 2.39996323;
        let up = sqrt(1.0 - s);
        let hit = trace_ray(origin, u * (r * cos(phi)) + v * (r * sin(phi)) + axis * up);
        light += hit.light;
        if up > 0.95 {
            let along = select(trace.reach.x, min(hit.t * up, trace.reach.x), hit.t >= 0.0);
            depth += vec2<f32>(along, along * along);
            near += 1.0;
        }
    }
    return TraceOut(vec4<f32>(light / f32(rays), 1.0), vec4<f32>(depth / max(near, 1.0), 0.0, 1.0));
}
";

/// What tracing probes keeps between frames.
pub(super) struct Tracer {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    /// What the trace pass draws, laid out as the top and bottom halves of the probe texture,
    /// which it reads while it draws: copied there after.
    light: wgpu::Texture,
    depth: wgpu::Texture,
    tlas: Option<wgpu::Tlas>,
    /// How many of the instances of `tlas` the last frame set.
    used: usize,
    albedo: wgpu::Buffer,
    /// The tints of `albedo` there is room for.
    albedo_capacity: usize,
    /// Each traced mesh's acceleration structure, with the revision of its vertices it holds.
    blas: HashMap<MeshId, (wgpu::Blas, u32)>,
}

/// Whether `device` traces probes: it has [`super::PROBE_TRACING`] and room for an
/// acceleration structure in a shader.
pub(super) fn supported(device: &wgpu::Device) -> bool {
    device.features().contains(super::PROBE_TRACING)
        && device.limits().max_acceleration_structures_per_shader_stage > 0
}

/// The 3 by 4 row-major affine transform of the column-major `model`.
fn affine(model: &crate::transform::Mat4) -> [f32; 12] {
    std::array::from_fn(|i| model[i % 4][i / 4])
}

/// The linear tint of `instance`, whose colour is sRGB.
fn linear_tint(instance: &DrawnInstance) -> [f32; 4] {
    let [r, g, b, a] = instance.color;
    let linear = |c: f32| crate::graphics::srgb_to_linear(c) as f32;
    [linear(r), linear(g), linear(b), a]
}

impl Tracer {
    pub fn new(device: &wgpu::Device, scene_bgl: &wgpu::BindGroupLayout) -> Self {
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("probes.trace"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: fragment,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: fragment,
                    ty: wgpu::BindingType::AccelerationStructure {
                        vertex_return: true,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: fragment,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let source = [
            "enable wgpu_ray_query;\nenable wgpu_ray_query_vertex_return;\n",
            &format!("const FACE: f32 = {}.0;\n", super::FACE),
            crate::SCENE_WGSL,
            super::SHADER,
            super::SKY,
            SHADER,
        ]
        .concat();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("probes.trace"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("probes.trace"),
            bind_group_layouts: &[Some(&layout), Some(scene_bgl)],
            immediate_size: 0,
        });
        let target = Some(wgpu::ColorTargetState::from(crate::hdr::HDR_FORMAT));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("probes.trace"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_trace"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_trace"),
                compilation_options: Default::default(),
                targets: &[target.clone(), target],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let half = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: ROW,
                    height: LIGHT_ROWS,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: crate::hdr::HDR_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        Self {
            layout,
            pipeline,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("probes.trace"),
                size: size_of::<TraceUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            light: half("probes.traced_light"),
            depth: half("probes.traced_depth"),
            tlas: None,
            used: 0,
            albedo: albedo_buffer(device, 1),
            albedo_capacity: 1,
            blas: HashMap::new(),
        }
    }

    /// Trace every probe of `volume` against the meshes queued in `batcher` and put what they
    /// caught into `probes`, shading with `scene`. Returns `false`, leaving `probes` as it was,
    /// when none of them is there to trace.
    #[allow(clippy::too_many_arguments)]
    pub fn trace(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        (batcher, meshes): (&MeshBatcher, &MeshRegistry),
        scene: &wgpu::BindGroup,
        volume: &ProbeVolume,
        probes: &wgpu::Texture,
    ) -> bool {
        // Instance numbers are 24 bits.
        let limit = (device.limits().max_tlas_instance_count as usize).min(1 << 24);
        let drawn = batcher.traced().filter(|(id, _)| {
            meshes
                .map
                .get(id)
                .is_some_and(|m| m.index_count >= 3 && m.vertex_count > 0)
        });
        let instances: Vec<(MeshId, &DrawnInstance)> = drawn.take(limit).collect();
        if instances.is_empty() {
            return false;
        }

        // An acceleration structure for each mesh that has none of its vertices as they are.
        self.blas.retain(|id, _| meshes.map.contains_key(id));
        let mut built = Vec::new();
        for &(id, _) in &instances {
            let mesh = &meshes.map[&id];
            if self.blas.get(&id).is_some_and(|(_, r)| *r == mesh.revision) {
                continue;
            }
            let size = wgpu::BlasTriangleGeometrySizeDescriptor {
                vertex_format: wgpu::VertexFormat::Float32x3,
                vertex_count: mesh.vertex_count as u32,
                index_format: Some(mesh.index_format),
                index_count: Some(mesh.index_count),
                flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
            };
            let blas = device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: Some("probes.blas"),
                    flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                        | wgpu::AccelerationStructureFlags::ALLOW_RAY_HIT_VERTEX_RETURN,
                    update_mode: wgpu::AccelerationStructureUpdateMode::Build,
                },
                wgpu::BlasGeometrySizeDescriptors::Triangles {
                    descriptors: vec![size.clone()],
                },
            );
            self.blas.insert(id, (blas, mesh.revision));
            built.push((id, size));
        }
        let blas = &self.blas;
        let entries: Vec<_> = built
            .iter()
            .map(|(id, size)| {
                let mesh = &meshes.map[id];
                wgpu::BlasBuildEntry {
                    blas: &blas[id].0,
                    geometry: wgpu::BlasGeometries::TriangleGeometries(vec![
                        wgpu::BlasTriangleGeometry {
                            size,
                            vertex_buffer: &mesh.vertex_buf,
                            first_vertex: 0,
                            vertex_stride: size_of::<MeshVertex>() as u64,
                            index_buffer: Some(&mesh.index_buf),
                            first_index: Some(0),
                            transform_buffer: None,
                            transform_buffer_offset: None,
                        },
                    ]),
                }
            })
            .collect();

        // The instances, each numbered for its tint.
        let count = instances.len();
        if self.tlas.as_ref().is_none_or(|t| t.get().len() < count) {
            let max = count.next_power_of_two().clamp(64, limit.max(count));
            self.tlas = Some(device.create_tlas(&wgpu::CreateTlasDescriptor {
                label: Some("probes.tlas"),
                max_instances: max as u32,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                    | wgpu::AccelerationStructureFlags::ALLOW_RAY_HIT_VERTEX_RETURN,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            }));
            self.used = 0;
        }
        let Some(tlas) = self.tlas.as_mut() else {
            return false;
        };
        for (i, (id, instance)) in instances.iter().enumerate() {
            let at = affine(&instance.model);
            tlas[i] = Some(wgpu::TlasInstance::new(
                &blas[id].0,
                at,
                i as u32,
                0xff,
                0,
                wgpu::AccelerationStructureInstanceFlags::empty(),
            ));
        }
        for i in count..self.used {
            tlas[i] = None;
        }
        self.used = count;
        if count > self.albedo_capacity {
            self.albedo_capacity = count.next_power_of_two();
            self.albedo = albedo_buffer(device, self.albedo_capacity);
        }
        let tints: Vec<[f32; 4]> = instances.iter().map(|(_, i)| linear_tint(i)).collect();
        queue.write_buffer(&self.albedo, 0, bytemuck::cast_slice(&tints));
        encoder.build_acceleration_structures(entries.iter(), std::iter::once(&*tlas));

        let (_, cell, counts) = volume.grid();
        let probes_count = counts.iter().product::<u32>();
        let uniform = TraceUniform {
            counts: [probes_count, RAYS, 0, 0],
            // Farther than any place a probe lights, kept short for the precision of the
            // squares in the half floats of the probe texture.
            reach: [
                4.0 * cell.iter().fold(0.0_f32, |a, &c| a.max(c)),
                0.0,
                0.0,
                0.0,
            ],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&uniform));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("probes.trace"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: tlas.as_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.albedo.as_entire_binding(),
                },
            ],
        });

        // Six rows of each block of probes, as many blocks as there are probes for.
        let rows = probes_count.div_ceil(ROW) * 6;
        let views = [&self.light, &self.depth].map(|t| t.create_view(&Default::default()));
        let attachment = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("probes.trace"),
            color_attachments: &[attachment(&views[0]), attachment(&views[1])],
            ..Default::default()
        });
        pass.set_scissor_rect(0, 0, ROW, rows);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.set_bind_group(1, scene, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        for (from, y) in [(&self.light, 0), (&self.depth, LIGHT_ROWS)] {
            encoder.copy_texture_to_texture(
                from.as_image_copy(),
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x: 0, y, z: 0 },
                    ..probes.as_image_copy()
                },
                wgpu::Extent3d {
                    width: ROW,
                    height: rows,
                    depth_or_array_layers: 1,
                },
            );
        }
        true
    }
}

/// A buffer of `capacity` tints.
fn albedo_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probes.albedo"),
        size: (capacity * size_of::<[f32; 4]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows of the affine transform are those of the model matrix, whose columns it holds.
    #[test]
    fn the_affine_transform_is_the_model_matrix_by_rows() {
        let model = crate::transform::mul(
            &crate::transform::translation([1.0, 2.0, 3.0]),
            &crate::transform::scale([4.0, 5.0, 6.0]),
        );
        assert_eq!(
            affine(&model),
            [4.0, 0.0, 0.0, 1.0, 0.0, 5.0, 0.0, 2.0, 0.0, 0.0, 6.0, 3.0]
        );
    }
}
