//! A small lit 3D scene in an HDR target: a ground plane and a ring of pillars under two
//! coloured point lights that are brighter than white, all casting shadows, with ground mist,
//! bloom and an ACES tonemap. Runs natively and in the browser (`task web WEB_DIR=examples/20_lit_scene`).
//!
//! The grass is one mesh with a material of its own: its vertex stage bends the blades in the
//! wind and its fragment stage cuts them out of their cards with alpha-to-coverage. The
//! lamps' glass is a transparent, unlit material, bright enough to bloom.
//!
//! Keys: E / Q raise and lower the exposure, B toggles bloom, F toggles the fog, T switches the
//! tonemap between ACES and AgX, Esc quits.

use game_toolkit::prelude::*;

struct LitScene {
    cube: MeshId,
    grass: MeshId,
    grass_material: MaterialId,
    glass: MaterialId,
    fog: bool,
}

/// Grass blades bent by the wind; `data.x` is how freely a vertex moves (0 at the root).
const GRASS_WGSL: &str = "
@vertex
fn vs_main(in: MeshVertexIn) -> VsOut {
    var v = in;
    let t = scene.eye_time.w;
    let gust = sin(t * 1.7 + v.pos.x * 0.9 + v.pos.z * 0.4) + 0.4 * sin(t * 4.1 + v.pos.z * 2.3);
    v.pos.x += 0.12 * gust * v.data.x;
    v.pos.z += 0.05 * gust * v.data.x;
    return mesh_vertex(v);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // A blade tapering to its tip, cut out of the card.
    let half = 0.5 * (1.0 - in.uv.y);
    let edge = half - abs(in.uv.x - 0.5);
    let alpha = clamp(edge / max(fwidth(in.uv.x), 1e-4) + 0.5, 0.0, 1.0);
    // Lit like the ground it grows from, darker at the root.
    let up = vec3<f32>(0.0, 1.0, 0.0);
    let lit = in.color.rgb * mix(0.35, 1.0, in.uv.y) * scene_light(in.world, up);
    return vec4<f32>(scene_fog(in.world, lit), alpha);
}
";

/// Lamp glass: unlit, glowing in its tint times `params.x` (brighter than white, so it
/// blooms), see-through.
const GLASS_WGSL: &str = "
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color.rgb * in.params.x, in.color.a);
}
";

/// A field of grass cards in a ring around the pillars, from a fixed seed.
fn grass_field() -> (Vec<MeshVertex>, Vec<u32>) {
    let mut seed = 0x2545_f491_u32;
    let mut rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as f32 / u32::MAX as f32
    };
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for _ in 0..6000 {
        let a = rand() * std::f32::consts::TAU;
        let r = 1.0 + 6.0 * rand().sqrt();
        let (x, z) = (r * a.cos(), r * a.sin());
        let (h, w, turn) = (0.25 + 0.35 * rand(), 0.06 + 0.04 * rand(), rand() * 3.0);
        let (dx, dz) = (w * turn.cos(), w * turn.sin());
        let green = [0.35 + 0.2 * rand(), 0.55 + 0.25 * rand(), 0.3, 1.0];
        let base = vertices.len() as u32;
        for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            let pos = [x + (u - 0.5) * dx, v * h, z + (u - 0.5) * dz];
            vertices.push(
                MeshVertex::new(pos, [0.0, 1.0, 0.0])
                    .with_uv([u, v])
                    .with_color(green)
                    .with_data([v, 0.0, 0.0, 0.0]),
            );
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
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
        let (vertices, indices) = grass_field();
        let grass = ctx.gfx.create_mesh(&vertices, &indices);
        let grass_material = ctx.gfx.create_material(
            &MaterialDesc::new("grass", GRASS_WGSL).with_blend(MaterialBlend::AlphaToCoverage),
        );
        let glass = ctx.gfx.create_material(
            &MaterialDesc::new("glass", GLASS_WGSL).with_blend(MaterialBlend::Transparent),
        );
        let cam = &mut ctx.gfx.camera3d;
        cam.eye = [0.0, 3.0, 9.0];
        cam.target = [0.0, 0.8, 0.0];
        // Keep the ring in view on portrait phones.
        cam.design_aspect = Some(16.0 / 9.0);
        ctx.gfx.tonemap.exposure = 1.2;
        let game = Self {
            cube,
            grass,
            grass_material,
            glass,
            fog: true,
        };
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
        if input.key_pressed(Key::KeyT) {
            tonemap.curve = match tonemap.curve {
                TonemapCurve::Aces => TonemapCurve::Agx,
                TonemapCurve::Agx => TonemapCurve::Aces,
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
        let curve = ctx.gfx.tonemap.curve;
        let lamps: Vec<_> = ctx
            .gfx
            .lights
            .points
            .iter()
            .map(|l| (l.position, l.color))
            .collect();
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

        p.mesh_ex(
            self.grass,
            MeshInstance::new(transform::identity(), [1.0; 4]),
            self.grass_material,
        );
        // Glass around each lamp, glowing in its colour.
        for &(position, color) in &lamps {
            let model = place(position, [0.18, 0.18, 0.18]);
            let instance = MeshInstance::new(model, color.with_alpha(0.45).to_array())
                .with_params([6.0, 0.0, 0.0, 0.0]);
            p.mesh_ex(self.cube, instance, self.glass);
        }

        let status = if hdr { "HDR" } else { "HDR unavailable" };
        p.text(
            [16.0, 16.0],
            &format!(
                "20_lit_scene ({status}, {curve:?}, exposure {exposure:.2}): E/Q exposure, B bloom, F fog, T tonemap"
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
                    shadow: Some(PointShadow {
                        near: 0.1,
                        ..PointShadow::default()
                    }),
                    cone: None,
                },
                PointLight {
                    position: orbit(std::f32::consts::PI, 2.2),
                    color: Color::hex(0x40c0ff),
                    intensity: 8.0,
                    range: 6.0,
                    shadow: Some(PointShadow {
                        near: 0.1,
                        ..PointShadow::default()
                    }),
                    cone: None,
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
            sky: None,
            environment: None,
            probes: None,
            occlusion: None,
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
