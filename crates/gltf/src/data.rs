//! A glTF file as plain data: what [`ModelData::upload`] turns into meshes and textures.

use anyhow::{Context, Result};
use game_toolkit_gfx::transform::{identity, mul};
use game_toolkit_gfx::{Mat4, MeshVertex, TextureWrap};

/// A glTF file, read: every list is indexed as in the file, except where noted.
#[derive(Clone, Debug, Default)]
pub struct ModelData {
    pub nodes: Vec<NodeData>,
    /// The nodes of the default scene (the first one without a default) that have no parent.
    pub roots: Vec<usize>,
    /// The triangle primitives of each mesh.
    pub meshes: Vec<Vec<PrimitiveData>>,
    /// The materials of the file, then the default one of primitives that name none.
    pub materials: Vec<MaterialData>,
    /// The textures the materials name, in the order they were met: not the file's.
    pub textures: Vec<TextureData>,
}

/// A node: a place in the hierarchy, and maybe a mesh there.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeData {
    pub name: Option<String>,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub translation: [f32; 3],
    /// A unit quaternion, `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    /// Index into [`ModelData::meshes`].
    pub mesh: Option<usize>,
}

impl NodeData {
    /// The node's transform relative to its parent.
    pub fn local(&self) -> Mat4 {
        trs(self.translation, self.rotation, self.scale)
    }
}

/// The matrix that scales by `s`, then turns by the unit quaternion `[x, y, z, w]`, then
/// moves by `t`.
pub(crate) fn trs(t: [f32; 3], [x, y, z, w]: [f32; 4], s: [f32; 3]) -> Mat4 {
    let column =
        |axis: [f32; 3], scale: f32| [axis[0] * scale, axis[1] * scale, axis[2] * scale, 0.0];
    [
        column(
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y + z * w),
                2.0 * (x * z - y * w),
            ],
            s[0],
        ),
        column(
            [
                2.0 * (x * y - z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z + x * w),
            ],
            s[1],
        ),
        column(
            [
                2.0 * (x * z + y * w),
                2.0 * (y * z - x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
            s[2],
        ),
        [t[0], t[1], t[2], 1.0],
    ]
}

/// The triangles of a mesh that share a material.
#[derive(Clone, Debug, PartialEq)]
pub struct PrimitiveData {
    /// Vertex colours are sRGB here, as the toolkit's are.
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    /// Index into [`ModelData::materials`].
    pub material: usize,
}

/// How a material's alpha is used.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum AlphaMode {
    /// Not at all: the surface is solid.
    Opaque,
    /// Cut out where it is below this.
    Mask(f32),
    /// Blended over what is behind.
    Blend,
}

/// What is read of a glTF material.
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialData {
    pub name: Option<String>,
    /// Linear RGBA, as in the file.
    pub base_color: [f32; 4],
    /// Index into [`ModelData::textures`].
    pub base_color_texture: Option<usize>,
    /// Index into [`ModelData::textures`].
    pub normal_texture: Option<usize>,
    pub metallic: f32,
    pub roughness: f32,
    pub alpha: AlphaMode,
    pub double_sided: bool,
}

/// An image with how it is sampled.
#[derive(Clone, Debug, PartialEq)]
pub struct TextureData {
    pub width: u32,
    pub height: u32,
    /// `width * height` RGBA pixels, top row first.
    pub rgba: Vec<u8>,
    pub wrap: TextureWrap,
    /// Whether it is blended between texels (and gets mipmaps), not shown as pixels.
    pub smooth: bool,
}

