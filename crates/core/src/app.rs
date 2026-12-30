use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowId};

use crate::context::{self, Context, GameEvent, Parts};
use crate::{Game, Time};

/// Runtime configuration passed to [`run`].
///
/// Make it with [`AppConfig::new`] (or `Default`) and the `with_*` setters, e.g.
/// `AppConfig::new("game").with_size(960, 540).with_hdr(true)`, or assign its fields. It is
/// `#[non_exhaustive]`: a struct literal doesn't compile, so a field added in a later release
/// can't break your call site.
#[derive(Clone)]
#[non_exhaustive]
pub struct AppConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub vsync: bool,
    /// Frames the CPU may queue ahead of the display; see
    /// [`GraphicsConfig::frame_latency`](game_toolkit_gfx::GraphicsConfig::frame_latency).
    /// Default `2`; `3` can raise the frame rate on hybrid (PRIME) laptops.
    pub frame_latency: u32,
    /// `Some(step)` calls `update` with a fixed `dt` of `step`: zero, one or several times per
    /// frame, as many as the real time elapsed allows. `None` (default) calls it once per
    /// frame with the frame's `dt`. Either way `render` runs once per frame; with a fixed
    /// step, [`Time::alpha`](crate::Time::alpha) says how far the frame is into the next step,
    /// for interpolating motion between steps.
    ///
    /// Leave this `None` if the game steps a simulation itself, e.g. a sillyecs world whose
    /// `apply_system_phases` runs its own fixed phases from real time; otherwise those fixed
    /// phases nest inside the toolkit's steps.
    ///
    /// Input edges (`key_pressed`, `mouse_delta`, ...) are seen by the first `update` of a
    /// frame and carried over to the next frame when no step ran, so presses aren't dropped.
    ///
    /// `Some(Duration::ZERO)` is treated as `None`.
    pub fixed_timestep: Option<Duration>,
    /// Upper bound on the time one frame advances the game (default 250 ms). After a long
    /// frame - the window was dragged, the tab was in the background, a breakpoint hit - the
    /// game slows down for that frame instead of fast-forwarding through the gap: `dt` is
    /// capped at this, and with a fixed timestep at most `max_frame_time / step` updates run.
    /// [`Time::delta`](crate::Time::delta) still reports the real frame time.
    /// `Duration::ZERO` disables the cap.
    pub max_frame_time: Duration,
    /// Asset root directory. Defaults to `./assets`. On the web it is a URL path relative to
    /// the page, and the files listed in its `manifest.txt` are fetched before `Game::init`.
    pub asset_root: std::path::PathBuf,
    /// Web only: asset paths to preload instead of reading `manifest.txt`. Ignored natively.
    pub web_preload: Option<Vec<String>>,
    /// Web only: `id` of an existing `<canvas>` to render into. `None` (default) appends a new
    /// canvas to `<body>`. Ignored natively.
    pub canvas_id: Option<String>,
    /// Web only: leave the canvas's size to the page's CSS instead of pinning it to
    /// `width` x `height` with inline styles, e.g. for a canvas that fills the window with
    /// `canvas { width: 100vw; height: 100vh; display: block; }`. The toolkit renders at the
    /// canvas's CSS size times `devicePixelRatio`. Without CSS, a browser canvas is 300 x 150.
    /// Default `false`.
    pub web_css_size: bool,
    /// Seed for deterministic runtime RNG (`ctx.rng`).
    pub random_seed: u64,
    /// Depth attachment format. `None` (default) keeps the 2D path depth-less; `Some(fmt)`
    /// (e.g. `wgpu::TextureFormat::Depth32Float`) allocates a depth buffer for depth-tested
    /// rendering. The built-in 2D pipelines never write depth, so enabling it is harmless.
    /// With `msaa_samples == 1` custom passes can sample it (`CustomPass::depth_view`).
    pub depth_format: Option<wgpu::TextureFormat>,
    /// Reversed-Z scene depth: 1 at the near plane, 0 at the far plane, cleared to 0, and
    /// meshes test `Greater`. A float depth buffer (`Depth32Float`) then keeps its precision
    /// far into the scene, and `camera3d.far` may be `f32::INFINITY`. Depth shared with a
    /// reversed-Z renderer in custom passes then occludes both ways. Shadow maps keep standard
    /// Z. Default `false`: 0 near, 1 far, `Less`. See
    /// [`Graphics::reversed_z`](game_toolkit_gfx::Graphics::reversed_z).
    pub reversed_z: bool,
    /// Which GPU to ask for when there are several. Default
    /// `PowerPreference::HighPerformance`, usually the discrete one. Try `LowPower` if the
    /// canvas stays black in a browser on a dual-GPU laptop. See
    /// [`GraphicsConfig::power_preference`](game_toolkit_gfx::GraphicsConfig::power_preference).
    pub power_preference: wgpu::PowerPreference,
    /// Graphics APIs wgpu may use. Default: WebGPU with a WebGL2 fallback on the web;
    /// Vulkan, Metal or DX12 natively. To always use WebGL2 on the web, pass `Backends::GL`
    /// there only; see
    /// [`GraphicsConfig::backends`](game_toolkit_gfx::GraphicsConfig::backends).
    pub backends: wgpu::Backends,
    /// MSAA sample count for the surface. `1` (default) disables MSAA; `2`/`4`/`8` enable it
    /// (the value must be supported by the adapter for the surface format).
    pub msaa_samples: u32,
    /// Draw the 3D scene (meshes, and `Frame::custom` passes before any 2D content) into a
    /// floating-point target, so lights may be brighter than white, then bloom its bright
    /// parts and tonemap it (ACES) under the 2D layers. Exposure and bloom are
    /// `ctx.gfx.tonemap`. Off (default) draws meshes straight into the painter's target.
    /// Falls back to off with a warning when the adapter can't render, filter and blend
    /// `Rgba16Float` at `msaa_samples`; `ctx.gfx.hdr_active()` tells. Indexed colour turns it
    /// off as well.
    pub hdr: bool,
    /// Let the first finger on a touchscreen act as the mouse: it moves the cursor and
    /// presses, holds and releases [`MouseButton::Left`](game_toolkit_input::MouseButton),
    /// so a game written for the mouse also works on a phone. Off by default; toggle later
    /// with [`Input::set_touch_emulates_mouse`](game_toolkit_input::Input::set_touch_emulates_mouse),
    /// which has the details. No effect on Windows, where the OS already does this.
    pub touch_emulates_mouse: bool,
    /// Device limits the game needs beyond the toolkit's own, for compute or render passes
    /// it records itself through `ctx.gfx.device()`. `None` (default) requires only what the
    /// toolkit needs (`Limits::downlevel_defaults()`, or `Limits::default()` with the `vector`
    /// feature); outside WebGL2 the toolkit also asks for `Limits::default()` as far as the
    /// adapter has it. With `Some`, each limit is the better of the two, so set only the fields
    /// you raise, e.g.
    /// `Some(wgpu::Limits { max_storage_buffers_per_shader_stage: 8, ..wgpu::Limits::downlevel_defaults() })`.
    /// See [`GraphicsConfig::required_limits`](game_toolkit_gfx::GraphicsConfig::required_limits)
    /// for the limits custom passes hit first.
    /// Init fails with a [`DeviceRequirementsError`](game_toolkit_gfx::DeviceRequirementsError)
    /// naming any limit the adapter can't provide. WebGL2 has no compute at all; to fall back
    /// gracefully instead, use [`Self::preferred_limits`] and check
    /// [`Graphics::supports_compute`](game_toolkit_gfx::Graphics::supports_compute) in
    /// `Game::init`, or set [`Self::continue_without_requirements`].
    pub required_limits: Option<wgpu::Limits>,
    /// Optional device features the game needs (`SHADER_F16`, `TIMESTAMP_QUERY`, ...).
    /// Default empty. Missing ones fail init like missing limits.
    pub required_features: wgpu::Features,
    /// Device limits the game would like but can do without: each is requested up to what the
    /// adapter offers, so init never fails on them. Read what you got from
    /// `ctx.gfx.device().limits()`. E.g. `Some(wgpu::Limits { max_storage_buffers_per_shader_stage:
    /// 8, ..wgpu::Limits::downlevel_defaults() })` gets 8 on WebGPU and native and stays at
    /// WebGL2's 0 there. See [`GraphicsConfig::preferred_limits`](game_toolkit_gfx::GraphicsConfig::preferred_limits).
    pub preferred_limits: Option<wgpu::Limits>,
    /// Device features the game would like but can do without; enabled where the adapter has
    /// them. Check `ctx.gfx.device().features()`.
    pub preferred_features: wgpu::Features,
    /// `true`: when the adapter can't meet `required_limits` / `required_features`, start
    /// anyway without them and report it through
    /// [`Graphics::unmet_requirements`](game_toolkit_gfx::Graphics::unmet_requirements), so
    /// `Game::init` can draw a "WebGPU required" screen. `false` (default): init fails.
    pub continue_without_requirements: bool,
    /// The token for wgpu's `EXPERIMENTAL_*` features (mesh shaders, ray queries), forwarded
    /// to the device request. Default `ExperimentalFeatures::disabled()`. Make it with
    /// `unsafe { wgpu::ExperimentalFeatures::enabled() }` and add the features to
    /// [`Self::required_features`] or [`Self::preferred_features`]. See
    /// [`GraphicsConfig::experimental_features`](game_toolkit_gfx::GraphicsConfig::experimental_features).
    pub experimental_features: wgpu::ExperimentalFeatures,
    /// Last look at the device request, with the adapter at hand, for decisions the fields
    /// above can't express; see [`DeviceHook`](game_toolkit_gfx::DeviceHook).
    pub device_hook: Option<game_toolkit_gfx::DeviceHook>,
    /// Creates the wgpu instance instead of the toolkit, e.g. with the Vulkan extensions DLSS
    /// needs; see [`InstanceFactory`](game_toolkit_gfx::InstanceFactory).
    pub instance_factory: Option<game_toolkit_gfx::InstanceFactory>,
    /// Creates the device and queue instead of `request_device`; see
    /// [`DeviceFactory`](game_toolkit_gfx::DeviceFactory).
    pub device_factory: Option<game_toolkit_gfx::DeviceFactory>,
    /// Draw into a fixed-size canvas of `(width, height)` pixels (e.g. `(320, 180)`) and scale
    /// it onto the window, for crisp pixel art. `None` (default) draws straight into the
    /// window. With a canvas, `ctx.gfx.size()`, the cameras and everything the painter draws
    /// use canvas pixels, and so do `Input::mouse_pos` and touch positions; see
    /// [`GraphicsConfig::virtual_resolution`](game_toolkit_gfx::GraphicsConfig::virtual_resolution).
    pub virtual_resolution: Option<(u32, u32)>,
    /// Render into a canvas of `window / pixel_scale` pixels that tracks the window as it
    /// resizes, for crisp pixels that keep the same size on screen while the view grows and
    /// shrinks with the window. `1` (default) draws straight into the window. Unlike a fixed
    /// [`Self::virtual_resolution`] the canvas follows the window; if both are set,
    /// `pixel_scale` wins. See
    /// [`GraphicsConfig::pixel_scale`](game_toolkit_gfx::GraphicsConfig::pixel_scale).
    pub pixel_scale: u32,
    /// How the canvas is scaled onto the window: [`ScaleMode::Integer`] (default; whole
    /// multiples, the rest is border), `Fit` (fractional) or `Stretch`.
    ///
    /// [`ScaleMode::Integer`]: game_toolkit_gfx::ScaleMode::Integer
    pub scale_mode: game_toolkit_gfx::ScaleMode,
    /// Nearest (default) or linear filtering when scaling the canvas.
    pub scale_filter: game_toolkit_gfx::ScaleFilter,
    /// Colour of the border around the canvas (default black).
    pub border_color: game_toolkit_gfx::Color,
}

