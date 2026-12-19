//! The cells as meshes, built from boxes and flat faces.
//!
//! Every face carries what the drawing-paper shader needs: its own coordinates in metres in
//! `uv` (for its outline), its size in `data.xy`, its [`Sheet`] in `data.z`, and in `data.w`
//! whether it is ruled by `uv` rather than by where it is in the world: a face of a passage
//! that bends, or of the model, which is ruled as the building is.

use game_toolkit::prelude::*;

use crate::world::{
    BALCONY, Cell, DECK, DOOR, FLIGHT, GATE, HALL, HALL_LENGTH, KIOSK_X, LONG, Link, PASSAGE,
    PILLAR, ROTUNDA, SHORT, SHRINK, SLAB, STAIRWELL, TABLE, TUNNEL, V3, YARD, model, portals,
};

/// The paper a face is drawn on.
#[derive(Copy, Clone)]
pub enum Sheet {
    /// Off-white drafting paper, ruled in blue.
    Paper = 0,
    /// Blueprint: blue, ruled in white.
    Blueprint = 1,
    /// Drafting paper with the hatching of a cut section.
    Section = 2,
}

/// A mesh being put together.
#[derive(Default)]
pub struct Shape {
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
}

/// A rectangle with sides along two of the axes: from `low` to `high` in each.
type Span = [f32; 2];

impl Shape {
    /// A face across `axis` at `at`. `a` and `b` are its extent along the other two axes (z and
    /// y for a face across x, x and z across y, x and y across z), as the shader rules them.
    /// `within` is the larger face it is a piece of, if any: the outline is drawn around that.
    fn face(
        &mut self,
        axis: usize,
        at: f32,
        [a, b]: [Span; 2],
        within: Option<[Span; 2]>,
        sheet: Sheet,
    ) {
        let [wa, wb] = within.unwrap_or([a, b]);
        let place = |a: f32, b: f32| match axis {
            0 => [at, b, a],
            1 => [a, at, b],
            _ => [a, b, at],
        };
        let mut normal = [0.0; 3];
        normal[axis] = 1.0;
        let first = self.vertices.len() as u32;
        for (a, b) in [(a[0], b[0]), (a[1], b[0]), (a[1], b[1]), (a[0], b[1])] {
            let size = [wa[1] - wa[0], wb[1] - wb[0], sheet as u32 as f32, 0.0];
            self.vertices.push(
                MeshVertex::new(place(a, b), normal)
                    .with_uv([a - wa[0], b - wb[0]])
                    .with_data(size),
            );
        }
        self.indices
            .extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
    }

    /// A face with any four corners, for a surface that bends. `uv` is the place of each
    /// corner on the surface in metres and `size` that of the whole surface: the shader rules
    /// the face by them.
    fn quad(
        &mut self,
        corners: [V3; 4],
        uv: [[f32; 2]; 4],
        size: [f32; 2],
        normal: V3,
        sheet: Sheet,
    ) {
        let first = self.vertices.len() as u32;
        let data = [size[0], size[1], sheet as u32 as f32, 1.0];
        for (corner, uv) in corners.into_iter().zip(uv) {
            self.vertices
                .push(MeshVertex::new(corner, normal).with_uv(uv).with_data(data));
        }
        self.indices
            .extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
    }

    /// The shape moved by `link` and ruled as it was before: a model of it.
    fn placed(mut self, link: &Link) -> Self {
        for vertex in &mut self.vertices {
            vertex.pos = link.point(vertex.pos);
            vertex.normal = link.direction(vertex.normal);
            vertex.data[3] = 1.0;
        }
        self
    }

    fn add(&mut self, other: Self) {
        let first = self.vertices.len() as u32;
        self.vertices.extend(other.vertices);
        self.indices
            .extend(other.indices.into_iter().map(|index| first + index));
    }

    /// A box from `min` to `max`. `ends` leaves out the two faces across z, for a corridor.
    fn cuboid(&mut self, min: V3, max: V3, sheet: Sheet, ends: bool) {
        let ([x0, y0, z0], [x1, y1, z1]) = (min, max);
        for x in [x0, x1] {
            self.face(0, x, [[z0, z1], [y0, y1]], None, sheet);
        }
        for y in [y0, y1] {
            self.face(1, y, [[x0, x1], [z0, z1]], None, sheet);
        }
        for z in [z0, z1].into_iter().filter(|_| ends) {
            self.face(2, z, [[x0, x1], [y0, y1]], None, sheet);
        }
    }

