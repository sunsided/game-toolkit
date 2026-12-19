//! A building that cannot be built, to walk through: a tunnel in a slab no thicker than a
//! wall that is 40 m long from the inside, ends on a balcony above its own entrance, and is
//! 3 m long on the way back; and stairs that lead down from the balcony to a door onto the
//! same balcony. Runs natively and in the browser (`task web WEB_DIR=examples/21_noneuclidean`).
//!
//! The building is four ordinary places ([`world`]) joined by doorways. A doorway shows the
//! place behind it through a scene view: the place is drawn into a texture by a camera that
//! stands where the player would stand there, and the doorway shows the texel under each of
//! its pixels. Doorways seen through doorways are drawn first, a few levels deep.
//!
//! The two tunnels share their openings, so the doorway the player steps out of keeps leading
//! back the way they came while it is in the picture, and changes only when nobody looks.
//!
//! Everything is drawn as a technical drawing, off-white paper ruled in blue and blueprints
//! ruled in white, by one shader that rules the faces by where they are in the world.
//!
//! Keys: W A S D or the arrows walk and turn, Shift runs, a click captures the mouse to look
//! around, Esc gives it back (and quits when it is free).

mod geometry;
mod world;

use game_toolkit::prelude::*;

use world::{Cell, Player, Portal};

/// How many scene views the doorways of one frame share. Each is as large as the window.
const MAX_VIEWS: usize = 8;
/// How many doorways deep the player sees; a doorway beyond that is blank blueprint.
const MAX_DEPTH: u32 = 3;
/// How far a doorway's box reaches behind its wall.
const DOORWAY_DEPTH: f32 = 0.3;

/// The off-white of the paper, which is also the sky.
const PAPER: Color = Color::rgb(0.93, 0.91, 0.84);
/// The blue of the ink.
const INK: Color = Color::rgb(0.10, 0.24, 0.52);

/// The drawing-paper material. A face is ruled every quarter metre and every metre along the
/// two axes it lies in, outlined along its edges (`uv` is the place on the face in metres,
/// `data.xy` its size), and tinted by its sheet (`data.z`, see `geometry::Sheet`). The lines
/// are as wide as pixels, not metres, and fade out where they would come too close together.
///
/// `params` of the instance is a plane: what lies behind it is not drawn. A cell seen
/// through a doorway is cut off at the doorway that way, as the camera stands behind it.
const SHEET_WGSL: &str = "
fn ruled(at: f32, period: f32, px: f32) -> f32 {
    let per_pixel = max(fwidth(at), 1e-6);
    let off = abs(fract(at / period + 0.5) - 0.5) * period;
    let cover = clamp(0.5 * px + 0.5 - off / per_pixel, 0.0, 1.0);
    return cover * clamp((period / per_pixel - 3.0) / 9.0, 0.0, 1.0);
}

fn grain(at: vec2<f32>) -> f32 {
    return fract(sin(dot(floor(at * 96.0), vec2<f32>(12.9898, 78.233))) * 43758.5453);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let facing = abs(normalize(in.normal));
    var at = in.world.xz;
    if facing.x > facing.y && facing.x > facing.z {
        at = in.world.zy;
    } else if facing.z > facing.y {
        at = in.world.xy;
    }
    let fine = max(ruled(at.x, 0.25, 1.0), ruled(at.y, 0.25, 1.0));
    let coarse = max(ruled(at.x, 1.0, 1.5), ruled(at.y, 1.0, 1.5));
    // The outline: two pixels wide, less on a face that is only a few pixels across.
    let across = min(in.data.x / max(fwidth(in.uv.x), 1e-6), in.data.y / max(fwidth(in.uv.y), 1e-6));
    let rim = min(min(in.uv.x, in.data.x - in.uv.x), min(in.uv.y, in.data.y - in.uv.y));
    let outline = clamp(min(2.0, 0.2 * across) - rim / max(fwidth(rim), 1e-6), 0.0, 1.0);
    let hatch = ruled(in.uv.x + in.uv.y, 0.2, 1.0);
    let fibre = (grain(at) - 0.5) * clamp(1.0 - fwidth(at.x) * 96.0, 0.0, 1.0);

    var paper = srgb_to_linear(vec3<f32>(0.93, 0.91, 0.84));
    var ink = srgb_to_linear(vec3<f32>(0.10, 0.24, 0.52));
    var drawn = max(max(0.22 * fine, 0.5 * coarse), 0.9 * outline);
    if in.data.z > 1.5 {
        drawn = max(drawn, 0.55 * hatch);
    } else if in.data.z > 0.5 {
        paper = srgb_to_linear(vec3<f32>(0.07, 0.22, 0.47));
        ink = srgb_to_linear(vec3<f32>(0.88, 0.93, 0.98));
    }
    // Walls a shade darker than floors, like the toned faces of an elevation.
    let tone = 1.0 - 0.09 * facing.x - 0.04 * facing.z + 0.03 * fibre;
    // Lines sink into the paper with distance.
    let far = 1.0 - exp(-0.012 * distance(in.world, scene.eye_time.xyz));
    let colour = mix(mix(paper * tone, ink, drawn), paper, 0.85 * far);

    if dot(in.params.xyz, in.world) + in.params.w < 0.0 {
        discard;
    }
    return vec4<f32>(colour, 1.0);
}
";

