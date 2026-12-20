//! Full-screen post-processing after the scene is drawn: effects that read the finished frame
//! as a texture and write a new one.

use std::any::{Any, TypeId};

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::canvas::{Blit, CanvasRect, RenderTexture};
use crate::texture::{TextureId, TextureRegistry};
use crate::timing::PassTimer;
use crate::transform::Mat4;

/// Where in the frame a post effect runs.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PostStage {
    /// On the HDR 3D scene, before bloom and the tonemap (`AppConfig::hdr`), at the drawing
    /// size: ambient occlusion, fog, sky, light shafts, anything that works in linear light
    /// and needs the depth. Input and output are `HDR_FORMAT`; [`PostPass::depth`] and
    /// [`PostPass::camera`] are set. Runs once per frame when the scene closes, so only 3D
    /// drawn before the first 2D content is in it. Without HDR the stage never runs.
    Scene,
    /// On the canvas, at the virtual resolution, before it is scaled onto the window (palette
    /// tricks, dithering, anything that should stay on the pixel grid). Without a virtual
    /// resolution the canvas is the window, so this runs at window resolution, before the
    /// [`Window`](PostStage::Window) stage.
    Canvas,
    /// At window resolution, after the canvas has been scaled onto the window, border
    /// included (scanlines, shadow masks, curvature, bloom).
    Window,
}

impl PostStage {
    /// Position in the chain's stage array; a match rather than `as usize`, so adding a
    /// variant fails to compile here instead of indexing the wrong stage.
    const fn index(self) -> usize {
        match self {
            Self::Canvas => 0,
            Self::Window => 1,
            Self::Scene => 2,
        }
    }
}

/// Handle to an effect added with [`Graphics::add_post_effect`](crate::Graphics::add_post_effect).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PostEffectId(u64);

/// One full-screen effect. Implement it to record arbitrary passes; for the common case of a
/// single WGSL fragment shader, use [`ShaderEffect`].
pub trait PostEffect: 'static {
    /// Read [`PostPass::input`] and write every pixel of [`PostPass::output`]. Both are
    /// [`PostPass::size`] pixels in [`PostPass::format`].
    fn apply(&mut self, pass: &mut PostPass<'_>);

    /// Return `true` to get [`PostPass::history`]: the stage's final output from the
    /// previous frame, for afterglow and other temporal effects.
    fn uses_history(&self) -> bool {
        false
    }

    /// Return `false` when the effect does not read [`PostPass::depth`]. A multisampled
    /// depth buffer has to be copied to be read, a pass over every pixel of the scene, and
    /// is only where an enabled effect of the scene stage reads it. [`ShaderEffect`] returns
    /// `false`: its shader gets no depth.
    fn uses_depth(&self) -> bool {
        true
    }

    /// Return `true` to get [`PostPass::motion`] in the [`Scene`](PostStage::Scene) stage.
    /// Drawing it costs a pass over the opaque meshes, so it is drawn only for an enabled
    /// effect that asks.
    fn uses_motion(&self) -> bool {
        false
    }
}

