use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use wgpu::util::DeviceExt;
use winit::window::Window;

use crate::bitmap_font::BitmapFont;
use crate::camera::{Camera2D, CameraUniform};
use crate::camera3d::{Camera, Camera3D, Ray};
use crate::canvas::{self, Blit, Canvas, CanvasRect, RenderTexture, ScaleFilter, ScaleMode};
use crate::clusters::Clusters;
use crate::color::Color;
use crate::config::{self, GraphicsConfig};
use crate::custom::CustomPass;
use crate::frame::Frame;
use crate::hdr::{HDR_FORMAT, Hdr, Tonemap};
use crate::lights::{DirectionalShadow, Lights, SceneUniform, ShadowViews};
use crate::material::{
    Indirect, InstanceSetId, MaterialDesc, MaterialId, MeshBatcher, MeshBinds, PipelineSetup,
    Registries, SetDesc, ShadowBinds,
};
use crate::mesh::{
    MeshBuffers, MeshId, MeshIndex, MeshInstance, MeshRegistry, MeshSlice, MeshVertex,
};
use crate::post::{self, PostChain, PostEffect, PostEffectId, PostStage, SceneCamera, StageRun};
use crate::primitives::PrimitiveBatcher;
use crate::scene_view::{SceneView, ViewTargets};
use crate::shadow::{self, ShadowCast, ShadowMaps, ShadowState};
use crate::shapes::ShapeBatcher;
use crate::sprite::SpriteBatcher;
use crate::target::Targets;
use crate::text::{TextSystem, UiFont};
use crate::texture::{TextureArrayId, TextureFilter, TextureId, TextureRegistry, TextureWrap};
use crate::transform::Mat4;
#[cfg(feature = "vector")]
use crate::vector::VectorPass;

/// Where finished frames go.
enum Output {
    /// Onto a window's surface.
    Window {
        surface: wgpu::Surface<'static>,
        window: Arc<Window>,
    },
    /// Into a texture ([`Graphics::headless`]), with the window that is not drawn on, if any
    /// ([`Graphics::offscreen_window`]).
    Texture {
        texture: wgpu::Texture,
        window: Option<Arc<Window>>,
    },
}

/// The adapter and the device made on it.
pub(crate) struct Gpu {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// What the adapter lacks of `GraphicsConfig`'s requirements, when the config says to go
    /// on without them.
    pub unmet_requirements: Option<config::DeviceRequirementsError>,
}

/// The wgpu instance for `config`'s backends.
async fn instance(config: &GraphicsConfig) -> wgpu::Instance {
    let mut idesc = wgpu::InstanceDescriptor::new_without_display_handle();
    idesc.backends = config.backends;
    if let Some(factory) = &config.instance_factory {
        return factory(idesc);
    }
    // A browser may expose `navigator.gpu` yet hand out no adapter (headless Chrome, blocked
    // GPUs). This probes for a real WebGPU adapter and drops to WebGL2 when there is none;
    // natively it is a plain `Instance::new`.
    wgpu::util::new_instance_with_webgpu_detection(idesc).await
}

impl Gpu {
    /// Pick an adapter (one that can draw to `surface`, when there is one) and create the
    /// device `config` asks for. Fails with a
    /// [`DeviceRequirementsError`](crate::DeviceRequirementsError) when the adapter lacks a
    /// limit or feature from `config`.
    async fn request(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        config: &GraphicsConfig,
    ) -> Result<Self> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: config.power_preference,
                compatible_surface: surface,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .context("no compatible adapter")?;

        let info = adapter.get_info();
        let backend = info.backend;
        log::info!("wgpu adapter: {:?} ({backend:?})", info.name);
        let adapter_limits = adapter.limits();
        let adapter_features = config::usable_features(config, adapter.features());
        let (required_limits, required_features) =
            config::merged_requirements(config, backend, &adapter_limits, adapter_features, true);
        let checked = config::check_requirements(
            &info.name,
            backend,
            &adapter_limits,
            adapter_features,
            &required_limits,
            required_features,
        );
        let (required_limits, required_features, unmet_requirements) = match checked {
            Ok(()) => (required_limits, required_features, None),
            Err(err) if config.continue_without_requirements => {
                log::warn!("{err}; continuing without the game's required limits and features");
                let (limits, features) = config::merged_requirements(
                    config,
                    backend,
                    &adapter_limits,
                    adapter_features,
                    false,
                );
                (limits, features, Some(err))
            }
            Err(err) => return Err(err.into()),
        };
        let mut device_desc = wgpu::DeviceDescriptor {
            label: Some("toolkit.device"),
            required_features,
            required_limits,
            experimental_features: config.experimental_features,
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        };
        if let Some(hook) = &config.device_hook {
            hook(&adapter, &mut device_desc);
        }
        let (device, queue) = match &config.device_factory {
            Some(factory) => factory(&adapter, &device_desc).context("device_factory")?,
            None => adapter
                .request_device(&device_desc)
                .await
                .context("request_device")?,
        };
        Ok(Self {
            adapter,
            device,
            queue,
            unmet_requirements,
        })
    }
}

/// The texture a headless [`Graphics`] draws its frames into, as `config` describes it.
fn output_texture(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("headless.output"),
        size: wgpu::Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: config.format,
        usage: config.usage,
        view_formats: &config.view_formats,
        texture_binding_view_dimension: None,
    })
}

pub struct Graphics {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    /// Where finished frames go.
    output: Output,
    /// The size, format and view formats of the output: a surface's settings, or the same
    /// data for the texture of a headless one.
    surface_config: wgpu::SurfaceConfiguration,
    pub camera: Camera2D,
    camera_buf: wgpu::Buffer,
    pub(crate) camera_bg: wgpu::BindGroup,
    /// Layout of the camera bind groups (2D and 3D): one `mat4x4<f32>` uniform at binding 0.
    camera_bgl: wgpu::BindGroupLayout,
    pub(crate) sprites: SpriteBatcher,
    pub(crate) primitives: PrimitiveBatcher,
    pub(crate) shapes: ShapeBatcher,
    pub(crate) text: TextSystem,
    pub(crate) textures: TextureRegistry,
    /// Passes queued with `Painter::custom`, run at their layer.
    pub(crate) custom: crate::custom::CustomPasses,
    /// Scratch for [`Self::flush_into`]: the flush's distinct 2D layers, sorted ascending.
    /// Kept between flushes so steady-state flushes do not allocate.
    layer_scratch: Vec<i16>,
    pub(crate) clear_color: [f32; 4],
    texture_paths: HashMap<PathBuf, TextureId>,
    sample_count: u32,
    depth_format: Option<wgpu::TextureFormat>,
    /// Scene depth is reversed: cleared to 0, meshes test `Greater`, `camera3d` projects
    /// near to 1. See `GraphicsConfig::reversed_z`.
    reversed_z: bool,
    /// Multisampled color target (resolved to the surface) when `sample_count > 1`.
    msaa_view: Option<wgpu::TextureView>,
    /// Depth attachment when `depth_format` is set, also bindable without MSAA or when
    /// [`Self::msaa_depth_bindable`]. Recreated on resize.
    depth_view: Option<wgpu::TextureView>,
    /// How large the HDR scene is drawn, as a fraction of the painter's size.
    scene_scale: f32,
    /// The scene's own depth, when the scene is not as large as the painter's target.
    scene_depth: Option<wgpu::TextureView>,
    /// Whether a multisampled depth buffer can be bound, to copy it for the scene effects, and
    /// whether the scene effects get depth at all: not on GL, which WebGL2 is.
    msaa_depth_bindable: bool,
    /// Copies the multisampled depth for the scene effects; made when they first need it.
    depth_resolve: Option<crate::scene_depth::DepthResolve>,
    /// Draws [`Lights::sky`]; made when a frame first has one.
    sky_pass: Option<crate::sky::SkyPass>,
    /// The quad and the material of [`Painter::billboard`](crate::Painter::billboard); made
    /// with the first one.
    billboard: Option<(MeshId, MaterialId)>,
    /// The lines of [`Painter::line_3d`](crate::Painter::line_3d); made with the first one.
    lines: Option<crate::lines::Lines>,
    /// The 3D camera as uploaded at the start of this frame, for the scene effects.
    scene_camera: SceneCamera,
    /// Perspective camera for 3D meshes. Set its fields to move the view.
    pub camera3d: Camera3D,
    camera3d_buf: wgpu::Buffer,
    camera3d_bg: wgpu::BindGroup,
    /// Lights and fog of the 3D scene, uploaded at the start of each frame. The default
    /// reproduces the mesh path's fixed light; see [`Lights`].
    pub lights: Lights,
    /// More areas with shadows of the directional light (cascades) around its
    /// [`shadow`](crate::DirectionalLight::shadow), the smallest first; without that one they
    /// are ignored. A place takes its shadows from the first area that holds it and fades into
    /// the next one near the edge, so let each area hold the one before it. Up to
    /// [`MAX_DIRECTIONAL_SHADOWS`](crate::MAX_DIRECTIONAL_SHADOWS) areas in all, each with a
    /// map of 2048 x 2048 texels. Empty by default.
    ///
    /// All areas reach as far towards the light as the largest one does, so a tower outside a
    /// small area still casts its shadow into it. Each area is a render pass, but draws only
    /// the instances it needs; see [`MaterialDesc::vertex_reach`].
    pub outer_shadows: Vec<DirectionalShadow>,
    scene_buf: wgpu::Buffer,
    /// What `scene_buf` holds for this frame's camera: a scene view writes its own eye over
    /// it, then this again.
    scene_uniform: SceneUniform,
    /// The targets of the scene views, by their texture.
    scene_views: HashMap<TextureId, ViewTargets>,
    scene_bgl: wgpu::BindGroupLayout,
    scene_bg: wgpu::BindGroup,
    /// Shadow maps of the lights, read through `scene_bg`.
    shadows: ShadowMaps,
    /// The point lights that the scene uniform has no room for, read through `scene_bg`.
    clusters: Clusters,
    /// The environment's light (`Lights::environment`), read through `scene_bg`.
    ibl: crate::ibl::Ibl,
    /// The light probes of `Lights::probes`.
    probes: crate::probes::Probes,
    /// The ambient occlusion and contact shadows of `Lights::occlusion`.
    occlusion: crate::occlusion::Ao,
    /// The scene uniform alone, for the shadow passes' vertex stages.
    scene_uniform_bgl: wgpu::BindGroupLayout,
    scene_uniform_bg: wgpu::BindGroup,
    /// The colour formats meshes draw into; materials get a pipeline for each.
    mesh_formats: Vec<wgpu::TextureFormat>,
    /// The HDR scene target, when `GraphicsConfig::hdr` asked for it and the adapter can.
    hdr: Option<Hdr>,
    /// Exposure and bloom of the HDR scene; no effect unless [`Self::hdr_active`].
    pub tonemap: Tonemap,
    meshes: MeshRegistry,
    mesh_batcher: MeshBatcher,
    /// The scene's motion vectors, made when a scene effect first asks for them.
    motion: Option<crate::motion::Motion>,
    /// Times the render passes of a frame, while [`Self::set_pass_timing`] is on.
    pass_timer: crate::timing::PassTimer,
    /// Vello vector backend; composites over the 2D layers each frame. `None` on adapters
    /// without compute shaders (WebGL2), where vector drawing is skipped.
    #[cfg(feature = "vector")]
    pub(crate) vector: Option<VectorPass>,
    /// Whether the surface supports `COPY_SRC` (required to read frames back for screenshots).
    capture_copy_src: bool,
    /// Path to write a screenshot of the next presented frame, set by `request_screenshot`.
    pending_screenshot: Option<PathBuf>,
    adapter: wgpu::Adapter,
    adapter_info: wgpu::AdapterInfo,
    supports_compute: bool,
    /// What the device was created without (`continue_without_requirements`).
    unmet_requirements: Option<crate::DeviceRequirementsError>,
    /// Uncaptured device errors not yet taken by [`Self::take_device_errors`] (web only).
    device_errors: Arc<std::sync::Mutex<Vec<String>>>,
    /// Why the device was lost, until [`Self::take_device_lost`] takes it.
    device_lost: Arc<std::sync::Mutex<Option<String>>>,
    /// The offscreen scene the painter draws into: the virtual-resolution canvas, or a
    /// window-sized one while post effects are registered. `None`: straight to the surface.
    canvas: Option<Canvas>,
    virtual_resolution: Option<(u32, u32)>,
    /// Canvas scale that follows the window (`window / pixel_scale`); 1 is off. Takes
    /// precedence over `virtual_resolution`.
    pixel_scale: u32,
    blit: Blit,
    post: PostChain,
    /// Window-sized target the canvas is scaled into when window-stage effects run.
    window_scratch: Option<RenderTexture>,
    start: web_time::Instant,
    frame_count: u32,
    #[cfg(feature = "indexed")]
    indexed: Option<crate::indexed::IndexedState>,
    /// `disable_indexed` was called mid-frame; applied once the frame is presented.
    #[cfg(feature = "indexed")]
    disable_indexed_after_frame: bool,
    /// Between `begin_frame` and `present`.
    frame_active: bool,
    /// The built-in pixel font, uploaded on first use.
    pub(crate) builtin_font: Option<BitmapFont>,
    scale_mode: ScaleMode,
    scale_filter: ScaleFilter,
    border_color: Color,
    /// The window's AccessKit adapter until [`Self::take_accesskit`].
    #[cfg(all(feature = "accesskit", not(target_arch = "wasm32")))]
    pub(crate) accesskit: std::cell::Cell<Option<crate::AccessKit>>,
}