/// What a doorway shows: the texel of the next cell's scene view under each pixel. The view
/// is as large as the scene and drawn by a camera that looks the same way, so the two fit.
const DOORWAY_WGSL: &str = "
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if dot(in.params.xyz, in.world) + in.params.w < 0.0 {
        discard;
    }
    return vec4<f32>(textureLoad(mesh_texture, vec2<i32>(in.clip.xy), 0).rgb, 1.0);
}
";

/// A cell as one camera sees it: through the doorways that lead there, or with the player's
/// own eyes.
struct Sight {
    cell: Cell,
    camera: Camera3D,
    /// The plane the cell is cut off at, as the shaders take it; see [`Portal::beyond`].
    beyond: [f32; 4],
    /// The part of the screen the cell shows in, in clip space: left, bottom, right, top.
    screen: [f32; 4],
    /// How many doorways the camera looks through.
    depth: u32,
}

/// What both painters can do.
trait Meshes {
    fn plain(&mut self, mesh: MeshId, instance: MeshInstance, material: MaterialId);
    fn textured(
        &mut self,
        mesh: MeshId,
        instance: MeshInstance,
        material: MaterialId,
        texture: TextureId,
    );
}

impl Meshes for Painter<'_> {
    fn plain(&mut self, mesh: MeshId, instance: MeshInstance, material: MaterialId) {
        self.mesh_ex(mesh, instance, material);
    }

    fn textured(
        &mut self,
        mesh: MeshId,
        instance: MeshInstance,
        material: MaterialId,
        texture: TextureId,
    ) {
        self.mesh_textured(mesh, instance, material, texture);
    }
}

impl Meshes for ScenePainter<'_> {
    fn plain(&mut self, mesh: MeshId, instance: MeshInstance, material: MaterialId) {
        self.mesh_ex(mesh, instance, material);
    }

    fn textured(
        &mut self,
        mesh: MeshId,
        instance: MeshInstance,
        material: MaterialId,
        texture: TextureId,
    ) {
        self.mesh_textured(mesh, instance, material, texture);
    }
}

struct Impossible {
    player: Player,
    /// One mesh for each of [`Cell::ALL`].
    cells: Vec<MeshId>,
    doorway: MeshId,
    sheet: MaterialId,
    window: MaterialId,
    /// The scene views made so far, and how many of them this frame has used.
    views: Vec<SceneView>,
    used: usize,
    captured: bool,
}

/// Where `portal` is on screen for a camera with `view_proj`: left, bottom, right and top in
/// clip space. `None` when it is behind the camera or off screen.
fn on_screen(view_proj: &Mat4, portal: &Portal) -> Option<[f32; 4]> {
    /// How far in front of the eye a place must be to have a place on screen.
    const AHEAD: f32 = 1e-6;
    let clip = portal.corners().map(|[x, y, z]| {
        let m = view_proj;
        [0, 1, 3].map(|row| m[0][row] * x + m[1][row] * y + m[2][row] * z + m[3][row])
    });
    // The outline of the part in front of the eye, however near: on the step through a
    // doorway all of it is nearer than the near plane, and yet it fills the picture.
    let mut outline = Vec::with_capacity(8);
    for (i, a) in clip.iter().enumerate() {
        let b = clip[(i + 1) % clip.len()];
        if a[2] > AHEAD {
            outline.push(*a);
        }
        if (a[2] > AHEAD) != (b[2] > AHEAD) {
            let t = (AHEAD - a[2]) / (b[2] - a[2]);
            outline.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, AHEAD]);
        }
    }
    if outline.is_empty() {
        return None;
    }
    let along = |axis: usize| outline.iter().map(move |c| c[axis] / c[2]);
    let rect = [
        along(0).fold(f32::MAX, f32::min),
        along(1).fold(f32::MAX, f32::min),
        along(0).fold(f32::MIN, f32::max),
        along(1).fold(f32::MIN, f32::max),
    ];
    overlap(rect, [-1.0, -1.0, 1.0, 1.0])
}

