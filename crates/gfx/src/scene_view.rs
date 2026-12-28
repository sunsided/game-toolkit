//! Scene views: the 3D scene drawn from another camera into a texture.

use crate::camera3d::Camera3D;
use crate::color::Color;
use crate::frame::Frame;
use crate::graphics::Graphics;
use crate::material::{InstanceSetId, MaterialId};
use crate::mesh::{MeshId, MeshInstance};
use crate::target::Targets;
use crate::texture::TextureId;
use crate::transform::Mat4;

/// A texture that meshes are drawn into from a camera of their own: what a portal, a mirror or
/// a monitor in the scene shows. Made by
/// [`Graphics::create_scene_view`](crate::Graphics::create_scene_view), drawn into through
/// [`Frame::scene_view`](crate::Frame::scene_view).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SceneView(pub(crate) TextureId);

impl SceneView {
    /// The texture the view is drawn into, for
    /// [`Painter::mesh_textured`](crate::Painter::mesh_textured) and sprites. It holds linear
    /// colour in [`Graphics::scene_format`](crate::Graphics::scene_format): with HDR on, the
    /// light before the tonemap, so a material that shows it in the scene returns the sample
    /// as it is. It is sampled like every texture: nearest, until
    /// [`Graphics::set_texture_filter`](crate::Graphics::set_texture_filter) says
    /// [`TextureFilter::Linear`](crate::TextureFilter::Linear).
    pub fn texture(self) -> TextureId {
        self.0
    }
}

/// What a [`SceneView`] draws into. The resolved colour is the texture of the same id in the
/// texture registry.
pub(crate) struct ViewTargets {
    pub size: [u32; 2],
    /// What the samples resolve into, or what is drawn into without MSAA.
    pub resolved: wgpu::TextureView,
    pub msaa: Option<wgpu::TextureView>,
    pub depth: Option<wgpu::TextureView>,
}

impl ViewTargets {
    /// The attachments of the view's passes; the last one resolves the samples.
    pub fn targets(&self, resolve: bool) -> Targets<'_> {
        match &self.msaa {
            Some(msaa) => Targets {
                color: msaa,
                resolve: resolve.then_some(&self.resolved),
                depth: self.depth.as_ref(),
            },
            None => Targets {
                color: &self.resolved,
                resolve: None,
                depth: self.depth.as_ref(),
            },
        }
    }
}

/// Queues meshes for a [`SceneView`]; they are drawn into it when this drops. See
/// [`Frame::scene_view`](crate::Frame::scene_view).
pub struct ScenePainter<'a> {
    frame: &'a mut Frame,
    gfx: &'a mut Graphics,
    view: SceneView,
    camera: Camera3D,
    clear: [f32; 4],
}

impl<'a> ScenePainter<'a> {
    pub(crate) fn new(
        frame: &'a mut Frame,
        gfx: &'a mut Graphics,
        view: SceneView,
        camera: Camera3D,
    ) -> Self {
        let clear = frame.clear_color;
        Self {
            frame,
            gfx,
            view,
            camera,
            clear,
        }
    }

    /// The colour the view is cleared to before its meshes are drawn. Without this it is the
    /// frame's clear colour as it is now: what an earlier [`Painter::clear`](crate::Painter::clear)
    /// of this frame set, else black.
    pub fn clear(&mut self, color: impl Into<Color>) {
        self.clear = color.into().to_array();
    }

    /// Like [`Painter::mesh`](crate::Painter::mesh), into the view.
    pub fn mesh(&mut self, mesh: MeshId, model: Mat4, color: impl Into<Color>) {
        self.gfx
            .draw_mesh(mesh, MeshInstance::new(model, color.into().to_array()));
    }

    /// Like [`Painter::mesh_ex`](crate::Painter::mesh_ex), into the view.
    pub fn mesh_ex(&mut self, mesh: MeshId, instance: MeshInstance, material: MaterialId) {
        self.gfx.draw_mesh_with(mesh, instance, material);
    }

    /// Like [`Painter::instances`](crate::Painter::instances), into the view: the set is left
    /// out where this view's camera cannot see it. One that samples the view's own texture is
    /// skipped.
    pub fn instances(&mut self, set: InstanceSetId) {
        self.gfx.draw_instance_set(set);
    }

    /// Like [`Painter::instances_indirect`](crate::Painter::instances_indirect), into the view.
    /// Records culled for the main camera miss what only this view sees: give it its own.
    pub fn instances_indirect(&mut self, set: InstanceSetId, records: &wgpu::Buffer, count: u32) {
        self.gfx.draw_instance_set_indirect(set, records, count);
    }

    /// Like [`Painter::mesh_textured`](crate::Painter::mesh_textured), into the view. A draw
    /// that samples the view's own texture is skipped: a texture cannot be read while it is
    /// drawn into. Another view's texture is fine, once that view is drawn.
    pub fn mesh_textured(
        &mut self,
        mesh: MeshId,
        instance: MeshInstance,
        material: MaterialId,
        texture: TextureId,
    ) {
        self.gfx
            .draw_mesh_textured(mesh, instance, material, texture);
    }

    /// Like [`Painter::billboard`](crate::Painter::billboard), into the view: it faces the
    /// view's camera.
    pub fn billboard(
        &mut self,
        texture: TextureId,
        center: [f32; 3],
        size: [f32; 2],
        color: impl Into<Color>,
    ) {
        self.gfx.draw_billboard(texture, center, size, color.into());
    }
}

impl Drop for ScenePainter<'_> {
    fn drop(&mut self) {
        self.gfx
            .flush_view(self.frame, self.view, &self.camera, self.clear);
    }
}
