//! The color/resolve/depth views a render pass writes to for one frame.
//!
//! Centralizing attachment construction keeps the MSAA resolve and optional depth handling
//! in one place so every batcher's pass agrees on the targets.

use crate::timing::PassTimer;

/// Depth-stencil state for the built-in 2D pipelines: compatible with a depth attachment of
/// `format` but never testing or writing depth, so enabling a depth buffer leaves the 2D
/// painter's output unchanged. The 3D mesh pipelines use a real depth test instead.
pub(crate) fn no_write_depth(format: wgpu::TextureFormat) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format,
        depth_write_enabled: Some(false),
        depth_compare: Some(wgpu::CompareFunction::Always),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// Depth-stencil state for 3D meshes: nearer wins (`Less`, or `Greater` with reversed Z)
/// with depth writes on.
pub(crate) fn depth_test(format: wgpu::TextureFormat, reversed_z: bool) -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format,
        depth_write_enabled: Some(true),
        depth_compare: Some(if reversed_z {
            wgpu::CompareFunction::Greater
        } else {
            wgpu::CompareFunction::Less
        }),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    }
}

/// The value the scene depth is cleared to each frame: the far plane, `1.0`, or `0.0` with
/// reversed Z.
pub(crate) fn depth_clear(reversed_z: bool) -> f32 {
    if reversed_z { 0.0 } else { 1.0 }
}

/// Multisample state for `sample_count` samples (no alpha-to-coverage).
pub(crate) fn multisample(sample_count: u32) -> wgpu::MultisampleState {
    wgpu::MultisampleState {
        count: sample_count,
        mask: !0,
        alpha_to_coverage_enabled: false,
    }
}

/// Borrowed render targets for a frame: the color view drawn into, an optional MSAA resolve
/// target, and an optional depth view.
#[derive(Clone, Copy)]
pub(crate) struct Targets<'a> {
    /// The color attachment drawn into - the MSAA texture when multisampling, else the
    /// surface view.
    pub color: &'a wgpu::TextureView,
    /// `Some(surface)` when multisampling (the MSAA color resolves here), else `None`.
    pub resolve: Option<&'a wgpu::TextureView>,
    /// The depth attachment, when a depth buffer is configured.
    pub depth: Option<&'a wgpu::TextureView>,
}

impl<'a> Targets<'a> {
    pub fn color_attachment(
        &self,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> wgpu::RenderPassColorAttachment<'a> {
        wgpu::RenderPassColorAttachment {
            view: self.color,
            depth_slice: None,
            resolve_target: self.resolve,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        }
    }

    /// Begin a pass that loads these targets' colour and depth (resolving when multisampled),
    /// for the painter's 2D batchers. Every 2D pipeline uses the painter's sample count and
    /// a non-writing depth state for the same optional depth format, so one pass serves them
    /// all.
    ///
    /// The pass does not borrow `encoder` ([`wgpu::RenderPass::forget_lifetime`]): drop it
    /// before recording anything else on `encoder`, or wgpu reports a validation error.
    pub fn begin_load_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        label: &str,
        timer: &PassTimer,
    ) -> wgpu::RenderPass<'static> {
        encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(self.color_attachment(wgpu::LoadOp::Load))],
                depth_stencil_attachment: self.depth_attachment(wgpu::LoadOp::Load),
                occlusion_query_set: None,
                timestamp_writes: timer.writes(label),
                multiview_mask: None,
            })
            .forget_lifetime()
    }

    pub fn depth_attachment(
        &self,
        load: wgpu::LoadOp<f32>,
    ) -> Option<wgpu::RenderPassDepthStencilAttachment<'a>> {
        self.depth
            .map(|view| wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            })
    }
}
