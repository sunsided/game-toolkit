// Bloom and tonemapping of the HDR scene target. Appended to blit.wgsl, which provides the
// fullscreen triangle (`vs_main`, `VsOut`) and the source texture and sampler (`tex`, `samp`).

struct HdrParams {
    exposure: f32,
    threshold: f32,
    knee: f32,
    strength: f32,
};

@group(0) @binding(2) var<uniform> hdr: HdrParams;
@group(0) @binding(3) var bloom_tex: texture_2d<f32>;

// Four bilinear taps one source texel off the pixel's centre, each averaging 2x2 texels: a 4x4
// box of the source, which is twice the destination's size.
fn box4(uv: vec2<f32>) -> vec3<f32> {
    let o = 1.0 / vec2<f32>(textureDimensions(tex));
    var c = textureSample(tex, samp, uv + vec2<f32>(-o.x, -o.y)).rgb;
    c += textureSample(tex, samp, uv + vec2<f32>(o.x, -o.y)).rgb;
    c += textureSample(tex, samp, uv + vec2<f32>(-o.x, o.y)).rgb;
    c += textureSample(tex, samp, uv + vec2<f32>(o.x, o.y)).rgb;
    return c * 0.25;
}

// First downsample: keeps what is brighter than the threshold, fading in over the knee.
@fragment
fn fs_prefilter(in: VsOut) -> @location(0) vec4<f32> {
    let c = box4(in.uv);
    let brightness = max(c.r, max(c.g, c.b));
    let keep = smoothstep(hdr.threshold - hdr.knee, hdr.threshold + hdr.knee, brightness);
    // Clamped so a single hot pixel cannot flood the chain.
    return vec4<f32>(min(c * keep, vec3<f32>(12.0)), 1.0);
}

@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(box4(in.uv), 1.0);
}

// 3x3 tent of the smaller level, blended additively onto the larger one.
@fragment
fn fs_up(in: VsOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(tex));
    var c = textureSample(tex, samp, in.uv).rgb * 4.0;
    c += textureSample(tex, samp, in.uv + vec2<f32>(t.x, 0.0)).rgb * 2.0;
    c += textureSample(tex, samp, in.uv - vec2<f32>(t.x, 0.0)).rgb * 2.0;
    c += textureSample(tex, samp, in.uv + vec2<f32>(0.0, t.y)).rgb * 2.0;
    c += textureSample(tex, samp, in.uv - vec2<f32>(0.0, t.y)).rgb * 2.0;
    c += textureSample(tex, samp, in.uv + t).rgb;
    c += textureSample(tex, samp, in.uv - t).rgb;
    c += textureSample(tex, samp, in.uv + vec2<f32>(t.x, -t.y)).rgb;
    c += textureSample(tex, samp, in.uv + vec2<f32>(-t.x, t.y)).rgb;
    return vec4<f32>(c / 16.0, 1.0);
}

// Narkowicz's fit of the ACES filmic curve.
fn aces(x: vec3<f32>) -> vec3<f32> {
    let a = x * (2.51 * x + 0.03);
    let b = x * (2.43 * x + 0.59) + 0.14;
    return clamp(a / b, vec3<f32>(0.0), vec3<f32>(1.0));
}

// Scene plus bloom, exposed and tonemapped; the sRGB target encodes the linear result.
@fragment
fn fs_tonemap(in: VsOut) -> @location(0) vec4<f32> {
    var c = textureSample(tex, samp, in.uv).rgb;
    if hdr.strength > 0.0 {
        c += textureSample(bloom_tex, samp, in.uv).rgb * hdr.strength;
    }
    return vec4<f32>(aces(c * hdr.exposure), 1.0);
}