/// Everything a [`PostEffect`] gets for one run.
pub struct PostPass<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// The image so far: the scene, or the previous effect's output.
    pub input: &'a wgpu::TextureView,
    /// Where to write; the same size and format as `input`.
    pub output: &'a wgpu::TextureView,
    /// The stage's final output from the previous frame, when an effect of the stage asked
    /// for it via [`PostEffect::uses_history`]; black on the first frame and after a resize.
    pub history: Option<&'a wgpu::TextureView>,
    /// With indexed colour on (feature `indexed`), the canvas's palette indices before the
    /// palette lookup and cycling, at the canvas size (also in the
    /// [`Window`](PostStage::Window) stage, where `input` is window-sized; map positions with
    /// [`PostGlobals::canvas_origin`] and `canvas_extent`). Read them with `index_in` from
    /// `INDEX_WGSL` (feature `indexed`), e.g. to make only some palette entries glow. `None`
    /// without indexed colour.
    pub indices: Option<&'a wgpu::TextureView>,
    pub format: wgpu::TextureFormat,
    pub stage: PostStage,
    /// Width and height of `input` and `output`.
    pub size: [u32; 2],
    /// In the [`Scene`](PostStage::Scene) stage, the depth of the scene, `size` pixels, when
    /// `AppConfig::depth_format` is set; else `None`. Bind it as `texture_2d<f32>`
    /// (`TextureSampleType::Float { filterable: false }`) and read `textureLoad(..).x`, in the
    /// depth convention of [`CustomPass::depth_view`](crate::CustomPass::depth_view). With MSAA
    /// it is the first sample of each pixel, in an `R32Float` texture, and `None` when no
    /// enabled effect of the stage reads it ([`PostEffect::uses_depth`]). `None` on the GL
    /// backend (WebGL2), where reading it back gave only the clear value.
    pub depth: Option<&'a wgpu::TextureView>,
    /// In the [`Scene`](PostStage::Scene) stage, the 3D camera the scene was drawn with; else
    /// `None`.
    pub camera: Option<SceneCamera>,
    /// In the [`Scene`](PostStage::Scene) stage, when an enabled effect asks for them
    /// ([`PostEffect::uses_motion`]), the motion vectors of the scene: per pixel, where it was
    /// on screen the frame before minus where it is now, in pixels (down is +y), in an
    /// `Rg16Float` texture of `size`. Bind it as `texture_2d<f32>` and read
    /// `textureLoad(..).xy`.
    ///
    /// Opaque meshes move by their instances'
    /// [`MeshInstance::previous`](crate::MeshInstance::previous) and the camera; everything
    /// else (the sky, cut-outs and transparent meshes, materials with a vertex stage of their
    /// own, custom passes) by the camera only, from [`Self::depth`], or as if at the far plane
    /// where there is none. Changes of [`Camera3D::shift`](crate::Camera3D::shift) are left
    /// out, so a camera jittered for temporal anti-aliasing gives motion without the jitter.
    /// `None` otherwise.
    pub motion: Option<&'a wgpu::TextureView>,
    pub globals: PostGlobals,
    /// The painter's textures, for [`Self::texture`].
    pub(crate) textures: &'a TextureRegistry,
    pub(crate) timer: &'a PassTimer,
}

impl<'a> PostPass<'a> {
    /// The `timestamp_writes` for a render pass of the effect, so it shows up under `label` in
    /// `Graphics::take_pass_timings`. `None` while pass timing is off or this frame is not
    /// measured.
    /// Ask only for a pass you then begin: every call takes one of the frame's slots.
    pub fn pass_timestamps(&self, label: &str) -> Option<wgpu::RenderPassTimestampWrites<'a>> {
        self.timer.writes(label)
    }

    /// The view of a painter texture (from `create_texture_rgba`, `load_texture`,
    /// `register_texture`, ...), for effects that read a source of the game's own besides the
    /// scene: a video frame or emulated screen uploaded each frame with
    /// `update_texture_rgba`, a lookup table. Looked up on every run, so it follows hot
    /// reloads. `None` for an unknown id.
    pub fn texture(&self, id: TextureId) -> Option<&'a wgpu::TextureView> {
        self.textures.get(id).map(|t| &t.view)
    }

    /// The size of a painter texture in pixels; `None` for an unknown id.
    pub fn texture_size(&self, id: TextureId) -> Option<[u32; 2]> {
        self.textures.get(id).map(|t| t.size)
    }
}

