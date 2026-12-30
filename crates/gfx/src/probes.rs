//! Light probes ([`ProbeVolume`]): a grid of points that each look around the scene with the
//! scene's own pipelines and keep what light arrives there from each side, so surfaces near
//! a lit red wall turn a little red. Each capture is shaded with the probes of the captures
//! before, so the light bounces once more each time a probe is caught again.
//!
//! A probe renders the frame's meshes into the six faces of a small HDR cube, over the sky or
//! the environment where no mesh is. A fragment pass then folds the cube into an ambient cube:
//! for each of the six axis directions, the light arriving on a surface facing it. Those land in
//! a small texture that the scene shader reads (`scene_ambient_at`), so it runs on WebGL2 too.
//!
//! On a device with [`PROBE_TRACING`] the probes trace rays instead ([`trace`]): all of them
//! each frame, and they also keep how far each direction is open, against light leaking
//! through walls.

mod trace;

use bytemuck::{Pod, Zeroable};

use crate::camera::CameraUniform;
use crate::material::{MeshBatcher, Registries};
use crate::target::Targets;
use crate::timing::PassTimer;
use crate::transform::Mat4;

/// Edge length of each face of a probe's capture, in texels.
const FACE: u32 = 16;
/// Probes in each row of the probe texture.
const ROW: u32 = 256;
/// The most probes a volume can have.
pub const MAX_PROBES: u32 = ROW * 16;
/// The scene bind group's binding of the probe texture.
const BINDING: u32 = 12;
/// Rows of the probe texture that hold their light: six for each probe of a column. As many
/// rows below hold how far each direction is open, for traced probes.
const LIGHT_ROWS: u32 = MAX_PROBES / ROW * 6;

/// The device features with which light probes trace rays instead of drawing the scene around
/// each one: then every probe looks around again each frame, whatever
/// [`ProbeVolume::per_frame`] says, and light no longer leaks through walls. Rays see each
/// instance in its tint only, without its textures or a material's own vertex stage, and pass
/// transparent ones.
///
/// They are experimental in wgpu: ask for them, and for the limits of
/// `wgpu::Limits::using_minimum_supported_acceleration_structure_values`, in your own
/// [`DeviceFactory`](crate::DeviceFactory), with `wgpu::ExperimentalFeatures::enabled()`.
/// [`Graphics::traces_probes`](crate::Graphics::traces_probes) says whether they are on.
pub const PROBE_TRACING: wgpu::Features = wgpu::Features::EXPERIMENTAL_RAY_QUERY
    .union(wgpu::Features::EXPERIMENTAL_RAY_HIT_VERTEX_RETURN);

/// A box of light probes in the world, for [`Lights::probes`](crate::Lights::probes): `counts`
/// probes along each axis, spread evenly over the box `size` around `center`, one in the middle
/// of each cell. Within it the ambient light of meshes is what the probes caught arriving from
/// each side: light bouncing off lit walls and floors, darker where the scene closes in.
///
/// Each frame [`Self::per_frame`] probes look around again, with the meshes drawn in the
/// frame's first flush, so the light follows moving lights and objects with a delay. The probes
/// are coarse: space them about as far apart as the scene's rooms and pillars are wide. Keep
/// them out of walls (a probe inside one sees only its dark inside) and the box over open
/// space; light can leak through a wall thinner than a cell. With [`PROBE_TRACING`] all of
/// them look around each frame, and light keeps to its side of a wall.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ProbeVolume {
    pub center: [f32; 3],
    /// Extent of the box along each axis; the sign is ignored.
    pub size: [f32; 3],
    /// Probes along each axis, at least 1, at most [`MAX_PROBES`] in all.
    pub counts: [u32; 3],
    /// Scales the light they caught.
    pub intensity: f32,
    /// How many probes look around again each frame. Each draws the frame's meshes six times
    /// into a tiny target: cheap per probe, but it adds up in a scene of many meshes.
    pub per_frame: u32,
}

impl ProbeVolume {
    /// `counts` probes along each axis over the box `size` around `center`, one looking around
    /// again each frame.
    pub const fn new(center: [f32; 3], size: [f32; 3], counts: [u32; 3]) -> Self {
        Self {
            center,
            size,
            counts,
            intensity: 1.0,
            per_frame: 1,
        }
    }

