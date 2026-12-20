// The surface map of a material with one (`MaterialDesc::with_surface_map`): the texture paired
// with the draw's own (`Graphics::set_surface_map`), or white where there is none. Its red
// channel is the ambient occlusion, green the roughness and blue the metallic value, as glTF
// packs them; a texture of values (`Graphics::load_texture_linear`), sampled as stored.
@group(3) @binding(2) var mesh_surface_map: texture_2d<f32>;
@group(3) @binding(3) var mesh_surface_sampler: sampler;

// The surface map at the fragment: x occlusion, y roughness, z metallic. Call it outside of
// branches.
fn mesh_surface(in: VsOut) -> vec3<f32> {
    return textureSample(mesh_surface_map, mesh_surface_sampler, in.uv).rgb;
}