/// The 3D camera of the scene, for effects in the [`Scene`](PostStage::Scene) stage that
/// turn depth back into places: with `uv` from 0 to 1 (down is +y) and the depth `d`, the
/// world position is `inv_view_proj * vec4(uv.x * 2 - 1, 1 - uv.y * 2, d, 1)`, divided by `w`.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SceneCamera {
    /// World to clip space, as the meshes were drawn (with reversed Z when it is on).
    pub view_proj: Mat4,
    /// Clip to world space; all zeros if the camera is degenerate.
    pub inv_view_proj: Mat4,
    /// `view_proj` of the frame before, to find where a place was on screen then (motion for
    /// temporal effects). The same as `view_proj` on the first frame.
    pub previous_view_proj: Mat4,
    /// The camera's position in the world.
    pub eye: [f32; 3],
    /// Whether depth is reversed: 1 at the near plane, 0 at the far plane.
    pub reversed_z: bool,
}

impl SceneCamera {
    /// The scene camera for `camera`, after a frame drawn with `previous` (if any).
    pub(crate) fn new(camera: &crate::Camera3D, reversed_z: bool, previous: Option<Mat4>) -> Self {
        let view_proj = if reversed_z {
            camera.view_proj_reversed_z()
        } else {
            crate::Camera::view_proj(camera)
        };
        Self {
            view_proj,
            inv_view_proj: crate::transform::inverse(&view_proj).unwrap_or_default(),
            previous_view_proj: previous.unwrap_or(view_proj),
            eye: camera.eye,
            reversed_z,
        }
    }
}

/// Frame values passed to every effect, and to [`ShaderEffect`] shaders as the `post`
/// uniform.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
#[non_exhaustive]
pub struct PostGlobals {
    /// Size of the image the effect works on.
    pub size: [f32; 2],
    /// Size of the canvas (the virtual resolution, or the window without one).
    pub canvas_size: [f32; 2],
    /// Size of the window.
    pub window_size: [f32; 2],
    /// Where the canvas lands in the window, top-left and size in window pixels. In the
    /// [`PostStage::Window`] stage, use it to lock effects to canvas rows (scanlines).
    pub canvas_origin: [f32; 2],
    pub canvas_extent: [f32; 2],
    /// Seconds since the renderer started.
    pub time: f32,
    /// Frames since the renderer started.
    pub frame: u32,
    /// `1` when [`PostPass::indices`] holds the indexed canvas, else `0`.
    pub indexed: u32,
    /// `1` when a [`ShaderEffect`]'s `source_tex` holds its source texture (see
    /// [`ShaderEffect::with_source`]), else `0`. Set by `ShaderEffect` for its own run.
    pub source: u32,
    pub _pad: [u32; 2],
}

/// Internal: lets `Graphics::post_effect_mut` downcast boxed effects.
pub(crate) trait AnyPostEffect: PostEffect {
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T: PostEffect> AnyPostEffect for T {
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct Entry {
    id: PostEffectId,
    enabled: bool,
    effect: Box<dyn AnyPostEffect>,
}

/// Ping-pong targets (and the history copy) for one stage, at that stage's size.
struct Targets {
    format: wgpu::TextureFormat,
    ping: [RenderTexture; 2],
    history: Option<RenderTexture>,
}

#[derive(Default)]
struct Stage {
    effects: Vec<Entry>,
    targets: Option<Targets>,
}

/// Which stage target holds a stage's result.
#[derive(Copy, Clone)]
pub(crate) enum StageOutput {
    Ping(usize),
}

impl Stage {
    fn active(&self) -> bool {
        self.effects.iter().any(|e| e.enabled)
    }

    fn wants_history(&self) -> bool {
        self.effects
            .iter()
            .any(|e| e.enabled && e.effect.uses_history())
    }

    fn wants_depth(&self) -> bool {
        self.effects
            .iter()
            .any(|e| e.enabled && e.effect.uses_depth())
    }

    fn wants_motion(&self) -> bool {
        self.effects
            .iter()
            .any(|e| e.enabled && e.effect.uses_motion())
    }

    fn ensure_targets(
        &mut self,
        device: &wgpu::Device,
        blit: &Blit,
        format: wgpu::TextureFormat,
        size: [u32; 2],
        label: &str,
    ) {
        let history = self.wants_history();
        let fits = self.targets.as_ref().is_some_and(|t| {
            t.ping[0].size == size && t.format == format && t.history.is_some() == history
        });
        if fits {
            return;
        }
        let make = |l: &str| RenderTexture::new(device, blit, format, size, l);
        self.targets = Some(Targets {
            format,
            ping: [make(label), make(label)],
            // Fresh textures are zeroed: black history on the first frame.
            history: history.then(|| make(label)),
        });
    }
}

/// Both stages' effects.
#[derive(Default)]
pub(crate) struct PostChain {
    stages: [Stage; 3],
    next_id: u64,
}

pub(crate) struct StageRun<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub blit: &'a Blit,
    pub format: wgpu::TextureFormat,
    pub globals: PostGlobals,
    /// The indexed canvas before the palette lookup, when indexed colour is on.
    pub indices: Option<&'a wgpu::TextureView>,
    pub textures: &'a TextureRegistry,
    /// For the scene stage: see [`PostPass::depth`].
    pub depth: Option<&'a wgpu::TextureView>,
    /// For the scene stage: see [`PostPass::camera`].
    pub camera: Option<SceneCamera>,
    /// For the scene stage: see [`PostPass::motion`].
    pub motion: Option<&'a wgpu::TextureView>,
    pub timer: &'a PassTimer,
}

impl PostChain {
    /// Whether the frame needs a canvas for the effects: those of the scene stage work on the
    /// HDR scene and need none.
    pub fn needs_canvas(&self) -> bool {
        [PostStage::Canvas, PostStage::Window]
            .iter()
            .any(|s| !self.stages[s.index()].effects.is_empty())
    }

