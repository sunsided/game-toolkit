// Scene lighting and fog (`Graphics::lights`), bound at group 1. Linear colour throughout.
struct ScenePoint {
    // xyz: position; w: range.
    pos_range: vec4<f32>,
    // rgb: colour times intensity.
    color: vec4<f32>,
    // x: shadow cube (0 or 1) or -1 for none; y: near; z: far.
    shadow: vec4<f32>,
};

struct Scene {
    // xyz: camera eye; w: seconds since start.
    eye_time: vec4<f32>,
    ambient: vec4<f32>,
    // xyz: unit direction towards the directional light.
    dir_direction: vec4<f32>,
    dir_color: vec4<f32>,
    // rgb: fog colour; a: extinction per unit.
    fog: vec4<f32>,
    // x: base height, y: falloff height, z: density at the base.
    height_fog: vec4<f32>,
    // x: number of point lights.
    counts: vec4<u32>,
    // World to the clip space of the first directional shadow area.
    dir_shadow: mat4x4<f32>,
    // x: number of directional shadow areas; y: normal offset of the first in world units;
    // z: share of an area, at its edge, over which the next one takes over.
    dir_shadow_params: vec4<f32>,
    points: array<ScenePoint, 8>,
    // The same for the areas after the first (`Graphics::outer_shadows`).
    outer_shadows: array<mat4x4<f32>, 3>,
    outer_shadow_offsets: vec4<f32>,
};

@group(1) @binding(0) var<uniform> scene: Scene;
@group(1) @binding(1) var scene_dir_shadow: texture_depth_2d_array;
@group(1) @binding(2) var scene_cube_shadow_0: texture_depth_cube;
@group(1) @binding(3) var scene_cube_shadow_1: texture_depth_cube;
@group(1) @binding(4) var scene_shadow_sampler: sampler_comparison;

// World to the clip space of the directional shadow area `i`.
fn scene_dir_shadow_view(i: i32) -> mat4x4<f32> {
    if i == 0 {
        return scene.dir_shadow;
    }
    return scene.outer_shadows[i - 1];
}

// How far off a surface the directional shadow area `i` is looked up, in world units: one and a
// half of its texels.
fn scene_dir_shadow_offset(i: i32) -> f32 {
    if i == 0 {
        return scene.dir_shadow_params.y;
    }
    return scene.outer_shadow_offsets[i - 1];
}

// The lit share of five filtered taps around `uv` in the map of area `i`.
fn scene_dir_taps(i: i32, uv: vec2<f32>, depth: f32) -> f32 {
    let t = 1.0 / f32(textureDimensions(scene_dir_shadow).x);
    var lit = textureSampleCompareLevel(scene_dir_shadow, scene_shadow_sampler, uv, i, depth);
    lit += textureSampleCompareLevel(scene_dir_shadow, scene_shadow_sampler, uv + vec2<f32>(t, 0.0), i, depth);
    lit += textureSampleCompareLevel(scene_dir_shadow, scene_shadow_sampler, uv - vec2<f32>(t, 0.0), i, depth);
    lit += textureSampleCompareLevel(scene_dir_shadow, scene_shadow_sampler, uv + vec2<f32>(0.0, t), i, depth);
    lit += textureSampleCompareLevel(scene_dir_shadow, scene_shadow_sampler, uv - vec2<f32>(0.0, t), i, depth);
    return lit / 5.0;
}

// Share of the directional light reaching `world` (normal `n`): 0 in shadow, 1 lit. The first
// shadow area that holds the place decides; near its edge it fades into the next one. Outside
// all of them everything is lit.
fn scene_dir_lit(world: vec3<f32>, n: vec3<f32>) -> f32 {
    let count = i32(scene.dir_shadow_params.x);
    var lit = 0.0;
    // Share of the answer that the areas so far have left open.
    var open = 1.0;
    for (var i = 0; i < count; i++) {
        let clip = scene_dir_shadow_view(i) * vec4<f32>(world + n * scene_dir_shadow_offset(i), 1.0);
        let p = clip.xyz / clip.w;
        let reach = max(abs(p.x), abs(p.y));
        if reach > 1.0 || p.z > 1.0 {
            continue;
        }
        let is_last = i + 1 == count;
        let share = open * select(min((1.0 - reach) / scene.dir_shadow_params.z, 1.0), 1.0, is_last);
        lit += share * scene_dir_taps(i, vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5), p.z);
        open -= share;
        if open <= 0.0 {
            break;
        }
    }
    return lit + open;
}

