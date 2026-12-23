// Scene lighting and fog (`Graphics::lights`), bound at group 1. Linear colour throughout.
struct ScenePoint {
    // xyz: position; w: range.
    pos_range: vec4<f32>,
    // rgb: colour times intensity.
    color: vec4<f32>,
    // x: shadow cube (0 to 3) or -1 for none; y: near; z: far; w: see `scene_cone`.
    shadow: vec4<f32>,
    // xyz: unit direction a spot light shines in; w: cosine of the angle where its light ends.
    cone: vec4<f32>,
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
    // World to a place in the picture, 0 to 1 from the left and from the bottom, both times w;
    // the depth before the eye; and w.
    cluster_view: mat4x4<f32>,
    // x: depth where the first slice of clusters ends; y: slices per e-fold of depth from there
    // on; z: 1 if there are more point lights than `points` holds, else 0.
    cluster_params: vec4<f32>,
    // Clip space to the world.
    sky_inverse: mat4x4<f32>,
    // rgb: the sky straight up; a: 1 with a sky (`Lights::sky`), else 0.
    sky_zenith: vec4<f32>,
    // rgb: the sky at eye level; a: cosine of the sun's radius, 2 without a sun.
    sky_horizon: vec4<f32>,
    // rgb: the sky below the horizon; a: brightness of the sun's disc.
    sky_ground: vec4<f32>,
    // x: brightness of the environment (`Lights::environment`), 0 without one; y: the
    // `scene_specular` level for roughness 1.
    environment: vec4<f32>,
    // The light probes (`Lights::probes`): xyz the volume's lowest corner, w how bright their
    // light counts.
    probes_min: vec4<f32>,
    // xyz: the size of a probe's cell; w: 1 while the probes are in use, else 0.
    probes_cell: vec4<f32>,
    // xyz: probes along each axis.
    probes_counts: vec4<u32>,
    // World to clip space as the depth of the occlusion (`Lights::occlusion`) was drawn.
    occlusion_view: mat4x4<f32>,
    // xyz: the eye it was drawn from.
    occlusion_eye: vec4<f32>,
    // xyz: the camera's unit forward; w: 1 while the occlusion is in use, else 0.
    occlusion_forward: vec4<f32>,
    // For each directional area, the share of its layer that its map takes, from the corner at
    // uv 0 (`DirectionalShadow::resolution`).
    dir_shadow_scales: vec4<f32>,
};

// Clusters across, up and into the picture.
const SCENE_CLUSTERS: vec3<i32> = vec3<i32>(16, 9, 24);
// Texels in a row of `scene_cluster_lights` and `scene_cluster_lists`.
const SCENE_CLUSTER_ROW: u32 = 1024u;

@group(1) @binding(0) var<uniform> scene: Scene;
@group(1) @binding(1) var scene_dir_shadow: texture_depth_2d_array;
@group(1) @binding(2) var scene_cube_shadow_0: texture_depth_cube;
@group(1) @binding(3) var scene_cube_shadow_1: texture_depth_cube;
@group(1) @binding(4) var scene_shadow_sampler: sampler_comparison;
// The point lights beyond `scene.points`, three texels for each: `pos_range`, `color` (with
// the fade of its cone in a, 0 without one) and `cone`.
@group(1) @binding(5) var scene_cluster_lights: texture_2d<f32>;
// For each cluster the texel where its list begins, which is where that of the one before ends.
// After the last end come the lists: numbers of lights.
@group(1) @binding(6) var scene_cluster_lists: texture_2d<u32>;
@group(1) @binding(7) var scene_cube_shadow_2: texture_depth_cube;
@group(1) @binding(8) var scene_cube_shadow_3: texture_depth_cube;
// The environment's light (`ibl.rs`): arriving on a surface facing each direction, and from each
// direction blurred for a roughness per level.
@group(1) @binding(9) var scene_irradiance: texture_cube<f32>;
@group(1) @binding(10) var scene_specular: texture_cube<f32>;
@group(1) @binding(11) var scene_environment_sampler: sampler;
// The light probes (`probes.rs`): for probe `i`, the column `i % 256` from row `i / 256 * 6`
// holds the light arriving on a surface facing +x, -x, +y, -y, +z and -z; alpha 1 once caught.
// The same rows 96 further down hold, for traced probes, how far the probe sees in each of
// those directions: the mean depth along it and the mean of its square; 0 where unknown.
@group(1) @binding(12) var scene_probes: texture_2d<f32>;
// The occlusion (`occlusion.rs`), per pixel of the scene: ambient occlusion, contact shadow
// and the depth before the eye that they hold for.
@group(1) @binding(13) var scene_occlusion: texture_2d<f32>;