    pub fn active(&self, stage: PostStage) -> bool {
        self.stages[stage.index()].active()
    }

    /// Whether an enabled effect of `stage` reads the scene's depth.
    pub fn wants_depth(&self, stage: PostStage) -> bool {
        self.stages[stage.index()].wants_depth()
    }

    /// Whether an enabled effect of `stage` reads the scene's motion vectors.
    pub fn wants_motion(&self, stage: PostStage) -> bool {
        self.stages[stage.index()].wants_motion()
    }

    pub fn add(&mut self, stage: PostStage, effect: Box<dyn AnyPostEffect>) -> PostEffectId {
        self.next_id += 1;
        let id = PostEffectId(self.next_id);
        self.stages[stage.index()].effects.push(Entry {
            id,
            enabled: true,
            effect,
        });
        id
    }

    fn find(&self, id: PostEffectId) -> Option<(usize, usize)> {
        self.stages.iter().enumerate().find_map(|(s, stage)| {
            stage
                .effects
                .iter()
                .position(|e| e.id == id)
                .map(|i| (s, i))
        })
    }

    pub fn remove(&mut self, id: PostEffectId) -> bool {
        match self.find(id) {
            Some((s, i)) => {
                self.stages[s].effects.remove(i);
                true
            }
            None => false,
        }
    }

    pub fn set_enabled(&mut self, id: PostEffectId, enabled: bool) -> bool {
        match self.find(id) {
            Some((s, i)) => {
                self.stages[s].effects[i].enabled = enabled;
                true
            }
            None => false,
        }
    }

    pub fn is_enabled(&self, id: PostEffectId) -> Option<bool> {
        self.find(id)
            .map(|(s, i)| self.stages[s].effects[i].enabled)
    }

    pub fn get_mut(&mut self, id: PostEffectId) -> Option<&mut dyn Any> {
        let (s, i) = self.find(id)?;
        Some(self.stages[s].effects[i].effect.as_any_mut())
    }

