//! The four cells as meshes, built from boxes and flat faces.
//!
//! Every face carries what the drawing-paper shader needs: its own coordinates in metres in
//! `uv` (for its outline), its size in `data.xy`, and its [`Sheet`] in `data.z`.

use game_toolkit::prelude::*;

use crate::world::{
    BALCONY, Cell, DECK, DOOR, FLIGHT, LONG, SHORT, SLAB, STAIRWELL, TUNNEL, V3, YARD, portals,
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

/// The yard: the ground, a path, the slab with its four doorways, the balcony and its
/// railing, and pillars along the path to tell the distance by.
fn yard() -> Shape {
    let mut shape = Shape::default();
    let far = YARD + 20.0;
    let [half, deep, height] = SLAB;
    // A piece of a sheet without an edge: the ground fades into the paper of the sky. Laid
    // around the slab, not under it: the entrance shows the tunnel's floor at that height.
    let endless = Some([[-1e4, 1e4]; 2]);
    for z in [[-far, -deep], [0.0, far]] {
        shape.face(1, 0.0, [[-far, far], z], endless, Sheet::Paper);
    }
    for x in [[-far, -half], [half, far]] {
        shape.face(1, 0.0, [x, [-deep, 0.0]], endless, Sheet::Paper);
    }
    // A little above the ground, so that the two do not share a plane.
    let path = [[-TUNNEL[0], TUNNEL[0]], [0.0, 30.0]];
    shape.face(1, 0.02, path, None, Sheet::Blueprint);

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

/// The mesh of `cell`.
pub fn cell(cell: Cell) -> Shape {
    match cell {
        Cell::Yard => yard(),
        Cell::Long => tunnel(LONG),
        Cell::Short => tunnel(SHORT),
        Cell::Stairs => stairs(),
    }
}

/// What a doorway shows the next cell on: the inside of a box behind it, one unit wide and
/// high and one deep along -z, to be scaled to the doorway. A box rather than a flat face, so
/// that nothing is cut off when the eye is about to go through.
pub fn doorway() -> Shape {
    let mut shape = Shape::default();
    shape.cuboid([-0.5, 0.0, -1.0], [0.5, 1.0, 0.0], Sheet::Blueprint, false);
    shape.face(2, -1.0, [[-0.5, 0.5], [0.0, 1.0]], None, Sheet::Blueprint);
    shape
}
