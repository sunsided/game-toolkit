//! Physically based materials (`MaterialDesc::pbr`) in an HDR scene with the AgX tonemap.
//! Runs natively and in the browser (`task web WEB_DIR=examples/23_pbr`).
//!
//! A grid of spheres sweeps the metallic factor (rows along -z: red paint, then metals from
//! slightly to fully metallic) against the roughness (columns along +x: mirror-smooth, then
//! rougher up to chalky). The floor
//! takes its look from textures: a base colour, and a surface map (`Graphics::set_surface_map`)
//! whose tiles alternate between polished copper and rough stone, with dark grout in its
//! occlusion channel. A warm and a cool lamp circle the spheres. What the metals mirror is the
//! surroundings (`Lights::environment`), switched with E: the flat ambient light, the sky, or
//! a studio (`assets/studio.hdr`, an equirectangular HDR image: a softbox above, a warm strip
//! light on one side and a cool one on the other).
//!
//! The exposure follows the scene's brightness (`Tonemap::auto_exposure`), so the three are
//! equally bright on the whole; X fixes it.
//!
//! Beside the grid, in the lamps' path, stand materials that light gets under
//! (`MeshInstance::with_subsurface`): wax, jade and a thin leaf. Their shadow lines are soft,
//! and they glow when a lamp passes behind them; S turns it off to compare.
//!
//! Ambient occlusion and contact shadows (`Lights::occlusion`) darken the floor under the
//! spheres and the creases between them; O turns them off to compare.
//!
//! Keys: Space pauses the orbit, E switches the surroundings, S subsurface scattering, O the
//! occlusion, X auto exposure, T the tonemap between AgX and ACES, Esc quits.

use game_toolkit::prelude::*;

/// Spheres along each side of the grid.
const STEPS: usize = 5;

/// What lights the scene from all around.
#[derive(Copy, Clone, Debug, PartialEq)]
enum Surroundings {
    /// The flat ambient light, the same from everywhere.
    Ambient,
    /// The sky, drawn behind the scene too.
    Sky,
    /// The studio image.
    Studio,
}

struct Pbr {
    sphere: MeshId,
    floor: MeshId,
    material: MaterialId,
    /// The floor's base colour, with its surface map paired.
    tiles: TextureId,
    studio: EnvironmentId,
    surroundings: Surroundings,
    /// Whether the wax, jade and leaf let light under their surface.
    scatter: bool,
    /// Ambient occlusion and contact shadows on.
    occlusion: bool,
    orbit: bool,
    angle: f32,
}