    /// Run `stage`'s enabled effects on `input` (`size` pixels). Returns the target holding
    /// the result, or `None` when the stage has nothing enabled.
    pub fn run(
        &mut self,
        stage: PostStage,
        run: &StageRun<'_>,
        encoder: &mut wgpu::CommandEncoder,
        input: &wgpu::TextureView,
        size: [u32; 2],
    ) -> Option<StageOutput> {
        let st = &mut self.stages[stage.index()];
        if !st.active() {
            return None;
        }
        let label = match stage {
            PostStage::Canvas => "post.canvas",
            PostStage::Window => "post.window",
            PostStage::Scene => "post.scene",
        };
        st.ensure_targets(run.device, run.blit, run.format, size, label);
        let targets = st.targets.as_ref()?;
        let mut globals = run.globals;
        globals.size = [size[0] as f32, size[1] as f32];
        globals.indexed = u32::from(run.indices.is_some());
        let mut current: Option<usize> = None;
        for entry in st.effects.iter_mut().filter(|e| e.enabled) {
            let out = current.map_or(0, |c| 1 - c);
            let input = current.map_or(input, |c| &targets.ping[c].view);
            let mut pass = PostPass {
                device: run.device,
                queue: run.queue,
                encoder,
                input,
                output: &targets.ping[out].view,
                history: targets.history.as_ref().map(|h| &h.view),
                indices: run.indices,
                textures: run.textures,
                format: run.format,
                stage,
                size,
                depth: run.depth,
                camera: run.camera,
                motion: run.motion,
                globals,
                timer: run.timer,
            };
            entry.effect.apply(&mut pass);
            current = Some(out);
        }
        let out = current?;
        if let Some(history) = &targets.history {
            encoder.copy_texture_to_texture(
                targets.ping[out].texture.as_image_copy(),
                history.texture.as_image_copy(),
                history.texture.size(),
            );
        }
        Some(StageOutput::Ping(out))
    }

