use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
#[cfg(feature = "audio")]
use game_toolkit_audio::SoundId;
use game_toolkit_gfx::{EnvironmentId, TextureId};
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use crate::Rng;
use crate::app::AppConfig;
use crate::time::Time;

#[non_exhaustive]
pub enum GameEvent {
    /// The window's new size in physical pixels. Never zero on either side: the `0 x 0`
    /// resize of a minimized window (Windows) is dropped, and the game keeps its last size.
    /// While minimized the game is paused (no `update` or `render`); the first frame after
    /// the restore has a zero `delta`.
    Resized {
        width: u32,
        height: u32,
    },
    FocusChanged(bool),
    CloseRequested,
    /// Web only: the host page took the game's canvas out of the document (`false`: an SPA
    /// route change, a component unmounting) or put it back (`true`). The browser sends no
    /// frames to a detached canvas, so both arrive together, on the first frame after it
    /// returns; with the `audio` feature the audio output is already suspended in between
    /// (see `Audio::suspend` to keep it paused, e.g. behind a pause menu). Also see
    /// [`Context::canvas_attached`].
    CanvasAttached(bool),
    /// Web only: the GPU device reported an error nothing caught, e.g. a validation error from
    /// a custom pass or a surface that couldn't be configured. Also logged with `log::error!`.
    /// Natively wgpu panics on these instead. See
    /// [`Graphics::take_device_errors`](game_toolkit_gfx::Graphics::take_device_errors).
    DeviceError(String),
    /// The GPU device is gone (driver crash, GPU reset, or a browser that can't present from
    /// the chosen GPU), with the driver's message. Sent once, also logged with `log::error!`.
    /// Nothing drawn appears any more, so tell the player outside the canvas, e.g. through the
    /// page's DOM, and save what matters. See
    /// [`Graphics::take_device_lost`](game_toolkit_gfx::Graphics::take_device_lost).
    DeviceLost(String),
}

pub struct Context {
    pub gfx: game_toolkit_gfx::Graphics,
    /// The audio output (feature `audio`); `None` when the device couldn't be opened.
    #[cfg(feature = "audio")]
    pub audio: Option<game_toolkit_audio::Audio>,
    pub input: game_toolkit_input::Input,
    pub assets: game_toolkit_assets::Assets,
    pub time: Time,
    pub rng: Rng,
    pub window: Arc<Window>,
    pub(crate) quit_requested: bool,
    pub(crate) canvas_attached: bool,
    /// Waiting for the browser to say whether audio may start without a gesture.
    #[cfg(all(target_arch = "wasm32", feature = "audio"))]
    pub(crate) autoplay: Option<crate::web::AutoplayProbe>,
}

/// The asynchronous half of context setup: GPU init and (on the web) asset preloading.
/// Produced by [`init_parts`], turned into a [`Context`] by [`Context::from_parts`].
pub(crate) struct Parts {
    pub(crate) gfx: game_toolkit_gfx::Graphics,
    assets: game_toolkit_assets::Assets,
}

/// Create the game window. On the web it renders into the `<canvas>` named by
/// [`AppConfig::canvas_id`], or into a new canvas appended to `<body>`. The native window
/// starts hidden: the X11 background and the AccessKit adapter have to exist before it is shown.
pub(crate) fn create_window(
    event_loop: &ActiveEventLoop,
    config: &AppConfig,
) -> Result<Arc<Window>> {
    let mut attrs = Window::default_attributes()
        .with_title(&config.title)
        .with_visible(cfg!(target_arch = "wasm32"));
    // On the web an inner size becomes inline CSS that overrides the page's own.
    if !(cfg!(target_arch = "wasm32") && config.web_css_size) {
        attrs = attrs.with_inner_size(winit::dpi::LogicalSize::new(config.width, config.height));
    }
    #[cfg(target_arch = "wasm32")]
    let attrs = crate::web::canvas_attributes(attrs, config.canvas_id.as_deref())?;
    Ok(Arc::new(event_loop.create_window(attrs)?))
}

/// The environment variable that makes [`crate::run`] draw offscreen: frames go into a
/// texture and the window stays hidden, so they don't wait for a compositor to show it.
/// `request_screenshot` saves them as usual.
pub(crate) const OFFSCREEN_VAR: &str = "GAME_TOOLKIT_OFFSCREEN";

/// Whether [`OFFSCREEN_VAR`] is set to something other than empty, `0` or `false`. Always
/// `false` on the web, where the browser shows the canvas.
pub(crate) fn offscreen_requested() -> bool {
    !cfg!(target_arch = "wasm32")
        && std::env::var(OFFSCREEN_VAR).is_ok_and(|v| !matches!(v.trim(), "" | "0" | "false"))
}

