//! Many point lights: those beyond [`MAX_POINT_LIGHTS`] are sorted on the CPU into clusters,
//! boxes of the view that are a tile of the picture wide and a slice of the depth deep. Each
//! pixel then only looks at the lights that reach its own cluster.
//!
//! The lists travel as textures rather than storage buffers, so [`crate::SCENE_WGSL`] is the
//! same on WebGL2, which has none.

use std::ops::Range;

use crate::camera3d::Camera3D;
use crate::lights::{MAX_POINT_LIGHTS, PointLight, linear};
use crate::transform::Mat4;

/// Number of clusters across, down and into the picture. `scene.wgsl` has the same numbers.
const GRID: [usize; 3] = [16, 9, 24];
/// Number of clusters.
const CLUSTERS: usize = GRID[0] * GRID[1] * GRID[2];
/// Texels in a row of both textures. `scene.wgsl` has the same number.
const ROW: usize = 1024;
/// Most rows of a texture, which every device can do.
const MAX_ROWS: usize = 2048;
/// The first slice ends at this share of the depth that the furthest light reaches. The others
/// grow evenly from there.
const FIRST_SLICE: f32 = 1.0 / 200.0;

/// A plane or an axis: its value at a point is the dot product with the first three numbers
/// plus the last one.
type Row = [f32; 4];

/// The value of `row` at `p`.
fn at(row: &Row, p: [f32; 3]) -> f32 {
    row[0] * p[0] + row[1] * p[1] + row[2] * p[2] + row[3]
}

/// Scene lighting's view of the clusters, at the end of the scene uniform.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct ClusterView {
    /// World to a place in the picture, 0 to 1 from the left and from the bottom, both times
    /// w; the depth before the eye; and w.
    pub view: Mat4,
    /// x: depth where the first slice ends; y: slices per e-fold of depth from there on;
    /// z: 1 if there are any lights in clusters, else 0.
    pub params: [f32; 4],
}

impl ClusterView {
    /// The clusters of `camera`, down to the depth that the furthest of `lights` reaches. Empty
    /// if none is in front of it.
    fn new(camera: &Camera3D, lights: &[PointLight]) -> Self {
        // Not the plain one: its depth, which is replaced, needs a finite far plane.
        let m = camera.view_proj_reversed_z();
        let row = |r: usize| -> Row { std::array::from_fn(|c| m[c][r]) };
        let [x, y, w] = [row(0), row(1), row(3)];
        let share = |r: &Row| -> Row { std::array::from_fn(|c| 0.5 * (r[c] + w[c])) };
        let forward: [f32; 3] = std::array::from_fn(|i| camera.target[i] - camera.eye[i]);
        let len = forward.iter().map(|f| f * f).sum::<f32>().sqrt().max(1e-6);
        let [fx, fy, fz] = forward.map(|f| f / len);
        let depth = [fx, fy, fz, -at(&[fx, fy, fz, 0.0], camera.eye)];

        let far = lights
            .iter()
            .map(|light| at(&depth, light.position) + light.range)
            .fold(0.0, f32::max)
            .min(camera.far);
        let rows = [share(&x), share(&y), depth, w];
        Self {
            view: std::array::from_fn(|c| rows.map(|row| row[c])),
            params: [
                far * FIRST_SLICE,
                (GRID[2] - 1) as f32 / -FIRST_SLICE.ln(),
                f32::from(far > 0.0),
                0.0,
            ],
        }
    }

    /// Row `r` of [`Self::view`].
    fn row(&self, r: usize) -> Row {
        self.view.map(|column| column[r])
    }

    /// The slice at `depth`. As in `scene.wgsl`.
    fn slice(&self, depth: f32) -> usize {
        let [first, scale, ..] = self.params;
        if depth < first {
            return 0;
        }
        (1 + ((depth / first).ln() * scale) as usize).min(GRID[2] - 1)
    }

