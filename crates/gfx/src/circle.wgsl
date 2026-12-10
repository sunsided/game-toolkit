struct Camera { view_proj: mat4x4<f32> };
@group(0) @binding(0) var<uniform> camera: Camera;

struct VsIn {
    @location(0) v_pos: vec2<f32>,        // unit quad 0..1
    @location(2) i_center: vec2<f32>,
    @location(3) i_radius: f32,
    @location(4) i_thickness: f32,        // 0 = filled disk; >0 = ring (outer = radius)
    @location(5) i_color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,        // world units, relative to the center
    @location(1) radius: f32,
    @location(2) thickness: f32,
    @location(3) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    // The quad is exactly the circle's bounding box: the antialiasing band lies inside the
    // edge (see fs_main), so no expansion is needed. Expanding by one screen pixel would need
    // the viewport size, which the shared camera uniform doesn't carry.
    let r = in.i_radius;
    let local = (in.v_pos - vec2<f32>(0.5)) * vec2<f32>(2.0 * r);
    let world = in.i_center + local;
    var out: VsOut;
    out.clip = camera.view_proj * vec4<f32>(world, 0.0, 1.0);
    out.local = local;
    out.radius = in.i_radius;
    out.thickness = in.i_thickness;
    out.color = vec4<f32>(srgb_to_linear(in.i_color.rgb), in.i_color.a);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let d = length(in.local);
    // One screen pixel in world units, so edges stay ~1px soft at any camera zoom.
    let aa = max(fwidth(d), 1e-6);
    // Fade over the last pixel inside the outer edge, so the band never leaves the quad.
    let outer = clamp((in.radius - d) / aa, 0.0, 1.0);
    var alpha = outer;
    if (in.thickness > 0.0) {
        // ring: keep band between (radius - thickness) .. radius, fading inside it too
        alpha = outer * clamp((d - (in.radius - in.thickness)) / aa, 0.0, 1.0);
    }
    if (alpha <= 0.0) { discard; }
    return vec4<f32>(in.color.rgb, in.color.a * alpha);
}