// At the point `world`: how much of the ambient light reaches it (x) and of the directional
// light past contact shadows (y), 1 open to 0 shut in, from the occlusion
// (`Lights::occlusion`). 1 for both without one, and where the camera does not see the point,
// as in scene views and probes of places out of its sight.
fn scene_occlusion_at(world: vec3<f32>) -> vec2<f32> {
    if scene.occlusion_forward.w == 0.0 {
        return vec2<f32>(1.0);
    }
    let c = scene.occlusion_view * vec4<f32>(world, 1.0);
    if c.w <= 0.0 {
        return vec2<f32>(1.0);
    }
    let uv = vec2<f32>(c.x / c.w * 0.5 + 0.5, 0.5 - c.y * 0.5 / c.w);
    if any(uv < vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0)) {
        return vec2<f32>(1.0);
    }
    let size = vec2<i32>(textureDimensions(scene_occlusion));
    // `uv` just under 1 can round up to the size.
    let o = textureLoad(scene_occlusion, min(vec2<i32>(uv * vec2<f32>(size)), size - 1), 0);
    // Only for the surface the pixel shows: not for one behind or before it.
    let depth = dot(world - scene.occlusion_eye.xyz, scene.occlusion_forward.xyz);
    if abs(o.z - depth) > 0.03 * depth + 0.02 {
        return vec2<f32>(1.0);
    }
    return o.xy;
}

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

// Where the clip space position `p` of directional area `i` is in its layer: in the corner its
// map takes, and far enough inside it that the taps around stay on the map.
fn scene_dir_shadow_uv(i: i32, p: vec2<f32>) -> vec2<f32> {
    let scale = scene.dir_shadow_scales[i];
    let t = 1.5 / f32(textureDimensions(scene_dir_shadow).x);
    let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5) * scale;
    return clamp(uv, vec2<f32>(t), vec2<f32>(scale - t));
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
        lit += share * scene_dir_taps(i, scene_dir_shadow_uv(i, p.xy), p.z);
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
    if i < 1.5 {
        return textureSampleCompareLevel(scene_cube_shadow_1, scene_shadow_sampler, d, depth);
    }
    if i < 2.5 {
        return textureSampleCompareLevel(scene_cube_shadow_2, scene_shadow_sampler, d, depth);
    }
    return textureSampleCompareLevel(scene_cube_shadow_3, scene_shadow_sampler, d, depth);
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

// The light of a lamp that arrives at `world`, without shadows and whatever the surface faces:
// xyz is the unit direction to the lamp, w the share of its light.
fn scene_point_reach(pos_range: vec4<f32>, world: vec3<f32>) -> vec4<f32> {
    let d = pos_range.xyz - world;
    let dist = length(d);
    let window = clamp(1.0 - dist / pos_range.w, 0.0, 1.0);
    return vec4<f32>(d / max(dist, 1e-4), window * window / (1.0 + dist * dist));
}

// How much of a spot light shines along `to_lamp` (unit length, from the lit place): 1 inside
// its cone, 0 outside, fading in between over the span of cosines that `fade` is one over.
fn scene_cone(cone: vec4<f32>, fade: f32, to_lamp: vec3<f32>) -> f32 {
    return smoothstep(0.0, 1.0, (dot(cone.xyz, -to_lamp) - cone.w) * fade);
}

// Share of the light of a lamp that arrives at `world` on a surface facing `n`, without shadows
// and without its cone.
fn scene_point_share(pos_range: vec4<f32>, world: vec3<f32>, n: vec3<f32>) -> f32 {
    let reach = scene_point_reach(pos_range, world);
    return max(dot(n, reach.xyz), 0.0) * reach.w;
}

// What the lights give a surface: `diffuse` is what its own colour is multiplied with,
// `specular` the highlights that are added on top (times how much it mirrors).
struct SceneLit {
    diffuse: vec3<f32>,
    specular: vec3<f32>,
};

