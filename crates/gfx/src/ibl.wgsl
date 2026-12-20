// The passes that turn an environment into image-based lighting (`ibl.rs`), after `scene.wgsl`
// (for `scene_sky_gradient`; none of its bindings). Each draws one face of one level of a cube
// map with a triangle over the whole target.

struct IblPass {
    // Size of the level drawn, in texels.
    size: vec2<f32>,
    // The cube face, in the order of a cube's layers: +x, -x, +y, -y, +z, -z.
    face: u32,
    // Perceptual roughness the level is filtered for.
    roughness: f32,
    // The sky's colours straight up, at eye level and below the horizon (`fs_sky`).
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    ground: vec4<f32>,
};

@group(0) @binding(0) var<uniform> ibl: IblPass;
// The base cube (`fs_down`, `fs_prefilter`, `fs_irradiance`).
@group(0) @binding(1) var ibl_cube: texture_cube<f32>;
// An equirectangular image (`fs_equirect`).
@group(0) @binding(2) var ibl_image: texture_2d<f32>;
// Linear, for the cube: clamped, as GL wraps a cube's lookups at the edges of a face as its
// sampler says.
@group(0) @binding(3) var ibl_sampler: sampler;
// Linear, for the image: repeating around (u), clamped at the poles (v).
@group(0) @binding(4) var ibl_image_sampler: sampler;

// Texels along an edge of the base cube's first level, for the solid angle of a texel.
const IBL_BASE: f32 = 256.0;
const PI: f32 = 3.14159265;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

// The direction through the texel at `frag` of the face drawn, as cube maps look them up.
fn ibl_direction(frag: vec2<f32>) -> vec3<f32> {
    let p = frag / ibl.size * 2.0 - 1.0;
    switch ibl.face {
        case 0u: { return normalize(vec3<f32>(1.0, -p.y, -p.x)); }
        case 1u: { return normalize(vec3<f32>(-1.0, -p.y, p.x)); }
        case 2u: { return normalize(vec3<f32>(p.x, 1.0, p.y)); }
        case 3u: { return normalize(vec3<f32>(p.x, -1.0, -p.y)); }
        case 4u: { return normalize(vec3<f32>(p.x, -p.y, 1.0)); }
        default: { return normalize(vec3<f32>(-p.x, -p.y, -1.0)); }
    }
}

// The first level from an equirectangular image: its middle looks along -z and its right
// quarter along +x; its top row is straight up, its bottom row straight down.
@fragment
fn fs_equirect(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let d = ibl_direction(frag.xy);
    let uv = vec2<f32>(0.5 + atan2(d.x, -d.z) / (2.0 * PI), acos(clamp(d.y, -1.0, 1.0)) / PI);
    return vec4<f32>(textureSampleLevel(ibl_image, ibl_image_sampler, uv, 0.0).rgb, 1.0);
}

// The first level from the scene's sky, without the sun's disc: the directional light gives
// the sun already.
@fragment
fn fs_sky(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let d = ibl_direction(frag.xy);
    return vec4<f32>(scene_sky_gradient(d, ibl.zenith.rgb, ibl.horizon.rgb, ibl.ground.rgb), 1.0);
}

// A level from the one before it (bound as `ibl_cube`): its four texels around the direction.
@fragment
fn fs_down(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(textureSampleLevel(ibl_cube, ibl_sampler, ibl_direction(frag.xy), 0.0).rgb, 1.0);
}

// The `i`th of `n` points of the Hammersley set. Reverses the bits by hand: WebGL2 has no
// `reverseBits`.
fn ibl_hammersley(i: u32, n: u32) -> vec2<f32> {
    var b = (i << 16u) | (i >> 16u);
    b = ((b & 0x55555555u) << 1u) | ((b & 0xAAAAAAAAu) >> 1u);
    b = ((b & 0x33333333u) << 2u) | ((b & 0xCCCCCCCCu) >> 2u);
    b = ((b & 0x0F0F0F0Fu) << 4u) | ((b & 0xF0F0F0F0u) >> 4u);
    b = ((b & 0x00FF00FFu) << 8u) | ((b & 0xFF00FF00u) >> 8u);
    return vec2<f32>(f32(i) / f32(n), f32(b) * 2.3283064e-10);
}

// A frame around the unit vector `n`: tangent and bitangent.
fn ibl_frame(n: vec3<f32>) -> mat3x3<f32> {
    let up = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(n.z) < 0.999);
    let t = normalize(cross(up, n));
    return mat3x3<f32>(t, cross(n, t), n);
}

// The base cube's level for a sample that stands for `share` (in steradians) of the sphere,
// never finer than a texel of the level drawn.
fn ibl_level(share: f32) -> f32 {
    let texel = 4.0 * PI / (6.0 * IBL_BASE * IBL_BASE);
    // One level up from where a texel matches, against the noise of few samples.
    return max(0.5 * log2(share / texel) + 1.0, log2(IBL_BASE / ibl.size.x));
}

// A level of the specular cube: the base cube mirrored by GGX microfacets of `ibl.roughness`,
// seen head-on (the split-sum approximation). Samples are importance sampled, each reading
// the base cube at the level that covers its share of the sphere (filtered importance sampling).
@fragment
fn fs_prefilter(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let n = ibl_direction(frag.xy);
    if ibl.roughness <= 0.0 {
        return vec4<f32>(textureSampleLevel(ibl_cube, ibl_sampler, n, log2(IBL_BASE / ibl.size.x)).rgb, 1.0);
    }
    let a = ibl.roughness * ibl.roughness;
    let a2 = a * a;
    let frame = ibl_frame(n);
    let count = 96u;
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < count; i++) {
        let xi = ibl_hammersley(i, count);
        let cos_t = sqrt((1.0 - xi.y) / (1.0 + (a2 - 1.0) * xi.y));
        let sin_t = sqrt(1.0 - cos_t * cos_t);
        let phi = 2.0 * PI * xi.x;
        let h = frame * vec3<f32>(sin_t * cos(phi), sin_t * sin(phi), cos_t);
        let l = 2.0 * dot(n, h) * h - n;
        let nl = dot(n, l);
        if nl > 0.0 {
            let d = cos_t * cos_t * (a2 - 1.0) + 1.0;
            // The pdf of `l`: D * n.h / (4 v.h), with v = n.
            let pdf = a2 / (PI * d * d) * 0.25;
            let level = ibl_level(1.0 / (f32(count) * pdf));
            sum += textureSampleLevel(ibl_cube, ibl_sampler, l, level).rgb * nl;
            weight += nl;
        }
    }
    return vec4<f32>(sum / max(weight, 1e-4), 1.0);
}

// The irradiance cube: the cosine-weighted mean of the light arriving from the hemisphere
// around each direction, what Lambert's diffuse light is in the toolkit's units.
@fragment
fn fs_irradiance(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let frame = ibl_frame(ibl_direction(frag.xy));
    let count = 256u;
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < count; i++) {
        let xi = ibl_hammersley(i, count);
        let r = sqrt(xi.y);
        let phi = 2.0 * PI * xi.x;
        let cos_t = sqrt(1.0 - xi.y);
        let l = frame * vec3<f32>(r * cos(phi), r * sin(phi), cos_t);
        // The pdf of cosine-weighted samples is cos / pi.
        let level = ibl_level(PI / (f32(count) * max(cos_t, 0.05)));
        sum += textureSampleLevel(ibl_cube, ibl_sampler, l, level).rgb;
    }
    return vec4<f32>(sum / f32(count), 1.0);
}
