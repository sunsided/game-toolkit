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

// An axis of the view in the world, 0 for right and 1 for up: that row of the camera, without
// what a lens shift adds to it along the view.
fn mesh_view_axis(row: i32) -> vec3<f32> {
    let m = camera.view_proj;
    let axis = vec3<f32>(m[0][row], m[1][row], m[2][row]);
    // Along the view for a perspective camera, nothing for an orthographic one.
    let depth = vec3<f32>(m[0][3], m[1][3], m[2][3]);
    return normalize(axis - depth * (dot(axis, depth) / max(dot(depth, depth), 1e-12)));
}

// `mesh_vertex` for a billboard: the instance stays where it is and as large as it is, but its
// x and y axes lie along the view's right and up, so a flat mesh in the xy plane faces the
// camera from wherever it looks (in a scene view too). For a `vs_main` of your own, as
// `return mesh_billboard(in);`. It turns a vertex by up to the size of the mesh: a material
// with `vertex_reach` has to count that in. In a shadow pass the camera is the light, so one
// that casts shadows faces the light there, and each face of a point light's cube by itself.
fn mesh_billboard(in: MeshVertexIn) -> VsOut {
    let right = mesh_view_axis(0);
    let up = mesh_view_axis(1);
    var facing = in;
    facing.model_0 = vec4<f32>(right * length(in.model_0.xyz), 0.0);
    facing.model_1 = vec4<f32>(up * length(in.model_1.xyz), 0.0);
    facing.model_2 = vec4<f32>(cross(right, up) * length(in.model_2.xyz), 0.0);
    return mesh_vertex(facing);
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
