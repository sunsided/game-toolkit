// The 3D camera (`Graphics::camera3d_bind_group`), bound at group 0.
struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;