impl ModelData {
    /// Read a `.glb`, or a `.gltf` with everything embedded as `data:` URIs.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let import = gltf::import_slice(bytes).context("reading the glTF")?;
        Ok(Self::from_import(&import))
    }

    /// Read a `.glb` or `.gltf` file, with the buffers and images it refers to beside it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_path(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let path = path.as_ref();
        let import = gltf::import(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Self::from_import(&import))
    }

    /// Take what the toolkit draws out of a document with its buffers and images.
    fn from_import(
        (document, buffers, images): &(
            gltf::Document,
            Vec<gltf::buffer::Data>,
            Vec<gltf::image::Data>,
        ),
    ) -> Self {
        let mut data = Self::default();
        // Where each of the file's textures is in `data.textures`, once a material named it.
        let mut placed = vec![None; document.textures().len()];
        let mut texture = |data: &mut Self, texture: gltf::Texture<'_>| {
            let place = &mut placed[texture.index()];
            if place.is_none() {
                let read = texture_data(&texture, images)?;
                data.textures.push(read);
                *place = Some(data.textures.len() - 1);
            }
            *place
        };
        let mut read_material = |data: &mut Self, m: &gltf::Material<'_>| {
            let pbr = m.pbr_metallic_roughness();
            let base = pbr.base_color_texture();
            let normal = m.normal_texture();
            for (uses_other_uvs, what) in [
                (
                    base.as_ref().is_some_and(|t| t.tex_coord() != 0),
                    "base colour",
                ),
                (
                    normal.as_ref().is_some_and(|t| t.tex_coord() != 0),
                    "normal",
                ),
            ] {
                if uses_other_uvs {
                    log::warn!("glTF: a {what} texture uses another UV set; drawn with the first");
                }
            }
            MaterialData {
                name: m.name().map(str::to_owned),
                base_color: pbr.base_color_factor(),
                base_color_texture: base.and_then(|t| texture(data, t.texture())),
                normal_texture: normal.and_then(|t| texture(data, t.texture())),
                metallic: pbr.metallic_factor(),
                roughness: pbr.roughness_factor(),
                alpha: match m.alpha_mode() {
                    gltf::material::AlphaMode::Opaque => AlphaMode::Opaque,
                    gltf::material::AlphaMode::Mask => {
                        AlphaMode::Mask(m.alpha_cutoff().unwrap_or(0.5))
                    }
                    gltf::material::AlphaMode::Blend => AlphaMode::Blend,
                },
                double_sided: m.double_sided(),
            }
        };
        for m in document.materials() {
            let read = read_material(&mut data, &m);
            data.materials.push(read);
        }
        let default_material = data.materials.len();
        for mesh in document.meshes() {
            let primitives = mesh.primitives().filter_map(|p| {
                let material = p.material();
                if material.index().is_none() && data.materials.len() == default_material {
                    let read = read_material(&mut data, &material);
                    data.materials.push(read);
                }
                primitive_data(&p, buffers, material.index().unwrap_or(default_material))
            });
            let primitives = primitives.collect();
            data.meshes.push(primitives);
        }

        data.nodes = document.nodes().map(|n| node_data(&n)).collect();
        for node in document.nodes() {
            for child in node.children() {
                data.nodes[child.index()].parent = Some(node.index());
            }
        }
        let scene = document
            .default_scene()
            .or_else(|| document.scenes().next());
        data.roots = match scene {
            Some(scene) => scene.nodes().map(|n| n.index()).collect(),
            // A file without scenes: everything that hangs on nothing.
            None => (0..data.nodes.len())
                .filter(|&i| data.nodes[i].parent.is_none())
                .collect(),
        };
        data
    }

    /// Where each node is in the model: its transform through all its parents. `None` for a
    /// node that is not in the scene. `local` gives the transform of a node to its parent,
    /// e.g. [`NodeData::local`].
    pub fn world(&self, local: impl Fn(usize) -> Mat4) -> Vec<Option<Mat4>> {
        let mut world = vec![None; self.nodes.len()];
        let mut open: Vec<_> = self.roots.iter().map(|&root| (root, identity())).collect();
        while let Some((node, parent)) = open.pop() {
            // A node reached twice would be a loop: not a tree, so not valid glTF.
            let Some(place) = world.get_mut(node).filter(|place| place.is_none()) else {
                continue;
            };
            let here = mul(&parent, &local(node));
            *place = Some(here);
            open.extend(self.nodes[node].children.iter().map(|&child| (child, here)));
        }
        world
    }
}

fn node_data(node: &gltf::Node<'_>) -> NodeData {
    let (translation, rotation, scale) = node.transform().decomposed();
    NodeData {
        name: node.name().map(str::to_owned),
        parent: None,
        children: node.children().map(|c| c.index()).collect(),
        translation,
        rotation,
        scale,
        mesh: node.mesh().map(|m| m.index()),
    }
}

