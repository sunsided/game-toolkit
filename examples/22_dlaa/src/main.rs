//! DLAA (DLSS at native resolution) on the toolkit's HDR scene, through `dlss_wgpu`.
//!
//! A field of thin poles and wires, the worst case for aliasing, seen from a slowly orbiting
//! camera. With DLAA on, the camera is jittered by a sub-pixel amount each frame
//! (`Camera3D::shift`), and a `PostStage::Scene` effect hands colour, depth and the toolkit's
//! motion vectors (`PostEffect::uses_motion`) to DLSS. Off, the same scene is drawn without
//! anti-aliasing.
//!
//! DLSS must create the wgpu instance and device itself, with extra Vulkan extensions:
//! `AppConfig::instance_factory` and `device_factory` let it.
//!
//! Needs an NVIDIA RTX GPU, Vulkan, and to build:
//! - the DLSS SDK matching `dlss_wgpu` (310.9.x, <https://github.com/NVIDIA/DLSS>) in `DLSS_SDK`
//!   (an absolute path),
//! - the Vulkan headers in `VULKAN_SDK` (`/usr` with a distribution's `vulkan-headers`),
//! - clang, for bindgen.
//!
//! ```sh
//! DLSS_SDK=$HOME/dev/sdk/DLSS VULKAN_SDK=/usr cargo run --release
//! ```
//!
//! At run time NGX looks for the DLSS library in `$DLSS_SDK/lib/Linux_x86_64/rel` while
//! `DLSS_SDK` is set, and next to the executable (not on `LD_LIBRARY_PATH`); without it the
//! HUD says DLSS is not supported. To run without the variable:
//!
//! ```sh
//! cp $DLSS_SDK/lib/Linux_x86_64/rel/libnvidia-ngx-dlss.so.* target/release/
//! ```
//!
//! The lattice tower turns: its rungs tell the motion vectors where they were the frame before
//! (`MeshInstance::with_previous`), so DLSS follows them instead of smearing them.
//!
//! Keys: D toggles DLAA, Space pauses the orbit, P saves a screenshot, Esc quits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dlss_wgpu::super_resolution::{
    DlssSuperResolution, DlssSuperResolutionExposure, DlssSuperResolutionRenderParameters,
};
use dlss_wgpu::{DlssFeatureFlags, DlssPerfQualityMode, DlssSdk, FeatureSupport};
use game_toolkit::prelude::*;

/// Identifies the application to NGX; any fixed UUID of the game's own.
const PROJECT_ID: uuid::Uuid = uuid::uuid!("6d1f2a52-3c1b-4f0e-9a57-22d1aa000022");

/// Whether the instance and device came up with the extensions DLSS Super Resolution needs.
static DLSS_SUPPORTED: AtomicBool = AtomicBool::new(true);

/// DLSS's output, of one size.
struct Targets {
    size: [u32; 2],
    output: wgpu::Texture,
    output_view: wgpu::TextureView,
}

/// The scene-stage effect: DLSS at native resolution.
struct Dlaa {
    adapter: wgpu::Adapter,
    sdk: Arc<Mutex<DlssSdk>>,
    /// The DLSS context for [`Targets::size`]; remade on a resize.
    dlss: Option<DlssSuperResolution>,
    targets: Option<Targets>,
    /// The jitter the camera got this frame, in pixels (see [`jitter`]).
    jitter: [f32; 2],
    /// Drop the history next run: after a resize, or DLAA was off.
    reset: bool,
}

impl Dlaa {
    fn new(gfx: &Graphics, sdk: Arc<Mutex<DlssSdk>>) -> Self {
        Self {
            adapter: gfx.adapter().clone(),
            sdk,
            dlss: None,
            targets: None,
            jitter: [0.0; 2],
            reset: true,
        }
    }

