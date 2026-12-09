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
    // Rotate the normal by the model's upper-left 3x3 (assumes uniform scale).
    out.normal = mat3x3<f32>(in.model_0.xyz, in.model_1.xyz, in.model_2.xyz) * in.normal;
    let tint = in.inst_color * in.color;
    out.color = vec4<f32>(srgb_to_linear(tint.rgb), tint.a);
    out.world = world.xyz;
    out.uv = in.uv;
    out.data = in.data;
    out.params = in.params;
    return out;
}
