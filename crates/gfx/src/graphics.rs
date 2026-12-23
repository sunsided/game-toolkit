use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use wgpu::util::DeviceExt;
use winit::window::Window;

use crate::camera::{Camera2D, CameraUniform};
use crate::camera3d::{Camera, Camera3D};
use crate::frame::Frame;
use crate::mesh::{MeshBatcher, MeshId, MeshInstance, MeshRegistry, MeshVertex};
use crate::mesh_textured::{TexMeshBatcher, TexMeshId, TexMeshInstance, TexMeshRegistry, TexVertex};
use crate::primitives::PrimitiveBatcher;
use crate::sprite::SpriteBatcher;
use crate::target::Targets;
use crate::text::TextSystem;
use crate::texture::{TextureId, TextureRegistry};
use crate::upscale::LowResTarget;
#[cfg(feature = "vector")]
use crate::vector::VectorPass;

pub struct Graphics {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    window: Arc<Window>,
    pub camera: Camera2D,
    camera_buf: wgpu::Buffer,
    pub(crate) camera_bg: wgpu::BindGroup,
    pub(crate) sprites: SpriteBatcher,
    pub(crate) primitives: PrimitiveBatcher,
    pub(crate) text: TextSystem,
    pub(crate) textures: TextureRegistry,
    pub(crate) clear_color: [f32; 4],
    texture_paths: HashMap<PathBuf, TextureId>,
    sample_count: u32,
    depth_format: Option<wgpu::TextureFormat>,
    /// Virtual-resolution divisor. `1` renders at the native size; `>1` renders the frame into
    /// a `size / pixel_scale` target and nearest-upscales it, for crisp retro pixels.
    pixel_scale: u32,
    /// Low-resolution render target + upscale blit, allocated only when `pixel_scale > 1`.
    lowres: Option<LowResTarget>,
    /// Sub-rectangle of the surface the 3D scene renders into, as fractions `[x, y, w, h]`.
    /// `None` = fullscreen. Lets a HUD frame the world in a window (pixel-scale path only).
    scene_viewport: Option<[f32; 4]>,
    /// Multisampled color target (resolved to the surface) when `sample_count > 1`.
    msaa_view: Option<wgpu::TextureView>,
    /// Depth attachment when `depth_format` is set. Recreated on resize.
    depth_view: Option<wgpu::TextureView>,
    /// Perspective camera for 3D meshes. Set its fields to move the view.
    pub camera3d: Camera3D,
    camera3d_buf: wgpu::Buffer,
    camera3d_bg: wgpu::BindGroup,
    meshes: MeshRegistry,
    mesh_batcher: MeshBatcher,
    /// Textured depth-tested 3D pass (atlas-sampled quads/meshes), a sibling of `mesh_batcher`.
    tex_meshes: TexMeshRegistry,
    tex_mesh_batcher: TexMeshBatcher,
    /// Vello vector backend; composites over the 2D layers each frame.
    #[cfg(feature = "vector")]
    pub(crate) vector: VectorPass,
    /// Whether the surface supports `COPY_SRC` (required to read frames back for screenshots).
    capture_copy_src: bool,
    /// Path to write a screenshot of the next presented frame, set by `request_screenshot`.
    pending_screenshot: Option<PathBuf>,
}

