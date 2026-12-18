//! A glTF model on the GPU: [`ModelData::upload`] and what it gives.

use std::collections::HashMap;

use game_toolkit_gfx::transform::{identity, mul};
use game_toolkit_gfx::{
    Graphics, Mat4, MaterialBlend, MaterialDesc, MaterialId, MeshId, MeshInstance, MeshVertex,
    Painter, ScenePainter, TextureFilter, TextureId,
};

use crate::data::{
    AlphaMode, AnimationData, Local, MaterialData, ModelData, NodeData, SkinData, TextureData,
    to_srgb, trs, world,
};

/// A model ready to draw: the meshes of a glTF file where its nodes put them.
#[derive(Clone, Debug)]
pub struct Model {
    /// What [`Self::draw`] draws: change a tint, take a part out, or draw them yourself.
    pub parts: Vec<Part>,
    /// Every mesh and texture made for the model, for [`Self::remove`].
    meshes: Vec<MeshId>,
    textures: Vec<TextureId>,
    /// What [`Self::animate`] needs of the file.
    nodes: Vec<NodeData>,
    roots: Vec<usize>,
    skins: Vec<SkinData>,
    animations: Vec<AnimationData>,
    /// The parts whose vertices follow joints.
    skinned: Vec<Skinned>,
    /// Where each node is in the model, as posed last.
    world: Vec<Option<Mat4>>,
}

/// A part with a skin: its mesh as it was bound, to pose again and again.
#[derive(Clone, Debug)]
struct Skinned {
    /// Index into [`Model::parts`].
    part: usize,
    /// Index into [`Model::skins`].
    skin: usize,
    vertices: Vec<MeshVertex>,
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
}

