//! Which mesh instances a directional shadow area has to draw. Areas share their direction and
//! depth range, so an instance covers the same patch of every map as its shadow does: it is
//! drawn where it touches an area, unless a finer one shades all of that patch by itself.

use crate::lights::{DIR_SHADOW_BLEND, DIR_SHADOW_SIZE};
use crate::mesh::Bounds;
use crate::transform::{Mat4, mul};

/// One shadow area of the directional light, as its map is rendered.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct ShadowArea {
    /// World to the map's clip space.
    pub view_proj: Mat4,
    /// Half the width of the map, in world units.
    pub radius: f32,
}

/// How far an instance reaches in x and y of an area's clip space, as lowest and highest.
fn patch(area: &ShadowArea, model: &Mat4, bounds: &Bounds, margin: f32) -> [[f32; 2]; 2] {
    let m = mul(&area.view_proj, model);
    [0, 1].map(|axis| {
        let [c, h] = [bounds.center, bounds.half];
        let at = m[0][axis] * c[0] + m[1][axis] * c[1] + m[2][axis] * c[2] + m[3][axis];
        let reach = m[0][axis].abs() * h[0] + m[1][axis].abs() * h[1] + m[2][axis].abs() * h[2];
        let reach = reach + margin / area.radius;
        [at - reach, at + reach]
    })
}

/// Whether the instance at `model`, whose vertex stage moves no vertex by more than `margin`,
/// may shade anything that is looked up in the last of `areas`. The ones before it are finer.
pub(crate) fn is_caster(areas: &[ShadowArea], model: &Mat4, bounds: &Bounds, margin: f32) -> bool {
    let Some((own, finer)) = areas.split_last() else {
        return false;
    };
    let touches = patch(own, model, bounds, margin)
        .iter()
        .all(|[low, high]| *low <= 1.0 && *high >= -1.0);

    touches
        && !finer.iter().any(|area| {
            // `scene_dir_lit` reads only this map up to its blend band. The receiver itself may
            // be further out by its normal offset there, and by that and the filter here: 1.5
            // texels each, and 1.5 more for the taps. Rounded up.
            let texels = 2.0 * area.radius + 4.0 * own.radius;
            let core = 1.0 - DIR_SHADOW_BLEND - texels * 2.0 / DIR_SHADOW_SIZE as f32 / area.radius;
            patch(area, model, bounds, margin)
                .iter()
                .all(|[low, high]| *low >= -core && *high <= core)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lights::{DirectionalLight, DirectionalShadow, Lights, ShadowViews};
    use crate::transform::translation;

    /// Areas of 10 and 100 units around the origin, under a light from straight above.
    fn areas() -> Vec<ShadowArea> {
        let area = |radius| DirectionalShadow {
            center: [0.0; 3],
            radius,
        };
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
        let areas = areas();
        [1, 2].map(|n| is_caster(&areas[..n], &translation(at), &cube, margin))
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
        let [x, y] = patch(&area, &model, &bounds, 0.0);
        let m = mul(&area.view_proj, &model);
        for corner in 0..8 {
            let p: [f32; 3] = std::array::from_fn(|i| {
                let side = if corner >> i & 1 == 0 { -1.0 } else { 1.0 };
                bounds.center[i] + side * bounds.half[i]
            });
            let clip = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
            for (range, at) in [(x, clip(0)), (y, clip(1))] {
                assert!(range[0] - 1e-4 <= at && at <= range[1] + 1e-4);
            }
        }
    }
}
