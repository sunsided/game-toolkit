//! The scenes the benchmark draws. Each is fixed: the same draws every frame, from the same
//! seed, so two runs differ only by what the toolkit does with them.

use game_toolkit::prelude::*;

/// One scene of a suite.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scene {
    /// 20 000 sprites of four textures on four layers.
    Sprites,
    /// Rectangles, circles, lines and quads.
    Shapes,
    /// 200 lines of TrueType text.
    Text,
    /// A 256 x 256 tilemap.
    Tilemap,
    /// An egui window over an empty frame.
    Egui,
    /// Sprites and pixel text on a 320 x 180 canvas, with an effect before and after the
    /// upscale.
    Pixel,
    /// 10 000 lit cubes on a ground plane under a sun with a shadow.
    Cubes,
    /// Hills in 100 ground meshes of one material, seen from low above the ground: many
    /// pixels are covered more than once.
    Terrain,
    /// [`Self::Cubes`] in a material that sorts its instances nearest first.
    Sorted,
    /// 2 500 cubes under 256 point lights, two of them with shadows.
    Lights,
    /// 2 000 see-through cubes over the ground.
    Glass,
    /// [`Self::Cubes`] with an effect on the HDR scene.
    Graded,
    /// [`Self::Cubes`] seen from the middle of the grid: three of four cubes are out of view.
    Inside,
    /// [`Self::Cubes`] kept on the GPU, in 100 instance sets of 100 cubes.
    Retained,
}

impl Scene {
    /// The name in reports and `--save` files.
    pub fn name(self) -> String {
        format!("{self:?}").to_lowercase()
    }
}

/// Side of the cube grid of [`Scene::Cubes`].
const GRID: usize = 100;
/// Chunks along one side of the terrain.
const CHUNKS: usize = 10;
/// Quads along one side of a terrain chunk.
const CHUNK_QUADS: usize = 24;
/// Side of a terrain chunk, in metres.
const CHUNK_SIZE: f32 = 16.0;

/// Tints its input a little: the smallest effect that reads every pixel once.
const TINT_WGSL: &str = "
@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(input_tex, nearest_sampler, in.uv);
    return vec4<f32>(c.rgb * vec3<f32>(1.0, 0.95, 0.9), c.a);
}
";

/// Lit like the built-in material, for cubes that sort their instances.
const LIT_WGSL: &str = "
@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let lit = in.color.rgb * scene_light(in.world, normalize(in.normal));
    return vec4<f32>(scene_fog(in.world, lit), in.color.a);
}
";

/// See-through, unlit.
const GLASS_WGSL: &str = "
@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color.rgb, 0.35);
}
";

/// Everything the scenes draw, made once.
pub struct World {
    textures: [TextureId; 4],
    /// Sprite positions, in window pixels.
    spots: Vec<[f32; 2]>,
    tilemap: Tilemap,
    /// For [`Scene::Egui`], which needs a window.
    pub ui: Option<Ui>,
    cube: MeshId,
    ground: MeshId,
    /// The terrain's chunks, farthest from the camera first.
    terrain: Vec<MeshId>,
    glass: MaterialId,
    /// Lit, with its instances sorted nearest first.
    sorted: MaterialId,
    /// Heights of the cubes, by grid cell.
    heights: Vec<f32>,
    /// The cubes of [`Scene::Retained`], a set for each 10 x 10 of them.
    cube_sets: Vec<InstanceSetId>,
    /// The effect of [`Scene::Graded`].
    grade: Option<PostEffectId>,
}

