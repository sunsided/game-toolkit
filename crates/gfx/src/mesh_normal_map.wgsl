// The normal map of a material with one (`MaterialDesc::with_normal_map`): the texture paired
// with the draw's own (`Graphics::set_normal_map`), or a flat one where there is none. It is a
// texture of values (`Graphics::load_texture_linear`), sampled as stored.
@group(3) @binding(0) var mesh_normal_map: texture_2d<f32>;
@group(3) @binding(1) var mesh_normal_sampler: sampler;

// The world normal of the fragment with the normal map applied, for `scene_light` and
// `scene_lit`. The map is in tangent space with green pointing up the image (as glTF and
// Blender write them): its axes are found from how the position and `in.uv` change over the
// screen, so the mesh needs UVs and no tangents. Call it outside of branches.
fn mesh_mapped_normal(in: VsOut) -> vec3<f32> {
    let stored = textureSample(mesh_normal_map, mesh_normal_sampler, in.uv).rgb;
    let tilt = stored * 2.0 - vec3<f32>(1.0);

    let n = normalize(in.normal);
    let dx = dpdx(in.world);
    let across = cross(dpdy(in.world), n);
    let along = cross(n, dx);
    let du = dpdx(in.uv);
    let dv = dpdy(in.uv);
    // Where the position grows with u and with v, but for a scale they share and its sign:
    // that is the side the surface is seen from.
    let side = sign(dot(dx, across));
    let tangent = (across * du.x + along * dv.x) * side;
    let bitangent = (across * du.y + along * dv.y) * side;
    // One scale for both keeps their proportion; without UVs both are zero and `n` stays.
    let scale = inverseSqrt(max(max(dot(tangent, tangent), dot(bitangent, bitangent)), 1e-30));
    // `v` runs down the image and green up.
    return normalize((tangent * tilt.x - bitangent * tilt.y) * scale + n * tilt.z);
}
