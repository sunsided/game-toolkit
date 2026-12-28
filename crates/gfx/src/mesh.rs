//! Instanced static-mesh rendering: a registry of uploaded meshes plus a depth-tested
//! pipeline. Meshes draw before the 2D layers so the 2D painter (HUD, text) sits on top.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::transform::Mat4;

/// Handle to a mesh uploaded via [`crate::Graphics::create_mesh`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshId(pub u32);

/// WGSL for pipelines that draw toolkit meshes with their own shaders: the `MeshVertexIn`
/// struct with the vertex and instance attributes at the locations [`MeshVertex::LAYOUT`] and
/// [`MeshInstance::LAYOUT`] use, and `mesh_model(in)` for the instance's model matrix. Prepend
/// it to your shader source.
pub const MESH_WGSL: &str = include_str!("mesh_prelude.wgsl");

/// One mesh vertex, in model space. [`MeshVertex::new`] fills in the optional fields: `uv`
/// zero, `color` white and `data` zero.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
#[non_exhaustive]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    /// Texture or pattern coordinates, for your own shaders.
    pub uv: [f32; 2],
    /// sRGB tint, multiplied with the instance's colour. White leaves it unchanged.
    pub color: [f32; 4],
    /// Free per-vertex values for your own shaders, e.g. a material id or how far wind bends
    /// the vertex. The built-in shader ignores them.
    pub data: [f32; 4],
}

impl MeshVertex {
    /// Vertex buffer layout: `pos`, `normal`, `uv`, `color` and `data` at shader locations
    /// 0 to 4. See [`MESH_WGSL`].
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<MeshVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x2,
            3 => Float32x4,
            4 => Float32x4,
        ],
    };

    pub fn new(pos: [f32; 3], normal: [f32; 3]) -> Self {
        Self {
            pos,
            normal,
            uv: [0.0; 2],
            color: [1.0; 4],
            data: [0.0; 4],
        }
    }

    pub fn with_uv(mut self, uv: [f32; 2]) -> Self {
        self.uv = uv;
        self
    }

    pub fn with_color(mut self, color: [f32; 4]) -> Self {
        self.color = color;
        self
    }

    pub fn with_data(mut self, data: [f32; 4]) -> Self {
        self.data = data;
        self
    }
}

/// A [`MeshInstance`] as the toolkit's instance buffers hold it: without `previous`, which only
/// the motion vectors read, from a buffer of its own ([`PREVIOUS_LAYOUT`]). The batcher copies
/// each instance once for every view that draws it (each shadow area and cube face, the
/// camera's), so every byte left out counts many times over.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
pub(crate) struct DrawnInstance {
    pub model: Mat4,
    pub color: [f32; 4],
    pub params: [f32; 4],
}

impl DrawnInstance {
    /// The model matrix's columns at shader locations 5 to 8, `color` at 9 and `params` at 10,
    /// as in [`MeshInstance::LAYOUT`].
    pub(crate) const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<DrawnInstance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Float32x4,
            9 => Float32x4,
            10 => Float32x4,
        ],
    };
}

/// The columns of [`MeshInstance::previous`] at shader locations 11 to 14, from a buffer of
/// those alone, beside one of [`DrawnInstance`]s.
pub(crate) const PREVIOUS_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<Mat4>() as u64,
    step_mode: wgpu::VertexStepMode::Instance,
    attributes: &wgpu::vertex_attr_array![
        11 => Float32x4,
        12 => Float32x4,
        13 => Float32x4,
        14 => Float32x4,
    ],
};

/// One instance of a mesh: a column-major model matrix, a tint colour and free parameters.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, PartialEq)]
#[non_exhaustive]
pub struct MeshInstance {
    pub model: Mat4,
    /// sRGB tint.
    pub color: [f32; 4],
    /// Free per-instance values for your own shaders, e.g. a random phase or an opacity. The
    /// built-in shader ignores them.
    pub params: [f32; 4],
    /// Where `model` was the frame before, for the motion vectors of scene effects that ask
    /// for them ([`PostEffect::uses_motion`](crate::PostEffect::uses_motion)); set it with
    /// [`Self::with_previous`]. All zeros, as [`Self::new`] leaves it, means the instance did
    /// not move.
    pub previous: Mat4,
}