impl Graphics {
    pub async fn new(
        window: Arc<Window>,
        vsync: bool,
        depth_format: Option<wgpu::TextureFormat>,
        msaa_samples: u32,
        pixel_scale: u32,
    ) -> Result<Self> {
        let size = window.inner_size();
        let (width, height) = (size.width.max(1), size.height.max(1));
        let pixel_scale = pixel_scale.max(1);
        // At a virtual resolution the frame is drawn into a smaller target and point-upscaled,
        // which already gives hard pixel edges; MSAA there would only blur them, so force it off.
        let msaa_samples = if pixel_scale > 1 { 1 } else { msaa_samples };
        // Logical size every renderer draws at: the virtual resolution when scaled, else native.
        let (lw, lh) = logical_size(width, height, pixel_scale);

        let mut idesc = wgpu::InstanceDescriptor::new_without_display_handle();
        idesc.backends = wgpu::Backends::PRIMARY;
        let instance = wgpu::Instance::new(idesc);
        let surface = instance
            .create_surface(window.clone())
            .context("create_surface")?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .context("no compatible adapter")?;

        // Vello needs the standard (non-downlevel) limits; bump them when the feature is on.
        let required_limits = if cfg!(feature = "vector") {
            wgpu::Limits::default().using_resolution(adapter.limits())
        } else {
            wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits())
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("toolkit.device"),
                required_features: wgpu::Features::empty(),
                required_limits,
                memory_hints: wgpu::MemoryHints::Performance,
                ..Default::default()
            })
            .await
            .context("request_device")?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let present_mode = if vsync {
            wgpu::PresentMode::AutoVsync
        } else {
            wgpu::PresentMode::AutoNoVsync
        };
        // Add COPY_SRC when the surface supports it so frames can be read back for
        // screenshots; fall back to render-only otherwise (screenshots become a no-op).
        let capture_copy_src = caps.usages.contains(wgpu::TextureUsages::COPY_SRC);
        let surface_usage = if capture_copy_src {
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
        } else {
            wgpu::TextureUsages::RENDER_ATTACHMENT
        };
        let surface_config = wgpu::SurfaceConfiguration {
            usage: surface_usage,
            format,
            width,
            height,
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &surface_config);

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
                view_proj: camera3d.view_proj(),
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
        let text =
            TextSystem::new(&device, &queue, format, width, height, sample_count, depth_format);
        let (msaa_view, depth_view) =
            make_attachments(&device, &surface_config, sample_count, depth_format);
        // The 3D world renders into this low-res target and nearest-upscales to the surface; the
        // 2D layers (sprites/text) then draw on top at native resolution, so the HUD stays crisp.
        let lowres = (pixel_scale > 1)
            .then(|| LowResTarget::new(&device, format, depth_format, lw, lh));
        let meshes = MeshRegistry::new();
        let mesh_batcher =
            MeshBatcher::new(&device, format, &camera_bgl, sample_count, depth_format);
        let tex_meshes = TexMeshRegistry::new();
        let tex_mesh_batcher = TexMeshBatcher::new(
            &device,
            format,
            &camera_bgl,
            &textures.layout,
            sample_count,
            depth_format,
        );
        #[cfg(feature = "vector")]
        let vector = VectorPass::new(&device, format, width, height);

        Ok(Self {
            device,
            queue,
            surface,
            surface_config,
            window,
            camera,
            camera_buf,
            camera_bg,
            sprites,
            primitives,
            text,
            textures,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            texture_paths: HashMap::new(),
            sample_count,
            depth_format,
            pixel_scale,
            lowres,
            scene_viewport: None,
            msaa_view,
            depth_view,
            camera3d,
            camera3d_buf,
            camera3d_bg,
            meshes,
            mesh_batcher,
            tex_meshes,
            tex_mesh_batcher,
            #[cfg(feature = "vector")]
            vector,
            capture_copy_src,
            pending_screenshot: None,
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface.configure(&self.device, &self.surface_config);
        let (msaa_view, depth_view) = make_attachments(
            &self.device,
            &self.surface_config,
            self.sample_count,
            self.depth_format,
        );
        self.msaa_view = msaa_view;
        self.depth_view = depth_view;
        let (_, _, vw, vh) = viewport_px(width, height, self.scene_viewport);
        let (lw, lh) = logical_size(vw, vh, self.pixel_scale);
        if let Some(lowres) = self.lowres.as_mut() {
            lowres.resize(&self.device, self.surface_config.format, self.depth_format, lw, lh);
        }
        self.camera.resize(width as f32, height as f32);
        self.camera3d.resize(vw as f32, vh as f32);
        self.text.resize(&self.queue, width, height);
        #[cfg(feature = "vector")]
        self.vector.resize(&self.device, width, height);
    }

    /// Render the 3D scene into a sub-rectangle of the surface, given as fractions `[x, y, w, h]`
    /// (`None` = fullscreen). A HUD can then frame the world in a window and draw its chrome over
    /// the rest of the surface. Rebuilds the low-res target to the viewport size and sets
    /// `camera3d.aspect` to the viewport's aspect. Only affects the `pixel_scale` path; a later
    /// stereo/multi-view setup would call this per eye around each draw.
    pub fn set_scene_viewport(&mut self, viewport: Option<[f32; 4]>) {
        self.scene_viewport = viewport;
        let (_, _, vw, vh) =
            viewport_px(self.surface_config.width, self.surface_config.height, viewport);
        self.camera3d.resize(vw as f32, vh as f32);
        if let Some(lowres) = self.lowres.as_mut() {
            let (lw, lh) = logical_size(vw, vh, self.pixel_scale);
            lowres.resize(&self.device, self.surface_config.format, self.depth_format, lw, lh);
        }
    }

    pub fn window(&self) -> &Arc<Window> {
        &self.window
    }

    pub fn size(&self) -> (u32, u32) {
        (self.surface_config.width, self.surface_config.height)
    }

    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_config.format
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn load_texture(&mut self, path: impl AsRef<Path>) -> Result<TextureId> {
        let path = path.as_ref();
        let id = self.textures.load_file(&self.device, &self.queue, path)?;
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.texture_paths.insert(canon, id);
        Ok(id)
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

    pub fn white_texture(&self) -> TextureId {
        self.textures.white()
    }

    /// Upload a static mesh (positions + normals, indexed) and return its handle. Meshes are
    /// drawn depth-tested via [`Graphics::draw_mesh`] using the perspective [`Self::camera3d`].
    pub fn create_mesh(&mut self, vertices: &[MeshVertex], indices: &[u16]) -> MeshId {
        self.meshes.create(&self.device, vertices, indices)
    }

    /// Queue one instance of `mesh` for this frame. Meshes render before the 2D layers, so
    /// 2D sprites, primitives and text draw on top of them.
    pub fn draw_mesh(&mut self, mesh: MeshId, instance: MeshInstance) {
        self.mesh_batcher.push(mesh, instance);
    }

    /// Upload a textured mesh (positions + UVs, indexed) for the depth-tested atlas pass, and
    /// return its handle. Bake absolute atlas UVs into the vertices for static geometry, or use
    /// a 0..1 unit quad plus a per-instance sub-rect (see [`TexMeshInstance::with_uv`]) for
    /// billboards. Drawn via [`Graphics::draw_textured`] under the perspective [`Self::camera3d`].
    pub fn create_textured_mesh(&mut self, vertices: &[TexVertex], indices: &[u16]) -> TexMeshId {
        self.tex_meshes.create(&self.device, vertices, indices)
    }

    /// Replace a textured mesh's geometry in place (e.g. a grid room re-baked on transition).
    pub fn update_textured_mesh(
        &mut self,
        mesh: TexMeshId,
        vertices: &[TexVertex],
        indices: &[u16],
    ) {
        self.tex_meshes
            .update(&self.device, &self.queue, mesh, vertices, indices);
    }

    /// Queue one instance of a textured `mesh` sampled from `tex` for this frame. Draws with
    /// the flat meshes, before the 2D layers.
    pub fn draw_textured(&mut self, mesh: TexMeshId, tex: TextureId, instance: TexMeshInstance) {
        self.tex_mesh_batcher.push(mesh, tex, instance);
    }

    /// Save a PNG of the next presented frame to `path`. The read-back stalls that frame, so
    /// this is for debug/dev use. A no-op (with a warning) if the surface lacks `COPY_SRC`.
    pub fn request_screenshot(&mut self, path: impl Into<PathBuf>) {
        if !self.capture_copy_src {
            log::warn!("screenshot unsupported: surface does not allow COPY_SRC read-back");
            return;
        }
        self.pending_screenshot = Some(path.into());
    }

    pub fn begin_frame(&mut self) -> Result<Frame> {
        self.queue.write_buffer(
            &self.camera_buf,
            0,
            bytemuck::bytes_of(&CameraUniform {
                view_proj: self.camera.view_proj(),
            }),
        );
        self.queue.write_buffer(
            &self.camera3d_buf,
            0,
            bytemuck::bytes_of(&CameraUniform {
                view_proj: self.camera3d.view_proj(),
            }),
        );

        let surface_texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            other => anyhow::bail!("surface unavailable: {other:?}"),
        };
        let view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame.encoder"),
            });
        Ok(Frame {
            encoder: Some(encoder),
            view,
            surface_texture: Some(surface_texture),
            clear_color: self.clear_color,
            flushed: false,
        })
    }

    pub fn present(&mut self, mut frame: Frame) {
        if !frame.flushed {
            self.flush_into(&mut frame);
        }

        if let Some(encoder) = frame.encoder.take() {
            self.queue.submit(std::iter::once(encoder.finish()));
        }

        // Capture the just-submitted surface before presenting (the queue runs the read-back
        // copy after the render submit, so it sees the finished frame).
        let shot_path = self.pending_screenshot.take();
        if let (Some(path), Some(st)) = (&shot_path, frame.surface_texture.as_ref()) {
            self.save_screenshot(&st.texture, path);
        }

        if let Some(st) = frame.surface_texture.take() {
            self.window.pre_present_notify();
            st.present();
        }
    }

    /// Read the surface texture back to the CPU and save it. Synchronous (blocks on a poll),
    /// so only used for the occasional debug screenshot. `miniscreenshot-wgpu` handles the
    /// staging copy, row-padding strip, and BGRA->RGBA conversion.
    fn save_screenshot(&self, texture: &wgpu::Texture, path: &Path) {
        match miniscreenshot_wgpu::capture(&self.device, &self.queue, texture) {
            Ok(shot) => match shot.save(path) {
                Ok(()) => log::info!("saved screenshot {}", path.display()),
                Err(e) => log::warn!("screenshot save failed: {e}"),
            },
            Err(e) => log::warn!("screenshot capture failed: {e}"),
        }
    }

    /// Flush all queued 2D layers (sprites + primitives + text) into the current `frame`.
    /// Called automatically when a [`crate::Painter`] is dropped; call manually before
    /// stacking other passes (e.g. egui) when no painter was created.
    pub fn flush_pending(&mut self, frame: &mut Frame) {
        self.flush_into(frame);
    }

    pub(crate) fn flush_into(&mut self, frame: &mut Frame) {
        if frame.flushed {
            return;
        }
        let Some(encoder) = frame.encoder.as_mut() else {
            return;
        };

        // Interleave sprites and circles by layer so a circle on layer -1 draws under a
        // sprite on layer 0; within a layer, sprites draw under circles. Text renders once
        // on top (glyphon prepares a single vertex buffer per call, so it is not layered).
        let mut layers = std::collections::BTreeSet::new();
        self.sprites.collect_layers(&mut layers);
        self.primitives.collect_layers(&mut layers);

        // Upload each batcher's instances exactly once before drawing: `queue.write_buffer`
        // is not part of the encoder command stream, so writing per layer pass would clobber
        // earlier layers' instance data.
        self.sprites.upload(&self.device, &self.queue);
        self.primitives.upload(&self.device, &self.queue);

        // The 2D layers (and, without a pixel scale, the 3D pass) draw to the surface: the MSAA
        // texture resolving to it when multisampling, else the surface view directly.
        let surface_targets = match self.msaa_view.as_ref() {
            Some(msaa) => Targets {
                color: msaa,
                resolve: Some(&frame.view),
                depth: self.depth_view.as_ref(),
            },
            None => Targets {
                color: &frame.view,
                resolve: None,
                depth: self.depth_view.as_ref(),
            },
        };
        let clear_color = wgpu::Color {
            r: frame.clear_color[0] as f64,
            g: frame.clear_color[1] as f64,
            b: frame.clear_color[2] as f64,
            a: frame.clear_color[3] as f64,
        };

        // 3D meshes draw first, depth-tested, so the 2D layers (which do not write depth)
        // composite on top of them. With a pixel scale the 3D world renders into a low-res target
        // and is nearest-upscaled onto the surface; otherwise it draws straight to the surface.
        // Either way the colour + depth are cleared once up front.
        if let Some(lowres) = self.lowres.as_ref() {
            let targets_3d = Targets {
                color: &lowres.color,
                resolve: None,
                depth: lowres.depth.as_ref(),
            };
            let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear.lowres"),
                color_attachments: &[Some(
                    targets_3d.color_attachment(wgpu::LoadOp::Clear(clear_color)),
                )],
                depth_stencil_attachment: targets_3d.depth_attachment(wgpu::LoadOp::Clear(1.0)),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            self.mesh_batcher.draw(
                &self.device,
                &self.queue,
                &self.meshes,
                encoder,
                &targets_3d,
                &self.camera3d_bg,
            );
            self.tex_mesh_batcher.draw(
                &self.device,
                &self.queue,
                &self.tex_meshes,
                &self.textures,
                encoder,
                &targets_3d,
                &self.camera3d_bg,
            );
            // Nearest upscale onto the scene viewport; the 2D layers then composite on top at
            // native res, and the HUD draws over the cleared margins.
            let (vx, vy, vw, vh) =
                viewport_px(self.surface_config.width, self.surface_config.height, self.scene_viewport);
            lowres.blit(
                encoder,
                &frame.view,
                [vx as f32, vy as f32, vw as f32, vh as f32],
            );
        } else {
            let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear.pass"),
                color_attachments: &[Some(
                    surface_targets.color_attachment(wgpu::LoadOp::Clear(clear_color)),
                )],
                depth_stencil_attachment: surface_targets
                    .depth_attachment(wgpu::LoadOp::Clear(1.0)),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            self.mesh_batcher.draw(
                &self.device,
                &self.queue,
                &self.meshes,
                encoder,
                &surface_targets,
                &self.camera3d_bg,
            );
            self.tex_mesh_batcher.draw(
                &self.device,
                &self.queue,
                &self.tex_meshes,
                &self.textures,
                encoder,
                &surface_targets,
                &self.camera3d_bg,
            );
        }

        for &layer in &layers {
            self.sprites
                .draw_layer(layer, encoder, &surface_targets, &self.camera_bg, &self.textures);
            self.primitives
                .draw_layer(layer, encoder, &surface_targets, &self.camera_bg);
        }

        self.text
            .flush(&self.device, &self.queue, encoder, &surface_targets);

        // Vector content composites on top of the 2D layers, directly onto the surface.
        #[cfg(feature = "vector")]
        self.vector
            .render_and_composite(&self.device, &self.queue, encoder, &frame.view);

        self.sprites.clear();
        self.primitives.clear();
        self.mesh_batcher.clear();
        self.tex_mesh_batcher.clear();
        frame.flushed = true;
    }
}

