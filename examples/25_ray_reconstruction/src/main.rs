//! DLSS Ray Reconstruction on a path-traced scene, through `dlss_wgpu`.
//!
//! A `PostStage::Scene` effect traces one light path per pixel with wgpu's ray queries, which
//! gives a picture that is mostly noise, and writes what each pixel shows beside it: albedos,
//! normal and roughness, depth, and how it and its reflection moved. Ray Reconstruction
//! turns those into a clean picture of the window's size, from fewer pixels than it has. The
//! toolkit's tonemap, bloom and 2D layers follow as after its own 3D scene.
//!
//! DLSS must create the wgpu instance and device itself, with extra Vulkan extensions:
//! `AppConfig::instance_factory` and `device_factory` let it.
//!
//! Needs an NVIDIA RTX GPU, Vulkan, and to build:
//! - the DLSS SDK matching `dlss_wgpu` (310.9.x, <https://github.com/NVIDIA/DLSS>) in `DLSS_SDK`
//!   (an absolute path),
//! - the Vulkan headers in `VULKAN_SDK` (`/usr` with a distribution's `vulkan-headers`),
//! - clang, for bindgen.
//!
//! ```sh
//! DLSS_SDK=$HOME/dev/sdk/DLSS VULKAN_SDK=/usr cargo run --release
//! ```
//!
//! At run time NGX looks for its library in `$DLSS_SDK/lib/Linux_x86_64/rel` while `DLSS_SDK`
//! is set, and next to the executable; without it the log says why there is no Ray
//! Reconstruction. To run without the variable:
//!
//! ```sh
//! cp $DLSS_SDK/lib/Linux_x86_64/rel/libnvidia-ngx-dlssd.so.* target/release/
//! ```
//!
//! Keys: R toggles Ray Reconstruction, Q changes how many pixels are traced, Space pauses,
//! P saves a screenshot, Esc quits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bytemuck::{Pod, Zeroable};
use dlss_wgpu::ray_reconstruction::{
    DlssRayReconstruction, DlssRayReconstructionDepthMode, DlssRayReconstructionRenderParameters,
    DlssRayReconstructionRoughnessMode, DlssRayReconstructionSpecularGuide,
};
use dlss_wgpu::{DlssFeatureFlags, DlssPerfQualityMode, DlssSdk, FeatureSupport};
use game_toolkit::prelude::*;

/// Identifies the application to NGX; any fixed UUID of the game's own.
const PROJECT_ID: uuid::Uuid = uuid::uuid!("6d1f2a52-3c1b-4f0e-9a57-22d1aa000025");

/// Whether the instance and device came up with the extensions Ray Reconstruction needs.
static RR_SUPPORTED: AtomicBool = AtomicBool::new(true);

/// The images the trace writes, in the order of their bindings from [`FIRST_IMAGE`] on.
const IMAGES: [(&str, wgpu::TextureFormat); 7] = [
    ("rr.color", wgpu::TextureFormat::Rgba16Float),
    ("rr.diffuse", wgpu::TextureFormat::Rgba16Float),
    ("rr.specular", wgpu::TextureFormat::Rgba16Float),
    ("rr.normal", wgpu::TextureFormat::Rgba16Float),
    ("rr.motion", wgpu::TextureFormat::Rgba16Float),
    ("rr.depth", wgpu::TextureFormat::R32Float),
    ("rr.specular_motion", wgpu::TextureFormat::Rgba16Float),
];

/// The binding of the first of [`IMAGES`].
const FIRST_IMAGE: u32 = 3;

/// What a ray meets: `Object` in `trace.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct Object {
    /// Linear base colour and roughness.
    base: [f32; 4],
    /// The light it gives off, and 1 for metal.
    light: [f32; 4],
    /// Middle and radius of a sphere; radius 0 for a box.
    sphere: [f32; 4],
    previous: Mat4,
}

/// An object and where it is.
struct Placed {
    object: Object,
    model: Mat4,
}

impl Placed {
    /// A sphere of `radius` around `middle`.
    fn sphere([x, y, z]: [f32; 3], radius: f32, base: [f32; 4], light: [f32; 4]) -> Self {
        let model = place([x, y, z], [radius; 3]);
        Self {
            object: Object {
                base,
                light,
                sphere: [x, y, z, radius],
                previous: model,
            },
            model,
        }
    }