impl AppConfig {
    /// The defaults, with the window titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// Sets [`Self::title`].
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets [`Self::width`] and [`Self::height`].
    #[must_use]
    pub fn with_size(mut self, width: u32, height: u32) -> Self {
        self.width = width;
        self.height = height;
        self
    }

    /// Sets [`Self::device_hook`]: `hook` edits the device request; see [`game_toolkit_gfx::DeviceHook`].
    #[must_use]
    pub fn with_device_hook(
        mut self,
        hook: impl Fn(&wgpu::Adapter, &mut wgpu::DeviceDescriptor<'_>) + Send + Sync + 'static,
    ) -> Self {
        self.device_hook = Some(Arc::new(hook));
        self
    }

    /// Sets [`Self::instance_factory`]: `factory` makes the wgpu instance; see
    /// [`game_toolkit_gfx::InstanceFactory`].
    #[must_use]
    pub fn with_instance_factory(
        mut self,
        factory: impl Fn(wgpu::InstanceDescriptor) -> wgpu::Instance + Send + Sync + 'static,
    ) -> Self {
        self.instance_factory = Some(Arc::new(factory));
        self
    }

    /// Sets [`Self::device_factory`]: `factory` opens the device; see [`game_toolkit_gfx::DeviceFactory`].
    #[must_use]
    pub fn with_device_factory(
        mut self,
        factory: impl Fn(
            &wgpu::Adapter,
            &wgpu::DeviceDescriptor<'_>,
        ) -> Result<(wgpu::Device, wgpu::Queue)>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.device_factory = Some(Arc::new(factory));
        self
    }

    /// Sets [`Self::canvas_id`].
    #[must_use]
    pub fn with_canvas_id(mut self, id: impl Into<String>) -> Self {
        self.canvas_id = Some(id.into());
        self
    }

    /// Sets [`Self::asset_root`].
    #[must_use]
    pub fn with_asset_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.asset_root = root.into();
        self
    }
}

