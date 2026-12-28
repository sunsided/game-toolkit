//! 10 000 meshes of three shapes, culled on the GPU and drawn with one indirect draw.
//!
//! - The shapes share the buffers of a mesh arena, so one draw can pick any of them.
//! - An instance set holds where each stone stands. It is uploaded once.
//! - A buffer holds a draw record for each stone. Every frame a compute shader (`cull.wgsl`)
//!   tests the stones against the camera's view and writes 1 or 0 into each `instance_count`.
//! - `Painter::instances_indirect` draws the records. The CPU never learns which stones they
//!   show; the count in the corner comes back a few frames late, only to be displayed.
//!
//! F looks at the field from above while the stones are still culled for the camera turning in its
//! middle, which shows what the shader leaves out. C turns the culling off and on, Esc quits. On an adapter without indirect draws
//! (WebGL2) it only shows a note.

use std::f32::consts::TAU;

use game_toolkit::prelude::wgpu::util::DeviceExt;
use game_toolkit::prelude::*;

/// Stones along each side of the field.
const SIDE: u32 = 100;
const COUNT: u32 = SIDE * SIDE;
/// Metres from one stone to the next.
const SPACING: f32 = 2.5;
const WHITE: [f32; 4] = [1.0; 4];

/// What the culling shader reads, `Params` in `cull.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    view_proj: Mat4,
    options: [u32; 4],
}

struct Field {
    stones: InstanceSetId,
    records: wgpu::Buffer,
    cull: Kernel,
    group: wgpu::BindGroup,
    params: wgpu::Buffer,
    /// How many stones the shader let through, a single `atomic<u32>`.
    drawn: wgpu::Buffer,
    readback: ReadbackRing<u32>,
}

struct Indirect {
    /// `None` when the adapter cannot draw it.
    field: Option<Field>,
    culls: bool,
    /// The camera turning in the middle of the field, which the stones are culled for.
    camera: Camera3D,
    /// Whether the picture is taken from above instead.
    from_above: bool,
    drawn: Option<u32>,
}

/// A stone one metre high on a base of radius 0.5, with `sides` sides that lean in to a radius of
/// `top`.
fn stone(sides: u32, top: f32) -> (Vec<MeshVertex>, Vec<u32>) {
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    let around = |i: u32, radius: f32, y: f32| {
        let (sin, cos) = (TAU * i as f32 / sides as f32).sin_cos();
        [radius * cos, y, radius * sin]
    };
    for i in 0..sides {
        let (sin, cos) = (TAU * (i as f32 + 0.5) / sides as f32).sin_cos();
        let side = [
            around(i, 0.5, 0.0),
            around(i + 1, 0.5, 0.0),
            around(i + 1, top, 1.0),
            around(i, top, 1.0),
        ];
        let lid = [
            around(i, top, 1.0),
            around(i + 1, top, 1.0),
            [0.0, 1.0, 0.0],
        ];
        let base = vertices.len() as u32;
        vertices.extend(side.map(|at| MeshVertex::new(at, [cos, 0.5 - top, sin])));
        vertices.extend(lid.map(|at| MeshVertex::new(at, [0.0, 1.0, 0.0])));
        indices.extend([0, 1, 2, 0, 2, 3, 4, 5, 6].map(|i| base + i));
    }
    (vertices, indices)
}

impl Field {
    fn new(ctx: &mut Context) -> Result<Self> {
        let shapes = [stone(4, 0.5), stone(7, 0.3), stone(24, 0.0)];
        let vertices: usize = shapes.iter().map(|(v, _)| v.len()).sum();
        let indices: usize = shapes.iter().map(|(_, i)| i.len()).sum();
        let arena = ctx.gfx.create_mesh_arena(vertices as u32, indices as u32);
        let mut slices = Vec::new();
        for (vertices, indices) in &shapes {
            let slice = ctx.gfx.add_to_mesh_arena(arena, vertices, indices);
            slices.push(slice.ok_or_else(|| anyhow::anyhow!("the mesh arena is full"))?);
        }

        // Each stone has an instance, a sphere around it and a record, all at the same index.
        let (mut instances, mut spheres, mut records) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..COUNT {
            let along = |i: u32| (i as f32 + 0.5 - SIDE as f32 / 2.0) * SPACING;
            let (x, z) = (along(i % SIDE), along(i / SIDE));
            let height = 0.6 + 2.0 * ctx.rng.next_f32();
            let model = transform::mul(
                &transform::translation([x, 0.0, z]),
                &transform::scale([1.0, height, 1.0]),
            );
            let shape = i as usize % slices.len();
            let tint = [0xd0_70_50, 0x60_a0_80, 0x60_80_d0][shape];
            instances.push(MeshInstance::new(model, Color::hex(tint).to_array()));
            spheres.push([x, height / 2.0, z, (height / 2.0).hypot(0.5)]);
            records.extend_from_slice(slices[shape].args(i).as_bytes());
        }
        let stones = ctx
            .gfx
            .create_instance_set(arena, MaterialId::DEFAULT, &instances);

        let device = ctx.gfx.device();
        let filled = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let empty = |label, size: usize, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE;
        let spheres = filled("cull.spheres", bytemuck::cast_slice(&spheres), storage);
        let records = filled(
            "cull.records",
            &records,
            storage | wgpu::BufferUsages::INDIRECT,
        );
        let drawn = empty("cull.drawn", 4, storage | wgpu::BufferUsages::COPY_SRC);
        let params = empty(
            "cull.params",
            size_of::<Params>(),
            wgpu::BufferUsages::UNIFORM,
        );

        let cull = Kernel::builder("cull", include_str!("cull.wgsl"))
            .workgroup_size([64, 1, 1])
            .bindings(&[
                Binding::Uniform,
                Binding::StorageRead,
                Binding::StorageReadWrite,
                Binding::StorageReadWrite,
            ])
            .build(device);
        let group = cull.bind_group(
            device,
            &[&params, &spheres, &records, &drawn].map(|buffer| buffer.as_entire_binding()),
        );
        let readback = ReadbackRing::new(device, "cull.drawn", 1, 4);

        Ok(Self {
            stones,
            records,
            cull,
            group,
            params,
            drawn,
            readback,
        })
    }

