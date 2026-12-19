//! The impossible building: its places and the doorways that join them, and walking through
//! them. No drawing here.
//!
//! Each [`Cell`] is ordinary geometry in coordinates of its own (metres, y up). A [`Portal`]
//! is a doorway on a plane across the z axis; walking through it puts the player into another
//! cell, moved by the portal's [`Link`]. What makes the building impossible is only which
//! doorway leads where:
//!
//! ```text
//!   yard, entrance (ground) --> long tunnel, 40 m --> yard, opening on the balcony
//!   yard, opening on the balcony --> short tunnel, 3 m --> yard, entrance
//!   yard, stair doorway (balcony) <--> stairs, 3.6 m down <--> yard, door on the balcony
//!   yard, left door <--> rotunda, sheet 0 <-- once around the pillar --> rotunda, sheet 1
//!   rotunda, sheet 1, the same door <--> hall
//!   hall, open end --> passage that rolls a quarter --> hall, open end, on the next wall
//!   yard, right door <--> passage that shrinks <--> yard, kiosk on the table, an eighth the size
//!   yard, a doorway of the model on the table --> where that doorway of the building leads
//!   yard, gate on the lawn, from its front <--> hall, second door
//! ```
//!
//! The entrance leads into the long tunnel and the balcony opening into the short one, so the
//! way in is long and the way back short. Both tunnels are level, yet the balcony is 3.6 m up.
//! The stairs lead down from the balcony and arrive on it.
//!
//! The rotunda is two rooms in one place, its sheets, joined along a cut from the pillar to
//! the east wall: a lap around the pillar ends in the other sheet, and only the second lap
//! where the first began. The pillar hides where the sheets meet.
//!
//! The hall is one room in four cells, a quarter turn about its long axis apart, so that in
//! each of them the player stands upright on what is a wall in the next. The passage behind
//! it rolls by that quarter on its way ([`Cell::seen`]) and comes out of the end it left by.
//! The passage that shrinks grows narrower by the same rule, and the player with it: on its
//! plan it is a straight corridor.
//!
//! The gate on the lawn is a doorway in no wall: from its front it leads into the hall, and
//! from behind it is a frame to walk through.
//!
//! On the table in the yard stands a model of the building, and it is the building: each of
//! its doorways leads where the real one does, eight times the size.
//!
//! A tunnel's far end arrives in an opening that leads into the other tunnel, so a player who
//! walks backwards, eyes on the tunnel, would see it change at the moment of stepping out.
//! Hence the doorway the player comes out of leads back the way they came for as long as it
//! is in sight ([`Player::held`]), and where it always does once it has been out of sight.

use std::f32::consts::{FRAC_PI_2, PI};

/// A point or direction: x, y (up), z.
pub type V3 = [f32; 3];

/// How high the balcony is above the yard, and how far the stairs go down.
pub const BALCONY: f32 = 3.6;
/// Length of the tunnel behind the entrance.
pub const LONG: f32 = 40.0;
/// Length of the tunnel behind the opening on the balcony.
pub const SHORT: f32 = 3.0;
/// Length of the stairwell, from its doorway at the top to the door at the bottom.
pub const STAIRWELL: f32 = 10.0;
/// Where the flight of stairs begins and ends, behind the top doorway.
pub const FLIGHT: [f32; 2] = [-7.5, -1.5];
/// Where the doors beside the entrance and the opening are, left and right of the middle.
pub const DOOR_X: f32 = 3.1;
/// Half the width of the tunnels, and their height.
pub const TUNNEL: [f32; 2] = [1.1, 2.5];
/// Half the width of the doors, and their height.
pub const DOOR: [f32; 2] = [0.7, 2.2];
/// How far the eyes are above the feet of a player of full size.
pub const EYE: f32 = 1.65;
/// Half the side of the rotunda, and its height.
pub const ROTUNDA: [f32; 2] = [5.0, 3.0];
/// Half the side of the pillar in the rotunda's middle.
pub const PILLAR: f32 = 1.0;
/// Half the side of the hall's square section. The hall and the passage behind it roll about
/// the middle of that section.
pub const HALL: f32 = 2.5;
/// Length of the hall.
pub const HALL_LENGTH: f32 = 8.0;
/// Length of the passage that rolls.
pub const PASSAGE: f32 = 12.0;
/// Length of the passage that shrinks, on its plan: as many strides as it takes.
pub const SHRINK: f32 = 24.0;
/// How many times smaller the model on the table is than the building, and the player who
/// comes out of the passage that shrinks.
pub const MODEL: f32 = 8.0;
/// Where the middle of the foot of the slab's front is in the model.
pub const MODEL_AT: V3 = [8.7, 1.0, 4.4];
/// The top of the table the model stands on, in the model's own metres: from where to where
/// along x and along z.
pub const TABLE: [[f32; 2]; 2] = [[-7.2, 12.0], [-4.8, 14.4]];
/// Where the kiosk stands beside the model, in the model's own metres: the passage that
/// shrinks lets out of its door.
pub const KIOSK_X: f32 = 9.2;

/// Where the gate stands on the lawn: x and z. Its front looks along +z.
pub const GATE: [f32; 2] = [-6.8, 1.8];
/// Where the door is that the gate leads to, along the hall's front wall.
pub const GATE_DOOR: f32 = 1.6;

/// One of the places.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Cell {
    /// Outside: the ground, the thin slab with the entrance, and the balcony on its front.
    Yard,
    /// The tunnel behind the entrance.
    Long,
    /// The tunnel behind the opening on the balcony.
    Short,
    /// The stairwell.
    Stairs,
    /// The room around the pillar, on its sheet 0 or 1.
    Rotunda(u8),
    /// The hall, rolled by so many quarters.
    Hall(u8),
    /// The passage that rolls, from the hall of this quarter to that of the next.
    Twist(u8),
    /// The passage that shrinks.
    Shrink,
}

/// 0 at 0 and below, 1 at 1 and above, and level at both.
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How steep [`smooth`] is at `t`.
fn slope(t: f32) -> f32 {
    6.0 * t.clamp(0.0, 1.0) * (1.0 - t.clamp(0.0, 1.0))
}

/// `[x, y]` turned by `angle` about the z axis.
fn spun([x, y]: [f32; 2], angle: f32) -> [f32; 2] {
    let (sin, cos) = angle.sin_cos();
    [x * cos - y * sin, x * sin + y * cos]
}

fn unit([x, y, z]: V3) -> V3 {
    let length = (x * x + y * y + z * z).sqrt().max(1e-9);
    [x / length, y / length, z / length]
}

/// How deep into the passage that shrinks the place `s` metres into its plan is: the metres
/// of the plan up to there, each as small as it is, added up.
fn depth(s: f32) -> f32 {
    const STEPS: u32 = 48;
    let inside = s.clamp(0.0, SHRINK);
    let step = inside / STEPS as f32;
    let small = |s: f32| Cell::Shrink.small(-s);
    let sum: f32 = (0..STEPS).map(|i| small((i as f32 + 0.5) * step)).sum();
    sum * step + (s - inside) * small(s)
}

impl Cell {
    /// How far the cell is rolled about the hall's axis at `z`, in radians, and by how much
    /// more for every metre of z. Nothing, but in the passage that rolls.
    fn roll(self, z: f32) -> [f32; 2] {
        match self {
            Self::Twist(_) => {
                let t = -z / PASSAGE;
                [-FRAC_PI_2 * smooth(t), FRAC_PI_2 * slope(t) / PASSAGE]
            }
            _ => [0.0; 2],
        }
    }

    /// How small things are at `z` of the cell's plan: 1, but in the passage that shrinks.
    pub fn small(self, z: f32) -> f32 {
        match self {
            Self::Shrink => MODEL.powf(-smooth(-z / SHRINK)),
            _ => 1.0,
        }
    }