    /// The texture a stage's result is in.
    pub fn output(&self, stage: PostStage, out: StageOutput) -> Option<&RenderTexture> {
        let targets = self.stages[stage.index()].targets.as_ref()?;
        match out {
            StageOutput::Ping(i) => targets.ping.get(i),
        }
    }
}

/// The bindings, vertex shader and `VsOut` every [`ShaderEffect`] shader gets, plus the
/// [`BAYER_WGSL`] dithering helpers and the `index_in` / `index_out` palette-index helpers
/// (`INDEX_WGSL` with feature `indexed`).
pub const SHADER_PRELUDE: &str = concat!(
    include_str!("post_prelude.wgsl"),
    "\n",
    include_str!("bayer.wgsl"),
    "\n",
    include_str!("index.wgsl")
);

/// WGSL ordered-dithering helpers, `bayer4(p: vec2<i32>) -> f32` and `bayer8`, returning
/// thresholds in `0..1` for pixel `p`. Add an offset that moves with the world to `p` so the
/// pattern doesn't crawl when the camera moves. Already part of [`SHADER_PRELUDE`]; prepend
/// it to your own shaders' source otherwise.
pub const BAYER_WGSL: &str = include_str!("bayer.wgsl");

/// A post effect made of one WGSL fragment shader, run as a full-screen pass.
///
/// The toolkit prepends [`SHADER_PRELUDE`], which declares:
///
/// - `input_tex: texture_2d<f32>` - the image so far, sampled with `nearest_sampler` or
///   `linear_sampler`;
/// - `history_tex: texture_2d<f32>` - the stage's previous output (see
///   [`ShaderEffect::with_history`]; otherwise the input again);
/// - `post: PostGlobals` - the uniform with `size`, `canvas_size`, `window_size`,
///   `canvas_origin`, `canvas_extent`, `time` and `frame` (see [`PostGlobals`]);
/// - `struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> }` and the
///   vertex shader;
/// - `bayer4(p)` / `bayer8(p)` ordered-dithering thresholds (see [`BAYER_WGSL`]);
/// - `indices_tex: texture_2d<f32>` - with indexed colour, the canvas's palette indices
///   before the lookup, at canvas size (see [`PostPass::indices`]); read them with
///   `index_at(canvas_px)` or `index_in(textureLoad(indices_tex, ..))`. `post.indexed` is `1u`
///   when they are there; otherwise `indices_tex` is the input again;
/// - `source_tex: texture_2d<f32>` - the effect's own source texture, set with
///   [`ShaderEffect::with_source`] (a frame the game uploads, a lookup table); `post.source` is
///   `1u` when it is bound, otherwise `source_tex` is the input again.
///
/// Your source must define `@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32>`. With
/// [`ShaderEffect::with_params`], it must also declare its parameter block as
/// `@group(1) @binding(0) var<uniform> params: YourParams;` matching the Rust struct you pass
/// to [`ShaderEffect::set_params`]. Colours are linear (textures are sRGB, decoded on sample).
///
/// ```ignore
/// let invert = ShaderEffect::new(&ctx.gfx, "invert", r#"
///     @fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
///         let c = textureSample(input_tex, nearest_sampler, in.uv);
///         return vec4<f32>(1.0 - c.rgb, c.a);
///     }
/// "#);
/// ctx.gfx.add_post_effect(PostStage::Canvas, invert);
/// ```
pub struct ShaderEffect {
    pipeline: wgpu::RenderPipeline,
    /// What `pipeline` was built from and for; it is rebuilt when a stage has another
    /// format, as the HDR scene has.
    module: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    label: String,
    layout: wgpu::BindGroupLayout,
    globals: wgpu::Buffer,
    samplers: [wgpu::Sampler; 2],
    params: Option<Params>,
    history: bool,
    source: Option<TextureId>,
    /// Whether the missing `source` has been reported, so it is logged once rather than
    /// every frame; cleared when it resolves or changes.
    source_warned: bool,
    /// Bind groups built for recent sets of input views, so a steady frame reuses them
    /// instead of creating one per run. See [`ShaderEffect::bind_group`].
    bind_groups: Vec<CachedBindGroup>,
    /// Number of [`PostEffect::apply`] runs so far; ages [`Self::bind_groups`] entries.
    runs: u64,
}

/// The views a [`ShaderEffect`] bind group samples: `input_tex`, `history_tex`, the
/// palette indices and `source_tex`, in binding order. `TextureView` compares by identity,
/// and holding these clones keeps the views alive, so a match means the very same views.
type BoundViews = [wgpu::TextureView; 4];

/// A [`ShaderEffect`] bind group with the views it was built for.
struct CachedBindGroup {
    /// The views bound at bindings 0, 4, 5 and 6.
    views: BoundViews,
    /// The group-0 bind group built from `views`.
    bind_group: wgpu::BindGroup,
    /// The [`ShaderEffect::runs`] count when this entry was last used.
    last_run: u64,
}

struct Params {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    bytes: Vec<u8>,
    /// The Rust type the block was created from; `set_params` must pass the same.
    type_id: TypeId,
    dirty: bool,
}

impl ShaderEffect {
    /// Compile `wgsl` (see the type docs for what it must define) for `gfx`'s frame format.
    /// Shader errors surface as wgpu validation errors, like any other pipeline.
    pub fn new(gfx: &crate::Graphics, label: &str, wgsl: &str) -> Self {
        Self::build(gfx.device(), gfx.surface_format(), label, wgsl, None)
    }

    /// Like [`ShaderEffect::new`], with a uniform parameter block initialised to `params`
    /// at `@group(1) @binding(0)`. Mind WGSL's uniform layout rules: pad the Rust struct to
    /// a multiple of 16 bytes and align `vec3`/`vec4` members to 16.
    pub fn with_params<T: Pod>(gfx: &crate::Graphics, label: &str, wgsl: &str, params: &T) -> Self {
        Self::build(
            gfx.device(),
            gfx.surface_format(),
            label,
            wgsl,
            Some((bytemuck::bytes_of(params), TypeId::of::<T>())),
        )
    }