    /// The unit cube at `model`, where it was at `previous` the frame before.
    fn cuboid([model, previous]: [Mat4; 2], base: [f32; 4], metal: f32) -> Self {
        Self {
            object: Object {
                base,
                light: [0.0, 0.0, 0.0, metal],
                sphere: [0.0; 4],
                previous,
            },
            model,
        }
    }
}

/// The trace's uniform: `View` in `trace.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct View {
    view_proj: Mat4,
    inv_view_proj: Mat4,
    previous_view_proj: Mat4,
    eye: [f32; 4],
    jitter: [f32; 2],
    frame: u32,
    lamps: u32,
}

/// Ray Reconstruction for one window size and mode, and the images it writes and reads.
struct Targets {
    size: [u32; 2],
    rr: Option<DlssRayReconstruction>,
    /// Views of [`IMAGES`], of the size that is traced.
    images: Vec<wgpu::TextureView>,
    /// What Ray Reconstruction makes of them, `size` pixels.
    output: wgpu::TextureView,
}

/// The scene-stage effect: the path tracer, and Ray Reconstruction behind it.
struct PathTracer {
    adapter: wgpu::Adapter,
    /// `None` when Ray Reconstruction is not to be had: the trace then shows as it is.
    sdk: Option<Arc<Mutex<DlssSdk>>>,
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    view: wgpu::Buffer,
    objects: wgpu::Buffer,
    /// The unit cube and the unit sphere.
    shapes: [wgpu::Blas; 2],
    tlas: wgpu::Tlas,
    targets: Option<Targets>,
    /// Whether Ray Reconstruction is to run, and from how many pixels.
    on: bool,
    mode: DlssPerfQualityMode,
    /// The scene of this frame, lamps first.
    placed: Vec<Placed>,
    lamps: u32,
    frame: u32,
    /// Drop the history next run.
    reset: bool,
}

impl PathTracer {
    /// The most objects a scene may have.
    const MAX_OBJECTS: u32 = 64;

