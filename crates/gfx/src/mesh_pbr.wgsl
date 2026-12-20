// The toolkit's physically based material (`MaterialDesc::pbr`): base colour from the texture
// times the tint, normal from the normal map, and from the instance's params (see
// `MeshInstance::with_pbr`) x metallic, y roughness and z how much the occlusion of the surface
// map darkens the ambient light, each times the surface map's own value, and w how far light
// scatters under the surface (`MeshInstance::with_subsurface`).
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let base = textureSample(mesh_texture, mesh_sampler, in.uv) * in.color;
    let n = mesh_mapped_normal(in);
    let surface = mesh_surface(in);
    let occlusion = mix(1.0, surface.x, clamp(in.params.z, 0.0, 1.0));
    let lit = scene_pbr_subsurface(in.world, n, base.rgb, in.params.x * surface.z, in.params.y * surface.y, occlusion, in.params.w);
    return vec4<f32>(scene_fog(in.world, lit), base.a);
}
