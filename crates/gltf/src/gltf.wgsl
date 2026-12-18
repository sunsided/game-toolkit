// The material of a glTF model, after the toolkit's material, texture and normal map WGSL.
// `in.color` is the base colour factor times the vertex colour; `in.params` holds the alpha
// cutoff (0 without one), the roughness and the metallic factor.
@fragment
fn fs_main(in: VsOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    let base = textureSample(mesh_texture, mesh_sampler, in.uv) * in.color;
    let mapped = mesh_mapped_normal(in);
    if base.a < in.params.x {
        discard;
    }
    // A side seen from behind faces the other way.
    let n = select(-mapped, mapped, is_front);
    // Blinn-Phong from the roughness: the exponent of a highlight as wide, and as much
    // brighter as it is smaller. A fully rough surface has none.
    let rough = clamp(in.params.y, 0.05, 1.0);
    let shininess = 2.0 / (rough * rough * rough * rough) - 2.0;
    let lit = scene_lit(in.world, n, shininess);
    let metallic = clamp(in.params.z, 0.0, 1.0);
    let mirrors = mix(vec3<f32>(0.04), base.rgb, metallic) * (shininess + 8.0) / 25.0;
    // A metal would mirror its surroundings, which are not there to mirror: it keeps a third
    // of its diffuse light in their place, where it would be black.
    let color = base.rgb * mix(1.0, 0.35, metallic) * lit.diffuse + mirrors * lit.specular;
    return vec4<f32>(scene_fog(in.world, color), base.a);
}
