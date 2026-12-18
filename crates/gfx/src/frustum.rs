//! Which mesh instances a camera can see: the box around each against the planes that bound
//! what the camera draws.

use crate::mesh::Bounds;
use crate::transform::Mat4;

/// The six planes around what a camera draws.
pub(crate) struct Frustum {
    /// Each `[x, y, z, d]` with a normal of length 1 that points inwards: `x`, `y` and `z` times
    /// a place, plus `d`, is how far inside the place is. All zeros where the view has no such
    /// plane (the far plane of a projection that reaches to infinity).
    planes: [[f32; 4]; 6],
}

impl Frustum {
    /// The planes of `view_proj`, world to clip space, with depth from 0 to `w` either way
    /// around.
    pub fn new(view_proj: &Mat4) -> Self {
        let row = |i: usize| [0, 1, 2, 3].map(|column| view_proj[column][i]);
        let [x, y, z, w] = [0, 1, 2, 3].map(row);
        let sum = |a: [f32; 4], b: [f32; 4], sign: f32| [0, 1, 2, 3].map(|i| a[i] + sign * b[i]);
        // Inside, x and y are between -w and w and z between 0 and w.
        let planes = [
            sum(w, x, 1.0),
            sum(w, x, -1.0),
            sum(w, y, 1.0),
            sum(w, y, -1.0),
            z,
            sum(w, z, -1.0),
        ];
        Self {
            planes: planes.map(|plane| {
                let length = (plane[0].powi(2) + plane[1].powi(2) + plane[2].powi(2)).sqrt();
                if length > f32::MIN_POSITIVE {
                    plane.map(|v| v / length)
                } else {
                    [0.0; 4]
                }
            }),
        }
    }

    /// What lies before the far planes of all of `faces`: for the six faces of a shadow cube,
    /// the box around everything the light reaches, which sorts out in one test what none of
    /// the faces sees. The far plane is where depth is `w`.
    pub fn within_reach(faces: &[Self]) -> Self {
        Self {
            planes: std::array::from_fn(|i| faces.get(i).map_or([0.0; 4], |f| f.planes[5])),
        }
    }

    /// Whether any of the instance at `model` may be in view, if its vertex stage moves no
    /// vertex by more than `margin`. Never `false` for one that is: the box is tested against
    /// each plane by itself, so one outside near a corner may count as seen, and with a matrix
    /// that is not a number everything does.
    pub fn sees(&self, model: &Mat4, bounds: &Bounds, margin: f32) -> bool {
        let center = [0, 1, 2].map(|axis| {
            let along = |column: usize| model[column][axis];
            let [x, y, z] = bounds.center;
            along(0) * x + along(1) * y + along(2) * z + along(3)
        });
        !self.planes.iter().any(|plane| {
            let across = |v: &[f32]| plane[0] * v[0] + plane[1] * v[1] + plane[2] * v[2];
            let reach = (0..3)
                .map(|i| across(&model[i]).abs() * bounds.half[i])
                .sum::<f32>()
                + margin;
            across(&center) + plane[3] < -reach
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::{mul, scale, translation};
    use crate::{Camera, Camera3D};

    /// A unit cube around the origin.
    const CUBE: Bounds = Bounds {
        center: [0.0; 3],
        half: [0.5; 3],
    };

    /// A camera at the origin that looks down -z, 90 degrees high, on a square target, with
    /// either direction of depth.
    fn views() -> [Frustum; 2] {
        let mut camera = Camera3D::new(1.0);
        (camera.eye, camera.target) = ([0.0; 3], [0.0, 0.0, -1.0]);
        camera.fov_y = std::f32::consts::FRAC_PI_2;
        (camera.near, camera.far) = (0.5, 100.0);
        [
            Frustum::new(&Camera::view_proj(&camera)),
            Frustum::new(&camera.view_proj_reversed_z()),
        ]
    }

    #[test]
    fn sees_what_is_in_view_and_not_what_is_behind_or_beside_it() {
        for view in views() {
            let sees = |at: [f32; 3]| view.sees(&translation(at), &CUBE, 0.0);
            assert!(sees([0.0, 0.0, -10.0]));
            assert!(!sees([0.0, 0.0, 10.0]), "behind the camera");
            assert!(!sees([0.0, 0.0, 0.5]), "before the near plane");
            // At 10 away the view is 10 to each side.
            assert!(sees([9.0, 0.0, -10.0]));
            assert!(sees([10.4, 0.0, -10.0]), "its edge is in view");
            assert!(!sees([11.5, 0.0, -10.0]));
            assert!(!sees([-11.5, 0.0, -10.0]));
            assert!(!sees([0.0, 11.5, -10.0]));
            assert!(!sees([0.0, -11.5, -10.0]));
        }
    }

    #[test]
    fn the_far_plane_cuts_only_where_the_view_has_one() {
        let beyond = translation([0.0, 0.0, -150.0]);
        for view in views() {
            assert!(!view.sees(&beyond, &CUBE, 0.0));
        }
        let mut camera = Camera3D::new(1.0);
        (camera.eye, camera.target) = ([0.0; 3], [0.0, 0.0, -1.0]);
        camera.far = f32::INFINITY;
        let endless = Frustum::new(&camera.view_proj_reversed_z());
        assert!(endless.sees(&translation([0.0, 0.0, -1e6]), &CUBE, 0.0));
        assert!(!endless.sees(&translation([0.0, 0.0, 10.0]), &CUBE, 0.0));
    }

    #[test]
    fn a_scaled_or_moved_box_and_a_margin_reach_into_view() {
        for view in views() {
            let at = translation([13.0, 0.0, -10.0]);
            assert!(!view.sees(&at, &CUBE, 0.0));
            assert!(view.sees(&mul(&at, &scale([8.0, 1.0, 1.0])), &CUBE, 0.0));
            assert!(view.sees(&at, &CUBE, 3.0), "its vertices move up to 3");
            let off = Bounds {
                center: [-3.0, 0.0, 0.0],
                ..CUBE
            };
            assert!(
                view.sees(&at, &off, 0.0),
                "the mesh is not around its origin"
            );
        }
    }

    #[test]
    fn a_view_that_is_not_a_number_sees_everything() {
        let view = Frustum::new(&[[f32::NAN; 4]; 4]);
        assert!(view.sees(&translation([0.0, 0.0, 10.0]), &CUBE, 0.0));
        let [view, _] = views();
        assert!(view.sees(&[[f32::NAN; 4]; 4], &CUBE, 0.0));
    }
}