    /// The depths at which `slice` begins and ends.
    fn depths(&self, slice: usize) -> [f32; 2] {
        let [first, scale, ..] = self.params;
        let end = |i: usize| first * (i as f32 / scale).exp();
        // A little above 0, where the picture would be infinitely small.
        let begin = slice.checked_sub(1).map_or(first * 1e-3, end);
        [begin, end(slice)]
    }

    /// Call `visit` with each cluster that the ball of `radius` around `center` may touch.
    fn touched(&self, center: [f32; 3], radius: f32, mut visit: impl FnMut(usize)) {
        let depth = at(&self.row(2), center);
        if depth + radius <= 0.0 {
            return;
        }
        for slice in self.slice(depth - radius)..=self.slice(depth + radius) {
            let [begin, end] = self.depths(slice);
            let [begin, end] = [begin.max(depth - radius), end.min(depth + radius)];
            // The widest circle of the ball in this slice.
            let off = (begin - depth).max(depth - end).max(0.0);
            let circle = (radius * radius - off * off).max(0.0).sqrt();
            let tiles = |axis| self.tiles(axis, center, circle, [begin, end]);
            let [across, down] = [tiles(0), tiles(1)];
            for y in down {
                for x in across.clone() {
                    visit(x + GRID[0] * (y + GRID[1] * slice));
                }
            }
        }
    }

    /// The tiles along `axis` of the picture (0: across, 1: down) that a disc facing the eye,
    /// as far aside as `center`, covers anywhere between two `depths`.
    fn tiles(&self, axis: usize, center: [f32; 3], radius: f32, depths: [f32; 2]) -> Range<usize> {
        let [row, forward, w] = [self.row(axis), self.row(2), self.row(3)];
        // What the place in the picture owes to the depth, and what to moving aside.
        let dot = |a: &Row, b: &Row| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let deep = dot(&row, &forward);
        let aside: Row = std::array::from_fn(|i| row[i] - deep * forward[i]);
        let middle = at(&row, center) - deep * at(&forward, center);
        let reach = dot(&aside, &aside).sqrt() * radius;
        // 1 and 0 with perspective, 0 and 1 without.
        let w = [dot(&w, &forward), w[3] - dot(&w, &forward) * forward[3]];

        let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
        for depth in depths {
            let place = |aside: f32| (aside + deep * depth) / (w[0] * depth + w[1]);
            low = low.min(place(middle - reach));
            high = high.max(place(middle + reach));
        }
        let count = GRID[axis] as f32;
        // Casting cuts off at 0.
        let first = (low * count) as usize;
        let last = (high * count).ceil() as usize;
        first..last.min(GRID[axis])
    }
}

/// Sort `lights` into the clusters of `view`: where the list of each begins among the numbers,
/// and where the last one ends, then the numbers of the lights in all lists. At most `most`
/// texels, the last lights give way.
fn sort(view: &ClusterView, lights: &[PointLight], most: usize) -> Vec<u32> {
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    for (i, light) in (0..).zip(lights) {
        if view.params[2] > 0.0 && light.intensity > 0.0 {
            view.touched(light.position, light.range, |c| pairs.push((c as u32, i)));
        }
    }
    let head = CLUSTERS + 1;
    pairs.truncate(most - head);

    let mut texels = vec![0; head + pairs.len()];
    for (cluster, _) in &pairs {
        texels[*cluster as usize + 1] += 1;
    }
    let mut next = head as u32;
    for end in &mut texels[..head] {
        next += *end;
        *end = next;
    }
    // Fill each list from its beginning; `ends` starts there and arrives at its end.
    let mut ends = texels[..CLUSTERS].to_vec();
    for (cluster, light) in &pairs {
        let end = &mut ends[*cluster as usize];
        texels[*end as usize] = *light;
        *end += 1;
    }
    texels
}

