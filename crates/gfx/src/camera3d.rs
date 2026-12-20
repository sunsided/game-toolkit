//! 3D camera (perspective or orthographic) producing a column-major `view_proj` for the same camera uniform
//! the 2D path uses. Right-handed, looking down -Z, with wgpu's `[0, 1]` depth range: 0 at the
//! near plane, or 1 there with reversed Z ([`Camera3D::view_proj_reversed_z`]).

use crate::camera::ortho;
use crate::transform::{Mat4, inverse, mul};

/// A camera with a `view_proj` matrix, implemented by both [`crate::Camera2D`] and
/// [`Camera3D`] so a pipeline can be fed by either.
pub trait Camera {
    fn view_proj(&self) -> Mat4;
}

/// 3D camera: perspective by default, orthographic when [`Camera3D::ortho_height`] is set.
/// Set [`Camera3D::eye`]/[`Camera3D::target`] to move it.
#[derive(Copy, Clone, Debug)]
#[non_exhaustive]
pub struct Camera3D {
    pub eye: [f32; 3],
    /// The point the camera looks at. Must differ from [`Self::eye`], or the view collapses
    /// (watch for a follow camera that lerps `eye` all the way onto `target`).
    pub target: [f32; 3],
    /// Which world direction points up on screen. Must not be parallel to the view direction
    /// (`target - eye`), or the view collapses: looking straight down or up the default
    /// `[0, 1, 0]`, set it to e.g. `[0.0, 0.0, -1.0]`.
    pub up: [f32; 3],
    /// Vertical field of view, in radians. Unused while [`Self::ortho_height`] is set.
    pub fov_y: f32,
    /// `Some(h)` switches to an orthographic projection showing `h` world units vertically
    /// (and `h * aspect` horizontally), centred on the view axis: no foreshortening, for
    /// isometric and top-down views (straight down needs another [`Self::up`]). Smaller is
    /// more zoomed in; zero, negative and non-finite heights fall back to a small positive
    /// minimum. `None` (the default) is perspective.
    pub ortho_height: Option<f32>,
    /// Lens shift, as the tangent of the angle the picture moves by: `[0.0, 0.2]` looks up
    /// by `atan(0.2)` without tilting the camera, so verticals stay vertical (architecture,
    /// a view up at a tall object). `[0.0, 0.0]` (default) is a centred lens. With
    /// [`Self::ortho_height`] it moves the view by that share of half its width and height.
    pub shift: [f32; 2],
    /// The aspect ratio (width over height) the view is composed for. On a narrower target
    /// the vertical field of view (or [`Self::ortho_height`]) widens so the horizontal one of
    /// this aspect stays visible, instead of cutting off the sides. `None` (default) keeps
    /// [`Self::fov_y`] at every aspect.
    pub design_aspect: Option<f32>,
    pub aspect: f32,
    pub near: f32,
    /// Far clip plane. With reversed Z (`AppConfig::reversed_z`) a perspective camera may use
    /// `f32::INFINITY` for no far plane. Standard Z needs a finite one; so does an orthographic
    /// view, which puts an infinite one at `f32::MAX` and loses its depth precision.
    pub far: f32,
}

crate::with_setters!(Camera3D {
    with_eye(eye): [f32; 3],
    with_target(target): [f32; 3],
    with_up(up): [f32; 3],
    with_fov_y(fov_y): f32,
    with_ortho_height(ortho_height): Some(f32),
    with_shift(shift): [f32; 2],
    with_design_aspect(design_aspect): Some(f32),
    with_aspect(aspect): f32,
    with_near(near): f32,
    with_far(far): f32,
});