impl Graphics {
    /// Create the surface and device for `window`. Fails with a
    /// [`DeviceRequirementsError`](crate::DeviceRequirementsError) when the adapter lacks a
    /// limit or feature from `config`.
    pub async fn new(window: Arc<Window>, config: &GraphicsConfig) -> Result<Self> {
        let size = window.inner_size();
        let instance = instance(config).await;
        let surface = instance
            .create_surface(window.clone())
            .context("create_surface")?;
        let gpu = Gpu::request(&instance, Some(&surface), config).await?;
        let max_side = gpu.device.limits().max_texture_dimension_2d;
        let (width, height) = fit_surface(size.width.max(1), size.height.max(1), max_side);

        let caps = surface.get_capabilities(&gpu.adapter);
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::has_srgb_suffix)
            .unwrap_or(caps.formats[0]);
        let present_mode = if config.vsync {
            wgpu::PresentMode::AutoVsync
        } else {
            wgpu::PresentMode::AutoNoVsync
        };
        // Add COPY_SRC when the surface supports it so frames can be read back for
        // screenshots; fall back to render-only otherwise (screenshots become a no-op).
        let surface_usage = if caps.usages.contains(wgpu::TextureUsages::COPY_SRC) {
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
        } else {
            wgpu::TextureUsages::RENDER_ATTACHMENT
        };
        let surface_config = wgpu::SurfaceConfiguration {
            usage: surface_usage,
            format: surface_format,
            width,
            height,
            present_mode,
            desired_maximum_frame_latency: config.frame_latency,
            alpha_mode: caps.alpha_modes[0],
            view_formats: surface_view_formats(
                surface_format,
                gpu.adapter
                    .get_downlevel_capabilities()
                    .flags
                    .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS),
            ),
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&gpu.device, &surface_config);
        let output = Output::Window { surface, window };
        Ok(Self::build(gpu, surface_config, output, config))
    }

    /// Create a device without a window: frames are drawn into a `width` x `height` texture
    /// ([`Self::output_texture`]) instead of onto a surface. For tests, tools and servers that
    /// render images. Everything else works as with a window, with that texture in its place:
    /// [`Self::resize`] changes its size, and [`Self::request_screenshot`] saves it.
    /// `GraphicsConfig::vsync` has no meaning here, and what needs a window cannot be made for
    /// it: [`Self::window`] panics, so an egui overlay is out.
    ///
    /// Fails like [`Self::new`], and when the machine has no adapter at all.
    ///
    /// ```no_run
    /// # async fn demo() -> anyhow::Result<()> {
    /// use game_toolkit_gfx::{Graphics, GraphicsConfig};
    ///
    /// let mut gfx = Graphics::headless(640, 360, &GraphicsConfig::default()).await?;
    /// let mut frame = gfx.begin_frame()?;
    /// frame.painter(&mut gfx).rect([16.0, 16.0], [64.0, 64.0], [1.0, 0.0, 0.0, 1.0]);
    /// gfx.present(frame);
    /// let image = gfx.output_texture().expect("headless");
    /// # let _ = image;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn headless(width: u32, height: u32, config: &GraphicsConfig) -> Result<Self> {
        let instance = instance(config).await;
        let gpu = Gpu::request(&instance, None, config).await?;
        Ok(Self::offscreen(gpu, [width, height], config))
    }

    /// Like [`Self::headless`], at the window's size, but keeping the window for what needs
    /// one ([`Self::window`], egui): frames go into [`Self::output_texture`] and never onto
    /// the window, so nothing waits for the compositor to show it. For scripted runs that save
    /// screenshots while the window is hidden, where a compositor sends no frame callbacks and
    /// a game drawing onto the window pauses. `GraphicsConfig::vsync` has no meaning here.
    ///
    /// Fails like [`Self::headless`].
    pub async fn offscreen_window(window: Arc<Window>, config: &GraphicsConfig) -> Result<Self> {
        let size = window.inner_size();
        let instance = instance(config).await;
        let gpu = Gpu::request(&instance, None, config).await?;
        let mut gfx = Self::offscreen(gpu, [size.width, size.height], config);
        if let Output::Texture { window: slot, .. } = &mut gfx.output {
            *slot = Some(window);
        }
        Ok(gfx)
    }

    /// A [`Self::headless`] one on a device that exists already.
    pub(crate) fn offscreen(gpu: Gpu, size: [u32; 2], config: &GraphicsConfig) -> Self {
        let max_side = gpu.device.limits().max_texture_dimension_2d;
        let (width, height) = fit_surface(size[0].max(1), size[1].max(1), max_side);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        // Not a surface's settings, but the same data: the size, format and views of the
        // output texture, which is all the rest of the renderer reads from it.
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: surface_view_formats(
                format,
                gpu.adapter
                    .get_downlevel_capabilities()
                    .flags
                    .contains(wgpu::DownlevelFlags::VIEW_FORMATS),
            ),
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        let output = Output::Texture {
            texture: output_texture(&gpu.device, &surface_config),
            window: None,
        };
        Self::build(gpu, surface_config, output, config)
    }

    /// Everything that draws, for frames that go to `output`, which `surface_config` describes.
    fn build(
        gpu: Gpu,
        surface_config: wgpu::SurfaceConfiguration,
        output: Output,
        config: &GraphicsConfig,
    ) -> Self {
        let GraphicsConfig {
            depth_format,
            msaa_samples,
            hdr,
            reversed_z,
            virtual_resolution,
            pixel_scale,
            scale_mode,
            scale_filter,
            border_color,
            ..
        } = *config;
        let Gpu {
            adapter,
            device,
            queue,
            unmet_requirements,
        } = gpu;
        let info = adapter.get_info();
        let backend = info.backend;
        let device_errors = Arc::<std::sync::Mutex<Vec<String>>>::default();
        // Natively wgpu panics on an uncaptured error, which is loud enough. In the browser it
        // would only reach the console as a WebGPU warning, so log it as an error and hand it
        // to the game (`take_device_errors`).
        #[cfg(target_arch = "wasm32")]
        device.on_uncaptured_error(Arc::new({
            let device_errors = device_errors.clone();
            move |err: wgpu::Error| {
                log::error!("wgpu device error: {err}");
                if let Ok(mut errors) = device_errors.lock() {
                    errors.push(err.to_string());
                }
            }
        }));
        // Losing the device is not an uncaptured error on any platform: without this callback
        // the screen just stays black. `Destroyed` is a deliberate `Device::destroy`.
        let device_lost = Arc::<std::sync::Mutex<Option<String>>>::default();
        device.set_device_lost_callback({
            let device_lost = device_lost.clone();
            move |reason, message| {
                if reason == wgpu::DeviceLostReason::Destroyed {
                    return;
                }
                log::error!("wgpu device lost: {message}");
                if let Ok(mut lost) = device_lost.lock() {
                    *lost = Some(message);
                }
            }
        });
        let supports_compute = adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS);
        let (width, height) = (surface_config.width, surface_config.height);
        // Always render through an sRGB view, so shaders write linear color and the hardware
        // encodes it, the same on every platform. Surfaces without an sRGB format (WebGPU
        // canvases) still allow the sRGB variant as a view format.
        let format = surface_config.format.add_srgb_suffix();
        let capture_copy_src = surface_config.usage.contains(wgpu::TextureUsages::COPY_SRC);

        // With a virtual resolution everything the painter draws goes into the canvas, so the
        // cameras, text, attachments and vector target are all sized to it.
        let blit = Blit::new(&device, format);
        if pixel_scale > 1 && virtual_resolution.is_some() {
            log::warn!(
                "both pixel_scale and virtual_resolution are set; pixel_scale wins, \
                 virtual_resolution is ignored"
            );
        }
        let requested = canvas::requested_size([width, height], pixel_scale, virtual_resolution);
        let canvas = requested.map(|size| Canvas {
            tex: RenderTexture::new(&device, &blit, format, size, "canvas"),
            follows_window: false,
        });
        let [width, height] = canvas.as_ref().map_or([width, height], Canvas::size);

        let camera = Camera2D::new(width as f32, height as f32);
        let camera_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("camera.buf"),
            contents: bytemuck::bytes_of(&CameraUniform {
                view_proj: camera.view_proj(),
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera.bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let camera_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera.bg"),
            layout: &camera_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buf.as_entire_binding(),
            }],
        });

        let camera3d = Camera3D::new(width as f32 / height.max(1) as f32);
        let camera3d_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("camera3d.buf"),
            contents: bytemuck::bytes_of(&CameraUniform {
                view_proj: if reversed_z {
                    camera3d.view_proj_reversed_z()
                } else {
                    camera3d.view_proj()
                },
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera3d_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("camera3d.bg"),
            layout: &camera_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera3d_buf.as_entire_binding(),
            }],
        });

        let lights = Lights::default();
        let scene_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene.buf"),
            contents: bytemuck::bytes_of(&SceneUniform::new(&lights, camera3d.eye, 0.0)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let shadow_maps = ShadowMaps::layout_entries();
        let [cluster_lights, cluster_lists] = Clusters::layout_entries();
        let scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene.bgl"),
            entries: &[
                vec![
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    cluster_lights,
                    cluster_lists,
                ],
                shadow_maps.to_vec(),
                crate::ibl::Ibl::layout_entries().to_vec(),
                vec![
                    crate::probes::Probes::layout_entry(),
                    crate::occlusion::Ao::layout_entry(),
                ],
            ]
            .concat(),
        });
        let shadows = ShadowMaps::new(&device);
        let clusters = Clusters::new(&device);
        let ibl = crate::ibl::Ibl::new(&device);
        let probes = crate::probes::Probes::new(&device, &scene_bgl);
        let occlusion = crate::occlusion::Ao::new(&device, reversed_z);
        let scene_bg = shadows.bind_group(
            &device,
            &scene_bgl,
            &scene_buf,
            (&clusters, &ibl, &probes, &occlusion),
        );
        let scene_uniform_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene.uniform.bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let scene_uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene.uniform.bg"),
            layout: &scene_uniform_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: scene_buf.as_entire_binding(),
            }],
        });

        let sample_count = msaa_samples.max(1);
        let textures = TextureRegistry::new(&device, &queue);
        let sprites = SpriteBatcher::new(
            &device,
            format,
            &camera_bgl,
            &textures.layout,
            sample_count,
            depth_format,
        );
        let primitives =
            PrimitiveBatcher::new(&device, format, &camera_bgl, sample_count, depth_format);
        let shapes = ShapeBatcher::new(
            &device,
            format,
            &camera_bgl,
            &textures.layout,
            sample_count,
            depth_format,
        );
        let text = TextSystem::new(
            &device,
            &queue,
            format,
            width,
            height,
            sample_count,
            depth_format,
        );
        let msaa_depth_bindable = backend != wgpu::Backend::Gl;
        let (msaa_view, depth_view) = make_attachments(
            &device,
            [width, height],
            format,
            sample_count,
            depth_format,
            msaa_depth_bindable,
        );
        let hdr = match hdr.then(|| crate::hdr::unsupported(&adapter, &device, sample_count)) {
            Some(Some(why)) => {
                log::warn!("HDR off: {why}");
                None
            }
            Some(None) => Some(Hdr::new(&device, format, sample_count, [width, height])),
            None => None,
        };
        let meshes = MeshRegistry::new();
        let mesh_formats: Vec<_> = std::iter::once(format)
            .chain(hdr.is_some().then_some(HDR_FORMAT))
            .collect();
        let mesh_batcher = MeshBatcher::new(
            &device,
            &PipelineSetup {
                formats: &mesh_formats,
                camera_bgl: &camera_bgl,
                scene_bgl: &scene_bgl,
                scene_uniform_bgl: &scene_uniform_bgl,
                texture_bgl: &textures.layout,
                maps_bgl: &textures.maps_layout,
                sample_count,
                depth_format,
                reversed_z,
            },
        );
        // `camera_bgl` moves into `Self` below; everything that needs it is built by now.
        #[cfg(feature = "vector")]
        let vector = if supports_compute {
            Some(VectorPass::new(
                &device,
                format,
                sample_count,
                width,
                height,
            ))
        } else {
            log::error!("vector graphics disabled: adapter has no compute shaders ({backend:?})");
            None
        };

        Self {
            device,
            queue,
            output,
            surface_config,
            camera,
            camera_buf,
            camera_bg,
            camera_bgl,
            sprites,
            primitives,
            shapes,
            text,
            textures,
            custom: crate::custom::CustomPasses::default(),
            layer_scratch: Vec::new(),
            clear_color: [0.0, 0.0, 0.0, 1.0],
            texture_paths: HashMap::new(),
            sample_count,
            depth_format,
            reversed_z,
            msaa_view,
            depth_view,
            scene_scale: 1.0,
            scene_depth: None,
            msaa_depth_bindable,
            depth_resolve: None,
            sky_pass: None,
            billboard: None,
            lines: None,
            scene_camera: SceneCamera::new(&camera3d, reversed_z, None),
            scene_uniform: bytemuck::Zeroable::zeroed(),
            scene_views: HashMap::new(),
            camera3d,
            camera3d_buf,
            camera3d_bg,
            lights,
            outer_shadows: Vec::new(),
            scene_buf,
            scene_bgl,
            scene_bg,
            scene_uniform_bgl,
            scene_uniform_bg,
            shadows,
            clusters,
            ibl,
            probes,
            occlusion,
            mesh_formats,
            meshes,
            mesh_batcher,
            motion: None,
            pass_timer: crate::timing::PassTimer::default(),
            hdr,
            tonemap: Tonemap::default(),
            #[cfg(feature = "vector")]
            vector,
            capture_copy_src,
            pending_screenshot: None,
            adapter,
            adapter_info: info,
            supports_compute,
            unmet_requirements,
            device_errors,
            device_lost,
            canvas,
            virtual_resolution,
            pixel_scale,
            blit,
            post: PostChain::default(),
            window_scratch: None,
            start: web_time::Instant::now(),
            frame_count: 0,
            builtin_font: None,
            #[cfg(feature = "indexed")]
            indexed: None,
            #[cfg(feature = "indexed")]
            disable_indexed_after_frame: false,
            frame_active: false,
            scale_mode,
            scale_filter,
            border_color,
            #[cfg(all(feature = "accesskit", not(target_arch = "wasm32")))]
            accesskit: std::cell::Cell::new(None),
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let max_side = self.device.limits().max_texture_dimension_2d;
        let (width, height) = fit_surface(width, height, max_side);
        self.surface_config.width = width;
        self.surface_config.height = height;
        match &mut self.output {
            Output::Window { surface, .. } => surface.configure(&self.device, &self.surface_config),
            Output::Texture { texture, .. } => {
                *texture = output_texture(&self.device, &self.surface_config);
            }
        }
        // With a virtual resolution the drawing size stays put; only where the canvas lands
        // in the window moves.
        self.sync_canvas();
    }

    /// The size of the canvas that the game asked for; see [`canvas::requested_size`].
    fn requested_canvas(&self) -> Option<[u32; 2]> {
        let (width, height) = self.window_size();
        canvas::requested_size([width, height], self.pixel_scale, self.virtual_resolution)
    }

    /// Make the offscreen canvas match the requested size and post effects, and resize
    /// the render targets if the drawing size changed.
    fn sync_canvas(&mut self) {
        let before = self.canvas.as_ref().map(Canvas::size);
        let (w, h) = self.window_size();
        let wanted = match self.requested_canvas() {
            Some(size) => Some((size, false)),
            None if self.post.needs_canvas() || self.is_indexed() => Some(([w, h], true)),
            None => None,
        };
        let current = self.canvas.as_ref().map(|c| (c.size(), c.follows_window));
        if current != wanted {
            self.canvas = wanted.map(|(size, follows_window)| Canvas {
                tex: RenderTexture::new(
                    &self.device,
                    &self.blit,
                    self.surface_format(),
                    size,
                    "canvas",
                ),
                follows_window,
            });
        }
        let after = self.canvas.as_ref().map(Canvas::size);
        // Without a canvas the window size drives everything; resize on every call then.
        if after != before || after.is_none() {
            let (w, h) = self.size();
            self.resize_render_targets(w, h);
        }
    }

    /// Resize everything that draws at the render size (the canvas, else the window).
    fn resize_render_targets(&mut self, width: u32, height: u32) {
        let (msaa_view, depth_view) = make_attachments(
            &self.device,
            [width, height],
            self.surface_format(),
            self.sample_count,
            self.depth_format,
            self.msaa_depth_bindable,
        );
        self.msaa_view = msaa_view;
        self.depth_view = depth_view;
        if let Some(copies) = self.depth_resolve.as_mut() {
            copies.forget();
        }
        let scene = self.scaled([width, height]);
        if let Some(hdr) = self.hdr.as_mut() {
            hdr.resize(&self.device, scene);
        }
        // The painter's depth has the painter's size; a smaller scene needs its own.
        self.scene_depth = self
            .depth_format
            .filter(|_| scene != [width, height])
            .map(|format| {
                let (count, bindable) = (self.sample_count, self.msaa_depth_bindable);
                make_depth(&self.device, scene, format, count, bindable)
            });
        self.camera.resize(width as f32, height as f32);
        self.camera3d.resize(width as f32, height as f32);
        self.text.resize(&self.queue, width, height);
        #[cfg(feature = "vector")]
        if let Some(vector) = self.vector.as_mut() {
            vector.resize(&self.device, width, height);
        }
    }

    /// Draw into a fixed-size canvas of `(width, height)` pixels that is scaled onto the
    /// window, or (`None`) straight into the window again. Usually set once through
    /// `AppConfig::virtual_resolution`; changing it at runtime reallocates the canvas.
    /// See [`GraphicsConfig::virtual_resolution`].
    ///
    /// The toolkit's input follows right after the `update` that changed it: the next
    /// `update` step and `render` already read `mouse_pos` and touches in the new canvas
    /// pixels. With [`ScaleMode::Integer`], a canvas larger than the window is scaled down to
    /// fit (fractionally) rather than cropped; use [`Self::set_scale_mode`] for per-resolution
    /// choices, e.g. `Fit` for 800 x 600 on a 1080p screen.
    pub fn set_virtual_resolution(&mut self, resolution: Option<(u32, u32)>) {
        // A zero-sized canvas would give the cameras a zero viewport; use at least 1 x 1.
        let resolution = resolution.map(|(w, h)| (w.max(1), h.max(1)));
        if self.virtual_resolution == resolution {
            return;
        }
        self.virtual_resolution = resolution;
        self.sync_canvas();
    }

    /// The virtual resolution set by [`Self::set_virtual_resolution`], if any.
    pub fn virtual_resolution(&self) -> Option<(u32, u32)> {
        self.virtual_resolution
    }

    /// Run `effect` on every frame from now on, after the effects already in `stage`. See
    /// [`PostStage`] for the two stages and [`ShaderEffect`](crate::ShaderEffect) for
    /// single-shader effects. While any effect is registered, the scene is drawn into an
    /// offscreen texture (window-sized without a virtual resolution).
    pub fn add_post_effect(&mut self, stage: PostStage, effect: impl PostEffect) -> PostEffectId {
        let id = self.post.add(stage, Box::new(effect));
        self.sync_canvas();
        id
    }

    /// Whether the canvas holds palette indices (feature `indexed`); always `false` without it.
    pub fn is_indexed(&self) -> bool {
        #[cfg(feature = "indexed")]
        return self.indexed.is_some();
        #[cfg(not(feature = "indexed"))]
        false
    }

    /// Switch to indexed colour with `palette` in row 0: from the next frame on, the painter
    /// draws palette indices ([`Color::index`], textures from
    /// [`Self::load_indexed_texture`]) and the end of the frame looks them up, before post
    /// effects and the upscale. Works with or without a virtual resolution. Keep the
    /// [`PaletteCycle`](crate::PaletteCycle)s and rows, reset by [`Self::disable_indexed`].
    #[cfg(feature = "indexed")]
    pub fn enable_indexed(&mut self, palette: &crate::Palette) {
        // The latest call wins: cancel a `disable_indexed` deferred earlier in this frame.
        self.disable_indexed_after_frame = false;
        if self.hdr.is_some() && self.indexed.is_none() {
            log::warn!("indexed colour on: the 3D scene skips the HDR target while it lasts");
        }
        let format = self.surface_format();
        let state = self.indexed.get_or_insert_with(|| {
            crate::indexed::IndexedState::new(&self.device, &self.queue, format)
        });
        state.set_palette(&self.queue, 0, palette);
        self.sync_canvas();
    }

    /// Back to direct RGBA drawing; drops palettes and cycles.
    #[cfg(feature = "indexed")]
    pub fn disable_indexed(&mut self) {
        // During a frame, the canvas already holds indices: keep the palette until that frame
        // is resolved and presented, then switch.
        if self.frame_active {
            self.disable_indexed_after_frame = true;
            return;
        }
        self.indexed = None;
        self.sync_canvas();
    }

    /// Fill palette row `row` (`0..PALETTE_ROWS`). Row 0 shows unless
    /// [`Self::set_palette_blend`] picks others. Takes effect this frame; ignored when not
    /// indexed.
    #[cfg(feature = "indexed")]
    pub fn set_palette(&mut self, row: u32, palette: &crate::Palette) {
        if let Some(ix) = self.indexed.as_mut() {
            ix.set_palette(&self.queue, row, palette);
        }
    }

    /// Show row `row_a` crossfaded towards `row_b` by `t` (`0` = all `a`, `1` = all `b`), e.g.
    /// a day-night fade or a damage flash. Default: row 0, no blend.
    #[cfg(feature = "indexed")]
    pub fn set_palette_blend(&mut self, row_a: u32, row_b: u32, t: f32) {
        if let Some(ix) = self.indexed.as_mut() {
            ix.set_blend(row_a, row_b, t);
        }
    }

    /// Start rotating a range of palette entries; `None` when not indexed, when the range is
    /// empty or runs past index 255, or when
    /// [`MAX_PALETTE_CYCLES`](crate::MAX_PALETTE_CYCLES) are already running.
    #[cfg(feature = "indexed")]
    pub fn add_palette_cycle(
        &mut self,
        cycle: crate::PaletteCycle,
    ) -> Option<crate::PaletteCycleId> {
        self.indexed.as_mut()?.add_cycle(cycle)
    }

    /// Stop a palette cycle; returns whether it existed.
    #[cfg(feature = "indexed")]
    pub fn remove_palette_cycle(&mut self, id: crate::PaletteCycleId) -> bool {
        self.indexed.as_mut().is_some_and(|ix| ix.remove_cycle(id))
    }

    /// Upload an [`IndexedImage`](crate::IndexedImage) as a texture of indices for an indexed
    /// canvas: draw it like any sprite (untinted) and its pixels come out in the canvas
    /// palette's colours. Transparent indices (`tRNS` alpha 0) stay transparent.
    #[cfg(feature = "indexed")]
    pub fn create_indexed_texture(
        &mut self,
        image: &crate::IndexedImage,
        label: Option<&str>,
    ) -> TextureId {
        self.create_texture_rgba(image.width, image.height, &image.index_texels(), label)
    }

    /// Decode an indexed PNG and upload its indices ([`Self::create_indexed_texture`]);
    /// returns the texture and the PNG's own palette, e.g. for
    /// [`Self::enable_indexed`].
    #[cfg(feature = "indexed")]
    pub fn load_indexed_texture(
        &mut self,
        png: &[u8],
        label: Option<&str>,
    ) -> Result<(TextureId, crate::Palette)> {
        let image = crate::IndexedImage::from_png(png)?;
        let id = self.create_indexed_texture(&image, label);
        Ok((id, image.palette))
    }

    /// Remove an effect; returns whether it existed.
    pub fn remove_post_effect(&mut self, id: PostEffectId) -> bool {
        let removed = self.post.remove(id);
        self.sync_canvas();
        removed
    }

    /// Switch an effect off (skipped, keeps its place) or back on. Unknown ids are ignored.
    pub fn set_post_effect_enabled(&mut self, id: PostEffectId, enabled: bool) {
        if !self.post.set_enabled(id, enabled) {
            log::warn!("set_post_effect_enabled: unknown {id:?}");
        }
    }

    /// Whether an effect is enabled; `None` for an unknown id.
    pub fn post_effect_enabled(&self, id: PostEffectId) -> Option<bool> {
        self.post.is_enabled(id)
    }

    /// The effect behind `id` as its concrete type, to change its settings, e.g.
    /// `gfx.post_effect_mut::<ShaderEffect>(id).unwrap().set_params(&p)`. `None` for an
    /// unknown id or another type.
    pub fn post_effect_mut<T: PostEffect>(&mut self, id: PostEffectId) -> Option<&mut T> {
        self.post.get_mut(id)?.downcast_mut::<T>()
    }

    /// How the canvas is scaled onto the window. Takes effect on the next frame.
    pub fn set_scale_mode(&mut self, mode: ScaleMode) {
        self.scale_mode = mode;
    }

    pub fn scale_mode(&self) -> ScaleMode {
        self.scale_mode
    }

    /// Nearest (crisp, default) or linear filtering when scaling the canvas.
    pub fn set_scale_filter(&mut self, filter: ScaleFilter) {
        self.scale_filter = filter;
    }

    pub fn scale_filter(&self) -> ScaleFilter {
        self.scale_filter
    }

    /// Colour of the window area around the canvas (letterbox / pillarbox bars).
    pub fn set_border_color(&mut self, color: impl Into<Color>) {
        self.border_color = color.into();
    }

    pub fn border_color(&self) -> Color {
        self.border_color
    }

    /// Where the canvas lands in the window, in physical pixels, or `None` without a virtual
    /// resolution or pixel scale. Use [`CanvasRect::window_to_canvas`] to map window positions; the toolkit's
    /// `Input` already reports the mouse and touches in canvas pixels.
    pub fn canvas_rect(&self) -> Option<CanvasRect> {
        let size = self.requested_canvas()?;
        Some(canvas::layout(
            [self.surface_config.width, self.surface_config.height],
            size,
            self.scale_mode,
        ))
    }

    /// The offscreen texture the painter draws into, when there is one (a virtual resolution
    /// is set, post effects are registered or indexed colour is on), for games that record
    /// their own passes into it (in [`Self::surface_format`], at [`Self::size`]). Draw after
    /// the painter has flushed (it clears the canvas) and before [`Self::flush_pending`] or
    /// the end of the frame, which scale it onto the window. To draw under painter content,
    /// use [`Painter::custom`](crate::Painter::custom) instead.
    ///
    /// With indexed colour on ([`Self::is_indexed`]) it holds palette indices, not colours:
    /// write them with `index_out` from `INDEX_WGSL` (feature `indexed`). An RGBA pass would
    /// write meaningless indices; run colour effects as a [`PostEffect`] instead, which sees
    /// the resolved colours.
    pub fn canvas_view(&self) -> Option<&wgpu::TextureView> {
        self.canvas.as_ref().map(|c| &c.tex.view)
    }

    /// The window frames are presented to.
    ///
    /// # Panics
    ///
    /// On a [headless](Self::headless) `Graphics`, which has none; see [`Self::output_texture`].
    /// One made with [`Self::offscreen_window`] has its window.
    pub fn window(&self) -> &Arc<Window> {
        match &self.output {
            Output::Window { window, .. }
            | Output::Texture {
                window: Some(window),
                ..
            } => window,
            Output::Texture { window: None, .. } => panic!("a headless Graphics has no window"),
        }
    }

    /// The texture a [headless](Self::headless) or [offscreen](Self::offscreen_window)
    /// `Graphics` draws its frames into: an
    /// `Rgba8UnormSrgb` one of [`Self::window_size`] pixels that can be copied from and bound.
    /// It holds the last frame given to [`Self::present`]; a [`Self::resize`] replaces it.
    /// `None` when frames go onto a window.
    pub fn output_texture(&self) -> Option<&wgpu::Texture> {
        match &self.output {
            Output::Window { .. } => None,
            Output::Texture { texture, .. } => Some(texture),
        }
    }

    /// The pixels of the frame a [headless](Self::headless) `Graphics` presented last: rows of
    /// RGBA bytes, top row first, [`Self::window_size`] large, sRGB-encoded as in a PNG. Waits
    /// for the GPU, so it is for tests and tools. `None` with a window, and when the read
    /// fails (logged). Not on the web, which cannot wait; copy [`Self::output_texture`] there.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_output(&self) -> Option<Vec<u8>> {
        let texture = self.output_texture()?;
        match miniscreenshot_wgpu::capture(&self.device, &self.queue, texture) {
            Ok(shot) => Some(shot.into_data()),
            Err(e) => {
                log::warn!("reading the output failed: {e}");
                None
            }
        }
    }

    /// The size the painter draws at, in pixels: the virtual resolution when one is set,
    /// else the window's size. Lay out the game with this.
    pub fn size(&self) -> (u32, u32) {
        match &self.canvas {
            Some(c) => (c.size()[0], c.size()[1]),
            None => self.window_size(),
        }
    }

    /// The window's (surface's) size in physical pixels, whether or not a virtual resolution
    /// is set. Overlays drawn onto the window itself (egui) use this.
    pub fn window_size(&self) -> (u32, u32) {
        (self.surface_config.width, self.surface_config.height)
    }

    /// The color format the frame is rendered in: always an sRGB format, possibly a view of a
    /// non-sRGB surface. Build render pipelines that draw into a [`Frame`] with this.
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        render_format(&self.surface_config)
    }

    /// The format of [`Frame::overlay_view_and_encoder`]'s view: the window's non-sRGB format,
    /// so what a pass writes is stored as is. Build pipelines for overlays that output
    /// gamma-space colours (egui) with this. Falls back to [`Self::surface_format`] where the
    /// backend cannot view an sRGB surface as non-sRGB (GL).
    pub fn overlay_format(&self) -> wgpu::TextureFormat {
        overlay_format(&self.surface_config)
    }

    /// Multisample state matching the painter's render target (`AppConfig::msaa_samples`),
    /// for pipelines that draw in a [`Painter::custom`](crate::Painter::custom) pass.
    pub fn multisample(&self) -> wgpu::MultisampleState {
        crate::target::multisample(self.sample_count)
    }

    /// Depth-stencil state matching the painter's render target, for pipelines that draw in
    /// a [`Painter::custom`](crate::Painter::custom) pass: `None` without a depth buffer, else
    /// one that neither tests nor writes depth.
    pub fn depth_stencil(&self) -> Option<wgpu::DepthStencilState> {
        self.depth_format.map(crate::target::no_write_depth)
    }

    /// Whether the scene depth is reversed (`AppConfig::reversed_z`): 1 at the near plane, 0
    /// at the far plane, cleared to 0, meshes testing `Greater`. Else standard Z: 0 near, 1
    /// far, cleared to 1, `Less`.
    pub fn reversed_z(&self) -> bool {
        self.reversed_z
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// The adapter the device was created on, for libraries that need it beside the device,
    /// such as `dlss_wgpu`'s `render`.
    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    /// The GPU adapter the device was created on: its name, vendor and backend.
    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }

    /// The graphics backend in use, e.g. `Vulkan`, `Metal`, `BrowserWebGpu` or `Gl`
    /// (WebGL2 on the web).
    pub fn backend(&self) -> wgpu::Backend {
        self.adapter_info.backend
    }

    /// Whether compute shaders are available. `false` on WebGL2, the web fallback when the
    /// browser has no WebGPU; check this in `Game::init` to show a "WebGPU required" message
    /// instead of failing. The device's limits and features are on [`Self::device`].
    pub fn supports_compute(&self) -> bool {
        self.supports_compute
    }

    /// Whether the light probes ([`Lights::probes`](crate::Lights::probes)) trace rays: the
    /// device has [`PROBE_TRACING`](crate::PROBE_TRACING).
    pub fn traces_probes(&self) -> bool {
        self.probes.traced()
    }

    /// The required limits and features the device was created without, when
    /// `continue_without_requirements` is set and the adapter couldn't provide them; `None`
    /// when everything was met. Check it in `Game::init` to show a "this browser/GPU is not
    /// supported" screen through the painter instead of failing to start.
    pub fn unmet_requirements(&self) -> Option<&crate::DeviceRequirementsError> {
        self.unmet_requirements.as_ref()
    }

    /// GPU validation and out-of-memory errors no error scope caught, oldest first, since the
    /// last call. Only filled on the web, where the browser would otherwise just log a
    /// warning; natively wgpu panics on them. The toolkit's game loop drains this every frame
    /// into `GameEvent::DeviceError`.
    pub fn take_device_errors(&mut self) -> Vec<String> {
        self.device_errors
            .lock()
            .map(|mut errors| std::mem::take(&mut *errors))
            .unwrap_or_default()
    }

    /// The message of a GPU device loss (driver crash, GPU reset or removal), once, after it
    /// happened; also logged with `log::error!`. Nothing this `Graphics` draws appears any
    /// more: a game has to be restarted (on the web, the page reloaded). A deliberate
    /// `device().destroy()` is not reported. WebGL2 context loss isn't either, as wgpu doesn't
    /// see it. The toolkit's game loop turns this into `GameEvent::DeviceLost`.
    pub fn take_device_lost(&mut self) -> Option<String> {
        self.device_lost.lock().ok()?.take()
    }

    /// Load a PNG from disk and remember its path for [`Graphics::refresh_textures`]. Not
    /// available on the web; use [`Graphics::load_texture_bytes`] (or `ctx.load_texture`,
    /// which picks the right one per platform).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_texture(&mut self, path: impl AsRef<Path>) -> Result<TextureId> {
        self.load_texture_as(path.as_ref(), false)
    }

    /// [`Self::load_texture`] for an image whose pixels are values, not colours: a normal
    /// map above all. They are sampled as stored, where a colour texture is decoded from
    /// sRGB. Hot-reload keeps it that way.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_texture_linear(&mut self, path: impl AsRef<Path>) -> Result<TextureId> {
        self.load_texture_as(path.as_ref(), true)
    }

    /// Load the image at `path` as colours or, with `linear`, as values, and remember the
    /// path for [`Self::refresh_textures`].
    #[cfg(not(target_arch = "wasm32"))]
    fn load_texture_as(&mut self, path: &Path, linear: bool) -> Result<TextureId> {
        let gpu = (&self.device, &self.queue);
        let id = self.textures.load_file(gpu.0, gpu.1, path, linear)?;
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.texture_paths.insert(canon, id);
        Ok(id)
    }

    /// Size `[width, height]` in pixels that `s` takes up drawn at `size_px` (the widest line,
    /// and the height of all lines), for aligning text or sizing a box to fit. Uses the same
    /// layout as drawing, so the result matches `Painter::text` exactly; measuring and then
    /// drawing the same string shapes it once.
    pub fn measure_text(&mut self, s: &str, size_px: f32) -> [f32; 2] {
        self.text.measure(s, size_px)
    }

    /// The built-in 5 × 7 pixel font (6 × 8 cells, printable ASCII), uploaded on first use.
    /// [`Painter::pixel_text`](crate::Painter::pixel_text) draws with it; use this to
    /// [`measure`](BitmapFont::measure) text.
    pub fn builtin_font(&mut self) -> &BitmapFont {
        if self.builtin_font.is_none() {
            self.builtin_font = Some(BitmapFont::builtin(self));
        }
        self.builtin_font.as_ref().expect("just created")
    }

    /// Register an extra font face (TTF/OTF bytes) as a glyph fallback for text rendering.
    pub fn load_font_bytes(&mut self, bytes: Vec<u8>) {
        self.text.load_font_bytes(bytes);
    }

    /// Set the generic font family [`Painter::text`](crate::Painter::text) shapes with (sans,
    /// serif or monospace); resolved by the platform's font system.
    pub fn set_ui_font(&mut self, font: UiFont) {
        self.text.set_ui_font(font);
    }

    /// Decode a PNG held in memory and upload it. `label` names the texture in GPU debuggers
    /// and error messages.
    pub fn load_texture_bytes(&mut self, bytes: &[u8], label: Option<&str>) -> Result<TextureId> {
        self.textures
            .load_bytes(&self.device, &self.queue, bytes, label, false)
    }

    /// Load an equirectangular image to light the scene with ([`crate::Environment::image`]):
    /// a Radiance `.hdr` (linear, as it should be), or a PNG taken as sRGB colours. Its middle
    /// looks along -z, its right quarter along +x, its top row straight up. Not available on
    /// the web; use [`Self::load_environment_bytes`] (or `ctx.load_environment`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_environment(&mut self, path: impl AsRef<Path>) -> Result<crate::EnvironmentId> {
        let path = path.as_ref();
        let image = image::open(path).with_context(|| format!("loading {}", path.display()))?;
        let label = path.file_name().and_then(|s| s.to_str());
        self.ibl.load((&self.device, &self.queue), &image, label)
    }

    /// [`Self::load_environment`] from an encoded image in memory.
    pub fn load_environment_bytes(
        &mut self,
        bytes: &[u8],
        label: Option<&str>,
    ) -> Result<crate::EnvironmentId> {
        let image = image::load_from_memory(bytes)
            .with_context(|| format!("decoding {}", label.unwrap_or("environment")))?;
        self.ibl.load((&self.device, &self.queue), &image, label)
    }

    /// [`Self::load_texture_bytes`] for an image whose pixels are values, not colours; see
    /// [`Self::load_texture_linear`].
    pub fn load_texture_bytes_linear(
        &mut self,
        bytes: &[u8],
        label: Option<&str>,
    ) -> Result<TextureId> {
        self.textures
            .load_bytes(&self.device, &self.queue, bytes, label, true)
    }

    /// Re-decode any texture whose backing file is in `changed_paths` and update its bind
    /// group in place. Returns the number of textures actually reloaded.
    pub fn refresh_textures<I, P>(&mut self, changed_paths: I) -> usize
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut n = 0;
        for p in changed_paths {
            let canon = p
                .as_ref()
                .canonicalize()
                .unwrap_or_else(|_| p.as_ref().to_path_buf());
            if let Some(&id) = self.texture_paths.get(&canon) {
                match self.textures.reload(&self.device, &self.queue, id, &canon) {
                    Ok(()) => n += 1,
                    Err(e) => log::warn!("reload {} failed: {e:?}", canon.display()),
                }
            }
        }
        n
    }

    pub fn create_texture_rgba(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: Option<&str>,
    ) -> TextureId {
        self.textures
            .create_from_rgba(&self.device, &self.queue, width, height, rgba, label)
    }

    /// [`Self::create_texture_rgba`] for pixels that are values, not colours; see
    /// [`Self::load_texture_linear`].
    pub fn create_texture_rgba_linear(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: Option<&str>,
    ) -> TextureId {
        let gpu = (&self.device, &self.queue);
        self.textures
            .create_from_rgba_as(gpu, [width, height], rgba, label, true)
    }

    /// Overwrite the pixels of an existing texture without reallocating it, for content that
    /// changes every frame (a software-rendered framebuffer, a video frame). `rgba` must hold
    /// `width * height * 4` bytes for the texture's size; create the texture once with
    /// [`Self::create_texture_rgba`]. Unknown ids and size mismatches are logged and ignored.
    pub fn update_texture_rgba(&mut self, id: TextureId, rgba: &[u8]) {
        if !self
            .textures
            .write_rgba((&self.device, &self.queue), id, rgba)
        {
            log::warn!("update_texture_rgba: unknown or unwritable {id:?}, or wrong data size");
        }
    }

    /// Make a texture the game created itself drawable like any other [`TextureId`]: the
    /// output of a compute shader, a render target, a video frame decoded on the GPU. The
    /// registry takes ownership of `texture` and samples it through `view` (nearest filtering
    /// and [`TextureWrap::Clamp`], until changed with [`Self::set_texture_filter`] and
    /// [`Self::set_texture_wrap`]).
    ///
    /// `texture` needs [`wgpu::TextureUsages::TEXTURE_BINDING`] and `view` a filterable float
    /// format with a 2D dimension. The sprite shader reads `view` as linear color, so use an
    /// sRGB view (e.g. `Rgba8UnormSrgb`) for content authored in sRGB like PNG pixels. To
    /// write such a texture from a compute shader, create it as `Rgba8Unorm` with
    /// `STORAGE_BINDING` and `view_formats: &[Rgba8UnormSrgb]`, store through an `Rgba8Unorm`
    /// view and register an `Rgba8UnormSrgb` one created with `usage:
    /// Some(TEXTURE_BINDING)` (an sRGB view can't carry `STORAGE_BINDING`).
    /// [`Self::update_texture_rgba`] only writes textures with `COPY_DST` and 4 bytes per
    /// texel; others are logged and skipped.
    pub fn register_texture(
        &mut self,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        label: Option<&str>,
    ) -> TextureId {
        self.textures.register(&self.device, texture, view, label)
    }

    pub fn white_texture(&self) -> TextureId {
        self.textures.white()
    }

    /// Free a texture's GPU memory. Returns `false` for an unknown (or already removed) id and
    /// for [`Self::white_texture`], which stays. Ids are never reused: later draws of a removed
    /// id show white.
    pub fn remove_texture(&mut self, id: TextureId) -> bool {
        self.textures.remove(id)
    }

    /// Choose what `id` shows for UVs outside `0..1`: [`TextureWrap::Clamp`] (the default for
    /// every texture) stretches the edge texels, [`TextureWrap::Repeat`] and
    /// [`TextureWrap::MirrorRepeat`] tile. Set `Repeat` on a texture to tile it across one
    /// quad (`Painter::quad_textured` with UVs up to `[4.0, 10.0]`, a sprite with
    /// [`crate::SpriteInstance::with_uv`] beyond `1.0`) instead of drawing a quad per tile.
    /// Keep atlases on `Clamp`: their regions sample right up to the edge, and with wrapping
    /// a UV of exactly `1.0` bleeds in the opposite edge. The mode survives hot-reloads.
    /// Unknown ids are ignored.
    pub fn set_texture_wrap(&mut self, id: TextureId, wrap: TextureWrap) {
        if !self.textures.set_wrap(&self.device, id, wrap) {
            log::warn!("set_texture_wrap: unknown {id:?}");
        }
    }

    /// Choose how `id` is sampled: [`TextureFilter::Nearest`] (the default for every texture)
    /// for pixel art, [`TextureFilter::Linear`] for smooth pictures, and
    /// [`TextureFilter::Smooth`] for the surfaces of a 3D scene, with mipmaps (made here, for
    /// textures loaded or made from RGBA pixels) and anisotropic filtering. It holds for
    /// sprites and for textured mesh materials alike, and survives hot-reloads and
    /// [`Self::update_texture_rgba`]. Unknown ids are ignored.
    pub fn set_texture_filter(&mut self, id: TextureId, filter: TextureFilter) {
        let gpu = (&self.device, &self.queue);
        if !self.textures.set_filter(gpu.0, gpu.1, id, filter) {
            log::warn!("set_texture_filter: unknown {id:?}");
        }
    }

    /// The [`TextureFilter`] of `id`, or `None` for an unknown id.
    pub fn texture_filter(&self, id: TextureId) -> Option<TextureFilter> {
        self.textures.get(id).map(|t| t.filter)
    }

    /// The [`TextureWrap`] mode of `id`, or `None` for an unknown id.
    pub fn texture_wrap(&self, id: TextureId) -> Option<TextureWrap> {
        self.textures.get(id).map(|t| t.wrap)
    }

    /// Pixel size `[width, height]` of a loaded texture, or `None` for an unknown id. Follows
    /// hot-reloads, so it reports the size of the current contents.
    pub fn texture_size(&self, id: TextureId) -> Option<[u32; 2]> {
        self.textures.get(id).map(|t| t.size)
    }

    /// Upload a mesh (indexed triangles) and return its handle. Meshes are drawn
    /// depth-tested via [`Graphics::draw_mesh`] using [`Self::camera3d`]. `indices` are `u16`,
    /// or `u32` for meshes with more than 65,536 vertices.
    pub fn create_mesh<I: MeshIndex>(&mut self, vertices: &[MeshVertex], indices: &[I]) -> MeshId {
        self.meshes.create(&self.device, vertices, indices)
    }

    /// Free a mesh made by [`Graphics::create_mesh`] and its GPU buffers. Returns `false` for
    /// an unknown (or already removed) id. Ids are never reused: later draws of a removed id
    /// are skipped, and draws already queued this frame are dropped too.
    pub fn remove_mesh(&mut self, id: MeshId) -> bool {
        self.meshes.remove(id)
    }

    /// Make a mesh arena: one pair of buffers with room for `max_vertices` and `max_indices` of
    /// many meshes, so that one indirect draw can draw any of them
    /// ([`Painter::instances_indirect`](crate::Painter::instances_indirect)). Fill it with
    /// [`Self::add_to_mesh_arena`]; it does not grow. Free it with [`Self::remove_mesh`]. Drawn
    /// like a single mesh, it draws nothing.
    pub fn create_mesh_arena(&mut self, max_vertices: u32, max_indices: u32) -> MeshId {
        self.meshes
            .create_arena(&self.device, max_vertices, max_indices)
    }

    /// Upload a mesh into `arena` and return where it is. `None` if there is no room for it in
    /// one piece, or `arena` was not made by [`Self::create_mesh_arena`].
    pub fn add_to_mesh_arena(
        &mut self,
        arena: MeshId,
        vertices: &[MeshVertex],
        indices: &[u32],
    ) -> Option<MeshSlice> {
        self.meshes
            .add_to_arena(&self.queue, arena, vertices, indices)
    }

    /// Free the room of a mesh in `arena`. Returns `false` if it is not in there (any more).
    /// Later meshes take its place, so draw no more records that name it, not even in the
    /// frame being recorded.
    pub fn remove_from_mesh_arena(&mut self, arena: MeshId, slice: MeshSlice) -> bool {
        self.meshes.remove_from_arena(arena, slice)
    }

    /// The GPU buffers of `mesh`, for drawing it with your own pipeline (see
    /// [`MESH_WGSL`](crate::MESH_WGSL)). `None` for an unknown id.
    pub fn mesh_buffers(&self, mesh: MeshId) -> Option<MeshBuffers<'_>> {
        self.meshes.buffers(mesh)
    }

    /// Layout of the camera bind groups: a `mat4x4<f32>` `view_proj` uniform at binding 0,
    /// visible to the vertex stage. Use it to build pipelines that read
    /// [`Self::camera3d_bind_group`].
    pub fn camera_bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.camera_bgl
    }

    /// The bind group holding [`Self::camera3d`]'s `view_proj`, updated at the start of each
    /// frame. Also on [`CustomPass::camera3d_bind_group`].
    pub fn camera3d_bind_group(&self) -> &wgpu::BindGroup {
        &self.camera3d_bg
    }

    /// Draw the HDR scene at `scale` times the painter's size in each direction (0.1 to 2;
    /// 1 by default): the meshes, the scene's custom passes and the scene effects run on fewer
    /// pixels, and the tonemap stretches the result onto the painter's target, where 2D
    /// content stays sharp. At 0.75 the scene has 56 % of the pixels. Only with HDR
    /// ([`Self::hdr_active`]); without it there is no scene target to scale, and this does
    /// nothing.
    ///
    /// The scene then has a depth buffer of its own, so meshes drawn after the scene is
    /// closed (after the first 2D content of the frame) are not hidden by those in it.
    /// [`CustomPass::size`] is the scene's size while it is open; see [`Self::scene_size`].
    /// What a game derives from the size of the picture for the scene (levels of detail, the
    /// size of its own targets) belongs to that size too, not to [`Self::size`].
    pub fn set_scene_scale(&mut self, scale: f32) {
        let scale = if scale.is_finite() {
            scale.clamp(0.1, 2.0)
        } else {
            1.0
        };
        if self.hdr.is_none() || scale == self.scene_scale {
            return;
        }
        self.scene_scale = scale;
        let (width, height) = self.size();
        self.resize_render_targets(width, height);
    }

    /// The scale set with [`Self::set_scene_scale`].
    pub fn scene_scale(&self) -> f32 {
        self.scene_scale
    }

    /// The size the 3D scene is drawn at, in pixels: [`Self::size`], times
    /// [`Self::scene_scale`] with HDR. A scene view that a portal shows pixel for pixel needs
    /// this size.
    pub fn scene_size(&self) -> (u32, u32) {
        let (width, height) = self.size();
        let [width, height] = self.scaled([width, height]);
        (width, height)
    }

    /// `size` times the scene scale, at least one pixel and at most what the device allows.
    fn scaled(&self, size: [u32; 2]) -> [u32; 2] {
        let max_side = self.device.limits().max_texture_dimension_2d;
        size.map(|side| ((side as f32 * self.scene_scale).round() as u32).clamp(1, max_side))
    }

    /// The ray into the scene under a pixel of the painter's target, e.g.
    /// `ctx.input.mouse_pos()`, for [`Self::camera3d`]: see [`Camera3D::screen_ray`].
    pub fn screen_ray(&self, x: f32, y: f32) -> Ray {
        let (width, height) = self.size();
        self.camera3d
            .screen_ray([x, y], [width as f32, height as f32])
    }

    /// Where a place in the scene shows on the painter's target, in pixels from the top left
    /// corner, for [`Self::camera3d`]: see [`Camera3D::world_to_screen`].
    pub fn world_to_screen(&self, world: [f32; 3]) -> Option<[f32; 2]> {
        let (width, height) = self.size();
        self.camera3d
            .world_to_screen(world, [width as f32, height as f32])
    }

    /// Whether the 3D scene draws into the HDR target (`GraphicsConfig::hdr`, if the adapter
    /// supports it). Frames with indexed colour skip it.
    pub fn hdr_active(&self) -> bool {
        self.hdr.is_some()
    }

    /// Colour format of the 3D scene: [`HDR_FORMAT`](crate::HDR_FORMAT) while HDR is active,
    /// else [`Self::surface_format`]. Build pipelines for `Frame::custom` scene passes with it,
    /// or read [`CustomPass::format`] in the pass.
    pub fn scene_format(&self) -> wgpu::TextureFormat {
        if self.hdr.is_some() {
            HDR_FORMAT
        } else {
            self.surface_format()
        }
    }

    /// Layout of [`Self::scene_bind_group`]: the `Scene` uniform of
    /// [`SCENE_WGSL`](crate::SCENE_WGSL) at binding 0, visible to vertex and fragment stages,
    /// the shadow maps with their comparison sampler at bindings 1 to 4, and the point lights
    /// in clusters at bindings 5 and 6.
    pub fn scene_bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.scene_bgl
    }

    /// Layout of group 1 while drawing into shadow maps ([`Frame::cast_shadows`]): the `Scene`
    /// uniform of [`SCENE_WGSL`](crate::SCENE_WGSL) at binding 0 only, as the maps at the other
    /// bindings are being drawn.
    pub fn shadow_scene_bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.scene_uniform_bgl
    }

    /// Depth state for pipelines that draw into shadow maps ([`Frame::cast_shadows`]), with the
    /// bias that the toolkit's meshes have there.
    pub fn shadow_depth_stencil(&self) -> wgpu::DepthStencilState {
        shadow::depth_stencil()
    }

    /// The bind group holding [`Self::lights`] and the camera eye, updated at the start of
    /// each frame; bind it at group 1 for [`SCENE_WGSL`](crate::SCENE_WGSL). Also on
    /// [`CustomPass::scene_bind_group`]. Fetch it each frame rather than keeping a clone: it
    /// is rebuilt when shadow maps are first allocated or change size, and when the lists of
    /// point lights grow.
    pub fn scene_bind_group(&self) -> &wgpu::BindGroup {
        &self.scene_bg
    }

    /// Replace the vertices of a mesh made by [`Graphics::create_mesh`], for meshes that deform
    /// every frame (skinning, blend shapes). The indices stay as created, so `vertices` must
    /// hold as many vertices as were passed to `create_mesh`. Unknown ids and count mismatches
    /// are logged and ignored.
    pub fn update_mesh(&mut self, mesh: MeshId, vertices: &[MeshVertex]) {
        self.meshes.update_vertices(&self.queue, mesh, vertices);
    }

    /// Queue one instance of `mesh` for this frame. Meshes render before the 2D layers, so
    /// 2D sprites, primitives and text draw on top of them.
    pub fn draw_mesh(&mut self, mesh: MeshId, instance: MeshInstance) {
        self.draw_mesh_with(mesh, instance, MaterialId::DEFAULT);
    }

    /// Queue one instance of `mesh` drawn with `material`; see [`Self::draw_mesh`].
    pub fn draw_mesh_with(&mut self, mesh: MeshId, instance: MeshInstance, material: MaterialId) {
        self.mesh_batcher.push(material, mesh, None, &instance);
    }

    /// Queue a quad of `size` world units around `center` that faces the camera and shows
    /// `texture`; see [`Painter::billboard`](crate::Painter::billboard).
    pub(crate) fn draw_billboard(
        &mut self,
        texture: TextureId,
        center: [f32; 3],
        [width, height]: [f32; 2],
        color: Color,
    ) {
        let (mesh, material) = self.billboard.unwrap_or_else(|| {
            let corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]];
            let vertices = corners.map(|[x, y]| {
                MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]).with_uv([x + 0.5, 0.5 - y])
            });
            // shortcut: no `vertex_reach`, so billboards off screen are still drawn (the box
            // around the quad does not cover it once it is turned); give them bounds of
            // their own if thousands of unseen ones turn out to cost.
            let desc = MaterialDesc::new("billboard", include_str!("billboard.wgsl"))
                .with_texture()
                .with_blend(crate::MaterialBlend::Transparent);
            (
                self.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]),
                self.create_material(&desc),
            )
        });
        self.billboard = Some((mesh, material));
        let model = crate::transform::mul(
            &crate::transform::translation(center),
            &crate::transform::scale([width, height, 1.0]),
        );
        let instance = MeshInstance::new(model, color.to_array());
        self.draw_mesh_textured(mesh, instance, material, texture);
    }

    /// Queue one instance of `mesh` drawn with a textured `material` sampling `texture`; see
    /// [`Painter::mesh_textured`](crate::Painter::mesh_textured).
    pub fn draw_mesh_textured(
        &mut self,
        mesh: MeshId,
        instance: MeshInstance,
        material: MaterialId,
        texture: TextureId,
    ) {
        self.mesh_batcher
            .push(material, mesh, Some(texture), &instance);
    }

    /// Keep `instances` of `mesh`, drawn with `material`, on the GPU:
    /// [`Painter::instances`](crate::Painter::instances) then draws all of them in a frame
    /// without the cost of queueing, sorting and uploading each, which is what scenery that
    /// stays where it is wants (a forest, the props of a level). Use
    /// [`MaterialId::DEFAULT`] for the built-in material.
    ///
    /// A set is drawn as a whole or not at all: it is left out where the box around all its
    /// instances is out of the camera's view or of a shadow area, so split a large world into
    /// sets by place (a set for each cell of a grid) to have what is out of view skipped. Its
    /// instances are not sorted: opaque sets draw nearest first as a whole, and those of a
    /// transparent material after the transparent meshes of the frame, in the order they were
    /// queued. The box is found when the instances are given; after
    /// [`Self::update_mesh`] of the mesh, give them again.
    pub fn create_instance_set(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        instances: &[MeshInstance],
    ) -> InstanceSetId {
        self.instance_set(mesh, material, None, instances)
    }

    /// [`Self::create_instance_set`] for a textured material, sampling `texture`.
    pub fn create_instance_set_textured(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        texture: TextureId,
        instances: &[MeshInstance],
    ) -> InstanceSetId {
        self.instance_set(mesh, material, Some(texture), instances)
    }

    fn instance_set(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        texture: Option<TextureId>,
        instances: &[MeshInstance],
    ) -> InstanceSetId {
        let desc = SetDesc {
            mesh,
            material,
            texture,
        };
        let gpu = (&self.device, &self.queue);
        self.mesh_batcher
            .create_set(gpu, &self.meshes, desc, instances)
    }

    /// Replace the instances of a set, any number of them. Returns `false` for an unknown
    /// (or removed) set.
    pub fn update_instance_set(&mut self, set: InstanceSetId, instances: &[MeshInstance]) -> bool {
        let gpu = (&self.device, &self.queue);
        self.mesh_batcher
            .update_set(gpu, &self.meshes, set, instances)
    }

    /// Free an instance set and its buffer. Returns `false` for an unknown (or already
    /// removed) set. Ids are never reused; later draws of a removed set are skipped.
    pub fn remove_instance_set(&mut self, set: InstanceSetId) -> bool {
        self.mesh_batcher.remove_set(set)
    }

    /// Queue an instance set for this frame; see
    /// [`Painter::instances`](crate::Painter::instances).
    pub fn draw_instance_set(&mut self, set: InstanceSetId) {
        self.mesh_batcher.push_set(set, None);
    }

    /// Queue draws of an instance set whose arguments are on the GPU; see
    /// [`Painter::instances_indirect`](crate::Painter::instances_indirect).
    pub fn draw_instance_set_indirect(
        &mut self,
        set: InstanceSetId,
        records: &wgpu::Buffer,
        count: u32,
    ) {
        let records = records.clone();
        self.mesh_batcher
            .push_set(set, Some(Indirect { records, count }));
    }

    /// Give `texture` a normal map: a material with one
    /// ([`MaterialDesc::with_normal_map`]) reads `normal_map` wherever it draws `texture`, so
    /// mesh draws and instance sets need nothing more than the texture they already name.
    /// `None` takes it away again; textures without one are drawn with a flat map.
    ///
    /// Load the map with [`Self::load_texture_linear`] (or the other `_linear` functions): its
    /// pixels are directions, not colours, and a map loaded as colours is warned about. Give
    /// it the filter and wrap of the texture it belongs to (usually
    /// [`TextureFilter::Smooth`](crate::TextureFilter::Smooth)). Green points up the image, as
    /// glTF and Blender write it; a map with green pointing down needs its green channel
    /// inverted first.
    pub fn set_normal_map(&mut self, texture: TextureId, normal_map: Option<TextureId>) {
        self.textures.set_normal_map(texture, normal_map);
    }

    /// Give `texture` a surface map: a material with one ([`MaterialDesc::with_surface_map`],
    /// such as [`MaterialDesc::pbr`]) reads `surface_map` wherever it draws `texture`. Red is
    /// the ambient occlusion, green the roughness and blue the metallic value, as glTF packs
    /// them (an "ORM" map); the material multiplies them with its factors. `None` takes it
    /// away again; textures without one are drawn with white, the factors alone.
    ///
    /// Load the map with [`Self::load_texture_linear`] (or the other `_linear` functions), as
    /// a normal map; a map loaded as colours is warned about.
    pub fn set_surface_map(&mut self, texture: TextureId, surface_map: Option<TextureId>) {
        self.textures.set_surface_map(texture, surface_map);
    }

    /// Make a texture array from `layers` pictures of `width` x `height`, each RGBA8 colours
    /// (sRGB) as [`Self::create_texture_rgba`] takes them, for a material's own textures
    /// ([`MaterialDesc::with_material_textures`], [`Self::set_material_textures`]). Shaders
    /// pick a layer by its index: `textureSample(material_texture_0, material_sampler, uv,
    /// layer)`. It gets its smaller levels (mipmaps) right away. Any number of layers works on
    /// every backend: where WebGL2 would take the count for another kind of texture, the
    /// toolkit adds an unused layer. Errs when a layer's bytes do not fit the size, or for a
    /// size or more layers than the device takes (256 on WebGL2).
    pub fn create_texture_array(
        &mut self,
        [width, height]: [u32; 2],
        layers: &[&[u8]],
        label: Option<&str>,
    ) -> Result<TextureArrayId> {
        let gpu = (&self.device, &self.queue);
        self.textures
            .create_array(gpu, [width, height], layers, (label, false))
    }

    /// [`Self::create_texture_array`] for pictures that are values, not colours: normal maps,
    /// heights; see [`Self::load_texture_linear`].
    pub fn create_texture_array_linear(
        &mut self,
        [width, height]: [u32; 2],
        layers: &[&[u8]],
        label: Option<&str>,
    ) -> Result<TextureArrayId> {
        let gpu = (&self.device, &self.queue);
        self.textures
            .create_array(gpu, [width, height], layers, (label, true))
    }

    /// Drop a texture array; `false` if it was unknown. A material bound to it keeps it until
    /// it is given others.
    pub fn remove_texture_array(&mut self, id: TextureArrayId) -> bool {
        self.textures.remove_array(id)
    }

    /// Bind `arrays` as the textures of `material`'s own, in the order of its
    /// `material_texture_0`, `material_texture_1` and so on, for all its draws. The material
    /// must have been made with [`MaterialDesc::with_material_textures`] of as many. Returns
    /// `false`, logged and changing nothing, when it was not, or an array is unknown.
    pub fn set_material_textures(
        &mut self,
        material: MaterialId,
        arrays: &[TextureArrayId],
    ) -> bool {
        let views: Option<Vec<_>> = arrays.iter().map(|&id| self.textures.array(id)).collect();
        let Some(views) = views else {
            log::warn!("set_material_textures: unknown texture array in {arrays:?}");
            return false;
        };
        self.mesh_batcher
            .set_material_textures(&self.device, material, &views)
    }

    /// Compile a mesh material from your own WGSL (see [`MaterialDesc`]) for
    /// [`Painter::mesh_ex`](crate::Painter::mesh_ex). It gets a pipeline for every target
    /// meshes draw into (and the HDR scene) and, if it casts shadows, one for the shadow
    /// maps. Invalid WGSL panics natively with the compiler's message and is reported as a
    /// device error on the web, like any wgpu validation error.
    ///
    /// The same description again gives the material made for it the first time, so a
    /// loader may ask for its material with every model; but one with textures of its own
    /// ([`MaterialDesc::with_material_textures`]) is a new material each time.
    pub fn create_material(&mut self, desc: &MaterialDesc<'_>) -> MaterialId {
        if desc.normal_mapped || desc.surface_mapped {
            self.textures
                .ensure_flat_normal_map(&self.device, &self.queue);
        }
        let setup = PipelineSetup {
            formats: &self.mesh_formats,
            camera_bgl: &self.camera_bgl,
            scene_bgl: &self.scene_bgl,
            scene_uniform_bgl: &self.scene_uniform_bgl,
            texture_bgl: &self.textures.layout,
            maps_bgl: &self.textures.maps_layout,
            sample_count: self.sample_count,
            depth_format: self.depth_format,
            reversed_z: self.reversed_z,
        };
        self.mesh_batcher.add_material(&self.device, &setup, desc)
    }

    /// Save a PNG of the next presented frame to `path`. The read-back stalls that frame, so
    /// this is for debug/dev use. A no-op (with a warning) if the surface lacks `COPY_SRC`,
    /// and on the web, where there is neither a blocking read-back nor a filesystem.
    pub fn request_screenshot(&mut self, path: impl Into<PathBuf>) {
        if cfg!(target_arch = "wasm32") {
            log::warn!("screenshot unsupported on the web");
            return;
        }
        if !self.capture_copy_src {
            log::warn!("screenshot unsupported: surface does not allow COPY_SRC read-back");
            return;
        }
        self.pending_screenshot = Some(path.into());
    }

    /// Turn the GPU timing of render passes on or off; off by default. Returns whether it is
    /// on: it needs `wgpu::Features::TIMESTAMP_QUERY`, which a game asks for with
    /// `AppConfig::required_features` (or leaves out, to run without where the adapter has
    /// none, as browsers often do).
    ///
    /// While on, the toolkit's passes and those begun with
    /// [`CustomPass::begin_render_pass`], [`ShadowCast::begin_render_pass`] and the built-in
    /// post effects are timed on the GPU's clock, one frame at a time: the frames drawn while
    /// the readings of one are on their way back are not measured, so nothing waits for the
    /// GPU. Read them with [`Self::take_pass_timings`]. Other work (compute, copies, what
    /// vello draws with the `vector` feature, passes of your own without
    /// [`Self::pass_timestamps`]) shows as a gap between
    /// two passes.
    pub fn set_pass_timing(&mut self, on: bool) -> bool {
        self.pass_timer.set_enabled(&self.device, on)
    }

    /// The render passes of the latest measured frame in the order they ran, once: `None`
    /// until the next measured frame has come back. See [`Self::set_pass_timing`].
    pub fn take_pass_timings(&mut self) -> Option<Vec<crate::PassTiming>> {
        self.pass_timer.take()
    }

    /// The `timestamp_writes` for a render pass of your own on the frame's encoder, so it
    /// shows up under `label` in [`Self::take_pass_timings`]. `None` while pass timing is off
    /// or this frame is not measured.
    /// Ask only for a pass you then begin: every call takes one of the frame's slots.
    pub fn pass_timestamps(&self, label: &str) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        self.pass_timer.writes(label)
    }

    pub fn begin_frame(&mut self) -> Result<Frame> {
        self.pass_timer.begin_frame();
        self.frame_count = self.frame_count.wrapping_add(1);
        self.queue.write_buffer(
            &self.camera_buf,
            0,
            bytemuck::bytes_of(&CameraUniform {
                view_proj: self.camera.view_proj(),
            }),
        );
        self.scene_camera = SceneCamera::new(
            &self.camera3d,
            self.reversed_z,
            Some(self.scene_camera.view_proj),
        );
        self.queue.write_buffer(
            &self.camera3d_buf,
            0,
            bytemuck::bytes_of(&CameraUniform {
                view_proj: self.scene_camera.view_proj,
            }),
        );
        self.prepare_motion();
        let mut views = ShadowViews::new(&self.lights, &self.outer_shadows);
        let have_maps_grown =
            self.shadows
                .prepare(&self.device, &self.queue, &self.camera_bgl, &mut views);
        let points = &self.lights.points;
        let have_clusters_grown =
            self.clusters
                .prepare(&self.device, &self.queue, points, &self.camera3d);
        self.scene_uniform = SceneUniform::with_shadows(
            &self.lights,
            (&views, &self.clusters.view),
            self.camera3d.eye,
            self.start.elapsed().as_secs_f32(),
        )
        .seen_from(self.camera3d.eye, &self.scene_camera.view_proj)
        .with_environment(
            self.ibl.prepare(&self.device, &self.queue, &self.lights),
            crate::ibl::SPECULAR_LEVELS,
        );
        // Probes are caught into the HDR scene's pipelines, depth-tested.
        let probes = self.lights.probes.as_ref();
        let probes = probes.filter(|_| self.hdr.is_some() && self.depth_format.is_some());
        if let Some(volume) = probes {
            self.scene_uniform = self.scene_uniform.with_probes(volume);
        }
        self.probes.prepare(probes);
        // The occlusion as well: its prepass shares the scene's depth test.
        let size = self.hdr.as_ref().map(Hdr::size);
        let occlusion = self.lights.occlusion.as_ref().zip(size);
        let occlusion = occlusion.filter(|_| self.depth_format.is_some());
        if occlusion.is_some() {
            self.scene_uniform = self
                .scene_uniform
                .with_occlusion(&self.camera3d, &self.scene_camera.view_proj);
        }
        let light = self.lights.directional.as_ref().map(|d| d.direction);
        let have_targets_changed = self.occlusion.prepare(
            (&self.device, &self.queue),
            occlusion,
            (&self.camera3d, &self.scene_camera.view_proj),
            light,
        );
        if self.lights.sky.is_some() && self.sky_pass.is_none() {
            self.sky_pass = Some(crate::sky::SkyPass::new(
                &self.device,
                &self.mesh_formats,
                [&self.camera_bgl, &self.scene_bgl],
                self.sample_count,
                (self.depth_format, self.reversed_z),
            ));
        }
        self.queue
            .write_buffer(&self.scene_buf, 0, bytemuck::bytes_of(&self.scene_uniform));
        if have_maps_grown || have_clusters_grown || have_targets_changed {
            self.scene_bg = self.shadows.bind_group(
                &self.device,
                &self.scene_bgl,
                &self.scene_buf,
                (&self.clusters, &self.ibl, &self.probes, &self.occlusion),
            );
        }

        let surface_texture = match &self.output {
            Output::Window { surface, .. } => match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t)
                | wgpu::CurrentSurfaceTexture::Suboptimal(t) => Some(t),
                other => anyhow::bail!("surface unavailable: {other:?}"),
            },
            Output::Texture { .. } => None,
        };
        let texture = match (&surface_texture, &self.output) {
            (Some(surface_texture), _) => &surface_texture.texture,
            (None, Output::Texture { texture, .. }) => texture,
            (None, Output::Window { .. }) => unreachable!("a window's frame has its texture"),
        };
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(render_format(&self.surface_config)),
            ..Default::default()
        });
        let overlay_view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(overlay_format(&self.surface_config)),
            ..Default::default()
        });
        let encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame.encoder"),
            });
        self.frame_active = true;
        Ok(Frame {
            encoder: Some(encoder),
            view,
            overlay_view,
            surface_texture,
            canvas: self.canvas.as_ref().map(|c| c.tex.view.clone()),
            canvas_size: self.canvas.as_ref().map_or([0, 0], Canvas::size),
            canvas_virtual: self.requested_canvas().is_some(),
            clear_color: self.clear_color,
            flushed: false,
            resolve_deferred: false,
            scene_open: self.hdr.is_some() && !self.is_indexed(),
            shadows: ShadowState::default(),
            composited: false,
            indexed: self.is_indexed(),
        })
    }

    pub fn present(&mut self, mut frame: Frame) {
        if !frame.flushed {
            self.flush_into(&mut frame);
        }
        self.close_scene(&mut frame);
        self.composite(&mut frame);
        if frame.shadows == ShadowState::Stale {
            self.shadows.forget_undrawn();
        }

        if let Some(mut encoder) = frame.encoder.take() {
            self.pass_timer.end_frame(&mut encoder);
            self.queue.submit(std::iter::once(encoder.finish()));
        }
        self.pass_timer.collect(&self.device, &self.queue);

        // Capture the just-submitted surface before presenting (the queue runs the read-back
        // copy after the render submit, so it sees the finished frame).
        let shot_path = self.pending_screenshot.take();
        let shown = match (&frame.surface_texture, &self.output) {
            (Some(surface_texture), _) => Some(&surface_texture.texture),
            (None, Output::Texture { texture, .. }) => Some(texture),
            (None, Output::Window { .. }) => None,
        };
        if let (Some(path), Some(texture)) = (&shot_path, shown) {
            self.save_screenshot(texture, path);
        }

        if let (Some(st), Output::Window { window, .. }) =
            (frame.surface_texture.take(), &self.output)
        {
            window.pre_present_notify();
            self.queue.present(st);
        }
        self.frame_active = false;
        #[cfg(feature = "indexed")]
        if std::mem::take(&mut self.disable_indexed_after_frame) {
            self.disable_indexed();
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn save_screenshot(&self, _texture: &wgpu::Texture, _path: &Path) {}

    /// Read the surface texture back to the CPU and save it. Synchronous (blocks on a poll),
    /// so only used for the occasional debug screenshot. `miniscreenshot-wgpu` handles the
    /// staging copy, row-padding strip, and BGRA->RGBA conversion.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_screenshot(&self, texture: &wgpu::Texture, path: &Path) {
        match miniscreenshot_wgpu::capture(&self.device, &self.queue, texture) {
            Ok(shot) => match shot.save(path) {
                Ok(()) => log::info!("saved screenshot {}", path.display()),
                Err(e) => log::warn!("screenshot save failed: {e}"),
            },
            Err(e) => log::warn!("screenshot capture failed: {e}"),
        }
    }

    /// Flush all queued 2D layers (sprites + shapes + primitives + text) into the current
    /// `frame` and, with a virtual resolution, scale the canvas onto the window. Call it
    /// before stacking passes that draw onto the window itself (e.g. egui); after it, the
    /// window view holds the finished scene. The end of the frame does the same if needed.
    ///
    /// With a canvas (virtual resolution, post effects or indexed colour), painter draws after
    /// this land in the canvas, which has already been scaled onto the window: they don't show.
    /// Without one they draw onto the window, over whatever was stacked on it, unless MSAA is
    /// on: then each painter pass resolves the whole multisampled texture over the window,
    /// erasing what was stacked on it directly. Stack window overlays after the last painter.
    pub fn flush_pending(&mut self, frame: &mut Frame) {
        self.flush_into(frame);
        self.close_scene(frame);
        self.composite(frame);
    }

    /// Tonemap the HDR scene into the painter's target, once per frame, before the first 2D
    /// content or at the end of the frame. Later 3D draws go straight to the painter's target.
    fn close_scene(&mut self, frame: &mut Frame) {
        if !std::mem::take(&mut frame.scene_open) {
            return;
        }
        if let (Some(encoder), Some(hdr)) = (frame.encoder.as_mut(), self.hdr.as_ref()) {
            hdr.resolve_samples(encoder, &self.pass_timer);
        }
        let effects = frame
            .encoder
            .as_mut()
            .and_then(|encoder| self.run_scene_effects(encoder));
        let (Some(hdr), Some(mut encoder)) = (self.hdr.as_ref(), frame.encoder.take()) else {
            return;
        };
        hdr.resolve(
            (&self.device, &self.queue),
            &mut encoder,
            &self.painter_targets(frame),
            &self.tonemap,
            effects.as_ref(),
            &self.pass_timer,
        );
        frame.encoder = Some(encoder);
    }

    /// Run the effects of the [`PostStage::Scene`] stage on the HDR scene. Returns what they
    /// made of it, for bloom and the tonemap to read instead of the scene; `None` without
    /// effects.
    fn run_scene_effects(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Option<wgpu::TextureView> {
        let hdr = self.hdr.as_ref()?;
        if !self.post.active(PostStage::Scene) {
            return None;
        }
        let size = hdr.size();
        let wants_motion = self.post.wants_motion(PostStage::Scene);
        let depth = match self.scene_depth.as_ref().or(self.depth_view.as_ref()) {
            // shortcut: on WebGL2 (ANGLE) the scene effects read the depth as its clear value,
            // so GL gets none; find out why before offering it there.
            _ if !self.msaa_depth_bindable => None,
            Some(depth) if self.sample_count == 1 => Some(crate::scene_depth::depth_only(depth)),
            // Copying costs a pass over the scene: only for an effect that reads the copy, or
            // for the motion of what the motion pass does not draw.
            Some(depth) if self.post.wants_depth(PostStage::Scene) || wants_motion => Some(
                self.depth_resolve
                    .get_or_insert_with(|| crate::scene_depth::DepthResolve::new(&self.device))
                    .run(&self.device, encoder, depth, size, &self.pass_timer)
                    .clone(),
            ),
            _ => None,
        };
        let motion = self
            .motion
            .as_ref()
            .filter(|_| wants_motion)
            .and_then(|m| m.finish(&self.device, encoder, depth.as_ref(), &self.pass_timer));
        let window = [self.surface_config.width, self.surface_config.height];
        let rect = self.canvas_rect().unwrap_or(CanvasRect {
            origin: [0.0, 0.0],
            size: [window[0] as f32, window[1] as f32],
        });
        let run = StageRun {
            device: &self.device,
            queue: &self.queue,
            blit: &self.blit,
            format: HDR_FORMAT,
            globals: post::globals(
                size,
                window,
                rect,
                self.start.elapsed().as_secs_f32(),
                self.frame_count,
            ),
            indices: None,
            textures: &self.textures,
            depth: depth.as_ref(),
            camera: Some(self.scene_camera),
            motion,
            timer: &self.pass_timer,
        };
        let post = &mut self.post;
        let out = post.run(PostStage::Scene, &run, encoder, hdr.scene_view(), size)?;
        let result = post.output(PostStage::Scene, out)?;
        Some(result.view.clone())
    }

    /// Run the post effects and scale the canvas onto the window, once per frame; nothing
    /// when the frame was drawn straight into the window.
    fn composite(&mut self, frame: &mut Frame) {
        if frame.composited {
            return;
        }
        frame.composited = true;
        // A canvas created mid-frame (an effect added during `render`) wasn't drawn into.
        if frame.canvas.is_none() {
            return;
        }
        let window = [self.surface_config.width, self.surface_config.height];
        let rect = self.canvas_rect().unwrap_or(CanvasRect {
            origin: [0.0, 0.0],
            size: [window[0] as f32, window[1] as f32],
        });
        let format = self.surface_format();
        let b = self.border_color;
        let border = wgpu::Color {
            r: srgb_to_linear(b.r),
            g: srgb_to_linear(b.g),
            b: srgb_to_linear(b.b),
            a: f64::from(b.a),
        };
        let Some(encoder) = frame.encoder.as_mut() else {
            return;
        };
        // The canvas was removed or replaced during the frame (the last effect removed, the
        // virtual resolution changed): show what was drawn into the frame's canvas, without
        // effects, rather than an empty frame.
        let canvas = self
            .canvas
            .as_ref()
            .filter(|c| frame.canvas.as_ref() == Some(&c.tex.view));
        let Some(canvas) = canvas else {
            if let Some(view) = &frame.canvas {
                let rect = if frame.canvas_virtual {
                    canvas::layout(window, frame.canvas_size, self.scale_mode)
                } else {
                    CanvasRect {
                        origin: [0.0, 0.0],
                        size: [window[0] as f32, window[1] as f32],
                    }
                };
                let groups = self.blit.bind_groups(&self.device, view);
                self.blit.draw(
                    encoder,
                    &groups[self.scale_filter.index()],
                    &frame.view,
                    rect,
                    border,
                    &self.pass_timer,
                );
            }
            return;
        };
        let run = StageRun {
            device: &self.device,
            queue: &self.queue,
            blit: &self.blit,
            format,
            globals: post::globals(
                canvas.size(),
                window,
                rect,
                self.start.elapsed().as_secs_f32(),
                self.frame_count,
            ),
            indices: None,
            textures: &self.textures,
            depth: None,
            camera: None,
            motion: None,
            timer: &self.pass_timer,
        };

        // Indexed canvas: indices become colour before any effect sees the scene.
        #[cfg(feature = "indexed")]
        if let Some(ix) = self.indexed.as_mut() {
            ix.resolve(
                &run,
                encoder,
                &canvas.tex.view,
                canvas.size(),
                self.start.elapsed().as_secs_f64(),
            );
        }
        #[cfg(feature = "indexed")]
        let base = self
            .indexed
            .as_ref()
            .and_then(|ix| ix.resolved.as_ref())
            .unwrap_or(&canvas.tex);
        #[cfg(not(feature = "indexed"))]
        let base = &canvas.tex;
        // Effects in both stages can read the indices behind the resolved colours.
        #[cfg(feature = "indexed")]
        let run = StageRun {
            indices: self.indexed.is_some().then_some(&canvas.tex.view),
            ..run
        };

        let post = &mut self.post;
        let canvas_out = post.run(PostStage::Canvas, &run, encoder, &base.view, canvas.size());
        let scene = match canvas_out {
            Some(out) => post.output(PostStage::Canvas, out).unwrap_or(base),
            None => base,
        };

        if !post.active(PostStage::Window) {
            self.blit.draw(
                encoder,
                &scene.blit_bind_groups[self.scale_filter.index()],
                &frame.view,
                rect,
                border,
                &self.pass_timer,
            );
            return;
        }

        // Window stage: it needs the upscaled frame, border included, as a texture. A
        // window-sized canvas already is that.
        let scene_view = scene.view.clone();
        let window_in = if canvas.follows_window {
            scene_view
        } else {
            if self.window_scratch.as_ref().map(|t| t.size) != Some(window) {
                self.window_scratch = Some(RenderTexture::new(
                    &self.device,
                    &self.blit,
                    format,
                    window,
                    "post.window.input",
                ));
            }
            let scratch = self.window_scratch.as_ref().expect("just created");
            self.blit.draw(
                encoder,
                &scene.blit_bind_groups[self.scale_filter.index()],
                &scratch.view,
                rect,
                border,
                &self.pass_timer,
            );
            scratch.view.clone()
        };
        let full = CanvasRect {
            origin: [0.0, 0.0],
            size: [window[0] as f32, window[1] as f32],
        };
        if let Some(out) = post.run(PostStage::Window, &run, encoder, &window_in, window)
            && let Some(result) = post.output(PostStage::Window, out)
        {
            self.blit.draw(
                encoder,
                &result.blit_bind_groups[ScaleFilter::Nearest.index()],
                &frame.view,
                full,
                wgpu::Color::BLACK,
                &self.pass_timer,
            );
        }
    }

    /// A texture of `width` x `height` pixels that meshes can be drawn into from a camera of
    /// their own, with [`Frame::scene_view`]: for a portal, a mirror, a monitor in the scene.
    /// Drawn like the scene itself, with the same MSAA and depth, in [`Self::scene_format`].
    /// It keeps its size when the window changes; see [`Self::resize_scene_view`]. Each view
    /// holds a full set of targets: at 1280 x 720 with HDR and 4x MSAA about 50 MB.
    pub fn create_scene_view(&mut self, width: u32, height: u32) -> SceneView {
        let (targets, texture) = self.view_targets([width, height]);
        let view = targets.resolved.clone();
        let id = self
            .textures
            .register(&self.device, texture, view, Some("scene_view"));
        self.scene_views.insert(id, targets);
        SceneView(id)
    }

    /// Change the size of `view`; its texture id stays. What it showed is gone until it is
    /// drawn again. Nothing when the size is the same, so this can run every frame with
    /// [`Self::size`] to keep a view as large as the scene. `false` for a removed view.
    pub fn resize_scene_view(&mut self, view: SceneView, width: u32, height: u32) -> bool {
        let max_side = self.device.limits().max_texture_dimension_2d;
        let size = [width.clamp(1, max_side), height.clamp(1, max_side)];
        match self.scene_views.get(&view.0) {
            Some(targets) if targets.size == size => return true,
            Some(_) => {}
            None => return false,
        }
        let (targets, texture) = self.view_targets(size);
        let resolved = targets.resolved.clone();
        self.textures
            .exchange(&self.device, view.0, texture, resolved);
        self.scene_views.insert(view.0, targets);
        true
    }

    /// The size of `view` in pixels; `None` for a removed one.
    pub fn scene_view_size(&self, view: SceneView) -> Option<(u32, u32)> {
        let [width, height] = self.scene_views.get(&view.0)?.size;
        Some((width, height))
    }

    /// Free `view` and its texture: later draws of the texture show white. `false` if it was
    /// removed before.
    pub fn remove_scene_view(&mut self, view: SceneView) -> bool {
        self.textures.remove(view.0);
        self.scene_views.remove(&view.0).is_some()
    }

    /// The targets of a scene view of `size` pixels (at least one, at most what the device
    /// allows), and the texture its colour ends up in.
    fn view_targets(&self, size: [u32; 2]) -> (ViewTargets, wgpu::Texture) {
        let max_side = self.device.limits().max_texture_dimension_2d;
        let size = size.map(|side| side.clamp(1, max_side));
        let format = self.scene_format();
        let (msaa, depth) = make_attachments(
            &self.device,
            size,
            format,
            self.sample_count,
            self.depth_format,
            false,
        );
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene_view"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let targets = ViewTargets {
            size,
            resolved: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            msaa,
            depth,
        };
        (targets, texture)
    }

    /// Whether `frame` shows [`Lights::sky`] behind its scene: not as palette indices, which
    /// have no gradient.
    fn draws_sky(&self, frame: &Frame) -> bool {
        self.lights.sky.is_some() && !frame.indexed
    }

    /// Write the 3D camera and the eye of the scene uniform; they reach the GPU with the next
    /// submit.
    /// Start the frame's motion vectors while a scene effect reads them; else pause them.
    fn prepare_motion(&mut self) {
        let size = self.hdr.as_ref().map(Hdr::size);
        let size = size.filter(|_| self.post.wants_motion(PostStage::Scene));
        self.mesh_batcher.set_tracks_motion(size.is_some());
        match size {
            Some(size) => {
                let (device, reversed_z) = (&self.device, self.reversed_z);
                let motion = self
                    .motion
                    .get_or_insert_with(|| crate::motion::Motion::new(device, reversed_z));
                motion.prepare((&self.device, &self.queue), &self.camera3d, size);
            }
            None => {
                if let Some(motion) = self.motion.as_mut() {
                    motion.pause();
                }
            }
        }
    }

    fn write_scene_camera(&self, view_proj: Mat4, eye: [f32; 3]) {
        self.queue.write_buffer(
            &self.camera3d_buf,
            0,
            bytemuck::bytes_of(&CameraUniform { view_proj }),
        );
        self.queue.write_buffer(
            &self.scene_buf,
            0,
            bytemuck::bytes_of(&self.scene_uniform.seen_from(eye, &view_proj)),
        );
    }

    /// Clear `view` and draw the queued meshes into it as `camera` sees them; see
    /// [`Frame::scene_view`].
    pub(crate) fn flush_view(
        &mut self,
        frame: &mut Frame,
        view: SceneView,
        camera: &Camera3D,
        clear: [f32; 4],
    ) {
        let Some(targets) = self.scene_views.get(&view.0) else {
            log::warn!(
                "scene view {:?} was removed; its meshes are skipped",
                view.0
            );
            self.mesh_batcher.clear();
            return;
        };
        let Some(recorded) = frame.encoder.take() else {
            self.mesh_batcher.clear();
            return;
        };
        if self.mesh_batcher.remove_draws_of(view.0) > 0 {
            log::error!("a scene view cannot show its own texture; those meshes are skipped");
        }
        // The camera, the scene and the instances reach the GPU through `queue.write_buffer`,
        // which lands before the next submit: what is recorded so far has to be submitted
        // first to keep its own, and the view's passes before the frame's values come back.
        self.queue.submit([recorded.finish()]);
        let mut camera = *camera;
        let [width, height] = targets.size;
        camera.resize(width as f32, height as f32);
        let seen = SceneCamera::new(&camera, self.reversed_z, None);
        self.write_scene_camera(seen.view_proj, seen.eye);

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene_view.encoder"),
            });
        // The last pass resolves the samples: the mesh pass, or this one without meshes.
        let cleared = targets.targets(self.mesh_batcher.is_empty());
        let format = self.scene_format();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("view.clear"),
            timestamp_writes: self.pass_timer.writes("view.clear"),
            color_attachments: &[Some(cleared.color_attachment(wgpu::LoadOp::Clear(
                wgpu::Color {
                    r: srgb_to_linear(clear[0]),
                    g: srgb_to_linear(clear[1]),
                    b: srgb_to_linear(clear[2]),
                    a: f64::from(clear[3]),
                },
            )))],
            depth_stencil_attachment: cleared.depth_attachment(wgpu::LoadOp::Clear(
                crate::target::depth_clear(self.reversed_z),
            )),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(sky) = self.sky_pass.as_ref().filter(|_| self.draws_sky(frame)) {
            sky.draw(&mut pass, format, [&self.camera3d_bg, &self.scene_bg]);
        }
        drop(pass);
        self.mesh_batcher.draw(
            &self.device,
            &self.queue,
            Registries {
                meshes: &self.meshes,
                textures: &self.textures,
            },
            &mut encoder,
            &targets.targets(true),
            MeshBinds {
                format,
                camera: &self.camera3d_bg,
                scene: &self.scene_bg,
                eye: seen.eye,
                view_proj: seen.view_proj,
                timer: &self.pass_timer,
            },
        );
        self.mesh_batcher.clear();
        self.queue.submit([encoder.finish()]);
        self.write_scene_camera(self.scene_camera.view_proj, self.scene_camera.eye);
        frame.encoder = Some(
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("frame.encoder"),
                }),
        );
    }

    /// Flush what the painter has queued, then run `f` on the painter's target right away;
    /// see [`Frame::custom`].
    /// Flush what the painter has queued, then run `f` on the motion vectors right away; see
    /// [`Frame::custom_motion`].
    /// The occlusion's result, for tests to read.
    #[cfg(all(test, feature = "indexed", not(target_arch = "wasm32")))]
    pub(crate) fn occlusion_texture(&self) -> Option<&wgpu::Texture> {
        self.occlusion.texture()
    }

    pub(crate) fn custom_motion_now(
        &mut self,
        frame: &mut Frame,
        f: impl FnOnce(&mut crate::MotionPass<'_>),
    ) {
        self.flush_into(frame);
        let (Some(motion), true) = (self.motion.as_ref(), frame.scene_open) else {
            return;
        };
        let Some(encoder) = frame.encoder.as_mut() else {
            return;
        };
        motion.custom((&self.device, &self.queue), encoder, &self.pass_timer, f);
    }

    pub(crate) fn custom_now(&mut self, frame: &mut Frame, f: impl FnOnce(&mut CustomPass<'_>)) {
        self.flush_into(frame);
        let Some(mut encoder) = frame.encoder.take() else {
            return;
        };
        // Taken out: the targets borrow the rest of `self`.
        let mut depth_copy = self.depth_resolve.take();
        let (targets, format) = self.scene_targets(frame);
        let hdr = self.hdr.as_ref().filter(|_| frame.scene_open);
        let size = match hdr {
            Some(hdr) => hdr.size(),
            None => frame.canvas.as_ref().map_or(
                [self.surface_config.width, self.surface_config.height],
                |_| frame.canvas_size,
            ),
        };
        f(&mut CustomPass {
            device: &self.device,
            queue: &self.queue,
            encoder: &mut encoder,
            view: targets.color,
            resolve_target: targets.resolve,
            depth_view: targets.depth,
            format,
            sample_count: self.sample_count,
            depth_format: self.depth_format,
            reversed_z: self.reversed_z,
            size,
            indexed: frame.indexed,
            camera3d: &self.camera3d_bg,
            scene: &self.scene_bg,
            timer: &self.pass_timer,
            depth_copy: self.msaa_depth_bindable.then_some(&mut depth_copy),
            hdr,
        });
        self.depth_resolve = depth_copy;
        frame.encoder = Some(encoder);
    }

    /// Run `f` for each shadow map of the frame; see [`Frame::cast_shadows`].
    pub(crate) fn cast_shadows(&mut self, frame: &mut Frame, f: impl FnMut(&mut ShadowCast<'_>)) {
        let Some(encoder) = frame.encoder.as_mut() else {
            return;
        };
        let maps = (self.shadows.passes(), &self.scene_uniform_bg);
        let gpu = (&self.device, &self.queue, &self.pass_timer);
        frame.shadows = shadow::cast(gpu, encoder, maps, frame.shadows, f);
    }

    /// Whether a flush would draw anything: something is queued with a painter or mesh call.
    fn has_queued_draws(&self) -> bool {
        #[cfg(feature = "vector")]
        if self.vector.as_ref().is_some_and(VectorPass::has_content) {
            return true;
        }
        !(self.sprites.is_empty()
            && self.shapes.is_empty()
            && self.primitives.is_empty()
            && self.text.is_empty()
            && self.mesh_batcher.is_empty()
            && self
                .lines
                .as_ref()
                .is_none_or(crate::lines::Lines::is_empty)
            && self.custom.is_empty())
    }

    /// Queue a line in the 3D scene; see [`Painter::line_3d`](crate::Painter::line_3d).
    pub(crate) fn draw_line_3d(&mut self, from: [f32; 3], to: [f32; 3], color: Color) {
        let lines = self.lines.get_or_insert_with(|| {
            crate::lines::Lines::new(
                &self.device,
                &self.mesh_formats,
                &self.camera_bgl,
                self.sample_count,
                (self.depth_format, self.reversed_z),
            )
        });
        let mut linear = crate::lights::linear(color, 1.0);
        linear[3] = color.a;
        lines.push(from, to, linear);
    }

    pub(crate) fn flush_into(&mut self, frame: &mut Frame) {
        let Some(mut encoder) = frame.encoder.take() else {
            return;
        };
        // A later painter in the same frame draws on top of the first. Its uploads below go
        // through `queue.write_buffer`, which lands before the next submit, so the draws
        // already recorded must be submitted first or they would read this flush's data.
        let first_flush = !frame.flushed;
        // Each pass that resolved the multisampled target would read and write every sample
        // of it again: the passes of a flush leave that to its end.
        let resolves = self.msaa_view.is_some();
        if first_flush {
            // Trim the glyph atlas once per frame, for the text of the frame before: trimming
            // after every flush would evict glyphs an earlier painter of the frame still uses.
            self.text.finish();
        } else {
            if !self.has_queued_draws() {
                frame.encoder = Some(encoder);
                return;
            }
            let recorded = std::mem::replace(
                &mut encoder,
                self.device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("frame.encoder"),
                    }),
            );
            self.queue.submit(std::iter::once(recorded.finish()));
        }
        frame.resolve_deferred = resolves;
        // Interleave sprites, filled shapes, circles and layered text by layer so a circle on
        // layer -1 draws under a sprite on layer 0; within a layer, sprites draw first, then
        // shapes, then circles, then text. Unlayered text (`Painter::text`) draws on top.
        let mut layers = std::mem::take(&mut self.layer_scratch);
        layers.clear();
        self.sprites.collect_layers(&mut layers);
        self.shapes.collect_layers(&mut layers);
        self.primitives.collect_layers(&mut layers);
        self.text.collect_layers(&mut layers);
        self.custom.collect_layers(&mut layers);
        layers.sort_unstable();
        layers.dedup();

        // 2D content goes on top of the finished 3D scene, which is tonemapped before it.
        // Checked before the uploads below, which drain the text queue.
        #[cfg(feature = "vector")]
        let vector_content = self.vector.as_ref().is_some_and(VectorPass::has_content);
        #[cfg(not(feature = "vector"))]
        let vector_content = false;
        let has_2d = !layers.is_empty() || !self.text.is_empty() || vector_content;

        // Upload each batcher's instances exactly once before drawing: `queue.write_buffer`
        // is not part of the encoder command stream, so writing per layer pass would clobber
        // earlier layers' instance data.
        self.sprites.upload(&self.device, &self.queue);
        self.shapes.upload(&self.device, &self.queue);
        self.primitives.upload(&self.device, &self.queue);
        self.text.prepare(&self.device, &self.queue);

        // Clear color (and depth) once per frame, up front; every layer pass then loads onto
        // it, and so does a later flush. With HDR the scene target takes the clear colour, so
        // it is tonemapped like the scene (and fog of the same colour meets it seamlessly).
        if first_flush {
            let (scene, format) = self.scene_targets(frame);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear.pass"),
                timestamp_writes: self.pass_timer.writes("clear.pass"),
                color_attachments: &[Some(scene.color_attachment(wgpu::LoadOp::Clear(
                    wgpu::Color {
                        // sRGB like every painter color; the clear value is linear.
                        r: srgb_to_linear(frame.clear_color[0]),
                        g: srgb_to_linear(frame.clear_color[1]),
                        b: srgb_to_linear(frame.clear_color[2]),
                        a: frame.clear_color[3] as f64,
                    },
                )))],
                depth_stencil_attachment: scene.depth_attachment(wgpu::LoadOp::Clear(
                    crate::target::depth_clear(self.reversed_z),
                )),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(sky) = self.sky_pass.as_ref().filter(|_| self.draws_sky(frame)) {
                sky.draw(&mut pass, format, [&self.camera3d_bg, &self.scene_bg]);
            }
            drop(pass);
            // The scene has a depth of its own: the painter's still needs its clear, for
            // the meshes drawn after the scene is closed.
            if frame.scene_open && self.scene_depth.is_some() {
                let painter = self.painter_targets(frame);
                drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("clear.depth"),
                    timestamp_writes: self.pass_timer.writes("clear.depth"),
                    depth_stencil_attachment: painter.depth_attachment(wgpu::LoadOp::Clear(
                        crate::target::depth_clear(self.reversed_z),
                    )),
                    ..Default::default()
                }));
            }
        }

        // Shadow maps first, from the meshes of the frame's first flush that has any: later
        // meshes still receive shadows but cast none.
        if frame.shadows != ShadowState::Done && !self.mesh_batcher.is_empty() {
            let state = std::mem::replace(&mut frame.shadows, ShadowState::Done);
            self.mesh_batcher.draw_shadows(
                &self.device,
                &self.queue,
                Registries {
                    meshes: &self.meshes,
                    textures: &self.textures,
                },
                &mut encoder,
                ShadowBinds {
                    passes: self.shadows.passes(),
                    areas: self.shadows.areas(),
                    scene: &self.scene_uniform_bg,
                    state,
                    eye: self.camera3d.eye,
                    view_proj: self.scene_camera.view_proj,
                    timer: &self.pass_timer,
                },
            );
        }

        // The probes look around at the meshes of the frame's first flush, before the scene
        // that they light.
        if let (true, Some(depth_format)) = (frame.scene_open, self.depth_format) {
            let setup = crate::probes::CaptureSetup {
                camera_bgl: &self.camera_bgl,
                scene_bgl: &self.scene_bgl,
                format: HDR_FORMAT,
                depth_format,
                sample_count: self.sample_count,
                reversed_z: self.reversed_z,
            };
            let registries = Registries {
                meshes: &self.meshes,
                textures: &self.textures,
            };
            self.probes.catch(
                (&self.device, &self.queue),
                &mut encoder,
                &setup,
                (&mut self.mesh_batcher, registries),
                (
                    &self.scene_bg,
                    self.camera3d.eye,
                    &self.scene_camera.view_proj,
                ),
                &self.pass_timer,
            );
        }

        // The occlusion's depth prepass and passes, before the meshes that read them.
        if frame.scene_open && self.occlusion.is_on() && !self.mesh_batcher.is_empty() {
            if let Some(mut pass) = self.occlusion.begin_prepass(&mut encoder, &self.pass_timer) {
                pass.set_bind_group(0, &self.camera3d_bg, &[]);
                pass.set_bind_group(1, &self.scene_uniform_bg, &[]);
                self.mesh_batcher.draw_prepass(
                    (&self.device, &self.queue),
                    &mut pass,
                    Registries {
                        meshes: &self.meshes,
                        textures: &self.textures,
                    },
                    (self.camera3d.eye, &self.scene_camera.view_proj),
                );
            }
            self.occlusion.finish(&mut encoder, &self.pass_timer);
        }

        // 3D meshes draw first, depth-tested, so the 2D layers (which do not write depth)
        // composite on top of them.
        // As `scene_targets`, borrowing only the fields: the batcher is borrowed below.
        let (scene, scene_format) = match self.hdr.as_ref().filter(|_| frame.scene_open) {
            Some(hdr) => {
                let depth = self.scene_depth.as_ref().or(self.depth_view.as_ref());
                (hdr.targets(depth), HDR_FORMAT)
            }
            None => (
                painter_targets(frame, self.msaa_view.as_ref(), self.depth_view.as_ref()),
                render_format(&self.surface_config),
            ),
        };
        self.mesh_batcher.draw(
            &self.device,
            &self.queue,
            Registries {
                meshes: &self.meshes,
                textures: &self.textures,
            },
            &mut encoder,
            &scene,
            MeshBinds {
                format: scene_format,
                camera: &self.camera3d_bg,
                scene: &self.scene_bg,
                eye: self.camera3d.eye,
                view_proj: self.scene_camera.view_proj,
                timer: &self.pass_timer,
            },
        );
        if let Some(motion) = self.motion.as_ref().filter(|_| frame.scene_open) {
            let registries = Registries {
                meshes: &self.meshes,
                textures: &self.textures,
            };
            let gpu = &self.device;
            let timer = &self.pass_timer;
            self.mesh_batcher
                .draw_motion(gpu, registries, &mut encoder, motion, timer);
        }
        if let Some(lines) = self.lines.as_mut() {
            let gpu = (&self.device, &self.queue);
            let onto = (&scene, scene_format);
            lines.draw(gpu, &mut encoder, onto, &self.camera3d_bg, &self.pass_timer);
        }

        if has_2d {
            frame.encoder = Some(encoder);
            self.close_scene(frame);
            encoder = frame.encoder.take().expect("close_scene keeps the encoder");
        }

        self.draw_2d_layers(&mut encoder, frame, &layers);
        self.layer_scratch = layers;

        // Vector content composites on top of the 2D layers, through the MSAA texture like
        // them: the flush, and a later one, resolve that texture over the target.
        #[cfg(feature = "vector")]
        if let Some(vector) = self.vector.as_mut() {
            let targets = painter_targets(frame, self.msaa_view.as_ref(), self.depth_view.as_ref());
            let timer = &self.pass_timer;
            vector.render_and_composite(&self.device, &self.queue, &mut encoder, &targets, timer);
        }

        if resolves {
            frame.resolve_deferred = false;
            let targets = painter_targets(frame, self.msaa_view.as_ref(), None);
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("resolve.pass"),
                timestamp_writes: self.pass_timer.writes("resolve.pass"),
                color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Load))],
                ..Default::default()
            }));
        }

        self.sprites.clear();
        self.shapes.clear();
        self.primitives.clear();
        self.mesh_batcher.clear();
        self.custom.clear();
        frame.flushed = true;
        frame.encoder = Some(encoder);
    }
}