    /// Where a place of the cell's plan is seen. The player walks the plan, where every floor
    /// is level and every corridor straight; two passages are bent out of theirs.
    pub fn seen(self, [x, y, z]: V3) -> V3 {
        match self {
            Self::Twist(_) => {
                let [x, y] = spun([x, y - HALL], self.roll(z)[0]);
                [x, y + HALL, z]
            }
            Self::Shrink => {
                let small = self.small(z);
                [x * small, y * small, -depth(-z)]
            }
            _ => [x, y, z],
        }
    }

    /// The direction `[dx, dy, dz]` at a place of the plan, as it is seen.
    pub fn turned(self, [x, y, z]: V3, [dx, dy, dz]: V3) -> V3 {
        match self {
            Self::Twist(_) => {
                let [angle, rate] = self.roll(z);
                // A place off the axis goes around it on the way along the passage.
                let [ax, ay] = spun([x, y - HALL], angle + FRAC_PI_2);
                let [bx, by] = spun([dx, dy], angle);
                unit([bx + rate * dz * ax, by + rate * dz * ay, dz])
            }
            Self::Shrink => {
                // And towards the axis where the passage narrows.
                let narrows = MODEL.ln() * slope(-z / SHRINK) / SHRINK;
                unit([dx + narrows * x * dz, dy + narrows * y * dz, dz])
            }
            _ => [dx, dy, dz],
        }
    }

    /// The place of the plan that is seen at `[x, y, z]`: [`Self::seen`] undone, near the
    /// ends of the cell, where the doorways are.
    fn plan(self, [x, y, z]: V3) -> V3 {
        match self {
            Self::Twist(_) => {
                let [x, y] = spun([x, y - HALL], -self.roll(z)[0]);
                [x, y + HALL, z]
            }
            Self::Shrink if z < -0.5 * depth(SHRINK) => {
                let z = (z + depth(SHRINK)) * MODEL - SHRINK;
                [x * MODEL, y * MODEL, z]
            }
            _ => [x, y, z],
        }
    }
}

/// How a place in one cell becomes a place in another: so many quarter turns about the z
/// axis, then a half turn about the y axis or none, then so many times the size, then a
/// shift.
#[derive(Copy, Clone, Debug)]
pub struct Link {
    pub turn: bool,
    pub roll: u8,
    pub scale: f32,
    pub shift: V3,
}

impl Link {
    /// A link that neither rolls nor scales.
    const fn to(turn: bool, shift: V3) -> Self {
        Self {
            turn,
            roll: 0,
            scale: 1.0,
            shift,
        }
    }

    pub fn point(&self, p: V3) -> V3 {
        let [x, y, z] = self.direction(p);
        let [sx, sy, sz] = self.shift;
        [
            x * self.scale + sx,
            y * self.scale + sy,
            z * self.scale + sz,
        ]
    }

    pub fn direction(&self, [x, y, z]: V3) -> V3 {
        let [x, y] = match self.roll % 4 {
            0 => [x, y],
            1 => [-y, x],
            2 => [-x, -y],
            _ => [y, -x],
        };
        if self.turn { [-x, y, -z] } else { [x, y, z] }
    }

    pub fn yaw(&self, yaw: f32) -> f32 {
        if self.turn { yaw + PI } else { yaw }
    }

    /// The link the other way.
    fn inverse(&self) -> Self {
        // A half turn about y makes a roll about z its own opposite.
        let roll = if self.turn {
            self.roll
        } else {
            (4 - self.roll) % 4
        };
        let back = Self {
            turn: self.turn,
            roll,
            scale: 1.0 / self.scale,
            shift: [0.0; 3],
        };
        let [x, y, z] = back.point(self.shift);
        Self {
            shift: [-x, -y, -z],
            ..back
        }
    }

    /// This link, taken from where `first` leads. `first` must not turn.
    fn after(&self, first: &Self) -> Self {
        debug_assert!(!first.turn, "only a link that does not turn can come first");
        Self {
            turn: self.turn,
            roll: (self.roll + first.roll) % 4,
            scale: self.scale * first.scale,
            shift: self.point(first.shift),
        }
    }
}

/// A doorway of a cell, on the plane `z`, leading into the cell `to`.
#[derive(Copy, Clone, Debug)]
pub struct Portal {
    /// Left and right edge.
    pub x: [f32; 2],
    /// Sill and lintel.
    pub y: [f32; 2],
    pub z: f32,
    /// Which side of the plane the cell is on: 1 for +z, -1 for -z.
    pub side: f32,
    pub to: Cell,
    pub link: Link,
}

impl Portal {
    /// Whether `eye` is on the cell's side of the doorway, where it can be seen and entered.
    /// In the doorway itself it still is: the step through it has not been taken.
    pub fn faces(&self, eye: V3) -> bool {
        (eye[2] - self.z) * self.side >= 0.0
    }

    /// Whether a step of the feet from `from` to `to`, both on the plan of `cell`, goes through
    /// the doorway.
    fn crossed(&self, cell: Cell, from: V3, to: V3) -> bool {
        /// How far beside the doorway a step still goes through it: what rounding makes of a
        /// place on its very edge, as the feet are at the end of the passage that rolls.
        const SLACK: f32 = 1e-4;
        let before = (cell.seen(from)[2] - self.z) * self.side;
        let after = (cell.seen(to)[2] - self.z) * self.side;
        if before < 0.0 || after >= 0.0 {
            return false;
        }
        // Where the step meets the doorway, taken on the plan and seen there: a passage bends
        // along the step, and its end is the doorway's shape only at its end.
        let t = before / (before - after);
        let meets: [f32; 3] = std::array::from_fn(|i| from[i] + (to[i] - from[i]) * t);
        let [x, y, _] = cell.seen(meets);
        (self.x[0] - SLACK..=self.x[1] + SLACK).contains(&x)
            && (self.y[0] - 0.1..=self.y[1]).contains(&y)
    }