impl MeshInstance {
    /// Instance buffer layout: the model matrix's columns at shader locations 5 to 8, `color`
    /// at 9, `params` at 10 and the columns of `previous` at 11 to 14. See [`MESH_WGSL`],
    /// which leaves `previous` out.
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<MeshInstance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![
            5 => Float32x4,
            6 => Float32x4,
            7 => Float32x4,
            8 => Float32x4,
            9 => Float32x4,
            10 => Float32x4,
            11 => Float32x4,
            12 => Float32x4,
            13 => Float32x4,
            14 => Float32x4,
        ],
    };

    pub fn new(model: Mat4, color: [f32; 4]) -> Self {
        Self {
            model,
            color,
            params: [0.0; 4],
            previous: [[0.0; 4]; 4],
        }
    }

    /// What the materials read of it, without `previous`.
    pub(crate) fn drawn(&self) -> DrawnInstance {
        DrawnInstance {
            model: self.model,
            color: self.color,
            params: self.params,
        }
    }

    /// The model matrix of the frame before, for moving instances; see [`Self::previous`].
    pub fn with_previous(mut self, previous: Mat4) -> Self {
        self.previous = previous;
        self
    }

    pub fn with_params(mut self, params: [f32; 4]) -> Self {
        self.params = params;
        self
    }

    /// The atlas sub-rect an [`MaterialDesc::atlas`](crate::MaterialDesc::atlas) material
    /// samples this instance over, as its [`Self::params`]: `min` and `max` are UV corners,
    /// 0 to 1. The default (params left at zero) is the whole texture,
    /// `([0.0, 0.0], [1.0, 1.0])`.
    pub fn with_uv_rect(self, min: [f32; 2], max: [f32; 2]) -> Self {
        self.with_params([min[0], min[1], max[0], max[1]])
    }

    /// The factors of [`MaterialDesc::pbr`](crate::MaterialDesc::pbr): `metallic` 0
    /// (plastic, wood, stone) to 1 (metal), `roughness` 0 (mirror) to 1 (chalk), each times its
    /// surface map's value; the surface map's occlusion darkens the ambient light fully. Sets
    /// the first three of [`Self::params`] and keeps the last, [`Self::with_subsurface`].
    pub fn with_pbr(self, metallic: f32, roughness: f32) -> Self {
        let scatter = self.params[3];
        self.with_params([metallic, roughness, 1.0, scatter])
    }

    /// Lets light under the surface of [`MaterialDesc::pbr`](crate::MaterialDesc::pbr), as
    /// into skin, wax, marble, jade or leaves: `distance` is how far it travels inside, in
    /// world units; 0 turns it off. Light wraps softly past the shadow line, tinted by the base
    /// colour, and parts thinner than `distance` glow when lit from behind, unless something
    /// else shadows their far side. Only lights that cast shadows can tell thin from thick:
    /// the others come through whatever the depth. Metals do not scatter. Sets the last of
    /// [`Self::params`].
    pub fn with_subsurface(mut self, distance: f32) -> Self {
        self.params[3] = distance;
        self
    }
}

/// An index type [`crate::Graphics::create_mesh`] accepts: `u16`, or `u32` for meshes with more
/// than 65,536 vertices.
pub trait MeshIndex: Pod + sealed::Sealed {
    /// The matching index buffer format.
    const FORMAT: wgpu::IndexFormat;
}

impl MeshIndex for u16 {
    const FORMAT: wgpu::IndexFormat = wgpu::IndexFormat::Uint16;
}

impl MeshIndex for u32 {
    const FORMAT: wgpu::IndexFormat = wgpu::IndexFormat::Uint32;
}