    /// The pipeline called `label` drawing `module` into a `format` target.
    fn pipeline(
        device: &wgpu::Device,
        label: &str,
        (layout, module): (&wgpu::PipelineLayout, &wgpu::ShaderModule),
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("post_vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    pub(crate) fn build(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        label: &str,
        wgsl: &str,
        params: Option<(&[u8], TypeId)>,
    ) -> Self {
        let source = format!("{SHADER_PRELUDE}\n{wgsl}");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post.bgl"),
            entries: &[
                tex(0),
                sampler(1),
                sampler(2),
                uniform(3),
                tex(4),
                tex(5),
                tex(6),
            ],
        });
        let params = params.map(|(bytes, type_id)| {
            let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("post.params.bgl"),
                entries: &[uniform(0)],
            });
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("post.params"),
                contents: bytes,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("post.params.bg"),
                layout: &params_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            (
                params_layout,
                Params {
                    buffer,
                    bind_group,
                    bytes: bytes.to_vec(),
                    type_id,
                    dirty: false,
                },
            )
        });
        let mut layouts = vec![Some(&layout)];
        if let Some((params_layout, _)) = &params {
            layouts.push(Some(params_layout));
        }
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &layouts,
            immediate_size: 0,
        });
        let pipeline = Self::pipeline(device, label, (&pipeline_layout, &module), format);
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("post.globals"),
            size: size_of::<PostGlobals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let make_sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("post.sampler"),
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        Self {
            pipeline,
            module,
            pipeline_layout,
            format,
            label: label.to_owned(),
            layout,
            globals,
            samplers: [
                make_sampler(wgpu::FilterMode::Nearest),
                make_sampler(wgpu::FilterMode::Linear),
            ],
            params: params.map(|(_, p)| p),
            history: false,
            source: None,
            source_warned: false,
            bind_groups: Vec::new(),
            runs: 0,
        }
    }

    /// The bind group for `views` (see [`BoundViews`]), reused from an earlier run when the
    /// views are the same, else built and cached.
    ///
    /// Entries unused for two runs are dropped: the stage's ping-pong history alternates
    /// between two sets of views, and anything older belongs to targets that were recreated
    /// (resize) or a source texture that was replaced (hot reload), which this lets go of.
    fn bind_group(
        &mut self,
        device: &wgpu::Device,
        views: [&wgpu::TextureView; 4],
    ) -> wgpu::BindGroup {
        self.runs += 1;
        let run = self.runs;
        self.bind_groups.retain(|c| c.last_run + 2 >= run);
        if let Some(cached) = self
            .bind_groups
            .iter_mut()
            .find(|c| c.views.iter().eq(views))
        {
            cached.last_run = run;
            return cached.bind_group.clone();
        }

        let bind_group = self.create_bind_group(device, views);
        self.bind_groups.push(CachedBindGroup {
            views: views.map(Clone::clone),
            bind_group: bind_group.clone(),
            last_run: run,
        });
        bind_group
    }

    /// Build the group-0 bind group with `input`, `history`, `indices` and `source` views.
    fn create_bind_group(
        &self,
        device: &wgpu::Device,
        [input, history, indices, source]: [&wgpu::TextureView; 4],
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("post.bg"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(input),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.samplers[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.samplers[1]),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(history),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(indices),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(source),
                },
            ],
        })
    }

    /// Bind painter texture `source` as `source_tex`, besides the scene in `input_tex`: an
    /// emulated screen or video frame the game uploads every frame with
    /// `Graphics::update_texture_rgba`, a colour lookup table. It is looked up on every run,
    /// so it follows `update_texture_rgba` and hot reloads. Sample it with `linear_sampler` or
    /// `nearest_sampler`; in the [`Window`](PostStage::Window) stage map a fragment to its
    /// place in the canvas with `(in.pos.xy - post.canvas_origin) / post.canvas_extent`.
    ///
    /// ```ignore
    /// let screen = ctx.gfx.create_texture_rgba(320, 200, &pixels, Some("screen"));
    /// let beam = ShaderEffect::new(&ctx.gfx, "beam", BEAM_WGSL).with_source(screen);
    /// ctx.gfx.add_post_effect(PostStage::Window, beam);
    /// // every frame: ctx.gfx.update_texture_rgba(screen, &pixels);
    /// ```
    #[must_use]
    pub fn with_source(mut self, source: TextureId) -> Self {
        self.source = Some(source);
        self.source_warned = false;
        self
    }

    /// Change or (`None`) drop the source texture; see [`Self::with_source`].
    pub fn set_source(&mut self, source: Option<TextureId>) {
        self.source = source;
        self.source_warned = false;
    }

    /// The source texture set with [`Self::with_source`] or [`Self::set_source`].
    pub fn source(&self) -> Option<TextureId> {
        self.source
    }

    /// Bind the stage's previous output as `history_tex` (otherwise it is the input again).
    #[must_use]
    pub fn with_history(mut self) -> Self {
        self.history = true;
        self
    }

    /// Replace the parameter block; uploaded before the next run. Ignored (with a warning)
    /// for an effect created without params or with params of another type.
    pub fn set_params<T: Pod>(&mut self, params: &T) {
        let bytes = bytemuck::bytes_of(params);
        match &mut self.params {
            Some(p) if p.type_id == TypeId::of::<T>() => {
                p.bytes.copy_from_slice(bytes);
                p.dirty = true;
            }
            _ => log::warn!(
                "ShaderEffect::set_params: effect has no params of type {}",
                std::any::type_name::<T>()
            ),
        }
    }
}