    /// Make the targets and the DLSS context for `size` unless they fit.
    fn ensure(&mut self, pass: &PostPass<'_>) {
        if self.targets.as_ref().is_some_and(|t| t.size == pass.size) {
            return;
        }
        let [width, height] = pass.size;
        let texture = |label, format, usage| {
            pass.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let output = texture(
            "dlaa.output",
            pass.format,
            wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        self.targets = Some(Targets {
            size: pass.size,
            output_view: output.create_view(&Default::default()),
            output,
        });
        // Drop the old context before NGX makes the next one.
        self.dlss = None;
        let flags = DlssFeatureFlags::HighDynamicRange
            | DlssFeatureFlags::LowResolutionMotionVectors
            | DlssFeatureFlags::AutoExposure;
        self.dlss = DlssSuperResolution::new(
            pass.size,
            DlssPerfQualityMode::Dlaa,
            flags,
            Arc::clone(&self.sdk),
            pass.device,
            pass.queue,
        )
        .inspect_err(|e| log::error!("DLSS context: {e}"))
        .ok();
        self.reset = true;
    }

    /// Run DLSS on the pass; `false` when it could not, and the output is still unwritten.
    fn evaluate(&mut self, pass: &mut PostPass<'_>) -> bool {
        let (Some(depth), Some(motion)) = (pass.depth, pass.motion) else {
            return false;
        };
        self.ensure(pass);
        let (Some(dlss), Some(targets)) = (self.dlss.as_mut(), &self.targets) else {
            return false;
        };
        let params = DlssSuperResolutionRenderParameters {
            color: pass.input,
            depth,
            motion_vectors: motion,
            exposure: DlssSuperResolutionExposure::Automatic,
            bias: None,
            dlss_output: &targets.output_view,
            reset: self.reset,
            jitter_offset: self.jitter,
            partial_texture_size: None,
            motion_vector_scale: None,
        };
        let commands = match dlss.render(params, pass.encoder, &self.adapter) {
            Ok(commands) => commands,
            Err(e) => {
                // Give up on this context rather than fail (and log) every frame; a resize
                // makes the next one.
                log::error!("DLSS: {e}; DLAA off until the next resize");
                self.dlss = None;
                return false;
            }
        };
        // DLSS's commands must follow the frame's so far in the same submit.
        let before = std::mem::replace(
            pass.encoder,
            pass.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("dlaa.after"),
                }),
        );
        pass.queue.submit([before.finish(), commands]);
        copy(pass.encoder, &targets.output, pass.output, pass.size);
        self.reset = false;
        true
    }
}

impl PostEffect for Dlaa {
    fn apply(&mut self, pass: &mut PostPass<'_>) {
        if !self.evaluate(pass) {
            copy(pass.encoder, pass.input.texture(), pass.output, pass.size);
        }
    }

    fn uses_motion(&self) -> bool {
        true
    }
}

