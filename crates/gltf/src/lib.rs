//! glTF 2.0 models for the toolkit.
//!
//! A file is read in two steps, so the first needs no GPU:
//!
//! - [`ModelData::from_slice`] reads a `.glb`, or a `.gltf` whose buffers and images are
//!   embedded as `data:` URIs, into plain data: vertices, pixels, materials and the nodes
//!   that place them. Natively, [`ModelData::from_path`] also follows a `.gltf`'s references
//!   to files beside it.
//! - [`ModelData::upload`] makes the meshes, textures and materials of it and gives a
//!   [`Model`], which [`Model::draw`] draws wherever a transform puts it.
//!
//! The toolkit prelude's `ctx.load_gltf(..)` does both from the asset root, on every platform.
//!
//! What is read: triangle meshes with positions, normals (made up where missing), the first
//! UV set and vertex colours; the node hierarchy of the default scene; and of each material
//! the base colour factor and texture, the normal map, the alpha mode and cutoff,
//! `doubleSided`, and metallic and roughness as factors. The lighting is the toolkit's, not
//! physically based: roughness sets the size of the highlight, and metallic tints it and
//! dims the diffuse light (there are no surroundings for a metal to mirror). Emission,
//! occlusion, the metallic-roughness texture, other UV sets, cameras and lights are left out.
//!
//! Animations move, turn and scale nodes, and skins move the vertices of a mesh with their
//! joints: [`Model::animate`] poses the model at a time of one. The vertices of a skinned
//! mesh are worked out on the CPU and sent to its mesh, so shadows, culling and every
//! material follow the pose. Linear and stepped keys are played as they are, cubic splines
//! as straight lines between their values; morph targets are not read.
//!
//! The dependency runs one way: this crate depends on `game-toolkit-gfx`, never the reverse.

#![forbid(unsafe_code)]

mod data;
mod model;
// The tests draw headless and wait for the GPU, which a browser cannot.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

pub use data::{
    AlphaMode, AnimationData, ChannelData, MaterialData, ModelData, NodeData, PrimitiveData,
    SkinData, TextureData, Values,
};
pub use model::{Model, Part};
