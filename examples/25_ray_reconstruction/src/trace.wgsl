// One light path per pixel through a scene of boxes and spheres, and the images that tell DLSS
// Ray Reconstruction what each pixel shows.
enable wgpu_ray_query;

struct View {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    previous_view_proj: mat4x4<f32>,
    // xyz: the camera's position.
    eye: vec4<f32>,
    // How far the picture is moved this frame, in pixels.
    jitter: vec2<f32>,
    frame: u32,
    // How many of `objects` are lamps; they come first.
    lamps: u32,
};

struct Object {
    // rgb: linear base colour; a: roughness.
    base: vec4<f32>,
    // rgb: the light it gives off; a: 1 for metal, 0 for anything else.
    light: vec4<f32>,
    // xyz: a sphere's middle; w: its radius, 0 for a box.
    sphere: vec4<f32>,
    // Its model matrix the frame before.
    previous: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var tlas: acceleration_structure;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(0) @binding(3) var out_color: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var out_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var out_specular: texture_storage_2d<rgba16float, write>;
// The normal, with the roughness in alpha.
@group(0) @binding(6) var out_normal: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var out_motion: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var out_depth: texture_storage_2d<r32float, write>;
@group(0) @binding(9) var out_specular_motion: texture_storage_2d<rgba16float, write>;

const PI = 3.14159265;
const BOUNCES = 4u;
// Farther than anything in the scene.
const FAR = 1e4;
// The ray masks of lamps and of everything else.
const LAMP = 2u;
const SOLID = 1u;

var<private> rng: u32;

// xxHash32 of three words: DLSS-RR wants samples that do not depend on their neighbours'.
fn hash(p: vec3<u32>) -> u32 {
    var h = p.z + 374761393u + 12u;
    h = h + p.x * 3266489917u;
    h = 668265263u * ((h << 17u) | (h >> 15u));
    h = h + p.y * 3266489917u;
    h = 668265263u * ((h << 17u) | (h >> 15u));
    h = 2246822519u * (h ^ (h >> 15u));
    h = 3266489917u * (h ^ (h >> 13u));
    return h ^ (h >> 16u);
}

// The next random number in [0, 1).
fn random() -> f32 {
    rng = rng * 747796405u + 2891336453u;
    let word = ((rng >> ((rng >> 28u) + 4u)) ^ rng) * 277803737u;
    return f32(((word >> 22u) ^ word) >> 8u) / 16777216.0;
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn sky(d: vec3<f32>) -> vec3<f32> {
    return mix(vec3<f32>(0.10, 0.08, 0.10), vec3<f32>(0.02, 0.03, 0.08), clamp(d.y * 2.0, 0.0, 1.0));
}

// `v`, given around +z, around the unit vector `n`.
fn around(n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(n.x) > 0.5);
    let t = normalize(cross(up, n));
    return t * v.x + cross(n, t) * v.y + n * v.z;
}

struct Hit {
    // Negative for a miss.
    t: f32,
    object: u32,
    world: vec3<f32>,
    // Facing the ray's origin.
    normal: vec3<f32>,
    // Where on the object, in its own space.
    local: vec3<f32>,
};

fn trace(origin: vec3<f32>, d: vec3<f32>) -> Hit {
    var q: ray_query;
    rayQueryInitialize(&q, tlas, RayDesc(RAY_FLAG_NONE, LAMP | SOLID, 0.0, FAR, origin, d));
    rayQueryProceed(&q);
    let found = rayQueryGetCommittedIntersection(&q);
    if found.kind == RAY_QUERY_INTERSECTION_NONE {
        return Hit(-1.0, 0u, origin + d * FAR, -d, vec3<f32>(0.0));
    }
    let world = origin + d * found.t;
    let m = found.world_to_object;
    let local = m * vec4<f32>(world, 1.0);
    // A box is the unit cube: the side is the axis the place is farthest out on.
    var n = local;
    if objects[found.instance_custom_data].sphere.w == 0.0 {
        let a = abs(local);
        let side = vec3<f32>(a >= max(a.yzx, a.zxy));
        n = sign(local) * side;
    }
    n = normalize(n * mat3x3<f32>(m[0], m[1], m[2]));
    return Hit(found.t, found.instance_custom_data, world, select(n, -n, dot(n, d) > 0.0), local);
}

fn blocked(origin: vec3<f32>, d: vec3<f32>, reach: f32) -> bool {
    var q: ray_query;
    rayQueryInitialize(&q, tlas, RayDesc(RAY_FLAG_TERMINATE_ON_FIRST_HIT, SOLID, 0.0, reach, origin, d));
    rayQueryProceed(&q);
    return rayQueryGetCommittedIntersection(&q).kind != RAY_QUERY_INTERSECTION_NONE;
}

// The light from one lamp, picked at random, that a matt white surface at `p` gives back.
fn lamp_light(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let lamp = objects[min(u32(random() * f32(view.lamps)), view.lamps - 1u)];
    let to = lamp.sphere.xyz - p;
    let far2 = dot(to, to);
    let r2 = lamp.sphere.w * lamp.sphere.w;
    if far2 <= r2 {
        return vec3<f32>(0.0);
    }
    // A direction within the cone the lamp fills.
    let edge = sqrt(1.0 - r2 / far2);
    let z = mix(1.0, edge, random());
    let phi = 2.0 * PI * random();
    let s = sqrt(max(0.0, 1.0 - z * z));
    let d = around(to / sqrt(far2), vec3<f32>(s * cos(phi), s * sin(phi), z));
    let facing = dot(n, d);
    let reach = sqrt(far2) * z - sqrt(max(0.0, r2 - far2 * s * s));
    if facing <= 0.0 || blocked(p, d, reach) {
        return vec3<f32>(0.0);
    }
    return lamp.light.rgb * facing * 2.0 * (1.0 - edge) * f32(view.lamps);
}

// A microfacet normal of a GGX surface as seen along `v` (both around +z), after Heitz 2018.
fn microfacet(v: vec3<f32>, alpha: f32) -> vec3<f32> {
    let h = normalize(vec3<f32>(alpha * v.xy, v.z));
    let flat2 = dot(h.xy, h.xy);
    let t1 = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-h.y, h.x, 0.0) / sqrt(max(flat2, 1e-12)), flat2 > 1e-12);
    let t2 = cross(h, t1);
    let r = sqrt(random());
    let phi = 2.0 * PI * random();
    let a = r * cos(phi);
    let b = mix(sqrt(max(0.0, 1.0 - a * a)), r * sin(phi), 0.5 * (1.0 + h.z));
    let n = a * t1 + b * t2 + sqrt(max(0.0, 1.0 - a * a - b * b)) * h;
    return normalize(vec3<f32>(alpha * n.xy, max(1e-6, n.z)));
}