impl Camera3D {
    pub fn new(aspect: f32) -> Self {
        Self {
            eye: [0.0, 0.0, 5.0],
            target: [0.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            fov_y: 60.0_f32.to_radians(),
            ortho_height: None,
            shift: [0.0, 0.0],
            design_aspect: None,
            aspect,
            near: 0.1,
            far: 100.0,
        }
    }

    pub fn resize(&mut self, w: f32, h: f32) {
        if h > 0.0 {
            self.aspect = w / h;
        }
    }

    /// Like [`Camera::view_proj`], but with reversed Z: depth 1 at the near plane and 0 at
    /// the far plane, which spreads a float depth buffer's precision evenly over the view.
    /// `Graphics` uses it when `reversed_z` is set. A perspective camera with
    /// `far: f32::INFINITY` gets an infinite far plane.
    pub fn view_proj_reversed_z(&self) -> Mat4 {
        self.view_proj_with(true)
    }

    /// The view-projection matrix, with reversed Z when `reversed_z` is set.
    fn view_proj_with(&self, reversed_z: bool) -> Mat4 {
        // Public fields: keep a zero, negative or non-finite aspect or field of view from
        // turning the whole projection into NaN.
        let aspect = if self.aspect.is_finite() && self.aspect > 0.0 {
            self.aspect
        } else {
            1.0
        };
        let fov_y = if self.fov_y.is_finite() {
            self.fov_y.clamp(1e-3, std::f32::consts::PI - 1e-3)
        } else {
            std::f32::consts::FRAC_PI_4
        };
        // How much taller than asked the view gets to keep the design aspect's width.
        let widen = self
            .design_aspect
            .filter(|a| a.is_finite() && *a > 0.0)
            .map_or(1.0, |a| (a / aspect).max(1.0));
        let [sx, sy] = self.shift;
        let proj = match self.ortho_height {
            Some(h) => {
                let h = if h.is_finite() { h.max(1e-4) } else { 1e-4 };
                let hh = h * 0.5 * widen;
                let hw = hh * aspect;
                let (cx, cy) = (sx * hw, sy * hh);
                // An infinite far plane would make the reversed ortho NaN.
                let far = if self.far.is_finite() {
                    self.far
                } else {
                    f32::MAX
                };
                // Swapping the planes maps the near one to 1 and the far one to 0.
                let (near, far) = if reversed_z {
                    (far, self.near)
                } else {
                    (self.near, far)
                };
                ortho(cx - hw, cx + hw, cy - hh, cy + hh, near, far)
            }
            None => {
                let half_tan = (fov_y * 0.5).tan() * widen;
                let fov = 2.0 * half_tan.atan();
                let mut proj = if reversed_z {
                    perspective_reversed(fov, aspect, self.near, self.far)
                } else {
                    perspective(fov, aspect, self.near, self.far)
                };
                // Off-axis: points along (sx, sy) per unit of depth land in the centre.
                proj[2][0] = sx / (half_tan * aspect);
                proj[2][1] = sy / half_tan;
                proj
            }
        };
        mul(&proj, &look_at(self.eye, self.target, self.up))
    }

    /// Where `world` shows in a picture of `size` pixels (`ctx.gfx.size()`, the same pixels
    /// as `ctx.input.mouse_pos()`): `[x, y]` from the top left corner, which may be outside
    /// the picture. `None` for a place behind a perspective camera. For a label over a thing
    /// in the scene, or a marker at the edge of the screen.
    pub fn world_to_screen(&self, world: [f32; 3], size: [f32; 2]) -> Option<[f32; 2]> {
        let m = self.view_proj_with(true);
        let [x, y, z] = world;
        let row = |i: usize| m[0][i] * x + m[1][i] * y + m[2][i] * z + m[3][i];
        let w = row(3);
        (w > 0.0).then(|| {
            [
                (row(0) / w + 1.0) * 0.5 * size[0],
                (1.0 - row(1) / w) * 0.5 * size[1],
            ]
        })
    }

    /// The ray into the scene under the pixel `at` of a picture of `size` pixels
    /// (`ctx.input.mouse_pos()` and `ctx.gfx.size()`): everything along it shows at that
    /// pixel. It starts on the near plane. For picking with the mouse: test it against your
    /// things, or take [`Ray::hits_plane`] for the place on the ground.
    pub fn screen_ray(&self, at: [f32; 2], size: [f32; 2]) -> Ray {
        let forward = normalize(sub(self.target, self.eye));
        let Some(unproject) = inverse(&self.view_proj_with(true)) else {
            return Ray {
                origin: self.eye,
                direction: forward,
            };
        };
        let x = at[0] / size[0].max(f32::MIN_POSITIVE) * 2.0 - 1.0;
        let y = 1.0 - at[1] / size[1].max(f32::MIN_POSITIVE) * 2.0;
        // Reversed depth: 1 on the near plane, and less behind it, also without a far plane.
        let place = |depth: f32| {
            let row = |i: usize| {
                unproject[0][i] * x
                    + unproject[1][i] * y
                    + unproject[2][i] * depth
                    + unproject[3][i]
            };
            let w = row(3);
            [row(0) / w, row(1) / w, row(2) / w]
        };
        let origin = place(1.0);
        let direction = sub(place(0.5), origin);
        let is_usable = origin.iter().chain(&direction).all(|v| v.is_finite());
        if is_usable && dot(direction, direction) > 0.0 {
            Ray {
                origin,
                direction: normalize(direction),
            }
        } else {
            Ray {
                origin: self.eye,
                direction: forward,
            }
        }
    }
}

/// A half line in the world: from [`Camera3D::screen_ray`], for picking.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Ray {
    pub origin: [f32; 3],
    /// Of length 1.
    pub direction: [f32; 3],
}

