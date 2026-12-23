use std::collections::HashMap;

use glyphon::{
    Attrs, Buffer, Cache, Color, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport,
};

/// Generic font family [`Painter::text`](crate::Painter::text) shapes with. Resolved by the
/// platform's font system (fontconfig/CoreText/DirectWrite natively; the bundled DejaVu Sans on
/// the web, where all three are the same face). Set it with
/// [`Graphics::set_ui_font`](crate::Graphics::set_ui_font).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiFont {
    /// Proportional sans-serif (the default).
    #[default]
    SansSerif,
    /// Proportional serif.
    Serif,
    /// Fixed-width.
    Monospace,
}

impl UiFont {
    fn family(self) -> Family<'static> {
        match self {
            Self::SansSerif => Family::SansSerif,
            Self::Serif => Family::Serif,
            Self::Monospace => Family::Monospace,
        }
    }
}

#[derive(Clone)]
struct Queued {
    text: String,
    left: f32,
    top: f32,
    size_px: f32,
    color: [u8; 4],
    /// `None` draws above every layer (`Painter::text`), `Some` sorts with the 2D layers.
    layer: Option<i16>,
}

/// Horizontal alignment of text relative to its anchor point, for
/// [`crate::TextDraw::align`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    /// The anchor is the text's left edge (default).
    #[default]
    Left,
    /// The anchor is the text's horizontal center.
    Center,
    /// The anchor is the text's right edge.
    Right,
}

impl Align {
    /// How far left of the anchor the text starts, as a fraction of its width.
    pub(crate) fn factor(self) -> f32 {
        match self {
            Self::Left => 0.0,
            Self::Center => 0.5,
            Self::Right => 1.0,
        }
    }
}

/// A shaped `cosmic_text::Buffer` kept across frames, tagged with the frame it was last
/// drawn on so stale entries can be evicted.
struct CachedBuffer {
    buffer: Buffer,
    last_used: u64,
}

/// Drop cached buffers untouched for this many frames (~4s at 60fps). Bounds memory when
/// text changes every frame (e.g. a live counter) without thrashing steady-state HUD text.
const EVICT_AFTER_FRAMES: u64 = 240;

pub(crate) struct TextSystem {
    font_system: FontSystem,
    swash_cache: SwashCache,
    #[allow(dead_code)]
    cache: Cache,
    atlas: TextAtlas,
    viewport: Viewport,
    /// One renderer per text layer (`None` = above all layers): glyphon draws everything a
    /// renderer prepared in one call, so each layer needs its own vertex buffer.
    renderers: HashMap<Option<i16>, TextRenderer>,
    /// Layers prepared this frame, i.e. the renderers with something to draw. A `Vec` (a
    /// handful of layers, searched linearly) so clearing it keeps its allocation.
    prepared: Vec<Option<i16>>,
    /// Scratch for [`TextSystem::prepare`]: the distinct layers of the queued text, sorted.
    /// Kept between frames so steady-state prepares do not allocate.
    layer_scratch: Vec<Option<i16>>,
    /// Set when [`TextSystem::prepare`] prepared any text since the last
    /// [`TextSystem::finish`]. Unlike `prepared`, a later empty prepare in the same frame
    /// does not reset it, so the housekeeping still runs.
    needs_finish: bool,
    sample_count: u32,
    depth_format: Option<wgpu::TextureFormat>,
    queued: Vec<Queued>,
    /// Emptied `String`s of earlier frames' [`Queued`] entries, reused by
    /// [`TextSystem::queue`] so steady-state text does not allocate per call.
    spare_strings: Vec<String>,
    /// Shaped buffers cached across frames, keyed by quantized size then text so a cache hit
    /// needs no allocation. Nested maps let the inner lookup borrow `&str` directly.
    buffers: HashMap<u32, HashMap<String, CachedBuffer>>,
    /// Generic family every string shapes with ([`Painter::text`](crate::Painter::text)).
    ui_font: UiFont,
    frame: u64,
}

/// Quantize a pixel size into a stable integer cache key (hundredths of a pixel).
fn size_key(size_px: f32) -> u32 {
    (size_px.max(0.0) * 100.0).round() as u32
}

/// Whether text at `size_px` can be laid out: cosmic-text panics on a zero line height, so
/// zero, negative and NaN sizes draw and measure as nothing.
fn is_drawable_size(size_px: f32) -> bool {
    size_px > 0.0
}