/// The vertices and triangles of `primitive`; `None` (with a warning) for what the toolkit
/// does not draw.
fn primitive_data(
    primitive: &gltf::Primitive<'_>,
    buffers: &[gltf::buffer::Data],
    material: usize,
) -> Option<PrimitiveData> {
    if primitive.mode() != gltf::mesh::Mode::Triangles {
        log::warn!(
            "glTF: a primitive of {:?} is skipped; only triangles are drawn",
            primitive.mode()
        );
        return None;
    }
    let reader =
        primitive.reader(|buffer| buffers.get(buffer.index()).map(|data| data.0.as_slice()));
    let Some(positions) = reader.read_positions() else {
        log::warn!("glTF: a primitive without positions is skipped");
        return None;
    };
    let positions: Vec<[f32; 3]> = positions.collect();
    let indices: Vec<u32> = match reader.read_indices() {
        Some(indices) => indices.into_u32().collect(),
        None => (0..positions.len() as u32).collect(),
    };
    if indices.iter().any(|&i| i as usize >= positions.len()) {
        log::warn!("glTF: a primitive whose indices leave its vertices is skipped");
        return None;
    }
    let normals = match reader.read_normals() {
        Some(normals) => normals.collect(),
        None => smooth_normals(&positions, &indices),
    };
    let mut uvs = reader
        .read_tex_coords(0)
        .map(gltf::mesh::util::ReadTexCoords::into_f32);
    let mut colors = reader
        .read_colors(0)
        .map(gltf::mesh::util::ReadColors::into_rgba_f32);
    let vertices = positions.iter().zip(normals).map(|(&pos, normal)| {
        let uv = uvs.as_mut().and_then(Iterator::next).unwrap_or_default();
        let color = colors.as_mut().and_then(Iterator::next);
        MeshVertex::new(pos, normal)
            .with_uv(uv)
            .with_color(color.map_or([1.0; 4], to_srgb))
    });
    Some(PrimitiveData {
        vertices: vertices.collect(),
        indices,
        material,
    })
}

/// A normal for each vertex from the triangles around it, larger ones counting for more.
fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let mut normals = vec![[0.0_f32; 3]; positions.len()];
    for triangle in indices.as_chunks::<3>().0 {
        let [a, b, c] = triangle.map(|i| positions[i as usize]);
        let (u, v) = (sub(b, a), sub(c, a));
        let face = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        for &i in triangle {
            let n = &mut normals[i as usize];
            *n = [n[0] + face[0], n[1] + face[1], n[2] + face[2]];
        }
    }
    for n in &mut normals {
        let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        // A vertex no triangle with an area uses points up, like any other choice would do.
        *n = if length > 0.0 {
            n.map(|c| c / length)
        } else {
            [0.0, 1.0, 0.0]
        };
    }
    normals
}

/// A linear colour as the sRGB one the toolkit's tints are; alpha stays.
pub(crate) fn to_srgb([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    let encode = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    [encode(r), encode(g), encode(b), a]
}

/// The pixels of `texture` as RGBA with its sampler; `None` (with a warning) for an image
/// that is missing or of floats.
fn texture_data(texture: &gltf::Texture<'_>, images: &[gltf::image::Data]) -> Option<TextureData> {
    use gltf::texture::{MagFilter, WrappingMode};

    let image = images.get(texture.source().index())?;
    let Some(rgba) = rgba8(image) else {
        log::warn!("glTF: an image of {:?} is not read", image.format);
        return None;
    };
    let sampler = texture.sampler();
    if sampler.wrap_s() != sampler.wrap_t() {
        log::warn!("glTF: a texture wraps differently along u and v; drawn as along u");
    }
    Some(TextureData {
        width: image.width,
        height: image.height,
        rgba,
        wrap: match sampler.wrap_s() {
            WrappingMode::ClampToEdge => TextureWrap::Clamp,
            WrappingMode::MirroredRepeat => TextureWrap::MirrorRepeat,
            WrappingMode::Repeat => TextureWrap::Repeat,
        },
        smooth: sampler.mag_filter() != Some(MagFilter::Nearest),
    })
}

/// `image` as 8-bit RGBA: grey for one channel, grey and alpha for two; the high byte of 16
/// bits. `None` for floats.
fn rgba8(image: &gltf::image::Data) -> Option<Vec<u8>> {
    use gltf::image::Format;

    let (channels, bytes) = match image.format {
        Format::R8 => (1, 1),
        Format::R8G8 => (2, 1),
        Format::R8G8B8 => (3, 1),
        Format::R8G8B8A8 => (4, 1),
        Format::R16 => (1, 2),
        Format::R16G16 => (2, 2),
        Format::R16G16B16 => (3, 2),
        Format::R16G16B16A16 => (4, 2),
        Format::R32G32B32FLOAT | Format::R32G32B32A32FLOAT => return None,
    };
    // Little endian: the high byte of a channel is its last.
    let channel = |pixel: &[u8], i: usize| pixel[i * bytes + bytes - 1];
    let pixels = image.pixels.chunks_exact(channels * bytes);
    let rgba = pixels.flat_map(|p| match channels {
        1 => [channel(p, 0), channel(p, 0), channel(p, 0), 255],
        2 => [channel(p, 0), channel(p, 0), channel(p, 0), channel(p, 1)],
        3 => [channel(p, 0), channel(p, 1), channel(p, 2), 255],
        _ => [channel(p, 0), channel(p, 1), channel(p, 2), channel(p, 3)],
    });
    Some(rgba.collect())
}