/// A texture of `rows` rows of [`ROW`] texels.
fn texture(device: &wgpu::Device, format: wgpu::TextureFormat, rows: usize) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("clusters"),
        size: wgpu::Extent3d {
            width: ROW as u32,
            height: rows as u32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Write `texels`, filled up to whole rows, into `texture`. Returns `true` if it had to grow.
fn write<T: bytemuck::Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &mut wgpu::Texture,
    texels: &mut Vec<T>,
) -> bool {
    let rows = texels.len().div_ceil(ROW);
    texels.resize(rows * ROW, T::zeroed());
    let grows = rows > texture.height() as usize;
    if grows {
        let rows = rows.next_power_of_two();
        *texture = self::texture(device, texture.format(), rows);
    }
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some((ROW * size_of::<T>()) as u32),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: ROW as u32,
            height: rows as u32,
            depth_or_array_layers: 1,
        },
    );
    grows
}

/// The lights in clusters, as `scene.wgsl` reads them.
pub(crate) struct Clusters {
    /// Three texels per light: where it is and its range, its linear colour (with the fade
    /// of its cone in a, 0 without one), and its cone.
    lights: wgpu::Texture,
    /// What [`sort`] makes.
    lists: wgpu::Texture,
    /// This frame's view.
    pub view: ClusterView,
}