fn schlick(f0: vec3<f32>, cosine: f32) -> vec3<f32> {
    return f0 + (1.0 - f0) * pow(clamp(1.0 - cosine, 0.0, 1.0), 5.0);
}

// How much a surface reflects on average, seen at `nv`: `EnvBRDFApprox2` of the DLSS-RR
// guide's appendix, after Ray Tracing Gems, chapter 32.
fn average_specular(f0: vec3<f32>, alpha: f32, nv: f32) -> vec3<f32> {
    let x = vec4<f32>(1.0, nv, nv * nv, nv * nv * nv);
    let y = vec4<f32>(1.0, alpha, alpha * alpha, alpha * alpha * alpha);
    let bias = dot(vec2<f32>(dot(vec2<f32>(0.99044, -1.28514), x.xy), dot(vec2<f32>(1.29678, -0.755907), x.xy)), y.xy)
        / dot(vec3<f32>(
            dot(vec3<f32>(1.0, 2.92338, 59.4188), x.xyw),
            dot(vec3<f32>(20.3225, -27.0302, 222.592), x.xyw),
            dot(vec3<f32>(121.563, 626.13, 316.627), x.xyw)), y.xyw);
    let scale = dot(vec2<f32>(dot(vec2<f32>(0.0365463, 3.32707), x.xy), dot(vec2<f32>(9.0632, -9.04756), x.xy)), y.xy)
        / dot(vec3<f32>(
            dot(vec3<f32>(1.0, 3.59685, -1.36772), x.xzw),
            dot(vec3<f32>(9.04401, -16.3174, 9.22949), x.xzw),
            dot(vec3<f32>(5.56589, 19.7886, -20.2123), x.xzw)), y.xyw);
    return f0 * max(0.0, scale) + max(0.0, bias * clamp(f0.g * 50.0, 0.0, 1.0));
}

// Just off the surface, so that a ray from there does not meet it again.
fn off(hit: Hit) -> vec3<f32> {
    return hit.world + hit.normal * 3e-3;
}

