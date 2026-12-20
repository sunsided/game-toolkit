//! Light probes (`Lights::probes`): light bouncing around a room. A lamp circles under the
//! ceiling of a box open towards the camera, with a red wall on the left and a green one on
//! the right. The probes catch what bounces off them, so the white floor, ceiling and blocks
//! pick up red and green near the walls, and the side of a block that the lamp does not reach
//! is still lit by the walls around it. Without probes those sides get the flat ambient light.
//!
//! Each frame four of the 144 probes look around again, so the bounce follows the lamp within
//! about half a second. Where the GPU traces rays (`PROBE_TRACING`, asked for natively by
//! `tracing_device`), all of them trace each frame instead, and keep the light from leaking
//! through the walls. Runs natively and in the browser.
//!
//! Keys: G toggles the probes, Space pauses the lamp, Esc quits.

use game_toolkit::prelude::*;

struct Probes {
    cube: MeshId,
    material: MaterialId,
    probes: bool,
    moving: bool,
    angle: f32,
}

/// The room's inside: 6 wide, 4 high and 6 deep, its floor at 0 and its open side at +z.
const ROOM: ProbeVolume = ProbeVolume {
    center: [0.0, 2.0, 0.0],
    size: [6.0, 4.0, 6.0],
    counts: [6, 4, 6],
    intensity: 1.0,
    per_frame: 4,
};

impl Game for Probes {
    fn init(ctx: &mut Context) -> Result<Self> {
        let (vertices, indices) = unit_cube();
        let cube = ctx.gfx.create_mesh(&vertices, &indices);
        let material = ctx.gfx.create_material(&MaterialDesc::pbr());
        ctx.gfx.tonemap.curve = TonemapCurve::Agx;
        ctx.gfx.tonemap.exposure = 1.6;
        ctx.gfx.camera3d.eye = [0.0, 2.0, 9.5];
        ctx.gfx.camera3d.target = [0.0, 1.8, 0.0];
        ctx.gfx.camera3d.design_aspect = Some(1.2);
        Ok(Self {
            cube,
            material,
            probes: true,
            moving: true,
            angle: 0.0,
        })
    }

    fn update(&mut self, ctx: &mut Context, dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
        if ctx.input.key_pressed(Key::KeyG) {
            self.probes = !self.probes;
        }
        if ctx.input.key_pressed(Key::Space) {
            self.moving = !self.moving;
        }
        if self.moving {
            self.angle += 0.4 * dt;
        }
        let (s, c) = self.angle.sin_cos();
        ctx.gfx.lights = Lights {
            ambient: Color::hex(0xb0b8c8),
            ambient_intensity: 0.04,
            directional: None,
            points: vec![PointLight {
                position: [2.0 * s, 3.3, 2.0 * c - 0.5],
                color: Color::hex(0xfff2e0),
                intensity: 6.0,
                range: 12.0,
                // Past the lamp's own housing.
                shadow: Some(PointShadow {
                    near: 0.2,
                    ..Default::default()
                }),
                cone: None,
            }],
            probes: self.probes.then_some(ROOM),
            ..Default::default()
        };
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let lamp = ctx.gfx.lights.points[0].position;
        let traced = ctx.gfx.traces_probes();
        let mut p = frame.painter(&mut ctx.gfx);
        p.clear([0.0, 0.0, 0.0, 1.0]);
        let white = [0.8, 0.8, 0.78, 1.0];
        let walls = [
            // Floor, ceiling and back wall.
            ([0.0, -0.05, 0.0], [6.2, 0.1, 6.2], white),
            ([0.0, 4.05, 0.0], [6.2, 0.1, 6.2], white),
            ([0.0, 2.0, -3.05], [6.2, 4.2, 0.1], white),
            // Red on the left, green on the right.
            ([-3.05, 2.0, 0.0], [0.1, 4.2, 6.2], [0.75, 0.08, 0.06, 1.0]),
            ([3.05, 2.0, 0.0], [0.1, 4.2, 6.2], [0.1, 0.6, 0.12, 1.0]),
        ];
        for (at, size, tint) in walls {
            self.cube_at(&mut p, place(at, size), tint);
        }
        let tall = transform::mul(
            &place([-1.1, 1.3, -1.0], [1.3, 2.6, 1.3]),
            &transform::rotation_y(0.35),
        );
        self.cube_at(&mut p, tall, white);
        let low = transform::mul(
            &place([1.1, 0.65, 0.6], [1.3, 1.3, 1.3]),
            &transform::rotation_y(-0.3),
        );
        self.cube_at(&mut p, low, white);
        // The lamp, bright enough to bloom.
        p.mesh(self.cube, place(lamp, [0.15; 3]), [4.0, 3.8, 3.4, 1.0]);

        let state = match (self.probes, traced) {
            (false, _) => "off",
            (true, false) => "on",
            (true, true) => "on, traced",
        };
        let hud = format!("24_probes: light probes {state}. G toggles them, Space the lamp");
        p.text([16.0, 16.0], &hud, 20.0, [0.9, 0.9, 0.9, 1.0]);
    }
}

impl Probes {
    fn cube_at(&self, p: &mut Painter<'_>, model: Mat4, tint: [f32; 4]) {
        let instance = MeshInstance::new(model, tint).with_pbr(0.0, 0.9);
        p.mesh_ex(self.cube, instance, self.material);
    }
}

/// A box of `size` centred at `at`.
fn place(at: [f32; 3], size: [f32; 3]) -> Mat4 {
    transform::mul(&transform::translation(at), &transform::scale(size))
}

/// A unit cube centred at the origin: 24 vertices with per-face normals.
fn unit_cube() -> (Vec<MeshVertex>, Vec<u16>) {
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for axis in 0..3 {
        for sign in [1.0f32, -1.0] {
            let mut normal = [0.0; 3];
            normal[axis] = sign;
            // Two directions spanning the face, ordered so the corners loop around it.
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let base = vertices.len() as u16;
            for (a, b) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
                let mut pos = [0.0; 3];
                pos[axis] = 0.5 * sign;
                pos[u] = a;
                pos[v] = b * sign;
                vertices.push(MeshVertex::new(pos, normal));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    (vertices, indices)
}

fn main() -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    env_logger::init();
    run::<Probes>(AppConfig {
        title: "24_probes".into(),
        width: 1280,
        height: 720,
        canvas_id: Some("game".into()),
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        #[cfg(not(target_arch = "wasm32"))]
        device_factory: Some(std::sync::Arc::new(tracing_device)),
        ..Default::default()
    })
}

/// The device the toolkit would make, with `PROBE_TRACING` where the adapter has it, so the
/// probes trace rays.
#[cfg(not(target_arch = "wasm32"))]
#[allow(unsafe_code)]
fn tracing_device(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let mut desc = desc.clone();
    if adapter.features().contains(PROBE_TRACING) {
        desc.required_features |= PROBE_TRACING;
        desc.required_limits = desc
            .required_limits
            .using_minimum_supported_acceleration_structure_values();
        // SAFETY: the toolkit uses the experimental features only through wgpu's own
        // validated ray-query API, which is what they are enabled for.
        desc.experimental_features = unsafe { wgpu::ExperimentalFeatures::enabled() };
    }
    Ok(pollster::block_on(adapter.request_device(&desc))?)
}