game_toolkit_gfx::with_setters!(AppConfig {
    with_width(width): u32,
    with_height(height): u32,
    with_vsync(vsync): bool,
    with_frame_latency(frame_latency): u32,
    with_fixed_timestep(fixed_timestep): Some(Duration),
    with_max_frame_time(max_frame_time): Duration,
    with_web_preload(web_preload): Some(Vec<String>),
    with_web_css_size(web_css_size): bool,
    with_random_seed(random_seed): u64,
    with_depth_format(depth_format): Some(wgpu::TextureFormat),
    with_reversed_z(reversed_z): bool,
    with_power_preference(power_preference): wgpu::PowerPreference,
    with_backends(backends): wgpu::Backends,
    with_msaa_samples(msaa_samples): u32,
    with_hdr(hdr): bool,
    with_touch_emulates_mouse(touch_emulates_mouse): bool,
    with_required_limits(required_limits): Some(wgpu::Limits),
    with_required_features(required_features): wgpu::Features,
    with_preferred_limits(preferred_limits): Some(wgpu::Limits),
    with_preferred_features(preferred_features): wgpu::Features,
    with_continue_without_requirements(continue_without_requirements): bool,
    with_experimental_features(experimental_features): wgpu::ExperimentalFeatures,
    with_virtual_resolution(virtual_resolution): Some((u32, u32)),
    with_pixel_scale(pixel_scale): u32,
    with_scale_mode(scale_mode): game_toolkit_gfx::ScaleMode,
    with_scale_filter(scale_filter): game_toolkit_gfx::ScaleFilter,
    with_border_color(border_color): game_toolkit_gfx::Color,
});

