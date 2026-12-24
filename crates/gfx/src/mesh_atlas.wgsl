// Unlit atlas-billboard material (`MaterialDesc::atlas`): the draw's texture over a
// per-instance atlas sub-rect, times the tint, with cutout alpha and depth-correct cutout
// shadows. The instance's params are the sub-rect (uv_min.x, uv_min.y, uv_max.x, uv_max.y);
// set them with `MeshInstance::with_uv_rect`. A unit quad's 0..1 UVs map across the sub-rect
// (one quad mesh draws any atlas cell); a mesh that bakes absolute atlas UVs passes the
// identity rect (0, 0, 1, 1), which is also what params left at zero mean.
@vertex
fn vs_main(in: MeshVertexIn) -> VsOut {
    var out = mesh_vertex(in);
    let rect = select(in.params, vec4<f32>(0.0, 0.0, 1.0, 1.0), all(in.params == vec4<f32>()));
    out.uv = mix(rect.xy, rect.zw, in.uv);
    return out;
}

const ATLAS_CUTOUT: f32 = 0.5;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(mesh_texture, mesh_sampler, in.uv) * in.color;
    // With MSAA the alpha is the part of the pixel to cover: the edge, one pixel wide.
    var coverage = 1.0;
    if MATERIAL_MULTISAMPLED {
        let edge = (texel.a - ATLAS_CUTOUT) / max(fwidth(texel.a), 1e-4);
        coverage = clamp(edge + 0.5, 0.0, 1.0);
    } else if texel.a < ATLAS_CUTOUT {
        discard;
    }
    return vec4<f32>(scene_fog(in.world, texel.rgb), coverage);
}

// Cut the shadow to the opaque texels, so a billboard casts its silhouette, not its card.
@fragment
fn fs_shadow(in: VsOut) {
    if textureSample(mesh_texture, mesh_sampler, in.uv).a < ATLAS_CUTOUT {
        discard;
    }
}