    /// Scale the light the probes caught; see [`Self::intensity`].
    pub const fn with_intensity(mut self, intensity: f32) -> Self {
        self.intensity = intensity;
        self
    }

    /// How many probes look around each frame; see [`Self::per_frame`].
    pub const fn with_per_frame(mut self, per_frame: u32) -> Self {
        self.per_frame = per_frame;
        self
    }

    /// The lowest corner, the size of a cell and the probes along each axis, with the counts
    /// kept to at least 1 and to [`MAX_PROBES`] in all.
    pub(crate) fn grid(&self) -> ([f32; 3], [f32; 3], [u32; 3]) {
        let mut counts = self.counts.map(|c| c.max(1));
        while counts.iter().product::<u32>() > MAX_PROBES {
            let most = (0..3).max_by_key(|&i| counts[i]).unwrap_or(0);
            counts[most] -= 1;
        }
        let size = self.size.map(|s| s.abs().max(1e-3));
        let cell = std::array::from_fn(|i| size[i] / counts[i] as f32);
        let min = std::array::from_fn(|i| self.center[i] - size[i] * 0.5);
        (min, cell, counts)
    }

    /// Where probe `i` is.
    fn position(&self, i: u32) -> [f32; 3] {
        let (min, cell, [x, y, _]) = self.grid();
        let at = [i % x, i / x % y, i / (x * y)];
        std::array::from_fn(|k| min[k] + (at[k] as f32 + 0.5) * cell[k])
    }

    fn count(&self) -> u32 {
        self.grid().2.iter().product()
    }
}

/// View direction and up vector of each face of a capture, in the order the reduction reads.
const FACES: [([f32; 3], [f32; 3]); 6] = [
    ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ([0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
    ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
    ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
    ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
];

/// The camera of a capture's face, as its uniform holds it: what the materials read
/// (`CameraUniform`) first, then clip space back to directions for the background.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct FaceUniform {
    view_proj: Mat4,
    /// Clip space of the face to the world, around the origin: directions.
    inv_view_proj: Mat4,
}

const SHADER: &str = "
struct Face {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
};

// A triangle over the whole target.
fn probe_full_screen(i: u32) -> vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

// The unit direction through the pixel at `frag` of a face of `size` texels.
fn probe_direction(inv: mat4x4<f32>, frag: vec2<f32>, size: f32) -> vec3<f32> {
    let uv = frag / size;
    let p = inv * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.5, 1.0);
    return normalize(p.xyz / p.w);
}
";

const SKY: &str = "
// What a probe sees in the unit direction `d` where no mesh is: the sky's gradient (its sun is
// the directional light, which the meshes count already), else the environment or the ambient
// light.
fn probe_sky(d: vec3<f32>) -> vec3<f32> {
    if scene.sky_zenith.a > 0.0 {
        return scene_sky_gradient(d, scene.sky_zenith.rgb, scene.sky_horizon.rgb, scene.sky_ground.rgb);
    }
    return scene_reflected(d, 1.0);
}
";

const BACKGROUND: &str = "
@group(0) @binding(0) var<uniform> face: Face;

@vertex
fn vs_back(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return probe_full_screen(i);
}

@fragment
fn fs_back(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(probe_sky(probe_direction(face.inv_view_proj, frag.xy, FACE)), 1.0);
}
";

const REDUCE: &str = "
struct Faces {
    inv_view_proj: array<mat4x4<f32>, 6>,
};
@group(0) @binding(0) var<uniform> faces: Faces;
// The six faces side by side.
@group(0) @binding(1) var captured: texture_2d<f32>;

@vertex
fn vs_reduce(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return probe_full_screen(i);
}

// The light arriving on a surface facing the axis of this row: what the six faces saw,
// weighted by how squarely it comes in and by how much of the sphere each texel covers.
@fragment
fn fs_reduce(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let row = u32(frag.y) % 6u;
    var axis = vec3<f32>(0.0);
    axis[row / 2u] = select(1.0, -1.0, (row & 1u) == 1u);
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var f = 0u; f < 6u; f++) {
        for (var y = 0u; y < u32(FACE); y++) {
            for (var x = 0u; x < u32(FACE); x++) {
                let at = vec2<f32>(f32(x), f32(y)) + 0.5;
                let d = probe_direction(faces.inv_view_proj[f], at, FACE);
                let st = at / FACE * 2.0 - 1.0;
                let solid = pow(1.0 + dot(st, st), -1.5);
                let w = max(dot(d, axis), 0.0) * solid;
                sum += textureLoad(captured, vec2<i32>(i32(f * u32(FACE) + x), i32(y)), 0).rgb * w;
                weight += w;
            }
        }
    }
    return vec4<f32>(sum / max(weight, 1e-6), 1.0);
}
";