    fn new(gfx: &Graphics, sdk: Option<Arc<Mutex<DlssSdk>>>) -> Self {
        let device = gfx.device();
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let mut entries = vec![
            entry(0, buffer(wgpu::BufferBindingType::Uniform)),
            entry(
                1,
                wgpu::BindingType::AccelerationStructure {
                    vertex_return: false,
                },
            ),
            entry(
                2,
                buffer(wgpu::BufferBindingType::Storage { read_only: true }),
            ),
        ];
        entries.extend((FIRST_IMAGE..).zip(IMAGES).map(|(binding, (_, format))| {
            entry(
                binding,
                wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
            )
        }));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rr.trace"),
            entries: &entries,
        });
        let module = device.create_shader_module(wgpu::include_wgsl!("trace.wgsl"));
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rr.trace"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("rr.trace"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let make_buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let max = Self::MAX_OBJECTS;
        Self {
            adapter: gfx.adapter().clone(),
            on: sdk.is_some(),
            sdk,
            layout,
            pipeline,
            view: make_buffer("rr.view", size_of::<View>(), wgpu::BufferUsages::UNIFORM),
            objects: make_buffer(
                "rr.objects",
                max as usize * size_of::<Object>(),
                wgpu::BufferUsages::STORAGE,
            ),
            shapes: [unit_cube(), unit_sphere()].map(|shape| blas(device, gfx.queue(), &shape)),
            tlas: device.create_tlas(&wgpu::CreateTlasDescriptor {
                label: Some("rr.tlas"),
                max_instances: max,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            }),
            targets: None,
            mode: DlssPerfQualityMode::Quality,
            placed: Vec::new(),
            lamps: 0,
            frame: 0,
            reset: true,
        }
    }

    /// Make the images and the Ray Reconstruction context for `pass` unless they fit.
    fn ensure(&mut self, pass: &PostPass<'_>) {
        if self.targets.as_ref().is_some_and(|t| t.size == pass.size) {
            return;
        }
        // Drop the old context before NGX makes the next one.
        self.targets = None;
        let sdk = self.sdk.as_ref().filter(|_| self.on);
        let rr = sdk.and_then(|sdk| {
            DlssRayReconstruction::new(
                pass.size,
                self.mode,
                DlssFeatureFlags::HighDynamicRange | DlssFeatureFlags::LowResolutionMotionVectors,
                DlssRayReconstructionRoughnessMode::Packed,
                DlssRayReconstructionDepthMode::Linear,
                Arc::clone(sdk),
                pass.device,
                pass.queue,
            )
            .inspect_err(|e| log::error!("Ray Reconstruction is off: {e}"))
            .ok()
        });
        self.on = rr.is_some();
        let traced = rr.as_ref().map_or(pass.size, |rr| rr.render_resolution());
        let texture = |label, format, [width, height]: [u32; 2]| {
            let texture = pass.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            texture.create_view(&Default::default())
        };
        self.targets = Some(Targets {
            size: pass.size,
            rr,
            images: IMAGES
                .iter()
                .map(|&(label, format)| texture(label, format, traced))
                .collect(),
            output: texture("rr.output", pass.format, pass.size),
        });
        self.reset = true;
    }

    /// Trace the scene as `camera` sees it into the images of `targets`.
    fn trace(
        &mut self,
        pass: &mut PostPass<'_>,
        camera: &SceneCamera,
        targets: &Targets,
        jitter: [f32; 2],
    ) {
        let objects: Vec<Object> = self.placed.iter().map(|p| p.object).collect();
        pass.queue
            .write_buffer(&self.objects, 0, bytemuck::cast_slice(&objects));
        let [x, y, z] = camera.eye;
        let view = View {
            view_proj: camera.view_proj,
            inv_view_proj: camera.inv_view_proj,
            previous_view_proj: camera.previous_view_proj,
            eye: [x, y, z, 0.0],
            jitter,
            frame: self.frame,
            lamps: self.lamps,
        };
        pass.queue
            .write_buffer(&self.view, 0, bytemuck::bytes_of(&view));

        for i in 0..Self::MAX_OBJECTS as usize {
            self.tlas[i] = self.placed.get(i).map(|placed| {
                let is_sphere = placed.object.sphere[3] > 0.0;
                let mask = if (i as u32) < self.lamps { 2 } else { 1 };
                // 3 by 4, by rows, of the model matrix by columns.
                let affine = std::array::from_fn(|k| placed.model[k % 4][k / 4]);
                let shape = &self.shapes[usize::from(is_sphere)];
                wgpu::TlasInstance::new(shape, affine, i as u32, mask)
            });
        }
        pass.encoder
            .build_acceleration_structures([], std::iter::once(&self.tlas));

        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: self.view.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: self.tlas.as_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: self.objects.as_entire_binding(),
            },
        ];
        entries.extend((FIRST_IMAGE..).zip(&targets.images).map(|(binding, view)| {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            }
        }));
        let group = pass.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rr.trace"),
            layout: &self.layout,
            entries: &entries,
        });
        let size = targets.images[0].texture().size();
        let mut compute = pass
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("rr.trace"),
                timestamp_writes: None,
            });
        compute.set_pipeline(&self.pipeline);
        compute.set_bind_group(0, &group, &[]);
        compute.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
    }

    /// Run Ray Reconstruction on the traced images; `false` when it could not.
    fn reconstruct(
        &mut self,
        pass: &mut PostPass<'_>,
        targets: &mut Targets,
        jitter: [f32; 2],
    ) -> bool {
        let Some(rr) = targets.rr.as_mut() else {
            return false;
        };
        let [
            color,
            diffuse_albedo,
            specular_albedo,
            normals,
            motion_vectors,
            depth,
            specular_motion,
        ] = targets.images.as_slice()
        else {
            unreachable!("one view for each of IMAGES");
        };
        let params = DlssRayReconstructionRenderParameters {
            diffuse_albedo,
            specular_albedo,
            normals,
            roughness: None,
            color,
            depth,
            motion_vectors,
            specular_guide: DlssRayReconstructionSpecularGuide::SpecularMotionVectors(
                specular_motion,
            ),
            transparency_overlay: None,
            color_before_transparency: None,
            screen_space_subsurface_scattering_guide: None,
            depth_of_field_guide: None,
            responsivity_mask: None,
            alpha: None,
            dlss_output_alpha: None,
            dlss_output: &targets.output,
            reset: self.reset,
            jitter_offset: jitter,
            partial_texture_size: None,
            motion_vector_scale: None,
        };
        let commands = match rr.render(params, pass.encoder, &self.adapter) {
            Ok(commands) => commands,
            Err(e) => {
                // Give up on this context rather than fail (and log) every frame.
                log::error!("Ray Reconstruction is off: {e}");
                targets.rr = None;
                self.on = false;
                return false;
            }
        };
        // DLSS's commands must follow the frame's so far in the same submit.
        let after = pass
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rr.after"),
            });
        let before = std::mem::replace(pass.encoder, after);
        pass.queue.submit([before.finish(), commands]);
        self.reset = false;
        true
    }
}