    /// A wall across z at `z`, `x` wide and `y` high, with the doorways `holes` left open.
    fn wall(&mut self, z: f32, [x, y]: [Span; 2], holes: &[[Span; 2]], sheet: Sheet) {
        // Cut along every edge of every hole; keep the pieces that are not in one.
        let cuts = |span: Span, axis: usize| {
            let mut at: Vec<f32> = holes.iter().flat_map(|hole| hole[axis]).collect();
            at.extend(span);
            at.retain(|v| (span[0]..=span[1]).contains(v));
            at.sort_by(f32::total_cmp);
            at.dedup();
            at
        };
        let (xs, ys) = (cuts(x, 0), cuts(y, 1));
        for a in xs.windows(2) {
            for b in ys.windows(2) {
                let mid = [0.5 * (a[0] + a[1]), 0.5 * (b[0] + b[1])];
                let open = holes.iter().any(|[hx, hy]| {
                    (hx[0]..hx[1]).contains(&mid[0]) && (hy[0]..hy[1]).contains(&mid[1])
                });
                if !open {
                    self.face(2, z, [[a[0], a[1]], [b[0], b[1]]], Some([x, y]), sheet);
                }
            }
        }
    }

    /// The frame of a doorway in a wall across z: two jambs and a lintel, standing `out`
    /// metres proud of the wall (negative for a wall seen from -z).
    fn frame(&mut self, z: f32, [x, y]: [Span; 2], out: f32, sheet: Sheet) {
        let width = 0.1;
        // Begin just inside the wall, so that no face lies in the wall's own plane.
        let back = z - 0.01_f32.copysign(out);
        let (near, far) = (back.min(z + out), back.max(z + out));
        for left in [x[0] - width, x[1]] {
            let (min, max) = ([left, y[0], near], [left + width, y[1], far]);
            self.cuboid(min, max, sheet, true);
        }
        let (min, max) = (
            [x[0] - width, y[1], near],
            [x[1] + width, y[1] + width, far],
        );
        self.cuboid(min, max, sheet, true);
    }
}

/// The doorways of `cell` as the holes they leave in a wall.
fn openings(cell: Cell, z: f32) -> Vec<[Span; 2]> {
    portals(cell)
        .iter()
        .filter(|portal| portal.z == z)
        .map(|portal| [portal.x, portal.y])
        .collect()
}

/// A corridor of the tunnels' section from z = -`length` to 0, with a rib every few metres.
fn tunnel(length: f32) -> Shape {
    let mut shape = Shape::default();
    let [half, height] = TUNNEL;
    shape.cuboid(
        [-half, 0.0, -length],
        [half, height, 0.0],
        Sheet::Blueprint,
        false,
    );
    let ribs = (length / 4.0).ceil() as u32;
    for i in 1..ribs {
        let z = -length * i as f32 / ribs as f32;
        let (thick, deep) = (0.1, 0.12);
        for x in [-half, half - deep] {
            let (min, max) = ([x, 0.0, z - thick], [x + deep, height, z + thick]);
            shape.cuboid(min, max, Sheet::Paper, true);
        }
        let (min, max) = ([-half, height - deep, z - thick], [half, height, z + thick]);
        shape.cuboid(min, max, Sheet::Paper, true);
    }
    shape
}

/// The slab with its doorways, and the balcony with its railing: what the model on the table
/// is a model of.
fn building() -> Shape {
    let mut shape = Shape::default();
    let [half, deep, height] = SLAB;
    let front = [[-half, half], [0.0, height]];
    let holes = openings(Cell::Yard, 0.0);
    shape.wall(0.0, front, &holes, Sheet::Paper);
    for hole in &holes {
        shape.frame(0.0, *hole, 0.06, Sheet::Section);
    }
    shape.face(2, -deep, front, None, Sheet::Paper);
    for x in [-half, half] {
        shape.face(0, x, [[-deep, 0.0], [0.0, height]], None, Sheet::Section);
    }
    shape.face(
        1,
        height,
        [[-half, half], [-deep, 0.0]],
        None,
        Sheet::Section,
    );

    let [wide, out] = DECK;
    shape.cuboid(
        [-wide, BALCONY - 0.2, 0.0],
        [wide, BALCONY, out],
        Sheet::Blueprint,
        true,
    );
    for x in [-3.0_f32, 3.0] {
        let (min, max) = (
            [x - 0.08, BALCONY - 0.9, 0.0],
            [x + 0.08, BALCONY - 0.2, 1.6],
        );
        shape.cuboid(min, max, Sheet::Section, true);
    }
    let (rail, top) = (0.08, BALCONY + 1.0);
    shape.cuboid(
        [-wide, top - rail, out - rail],
        [wide, top, out],
        Sheet::Blueprint,
        true,
    );
    for x in [-wide, wide - rail] {
        shape.cuboid(
            [x, top - rail, 0.0],
            [x + rail, top, out],
            Sheet::Blueprint,
            true,
        );
    }
    for i in 0..=(2.0 * wide) as u32 {
        let x = (-wide + i as f32).clamp(-wide + 0.03, wide - 0.03);
        let (min, max) = (
            [x - 0.03, BALCONY, out - 0.07],
            [x + 0.03, top - rail, out - 0.01],
        );
        shape.cuboid(min, max, Sheet::Blueprint, true);
    }
    shape
}