/// Pixel sub-rect `(x, y, w, h)` of a `width`x`height` surface for the fractional scene viewport
/// `[x, y, w, h]`, or the full surface when `None`. Width and height are at least 1.
fn viewport_px(width: u32, height: u32, vp: Option<[f32; 4]>) -> (u32, u32, u32, u32) {
    match vp {
        Some([x, y, w, h]) => {
            let (fw, fh) = (width as f32, height as f32);
            (
                (x * fw) as u32,
                (y * fh) as u32,
                (w * fw).max(1.0) as u32,
                (h * fh).max(1.0) as u32,
            )
        }
        None => (0, 0, width.max(1), height.max(1)),
    }
}

/// The size renderers draw at: the surface divided by `pixel_scale` (virtual resolution, each
/// dimension at least 1), or the surface itself when `pixel_scale <= 1`.
fn logical_size(width: u32, height: u32, pixel_scale: u32) -> (u32, u32) {
    if pixel_scale <= 1 {
        (width, height)
    } else {
        (
            (width / pixel_scale).max(1),
            (height / pixel_scale).max(1),
        )
    }
}

/// Allocate the MSAA color target (when `sample_count > 1`) and depth target (when a depth
/// format is set), both sized to the surface. Returns `(msaa_view, depth_view)`.
fn make_attachments(
    device: &wgpu::Device,
    config: &wgpu::SurfaceConfiguration,
    sample_count: u32,
    depth_format: Option<wgpu::TextureFormat>,
) -> (Option<wgpu::TextureView>, Option<wgpu::TextureView>) {
    let size = wgpu::Extent3d {
        width: config.width,
        height: config.height,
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
                format: config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    });
    let depth_view = depth_format.map(|format| {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("depth"),
                size,
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    });
    (msaa_view, depth_view)
}
