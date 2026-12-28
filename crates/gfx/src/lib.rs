//! Graphics subsystem: wgpu init, 2D sprite batcher, primitives, text, tilemap, painter API.

#![forbid(unsafe_code)]

#[cfg(all(feature = "accesskit", not(target_arch = "wasm32")))]
mod accesskit;
mod bitmap_font;
mod camera;
mod camera3d;
mod canvas;
mod casters;
mod clusters;
mod color;
mod config;
#[cfg(feature = "crt")]
mod crt;
mod custom;
mod draw;
mod frame;
mod frustum;
#[cfg(all(test, feature = "indexed", not(target_arch = "wasm32")))]
mod gpu_tests;
mod graphics;
mod hdr;
mod ibl;
#[cfg(feature = "indexed")]
mod indexed;
mod lights;
mod lines;
mod material;
mod mesh;
mod motion;
mod occlusion;
mod painter;
mod post;
mod primitives;
mod probes;
mod scene_depth;
mod scene_view;
mod setters;
mod shadow;
mod shapes;
mod sky;
mod sprite;
mod target;
mod text;
mod texture;
mod tilemap;
mod timing;
pub mod transform;
#[cfg(feature = "vector")]
mod vector;

/// Re-export so downstream crates can name wgpu types (e.g. `wgpu::TextureFormat` for a
/// depth format) without adding their own wgpu dependency or risking a version mismatch.
pub use wgpu;

/// Re-export of the vello vector renderer (feature `vector`), so callers can build a
/// `vello::Scene` for [`Painter::vector`].
#[cfg(feature = "vector")]
pub use vello;

#[cfg(all(feature = "accesskit", not(target_arch = "wasm32")))]
pub use accesskit::AccessKit;
pub use bitmap_font::{BitmapFont, Glyph, GridLayout};
pub use camera::Camera2D;
pub use camera3d::{Camera, Camera3D, Ray};
pub use canvas::{CanvasRect, ScaleFilter, ScaleMode};
pub use color::{Color, Layer};
pub use config::{
    DeviceFactory, DeviceHook, DeviceRequirementsError, GraphicsConfig, InstanceFactory,
    MissingLimit,
};
#[cfg(feature = "crt")]
pub use crt::{BloomSource, CrtBeam, CrtEffect, CrtMask, CrtSettings, CrtSource};
pub use custom::CustomPass;
pub use draw::{RectDraw, SpriteDraw, TextDraw};
pub use frame::Frame;
pub use graphics::Graphics;
pub use hdr::{AutoExposure, HDR_FORMAT, Tonemap, TonemapCurve};
pub use ibl::{Environment, EnvironmentId};
#[cfg(feature = "indexed")]
pub use indexed::{
    INDEX_WGSL, IndexedImage, MAX_PALETTE_CYCLES, PALETTE_ROWS, Palette, PaletteCycle,
    PaletteCycleId,
};
pub use lights::{
    DirectionalLight, DirectionalShadow, Fog, HeightFog, Lights, MAX_DIRECTIONAL_SHADOWS,
    MAX_POINT_LIGHTS, MAX_POINT_SHADOWS, PointLight, PointShadow, SCENE_WGSL, Sky, SpotCone,
};
pub use material::{
    InstanceSetId, MATERIAL_NORMAL_MAP_WGSL, MATERIAL_SURFACE_MAP_WGSL, MATERIAL_TEXTURE_WGSL,
    MATERIAL_WGSL, MaterialBlend, MaterialDesc, MaterialId,
};
pub use mesh::{MESH_WGSL, MeshBuffers, MeshId, MeshIndex, MeshInstance, MeshSlice, MeshVertex};
pub use motion::{MOTION_WGSL, MotionPass};
pub use occlusion::Occlusion;
pub use painter::Painter;
pub use post::{
    BAYER_WGSL, PostEffect, PostEffectId, PostGlobals, PostPass, PostStage, SHADER_PRELUDE,
    SceneCamera, ShaderEffect,
};
pub use primitives::CircleInstance;
pub use probes::{MAX_PROBES, PROBE_TRACING, ProbeVolume};
pub use scene_view::{ScenePainter, SceneView};
pub use shadow::ShadowCast;
pub use sprite::{BlendMode, SpriteInstance};
pub use text::{Align, UiFont};
pub use texture::{Texture, TextureArrayId, TextureFilter, TextureId, TextureWrap};
pub use tilemap::Tilemap;
pub use timing::PassTiming;
pub use transform::Mat4;