/// The table beside the path. On it, on a sheet ruled like the yard, the model of the
/// building and the kiosk the passage that shrinks lets out of.
fn table() -> Shape {
    // What is on the table, in metres of its own, and then made small.
    let [[left, right], [back, front]] = TABLE;
    let mut small = building();
    // The sheet begins at the front of the slab, as the ground of the yard does: behind it
    // the doorways show floors at that height.
    small.face(1, 0.0, [[left, right], [0.0, front]], None, Sheet::Paper);
    let path = [[-TUNNEL[0], TUNNEL[0]], [0.0, front]];
    small.face(1, 0.02, path, None, Sheet::Blueprint);

    let [half, height] = DOOR;
    let (x, top, deep) = ([KIOSK_X - 1.2, KIOSK_X + 1.2], height + 0.8, 2.4);
    let hole = [[KIOSK_X - half, KIOSK_X + half], [0.0, height]];
    small.wall(0.0, [x, [0.0, top]], &[hole], Sheet::Blueprint);
    small.frame(0.0, hole, 0.06, Sheet::Section);
    small.face(2, -deep, [x, [0.0, top]], None, Sheet::Blueprint);
    for x in x {
        small.face(0, x, [[-deep, 0.0], [0.0, top]], None, Sheet::Blueprint);
    }
    small.face(1, top, [x, [-deep, 0.0]], None, Sheet::Section);
    let model = model();
    let mut shape = small.placed(&model);

    // The table itself, at full size: a top just under the sheet, and four legs.
    let [x0, top, z0] = model.point([left, -0.08, back]);
    let [x1, _, z1] = model.point([right, -0.08, front]);
    let (thick, leg) = (0.07, 0.1);
    shape.cuboid([x0, top - thick, z0], [x1, top, z1], Sheet::Paper, true);
    for x in [x0, x1 - leg] {
        for z in [z0, z1 - leg] {
            let (min, max) = ([x, 0.0, z], [x + leg, top - thick, z + leg]);
            shape.cuboid(min, max, Sheet::Section, true);
        }
    }
    shape
}

/// How deep the gate's posts are behind its doorway: more than the box that shows the hall.
const GATE_DEPTH: f32 = 0.3;

/// The yard: the ground, a path, the building, pillars along the path to tell the distance
/// by, and the table with the model.
fn yard() -> Shape {
    let mut shape = Shape::default();
    let far = YARD + 20.0;
    let [half, deep, _] = SLAB;
    // A piece of a sheet without an edge: the ground fades into the paper of the sky. Laid
    // around the slab, not under it: the entrance shows the tunnel's floor at that height.
    let endless = Some([[-1e4, 1e4]; 2]);
    // Nor under the gate, where its doorway shows the floor of the hall: there it lies a
    // little lower, for the eye that looks through the frame from behind.
    let ([gate, front], [reach, _]) = (GATE, DOOR);
    let (left, right, back) = (gate - reach, gate + reach, front - GATE_DEPTH);
    let lawn = [
        [[-far, far], [-far, -deep]],
        [[-far, -half], [-deep, 0.0]],
        [[half, far], [-deep, 0.0]],
        [[-far, left], [0.0, far]],
        [[right, far], [0.0, far]],
        [[left, right], [0.0, back]],
        [[left, right], [front, far]],
    ];
    for across in lawn {
        shape.face(1, 0.0, across, endless, Sheet::Paper);
    }
    shape.face(
        1,
        -0.01,
        [[left, right], [back, front]],
        endless,
        Sheet::Paper,
    );
    // A little above the ground, so that the two do not share a plane.
    let path = [[-TUNNEL[0], TUNNEL[0]], [0.0, 30.0]];
    shape.face(1, 0.02, path, None, Sheet::Blueprint);
    shape.add(building());

    for (i, z) in [6.0_f32, 12.0, 18.0, 24.0].into_iter().enumerate() {
        for x in [-4.0_f32, 4.0] {
            let sheet = if i % 2 == 0 {
                Sheet::Section
            } else {
                Sheet::Blueprint
            };
            let (min, max) = ([x - 0.4, 0.0, z - 0.4], [x + 0.4, 1.0 + i as f32, z + 0.4]);
            shape.cuboid(min, max, sheet, true);
        }
    }
    shape.add(table());

    // The gate: two posts and a lintel around its doorway, deep enough behind it to hide the
    // box that shows the hall, and a little into the opening, so that they share no plane
    // with that box.
    let ([x, z], [half, height]) = (GATE, DOOR);
    let (wide, inside) = (0.3, 0.02);
    let (back, front) = (z - GATE_DEPTH, z + inside);
    let top = height + wide;
    for (left, right) in [
        (x - half - wide, x - half + inside),
        (x + half - inside, x + half + wide),
    ] {
        shape.cuboid(
            [left, 0.0, back],
            [right, top, front],
            Sheet::Blueprint,
            true,
        );
    }
    let (min, max) = ([x - half, height - inside, back], [x + half, top, front]);
    shape.cuboid(min, max, Sheet::Blueprint, true);
    shape
}