impl Ray {
    /// The place `distance` along the ray.
    pub fn at(&self, distance: f32) -> [f32; 3] {
        [0, 1, 2].map(|i| self.origin[i] + self.direction[i] * distance)
    }

    /// Where the ray meets the plane through `point` with `normal` (of any length), e.g.
    /// `ray.hits_plane([0.0; 3], [0.0, 1.0, 0.0])` for the ground under the mouse. `None` if
    /// it runs along the plane or away from it.
    pub fn hits_plane(&self, point: [f32; 3], normal: [f32; 3]) -> Option<[f32; 3]> {
        let along = dot(self.direction, normal);
        let distance = dot(sub(point, self.origin), normal) / along;
        (along != 0.0 && distance >= 0.0 && distance.is_finite()).then(|| self.at(distance))
    }

    /// How far along the ray it enters the ball around `center`, e.g. the thing the mouse is
    /// over: the smallest of these among your things is the one in front. `None` if it
    /// misses; 0 if it starts inside.
    pub fn hits_sphere(&self, center: [f32; 3], radius: f32) -> Option<f32> {
        let to = sub(center, self.origin);
        let along = dot(to, self.direction);
        let apart = dot(to, to) - along * along;
        let inside = radius * radius - apart;
        if inside < 0.0 {
            return None;
        }
        let enters = along - inside.sqrt();
        let leaves = along + inside.sqrt();
        (leaves >= 0.0).then_some(enters.max(0.0))
    }
}

impl Camera for Camera3D {
    fn view_proj(&self) -> Mat4 {
        self.view_proj_with(false)
    }
}

impl Camera for crate::Camera2D {
    fn view_proj(&self) -> Mat4 {
        crate::Camera2D::view_proj(self)
    }
}

/// Right-handed perspective with a `[0, 1]` depth range (wgpu/Vulkan/Metal convention).
fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, far / (near - far), -1.0],
        [0.0, 0.0, (near * far) / (near - far), 0.0],
    ]
}

/// Right-handed perspective with reversed `[0, 1]` depth: 1 at `near`, 0 at `far`. An infinite
/// `far` is the limit of the finite form: no far plane, depth approaches 0 with distance.
fn perspective_reversed(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y * 0.5).tan();
    let (zz, zw) = if far.is_finite() {
        (near / (far - near), (near * far) / (far - near))
    } else {
        (0.0, near)
    };
    [
        [f / aspect, 0.0, 0.0, 0.0],
        [0.0, f, 0.0, 0.0],
        [0.0, 0.0, zz, -1.0],
        [0.0, 0.0, zw, 0.0],
    ]
}