/// Initialize the GPU and the asset store. Awaited with `pollster` on native; on the web it
/// runs as a browser task because adapter/device requests resolve as JS promises. `offscreen`
/// draws into a texture instead of onto the window ([`offscreen_requested`]).
pub(crate) async fn init_parts(
    window: Arc<Window>,
    config: AppConfig,
    offscreen: bool,
) -> Result<Parts> {
    let graphics = config.graphics_config();
    let gfx = if offscreen {
        log::info!("{OFFSCREEN_VAR} is set: drawing offscreen, the window stays hidden");
        game_toolkit_gfx::Graphics::offscreen_window(window, &graphics).await?
    } else {
        game_toolkit_gfx::Graphics::new(window, &graphics).await?
    };
    let assets = open_assets(&config).await?;
    Ok(Parts { gfx, assets })
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::unused_async)]
async fn open_assets(config: &AppConfig) -> Result<game_toolkit_assets::Assets> {
    use game_toolkit_assets::Assets;
    let mut assets = Assets::new(&config.asset_root).or_else(|e| {
        log::warn!(
            "asset root {} unusable ({e}); falling back to cwd",
            config.asset_root.display()
        );
        Assets::new(".")
    })?;
    // Debug builds warn about assets the web build wouldn't preload.
    if let Some(paths) = &config.web_preload {
        assets.set_web_preload(paths);
    }
    Ok(assets)
}

#[cfg(target_arch = "wasm32")]
async fn open_assets(config: &AppConfig) -> Result<game_toolkit_assets::Assets> {
    let mut assets = game_toolkit_assets::Assets::new(&config.asset_root)?;
    let paths = match &config.web_preload {
        Some(paths) => paths.clone(),
        None => assets.fetch_manifest().await?,
    };
    log::info!("preloading {} asset(s)", paths.len());
    assets.preload(paths).await?;
    Ok(assets)
}

impl Context {
    pub(crate) fn from_parts(window: Arc<Window>, parts: Parts, config: &AppConfig) -> Self {
        #[cfg(feature = "audio")]
        let audio = match game_toolkit_audio::Audio::new() {
            Ok(a) => Some(a),
            Err(e) => {
                log::warn!("audio init failed, continuing muted: {e}");
                None
            }
        };
        let mut input = game_toolkit_input::Input::new();
        input.set_touch_emulates_mouse(config.touch_emulates_mouse);
        Self {
            gfx: parts.gfx,
            #[cfg(feature = "audio")]
            audio,
            input,
            assets: parts.assets,
            time: Time::new(),
            rng: Rng::new(config.random_seed),
            window,
            quit_requested: false,
            canvas_attached: true,
            #[cfg(all(target_arch = "wasm32", feature = "audio"))]
            autoplay: None,
        }
    }

    /// Point the input's mouse and touch mapping at where the canvas lands in the window.
    pub(crate) fn sync_pointer_mapping(&mut self) {
        let mapping = pointer_mapping(self.gfx.canvas_rect(), self.gfx.size());
        self.input.set_pointer_mapping(mapping);
    }