impl PostEffect for PathTracer {
    fn apply(&mut self, pass: &mut PostPass<'_>) {
        let Some(camera) = pass.camera else {
            return;
        };
        self.ensure(pass);
        // Out of `self` for as long as both are needed.
        let Some(mut targets) = self.targets.take() else {
            return;
        };
        let jitter = targets.rr.as_ref().map_or([0.0; 2], |rr| {
            rr.suggested_jitter(self.frame, rr.render_resolution())
        });
        self.trace(pass, &camera, &targets, jitter);
        let done = self.reconstruct(pass, &mut targets, jitter);
        let shown = if done {
            &targets.output
        } else {
            &targets.images[0]
        };
        // A context that failed leaves images smaller than the window: made anew next frame.
        if shown.texture().size() == pass.output.texture().size() {
            pass.encoder.copy_texture_to_texture(
                shown.texture().as_image_copy(),
                pass.output.texture().as_image_copy(),
                shown.texture().size(),
            );
            self.targets = Some(targets);
        }
        self.frame = self.frame.wrapping_add(1);
    }
}

/// Vertices and indices of a triangle mesh.
type Shape = (Vec<[f32; 3]>, Vec<u32>);

/// The cube from -0.5 to 0.5.
fn unit_cube() -> Shape {
    let corner = |i: usize| [0, 1, 2].map(|axis| if i >> axis & 1 == 1 { 0.5 } else { -0.5 });
    let indices = vec![
        0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4, 6,
        1, 3, 5, 3, 7, 5,
    ];
    ((0..8).map(corner).collect(), indices)
}

/// The sphere of radius 1, in enough triangles to look round in a mirror.
fn unit_sphere() -> Shape {
    const AROUND: u32 = 96;
    const DOWN: u32 = 48;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for j in 0..=DOWN {
        let (r, y) = (std::f32::consts::PI * j as f32 / DOWN as f32).sin_cos();
        for i in 0..=AROUND {
            let (s, c) = (std::f32::consts::TAU * i as f32 / AROUND as f32).sin_cos();
            vertices.push([r * c, y, r * s]);
            if i < AROUND && j < DOWN {
                let a = j * (AROUND + 1) + i;
                let b = a + AROUND + 1;
                indices.extend([a, a + 1, b, a + 1, b + 1, b]);
            }
        }
    }
    (vertices, indices)
}

/// Build the acceleration structure of `shape`.
fn blas(device: &wgpu::Device, queue: &wgpu::Queue, (vertices, indices): &Shape) -> wgpu::Blas {
    let buffer = |label, bytes: &[u8]| {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytes);
        buffer
    };
    let vertex_buffer = buffer("rr.vertices", bytemuck::cast_slice(vertices));
    let index_buffer = buffer("rr.indices", bytemuck::cast_slice(indices));
    let size = wgpu::BlasTriangleGeometrySizeDescriptor {
        vertex_format: wgpu::VertexFormat::Float32x3,
        vertex_count: vertices.len() as u32,
        index_format: Some(wgpu::IndexFormat::Uint32),
        index_count: Some(indices.len() as u32),
        flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
    };
    let blas = device.create_blas(
        &wgpu::CreateBlasDescriptor {
            label: Some("rr.blas"),
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        },
        wgpu::BlasGeometrySizeDescriptors::Triangles {
            descriptors: vec![size.clone()],
        },
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.build_acceleration_structures(
        [&wgpu::BlasBuildEntry {
            blas: &blas,
            geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                size: &size,
                vertex_buffer: &vertex_buffer,
                first_vertex: 0,
                vertex_stride: size_of::<[f32; 3]>() as u64,
                index_buffer: Some(&index_buffer),
                first_index: Some(0),
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        }],
        [],
    );
    queue.submit([encoder.finish()]);
    blas
}