/// The part two screen rectangles share, if any.
fn overlap(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let rect = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (rect[0] < rect[2] && rect[1] < rect[3]).then_some(rect)
}

impl Impossible {
    /// A scene view for this frame, as large as the scene; `None` when all are in use.
    fn next_view(&mut self, gfx: &mut Graphics) -> Option<SceneView> {
        let (width, height) = gfx.size();
        if self.used == self.views.len() && self.views.len() < MAX_VIEWS {
            self.views.push(gfx.create_scene_view(width, height));
        }
        let view = *self.views.get(self.used)?;
        gfx.resize_scene_view(view, width, height);
        self.used += 1;
        Some(view)
    }

    /// Draw the cell of `sight`: first what its doorways show, each into a scene view of its
    /// own, then the cell with them, into `into` or else the frame itself.
    fn show(
        &mut self,
        gfx: &mut Graphics,
        frame: &mut Frame,
        sight: &Sight,
        into: Option<SceneView>,
    ) {
        let view_proj = Camera::view_proj(&sight.camera);
        let mut doorways = Vec::new();
        for portal in self.player.doorways(sight.cell) {
            if !portal.faces(sight.camera.eye) {
                continue;
            }
            let seen = on_screen(&view_proj, &portal).and_then(|at| overlap(at, sight.screen));
            let Some(screen) = seen else {
                continue;
            };
            let view = (sight.depth < MAX_DEPTH)
                .then(|| self.next_view(gfx))
                .flatten();
            if let Some(view) = view {
                // The camera that sees the next cell as the player would from here.
                let mut camera = sight.camera;
                camera.eye = portal.link.point(camera.eye);
                camera.target = portal.link.point(camera.target);
                let next = Sight {
                    cell: portal.to,
                    camera,
                    beyond: portal.beyond(),
                    screen,
                    depth: sight.depth + 1,
                };
                self.show(gfx, frame, &next, Some(view));
            }
            doorways.push((portal, view));
        }

        match into {
            Some(view) => {
                let mut painter = frame.scene_view(gfx, view, &sight.camera);
                painter.clear(PAPER);
                self.queue(&mut painter, sight, &doorways);
            }
            None => {
                let mut painter = frame.painter(gfx);
                painter.clear(PAPER);
                self.queue(&mut painter, sight, &doorways);
                self.legend(&mut painter);
            }
        }
    }

    /// Queue the cell of `sight` and its `doorways`, each with the view it shows if it got one.
    fn queue(
        &self,
        painter: &mut impl Meshes,
        sight: &Sight,
        doorways: &[(Portal, Option<SceneView>)],
    ) {
        let instance = |model| MeshInstance::new(model, [1.0; 4]).with_params(sight.beyond);
        let cell = Cell::ALL.iter().position(|cell| *cell == sight.cell);
        painter.plain(
            self.cells[cell.unwrap_or(0)],
            instance(transform::identity()),
            self.sheet,
        );
        for (portal, view) in doorways {
            let (width, height) = (portal.x[1] - portal.x[0], portal.y[1] - portal.y[0]);
            let middle = 0.5 * (portal.x[0] + portal.x[1]);
            let model = transform::mul(
                &transform::translation([middle, portal.y[0], portal.z]),
                &transform::scale([width, height, DOORWAY_DEPTH * portal.side]),
            );
            let (mesh, instance) = (self.doorway, instance(model));
            match view {
                Some(view) => painter.textured(mesh, instance, self.window, view.texture()),
                None => painter.plain(mesh, instance, self.sheet),
            }
        }
    }