    /// The four corners, for finding where the doorway is on screen.
    pub fn corners(&self) -> [V3; 4] {
        let ([x0, x1], [y0, y1], z) = (self.x, self.y, self.z);
        [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    }

    /// The doorway this one arrives in, turned around to lead back into `from`, the cell this
    /// one is in; and which of the doorways of [`Self::to`] it is.
    fn back(&self, from: Cell) -> Option<(usize, Self)> {
        let middle = [
            0.5 * (self.x[0] + self.x[1]),
            0.5 * (self.y[0] + self.y[1]),
            self.z,
        ];
        let [x, y, z] = self.link.point(middle);
        // The one on that plane that the cell behind this doorway is on the right side of.
        let side = if self.link.turn {
            self.side
        } else {
            -self.side
        };
        portals(self.to)
            .into_iter()
            .enumerate()
            .find(|(_, there)| {
                (there.z - z).abs() < 1e-3
                    && there.side == side
                    && (there.x[0]..=there.x[1]).contains(&x)
                    && (there.y[0]..=there.y[1]).contains(&y)
            })
            .map(|(at, there)| {
                let back = Self {
                    to: from,
                    link: self.link.inverse(),
                    ..there
                };
                (at, back)
            })
    }

    /// What is left of the other cell when seen through this doorway: `[0, 0, c, d]`, where
    /// the places with `c z + d >= 0` are beyond the doorway.
    pub fn beyond(&self) -> [f32; 4] {
        let [_, _, z] = self.link.point([0.0, 0.0, self.z]);
        let [_, _, away] = self.link.direction([0.0, 0.0, -self.side]);
        [0.0, 0.0, away, -away * z]
    }
}

/// A doorway `half` wide around `x` with its sill at `y`.
const fn portal(x: f32, y: f32, [half, height]: [f32; 2], z: f32, side: f32) -> Portal {
    Portal {
        x: [x - half, x + half],
        y: [y, y + height],
        z,
        side,
        to: Cell::Yard,
        link: Link::to(false, [0.0; 3]),
    }
}

/// The six doorways in the front of the slab, which is the plane z = 0 of the yard.
fn building() -> Vec<Portal> {
    let to = |portal: Portal, to, turn, shift| Portal {
        to,
        link: Link::to(turn, shift),
        ..portal
    };
    let front = |x, y, size| portal(x, y, size, 0.0, 1.0);
    vec![
        to(front(0.0, 0.0, TUNNEL), Cell::Long, false, [0.0; 3]),
        to(
            front(0.0, BALCONY, TUNNEL),
            Cell::Short,
            false,
            [0.0, -BALCONY, 0.0],
        ),
        to(
            front(DOOR_X, BALCONY, DOOR),
            Cell::Stairs,
            false,
            [-DOOR_X, -BALCONY, 0.0],
        ),
        to(
            front(-DOOR_X, BALCONY, DOOR),
            Cell::Stairs,
            true,
            [-DOOR_X, -2.0 * BALCONY, -STAIRWELL],
        ),
        to(
            front(-DOOR_X, 0.0, DOOR),
            Cell::Rotunda(0),
            false,
            [DOOR_X, 0.0, 0.0],
        ),
        to(
            front(DOOR_X, 0.0, DOOR),
            Cell::Shrink,
            false,
            [-DOOR_X, 0.0, 0.0],
        ),
    ]
}

/// The gate on the lawn: into the hall by its second door.
fn gate() -> Portal {
    let [x, z] = GATE;
    Portal {
        to: Cell::Hall(0),
        link: Link::to(false, [GATE_DOOR - x, 0.0, -z]),
        ..portal(x, 0.0, DOOR, z, 1.0)
    }
}

/// Where a place of the yard is in its model on the table.
pub fn model() -> Link {
    Link {
        scale: 1.0 / MODEL,
        ..Link::to(false, MODEL_AT)
    }
}

/// A doorway of the yard as the model has it: as much smaller, and leading where it does.
fn modelled(door: Portal) -> Portal {
    let model = model();
    let [x0, y0, z] = model.point([door.x[0], door.y[0], door.z]);
    let [x1, y1, _] = model.point([door.x[1], door.y[1], door.z]);
    Portal {
        x: [x0, x1],
        y: [y0, y1],
        z,
        link: door.link.after(&model.inverse()),
        ..door
    }
}

/// The door of the kiosk on the table: into the small end of the passage that shrinks.
fn kiosk() -> Portal {
    modelled(Portal {
        to: Cell::Shrink,
        link: Link {
            scale: 1.0 / MODEL,
            ..Link::to(true, [KIOSK_X / MODEL, 0.0, -depth(SHRINK)])
        },
        ..portal(KIOSK_X, 0.0, DOOR, 0.0, 1.0)
    })
}

/// A doorway of the hall as it is in the hall rolled by `quarters`.
fn rolled(door: Portal, quarters: u8) -> Portal {
    // A quarter turn about the hall's axis, which is `HALL` above the floor.
    let about_axis = |roll: u8| {
        let turn = Link {
            roll,
            ..Link::to(false, [0.0; 3])
        };
        let [x, y, _] = turn.point([0.0, HALL, 0.0]);
        Link {
            shift: [-x, HALL - y, 0.0],
            ..turn
        }
    };
    let roll = about_axis(quarters);
    let [x0, y0, _] = roll.point([door.x[0], door.y[0], door.z]);
    let [x1, y1, _] = roll.point([door.x[1], door.y[1], door.z]);
    Portal {
        x: [x0.min(x1), x0.max(x1)],
        y: [y0.min(y1), y0.max(y1)],
        link: door.link.after(&about_axis((4 - quarters) % 4)),
        ..door
    }
}

/// The doorways of `cell`, as they lead when nobody has just come out of one; see
/// [`Player::doorways`].
pub fn portals(cell: Cell) -> Vec<Portal> {
    let to = |portal: Portal, to, turn, shift| Portal {
        to,
        link: Link::to(turn, shift),
        ..portal
    };
    // All of a square section, as the hall and the passage behind it have it.
    let section = |z, side| Portal {
        x: [-HALL, HALL],
        y: [0.0, 2.0 * HALL],
        ..portal(0.0, 0.0, DOOR, z, side)
    };
    match cell {
        Cell::Yard => {
            let mut all = building();
            let model: Vec<Portal> = all.iter().copied().map(modelled).collect();
            all.extend(model);
            all.push(kiosk());
            all.push(gate());
            all
        }
        Cell::Long => vec![
            to(
                portal(0.0, 0.0, TUNNEL, 0.0, -1.0),
                Cell::Yard,
                false,
                [0.0; 3],
            ),
            to(
                portal(0.0, 0.0, TUNNEL, -LONG, 1.0),
                Cell::Yard,
                true,
                [0.0, BALCONY, -LONG],
            ),
        ],
        Cell::Short => vec![
            to(
                portal(0.0, 0.0, TUNNEL, 0.0, -1.0),
                Cell::Yard,
                false,
                [0.0, BALCONY, 0.0],
            ),
            to(
                portal(0.0, 0.0, TUNNEL, -SHORT, 1.0),
                Cell::Yard,
                true,
                [0.0, 0.0, -SHORT],
            ),
        ],
        Cell::Stairs => vec![
            to(
                portal(0.0, 0.0, DOOR, 0.0, -1.0),
                Cell::Yard,
                false,
                [DOOR_X, BALCONY, 0.0],
            ),
            to(
                portal(0.0, -BALCONY, DOOR, -STAIRWELL, 1.0),
                Cell::Yard,
                true,
                [-DOOR_X, 2.0 * BALCONY, -STAIRWELL],
            ),
        ],
        Cell::Rotunda(sheet) => {
            let [half, height] = ROTUNDA;
            let door = portal(0.0, 0.0, DOOR, 0.0, -1.0);
            // The cut, from the pillar to the east wall: a doorway for each side of it.
            let cut = |side| Portal {
                x: [PILLAR, half],
                y: [0.0, height],
                z: -half,
                side,
                to: Cell::Rotunda(1 - sheet),
                link: Link::to(false, [0.0; 3]),
            };
            let door = match sheet {
                0 => to(door, Cell::Yard, false, [-DOOR_X, 0.0, 0.0]),
                _ => to(door, Cell::Hall(0), true, [0.0; 3]),
            };
            vec![door, cut(1.0), cut(-1.0)]
        }
        Cell::Hall(quarter) => {
            let door = to(
                portal(0.0, 0.0, DOOR, 0.0, -1.0),
                Cell::Rotunda(1),
                true,
                [0.0; 3],
            );
            let out = to(
                portal(GATE_DOOR, 0.0, DOOR, 0.0, -1.0),
                Cell::Yard,
                false,
                [GATE[0] - GATE_DOOR, 0.0, GATE[1]],
            );
            vec![
                rolled(door, quarter),
                to(
                    section(-HALL_LENGTH, 1.0),
                    Cell::Twist(quarter),
                    false,
                    [0.0, 0.0, HALL_LENGTH],
                ),
                rolled(out, quarter),
            ]
        }
        Cell::Twist(quarter) => vec![
            to(
                section(0.0, -1.0),
                Cell::Hall(quarter),
                false,
                [0.0, 0.0, -HALL_LENGTH],
            ),
            // Out of the end of the hall it left by, and rolled a quarter: the wall the
            // passage has turned under the player's feet is the floor there.
            Portal {
                to: Cell::Hall((quarter + 1) % 4),
                link: Link {
                    roll: 1,
                    ..Link::to(true, [-HALL, HALL, -HALL_LENGTH - PASSAGE])
                },
                ..section(-PASSAGE, 1.0)
            },
        ],
        Cell::Shrink => {
            let kiosk = kiosk();
            let small = [DOOR[0] / MODEL, DOOR[1] / MODEL];
            vec![
                to(
                    portal(0.0, 0.0, DOOR, 0.0, -1.0),
                    Cell::Yard,
                    false,
                    [DOOR_X, 0.0, 0.0],
                ),
                Portal {
                    to: Cell::Yard,
                    link: kiosk.link.inverse(),
                    ..portal(0.0, 0.0, small, -depth(SHRINK), 1.0)
                },
            ]
        }
    }
}

/// The cut in `cell`, if it has one: from which x on, and on which plane across z. What the
/// eye would see across it is another cell's.
pub fn cut(cell: Cell) -> Option<[f32; 2]> {
    matches!(cell, Cell::Rotunda(_)).then_some([PILLAR, -ROTUNDA[0]])
}

/// A patch the player can stand on: level, or rising along z.
#[derive(Copy, Clone, Debug)]
struct Floor {
    x: [f32; 2],
    z: [f32; 2],
    /// Height at `z[0]`.
    y: f32,
    /// How much it rises for each metre of z.
    rise: f32,
}

impl Floor {
    /// The height of the floor at `x`, `z`, if it reaches there.
    fn height(&self, x: f32, z: f32) -> Option<f32> {
        /// How far past its edge a floor still carries: what rounding makes of a place on the
        /// edge of one floor when it arrives on the edge of the floor behind a doorway.
        const EDGE: f32 = 1e-3;
        let inside = (self.x[0] - EDGE..=self.x[1] + EDGE).contains(&x)
            && (self.z[0] - EDGE..=self.z[1] + EDGE).contains(&z);
        inside.then(|| self.y + self.rise * (z - self.z[0]))
    }