impl Clusters {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            lights: texture(device, wgpu::TextureFormat::Rgba32Float, 1),
            lists: texture(device, wgpu::TextureFormat::R32Uint, 1),
            view: ClusterView::default(),
        }
    }

    /// The scene bind group layout entries for the textures, at bindings 5 and 6.
    pub fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
        let entry = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        [
            entry(5, wgpu::TextureSampleType::Float { filterable: false }),
            entry(6, wgpu::TextureSampleType::Uint),
        ]
    }

    /// Views of the textures at bindings 5 and 6.
    pub fn texture_views(&self) -> [wgpu::TextureView; 2] {
        [&self.lights, &self.lists].map(|t| t.create_view(&Default::default()))
    }

    /// Sort those of `points` that the scene uniform has no room for into the clusters of
    /// `camera`. Returns `true` when a texture grew, so the scene bind group must be rebuilt.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        points: &[PointLight],
        camera: &Camera3D,
    ) -> bool {
        let points = points.get(MAX_POINT_LIGHTS..).unwrap_or_default();
        // Three texels a light: position and range, colour and fade, cone.
        let points = &points[..points.len().min(MAX_ROWS * ROW / 3)];
        self.view = ClusterView::new(camera, points);
        if self.view.params[2] == 0.0 {
            return false;
        }
        let mut lights: Vec<[f32; 4]> = points
            .iter()
            .flat_map(|p| {
                let [x, y, z] = p.position;
                let (cone, fade) = crate::lights::cone(p);
                let [r, g, b, _] = linear(p.color, p.intensity);
                let fade = if p.cone.is_some() { fade } else { 0.0 };
                [[x, y, z, p.range.max(1e-4)], [r, g, b, fade], cone]
            })
            .collect();
        let mut lists = sort(&self.view, points, MAX_ROWS * ROW);
        log::trace!(
            "{} lights in clusters, {} entries",
            points.len(),
            lists.len() - CLUSTERS - 1
        );
        // Both, whatever the first one did.
        write(device, queue, &mut self.lights, &mut lights)
            | write(device, queue, &mut self.lists, &mut lists)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;

    /// Lamps along two streets that cross, and some in the air.
    fn lamps() -> Vec<PointLight> {
        let lamp = |position, range| PointLight {
            position,
            color: Color::WHITE,
            intensity: 1.0,
            range,
            shadow: None,
            cone: None,
        };
        (-20..20)
            .flat_map(|i| {
                let along = i as f32 * 7.0 + 1.5;
                [
                    lamp([along, 5.0, -8.0], 19.0),
                    lamp([3.0, 5.0, along], 12.0),
                    lamp([along * 0.3, along, -40.0], 3.0),
                ]
            })
            .collect()
    }

    /// The numbers in the list of the cluster at `p`, found like `scene.wgsl` does.
    fn list_at(view: &ClusterView, texels: &[u32], p: [f32; 3]) -> Vec<u32> {
        let [x, y, depth, w] = [0, 1, 2, 3].map(|r| at(&view.row(r), p));
        let tile = |share: f32, count: usize| ((share / w * count as f32) as usize).min(count - 1);
        let [x, y] = [tile(x, GRID[0]), tile(y, GRID[1])];
        let cluster = x + GRID[0] * (y + GRID[1] * view.slice(depth));
        texels[texels[cluster] as usize..texels[cluster + 1] as usize].to_vec()
    }

    #[test]
    fn places_in_view_know_all_lights_that_reach_them() {
        let lamps = lamps();
        let street = Camera3D {
            eye: [0.0, 1.7, 20.0],
            target: [4.0, 3.0, -10.0],
            shift: [0.1, -0.2],
            near: 0.05,
            far: f32::INFINITY,
            ..Camera3D::new(1.6)
        };
        let above = Camera3D {
            eye: [60.0, 80.0, 60.0],
            ortho_height: Some(90.0),
            far: 400.0,
            ..Camera3D::new(1.6)
        };
        for camera in [street, above] {
            let view = ClusterView::new(&camera, &lamps);
            let texels = sort(&view, &lamps, MAX_ROWS * ROW);
            let (mut seen, mut listed, mut reached) = (0, 0, 0);
            for i in 0..60_i32.pow(3) {
                let [x, y, z] = [i % 60, i / 60 % 60, i / 3600];
                let p = [x, y, z].map(|a| a as f32 * 2.9 - 85.0);
                let [left, up, depth, w] = [0, 1, 2, 3].map(|r| at(&view.row(r), p));
                let is_seen = [left, up].iter().all(|a| (0.0..=w).contains(a));
                if !is_seen || depth <= 0.0 {
                    continue;
                }
                let list = list_at(&view, &texels, p);
                let reaching = (0..).zip(&lamps).filter(|(_, l)| {
                    let off: [f32; 3] = std::array::from_fn(|i| l.position[i] - p[i]);
                    off.iter().map(|o| o * o).sum::<f32>().sqrt() < l.range * 0.999
                });
                for (number, _) in reaching {
                    assert!(list.contains(&number), "light {number} is missing at {p:?}");
                    reached += 1;
                }
                seen += 1;
                listed += list.len();
            }
            assert!(seen > 1000 && reached > 1000, "{seen} {reached}");
            // Far fewer than all, and not many more than needed.
            let mean = listed as f32 / seen as f32;
            assert!(mean < lamps.len() as f32 / 10.0, "{mean} lights per place");
        }
    }

    #[test]
    fn lights_behind_the_eye_take_no_room() {
        let camera = Camera3D::new(1.0);
        let behind = PointLight {
            position: [0.0, 0.0, 20.0],
            color: Color::WHITE,
            intensity: 1.0,
            range: 5.0,
            shadow: None,
            cone: None,
        };
        assert_eq!(ClusterView::new(&camera, &[behind]).params[2], 0.0);
        assert_eq!(ClusterView::new(&camera, &[]).params[2], 0.0);
    }

    #[test]
    fn too_many_entries_are_cut_off() {
        let lamps = lamps();
        let view = ClusterView::new(&Camera3D::new(1.6), &lamps);
        let texels = sort(&view, &lamps, CLUSTERS + 1 + 40);
        assert_eq!(texels.len(), CLUSTERS + 1 + 40);
        assert_eq!(texels[CLUSTERS] as usize, texels.len());
    }

    #[test]
    fn shader_has_the_same_grid() {
        let wgsl = crate::lights::SCENE_WGSL;
        let [x, y, z] = GRID;
        assert!(wgsl.contains(&format!("vec3<i32>({x}, {y}, {z})")));
        assert!(wgsl.contains(&format!("SCENE_CLUSTER_ROW: u32 = {ROW}u")));
    }
}