impl World {
    /// Make the meshes, textures and effects; `suite` decides which effects there are.
    pub fn new(gfx: &mut Graphics, rng: &mut Rng, suite: &str, ui: Option<Ui>) -> Result<Self> {
        let textures = [0xe0_60_60, 0x60_c0_70, 0x60_80_e0, 0xe0_c0_50].map(|rgb: u32| {
            let pixel = |i: usize| {
                let dark = (i % 64 / 8 + i / 64 / 8).is_multiple_of(2);
                let [_, r, g, b] = rgb.to_be_bytes();
                [r, g, b].map(|c| if dark { c / 2 } else { c })
            };
            let rgba: Vec<u8> = (0..64 * 64)
                .flat_map(|i| {
                    let [r, g, b] = pixel(i);
                    [r, g, b, 255]
                })
                .collect();
            gfx.create_texture_rgba(64, 64, &rgba, Some("bench"))
        });
        let (width, height) = gfx.size();
        let spots = (0..20_000)
            .map(|_| {
                let (x, y) = (rng.next_f32(), rng.next_f32());
                [x * width as f32, y * height as f32]
            })
            .collect();
        let mut tilemap = Tilemap::new(textures[0], [64, 64], [16, 16], 256, 256);
        for y in 0..256 {
            for x in 0..256 {
                tilemap.set(x, y, rng.range_u32(0..16) as u16);
            }
        }

        let (vertices, indices) = cube();
        let cube = gfx.create_mesh(&vertices, &indices);
        let up = [0.0, 1.0, 0.0];
        let corners = [
            [-1.0, 0.0, -1.0],
            [-1.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 0.0, -1.0],
        ];
        let ground = gfx.create_mesh(
            &corners.map(|c| MeshVertex::new(c, up)),
            &[0u16, 1, 2, 0, 2, 3],
        );
        // Rows from the far edge to the near one: the order a game would not sort them in.
        let terrain = (0..CHUNKS * CHUNKS)
            .map(|i| {
                let (vertices, indices) = terrain_chunk(i % CHUNKS, i / CHUNKS);
                gfx.create_mesh(&vertices, &indices)
            })
            .collect();
        let glass =
            MaterialDesc::new("bench.glass", GLASS_WGSL).with_blend(MaterialBlend::Transparent);
        let glass = gfx.create_material(&glass);
        let sorted = MaterialDesc::new("bench.sorted", LIT_WGSL).with_sorted_instances();
        let sorted = gfx.create_material(&sorted);
        let heights: Vec<f32> = (0..GRID * GRID)
            .map(|_| 0.5 + 2.5 * rng.next_f32())
            .collect();
        let cube_sets = (0..GRID * GRID / 100)
            .map(|set| {
                let (column, row) = (set % (GRID / 10) * 10, set / (GRID / 10) * 10);
                let cubes: Vec<_> = (0..100)
                    .map(|i| cube_at(&heights, column + i % 10 + (row + i / 10) * GRID, GRID))
                    .collect();
                gfx.create_instance_set(cube, MaterialId::DEFAULT, &cubes)
            })
            .collect();

        let tint = |gfx: &Graphics| ShaderEffect::new(gfx, "bench.tint", TINT_WGSL);
        let mut grade = None;
        if suite == "pixel" {
            gfx.add_post_effect(PostStage::Canvas, tint(gfx));
            gfx.add_post_effect(PostStage::Window, tint(gfx));
        } else if gfx.hdr_active() {
            grade = Some(gfx.add_post_effect(PostStage::Scene, tint(gfx)));
        }

        Ok(Self {
            textures,
            spots,
            tilemap,
            ui,
            cube,
            ground,
            terrain,
            glass,
            sorted,
            heights,
            cube_sets,
            grade,
        })
    }

    /// Set the camera, lights and effects of `scene`, before its first frame.
    pub fn enter(&mut self, gfx: &mut Graphics, scene: Scene) {
        if let Some(grade) = self.grade {
            gfx.set_post_effect_enabled(grade, scene == Scene::Graded);
        }
        let sun = |radius| DirectionalLight {
            direction: [0.4, 1.0, 0.3],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: Some(DirectionalShadow {
                center: [0.0, 0.0, 0.0],
                radius,
            }),
        };
        gfx.lights = Lights::default();
        let lights = &mut gfx.lights;
        let camera = &mut gfx.camera3d;
        (camera.eye, camera.target) = ([0.0, 40.0, 120.0], [0.0, 0.0, 0.0]);
        match scene {
            Scene::Inside => {
                lights.directional = Some(sun(110.0));
                (camera.eye, camera.target) = ([0.0, 12.0, 0.0], [0.0, 4.0, -100.0]);
            }
            Scene::Terrain => {
                lights.directional = Some(sun(90.0));
                // Low over the near edge, looking across the hills.
                let edge = CHUNKS as f32 * CHUNK_SIZE / 2.0;
                (camera.eye, camera.target) = ([0.0, 9.0, edge], [0.0, 0.0, -edge]);
            }
            Scene::Lights => {
                lights.directional = None;
                lights.points = (0..256_u32)
                    .map(|i| PointLight {
                        position: [
                            (i % 16) as f32 * 6.5 - 49.0,
                            4.0,
                            (i / 16) as f32 * 6.5 - 49.0,
                        ],
                        color: Color::hex(if i.is_multiple_of(2) {
                            0xff_b0_60
                        } else {
                            0x60_a0_ff
                        }),
                        intensity: 6.0,
                        range: 8.0,
                        shadow: (i < 2).then(PointShadow::default),
                        cone: None,
                    })
                    .collect();
            }
            _ => lights.directional = Some(sun(110.0)),
        }
    }