mod sealed {
    /// Keeps [`super::MeshIndex`] to the index types wgpu has.
    pub trait Sealed {}
    impl Sealed for u16 {}
    impl Sealed for u32 {}
}

/// The GPU buffers of a mesh, for drawing it with your own pipeline: bind `vertices` at slot 0
/// (laid out as [`MeshVertex::LAYOUT`]), your instances at slot 1 ([`MeshInstance::LAYOUT`]),
/// and draw `0..index_count` from `indices` in `index_format`.
#[derive(Copy, Clone, Debug)]
#[non_exhaustive]
pub struct MeshBuffers<'a> {
    pub vertices: &'a wgpu::Buffer,
    pub indices: &'a wgpu::Buffer,
    pub index_format: wgpu::IndexFormat,
    pub index_count: u32,
}

/// Where a mesh is in a mesh arena
/// ([`Graphics::add_to_mesh_arena`](crate::Graphics::add_to_mesh_arena)): what an indirect draw
/// record needs to draw it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct MeshSlice {
    pub first_index: u32,
    pub index_count: u32,
    pub base_vertex: i32,
    vertex_count: u32,
    /// Never reused, so a stale slice is told from the one that took its place.
    id: u32,
}

impl MeshSlice {
    /// The record that draws this mesh once, as instance number `instance` of the set. Any but
    /// 0 needs `wgpu::Features::INDIRECT_FIRST_INSTANCE`.
    pub fn args(&self, instance: u32) -> wgpu::util::DrawIndexedIndirectArgs {
        wgpu::util::DrawIndexedIndirectArgs {
            index_count: self.index_count,
            instance_count: 1,
            first_index: self.first_index,
            base_vertex: self.base_vertex,
            first_instance: instance,
        }
    }
}

/// The free ranges of a buffer: sorted, not empty, and with something in use between any two.
struct FreeList(Vec<Range<u32>>);

impl FreeList {
    fn new(capacity: u32) -> Self {
        let mut free = Self(Vec::new());
        free.give(0..capacity);
        free
    }

    /// Take `len` from the first range with room for them, and return where they start.
    fn take(&mut self, len: u32) -> Option<u32> {
        let at = self.0.iter().position(|r| r.end - r.start >= len)?;
        let start = self.0[at].start;
        self.0[at].start += len;
        if self.0[at].is_empty() {
            self.0.remove(at);
        }
        Some(start)
    }

    /// Give back a range that was taken.
    fn give(&mut self, mut range: Range<u32>) {
        if range.is_empty() {
            return;
        }
        let at = self.0.partition_point(|r| r.end < range.start);
        // Up to two neighbours touch it: one before, one after.
        let mut touching = at;
        while let Some(r) = self.0.get(touching).filter(|r| r.start <= range.end) {
            range = range.start.min(r.start)..range.end.max(r.end);
            touching += 1;
        }
        self.0.splice(at..touching, [range]);
    }
}

/// What is in use of the buffers of a mesh that holds many.
pub(crate) struct Arena {
    vertices: FreeList,
    indices: FreeList,
    slices: HashSet<MeshSlice>,
}

impl Arena {
    fn new(max_vertices: u32, max_indices: u32) -> Self {
        Self {
            vertices: FreeList::new(max_vertices),
            indices: FreeList::new(max_indices),
            slices: HashSet::new(),
        }
    }

    /// Find room for a mesh; `None` if there is not enough.
    fn add(&mut self, id: u32, vertex_count: u32, index_count: u32) -> Option<MeshSlice> {
        let first_vertex = self.vertices.take(vertex_count)?;
        let Some(first_index) = self.indices.take(index_count) else {
            self.vertices
                .give(first_vertex..first_vertex + vertex_count);
            return None;
        };
        let slice = MeshSlice {
            first_index,
            index_count,
            base_vertex: first_vertex as i32,
            vertex_count,
            id,
        };
        self.slices.insert(slice);
        Some(slice)
    }

