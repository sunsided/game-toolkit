// The built-in mesh material: tinted, lit by the scene lights, fogged.
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let lit = in.color.rgb * scene_light(in.world, n);
    return vec4<f32>(scene_fog(in.world, lit), in.color.a);
}
