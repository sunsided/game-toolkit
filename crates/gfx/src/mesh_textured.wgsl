// Textured, depth-tested 3D pass. One quad (or baked mesh) instanced with a per-instance
// atlas sub-rect: the final UV is mix(uv_min, uv_max, vertex.uv), so a unit quad with 0..1
// UVs samples the sub-rect, while a mesh that bakes absolute atlas UVs into its vertices uses
// an identity (0,0)-(1,1) rect. Cutout alpha via discard keeps the depth buffer correct.

struct Camera {
    view_proj: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;

@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    // Per-instance model matrix (4 columns), atlas sub-rect, and tint.
    @location(2) m0: vec4<f32>,
    @location(3) m1: vec4<f32>,
    @location(4) m2: vec4<f32>,
    @location(5) m3: vec4<f32>,
    @location(6) uv_min: vec2<f32>,
    @location(7) uv_max: vec2<f32>,
    @location(8) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let model = mat4x4<f32>(in.m0, in.m1, in.m2, in.m3);
    var out: VsOut;
    out.clip = camera.view_proj * model * vec4<f32>(in.pos, 1.0);
    out.uv = mix(in.uv_min, in.uv_max, in.uv);
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(tex, samp, in.uv) * in.color;
    // Cutout: drop near-transparent texels so billboards keep a correct depth silhouette.
    if (c.a < 0.45) {
        discard;
    }
    return c;
}
