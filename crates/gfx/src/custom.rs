//! Game-recorded passes interleaved with the painter's layers ([`Painter::custom`]).
//!
//! [`Painter::custom`]: crate::Painter::custom

use crate::hdr::Hdr;
use crate::scene_depth::{DepthResolve, depth_only};
use crate::target::{self, Targets};
use crate::timing::PassTimer;

/// A pass queued with [`Painter::custom`](crate::Painter::custom), run when its layer draws.
pub(crate) type CustomFn = Box<dyn FnOnce(&mut CustomPass<'_>)>;

/// Queued custom passes, in call order per layer.
#[derive(Default)]
pub(crate) struct CustomPasses {
    /// Queued passes. In call order until the first [`CustomPasses::take_layer`], which
    /// stably sorts them by descending layer so each layer is a contiguous run (call order
    /// kept) and the lowest layer sits at the tail, where taking it is a cheap truncate.
    pending: Vec<(i16, CustomFn)>,
    /// `pending` is sorted by descending layer; reset by [`CustomPasses::push`].
    sorted: bool,
}

impl CustomPasses {
    pub fn push(&mut self, layer: i16, f: CustomFn) {
        self.pending.push((layer, f));
        self.sorted = false;
    }

    pub fn collect_layers(&self, out: &mut Vec<i16>) {
        out.extend(self.pending.iter().map(|(layer, _)| *layer));
    }

    /// Take this layer's passes, in the order they were queued.
    ///
    /// Taking layers in ascending order (as the frame loop does) drains from the tail, so a
    /// frame costs one sort plus O(passes), not O(layers x passes).
    pub fn take_layer(&mut self, layer: i16) -> Vec<CustomFn> {
        if !self.sorted {
            self.pending.sort_by_key(|(l, _)| std::cmp::Reverse(*l));
            self.sorted = true;
        }

        let lo = self.pending.partition_point(|(l, _)| *l > layer);
        let hi = self.pending.partition_point(|(l, _)| *l >= layer);
        self.pending.drain(lo..hi).map(|(_, f)| f).collect()
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }

    /// No passes queued.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// What a [`Painter::custom`](crate::Painter::custom) closure gets: the frame's encoder and
/// the painter's render target at that point in the frame (the canvas, the window, or the
/// MSAA texture resolving into either).
///
/// With indexed colour on ([`Self::is_indexed`]) the target holds palette indices: return
/// `index_out(i)` from `INDEX_WGSL` (feature `indexed`) instead of a colour.
///
/// The easiest way to draw is [`Self::begin_render_pass`], which attaches the target the same
/// way the painter does (load, store, MSAA resolve, depth). Build the pipeline for it with
/// [`Self::format`], [`Self::multisample`] and [`Self::depth_stencil`], so it matches the
/// attachments whatever `AppConfig::msaa_samples` and `depth_format` are.
///
/// Pipelines you build here are bound by the device limits (`device.limits()`), e.g.
/// `max_storage_buffers_per_shader_stage` and `max_storage_buffer_binding_size`. Natively,
/// wgpu panics at pipeline creation when a shader goes over one. Raise the limits you need
/// with [`GraphicsConfig::required_limits`](crate::GraphicsConfig::required_limits).
///
/// For passes set up by hand, the target views are public fields next to [`Self::encoder`].
/// Borrow both at the same time:
///
/// ```no_run
/// use game_toolkit_gfx::{CustomPass, wgpu};
///
/// type View = wgpu::TextureView;
///
/// fn record(_: &mut wgpu::CommandEncoder, _: &View, _: Option<&View>) {}
///
/// fn draw(pass: &mut CustomPass<'_>) {
///     for _ in 0..2 {
///         record(pass.encoder, pass.view, pass.depth_view);
///     }
/// }
/// ```
pub struct CustomPass<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// The colour view drawn into: the MSAA texture when multisampling, else the canvas (or
    /// the window without one). A field, so it can be held while recording into
    /// [`Self::encoder`]; same as [`Self::view()`].
    pub view: &'a wgpu::TextureView,
    /// `Some(view)` when multisampling and the pass has to resolve the MSAA colour into it
    /// itself: a `Frame::custom` pass into the painter's target. `None` for a pass on a
    /// layer of the painter, whose samples the painter resolves once after all its passes,
    /// and for one into the open HDR scene, which are resolved when the scene is complete.
    /// Same as [`Self::resolve_target()`].
    pub resolve_target: Option<&'a wgpu::TextureView>,
    /// The depth view, when `AppConfig::depth_format` is set. Same as [`Self::depth_view()`].
    ///
    /// # Depth convention
    ///
    /// - Format: `AppConfig::depth_format` (see [`Self::depth_stencil`] for a matching
    ///   pipeline state).
    /// - Range `[0, 1]`. Standard Z (default): 0 is the near plane, 1 the far plane, cleared
    ///   to `1.0`, meshes test with `CompareFunction::Less`. Reversed Z
    ///   (`AppConfig::reversed_z`, see [`Self::reversed_z`]): 1 is the near plane, 0 the far
    ///   plane, cleared to `0.0`, meshes test with `CompareFunction::Greater`.
    /// - Cleared once per frame, before the first draw.
    /// - Meshes write depth. Transparent materials and
    ///   all 2D content do not write depth.
    /// - It holds the meshes drawn so far: in a `Painter::custom` pass the meshes of this
    ///   painter and earlier ones; in a `Frame::custom` pass everything queued before it.
    ///
    /// # Sampling
    ///
    /// With `AppConfig::msaa_samples == 1` the texture has `TEXTURE_BINDING`. Bind the view as
    /// `texture_2d<f32>` (`TextureSampleType::Float { filterable: false }`) and read the depth
    /// from `textureLoad(..).x`. This also works on WebGL2, where naga cannot translate
    /// `textureLoad` on a `texture_depth_2d`. With MSAA the texture is multisampled and not
    /// bindable: [`Self::sampled_depth`] gives a copy that is.
    ///
    /// Do not sample it in a pass that also attaches it, as [`Self::begin_render_pass`]
    /// does: wgpu rejects that. Use a compute pass, or a render pass on
    /// [`view`](field@Self::view) with no depth attachment and a pipeline with
    /// `depth_stencil: None`.
    ///
    /// The view is valid for this pass. A resize or canvas change recreates the texture, so
    /// build the bind group in the pass, or rebuild it when [`Self::size`] changes. For a
    /// format with stencil, bind a `TextureAspect::DepthOnly` view of
    /// `depth_view.texture()`.
    pub depth_view: Option<&'a wgpu::TextureView>,
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) sample_count: u32,
    pub(crate) depth_format: Option<wgpu::TextureFormat>,
    pub(crate) reversed_z: bool,
    pub(crate) size: [u32; 2],
    pub(crate) indexed: bool,
    pub(crate) camera3d: &'a wgpu::BindGroup,
    pub(crate) scene: &'a wgpu::BindGroup,
    pub(crate) timer: &'a PassTimer,
    /// What copies a multisampled depth buffer for [`Self::sampled_depth`], made when first
    /// asked for; `None` where such a buffer cannot be read (GL).
    pub(crate) depth_copy: Option<&'a mut Option<DepthResolve>>,
    /// The HDR scene, while this pass draws into it.
    pub(crate) hdr: Option<&'a Hdr>,
}

