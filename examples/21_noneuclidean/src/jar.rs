//! The jar in the middle of the hall, and the mandelbulb that turns in it.
//!
//! Both are drawn by one shader on a box around them: for every pixel of the box it follows
//! the ray from the eye, first to the bulb, by its distance estimate, and then to the glass,
//! of which only the outline and the rims are drawn. The box is rolled with the hall, and the
//! shader takes the jar's own upright from the box's normals, which all point up.

use game_toolkit::prelude::*;

use crate::geometry::Shape;
use crate::world::{HALL, HALL_LENGTH};

/// Half the width and the height of the box around the jar.
const BOX: [f32; 2] = [0.55, 0.65];

/// Where the jar is in the hall: on its axis, half way along. The hall rolls about that axis,
/// so the jar is there in the hall of every quarter.
const AT: [f32; 3] = [0.0, HALL, -0.5 * HALL_LENGTH];

/// The box around the jar, its faces turned outwards and every normal upright.
pub fn mesh() -> Shape {
    let mut shape = Shape::default();
    for corner in 0..8_u32 {
        let side = |bit: u32, half: f32| if corner >> bit & 1 == 0 { -half } else { half };
        let pos = [
            AT[0] + side(0, BOX[0]),
            AT[1] + side(1, BOX[1]),
            AT[2] + side(2, BOX[0]),
        ];
        shape.vertices.push(MeshVertex::new(pos, [0.0, 1.0, 0.0]));
    }
    let faces = [
        [0, 4, 6, 2],
        [1, 3, 7, 5],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 2, 3, 1],
        [4, 5, 7, 6],
    ];
    for [a, b, c, d] in faces {
        shape.indices.extend([a, b, c, a, c, d]);
    }
    shape
}

/// The fragment stage. It needs `hidden` of the example's other shaders before it.
pub fn wgsl() -> String {
    let [x, y, z] = AT;
    format!("const JAR_AT: vec3<f32> = vec3<f32>({x:?}, {y:?}, {z:?});\n{WGSL}")
}

const WGSL: &str = "
// The radius and half the height of the glass, and the metres to one unit of the bulb.
const GLASS: vec2<f32> = vec2<f32>(0.5, 0.6);
const BULB: f32 = 0.34;

fn palette(t: f32) -> vec3<f32> {
    return 0.5 + 0.5 * cos(6.2832 * (t + vec3<f32>(0.0, 0.33, 0.67)));
}

// How far `p` is from the bulb at least, and how near its orbit came to the middle.
fn bulb(p: vec3<f32>) -> vec2<f32> {
    var z = p;
    var dr = 1.0;
    var r = length(p);
    var trap = 10.0;
    for (var i = 0; i < 8; i++) {
        r = max(length(z), 1e-6);
        if r > 2.0 {
            break;
        }
        let theta = acos(clamp(z.y / r, -1.0, 1.0)) * 8.0;
        let phi = atan2(z.z, z.x) * 8.0;
        let r7 = pow(r, 7.0);
        dr = r7 * 8.0 * dr + 1.0;
        z = r7 * r * vec3<f32>(sin(theta) * cos(phi), cos(theta), sin(theta) * sin(phi)) + p;
        trap = min(trap, length(z));
    }
    return vec2<f32>(0.5 * log(r) * r / dr, trap);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if hidden(in.params, in.world) {
        discard;
    }
    // The jar's own right, up and back, whichever way the hall is rolled.
    let up = normalize(in.normal);
    let back = vec3<f32>(0.0, 0.0, 1.0);
    let frame = mat3x3<f32>(cross(up, back), up, back);
    let eye = scene.eye_time.xyz;
    let origin = (eye - JAR_AT) * frame;
    let ray = normalize(in.world - eye) * frame;

    // The bulb, inside a ball around it.
    let reach = 1.25 * BULB;
    let b = dot(origin, ray);
    let inside = b * b - dot(origin, origin) + reach * reach;
    if inside > 0.0 {
        let turn = 0.4 * scene.eye_time.w;
        let spin = mat2x2<f32>(cos(turn), sin(turn), -sin(turn), cos(turn));
        let end = -b + sqrt(inside);
        var t = max(-b - sqrt(inside), 0.0);
        for (var i = 0; i < 72 && t < end; i++) {
            let at = origin + ray * t;
            let turned = spin * at.xz;
            let d = bulb(vec3<f32>(turned.x, at.y, turned.y) / BULB);
            if d.x < 0.0015 {
                // Darker the longer the ray had to feel its way: the folds.
                let lit = pow(1.0 - f32(i) / 72.0, 2.0);
                let colour = palette(0.15 + 1.3 * d.y) * (0.2 + 0.8 * lit);
                return vec4<f32>(srgb_to_linear(colour), 1.0);
            }
            t += d.x * BULB;
        }
    }

    // The glass: its outline, where the ray only grazes it, and a rim at either end.
    let a = dot(ray.xz, ray.xz);
    let h = dot(origin.xz, ray.xz);
    let chord = h * h - a * (dot(origin.xz, origin.xz) - GLASS.x * GLASS.x);
    if a > 1e-8 && chord > 0.0 {
        let near = abs(origin.y + ray.y * (-h - sqrt(chord)) / a);
        let far = abs(origin.y + ray.y * (-h + sqrt(chord)) / a);
        let grazes = sqrt(chord / a) < 0.22 * GLASS.x && min(near, far) < GLASS.y;
        let rim = (near < GLASS.y && near > GLASS.y - 0.035) || (far < GLASS.y && far > GLASS.y - 0.035);
        if grazes || rim {
            return vec4<f32>(srgb_to_linear(vec3<f32>(0.10, 0.24, 0.52)), 1.0);
        }
    }
    discard;
    return vec4<f32>(0.0);
}
";