    /// Free the room of `slice`; `false` if it has none here.
    fn remove(&mut self, slice: MeshSlice) -> bool {
        if !self.slices.remove(&slice) {
            return false;
        }
        let first_vertex = slice.base_vertex as u32;
        self.vertices
            .give(first_vertex..first_vertex + slice.vertex_count);
        self.indices
            .give(slice.first_index..slice.first_index + slice.index_count);
        true
    }
}

/// The box around a mesh in model space.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Bounds {
    pub center: [f32; 3],
    /// Half its size.
    pub half: [f32; 3],
}

impl Bounds {
    fn of(vertices: &[MeshVertex]) -> Self {
        let around = |axis: usize| {
            let along = || vertices.iter().map(|v| v.pos[axis]);
            let (low, high) = (along().reduce(f32::min), along().reduce(f32::max));
            let (low, high) = (low.unwrap_or(0.0), high.unwrap_or(0.0));
            [(low + high) * 0.5, (high - low) * 0.5]
        };
        let axes = [0, 1, 2].map(around);
        Self {
            center: axes.map(|[center, _]| center),
            half: axes.map(|[_, half]| half),
        }
    }

    /// The box in the world around this one placed with each of `models`; `None` without any.
    pub fn around<'a>(&self, models: impl Iterator<Item = &'a Mat4>) -> Option<Self> {
        let mut ends: Option<[[f32; 2]; 3]> = None;
        for model in models {
            let placed = [0, 1, 2].map(|axis| {
                let column = |c: usize| model[c][axis];
                let center = (0..3).map(|c| column(c) * self.center[c]).sum::<f32>() + column(3);
                let half = (0..3).map(|c| column(c).abs() * self.half[c]).sum::<f32>();
                [center - half, center + half]
            });
            ends = Some(ends.map_or(placed, |ends| {
                [0, 1, 2].map(|a| [ends[a][0].min(placed[a][0]), ends[a][1].max(placed[a][1])])
            }));
        }
        ends.map(|ends| Self {
            center: ends.map(|[low, high]| (low + high) * 0.5),
            half: ends.map(|[low, high]| (high - low) * 0.5),
        })
    }

    /// The squared distance from `eye` to the middle of this box placed with `model`.
    pub fn center_distance_squared(&self, model: &Mat4, eye: [f32; 3]) -> f32 {
        let along = |axis: usize| {
            let column = |c: usize| model[c][axis];
            (0..3).map(|c| column(c) * self.center[c]).sum::<f32>() + column(3) - eye[axis]
        };
        along(0).powi(2) + along(1).powi(2) + along(2).powi(2)
    }

    /// The squared distance from `eye` to the box around this one placed with `model`; 0 inside
    /// it.
    pub fn distance_squared(&self, model: &Mat4, eye: [f32; 3]) -> f32 {
        let along = |axis: usize| {
            let column = |c: usize| model[c][axis];
            let center = (0..3).map(|c| column(c) * self.center[c]).sum::<f32>() + column(3);
            let half = (0..3).map(|c| column(c).abs() * self.half[c]).sum::<f32>();
            ((center - eye[axis]).abs() - half).max(0.0)
        };
        along(0).powi(2) + along(1).powi(2) + along(2).powi(2)
    }
}

pub(crate) struct MeshGpu {
    pub vertex_buf: wgpu::Buffer,
    pub vertex_count: usize,
    /// Counts the rewrites of its vertices, for the probes' ray tracing to rebuild its own copy.
    pub revision: u32,
    pub bounds: Bounds,
    pub index_buf: wgpu::Buffer,
    pub index_format: wgpu::IndexFormat,
    pub index_count: u32,
    /// Set for a mesh arena. Its counts are 0, so that drawing it as a mesh draws nothing.
    pub arena: Option<Arena>,
}

/// Owns the GPU buffers for every uploaded mesh.
pub(crate) struct MeshRegistry {
    pub(crate) map: HashMap<MeshId, MeshGpu>,
    next: u32,
    /// The id of the next [`MeshSlice`], of any arena.
    next_slice: u32,
}