/// Copy all of `from` into `to`, both `size` pixels.
fn copy(
    encoder: &mut wgpu::CommandEncoder,
    from: &wgpu::Texture,
    to: &wgpu::TextureView,
    size: [u32; 2],
) {
    encoder.copy_texture_to_texture(
        from.as_image_copy(),
        to.texture().as_image_copy(),
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
}

/// The `index`th element of the Halton sequence in `base`, in `[0, 1)`.
fn halton(mut index: u32, base: u32) -> f32 {
    let (mut f, mut r) = (1.0, 0.0);
    while index > 0 {
        f /= base as f32;
        r += f * (index % base) as f32;
        index /= base;
    }
    r
}

/// The sub-pixel jitter of `frame`, in pixels in `[-0.5, 0.5)`: the 8-phase Halton (2, 3)
/// pattern DLSS suggests at native resolution.
fn jitter(frame: u32) -> [f32; 2] {
    let i = frame % 8 + 1;
    [halton(i, 2) - 0.5, halton(i, 3) - 0.5]
}

/// The lens shift that moves the picture by `jitter` pixels (x right, y down), the way DLSS
/// expects the jitter applied, on a picture `height` pixels tall.
fn jitter_shift(camera: &Camera3D, jitter: [f32; 2], height: f32) -> [f32; 2] {
    let tan = (camera.fov_y * 0.5).tan();
    [
        -2.0 * jitter[0] * tan / height,
        2.0 * jitter[1] * tan / height,
    ]
}

struct Demo {
    cube: MeshId,
    /// The DLAA effect, `None` when DLSS is unavailable (see `status`).
    dlaa: Option<PostEffectId>,
    on: bool,
    orbit: bool,
    angle: f32,
    /// How far the tower has turned, this frame and the frame before.
    turn: [f32; 2],
    frame: u32,
    status: String,
}

impl Game for Demo {
    fn init(ctx: &mut Context) -> Result<Self> {
        let (vertices, indices) = unit_cube();
        let cube = ctx.gfx.create_mesh(&vertices, &indices);
        let adapter = ctx.gfx.adapter_info().name.clone();
        let (dlaa, status) = if !DLSS_SUPPORTED.load(Ordering::Relaxed) {
            (None, format!("DLSS unsupported on {adapter}"))
        } else {
            match DlssSdk::new(PROJECT_ID, ctx.gfx.device().clone()) {
                Ok(sdk) => {
                    let effect = Dlaa::new(&ctx.gfx, sdk);
                    let id = ctx.gfx.add_post_effect(PostStage::Scene, effect);
                    (Some(id), adapter)
                }
                Err(e) => (None, format!("DLSS unavailable on {adapter}: {e}")),
            }
        };
        ctx.gfx.lights = Lights {
            ambient: Color::hex(0xa0b0d0),
            ambient_intensity: 0.25,
            directional: Some(DirectionalLight {
                direction: [-0.4, 1.0, 0.3],
                color: Color::hex(0xfff0dd),
                intensity: 1.2,
                shadow: Some(DirectionalShadow {
                    center: [0.0, 1.0, 0.0],
                    radius: 9.0,
                }),
            }),
            ..Default::default()
        };
        Ok(Self {
            cube,
            on: dlaa.is_some(),
            dlaa,
            orbit: true,
            angle: 0.0,
            turn: [0.0; 2],
            frame: 0,
            status,
        })
    }

    fn update(&mut self, ctx: &mut Context, dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
        let input = &ctx.input;
        if input.key_pressed(Key::Space) {
            self.orbit = !self.orbit;
        }
        if input.key_pressed(Key::KeyP) {
            let mode = if self.on { "dlaa" } else { "off" };
            ctx.gfx
                .request_screenshot(format!("22_dlaa-{mode}-{}.png", self.frame));
        }
        if let Some(id) = self.dlaa
            && input.key_pressed(Key::KeyD)
        {
            self.on = !self.on;
            ctx.gfx.set_post_effect_enabled(id, self.on);
        }
        if self.orbit {
            self.angle += 0.12 * dt;
        }
        self.turn = [self.turn[0] + 0.6 * dt, self.turn[0]];
        self.frame = self.frame.wrapping_add(1);

        let jitter = if self.on {
            jitter(self.frame)
        } else {
            [0.0; 2]
        };
        // The camera draws the scene, which `set_scene_scale` may size apart from the window.
        let height = ctx.gfx.scene_size().1 as f32;
        let cam = &mut ctx.gfx.camera3d;
        cam.eye = [9.0 * self.angle.cos(), 2.2, 9.0 * self.angle.sin()];
        cam.target = [0.0, 1.2, 0.0];
        cam.shift = jitter_shift(cam, jitter, height);
        let on = self.on;
        if let Some(effect) = self.dlaa.and_then(|id| ctx.gfx.post_effect_mut::<Dlaa>(id)) {
            effect.jitter = jitter;
            // History from before DLAA was off is stale.
            effect.reset |= !on;
        }
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let mode = match (self.dlaa, self.on) {
            (None, _) => "DLAA unavailable",
            (Some(_), true) => "DLAA on",
            (Some(_), false) => "no anti-aliasing",
        };
        let hud = format!(
            "22_dlaa: {mode} ({}). D toggles DLAA, Space orbit, P screenshot",
            self.status
        );
        let mut p = frame.painter(&mut ctx.gfx);
        p.clear([0.55, 0.65, 0.8, 1.0]);
        let gray = [0.5, 0.52, 0.5, 1.0];
        p.mesh(self.cube, place([0.0, -0.05, 0.0], [40.0, 0.1, 40.0]), gray);
        // A grid of poles, two wires between neighbours in x, and a lattice tower.
        let pole = [0.25, 0.2, 0.18, 1.0];
        let wire = [0.08, 0.08, 0.1, 1.0];
        for i in -4..=4 {
            for k in -4..=4 {
                let (x, z) = (i as f32 * 1.6, k as f32 * 1.6);
                p.mesh(self.cube, place([x, 1.5, z], [0.05, 3.0, 0.05]), pole);
                if i < 4 {
                    for y in [2.6, 2.9] {
                        let at = [x + 0.8, y, z];
                        p.mesh(self.cube, place(at, [1.6, 0.012, 0.012]), wire);
                    }
                }
            }
        }
        for level in 0..12 {
            let y = 0.3 * level as f32;
            let [now, then] = self.turn.map(|turn| {
                let spin = transform::rotation_y(0.4 * level as f32 + turn);
                transform::mul(&spin, &place([0.0, y, 0.0], [1.4, 0.03, 0.03]))
            });
            let rung = MeshInstance::new(now, [0.75, 0.2, 0.15, 1.0]).with_previous(then);
            p.mesh_ex(self.cube, rung, MaterialId::DEFAULT);
        }
        p.text([16.0, 16.0], &hud, 20.0, [0.05, 0.05, 0.08, 1.0]);
    }
}

/// A unit cube centred at the origin: 24 vertices with per-face normals.
fn unit_cube() -> (Vec<MeshVertex>, Vec<u16>) {
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for axis in 0..3 {
        for sign in [1.0f32, -1.0] {
            let mut normal = [0.0; 3];
            normal[axis] = sign;
            // Two directions spanning the face, ordered so the corners loop around it.
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let base = vertices.len() as u16;
            for (a, b) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
                let mut pos = [0.0; 3];
                pos[axis] = 0.5 * sign;
                pos[u] = a;
                pos[v] = b * sign;
                vertices.push(MeshVertex::new(pos, normal));
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    (vertices, indices)
}

/// Model matrix: scale, then translate.
fn place(pos: [f32; 3], scale: [f32; 3]) -> Mat4 {
    transform::mul(&transform::translation(pos), &transform::scale(scale))
}

fn main() -> Result<()> {
    env_logger::init();
    run::<Demo>(AppConfig {
        title: "22_dlaa".into(),
        width: 1280,
        height: 720,
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        // DLAA replaces MSAA: one sample, jittered from frame to frame.
        msaa_samples: 1,
        hdr: true,
        backends: wgpu::Backends::VULKAN,
        instance_factory: Some(Arc::new(|desc| {
            let mut support = FeatureSupport::default();
            match dlss_wgpu::create_instance(PROJECT_ID, &desc, &mut support) {
                Ok(instance) => {
                    if !support.super_resolution_supported {
                        DLSS_SUPPORTED.store(false, Ordering::Relaxed);
                    }
                    instance
                }
                Err(e) => {
                    log::warn!("no DLSS instance ({e}); running without DLAA");
                    DLSS_SUPPORTED.store(false, Ordering::Relaxed);
                    wgpu::Instance::new(desc)
                }
            }
        })),
        device_factory: Some(Arc::new(|adapter, desc| {
            let mut support = FeatureSupport::default();
            let limits = Some(desc.required_limits.clone());
            let device =
                dlss_wgpu::request_device(PROJECT_ID, adapter, desc, &mut support, limits)?;
            if !support.super_resolution_supported {
                DLSS_SUPPORTED.store(false, Ordering::Relaxed);
            }
            Ok(device)
        })),
        ..Default::default()
    })
}
