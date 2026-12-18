//! `ctx.load_gltf(..)`: asset-root loading for glTF models, on every platform.
//!
//! Lives here rather than in core because core must not depend on the glTF crate.

use std::path::Path;

use anyhow::{Context as _, Result};
use game_toolkit_core::Context;
use game_toolkit_gltf::{Model, ModelData};

/// Load glTF models through [`Context::assets`], so the same call works natively and on the
/// web (where assets are preloaded into memory).
pub trait LoadGltf {
    /// Load a `.glb` or `.gltf` from the asset root and make its meshes, textures and
    /// materials. A `.gltf` that refers to files beside it loads natively only: on the web
    /// (and for a file held in memory) it has to be a `.glb`, or have everything embedded.
    fn load_gltf(&mut self, rel: impl AsRef<Path>) -> Result<Model>;
}

impl LoadGltf for Context {
    fn load_gltf(&mut self, rel: impl AsRef<Path>) -> Result<Model> {
        let rel = rel.as_ref();
        #[cfg(not(target_arch = "wasm32"))]
        if !self.assets.is_loaded(rel) {
            let data = ModelData::from_path(self.assets.resolve(rel))?;
            self.assets.check_web_listed(rel);
            return Ok(data.upload(&mut self.gfx));
        }
        let bytes = self.assets.read(rel)?;
        let data =
            ModelData::from_slice(&bytes).with_context(|| format!("loading {}", rel.display()))?;
        Ok(data.upload(&mut self.gfx))
    }
}