    /// The floor as the model of the yard has it.
    fn modelled(self) -> Self {
        let model = model();
        let [x0, y, z0] = model.point([self.x[0], self.y, self.z[0]]);
        let [x1, _, z1] = model.point([self.x[1], self.y, self.z[1]]);
        Self {
            x: [x0, x1],
            z: [z0, z1],
            y,
            ..self
        }
    }
}

const fn level(x: [f32; 2], z: [f32; 2], y: f32) -> Floor {
    Floor { x, z, y, rise: 0.0 }
}

/// How far the player keeps from walls.
const MARGIN: f32 = 0.3;
/// How far a floor goes on behind a doorway, so that a step can cross it.
const THROUGH: f32 = 0.4;
/// Half the width and the depth of the slab, and its height.
pub const SLAB: [f32; 3] = [6.0, 0.4, 7.2];
/// Half the width and the depth of the balcony.
pub const DECK: [f32; 2] = [5.0, 2.6];
/// How far the yard goes in every direction.
pub const YARD: f32 = 40.0;

/// The part of a floor that reaches into a doorway in a wall on the plane z = 0, the room
/// being on the side `side` of it.
fn sill(x: f32, half: f32, y: f32, side: f32) -> Floor {
    let reach = [-THROUGH * side, MARGIN * side];
    let z = [reach[0].min(reach[1]), reach[0].max(reach[1])];
    level([x - half, x + half], z, y)
}

/// Where the player can stand in the doorways of the slab and on its balcony.
fn stoops() -> Vec<Floor> {
    let (tunnel, door) = (TUNNEL[0] - MARGIN, DOOR[0] - MARGIN);
    vec![
        sill(0.0, tunnel, 0.0, 1.0),
        sill(-DOOR_X, door, 0.0, 1.0),
        sill(DOOR_X, door, 0.0, 1.0),
        // The balcony, inside its railing.
        level(
            [-DECK[0] + MARGIN, DECK[0] - MARGIN],
            [MARGIN, DECK[1] - MARGIN],
            BALCONY,
        ),
        sill(0.0, tunnel, BALCONY, 1.0),
        sill(DOOR_X, door, BALCONY, 1.0),
        sill(-DOOR_X, door, BALCONY, 1.0),
    ]
}

/// Where the player can stand in `cell`, on its plan.
fn floors(cell: Cell) -> Vec<Floor> {
    let tunnel = TUNNEL[0] - MARGIN;
    let door = DOOR[0] - MARGIN;
    let hall = HALL - MARGIN;
    match cell {
        Cell::Yard => {
            // The table, in front of the model and the kiosk, and their doorways.
            let [[left, right], [back, front]] = TABLE;
            // Where the table stands on the ground.
            let model = model();
            let [x0, _, z0] = model.point([left, 0.0, back]);
            let [x1, _, z1] = model.point([right, 0.0, front]);
            let (x0, x1, z0, z1) = (x0 - MARGIN, x1 + MARGIN, z0 - MARGIN, z1 + MARGIN);
            // The ground, around the slab and around the table.
            let mut floors = vec![
                level([-YARD, x0], [MARGIN, YARD], 0.0),
                level([x1, YARD], [MARGIN, YARD], 0.0),
                level([x0, x1], [MARGIN, z0], 0.0),
                level([x0, x1], [z1, YARD], 0.0),
                level([-YARD, YARD], [-YARD, -SLAB[1] - MARGIN], 0.0),
                level([-YARD, -SLAB[0] - MARGIN], [-SLAB[1] - MARGIN, MARGIN], 0.0),
                level([SLAB[0] + MARGIN, YARD], [-SLAB[1] - MARGIN, MARGIN], 0.0),
            ];
            floors.extend(stoops());
            let top = level(
                [left + MARGIN, right - MARGIN],
                [MARGIN, front - MARGIN],
                0.0,
            );
            let small = [top, sill(KIOSK_X, door, 0.0, 1.0)];
            floors.extend(stoops().into_iter().chain(small).map(Floor::modelled));
            floors
        }
        Cell::Long => vec![level([-tunnel, tunnel], [-LONG - THROUGH, THROUGH], 0.0)],
        Cell::Short => vec![level([-tunnel, tunnel], [-SHORT - THROUGH, THROUGH], 0.0)],
        Cell::Stairs => vec![
            level([-door, door], [FLIGHT[1], THROUGH], 0.0),
            Floor {
                x: [-door, door],
                z: FLIGHT,
                y: -BALCONY,
                rise: BALCONY / (FLIGHT[1] - FLIGHT[0]),
            },
            level([-door, door], [-STAIRWELL - THROUGH, FLIGHT[0]], -BALCONY),
        ],
        Cell::Rotunda(_) => {
            let [half, _] = ROTUNDA;
            let (wall, post) = (half - MARGIN, PILLAR + MARGIN);
            // Four strips around the pillar.
            vec![
                level([-wall, wall], [-half + post, -MARGIN], 0.0),
                level([-wall, wall], [-2.0 * half + MARGIN, -half - post], 0.0),
                level([-wall, -post], [-half - post, -half + post], 0.0),
                level([post, wall], [-half - post, -half + post], 0.0),
                sill(0.0, door, 0.0, -1.0),
            ]
        }
        Cell::Hall(quarter) => {
            let mut floors = vec![level([-hall, hall], [-HALL_LENGTH - THROUGH, -MARGIN], 0.0)];
            // The doors are at the foot of the wall only in the hall as it was built.
            if quarter == 0 {
                floors.extend([0.0, GATE_DOOR].map(|x| sill(x, door, 0.0, -1.0)));
            }
            floors
        }
        Cell::Twist(_) => vec![level([-hall, hall], [-PASSAGE - THROUGH, THROUGH], 0.0)],
        Cell::Shrink => vec![level([-door, door], [-SHRINK - THROUGH, THROUGH], 0.0)],
    }
}

/// The floor of `cell` under `x`, `z` that feet at height `y` can step onto, a step being
/// `reach` high at most.
fn floor_at(cell: Cell, x: f32, z: f32, y: f32, reach: f32) -> Option<f32> {
    floors(cell)
        .iter()
        .filter_map(|floor| floor.height(x, z))
        .filter(|height| (height - y).abs() < reach)
        .min_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()))
}

