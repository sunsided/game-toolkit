// Decides which of the meshes are drawn: those whose bounding sphere the camera may see.

struct Params {
    view_proj: mat4x4<f32>,
    // x: 1 to cull, 0 to draw everything.
    options: vec4<u32>,
}

// `wgpu::util::DrawIndexedIndirectArgs`.
struct Record {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
// xyz: centre, w: radius.
@group(0) @binding(1) var<storage, read> spheres: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> records: array<Record>;
@group(0) @binding(3) var<storage, read_write> drawn: atomic<u32>;

fn outside(plane: vec4<f32>, sphere: vec4<f32>) -> bool {
    return dot(plane, vec4<f32>(sphere.xyz, 1.0)) < -sphere.w * length(plane.xyz);
}

fn sees(sphere: vec4<f32>) -> bool {
    // Inside the view, clip space x and y are between -w and w, and z is between 0 and w.
    let row = transpose(params.view_proj);
    return !(outside(row[3] + row[0], sphere) || outside(row[3] - row[0], sphere)
        || outside(row[3] + row[1], sphere) || outside(row[3] - row[1], sphere)
        || outside(row[2], sphere) || outside(row[3] - row[2], sphere));
}

@compute @workgroup_size(WORKGROUP_SIZE_X)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= arrayLength(&records) {
        return;
    }
    let is_drawn = params.options.x == 0u || sees(spheres[id.x]);
    records[id.x].instance_count = u32(is_drawn);
    if is_drawn {
        atomicAdd(&drawn, 1u);
    }
}