/// Bundled fallback font for platforms without system fonts (the web).
#[cfg(target_arch = "wasm32")]
const DEFAULT_FONT: &[u8] = include_bytes!("../fonts/DejaVuSans.ttf");

/// Native: system fonts via fontconfig/CoreText/DirectWrite. Web: there are no system fonts, so
/// the bundled DejaVu Sans becomes every generic family.
fn new_font_system() -> FontSystem {
    #[cfg(not(target_arch = "wasm32"))]
    {
        FontSystem::new()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut fs = FontSystem::new_with_fonts([glyphon::fontdb::Source::Binary(
            std::sync::Arc::new(DEFAULT_FONT),
        )]);
        let db = fs.db_mut();
        db.set_sans_serif_family("DejaVu Sans");
        db.set_serif_family("DejaVu Sans");
        db.set_monospace_family("DejaVu Sans");
        fs
    }
}

impl TextSystem {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        sample_count: u32,
        depth_format: Option<wgpu::TextureFormat>,
    ) -> Self {
        let font_system = new_font_system();
        let swash_cache = SwashCache::new();
        let cache = Cache::new(device);
        let atlas =
            TextAtlas::with_color_mode(device, queue, &cache, surface_format, ColorMode::Accurate);
        let mut viewport = Viewport::new(device, &cache);
        viewport.update(queue, Resolution { width, height });
        Self {
            font_system,
            swash_cache,
            cache,
            atlas,
            viewport,
            renderers: HashMap::new(),
            prepared: Vec::new(),
            layer_scratch: Vec::new(),
            needs_finish: false,
            sample_count,
            depth_format,
            queued: Vec::new(),
            spare_strings: Vec::new(),
            buffers: HashMap::new(),
            ui_font: UiFont::default(),
            frame: 0,
        }
    }

    /// Set the generic family [`Painter::text`](crate::Painter::text) shapes with. Clears the
    /// shaped-buffer cache so already-drawn strings reshape with the new family.
    pub fn set_ui_font(&mut self, font: UiFont) {
        if self.ui_font != font {
            self.ui_font = font;
            self.buffers.clear();
        }
    }

    /// Register an extra font (TTF/OTF bytes). Text keeps using the default sans-serif family;
    /// the new face is used as a fallback for glyphs the default lacks.
    pub fn load_font_bytes(&mut self, bytes: Vec<u8>) {
        self.font_system.db_mut().load_font_data(bytes);
    }

    pub fn resize(&mut self, queue: &wgpu::Queue, width: u32, height: u32) {
        self.viewport.update(queue, Resolution { width, height });
    }

    pub fn queue(
        &mut self,
        text: &str,
        pos: [f32; 2],
        size_px: f32,
        color: [f32; 4],
        layer: Option<i16>,
    ) {
        if !is_drawable_size(size_px) {
            return;
        }

        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
        let mut owned = self.spare_strings.pop().unwrap_or_default();
        owned.push_str(text);
        self.queued.push(Queued {
            text: owned,
            left: pos[0],
            top: pos[1],
            size_px,
            color: [c(color[0]), c(color[1]), c(color[2]), c(color[3])],
            layer,
        });
    }

    /// Size `[width, height]` of `text` laid out at `size_px`: the widest line, and the lines'
    /// total height. Shapes through the same cache as drawing, so measuring a string and then
    /// drawing it shapes it once.
    pub fn measure(&mut self, text: &str, size_px: f32) -> [f32; 2] {
        if !is_drawable_size(size_px) {
            return [0.0, 0.0];
        }

        let buffer = self.shaped(text, size_px);
        let (mut width, mut height) = (0.0f32, 0.0f32);
        for run in buffer.layout_runs() {
            width = width.max(run.line_w);
            height = height.max(run.line_top + run.line_height);
        }
        [width, height]
    }

    /// The cached shaped buffer for `(text, size_px)`, shaping it on a miss.
    fn shaped(&mut self, text: &str, size_px: f32) -> &Buffer {
        let frame = self.frame;
        let family = self.ui_font.family();
        let inner = self.buffers.entry(size_key(size_px)).or_default();
        if !inner.contains_key(text) {
            let metrics = Metrics::new(size_px, size_px * 1.2);
            let mut buffer = Buffer::new(&mut self.font_system, metrics);
            buffer.set_text(text, &Attrs::new().family(family), Shaping::Advanced, None);
            buffer.shape_until_scroll(&mut self.font_system, false);
            inner.insert(
                text.to_owned(),
                CachedBuffer {
                    buffer,
                    last_used: frame,
                },
            );
        }
        let cached = inner.get_mut(text).expect("inserted above");
        cached.last_used = frame;
        &cached.buffer
    }

    /// No text queued since the last prepare.
    pub fn is_empty(&self) -> bool {
        self.queued.is_empty()
    }

    /// Record every 2D layer that has queued text, for interleaving with the other batchers.
    pub fn collect_layers(&self, out: &mut Vec<i16>) {
        out.extend(self.queued.iter().filter_map(|q| q.layer));
    }

    /// Shape and upload all queued text, one glyphon renderer per layer. Must run before any
    /// [`TextSystem::draw_layer`]: like the other batchers' instance buffers, each renderer's
    /// vertex buffer is written once per frame, outside the encoder's command stream.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.prepared.clear();
        if self.queued.is_empty() {
            return;
        }
        self.frame += 1;

        // Build (or refresh) the cached buffer for every queued string. Shaping happens once
        // per distinct (size, text); a repeated string in steady state allocates nothing.
        let queued = std::mem::take(&mut self.queued);
        for q in &queued {
            self.shaped(&q.text, q.size_px);
        }

        let mut layers = std::mem::take(&mut self.layer_scratch);
        layers.clear();
        layers.extend(queued.iter().map(|q| q.layer));
        layers.sort_unstable();
        layers.dedup();
        for &layer in &layers {
            let areas = queued
                .iter()
                .filter(|q| q.layer == layer)
                .map(|q| TextArea {
                    buffer: &self.buffers[&size_key(q.size_px)][&q.text].buffer,
                    left: q.left,
                    top: q.top,
                    scale: 1.0,
                    bounds: TextBounds::default(),
                    default_color: Color::rgba(q.color[0], q.color[1], q.color[2], q.color[3]),
                    custom_glyphs: &[],
                });
            let renderer = self.renderers.entry(layer).or_insert_with(|| {
                TextRenderer::new(
                    &mut self.atlas,
                    device,
                    crate::target::multisample(self.sample_count),
                    self.depth_format.map(crate::target::no_write_depth),
                )
            });
            match renderer.prepare(
                device,
                queue,
                &mut self.font_system,
                &mut self.atlas,
                &self.viewport,
                areas,
                &mut self.swash_cache,
            ) {
                Ok(()) => {
                    self.prepared.push(layer);
                    self.needs_finish = true;
                }
                Err(e) => log::warn!("glyphon prepare failed: {e:?}"),
            }
        }
        self.layer_scratch = layers;
        // Hand the Vec and its Strings back to keep their allocations for the next frame.
        self.queued = queued;
        self.spare_strings
            .extend(self.queued.drain(..).map(|q| q.text).map(|mut text| {
                text.clear();
                text
            }));
    }

    /// Whether text was prepared for `layer` this frame (`None`: the unlayered text).
    pub fn has_layer(&self, layer: Option<i16>) -> bool {
        self.prepared.contains(&layer)
    }

    /// Draw the text prepared for `layer` (`None`: the unlayered text above everything) into
    /// `pass`. No-op if that layer has no text this frame.
    pub fn draw_layer(&self, layer: Option<i16>, pass: &mut wgpu::RenderPass<'_>) {
        if !self.has_layer(layer) {
            return;
        }
        let Some(renderer) = self.renderers.get(&layer) else {
            return;
        };
        if let Err(e) = renderer.render(&self.atlas, &self.viewport, pass) {
            log::warn!("glyphon render failed: {e:?}");
        }
    }

    /// Once-per-frame housekeeping, after the frame's last [`TextSystem::draw_layer`] (the
    /// renderer runs it before the next frame's first prepare): evict stale shaped buffers and
    /// free atlas space held by glyphs no longer drawn.
    pub fn finish(&mut self) {
        if !std::mem::take(&mut self.needs_finish) {
            return;
        }
        self.prepared.clear();
        self.evict_stale();
        self.atlas.trim();
    }

    /// Drop buffers not drawn within [`EVICT_AFTER_FRAMES`] so the cache stays bounded.
    fn evict_stale(&mut self) {
        let frame = self.frame;
        self.buffers.retain(|_, inner| {
            inner.retain(|_, c| c.last_used + EVICT_AFTER_FRAMES >= frame);
            !inner.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_positive_sizes_are_drawable() {
        assert!(is_drawable_size(0.5));
        assert!(!is_drawable_size(0.0));
        assert!(!is_drawable_size(-3.0));
        assert!(!is_drawable_size(f32::NAN));
    }
}
