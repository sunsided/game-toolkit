//! Three depth-tested cubes spinning under a perspective camera, with a 2D HUD on top. O
//! switches the camera between perspective and orthographic.
//!
//! Shows the 3D path: upload a mesh once with `create_mesh`, then `painter.mesh(id, model,
//! color)` per instance. The mesh pass is depth-tested against `gfx.camera3d`; the 2D text
//! composites over it.

use game_toolkit::prelude::*;

struct Cubes {
    cube: MeshId,
}

/// A unit cube (centered at the origin) as 24 vertices with per-face normals.
fn unit_cube() -> (Vec<MeshVertex>, Vec<u16>) {
    let h = 0.5;
    // (normal, four corners in a loop) for each of the six faces.
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [1.0, 0.0, 0.0],
            [[h, -h, -h], [h, h, -h], [h, h, h], [h, -h, h]],
        ),
        (
            [-1.0, 0.0, 0.0],
            [[-h, -h, h], [-h, h, h], [-h, h, -h], [-h, -h, -h]],
        ),
        (
            [0.0, 1.0, 0.0],
            [[-h, h, -h], [-h, h, h], [h, h, h], [h, h, -h]],
        ),
        (
            [0.0, -1.0, 0.0],
            [[-h, -h, h], [-h, -h, -h], [h, -h, -h], [h, -h, h]],
        ),
        (
            [0.0, 0.0, 1.0],
            [[-h, -h, h], [h, -h, h], [h, h, h], [-h, h, h]],
        ),
        (
            [0.0, 0.0, -1.0],
            [[h, -h, -h], [-h, -h, -h], [-h, h, -h], [h, h, -h]],
        ),
    ];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for (normal, corners) in faces {
        let base = vertices.len() as u16;
        for c in corners {
            vertices.push(MeshVertex::new(c, normal));
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (vertices, indices)
}

impl Game for Cubes {
    fn init(ctx: &mut Context) -> Result<Self> {
        let (vertices, indices) = unit_cube();
        let cube = ctx.gfx.create_mesh(&vertices, &indices);
        // Look slightly down at the row of cubes.
        ctx.gfx.camera3d.eye = [0.0, 1.6, 6.0];
        ctx.gfx.camera3d.target = [0.0, 0.0, 0.0];
        Ok(Self { cube })
    }

    fn update(&mut self, ctx: &mut Context, _dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
        if ctx.input.key_pressed(Key::KeyO) {
            let cam = &mut ctx.gfx.camera3d;
            // 6 world units tall frames the row of cubes about as the perspective view does.
            cam.ortho_height = cam.ortho_height.xor(Some(6.0));
        }
        if ctx.input.key_pressed(Key::KeyL) {
            // Dim scene: faint ambient, no sun, an orbiting warm lamp and blue fog.
            let lights = &mut ctx.gfx.lights;
            *lights = if lights.directional.is_some() {
                Lights {
                    ambient: Color::hex(0x8090c0),
                    ambient_intensity: 0.05,
                    directional: None,
                    points: vec![PointLight {
                        position: [0.0, 1.0, 2.0],
                        color: Color::hex(0xffb060),
                        intensity: 6.0,
                        range: 8.0,
                        shadow: Some(PointShadow::default()),
                        cone: None,
                    }],
                    fog: Some(Fog {
                        color: Color::hex(0x0a0d14),
                        density: 0.08,
                        height: None,
                    }),
                    sky: None,
                    environment: None,
                    probes: None,
                    occlusion: None,
                }
            } else {
                Lights::default()
            };
        }
        let t = ctx.time.elapsed.as_secs_f32();
        if let Some(lamp) = ctx.gfx.lights.points.first_mut() {
            lamp.position = [3.0 * t.cos(), 1.0, 2.0 * t.sin() + 0.5];
        }
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let t = ctx.time.elapsed.as_secs_f32();
        let cubes = [
            (-2.4_f32, [0.90, 0.35, 0.35, 1.0], 1.0_f32),
            (0.0, [0.40, 0.80, 0.45, 1.0], -1.3),
            (2.4, [0.40, 0.55, 0.95, 1.0], 0.7),
        ];

        let mut p = frame.painter(&mut ctx.gfx);
        p.clear([0.04, 0.05, 0.08, 1.0]);

        for (x, color, speed) in cubes {
            let spin = transform::mul(
                &transform::rotation_y(t * speed),
                &transform::rotation_x(t * 0.6),
            );
            let model = transform::mul(&transform::translation([x, 0.0, 0.0]), &spin);
            p.mesh(self.cube, model, color);
        }

        p.text(
            [16.0, 16.0],
            "07_3d: depth-tested cubes, 2D HUD on top (O: ortho, L: lamp + fog, Esc to quit)",
            22.0,
            [0.9, 0.9, 0.95, 1.0],
        );
    }
}

fn main() -> Result<()> {
    env_logger::init();
    run::<Cubes>(AppConfig {
        title: "07_3d".into(),
        width: 900,
        height: 600,
        // 3D needs a depth buffer; MSAA smooths the cube edges.
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        ..Default::default()
    })
}
