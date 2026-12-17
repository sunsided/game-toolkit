use crate::graphics::Graphics;
use crate::painter::Painter;
use crate::shadow::{ShadowCast, ShadowState};

pub struct Frame {
    pub(crate) encoder: Option<wgpu::CommandEncoder>,
    pub(crate) view: wgpu::TextureView,
    /// The window's view in [`Graphics::overlay_format`].
    pub(crate) overlay_view: wgpu::TextureView,
    pub(crate) surface_texture: Option<wgpu::SurfaceTexture>,
    /// The virtual-resolution canvas the painter draws into, if any.
    pub(crate) canvas: Option<wgpu::TextureView>,
    /// Size of `canvas`, and whether it is a virtual-resolution canvas (else window-sized).
    pub(crate) canvas_size: [u32; 2],
    pub(crate) canvas_virtual: bool,
    pub clear_color: [f32; 4],
    pub(crate) flushed: bool,
    /// Whether 3D still draws into the HDR target: until the first 2D content or the end of
    /// the frame tonemaps it into the painter's target.
    pub(crate) scene_open: bool,
    /// How far this frame's shadow maps are.
    pub(crate) shadows: ShadowState,
    /// Whether the canvas has been scaled onto the window this frame.
    pub(crate) composited: bool,
    /// Whether indexed colour was on when the frame began (the canvas holds indices).
    pub(crate) indexed: bool,
}

impl Frame {
    /// Begin a 2D rendering pass. Returns a [`Painter`] that flushes on drop.
    pub fn painter<'a>(&'a mut self, gfx: &'a mut Graphics) -> Painter<'a> {
        Painter::new(self, gfx)
    }

    /// Record your own GPU work now, on the painter's target, on top of what painters drew so
    /// far this frame (it flushes them first) and under what later painters draw. Unlike
    /// [`Painter::custom`](crate::Painter::custom) the closure runs right away and may borrow,
    /// so a long-lived renderer can draw with `&mut self`:
    ///
    /// ```ignore
    /// frame.custom(&mut ctx.gfx, |pass| self.renderer.draw(pass));
    /// let mut p = frame.painter(&mut ctx.gfx); // HUD on top
    /// ```
    pub fn custom(&mut self, gfx: &mut Graphics, f: impl FnOnce(&mut crate::CustomPass<'_>)) {
        gfx.custom_now(self, f);
    }

    /// Draw your own shadow casters: `f` runs right away, once for each shadow map of
    /// [`Graphics::lights`] (one per area of the directional light, six per point light with a
    /// shadow; never without any). Meshes drawn later this frame join them in the maps, and
    /// everything drawn later is shaded with both.
    ///
    /// Call it before the frame's first meshes are drawn, that is before any painter that draws
    /// meshes is dropped. After that it is too late: it logs an error and does nothing.
    ///
    /// ```ignore
    /// frame.cast_shadows(&mut ctx.gfx, |cast| self.renderer.draw_shadow(cast));
    /// frame.painter(&mut ctx.gfx).mesh(self.ground, model, Color::WHITE);
    /// frame.custom(&mut ctx.gfx, |pass| self.renderer.draw(pass));
    /// ```
    pub fn cast_shadows(&mut self, gfx: &mut Graphics, f: impl FnMut(&mut ShadowCast<'_>)) {
        gfx.cast_shadows(self, f);
    }

    pub fn encoder_mut(&mut self) -> Option<&mut wgpu::CommandEncoder> {
        self.encoder.as_mut()
    }

    /// The window's (surface's) view. With a virtual resolution the painter draws into the
    /// canvas instead ([`Self::target_view`]), which is scaled onto this view by
    /// [`Graphics::flush_pending`] or at the end of the frame.
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// The view the painter draws into: the virtual-resolution canvas when one is set, else
    /// the window's view.
    ///
    /// With indexed colour on ([`Self::target_is_indexed`]) this is the index canvas: it holds
    /// palette indices, not colours. Write them with `index_out` from
    /// `INDEX_WGSL` (feature `indexed`); an RGBA pass would write meaningless indices. Colour
    /// effects belong in a [`PostEffect`](crate::PostEffect), which sees the resolved colours.
    pub fn target_view(&self) -> &wgpu::TextureView {
        self.canvas.as_ref().unwrap_or(&self.view)
    }

    /// Whether [`Self::target_view`] holds palette indices (indexed colour was on when the
    /// frame began) rather than colours. Always `false` without the `indexed` feature.
    pub fn target_is_indexed(&self) -> bool {
        self.indexed
    }

    /// Split borrow of the view and encoder so overlays (egui, custom passes) can record
    /// into the same frame without fighting the borrow checker.
    pub fn view_and_encoder(&mut self) -> (&wgpu::TextureView, &mut wgpu::CommandEncoder) {
        (
            &self.view,
            self.encoder
                .as_mut()
                .expect("frame encoder taken/dropped before view_and_encoder"),
        )
    }

    /// Like [`Self::view_and_encoder`], but the window's view is in
    /// [`Graphics::overlay_format`] (non-sRGB): what the pass writes is stored as is, not
    /// sRGB-encoded. For overlays that output gamma-space colours (egui), which the sRGB view
    /// would encode a second time.
    ///
    /// Record overlays after [`Graphics::flush_pending`]: with a canvas, scaling it onto the
    /// window clears this view, so anything drawn into it before the flush is lost. With MSAA,
    /// record them after the frame's last painter (and custom pass) too: each painter pass
    /// resolves the whole multisampled texture over the window, erasing overlays drawn on it.
    pub fn overlay_view_and_encoder(&mut self) -> (&wgpu::TextureView, &mut wgpu::CommandEncoder) {
        (
            &self.overlay_view,
            self.encoder
                .as_mut()
                .expect("frame encoder taken/dropped before overlay_view_and_encoder"),
        )
    }
}