    /// The title block: where the player is, as a drawing would name it.
    fn legend(&self, painter: &mut Painter<'_>) {
        let [_, y, z] = self.player.pos;
        let title = match self.player.cell {
            Cell::Yard if y > 1.0 => format!("ELEVATION  balcony  +{y:.2} m"),
            Cell::Yard => "SITE PLAN  yard  +0.00 m".to_owned(),
            Cell::Long => format!("SECTION A-A  tunnel  {:.1} of {:.0} m", -z, world::LONG),
            Cell::Short => format!("SECTION B-B  tunnel  {:.1} of {:.0} m", -z, world::SHORT),
            Cell::Stairs => format!("SECTION C-C  stairs  {y:+.2} m"),
        };
        // On a label of its own, as the drawing behind it may be blue.
        painter.rect([12.0, 12.0], [620.0, 66.0], INK);
        painter.rect([14.0, 14.0], [616.0, 62.0], PAPER);
        painter.text([24.0, 20.0], &title, 22.0, INK);
        let keys = if self.captured {
            "W A S D walk   Shift run   Esc free the mouse"
        } else {
            "W A S D / arrows walk and turn   Shift run   click to look around   Esc quit"
        };
        painter.text([24.0, 50.0], keys, 15.0, INK);
    }
}

impl Impossible {
    /// The meshes and materials, and the lights and lens of `gfx` set for them.
    fn new(gfx: &mut Graphics) -> Self {
        let cells = Cell::ALL
            .map(|cell| {
                let shape = geometry::cell(cell);
                gfx.create_mesh(&shape.vertices, &shape.indices)
            })
            .to_vec();
        let doorway = geometry::doorway();
        let doorway = gfx.create_mesh(&doorway.vertices, &doorway.indices);
        let sheet = MaterialDesc::new("sheet", SHEET_WGSL);
        let window = MaterialDesc::new("doorway", DOORWAY_WGSL).with_texture();
        // The drawing is its own light.
        gfx.lights = Lights {
            directional: None,
            ..Lights::default()
        };
        gfx.camera3d.fov_y = 70.0_f32.to_radians();
        gfx.camera3d.near = 0.05;
        gfx.camera3d.far = 200.0;
        Self {
            player: Player::new(),
            cells,
            doorway,
            sheet: gfx.create_material(&sheet),
            window: gfx.create_material(&window),
            views: Vec::new(),
            used: 0,
            captured: false,
        }
    }

    /// Put the camera of `gfx` where the player's eyes are, and let go of the doorway the
    /// player came out of if it is not in the picture. Before the frame begins: that is when
    /// the camera is read.
    fn look(&mut self, gfx: &mut Graphics) {
        let eye = self.player.eye();
        let [x, y, z] = self.player.forward();
        gfx.camera3d.eye = eye;
        gfx.camera3d.target = [eye[0] + x, eye[1] + y, eye[2] + z];
        let view_proj = Camera::view_proj(&gfx.camera3d);
        self.player
            .watch(|doorway| on_screen(&view_proj, doorway).is_some());
    }

    /// Draw what the player sees into `frame`.
    fn draw(&mut self, gfx: &mut Graphics, frame: &mut Frame) {
        self.used = 0;
        let sight = Sight {
            cell: self.player.cell,
            camera: gfx.camera3d,
            // Nothing is cut off: every place is on the near side of no plane.
            beyond: [0.0, 0.0, 0.0, 1.0],
            screen: [-1.0, -1.0, 1.0, 1.0],
            depth: 0,
        };
        self.show(gfx, frame, &sight, None);
    }
}

impl Game for Impossible {
    fn init(ctx: &mut Context) -> Result<Self> {
        Ok(Self::new(&mut ctx.gfx))
    }

    fn update(&mut self, ctx: &mut Context, dt: f32) {
        let input = &ctx.input;
        if input.key_pressed(Key::Escape) {
            if self.captured {
                self.captured = false;
                let _ = ctx.capture_mouse(false);
            } else {
                ctx.quit();
            }
        } else if input.mouse_pressed(MouseButton::Left) && !self.captured {
            self.captured = ctx.capture_mouse(true).is_ok();
        }
        let input = &ctx.input;
        let held = |keys: [Key; 2]| f32::from(u8::from(keys.iter().any(|k| input.key_held(*k))));
        let player = &mut self.player;
        if self.captured {
            let (dx, dy) = input.mouse_motion();
            player.yaw += 0.0025 * dx;
            player.pitch -= 0.0025 * dy;
        }
        let turn = held([Key::ArrowRight; 2]) - held([Key::ArrowLeft; 2]);
        player.yaw += 2.0 * turn * dt;
        player.pitch = player.pitch.clamp(-1.4, 1.4);

        let ahead = held([Key::KeyW, Key::ArrowUp]) - held([Key::KeyS, Key::ArrowDown]);
        let right = held([Key::KeyD; 2]) - held([Key::KeyA; 2]);
        let speed = if input.key_held(Key::ShiftLeft) {
            9.0
        } else {
            4.0
        };
        let length = (ahead * ahead + right * right).sqrt().max(1.0);
        // Short steps, so that none skips a doorway.
        let steps = (speed * dt / 0.1).ceil().max(1.0);
        let step = speed * dt / steps / length;
        for _ in 0..steps as u32 {
            player.walk(ahead * step, right * step);
        }
        self.look(&mut ctx.gfx);
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        self.draw(&mut ctx.gfx, frame);
    }
}

