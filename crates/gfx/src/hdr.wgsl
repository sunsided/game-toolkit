// Bloom and tonemapping of the HDR scene target. Appended to blit.wgsl, which provides the
// fullscreen triangle (`vs_main`, `VsOut`) and the source texture and sampler (`tex`, `samp`).

struct HdrParams {
    exposure: f32,
    threshold: f32,
    knee: f32,
    strength: f32,
    // 0 ACES, 1 AgX.
    curve: u32,
    // To 32 bytes: WebGL2 binds uniforms only in multiples of 16. Scalars, as a vec3 would
    // be aligned to 16 and make it 48.
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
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

// AgX's sigmoid in log space: Benjamin Wrensch's 6th-order polynomial fit of the contrast curve.
fn agx_contrast(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2
        + 0.1191 * x - 0.00232;
}

// Troy Sobotka's AgX: into the AgX working space (a slight inset that lets bright colours drift
// to white), a log2 encoding over 16.5 stops, the sigmoid, back out, and from the display's
// 2.2 gamma to the linear light the sRGB target encodes.
fn agx(c: vec3<f32>) -> vec3<f32> {
    let inset = mat3x3<f32>(
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let outset = mat3x3<f32>(
        vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    let ev = clamp(log2(max(inset * c, vec3<f32>(1e-10))), vec3<f32>(min_ev), vec3<f32>(max_ev));
    let display = outset * agx_contrast((ev - min_ev) / (max_ev - min_ev));
    return pow(clamp(display, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
}

// Scene plus bloom, exposed and tonemapped; the sRGB target encodes the linear result.
@fragment
fn fs_tonemap(in: VsOut) -> @location(0) vec4<f32> {
    var c = textureSample(tex, samp, in.uv).rgb;
    if hdr.strength > 0.0 {
        c += textureSample(bloom_tex, samp, in.uv).rgb * hdr.strength;
    }
    let exposed = c * hdr.exposure;
    if hdr.curve == 1u {
        return vec4<f32>(agx(exposed), 1.0);
    }
    return vec4<f32>(aces(exposed), 1.0);
}