    /// Draw one frame of `scene`.
    pub fn draw(&mut self, scene: Scene, gfx: &mut Graphics, frame: &mut Frame) {
        if scene == Scene::Egui {
            frame.painter(gfx).clear(Color::BLACK);
            let Some(ui) = self.ui.as_mut() else {
                return;
            };
            ui.run(gfx, frame, |egui| {
                egui::Window::new("bench").show(egui, |ui| {
                    for row in 0..24 {
                        ui.horizontal(|ui| {
                            ui.label(format!("row {row}"));
                            let _ = ui.button("button");
                            ui.add(egui::Slider::new(&mut 0.5_f32, 0.0..=1.0));
                        });
                    }
                });
            });
            return;
        }
        let (width, height) = gfx.size();
        let size = [width as f32, height as f32];
        let mut p = frame.painter(gfx);
        p.clear([0.05, 0.06, 0.09, 1.0]);
        match scene {
            Scene::Sprites => self.sprites(&mut p, size, self.spots.len(), 32.0),
            Scene::Shapes => self.shapes(&mut p),
            Scene::Text => {
                for row in 0..200 {
                    let pos = [8.0 + (row / 40) as f32 * 250.0, (row % 40) as f32 * 17.0];
                    p.text(pos, "Score 0123456789, lives 3", 16.0, Color::WHITE);
                }
            }
            Scene::Tilemap => self.tilemap.draw(&mut p),
            Scene::Pixel => {
                self.sprites(&mut p, size, 500, 16.0);
                for row in 0..10 {
                    p.pixel_text(
                        [4.0, 4.0 + row as f32 * 9.0],
                        "SCORE 001200  LIVES 3",
                        1,
                        Color::WHITE,
                    );
                }
            }
            Scene::Cubes | Scene::Graded | Scene::Inside => self.cubes(&mut p, GRID, None),
            Scene::Retained => {
                p.mesh(
                    self.ground,
                    transform::scale([120.0, 1.0, 120.0]),
                    Color::hex(0x40_48_50),
                );
                for set in &self.cube_sets {
                    p.instances(*set);
                }
            }
            Scene::Sorted => self.cubes(&mut p, GRID, Some(self.sorted)),
            Scene::Lights => self.cubes(&mut p, GRID / 2, None),
            Scene::Glass => self.cubes(&mut p, 45, Some(self.glass)),
            Scene::Terrain => {
                for chunk in &self.terrain {
                    p.mesh(
                        *chunk,
                        transform::translation([0.0; 3]),
                        Color::hex(0x5a_8a_4a),
                    );
                }
            }
            Scene::Egui => {}
        }
        // A HUD line, as games have one: a second pass after the meshes.
        p.text([8.0, 8.0], "bench", 16.0, Color::WHITE);
    }

    /// The first `count` sprites, `size` pixels each, spread over the textures and layers
    /// of a `screen`-sized frame.
    fn sprites(&self, p: &mut Painter<'_>, screen: [f32; 2], count: usize, size: f32) {
        for (i, spot) in self.spots.iter().take(count).enumerate() {
            // A small canvas wraps the window-sized positions into itself.
            let pos = [spot[0] % screen[0], spot[1] % screen[1]];
            let sprite = SpriteInstance::at(pos, [size, size]);
            p.sprite_ex(
                self.textures[i % 4],
                sprite,
                (i / 4 % 4) as i16,
                BlendMode::Alpha,
            );
        }
    }

