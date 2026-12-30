//! Which mesh instances a directional shadow area has to draw. Areas share their direction and
//! depth range, so an instance covers the same patch of every map as its shadow does: it is
//! drawn where it touches an area, unless a finer one shades all of that patch by itself.

use crate::lights::DIR_SHADOW_BLEND;
use crate::mesh::Bounds;
use crate::transform::Mat4;

/// One shadow area of the directional light, as its map is rendered.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct ShadowArea {
    /// World to the map's clip space.
    pub view_proj: Mat4,
    /// Half the width of the map, in world units.
    pub radius: f32,
    /// Edge length of the map, in texels: a corner of its layer, which has `DIR_SHADOW_SIZE`.
    pub texels: u32,
    /// `DirectionalShadow::keep`: while the whole area stays equal, its map is not drawn again.
    pub keep: Option<u64>,
}

/// Lowest and highest place across the light, along the x and y axes of the maps. In world
/// units from the world's origin, so it is the same for all areas.
type Patch = [[f32; 2]; 2];

impl ShadowArea {
    /// The patch that the instance at `model` covers, whose vertex stage moves no vertex by more
    /// than `margin`.
    fn patch(&self, model: &Mat4, bounds: &Bounds, margin: f32) -> Patch {
        [0, 1].map(|axis| {
            let across = self.view_proj.map(|column| column[axis] * self.radius);
            let along = |v: &[f32; 4]| v[0] * across[0] + v[1] * across[1] + v[2] * across[2];
            let (mut at, mut reach) = (along(&model[3]), margin);
            for (column, (center, half)) in model.iter().zip(bounds.center.iter().zip(bounds.half))
            {
                let along = along(column);
                at += along * center;
                reach += along.abs() * half;
            }
            [at - reach, at + reach]
        })
    }

    /// Where the middle of the map lies on an axis of a [`Patch`].
    fn middle(&self, axis: usize) -> f32 {
        -self.view_proj[3][axis] * self.radius
    }

    /// Whether any of `patch` is on the map.
    fn touches(&self, patch: &Patch) -> bool {
        (0..2).all(|axis| {
            let [low, high] = patch[axis].map(|at| at - self.middle(axis));
            low <= self.radius && high >= -self.radius
        })
    }

    /// Whether what is shaded by `patch` is never looked up in the map of `next`, a larger area:
    /// `scene_dir_lit` reads only this one up to its blend band.
    fn shades_alone(&self, patch: &Patch, next: &Self) -> bool {
        // The receiver may be further out than where it is looked up here by its normal offset,
        // and by that and the filter there: 1.5 texels each, and 1.5 more for the taps.
        let texel = |area: &Self| 2.0 * area.radius / area.texels as f32;
        let texels = 2.0 * texel(self) + 4.0 * texel(next);
        let core = self.radius * (1.0 - DIR_SHADOW_BLEND) - texels;
        (0..2).all(|axis| {
            let [low, high] = patch[axis].map(|at| at - self.middle(axis));
            low >= -core && high <= core
        })
    }
}

/// Which of `areas`, the finest first, have to draw the instance at `model`, whose vertex stage
/// moves no vertex by more than `margin`: a bit for each, the lowest for the first. Areas that
/// keep their map draw all they touch: the finer ones may have moved on when it is read.
pub(crate) fn areas_to_draw(
    areas: &[ShadowArea],
    model: &Mat4,
    bounds: &Bounds,
    margin: f32,
) -> u8 {
    let Some(first) = areas.first() else {
        return 0;
    };
    let patch = first.patch(model, bounds, margin);
    let mut bits = 0;
    for (i, area) in areas.iter().enumerate() {
        let is_shaded = || areas[..i].iter().any(|f| f.shades_alone(&patch, area));
        if area.touches(&patch) && (area.keep.is_some() || !is_shaded()) {
            bits |= 1 << i;
        }
    }
    bits
}

