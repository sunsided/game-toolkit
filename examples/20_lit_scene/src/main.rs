//! A small lit 3D scene in an HDR target: a ground plane and a ring of pillars under two
//! coloured point lights that are brighter than white, all casting shadows, with ground mist,
//! bloom and an ACES tonemap. Runs natively and in the browser (`task web WEB_DIR=examples/20_lit_scene`).
//!
//! Keys: E / Q raise and lower the exposure, B toggles bloom, F toggles the fog, Esc quits.

use game_toolkit::prelude::*;

struct LitScene {
    cube: MeshId,
    fog: bool,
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

/// Model matrix: scale, then translate.
fn place(pos: [f32; 3], scale: [f32; 3]) -> Mat4 {
    transform::mul(&transform::translation(pos), &transform::scale(scale))
}

impl Game for LitScene {
    fn init(ctx: &mut Context) -> Result<Self> {
        let (vertices, indices) = unit_cube();
        let cube = ctx.gfx.create_mesh(&vertices, &indices);
        let cam = &mut ctx.gfx.camera3d;
        cam.eye = [0.0, 3.0, 9.0];
        cam.target = [0.0, 0.8, 0.0];
        // Keep the ring in view on portrait phones.
        cam.design_aspect = Some(16.0 / 9.0);
        ctx.gfx.tonemap.exposure = 1.2;
        let game = Self { cube, fog: true };
        game.light(ctx, 0.0);
        Ok(game)
    }

    fn update(&mut self, ctx: &mut Context, dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
        let input = &ctx.input;
        let tonemap = &mut ctx.gfx.tonemap;
        if input.key_held(Key::KeyE) {
            tonemap.exposure *= 1.0 + dt;
        }
        if input.key_held(Key::KeyQ) {
            tonemap.exposure /= 1.0 + dt;
        }
        if input.key_pressed(Key::KeyB) {
            tonemap.bloom_strength = if tonemap.bloom_strength > 0.0 {
                0.0
            } else {
                0.18
            };
        }
        if input.key_pressed(Key::KeyF) {
            self.fog = !self.fog;
        }
        let t = ctx.time.elapsed.as_secs_f32();
        self.light(ctx, t);
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let t = ctx.time.elapsed.as_secs_f32();
        let hdr = ctx.gfx.hdr_active();
        let exposure = ctx.gfx.tonemap.exposure;
        let mut p = frame.painter(&mut ctx.gfx);
        // The fog colour: distant pillars melt into the background.
        p.clear([0.05, 0.06, 0.1, 1.0]);

        p.mesh(
            self.cube,
            place([0.0, -0.05, 0.0], [30.0, 0.1, 30.0]),
            [0.55, 0.55, 0.6, 1.0],
        );
        for i in 0..10 {
            let a = i as f32 / 10.0 * std::f32::consts::TAU;
            let height = 1.0 + 0.6 * ((i * 7) % 3) as f32;
            let spin = transform::rotation_y(a + 0.2 * t);
            let model = transform::mul(
                &place(
                    [3.5 * a.cos(), height / 2.0, 3.5 * a.sin()],
                    [0.6, height, 0.6],
                ),
                &spin,
            );
            p.mesh(self.cube, model, [0.85, 0.82, 0.78, 1.0]);
        }

        let status = if hdr { "HDR" } else { "HDR unavailable" };
        p.text(
            [16.0, 16.0],
            &format!(
                "20_lit_scene ({status}, exposure {exposure:.2}): E/Q exposure, B bloom, F fog"
            ),
            20.0,
            [0.9, 0.9, 0.95, 1.0],
        );
    }
}

impl LitScene {
    /// Two lights circling the ring, a dim blue sky light, and ground mist.
    fn light(&self, ctx: &mut Context, t: f32) {
        let orbit = |phase: f32, r: f32| {
            [
                r * (t * 0.5 + phase).cos(),
                0.6,
                r * (t * 0.5 + phase).sin(),
            ]
        };
        ctx.gfx.lights = Lights {
            ambient: Color::hex(0x8090c0),
            ambient_intensity: 0.08,
            directional: Some(DirectionalLight {
                direction: [-0.3, 1.0, 0.4],
                color: Color::hex(0x9fb4ff),
                intensity: 0.15,
                shadow: Some(DirectionalShadow {
                    center: [0.0, 1.0, 0.0],
                    radius: 6.0,
                }),
            }),
            points: vec![
                PointLight {
                    position: orbit(0.0, 2.2),
                    color: Color::hex(0xff9a40),
                    intensity: 12.0,
                    range: 7.0,
                    shadow: Some(PointShadow { near: 0.1 }),
                },
                PointLight {
                    position: orbit(std::f32::consts::PI, 2.2),
                    color: Color::hex(0x40c0ff),
                    intensity: 8.0,
                    range: 6.0,
                    shadow: Some(PointShadow { near: 0.1 }),
                },
            ],
            fog: self.fog.then_some(Fog {
                color: Color::rgb(0.05, 0.06, 0.1),
                density: 0.03,
                height: Some(HeightFog {
                    base: 0.0,
                    falloff: 0.6,
                    density: 0.25,
                }),
            }),
        };
    }
}

fn main() -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    env_logger::init();
    run::<LitScene>(AppConfig {
        title: "20_lit_scene".into(),
        width: 1280,
        height: 720,
        canvas_id: Some("game".into()),
        // Nothing to preload: no manifest needed on the web.
        web_preload: Some(Vec::new()),
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        ..Default::default()
    })
}