impl AppConfig {
    /// The [`GraphicsConfig`](game_toolkit_gfx::GraphicsConfig) this config creates the
    /// renderer with.
    pub fn graphics_config(&self) -> game_toolkit_gfx::GraphicsConfig {
        let mut config = game_toolkit_gfx::GraphicsConfig::default();
        config.vsync = self.vsync;
        config.frame_latency = self.frame_latency;
        config.depth_format = self.depth_format;
        config.msaa_samples = self.msaa_samples;
        config.hdr = self.hdr;
        config.reversed_z = self.reversed_z;
        config.power_preference = self.power_preference;
        config.backends = self.backends;
        config.required_limits = self.required_limits.clone();
        config.required_features = self.required_features;
        config.preferred_limits = self.preferred_limits.clone();
        config.preferred_features = self.preferred_features;
        config.continue_without_requirements = self.continue_without_requirements;
        config.experimental_features = self.experimental_features;
        config.device_hook = self.device_hook.clone();
        config.instance_factory = self.instance_factory.clone();
        config.device_factory = self.device_factory.clone();
        config.virtual_resolution = self.virtual_resolution;
        config.pixel_scale = self.pixel_scale;
        config.scale_mode = self.scale_mode;
        config.scale_filter = self.scale_filter;
        config.border_color = self.border_color;
        config
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            title: "Game".into(),
            width: 1280,
            height: 720,
            vsync: true,
            frame_latency: 2,
            fixed_timestep: None,
            max_frame_time: Duration::from_millis(250),
            asset_root: std::path::PathBuf::from("assets"),
            web_preload: None,
            canvas_id: None,
            web_css_size: false,
            random_seed: crate::Rng::DEFAULT_SEED,
            depth_format: None,
            reversed_z: false,
            power_preference: wgpu::PowerPreference::HighPerformance,
            backends: game_toolkit_gfx::GraphicsConfig::default().backends,
            msaa_samples: 1,
            hdr: false,
            touch_emulates_mouse: false,
            required_limits: None,
            required_features: wgpu::Features::empty(),
            preferred_limits: None,
            preferred_features: wgpu::Features::empty(),
            continue_without_requirements: false,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            device_hook: None,
            instance_factory: None,
            device_factory: None,
            virtual_resolution: None,
            pixel_scale: 1,
            scale_mode: game_toolkit_gfx::ScaleMode::Integer,
            scale_filter: game_toolkit_gfx::ScaleFilter::Nearest,
            border_color: game_toolkit_gfx::Color::BLACK,
        }
    }
}

/// How long without a frame before the loop says the game is paused.
const PAUSE_NOTICE: Duration = Duration::from_secs(1);

/// Sent by the web init task once the GPU is up and the assets are preloaded. Unused natively,
/// where init completes synchronously inside `resumed`.
type InitDone = Box<(Arc<Window>, Result<Parts>)>;

/// Open the window and run `G` until it quits.
///
/// Natively this blocks until the window closes. On the web it installs a panic hook and a
/// console logger (unless a logger is already set), hands the loop to the browser and returns
/// immediately; `G::init` runs once the GPU is ready and the assets are preloaded.
pub fn run<G: Game>(mut config: AppConfig) -> Result<()> {
    config.fixed_timestep = nonzero_step(config.fixed_timestep);
    #[cfg(target_arch = "wasm32")]
    crate::web::install_hooks();
    let event_loop = EventLoop::<InitDone>::with_user_event().build()?;
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut runner = AppRunner::<G> {
        config,
        state: None,
        accumulator: Duration::ZERO,
        minimized: false,
        offscreen: context::offscreen_requested(),
        #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
        backdrop: None,
        last_frame: web_time::Instant::now(),
        paused_logged: false,
        #[cfg(not(target_arch = "wasm32"))]
        in_flight: None,
        #[cfg(target_arch = "wasm32")]
        proxy: event_loop.create_proxy(),
        #[cfg(target_arch = "wasm32")]
        initializing: false,
    };
    #[cfg(not(target_arch = "wasm32"))]
    event_loop.run_app(&mut runner)?;
    #[cfg(target_arch = "wasm32")]
    {
        use winit::platform::web::EventLoopExtWebSys;
        event_loop.spawn_app(runner);
    }
    Ok(())
}