/// The rotunda on one of its sheets: a square room with a door, around a pillar. Sheet 0 is
/// drawn on paper and sheet 1 as a blueprint, so that it shows which one a wall is on.
fn rotunda(sheet: u8) -> Shape {
    let mut shape = Shape::default();
    let [half, height] = ROTUNDA;
    let (room, post) = match sheet {
        0 => (Sheet::Paper, Sheet::Section),
        _ => (Sheet::Blueprint, Sheet::Paper),
    };
    shape.cuboid([-half, 0.0, -2.0 * half], [half, height, 0.0], room, false);
    let section = [[-half, half], [0.0, height]];
    shape.face(2, -2.0 * half, section, None, room);
    let holes = openings(Cell::Rotunda(sheet), 0.0);
    shape.wall(0.0, section, &holes, room);
    for hole in &holes {
        shape.frame(0.0, *hole, -0.06, Sheet::Section);
    }
    shape.cuboid(
        [-PILLAR, 0.0, -half - PILLAR],
        [PILLAR, height, -half + PILLAR],
        post,
        true,
    );
    shape
}

/// The hall as it was built: a square tube with the door in its front wall and its far end
/// open. The floor is a blueprint and the other three sides paper, so that it shows from
/// every one of them which was the floor.
fn hall() -> Shape {
    let mut shape = Shape::default();
    let (side, length) = (2.0 * HALL, HALL_LENGTH);
    let floor = [[-HALL, HALL], [-length, 0.0]];
    shape.face(1, 0.0, floor, None, Sheet::Blueprint);
    shape.face(1, side, floor, None, Sheet::Paper);
    for x in [-HALL, HALL] {
        shape.face(0, x, [[-length, 0.0], [0.0, side]], None, Sheet::Paper);
    }
    let section = [[-HALL, HALL], [0.0, side]];
    let holes = openings(Cell::Hall(0), 0.0);
    shape.wall(0.0, section, &holes, Sheet::Paper);
    for hole in &holes {
        shape.frame(0.0, *hole, -0.06, Sheet::Section);
    }
    shape
}

/// A corridor of `cell` that is straight on its plan, `half` wide to either side and `height`
/// high, from z = 0 to -`length`: as it is seen, bent, in `rings` pieces along it.
fn bent(cell: Cell, [half, height]: [f32; 2], length: f32, rings: u32, sheet: Sheet) -> Shape {
    /// How many strips each side is made of: a side that rolls is no plane.
    const STRIPS: u32 = 4;
    let mut shape = Shape::default();
    // The section on the plan, corner by corner, and which way each side faces.
    let corners = [[-half, 0.0], [half, 0.0], [half, height], [-half, height]];
    let inward = [[0.0, 1.0], [-1.0, 0.0], [0.0, -1.0], [1.0, 0.0]];
    for side in 0..4 {
        let ([ax, ay], [bx, by]) = (corners[side], corners[(side + 1) % 4]);
        let wide = (bx - ax).abs() + (by - ay).abs();
        let [nx, ny] = inward[side];
        for (ring, strip) in (0..rings).flat_map(|ring| (0..STRIPS).map(move |strip| (ring, strip)))
        {
            let along = [ring, ring + 1].map(|ring| length * ring as f32 / rings as f32);
            let across = [strip, strip + 1].map(|strip| strip as f32 / STRIPS as f32);
            // The corner `across` the side and `along` the corridor, and where it is on the side.
            let at = |across: f32, along: f32| {
                let (x, y) = (ax + (bx - ax) * across, ay + (by - ay) * across);
                (cell.seen([x, y, -along]), [wide * across, along])
            };
            let quad = [
                at(across[0], along[0]),
                at(across[1], along[0]),
                at(across[1], along[1]),
                at(across[0], along[1]),
            ];
            let middle = [0.0, 0.5 * height, -0.5 * (along[0] + along[1])];
            shape.quad(
                quad.map(|(corner, _)| corner),
                quad.map(|(_, uv)| uv),
                [wide, length],
                cell.turned(middle, [nx, ny, 0.0]),
                sheet,
            );
        }
    }
    shape
}

