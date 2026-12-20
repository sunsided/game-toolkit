//! Minimal column-major 4x4 matrix helpers for building 3D model transforms.
//!
//! Column-major matches WGSL's `mat4x4<f32>`: each inner `[f32; 4]` is a column, and the
//! shader applies a matrix as `m * vec4(pos, 1.0)`.

/// Column-major 4x4 matrix.
pub type Mat4 = [[f32; 4]; 4];

pub fn identity() -> Mat4 {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// Matrix product `a * b` (the transform `b` is applied first, then `a`).
pub fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [[0.0f32; 4]; 4];
    for (col, out_col) in out.iter_mut().enumerate() {
        for (row, slot) in out_col.iter_mut().enumerate() {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[k][row] * b[col][k];
            }
            *slot = s;
        }
    }
    out
}

pub fn translation(t: [f32; 3]) -> Mat4 {
    let mut m = identity();
    m[3] = [t[0], t[1], t[2], 1.0];
    m
}

pub fn scale(s: [f32; 3]) -> Mat4 {
    [
        [s[0], 0.0, 0.0, 0.0],
        [0.0, s[1], 0.0, 0.0],
        [0.0, 0.0, s[2], 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub fn rotation_x(angle: f32) -> Mat4 {
    let (s, c) = angle.sin_cos();
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, c, s, 0.0],
        [0.0, -s, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub fn rotation_y(angle: f32) -> Mat4 {
    let (s, c) = angle.sin_cos();
    [
        [c, 0.0, -s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub fn rotation_z(angle: f32) -> Mat4 {
    let (s, c) = angle.sin_cos();
    [
        [c, s, 0.0, 0.0],
        [-s, c, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// The inverse of `m`, or `None` when `m` has none (or nearly none: its determinant is too small
/// for `f32`). Works in `f64`, so that the inverse of a projection with a near plane close to the
/// eye still turns depth back into places.
pub fn inverse(m: &Mat4) -> Option<Mat4> {
    #[allow(clippy::cast_possible_truncation)] // back to the precision the GPU works in
    inverse_f64(m).map(|inv| inv.map(|col| col.map(|v| v as f32)))
}

/// [`inverse`] without rounding the result to `f32`, for products that cancel large terms.
pub(crate) fn inverse_f64(m: &Mat4) -> Option<[[f64; 4]; 4]> {
    // The inverse of the transpose is the transpose of the inverse, so the columns can be taken
    // as rows throughout.
    let a = m.map(|col| col.map(f64::from));
    let s = [
        a[0][0] * a[1][1] - a[1][0] * a[0][1],
        a[0][0] * a[1][2] - a[1][0] * a[0][2],
        a[0][0] * a[1][3] - a[1][0] * a[0][3],
        a[0][1] * a[1][2] - a[1][1] * a[0][2],
        a[0][1] * a[1][3] - a[1][1] * a[0][3],
        a[0][2] * a[1][3] - a[1][2] * a[0][3],
    ];
    let c = [
        a[2][0] * a[3][1] - a[3][0] * a[2][1],
        a[2][0] * a[3][2] - a[3][0] * a[2][2],
        a[2][0] * a[3][3] - a[3][0] * a[2][3],
        a[2][1] * a[3][2] - a[3][1] * a[2][2],
        a[2][1] * a[3][3] - a[3][1] * a[2][3],
        a[2][2] * a[3][3] - a[3][2] * a[2][3],
    ];
    let det = s[0] * c[5] - s[1] * c[4] + s[2] * c[3] + s[3] * c[2] - s[4] * c[1] + s[5] * c[0];
    if !det.is_finite() || det.abs() < f64::from(f32::MIN_POSITIVE) {
        return None;
    }
    let inv = [
        [
            a[1][1] * c[5] - a[1][2] * c[4] + a[1][3] * c[3],
            -a[0][1] * c[5] + a[0][2] * c[4] - a[0][3] * c[3],
            a[3][1] * s[5] - a[3][2] * s[4] + a[3][3] * s[3],
            -a[2][1] * s[5] + a[2][2] * s[4] - a[2][3] * s[3],
        ],
        [
            -a[1][0] * c[5] + a[1][2] * c[2] - a[1][3] * c[1],
            a[0][0] * c[5] - a[0][2] * c[2] + a[0][3] * c[1],
            -a[3][0] * s[5] + a[3][2] * s[2] - a[3][3] * s[1],
            a[2][0] * s[5] - a[2][2] * s[2] + a[2][3] * s[1],
        ],
        [
            a[1][0] * c[4] - a[1][1] * c[2] + a[1][3] * c[0],
            -a[0][0] * c[4] + a[0][1] * c[2] - a[0][3] * c[0],
            a[3][0] * s[4] - a[3][1] * s[2] + a[3][3] * s[0],
            -a[2][0] * s[4] + a[2][1] * s[2] - a[2][3] * s[0],
        ],
        [
            -a[1][0] * c[3] + a[1][1] * c[1] - a[1][2] * c[0],
            a[0][0] * c[3] - a[0][1] * c[1] + a[0][2] * c[0],
            -a[3][0] * s[3] + a[3][1] * s[1] - a[3][2] * s[0],
            a[2][0] * s[3] - a[2][1] * s[1] + a[2][2] * s[0],
        ],
    ];
    Some(inv.map(|col| col.map(|v| v / det)))
}

/// `a * b`, column-major, in `f64`, rounded to `f32` only at the end.
pub(crate) fn mul_f64(a: &Mat4, b: &[[f64; 4]; 4]) -> Mat4 {
    let mut out = [[0.0f32; 4]; 4];
    for (col, out_col) in out.iter_mut().enumerate() {
        for (row, slot) in out_col.iter_mut().enumerate() {
            let s: f64 = (0..4).map(|k| f64::from(a[k][row]) * b[col][k]).sum();
            #[allow(clippy::cast_possible_truncation)] // back to the precision the GPU works in
            {
                *slot = s as f32;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Camera, Camera3D};

    /// `m * p`, divided by `w`.
    fn project(m: &Mat4, p: [f32; 4]) -> [f32; 3] {
        let mut out = [0.0f32; 4];
        for (row, slot) in out.iter_mut().enumerate() {
            *slot = (0..4).map(|k| m[k][row] * p[k]).sum();
        }
        [out[0] / out[3], out[1] / out[3], out[2] / out[3]]
    }

    /// Projects a point and turns it back with the inverse.
    fn round_trip(view_proj: &Mat4) {
        let inv = inverse(view_proj).expect("a camera's matrix has an inverse");
        for point in [[1.0, 2.0, -3.0], [-4.0, 0.5, 7.0], [30.0, 1.0, 60.0]] {
            let [x, y, z] = project(view_proj, [point[0], point[1], point[2], 1.0]);
            let back = project(&inv, [x, y, z, 1.0]);
            for (b, p) in back.iter().zip(point) {
                assert!(
                    (b - p).abs() < 1e-3 * p.abs().max(1.0),
                    "{back:?} != {point:?}"
                );
            }
        }
    }

    #[test]
    fn inverse_undoes_a_transform() {
        let m = mul(
            &translation([1.0, -2.0, 3.0]),
            &mul(&rotation_y(0.7), &scale([2.0, 3.0, 0.5])),
        );
        let product = mul(&m, &inverse(&m).expect("invertible"));
        for (c, col) in product.iter().enumerate() {
            for (r, v) in col.iter().enumerate() {
                let want = if c == r { 1.0 } else { 0.0 };
                assert!((v - want).abs() < 1e-5, "{product:?}");
            }
        }
    }

    #[test]
    fn inverse_turns_depth_back_into_places() {
        let mut camera = Camera3D::new(1.5);
        camera.eye = [0.0, 3.0, -10.0];
        camera.target = [0.0, 0.0, 20.0];
        round_trip(&camera.view_proj());
        round_trip(&camera.view_proj_reversed_z());
        camera.far = f32::INFINITY;
        round_trip(&camera.view_proj_reversed_z());
    }

    #[test]
    fn a_flat_matrix_has_no_inverse() {
        assert_eq!(inverse(&scale([1.0, 0.0, 1.0])), None);
        assert_eq!(inverse(&[[f32::NAN; 4]; 4]), None);
    }
}
