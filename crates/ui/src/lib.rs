//! Egui integration for the toolkit. Use for debug overlays, level inspectors, tweak sliders.
//!
//! Wire it into your game by:
//! 1. construct [`Ui::new`] once in `Game::init`,
//! 2. call [`Ui::on_window_event`] from `Game::event` (you need to forward the raw winit event;
//!    use `raw_event_passthrough` or pull the event from `GameEvent` in your own routing),
//! 3. call [`Ui::run`] inside `Game::render`, passing a closure that builds the UI.
//!
//! Natively, screen readers can read and operate the widgets (through
//! [AccessKit](https://accesskit.dev)) of the first `Ui` of the window. Widgets you paint
//! yourself have to report what they are with `Response::widget_info`. In the browser nothing is
//! announced: AccessKit has no web backend, so the page only shows a canvas.

#![forbid(unsafe_code)]

use std::sync::Arc;

use anyhow::Result;
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use egui_winit::State;
use winit::window::Window;

pub use egui;

pub struct Ui {
    pub ctx: egui::Context,
    state: State,
    renderer: Renderer,
    window: Arc<Window>,
    /// What screen readers ask of the window; `None` if another `Ui` has the window's adapter.
    #[cfg(not(target_arch = "wasm32"))]
    accesskit_events: Option<std::sync::mpsc::Receiver<egui_winit::accesskit_winit::WindowEvent>>,
}

impl Ui {
    pub fn new(gfx: &game_toolkit_gfx::Graphics) -> Result<Self> {
        let window = gfx.window().clone();
        let ctx = egui::Context::default();
        let viewport_id = ctx.viewport_id();
        let scale = Some(window.scale_factor() as f32);
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut state = State::new(ctx.clone(), viewport_id, window.as_ref(), scale, None, None);
        #[cfg(not(target_arch = "wasm32"))]
        let accesskit_events = gfx.take_accesskit().map(|accesskit| {
            state.accesskit = Some(accesskit.adapter);
            accesskit.events
        });
        let renderer = Renderer::new(
            gfx.device(),
            // egui outputs gamma-space colours; an sRGB target would encode them twice.
            gfx.overlay_format(),
            RendererOptions::default(),
        );
        Ok(Self {
            ctx,
            state,
            renderer,
            window,
            #[cfg(not(target_arch = "wasm32"))]
            accesskit_events,
        })
    }

    /// Serve what screen readers asked for since the last frame. egui describes its widgets only
    /// while one is listening.
    #[cfg(not(target_arch = "wasm32"))]
    fn answer_screen_reader(&mut self) {
        use egui_winit::accesskit_winit::WindowEvent;
        for event in self.accesskit_events.iter().flat_map(|e| e.try_iter()) {
            match event {
                WindowEvent::InitialTreeRequested => self.ctx.enable_accesskit(),
                WindowEvent::ActionRequested(request) => {
                    self.state.on_accesskit_action_request(request);
                }
                WindowEvent::AccessibilityDeactivated => self.ctx.disable_accesskit(),
            }
        }
    }

    /// Forward a raw winit `WindowEvent` to egui-winit. Call this from your `Game::event`
    /// implementation. Returns whether egui consumed the event (i.e. the game should ignore it).
    pub fn on_window_event(&mut self, event: &winit::event::WindowEvent) -> bool {
        let response = self.state.on_window_event(&self.window, event);
        response.consumed
    }

    /// Build, tessellate and render an egui frame on top of `frame`'s render target.
    /// `build` is the user's `|ctx: &egui::Context| { ... }` closure.
    pub fn run<F>(
        &mut self,
        gfx: &mut game_toolkit_gfx::Graphics,
        frame: &mut game_toolkit_gfx::Frame,
        build: F,
    ) where
        F: FnMut(&egui::Context),
    {
        // Make sure prior 2D layers were submitted.
        gfx.flush_pending(frame);

        #[cfg(not(target_arch = "wasm32"))]
        self.answer_screen_reader();
        let raw_input = self.state.take_egui_input(&self.window);
        // `run_pass` (not `run_ui`): our public API hands users the `Context` so they can open
        // windows / panels rather than editing a single root `Ui`.
        let full_output = self.ctx.run_pass(raw_input, build);
        // egui asserts (debug builds) that every texture delta is consumed before the
        // `TexturesDelta` drops, so own it and drain it below rather than borrowing.
        let mut textures_delta = full_output.textures_delta;
        self.state
            .handle_platform_output(&self.window, full_output.platform_output);

        let pixels_per_point = self.ctx.pixels_per_point();
        let clipped = self.ctx.tessellate(full_output.shapes, pixels_per_point);
        let (w, h) = gfx.window_size();
        let screen = ScreenDescriptor {
            size_in_pixels: [w, h],
            pixels_per_point,
        };

        // A texture can receive several deltas per frame; apply them in order.
        for (id, image_deltas) in textures_delta.set.drain() {
            for image_delta in &image_deltas {
                self.renderer
                    .update_texture(gfx.device(), gfx.queue(), id, image_delta);
            }
        }

        let (view, encoder) = frame.overlay_view_and_encoder();
        let extra_cmds =
            self.renderer
                .update_buffers(gfx.device(), gfx.queue(), encoder, &clipped, &screen);
        if !extra_cmds.is_empty() {
            gfx.queue().submit(extra_cmds);
        }

        {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui.pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: gfx.pass_timestamps("egui.pass"),
                    multiview_mask: None,
                })
                .forget_lifetime();
            self.renderer.render(&mut pass, &clipped, &screen);
        }

        for id in textures_delta.free.drain() {
            self.renderer.free_texture(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    /// egui takes emoji and most of its icons from fonts it ships behind a feature of their
    /// own; without that feature they show as boxes.
    #[test]
    fn egui_has_its_emoji_and_icon_fonts() {
        let fonts = egui::FontDefinitions::default();
        for font in ["NotoEmoji-Regular", "emoji-icon-font"] {
            assert!(fonts.font_data.contains_key(font), "{font} is missing");
        }
    }
}