/// `bind` with each vertex moved by the joints it hangs on: `matrices` holds, for each joint
/// of the skin, the transform from where the mesh was bound to where the joint is now.
fn skin(skinned: &Skinned, matrices: &[Mat4]) -> Vec<MeshVertex> {
    let posed = skinned
        .vertices
        .iter()
        .zip(&skinned.joints)
        .zip(&skinned.weights);
    let posed = posed.map(|((vertex, joints), weights)| {
        // The joints' matrices, blended by their weights (which may not add up to 1).
        let mut blend = [[0.0_f32; 4]; 4];
        let mut total = 0.0;
        for (&joint, &weight) in joints.iter().zip(weights) {
            let Some(matrix) = matrices.get(usize::from(joint)).filter(|_| weight > 0.0) else {
                continue;
            };
            total += weight;
            for (column, joint_column) in blend.iter_mut().zip(matrix) {
                for (value, joint_value) in column.iter_mut().zip(joint_column) {
                    *value += joint_value * weight;
                }
            }
        }
        if total <= 0.0 {
            return *vertex;
        }
        let along = |v: [f32; 3], w: f32| {
            [0, 1, 2].map(|row| {
                let sum = blend[0][row] * v[0] + blend[1][row] * v[1] + blend[2][row] * v[2];
                (sum + blend[3][row] * w) / total
            })
        };
        // Joints turn and move; under a scale that differs along the axes the normal would
        // need more than this.
        let normal = along(vertex.normal, 0.0);
        let length = normal.iter().map(|c| c * c).sum::<f32>().sqrt();
        MeshVertex {
            pos: along(vertex.pos, 1.0),
            normal: if length > 0.0 {
                normal.map(|c| c / length)
            } else {
                vertex.normal
            },
            ..*vertex
        }
    });
    posed.collect()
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
        let world = self.world(|node| self.nodes[node].local());
        let mut model = Model {
            parts: Vec::new(),
            meshes: Vec::new(),
            textures: Vec::new(),
            nodes: self.nodes.clone(),
            roots: self.roots.clone(),
            skins: self.skins.clone(),
            animations: self.animations.clone(),
            skinned: Vec::new(),
            world: world.clone(),
        };
        // A mesh is made once however many nodes show it; a skinned one for each node, as
        // each is posed by itself.
        let mut shared: HashMap<(usize, usize), MeshId> = HashMap::new();
        // A base colour texture brings its normal map along, so each pair is a texture.
        let mut pairs: HashMap<(Option<usize>, Option<usize>), Option<TextureId>> = HashMap::new();
        for (node, world) in world.iter().enumerate() {
            let (Some(world), Some(mesh)) = (world, self.nodes[node].mesh) else {
                continue;
            };
            let skin = self.nodes[node]
                .skin
                .filter(|&skin| skin < self.skins.len());
            for (i, primitive) in self.meshes[mesh].iter().enumerate() {
                let mut make = |gfx: &mut Graphics| {
                    let made = gfx.create_mesh(&primitive.vertices, &primitive.indices);
                    model.meshes.push(made);
                    made
                };
                let skin = skin.filter(|_| !primitive.joints.is_empty());
                let mesh_id = match skin {
                    Some(_) => make(gfx),
                    None => *shared.entry((mesh, i)).or_insert_with(|| make(gfx)),
                };
                let m = &self.materials[primitive.material];
                let pair = (m.base_color_texture, m.normal_texture);
                let texture = *pairs
                    .entry(pair)
                    .or_insert_with(|| self.upload_pair(gfx, &mut model.textures, pair));
                let cutoff = match m.alpha {
                    AlphaMode::Mask(cutoff) => cutoff,
                    AlphaMode::Opaque | AlphaMode::Blend => 0.0,
                };
                if let Some(skin) = skin {
                    model.skinned.push(Skinned {
                        part: model.parts.len(),
                        skin,
                        vertices: primitive.vertices.clone(),
                        joints: primitive.joints.clone(),
                        weights: primitive.weights.clone(),
                    });
                }
                // The joints place a skinned mesh, not its node.
                let place = if skin.is_some() { identity() } else { *world };
                model.parts.push(Part {
                    node,
                    mesh: mesh_id,
                    material: material_of(gfx, m),
                    texture,
                    instance: MeshInstance::new(place, to_srgb(m.base_color)).with_params([
                        cutoff,
                        m.roughness,
                        m.metallic,
                        0.0,
                    ]),
                });
            }
        }
        model.pose(gfx);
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

    /// Index of the animation called `name`, for [`Self::animate`].
    pub fn animation(&self, name: &str) -> Option<usize> {
        let named = |a: &AnimationData| a.name.as_deref() == Some(name);
        self.animations.iter().position(named)
    }

    /// The names of the animations, by their index.
    pub fn animations(&self) -> impl Iterator<Item = Option<&str>> {
        self.animations.iter().map(|a| a.name.as_deref())
    }

    /// How long `animation` is, in seconds; 0 for one there is not.
    pub fn duration(&self, animation: usize) -> f32 {
        self.animations.get(animation).map_or(0.0, |a| a.duration)
    }

    /// Pose the model as `animation` has it at `time` seconds: nodes move their parts, and
    /// the joints of a skin move its vertices, which are worked out here and sent to the
    /// mesh. Nodes the animation does not name are as in the file. Before its first key and
    /// after its last the animation holds; for a loop pass
    /// `time % model.duration(animation)`. An unknown animation gives the pose of the file.
    ///
    /// The pose is the model's: every [`Self::draw`] of a frame shows the latest one. Upload
    /// the [`ModelData`] once more for a second character that moves by itself.
    pub fn animate(&mut self, gfx: &mut Graphics, animation: usize, time: f32) {
        let mut local: Vec<Local> = self
            .nodes
            .iter()
            .map(|n| (n.translation, n.rotation, n.scale))
            .collect();
        let channels = self
            .animations
            .get(animation)
            .map(|a| a.channels.as_slice());
        for channel in channels.unwrap_or_default() {
            if let Some(local) = local.get_mut(channel.node) {
                channel.apply(time, local);
            }
        }
        self.world = world(&self.nodes, &self.roots, |node| {
            let (t, r, s) = local[node];
            trs(t, r, s)
        });
        self.pose(gfx);
    }

    /// Where the node `node` ([`Self::node`]) is in the model as posed last, to hang something
    /// on it: multiply with the transform the model is drawn with. `None` for a node that
    /// is not in the scene.
    pub fn node_transform(&self, node: usize) -> Option<Mat4> {
        self.world.get(node).copied().flatten()
    }

    /// Index of the node called `name`.
    pub fn node(&self, name: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|n| n.name.as_deref() == Some(name))
    }

    /// Put the parts where [`Self::world`] has their nodes, and the vertices of the skinned
    /// ones where it has their joints.
    fn pose(&mut self, gfx: &mut Graphics) {
        let mut is_skinned = vec![false; self.parts.len()];
        for skinned in &self.skinned {
            is_skinned[skinned.part] = true;
            let skin_data = &self.skins[skinned.skin];
            let joints = skin_data.joints.iter().zip(&skin_data.inverse_bind);
            let matrices: Vec<Mat4> = joints
                .map(|(&joint, inverse_bind)| {
                    let now = self.world.get(joint).copied().flatten();
                    mul(&now.unwrap_or_else(identity), inverse_bind)
                })
                .collect();
            gfx.update_mesh(self.parts[skinned.part].mesh, &skin(skinned, &matrices));
        }
        for (part, _) in self.parts.iter_mut().zip(is_skinned).filter(|(_, s)| !s) {
            if let Some(world) = self.world.get(part.node).copied().flatten() {
                part.instance.model = world;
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

#[cfg(test)]
mod tests {
    use super::*;
    use game_toolkit_gfx::transform::translation;

    /// A vertex goes where its joints take it, by their weights; one without weights stays.
    #[test]
    fn skinned_vertices_follow_their_joints() {
        let vertex = |x: f32| MeshVertex::new([x, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let skinned = Skinned {
            part: 0,
            skin: 0,
            vertices: vec![vertex(1.0), vertex(2.0), vertex(3.0), vertex(4.0)],
            // The first joint alone, both by halves, the second with weights that add up to
            // 2, and none.
            joints: vec![[0, 0, 0, 0], [0, 1, 0, 0], [1, 1, 0, 0], [0, 0, 0, 0]],
            weights: vec![
                [1.0, 0.0, 0.0, 0.0],
                [0.5, 0.5, 0.0, 0.0],
                [1.0, 1.0, 0.0, 0.0],
                [0.0; 4],
            ],
        };
        // The first joint lifts by 2, the second turns a quarter about z (x to y).
        let half = std::f32::consts::FRAC_PI_4;
        let turn = trs([0.0; 3], [0.0, 0.0, half.sin(), half.cos()], [1.0; 3]);
        let posed = skin(&skinned, &[translation([0.0, 2.0, 0.0]), turn]);

        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(close(posed[0].pos, [1.0, 2.0, 0.0]), "{:?}", posed[0].pos);
        // Half of (2, 2, 0) and half of (0, 2, 0).
        assert!(close(posed[1].pos, [1.0, 2.0, 0.0]), "{:?}", posed[1].pos);
        assert!(close(posed[2].pos, [0.0, 3.0, 0.0]), "{:?}", posed[2].pos);
        assert!(
            close(posed[2].normal, [-1.0, 0.0, 0.0]),
            "{:?}",
            posed[2].normal
        );
        assert_eq!(posed[3], skinned.vertices[3]);
    }
}