/// A sphere of radius 0.5 around the origin, with UVs: `rings` from pole to pole.
fn sphere(rings: u16) -> (Vec<MeshVertex>, Vec<u16>) {
    let segments = rings * 2;
    let mut vertices = Vec::new();
    for ring in 0..=rings {
        let v = f32::from(ring) / f32::from(rings);
        let (sin, cos) = (v * std::f32::consts::PI).sin_cos();
        for segment in 0..=segments {
            let u = f32::from(segment) / f32::from(segments);
            let (s, c) = (u * std::f32::consts::TAU).sin_cos();
            let n = [sin * c, cos, sin * s];
            vertices.push(MeshVertex::new(n.map(|x| x * 0.5), n).with_uv([u, v]));
        }
    }
    let row = segments + 1;
    let mut indices = Vec::new();
    for ring in 0..rings {
        for segment in 0..segments {
            let a = ring * row + segment;
            let b = a + row;
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (vertices, indices)
}

/// A floor of `size` units, its UVs repeating once per `tile` units.
fn floor(size: f32, tile: f32) -> (Vec<MeshVertex>, Vec<u16>) {
    let h = size / 2.0;
    let corners = [[-h, -h], [h, -h], [h, h], [-h, h]];
    let vertices = corners
        .map(|[x, z]| MeshVertex::new([x, 0.0, z], [0.0, 1.0, 0.0]).with_uv([x / tile, z / tile]));
    (vertices.to_vec(), vec![0, 2, 1, 0, 3, 2])
}

/// The floor's textures, `SIDE` texels square with four tiles: its base colour (sRGB) and its
/// surface map (linear: occlusion, roughness, metallic).
fn tile_textures() -> (Vec<u8>, Vec<u8>) {
    let (mut color, mut surface) = (Vec::new(), Vec::new());
    for y in 0..SIDE {
        for x in 0..SIDE {
            let copper = (x < SIDE / 2) == (y < SIDE / 2);
            // Grout along the edges of each tile: shut in, rough, not metal.
            let (tx, ty) = (x % (SIDE / 2), y % (SIDE / 2));
            let grout = tx.min(SIDE / 2 - 1 - tx).min(ty).min(SIDE / 2 - 1 - ty) < 2;
            let (rgb, orm): ([u8; 3], [u8; 3]) = match (grout, copper) {
                (true, _) => ([60, 58, 55], [70, 255, 0]),
                (false, true) => ([235, 150, 110], [255, 60, 255]),
                (false, false) => ([150, 150, 145], [255, 230, 0]),
            };
            color.extend(rgb);
            color.push(255);
            surface.extend(orm);
            surface.push(255);
        }
    }
    (color, surface)
}

/// Texels along each side of the floor's textures.
const SIDE: u32 = 64;

impl Game for Pbr {
    fn init(ctx: &mut Context) -> Result<Self> {
        let (vertices, indices) = sphere(24);
        let sphere = ctx.gfx.create_mesh(&vertices, &indices);
        let (vertices, indices) = floor(24.0, 2.0);
        let floor = ctx.gfx.create_mesh(&vertices, &indices);
        let material = ctx.gfx.create_material(&MaterialDesc::pbr());

        let (color, surface) = tile_textures();
        let tiles = ctx
            .gfx
            .create_texture_rgba(SIDE, SIDE, &color, Some("tiles"));
        let orm = ctx
            .gfx
            .create_texture_rgba_linear(SIDE, SIDE, &surface, Some("tiles.surface"));
        for id in [tiles, orm] {
            ctx.gfx.set_texture_wrap(id, TextureWrap::Repeat);
            ctx.gfx.set_texture_filter(id, TextureFilter::Smooth);
        }
        ctx.gfx.set_surface_map(tiles, Some(orm));
        let studio = ctx.load_environment("studio.hdr")?;

        ctx.gfx.tonemap.curve = TonemapCurve::Agx;
        ctx.gfx.tonemap.auto_exposure = Some(AutoExposure::default());
        ctx.gfx.camera3d.target = [0.0, 0.6, 0.0];
        ctx.gfx.camera3d.design_aspect = Some(16.0 / 9.0);
        Ok(Self {
            sphere,
            floor,
            material,
            tiles,
            studio,
            surroundings: Surroundings::Studio,
            scatter: true,
            occlusion: true,
            orbit: true,
            angle: 0.6,
        })
    }

    fn update(&mut self, ctx: &mut Context, dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
        if ctx.input.key_pressed(Key::Space) {
            self.orbit = !self.orbit;
        }
        if ctx.input.key_pressed(Key::KeyE) {
            self.surroundings = match self.surroundings {
                Surroundings::Ambient => Surroundings::Sky,
                Surroundings::Sky => Surroundings::Studio,
                Surroundings::Studio => Surroundings::Ambient,
            };
        }
        if ctx.input.key_pressed(Key::KeyS) {
            self.scatter = !self.scatter;
        }
        if ctx.input.key_pressed(Key::KeyO) {
            self.occlusion = !self.occlusion;
        }
        if ctx.input.key_pressed(Key::KeyX) {
            let tonemap = &mut ctx.gfx.tonemap;
            // Fixed, the exposure that suits the ambient light; metered, no compensation.
            (tonemap.auto_exposure, tonemap.exposure) = match tonemap.auto_exposure {
                Some(_) => (None, 1.4),
                None => (Some(AutoExposure::default()), 1.0),
            };
        }
        if ctx.input.key_pressed(Key::KeyT) {
            let tonemap = &mut ctx.gfx.tonemap;
            tonemap.curve = match tonemap.curve {
                TonemapCurve::Agx => TonemapCurve::Aces,
                TonemapCurve::Aces => TonemapCurve::Agx,
            };
        }
        if self.orbit {
            self.angle += 0.15 * dt;
        }
        let (s, c) = self.angle.sin_cos();
        ctx.gfx.camera3d.eye = [7.5 * s, 3.2, 7.5 * c];
        let t = ctx.time.elapsed.as_secs_f32();
        light(ctx, t);
        ctx.gfx.lights.occlusion = self
            .occlusion
            .then(|| Occlusion::new(0.6).with_contact_shadows(0.25));
        match self.surroundings {
            Surroundings::Ambient => {}
            Surroundings::Sky => {
                ctx.gfx.lights.sky = Some(Sky::default());
                ctx.gfx.lights.environment = Some(Environment::sky());
            }
            Surroundings::Studio => {
                // The softbox alone gives about four times the flat ambient light.
                ctx.gfx.lights.environment =
                    Some(Environment::image(self.studio).with_intensity(0.3));
            }
        }
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let curve = ctx.gfx.tonemap.curve;
        let surroundings = self.surroundings;
        let scatter = if self.scatter { "on" } else { "off" };
        let occlusion = if self.occlusion { "on" } else { "off" };
        let exposure = if ctx.gfx.tonemap.auto_exposure.is_some() {
            "auto"
        } else {
            "fixed"
        };
        let hdr = ctx.gfx.hdr_active();
        let mut p = frame.painter(&mut ctx.gfx);
        p.clear([0.05, 0.05, 0.07, 1.0]);

        let floor = MeshInstance::new(transform::identity(), [1.0; 4]).with_pbr(1.0, 1.0);
        p.mesh_textured(self.floor, floor, self.material, self.tiles);

        let spacing = 1.2;
        let offset = (STEPS - 1) as f32 * spacing / 2.0;
        for row in 0..STEPS {
            for column in 0..STEPS {
                let metallic = row as f32 / (STEPS - 1) as f32;
                let roughness = column as f32 / (STEPS - 1) as f32;
                let at = [
                    column as f32 * spacing - offset,
                    0.5,
                    offset - row as f32 * spacing,
                ];
                // Gold-ish metals, a red paint.
                let tint = if row == 0 {
                    [0.8, 0.12, 0.1, 1.0]
                } else {
                    [1.0, 0.78, 0.4, 1.0]
                };
                let instance = MeshInstance::new(transform::translation(at), tint)
                    .with_pbr(metallic, roughness);
                p.mesh_ex(self.sphere, instance, self.material);
            }
        }

        // Wax, jade and a leaf (a sphere squashed to a disc) in the lamps' path.
        let translucent = [
            ([3.4, 0.5, 1.4], [0.5; 3], [0.95, 0.86, 0.7, 1.0], 0.35),
            ([3.4, 0.5, 0.0], [0.5; 3], [0.35, 0.75, 0.45, 1.0], 0.2),
            (
                [3.4, 0.6, -1.4],
                [0.06, 1.0, 0.8],
                [0.35, 0.7, 0.12, 1.0],
                0.1,
            ),
        ];
        for (at, size, tint, distance) in translucent {
            let model = transform::mul(&transform::translation(at), &transform::scale(size));
            let distance = if self.scatter { distance } else { 0.0 };
            let instance = MeshInstance::new(model, tint)
                .with_pbr(0.0, 0.35)
                .with_subsurface(distance);
            p.mesh_ex(self.sphere, instance, self.material);
        }

        let status = if hdr { "HDR" } else { "HDR unavailable" };
        p.text(
            [16.0, 16.0],
            &format!(
                "23_pbr ({status}, {curve:?}, {surroundings:?}, {exposure} exposure, scatter {scatter}, occlusion {occlusion}): metallic 0 to 1 along -z, roughness 0 to 1 along +x. Space orbit, E surroundings, S scatter, O occlusion, X exposure, T tonemap"
            ),
            18.0,
            [0.9, 0.9, 0.95, 1.0],
        );
    }
}

/// A low sun, a warm and a cool lamp circling the spheres, and a grey ambient light that the
/// metals mirror.
fn light(ctx: &mut Context, t: f32) {
    let lamp = |phase: f32| {
        [
            3.5 * (t * 0.4 + phase).cos(),
            1.6,
            3.5 * (t * 0.4 + phase).sin(),
        ]
    };
    ctx.gfx.lights = Lights {
        ambient: Color::hex(0xb8c4d8),
        ambient_intensity: 0.35,
        directional: Some(DirectionalLight {
            direction: [-0.5, 0.8, 0.3],
            color: Color::hex(0xfff2e0),
            intensity: 1.6,
            shadow: Some(DirectionalShadow {
                center: [0.0, 0.5, 0.0],
                radius: 5.0,
            }),
        }),
        points: vec![
            PointLight {
                position: lamp(0.0),
                color: Color::hex(0xff9a50),
                intensity: 10.0,
                range: 8.0,
                shadow: None,
                cone: None,
            },
            PointLight {
                position: lamp(std::f32::consts::PI),
                color: Color::hex(0x50b0ff),
                intensity: 8.0,
                range: 8.0,
                shadow: None,
                cone: None,
            },
        ],
        ..Default::default()
    };
}

fn main() -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    env_logger::init();
    run::<Pbr>(AppConfig {
        title: "23_pbr".into(),
        width: 1280,
        height: 720,
        canvas_id: Some("game".into()),
        // The crate's assets/ natively; "assets" next to index.html on the web.
        asset_root: asset_root!(),
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        ..Default::default()
    })
}
