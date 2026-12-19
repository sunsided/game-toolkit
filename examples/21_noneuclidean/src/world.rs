//! The impossible building: four places and the doorways that join them, and walking through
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
//! ```
//!
//! The entrance leads into the long tunnel and the balcony opening into the short one, so the
//! way in is long and the way back short. Both tunnels are level, yet the balcony is 3.6 m up.
//! The stairs lead down from the balcony and arrive on it.
//!
//! A tunnel's far end arrives in an opening that leads into the other tunnel, so a player who
//! walks backwards, eyes on the tunnel, would see it change at the moment of stepping out.
//! Hence the doorway the player comes out of leads back the way they came for as long as it
//! is in sight ([`Player::held`]), and where it always does once it has been out of sight.

use std::f32::consts::PI;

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
/// Where the stair doorway and the door are on the balcony, left and right of its middle.
pub const DOOR_X: f32 = 3.1;
/// Half the width of the tunnels, and their height.
pub const TUNNEL: [f32; 2] = [1.1, 2.5];
/// Half the width of the stairwell's doorways, and their height.
pub const DOOR: [f32; 2] = [0.7, 2.2];
/// How far the eyes are above the feet.
pub const EYE: f32 = 1.65;

/// One of the four places.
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
}

impl Cell {
    pub const ALL: [Self; 4] = [Self::Yard, Self::Long, Self::Short, Self::Stairs];
}

/// How a place in one cell becomes a place in another: a half turn about the y axis or none,
/// then a shift.
#[derive(Copy, Clone, Debug)]
pub struct Link {
    pub turn: bool,
    pub shift: V3,
}

impl Link {
    pub fn point(&self, p: V3) -> V3 {
        let [x, y, z] = self.direction(p);
        [x + self.shift[0], y + self.shift[1], z + self.shift[2]]
    }

    pub fn direction(&self, [x, y, z]: V3) -> V3 {
        if self.turn { [-x, y, -z] } else { [x, y, z] }
    }