    /// Have the GPU find the stones to draw, before the frame draws them.
    fn cull(&mut self, params: Params, gfx: &Graphics, frame: &mut Frame) {
        let Some(encoder) = frame.encoder_mut() else {
            return;
        };
        gfx.queue()
            .write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        encoder.clear_buffer(&self.drawn, 0, None);
        self.cull.dispatch_for(encoder, &self.group, COUNT, 1);
        self.readback.request(encoder, &self.drawn, 0..1);
    }
}

impl Game for Indirect {
    fn init(ctx: &mut Context) -> Result<Self> {
        let features = ctx.gfx.device().features();
        let can_draw = ctx.gfx.supports_compute()
            && features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE);
        ctx.gfx.camera3d.far = 400.0;
        Ok(Self {
            field: can_draw.then(|| Field::new(ctx)).transpose()?,
            culls: true,
            camera: ctx.gfx.camera3d,
            from_above: false,
            drawn: None,
        })
    }

    fn update(&mut self, ctx: &mut Context, _dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
        if ctx.input.key_pressed(Key::KeyC) {
            self.culls = !self.culls;
        }
        if ctx.input.key_pressed(Key::KeyF) {
            self.from_above = !self.from_above;
        }

        let (sin, cos) = (0.2 * ctx.time.elapsed.as_secs_f32()).sin_cos();
        self.camera.eye = [0.0, 5.0, 0.0];
        self.camera.target = [10.0 * cos, 3.5, 10.0 * sin];
        let (width, height) = ctx.gfx.size();
        self.camera.resize(width as f32, height as f32);
        ctx.gfx.camera3d = self.camera;
        if self.from_above {
            ctx.gfx.camera3d.eye = [0.0, 150.0, 150.0];
            ctx.gfx.camera3d.target = [0.0; 3];
        }

        if let Some(field) = &mut self.field {
            while let Some(values) = field.readback.try_take(ctx.gfx.device()) {
                self.drawn = Some(values[0]);
            }
        }
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let Some(field) = &mut self.field else {
            let mut p = frame.painter(&mut ctx.gfx);
            p.clear([0.05, 0.07, 0.12, 1.0]);
            let note = "This example needs compute shaders and INDIRECT_FIRST_INSTANCE.\n\
                        In a browser, use one with WebGPU.";
            p.text([24.0, 24.0], note, 22.0, WHITE);
            return;
        };

        let params = Params {
            view_proj: self.camera.view_proj(),
            options: [u32::from(self.culls), 0, 0, 0],
        };
        field.cull(params, &ctx.gfx, frame);

        let mut p = frame.painter(&mut ctx.gfx);
        p.clear([0.04, 0.05, 0.08, 1.0]);
        p.instances_indirect(field.stones, &field.records, COUNT);
        let drawn = self
            .drawn
            .map_or_else(|| "...".to_owned(), |n| n.to_string());
        let hud = format!(
            "26_indirect: {drawn} of {COUNT} stones drawn. F: {}, C: culling {}",
            if self.from_above {
                "back to the field"
            } else {
                "see it from above"
            },
            if self.culls { "off" } else { "on" },
        );
        p.text([16.0, 16.0], &hud, 22.0, WHITE);
    }
}

fn main() -> Result<()> {
    env_logger::init();
    run::<Indirect>(
        AppConfig::new("26_indirect")
            .with_size(1100, 700)
            .with_depth_format(wgpu::TextureFormat::Depth32Float)
            .with_msaa_samples(4)
            // Preferred, not required: without it the example says so instead of failing.
            .with_preferred_features(wgpu::Features::INDIRECT_FIRST_INSTANCE),
    )
}