    /// Capture the mouse for first-person look: hide the cursor and keep it in the window,
    /// then read [`Input::mouse_motion`](game_toolkit_input::Input::mouse_motion). `false`
    /// gives it back.
    ///
    /// The cursor is locked in place where the platform can, else confined to the window (X11).
    /// The browser only allows it in response to a click or key press, and takes it back on
    /// Escape without telling: check `document.pointerLockElement` there.
    ///
    /// With `GAME_TOOLKIT_OFFSCREEN` set it does nothing and succeeds.
    ///
    /// # Errors
    ///
    /// When the platform refuses both modes; the cursor is then visible and free.
    pub fn capture_mouse(&self, on: bool) -> Result<()> {
        use winit::window::CursorGrabMode;
        // X11 refuses to grab the cursor for a hidden window, which would fail the game.
        if self.gfx.output_texture().is_some() {
            return Ok(());
        }
        let grabbed = if on {
            self.window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| self.window.set_cursor_grab(CursorGrabMode::Confined))
        } else {
            self.window.set_cursor_grab(CursorGrabMode::None)
        };
        self.window.set_cursor_visible(!(on && grabbed.is_ok()));
        grabbed.map_err(|e| anyhow::anyhow!("cannot capture the mouse: {e}"))
    }

    pub fn quit(&mut self) {
        self.quit_requested = true;
    }

    /// Whether the game's canvas is in the page, as of the last [`GameEvent::CanvasAttached`].
    /// Always `true` natively.
    pub fn canvas_attached(&self) -> bool {
        self.canvas_attached
    }

    /// Load a PNG from the asset root. Works on every platform: natively it reads the file and
    /// registers it for hot-reload ([`game_toolkit_gfx::Graphics::refresh_textures`]); on the
    /// web it decodes the preloaded bytes.
    pub fn load_texture(&mut self, rel: impl AsRef<Path>) -> Result<TextureId> {
        self.load_texture_as(rel.as_ref(), false)
    }

    /// [`Self::load_texture`] for an image whose pixels are values, not colours: a normal
    /// map above all. See [`game_toolkit_gfx::Graphics::load_texture_linear`].
    pub fn load_texture_linear(&mut self, rel: impl AsRef<Path>) -> Result<TextureId> {
        self.load_texture_as(rel.as_ref(), true)
    }

    /// Load an equirectangular image from the asset root to light the scene with
    /// (`Environment::image`), on every platform; see
    /// [`game_toolkit_gfx::Graphics::load_environment`]. Not hot-reloaded.
    pub fn load_environment(&mut self, rel: impl AsRef<Path>) -> Result<EnvironmentId> {
        let rel = rel.as_ref();
        #[cfg(not(target_arch = "wasm32"))]
        if !self.assets.is_loaded(rel) {
            let id = self.gfx.load_environment(self.assets.resolve(rel))?;
            self.assets.check_web_listed(rel);
            return Ok(id);
        }
        let bytes = self.assets.read(rel)?;
        self.gfx
            .load_environment_bytes(&bytes, Some(&rel.to_string_lossy()))
    }

    /// Load the image at `rel` as colours or, with `linear`, as values.
    fn load_texture_as(&mut self, rel: &Path, linear: bool) -> Result<TextureId> {
        #[cfg(not(target_arch = "wasm32"))]
        if !self.assets.is_loaded(rel) {
            let path = self.assets.resolve(rel);
            let id = if linear {
                self.gfx.load_texture_linear(path)?
            } else {
                self.gfx.load_texture(path)?
            };
            self.assets.check_web_listed(rel);
            return Ok(id);
        }
        let bytes = self.assets.read(rel)?;
        let label = rel.to_string_lossy();
        if linear {
            self.gfx.load_texture_bytes_linear(&bytes, Some(&label))
        } else {
            self.gfx.load_texture_bytes(&bytes, Some(&label))
        }
    }

    /// Load a pixel font from a glyph sheet PNG in the asset root, laid out as `layout`
    /// describes (e.g. `GridLayout::ascii(6, 8)`).
    pub fn load_bitmap_font(
        &mut self,
        rel: impl AsRef<Path>,
        layout: &game_toolkit_gfx::GridLayout,
    ) -> Result<game_toolkit_gfx::BitmapFont> {
        let bytes = self.assets.read(rel)?;
        game_toolkit_gfx::BitmapFont::from_grid(&mut self.gfx, &bytes, layout)
    }

    /// Load an AngelCode BMFont (text `.fnt`, one page) from the asset root; its page image is
    /// read from the file the `.fnt` names, relative to the `.fnt`. On the web, list both in
    /// the preload manifest.
    pub fn load_bmfont(&mut self, rel: impl AsRef<Path>) -> Result<game_toolkit_gfx::BitmapFont> {
        let rel = rel.as_ref();
        let fnt = String::from_utf8(self.assets.read(rel)?)
            .map_err(|e| anyhow::anyhow!("{}: not UTF-8 ({e})", rel.display()))?;
        let page = game_toolkit_gfx::BitmapFont::bmfont_page_file(&fnt)
            .ok_or_else(|| anyhow::anyhow!("{}: no page file", rel.display()))?;
        // The page must sit next to the .fnt or below it: a crafted or careless `file=` with
        // `..` or an absolute path must not read outside the asset root.
        let page_path = Path::new(&page);
        if page_path.is_absolute()
            || page_path.components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            })
        {
            anyhow::bail!(
                "{}: page file {page:?} must be a relative path without `..`",
                rel.display()
            );
        }
        let page = rel.parent().unwrap_or(Path::new("")).join(page_path);
        let png = self.assets.read(&page)?;
        game_toolkit_gfx::BitmapFont::from_bmfont(&mut self.gfx, &fnt, &png)
    }

    /// Load an indexed-colour PNG from the asset root as a texture of palette indices, for an
    /// indexed canvas (feature `indexed`); also returns the PNG's palette. See
    /// [`Graphics::enable_indexed`](game_toolkit_gfx::Graphics::enable_indexed).
    #[cfg(feature = "indexed")]
    pub fn load_indexed_texture(
        &mut self,
        rel: impl AsRef<Path>,
    ) -> Result<(TextureId, game_toolkit_gfx::Palette)> {
        let rel = rel.as_ref();
        let bytes = self.assets.read(rel)?;
        self.gfx
            .load_indexed_texture(&bytes, Some(&rel.to_string_lossy()))
    }

    /// Load a sound (wav/ogg/flac/mp3) from the asset root. `Ok(None)` when audio is muted
    /// because the backend failed to initialize. Feature `audio`.
    #[cfg(feature = "audio")]
    pub fn load_sound(&mut self, rel: impl AsRef<Path>) -> Result<Option<SoundId>> {
        let Some(audio) = self.audio.as_mut() else {
            return Ok(None);
        };
        let bytes = self.assets.read(rel)?;
        audio.load_sound_bytes(bytes).map(Some)
    }

    /// Open the audio device on the first user gesture, or at startup on the web if the page
    /// already had one. Browsers keep audio suspended until then; natively the device is
    /// already open and this is a no-op.
    #[cfg(feature = "audio")]
    pub(crate) fn start_audio(&mut self) {
        if let Some(audio) = self.audio.as_mut()
            && !audio.is_started()
            && let Err(e) = audio.start()
        {
            log::warn!("audio start failed, continuing muted: {e}");
            self.audio = None;
        }
    }

    /// Start audio as soon as the browser allows it without another user gesture, e.g. when
    /// the host page tells the game the player is back after interacting with the page. The
    /// toolkit does this by itself at startup; call it again when a gesture may have happened
    /// on the page since (outside the canvas, so the toolkit didn't see it).
    ///
    /// On the web it asks the browser and, if the answer is yes, starts the audio right away
    /// or within about 1.5 s (Firefox and WebKit take a moment to say so). Otherwise audio
    /// keeps waiting for the first key press, click or touch on the canvas. Natively the
    /// device is open from the start and this does nothing. Feature `audio`.
    #[cfg(feature = "audio")]
    pub fn start_audio_if_allowed(&mut self) {
        #[cfg(target_arch = "wasm32")]
        if self.audio.as_ref().is_some_and(|a| !a.is_started()) && self.autoplay.is_none() {
            self.autoplay = crate::web::AutoplayProbe::start();
            self.poll_autoplay();
        }
    }

    /// Act on the autoplay probe's answer, if there is one yet.
    #[cfg(all(target_arch = "wasm32", feature = "audio"))]
    pub(crate) fn poll_autoplay(&mut self) {
        use crate::web::Autoplay;
        let Some(probe) = &self.autoplay else {
            return;
        };
        // A gesture on the canvas may have started the audio in the meantime.
        let started = self
            .audio
            .as_ref()
            .is_none_or(game_toolkit_audio::Audio::is_started);
        let answer = if started {
            Autoplay::Denied
        } else {
            probe.poll()
        };
        match answer {
            Autoplay::Pending => {}
            Autoplay::Denied => self.autoplay = None,
            Autoplay::Allowed => {
                self.autoplay = None;
                log::info!("audio allowed without a gesture, starting it now");
                self.start_audio();
            }
        }
    }
}

