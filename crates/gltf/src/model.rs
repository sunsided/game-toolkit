//! A glTF model on the GPU: [`ModelData::upload`] and what it gives.

use std::collections::HashMap;

use game_toolkit_gfx::transform::mul;
use game_toolkit_gfx::{
    Graphics, Mat4, MaterialBlend, MaterialDesc, MaterialId, MeshId, MeshInstance, Painter,
    ScenePainter, TextureFilter, TextureId,
};

use crate::data::{AlphaMode, MaterialData, ModelData, TextureData, to_srgb};

/// A model ready to draw: the meshes of a glTF file where its nodes put them.
#[derive(Clone, Debug)]
pub struct Model {
    /// What [`Self::draw`] draws: change a tint, take a part out, or draw them yourself.
    pub parts: Vec<Part>,
    /// Every mesh and texture made for the model, for [`Self::remove`].
    meshes: Vec<MeshId>,
    textures: Vec<TextureId>,
}

/// One mesh of a [`Model`] with its material, where its node puts it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Part {
    /// Index of its node in [`ModelData::nodes`].
    pub node: usize,
    pub mesh: MeshId,
    pub material: MaterialId,
    /// The base colour texture, with its normal map; `None` draws white.
    pub texture: Option<TextureId>,
    /// The node's place in the model, the base colour as an sRGB tint, and what the material
    /// reads: the alpha cutoff, the roughness and the metallic factor.
    pub instance: MeshInstance,
}

/// The toolkit material that draws the glTF material `m`: one for each alpha mode and
/// sidedness, the same for every model that asks.
fn material_of(gfx: &mut Graphics, m: &MaterialData) -> MaterialId {
    let (label, source, blend) = match m.alpha {
        AlphaMode::Opaque => (
            "gltf.opaque",
            include_str!("gltf.wgsl"),
            MaterialBlend::Opaque,
        ),
        // Cut out in the shader, so it also works without MSAA; and out of its shadow.
        AlphaMode::Mask(_) => (
            "gltf.mask",
            concat!(include_str!("gltf.wgsl"), include_str!("gltf_shadow.wgsl")),
            MaterialBlend::Opaque,
        ),
        AlphaMode::Blend => (
            "gltf.blend",
            include_str!("gltf.wgsl"),
            MaterialBlend::Transparent,
        ),
    };
    let desc = MaterialDesc::new(label, source)
        .with_normal_map()
        .with_blend(blend)
        .with_cull_mode((!m.double_sided).then_some(game_toolkit_gfx::wgpu::Face::Back));
    gfx.create_material(&desc)
}

impl ModelData {
    /// Make the meshes, textures and materials of the model. The materials are shared by all
    /// models; meshes and textures are this one's, until [`Model::remove`].
    pub fn upload(&self, gfx: &mut Graphics) -> Model {
        let mut model = Model {
            parts: Vec::new(),
            meshes: Vec::new(),
            textures: Vec::new(),
        };
        let meshes: Vec<Vec<(MeshId, usize)>> = self
            .meshes
            .iter()
            .map(|primitives| {
                let made = primitives.iter().map(|p| {
                    let mesh = gfx.create_mesh(&p.vertices, &p.indices);
                    model.meshes.push(mesh);
                    (mesh, p.material)
                });
                made.collect()
            })
            .collect();

        // A base colour texture brings its normal map along, so each pair is a texture.
        let mut pairs: HashMap<(Option<usize>, Option<usize>), Option<TextureId>> = HashMap::new();
        let world = self.world(|node| self.nodes[node].local());
        for (node, world) in world.iter().enumerate() {
            let (Some(world), Some(mesh)) = (world, self.nodes[node].mesh) else {
                continue;
            };
            for &(mesh, material) in &meshes[mesh] {
                let m = &self.materials[material];
                let pair = (m.base_color_texture, m.normal_texture);
                let texture = *pairs
                    .entry(pair)
                    .or_insert_with(|| self.upload_pair(gfx, &mut model.textures, pair));
                let cutoff = match m.alpha {
                    AlphaMode::Mask(cutoff) => cutoff,
                    AlphaMode::Opaque | AlphaMode::Blend => 0.0,
                };
                model.parts.push(Part {
                    node,
                    mesh,
                    material: material_of(gfx, m),
                    texture,
                    instance: MeshInstance::new(*world, to_srgb(m.base_color)).with_params([
                        cutoff,
                        m.roughness,
                        m.metallic,
                        0.0,
                    ]),
                });
            }
        }
        model
    }

    /// The texture a material with this base colour texture and normal map draws with:
    /// `None` without either, a white one for a normal map alone.
    fn upload_pair(
        &self,
        gfx: &mut Graphics,
        made: &mut Vec<TextureId>,
        (base, normal): (Option<usize>, Option<usize>),
    ) -> Option<TextureId> {
        let mut upload = |gfx: &mut Graphics, texture: &TextureData, linear: bool| {
            let (width, height, rgba) = (texture.width, texture.height, &texture.rgba);
            let id = if linear {
                gfx.create_texture_rgba_linear(width, height, rgba, Some("gltf"))
            } else {
                gfx.create_texture_rgba(width, height, rgba, Some("gltf"))
            };
            gfx.set_texture_wrap(id, texture.wrap);
            let filter = if texture.smooth {
                TextureFilter::Smooth
            } else {
                TextureFilter::Nearest
            };
            gfx.set_texture_filter(id, filter);
            made.push(id);
            id
        };
        let normal = normal.map(|normal| upload(gfx, &self.textures[normal], true));
        let color = match (base, normal) {
            (Some(base), _) => upload(gfx, &self.textures[base], false),
            (None, Some(_)) => {
                let white = TextureData {
                    width: 1,
                    height: 1,
                    rgba: vec![255; 4],
                    wrap: Default::default(),
                    smooth: false,
                };
                upload(gfx, &white, false)
            }
            (None, None) => return None,
        };
        if normal.is_some() {
            gfx.set_normal_map(color, normal);
        }
        Some(color)
    }
}

impl Model {
    /// Draw the model with `transform` placing it in the world.
    pub fn draw(&self, painter: &mut Painter<'_>, transform: Mat4) {
        for part in &self.parts {
            let instance = part.placed(&transform);
            match part.texture {
                Some(texture) => painter.mesh_textured(part.mesh, instance, part.material, texture),
                None => painter.mesh_ex(part.mesh, instance, part.material),
            }
        }
    }

    /// [`Self::draw`] into a scene view.
    pub fn draw_into(&self, painter: &mut ScenePainter<'_>, transform: Mat4) {
        for part in &self.parts {
            let instance = part.placed(&transform);
            match part.texture {
                Some(texture) => painter.mesh_textured(part.mesh, instance, part.material, texture),
                None => painter.mesh_ex(part.mesh, instance, part.material),
            }
        }
    }

    /// Free the meshes and textures of the model. Its materials stay: they are shared.
    pub fn remove(self, gfx: &mut Graphics) {
        for mesh in self.meshes {
            gfx.remove_mesh(mesh);
        }
        for texture in self.textures {
            gfx.remove_texture(texture);
        }
    }
}

impl Part {
    /// The part's instance with the model at `transform`.
    pub fn placed(&self, transform: &Mat4) -> MeshInstance {
        MeshInstance {
            model: mul(transform, &self.instance.model),
            ..self.instance
        }
    }
}