/// The bits of those of `areas` that take casters which may move: all but the kept ones.
pub(crate) fn areas_with_movers(areas: &[ShadowArea]) -> u8 {
    let movers = areas.iter().enumerate().filter(|(_, a)| a.keep.is_none());
    movers.fold(0, |bits, (i, _)| bits | 1 << i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lights::{DirectionalLight, DirectionalShadow, Lights, ShadowViews};
    use crate::transform::{mul, translation};

    /// Areas of 10 and 100 units around the origin, under a light from straight above.
    fn areas() -> Vec<ShadowArea> {
        let area = |radius| DirectionalShadow::new([0.0; 3], radius);
        let mut lights = Lights::default();
        lights.directional = lights.directional.map(|light| DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            shadow: Some(area(10.0)),
            ..light
        });
        ShadowViews::new(&lights, &[area(100.0)]).directional
    }

    /// In which of the two areas a unit cube at `at` is drawn.
    fn drawn_in(at: [f32; 3], margin: f32) -> [bool; 2] {
        let cube = Bounds {
            center: [0.0; 3],
            half: [0.5; 3],
        };
        let bits = areas_to_draw(&areas(), &translation(at), &cube, margin);
        [bits & 1 != 0, bits & 2 != 0]
    }

    #[test]
    fn a_caster_is_drawn_once_unless_it_is_in_the_blend_band() {
        // However high above the fine area, as its shadow falls into it.
        assert_eq!(drawn_in([0.0, 0.0, 0.0], 0.0), [true, false]);
        assert_eq!(drawn_in([3.0, 80.0, -3.0], 0.0), [true, false]);
        assert_eq!(drawn_in([9.0, 0.0, 0.0], 0.0), [true, true]);
        assert_eq!(drawn_in([40.0, 0.0, 0.0], 0.0), [false, true]);
        assert_eq!(drawn_in([0.0, 0.0, 140.0], 0.0), [false, false]);
    }

    #[test]
    fn a_kept_area_draws_what_a_finer_one_shades() {
        let mut areas = areas();
        areas[1].keep = Some(1);
        let cube = Bounds {
            center: [0.0; 3],
            half: [0.5; 3],
        };
        let bits = |at| areas_to_draw(&areas, &translation(at), &cube, 0.0);
        assert_eq!(bits([0.0; 3]), 0b11);
        assert_eq!(bits([0.0, 0.0, 140.0]), 0);
        assert_eq!(areas_with_movers(&areas), 0b01);
    }

    #[test]
    fn moving_vertices_widen_the_patch() {
        assert_eq!(drawn_in([12.0, 0.0, 0.0], 0.0), [false, true]);
        assert_eq!(drawn_in([12.0, 0.0, 0.0], 2.0), [true, true]);
        assert_eq!(drawn_in([0.0, 0.0, 0.0], 9.0), [true, true]);
    }

    #[test]
    fn a_patch_holds_every_corner_of_a_turned_instance() {
        let area = areas()[0];
        let bounds = Bounds {
            center: [1.0, 0.0, 2.0],
            half: [2.0, 1.0, 0.5],
        };
        let model = mul(
            &translation([1.0, 2.0, -3.0]),
            &mul(
                &crate::transform::rotation_y(0.7),
                &crate::transform::rotation_x(0.4),
            ),
        );
        let patch = area.patch(&model, &bounds, 0.0);
        let m = mul(&area.view_proj, &model);
        for corner in 0..8 {
            let p: [f32; 3] = std::array::from_fn(|i| {
                let side = if corner >> i & 1 == 0 { -1.0 } else { 1.0 };
                bounds.center[i] + side * bounds.half[i]
            });
            let clip = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
            for axis in [0, 1] {
                let at = clip(axis) * area.radius + area.middle(axis);
                let [low, high] = patch[axis];
                assert!(low - 1e-3 <= at && at <= high + 1e-3, "{at} of {patch:?}");
            }
        }
    }
}