/// Model matrix: scale, then translate.
fn place(pos: [f32; 3], scale: [f32; 3]) -> Mat4 {
    transform::mul(&transform::translation(pos), &transform::scale(scale))
}

/// The scene with its turning blocks at `turn`, this frame and the frame before. The lamps
/// come first; also returns how many there are.
fn scene(turn: [f32; 2]) -> (Vec<Placed>, u32) {
    let lamp = |at, radius, light: [f32; 3]| {
        let [r, g, b] = light;
        Placed::sphere(at, radius, [0.0; 4], [r, g, b, 0.0])
    };
    let mut placed = vec![
        lamp([-2.6, 2.9, 0.6], 0.25, [60.0, 34.0, 14.0]),
        lamp([2.8, 2.2, -1.4], 0.2, [14.0, 34.0, 70.0]),
        lamp([0.4, 0.35, 2.6], 0.12, [70.0, 20.0, 40.0]),
    ];
    let lamps = placed.len() as u32;
    let still = |pos, scale| [place(pos, scale); 2];
    let plaster = [0.7, 0.68, 0.64, 0.9];
    placed.extend([
        // A polished floor, two walls, and a mirror on one of them.
        Placed::cuboid(
            still([0.0, -0.1, 0.0], [12.0, 0.2, 12.0]),
            [0.32, 0.3, 0.28, 0.18],
            0.0,
        ),
        Placed::cuboid(still([0.0, 2.0, -4.0], [12.0, 4.0, 0.2]), plaster, 0.0),
        Placed::cuboid(
            still([-5.0, 2.0, 0.0], [0.2, 4.0, 12.0]),
            [0.62, 0.16, 0.12, 0.9],
            0.0,
        ),
        Placed::cuboid(
            still([1.2, 1.9, -3.86], [3.4, 2.2, 0.06]),
            [0.95, 0.95, 0.95, 0.02],
            1.0,
        ),
        Placed::sphere(
            [-1.5, 0.8, -1.2],
            0.8,
            [0.95, 0.93, 0.88, 0.03],
            [0.0, 0.0, 0.0, 1.0],
        ),
        Placed::sphere(
            [1.9, 0.6, 0.7],
            0.6,
            [1.0, 0.72, 0.3, 0.3],
            [0.0, 0.0, 0.0, 1.0],
        ),
        Placed::sphere([-2.6, 0.45, 1.6], 0.45, [0.1, 0.45, 0.2, 0.25], [0.0; 4]),
    ]);
    // A tower of blocks, each turning a little ahead of the one under it.
    placed.extend((0..7).map(|level| {
        let at = place([0.3, 0.15 + 0.3 * level as f32, -0.2], [1.1, 0.24, 0.3]);
        let models = turn.map(|turn| {
            let spin = transform::rotation_y(0.5 * level as f32 + turn);
            transform::mul(&spin, &at)
        });
        let base = if level % 2 == 0 {
            [0.75, 0.75, 0.78, 0.5]
        } else {
            [0.15, 0.3, 0.7, 0.4]
        };
        Placed::cuboid(models, base, 0.0)
    }));
    (placed, lamps)
}

struct Demo {
    tracer: PostEffectId,
    status: String,
    paused: bool,
    angle: f32,
    /// How far the tower has turned, this frame and the frame before.
    turn: [f32; 2],
    hud: String,
}

impl Game for Demo {
    fn init(ctx: &mut Context) -> Result<Self> {
        let adapter = ctx.gfx.adapter_info().name.clone();
        let (sdk, status) = if RR_SUPPORTED.load(Ordering::Relaxed) {
            match DlssSdk::new(PROJECT_ID, ctx.gfx.device().clone()) {
                Ok(sdk) => (Some(sdk), adapter),
                Err(e) => (None, format!("DLSS unavailable on {adapter}: {e}")),
            }
        } else {
            (None, format!("Ray Reconstruction unsupported on {adapter}"))
        };
        let tracer = PathTracer::new(&ctx.gfx, sdk);
        Ok(Self {
            tracer: ctx.gfx.add_post_effect(PostStage::Scene, tracer),
            status,
            paused: false,
            angle: 1.2,
            turn: [0.0; 2],
            hud: String::new(),
        })
    }

