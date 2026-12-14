// What the toolkit's mesh vertex stage hands the fragment stage. Linear colour.
struct VsOut {
    @builtin(position) clip: vec4<f32>,
    // World-space normal, not normalized.
    @location(0) normal: vec3<f32>,
    // Vertex tint times instance tint, linear rgb.
    @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>,
    @location(3) uv: vec2<f32>,
    // The vertex's free values.
    @location(4) data: vec4<f32>,
    // The instance's free values.
    @location(5) params: vec4<f32>,
};

// The toolkit's vertex stage: places the vertex with its instance and the camera. A material
// with its own `vs_main` can move `in.pos` first (wind, waves) and then call this.
fn mesh_vertex(in: MeshVertexIn) -> VsOut {
    let model = mesh_model(in);
    let world = model * vec4<f32>(in.pos, 1.0);

    var out: VsOut;
    out.clip = camera.view_proj * world;
    // Transform the normal by the cofactor of the model's upper-left 3x3: the inverse
    // transpose up to scale, so it stays perpendicular under non-uniform scale. The
    // determinant's sign flips it back outward under mirroring.
    let m0 = in.model_0.xyz;
    let m1 = in.model_1.xyz;
    let m2 = in.model_2.xyz;
    let cofactor = mat3x3<f32>(cross(m1, m2), cross(m2, m0), cross(m0, m1));
    out.normal = cofactor * in.normal * sign(dot(cross(m0, m1), m2));
    let tint = in.inst_color * in.color;
    out.color = vec4<f32>(srgb_to_linear(tint.rgb), tint.a);
    out.world = world.xyz;
    out.uv = in.uv;
    out.data = in.data;
    out.params = in.params;
    return out;
}

// The width of a texel in world units while the vertex stage draws a shadow area of the
// directional light, and 0 while it draws anything else. For a `vs_main` that places what casts
// shadows differently.
fn mesh_shadow_texel() -> f32 {
    for (var i = 0; i < i32(scene.dir_shadow_params.x); i++) {
        let view = scene_dir_shadow_view(i);
        // Areas of the same size differ only in where they are.
        if all(camera.view_proj[0] == view[0]) && all(camera.view_proj[3] == view[3]) {
            return scene_dir_shadow_offset(i) / 1.5;
        }
    }
    return 0.0;
}