impl Graphics {
    /// Draw the uploaded 2D batchers' `layers` (sorted ascending), then the unlayered text,
    /// onto the painter's target.
    ///
    /// Within a layer: custom passes, sprites, shapes, circles, text. The batchers share one
    /// render pass across layers; a layer's custom passes end it, since they record passes of
    /// their own on `encoder`.
    fn draw_2d_layers(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        layers: &[i16],
    ) {
        let targets = painter_targets(frame, self.msaa_view.as_ref(), self.depth_view.as_ref());
        let size = frame.canvas.as_ref().map_or(
            [self.surface_config.width, self.surface_config.height],
            |_| frame.canvas_size,
        );
        let mut pass: Option<wgpu::RenderPass<'static>> = None;
        for &layer in layers {
            // Custom passes first: within a layer they draw under the painter's own content.
            let customs = self.custom.take_layer(layer);
            if !customs.is_empty() {
                pass = None;
            }

            for f in customs {
                f(&mut CustomPass {
                    device: &self.device,
                    queue: &self.queue,
                    encoder,
                    view: targets.color,
                    resolve_target: targets.resolve,
                    depth_view: targets.depth,
                    format: self.surface_format(),
                    sample_count: self.sample_count,
                    depth_format: self.depth_format,
                    reversed_z: self.reversed_z,
                    size,
                    indexed: frame.indexed,
                    camera3d: &self.camera3d_bg,
                    scene: &self.scene_bg,
                    timer: &self.pass_timer,
                    depth_copy: self.msaa_depth_bindable.then_some(&mut self.depth_resolve),
                    hdr: None,
                });
            }

            let p = pass.get_or_insert_with(|| {
                targets.begin_load_pass(encoder, "painter.pass", &self.pass_timer)
            });
            self.sprites
                .draw_layer(layer, p, &self.camera_bg, &self.textures);
            self.shapes
                .draw_layer(layer, p, &self.camera_bg, &self.textures);
            self.primitives.draw_layer(layer, p, &self.camera_bg);
            self.text.draw_layer(Some(layer), p);
        }

        if self.text.has_layer(None) {
            let p = pass.get_or_insert_with(|| {
                targets.begin_load_pass(encoder, "painter.pass", &self.pass_timer)
            });
            self.text.draw_layer(None, p);
        }
    }
}

