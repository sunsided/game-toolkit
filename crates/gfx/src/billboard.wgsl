// The material of `Painter::billboard`: the texture times the tint, unlit, behind the fog.
@vertex
fn vs_main(in: MeshVertexIn) -> VsOut {
    return mesh_billboard(in);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let color = textureSample(mesh_texture, mesh_sampler, in.uv) * in.color;
    return vec4<f32>(scene_fog(in.world, color.rgb), color.a);
}