/// Where the player is and looks.
#[derive(Copy, Clone, Debug)]
pub struct Player {
    pub cell: Cell,
    /// The feet, on the plan of the cell.
    pub pos: V3,
    /// Heading in radians: 0 looks along -z, a quarter turn along +x.
    pub yaw: f32,
    /// Looking up (positive) or down, in radians.
    pub pitch: f32,
    /// How large the player is on the plan of the cell: 1 at full size, and so many metres a
    /// stride.
    pub size: f32,
    /// The doorway the player came out of, leading back the way they came, and which of the
    /// doorways of `cell` it is. Kept while it is in sight; see [`Self::watch`].
    pub held: Option<(usize, Portal)>,
}

impl Player {
    /// In the yard, in front of the entrance.
    pub fn new() -> Self {
        Self {
            cell: Cell::Yard,
            pos: [0.0, 0.0, 9.0],
            yaw: 0.0,
            pitch: 0.0,
            size: 1.0,
            held: None,
        }
    }

    /// The doorways of `cell` as they lead now: those of [`portals`], but for the one the
    /// player came out of and still sees.
    pub fn doorways(&self, cell: Cell) -> Vec<Portal> {
        let mut doorways = portals(cell);
        if let Some((at, held)) = self.held.filter(|_| cell == self.cell) {
            doorways[at] = held;
        }
        doorways
    }

    /// Let go of the doorway the player came out of unless the player `sees` it, which is
    /// for the caller to say: it knows the picture. To be called after every move and turn.
    pub fn watch(&mut self, sees: impl Fn(&Portal) -> bool) {
        let eye = self.eye();
        self.held = self
            .held
            .filter(|(_, doorway)| doorway.faces(eye) && sees(doorway));
    }

    /// Where the player looks on the plan of the cell: a unit vector.
    pub fn forward(&self) -> V3 {
        let (sin, cos) = self.yaw.sin_cos();
        let flat = self.pitch.cos();
        [sin * flat, self.pitch.sin(), -cos * flat]
    }

    /// How large the player is as seen: `size`, and smaller the deeper into the passage that
    /// shrinks.
    pub fn scale(&self) -> f32 {
        self.size * self.cell.small(self.pos[2])
    }

    /// The eye, where it looks and which way is up for it, as they are seen in the cell.
    pub fn camera(&self) -> [V3; 3] {
        let [x, y, z] = self.pos;
        let eye = [x, y + EYE * self.size, z];
        [
            self.cell.seen(eye),
            self.cell.turned(eye, self.forward()),
            self.cell.turned(eye, [0.0, 1.0, 0.0]),
        ]
    }

    pub fn eye(&self) -> V3 {
        self.camera()[0]
    }

    /// Step to `to` on the plan of the cell, through a doorway if the step crosses one.
    /// `None` if the step cannot be taken: there is no floor there, or none where the doorway
    /// it crosses lets out, as beside the door behind an opening wider than it.
    fn step(&self, to: V3) -> Option<Self> {
        let reach = 0.5 * self.size;
        for portal in self.doorways(self.cell) {
            if !portal.crossed(self.cell, self.pos, to) {
                continue;
            }
            let size = self.scale() * portal.link.scale;
            let [x, y, z] = portal.to.plan(portal.link.point(self.cell.seen(to)));
            let size = size / portal.to.small(z);
            let y = floor_at(portal.to, x, z, y, 0.5 * size)?;
            return Some(Self {
                cell: portal.to,
                pos: [x, y, z],
                // A link that rolls leads out of a passage that has rolled as far the other
                // way, so the heading on the plan turns only with a half turn.
                yaw: portal.link.yaw(self.yaw),
                size,
                held: portal.back(self.cell),
                ..*self
            });
        }
        let [x, y, z] = to;
        let y = floor_at(self.cell, x, z, y, reach)?;
        Some(Self {
            pos: [x, y, z],
            ..*self
        })
    }

    /// Walk `ahead` metres along the heading and `right` metres across it, on the plan:
    /// through a doorway if the step crosses one, else as far as the floor goes, sliding
    /// along walls.
    pub fn walk(&mut self, ahead: f32, right: f32) {
        let (sin, cos) = self.yaw.sin_cos();
        let dx = sin * ahead + cos * right;
        let dz = -cos * ahead + sin * right;
        let [x, y, z] = self.pos;
        let steps = [[dx, dz], [dx, 0.0], [0.0, dz]];
        let stepped = steps
            .into_iter()
            .find_map(|[dx, dz]| self.step([x + dx, y, z + dz]));
        *self = stepped.unwrap_or(*self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every cell.
    fn all() -> Vec<Cell> {
        let mut all = vec![
            Cell::Yard,
            Cell::Long,
            Cell::Short,
            Cell::Stairs,
            Cell::Shrink,
        ];
        all.extend([0, 1].map(Cell::Rotunda));
        all.extend([0, 1, 2, 3].map(Cell::Hall));
        all.extend([0, 1, 2, 3].map(Cell::Twist));
        all
    }

    /// Walk straight ahead for `strides` of the player's own metres, backwards if they are
    /// negative. Returns the cells the player was in, each once in a row, and how many
    /// strides were walked in each.
    fn stroll(player: &mut Player, strides: f32) -> Vec<(Cell, f32)> {
        let step = 0.1_f32.copysign(strides);
        let mut seen = vec![(player.cell, 0.0)];
        for _ in 0..(strides / step).round() as u32 {
            player.walk(step * player.size, 0.0);
            match seen.last_mut() {
                Some((cell, walked)) if *cell == player.cell => *walked += step.abs(),
                _ => seen.push((player.cell, 0.0)),
            }
        }
        seen
    }

    fn cells(seen: &[(Cell, f32)]) -> Vec<Cell> {
        seen.iter().map(|(cell, _)| *cell).collect()
    }

    /// Turn towards `x`, `z` of the plan and walk as far as it is to there.
    fn go(player: &mut Player, [x, z]: [f32; 2]) -> Vec<Cell> {
        let (dx, dz) = (x - player.pos[0], z - player.pos[2]);
        player.yaw = dx.atan2(-dz);
        cells(&stroll(player, dx.hypot(dz) / player.size))
    }

    #[test]
    fn the_way_in_is_long_and_the_way_back_short() {
        let mut player = Player::new();
        let start = player.pos[2];
        // In: through the entrance, along the tunnel, out onto the balcony.
        let seen = stroll(&mut player, start + LONG + 1.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Long, Cell::Yard]);
        assert!(
            (seen[1].1 - LONG).abs() < 0.3,
            "long tunnel: {} m",
            seen[1].1
        );
        assert!((player.pos[1] - BALCONY).abs() < 1e-3, "on the balcony");
        assert!(player.forward()[2] > 0.9, "looking out over the yard");

        // Back: turn around, through the opening the player just came out of. It was behind
        // the player's back until now.
        player.watch(|_| false);
        player.yaw += PI;
        let seen = stroll(&mut player, SHORT + 3.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Short, Cell::Yard]);
        assert!(
            (seen[1].1 - SHORT).abs() < 0.3,
            "short tunnel: {} m",
            seen[1].1
        );
        assert!(player.pos[1].abs() < 1e-3, "back on the ground");
        assert!(player.pos[2] > 0.0, "in front of the entrance");
    }