// The light that comes back along `d`, whose first hit is `first`.
fn path(first: Hit, first_d: vec3<f32>) -> vec3<f32> {
    var hit = first;
    var d = first_d;
    var light = vec3<f32>(0.0);
    var through = vec3<f32>(1.0);
    // Lamps met by a matt bounce were counted by `lamp_light` already.
    var sees_lamps = true;
    for (var bounce = 0u; bounce < BOUNCES; bounce++) {
        if hit.t < 0.0 {
            return light + through * sky(d);
        }
        let object = objects[hit.object];
        if hit.object < view.lamps {
            return light + select(vec3<f32>(0.0), through * object.light.rgb, sees_lamps);
        }
        let n = hit.normal;
        let v = -d;
        let nv = max(dot(n, v), 1e-4);
        let f0 = mix(vec3<f32>(0.04), object.base.rgb, object.light.a);
        let mirrored = schlick(f0, nv);
        let matt = object.base.rgb * (1.0 - object.light.a) * (1.0 - mirrored);
        let origin = off(hit);
        light += through * matt * lamp_light(origin, n);

        // On along one of the two ways light leaves the surface, by how much each gives.
        let shiny = luminance(mirrored);
        let chance = max(shiny / max(shiny + luminance(matt), 1e-6), 0.1);
        sees_lamps = random() < chance;
        if sees_lamps {
            let alpha = max(object.base.a * object.base.a, 1e-4);
            // `v` and the new direction around +z.
            let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(n.x) > 0.5);
            let t = normalize(cross(up, n));
            let b = cross(n, t);
            let seen = vec3<f32>(dot(v, t), dot(v, b), nv);
            let m = microfacet(seen, alpha);
            let to = reflect(-seen, m);
            if to.z <= 0.0 {
                return light;
            }
            let a2 = alpha * alpha;
            let shadow_seen = sqrt(a2 + (1.0 - a2) * seen.z * seen.z);
            let shadow_to = sqrt(a2 + (1.0 - a2) * to.z * to.z);
            // The masking of both directions over that of `v`, which the sampling has in it.
            let open = to.z * (seen.z + shadow_seen) / (to.z * shadow_seen + seen.z * shadow_to);
            through *= schlick(f0, dot(seen, m)) * open / chance;
            d = t * to.x + b * to.y + n * to.z;
        } else {
            let r2 = random();
            let phi = 2.0 * PI * random();
            d = around(n, vec3<f32>(sqrt(r2) * cos(phi), sqrt(r2) * sin(phi), sqrt(1.0 - r2)));
            through *= matt / (1.0 - chance);
        }
        hit = trace(origin, d);
    }
    return light;
}

// From `at` in the picture to where the place `before` was in the last one, in pixels.
fn motion(before: vec3<f32>, at: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let was = view.previous_view_proj * vec4<f32>(before, 1.0);
    return vec4<f32>((was.xy / was.w * vec2<f32>(0.5, -0.5) + 0.5) * size - at, 0.0, 0.0);
}

// Where the frame before the thing was that `hit`, met along `d`, mirrors.
fn mirrored_before(hit: Hit, d: vec3<f32>) -> vec3<f32> {
    let other = trace(off(hit), reflect(d, hit.normal));
    let apart = select(other.t, FAR, other.t < 0.0);
    // A flat mirror shows it as far behind itself as it is in front; a ball closer, and smaller.
    let radius = objects[hit.object].sphere.w;
    let shrink = select(1.0, 1.0 / (1.0 + 2.0 * apart / max(radius, 1e-6)), radius > 0.0);
    var moved = vec3<f32>(0.0);
    if other.t >= 0.0 {
        moved = other.world - (objects[other.object].previous * vec4<f32>(other.local, 1.0)).xyz;
    }
    return hit.world + (d * apart - reflect(moved, hit.normal)) * shrink;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(out_color);
    if any(id.xy >= size) {
        return;
    }
    rng = hash(vec3<u32>(id.xy, view.frame));

    // Where in the picture without jitter this pixel looks.
    let at = vec2<f32>(id.xy) + 0.5 - view.jitter;
    let ndc = (at / vec2<f32>(size) * 2.0 - 1.0) * vec2<f32>(1.0, -1.0);
    let there = view.inv_view_proj * vec4<f32>(ndc, 0.5, 1.0);
    let d = normalize(there.xyz / there.w - view.eye.xyz);
    let hit = trace(view.eye.xyz, d);

    // The guides' values for the sky, as the DLSS-RR guide suggests them.
    var diffuse = vec3<f32>(0.5);
    var specular = vec3<f32>(0.0);
    var normal = vec4<f32>(0.0);
    var before = hit.world;
    var specular_before = hit.world;
    if hit.t >= 0.0 {
        let object = objects[hit.object];
        before = (object.previous * vec4<f32>(hit.local, 1.0)).xyz;
        specular_before = before;
        normal = vec4<f32>(hit.normal, object.base.a);
        if hit.object >= view.lamps {
            let f0 = mix(vec3<f32>(0.04), object.base.rgb, object.light.a);
            diffuse = object.base.rgb * (1.0 - object.light.a);
            specular = average_specular(f0, object.base.a * object.base.a, dot(hit.normal, -d));
            specular_before = mirrored_before(hit, d);
        }
    }
    textureStore(out_color, id.xy, vec4<f32>(min(path(hit, d), vec3<f32>(100.0)), 1.0));
    textureStore(out_diffuse, id.xy, vec4<f32>(diffuse, 1.0));
    textureStore(out_specular, id.xy, vec4<f32>(specular, 1.0));
    textureStore(out_normal, id.xy, normal);
    textureStore(out_motion, id.xy, motion(before, at, vec2<f32>(size)));
    // The distance along the view direction, which a perspective keeps in w.
    textureStore(out_depth, id.xy, vec4<f32>((view.view_proj * vec4<f32>(hit.world, 1.0)).w));
    textureStore(out_specular_motion, id.xy, motion(specular_before, at, vec2<f32>(size)));
}