    pub fn yaw(&self, yaw: f32) -> f32 {
        if self.turn { yaw + PI } else { yaw }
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
    pub fn faces(&self, eye: V3) -> bool {
        (eye[2] - self.z) * self.side > 0.0
    }

    /// Whether a step from `from` to `to`, both at the feet, goes through the doorway.
    fn crossed(&self, from: V3, to: V3) -> bool {
        let before = (from[2] - self.z) * self.side;
        let after = (to[2] - self.z) * self.side;
        if before < 0.0 || after >= 0.0 {
            return false;
        }
        let t = before / (before - after);
        let x = from[0] + (to[0] - from[0]) * t;
        (self.x[0]..=self.x[1]).contains(&x) && (from[1] - self.y[0]).abs() < 0.6
    }

    /// The four corners, for finding where the doorway is on screen.
    pub fn corners(&self) -> [V3; 4] {
        let ([x0, x1], [y0, y1], z) = (self.x, self.y, self.z);
        [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    }

    /// The doorway this one arrives in, turned around to lead back into `from`, the cell this
    /// one is in; and which of the doorways of [`Self::to`] it is.
    fn back(&self, from: Cell) -> Option<(usize, Self)> {
        let middle = 0.5 * (self.x[0] + self.x[1]);
        let [x, y, z] = self.link.point([middle, self.y[0], self.z]);
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        let [sx, sy, sz] = self.link.direction(self.link.shift);
        let link = Link {
            turn: self.link.turn,
            shift: [-sx, -sy, -sz],
        };
        portals(self.to)
            .into_iter()
            .enumerate()
            .find(|(_, there)| {
                near(there.z, z) && near(there.y[0], y) && (there.x[0]..=there.x[1]).contains(&x)
            })
            .map(|(at, there)| {
                let back = Self {
                    to: from,
                    link,
                    ..there
                };
                (at, back)
            })
    }

    /// What is left of the other cell when seen through this doorway: `[a, b, c, d]`, where
    /// the places with `a x + b y + c z + d >= 0` are beyond the doorway.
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
        link: Link {
            turn: false,
            shift: [0.0; 3],
        },
    }
}

/// The doorways of `cell`, as they lead when nobody has just come out of one; see
/// [`Player::doorways`].
pub fn portals(cell: Cell) -> Vec<Portal> {
    let to = |portal: Portal, to, turn, shift| Portal {
        to,
        link: Link { turn, shift },
        ..portal
    };
    match cell {
        // All four are in the front of the slab, which is the plane z = 0.
        Cell::Yard => vec![
            to(
                portal(0.0, 0.0, TUNNEL, 0.0, 1.0),
                Cell::Long,
                false,
                [0.0; 3],
            ),
            to(
                portal(0.0, BALCONY, TUNNEL, 0.0, 1.0),
                Cell::Short,
                false,
                [0.0, -BALCONY, 0.0],
            ),
            to(
                portal(DOOR_X, BALCONY, DOOR, 0.0, 1.0),
                Cell::Stairs,
                false,
                [-DOOR_X, -BALCONY, 0.0],
            ),
            to(
                portal(-DOOR_X, BALCONY, DOOR, 0.0, 1.0),
                Cell::Stairs,
                true,
                [-DOOR_X, -2.0 * BALCONY, -STAIRWELL],
            ),
        ],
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
    }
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
        let inside = (self.x[0]..=self.x[1]).contains(&x) && (self.z[0]..=self.z[1]).contains(&z);
        inside.then(|| self.y + self.rise * (z - self.z[0]))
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

/// Where the player can stand in `cell`.
fn floors(cell: Cell) -> Vec<Floor> {
    let tunnel = TUNNEL[0] - MARGIN;
    let door = DOOR[0] - MARGIN;
    // The part of a floor that reaches into a doorway in the slab's front.
    let sill = |x: f32, half: f32, y: f32| level([x - half, x + half], [-THROUGH, MARGIN], y);
    match cell {
        Cell::Yard => vec![
            // The ground, around the slab.
            level([-YARD, YARD], [MARGIN, YARD], 0.0),
            level([-YARD, YARD], [-YARD, -SLAB[1] - MARGIN], 0.0),
            level([-YARD, -SLAB[0] - MARGIN], [-SLAB[1] - MARGIN, MARGIN], 0.0),
            level([SLAB[0] + MARGIN, YARD], [-SLAB[1] - MARGIN, MARGIN], 0.0),
            sill(0.0, tunnel, 0.0),
            // The balcony, inside its railing.
            level(
                [-DECK[0] + MARGIN, DECK[0] - MARGIN],
                [MARGIN, DECK[1] - MARGIN],
                BALCONY,
            ),
            sill(0.0, tunnel, BALCONY),
            sill(DOOR_X, door, BALCONY),
            sill(-DOOR_X, door, BALCONY),
        ],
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
    }
}

/// The floor of `cell` under `x`, `z` that feet at height `y` can step onto.
fn floor_at(cell: Cell, x: f32, z: f32, y: f32) -> Option<f32> {
    floors(cell)
        .iter()
        .filter_map(|floor| floor.height(x, z))
        .filter(|height| (height - y).abs() < 0.5)
        .min_by(|a, b| (a - y).abs().total_cmp(&(b - y).abs()))
}

/// Where the player is and looks.
#[derive(Copy, Clone, Debug)]
pub struct Player {
    pub cell: Cell,
    /// The feet.
    pub pos: V3,
    /// Heading in radians: 0 looks along -z, a quarter turn along +x.
    pub yaw: f32,
    /// Looking up (positive) or down, in radians.
    pub pitch: f32,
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

    /// Where the player looks: a unit vector.
    pub fn forward(&self) -> V3 {
        let (sin, cos) = self.yaw.sin_cos();
        let flat = self.pitch.cos();
        [sin * flat, self.pitch.sin(), -cos * flat]
    }

    pub fn eye(&self) -> V3 {
        let [x, y, z] = self.pos;
        [x, y + EYE, z]
    }

    /// Walk `ahead` metres along the heading and `right` metres across it: through a doorway
    /// if the step crosses one, else as far as the floor goes, sliding along walls.
    pub fn walk(&mut self, ahead: f32, right: f32) {
        let (sin, cos) = self.yaw.sin_cos();
        let dx = sin * ahead + cos * right;
        let dz = -cos * ahead + sin * right;
        let [x, y, z] = self.pos;
        for portal in self.doorways(self.cell) {
            let to = [x + dx, y, z + dz];
            if portal.crossed(self.pos, to) {
                let [x, y, z] = portal.link.point(to);
                // The doorways fit each other, so there is a floor; `y` if rounding says no.
                let y = floor_at(portal.to, x, z, y).unwrap_or(y);
                self.pos = [x, y, z];
                self.yaw = portal.link.yaw(self.yaw);
                self.held = portal.back(self.cell);
                self.cell = portal.to;
                return;
            }
        }
        for [dx, dz] in [[dx, dz], [dx, 0.0], [0.0, dz]] {
            if let Some(height) = floor_at(self.cell, x + dx, z + dz, y) {
                self.pos = [x + dx, height, z + dz];
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walk straight ahead for `metres`, backwards if they are negative. Returns the cells the
    /// player was in, each once in a row, and how many metres were walked in each.
    fn stroll(player: &mut Player, metres: f32) -> Vec<(Cell, f32)> {
        let step = 0.1_f32.copysign(metres);
        let mut seen = vec![(player.cell, 0.0)];
        for _ in 0..(metres / step) as u32 {
            player.walk(step, 0.0);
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
            pos: [SLAB[0] + 2.0, 0.0, 9.0],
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

    /// Every doorway leads onto a doorway of the cell it names, of the same size: there is
    /// always an opening to arrive through, and a floor under it. So does the doorway that
    /// leads back from there.
    #[test]
    fn every_doorway_arrives_in_a_doorway() {
        for cell in Cell::ALL {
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
                let fits = |there: &Portal| {
                    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
                    near(there.z, z)
                        && near(there.x[0], x0.min(x1))
                        && near(there.x[1], x0.max(x1))
                        && near(there.y[0], y0)
                        && near(there.y[1], y1)
                };
                assert!(
                    portals(portal.to).iter().any(fits),
                    "{cell:?} doorway at z = {} has no opening in {:?}",
                    portal.z,
                    portal.to
                );
                let mid = 0.5 * (x0 + x1);
                assert!(floor_at(portal.to, mid, z, y0).is_some(), "no floor there");
            }
        }
    }
}