    /// Walked backwards, eyes on it, a tunnel is still there when the player steps out: the
    /// opening leads back into it until it has been out of sight.
    #[test]
    fn a_tunnel_walked_backwards_stays_while_it_is_watched() {
        let mut player = Player {
            yaw: PI,
            ..Player::new()
        };
        let way = player.pos[2] + LONG + 1.0;
        // In through the entrance, back first, and out onto the balcony.
        let seen = stroll(&mut player, -way);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Long, Cell::Yard]);
        assert!((player.pos[1] - BALCONY).abs() < 1e-3, "on the balcony");
        assert!(player.forward()[2] < -0.9, "looking into the opening");

        // Watched all the while, the opening leads into the long tunnel: 40 m to the entrance.
        player.watch(|_| true);
        let seen = stroll(&mut player, LONG + 2.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Long, Cell::Yard]);
        assert!(
            (seen[1].1 - LONG).abs() < 0.3,
            "long tunnel: {} m",
            seen[1].1
        );
        assert!(player.pos[1].abs() < 1e-3, "back on the ground");

        // The same again, but out of sight for a moment: now it is the short tunnel.
        let seen = stroll(&mut player, -LONG - 2.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Long, Cell::Yard]);
        player.watch(|_| false);
        let seen = stroll(&mut player, SHORT + 2.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Short, Cell::Yard]);
        assert!(player.pos[1].abs() < 1e-3, "back on the ground");

        // The short tunnel, back first from the balcony, stays short as well.
        let mut player = Player {
            pos: [0.0, BALCONY, 1.0],
            yaw: PI,
            ..Player::new()
        };
        let seen = stroll(&mut player, -SHORT - 2.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Short, Cell::Yard]);
        assert!(player.pos[1].abs() < 1e-3, "on the ground");
        player.watch(|_| true);
        let seen = stroll(&mut player, SHORT + 2.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Short, Cell::Yard]);
        assert!(
            (seen[1].1 - SHORT).abs() < 0.3,
            "short tunnel: {} m",
            seen[1].1
        );
        assert!(
            (player.pos[1] - BALCONY).abs() < 1e-3,
            "on the balcony again"
        );
    }

    #[test]
    fn the_stairs_go_down_and_arrive_where_they_began() {
        let mut player = Player {
            cell: Cell::Yard,
            pos: [DOOR_X, BALCONY, 1.0],
            ..Player::new()
        };
        let mut lowest = f32::MAX;
        let mut seen = vec![player.cell];
        for _ in 0..(STAIRWELL as u32 + 3) * 10 {
            player.walk(0.1, 0.0);
            if player.cell == Cell::Stairs {
                lowest = lowest.min(player.pos[1]);
            }
            if seen.last() != Some(&player.cell) {
                seen.push(player.cell);
            }
        }
        assert_eq!(seen, [Cell::Yard, Cell::Stairs, Cell::Yard]);
        assert!(
            (lowest + BALCONY).abs() < 1e-3,
            "down a whole floor: {lowest}"
        );
        assert!(
            (player.pos[1] - BALCONY).abs() < 1e-3,
            "on the balcony again"
        );
        assert!(
            (player.pos[0] + DOOR_X).abs() < 0.1,
            "out of the other door"
        );

        // And back up through the door the player came out of.
        player.yaw += PI;
        let seen = stroll(&mut player, STAIRWELL + 3.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Stairs, Cell::Yard]);
        assert!(
            (player.pos[0] - DOOR_X).abs() < 0.1,
            "out of the stair doorway"
        );
    }

    #[test]
    fn the_slab_is_thin_and_can_be_walked_around() {
        let mut player = Player {
            pos: [-SLAB[0] - 2.0, 0.0, 9.0],
            ..Player::new()
        };
        let seen = stroll(&mut player, 20.0);
        assert_eq!(cells(&seen), [Cell::Yard], "no doorway beside the slab");
        assert!(player.pos[2] < -SLAB[1] - 5.0, "behind the slab");
        // Straight at the slab's back there is only wall.
        let mut player = Player {
            pos: [0.0, 0.0, -9.0],
            yaw: PI,
            ..Player::new()
        };
        stroll(&mut player, 20.0);
        assert_eq!(player.cell, Cell::Yard);
        assert!(player.pos[2] < -SLAB[1], "stopped by the back of the slab");
    }

    /// One lap around the pillar and the rotunda is its other sheet, where the door leads
    /// elsewhere; the second lap ends where the first began.
    #[test]
    fn the_rotunda_takes_two_laps() {
        let lap = |player: &mut Player, corners: [[f32; 2]; 4]| {
            for corner in corners.into_iter().chain([[0.0, -2.0]]) {
                go(player, corner);
            }
        };
        let east_first = [[3.0, -2.0], [3.0, -8.0], [-3.0, -8.0], [-3.0, -2.0]];
        let west_first = [[-3.0, -2.0], [-3.0, -8.0], [3.0, -8.0], [3.0, -2.0]];
        // Out of the door, wherever that leads now.
        let out = |mut player: Player| {
            go(&mut player, [0.0, 1.0]);
            player.cell
        };
        let mut player = Player {
            cell: Cell::Rotunda(0),
            pos: [0.0, 0.0, -2.0],
            ..Player::new()
        };
        assert_eq!(out(player), Cell::Yard);
        lap(&mut player, east_first);
        assert_eq!(player.cell, Cell::Rotunda(1), "one lap");
        assert_eq!(out(player), Cell::Hall(0));
        lap(&mut player, east_first);
        assert_eq!(player.cell, Cell::Rotunda(0), "two laps");
        assert_eq!(out(player), Cell::Yard);
        // The other way around it is the same, and a lap each way cancel.
        lap(&mut player, west_first);
        assert_eq!(player.cell, Cell::Rotunda(1), "a lap the other way");
        lap(&mut player, east_first);
        assert_eq!(player.cell, Cell::Rotunda(0), "and back");
    }

    /// Out of the hall's open end and through the passage, the player is in the hall again,
    /// on the next of its walls. Four times around is home.
    #[test]
    fn the_passage_rolls_the_hall_a_quarter_each_time() {
        let mut player = Player {
            cell: Cell::Hall(0),
            pos: [0.5, 0.0, -1.0],
            ..Player::new()
        };
        for quarter in 0..4 {
            let seen = stroll(&mut player, HALL_LENGTH + PASSAGE + 1.0);
            let next = (quarter + 1) % 4;
            assert_eq!(
                cells(&seen),
                [Cell::Hall(quarter), Cell::Twist(quarter), Cell::Hall(next)]
            );
            assert!(
                (seen[1].1 - PASSAGE).abs() < 0.3,
                "passage: {} m",
                seen[1].1
            );
            assert!(player.pos[1].abs() < 1e-3, "on the floor of the hall");
            assert!(player.forward()[2] > 0.9, "out of the end it went in by");
            // Around, and in again.
            player.watch(|_| false);
            player.yaw += PI;
        }
        assert_eq!(player.cell, Cell::Hall(0), "four quarters and home");

        // Half way into the passage and back out: the quarter it was.
        stroll(&mut player, HALL_LENGTH + 0.5 * PASSAGE);
        assert_eq!(player.cell, Cell::Twist(0));
        let [_, _, up] = player.camera();
        assert!(up[0].abs() > 0.5 && up[1] > 0.5, "rolled half way: {up:?}");
        player.yaw += PI;
        stroll(&mut player, 0.5 * PASSAGE + 2.0);
        assert_eq!(player.cell, Cell::Hall(0));

        // Backwards through it, eyes on the hall: the open end leads back into the passage
        // the player came out of, and so into the hall as it was.
        let mut player = Player {
            cell: Cell::Hall(0),
            pos: [0.0, 0.0, -7.0],
            yaw: PI,
            ..Player::new()
        };
        let seen = stroll(&mut player, -PASSAGE - 2.0);
        assert_eq!(cells(&seen), [Cell::Hall(0), Cell::Twist(0), Cell::Hall(1)]);
        player.watch(|_| true);
        let seen = stroll(&mut player, PASSAGE + 3.0);
        assert_eq!(cells(&seen), [Cell::Hall(1), Cell::Twist(0), Cell::Hall(0)]);
    }

    /// The passage lets out wherever across it the player walks, and at whatever angle: at its
    /// far end the feet are on the very edge of the doorway there, the wall of the hall.
    #[test]
    fn the_passage_lets_out_all_across_it() {
        for (i, yaw) in (0..45).flat_map(|i| [-0.45, 0.0, 0.3].map(move |yaw| (i, yaw))) {
            let x = -2.2 + 0.1 * i as f32;
            // From a step short of the end, where the passage has not rolled all the way yet,
            // and from just before it.
            for (step, short) in [(0.21, 0.14), (0.21, 0.02), (0.1, 0.02), (0.033, 0.02)] {
                let mut player = Player {
                    cell: Cell::Twist(1),
                    pos: [x, 0.0, -PASSAGE + short],
                    yaw,
                    ..Player::new()
                };
                for _ in 0..8 {
                    player.walk(step, 0.0);
                }
                assert_eq!(player.cell, Cell::Hall(2), "from x = {x}, heading {yaw}");
                // And back in by the near end.
                let mut player = Player {
                    cell: Cell::Twist(1),
                    pos: [x, 0.0, -short],
                    yaw: PI + yaw,
                    ..Player::new()
                };
                for _ in 0..8 {
                    player.walk(step, 0.0);
                }
                assert_eq!(
                    player.cell,
                    Cell::Hall(1),
                    "back from x = {x}, heading {yaw}"
                );
            }
        }
    }

    /// Wherever the player wanders, there is a floor underfoot: no doorway lets out beside
    /// the floor behind it, and no step ends past a doorway it did not go through.
    #[test]
    fn a_wanderer_always_stands_on_a_floor() {
        let mut seed = 12345_u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % 10_000) as f32 / 10_000.0
        };
        // From in front of each of the yard's doors, from the balcony and from the table.
        let small = 1.0 / MODEL;
        let mut starts = vec![
            (Cell::Yard, [0.0, 0.0, 3.0], 1.0),
            (Cell::Yard, [-DOOR_X, 0.0, 2.0], 1.0),
            (Cell::Yard, [DOOR_X, 0.0, 2.0], 1.0),
            (Cell::Yard, [GATE[0], 0.0, GATE[1] + 1.0], 1.0),
            (Cell::Yard, [0.0, BALCONY, 1.0], 1.0),
            (Cell::Yard, model().point([0.0, 0.0, 3.0]), small),
            (Cell::Rotunda(1), [0.0, 0.0, -2.0], 1.0),
        ];
        // And from both ends of the passage, on every wall of the hall.
        for quarter in 0..4 {
            starts.push((Cell::Hall(quarter), [0.6, 0.0, -7.0], 1.0));
            starts.push((Cell::Twist(quarter), [-0.6, 0.0, -PASSAGE + 1.0], 1.0));
        }
        let mut visited = Vec::new();
        for (cell, pos, size) in starts {
            let mut player = Player {
                cell,
                pos,
                size,
                ..Player::new()
            };
            let (mut turn, mut ahead, mut right) = (0.0, 0.1, 0.0);
            for step in 0..30_000 {
                if step % 40 == 0 {
                    turn = (random() - 0.5) * 0.12;
                    ahead = [0.1, 0.1, 0.1, -0.1, 0.073, 0.021][(random() * 6.0) as usize % 6];
                    right = [0.0, 0.0, 0.05, -0.05][(random() * 4.0) as usize % 4];
                    // Now and then square to the walls, as a player heads for a doorway.
                    if random() < 0.3 {
                        player.yaw = (random() * 4.0).floor() * FRAC_PI_2;
                        turn = 0.0;
                    }
                }
                player.yaw += turn;
                player.walk(ahead * player.size, right * player.size);
                let [x, y, z] = player.pos;
                assert!(
                    floor_at(player.cell, x, z, y, 1e-3).is_some(),
                    "no floor in {:?} at {:?}, step {step}",
                    player.cell,
                    player.pos
                );
                // Nor past the end of a place that ends in a doorway.
                let ends = match player.cell {
                    Cell::Long => Some(LONG),
                    Cell::Short => Some(SHORT),
                    Cell::Stairs => Some(STAIRWELL),
                    Cell::Hall(_) => Some(HALL_LENGTH),
                    Cell::Twist(_) => Some(PASSAGE),
                    Cell::Shrink => Some(SHRINK),
                    Cell::Yard | Cell::Rotunda(_) => None,
                };
                if let Some(length) = ends {
                    let inside = (-length..=0.0).contains(&z);
                    assert!(inside, "past the end of {:?} at {z}", player.cell);
                }
                if !visited.contains(&player.cell) {
                    visited.push(player.cell);
                }
            }
        }
        // The walks get around: they are a test of more than the yard.
        for cell in all() {
            assert!(visited.contains(&cell), "{cell:?} was not visited");
        }
    }

    /// The passage that shrinks lets the player out on the table, an eighth the size; the
    /// model there is the building; and the passage back makes the player full size again.
    #[test]
    fn the_passage_that_shrinks_leads_to_the_model() {
        let mut player = Player {
            pos: [DOOR_X, 0.0, 2.0],
            ..Player::new()
        };
        let seen = stroll(&mut player, 2.0 + SHRINK + 0.5);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Shrink, Cell::Yard]);
        assert!(
            (seen[1].1 - SHRINK).abs() < 0.3,
            "as many strides as its plan is long: {}",
            seen[1].1
        );
        assert!(
            (player.size - 1.0 / MODEL).abs() < 1e-4,
            "small: {}",
            player.size
        );
        assert!((player.pos[1] - MODEL_AT[1]).abs() < 1e-3, "on the table");
        assert!(player.forward()[2] > 0.9, "out of the kiosk");
        let small_eye = player.eye()[1] - player.pos[1];
        assert!((small_eye - EYE / MODEL).abs() < 1e-3, "eyes: {small_eye}");

        // Into the model's entrance: the long tunnel, and the player as large as it.
        player.watch(|_| false);
        let [x, _, z] = MODEL_AT;
        go(&mut player, [x, z + 0.2]);
        assert_eq!(player.cell, Cell::Yard, "still on the table");
        go(&mut player, [x, z - 0.2]);
        assert_eq!(player.cell, Cell::Long);
        assert!((player.size - 1.0).abs() < 1e-3, "full size in the tunnel");
        // Backwards out of it, eyes on the tunnel: the table again, and small.
        stroll(&mut player, -3.0);
        assert_eq!(player.cell, Cell::Yard);
        assert!((player.size - 1.0 / MODEL).abs() < 1e-4, "small again");
        assert!((player.pos[1] - MODEL_AT[1]).abs() < 1e-3, "on the table");

        // Not up the model's balcony from the table, though it is only knee high.
        let before = player.pos[1];
        go(&mut player, [x + 0.3, z + 0.2]);
        assert!(
            (player.pos[1] - before).abs() < 1e-3,
            "a floor up is a floor up"
        );

        // Back through the kiosk: full size, in front of the door in the slab.
        let kiosk = model().point([KIOSK_X, 0.0, 0.0])[0];
        go(&mut player, [kiosk, z + 0.2]);
        go(&mut player, [kiosk, z - 0.2]);
        assert_eq!(player.cell, Cell::Shrink);
        // Straight along it: the few steps to the kiosk were not quite square to its door.
        player.yaw = PI;
        stroll(&mut player, SHRINK + 1.0);
        assert_eq!(player.cell, Cell::Yard);
        assert!(
            (player.size - 1.0).abs() < 1e-3,
            "full size: {}",
            player.size
        );
        assert!(player.pos[1].abs() < 1e-3, "on the ground");
        assert!((player.pos[0] - DOOR_X).abs() < 0.1, "at the right door");

        // A player of full size does not get up on the table, nor through it.
        let mut player = Player {
            pos: [x, 0.0, z + 5.0],
            ..Player::new()
        };
        stroll(&mut player, 6.0);
        assert_eq!(player.cell, Cell::Yard);
        assert!(player.pos[1].abs() < 1e-3, "on the ground");
        assert!(player.pos[2] > z + 1.5, "stopped by the table");
    }

    /// From its front the gate on the lawn leads into the hall and the hall's door back out of
    /// it; from behind it is a frame to walk through.
    #[test]
    fn the_gate_leads_into_the_hall_from_its_front_only() {
        let [x, z] = GATE;
        let mut player = Player {
            pos: [x, 0.0, z + 2.0],
            ..Player::new()
        };
        let seen = stroll(&mut player, 4.0);
        assert_eq!(cells(&seen), [Cell::Yard, Cell::Hall(0)]);
        assert!(
            (player.pos[0] - GATE_DOOR).abs() < 1e-3,
            "by the second door"
        );
        // And out again, onto the lawn in front of the gate.
        player.watch(|_| false);
        player.yaw += PI;
        let seen = stroll(&mut player, 4.0);
        assert_eq!(cells(&seen), [Cell::Hall(0), Cell::Yard]);
        assert!(
            (player.pos[0] - x).abs() < 1e-3 && player.pos[2] > z,
            "in front of it"
        );

        // From behind, through the frame: the lawn in front of it.
        let mut player = Player {
            pos: [x, 0.0, z - 1.2],
            yaw: PI,
            ..Player::new()
        };
        let seen = stroll(&mut player, 3.0);
        assert_eq!(cells(&seen), [Cell::Yard], "only a frame from behind");
        assert!(player.pos[2] > z + 1.0, "through it");
    }

    /// A player standing at the middle of `portal` of `cell`, a step in front of it and
    /// facing it; `None` if there is no floor there, as under a door up a wall.
    fn before(cell: Cell, portal: &Portal) -> Option<Player> {
        // As small as the doorway is.
        let small = if portal.y[1] - portal.y[0] < 1.0 {
            1.0 / MODEL
        } else {
            1.0
        };
        let middle = [
            0.5 * (portal.x[0] + portal.x[1]),
            0.5 * (portal.y[0] + portal.y[1]),
            portal.z + 0.02 * small * portal.side,
        ];
        let [x, y, z] = cell.plan(middle);
        let size = small / cell.small(z);
        let y = floor_at(cell, x, z, y, 3.0 * size)?;
        Some(Player {
            cell,
            pos: [x, y, z],
            yaw: if portal.side > 0.0 { 0.0 } else { PI },
            pitch: 0.2,
            size,
            held: None,
        })
    }

    /// A player who keeps to the wall beside a doorway gets through it as one in its middle
    /// does: the floors on its two sides are as wide as each other, to the last digit.
    #[test]
    fn a_doorway_lets_through_along_its_jambs() {
        for cell in all() {
            for portal in portals(cell) {
                for side in [-1.0, 1.0] {
                    let Some(mut player) = before(cell, &portal) else {
                        continue;
                    };
                    // Back a little, to where the floor is as narrow as in the doorway.
                    let step = 0.02 * player.size;
                    for _ in 0..3 {
                        player.walk(-step, 0.0);
                    }
                    // As far to the side as the floor goes, and on through the doorway.
                    for _ in 0..200 {
                        player.walk(0.0, side * step);
                    }
                    // The gate stands in no wall: beside it the lawn goes on.
                    let [x, _, _] = cell.seen(player.pos);
                    if !(portal.x[0]..=portal.x[1]).contains(&x) {
                        continue;
                    }
                    for _ in 0..12 {
                        if player.cell == cell {
                            player.walk(step, 0.0);
                        }
                    }
                    let name = format!("{cell:?} at z = {}, side {side}", portal.z);
                    assert_eq!(player.cell, portal.to, "{name}: at {:?}", player.pos);
                }
            }
        }
    }

    /// What the player sees does not jump on the step through a doorway: the eye, where it
    /// looks and which way is up are what the doorway's link makes of them.
    #[test]
    fn the_view_does_not_jump_at_a_doorway() {
        let mut walked = 0;
        for cell in all() {
            for portal in portals(cell) {
                let Some(mut player) = before(cell, &portal) else {
                    continue;
                };
                let [eye, forward, up] = player.camera();
                let step = 0.04 * player.size;
                player.walk(step, 0.0);
                assert_eq!(player.cell, portal.to, "through {cell:?} at {}", portal.z);
                let [eye_after, forward_after, up_after] = player.camera();
                let far = |a: V3, b: V3| (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max);
                let link = portal.link;
                let name = format!("{cell:?} to {:?} at z = {}", portal.to, portal.z);
                // The eye has gone on by the step.
                let reach = 1.5 * player.scale() * 0.04;
                assert!(far(eye_after, link.point(eye)) < reach, "eye, {name}");
                assert!(
                    far(forward_after, link.direction(forward)) < 2e-3,
                    "forward, {name}: {forward_after:?}"
                );
                assert!(
                    far(up_after, link.direction(up)) < 2e-3,
                    "up, {name}: {up_after:?}"
                );
                walked += 1;
            }
        }
        // All but the hall's two doors where they are up a wall or on the ceiling.
        let doorways: usize = all().iter().map(|cell| portals(*cell).len()).sum();
        assert_eq!(walked, doorways - 6);
    }

    /// Every doorway leads onto a doorway of the cell it names, of the same size as it is
    /// there: there is always an opening to arrive through, and a floor under it. So does the
    /// doorway that leads back from there.
    #[test]
    fn every_doorway_arrives_in_a_doorway() {
        for cell in all() {
            let back = |portal: &Portal| portal.back(cell).map(|(_, back)| (portal.to, back));
            let there: Vec<_> = portals(cell).iter().filter_map(back).collect();
            assert_eq!(
                there.len(),
                portals(cell).len(),
                "no way back into {cell:?}"
            );
            let here = portals(cell).into_iter().map(|portal| (cell, portal));
            for (cell, portal) in here.chain(there) {
                let [x0, y0, z] = portal.link.point([portal.x[0], portal.y[0], portal.z]);
                let [x1, y1, _] = portal.link.point([portal.x[1], portal.y[1], portal.z]);
                let side = if portal.link.turn {
                    portal.side
                } else {
                    -portal.side
                };
                let fits = |there: &Portal| {
                    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
                    near(there.z, z)
                        && there.side == side
                        && near(there.x[0], x0.min(x1))
                        && near(there.x[1], x0.max(x1))
                        && near(there.y[0], y0.min(y1))
                        && near(there.y[1], y0.max(y1))
                };
                assert!(
                    portals(portal.to).iter().any(fits),
                    "{cell:?} doorway at z = {} has no opening in {:?}",
                    portal.z,
                    portal.to
                );
            }
            // And a floor on the other side of every doorway that has one on this side.
            for portal in portals(cell) {
                let Some(mut player) = before(cell, &portal) else {
                    continue;
                };
                player.walk(0.04 * player.size, 0.0);
                let [x, y, z] = player.pos;
                let floor = floor_at(player.cell, x, z, y, 1e-3);
                assert!(floor.is_some(), "no floor beyond {cell:?} at {}", portal.z);
            }
        }
    }
}
