// The sky behind the 3D scene (`Lights::sky`): one triangle over the whole target, coloured by
// `scene_sky` along each pixel's ray. `SKY_NEAR` is the depth of the near plane.
struct SkyOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) at: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> SkyOut {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return SkyOut(vec4<f32>(p, 0.0, 1.0), p);
}

@fragment
fn fs_main(in: SkyOut) -> @location(0) vec4<f32> {
    // Two places on the ray through the pixel, the nearer one first.
    let a = scene.sky_inverse * vec4<f32>(in.at, SKY_NEAR, 1.0);
    let b = scene.sky_inverse * vec4<f32>(in.at, 0.5, 1.0);
    return vec4<f32>(scene_sky(normalize(b.xyz / b.w - a.xyz / a.w)), 1.0);
}