struct AppRunner<G: Game> {
    config: AppConfig,
    state: Option<RunState<G>>,
    accumulator: Duration,
    /// The window last reported a 0 x 0 size (minimized on Windows). The loop sleeps until
    /// the next event instead of spinning `update` with nothing to present.
    minimized: bool,
    /// Frames go into a texture and the window stays hidden (`GAME_TOOLKIT_OFFSCREEN`):
    /// nothing paces them but the GPU.
    offscreen: bool,
    /// The window's background until the first frame, on X11.
    #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
    backdrop: Option<crate::x11::Backdrop>,
    /// When the last frame began, to notice that the compositor stopped asking for frames.
    last_frame: web_time::Instant,
    /// The pause for want of frame callbacks was logged, and its end is to be.
    paused_logged: bool,
    /// Offscreen, the submission of the last frame, which the next one waits for.
    #[cfg(not(target_arch = "wasm32"))]
    in_flight: Option<wgpu::SubmissionIndex>,
    #[cfg(target_arch = "wasm32")]
    proxy: winit::event_loop::EventLoopProxy<InitDone>,
    /// Set while the web init task is in flight, so another `resumed` doesn't start a second.
    #[cfg(target_arch = "wasm32")]
    initializing: bool,
}

struct RunState<G: Game> {
    ctx: Context,
    game: G,
    /// Suspends audio while the canvas is out of the page; `None` if it couldn't be set up.
    #[cfg(target_arch = "wasm32")]
    canvas_watch: Option<crate::web::CanvasWatch>,
}

