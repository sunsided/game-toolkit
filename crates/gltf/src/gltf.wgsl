// The material of a glTF model, after the toolkit's material, texture, normal map and surface
// map WGSL. `in.color` is the base colour factor times the vertex colour; `in.params` holds the
// alpha cutoff (0 without one), the roughness and metallic factors and the occlusion strength.
@fragment
fn fs_main(in: VsOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    let base = textureSample(mesh_texture, mesh_sampler, in.uv) * in.color;
    let mapped = mesh_mapped_normal(in);
    let surface = mesh_surface(in);
    if base.a < in.params.x {
        discard;
    }
    // A side seen from behind faces the other way.
    let n = select(-mapped, mapped, is_front);
    let occlusion = mix(1.0, surface.x, clamp(in.params.w, 0.0, 1.0));
    let color = scene_pbr(in.world, n, base.rgb, in.params.z * surface.z, in.params.y * surface.y, occlusion);
    return vec4<f32>(scene_fog(in.world, color), base.a);
}