    fn shapes(&self, p: &mut Painter<'_>) {
        for (i, spot) in self.spots.iter().take(8_500).enumerate() {
            let [x, y] = *spot;
            let color = Color::hex([0xe0_60_60, 0x60_c0_70, 0x60_80_e0][i % 3]);
            match i % 17 {
                0..10 => p.rect([x, y], [24.0, 16.0], color),
                10..14 => p.circle([x, y], 10.0, color),
                14..16 => p.line([x, y], [x + 40.0, y + 25.0], 2.0, color),
                _ => {
                    let corners = [
                        [x, y],
                        [x + 30.0, y + 4.0],
                        [x + 26.0, y + 28.0],
                        [x - 4.0, y + 20.0],
                    ];
                    p.quad(corners, color, 0);
                }
            }
        }
    }

    /// A ground plane and `side` x `side` cubes on it, in `material` when given.
    fn cubes(&self, p: &mut Painter<'_>, side: usize, material: Option<MaterialId>) {
        let ground = transform::scale([120.0, 1.0, 120.0]);
        p.mesh(self.ground, ground, Color::hex(0x40_48_50));
        for i in 0..side * side {
            let cube = cube_at(&self.heights, i, side);
            p.mesh_ex(self.cube, cube, material.unwrap_or(MaterialId::DEFAULT));
        }
    }
}

/// Cube `i` of a grid of `side` x `side` cubes over the ground, as high as `heights` says.
fn cube_at(heights: &[f32], i: usize, side: usize) -> MeshInstance {
    let spacing = 200.0 / side as f32;
    let height = heights[i];
    let x = ((i % side) as f32 + 0.5) * spacing - 100.0;
    let z = ((i / side) as f32 + 0.5) * spacing - 100.0;
    let model = transform::mul(
        &transform::translation([x, height / 2.0, z]),
        &transform::scale([1.0, height, 1.0]),
    );
    let color = Color::hex([0xc8_78_50, 0x70_a0_c8, 0xb0_b0_70][i % 3]);
    MeshInstance::new(model, color.to_array())
}

/// A unit cube around the origin, with a normal per face.
fn cube() -> (Vec<MeshVertex>, Vec<u16>) {
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for axis in 0..3 {
        for sign in [-1.0_f32, 1.0] {
            let mut normal = [0.0; 3];
            normal[axis] = sign;
            let base = vertices.len() as u16;
            // The face's corners, counter-clockwise seen from outside.
            for (u, v) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
                let mut pos = [0.0; 3];
                pos[axis] = sign * 0.5;
                pos[(axis + 1) % 3] = u * sign;
                pos[(axis + 2) % 3] = v;
                vertices.push(MeshVertex::new(pos, normal));
            }
            indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
        }
    }
    (vertices, indices)
}

/// Height of the terrain at a point, in metres.
fn height(x: f32, z: f32) -> f32 {
    5.0 * (x * 0.11).sin() * (z * 0.09).cos() + 2.0 * (x * 0.31 + z * 0.23).sin()
}

/// One chunk of the terrain in world coordinates; chunk (0, 0) is the far left one.
fn terrain_chunk(column: usize, row: usize) -> (Vec<MeshVertex>, Vec<u32>) {
    let half = CHUNKS as f32 * CHUNK_SIZE / 2.0;
    let origin = [
        column as f32 * CHUNK_SIZE - half,
        row as f32 * CHUNK_SIZE - half,
    ];
    let step = CHUNK_SIZE / CHUNK_QUADS as f32;
    let side = CHUNK_QUADS + 1;
    let mut vertices = Vec::with_capacity(side * side);
    for i in 0..side * side {
        let x = origin[0] + (i % side) as f32 * step;
        let z = origin[1] + (i / side) as f32 * step;
        // The slope by central differences.
        let dx = height(x + 0.1, z) - height(x - 0.1, z);
        let dz = height(x, z + 0.1) - height(x, z - 0.1);
        let length = (dx * dx + 0.04 + dz * dz).sqrt();
        let normal = [-dx / length, 0.2 / length, -dz / length];
        vertices.push(MeshVertex::new([x, height(x, z), z], normal));
    }
    let mut indices = Vec::with_capacity(CHUNK_QUADS * CHUNK_QUADS * 6);
    for i in 0..CHUNK_QUADS * CHUNK_QUADS {
        let a = (i / CHUNK_QUADS * side + i % CHUNK_QUADS) as u32;
        let b = a + side as u32;
        indices.extend([a, b, a + 1, a + 1, b, b + 1]);
    }
    (vertices, indices)
}