// How a surface answers light, for the light loops: seen from the unit direction `v` (towards
// the eye), either Blinn-Phong with `shininess` (`roughness` below 0), or physically based
// with the reflectance `f0` head-on and the perceptual `roughness` (0 to 1). A physically
// based surface with `scatter.a` above 0 lets light under its skin (`scene_pbr_subsurface`):
// diffuse light wraps past the terminator, by `scatter.rgb` per channel, and light from behind
// comes through where the surface is lit `scatter.a` world units deep.
struct SceneSurface {
    v: vec3<f32>,
    shininess: f32,
    f0: vec3<f32>,
    roughness: f32,
    scatter: vec4<f32>,
};

// GGX microfacets with Smith's height-correlated visibility and Schlick's Fresnel, for
// `light` from `l` on a surface facing `n`. `diffuse` is the light left for the base colour
// after the surface mirrored its share (times `1 - F`), `specular` the mirrored light. Lambert
// diffuse is `light * n.l` in the toolkit's units, so the specular lobe carries the same pi.
fn scene_shade_pbr(light: vec3<f32>, l: vec3<f32>, n: vec3<f32>, s: SceneSurface) -> SceneLit {
    let nl = max(dot(n, l), 0.0);
    let nv = max(dot(n, s.v), 1e-4);
    let h = normalize(l + s.v);
    let nh = max(dot(n, h), 0.0);
    let a = s.roughness * s.roughness;
    let a2 = a * a;
    let d = nh * nh * (a2 - 1.0) + 1.0;
    // pi * D: the pi of D cancels the one Lambert drops.
    let distribution = a2 / max(d * d, 1e-8);
    let visibility = 0.5 / max(nl * sqrt(nv * nv * (1.0 - a2) + a2) + nv * sqrt(nl * nl * (1.0 - a2) + a2), 1e-5);
    let fresnel = s.f0 + (vec3<f32>(1.0) - s.f0) * pow(1.0 - max(dot(h, s.v), 0.0), 5.0);
    let arriving = light * nl;
    var diffuse = arriving;
    if s.scatter.a > 0.0 {
        // Wrapped diffuse: light scattered under the skin reaches past the terminator, the
        // further the more a channel scatters. The lit side keeps its full light.
        let w = s.scatter.rgb;
        diffuse = light * clamp((vec3<f32>(dot(n, l)) + w) / (1.0 + w), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return SceneLit(diffuse * (vec3<f32>(1.0) - fresnel), arriving * fresnel * distribution * visibility);
}

// The light from `l` that comes through a scattering surface (`SceneSurface::scatter`) facing
// `n` from behind: brightest looking into the light through it, a little from all around.
// `light` is what arrives on the far side, shadowed there.
fn scene_transmitted(light: vec3<f32>, l: vec3<f32>, n: vec3<f32>, s: SceneSurface) -> vec3<f32> {
    let h = normalize(l + n * 0.3);
    let forward = pow(clamp(dot(s.v, -h), 0.0, 1.0), 4.0);
    return light * (forward + 0.2 * max(-dot(n, l), 0.0));
}

// Which way the shadow lookup for light from `l` moves off a surface facing `n`: along the
// normal, except where a scattering surface turns away from the light. There the normal points
// into the surface's own shadow and would take the light that wraps past the terminator; it
// moves towards the light instead.
fn scene_shadow_normal(n: vec3<f32>, l: vec3<f32>, s: SceneSurface) -> vec3<f32> {
    return select(n, l, s.scatter.a > 0.0 && dot(n, l) < 0.0);
}

// `scene_shade` or `scene_shade_pbr`, as `s` asks.
fn scene_shade_surface(light: vec3<f32>, l: vec3<f32>, n: vec3<f32>, s: SceneSurface) -> SceneLit {
    if s.roughness < 0.0 {
        return scene_shade(light, l, n, s.v, s.shininess);
    }
    return scene_shade_pbr(light, l, n, s);
}

// A Blinn-Phong surface for the light loops.
fn scene_phong(v: vec3<f32>, shininess: f32) -> SceneSurface {
    return SceneSurface(v, shininess, vec3<f32>(0.0), -1.0, vec4<f32>(0.0));
}

// What `light` from the unit direction `l` gives a surface facing `n` that is seen from the
// unit direction `v`, both towards the surface's outside. `shininess` is the Blinn-Phong
// exponent of the highlight; 0 is a matt surface, without one.
fn scene_shade(light: vec3<f32>, l: vec3<f32>, n: vec3<f32>, v: vec3<f32>, shininess: f32) -> SceneLit {
    var lit = SceneLit(light * max(dot(n, l), 0.0), vec3<f32>(0.0));
    if shininess > 0.0 {
        lit.specular = light * pow(max(dot(n, normalize(l + v)), 0.0), shininess);
    }
    return lit;
}

// Where texel `i` of a cluster texture is.
fn scene_cluster_texel(i: u32) -> vec2<u32> {
    return vec2<u32>(i % SCENE_CLUSTER_ROW, i / SCENE_CLUSTER_ROW);
}

// What the point lights beyond `scene.points` give a surface at `world` facing `n`, seen from
// `v`. Only those that reach the cluster of `world` are looked at. Places out of view take a
// cluster at the edge of it, which may not have all their lights. Those beside or behind the eye
// have no place in the picture, hence `max`.
fn scene_clustered_lit(world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, shininess: f32) -> SceneLit {
    return scene_clustered_lit_surface(world, n, scene_phong(v, shininess));
}

// `scene_clustered_lit` for any `SceneSurface`.
fn scene_clustered_lit_surface(world: vec3<f32>, n: vec3<f32>, s: SceneSurface) -> SceneLit {
    var lit = SceneLit(vec3<f32>(0.0), vec3<f32>(0.0));
    if scene.cluster_params.z == 0.0 {
        return lit;
    }
    let p = scene.cluster_view * vec4<f32>(world, 1.0);
    let first = scene.cluster_params.x;
    let slice = select(1.0 + floor(log(max(p.z, first) / first) * scene.cluster_params.y), 0.0, p.z < first);
    let share = clamp(p.xy / max(p.w, 1e-6), vec2<f32>(0.0), vec2<f32>(1.0));
    let place = vec3<i32>(vec3<f32>(share * vec2<f32>(SCENE_CLUSTERS.xy), slice));
    let c = min(place, SCENE_CLUSTERS - 1);
    let cluster = u32(c.x + SCENE_CLUSTERS.x * (c.y + SCENE_CLUSTERS.y * c.z));
    let begin = textureLoad(scene_cluster_lists, scene_cluster_texel(cluster), 0).r;
    let end = textureLoad(scene_cluster_lists, scene_cluster_texel(cluster + 1u), 0).r;
    for (var i = begin; i < end; i++) {
        let number = textureLoad(scene_cluster_lists, scene_cluster_texel(i), 0).r;
        let pos_range = textureLoad(scene_cluster_lights, scene_cluster_texel(number * 3u), 0);
        let reach = scene_point_reach(pos_range, world);
        if reach.w > 0.0 && (dot(n, reach.xyz) > 0.0 || s.scatter.a > 0.0) {
            let color = textureLoad(scene_cluster_lights, scene_cluster_texel(number * 3u + 1u), 0);
            var share = reach.w;
            if color.a > 0.0 {
                let cone = textureLoad(scene_cluster_lights, scene_cluster_texel(number * 3u + 2u), 0);
                share *= scene_cone(cone, color.a, reach.xyz);
            }
            let one = scene_shade_surface(color.rgb * share, reach.xyz, n, s);
            lit.diffuse += one.diffuse;
            lit.specular += one.specular;
            if s.scatter.a > 0.0 {
                lit.diffuse += scene_transmitted(color.rgb * share, reach.xyz, n, s);
            }
        }
    }
    return lit;
}

// What all point lights give a surface at `world` facing `n` (unit length), seen from `v`, with
// shadows.
fn scene_points_lit(world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, shininess: f32) -> SceneLit {
    return scene_points_lit_surface(world, n, scene_phong(v, shininess));
}

// `scene_points_lit` for any `SceneSurface`.
fn scene_points_lit_surface(world: vec3<f32>, n: vec3<f32>, s: SceneSurface) -> SceneLit {
    var lit = scene_clustered_lit_surface(world, n, s);
    for (var i = 0u; i < min(scene.counts.x, 8u); i++) {
        let p = scene.points[i];
        let reach = scene_point_reach(p.pos_range, world);
        let share = reach.w * scene_cone(p.cone, p.shadow.w, reach.xyz);
        if share > 0.0 && (dot(n, reach.xyz) > 0.0 || s.scatter.a > 0.0) {
            let light = p.color.rgb * share * scene_point_lit(p, world, scene_shadow_normal(n, reach.xyz, s));
            let one = scene_shade_surface(light, reach.xyz, n, s);
            lit.diffuse += one.diffuse;
            lit.specular += one.specular;
            if s.scatter.a > 0.0 {
                // Shadowed where the light enters: on the far side, `scatter.a` deep.
                let through = scene_point_lit(p, world - n * s.scatter.a, -n);
                lit.diffuse += scene_transmitted(p.color.rgb * share * through, reach.xyz, n, s);
            }
        }
    }
    return lit;
}

// The light of the point lights beyond `scene.points`, diffuse only.
fn scene_clustered_light(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    return scene_clustered_lit(world, n, vec3<f32>(0.0), 0.0).diffuse;
}

// The light of all point lights at `world` on a surface facing `n` (unit length), with shadows,
// diffuse only.
fn scene_points_light(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    return scene_points_lit(world, n, vec3<f32>(0.0), 0.0).diffuse;
}

// What the scene's lights give the point `world` on a surface facing `n` (unit length):
// ambient, the directional light and the point lights, with their shadows, each looked up
// once. `shininess` is the Blinn-Phong exponent of the highlights: around 8 for a dull sheen,
// 64 for plastic, 500 for polished metal or water; 0 leaves them out. Use it as
// `color * lit.diffuse + mirrors * lit.specular`.
fn scene_lit(world: vec3<f32>, n: vec3<f32>, shininess: f32) -> SceneLit {
    let v = normalize(scene.eye_time.xyz - world);
    var lit = scene_direct_lit(world, n, scene_phong(v, shininess));
    lit.diffuse += scene_ambient_at(world, n) * scene_occlusion_at(world).x;
    return lit;
}

// Light arriving from all around on a surface facing `n` (unit length), as diffuse light: the
// environment's (`Lights::environment`), else the ambient light.
fn scene_ambient(n: vec3<f32>) -> vec3<f32> {
    if scene.environment.x > 0.0 {
        let e = textureSampleLevel(scene_irradiance, scene_environment_sampler, n, 0.0).rgb;
        return e * scene.environment.x;
    }
    return scene.ambient.rgb;
}

// What probe `i` caught arriving on a surface facing `n` (unit length): its six directions
// weighted by how much `n` faces each. Alpha is 0 for a probe not caught yet.
fn scene_probe(i: u32, n: vec3<f32>) -> vec4<f32> {
    let at = vec2<i32>(i32(i % 256u), i32(i / 256u * 6u));
    let x = textureLoad(scene_probes, at + vec2<i32>(0, select(1, 0, n.x >= 0.0)), 0);
    let y = textureLoad(scene_probes, at + vec2<i32>(0, select(3, 2, n.y >= 0.0)), 0);
    let z = textureLoad(scene_probes, at + vec2<i32>(0, select(5, 4, n.z >= 0.0)), 0);
    let share = n * n;
    return x * share.x + y * share.y + z * share.z;
}

// How much probe `i` sees of the point `world` on a surface facing `n` (unit length), the
// probe being `to` from it: 1 short of the depth it keeps along each axis, less the farther
// past it. 1 without that depth, as for probes that are not traced.
fn scene_probe_seen(i: u32, to: vec3<f32>, n: vec3<f32>) -> f32 {
    let at = vec2<i32>(i32(i % 256u), i32(i / 256u * 6u) + 96);
    let cell = scene.probes_cell.xyz;
    // A little off the surface, so the probe sees the surface it looked at itself.
    let o = n * 0.2 * min(cell.x, min(cell.y, cell.z)) - to;
    var seen = 1.0;
    for (var a = 0; a < 3; a++) {
        let depth = textureLoad(scene_probes, at + vec2<i32>(0, 2 * a + select(1, 0, o[a] >= 0.0)), 0).xy;
        let past = abs(o[a]) - depth.x;
        if depth.x > 0.0 && past > 0.0 {
            // Chebyshev's bound on the share of the probe's rays that went this far.
            let variance = max(depth.y - depth.x * depth.x, 1e-4);
            seen = min(seen, variance / (variance + past * past));
        }
    }
    return seen;
}

// `scene_ambient` for the point `world`: within the light probes (`Lights::probes`), the light
// they caught bouncing around there, from the eight around it; fading into `scene_ambient`
// over half a cell past the volume's edge, and where they are not caught yet.
fn scene_ambient_at(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let around = scene_ambient(n);
    if scene.probes_cell.w == 0.0 {
        return around;
    }
    let cell = scene.probes_cell.xyz;
    let last = vec3<f32>(scene.probes_counts.xyz) - 1.0;
    let g = (world - scene.probes_min.xyz) / cell - 0.5;
    let base = clamp(floor(g), vec3<f32>(0.0), max(last - 1.0, vec3<f32>(0.0)));
    let f = clamp(g - base, vec3<f32>(0.0), vec3<f32>(1.0));
    var sum = vec3<f32>(0.0);
    var caught = 0.0;
    var all = 0.0;
    for (var c = 0u; c < 8u; c++) {
        let step = vec3<f32>(f32(c & 1u), f32((c >> 1u) & 1u), f32((c >> 2u) & 1u));
        let p = min(base + step, last);
        var w = select(1.0 - f.x, f.x, step.x > 0.0) * select(1.0 - f.y, f.y, step.y > 0.0) * select(1.0 - f.z, f.z, step.z > 0.0);
        // Probes behind the surface see what is on its other side: count them less.
        let to = scene.probes_min.xyz + (p + 0.5) * cell - world;
        let facing = 0.5 * (dot(to, n) * inverseSqrt(max(dot(to, to), 1e-8)) + 1.0);
        w *= facing * facing + 0.05;
        let counts = scene.probes_counts.xyz;
        let i = u32(p.x) + counts.x * (u32(p.y) + counts.y * u32(p.z));
        // Nor do those behind a wall.
        w *= scene_probe_seen(i, to, n);
        let probe = scene_probe(i, n);
        sum += probe.rgb * w * probe.a;
        caught += w * probe.a;
        all += w;
    }
    if caught <= 0.0 {
        return around;
    }
    let outside = max(max(-g - 0.5, g - last - 0.5), vec3<f32>(0.0));
    let inside = clamp(1.0 - 2.0 * max(outside.x, max(outside.y, outside.z)), 0.0, 1.0);
    let probed = sum / caught * scene.probes_min.w;
    return mix(around, probed, inside * caught / all);
}

// Light from the environment arriving from the unit direction `d`, blurred as a surface of
// perceptual `roughness` mirrors it; the ambient light without an environment.
fn scene_reflected(d: vec3<f32>, roughness: f32) -> vec3<f32> {
    if scene.environment.x > 0.0 {
        let level = clamp(roughness, 0.0, 1.0) * scene.environment.y;
        let e = textureSampleLevel(scene_specular, scene_environment_sampler, d, level).rgb;
        return e * scene.environment.x;
    }
    return scene.ambient.rgb;
}

// The directional light and the point lights on a surface `s` at `world` facing `n`, with
// their shadows; no ambient.
fn scene_direct_lit(world: vec3<f32>, n: vec3<f32>, s: SceneSurface) -> SceneLit {
    var lit = scene_points_lit_surface(world, n, s);
    let l = scene.dir_direction.xyz;
    if dot(n, l) > 0.0 || s.scatter.a > 0.0 {
        let shadow = scene_dir_lit(world, scene_shadow_normal(n, l, s)) * scene_occlusion_at(world).y;
        let light = scene.dir_color.rgb * shadow;
        let one = scene_shade_surface(light, l, n, s);
        lit.diffuse += one.diffuse;
        lit.specular += one.specular;
    }
    if s.scatter.a > 0.0 {
        let through = scene_dir_lit(world - n * s.scatter.a, -n);
        lit.diffuse += scene_transmitted(scene.dir_color.rgb * through, l, n, s);
    }
    return lit;
}

// Karis' fit of the split-sum environment BRDF: how much of light arriving from all around a
// surface with reflectance `f0` and `roughness` mirrors towards a viewer at `nv` = n.v.
fn scene_env_brdf(f0: vec3<f32>, roughness: f32, nv: f32) -> vec3<f32> {
    let r = roughness * vec4<f32>(-1.0, -0.0275, -0.572, 0.022) + vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let a004 = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    let ab = vec2<f32>(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

// What the scene's lights give a physically based surface at `world` facing `n` (unit
// length): reflectance `f0` head-on (0.04 for most non-metals, the base colour for metals),
// perceptual `roughness` 0 (mirror) to 1, and `occlusion` (1 open, 0 shut in) for the ambient
// light. It mirrors the environment (`Lights::environment`), or the ambient light without one,
// so metals are not black. Use it as `base * (1 - metallic) * lit.diffuse + lit.specular`, or
// call `scene_pbr`.
fn scene_lit_pbr(world: vec3<f32>, n: vec3<f32>, f0: vec3<f32>, roughness: f32, occlusion: f32) -> SceneLit {
    return scene_lit_pbr_surface(world, n, f0, roughness, occlusion, vec4<f32>(0.0));
}

// `scene_lit_pbr` for a surface that scatters light as `scatter` says (`SceneSurface::scatter`).
fn scene_lit_pbr_surface(world: vec3<f32>, n: vec3<f32>, f0: vec3<f32>, roughness: f32, occlusion: f32, scatter: vec4<f32>) -> SceneLit {
    let v = normalize(scene.eye_time.xyz - world);
    // Below about 0.045 the highlight of a small light falls between the pixels.
    let s = SceneSurface(v, 0.0, f0, clamp(roughness, 0.045, 1.0), scatter);
    var lit = scene_direct_lit(world, n, s);
    let occluded = occlusion * scene_occlusion_at(world).x;
    let mirrored = scene_env_brdf(f0, s.roughness, max(dot(n, v), 1e-4));
    lit.diffuse += scene_ambient_at(world, n) * occluded * (vec3<f32>(1.0) - mirrored);
    lit.specular += scene_reflected(reflect(-v, n), s.roughness) * occluded * mirrored;
    return lit;
}

// The lit colour of a physically based surface (metallic-roughness, as glTF has it) at `world`
// facing `n`, before fog: `base` linear base colour, `metallic` and `roughness` 0 to 1,
// `occlusion` 1 open to 0 shut in.
fn scene_pbr(world: vec3<f32>, n: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32, occlusion: f32) -> vec3<f32> {
    return scene_pbr_subsurface(world, n, base, metallic, roughness, occlusion, 0.0);
}

// `scene_pbr` for a material that light gets under, as skin, wax, marble, jade or leaves:
// `scatter` is how far it travels inside, in world units (0 for none). Diffuse light wraps
// softly past the shadow line, tinted by the base colour, and thin parts glow lit from behind
// where their far side, `scatter` deep, is in the light. Metals do not scatter.
fn scene_pbr_subsurface(world: vec3<f32>, n: vec3<f32>, base: vec3<f32>, metallic: f32, roughness: f32, occlusion: f32, scatter: f32) -> vec3<f32> {
    let m = clamp(metallic, 0.0, 1.0);
    let deep = max(scatter, 0.0) * (1.0 - m);
    // The base colour's own channels wrap furthest: red under skin, green in a leaf.
    let wrap = 0.5 * base / max(max(base.r, max(base.g, base.b)), 1e-4);
    let lit = scene_lit_pbr_surface(world, n, mix(vec3<f32>(0.04), base, m), roughness, occlusion, vec4<f32>(wrap, deep));
    return base * (1.0 - m) * lit.diffuse + lit.specular;
}

// Light arriving at the point `world` on a surface facing `n` (unit length), diffuse only:
// ambient, the directional light and the point lights, with their shadows.
fn scene_light(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    return scene_lit(world, n, 0.0).diffuse;
}

// The colour of the sky (`Lights::sky`) in the unit direction `d`, with the disc of the sun
// where the directional light comes from; black without a sky.
fn scene_sky(d: vec3<f32>) -> vec3<f32> {
    var sky = scene_sky_gradient(d, scene.sky_zenith.rgb, scene.sky_horizon.rgb, scene.sky_ground.rgb);
    let edge = scene.sky_horizon.a;
    if edge < 1.0 {
        let disc = smoothstep(edge, mix(edge, 1.0, 0.3), dot(d, scene.dir_direction.xyz));
        sky += scene.dir_color.rgb * scene.sky_ground.a * disc;
    }
    return sky;
}

// A sky's gradient in the unit direction `d`, without the sun: `zenith` straight up, `horizon`
// at eye level, `ground` below.
fn scene_sky_gradient(d: vec3<f32>, zenith: vec3<f32>, horizon: vec3<f32>, ground: vec3<f32>) -> vec3<f32> {
    let above = mix(horizon, zenith, sqrt(max(d.y, 0.0)));
    return mix(above, ground, smoothstep(0.0, 0.15, -d.y));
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