/// The frame's targets and pipelines for catching probes, made when a volume first needs them.
struct Capture {
    /// A face, drawn into or resolved into, then copied into `strip`.
    face: wgpu::Texture,
    face_view: wgpu::TextureView,
    /// The six faces side by side: what the reduction reads. Not a texture array: the GL
    /// backend takes a square one of six layers for a cube.
    strip: wgpu::Texture,
    /// Drawn into when multisampled, resolving into `face`.
    msaa: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    face_layout: wgpu::BindGroupLayout,
    /// For each probe caught in a frame, each face's uniform and its groups: for the materials
    /// (the camera's layout) and for the background.
    cameras: Vec<Vec<(wgpu::Buffer, wgpu::BindGroup, wgpu::BindGroup)>>,
    background: wgpu::RenderPipeline,
    reduce: wgpu::RenderPipeline,
    reduce_group: wgpu::BindGroup,
}

/// The probe texture and what fills it.
pub(crate) struct Probes {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    capture: Option<Capture>,
    /// What traces the probes, on a device with [`PROBE_TRACING`].
    tracer: Option<trace::Tracer>,
    /// The volume the texture holds the probes of.
    volume: Option<ProbeVolume>,
    /// Whether the texture still holds the probes of another volume.
    stale: bool,
    /// The probe that looks around next.
    next: u32,
    /// Whether this frame's probes have looked around.
    caught: bool,
}

/// What catching probes draws with: the formats and layouts of the scene's pipelines.
pub(crate) struct CaptureSetup<'a> {
    pub camera_bgl: &'a wgpu::BindGroupLayout,
    pub scene_bgl: &'a wgpu::BindGroupLayout,
    pub format: wgpu::TextureFormat,
    pub depth_format: wgpu::TextureFormat,
    pub sample_count: u32,
    pub reversed_z: bool,
}

impl Probes {
    /// The probe texture, and on a device with [`PROBE_TRACING`] what traces them with the
    /// scene's bind group layout `scene_bgl`.
    pub fn new(device: &wgpu::Device, scene_bgl: &wgpu::BindGroupLayout) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("probes"),
            size: wgpu::Extent3d {
                width: ROW,
                height: LIGHT_ROWS * 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: crate::hdr::HDR_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self {
            view: texture.create_view(&Default::default()),
            texture,
            capture: None,
            tracer: trace::supported(device).then(|| trace::Tracer::new(device, scene_bgl)),
            volume: None,
            stale: false,
            next: 0,
            caught: false,
        }
    }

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

