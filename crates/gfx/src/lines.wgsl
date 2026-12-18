// Lines in the 3D scene (`Painter::line_3d`), after `mesh_camera.wgsl`: world positions and
// linear colours, straight through.
struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(@location(0) pos: vec3<f32>, @location(1) color: vec4<f32>) -> LineOut {
    return LineOut(camera.view_proj * vec4<f32>(pos, 1.0), color);
}

@fragment
fn fs_main(in: LineOut) -> @location(0) vec4<f32> {
    return in.color;
}