impl MeshRegistry {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
            next: 1,
            next_slice: 0,
        }
    }

    pub fn create<I: MeshIndex>(
        &mut self,
        device: &wgpu::Device,
        vertices: &[MeshVertex],
        indices: &[I],
    ) -> MeshId {
        // What the light probes trace rays against is built from the mesh's own buffers.
        let traced = if device
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        {
            wgpu::BufferUsages::BLAS_INPUT
        } else {
            wgpu::BufferUsages::empty()
        };
        let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh.vertices"),
            contents: bytemuck::cast_slice(vertices),
            // COPY_DST so `update_vertices` can rewrite deforming meshes in place.
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | traced,
        });
        let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh.indices"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX | traced,
        });
        let id = MeshId(self.next);
        self.next += 1;
        self.map.insert(
            id,
            MeshGpu {
                vertex_buf,
                vertex_count: vertices.len(),
                revision: 0,
                bounds: Bounds::of(vertices),
                index_buf,
                index_format: I::FORMAT,
                index_count: indices.len() as u32,
                arena: None,
            },
        );
        id
    }

    /// Make a mesh of nothing, with room for many.
    pub fn create_arena(
        &mut self,
        device: &wgpu::Device,
        max_vertices: u32,
        max_indices: u32,
    ) -> MeshId {
        let buffer = |label, size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let vertices = u64::from(max_vertices.max(1)) * size_of::<MeshVertex>() as u64;
        let indices = u64::from(max_indices.max(1)) * size_of::<u32>() as u64;
        let id = MeshId(self.next);
        self.next += 1;
        self.map.insert(
            id,
            MeshGpu {
                vertex_buf: buffer("mesh.arena.vertices", vertices, wgpu::BufferUsages::VERTEX),
                vertex_count: 0,
                revision: 0,
                bounds: Bounds::of(&[]),
                index_buf: buffer("mesh.arena.indices", indices, wgpu::BufferUsages::INDEX),
                index_format: wgpu::IndexFormat::Uint32,
                index_count: 0,
                arena: Some(Arena::new(max_vertices, max_indices)),
            },
        );
        id
    }

    /// Upload a mesh into the arena `id`; `None` if it is full or no arena.
    pub fn add_to_arena(
        &mut self,
        queue: &wgpu::Queue,
        id: MeshId,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Option<MeshSlice> {
        let Some(mesh) = self.map.get_mut(&id).filter(|m| m.arena.is_some()) else {
            log::warn!("add_to_mesh_arena: {id:?} is no mesh arena");
            return None;
        };
        let counts = (vertices.len().try_into(), indices.len().try_into());
        let (Ok(vertex_count), Ok(index_count)) = counts else {
            return None;
        };
        let arena = mesh.arena.as_mut()?;
        let slice = arena.add(self.next_slice, vertex_count, index_count)?;
        self.next_slice += 1;
        let vertex_at = slice.base_vertex as u64 * size_of::<MeshVertex>() as u64;
        let index_at = u64::from(slice.first_index) * size_of::<u32>() as u64;
        queue.write_buffer(&mesh.vertex_buf, vertex_at, bytemuck::cast_slice(vertices));
        queue.write_buffer(&mesh.index_buf, index_at, bytemuck::cast_slice(indices));
        Some(slice)
    }

    /// Free the room of `slice` in the arena `id`; `false` if it has none there.
    pub fn remove_from_arena(&mut self, id: MeshId, slice: MeshSlice) -> bool {
        let arena = self.map.get_mut(&id).and_then(|m| m.arena.as_mut());
        arena.is_some_and(|arena| arena.remove(slice))
    }

    /// Drop `id` and its GPU buffers; `false` if it was unknown. Ids are never reused, so a
    /// stale id stays unknown.
    pub fn remove(&mut self, id: MeshId) -> bool {
        self.map.remove(&id).is_some()
    }

    /// The buffers of `id`, if it exists.
    pub fn buffers(&self, id: MeshId) -> Option<MeshBuffers<'_>> {
        self.map.get(&id).map(|mesh| MeshBuffers {
            vertices: &mesh.vertex_buf,
            indices: &mesh.index_buf,
            index_format: mesh.index_format,
            index_count: mesh.index_count,
        })
    }

    /// Overwrite the vertices of `id` in place. Topology is fixed at creation, so the count
    /// must match; unknown ids and count mismatches are logged and skipped, like
    /// [`crate::Graphics::update_texture_rgba`].
    pub fn update_vertices(&mut self, queue: &wgpu::Queue, id: MeshId, vertices: &[MeshVertex]) {
        let Some(mesh) = self.map.get_mut(&id) else {
            log::warn!("update_mesh: unknown {id:?}");
            return;
        };
        if vertices.len() != mesh.vertex_count {
            log::warn!(
                "update_mesh: {id:?} has {} vertices, got {}; skipped",
                mesh.vertex_count,
                vertices.len()
            );
            return;
        }
        mesh.bounds = Bounds::of(vertices);
        mesh.revision = mesh.revision.wrapping_add(1);
        queue.write_buffer(&mesh.vertex_buf, 0, bytemuck::cast_slice(vertices));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform::{mul, scale, translation};

    #[test]
    fn an_arena_reuses_the_room_of_removed_meshes() {
        let mut arena = Arena::new(10, 30);
        let slices = [0, 1, 2].map(|id| arena.add(id, 3, 9).expect("room"));
        assert_eq!(slices.map(|s| s.base_vertex), [0, 3, 6]);
        assert_eq!(slices.map(|s| s.first_index), [0, 9, 18]);
        assert_eq!(slices[1].args(7).first_instance, 7);

        // Too many vertices; then too many indices, which gives the vertices back.
        assert_eq!(arena.add(3, 2, 3), None);
        assert_eq!(arena.add(3, 1, 4), None);
        assert_eq!(arena.vertices.0, std::slice::from_ref(&(9..10)));

        // The ends first, then the middle joins all of it.
        assert!(arena.remove(slices[0]) && arena.remove(slices[2]));
        assert_eq!(arena.vertices.0, [0..3, 6..10]);
        let again = arena.add(3, 3, 9).expect("room");
        assert_eq!((again.base_vertex, again.first_index), (0, 0));
        assert!(!arena.remove(slices[0]), "its room is another's now");
        assert!(arena.remove(again) && arena.remove(slices[1]));
        assert!(!arena.remove(slices[1]), "removed already");
        assert_eq!(arena.vertices.0, std::slice::from_ref(&(0..10)));
        assert_eq!(arena.indices.0, std::slice::from_ref(&(0..30)));
    }

    #[test]
    fn the_middle_of_a_placed_box_is_measured_not_its_origin() {
        // Modelled 3 along x from its origin, then placed 4 along y: 5 from the eye.
        let pane = Bounds {
            center: [3.0, 0.0, 0.0],
            half: [0.5, 1.0, 0.0],
        };
        let model = translation([0.0, 4.0, 0.0]);
        assert_eq!(pane.center_distance_squared(&model, [0.0; 3]), 25.0);
        // Scaled to twice its size, the middle is 6 along x.
        let model = scale([2.0; 3]);
        assert_eq!(pane.center_distance_squared(&model, [1.0, 0.0, 0.0]), 25.0);
    }

    #[test]
    fn the_box_around_placed_boxes_holds_each_of_them() {
        let unit = Bounds {
            center: [0.0, 0.5, 0.0],
            half: [0.5; 3],
        };
        assert_eq!(unit.around(std::iter::empty()), None);
        let models = [
            translation([-4.0, 0.0, 0.0]),
            mul(&translation([6.0, 0.0, 2.0]), &scale([2.0, 4.0, 2.0])),
        ];
        let around = unit.around(models.iter()).expect("two boxes");
        // From -4.5 to 7 across, 0 to 4 up, -0.5 to 3 along.
        assert_eq!(around.center, [1.25, 2.0, 1.25]);
        assert_eq!(around.half, [5.75, 2.0, 1.75]);
    }
}
