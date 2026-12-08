// Toolkit mesh vertex and instance attributes (`MeshVertex::LAYOUT`, `MeshInstance::LAYOUT`).
struct MeshVertexIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    // sRGB vertex tint.
    @location(3) color: vec4<f32>,
    // Free per-vertex values.
    @location(4) data: vec4<f32>,
    // Instance model matrix, column by column.
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
    // sRGB instance tint.
    @location(9) inst_color: vec4<f32>,
    // Free per-instance values.
    @location(10) params: vec4<f32>,
};

// The instance's model-to-world matrix.
fn mesh_model(in: MeshVertexIn) -> mat4x4<f32> {
    return mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
}
