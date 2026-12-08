struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>,
};

@vertex
fn vs_main(in: MeshVertexIn) -> VsOut {
    let model = mesh_model(in);
    let world = model * vec4<f32>(in.pos, 1.0);

    var out: VsOut;
    out.clip = camera.view_proj * world;
    // Rotate the normal by the model's upper-left 3x3 (assumes uniform scale).
    out.normal = mat3x3<f32>(in.model_0.xyz, in.model_1.xyz, in.model_2.xyz) * in.normal;
    let tint = in.inst_color * in.color;
    out.color = vec4<f32>(srgb_to_linear(tint.rgb), tint.a);
    out.world = world.xyz;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let lit = in.color.rgb * scene_light(in.world, n);
    return vec4<f32>(scene_fog(in.world, lit), in.color.a);
}