    fn update(&mut self, ctx: &mut Context, dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
        if ctx.input.key_pressed(Key::Space) {
            self.paused = !self.paused;
        }
        let step = if self.paused { 0.0 } else { dt };
        self.angle += 0.25 * step;
        self.turn = [self.turn[0] + 0.7 * step, self.turn[0]];
        let (swing, height) = (self.angle.sin(), 1.9 + 0.4 * self.angle.cos());
        ctx.gfx.camera3d.eye = [4.2 * swing, height, 6.2];
        ctx.gfx.camera3d.target = [0.0, 1.0, -0.4];

        let toggle = ctx.input.key_pressed(Key::KeyR);
        let next_mode = ctx.input.key_pressed(Key::KeyQ);
        let shoot = ctx.input.key_pressed(Key::KeyP);
        let Some(tracer) = ctx.gfx.post_effect_mut::<PathTracer>(self.tracer) else {
            return;
        };
        if toggle {
            tracer.on = !tracer.on;
        }
        if next_mode {
            tracer.mode = match tracer.mode {
                DlssPerfQualityMode::Dlaa => DlssPerfQualityMode::Quality,
                DlssPerfQualityMode::Quality => DlssPerfQualityMode::Performance,
                _ => DlssPerfQualityMode::Dlaa,
            };
        }
        if toggle || next_mode {
            tracer.targets = None;
        }
        (tracer.placed, tracer.lamps) = scene(self.turn);
        let mode = match (tracer.on, tracer.mode) {
            (false, _) => "off, one path per pixel",
            (true, DlssPerfQualityMode::Dlaa) => "on, every pixel traced",
            (true, DlssPerfQualityMode::Quality) => "on, 2/3 of the size traced",
            (true, _) => "on, half the size traced",
        };
        self.hud = format!(
            "Ray Reconstruction {mode} ({}). R toggles, Q traced size, Space pause, P screenshot",
            self.status
        );
        if shoot {
            let frame = tracer.frame;
            ctx.gfx.request_screenshot(format!("25_rr-{frame}.png"));
        }
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let mut p = frame.painter(&mut ctx.gfx);
        p.clear([0.0, 0.0, 0.0, 1.0]);
        p.text([16.0, 16.0], &self.hud, 18.0, [0.9, 0.9, 0.95, 1.0]);
    }
}

fn main() -> Result<()> {
    env_logger::init();
    run::<Demo>(
        AppConfig::new("25_ray_reconstruction")
            .with_size(1280, 720)
            .with_hdr(true)
            .with_backends(wgpu::Backends::VULKAN)
            .with_instance_factory(|desc| {
                let mut support = FeatureSupport::default();
                match dlss_wgpu::create_instance(PROJECT_ID, &desc, &mut support) {
                    Ok(instance) => {
                        if !support.ray_reconstruction_supported {
                            RR_SUPPORTED.store(false, Ordering::Relaxed);
                        }
                        instance
                    }
                    Err(e) => {
                        log::warn!("no DLSS instance ({e}); running without Ray Reconstruction");
                        RR_SUPPORTED.store(false, Ordering::Relaxed);
                        wgpu::Instance::new(desc)
                    }
                }
            })
            .with_device_factory(ray_tracing_device),
    )
}

/// The device the toolkit would make, with what DLSS and the path tracer need on top.
#[allow(unsafe_code)]
fn ray_tracing_device(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let mut desc = desc.clone();
    desc.required_features |= wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    desc.required_limits = desc
        .required_limits
        .using_minimum_supported_acceleration_structure_values();
    desc.required_limits.max_storage_textures_per_shader_stage = IMAGES.len() as u32;
    // SAFETY: the example uses the experimental features only through wgpu's own validated
    // ray-query API, which is what they are enabled for.
    desc.experimental_features = unsafe { wgpu::ExperimentalFeatures::enabled() };
    let mut support = FeatureSupport::default();
    let limits = Some(desc.required_limits.clone());
    let device = dlss_wgpu::request_device(PROJECT_ID, adapter, &desc, &mut support, limits)?;
    if !support.ray_reconstruction_supported {
        RR_SUPPORTED.store(false, Ordering::Relaxed);
    }
    Ok(device)
}