impl PostEffect for ShaderEffect {
    fn apply(&mut self, pass: &mut PostPass<'_>) {
        if pass.format != self.format {
            // Built for the frame's format; the scene stage draws into the HDR one.
            let parts = (&self.pipeline_layout, &self.module);
            self.pipeline = Self::pipeline(pass.device, &self.label, parts, pass.format);
            self.format = pass.format;
        }
        let source = self.source.and_then(|id| pass.texture(id));
        match (self.source, source) {
            (Some(id), None) if !self.source_warned => {
                log::warn!("ShaderEffect: unknown source texture {id:?}; using the input");
                self.source_warned = true;
            }
            (_, Some(_)) => self.source_warned = false,
            _ => {}
        }
        let globals = PostGlobals {
            source: u32::from(source.is_some()),
            ..pass.globals
        };
        pass.queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        if let Some(p) = &mut self.params
            && p.dirty
        {
            pass.queue.write_buffer(&p.buffer, 0, &p.bytes);
            p.dirty = false;
        }
        let history = pass.history.filter(|_| self.history).unwrap_or(pass.input);
        let indices = pass.indices.unwrap_or(pass.input);
        let bind_group = self.bind_group(
            pass.device,
            [pass.input, history, indices, source.unwrap_or(pass.input)],
        );
        let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("post.pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: pass.output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: pass.timer.writes("post.pass"),
            multiview_mask: None,
        });
        rp.set_pipeline(&self.pipeline);
        rp.set_bind_group(0, &bind_group, &[]);
        if let Some(p) = &self.params {
            rp.set_bind_group(1, &p.bind_group, &[]);
        }
        rp.draw(0..3, 0..1);
    }

    fn uses_history(&self) -> bool {
        self.history
    }

    fn uses_depth(&self) -> bool {
        false
    }
}

/// Fill in the parts of [`PostGlobals`] that don't depend on the stage.
pub(crate) fn globals(
    canvas_size: [u32; 2],
    window_size: [u32; 2],
    rect: CanvasRect,
    time: f32,
    frame: u32,
) -> PostGlobals {
    PostGlobals {
        size: [0.0; 2],
        canvas_size: [canvas_size[0] as f32, canvas_size[1] as f32],
        window_size: [window_size[0] as f32, window_size[1] as f32],
        canvas_origin: rect.origin,
        canvas_extent: rect.size,
        time,
        frame,
        indexed: 0,
        source: 0,
        _pad: [0; 2],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globals_are_uniform_sized() {
        // WGSL uniform structs round up to 16 bytes; keep the Rust side in step.
        assert_eq!(size_of::<PostGlobals>() % 16, 0);
    }
}