/// The painter's targets for `frame`: its canvas or the window, through the MSAA texture
/// `msaa` when multisampling. A pass then resolves the samples into the target, unless a flush
/// is under way, which does that once for all its passes.
fn painter_targets<'a>(
    frame: &'a Frame,
    msaa: Option<&'a wgpu::TextureView>,
    depth: Option<&'a wgpu::TextureView>,
) -> Targets<'a> {
    let target = frame.canvas.as_ref().unwrap_or(&frame.view);
    let (color, resolve) = match msaa {
        Some(msaa) => (msaa, (!frame.resolve_deferred).then_some(target)),
        None => (target, None),
    };
    Targets {
        color,
        resolve,
        depth,
    }
}

impl Graphics {
    /// The painter's targets for `frame`.
    fn painter_targets<'a>(&'a self, frame: &'a Frame) -> Targets<'a> {
        painter_targets(frame, self.msaa_view.as_ref(), self.depth_view.as_ref())
    }

    /// The targets the 3D scene draws into now, and their colour format: the HDR target until
    /// it is tonemapped, then the painter's.
    fn scene_targets<'a>(&'a self, frame: &'a Frame) -> (Targets<'a>, wgpu::TextureFormat) {
        match self.hdr.as_ref().filter(|_| frame.scene_open) {
            Some(hdr) => {
                let depth = self.scene_depth.as_ref().or(self.depth_view.as_ref());
                (hdr.targets(depth), HDR_FORMAT)
            }
            None => (self.painter_targets(frame), self.surface_format()),
        }
    }
}

