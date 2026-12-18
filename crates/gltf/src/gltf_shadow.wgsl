
// A cut-out casts the shadow of what is left of it.
@fragment
fn fs_shadow(in: VsOut) {
    if textureSample(mesh_texture, mesh_sampler, in.uv).a * in.color.a < in.params.x {
        discard;
    }
}