/// Right-handed look-at view matrix.
fn look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> Mat4 {
    let z = normalize(sub(eye, target)); // forward is -z, so this points back toward the eye
    let x = normalize(cross(up, z));
    let y = cross(z, x);
    [
        [x[0], y[0], z[0], 0.0],
        [x[1], y[1], z[1], 0.0],
        [x[2], y[2], z[2], 0.0],
        [-dot(x, eye), -dot(y, eye), -dot(z, eye), 1.0],
    ]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = dot(v, v).sqrt().max(1e-6);
    [v[0] / len, v[1] / len, v[2] / len]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Project a world-space point to normalized device coordinates.
    fn ndc(cam: &Camera3D, p: [f32; 3]) -> [f32; 3] {
        let m = cam.view_proj();
        let row = |i: usize| m[0][i] * p[0] + m[1][i] * p[1] + m[2][i] * p[2] + m[3][i];
        let w = row(3);
        [row(0) / w, row(1) / w, row(2) / w]
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5)
    }

    /// Cameras of every kind: perspective, shifted, without a far plane, orthographic.
    fn cameras() -> [Camera3D; 4] {
        let mut camera = Camera3D::new(16.0 / 9.0);
        (camera.eye, camera.target) = ([3.0, 4.0, 8.0], [0.0, 1.0, 0.0]);
        [
            camera,
            camera.with_shift([0.2, -0.1]),
            camera.with_far(f32::INFINITY),
            camera.with_ortho_height(6.0),
        ]
    }

    #[test]
    fn the_ray_under_a_place_on_screen_goes_through_that_place() {
        let size = [1280.0, 720.0];
        for camera in cameras() {
            for place in [[0.0, 1.0, 0.0], [1.5, 0.0, -2.0], [-2.0, 2.5, 1.0]] {
                let at = camera.world_to_screen(place, size).expect("in front");
                let ray = camera.screen_ray(at, size);
                let to = sub(place, ray.origin);
                let along = dot(to, ray.direction);
                let off = sub(to, ray.direction.map(|d| d * along));
                assert!(along > 0.0, "{camera:?}: {place:?} is ahead");
                assert!(
                    dot(off, off).sqrt() < 1e-3,
                    "{camera:?}: {place:?} off by {off:?}"
                );
                assert!((dot(ray.direction, ray.direction) - 1.0).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn the_target_shows_in_the_middle_and_what_is_behind_nowhere() {
        let [camera, ..] = cameras();
        let size = [1280.0, 720.0];
        let middle = camera
            .world_to_screen(camera.target, size)
            .expect("in view");
        assert!((middle[0] - 640.0).abs() < 1e-2 && (middle[1] - 360.0).abs() < 1e-2);
        // Up in the world is up on screen, which is less y.
        let above = camera
            .world_to_screen([0.0, 2.0, 0.0], size)
            .expect("in view");
        assert!(above[1] < middle[1]);
        let behind = [6.0, 7.0, 16.0];
        assert_eq!(camera.world_to_screen(behind, size), None);
        let ray = camera.screen_ray([640.0, 360.0], size);
        let forward = normalize(sub(camera.target, camera.eye));
        assert!(dot(ray.direction, forward) > 0.9999);
    }

    #[test]
    fn a_ray_finds_the_ground_and_the_ball_in_front() {
        let [camera, ..] = cameras();
        let size = [1280.0, 720.0];
        let ground = [1.5, 0.0, -2.0];
        let at = camera.world_to_screen(ground, size).expect("in view");
        let ray = camera.screen_ray(at, size);
        let hit = ray
            .hits_plane([0.0; 3], [0.0, 1.0, 0.0])
            .expect("it looks down");
        assert!(close(hit, ground) || sub(hit, ground).iter().all(|d| d.abs() < 1e-2));
        // Up into the sky: no ground there.
        let up = Ray {
            origin: [0.0, 1.0, 0.0],
            direction: [0.0, 1.0, 0.0],
        };
        assert_eq!(up.hits_plane([0.0; 3], [0.0, 1.0, 0.0]), None);
        let along = Ray {
            direction: [1.0, 0.0, 0.0],
            ..up
        };
        assert_eq!(along.hits_plane([0.0; 3], [0.0, 1.0, 0.0]), None);

        assert_eq!(up.hits_sphere([0.0, 5.0, 0.0], 1.0), Some(3.0));
        assert_eq!(
            up.hits_sphere([0.0, 1.5, 0.0], 1.0),
            Some(0.0),
            "it starts inside"
        );
        assert_eq!(up.hits_sphere([0.0, -5.0, 0.0], 1.0), None, "behind it");
        assert_eq!(up.hits_sphere([3.0, 5.0, 0.0], 1.0), None, "beside it");
        assert_eq!(up.at(2.0), [0.0, 3.0, 0.0]);
    }

    #[test]
    fn a_collapsed_camera_still_gives_a_ray() {
        let mut camera = Camera3D::new(1.0);
        camera.up = [0.0, 0.0, -1.0];
        let ray = camera.screen_ray([10.0, 10.0], [0.0, 0.0]);
        assert!(
            ray.origin
                .iter()
                .chain(&ray.direction)
                .all(|v| v.is_finite())
        );
    }

    #[test]
    fn ortho_has_no_foreshortening_and_fills_the_height() {
        // Default camera sits at z = 5 looking down -z; near 0.1, far 100.
        let mut cam = Camera3D::new(2.0);
        cam.ortho_height = Some(4.0);
        // The top-right corner of the 8x4 view volume, on the near and the far plane.
        assert!(close(ndc(&cam, [4.0, 2.0, 4.9]), [1.0, 1.0, 0.0]));
        assert!(close(ndc(&cam, [4.0, 2.0, -95.0]), [1.0, 1.0, 1.0]));
        // Perspective shrinks the same point with distance.
        cam.ortho_height = None;
        assert!(ndc(&cam, [4.0, 2.0, -95.0])[0] < ndc(&cam, [4.0, 2.0, 4.9])[0]);
    }

    #[test]
    fn ortho_height_is_clamped_to_a_finite_projection() {
        let mut cam = Camera3D::new(2.0);
        for h in [0.0, -3.0, f32::NAN, f32::INFINITY] {
            cam.ortho_height = Some(h);
            assert!(cam.view_proj().iter().flatten().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn bad_aspect_or_fov_keeps_the_projection_finite() {
        let mut cam = Camera3D::new(2.0);
        cam.shift = [0.3, 0.2];
        cam.design_aspect = Some(16.0 / 9.0);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            cam.aspect = bad;
            cam.fov_y = 0.8;
            assert!(
                cam.view_proj().iter().flatten().all(|v| v.is_finite()),
                "aspect {bad}"
            );
            cam.aspect = 2.0;
            cam.fov_y = bad;
            assert!(
                cam.view_proj().iter().flatten().all(|v| v.is_finite()),
                "fov {bad}"
            );
        }
        cam.fov_y = 4.0;
        assert!(
            cam.view_proj().iter().flatten().all(|v| v.is_finite()),
            "fov past pi"
        );
    }

    #[test]
    fn lens_shift_moves_the_picture_without_tilting() {
        let mut cam = Camera3D::new(1.0);
        cam.shift = [0.0, 0.25];
        // Looking down -z from z = 5: a point a quarter of its distance above the axis lands
        // in the centre, at any depth.
        for d in [2.0, 10.0, 50.0] {
            let [x, y, _] = ndc(&cam, [0.0, 0.25 * d, 5.0 - d]);
            assert!(close([x, y, 0.0], [0.0, 0.0, 0.0]), "depth {d}: {x} {y}");
        }
        // A vertical line stays vertical: same x on screen at both ends.
        let low = ndc(&cam, [1.0, -2.0, -5.0]);
        let high = ndc(&cam, [1.0, 4.0, -5.0]);
        assert!((low[0] - high[0]).abs() < 1e-5);
    }

    #[test]
    fn design_aspect_keeps_the_width_on_narrow_targets() {
        let mut wide = Camera3D::new(16.0 / 9.0);
        wide.design_aspect = Some(16.0 / 9.0);
        let mut narrow = wide;
        narrow.aspect = 1.0;
        // A point at the right edge of the 16:9 view stays at the right edge on a square
        // target, which shows more above and below instead.
        let p = [0.0, 0.0, 0.0];
        let edge = |cam: &Camera3D| {
            let half_tan = (cam.fov_y * 0.5).tan() * 16.0 / 9.0;
            ndc(cam, [half_tan * 5.0, p[1], p[2]])[0]
        };
        assert!((edge(&wide) - 1.0).abs() < 1e-4);
        assert!((edge(&narrow) - 1.0).abs() < 1e-4);
        // Wider than the design aspect: unchanged from plain fov_y.
        let mut wider = Camera3D::new(3.0);
        let plain = ndc(&wider, [1.0, 1.0, 0.0]);
        wider.design_aspect = Some(16.0 / 9.0);
        assert!(close(ndc(&wider, [1.0, 1.0, 0.0]), plain));
    }

    /// Like [`ndc`], with the reversed-Z projection.
    fn ndc_reversed(cam: &Camera3D, p: [f32; 3]) -> [f32; 3] {
        let m = cam.view_proj_reversed_z();
        let row = |i: usize| m[0][i] * p[0] + m[1][i] * p[1] + m[2][i] * p[2] + m[3][i];
        let w = row(3);
        [row(0) / w, row(1) / w, row(2) / w]
    }

    #[test]
    fn reversed_z_maps_near_to_one_and_far_to_zero() {
        // Default camera sits at z = 5 looking down -z; near 0.1, far 100.
        let mut cam = Camera3D::new(2.0);
        cam.shift = [0.1, -0.2];
        cam.design_aspect = Some(16.0 / 9.0);
        for ortho_height in [None, Some(4.0)] {
            cam.ortho_height = ortho_height;
            let near = ndc_reversed(&cam, [0.0, 0.0, 4.9]);
            let far = ndc_reversed(&cam, [0.0, 0.0, -95.0]);
            assert!(
                (near[2] - 1.0).abs() < 1e-4,
                "{ortho_height:?} near {near:?}"
            );
            assert!(far[2].abs() < 1e-4, "{ortho_height:?} far {far:?}");
            // x and y do not depend on the depth convention.
            for p in [[1.0, 0.5, 0.0], [-2.0, 1.0, -30.0]] {
                let (a, b) = (ndc(&cam, p), ndc_reversed(&cam, p));
                assert!(close([a[0], a[1], 0.0], [b[0], b[1], 0.0]), "{p:?}");
            }
        }
    }

    #[test]
    fn reversed_z_perspective_allows_an_infinite_far_plane() {
        let mut cam = Camera3D::new(2.0);
        cam.far = f32::INFINITY;
        assert!(
            cam.view_proj_reversed_z()
                .iter()
                .flatten()
                .all(|v| v.is_finite())
        );
        cam.ortho_height = Some(4.0);
        assert!(
            cam.view_proj_reversed_z()
                .iter()
                .flatten()
                .all(|v| v.is_finite())
        );
        cam.ortho_height = None;
        let near = ndc_reversed(&cam, [0.0, 0.0, 4.9]);
        assert!((near[2] - 1.0).abs() < 1e-4, "near {near:?}");
        // Very far away still lands in front of the (cleared to 0) background.
        let distant = ndc_reversed(&cam, [0.0, 0.0, -1.0e6])[2];
        assert!(distant > 0.0 && distant < 1e-6, "distant {distant}");
    }

    #[test]
    fn top_down_view_needs_a_perpendicular_up() {
        let mut cam = Camera3D::new(1.0);
        cam.eye = [0.0, 10.0, 0.0];
        cam.ortho_height = Some(4.0);
        cam.up = [0.0, 0.0, -1.0];
        // World -z is up on screen, +x is right.
        let [x, y, _] = ndc(&cam, [2.0, 0.0, -2.0]);
        assert!(close([x, y, 0.0], [1.0, 1.0, 0.0]));
    }
}
