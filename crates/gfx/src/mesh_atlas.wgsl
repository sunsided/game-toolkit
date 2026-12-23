// Unlit atlas-billboard material (`MaterialDesc::atlas`): the draw's texture over a
// per-instance atlas sub-rect, times the tint, with cutout alpha and depth-correct cutout
// shadows. The instance's params are the sub-rect (uv_min.x, uv_min.y, uv_max.x, uv_max.y);
// set them with `MeshInstance::with_uv_rect`. A unit quad's 0..1 UVs map across the sub-rect
// (one quad mesh draws any atlas cell); a mesh that bakes absolute atlas UVs passes the
// identity rect (0, 0, 1, 1).
@vertex
fn vs_main(in: MeshVertexIn) -> VsOut {
    var out = mesh_vertex(in);
    out.uv = mix(in.params.xy, in.params.zw, in.uv);
    return out;
}

const ATLAS_CUTOUT: f32 = 0.5;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(mesh_texture, mesh_sampler, in.uv) * in.color;
    if texel.a < ATLAS_CUTOUT {
        discard;
    }
    return vec4<f32>(scene_fog(in.world, texel.rgb), texel.a);
}

// Cut the shadow to the opaque texels, so a billboard casts its silhouette, not its card.
@fragment
fn fs_shadow(in: VsOut) {
    if textureSample(mesh_texture, mesh_sampler, in.uv).a < ATLAS_CUTOUT {
        discard;
    }
}