impl<'a> CustomPass<'a> {
    /// A render pass onto the pass's target (the HDR scene while it is open, see
    /// [`Self::format`], else the painter's target) that keeps what is already there (the clear
    /// colour and lower layers), with the MSAA resolve (where the pass has to do it, see
    /// [`Self::resolve_target`]) and the depth attachment the painter uses.
    pub fn begin_render_pass(&mut self, label: &str) -> wgpu::RenderPass<'_> {
        self.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(self.targets().color_attachment(wgpu::LoadOp::Load))],
            depth_stencil_attachment: self.targets().depth_attachment(wgpu::LoadOp::Load),
            occlusion_query_set: None,
            timestamp_writes: self.timer.writes(label),
            multiview_mask: None,
        })
    }

    /// The `timestamp_writes` for a render pass set up by hand, so it shows up under `label` in
    /// `Graphics::take_pass_timings` like those of [`Self::begin_render_pass`]. `None` while
    /// pass timing is off or this frame is not measured.
    /// Ask only for a pass you then begin: every call takes one of the frame's slots.
    pub fn pass_timestamps(&self, label: &str) -> Option<wgpu::RenderPassTimestampWrites<'a>> {
        self.timer.writes(label)
    }

    /// The colour view drawn into: the MSAA texture when multisampling, else the canvas (or
    /// the window without one). For passes set up by hand; see [`Self::resolve_target`].
    pub fn view(&self) -> &wgpu::TextureView {
        self.view
    }

    /// `Some(view)` when multisampling and this pass has to resolve the MSAA colour into it;
    /// see the [`resolve_target`](field@Self::resolve_target) field.
    pub fn resolve_target(&self) -> Option<&wgpu::TextureView> {
        self.resolve_target
    }

    /// The depth view, when `AppConfig::depth_format` is set. Bindable without MSAA; see the
    /// [`depth_view`](field@Self::depth_view) field for the depth convention and sampling.
    pub fn depth_view(&self) -> Option<&wgpu::TextureView> {
        self.depth_view
    }

    /// The target's colour format: `HDR_FORMAT` for a `Frame::custom` pass into the open HDR
    /// scene, else sRGB (see `Graphics::surface_format`).
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// The depth buffer of this pass's target as a texture the pass can read, with any sample
    /// count: for soft particles, water that fades at the shore, decals. It holds what
    /// [`depth_view`](field@Self::depth_view) holds: the meshes drawn so far. (A pass on a
    /// painter's layer comes after the HDR scene; with `Graphics::set_scene_scale` that scene
    /// has a depth buffer of its own size, and the painter's holds only the meshes drawn after
    /// it. Read the scene's depth in a `Frame::custom` pass into the scene.) `None` without
    /// `AppConfig::depth_format`, and with MSAA on the GL backend (WebGL2).
    ///
    /// Bind it as `texture_2d<f32>` (`TextureSampleType::Float { filterable: false }`) and
    /// read `textureLoad(..).x`, in the depth convention of
    /// [`depth_view`](field@Self::depth_view); it is as large as the target.
    ///
    /// With MSAA it is a copy of the first sample of each pixel, made by a pass over the
    /// target at each call: ask once per pass and keep the view. The pass may attach the
    /// depth buffer too. Without MSAA it is the depth buffer itself, at no cost, and the
    /// pass that reads it must not attach it (see [`depth_view`](field@Self::depth_view)).
    pub fn sampled_depth(&mut self) -> Option<wgpu::TextureView> {
        let depth = self.depth_view?;
        if self.sample_count == 1 {
            return Some(depth_only(depth));
        }
        let size = depth.texture().size();
        let copy = self.depth_copy.as_mut()?;
        let copy = copy.get_or_insert_with(|| DepthResolve::new(self.device));
        let size = [size.width, size.height];
        Some(
            copy.run(self.device, self.encoder, depth, size, self.timer)
                .clone(),
        )
    }

    /// The colours of the HDR scene as drawn so far, as a texture this pass can read while
    /// it draws into the scene: for refraction (water, glass, heat haze). `Some` only for a
    /// `Frame::custom` pass into the open HDR scene ([`Self::format`] is `HDR_FORMAT`).
    ///
    /// It is as large as the target ([`Self::size`]), in linear light, filterable. Each call
    /// costs a resolve of the samples (with MSAA) or a copy of the scene, and shows what was
    /// drawn before it: ask once per pass and keep the view.
    pub fn sampled_scene(&mut self) -> Option<wgpu::TextureView> {
        let hdr = self.hdr?;
        Some(hdr.scene_so_far(self.device, self.encoder, self.timer))
    }

    /// Multisample state matching the target, for the pipeline.
    pub fn multisample(&self) -> wgpu::MultisampleState {
        target::multisample(self.sample_count)
    }

    /// Depth-stencil state matching the target, for the pipeline: `None` without a depth
    /// buffer, else one that neither tests nor writes depth (like the painter's 2D layers).
    pub fn depth_stencil(&self) -> Option<wgpu::DepthStencilState> {
        self.depth_format.map(target::no_write_depth)
    }

    /// Whether the depth is reversed (`AppConfig::reversed_z`): 1 at the near plane, 0 at the
    /// far plane, nearer wins with `Greater`. Else 0 near, 1 far, `Less`. The
    /// [`camera3d_bind_group`](Self::camera3d_bind_group) projects to match.
    pub fn reversed_z(&self) -> bool {
        self.reversed_z
    }

    /// Whether the target holds palette indices (indexed colour is on) rather than colours.
    pub fn is_indexed(&self) -> bool {
        self.indexed
    }

    /// The bind group with `Graphics::camera3d`'s `view_proj` (layout:
    /// `Graphics::camera_bind_group_layout`), so a pass can draw in the toolkit's 3D view.
    pub fn camera3d_bind_group(&self) -> &wgpu::BindGroup {
        self.camera3d
    }

    /// The bind group with `Graphics::lights` (layout: `Graphics::scene_bind_group_layout`),
    /// for shaders lit like the toolkit's meshes; see `SCENE_WGSL`.
    pub fn scene_bind_group(&self) -> &wgpu::BindGroup {
        self.scene
    }

    /// The views as the painter's [`Targets`], to build attachments from.
    fn targets(&self) -> Targets<'a> {
        Targets {
            color: self.view,
            resolve: self.resolve_target,
            depth: self.depth_view,
        }
    }

    /// Size of the target in pixels: the virtual resolution, else the window's size.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    /// Records its id into the shared log when dropped, so a test can see pass order
    /// without a GPU to run the passes on.
    struct DropTag(u32, Rc<RefCell<Vec<u32>>>);

    impl Drop for DropTag {
        fn drop(&mut self) {
            self.1.borrow_mut().push(self.0);
        }
    }

    /// A pass that only carries a [`DropTag`].
    fn tagged(id: u32, log: &Rc<RefCell<Vec<u32>>>) -> CustomFn {
        let tag = DropTag(id, Rc::clone(log));
        Box::new(move |_| drop(tag))
    }

    /// Drop the passes `take_layer` returns, in order, and return the ids they logged.
    fn take(passes: &mut CustomPasses, layer: i16, log: &Rc<RefCell<Vec<u32>>>) -> Vec<u32> {
        drop(passes.take_layer(layer));
        log.borrow_mut().drain(..).collect()
    }

    #[test]
    fn take_layer_returns_each_layer_in_call_order() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut passes = CustomPasses::default();
        for (id, layer) in [(1, 2), (2, -1), (3, 2), (4, 0), (5, -1)] {
            passes.push(layer, tagged(id, &log));
        }

        assert_eq!(take(&mut passes, -1, &log), [2, 5]);
        assert_eq!(take(&mut passes, 0, &log), [4]);
        assert_eq!(take(&mut passes, 1, &log), [0u32; 0]);
        assert_eq!(take(&mut passes, 2, &log), [1, 3]);
        assert!(passes.is_empty());
    }

    #[test]
    fn take_layer_works_out_of_order_and_after_more_pushes() {
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut passes = CustomPasses::default();
        passes.push(0, tagged(1, &log));
        passes.push(3, tagged(2, &log));

        assert_eq!(take(&mut passes, 3, &log), [2]);
        passes.push(0, tagged(3, &log));
        assert_eq!(take(&mut passes, 0, &log), [1, 3]);
        assert!(passes.is_empty());
    }
}