// One shadow cube lookup: cube `i` in direction `d`, compared against `depth`.
fn scene_cube_tap(i: f32, d: vec3<f32>, depth: f32) -> f32 {
    if i < 0.5 {
        return textureSampleCompareLevel(scene_cube_shadow_0, scene_shadow_sampler, d, depth);
    }
    return textureSampleCompareLevel(scene_cube_shadow_1, scene_shadow_sampler, d, depth);
}

// Share of point light `p` reaching `world` (normal `n`): 0 in shadow, 1 lit.
fn scene_point_lit(p: ScenePoint, world: vec3<f32>, n: vec3<f32>) -> f32 {
    if p.shadow.x < 0.0 {
        return 1.0;
    }
    let size = f32(textureDimensions(scene_cube_shadow_0).x);
    let to = world - p.pos_range.xyz;
    let texel = 2.0 * max(abs(to.x), max(abs(to.y), abs(to.z))) / size;
    // About one and a half texels off the surface, against acne.
    let d = to + n * 1.5 * texel;
    let a = abs(d);
    let reach = max(a.x, max(a.y, a.z));
    let near = p.shadow.y;
    let far = p.shadow.z;
    if reach >= far {
        return 1.0;
    }
    // The cube face's perspective depth of a point `reach` along its axis.
    let depth = far / (far - near) - far * near / ((far - near) * reach);
    let side = normalize(cross(d, vec3<f32>(0.31, 0.83, 0.46))) * texel;
    let up = normalize(cross(d, side)) * texel;
    var lit = scene_cube_tap(p.shadow.x, d, depth);
    lit += scene_cube_tap(p.shadow.x, d + side, depth);
    lit += scene_cube_tap(p.shadow.x, d - side, depth);
    lit += scene_cube_tap(p.shadow.x, d + up, depth);
    lit += scene_cube_tap(p.shadow.x, d - up, depth);
    return lit / 5.0;
}

// Light arriving at the point `world` on a surface facing `n` (unit length), diffuse only:
// ambient, the directional light and the point lights, with their shadows.
fn scene_light(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var light = scene.ambient.rgb;
    let facing = max(dot(n, scene.dir_direction.xyz), 0.0);
    if facing > 0.0 {
        light += scene.dir_color.rgb * facing * scene_dir_lit(world, n);
    }
    for (var i = 0u; i < min(scene.counts.x, 8u); i++) {
        let p = scene.points[i];
        let d = p.pos_range.xyz - world;
        let dist = length(d);
        let window = clamp(1.0 - dist / p.pos_range.w, 0.0, 1.0);
        let falloff = window * window / (1.0 + dist * dist);
        let facing_p = max(dot(n, d / max(dist, 1e-4)), 0.0);
        if facing_p * falloff > 0.0 {
            light += p.color.rgb * falloff * facing_p * scene_point_lit(p, world, n);
        }
    }
    return light;
}

// How much of the view from the eye to `world` the fog hides, 0..1: uniform haze plus the
// height fog integrated along the ray.
fn scene_fog_amount(world: vec3<f32>) -> f32 {
    let eye = scene.eye_time.xyz;
    let d = world - eye;
    let dist = length(d);
    var depth = dist * scene.fog.a;
    let h = scene.height_fog;
    if h.z > 0.0 {
        // Integral of the density along the ray. Exponents are capped so a camera far above
        // thin mist doesn't overflow into inf * 0.
        let at_eye = exp(min(-(eye.y - h.x) / h.y, 80.0));
        let k = d.y / h.y;
        var column = dist * at_eye;
        if abs(k) > 0.001 {
            let at_world = exp(min(-(world.y - h.x) / h.y, 80.0));
            column = dist * (at_eye - at_world) / k;
        }
        depth += h.z * column;
    }
    return 1.0 - exp(-depth);
}

// `color` at `world`, faded into the fog.
fn scene_fog(world: vec3<f32>, color: vec3<f32>) -> vec3<f32> {
    return mix(color, scene.fog.rgb, scene_fog_amount(world));
}