/// The surface size for a `width` x `height` window on a device whose textures are at most
/// `max_side` pixels wide and tall: the window size, scaled down to fit (keeping the aspect
/// ratio) when it is larger. Configuring a larger surface fails, which on the web is a black
/// canvas with at most a console warning.
// shortcut: the pointer is still reported in window pixels while the surface is scaled down;
// map it like a virtual-resolution canvas if windows over the limit turn out to matter.
fn fit_surface(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_side {
        return (width, height);
    }
    let scale = f64::from(max_side) / f64::from(longest);
    let fit = |side: u32| ((f64::from(side) * scale).round() as u32).clamp(1, max_side);
    log::warn!(
        "window is {width}x{height} pixels but the device allows textures of at most \
         {max_side}; rendering at {}x{} and letting the window scale it",
        fit(width),
        fit(height)
    );
    (fit(width), fit(height))
}

/// Allocate the MSAA color target (when `sample_count > 1`) and depth target (when a depth
/// format is set), both `size` pixels. Returns `(msaa_view, depth_view)`.
///
/// Without MSAA the depth texture is also `TEXTURE_BINDING`, so a custom pass can sample it
/// (see [`CustomPass::depth_view`]). A multisampled one is only with `msaa_bindable`, so that
/// the scene effects can copy it.
pub(crate) fn make_attachments(
    device: &wgpu::Device,
    size: [u32; 2],
    color_format: wgpu::TextureFormat,
    sample_count: u32,
    depth_format: Option<wgpu::TextureFormat>,
    msaa_bindable: bool,
) -> (Option<wgpu::TextureView>, Option<wgpu::TextureView>) {
    let size = wgpu::Extent3d {
        width: size[0].max(1),
        height: size[1].max(1),
        depth_or_array_layers: 1,
    };
    let msaa_view = (sample_count > 1).then(|| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("msaa.color"),
                size,
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: color_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    });
    let depth_view = depth_format.map(|format| {
        let size = [size.width, size.height];
        make_depth(device, size, format, sample_count, msaa_bindable)
    });
    (msaa_view, depth_view)
}