/// The stairwell: a shaft with a doorway at the top of one end and a door at the bottom of
/// the other, a landing, and a flight of steps between them.
fn stairs() -> Shape {
    let mut shape = Shape::default();
    let [half, height] = DOOR;
    let (floor, end) = (-BALCONY, -STAIRWELL);
    shape.cuboid(
        [-half, floor, end],
        [half, height, 0.0],
        Sheet::Paper,
        false,
    );
    let section = [[-half, half], [floor, height]];
    for (z, out) in [(0.0, -0.06), (end, 0.06)] {
        let holes = openings(Cell::Stairs, z);
        shape.wall(z, section, &holes, Sheet::Paper);
        for hole in &holes {
            shape.frame(z, *hole, out, Sheet::Section);
        }
    }
    shape.cuboid(
        [-half, floor, FLIGHT[1]],
        [half, 0.0, 0.0],
        Sheet::Blueprint,
        true,
    );
    let steps = 20;
    let run = (FLIGHT[1] - FLIGHT[0]) / steps as f32;
    let riser = BALCONY / steps as f32;
    for i in 0..steps {
        let z = FLIGHT[1] - run * i as f32;
        let top = -riser * (i as f32 + 0.5);
        shape.cuboid(
            [-half, floor, z - run],
            [half, top, z],
            Sheet::Blueprint,
            true,
        );
    }
    shape
}

/// The meshes the cells are drawn with; [`mesh_of`] says which one a cell takes.
pub fn meshes() -> Vec<Shape> {
    vec![
        yard(),
        tunnel(LONG),
        tunnel(SHORT),
        stairs(),
        rotunda(0),
        rotunda(1),
        hall(),
        bent(
            Cell::Twist(0),
            [HALL, 2.0 * HALL],
            PASSAGE,
            48,
            Sheet::Paper,
        ),
        bent(Cell::Shrink, DOOR, SHRINK, 64, Sheet::Blueprint),
    ]
}

/// Which of [`meshes`] `cell` is drawn with, and by how many quarters about the hall's axis
/// it is rolled.
pub fn mesh_of(cell: Cell) -> (usize, u8) {
    match cell {
        Cell::Yard => (0, 0),
        Cell::Long => (1, 0),
        Cell::Short => (2, 0),
        Cell::Stairs => (3, 0),
        Cell::Rotunda(sheet) => (4 + usize::from(sheet % 2), 0),
        Cell::Hall(quarter) => (6, quarter),
        Cell::Twist(quarter) => (7, quarter),
        Cell::Shrink => (8, 0),
    }
}

/// What a doorway shows the next cell on: the inside of a box behind it, one unit wide and
/// high and one deep along -z, to be scaled to the doorway. A box rather than a flat face, so
/// that nothing is cut off when the eye is about to go through.
///
/// It is drawn on `sheet` where it shows no cell: see [`sheet_of`].
pub fn doorway(sheet: Sheet) -> Shape {
    let mut shape = Shape::default();
    shape.cuboid([-0.5, 0.0, -1.0], [0.5, 1.0, 0.0], sheet, false);
    shape.face(2, -1.0, [[-0.5, 0.5], [0.0, 1.0]], None, sheet);
    shape
}

/// The sheet most of `cell` is drawn on. A doorway that is too small in the picture to be
/// given a view of the cell behind it is drawn on that sheet, so that it looks like one.
pub fn sheet_of(cell: Cell) -> Sheet {
    match cell {
        Cell::Long | Cell::Short | Cell::Shrink | Cell::Rotunda(1) => Sheet::Blueprint,
        _ => Sheet::Paper,
    }
}