fn main() -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    env_logger::init();
    run::<Impossible>(AppConfig {
        title: "21_noneuclidean".into(),
        width: 1280,
        height: 720,
        canvas_id: Some("game".into()),
        // Nothing to preload: no manifest needed on the web.
        web_preload: Some(Vec::new()),
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        ..Default::default()
    })
}

/// The picture itself, drawn without a window. These need a GPU and skip without one.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::f32::consts::PI;

    use super::*;

    const SIZE: (u32, u32) = (640, 360);

    /// Whether `pixel` is blueprint blue rather than paper.
    fn is_blueprint([r, _, b, _]: [u8; 4]) -> bool {
        b > r.saturating_add(40)
    }

    /// Whether `pixel` is paper rather than blueprint.
    fn is_paper([r, g, b, _]: [u8; 4]) -> bool {
        r > 150 && g > 150 && b < r.saturating_add(25)
    }

    /// The example on a device without a window, or `None` (the test skips) without a GPU.
    fn game() -> Option<(Graphics, Impossible)> {
        let config = AppConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            msaa_samples: 4,
            ..Default::default()
        }
        .graphics_config();
        let made = pollster::block_on(Graphics::headless(SIZE.0, SIZE.1, &config));
        let mut gfx = match made {
            Ok(gfx) => gfx,
            Err(e) => {
                eprintln!("skipped: no GPU ({e})");
                return None;
            }
        };
        let game = Impossible::new(&mut gfx);
        Some((gfx, game))
    }

    /// Draw one frame as `player` sees it and return the pixel at `at`, a fraction of the
    /// picture from its top left. With `SHOTS` set to a directory, the frame is saved there
    /// as `name`.png.
    fn seen(
        (gfx, game): &mut (Graphics, Impossible),
        player: Player,
        name: &str,
        at: [f32; 2],
    ) -> [u8; 4] {
        game.player = player;
        game.look(gfx);
        if let Some(dir) = std::env::var_os("SHOTS") {
            gfx.request_screenshot(std::path::Path::new(&dir).join(format!("{name}.png")));
        }
        let mut frame = gfx.begin_frame().expect("a frame");
        game.draw(gfx, &mut frame);
        gfx.present(frame);
        let pixels = gfx.read_output().expect("the frame's pixels");
        // The mean of a few pixels, so that a ruled line through the place does not decide.
        let (x, y) = (at[0] * SIZE.0 as f32, at[1] * SIZE.1 as f32);
        let mut sum = [0_u32; 4];
        for (dx, dy) in (0..5).flat_map(|dx| (0..5).map(move |dy| (dx, dy))) {
            let i = ((y as usize + dy - 2) * SIZE.0 as usize + x as usize + dx - 2) * 4;
            for (sum, byte) in sum.iter_mut().zip(&pixels[i..i + 4]) {
                *sum += u32::from(*byte);
            }
        }
        sum.map(|sum| (sum / 25) as u8)
    }

    /// What each doorway shows, checked in the pictures of a walk through the building. One
    /// test, so that only one device is made.
    #[test]
    fn every_doorway_shows_the_next_place() {
        let Some(mut game) = game() else {
            return;
        };
        let place = |cell, pos, yaw, pitch| Player {
            cell,
            pos,
            yaw,
            pitch,
            held: None,
        };
        // From the yard the entrance shows the long tunnel, blueprint blue, and far down it
        // the paper of the yard seen from the balcony. Beside the entrance the slab is paper.
        seen(&mut game, Player::new(), "yard", [0.5, 0.5]);
        let near = place(Cell::Yard, [0.0, 0.0, 4.5], 0.0, 0.0);
        let wall = seen(&mut game, near, "entrance", [0.42, 0.5]);
        assert!(is_blueprint(wall), "inside the entrance: {wall:?}");
        let end = seen(&mut game, near, "entrance", [0.5, 0.5]);
        assert!(is_paper(end), "the far end of the tunnel: {end:?}");
        let slab = seen(&mut game, near, "entrance", [0.2, 0.4]);
        assert!(is_paper(slab), "the slab: {slab:?}");
        // On the sill the tunnel's floor shows, not the ground of the yard under the slab.
        let down = place(Cell::Yard, [0.0, 0.0, 2.0], 0.0, -0.5);
        let sill = seen(&mut game, down, "sill", [0.53, 0.606]);
        assert!(is_blueprint(sill), "the sill of the entrance: {sill:?}");

        // Inside the long tunnel, looking on: blue walls, the bright opening far ahead.
        let tunnel = place(Cell::Long, [0.0, 0.0, -6.0], 0.0, 0.0);
        let ahead = seen(&mut game, tunnel, "long", [0.5, 0.5]);
        assert!(is_paper(ahead), "the end of the long tunnel: {ahead:?}");
        let side = seen(&mut game, tunnel, "long", [0.1, 0.5]);
        assert!(is_blueprint(side), "the tunnel wall: {side:?}");

        // On the balcony, looking back at the opening: the short tunnel, and the yard at
        // ground level through it.
        let balcony = place(Cell::Yard, [0.0, world::BALCONY, 2.0], 0.0, 0.0);
        let back = seen(&mut game, balcony, "balcony", [0.5, 0.42]);
        assert!(
            is_paper(back),
            "the yard through the short tunnel: {back:?}"
        );
        let wall = seen(&mut game, balcony, "balcony", [0.3, 0.5]);
        assert!(is_blueprint(wall), "the short tunnel's wall: {wall:?}");

        // The same place, but stepped out of the long tunnel backwards: the opening shows
        // the long tunnel still, its roof where the yard was, until the player looks away.
        // Held from the first frame outside, when the opening is nearer than the near plane.
        for step in [0.0667, 0.028] {
            game.1.player = place(Cell::Long, [0.0, 0.0, 0.5 - world::LONG], PI, 0.0);
            while game.1.player.cell == Cell::Long {
                game.1.player.walk(-step, 0.0);
                game.1.look(&mut game.0);
            }
            let held = game.1.player.held;
            assert!(held.is_some(), "held on stepping out, {step} m a frame");
        }
        let backed = Player {
            pos: balcony.pos,
            ..game.1.player
        };
        let roof = seen(&mut game, backed, "backed_out", [0.5, 0.4264]);
        assert!(is_blueprint(roof), "the long tunnel's roof: {roof:?}");
        assert!(game.1.player.held.is_some(), "held while it is watched");
        // A quarter turn is enough: the opening is out of the picture, if not behind.
        let away = Player {
            yaw: backed.yaw + 0.5 * PI,
            ..backed
        };
        seen(&mut game, away, "looked_away", [0.5, 0.5]);
        assert!(game.1.player.held.is_none(), "let go of when out of sight");

        // At the top of the stairs, looking down them: the blue landing.
        let top = place(Cell::Yard, [world::DOOR_X, world::BALCONY, 1.2], 0.0, -0.5);
        let landing = seen(&mut game, top, "stairs_top", [0.45, 0.65]);
        assert!(is_blueprint(landing), "the landing: {landing:?}");

        // Half way down, and at the door at the bottom, which shows the yard from the
        // balcony.
        let flight = place(Cell::Stairs, [0.0, -1.8, -4.5], 0.0, -0.3);
        seen(&mut game, flight, "stairs", [0.5, 0.5]);
        let door = place(Cell::Stairs, [0.0, -world::BALCONY, -8.5], 0.0, 0.0);
        let out = seen(&mut game, door, "door", [0.5, 0.2]);
        assert!(is_paper(out), "the yard through the door: {out:?}");

        // From behind, the slab is only a wall.
        let behind = place(Cell::Yard, [3.0, 0.0, -9.0], PI, 0.1);
        let rear = seen(&mut game, behind, "behind", [0.5, 0.5]);
        assert!(is_paper(rear), "the back of the slab: {rear:?}");
        let oblique = place(Cell::Yard, [-11.0, 0.0, 7.0], 1.2, 0.15);
        seen(&mut game, oblique, "oblique", [0.5, 0.5]);
    }
}