/// The input mapping from window to canvas pixels for a canvas of `size` placed at `rect`
/// (`None`: no virtual resolution or pixel scale, positions stay in window pixels).
fn pointer_mapping(
    rect: Option<game_toolkit_gfx::CanvasRect>,
    size: (u32, u32),
) -> Option<game_toolkit_input::PointerMapping> {
    rect.map(|rect| {
        let scale = rect.canvas_per_window([size.0, size.1]);
        game_toolkit_input::PointerMapping {
            origin: (rect.origin[0], rect.origin[1]),
            scale: (scale[0], scale[1]),
        }
    })
}

#[cfg(test)]
mod tests {
    use game_toolkit_gfx::CanvasRect;
    use game_toolkit_input::Input;

    use super::pointer_mapping;

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3
    }

    /// After a runtime switch from 640 x 360 (integer x3) to 800 x 600 (fractional fit) on a
    /// 1080p window, the pointer maps to the new canvas as soon as the mapping is synced:
    /// `Input` applies the mapping when read, not when the cursor moved.
    #[test]
    fn pointer_follows_a_runtime_resolution_change() {
        let mut input = Input::new();
        input.handle_window_event(&winit::event::WindowEvent::CursorMoved {
            device_id: winit::event::DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(960.0, 540.0),
        });

        // 640 x 360 scaled by 3 fills the window.
        let rect = CanvasRect {
            origin: [0.0, 0.0],
            size: [1920.0, 1080.0],
        };
        input.set_pointer_mapping(pointer_mapping(Some(rect), (640, 360)));
        assert!(close(input.mouse_pos(), (320.0, 180.0)));

        // 800 x 600 fit at 1.8x: 1440 x 1080, centred with 240-pixel bars.
        let rect = CanvasRect {
            origin: [240.0, 0.0],
            size: [1440.0, 1080.0],
        };
        input.set_pointer_mapping(pointer_mapping(Some(rect), (800, 600)));
        assert!(
            close(input.mouse_pos(), (400.0, 300.0)),
            "{:?}",
            input.mouse_pos()
        );

        // Back to drawing straight into the window.
        input.set_pointer_mapping(pointer_mapping(None, (1920, 1080)));
        assert_eq!(input.mouse_pos(), (960.0, 540.0));
    }
}
