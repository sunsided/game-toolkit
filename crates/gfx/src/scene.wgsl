// Scene lighting and fog (`Graphics::lights`), bound at group 1. Linear colour throughout.
struct ScenePoint {
    // xyz: position; w: range.
    pos_range: vec4<f32>,
    // rgb: colour times intensity.
    color: vec4<f32>,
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
    points: array<ScenePoint, 8>,
};

@group(1) @binding(0) var<uniform> scene: Scene;

// Light arriving at the point `world` on a surface facing `n` (unit length), diffuse only:
// ambient, the directional light and the point lights.
fn scene_light(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var light = scene.ambient.rgb;
    light += scene.dir_color.rgb * max(dot(n, scene.dir_direction.xyz), 0.0);
    for (var i = 0u; i < min(scene.counts.x, 8u); i++) {
        let p = scene.points[i];
        let d = p.pos_range.xyz - world;
        let dist = length(d);
        let window = clamp(1.0 - dist / p.pos_range.w, 0.0, 1.0);
        let falloff = window * window / (1.0 + dist * dist);
        light += p.color.rgb * falloff * max(dot(n, d / max(dist, 1e-4)), 0.0);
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
