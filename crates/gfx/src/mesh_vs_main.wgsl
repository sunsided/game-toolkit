
// The default vertex stage, for materials that don't define `vs_main`.
@vertex
fn vs_main(in: MeshVertexIn) -> VsOut {
    return mesh_vertex(in);
}