/// A depth target of `size` pixels; bindable as [`make_attachments`] says.
fn make_depth(
    device: &wgpu::Device,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    sample_count: u32,
    msaa_bindable: bool,
) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d {
                width: size[0].max(1),
                height: size[1].max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: depth_usage(sample_count, msaa_bindable),
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

/// Usages of the depth texture: a render attachment, and bindable when it has one sample or
/// `msaa_bindable`.
fn depth_usage(sample_count: u32, msaa_bindable: bool) -> wgpu::TextureUsages {
    if sample_count == 1 || msaa_bindable {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    }
}

/// The sRGB format frames are rendered in: the surface's own if it is sRGB, otherwise the
/// sRGB view format `Graphics::new` added.
fn render_format(config: &wgpu::SurfaceConfiguration) -> wgpu::TextureFormat {
    if config.format.has_srgb_suffix() {
        return config.format;
    }
    config
        .view_formats
        .iter()
        .copied()
        .find(wgpu::TextureFormat::has_srgb_suffix)
        .unwrap_or(config.format)
}

/// The surface's view formats: the sRGB twin frames are rendered through (see
/// `render_format`) and the non-sRGB twin overlays draw through (see `overlay_format`),
/// leaving out the surface's own format. `can_view` is `DownlevelFlags::SURFACE_VIEW_FORMATS`;
/// without it an sRGB surface gets no view formats (configuring it with one would fail).
/// A non-sRGB surface always gets its sRGB twin, as before overlays existed: every painter
/// shader writes linear colour and relies on it. Surfaces that offer no sRGB format are
/// WebGPU canvases, where an sRGB view format is always allowed.
fn surface_view_formats(
    surface_format: wgpu::TextureFormat,
    can_view: bool,
) -> Vec<wgpu::TextureFormat> {
    let srgb = surface_format.add_srgb_suffix();
    let linear = surface_format.remove_srgb_suffix();
    if srgb != surface_format {
        vec![srgb]
    } else if linear != surface_format && can_view {
        vec![linear]
    } else {
        vec![]
    }
}

/// The non-sRGB format overlays draw through: the surface's own if it is non-sRGB, else the
/// non-sRGB view format `Graphics::new` added, else the render format.
fn overlay_format(config: &wgpu::SurfaceConfiguration) -> wgpu::TextureFormat {
    let linear = config.format.remove_srgb_suffix();
    if linear == config.format || config.view_formats.contains(&linear) {
        linear
    } else {
        render_format(config)
    }
}

/// Decode one sRGB color component to linear, as the shaders do for painter colors.
pub(crate) fn srgb_to_linear(c: f32) -> f64 {
    let c = f64::from(c);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb};

    #[test]
    fn surface_within_the_limit_keeps_the_window_size() {
        assert_eq!(fit_surface(1920, 1080, 2048), (1920, 1080));
        assert_eq!(fit_surface(2048, 100, 2048), (2048, 100));
    }

    #[test]
    fn surface_over_the_limit_shrinks_keeping_the_aspect_ratio() {
        // A full-window canvas on a 4K screen against the downlevel 2048 limit.
        assert_eq!(fit_surface(3840, 2160, 2048), (2048, 1152));
        assert_eq!(fit_surface(1000, 9000, 8192), (910, 8192));
        assert_eq!(fit_surface(100_000, 1, 2048), (2048, 1));
    }

    fn config(format: wgpu::TextureFormat, can_view: bool) -> wgpu::SurfaceConfiguration {
        wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: 1,
            height: 1,
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: surface_view_formats(format, can_view),
            color_space: wgpu::SurfaceColorSpace::Auto,
        }
    }

    #[test]
    fn frames_render_srgb_and_overlays_non_srgb() {
        // (surface format, backend can view it in the other format) -> (render, overlay)
        for (format, can_view, overlay) in [
            (Bgra8UnormSrgb, true, Bgra8Unorm),
            (Bgra8UnormSrgb, false, Bgra8UnormSrgb),
            (Bgra8Unorm, true, Bgra8Unorm),
        ] {
            let config = config(format, can_view);
            assert_eq!(render_format(&config), Bgra8UnormSrgb);
            assert_eq!(overlay_format(&config), overlay);
        }
    }
}