impl<G: Game> ApplicationHandler<InitDone> for AppRunner<G> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        if self.initializing {
            return;
        }
        let window = match context::create_window(event_loop, &self.config) {
            Ok(w) => w,
            Err(e) => {
                log::error!("window creation failed: {e:?}");
                event_loop.exit();
                return;
            }
        };
        // Adapter/device requests are async. Natively we can block on them; the browser main
        // thread can't block, so there init runs as a task that reports back via `user_event`.
        #[cfg(not(target_arch = "wasm32"))]
        {
            #[cfg(feature = "accesskit")]
            let accesskit = game_toolkit_gfx::AccessKit::new(event_loop, &window);
            // Offscreen, the window stays hidden: it would only be blank.
            if !self.offscreen {
                #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
                {
                    self.backdrop = crate::x11::Backdrop::new(&window);
                }
                // Before the GPU init, which may take a while, so the window comes up at once.
                window.set_visible(true);
            }
            #[cfg_attr(not(feature = "accesskit"), allow(unused_mut))]
            let mut parts = pollster::block_on(context::init_parts(
                window.clone(),
                self.config.clone(),
                self.offscreen,
            ));
            #[cfg(feature = "accesskit")]
            if let Ok(parts) = &mut parts {
                parts.gfx.set_accesskit(accesskit);
            }
            self.finish_init(event_loop, window, parts);
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.initializing = true;
            let proxy = self.proxy.clone();
            let config = self.config.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let parts = context::init_parts(window.clone(), config, false).await;
                if proxy.send_event(Box::new((window, parts))).is_err() {
                    log::error!("event loop closed before init finished");
                }
            });
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: InitDone) {
        let (window, parts) = *event;
        #[cfg(target_arch = "wasm32")]
        {
            self.initializing = false;
        }
        self.finish_init(event_loop, window, parts);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        // The first key, click or touch is the user gesture browsers require before audio may
        // play. Natively the device is already open and this is a no-op.
        #[cfg(feature = "audio")]
        if is_user_gesture(&event) {
            state.ctx.start_audio();
        }
        // Give the game's raw-event hook first crack (egui etc. needs this).
        let consumed = state.game.raw_window_event(&mut state.ctx, &event);
        match event {
            WindowEvent::CloseRequested => {
                state.game.event(&mut state.ctx, &GameEvent::CloseRequested);
                event_loop.exit();
            }
            // A minimized window (Windows) reports 0 x 0: nothing to lay out, and a game
            // dividing by it would get inf / NaN.
            WindowEvent::Resized(size) if !has_area(size) => self.minimized = true,
            WindowEvent::Resized(size) => {
                if std::mem::take(&mut self.minimized) {
                    // The game was paused while minimized: don't replay that time.
                    self.accumulator = Duration::ZERO;
                    state.ctx.time.skip_next_delta();
                    state.ctx.window.request_redraw();
                }
                state.ctx.gfx.resize(size.width, size.height);
                state.ctx.sync_pointer_mapping();
                state.game.event(
                    &mut state.ctx,
                    &GameEvent::Resized {
                        width: size.width,
                        height: size.height,
                    },
                );
            }
            WindowEvent::Focused(focused) => {
                if focused {
                    // Don't replay time accumulated while the window was in the background.
                    self.accumulator = Duration::ZERO;
                    state.ctx.time.skip_next_delta();
                    // The frame asked for before a pause comes once the window is shown; ask
                    // again in case a windowing system dropped it.
                    state.ctx.window.request_redraw();
                }
                state
                    .ctx
                    .input
                    .handle_window_event(&WindowEvent::Focused(focused));
                state
                    .game
                    .event(&mut state.ctx, &GameEvent::FocusChanged(focused));
            }
            WindowEvent::Occluded(false) => state.ctx.window.request_redraw(),
            // Offscreen, `about_to_wait` runs the frames.
            WindowEvent::RedrawRequested => {
                if !self.offscreen {
                    self.frame(event_loop);
                }
            }
            // Releases always reach `Input`, so a key or button pressed in the game and
            // released over an egui panel doesn't stay held.
            ref other if !consumed || is_release(other) => {
                state.ctx.input.handle_window_event(other);
            }
            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _id: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        if let Some(state) = self.state.as_mut() {
            state.ctx.input.handle_device_event(&event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        use winit::event_loop::ControlFlow;
        // Windows sends a hidden window no redraws, so offscreen frames don't wait for one.
        if self.offscreen && self.state.is_some() {
            event_loop.set_control_flow(ControlFlow::Poll);
            self.frame(event_loop);
            return;
        }
        // Each frame asks for the next (`frame`), and the loop sleeps in between: the
        // windowing system paces the frames, and stops them when it doesn't show the window
        // (a compositor sends a hidden window no frame callbacks, so the game pauses as in a
        // background tab, without spinning). Minimized, no frame is asked for at all until
        // the restoring resize.
        if self.minimized || self.paused_logged || self.state.is_none() {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        let deadline = self.last_frame + PAUSE_NOTICE;
        if web_time::Instant::now() < deadline {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            return;
        }
        // Natively, scripted runs on a hidden window can draw offscreen instead.
        let hint = if cfg!(target_arch = "wasm32") {
            String::new()
        } else {
            format!(" (set {}=1 to draw offscreen)", context::OFFSCREEN_VAR)
        };
        log::info!(
            "no frame for {PAUSE_NOTICE:?}: the window is not shown, paused until it is{hint}"
        );
        self.paused_logged = true;
        event_loop.set_control_flow(ControlFlow::Wait);
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(state) = self.state.as_mut() {
            state.game.shutdown(&mut state.ctx);
        }
    }
}

/// How far `accumulator` is into the next fixed `step`, in `0.0..1.0`.
fn alpha(accumulator: Duration, step: Duration) -> f32 {
    if step.is_zero() {
        return 0.0;
    }
    (accumulator.as_secs_f64() / step.as_secs_f64()).clamp(0.0, 1.0) as f32
}

/// A fixed timestep of zero would never drain the accumulator: treat it as no fixed step.
fn nonzero_step(step: Option<Duration>) -> Option<Duration> {
    step.filter(|s| !s.is_zero())
}

/// Whether `event` lets go of a key, mouse button or finger. These reach `Input` even when
/// [`Game::raw_window_event`] consumed them, so nothing stays held.
fn is_release(event: &WindowEvent) -> bool {
    use winit::event::{ElementState, TouchPhase};
    match event {
        WindowEvent::KeyboardInput { event, .. } => event.state == ElementState::Released,
        WindowEvent::MouseInput { state, .. } => *state == ElementState::Released,
        WindowEvent::Touch(t) => matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled),
        _ => false,
    }
}

/// Whether a window size is non-zero on both sides, i.e. there is something to draw into.
fn has_area(size: winit::dpi::PhysicalSize<u32>) -> bool {
    size.width > 0 && size.height > 0
}

/// Whether `event` is one the browser counts as user activation, the gesture it requires
/// before audio may play: a key press other than Escape, a mouse button press, or a finger
/// lifting. A finger going down is not one (HTML activation runs on `pointerup`/`touchend`
/// for touch), so starting audio on it would leave the `AudioContext` suspended for good.
#[cfg(feature = "audio")]
fn is_user_gesture(event: &WindowEvent) -> bool {
    use winit::event::{ElementState, TouchPhase};
    use winit::keyboard::{KeyCode, PhysicalKey};
    match event {
        WindowEvent::KeyboardInput { event, .. } => {
            event.state == ElementState::Pressed
                && event.physical_key != PhysicalKey::Code(KeyCode::Escape)
        }
        WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
        WindowEvent::Touch(t) => t.phase == TouchPhase::Ended,
        _ => false,
    }
}

impl<G: Game> AppRunner<G> {
    /// Second half of startup, once the window, GPU and assets exist: build the [`Context`]
    /// and call `G::init`.
    fn finish_init(
        &mut self,
        event_loop: &ActiveEventLoop,
        window: Arc<Window>,
        parts: Result<Parts>,
    ) {
        let parts = match parts {
            Ok(p) => p,
            Err(e) => {
                log::error!("context init failed: {e:?}");
                event_loop.exit();
                return;
            }
        };
        let mut ctx = Context::from_parts(window, parts, &self.config);
        // On the web, init is async and the canvas's real size arrives as a `Resized` event
        // while it runs, which `window_event` drops (no state yet). Catch up before `G::init`
        // so it sees the true surface size.
        let size = ctx.window.inner_size();
        ctx.gfx.resize(size.width, size.height);
        ctx.sync_pointer_mapping();
        // If the page already had a user gesture, audio may start now rather than on the first
        // click on the canvas: `G::init` then sees `is_started()` and music plays at once
        // (Chromium). Where the browser takes a moment to tell (Firefox, WebKit), the probe
        // keeps going and `frame` starts the audio once it knows.
        #[cfg(feature = "audio")]
        ctx.start_audio_if_allowed();
        let game = match G::init(&mut ctx) {
            Ok(g) => g,
            Err(e) => {
                log::error!("game init failed: {e:?}");
                event_loop.exit();
                return;
            }
        };
        // Start the clock after `G::init`, so a slow init does not show up as the first
        // frame's `delta` or as a jump in `elapsed`.
        ctx.time = Time::new();
        ctx.window.request_redraw();
        #[cfg(target_arch = "wasm32")]
        let canvas_watch = {
            crate::web::CanvasWatch::new(
                &ctx.window,
                #[cfg(feature = "audio")]
                ctx.audio
                    .as_ref()
                    .map(game_toolkit_audio::Audio::detach_handle),
            )
            .inspect_err(|e| log::warn!("not watching the canvas for detach: {e:?}"))
            .ok()
        };
        self.state = Some(RunState {
            ctx,
            game,
            #[cfg(target_arch = "wasm32")]
            canvas_watch,
        });
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        self.last_frame = web_time::Instant::now();
        if std::mem::take(&mut self.paused_logged) {
            log::info!("the window is shown again, the game goes on");
            // Don't replay the pause, as after a minimize.
            self.accumulator = Duration::ZERO;
            state.ctx.time.skip_next_delta();
        }
        // Ask for the next frame now: it comes when the windowing system wants one. Not while
        // minimized, where the restoring resize asks, nor offscreen, where none is needed.
        if !self.minimized && !self.offscreen {
            state.ctx.window.request_redraw();
        }
        // Before the tick, so a reattach zeroes this frame's delta.
        #[cfg(target_arch = "wasm32")]
        if let Some(watch) = &state.canvas_watch {
            for attached in watch.take_changes() {
                if attached {
                    // Don't replay the time the canvas spent out of the page.
                    self.accumulator = Duration::ZERO;
                    state.ctx.time.skip_next_delta();
                }
                state.ctx.canvas_attached = attached;
                state
                    .game
                    .event(&mut state.ctx, &GameEvent::CanvasAttached(attached));
            }
        }

        state.ctx.time.tick();
        #[cfg(feature = "gamepad")]
        state.ctx.input.poll_gamepads();
        // The game may have changed the virtual resolution or scale mode last frame.
        state.ctx.sync_pointer_mapping();
        #[cfg(all(target_arch = "wasm32", feature = "audio"))]
        state.ctx.poll_autoplay();
        for error in state.ctx.gfx.take_device_errors() {
            state
                .game
                .event(&mut state.ctx, &GameEvent::DeviceError(error));
        }
        if let Some(message) = state.ctx.gfx.take_device_lost() {
            state
                .game
                .event(&mut state.ctx, &GameEvent::DeviceLost(message));
        }

        let delta = match self.config.max_frame_time {
            Duration::ZERO => state.ctx.time.delta,
            cap => state.ctx.time.delta.min(cap),
        };
        match self.config.fixed_timestep {
            Some(step) => {
                self.accumulator += delta;
                let mut updated = false;
                while self.accumulator >= step {
                    state.game.update(&mut state.ctx, step.as_secs_f32());
                    // `update` may have changed the virtual resolution or scale mode: the
                    // next step and `render` read the pointer in the new canvas pixels.
                    state.ctx.sync_pointer_mapping();
                    self.accumulator -= step;
                    // Edges belong to the first step; later steps this frame shouldn't see
                    // the same press again. With no step at all they wait for the next frame.
                    if !updated {
                        state.ctx.input.end_frame();
                        updated = true;
                    }
                }
                state.ctx.time.alpha = alpha(self.accumulator, step);
            }
            None => {
                state.game.update(&mut state.ctx, delta.as_secs_f32());
                state.ctx.sync_pointer_mapping();
                state.ctx.input.end_frame();
            }
        }

        if state.ctx.quit_requested {
            event_loop.exit();
            return;
        }

        // Minimized: the surface can't be acquired, so don't try (and warn) every frame.
        if !has_area(state.ctx.window.inner_size()) {
            return;
        }

        match state.ctx.gfx.begin_frame() {
            Ok(mut frame) => {
                state.game.render(&mut state.ctx, &mut frame);
                state.ctx.gfx.present(frame);
                #[cfg(all(unix, not(any(target_vendor = "apple", target_os = "android"))))]
                if let Some(backdrop) = self.backdrop.take() {
                    backdrop.remove();
                }
                // Offscreen nothing else holds the loop back: don't let frames pile up. Wait
                // for the frame before this one, so the CPU records the next while the GPU
                // draws this one.
                #[cfg(not(target_arch = "wasm32"))]
                if self.offscreen {
                    let gfx = &state.ctx.gfx;
                    let this_frame = gfx.queue().submit([]);
                    if let Some(before) = self.in_flight.replace(this_frame) {
                        let wait = wgpu::PollType::Wait {
                            submission_index: Some(before),
                            timeout: None,
                        };
                        if let Err(e) = gfx.device().poll(wait) {
                            log::warn!("waiting for the GPU failed: {e:?}");
                        }
                    }
                }
            }
            Err(e) => {
                log::warn!("begin_frame failed: {e:?}");
                // The window's size, not `gfx.size()`: that is the virtual canvas when one is set.
                let size = state.ctx.window.inner_size();
                state.ctx.gfx.resize(size.width, size.height);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_is_fraction_of_step() {
        let step = Duration::from_millis(10);
        assert_eq!(alpha(Duration::ZERO, step), 0.0);
        assert!((alpha(Duration::from_millis(5), step) - 0.5).abs() < 1e-6);
        assert_eq!(alpha(Duration::from_millis(5), Duration::ZERO), 0.0);
    }

    /// The adapter choice reaches the renderer, and its defaults match `GraphicsConfig`'s.
    #[test]
    fn adapter_choice_is_forwarded() {
        let defaults = AppConfig::default().graphics_config();
        assert_eq!(
            defaults.power_preference,
            wgpu::PowerPreference::HighPerformance
        );
        assert_eq!(defaults.backends, wgpu::Backends::PRIMARY);

        let config = AppConfig::default()
            .with_power_preference(wgpu::PowerPreference::LowPower)
            .with_backends(wgpu::Backends::GL)
            .graphics_config();
        assert_eq!(config.power_preference, wgpu::PowerPreference::LowPower);
        assert_eq!(config.backends, wgpu::Backends::GL);
    }

    /// A zero fixed step would loop forever; it falls back to variable `dt`.
    #[test]
    fn zero_fixed_step_is_none() {
        let step = Duration::from_millis(10);
        assert_eq!(nonzero_step(Some(Duration::ZERO)), None);
        assert_eq!(nonzero_step(Some(step)), Some(step));
        assert_eq!(nonzero_step(None), None);
    }

    /// Zero on either side means there is nothing to draw into.
    #[test]
    fn zero_sizes_have_no_area() {
        use winit::dpi::PhysicalSize;
        assert!(has_area(PhysicalSize::new(1, 1)));
        assert!(!has_area(PhysicalSize::new(0, 0)));
        assert!(!has_area(PhysicalSize::new(640, 0)));
        assert!(!has_area(PhysicalSize::new(0, 480)));
    }

    /// Only a lifting finger and a button press count as activation, matching the browser.
    #[cfg(feature = "audio")]
    #[test]
    fn touch_gesture_is_the_lift() {
        use winit::event::{DeviceId, ElementState, MouseButton, Touch, TouchPhase};

        let touch = |phase| {
            WindowEvent::Touch(Touch {
                device_id: DeviceId::dummy(),
                phase,
                location: winit::dpi::PhysicalPosition::new(0.0, 0.0),
                force: None,
                id: 0,
            })
        };
        let mouse = |state| WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button: MouseButton::Left,
        };

        assert!(is_user_gesture(&touch(TouchPhase::Ended)));
        assert!(!is_user_gesture(&touch(TouchPhase::Started)));
        assert!(!is_user_gesture(&touch(TouchPhase::Moved)));
        assert!(!is_user_gesture(&touch(TouchPhase::Cancelled)));
        assert!(is_user_gesture(&mouse(ElementState::Pressed)));
        assert!(!is_user_gesture(&mouse(ElementState::Released)));
        assert!(!is_user_gesture(&WindowEvent::Focused(true)));
    }

    /// Releases pass the egui filter; presses and moves do not.
    #[test]
    fn releases_are_always_forwarded() {
        use winit::event::{DeviceId, ElementState, MouseButton, Touch, TouchPhase};

        let mouse = |state| WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button: MouseButton::Left,
        };
        let touch = |phase| {
            WindowEvent::Touch(Touch {
                device_id: DeviceId::dummy(),
                phase,
                location: winit::dpi::PhysicalPosition::new(0.0, 0.0),
                force: None,
                id: 0,
            })
        };

        assert!(is_release(&mouse(ElementState::Released)));
        assert!(!is_release(&mouse(ElementState::Pressed)));
        assert!(is_release(&touch(TouchPhase::Ended)));
        assert!(is_release(&touch(TouchPhase::Cancelled)));
        assert!(!is_release(&touch(TouchPhase::Started)));
        assert!(!is_release(&touch(TouchPhase::Moved)));
        assert!(!is_release(&WindowEvent::Focused(true)));
    }
}