    /// The scene bind group's entry for [`Self::layout_entry`]; the texture never changes.
    pub fn bind_group_entry(&self) -> wgpu::BindGroupEntry<'_> {
        wgpu::BindGroupEntry {
            binding: BINDING,
            resource: wgpu::BindingResource::TextureView(&self.view),
        }
    }

    /// Whether the probes trace rays; see [`PROBE_TRACING`].
    pub fn traced(&self) -> bool {
        self.tracer.is_some()
    }

    /// Start a frame lit by `volume`: a new volume starts from no probes caught.
    pub fn prepare(&mut self, volume: Option<&ProbeVolume>) {
        self.caught = volume.is_none();
        let moved = |old: &ProbeVolume, new: &ProbeVolume| old.grid() != new.grid();
        match (self.volume.as_ref(), volume) {
            (Some(old), Some(new)) if !moved(old, new) => {}
            (_, Some(_)) => {
                self.stale = self.volume.is_some();
                self.next = 0;
            }
            (_, None) => {}
        }
        if volume.is_some() {
            self.volume = volume.copied();
        }
    }

    /// Let the frame's next probes look around at what `meshes` holds and fold what they saw
    /// into the probe texture, shading with `scene`.
    #[allow(clippy::too_many_arguments)]
    pub fn catch(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        encoder: &mut wgpu::CommandEncoder,
        setup: &CaptureSetup<'_>,
        meshes: (&mut MeshBatcher, Registries<'_>),
        (scene, eye, view_proj): (&wgpu::BindGroup, [f32; 3], &Mat4),
        timer: &PassTimer,
    ) {
        let Some(volume) = self.volume else {
            return;
        };
        if std::mem::take(&mut self.stale) {
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("probes.clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            }));
        }
        let (batcher, registries) = meshes;
        if self.caught || batcher.is_empty() {
            return;
        }
        self.caught = true;
        if let Some(tracer) = self.tracer.as_mut() {
            tracer.trace(
                (device, queue),
                encoder,
                (batcher, registries.meshes),
                scene,
                &volume,
                &self.texture,
            );
            return;
        }
        let count = volume.count();
        let per_frame = volume.per_frame.clamp(1, count) as usize;
        let capture = self
            .capture
            .get_or_insert_with(|| Capture::new(device, setup, &self.texture));
        capture.ensure_cameras(device, setup, per_frame);
        for slot in 0..per_frame {
            let probe = self.next % count;
            self.next = (probe + 1) % count;
            let eye_at = volume.position(probe);
            capture.write_cameras(queue, slot, eye_at, setup.reversed_z);
            for face in 0..6 {
                let (_, camera, back) = &capture.cameras[slot][face];
                let targets = Targets {
                    color: capture.msaa.as_ref().unwrap_or(&capture.face_view),
                    resolve: capture.msaa.as_ref().map(|_| &capture.face_view),
                    depth: Some(&capture.depth),
                };
                let far = crate::target::depth_clear(setup.reversed_z);
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("probes.capture"),
                    color_attachments: &[Some(
                        targets.color_attachment(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)),
                    )],
                    depth_stencil_attachment: targets.depth_attachment(wgpu::LoadOp::Clear(far)),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&capture.background);
                pass.set_bind_group(0, back, &[]);
                pass.set_bind_group(1, scene, &[]);
                pass.draw(0..3, 0..1);
                pass.set_bind_group(0, camera, &[]);
                batcher.record_all(
                    (device, queue),
                    &mut pass,
                    registries,
                    (eye, view_proj),
                    setup.format,
                );
                drop(pass);
                encoder.copy_texture_to_texture(
                    capture.face.as_image_copy(),
                    wgpu::TexelCopyTextureInfo {
                        origin: wgpu::Origin3d {
                            x: face as u32 * FACE,
                            y: 0,
                            z: 0,
                        },
                        ..capture.strip.as_image_copy()
                    },
                    wgpu::Extent3d {
                        width: FACE,
                        height: FACE,
                        depth_or_array_layers: 1,
                    },
                );
            }
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("probes.reduce"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: timer.writes("probes.reduce"),
                ..Default::default()
            });
            let (x, y) = (probe % ROW, probe / ROW * 6);
            pass.set_viewport(x as f32, y as f32, 1.0, 6.0, 0.0, 1.0);
            pass.set_scissor_rect(x, y, 1, 6);
            pass.set_pipeline(&capture.reduce);
            pass.set_bind_group(0, &capture.reduce_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// The camera of `face` of a capture at `eye`, and that of the same face around the origin.
fn face_cameras(face: usize, eye: [f32; 3], reversed_z: bool) -> (Mat4, Mat4) {
    let (dir, up) = FACES[face];
    let camera = |eye: [f32; 3]| {
        let mut camera = crate::Camera3D::new(1.0);
        camera.eye = eye;
        camera.target = std::array::from_fn(|i| eye[i] + dir[i]);
        camera.up = up;
        camera.fov_y = std::f32::consts::FRAC_PI_2;
        camera.near = 0.05;
        camera.far = if reversed_z { f32::INFINITY } else { 1000.0 };
        crate::post::SceneCamera::new(&camera, reversed_z, None)
    };
    (camera(eye).view_proj, camera([0.0; 3]).inv_view_proj)
}

impl Capture {
    fn new(device: &wgpu::Device, setup: &CaptureSetup<'_>, probes: &wgpu::Texture) -> Self {
        let texture = |label, width, samples, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height: FACE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let face = texture(
            "probes.face",
            FACE,
            1,
            setup.format,
            attachment | wgpu::TextureUsages::COPY_SRC,
        );
        let strip = texture(
            "probes.faces",
            FACE * 6,
            1,
            setup.format,
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let msaa = (setup.sample_count > 1).then(|| {
            texture(
                "probes.msaa",
                FACE,
                setup.sample_count,
                setup.format,
                attachment,
            )
            .create_view(&Default::default())
        });
        let depth = texture(
            "probes.depth",
            FACE,
            setup.sample_count,
            setup.depth_format,
            attachment,
        )
        .create_view(&Default::default());

        let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let face_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("probes.face"),
            entries: &[uniform(0, wgpu::ShaderStages::FRAGMENT)],
        });
        let reduce_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("probes.reduce"),
            entries: &[
                uniform(0, wgpu::ShaderStages::FRAGMENT),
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
        let directions: Vec<Mat4> = (0..6)
            .map(|face| face_cameras(face, [0.0; 3], setup.reversed_z).1)
            .collect();
        let directions = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("probes.directions"),
                contents: bytemuck::cast_slice(&directions),
                usage: wgpu::BufferUsages::UNIFORM,
            },
        );
        let reduce_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("probes.reduce"),
            layout: &reduce_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: directions.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &strip.create_view(&Default::default()),
                    ),
                },
            ],
        });

        let size = format!("const FACE: f32 = {FACE}.0;\n");
        let module = |label, source: &[&str]| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.concat().into()),
            })
        };
        let background = module(
            "probes.background",
            &[&size, crate::SCENE_WGSL, SHADER, SKY, BACKGROUND],
        );
        let reduce = module("probes.reduce", &[&size, SHADER, REDUCE]);
        let pipeline = |module: &wgpu::ShaderModule,
                        entries: (&str, &str),
                        groups: &[Option<&wgpu::BindGroupLayout>],
                        (format, depth, samples): (
            wgpu::TextureFormat,
            Option<wgpu::TextureFormat>,
            u32,
        )| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("probes"),
                bind_group_layouts: groups,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("probes"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(entries.0),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entries.1),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: depth.map(crate::target::no_write_depth),
                multisample: crate::target::multisample(samples),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            background: pipeline(
                &background,
                ("vs_back", "fs_back"),
                &[Some(&face_layout), Some(setup.scene_bgl)],
                (setup.format, Some(setup.depth_format), setup.sample_count),
            ),
            reduce: pipeline(
                &reduce,
                ("vs_reduce", "fs_reduce"),
                &[Some(&reduce_layout)],
                (probes.format(), None, 1),
            ),
            reduce_group,
            face_view: face.create_view(&Default::default()),
            face,
            strip,
            msaa,
            depth,
            face_layout,
            cameras: Vec::new(),
        }
    }

    /// Have uniforms for `slots` probes caught in one frame.
    fn ensure_cameras(&mut self, device: &wgpu::Device, setup: &CaptureSetup<'_>, slots: usize) {
        while self.cameras.len() < slots {
            let faces = (0..6)
                .map(|_| {
                    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("probes.camera"),
                        size: size_of::<FaceUniform>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let group = |layout, size: usize| {
                        device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("probes.camera"),
                            layout,
                            entries: &[wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(size as u64),
                                }),
                            }],
                        })
                    };
                    let camera = group(setup.camera_bgl, size_of::<CameraUniform>());
                    let back = group(&self.face_layout, size_of::<FaceUniform>());
                    (buffer, camera, back)
                })
                .collect();
            self.cameras.push(faces);
        }
    }

    /// Point the faces of `slot` from `eye`.
    fn write_cameras(&self, queue: &wgpu::Queue, slot: usize, eye: [f32; 3], reversed_z: bool) {
        for (face, (buffer, ..)) in self.cameras[slot].iter().enumerate() {
            let (view_proj, inv_view_proj) = face_cameras(face, eye, reversed_z);
            let uniform = FaceUniform {
                view_proj,
                inv_view_proj,
            };
            queue.write_buffer(buffer, 0, bytemuck::bytes_of(&uniform));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box given with a negative size is the same box: the sign of the size is ignored.
    #[test]
    fn the_sign_of_the_size_is_ignored() {
        let volume = ProbeVolume::new([1.0, 2.0, 3.0], [6.0, 4.0, 6.0], [3, 2, 3]);
        let flipped = ProbeVolume {
            size: [-6.0, 4.0, -6.0],
            ..volume
        };
        assert_eq!(flipped.grid(), volume.grid());
        assert_eq!(volume.grid().0, [-2.0, 0.0, 0.0]);
        assert_eq!(volume.position(0), [-1.0, 1.0, 1.0]);
    }
}
