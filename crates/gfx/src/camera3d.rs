//! 3D camera (perspective or orthographic) producing a column-major `view_proj` for the same camera uniform
//! the 2D path uses. Right-handed, looking down -Z, with wgpu's `[0, 1]` depth range.

use crate::camera::ortho;
use crate::transform::{Mat4, mul};

/// A camera with a `view_proj` matrix, implemented by both [`crate::Camera2D`] and
/// [`Camera3D`] so a pipeline can be fed by either.
pub trait Camera {
    fn view_proj(&self) -> Mat4;
}

/// 3D camera: perspective by default, orthographic when [`Camera3D::ortho_height`] is set.
/// Set [`Camera3D::eye`]/[`Camera3D::target`] to move it.
#[derive(Copy, Clone, Debug)]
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
    pub far: f32,
}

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
}

impl Camera for Camera3D {
    fn view_proj(&self) -> Mat4 {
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
                ortho(cx - hw, cx + hw, cy - hh, cy + hh, self.near, self.far)
            }
            None => {
                let half_tan = (fov_y * 0.5).tan() * widen;
                let mut proj = perspective(2.0 * half_tan.atan(), aspect, self.near, self.far);
                // Off-axis: points along (sx, sy) per unit of depth land in the centre.
                proj[2][0] = sx / (half_tan * aspect);
                proj[2][1] = sy / half_tan;
                proj
            }
        };
        mul(&proj, &look_at(self.eye, self.target, self.up))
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
