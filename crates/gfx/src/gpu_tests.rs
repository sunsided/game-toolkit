//! Tests that render on a real GPU adapter, without a window. They skip (pass with a note)
//! when the machine has no adapter, e.g. a CI runner without a software rasterizer.
//!
//! Set `GPU_TESTS_REQUIRED` (to any value, even `0`; e.g. `1`) to make a missing adapter or
//! device a test failure instead. CI sets it and installs lavapipe (Mesa's software Vulkan
//! driver), so these tests cannot pass there without running. The instance honours wgpu's
//! `WGPU_BACKEND` (CI pins `vulkan`), so
//! `WGPU_BACKEND=vulkan VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json` reproduces the CI
//! adapter locally. All tests share one device (see [`device`]).
//!
//! WebGL2 goes through wgpu's GL backend, which differs in ways Vulkan hides (cube maps wrap as
//! their sampler says, a cube is a square texture of six layers). Mesa's GL runs the tests on
//! it: `WGPU_BACKEND=gl __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json`
//! (the vendor file keeps a proprietary driver's EGL from claiming the context).

use wgpu::util::DeviceExt;

use crate::camera::{Camera2D, CameraUniform};
use crate::color::Color;
use crate::graphics::Gpu;
use crate::sprite::{BlendMode, SpriteBatcher, SpriteInstance};
use crate::target::Targets;
use crate::texture::TextureRegistry;
use crate::timing::PassTimer;

/// The canvas format on every platform the toolkit renders to (an sRGB colour target).
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Environment variable that turns a missing adapter or device into a panic instead of a skip.
const REQUIRED_ENV: &str = "GPU_TESTS_REQUIRED";

/// The device and queue every test shares, or `None` (test skips) when the machine has no
/// usable adapter. One device for all tests: lavapipe crashed (SIGSEGV) in CI when the test
/// threads created and dropped a device each in parallel (#149). A test that needs a device of
/// its own goes into a test binary under `tests/`, which runs alone. `Device` and `Queue` are
/// handles, so the clones are cheap.
///
/// # Panics
///
/// When no adapter or device is available and [`REQUIRED_ENV`] is set. The cell then stays
/// empty, so every test that asks fails with the same message.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    gpu().map(|gpu| (gpu.device, gpu.queue))
}

/// Whether the shared device of [`device`] is on the GL backend (WebGL2's).
fn on_gl() -> bool {
    gpu().is_some_and(|gpu| gpu.adapter.get_info().backend == wgpu::Backend::Gl)
}

/// The shared device of [`device`] with its adapter, as a [`Graphics`](crate::Graphics) takes
/// them.
///
/// # Panics
///
/// As [`device`].
fn gpu() -> Option<Gpu> {
    type Shared = Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)>;
    static SHARED: std::sync::OnceLock<Shared> = std::sync::OnceLock::new();
    let (adapter, device, queue) = SHARED.get_or_init(create_device).clone()?;
    Some(Gpu {
        adapter,
        device,
        queue,
        unmet_requirements: None,
    })
}

/// A new headless device and queue on the adapter wgpu picks (honouring `WGPU_BACKEND`), or
/// `None` when there is none.
///
/// # Panics
///
/// When no adapter or device is available and [`REQUIRED_ENV`] is set.
fn create_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }));
    let adapter = match adapter {
        Ok(adapter) => adapter,
        Err(e) => return skip(&format!("no GPU adapter ({e})")),
    };

    let device = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("test.device"),
        // For the tests of the pass timer and of indirect draws, where the adapter has them.
        required_features: adapter.features()
            & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::INDIRECT_FIRST_INSTANCE),
        required_limits: test_limits().using_resolution(adapter.limits()),
        ..Default::default()
    }));
    match device {
        Ok((device, queue)) => Some((adapter, device, queue)),
        Err(e) => skip(&format!("no GPU device ({e})")),
    }
}

/// The limits the test device asks for: vello (feature `vector`) needs the WebGPU defaults,
/// like [`Graphics`](crate::Graphics) asks for with that feature; else the downlevel ones.
fn test_limits() -> wgpu::Limits {
    if cfg!(feature = "vector") {
        wgpu::Limits::default()
    } else {
        wgpu::Limits::downlevel_defaults()
    }
}

/// Skip the calling test with `reason`, or panic when [`REQUIRED_ENV`] is set.
fn skip<T>(reason: &str) -> Option<T> {
    assert!(
        std::env::var_os(REQUIRED_ENV).is_none(),
        "{reason}, but {REQUIRED_ENV} is set (any value counts, even 0; unset it to skip): \
         install a GPU or software Vulkan driver (lavapipe)"
    );
    eprintln!("{reason}; skipping");
    None
}

fn target(device: &wgpu::Device, size: [u32; 2]) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test.target"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    (tex, view)
}

/// Copy `tex` (`size`, 4 bytes per pixel) back to the CPU, tightly packed.
fn read_back(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    tex: &wgpu::Texture,
    size: [u32; 2],
) -> Vec<u8> {
    let row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.readback"),
        size: u64::from(row * size[1]),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size[1]),
            },
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buf.slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let data = buf.slice(..).get_mapped_range().expect("mapped range");
    data.chunks(row as usize)
        .flat_map(|r| &r[..(size[0] * 4) as usize])
        .copied()
        .collect()
}

/// A full-screen pass running `fs_main` from `source` (after `index.wgsl`) into `view`,
/// with `bind` optionally bound at group 0.
fn full_screen(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    source: &str,
    bind: Option<(&wgpu::BindGroupLayout, &wgpu::BindGroup)>,
) {
    const VS: &str = "
        @vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
            let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
            return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
        }";
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("test.shader"),
        source: wgpu::ShaderSource::Wgsl(
            format!("{}\n{VS}\n{source}", include_str!("index.wgsl")).into(),
        ),
    });
    let layouts: Vec<Option<&wgpu::BindGroupLayout>> = bind.iter().map(|(l, _)| Some(*l)).collect();
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &layouts,
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("test.pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("test.pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(&pipeline);
    if let Some((_, bg)) = bind {
        pass.set_bind_group(0, bg, &[]);
    }
    pass.draw(0..3, 0..1);
}

#[test]
fn index_out_stores_every_index_exactly_and_index_in_reads_it_back() {
    let Some((device, queue)) = device() else {
        return;
    };
    let size = [256, 1];
    let (written, written_view) = target(&device, size);
    let (copied, copied_view) = target(&device, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    full_screen(
        &device,
        &mut encoder,
        &written_view,
        "@fragment fn fs_main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
            return index_out(u32(p.x));
        }",
        None,
    );
    // Read the indices back with `index_in` and write them again: a lossless round trip.
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&written_view),
        }],
    });
    full_screen(
        &device,
        &mut encoder,
        &copied_view,
        "@group(0) @binding(0) var src: texture_2d<f32>;
        @fragment fn fs_main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
            return index_out(index_in(textureLoad(src, vec2<i32>(p.xy), 0)));
        }",
        Some((&bgl, &bg)),
    );
    let pixels = read_back(&device, &queue, encoder, &written, size);
    let red: Vec<u8> = pixels.chunks(4).map(|p| p[0]).collect();
    assert_eq!(red, (0..=255).collect::<Vec<u8>>());

    let encoder = device.create_command_encoder(&Default::default());
    let pixels = read_back(&device, &queue, encoder, &copied, size);
    let red: Vec<u8> = pixels.chunks(4).map(|p| p[0]).collect();
    assert_eq!(red, (0..=255).collect::<Vec<u8>>());
}

#[test]
fn bitmap_text_tinted_with_an_index_writes_exactly_that_index() {
    let Some((device, queue)) = device() else {
        return;
    };
    let (sheet_size, sheet) = crate::bitmap_font::builtin_sheet();
    let size = sheet_size;
    let camera = Camera2D::new(size[0] as f32, size[1] as f32);
    let camera_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&CameraUniform {
            view_proj: camera.view_proj(),
        }),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let camera_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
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
        label: None,
        layout: &camera_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: camera_buf.as_entire_binding(),
        }],
    });
    let mut textures = TextureRegistry::new(&device, &queue);
    let font = textures.create_from_rgba(&device, &queue, size[0], size[1], &sheet, None);
    let mut sprites = SpriteBatcher::new(&device, FORMAT, &camera_bgl, &textures.layout, 1, None);

    const BACKGROUND: u8 = 9;
    for index in [1u8, 77, 128, 200, 255] {
        let (tex, view) = target(&device, size);
        let mut encoder = device.create_command_encoder(&Default::default());
        let targets = Targets {
            color: &view,
            resolve: None,
            depth: None,
        };
        // Clear to the background index the way the painter does (`Color::index` → linear).
        let bg = Color::index(BACKGROUND);
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Clear(
                wgpu::Color {
                    r: crate::graphics::srgb_to_linear(bg.r),
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
            )))],
            ..Default::default()
        }));
        // The whole glyph sheet as one sprite, tinted like `Painter::bitmap_text` tints.
        sprites.draw(
            font,
            0,
            BlendMode::Alpha,
            SpriteInstance::at([0.0, 0.0], [size[0] as f32, size[1] as f32])
                .with_color(Color::index(index)),
        );
        sprites.upload(&device, &queue);
        let mut pass = targets.begin_load_pass(&mut encoder, "test.sprites", &PassTimer::default());
        sprites.draw_layer(0, &mut pass, &camera_bg, &textures);
        drop(pass);
        sprites.clear();

        let pixels = read_back(&device, &queue, encoder, &tex, size);
        for (texel, out) in sheet.chunks(4).zip(pixels.chunks(4)) {
            let want = if texel[3] == 255 { index } else { BACKGROUND };
            assert_eq!(out[0], want, "index {index}");
        }
    }
}

/// A `w x h` texture in the canvas format filled with `rgba` bytes.
fn texture_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    rgba: &[u8],
) -> wgpu::TextureView {
    use wgpu::util::DeviceExt as _;
    device
        .create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        )
        .create_view(&Default::default())
}

#[cfg(feature = "crt")]
#[test]
fn crt_index_mask_blooms_only_emissive_indices() {
    use crate::canvas::CanvasRect;
    use crate::crt::{BloomSource, CrtEffect, CrtMask, CrtSettings};
    use crate::post::{PostEffect, PostPass, PostStage};

    let Some((device, queue)) = device() else {
        return;
    };
    const LAVA: u8 = 2;
    const SNOW: u8 = 3;
    let size = [16u32, 16];
    let (lava_px, snow_px) = ([4u32, 8], [12u32, 8]);
    let at = |p: [u32; 2]| ((p[1] * size[0] + p[0]) * 4) as usize;
    // The resolved colours: black, with one white lava and one white snow pixel.
    let mut colors = vec![0u8; (size[0] * size[1] * 4) as usize];
    let mut indices = colors.clone();
    for px in colors.chunks_mut(4).chain(indices.chunks_mut(4)) {
        px[3] = 255;
    }
    for (p, index) in [(lava_px, LAVA), (snow_px, SNOW)] {
        colors[at(p)..at(p) + 3].copy_from_slice(&[255, 255, 255]);
        indices[at(p)] = index; // stored byte = index, as `index_out` writes it
    }
    let input = texture_with(&device, &queue, size, &colors);
    let index_view = texture_with(&device, &queue, size, &indices);
    let (out, out_view) = target(&device, size);

    let mut crt = CrtEffect::with_device(
        &device,
        FORMAT,
        CrtSettings {
            scanlines: 0.0,
            mask: CrtMask::None,
            mask_strength: 0.0,
            bloom: 1.0,
            bloom_source: BloomSource::indices([LAVA]),
            persistence: 0.0,
            curvature: 0.0,
            vignette: 0.0,
            brightness: 1.0,
            ..CrtSettings::arcade()
        },
    );
    let textures = TextureRegistry::new(&device, &queue);
    let mut encoder = device.create_command_encoder(&Default::default());
    let rect = CanvasRect {
        origin: [0.0, 0.0],
        size: [size[0] as f32, size[1] as f32],
    };
    let mut globals = crate::post::globals(size, size, rect, 0.0, 0);
    globals.size = [size[0] as f32, size[1] as f32];
    crt.apply(&mut PostPass {
        device: &device,
        queue: &queue,
        encoder: &mut encoder,
        input: &input,
        output: &out_view,
        history: None,
        indices: Some(&index_view),
        format: FORMAT,
        stage: PostStage::Window,
        depth: None,
        camera: None,
        motion: None,
        size,
        globals,
        textures: &textures,
        timer: &PassTimer::default(),
    });
    let pixels = read_back(&device, &queue, encoder, &out, size);
    let beside = |p: [u32; 2]| pixels[at([p[0] + 1, p[1]])];
    assert!(beside(lava_px) > 20, "lava glows: {}", beside(lava_px));
    assert_eq!(beside(snow_px), 0, "snow doesn't glow");
}

/// A `ShaderEffect` with a source texture reads it as `source_tex`, sees `post.source == 1u`,
/// and follows `write_rgba` updates to that texture; without one, `source_tex` is the input.
#[test]
fn shader_effect_reads_its_source_texture() {
    use crate::canvas::CanvasRect;
    use crate::post::{PostEffect, PostPass, PostStage, ShaderEffect};

    let Some((device, queue)) = device() else {
        return;
    };
    let size = [4u32, 4];
    // The scene: opaque blue. The game's source: a 2 x 2 texture, first red then green.
    let blue: Vec<u8> = [0u8, 0, 255, 255].repeat((size[0] * size[1]) as usize);
    let input = texture_with(&device, &queue, size, &blue);
    let mut textures = TextureRegistry::new(&device, &queue);
    let red = [255u8, 0, 0, 255].repeat(4);
    let source = textures.create_from_rgba(&device, &queue, 2, 2, &red, Some("source"));
    let mut effect = ShaderEffect::build(
        &device,
        FORMAT,
        "source",
        "@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
            if (post.source == 1u) {
                return textureSample(source_tex, nearest_sampler, in.uv);
            }
            return textureSample(input_tex, nearest_sampler, in.uv);
        }",
        None,
    )
    .with_source(source);

    let run = |effect: &mut ShaderEffect, textures: &TextureRegistry| {
        let (out, out_view) = target(&device, size);
        let mut encoder = device.create_command_encoder(&Default::default());
        let rect = CanvasRect {
            origin: [0.0, 0.0],
            size: [size[0] as f32, size[1] as f32],
        };
        let mut globals = crate::post::globals(size, size, rect, 0.0, 0);
        globals.size = [size[0] as f32, size[1] as f32];
        effect.apply(&mut PostPass {
            device: &device,
            queue: &queue,
            encoder: &mut encoder,
            input: &input,
            output: &out_view,
            history: None,
            indices: None,
            format: FORMAT,
            stage: PostStage::Canvas,
            depth: None,
            camera: None,
            motion: None,
            size,
            globals,
            textures,
            timer: &PassTimer::default(),
        });
        let pixels = read_back(&device, &queue, encoder, &out, size);
        [pixels[0], pixels[1], pixels[2]]
    };

    assert_eq!(run(&mut effect, &textures), [255, 0, 0]);
    // Updated in place, the way a game uploads a new frame each frame.
    let green = [0u8, 255, 0, 255].repeat(4);
    assert!(textures.write_rgba((&device, &queue), source, &green));
    assert_eq!(run(&mut effect, &textures), [0, 255, 0]);
    effect.set_source(None);
    assert_eq!(run(&mut effect, &textures), [0, 0, 255]);
}

/// An effect built for the frame's format also runs in a stage with another one, as the
/// scene stage of an HDR frame has: it used to fail wgpu's validation there.
#[test]
fn shader_effect_follows_the_format_of_its_stage() {
    use crate::canvas::CanvasRect;
    use crate::post::{PostEffect, PostPass, PostStage, ShaderEffect};

    let Some((device, queue)) = device() else {
        return;
    };
    let size = [2u32, 2];
    let red: Vec<u8> = [255u8, 0, 0, 255].repeat(4);
    let input = texture_with(&device, &queue, size, &red);
    let textures = TextureRegistry::new(&device, &queue);
    let wgsl = "@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
        return textureSample(input_tex, nearest_sampler, in.uv);
    }";
    let mut effect = ShaderEffect::build(&device, crate::HDR_FORMAT, "copy", wgsl, None);

    let (out, out_view) = target(&device, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    let rect = CanvasRect {
        origin: [0.0, 0.0],
        size: [2.0, 2.0],
    };
    effect.apply(&mut PostPass {
        device: &device,
        queue: &queue,
        encoder: &mut encoder,
        input: &input,
        output: &out_view,
        history: None,
        indices: None,
        format: FORMAT,
        stage: PostStage::Scene,
        depth: None,
        camera: None,
        motion: None,
        size,
        globals: crate::post::globals(size, size, rect, 0.0, 0),
        textures: &textures,
        timer: &PassTimer::default(),
    });
    let pixels = read_back(&device, &queue, encoder, &out, size);
    assert_eq!(pixels[..3], [255, 0, 0]);
}

/// A `CrtEffect` with a [`CrtSource`] shows that texture inside its rectangle, with the beam
/// model's gaps between its lines (not the canvas rows), and passes the input through outside
/// it; monochrome shows only the phosphor colour and rounded corners cut the rectangle's
/// corners.
#[cfg(feature = "crt")]
#[test]
fn crt_source_is_filtered_into_its_rectangle() {
    use crate::canvas::CanvasRect;
    use crate::crt::{CrtBeam, CrtEffect, CrtMask, CrtSettings, CrtSource};
    use crate::post::{PostEffect, PostPass, PostStage};

    let Some((device, queue)) = device() else {
        return;
    };
    let size = [32u32, 32];
    let blue: Vec<u8> = [0u8, 0, 255, 255].repeat((size[0] * size[1]) as usize);
    let input = texture_with(&device, &queue, size, &blue);
    let mut textures = TextureRegistry::new(&device, &queue);
    let white = [255u8; 4].repeat(16);
    let screen = textures.create_from_rgba(&device, &queue, 4, 4, &white, Some("screen"));
    let mut first_line = [0u8; 64];
    first_line[..16].copy_from_slice(&[100, 100, 100, 255].repeat(4));
    let first = textures.create_from_rgba(&device, &queue, 4, 4, &first_line, Some("first"));
    // 4 x 4 source pixels into 16 x 16 output pixels at (8, 8): 4 pixels per line.
    let source = CrtSource {
        texture: screen,
        rect: [8.0, 8.0, 16.0, 16.0],
        region: [0.0, 0.0, 4.0, 4.0],
    };
    let settings = CrtSettings {
        scanlines: 1.0,
        mask: CrtMask::None,
        bloom: 0.0,
        persistence: 0.0,
        curvature: 0.0,
        vignette: 0.0,
        brightness: 1.0,
        beam: Some(CrtBeam {
            min: 0.2,
            max: 0.2,
            blur: 0.3,
        }),
        ..CrtSettings::arcade()
    };
    let run_with = |settings: CrtSettings, source: CrtSource| {
        let mut crt = CrtEffect::with_device(&device, FORMAT, settings).with_source(source);
        let (out, out_view) = target(&device, size);
        let mut encoder = device.create_command_encoder(&Default::default());
        let rect = CanvasRect {
            origin: [0.0, 0.0],
            size: [size[0] as f32, size[1] as f32],
        };
        let mut globals = crate::post::globals(size, size, rect, 0.0, 0);
        globals.size = [size[0] as f32, size[1] as f32];
        crt.apply(&mut PostPass {
            device: &device,
            queue: &queue,
            encoder: &mut encoder,
            input: &input,
            output: &out_view,
            history: None,
            indices: None,
            format: FORMAT,
            stage: PostStage::Window,
            depth: None,
            camera: None,
            motion: None,
            size,
            globals,
            textures: &textures,
            timer: &PassTimer::default(),
        });
        let pixels = read_back(&device, &queue, encoder, &out, size);
        move |x: u32, y: u32| {
            let i = ((y * size[0] + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2]]
        }
    };

    let run = |settings: CrtSettings| run_with(settings, source);

    let px = run(settings);
    assert_eq!(px(2, 2), [0, 0, 255], "outside the rectangle: the input");
    // Source line 1 is centred on output row 8 + 6 = 14; row 12 is near the gap above it.
    let (line, gap) = (px(16, 14)[0], px(16, 12)[0]);
    assert!(line > 240 && gap < 200, "line {line}, gap {gap}");
    assert_eq!(px(16, 14)[1], line, "white stays white");

    let px = run(CrtSettings {
        monochrome: Some(Color::rgb(0.0, 1.0, 0.0)),
        corner_radius: 0.3,
        ..settings
    });
    let [r, g, b] = px(16, 14);
    assert!(r == 0 && b == 0 && g > 200, "green phosphor: {r} {g} {b}");
    assert_eq!(px(8, 8), [0, 0, 0], "the corner is cut off");

    // Only the first line lit, with a wide beam: its stripe is the same above its centre
    // (output row 10) as below it, nothing is added for the row that doesn't exist above.
    let px = run_with(
        CrtSettings {
            beam: Some(CrtBeam {
                min: 0.5,
                max: 0.5,
                blur: 0.3,
            }),
            ..settings
        },
        CrtSource {
            texture: first,
            ..source
        },
    );
    let (above, below) = (px(16, 8)[0], px(16, 11)[0]);
    assert!(above.abs_diff(below) <= 2, "above {above}, below {below}");
}

/// A uniform bind group layout with one buffer at binding 0, for `stages`.
fn uniform_layout(device: &wgpu::Device, stages: wgpu::ShaderStages) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: stages,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    })
}

/// A bind group over a new uniform buffer holding `value`.
fn uniform_bind<T: bytemuck::Pod>(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    value: &T,
) -> wgpu::BindGroup {
    let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(value),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: buf.as_entire_binding(),
        }],
    })
}

/// Draw one full-screen quad mesh (vertex tint `tint`, facing `normal`, indices offset past
/// `u16::MAX`) with the built-in mesh shader under `lights`, and return the centre pixel.
/// Where [`draw_mesh_quad`]'s fog is seen from: ten units in front of the quad.
const EYE: [f32; 3] = [0.0, 0.0, 10.5];

fn draw_mesh_quad(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    lights: &crate::Lights,
    eye: [f32; 3],
    normal: [f32; 3],
    tint: [f32; 4],
) -> [u8; 4] {
    let quad = Quad {
        params: [0.0; 4],
        x: [-1.0, 1.0],
        z: 0.5,
        normal,
        tint,
        material: None,
    };
    let pixels = draw_quads(device, queue, lights, eye, &[quad]);
    let i = (4 * 8 + 4) * 4;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

/// A mesh quad for [`draw_quads`]: spanning `x` and all of y, moved to depth `z` by its
/// instance, drawn with its own material (WGSL and blend) or the built-in one.
#[derive(Copy, Clone)]
struct Quad {
    x: [f32; 2],
    z: f32,
    normal: [f32; 3],
    tint: [f32; 4],
    material: Option<(&'static str, crate::MaterialBlend)>,
    /// The instance's free params, e.g. an atlas sub-rect for `MaterialDesc::atlas`.
    params: [f32; 4],
}

/// Draw `quads` (each its own mesh, indexed past `u16::MAX`, in order and without a depth
/// test) with the built-in mesh shader under `lights`, shadows included, into an 8 x 8
/// target with an identity camera, and return its pixels.
fn draw_quads(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    lights: &crate::Lights,
    eye: [f32; 3],
    quads: &[Quad],
) -> Vec<u8> {
    draw_quads_with(device, queue, (lights, &[]), eye, quads, None)
}

/// [`draw_quads`] with `lights` and outer shadow areas, or with `depth: Some(reversed_z)` through a `Depth32Float` buffer set up
/// the way `Graphics` does for that mode (clear value, depth test) and seen by the default
/// [`crate::Camera3D`] (at z 5, looking down -z) projecting to match.
fn draw_quads_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    (lights, outer): (&crate::Lights, &[crate::DirectionalShadow]),
    eye: [f32; 3],
    quads: &[Quad],
    depth: Option<bool>,
) -> Vec<u8> {
    draw_quads_and_cast(device, queue, (lights, outer), eye, quads, depth, None)
}

/// What [`draw_quads_and_cast`] draws with [`crate::Frame::cast_shadows`].
#[derive(Copy, Clone)]
enum Cast {
    /// A strip over this range along x (z 0.2) that only casts a shadow.
    Strip([f32; 2]),
    /// Nothing, into maps an earlier frame left all in shadow.
    Skip,
}

/// [`draw_quads_with`], with shadows cast as `cast` says.
fn draw_quads_and_cast(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    (lights, outer): (&crate::Lights, &[crate::DirectionalShadow]),
    eye: [f32; 3],
    quads: &[Quad],
    depth: Option<bool>,
    cast: Option<Cast>,
) -> Vec<u8> {
    use crate::Camera as _;
    use crate::clusters::Clusters;
    use crate::lights::{SceneUniform, ShadowViews};
    use crate::material::{MeshBatcher, MeshBinds, PipelineSetup, Registries, ShadowBinds};
    use crate::mesh::{MeshInstance, MeshRegistry, MeshVertex};
    use crate::shadow::{ShadowMaps, ShadowState};

    let size = [8, 8];
    let camera = crate::Camera3D::new(1.0);
    let view_proj = match depth {
        None => crate::transform::identity(),
        Some(false) => camera.view_proj(),
        Some(true) => camera.view_proj_reversed_z(),
    };
    let camera_bgl = uniform_layout(device, wgpu::ShaderStages::VERTEX);
    let camera_bg = uniform_bind(device, &camera_bgl, &CameraUniform { view_proj });
    let mut entries = vec![wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }];
    entries.extend(ShadowMaps::layout_entries());
    entries.extend(Clusters::layout_entries());
    entries.extend(crate::ibl::Ibl::layout_entries());
    entries.push(crate::probes::Probes::layout_entry());
    entries.push(crate::occlusion::Ao::layout_entry());
    let scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &entries,
    });
    let mut views = ShadowViews::new(lights, outer);
    let mut shadows = ShadowMaps::new(device);
    shadows.prepare(device, queue, &camera_bgl, &mut views);
    let mut clusters = Clusters::new(device);
    clusters.prepare(device, queue, &lights.points, &camera);
    // `eye` only feeds the fog.
    let scene_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&SceneUniform::with_shadows(
            lights,
            (&views, &clusters.view),
            eye,
            0.0,
        )),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let ibl = crate::ibl::Ibl::new(device);
    let probes = crate::probes::Probes::new(device, &scene_bgl);
    let occlusion = crate::occlusion::Ao::new(device, false);
    let scene_bg = shadows.bind_group(
        device,
        &scene_bgl,
        &scene_buf,
        (&clusters, &ibl, &probes, &occlusion),
    );
    let scene_uniform_bgl = uniform_layout(device, wgpu::ShaderStages::VERTEX_FRAGMENT);
    let scene_uniform_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &scene_uniform_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: scene_buf.as_entire_binding(),
        }],
    });

    // Left half blue, right half green, for textured materials.
    let mut textures = TextureRegistry::new(device, queue);
    let halves = [0, 0, 255, 255, 0, 255, 0, 255];
    let texture = textures.create_from_rgba(device, queue, 2, 1, &halves, None);

    let setup = PipelineSetup {
        formats: &[FORMAT],
        camera_bgl: &camera_bgl,
        scene_bgl: &scene_bgl,
        scene_uniform_bgl: &scene_uniform_bgl,
        texture_bgl: &textures.layout,
        maps_bgl: &textures.maps_layout,
        sample_count: 1,
        depth_format: depth.map(|_| DEPTH_FORMAT),
        reversed_z: depth == Some(true),
    };
    let mut registry = MeshRegistry::new();
    let mut batcher = MeshBatcher::new(device, &setup);
    for q in quads {
        // Unused vertices first, so the quad's indices need more than 16 bits.
        let mut vertices = vec![MeshVertex::new([0.0; 3], q.normal); 70_000];
        let base = vertices.len() as u32;
        for (x, y) in [(q.x[0], -1.0), (q.x[1], -1.0), (q.x[1], 1.0), (q.x[0], 1.0)] {
            vertices.push(
                MeshVertex::new([x, y, 0.0], q.normal)
                    .with_color(q.tint)
                    .with_uv([(x + 1.0) * 0.5, 0.5]),
            );
        }
        let indices: Vec<u32> = [0, 1, 2, 0, 2, 3].iter().map(|i| base + i).collect();
        let mesh = registry.create(device, &vertices, &indices);
        let material = q
            .material
            .map_or(crate::MaterialId::DEFAULT, |(wgsl, blend)| {
                let mut desc = crate::MaterialDesc::new("test", wgsl).with_blend(blend);
                desc.textured = wgsl.contains("mesh_texture");
                if wgsl.contains("// cull: back") {
                    desc.cull_mode = Some(wgpu::Face::Back);
                } else if wgsl.contains("// cull: front") {
                    desc.cull_mode = Some(wgpu::Face::Front);
                }
                batcher.add_material(device, &setup, &desc)
            });
        let model = crate::transform::translation([0.0, 0.0, q.z]);
        batcher.push(
            material,
            mesh,
            Some(texture),
            &MeshInstance::new(model, [1.0; 4]).with_params(q.params),
        );
    }
    let (tex, view) = target(device, size);
    let (_, depth_view) = crate::graphics::make_attachments(
        device,
        size,
        FORMAT,
        1,
        depth.map(|_| DEPTH_FORMAT),
        false,
    );
    let targets = Targets {
        color: &view,
        resolve: None,
        depth: depth_view.as_ref(),
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let clear_depth = crate::target::depth_clear(depth == Some(true));
        let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(
                targets.color_attachment(wgpu::LoadOp::Clear(wgpu::Color::BLACK)),
            )],
            depth_stencil_attachment: targets.depth_attachment(wgpu::LoadOp::Clear(clear_depth)),
            ..Default::default()
        });
    }
    let registries = Registries {
        meshes: &registry,
        textures: &textures,
    };
    let mut state = ShadowState::Stale;
    if let Some(cast) = cast {
        let pipeline = match cast {
            Cast::Strip(x) => Some(strip_pipeline(device, [&camera_bgl, &scene_uniform_bgl], x)),
            Cast::Skip => {
                for pass in shadows.passes() {
                    let all = wgpu::LoadOp::Clear(0.0);
                    drop(crate::shadow::begin_pass(
                        &mut encoder,
                        "old",
                        pass,
                        all,
                        &PassTimer::default(),
                    ));
                }
                None
            }
        };
        let maps = (shadows.passes(), &scene_uniform_bg);
        state = crate::shadow::cast(
            (device, queue, &PassTimer::default()),
            &mut encoder,
            maps,
            state,
            |cast| {
                if let Some(pipeline) = &pipeline {
                    let mut pass = cast.begin_render_pass("strip");
                    pass.set_pipeline(pipeline);
                    pass.draw(0..4, 0..1);
                }
            },
        );
        assert_eq!(state, ShadowState::Cast);
    }
    let shadow_binds = ShadowBinds {
        passes: shadows.passes(),
        areas: shadows.areas(),
        scene: &scene_uniform_bg,
        state,
        eye,
        view_proj,
        timer: &PassTimer::default(),
    };
    batcher.draw_shadows(device, queue, registries, &mut encoder, shadow_binds);
    batcher.draw(
        device,
        queue,
        registries,
        &mut encoder,
        &targets,
        MeshBinds {
            format: FORMAT,
            camera: &camera_bg,
            scene: &scene_bg,
            eye,
            view_proj,
            timer: &PassTimer::default(),
        },
    );
    read_back(device, queue, encoder, &tex, size)
}

fn assert_pixel(got: [u8; 4], want: [u8; 4]) {
    for (g, w) in got.iter().zip(want) {
        assert!(g.abs_diff(w) <= 2, "pixel {got:?}, want {want:?}");
    }
}

/// A mesh indexed past `u16::MAX` draws through `u32` indices, its vertex colour tints the
/// instance colour, and the default lights shade it like the old fixed light.
#[test]
fn u32_indexed_mesh_draws_with_its_vertex_tint() {
    let Some((device, queue)) = device() else {
        return;
    };
    // Facing the default light: 0.25 ambient + 0.75 diffuse = unshaded.
    let lit = draw_mesh_quad(
        &device,
        &queue,
        &crate::Lights::default(),
        EYE,
        [0.4, 0.8, 0.6],
        [1.0, 0.5, 1.0, 1.0],
    );
    assert_pixel(lit, [255, 128, 255, 255]);
    // Facing away: only the ambient quarter, in linear light (sRGB 0.25 -> 137).
    let unlit = draw_mesh_quad(
        &device,
        &queue,
        &crate::Lights::default(),
        EYE,
        [-0.4, -0.8, -0.6],
        [1.0; 4],
    );
    assert_pixel(unlit, [137, 137, 137, 255]);
}

/// `MaterialDesc::atlas` samples the instance's atlas sub-rect: a quad whose `with_uv_rect`
/// covers the right half of the blue|green texture reads green, so the per-instance UV remap
/// (and the material's WGSL, shadow stage and pipeline) hold.
#[test]
fn atlas_material_samples_the_instance_uv_rect() {
    let Some((device, queue)) = device() else {
        return;
    };
    let quad = Quad {
        x: [-1.0, 1.0],
        z: 0.5,
        normal: [0.0, 0.0, 1.0],
        tint: [1.0; 4],
        material: Some((
            include_str!("mesh_atlas.wgsl"),
            crate::MaterialBlend::AlphaToCoverage,
        )),
        // The right half of the 2 x 1 blue|green texture `draw_quads_and_cast` binds.
        params: [0.5, 0.0, 1.0, 1.0],
    };
    let pixels = draw_quads(&device, &queue, &crate::Lights::default(), EYE, &[quad]);
    let i = (4 * 8 + 4) * 4;
    assert_pixel(
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]],
        [0, 255, 0, 255],
    );
}

/// `MaterialDesc::atlas` without a sub-rect draws the whole texture, and cuts it at half alpha:
/// hard without MSAA, with partly covered pixels along the edge with it.
#[test]
fn atlas_material_draws_the_whole_texture_and_smooths_its_edge() {
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]| {
        crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]).with_uv([x * 0.5 + 0.5, 0.5])
    });
    for msaa_samples in [1, 4] {
        let Some(gpu) = gpu() else {
            return;
        };
        let config = crate::GraphicsConfig {
            msaa_samples,
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &config);
        gfx.clear_color = [0.0, 0.0, 0.0, 1.0];
        let quad = gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]);
        let material = gfx.create_material(&crate::MaterialDesc::atlas());
        // White, solid on the left and clear on the right, with a ramp in between.
        let half = [255, 255, 255, 255, 255, 255, 255, 0];
        let half = gfx.create_texture_rgba(2, 1, &half, None);
        gfx.set_texture_filter(half, crate::TextureFilter::Linear);

        // Turned a little, so that the edge crosses pixels at all offsets.
        let (sin, cos) = 0.1_f32.sin_cos();
        let mut model = crate::transform::scale([1.5, 1.5, 1.0]);
        model[0] = [1.5 * cos, 1.5 * sin, 0.0, 0.0];
        model[1] = [-1.5 * sin, 1.5 * cos, 0.0, 0.0];
        let mut frame = gfx.begin_frame().expect("a headless frame");
        frame.painter(&mut gfx).mesh_textured(
            quad,
            crate::MeshInstance::new(model, [1.0; 4]),
            material,
            half,
        );
        gfx.present(frame);

        let row = 32;
        let left = (0..32).any(|x| presented(&gfx, [x, row])[0] > 250);
        let right = (36..64).all(|x| presented(&gfx, [x, row])[0] < 5);
        assert!(
            left && right,
            "{msaa_samples} samples: solid left, clear right"
        );
        let pixels = gfx.read_output().expect("a headless Graphics");
        let (pixels, _) = pixels.as_chunks::<4>();
        let partial = pixels.iter().filter(|p| (30..225).contains(&p[0])).count();
        assert_eq!(
            partial > 0,
            msaa_samples > 1,
            "{partial} partly covered pixels"
        );
    }
}

/// Dense fog turns the surface into the fog colour; a point light in front lights it.
#[test]
fn fog_and_point_lights_reach_the_mesh() {
    use crate::{Color, Fog, Lights, PointLight};

    let Some((device, queue)) = device() else {
        return;
    };
    let dark = Lights {
        ambient_intensity: 0.0,
        directional: None,
        ..Lights::default()
    };
    let foggy = Lights {
        fog: Some(Fog {
            color: Color::rgb(0.0, 1.0, 0.0),
            density: 10.0,
            height: None,
        }),
        ..dark.clone()
    };
    assert_pixel(
        draw_mesh_quad(&device, &queue, &foggy, EYE, [0.0, 0.0, 1.0], [1.0; 4]),
        [0, 255, 0, 255],
    );
    assert_pixel(
        draw_mesh_quad(&device, &queue, &dark, EYE, [0.0, 0.0, 1.0], [1.0; 4]),
        [0, 0, 0, 255],
    );
    // A point light one unit in front of the quad's centre: half its intensity arrives
    // (linear 0.5, sRGB about 188).
    let lamp = Lights {
        points: vec![PointLight {
            position: [0.0, 0.0, 1.5],
            color: Color::WHITE,
            intensity: 1.0,
            range: 100.0,
            shadow: None,
            cone: None,
        }],
        ..dark
    };
    let centre = draw_mesh_quad(&device, &queue, &lamp, EYE, [0.0, 0.0, 1.0], [1.0; 4]);
    assert!(
        (180..=195).contains(&centre[0]),
        "lit by the point light: {centre:?}"
    );
}

/// A camera high above thin ground mist gets a finite, partial fog instead of overflowing.
#[test]
fn height_fog_from_far_above_stays_finite() {
    use crate::{Color, Fog, HeightFog, Lights};

    let Some((device, queue)) = device() else {
        return;
    };
    let lights = Lights {
        ambient_intensity: 0.0,
        directional: None,
        fog: Some(Fog {
            color: Color::rgb(0.0, 1.0, 0.0),
            density: 0.0,
            height: Some(HeightFog {
                base: -1.0,
                falloff: 1.0,
                density: 1.0,
            }),
        }),
        ..Lights::default()
    };
    // From 200 units up, the ray's mist is that of the last stretch near the quad: about
    // exp(-0.875) per unit over one falloff height, so a third of the view is lost
    // (linear 0.34, sRGB about 157).
    let px = draw_mesh_quad(
        &device,
        &queue,
        &lights,
        [0.0, 200.0, 10.5],
        [0.0, 0.0, 1.0],
        [1.0; 4],
    );
    assert!((145..=170).contains(&px[1]), "partial fog: {px:?}");
}

/// `x` as IEEE half-float bits; normal numbers and zero only.
fn f16_bits(x: f32) -> u16 {
    if x == 0.0 {
        return 0;
    }
    let b = x.to_bits();
    let sign = (b >> 16) & 0x8000;
    let exp = (((b >> 23) & 0xff) as i32 - 127 + 15) as u32;
    (sign | (exp << 10) | ((b >> 13) & 0x3ff)) as u16
}

/// Fill the `size` HDR `texture` so that its texel at `(x, y)` is `scene(x, y)` (grey, linear).
fn fill_hdr(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    size: [u32; 2],
    scene: impl Fn(u32, u32) -> f32,
) {
    let mut texels = Vec::new();
    for y in 0..size[1] {
        for x in 0..size[0] {
            let v = f16_bits(scene(x, y));
            texels.extend([v, v, v, f16_bits(1.0)]);
        }
    }
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 8),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
}

/// Tonemap a `size` HDR scene whose texel at `(x, y)` is `scene(x, y)` (grey, linear) with
/// `settings`, into an sRGB target, and return its pixels.
fn hdr_resolve(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    scene: impl Fn(u32, u32) -> f32,
    settings: &crate::Tonemap,
) -> Vec<u8> {
    let hdr = crate::hdr::Hdr::new(device, FORMAT, 1, size);
    fill_hdr(queue, hdr.scene_texture(), size, scene);
    let (tex, view) = target(device, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    let out = Targets {
        color: &view,
        resolve: None,
        depth: None,
    };
    hdr.resolve(
        (device, queue),
        &mut encoder,
        &out,
        settings,
        None,
        &PassTimer::default(),
    );
    read_back(device, queue, encoder, &tex, size)
}

/// Tonemap settings without bloom.
fn no_bloom() -> crate::Tonemap {
    crate::Tonemap {
        bloom_strength: 0.0,
        ..crate::Tonemap::default()
    }
}

/// Passes onto the multisampled scene do not resolve it; the scene is resolved once, and the
/// tonemap then shows what they drew.
#[test]
fn multisampled_scene_is_resolved_once_for_the_tonemap() {
    let Some((device, queue)) = device() else {
        return;
    };
    let size = [8, 8];
    let hdr = crate::hdr::Hdr::new(&device, FORMAT, 4, size);
    fill_hdr(&queue, hdr.scene_texture(), size, |_, _| 0.0);
    let scene = hdr.targets(None);
    assert!(scene.resolve.is_none(), "scene passes do not resolve");
    let (tex, view) = target(&device, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    let grey = wgpu::Color {
        r: 0.5,
        g: 0.5,
        b: 0.5,
        a: 1.0,
    };
    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(scene.color_attachment(wgpu::LoadOp::Clear(grey)))],
        ..Default::default()
    }));
    hdr.resolve_samples(&mut encoder, &PassTimer::default());
    // The tonemap writes into the painter's target, which has the scene's sample count.
    let (msaa, _) = crate::graphics::make_attachments(&device, size, FORMAT, 4, None, false);
    let out = Targets {
        color: msaa.as_ref().expect("4 samples make an MSAA texture"),
        resolve: Some(&view),
        depth: None,
    };
    let (gpu, off) = ((&device, &queue), &PassTimer::default());
    hdr.resolve(gpu, &mut encoder, &out, &no_bloom(), None, off);
    let px = read_back(&device, &queue, encoder, &tex, size);
    assert!(px[0].abs_diff(aces_srgb(0.5)) <= 2, "{:?}", &px[..4]);
}

/// With scene effects, bloom and the tonemap read what the effects made of the scene.
#[test]
fn tonemap_reads_the_scene_effects_output() {
    let Some((device, queue)) = device() else {
        return;
    };
    let size = [8, 8];
    let hdr = crate::hdr::Hdr::new(&device, FORMAT, 1, size);
    fill_hdr(&queue, hdr.scene_texture(), size, |_, _| 0.0);
    let effects = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test.effects"),
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        ..hdr_descriptor(size)
    });
    fill_hdr(&queue, &effects, size, |_, _| 0.5);
    let (tex, view) = target(&device, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    let out = Targets {
        color: &view,
        resolve: None,
        depth: None,
    };
    let source = effects.create_view(&Default::default());
    let gpu = (&device, &queue);
    hdr.resolve(
        gpu,
        &mut encoder,
        &out,
        &no_bloom(),
        Some(&source),
        &PassTimer::default(),
    );
    let px = read_back(&device, &queue, encoder, &tex, size);
    assert!(px[0].abs_diff(aces_srgb(0.5)) <= 2, "{:?}", &px[..4]);
}

/// A `size` texture in the HDR scene's format, without usages.
fn hdr_descriptor(size: [u32; 2]) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::HDR_FORMAT,
        usage: wgpu::TextureUsages::empty(),
        view_formats: &[],
    }
}

/// The sRGB byte of linear `x` after the ACES fit.
fn aces_srgb(x: f32) -> u8 {
    let t = (x * (2.51 * x + 0.03) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0);
    let s = if t <= 0.003_130_8 {
        t * 12.92
    } else {
        1.055 * t.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// The tonemap applies exposure and the ACES curve, and writes linear light the sRGB target
/// encodes.
#[test]
fn tonemap_maps_scene_values_through_aces() {
    let Some((device, queue)) = device() else {
        return;
    };
    for (value, exposure) in [(1.0, 1.0), (4.0, 1.0), (1.0, 0.25), (0.05, 1.0)] {
        let settings = crate::Tonemap {
            exposure,
            bloom_strength: 0.0,
            ..crate::Tonemap::default()
        };
        let px = hdr_resolve(&device, &queue, [8, 8], |_, _| value, &settings);
        let want = aces_srgb(value * exposure);
        assert!(
            px[0].abs_diff(want) <= 2 && px[3] == 255,
            "{value} at exposure {exposure}: {:?}, want {want}",
            &px[..4]
        );
    }
}

/// Auto exposure brings the scene's mean to the key at once on its first frame, whatever the
/// scene's brightness, within its bounds; at speed 0 it then holds that exposure.
#[test]
fn auto_exposure_brings_the_mean_to_the_key_and_holds_at_speed_zero() {
    let Some((device, queue)) = device() else {
        return;
    };
    let size = [8, 8];
    let hdr = crate::hdr::Hdr::new(&device, FORMAT, 1, size);
    let frame = |value: f32, settings: &crate::Tonemap| {
        fill_hdr(&queue, hdr.scene_texture(), size, |_, _| value);
        let (tex, view) = target(&device, size);
        let mut encoder = device.create_command_encoder(&Default::default());
        let out = Targets {
            color: &view,
            resolve: None,
            depth: None,
        };
        let timer = PassTimer::default();
        hdr.resolve(
            (&device, &queue),
            &mut encoder,
            &out,
            settings,
            None,
            &timer,
        );
        read_back(&device, &queue, encoder, &tex, size)[0]
    };
    let held = crate::Tonemap {
        auto_exposure: Some(crate::AutoExposure {
            speed: 0.0,
            ..Default::default()
        }),
        ..no_bloom()
    };
    let grey = aces_srgb(0.18);
    for value in [0.02, 0.18, 2.0] {
        // A frame without it, so the next one meters afresh.
        frame(value, &no_bloom());
        let px = frame(value, &held);
        assert!(px.abs_diff(grey) <= 3, "{value}: {px}, want {grey}");
    }
    frame(0.0, &no_bloom());
    let dim = frame(1e-4, &held);
    let want = aces_srgb(1e-4 * 16.0);
    assert!(
        dim.abs_diff(want) <= 2,
        "lifted at most 16 times: {dim}, want {want}"
    );

    frame(0.0, &no_bloom());
    frame(0.18, &held);
    let px = frame(5.0, &held);
    let want = aces_srgb(5.0);
    assert!(
        px.abs_diff(want) <= 2,
        "speed 0 holds the exposure: {px}, want {want}"
    );
}

/// The sRGB bytes of linear `rgb` after AgX, as `hdr.wgsl` computes it.
fn agx_srgb(rgb: [f32; 3]) -> [u8; 3] {
    let mul = |m: [[f32; 3]; 3], v: [f32; 3]| {
        std::array::from_fn::<f32, 3, _>(|r| (0..3).map(|c| m[c][r] * v[c]).sum())
    };
    let inset = [
        [0.842_479_06, 0.042_328_24, 0.042_375_65],
        [0.078_433_6, 0.878_468_6, 0.078_433_6],
        [0.079_223_745, 0.079_166_13, 0.879_143],
    ];
    let outset = [
        [1.196_879, -0.052_896_85, -0.052_971_64],
        [-0.098_020_88, 1.151_903_1, -0.098_043_45],
        [-0.099_029_74, -0.098_961_18, 1.151_073_7],
    ];
    let (min_ev, max_ev) = (-12.473_93_f32, 4.026_069_f32);
    let curve = |x: f32| {
        let (x2, x4) = (x * x, x * x * x * x);
        15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x
            - 0.00232
    };
    let ev = mul(inset, rgb)
        .map(|v| ((v.max(1e-10).log2().clamp(min_ev, max_ev)) - min_ev) / (max_ev - min_ev));
    mul(outset, ev.map(curve)).map(|d| {
        let t = d.clamp(0.0, 1.0).powf(2.2);
        let s = if t <= 0.003_130_8 {
            t * 12.92
        } else {
            1.055 * t.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round() as u8
    })
}

/// With `TonemapCurve::Agx` the tonemap follows AgX; unlike ACES it keeps highlights from
/// clipping: a scene value of 16 still has room below white.
#[test]
fn tonemap_maps_scene_values_through_agx() {
    let Some((device, queue)) = device() else {
        return;
    };
    for value in [0.05, 0.18, 1.0, 16.0] {
        let settings = crate::Tonemap {
            curve: crate::TonemapCurve::Agx,
            ..no_bloom()
        };
        let px = hdr_resolve(&device, &queue, [8, 8], |_, _| value, &settings);
        let want = agx_srgb([value; 3]);
        assert!(
            (0..3).all(|i| px[i].abs_diff(want[i]) <= 2) && px[3] == 255,
            "{value}: {:?}, want {want:?}",
            &px[..4]
        );
    }
    assert!(agx_srgb([16.0; 3])[0] < 255, "AgX does not clip at 16");
    assert_eq!(aces_srgb(16.0), 255, "ACES does");
}

/// Bloom spreads a bright spot into its dark surroundings, and only when it is on.
#[test]
fn bloom_spreads_bright_spots_only_when_on() {
    let Some((device, queue)) = device() else {
        return;
    };
    let size = [64, 64];
    let spot = |x: u32, y: u32| {
        if (30..34).contains(&x) && (30..34).contains(&y) {
            20.0
        } else {
            0.0
        }
    };
    let near = |px: &[u8]| px[((32 * size[0] + 40) * 4) as usize];
    let off = crate::Tonemap {
        bloom_strength: 0.0,
        ..crate::Tonemap::default()
    };
    let without = hdr_resolve(&device, &queue, size, spot, &off);
    assert_eq!(near(&without), 0, "no bloom when off");
    let with = hdr_resolve(&device, &queue, size, spot, &crate::Tonemap::default());
    assert!(
        near(&with) > 10,
        "bloom 6 px from the spot: {}",
        near(&with)
    );
    let centre = with[((32 * size[0] + 32) * 4) as usize];
    assert!(centre > 240, "the spot itself stays bright: {centre}");
}

/// Brightness (red channel) of pixel column `x` in the middle row of an 8 x 8 read-back.
fn column(pixels: &[u8], x: usize) -> u8 {
    pixels[(4 * 8 + x) * 4]
}

/// A strip between a slanted directional light and the ground shadows the ground beside it;
/// ground out of its shadow stays lit, and without `shadow` nothing is shadowed.
#[test]
fn directional_light_casts_mesh_shadows() {
    use crate::{DirectionalLight, DirectionalShadow, Lights};

    let Some((device, queue)) = device() else {
        return;
    };
    // Light from -x and the camera's side (-z), so the strip at x -0.5..-0.1 (z 0.2) shades
    // the ground (z 0.5) at about x -0.2..0.2: pixel column 4 (x 0.125), which the strip
    // itself doesn't cover. Column 7 (x 0.875) is in the open.
    let sun = |shadow| Lights {
        ambient_intensity: 0.0,
        directional: Some(DirectionalLight {
            direction: [-1.0, 0.0, -1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow,
        }),
        ..Lights::default()
    };
    let n = [0.0, 0.0, -1.0];
    let quads = [
        Quad {
            params: [0.0; 4],
            x: [-1.0, 1.0],
            z: 0.5,
            normal: n,
            tint: [1.0; 4],
            material: None,
        },
        Quad {
            params: [0.0; 4],
            x: [-0.5, -0.1],
            z: 0.2,
            normal: n,
            tint: [1.0; 4],
            material: None,
        },
    ];
    let shadow = Some(DirectionalShadow::new([0.0, 0.0, 0.35], 2.0));
    let shaded = draw_quads(&device, &queue, &sun(shadow), EYE, &quads);
    // Lit at 45 degrees: linear 0.71, sRGB about 218.
    assert!(
        column(&shaded, 7) > 200,
        "open ground lit: {}",
        column(&shaded, 7)
    );
    assert!(
        column(&shaded, 4) < 20,
        "ground in the shadow: {}",
        column(&shaded, 4)
    );
    let unshaded = draw_quads(&device, &queue, &sun(None), EYE, &quads);
    assert!(
        column(&unshaded, 4) > 200,
        "no shadow without one: {}",
        column(&unshaded, 4)
    );
}

/// A pipeline that draws the strip over `x` (z 0.2) into a shadow map.
fn strip_pipeline(
    device: &wgpu::Device,
    layouts: [&wgpu::BindGroupLayout; 2],
    x: [f32; 2],
) -> wgpu::RenderPipeline {
    let source = format!(
        "@group(0) @binding(0) var<uniform> view_proj: mat4x4<f32>;
        @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
            let x = mix({:?}, {:?}, f32(i & 1u));
            return view_proj * vec4<f32>(x, f32(i >> 1u) * 2.0 - 1.0, 0.2, 1.0);
        }}",
        x[0], x[1]
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &layouts.map(Some),
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: None,
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: Some(crate::shadow::depth_stencil()),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Casters of [`crate::Frame::cast_shadows`] shadow meshes, alone and next to mesh casters, whose
/// shadows they keep. A map the closure skips still loses an earlier frame's shadows.
#[test]
fn cast_shadows_joins_the_meshes() {
    use crate::{DirectionalLight, DirectionalShadow, Lights};

    let Some((device, queue)) = device() else {
        return;
    };
    // As in `directional_light_casts_mesh_shadows`: a strip shades the ground 0.3 further along x.
    let sun = Lights {
        ambient_intensity: 0.0,
        directional: Some(DirectionalLight {
            direction: [-1.0, 0.0, -1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: Some(DirectionalShadow::new([0.0, 0.0, 0.35], 2.0)),
        }),
        ..Lights::default()
    };
    let both = strip_over_ground(None);
    let draw = |quads: &[Quad], cast| {
        let lights = (&sun, [].as_slice());
        let pixels = draw_quads_and_cast(&device, &queue, lights, EYE, quads, None, cast);
        // Behind the mesh strip, behind the cast one, and in the open.
        [4, 6, 1].map(|x| column(&pixels, x) < 20)
    };
    let cast = Some(Cast::Strip([0.1, 0.5]));
    let ground = &both[..1];
    assert_eq!(draw(ground, None), [false, false, false]);
    assert_eq!(draw(ground, Some(Cast::Skip)), [false, false, false]);
    assert_eq!(draw(ground, cast), [false, true, false]);
    assert_eq!(draw(&both, None), [true, false, false]);
    assert_eq!(draw(&both, cast), [true, true, false]);
}

/// Once meshes were shaded with the maps, casting more shadows does nothing.
#[test]
fn cast_shadows_is_ignored_after_the_meshes() {
    use crate::shadow::{ShadowMaps, ShadowState, cast};

    let Some((device, queue)) = device() else {
        return;
    };
    let camera_bgl = uniform_layout(&device, wgpu::ShaderStages::VERTEX);
    let scene = uniform_bind(
        &device,
        &camera_bgl,
        &CameraUniform {
            view_proj: crate::transform::identity(),
        },
    );
    let lights = crate::Lights {
        directional: Some(crate::DirectionalLight {
            direction: [0.0, 1.0, 0.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: Some(crate::DirectionalShadow::new([0.0; 3], 1.0)),
        }),
        ..Default::default()
    };
    let mut views = crate::lights::ShadowViews::new(&lights, &[]);
    let mut maps = ShadowMaps::new(&device);
    maps.prepare(&device, &queue, &camera_bgl, &mut views);
    let mut encoder = device.create_command_encoder(&Default::default());
    for (before, after, want) in [
        (ShadowState::Stale, ShadowState::Cast, 1),
        (ShadowState::Cast, ShadowState::Cast, 1),
        (ShadowState::Done, ShadowState::Done, 0),
    ] {
        let mut calls = 0;
        let binds = (maps.passes(), &scene);
        let state = cast(
            (&device, &queue, &PassTimer::default()),
            &mut encoder,
            binds,
            before,
            |_| {
                calls += 1;
            },
        );
        assert_eq!((state, calls), (after, want), "{before:?}");
    }
}

/// Ground and a strip above it, which `material` draws, where those of
/// [`directional_light_casts_mesh_shadows`] are.
fn strip_over_ground(material: Option<(&'static str, crate::MaterialBlend)>) -> [Quad; 2] {
    let quad = |x, z, material| Quad {
        params: [0.0; 4],
        x,
        z,
        normal: [0.0, 0.0, -1.0],
        tint: [1.0; 4],
        material,
    };
    [
        quad([-1.0, 1.0], 0.5, None),
        quad([-0.5, -0.1], 0.2, material),
    ]
}

/// Brightness of the ground in the shadow of the strip, with shadows in `areas`.
fn shaded_ground(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    areas: &[crate::DirectionalShadow],
    quads: &[Quad],
) -> u8 {
    let lights = crate::Lights {
        ambient_intensity: 0.0,
        directional: Some(crate::DirectionalLight {
            direction: [-1.0, 0.0, -1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: areas.first().copied(),
        }),
        ..crate::Lights::default()
    };
    let px = draw_quads_with(device, queue, (&lights, &areas[1..]), EYE, quads, None);
    column(&px, 4)
}

/// Ground outside the first shadow area takes its shadow from the next one that holds it, and a
/// small area holds the shadows of what stands outside it.
#[test]
fn several_shadow_areas_complete_each_other() {
    let Some((device, queue)) = device() else {
        return;
    };
    let quads = strip_over_ground(None);
    let area = crate::DirectionalShadow::new;
    let ground = |areas: &[_]| shaded_ground(&device, &queue, areas, &quads);

    let elsewhere = area([0.8, 0.0, 0.5], 0.1);
    let around = area([0.0, 0.0, 0.35], 2.0);
    let lit = ground(&[elsewhere]);
    assert!(lit > 200, "lit outside the only area: {lit}");
    for areas in [
        &[elsewhere, around][..],
        &[elsewhere, elsewhere, elsewhere, around],
    ] {
        let shaded = ground(areas);
        assert!(shaded < 20, "shaded by the last area: {shaded}");
    }

    // The strip stands outside this one, between it and the light. The other area only holds
    // what is far beside it, but makes both maps deep enough.
    let small = area([0.125, -0.125, 0.5], 0.2);
    let towards = area([-3.0, 10.0, -3.0], 2.0);
    let lit = ground(&[small]);
    assert!(lit > 200, "the strip is outside the only area: {lit}");
    let shaded = ground(&[small, towards]);
    assert!(shaded < 20, "shaded through the small area: {shaded}");
}

/// An area of a lower resolution, drawn into a corner of its layer, casts its shadow where one
/// at full resolution does, as the first area and as an outer one.
#[test]
fn coarse_shadow_areas_shade_where_fine_ones_do() {
    let Some((device, queue)) = device() else {
        return;
    };
    let quads = strip_over_ground(None);
    let ground = |areas: &[_]| shaded_ground(&device, &queue, areas, &quads);
    let elsewhere = crate::DirectionalShadow::new([0.8, 0.0, 0.5], 0.1);
    let around = crate::DirectionalShadow::new([0.0, 0.0, 0.35], 2.0);
    for resolution in [0.5, 0.25] {
        let coarse = around.with_resolution(resolution);
        let alone = ground(&[coarse]);
        assert!(
            alone < 20,
            "shaded by a coarse area at {resolution}: {alone}"
        );
        let outer = ground(&[elsewhere.with_resolution(resolution), coarse]);
        assert!(
            outer < 20,
            "shaded by a coarse outer area at {resolution}: {outer}"
        );
    }
    let lit = ground(&[elsewhere.with_resolution(0.5)]);
    assert!(lit > 200, "lit outside the only, coarse area: {lit}");
}

/// Each shadow area draws the casters it needs when the depth test lets the meshes draw in an
/// order of their own, nearest first: the strip, queued last, still shades the ground, although
/// the quad queued first, far away, is in no area.
#[test]
fn shadow_areas_keep_their_casters_when_meshes_are_reordered() {
    let Some((device, queue)) = device() else {
        return;
    };
    let [ground, strip] = strip_over_ground(None);
    // Wider than a pixel of the perspective view.
    let strip = Quad {
        params: [0.0; 4],
        x: [-0.3, 0.5],
        ..strip
    };
    // Far behind the ground, where its shadow misses everything and no area holds it.
    let aside = Quad { z: -10.0, ..ground };
    let area = |center, radius| crate::DirectionalShadow::new(center, radius);
    let areas = [area([0.8, 0.0, 0.5], 0.1), area([0.0, 0.0, 0.35], 2.0)];
    let lights = crate::Lights {
        ambient_intensity: 0.0,
        directional: Some(crate::DirectionalLight {
            direction: [-1.0, 0.0, -1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: Some(areas[0]),
        }),
        ..crate::Lights::default()
    };
    let eye = crate::Camera3D::new(1.0).eye;
    let draw = |quads: &[Quad]| {
        let lit = (&lights, &areas[1..]);
        let px = draw_quads_with(&device, &queue, lit, eye, quads, Some(false));
        column(&px, 4)
    };
    let lit = draw(&[aside, ground]);
    assert!(lit > 200, "lit without the strip: {lit}");
    let shaded = draw(&[aside, ground, strip]);
    assert!(shaded < 20, "shaded by the strip: {shaded}");
}

/// `mesh_shadow_texel` tells a vertex stage that it draws a shadow area, whichever it is, and
/// is zero in the picture.
#[test]
fn vertex_stages_know_shadow_areas() {
    let Some((device, queue)) = device() else {
        return;
    };
    let area = |radius| crate::DirectionalShadow::new([0.0, 0.0, 0.35], radius);
    // Gone from the maps, and red in the picture.
    let shy = "@vertex fn vs_main(in: MeshVertexIn) -> VsOut {
        var out = mesh_vertex(in);
        if mesh_shadow_texel() > 0.0 { out.clip = vec4<f32>(0.0); }
        return out;
    }
    @fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
        return vec4<f32>(1.0, 0.0, 0.0, 1.0);
    }";
    let quads = strip_over_ground(Some((shy, crate::MaterialBlend::Opaque)));
    for areas in [&[area(2.0)][..], &[area(0.01), area(2.0)]] {
        let ground = shaded_ground(&device, &queue, areas, &quads);
        assert!(ground > 200, "no shadow of the strip: {ground}");
    }
    let px = draw_quads(&device, &queue, &crate::Lights::default(), EYE, &quads);
    let strip = (4 * 8 + 2) * 4;
    assert_eq!(px[strip..strip + 4], [255, 0, 0, 255]);
}

/// Point lights beyond [`crate::MAX_POINT_LIGHTS`], which come from the clusters, light a wall
/// like the same ones before them do.
#[test]
fn lights_in_clusters_shine_like_the_first_ones() {
    use crate::{Color, Lights, MAX_POINT_LIGHTS, PointLight};

    let Some((device, queue)) = device() else {
        return;
    };
    let lamp = |x, y, range, color| PointLight {
        position: [x, y, 0.5],
        color,
        intensity: 1.5,
        range,
        shadow: None,
        cone: None,
    };
    let lamps = [
        lamp(-0.8, 0.6, 3.0, Color::WHITE),
        lamp(0.7, -0.4, 1.2, Color::rgb(1.0, 0.2, 0.1)),
        lamp(1.9, 1.9, 2.5, Color::rgb(0.1, 0.9, 0.3)),
    ];
    let dark = PointLight {
        intensity: 0.0,
        ..lamps[0]
    };
    let wall = [Quad {
        params: [0.0; 4],
        x: [-3.0, 3.0],
        z: 0.0,
        normal: [0.0, 0.0, 1.0],
        tint: [1.0; 4],
        material: None,
    }];
    let draw = |before: usize, cone: Option<crate::SpotCone>| {
        let points = vec![dark; before];
        let lamps = lamps.iter().map(|lamp| PointLight { cone, ..*lamp });
        let lights = Lights {
            ambient_intensity: 0.02,
            directional: None,
            points: points.into_iter().chain(lamps).collect(),
            fog: None,
            ..Lights::default()
        };
        let eye = crate::Camera3D::new(1.0).eye;
        draw_quads_with(&device, &queue, (&lights, &[]), eye, &wall, Some(false))
    };

    let [first, clustered] = [draw(0, None), draw(MAX_POINT_LIGHTS, None)];
    assert!(first.iter().any(|c| (60..250).contains(c)), "{first:?}");
    for (a, b) in first.iter().zip(&clustered) {
        assert!(a.abs_diff(*b) <= 1, "{first:?}\n{clustered:?}");
    }

    // As spot lights slanted at the wall they light less of it, and the same from the clusters.
    let cone = Some(crate::SpotCone {
        direction: [0.4, 0.0, -1.0],
        inner: 0.3,
        outer: 0.6,
    });
    let [spots, clustered] = [draw(0, cone), draw(MAX_POINT_LIGHTS, cone)];
    for (a, b) in spots.iter().zip(&clustered) {
        assert!(a.abs_diff(*b) <= 1, "{spots:?}\n{clustered:?}");
    }
    let lit = |pixels: &[u8]| pixels.iter().filter(|c| (60..250).contains(*c)).count();
    assert!(
        lit(&spots) > 0 && lit(&spots) * 2 < lit(&first),
        "{} values lit by the spots, {} all around",
        lit(&spots),
        lit(&first)
    );
    // Turned away from the wall they light nothing: only the ambient light is left.
    let away = cone.map(|c| crate::SpotCone {
        direction: [0.0, 0.0, 1.0],
        ..c
    });
    assert_eq!(lit(&draw(0, away)), 0);
}

/// `scene_lit` adds the highlight of a light where the surface mirrors it to the eye, and none
/// where the light is shadowed; with a shininess of 0 there is none at all.
#[test]
fn shiny_material_shows_the_highlight_of_an_unshadowed_light() {
    use crate::{DirectionalLight, DirectionalShadow, Lights};

    // Only the highlights show.
    const SHINY: &str = "
        @fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
            return vec4<f32>(scene_lit(in.world, normalize(in.normal), 3000.0).specular, 1.0);
        }";
    const MATT: &str = "
        @fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
            return vec4<f32>(scene_lit(in.world, normalize(in.normal), 0.0).specular, 1.0);
        }";
    let Some((device, queue)) = device() else {
        return;
    };
    // The light is straight behind the eye, so the ground mirrors it where the eye looks
    // straight at it: in the middle columns, not at the right edge.
    let lights = |shadow| Lights {
        ambient_intensity: 0.0,
        directional: Some(DirectionalLight {
            direction: [0.0, 0.0, -1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow,
        }),
        ..Lights::default()
    };
    let ground = |material| Quad {
        params: [0.0; 4],
        x: [-1.0, 1.0],
        z: 0.5,
        normal: [0.0, 0.0, -1.0],
        tint: [1.0; 4],
        material: Some((material, crate::MaterialBlend::Opaque)),
    };
    let eye = [0.0, 0.0, -5.0];
    let shiny = draw_quads(&device, &queue, &lights(None), eye, &[ground(SHINY)]);
    let (middle, edge) = (column(&shiny, 4), column(&shiny, 7));
    assert!(
        middle > 200 && edge < 10,
        "highlight {middle}, beside it {edge}"
    );
    let matt = draw_quads(&device, &queue, &lights(None), eye, &[ground(MATT)]);
    assert_eq!(column(&matt, 4), 0, "no highlight on a matt surface");

    // A strip between the light and the middle of the ground takes the highlight away.
    let shadow = Some(DirectionalShadow::new([0.0; 3], 2.0));
    let cast = Some(Cast::Strip([-0.5, 0.5]));
    let lights = (&lights(shadow), &[][..]);
    let quads = [ground(SHINY)];
    let shaded = draw_quads_and_cast(&device, &queue, lights, eye, &quads, None, cast);
    assert!(
        column(&shaded, 4) < 10,
        "in the shadow: {}",
        column(&shaded, 4)
    );
}

/// A point light behind a strip shadows the ground behind it, through the cube map.
#[test]
fn point_light_casts_mesh_shadows() {
    use crate::{Lights, PointLight, PointShadow};

    let Some((device, queue)) = device() else {
        return;
    };
    let lamp = |shadow| Lights {
        ambient_intensity: 0.0,
        directional: None,
        points: vec![PointLight {
            position: [-1.0, 0.0, -0.3],
            color: Color::WHITE,
            intensity: 4.0,
            range: 10.0,
            shadow,
            cone: None,
        }],
        ..Lights::default()
    };
    // The lamp after `others` shadowed lights far away, which take the first cubes.
    let lamp_after = |others: usize| {
        let mut lights = lamp(Some(PointShadow::default()));
        let far = PointLight {
            position: [100.0; 3],
            range: 1.0,
            ..lights.points[0]
        };
        lights.points.splice(0..0, vec![far; others]);
        lights
    };
    let n = [0.0, 0.0, -1.0];
    // The light at (x -1, z -0.3) is on the camera's side. Halfway to the ground (z 0.5)
    // the strip (z 0.1) blocks x -0.8..-0.5, so it shades the ground at x -0.6..0.0: column
    // 3 (x -0.125), beside the strip. Column 7 (x 0.875) is in the open.
    let quads = [
        Quad {
            params: [0.0; 4],
            x: [-1.0, 1.0],
            z: 0.5,
            normal: n,
            tint: [1.0; 4],
            material: None,
        },
        Quad {
            params: [0.0; 4],
            x: [-0.8, -0.5],
            z: 0.1,
            normal: n,
            tint: [1.0; 4],
            material: None,
        },
    ];
    let shaded = draw_quads(
        &device,
        &queue,
        &lamp(Some(PointShadow::default())),
        EYE,
        &quads,
    );
    let unshaded = draw_quads(&device, &queue, &lamp(None), EYE, &quads);
    assert!(
        column(&unshaded, 3) > 60,
        "lit without a shadow: {}",
        column(&unshaded, 3)
    );
    assert!(
        column(&shaded, 3) < 10,
        "in the shadow: {}",
        column(&shaded, 3)
    );
    assert!(
        column(&shaded, 7) > 30,
        "open ground lit: {}",
        column(&shaded, 7)
    );
    // Every cube shadows; a light beyond the last one is lit as if it cast none.
    for others in 1..crate::MAX_POINT_SHADOWS {
        let shaded = draw_quads(&device, &queue, &lamp_after(others), EYE, &quads);
        let (dark, open) = (column(&shaded, 3), column(&shaded, 7));
        assert!(dark < 10 && open > 30, "cube {others}: {dark} and {open}");
    }
    let beyond = lamp_after(crate::MAX_POINT_SHADOWS);
    let unshaded = draw_quads(&device, &queue, &beyond, EYE, &quads);
    assert!(
        column(&unshaded, 3) > 60,
        "no cube left: {}",
        column(&unshaded, 3)
    );
}

/// A lamp at `x` (by default -1) 0.8 in front of the ground, keeping its shadow cube with
/// `keep`, as in `point_light_casts_mesh_shadows`.
fn keeping_lamp(keep: Option<u64>, x: f32) -> crate::PointLight {
    crate::PointLight {
        position: [x, 0.0, 0.8],
        intensity: 4.0,
        shadow: Some(crate::PointShadow {
            keep,
            ..crate::PointShadow::default()
        }),
        ..crate::PointLight::default()
    }
}

/// A headless `Graphics` lit by `points` alone, looking at the ground from 2.5 in front, with
/// the meshes of the ground (4 x 4 at z 0) and of a strip (x -0.8 to -0.5, at z 0.4); `None`
/// without a GPU.
fn lamp_scene(points: Vec<crate::PointLight>) -> Option<(crate::Graphics, [crate::MeshId; 2])> {
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu()?, [32, 32], &config);
    gfx.camera3d.eye = [0.0, 0.0, 2.5];
    gfx.lights = crate::Lights {
        ambient_intensity: 0.0,
        directional: None,
        points,
        ..crate::Lights::default()
    };
    let mut quad = |[x0, x1]: [f32; 2], z| {
        let corners = [[x0, -2.0], [x1, -2.0], [x1, 2.0], [x0, 2.0]];
        let vertices = corners.map(|[x, y]| crate::MeshVertex::new([x, y, z], [0.0, 0.0, 1.0]));
        gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3])
    };
    let meshes = [quad([-2.0, 2.0], 0.0), quad([-0.8, -0.5], 0.4)];
    Some((gfx, meshes))
}

/// Draw a frame of [`lamp_scene`], with the strip or without, after casters of its own if
/// `cast`. Returns how many shadow maps `Frame::cast_shadows` gave the closure, and how bright
/// the ground is where the strip shades it (x -0.3) and in the open (x 0.6).
fn draw_lamp_frame(
    gfx: &mut crate::Graphics,
    [ground, strip]: [crate::MeshId; 2],
    (with_strip, cast): (bool, bool),
) -> (usize, [u8; 2]) {
    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut casts = 0;
    if cast {
        frame.cast_shadows(gfx, |_| casts += 1);
    }
    let mut painter = frame.painter(gfx);
    painter.mesh(ground, crate::transform::identity(), Color::WHITE);
    if with_strip {
        painter.mesh(strip, crate::transform::identity(), Color::WHITE);
    }
    drop(painter);
    gfx.present(frame);
    let brightness = |x| {
        let [px, py] = gfx.world_to_screen([x, 0.0, 0.0]).expect("on screen");
        presented(gfx, [px as u32, py as u32])[0]
    };
    (casts, [brightness(-0.3), brightness(0.6)])
}

/// A kept shadow cube is drawn once: later frames neither draw meshes nor run `cast_shadows`
/// into it, and still shade with it, also when another shadowed light comes before its own.
#[test]
fn kept_point_shadow_is_not_redrawn() {
    let Some((mut gfx, meshes)) = lamp_scene(vec![keeping_lamp(Some(1), -1.0)]) else {
        return;
    };
    let (casts, [dark, open]) = draw_lamp_frame(&mut gfx, meshes, (true, true));
    assert_eq!(casts, 6, "the first frame draws the cube");
    assert!(dark < 10 && open > 30, "drawn: {dark} and {open}");
    // Without the strip the kept cube still has its shadow: the meshes neither clear it
    // (nothing was cast before them) nor draw into it, and nothing is cast into it.
    for cast in [false, true] {
        let (casts, [dark, open]) = draw_lamp_frame(&mut gfx, meshes, (false, cast));
        assert_eq!(casts, 0, "a kept cube is not drawn");
        assert!(
            dark < 10 && open > 30,
            "kept, cast {cast}: {dark} and {open}"
        );
    }
    // A light that comes first and casts shadows gets another cube.
    let other = crate::PointLight {
        position: [100.0; 3],
        range: 1.0,
        ..keeping_lamp(None, 0.0)
    };
    gfx.lights.points.insert(0, other);
    let (casts, [dark, open]) = draw_lamp_frame(&mut gfx, meshes, (false, true));
    assert_eq!(casts, 6, "only the cube of the other light is drawn");
    assert!(
        dark < 10 && open > 30,
        "kept behind another: {dark} and {open}"
    );
}

/// A kept cube is drawn again when its key or the light's position changes, or when the frame
/// it was to be drawn in drew no meshes; without a key it is drawn every frame.
#[test]
fn kept_point_shadow_is_redrawn_when_it_changes() {
    // What changes: the lamp of the first frame, the lamp after it, and whether a frame
    // without meshes comes in between.
    let changes = [
        ("key", Some(1), keeping_lamp(Some(2), -1.0), false),
        ("position", Some(1), keeping_lamp(Some(1), -1.01), false),
        ("no key", None, keeping_lamp(None, -1.0), false),
        (
            "frame without meshes",
            Some(1),
            keeping_lamp(Some(1), -1.01),
            true,
        ),
    ];
    for (change, keep, after, empty_frame) in changes {
        let Some((mut gfx, meshes)) = lamp_scene(vec![keeping_lamp(keep, -1.0)]) else {
            return;
        };
        let (_, [dark, _]) = draw_lamp_frame(&mut gfx, meshes, (true, true));
        assert!(dark < 10, "{change}: drawn {dark}");
        gfx.lights.points[0] = after;
        if empty_frame {
            let frame = gfx.begin_frame().expect("a headless frame");
            gfx.present(frame);
        }
        let (casts, [lit, open]) = draw_lamp_frame(&mut gfx, meshes, (false, true));
        assert_eq!(casts, 6, "{change}: the cube is drawn again");
        assert!(
            lit > 30 && open > 30,
            "{change}: no strip left, {lit} and {open}"
        );
    }
}

/// A kept directional map is drawn once, from instance sets alone, and drawn again when its key
/// or its place changes or when the frame it was to be drawn in drew no meshes. An area beside
/// it that is not kept is drawn every frame.
#[test]
fn kept_directional_shadow_holds_the_sets() {
    use crate::{DirectionalLight, DirectionalShadow};
    let Some((mut gfx, [ground, strip])) = lamp_scene(Vec::new()) else {
        return;
    };
    // The strip at x -0.65 shades the ground around x -0.3, far outside the first area.
    let light = DirectionalLight::new([-0.875, 0.0, 1.0], Color::WHITE, 1.0);
    let small = DirectionalShadow::new([1.5, 0.0, 0.0], 0.2);
    gfx.lights.directional = Some(light.with_shadow(small));
    let kept = |n| DirectionalShadow::new([0.0; 3], 3.0).with_keep(n);
    gfx.outer_shadows = vec![kept(1)];
    let still = [crate::MeshInstance::new(
        crate::transform::identity(),
        [1.0; 4],
    )];
    let set = gfx.create_instance_set(strip, crate::MaterialId::DEFAULT, &still);
    let draw = |gfx: &mut crate::Graphics, with_set: bool, with_mesh: bool| {
        if with_set {
            gfx.draw_instance_set(set);
        }
        draw_lamp_frame(gfx, [ground, strip], (with_mesh, true))
    };
    let (casts, [lit, _]) = draw(&mut gfx, false, true);
    assert_eq!(casts, 2, "both maps are drawn first");
    assert!(lit > 30, "a queued mesh stays out of a kept map: {lit}");
    gfx.outer_shadows = vec![kept(2)];
    let (casts, [dark, open]) = draw(&mut gfx, true, false);
    assert_eq!(casts, 2, "a new key draws the map again");
    assert!(dark < 10 && open > 30, "the set: {dark} and {open}");
    let (casts, [dark, open]) = draw(&mut gfx, false, false);
    assert_eq!(casts, 1, "only the area that is not kept is drawn");
    assert!(dark < 10 && open > 30, "kept: {dark} and {open}");
    gfx.outer_shadows = vec![kept(2).with_center([0.1, 0.0, 0.0])];
    let frame = gfx.begin_frame().expect("a headless frame");
    gfx.present(frame);
    let (casts, [lit, _]) = draw(&mut gfx, false, false);
    assert_eq!(
        casts, 2,
        "a moved area is drawn again, after an empty frame too"
    );
    assert!(lit > 30, "no strip left: {lit}");
}

/// A kept map holds the casters that a finer area shaded alone when it was drawn: that area may
/// move away without the kept map being drawn again.
#[test]
fn kept_directional_shadow_outlives_the_finer_area() {
    use crate::{DirectionalLight, DirectionalShadow};
    let Some((mut gfx, [ground, strip])) = lamp_scene(Vec::new()) else {
        return;
    };
    let light = DirectionalLight::new([-0.875, 0.0, 1.0], Color::WHITE, 1.0);
    let still = [crate::MeshInstance::new(
        crate::transform::identity(),
        [1.0; 4],
    )];
    let set = gfx.create_instance_set(strip, crate::MaterialId::DEFAULT, &still);
    gfx.outer_shadows = vec![DirectionalShadow::new([0.0; 3], 6.0).with_keep(1)];
    // First around the whole strip, then off to the side, both well inside the kept area.
    let around = DirectionalShadow::new([0.0; 3], 3.0);
    let aside = DirectionalShadow::new([1.5, 0.0, 0.0], 0.2);
    for (fine, maps) in [(around, 2), (aside, 1)] {
        gfx.lights.directional = Some(light.with_shadow(fine));
        gfx.draw_instance_set(set);
        let (casts, [dark, open]) = draw_lamp_frame(&mut gfx, [ground, strip], (false, true));
        assert_eq!(casts, maps, "the kept map is drawn in the first frame only");
        assert!(dark < 10 && open > 30, "{fine:?}: {dark} and {open}");
    }
}

/// An unlit material: the tint as is.
const UNLIT: &str = "
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
";

/// A material of your own replaces the shading; its own vertex stage may move vertices.
#[test]
fn custom_materials_shade_and_move_meshes() {
    let Some((device, queue)) = device() else {
        return;
    };
    let dark = crate::Lights {
        ambient_intensity: 0.0,
        directional: None,
        ..crate::Lights::default()
    };
    let n = [0.0, 0.0, -1.0];
    let quad = |material| Quad {
        params: [0.0; 4],
        x: [-1.0, 0.0],
        z: 0.5,
        normal: n,
        tint: [1.0, 0.5, 0.0, 1.0],
        material,
    };
    // Unlit in the dark: the tint shows anyway (built-in: black).
    let unlit = Some((UNLIT, crate::MaterialBlend::Opaque));
    let px = draw_quads(&device, &queue, &dark, EYE, &[quad(unlit)]);
    assert_pixel([px[8], px[9], px[10], px[11]], [255, 128, 0, 255]);
    let builtin = draw_quads(&device, &queue, &dark, EYE, &[quad(None)]);
    assert_eq!(builtin[8], 0);
    // A vertex stage that shifts the quad right by one unit (half the target).
    let shifted = concat!(
        "
@vertex
fn vs_main(in: MeshVertexIn) -> VsOut {
    var v = in;
    v.pos.x += 1.0;
    return mesh_vertex(v);
}",
        "
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
"
    );
    let px = draw_quads(
        &device,
        &queue,
        &dark,
        EYE,
        &[quad(Some((shifted, crate::MaterialBlend::Opaque)))],
    );
    assert_eq!(column(&px, 2), 0, "moved away from the left");
    assert!(
        column(&px, 6) > 250,
        "moved to the right: {}",
        column(&px, 6)
    );
}

/// A textured material samples its draw's texture, next to untextured ones in the same pass.
#[test]
fn textured_materials_sample_the_texture_of_the_draw() {
    const TEXTURED: &str = "
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(mesh_texture, mesh_sampler, in.uv) * in.color;
}
";
    let Some((device, queue)) = device() else {
        return;
    };
    let quad = |x, tint, wgsl| Quad {
        params: [0.0; 4],
        x,
        z: 0.5,
        normal: [0.0, 0.0, -1.0],
        tint,
        material: Some((wgsl, crate::MaterialBlend::Opaque)),
    };
    let quads = [
        quad([-1.0, 1.0], [1.0; 4], TEXTURED),
        quad([0.5, 1.0], [1.0, 0.0, 0.0, 1.0], UNLIT),
    ];
    let px = draw_quads(&device, &queue, &crate::Lights::default(), EYE, &quads);
    let pixel = |x: usize| [px[x * 4], px[x * 4 + 1], px[x * 4 + 2], px[x * 4 + 3]];

    assert_pixel(pixel(1), [0, 0, 255, 255]);
    assert_pixel(pixel(5), [0, 255, 0, 255]);
    assert_pixel(pixel(7), [255, 0, 0, 255]);
}

/// Transparent instances blend farthest first, whatever order they were drawn in.
#[test]
fn transparent_meshes_blend_back_to_front() {
    let Some((device, queue)) = device() else {
        return;
    };
    let blend = Some((UNLIT, crate::MaterialBlend::Transparent));
    let layer = |z, tint| Quad {
        params: [0.0; 4],
        x: [-1.0, 1.0],
        z,
        normal: [0.0, 0.0, -1.0],
        tint,
        material: blend,
    };
    // Eye in front (small z): red at z 0.2 is near, green at z 0.6 is far. Drawn near first.
    let quads = [
        layer(0.2, [1.0, 0.0, 0.0, 0.5]),
        layer(0.6, [0.0, 1.0, 0.0, 0.5]),
    ];
    let px = draw_quads(
        &device,
        &queue,
        &crate::Lights::default(),
        [0.0, 0.0, -5.0],
        &quads,
    );
    // Green first then red over it: linear red 0.5 (sRGB 188), green 0.25 (137).
    let (r, g) = (px[(4 * 8 + 4) * 4], px[(4 * 8 + 4) * 4 + 1]);
    assert!(
        r.abs_diff(188) <= 3 && g.abs_diff(137) <= 3,
        "red over green: {r} {g}"
    );
}

/// Transparent instances are ordered by the middle of their mesh, not by their origin: two
/// panes modelled at their places and drawn with the same transform still blend farthest
/// first.
#[test]
fn transparent_meshes_modelled_away_from_their_origin_blend_back_to_front() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [8, 8], &config);
    let mut pane = |z: f32| {
        let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
        let vertices = corners.map(|[x, y]| crate::MeshVertex::new([x, y, z], [0.0, 0.0, 1.0]));
        gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3])
    };
    // The eye is at z 5: the pane at z 1 is the near one.
    let (near, far) = (pane(1.0), pane(-1.0));
    let glass =
        crate::MaterialDesc::new("test.glass", UNLIT).with_blend(crate::MaterialBlend::Transparent);
    let glass = gfx.create_material(&glass);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut painter = frame.painter(&mut gfx);
    let tinted = |tint| crate::MeshInstance::new(crate::transform::identity(), tint);
    painter.mesh_ex(near, tinted([1.0, 0.0, 0.0, 0.5]), glass);
    painter.mesh_ex(far, tinted([0.0, 1.0, 0.0, 0.5]), glass);
    drop(painter);
    gfx.present(frame);
    // Green first then red over it: linear red 0.5 (sRGB 188), green 0.25 (137).
    let [r, g, ..] = presented(&gfx, [4, 4]);
    assert!(
        r.abs_diff(188) <= 3 && g.abs_diff(137) <= 3,
        "red over green: {r} {g}"
    );
}

/// Depth format of [`draw_quads_with`]'s depth buffer.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// With a depth test, the nearer of two opaque meshes of one material is drawn first, so the
/// farther one does not reach the target behind it: the red of a half-transparent far quad
/// would otherwise show through the green near one drawn over it.
#[test]
fn nearer_opaque_mesh_is_drawn_first() {
    let Some((device, queue)) = device() else {
        return;
    };
    let lights = crate::Lights {
        ambient_intensity: 1.0,
        directional: None,
        ..crate::Lights::default()
    };
    let quad = |z, tint| Quad {
        params: [0.0; 4],
        x: [-1.0, 1.0],
        z,
        normal: [0.0, 0.0, 1.0],
        tint,
        material: None,
    };
    // The camera sits at z 5: red at z 0.2 is queued first and is the farther one.
    let quads = [
        quad(0.2, [1.0, 0.0, 0.0, 0.5]),
        quad(0.6, [0.0, 1.0, 0.0, 0.5]),
    ];
    let eye = crate::Camera3D::new(1.0).eye;
    let px = draw_quads_with(&device, &queue, (&lights, &[]), eye, &quads, Some(false));
    let i = (4 * 8 + 4) * 4;
    assert!(px[i] == 0 && px[i + 1] > 100, "{:?}", &px[i..i + 4]);
}

/// A material's `cull_mode` skips that side of its triangles. The quad's corners run
/// counter-clockwise on the screen, so it shows its front.
#[test]
fn material_cull_mode_skips_one_side() {
    let Some((device, queue)) = device() else {
        return;
    };
    let draw = |wgsl: &'static str| {
        let quad = Quad {
            params: [0.0; 4],
            x: [-1.0, 1.0],
            z: 0.5,
            normal: [0.0, 0.0, 1.0],
            tint: [1.0; 4],
            material: Some((wgsl, crate::MaterialBlend::Opaque)),
        };
        let lights = crate::Lights::default();
        draw_quads(&device, &queue, &lights, EYE, &[quad])[(4 * 8 + 4) * 4]
    };
    const BACK: &str = "// cull: back
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
";
    const FRONT: &str = "// cull: front
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return in.color;
}
";
    assert_eq!(draw(UNLIT), 255, "both sides by default");
    assert_eq!(draw(BACK), 255, "the front stays");
    assert_eq!(draw(FRONT), 0, "the front is skipped");
}

/// In both depth modes the nearer opaque mesh hides the farther one drawn after it: the
/// clear value, the depth test and the camera's projection agree. A mismatch (say `Less`
/// against a buffer cleared to 0) rejects every fragment and leaves the target black.
#[test]
fn nearer_mesh_wins_with_standard_and_reversed_z() {
    let Some((device, queue)) = device() else {
        return;
    };
    let quad = |z, tint| Quad {
        params: [0.0; 4],
        x: [-1.0, 1.0],
        z,
        normal: [0.0, 0.0, 1.0],
        tint,
        material: Some((UNLIT, crate::MaterialBlend::Opaque)),
    };
    // The camera sits at z 5: green at z 0.6 is nearer than red at z 0.2. Drawn near first.
    let quads = [
        quad(0.6, [0.0, 1.0, 0.0, 1.0]),
        quad(0.2, [1.0, 0.0, 0.0, 1.0]),
    ];
    for reversed_z in [false, true] {
        let px = draw_quads_with(
            &device,
            &queue,
            (&crate::Lights::default(), &[]),
            [0.0, 0.0, 5.0],
            &quads,
            Some(reversed_z),
        );
        let i = (4 * 8 + 4) * 4;
        assert_eq!(
            [px[i], px[i + 1], px[i + 2]],
            [0, 255, 0],
            "reversed_z {reversed_z}"
        );
    }
}

/// The single-sample depth buffer binds as `texture_2d<f32>` once a pass has written it, the
/// way `CustomPass::depth_view` documents it; the multisampled one stays a plain attachment.
#[test]
fn single_sample_depth_buffer_is_sampleable() {
    let Some((device, queue)) = device() else {
        return;
    };
    let size = [4, 4];
    let depth_format = Some(wgpu::TextureFormat::Depth32Float);
    let (_, msaa_depth) =
        crate::graphics::make_attachments(&device, size, FORMAT, 4, depth_format, false);
    let msaa_usage = msaa_depth.expect("depth format is set").texture().usage();
    assert!(!msaa_usage.contains(wgpu::TextureUsages::TEXTURE_BINDING));

    let (_, depth) =
        crate::graphics::make_attachments(&device, size, FORMAT, 1, depth_format, false);
    let depth = depth.expect("depth format is set");
    let (tex, view) = target(&device, size);
    let mut encoder = device.create_command_encoder(&Default::default());
    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("test.depth.clear"),
        color_attachments: &[],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0.25),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    }));

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&depth),
        }],
    });
    full_screen(
        &device,
        &mut encoder,
        &view,
        "@group(0) @binding(0) var depth: texture_2d<f32>;
        @fragment fn fs_main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
            return vec4<f32>(select(0.0, 1.0, abs(textureLoad(depth, vec2<i32>(p.xy), 0).x - 0.25) < 0.001));
        }",
        Some((&bgl, &bg)),
    );
    let pixels = read_back(&device, &queue, encoder, &tex, size);
    assert!(
        pixels.iter().all(|&b| b == 255),
        "depth read back as 0.25: {pixels:?}"
    );
}

/// In a custom pass, draw over the whole target what the fragment stage `source` (WGSL with
/// `fs_main`, the texture as `src`) makes of `texture`; without a depth attachment.
fn show_in_pass(pass: &mut crate::CustomPass<'_>, texture: &wgpu::TextureView, source: &str) {
    const HEAD: &str = "
        @group(0) @binding(0) var src: texture_2d<f32>;
        @vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
            let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
            return vec4<f32>(p * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
        }";
    let device = pass.device;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("test.show"),
        source: wgpu::ShaderSource::Wgsl(format!("{HEAD}\n{source}").into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(texture),
        }],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("test.show"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(pass.format().into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: pass.multisample(),
        multiview_mask: None,
        cache: None,
    });
    let mut rp = pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("test.show"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: pass.view,
            depth_slice: None,
            resolve_target: pass.resolve_target,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    rp.set_pipeline(&pipeline);
    rp.set_bind_group(0, &bind_group, &[]);
    rp.draw(0..3, 0..1);
}

/// The set-ups a custom pass reads the scene in: samples, HDR, scene scale.
const READING_SETUPS: [(u32, bool, f32); 5] = [
    (1, false, 1.0),
    (4, false, 1.0),
    (1, true, 1.0),
    (4, true, 1.0),
    (4, true, 0.5),
];

/// A headless `Graphics` of 32 x 32 pixels with depth for one of [`READING_SETUPS`], and a
/// frame with a green quad drawn in its middle; `None` without a GPU.
fn scene_to_read(
    (msaa_samples, hdr, scale): (u32, bool, f32),
) -> Option<(crate::Graphics, crate::Frame)> {
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples,
        hdr,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu()?, [32, 32], &config);
    gfx.set_scene_scale(scale);
    let quad = lit_quad(&mut gfx);
    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut painter = frame.painter(&mut gfx);
    painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
    drop(painter);
    Some((gfx, frame))
}

/// A custom pass reads the depth of the meshes drawn before it, with and without MSAA, in the
/// HDR scene (also a scaled one) and on the painter's target.
#[test]
fn custom_pass_reads_the_depth_drawn_so_far() {
    for setup in READING_SETUPS {
        let Some((mut gfx, mut frame)) = scene_to_read(setup) else {
            return;
        };
        // GL cannot bind a multisampled depth buffer.
        if gfx.adapter_info().backend == wgpu::Backend::Gl && setup.0 > 1 {
            continue;
        }
        frame.custom(&mut gfx, |pass| {
            let depth = pass.sampled_depth().expect("there is a depth buffer");
            let size = depth.texture().size();
            assert_eq!([size.width, size.height], pass.size(), "{setup:?}");
            // Red where something was drawn (depth is cleared to 1), blue elsewhere.
            let source = "@fragment fn fs_main(@builtin(position) p: vec4<f32>)
                -> @location(0) vec4<f32> {
                let near = textureLoad(src, vec2<i32>(p.xy), 0).x < 1.0;
                return select(vec4<f32>(0.0, 0.0, 1.0, 1.0), vec4<f32>(1.0, 0.0, 0.0, 1.0), near);
            }";
            show_in_pass(pass, &depth, source);
        });
        gfx.present(frame);
        let [r, _, b, _] = presented(&gfx, [16, 16]);
        assert!(
            r > b.saturating_add(80),
            "{setup:?}: mesh pixel r {r} b {b}"
        );
        let [r, _, b, _] = presented(&gfx, [30, 1]);
        assert!(
            b > r.saturating_add(80),
            "{setup:?}: empty pixel r {r} b {b}"
        );
    }
}

/// A custom pass on a painter's layer reads the depth of that painter's meshes too, with MSAA
/// through a copy; with a scaled HDR scene the painter's depth is its own, without the scene.
#[test]
fn custom_pass_on_a_layer_reads_the_depth_of_its_target() {
    // Red where something was drawn (depth is cleared to 1), blue elsewhere.
    const SOURCE: &str = "@fragment fn fs_main(@builtin(position) p: vec4<f32>)
        -> @location(0) vec4<f32> {
        let near = textureLoad(src, vec2<i32>(p.xy), 0).x < 1.0;
        return select(vec4<f32>(0.0, 0.0, 1.0, 1.0), vec4<f32>(1.0, 0.0, 0.0, 1.0), near);
    }";
    for setup in [(4, false, 1.0), (4, true, 1.0), (4, true, 0.5)] {
        let Some((mut gfx, mut frame)) = scene_to_read(setup) else {
            return;
        };
        if gfx.adapter_info().backend == wgpu::Backend::Gl {
            return;
        }
        let mut painter = frame.painter(&mut gfx);
        painter.custom(0, |pass| {
            let depth = pass.sampled_depth().expect("there is a depth buffer");
            assert_eq!(
                depth.texture().width(),
                32,
                "the painter's, not the scene's"
            );
            show_in_pass(pass, &depth, SOURCE);
        });
        drop(painter);
        gfx.present(frame);
        let [r, _, b, _] = presented(&gfx, [16, 16]);
        // The scaled scene keeps its depth to itself: the painter's is only cleared.
        if setup.2 == 1.0 {
            assert!(
                r > b.saturating_add(80),
                "{setup:?}: mesh pixel r {r} b {b}"
            );
        } else {
            assert!(
                b > r.saturating_add(80),
                "{setup:?}: mesh pixel r {r} b {b}"
            );
        }
        let [r, _, b, _] = presented(&gfx, [30, 1]);
        assert!(
            b > r.saturating_add(80),
            "{setup:?}: empty pixel r {r} b {b}"
        );
    }
}

/// A custom pass into the open HDR scene reads the colours drawn before it while it draws
/// over them, with and without MSAA; outside the HDR scene there is nothing to read.
#[test]
fn custom_pass_reads_the_hdr_scene_drawn_so_far() {
    for setup in READING_SETUPS {
        let Some((mut gfx, mut frame)) = scene_to_read(setup) else {
            return;
        };
        let hdr = setup.1;
        frame.custom(&mut gfx, |pass| {
            let Some(scene) = pass.sampled_scene() else {
                assert!(!hdr, "{setup:?}: the open HDR scene can be read");
                return;
            };
            assert!(hdr, "{setup:?}: only the HDR scene can be read");
            let size = scene.texture().size();
            assert_eq!([size.width, size.height], pass.size(), "{setup:?}");
            // Red and green change places: the green quad turns red.
            let source = "@fragment fn fs_main(@builtin(position) p: vec4<f32>)
                -> @location(0) vec4<f32> {
                return textureLoad(src, vec2<i32>(p.xy), 0).grba;
            }";
            show_in_pass(pass, &scene, source);
        });
        gfx.present(frame);
        let [r, g, ..] = presented(&gfx, [16, 16]);
        if hdr {
            assert!(
                r > g.saturating_add(80),
                "{setup:?}: mesh pixel r {r} g {g}"
            );
        } else {
            assert!(
                g > r.saturating_add(80),
                "{setup:?}: mesh pixel r {r} g {g}"
            );
        }
    }
}

/// A scene effect that notes whether it was given the depth, and reads it or not.
struct DepthProbe {
    reads: bool,
    given: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl crate::PostEffect for DepthProbe {
    fn apply(&mut self, pass: &mut crate::PostPass<'_>) {
        let given = pass.depth.is_some();
        self.given
            .store(given, std::sync::atomic::Ordering::Relaxed);
    }

    fn uses_depth(&self) -> bool {
        self.reads
    }
}

/// A multisampled depth buffer is copied for the scene effects only when one of them reads it.
#[test]
fn multisampled_depth_is_copied_only_for_an_effect_that_reads_it() {
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        ..Default::default()
    };
    for reads in [true, false] {
        let Some(gpu) = gpu() else {
            return;
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [16, 16], &config);
        // GL gives the scene effects no depth at all.
        if gfx.adapter_info().backend == wgpu::Backend::Gl {
            return;
        }
        let given = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(!reads));
        let probe = DepthProbe {
            reads,
            given: given.clone(),
        };
        gfx.add_post_effect(crate::PostStage::Scene, probe);
        let quad = lit_quad(&mut gfx);
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
        drop(painter);
        gfx.present(frame);
        let given = given.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            given, reads,
            "depth given to an effect that reads it: {reads}"
        );
    }
}

/// The scene effects read a multisampled depth buffer through a copy of its first sample, in
/// the same convention as the buffer itself; with stencil, through its depth only.
#[test]
fn multisampled_depth_resolves_for_the_scene_effects() {
    let Some((device, queue)) = device() else {
        return;
    };
    // `Graphics` resolves no multisampled depth on GL (`msaa_depth_bindable`).
    if on_gl() {
        return;
    }
    let size = [4, 4];
    for format in [
        wgpu::TextureFormat::Depth32Float,
        wgpu::TextureFormat::Depth24PlusStencil8,
    ] {
        let (_, depth) =
            crate::graphics::make_attachments(&device, size, FORMAT, 4, Some(format), true);
        let depth = depth.expect("depth format is set");
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test.depth.clear"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.25),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: format.has_stencil_aspect().then_some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0),
                    store: wgpu::StoreOp::Store,
                }),
            }),
            ..Default::default()
        }));
        let mut resolve = crate::scene_depth::DepthResolve::new(&device);
        let copy = resolve
            .run(&device, &mut encoder, &depth, size, &PassTimer::default())
            .clone();

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&copy),
            }],
        });
        let (tex, view) = target(&device, size);
        full_screen(
            &device,
            &mut encoder,
            &view,
            "@group(0) @binding(0) var depth: texture_2d<f32>;
            @fragment fn fs_main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
                return vec4<f32>(select(0.0, 1.0, abs(textureLoad(depth, vec2<i32>(p.xy), 0).x - 0.25) < 0.001));
            }",
            Some((&bgl, &bg)),
        );
        let pixels = read_back(&device, &queue, encoder, &tex, size);
        assert!(
            pixels.iter().all(|&b| b == 255),
            "{format:?} depth read back as 0.25: {pixels:?}"
        );
    }
}

/// With MSAA, vector content composites into the multisampled texture: a later painter pass
/// (which loads that texture and resolves it over the target) keeps it instead of resolving
/// the pre-vector contents over it.
#[cfg(feature = "vector")]
#[test]
fn msaa_vector_composite_survives_a_later_resolve() {
    use vello::kurbo::{Affine, Rect};
    use vello::peniko::{Color as VelloColor, Fill};

    let Some((device, queue)) = device() else {
        return;
    };
    let size = [8, 8];
    let (tex, view) = target(&device, size);
    let (msaa, _) = crate::graphics::make_attachments(&device, size, FORMAT, 4, None, false);
    let targets = Targets {
        color: msaa.as_ref().expect("4 samples make an MSAA texture"),
        resolve: Some(&view),
        depth: None,
    };
    let mut vector = crate::vector::VectorPass::new(&device, FORMAT, 4, size[0], size[1]);
    let red = VelloColor::from_rgba8(255, 0, 0, 255);
    vector.scene().fill(
        Fill::NonZero,
        Affine::IDENTITY,
        red,
        None,
        &Rect::new(0.0, 0.0, 4.0, 8.0),
    );

    let mut encoder = device.create_command_encoder(&Default::default());
    let blue = wgpu::Color {
        r: 0.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    };
    let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Clear(blue)))],
        ..Default::default()
    });
    vector.render_and_composite(
        &device,
        &queue,
        &mut encoder,
        &targets,
        &PassTimer::default(),
    );
    // A later painter pass: loads the MSAA texture and resolves it over the target.
    let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Load))],
        ..Default::default()
    });
    let pixels = read_back(&device, &queue, encoder, &tex, size);

    let pixel = |x: usize, y: usize| {
        let i = (y * size[0] as usize + x) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    assert_pixel(pixel(1, 4), [255, 0, 0, 255]);
    assert_pixel(pixel(6, 4), [0, 0, 255, 255]);
}

/// The pass timer hands out timestamp writes for the passes of a frame and reads them back
/// in order, also when the frame goes out in two submits, without measuring the frames in
/// between.
#[test]
fn pass_timer_reads_back_the_passes_of_a_frame() {
    let Some((device, queue)) = device() else {
        return;
    };
    // GL's timestamps put every pass at the start of the frame: only the durations tell.
    let ordered = !on_gl();
    let mut timer = PassTimer::default();
    if !timer.set_enabled(&device, true) {
        // No timestamp queries on this adapter.
        return;
    }
    let (_texture, view) = target(&device, [4, 4]);
    timer.begin_frame();
    let mut encoder = device.create_command_encoder(&Default::default());
    for label in ["first", "second"] {
        if label == "second" {
            // A frame with two painters submits what the first recorded: the readings of
            // those passes are resolved in a later submit. Were that not valid, wgpu would
            // panic at the submit.
            let next = device.create_command_encoder(&Default::default());
            queue.submit([std::mem::replace(&mut encoder, next).finish()]);
        }
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations::default(),
            })],
            timestamp_writes: timer.writes(label),
            ..Default::default()
        }));
    }
    timer.end_frame(&mut encoder);
    queue.submit([encoder.finish()]);

    // While the readings are on their way, the next frame is not measured.
    timer.begin_frame();
    assert!(timer.writes("unmeasured").is_none());

    let mut timings = None;
    for _ in 0..2000 {
        timer.collect(&device, &queue);
        timings = timer.take();
        if timings.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let timings = timings.expect("the readings come back");
    let labels: Vec<_> = timings.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, ["first", "second"]);
    assert_eq!(timings[0].start_ms, 0.0);
    assert!(
        !ordered || timings[1].start_ms >= timings[0].duration_ms,
        "{timings:?}"
    );

    // And the frame after that is measured again.
    timer.begin_frame();
    assert!(timer.writes("measured").is_some());
}

/// The pixel at `at` of the frame a headless `gfx` presented last.
fn presented(gfx: &crate::Graphics, at: [u32; 2]) -> [u8; 4] {
    let (width, height) = gfx.window_size();
    let pixels = gfx.read_output().expect("a headless Graphics");
    assert_eq!(pixels.len(), (width * height * 4) as usize);
    let i = ((at[1] * width + at[0]) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

/// Without a window a frame goes through the same flow into the output texture: the clear
/// colour, then what the painter drew. A resize replaces the texture.
#[test]
fn headless_graphics_draws_frames_into_its_output_texture() {
    let Some(gpu) = gpu() else {
        return;
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 16], &crate::GraphicsConfig::default());
    gfx.clear_color = [0.0, 0.0, 1.0, 1.0];
    for size in [[32, 16], [16, 8]] {
        gfx.resize(size[0], size[1]);
        assert_eq!(gfx.window_size(), (size[0], size[1]));
        let mut frame = gfx.begin_frame().expect("a headless frame");
        frame
            .painter(&mut gfx)
            .rect([0.0, 0.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0]);
        gfx.present(frame);
        assert_pixel(presented(&gfx, [1, 1]), [255, 0, 0, 255]);
        assert_pixel(
            presented(&gfx, [size[0] - 2, size[1] - 2]),
            [0, 0, 255, 255],
        );
    }

    // A screenshot is that texture.
    let path = std::env::temp_dir().join(format!("toolkit-headless-{}.png", std::process::id()));
    gfx.request_screenshot(&path);
    let frame = gfx.begin_frame().expect("a headless frame");
    gfx.present(frame);
    assert!(path.exists(), "no screenshot at {}", path.display());
    let _ = std::fs::remove_file(&path);
}

/// `pixel_scale` draws into a canvas of `window / scale` that follows the window: after a
/// resize `Graphics::size` (the drawing size) reports the new window divided by the scale,
/// while `window_size` stays the full window.
#[test]
fn pixel_scale_canvas_follows_the_window() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig::default().with_pixel_scale(2);
    let mut gfx = crate::Graphics::offscreen(gpu, [64, 40], &config);
    assert_eq!(gfx.size(), (32, 20), "the canvas is window / scale");
    assert_eq!(gfx.window_size(), (64, 40));
    gfx.resize(80, 60);
    assert_eq!(gfx.size(), (40, 30), "the canvas follows the window");
    assert_eq!(gfx.window_size(), (80, 60));
}

/// In a window that `pixel_scale` does not divide, each canvas pixel still covers the same
/// number of window pixels, and the remainder is border. Window positions map to the canvas
/// pixel that is drawn there. A fixed virtual resolution has no effect.
#[test]
fn pixel_scale_keeps_pixels_even_and_maps_window_positions() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig::default()
        .with_pixel_scale(2)
        .with_virtual_resolution((8, 8))
        .with_border_color(Color::BLUE);
    let mut gfx = crate::Graphics::offscreen(gpu, [65, 41], &config);
    let rect = gfx.canvas_rect().expect("the scaled canvas has a place");
    assert_eq!((rect.origin, rect.size), ([0.0, 0.0], [64.0, 40.0]));
    assert_eq!(rect.window_to_canvas([32, 20], [40.0, 10.0]), [20.0, 5.0]);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    frame
        .painter(&mut gfx)
        .rect([20.0, 5.0], [1.0, 1.0], [1.0, 0.0, 0.0, 1.0]);
    gfx.present(frame);

    for at in [[40, 10], [41, 11]] {
        assert_pixel(presented(&gfx, at), [255, 0, 0, 255]);
    }
    for at in [[39, 10], [42, 10], [40, 9], [40, 12]] {
        assert_pixel(presented(&gfx, at), [0, 0, 0, 255]);
    }
    assert_pixel(presented(&gfx, [64, 40]), [0, 0, 255, 255]);
}

/// Window-stage effects read the canvas after it is scaled to the window, also with
/// `pixel_scale`: their input has the size of the window.
#[test]
fn pixel_scale_gives_window_effects_a_window_sized_input() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig::default().with_pixel_scale(2);
    let mut gfx = crate::Graphics::offscreen(gpu, [64, 40], &config);
    let wgsl = "@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
        let same = all(textureDimensions(input_tex) == vec2<u32>(64u, 40u));
        return select(vec4<f32>(1.0, 0.0, 0.0, 1.0), vec4<f32>(0.0, 1.0, 0.0, 1.0), same);
    }";
    let effect = crate::ShaderEffect::new(&gfx, "input size", wgsl);
    gfx.add_post_effect(crate::PostStage::Window, effect);

    let frame = gfx.begin_frame().expect("a headless frame");
    gfx.present(frame);
    assert_pixel(presented(&gfx, [32, 20]), [0, 255, 0, 255]);
}

/// A mesh quad of 2 x 2 units facing the default camera (at z = 5, looking down -z) and the
/// default light, which leaves its tint as it is.
fn lit_quad(gfx: &mut crate::Graphics) -> crate::MeshId {
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]| crate::MeshVertex::new([x, y, 0.0], [0.4, 0.8, 0.6]));
    gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3])
}

/// The 3D path of a frame, headless: a mesh into the multisampled HDR scene with depth, the
/// tonemap, then 2D content on top of it.
#[test]
fn headless_graphics_draws_the_hdr_scene_under_the_painter() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    assert_eq!(gfx.scene_format(), crate::hdr::HDR_FORMAT, "HDR is on");
    let quad = lit_quad(&mut gfx);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut painter = frame.painter(&mut gfx);
    painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
    painter.rect([0.0, 0.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0]);
    drop(painter);
    gfx.present(frame);

    // The mesh, tonemapped: green and nothing else. The corner beside it keeps the clear
    // colour, but for the little bloom that reaches it.
    let [r, g, b, a] = presented(&gfx, [16, 16]);
    assert!(
        g > 150 && r < 60 && b < 60 && a == 255,
        "mesh pixel {:?}",
        [r, g, b, a]
    );
    let [r, g, b, a] = presented(&gfx, [30, 1]);
    assert!(
        g < 30 && r == 0 && b == 0 && a == 255,
        "clear pixel {:?}",
        [r, g, b, a]
    );
    assert_pixel(presented(&gfx, [1, 1]), [255, 0, 0, 255]);
}

/// Multisampled without HDR, the passes of a flush draw into the MSAA texture and its samples
/// are resolved once after the last of them: a mesh, a custom pass on a layer and 2D content
/// all reach the picture, in their order.
#[test]
fn multisampled_passes_of_a_flush_are_resolved_together() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    let quad = lit_quad(&mut gfx);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut painter = frame.painter(&mut gfx);
    painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
    painter.rect([0.0, 0.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0]);
    drop(painter);
    gfx.present(frame);
    let [r, g, b, a] = presented(&gfx, [16, 16]);
    assert!(
        g > 100 && r < 60 && b < 60 && a == 255,
        "mesh pixel {:?}",
        [r, g, b, a]
    );
    assert_pixel(presented(&gfx, [1, 1]), [255, 0, 0, 255]);

    // A custom pass under the 2D content paints over the mesh; the painter resolves for it.
    let resolved_by_the_pass = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let seen = resolved_by_the_pass.clone();
    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut painter = frame.painter(&mut gfx);
    painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
    painter.custom(-1, move |pass| {
        let resolves = pass.resolve_target.is_some();
        seen.store(resolves, std::sync::atomic::Ordering::Relaxed);
        drop(pass.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("test.custom"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: pass.view,
                depth_slice: None,
                resolve_target: pass.resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLUE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
    });
    painter.rect([0.0, 0.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0]);
    drop(painter);
    gfx.present(frame);
    assert!(
        !resolved_by_the_pass.load(std::sync::atomic::Ordering::Relaxed),
        "a pass on a layer leaves the resolve to the painter"
    );
    assert_pixel(presented(&gfx, [16, 16]), [0, 0, 255, 255]);
    assert_pixel(presented(&gfx, [1, 1]), [255, 0, 0, 255]);
}

/// With a virtual resolution the canvas is scaled onto the output texture, with the border
/// colour around it.
#[test]
fn headless_graphics_scales_the_canvas_onto_its_output_texture() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        virtual_resolution: Some((8, 8)),
        border_color: Color::rgb(0.0, 1.0, 0.0),
        ..Default::default()
    };
    // Integer scaling: the 8 x 8 canvas at 2x, centred, with 8 pixels of border left and right.
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 16], &config);
    gfx.clear_color = [0.0, 0.0, 1.0, 1.0];
    let mut frame = gfx.begin_frame().expect("a headless frame");
    frame
        .painter(&mut gfx)
        .rect([0.0, 0.0], [4.0, 4.0], [1.0, 0.0, 0.0, 1.0]);
    gfx.present(frame);

    assert_pixel(presented(&gfx, [2, 8]), [0, 255, 0, 255]);
    assert_pixel(presented(&gfx, [10, 2]), [255, 0, 0, 255]);
    assert_pixel(presented(&gfx, [22, 14]), [0, 0, 255, 255]);
}

/// Shows the texel of its texture that lies under each pixel: a window into a scene view.
const PORTAL_WGSL: &str = "
@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureLoad(mesh_texture, vec2<i32>(in.clip.xy), 0);
}
";

/// One frame with a scene view: a red quad left of the centre, then a view of a green wall
/// 100 units away, then a quad in the centre that shows the view. Returns the pixels at the
/// red quad, the centre and a corner.
///
/// The red quad is recorded before the view is drawn and the portal after it, so each fails
/// to show where it should if the view's camera or instances leak into the frame's.
fn draw_through_scene_view(config: &crate::GraphicsConfig) -> Option<[[u8; 4]; 3]> {
    let mut gfx = crate::Graphics::offscreen(gpu()?, [32, 32], config);
    let quad = lit_quad(&mut gfx);
    let portal = crate::MaterialDesc::new("test.portal", PORTAL_WGSL).with_texture();
    let portal = gfx.create_material(&portal);
    let view = gfx.create_scene_view(8, 8);
    assert!(gfx.resize_scene_view(view, 32, 32), "the view exists");
    assert_eq!(gfx.scene_view_size(view), Some((32, 32)));
    let place = |at: [f32; 3], scale: f32| {
        let scale = crate::transform::scale([scale; 3]);
        crate::transform::mul(&crate::transform::translation(at), &scale)
    };
    let (red, green) = ([1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    frame
        .painter(&mut gfx)
        .mesh(quad, place([-2.0, 0.0, 0.0], 0.5), red);
    let mut there = gfx.camera3d;
    there.eye[0] += 100.0;
    there.target[0] += 100.0;
    let mut scene = frame.scene_view(&mut gfx, view, &there);
    scene.mesh(quad, place([100.0, 0.0, 0.0], 4.0), green);
    // Skipped, with an error in the log: a view cannot show itself.
    let behind = crate::MeshInstance::new(place([100.0, 0.0, -1.0], 4.0), [1.0; 4]);
    scene.mesh_textured(quad, behind, portal, view.texture());
    drop(scene);
    let instance = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4]);
    frame
        .painter(&mut gfx)
        .mesh_textured(quad, instance, portal, view.texture());
    gfx.present(frame);

    let pixels = [[5, 16], [16, 16], [30, 1]].map(|at| presented(&gfx, at));
    assert!(gfx.remove_scene_view(view));
    assert!(!gfx.remove_scene_view(view), "removed once");
    assert!(!gfx.resize_scene_view(view, 8, 8), "no view to resize");
    Some(pixels)
}

/// A scene view shows what its own camera sees, where a mesh of the scene samples it, and
/// leaves the rest of the frame as it was.
#[test]
fn scene_view_shows_another_camera_in_the_scene() {
    let Some([left, centre, corner]) = draw_through_scene_view(&crate::GraphicsConfig::default())
    else {
        return;
    };
    assert_pixel(left, [255, 0, 0, 255]);
    assert_pixel(centre, [0, 255, 0, 255]);
    assert_pixel(corner, [0, 0, 0, 255]);
}

/// The same with depth, MSAA and HDR: the view holds the light before the tonemap, and the
/// scene tonemaps it with everything else.
#[test]
fn scene_view_shows_another_camera_in_the_hdr_scene() {
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        ..Default::default()
    };
    let Some([left, centre, corner]) = draw_through_scene_view(&config) else {
        return;
    };
    let [r, g, b, _] = left;
    assert!(r > 150 && g < 60 && b < 60, "red quad {left:?}");
    let [r, g, b, _] = centre;
    assert!(g > 150 && r < 60 && b < 60, "portal {centre:?}");
    let [r, g, b, _] = corner;
    assert!(r < 30 && g < 30 && b < 30, "clear colour {corner:?}");
}

/// A view without meshes is cleared to the colour its painter names, and its samples are
/// resolved all the same.
#[test]
fn scene_view_clears_to_its_own_colour() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    let quad = lit_quad(&mut gfx);
    let portal = crate::MaterialDesc::new("test.portal", PORTAL_WGSL).with_texture();
    let portal = gfx.create_material(&portal);
    let view = gfx.create_scene_view(32, 32);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    let camera = gfx.camera3d;
    frame
        .scene_view(&mut gfx, view, &camera)
        .clear([0.0, 0.0, 1.0, 1.0]);
    let instance = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4]);
    frame
        .painter(&mut gfx)
        .mesh_textured(quad, instance, portal, view.texture());
    gfx.present(frame);
    assert_pixel(presented(&gfx, [16, 16]), [0, 0, 255, 255]);
    assert_pixel(presented(&gfx, [30, 1]), [0, 0, 0, 255]);
}

/// A line in the 3D scene shows where no mesh is in front of it, with and without MSAA and in
/// the HDR scene.
#[test]
fn line_3d_is_drawn_through_the_camera_and_hidden_by_nearer_meshes() {
    for (msaa_samples, hdr) in [(1, false), (4, false), (4, true)] {
        let Some(gpu) = gpu() else {
            return;
        };
        let config = crate::GraphicsConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            msaa_samples,
            hdr,
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
        let quad = lit_quad(&mut gfx);
        // How many pixels of column `x` the red line shows in.
        let red_in = |gfx: &crate::Graphics, x: u32| {
            let reds = (0..32).filter(|&y| {
                let [r, g, b, _] = presented(gfx, [x, y]);
                r > g.max(b).saturating_add(80)
            });
            reds.count()
        };

        // Across the view at eye level, with nothing else: a pixel or two in every column.
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.line_3d([-9.0, 0.0, 0.0], [9.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0]);
        drop(painter);
        gfx.present(frame);
        let setup = (msaa_samples, hdr);
        for x in [2, 16, 29] {
            assert!((1..=2).contains(&red_in(&gfx, x)), "{setup:?}: column {x}");
        }

        // A green quad a step nearer hides its middle.
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.line_3d([-9.0, 0.0, 0.0], [9.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0]);
        let nearer = crate::transform::translation([0.0, 0.0, 1.0]);
        painter.mesh(quad, nearer, [0.0, 1.0, 0.0, 1.0]);
        drop(painter);
        gfx.present(frame);
        assert_eq!(red_in(&gfx, 16), 0, "{setup:?}: hidden behind the quad");
        assert!(red_in(&gfx, 2) >= 1, "{setup:?}: seen beside the quad");

        // Two painters in a frame: each one's lines stay where they were drawn.
        let mut frame = gfx.begin_frame().expect("a headless frame");
        for y in [0.5, -0.5] {
            let mut painter = frame.painter(&mut gfx);
            painter.line_3d([-9.0, y, 0.0], [9.0, y, 0.0], [1.0, 0.0, 0.0, 1.0]);
        }
        gfx.present(frame);
        let reds: Vec<_> = (0..32)
            .filter(|&y| {
                let [r, g, b, _] = presented(&gfx, [16, y]);
                r > g.max(b).saturating_add(80)
            })
            .collect();
        let (first, last) = (reds[0], reds[reds.len() - 1]);
        assert!(first < 16 && last >= 16, "{setup:?}: both lines: {reds:?}");
    }
}

/// Replacing the pixels of a texture, as a hot-reload does, keeps what they are: values stay
/// values and colours stay colours.
#[test]
fn replaced_texture_keeps_its_kind_of_pixels() {
    let Some((device, queue)) = device() else {
        return;
    };
    let mut textures = TextureRegistry::new(&device, &queue);
    let pixel = [128, 128, 255, 255];
    let format = |textures: &TextureRegistry, id| {
        let texture = textures.get(id).expect("the texture exists");
        texture.texture.format()
    };
    for (linear, expected) in [
        (true, wgpu::TextureFormat::Rgba8Unorm),
        (false, wgpu::TextureFormat::Rgba8UnormSrgb),
    ] {
        let id = textures.create_from_rgba_as((&device, &queue), [1, 1], &pixel, None, linear);
        assert_eq!(format(&textures, id), expected);
        textures.replace(&device, &queue, id, 2, 2, &pixel.repeat(4), None);
        assert_eq!(format(&textures, id), expected);
        assert_eq!(textures.get(id).map(|t| t.size), Some([2, 2]));
    }
}

/// The physically based material: a smooth metal mirrors a light that shines in from the
/// side away from the eye and stays dark, where rough paint spreads it; the surface map's
/// metallic and roughness scale the factors, and its occlusion shuts out the ambient light,
/// which a metal mirrors rather than going black.
#[test]
fn pbr_material_mirrors_metal_spreads_paint_and_reads_its_surface_map() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]: [f32; 2]| {
        crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]).with_uv([x * 0.5 + 0.5, 0.5 - y * 0.5])
    });
    let quad = gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]);
    let pbr = gfx.create_material(&crate::MaterialDesc::pbr());
    let with_map = |gfx: &mut crate::Graphics, orm: Option<[u8; 4]>| {
        let texture = gfx.create_texture_rgba(1, 1, &[255; 4], None);
        let map = orm.map(|texel| gfx.create_texture_rgba_linear(1, 1, &texel, None));
        gfx.set_surface_map(texture, map);
        texture
    };
    let plain = with_map(&mut gfx, None);
    let not_metal = with_map(&mut gfx, Some([255, 255, 0, 255]));
    let shut_in = with_map(&mut gfx, Some([0, 255, 255, 255]));

    // How bright the white quad is with `texture`, metallic and roughness factors, under a
    // directional light from `side` (none for `None`) and an ambient light of `ambient`.
    let lit = |gfx: &mut crate::Graphics,
               texture,
               (metallic, roughness): (f32, f32),
               side: Option<[f32; 3]>,
               ambient: f32| {
        gfx.lights = crate::Lights {
            ambient: Color::WHITE,
            ambient_intensity: ambient,
            directional: side.map(|direction| crate::DirectionalLight {
                direction,
                color: Color::WHITE,
                intensity: 1.0,
                shadow: None,
            }),
            ..Default::default()
        };
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let instance = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4])
            .with_pbr(metallic, roughness);
        frame
            .painter(gfx)
            .mesh_textured(quad, instance, pbr, texture);
        gfx.present(frame);
        presented(gfx, [16, 16])[0]
    };
    let aside = Some([1.0, 0.0, 1.0]);
    let head_on = Some([0.0, 0.0, 1.0]);

    let paint = lit(&mut gfx, plain, (0.0, 1.0), aside, 0.0);
    let metal_aside = lit(&mut gfx, plain, (1.0, 0.2), aside, 0.0);
    let metal_head_on = lit(&mut gfx, plain, (1.0, 0.2), head_on, 0.0);
    assert!(paint > 150, "paint spreads light from the side: {paint}");
    // Only the tail of its highlight reaches the eye: about 2% of the light, 39 in sRGB.
    assert!(
        metal_aside < paint / 3,
        "a smooth metal mirrors it away: {metal_aside} vs paint {paint}"
    );
    assert!(
        metal_head_on > 200,
        "and mirrors it back head-on: {metal_head_on}"
    );

    let unmetal = lit(&mut gfx, not_metal, (1.0, 1.0), aside, 0.0);
    assert!(
        unmetal.abs_diff(paint) <= 3,
        "metallic 0 in the map: paint, {unmetal} vs {paint}"
    );

    let metal_ambient = lit(&mut gfx, plain, (1.0, 0.2), None, 1.0);
    let shut = lit(&mut gfx, shut_in, (1.0, 0.2), None, 1.0);
    assert!(
        metal_ambient > 150,
        "a metal mirrors the ambient light: {metal_ambient}"
    );
    assert_eq!(shut, 0, "occlusion 0 in the map shuts it out");

    // A map paired after the texture was drawn takes over.
    let dark = gfx.create_texture_rgba_linear(1, 1, &[0, 255, 255, 255], None);
    gfx.set_surface_map(plain, Some(dark));
    assert_eq!(
        lit(&mut gfx, plain, (1.0, 0.2), None, 1.0),
        0,
        "the new map counts"
    );
}

/// A physically based surface with subsurface scattering glows lit from behind where its far
/// side is in the light, not behind something that shadows it, and its diffuse light wraps a
/// little past the shadow line, as much under a shadow-casting light as under one without;
/// without scattering it stays dark in both. Lit head-on it is as bright as without.
#[test]
fn subsurface_scattering_lets_light_through_and_around_the_shadow_line() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices =
        corners.map(|[x, y]: [f32; 2]| crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]));
    let quad = gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]);
    let pbr = gfx.create_material(&crate::MaterialDesc::pbr());

    // How bright the white quad facing the camera is under a directional light towards
    // `direction`, casting shadows if `shadowed`, scattering `distance` deep, with a big card a
    // unit behind it if `blocked`.
    let lit = |gfx: &mut crate::Graphics,
               (direction, shadowed): ([f32; 3], bool),
               distance: f32,
               blocked: bool| {
        gfx.lights = crate::Lights {
            ambient: Color::BLACK,
            directional: Some(crate::DirectionalLight {
                direction,
                color: Color::WHITE,
                intensity: 1.0,
                shadow: shadowed.then_some(crate::DirectionalShadow::new([0.0, 0.0, 0.0], 4.0)),
            }),
            ..Default::default()
        };
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut p = frame.painter(gfx);
        // `with_pbr` after `with_subsurface` keeps the scattering.
        let instance = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4])
            .with_subsurface(distance)
            .with_pbr(0.0, 1.0);
        p.mesh_ex(quad, instance, pbr);
        if blocked {
            let card = crate::transform::mul(
                &crate::transform::translation([0.0, 0.0, -1.0]),
                &crate::transform::scale([3.0, 3.0, 1.0]),
            );
            p.mesh_ex(
                quad,
                crate::MeshInstance::new(card, [1.0; 4]).with_pbr(0.0, 1.0),
                pbr,
            );
        }
        drop(p);
        gfx.present(frame);
        presented(gfx, [16, 16])[0]
    };
    let behind = ([0.0, 0.0, -1.0], true);
    let [opaque, through, blocked] = [(0.0, false), (0.2, false), (0.2, true)]
        .map(|(distance, card)| lit(&mut gfx, behind, distance, card));
    assert!(
        opaque < 5,
        "without scattering no light comes through: {opaque}"
    );
    assert!(through > 150, "lit from behind, it glows: {through}");
    assert!(blocked < 20, "not behind a card in the light: {blocked}");

    // Just past the shadow line, from the side and a little behind. The surface's own shadow
    // must not take the wrapped light.
    let past = [1.0, 0.0, -0.2];
    let [dark, wrapped] = [0.0, 0.2].map(|distance| lit(&mut gfx, (past, true), distance, false));
    let unshadowed = lit(&mut gfx, (past, false), 0.2, false);
    assert!(
        dark < 5 && wrapped > 60,
        "scattered light wraps past it: {dark} vs {wrapped}"
    );
    assert!(
        wrapped.abs_diff(unshadowed) <= 6,
        "as much under a shadow-casting light: {wrapped} vs {unshadowed}"
    );

    // Head-on, scattering takes nothing from the lit side.
    let head_on = ([0.0, 0.0, 1.0], true);
    let [plain, scattering] = [0.0, 0.2].map(|distance| lit(&mut gfx, head_on, distance, false));
    assert!(
        plain > 150 && plain.abs_diff(scattering) <= 3,
        "lit head-on: {plain} without, {scattering} with scattering"
    );
}

/// An environment lights the physically based material from where it is bright: a white one
/// as an ambient light of its brightness does, a sky from above and not from below, and an
/// image along the directions it shows, its middle along -z; a mirror reflects it.
#[test]
fn environment_lights_and_mirrors_from_where_it_is_bright() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    // Quads facing the camera, lit as if they faced `normal`.
    let mut quad = |normal: [f32; 3]| {
        let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
        let vertices = corners.map(|[x, y]: [f32; 2]| crate::MeshVertex::new([x, y, 0.0], normal));
        gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3])
    };
    let [front, back, up, down] = [
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
    ]
    .map(&mut quad);
    let pbr = gfx.create_material(&crate::MaterialDesc::pbr());

    // The colour of a white quad `mesh` of `metallic` and `roughness` under `lights`, without a
    // directional light.
    let lit = |gfx: &mut crate::Graphics,
               mesh,
               (metallic, roughness): (f32, f32),
               lights: crate::Lights| {
        gfx.lights = crate::Lights {
            directional: None,
            ..lights
        };
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let instance = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4])
            .with_pbr(metallic, roughness);
        frame.painter(gfx).mesh_ex(mesh, instance, pbr);
        gfx.present(frame);
        presented(gfx, [16, 16])
    };
    let white_sky = crate::Sky {
        zenith: Color::WHITE,
        horizon: Color::WHITE,
        ground: Color::WHITE,
        ..Default::default()
    };
    for surface in [(0.0, 1.0), (1.0, 0.2)] {
        let ambient = crate::Lights {
            ambient: Color::WHITE,
            ambient_intensity: 0.5,
            ..Default::default()
        };
        let surrounded = crate::Lights {
            ambient: Color::BLACK,
            sky: Some(white_sky),
            environment: Some(crate::Environment::sky().with_intensity(0.5)),
            ..Default::default()
        };
        let [a, e] = [ambient, surrounded].map(|lights| lit(&mut gfx, front, surface, lights)[0]);
        assert!(
            a > 100 && a.abs_diff(e) <= 3,
            "{surface:?}: ambient {a}, white environment {e}"
        );
    }

    let dark_below = crate::Lights {
        sky: Some(crate::Sky {
            horizon: Color::BLACK,
            ground: Color::BLACK,
            ..white_sky
        }),
        environment: Some(crate::Environment::sky()),
        ..Default::default()
    };
    let [above, below] =
        [up, down].map(|mesh| lit(&mut gfx, mesh, (0.0, 1.0), dark_below.clone())[0]);
    assert!(
        above > 150 && below < above / 4,
        "a sky lights from above: {above} up, {below} down"
    );

    // Blue around +z (the image's edges), red around -z (its middle). The other colour leaks in
    // a little where filtering blurs the image's coarse halves into each other: about a quarter
    // on a software rasteriser.
    let image = image::RgbImage::from_fn(8, 4, |x, _| {
        if (2..6).contains(&x) {
            image::Rgb([255, 0, 0])
        } else {
            image::Rgb([0, 0, 255])
        }
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("encoding a PNG");
    let id = gfx
        .load_environment_bytes(png.get_ref(), Some("test.environment"))
        .expect("an environment");
    let pictured = crate::Lights {
        environment: Some(crate::Environment::image(id)),
        ..Default::default()
    };
    for (mesh, surface, what) in [
        (front, (0.0, 1.0), "paint facing +z"),
        (front, (1.0, 0.0), "a mirror facing the camera"),
    ] {
        let [r, _, b, _] = lit(&mut gfx, mesh, surface, pictured.clone());
        assert!(b > 100 && r < b / 3, "{what} gets blue: {r} red, {b} blue");
    }
    let [r, _, b, _] = lit(&mut gfx, back, (0.0, 1.0), pictured);
    assert!(
        r > 100 && b < r / 3,
        "paint facing -z gets red: {r} red, {b} blue"
    );
}

/// A material with a normal map lights a fragment along the normal its texture's map gives:
/// red tilts it along the texture's `u`, green up the image, wherever the mesh is turned; a
/// texture without a map is lit along the mesh's own normal.
#[test]
fn normal_map_tilts_the_normal_along_the_axes_of_the_texture() {
    const MAPPED: &str = "@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
        return vec4<f32>(scene_light(in.world, mesh_mapped_normal(in)), 1.0);
    }";
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    // Facing the camera, `u` to the right and `v` down, as an image is.
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]: [f32; 2]| {
        crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]).with_uv([x * 0.5 + 0.5, 0.5 - y * 0.5])
    });
    let quad = gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]);
    let material = crate::MaterialDesc::new("test.mapped", MAPPED).with_normal_map();
    let material = gfx.create_material(&material);
    let texture_with = |gfx: &mut crate::Graphics, map: Option<[u8; 4]>| {
        let texture = gfx.create_texture_rgba(1, 1, &[255; 4], None);
        let map = map.map(|texel| gfx.create_texture_rgba_linear(1, 1, &texel, None));
        gfx.set_normal_map(texture, map);
        (texture, map)
    };
    let (plain, _) = texture_with(&mut gfx, None);
    let (right, _) = texture_with(&mut gfx, Some([255, 128, 128, 255]));
    let (up, up_map) = texture_with(&mut gfx, Some([128, 255, 128, 255]));

    // How bright the quad is, drawn with `texture` and `model`, under a light from `towards`.
    let lit = |gfx: &mut crate::Graphics, texture, model: crate::Mat4, towards: [f32; 3]| {
        gfx.lights = crate::Lights {
            ambient_intensity: 0.0,
            directional: Some(crate::DirectionalLight {
                direction: towards,
                color: Color::WHITE,
                intensity: 1.0,
                shadow: None,
            }),
            ..Default::default()
        };
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let instance = crate::MeshInstance::new(model, [1.0; 4]);
        frame
            .painter(gfx)
            .mesh_textured(quad, instance, material, texture);
        gfx.present(frame);
        presented(gfx, [16, 16])[0]
    };
    let upright = crate::transform::identity();
    let quarter_turn = crate::transform::rotation_z(std::f32::consts::FRAC_PI_2);
    const X: [f32; 3] = [1.0, 0.0, 0.0];
    const Y: [f32; 3] = [0.0, 1.0, 0.0];
    const Z: [f32; 3] = [0.0, 0.0, 1.0];
    let neg = |[x, y, z]: [f32; 3]| [-x, -y, -z];

    for (texture, model, towards, bright, what) in [
        (plain, upright, Z, true, "no map: the normal of the mesh"),
        (plain, upright, Y, false, "no map: nothing from above"),
        (right, upright, X, true, "red tilts along u"),
        (
            right,
            upright,
            neg(X),
            false,
            "red tilts along u, not against it",
        ),
        (right, upright, Z, false, "tilted all the way"),
        (up, upright, Y, true, "green tilts up the image"),
        (
            up,
            upright,
            neg(Y),
            false,
            "green tilts up the image, not down",
        ),
        (right, quarter_turn, Y, true, "u turns with the mesh"),
        (up, quarter_turn, neg(X), true, "and so does v"),
    ] {
        let seen = lit(&mut gfx, texture, model, towards);
        assert_eq!(seen > 235, bright, "{what}: {seen}");
        assert!(!(20..=235).contains(&seen), "{what}: {seen}");
    }

    // Without its map, the texture is lit like one that never had any.
    assert!(gfx.remove_texture(up_map.expect("it has a map")));
    assert!(lit(&mut gfx, up, upright, Y) < 20);
    assert!(lit(&mut gfx, up, upright, Z) > 235);
    gfx.set_normal_map(right, None);
    assert!(lit(&mut gfx, right, upright, Z) > 235);

    // A texel that tilts left beside one that tilts right, and the same mirrored: beside the
    // seam the two are blended as the values they are, so the one leans right as far as the
    // other leans left.
    let seam = |gfx: &mut crate::Graphics, reds: [u8; 2]| {
        let [left, right] = reds.map(|red| [red, 128, 255, 255]);
        let map = gfx.create_texture_rgba_linear(2, 1, &[left, right].concat(), None);
        // With the smaller level a texture of values gets, made as stored too.
        gfx.set_texture_filter(map, crate::TextureFilter::Smooth);
        gfx.set_normal_map(plain, Some(map));
    };
    seam(&mut gfx, [64, 192]);
    let leans_right = lit(&mut gfx, plain, upright, X);
    seam(&mut gfx, [192, 64]);
    let leans_left = lit(&mut gfx, plain, upright, neg(X));
    assert!((60..120).contains(&leans_right), "{leans_right}");
    assert!(
        leans_right.abs_diff(leans_left) < 12,
        "{leans_right} {leans_left}"
    );
}

/// A billboard faces a camera that looks at it from the side, where a quad in the xy plane is
/// seen edge-on; and one that reaches into the view from beside it is not left out.
#[test]
fn billboard_faces_the_camera_from_wherever_it_looks() {
    for (msaa_samples, hdr, ortho_height, shift) in [
        (1, false, None, [0.0, 0.0]),
        (4, true, None, [0.0, 0.0]),
        (1, false, Some(5.8), [0.0, 0.0]),
        (1, false, None, [0.0, 0.5]),
    ] {
        let setup = (msaa_samples, hdr, ortho_height, shift);
        let Some(gpu) = gpu() else {
            return;
        };
        let config = crate::GraphicsConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            msaa_samples,
            hdr,
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
        let quad = lit_quad(&mut gfx);
        let white = gfx.white_texture();
        // From the side: 5.8 units of the yz plane fill the 32 pixels, +z to the left. A lens
        // shift looks up, at `middle`, and leaves what is there as large as it was.
        let middle = [0.0, 5.0 * shift[1], 0.0];
        gfx.camera3d.eye = [5.0, 0.0, 0.0];
        gfx.camera3d.ortho_height = ortho_height;
        gfx.camera3d.shift = shift;
        let greens = |gfx: &crate::Graphics, columns: std::ops::Range<usize>| {
            let pixels = gfx.read_output().expect("a headless Graphics");
            let all = columns.flat_map(|x| (0..32).map(move |y| (y * 32 + x) * 4));
            let green =
                all.filter(|&i| pixels[i + 1] > pixels[i].max(pixels[i + 2]).saturating_add(80));
            green.count()
        };

        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
        drop(painter);
        gfx.present(frame);
        assert_eq!(greens(&gfx, 0..32), 0, "{setup:?}: the quad is edge-on");

        // 2 x 2 units are 11 pixels wide and high, and cover 12 x 12 pixel centres: a square,
        // also off the lens axis, where one that faced the eye would be a trapezoid.
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.billboard(white, middle, [2.0, 2.0], [0.0, 1.0, 0.0, 1.0]);
        drop(painter);
        gfx.present(frame);
        let pixels = gfx.read_output().expect("a headless Graphics");
        let is_green = |x: usize, y: usize| {
            let i = (y * 32 + x) * 4;
            pixels[i + 1] > pixels[i].max(pixels[i + 2]).saturating_add(80)
        };
        let rows = (0..32).map(|y| (0..32).filter(|&x| is_green(x, y)).count());
        let rows: Vec<_> = rows.filter(|&width| width > 0).collect();
        assert_eq!(rows, [12; 12], "{setup:?}");

        if shift != [0.0, 0.0] {
            continue;
        }
        // Its middle is 1.5 units left of the view, its right edge half a unit inside.
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.billboard(white, [0.0, 0.0, 4.4], [4.0, 4.0], [0.0, 1.0, 0.0, 1.0]);
        drop(painter);
        gfx.present(frame);
        let (edge, rest) = (greens(&gfx, 0..2), greens(&gfx, 6..32));
        assert!(
            edge >= 30 && rest == 0,
            "{setup:?}: {edge} at the edge, {rest} beyond"
        );
    }
}

/// A sky that is blue above, black at eye level and red below, without a sun.
fn test_sky() -> crate::Sky {
    crate::Sky {
        zenith: Color::rgb(0.0, 0.0, 1.0),
        horizon: Color::BLACK,
        ground: Color::rgb(1.0, 0.0, 0.0),
        sun_size: 0.0,
        sun_intensity: 0.0,
    }
}

/// The sky fills what no mesh covers, above and below the horizon, with any sample count, in
/// the HDR scene and with reversed depth; and the depth buffer stays as it was cleared.
#[test]
fn sky_shows_behind_the_meshes_and_leaves_the_depth_alone() {
    // Red where something was drawn (depth is cleared to 1), blue elsewhere.
    const DEPTH: &str = "@fragment fn fs_main(@builtin(position) p: vec4<f32>)
        -> @location(0) vec4<f32> {
        let near = textureLoad(src, vec2<i32>(p.xy), 0).x < 1.0;
        return select(vec4<f32>(0.0, 0.0, 1.0, 1.0), vec4<f32>(1.0, 0.0, 0.0, 1.0), near);
    }";
    for (msaa_samples, hdr, reversed_z) in [
        (1, false, false),
        (4, false, false),
        (4, true, false),
        (1, false, true),
        (4, true, true),
    ] {
        let setup = (msaa_samples, hdr, reversed_z);
        let Some(gpu) = gpu() else {
            return;
        };
        let config = crate::GraphicsConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            msaa_samples,
            hdr,
            reversed_z,
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
        gfx.lights.sky = Some(test_sky());
        let quad = lit_quad(&mut gfx);

        // The camera looks level: sky above the quad, ground below it.
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
        drop(painter);
        gfx.present(frame);
        let [r, g, b, _] = presented(&gfx, [16, 1]);
        assert!(
            b > r.max(g).saturating_add(80),
            "{setup:?}: above {r} {g} {b}"
        );
        let [r, g, b, _] = presented(&gfx, [16, 30]);
        assert!(
            r > g.max(b).saturating_add(80),
            "{setup:?}: below {r} {g} {b}"
        );
        let [r, g, b, _] = presented(&gfx, [16, 16]);
        assert!(
            g > r.max(b).saturating_add(80),
            "{setup:?}: mesh {r} {g} {b}"
        );

        if reversed_z || gfx.adapter_info().backend == wgpu::Backend::Gl {
            continue;
        }
        let mut frame = gfx.begin_frame().expect("a headless frame");
        frame.custom(&mut gfx, |pass| {
            let depth = pass.sampled_depth().expect("there is a depth buffer");
            show_in_pass(pass, &depth, DEPTH);
        });
        gfx.present(frame);
        for at in [[16, 1], [16, 16], [16, 30]] {
            let [r, _, b, _] = presented(&gfx, at);
            assert!(
                b > r.saturating_add(80),
                "{setup:?}: depth at {at:?}: {r} {b}"
            );
        }
    }
}

/// A scene view shows the sky too, over its clear colour.
#[test]
fn scene_view_shows_the_sky() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    gfx.lights.sky = Some(test_sky());
    let quad = lit_quad(&mut gfx);
    let portal = crate::MaterialDesc::new("test.portal", PORTAL_WGSL).with_texture();
    let portal = gfx.create_material(&portal);
    let view = gfx.create_scene_view(32, 32);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    // Looking up, so the whole view is sky.
    let mut camera = gfx.camera3d;
    camera.target = [0.0, 50.0, 0.0];
    frame
        .scene_view(&mut gfx, view, &camera)
        .clear([0.0, 1.0, 0.0, 1.0]);
    let instance = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4]);
    frame
        .painter(&mut gfx)
        .mesh_textured(quad, instance, portal, view.texture());
    gfx.present(frame);
    let [r, g, b, _] = presented(&gfx, [16, 16]);
    assert!(
        b > r.max(g).saturating_add(80),
        "the view's sky: {r} {g} {b}"
    );
    // The frame's own sky is seen through the frame's camera again.
    let [r, g, b, _] = presented(&gfx, [16, 30]);
    assert!(
        r > g.max(b).saturating_add(80),
        "the frame's ground: {r} {g} {b}"
    );
}

/// A scaled HDR scene is drawn on fewer pixels, with a depth of its own, and stretched onto
/// the painter's target, where 2D content keeps its size.
#[test]
fn scene_scale_draws_the_hdr_scene_smaller_and_stretches_it() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &config);
    gfx.set_scene_scale(0.5);
    assert_eq!(gfx.scene_size(), (32, 32));
    assert_eq!(gfx.size(), (64, 64));
    let quad = lit_quad(&mut gfx);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut size = [0; 2];
    frame.custom(&mut gfx, |pass| size = pass.size());
    assert_eq!(size, [32, 32], "a scene pass draws at the scene's size");
    let mut painter = frame.painter(&mut gfx);
    painter.mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
    painter.rect([0.0, 0.0], [8.0, 8.0], [1.0, 0.0, 0.0, 1.0]);
    drop(painter);
    // After the 2D content the scene is closed: this mesh draws at full size, against the
    // painter's own depth, which was cleared too.
    let left = crate::transform::translation([-2.2, 0.0, 0.0]);
    frame
        .painter(&mut gfx)
        .mesh(quad, left, [0.0, 0.0, 1.0, 1.0]);
    gfx.present(frame);

    let [r, g, b, _] = presented(&gfx, [32, 32]);
    assert!(g > 150 && r < 60 && b < 60, "the mesh {:?}", [r, g, b]);
    assert_pixel(presented(&gfx, [2, 2]), [255, 0, 0, 255]);
    assert_pixel(presented(&gfx, [9, 32]), [0, 0, 255, 255]);
    let [r, g, b, _] = presented(&gfx, [60, 3]);
    assert!(
        r < 30 && g < 30 && b < 30,
        "the clear colour {:?}",
        [r, g, b]
    );

    // Back at full size the scene shares the painter's depth again.
    gfx.set_scene_scale(1.0);
    assert_eq!(gfx.scene_size(), (64, 64));
    let mut frame = gfx.begin_frame().expect("a headless frame");
    frame
        .painter(&mut gfx)
        .mesh(quad, crate::transform::identity(), [0.0, 1.0, 0.0, 1.0]);
    gfx.present(frame);
    let [r, g, b, _] = presented(&gfx, [32, 32]);
    assert!(g > 150 && r < 60 && b < 60, "the mesh {:?}", [r, g, b]);
}

/// Lighting does not depend on the size the scene is drawn at: point lights, those in
/// clusters and one with a shadow, light the same places at half the scale.
#[test]
fn scene_scale_keeps_the_lights_where_they_are() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        msaa_samples: 4,
        hdr: true,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [128, 128], &config);
    gfx.tonemap.bloom_strength = 0.0;
    gfx.lights = crate::Lights {
        ambient_intensity: 0.02,
        directional: None,
        // A grid of lights in front of a wall, more than light everything: the rest are
        // looked up in their clusters.
        points: (0..20_u8)
            .map(|i| crate::PointLight {
                position: [
                    f32::from(i % 5) * 0.8 - 1.6,
                    f32::from(i / 5) * 0.9 - 1.35,
                    0.5,
                ],
                color: Color::hex([0xff_40_40, 0x40_ff_40, 0x40_40_ff][usize::from(i % 3)]),
                intensity: 2.0,
                range: 1.2,
                shadow: (i == 7).then(crate::PointShadow::default),
                cone: None,
            })
            .collect(),
        ..Default::default()
    };
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]| crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]));
    let quad = gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]);
    let wall = crate::transform::scale([3.0, 3.0, 1.0]);
    // Something between the wall and the light with the shadow.
    let post = crate::transform::mul(
        &crate::transform::translation([0.3, 0.0, 0.25]),
        &crate::transform::scale([0.1, 0.6, 1.0]),
    );

    // The mean colour of each 16 x 16 block of the picture at `scale`.
    let mut picture = |scale: f32| {
        gfx.set_scene_scale(scale);
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.mesh(quad, wall, [1.0; 4]);
        painter.mesh(quad, post, [1.0; 4]);
        drop(painter);
        gfx.present(frame);
        let pixels = gfx.read_output().expect("a headless Graphics");
        let mut blocks = vec![[0_u32; 3]; 64];
        for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let block = (i / 128 / 16) * 8 + (i % 128) / 16;
            for channel in 0..3 {
                blocks[block][channel] += u32::from(pixel[channel]);
            }
        }
        blocks
            .iter()
            .map(|sum| sum.map(|channel| channel / 256))
            .collect::<Vec<_>>()
    };
    let full = picture(1.0);
    let half = picture(0.5);
    let lit = full.iter().filter(|b| b.iter().any(|c| *c > 60)).count();
    assert!(lit > 20, "the lights reach the wall: {lit} blocks lit");
    let distinct: std::collections::HashSet<_> = full.iter().collect();
    assert!(
        distinct.len() > 20,
        "the lights differ: {} colours",
        distinct.len()
    );
    for (i, (full, half)) in full.iter().zip(&half).enumerate() {
        let apart = (0..3).map(|c| full[c].abs_diff(half[c])).max().unwrap_or(0);
        assert!(
            apart <= 12,
            "block {i}: {full:?} at full size, {half:?} at half"
        );
    }
}

/// An instance set draws its instances from its own buffer, among the queued meshes of other
/// materials and meshes; it can be replaced and removed, and a set out of view costs nothing.
#[test]
fn instance_set_draws_its_instances_until_it_is_removed() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &config);
    gfx.lights = crate::Lights {
        ambient_intensity: 1.0,
        directional: None,
        ..Default::default()
    };
    let quad = lit_quad(&mut gfx);
    let unlit = gfx.create_material(&crate::MaterialDesc::new(
        "unlit",
        "@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> { return in.color; }",
    ));
    // The camera is 5 away and sees about 2.9 to each side: quads of 0.5 at -2, 0 and 2.
    let at = |x: f32, color: [f32; 4]| {
        let model = crate::transform::mul(
            &crate::transform::translation([x, 0.0, 0.0]),
            &crate::transform::scale([0.5, 0.5, 0.5]),
        );
        crate::MeshInstance::new(model, color)
    };
    let (red, green, blue) = (
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
    );
    let set = gfx.create_instance_set(quad, unlit, &[at(-2.0, red), at(2.0, blue)]);
    let away = gfx.create_instance_set(quad, unlit, &[at(40.0, red), at(60.0, red)]);

    let draw = |gfx: &mut crate::Graphics, set: Option<crate::InstanceSetId>| {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(gfx);
        // A queued mesh of the same material and one of another, around the set.
        painter.mesh_ex(quad, at(0.0, green), unlit);
        if let Some(set) = set {
            painter.instances(set);
        }
        painter.instances(away);
        let top = crate::transform::mul(
            &crate::transform::translation([0.0, 2.0, 0.0]),
            &crate::transform::scale([0.5, 0.5, 0.5]),
        );
        painter.mesh(quad, top, [1.0; 4]);
        drop(painter);
        gfx.present(frame);
        // Left, middle, right, and above the middle.
        [[10, 32], [32, 32], [54, 32], [32, 10]].map(|at| presented(gfx, at))
    };
    let lit = |pixel: [u8; 4]| pixel[0] > 100 || pixel[1] > 100 || pixel[2] > 100;

    let [left, middle, right, top] = draw(&mut gfx, Some(set));
    assert_pixel(left, [255, 0, 0, 255]);
    assert_pixel(middle, [0, 255, 0, 255]);
    assert_pixel(right, [0, 0, 255, 255]);
    assert!(lit(top), "the default material's mesh {top:?}");

    // Other instances, and more of them than the buffer held.
    let more = [at(-2.0, blue), at(2.0, red), at(-1.0, blue), at(1.0, red)];
    assert!(gfx.update_instance_set(set, &more));
    let [left, middle, right, _] = draw(&mut gfx, Some(set));
    assert_pixel(left, [0, 0, 255, 255]);
    assert_pixel(middle, [0, 255, 0, 255]);
    assert_pixel(right, [255, 0, 0, 255]);

    // Not queued: not drawn. Removed: skipped.
    let [left, middle, ..] = draw(&mut gfx, None);
    assert!(!lit(left), "the set is not drawn {left:?}");
    assert_pixel(middle, [0, 255, 0, 255]);
    assert!(gfx.remove_instance_set(set));
    assert!(!gfx.remove_instance_set(set));
    assert!(!gfx.update_instance_set(set, &more));
    let [left, middle, right, top] = draw(&mut gfx, Some(set));
    assert!(!lit(left) && !lit(right), "{left:?} {right:?}");
    assert_pixel(middle, [0, 255, 0, 255]);
    assert!(lit(top));
}

/// Records a compute shader wrote pick the meshes of an arena and the instances of a set to
/// draw, with and without the depth prepass of the ambient occlusion.
#[test]
fn indirect_draws_show_what_a_compute_shader_picks() {
    /// Lets through all records but the third.
    const CULL: &str = "@group(0) @binding(0) var<storage, read_write> records: array<u32>;
        @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
            records[id.x * 5u + 1u] = select(1u, 0u, id.x == 2u);
        }";
    for occlusion in [false, true] {
        let Some(gpu) = gpu() else {
            return;
        };
        let device = gpu.device.clone();
        if !device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
        {
            eprintln!("no INDIRECT_FIRST_INSTANCE; skipping");
            return;
        }
        let config = crate::GraphicsConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            hdr: occlusion,
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &config);
        gfx.lights.occlusion = occlusion.then(|| crate::Occlusion::new(0.5));
        let unlit = gfx.create_material(&crate::MaterialDesc::new(
            "unlit",
            "@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> { return in.color; }",
        ));
        // Quads around the origin, and above it. There is room for two.
        let quad = |low: f32, high: f32| {
            let corners = [[-1.0, low], [1.0, low], [1.0, high], [-1.0, high]];
            corners.map(|[x, y]| crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]))
        };
        let indices = [0_u32, 1, 2, 0, 2, 3];
        let arena = gfx.create_mesh_arena(8, 12);
        let add = |gfx: &mut crate::Graphics, low, high| {
            gfx.add_to_mesh_arena(arena, &quad(low, high), &indices)
        };
        let center = add(&mut gfx, -1.0, 1.0).expect("room for one");
        let above = add(&mut gfx, 1.5, 3.5).expect("room for two");
        assert_eq!(add(&mut gfx, 0.0, 1.0), None);

        // As in `instance_set_draws_its_instances_until_it_is_removed`.
        let at = |x: f32, color: [f32; 4]| {
            let model = crate::transform::mul(
                &crate::transform::translation([x, 0.0, 0.0]),
                &crate::transform::scale([0.5, 0.5, 0.5]),
            );
            crate::MeshInstance::new(model, color)
        };
        let set = gfx.create_instance_set(
            arena,
            unlit,
            &[
                at(-2.0, [1.0, 0.0, 0.0, 1.0]),
                at(2.0, [0.0, 0.0, 1.0, 1.0]),
            ],
        );

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test.cull"),
            source: wgpu::ShaderSource::Wgsl(CULL.into()),
        });
        let cull = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("test.cull"),
            layout: None,
            module: &shader,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        });
        let records = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test.records"),
            size: 60,
            usage: wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test.cull"),
            layout: &cull.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: records.as_entire_binding(),
            }],
        });
        // Left at the centre and above it, then right at the centre and above it: red, blue.
        let draw = |gfx: &mut crate::Graphics, slices: [crate::MeshSlice; 3], count| {
            // The other way round than the shader decides.
            let mut args = [(0, 0), (1, 0), (1, 1)].map(|(instance, shown)| {
                wgpu::util::DrawIndexedIndirectArgs {
                    instance_count: shown,
                    ..slices[0].args(instance)
                }
            });
            for (args, slice) in args.iter_mut().zip(slices) {
                let from = slice.args(args.first_instance);
                (args.first_index, args.base_vertex) = (from.first_index, from.base_vertex);
            }
            let args: Vec<u8> = args.iter().flat_map(|a| a.as_bytes().to_vec()).collect();
            gfx.queue().write_buffer(&records, 0, &args);
            let mut frame = gfx.begin_frame().expect("a headless frame");
            {
                let encoder = frame.encoder_mut().expect("an open frame");
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&cull);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(3, 1, 1);
            }
            let mut painter = frame.painter(gfx);
            painter.instances_indirect(set, &records, count);
            // An arena is no mesh by itself.
            painter.mesh_ex(arena, at(0.0, [0.0, 1.0, 0.0, 1.0]), unlit);
            drop(painter);
            gfx.present(frame);
            [[10, 32], [10, 18], [54, 32], [54, 18]].map(|at| {
                let [r, _, b, _] = presented(gfx, at);
                [r > 100, b > 100]
            })
        };
        let (none, red, blue) = ([false; 2], [true, false], [false, true]);
        // The third record, the centre at the right, is culled.
        let seen = draw(&mut gfx, [center, above, center], 3);
        assert_eq!(seen, [red, none, none, blue], "occlusion: {occlusion}");
        let seen = draw(&mut gfx, [center, above, center], 1);
        assert_eq!(seen, [red, none, none, none], "occlusion: {occlusion}");
        assert_eq!(draw(&mut gfx, [center, above, center], 0), [none; 4]);

        // Another mesh in the place of the first.
        assert!(gfx.remove_from_mesh_arena(arena, center));
        assert!(!gfx.remove_from_mesh_arena(arena, center));
        let other = add(&mut gfx, 1.5, 3.5).expect("room again");
        assert_eq!(other.base_vertex, center.base_vertex);
        let seen = draw(&mut gfx, [other, above, other], 3);
        assert_eq!(seen, [none, red, none, blue], "occlusion: {occlusion}");
    }
}

/// The instances of a set cast shadows like queued ones.
#[test]
fn instance_set_casts_shadows() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &config);
    gfx.lights = crate::Lights {
        ambient_intensity: 0.0,
        // Straight onto the wall.
        directional: Some(crate::DirectionalLight {
            direction: [0.0, 0.0, 1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: Some(crate::DirectionalShadow::new([0.0; 3], 6.0)),
        }),
        ..Default::default()
    };
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]| crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]));
    let quad = gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]);
    let wall = crate::transform::scale([4.0, 4.0, 1.0]);
    // A quad before the left half of the wall, as bright as the wall itself.
    let caster = crate::transform::translation([-1.0, 0.0, 1.0]);
    let set = gfx.create_instance_set(
        quad,
        crate::MaterialId::DEFAULT,
        &[crate::MeshInstance::new(caster, [1.0; 4])],
    );
    // Seen from the right, so the shadow shows beside its caster.
    (gfx.camera3d.eye, gfx.camera3d.target) = ([3.0, 0.0, 6.0], [0.0; 3]);

    let draw = |gfx: &mut crate::Graphics, with_set: bool| {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(gfx);
        painter.mesh(quad, wall, [1.0; 4]);
        if with_set {
            painter.instances(set);
        }
        drop(painter);
        gfx.present(frame);
        let pixels = gfx.read_output().expect("a headless Graphics");
        let (pixels, _) = pixels.as_chunks::<4>();
        pixels.iter().filter(|p| p[0] > 128).count()
    };
    let alone = draw(&mut gfx, false);
    let shaded = draw(&mut gfx, true);
    // The caster is lit like the wall it covers, so what goes dark is its shadow: the part
    // that shows beside it, about 1.6 of the wall's 64 square units.
    assert!(alone > 1500, "the wall is lit: {alone} pixels");
    assert!(
        alone > shaded + 50 && alone < shaded + 200,
        "{alone} lit pixels without the set, {shaded} with it"
    );
}

/// A cut-out with an `fs_shadow` casts the shadow of what that leaves, by a test of its own or
/// by its texture; without one it casts its whole card.
#[test]
fn cut_out_material_casts_the_shadow_of_what_is_left() {
    // Nothing of the casters themselves shows: what darkens the wall is their shadow.
    const CARD: &str = "
        @fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
            discard;
            return vec4<f32>(0.0);
        }";
    const UPPER_HALF: &str = "
        @fragment fn fs_shadow(in: VsOut) {
            if in.world.y < 0.0 { discard; }
        }";
    const WHERE_TEXTURED: &str = "
        @fragment fn fs_shadow(in: VsOut) {
            if textureSample(mesh_texture, mesh_sampler, in.uv).a < 0.5 { discard; }
        }";
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &config);
    gfx.lights = crate::Lights {
        ambient_intensity: 0.0,
        // Straight onto the wall.
        directional: Some(crate::DirectionalLight {
            direction: [0.0, 0.0, 1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: Some(crate::DirectionalShadow::new([0.0; 3], 6.0)),
        }),
        ..Default::default()
    };
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]| {
        crate::MeshVertex::new([x, y, 0.0], [0.0, 0.0, 1.0]).with_uv([x * 0.5 + 0.5, 0.25])
    });
    let quad = gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3]);
    let wall = crate::transform::scale([4.0, 4.0, 1.0]);
    let caster = crate::MeshInstance::new(crate::transform::translation([0.0, 0.0, 1.0]), [1.0; 4]);
    // Solid on the left, nothing on the right.
    let half = gfx.create_texture_rgba(2, 1, &[255, 255, 255, 255, 0, 0, 0, 0], None);

    let cut_out = crate::MaterialBlend::AlphaToCoverage;
    let card = crate::MaterialDesc::new("test.card", CARD).with_blend(cut_out);
    assert!(!card.casts_shadows, "a cut-out casts no shadow by itself");
    let card = gfx.create_material(&card.with_casts_shadows(true));
    let upper = format!("{CARD}{UPPER_HALF}");
    let upper = crate::MaterialDesc::new("test.upper", &upper).with_blend(cut_out);
    assert!(upper.casts_shadows, "one with an fs_shadow does");
    let upper = gfx.create_material(&upper);
    let textured = format!("{CARD}{WHERE_TEXTURED}");
    let textured = crate::MaterialDesc::new("test.textured", &textured)
        .with_blend(cut_out)
        .with_texture();
    let textured = gfx.create_material(&textured);

    let mut lit = |material: Option<crate::MaterialId>| {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.mesh(quad, wall, [1.0; 4]);
        match material {
            Some(material) if material == textured => {
                painter.mesh_textured(quad, caster, material, half);
            }
            Some(material) => painter.mesh_ex(quad, caster, material),
            None => {}
        }
        drop(painter);
        gfx.present(frame);
        let pixels = gfx.read_output().expect("a headless Graphics");
        let (pixels, _) = pixels.as_chunks::<4>();
        pixels.iter().filter(|p| p[0] > 128).count()
    };
    let alone = lit(None);
    let whole = alone - lit(Some(card));
    let upper = alone - lit(Some(upper));
    let textured = alone - lit(Some(textured));
    assert!(
        whole > 60,
        "the whole card shades {whole} of {alone} pixels"
    );
    for (name, part) in [("upper half", upper), ("textured half", textured)] {
        assert!(
            part * 100 > whole * 35 && part * 100 < whole * 65,
            "the {name} shades {part} pixels, the whole card {whole}"
        );
    }
}

/// A texture's filter decides what shows between and across its texels: the nearest one, a
/// blend of those around, or with smaller levels the mean of all that a pixel covers.
#[test]
fn texture_filter_blends_texels_and_levels() {
    let Some(gpu) = gpu() else {
        return;
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &crate::GraphicsConfig::default());
    // One black and one white texel side by side, and a checkerboard of single texels.
    let pair = gfx.create_texture_rgba(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255], None);
    let checks: Vec<u8> = (0..64 * 64)
        .flat_map(|i| [[0, 0, 0, 255], [255, 255, 255, 255]][(i % 64 + i / 64) % 2])
        .collect();
    let board = gfx.create_texture_rgba(64, 64, &checks, None);
    assert_eq!(
        gfx.texture_filter(board),
        Some(crate::TextureFilter::Nearest)
    );

    // The pair over the whole picture, then the board on 8 x 8 pixels in a corner.
    let draw = |gfx: &mut crate::Graphics| {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(gfx);
        painter.sprite(pair, [0.0, 0.0], [64.0, 64.0]);
        painter.sprite(board, [0.0, 0.0], [8.0, 8.0]);
        drop(painter);
        gfx.present(frame);
        // In the middle of the pair, where its texels meet, and the pixels of the board.
        let small: Vec<u8> = (0..64).map(|i| presented(gfx, [i % 8, i / 8])[0]).collect();
        (presented(gfx, [32, 40])[0], small)
    };
    let (between, small) = draw(&mut gfx);
    assert!(
        between == 0 || between == 255,
        "one texel or the other: {between}"
    );
    assert!(
        small.iter().all(|v| *v == 0 || *v == 255),
        "single texels: {small:?}"
    );

    gfx.set_texture_filter(pair, crate::TextureFilter::Linear);
    gfx.set_texture_filter(board, crate::TextureFilter::Smooth);
    assert_eq!(
        gfx.texture_filter(board),
        Some(crate::TextureFilter::Smooth)
    );
    let (between, small) = draw(&mut gfx);
    assert!((100..230).contains(&between), "a blend of both: {between}");
    // Half black and half white light is 188 in sRGB.
    assert!(
        small.iter().all(|v| v.abs_diff(188) < 8),
        "the mean of the texels: {small:?}"
    );

    // Back at the nearest texel the board shows single texels again, not the smaller levels
    // it keeps.
    gfx.set_texture_filter(board, crate::TextureFilter::Nearest);
    let (_, small) = draw(&mut gfx);
    assert!(
        small.iter().all(|v| *v == 0 || *v == 255),
        "single texels again: {small:?}"
    );
    gfx.set_texture_filter(board, crate::TextureFilter::Smooth);

    // New pixels reach the smaller levels too.
    let red: Vec<u8> = (0..64 * 64).flat_map(|_| [255, 0, 0, 255]).collect();
    gfx.update_texture_rgba(board, &red);
    draw(&mut gfx);
    assert_pixel(presented(&gfx, [4, 4]), [255, 0, 0, 255]);
}

/// The smaller levels weight colour by alpha: the colour of see-through texels does not show.
#[test]
fn texture_filter_keeps_the_colour_of_see_through_texels_out() {
    let Some(gpu) = gpu() else {
        return;
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [16, 16], &crate::GraphicsConfig::default());
    // Opaque green and wholly see-through magenta, in a checkerboard.
    let checks: Vec<u8> = (0..16 * 16)
        .flat_map(|i| [[0, 255, 0, 255], [255, 0, 255, 0]][(i % 16 + i / 16) % 2])
        .collect();
    let board = gfx.create_texture_rgba(16, 16, &checks, None);
    gfx.set_texture_filter(board, crate::TextureFilter::Smooth);
    let mut frame = gfx.begin_frame().expect("a headless frame");
    frame
        .painter(&mut gfx)
        .sprite(board, [0.0, 0.0], [2.0, 2.0]);
    gfx.present(frame);
    // Half covered by green over black: no red or blue from the magenta.
    let [r, g, b, _] = presented(&gfx, [0, 0]);
    assert!(r < 4 && b < 4 && (100..230).contains(&g), "{:?}", [r, g, b]);
}

/// A scene effect that copies the motion vectors it is given into `copy`, a row of 256 bytes
/// for each of 32 rows.
struct MotionProbe {
    copy: std::sync::Arc<wgpu::Buffer>,
}

impl crate::PostEffect for MotionProbe {
    fn apply(&mut self, pass: &mut crate::PostPass<'_>) {
        let motion = pass.motion.expect("motion vectors for an effect that asks");
        pass.encoder.copy_texture_to_buffer(
            motion.texture().as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.copy,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            motion.texture().size(),
        );
    }

    fn uses_depth(&self) -> bool {
        false
    }

    fn uses_motion(&self) -> bool {
        true
    }
}

/// The texels of the occlusion's result of a 64x64 scene: ambient occlusion, contact shadow,
/// depth and 1.
fn occlusion_texels(gfx: &crate::Graphics) -> Vec<[f32; 4]> {
    let texture = gfx.occlusion_texture().expect("the occlusion's targets");
    let device = gfx.device();
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.occlusion"),
        size: 64 * 64 * 8,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(64 * 8),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    gfx.queue().submit([encoder.finish()]);
    buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the copy is read back");
    let bytes = buf.slice(..).get_mapped_range().expect("mapped");
    bytes
        .chunks(8)
        .map(|t| {
            std::array::from_fn(|i| half::f16::from_le_bytes([t[2 * i], t[2 * i + 1]]).to_f32())
        })
        .collect()
}

/// The occlusion darkens the ambient light on the floor by a wall, and with contact shadows
/// the directional light there too, where no shadow map is; the floor away from the wall
/// keeps its light.
#[test]
fn occlusion_darkens_the_floor_by_a_wall() {
    // The floor's green by the wall and away from it, and with the occlusion its texels there.
    let floor = |sun: bool, occlusion: bool| {
        let gpu = gpu()?;
        let config = crate::GraphicsConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            msaa_samples: 4,
            hdr: true,
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [64, 64], &config);
        let quad = |gfx: &mut crate::Graphics, corners: [[f32; 3]; 4], n: [f32; 3]| {
            let vertices = corners.map(|p| crate::MeshVertex::new(p, n));
            gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3])
        };
        let ground = [
            [-1.0, 0.0, -3.0],
            [-1.0, 0.0, 3.0],
            [4.0, 0.0, 3.0],
            [4.0, 0.0, -3.0],
        ];
        let ground = quad(&mut gfx, ground, [0.0, 1.0, 0.0]);
        let wall = [
            [0.0, 0.0, -3.0],
            [0.0, 2.0, -3.0],
            [0.0, 2.0, 3.0],
            [0.0, 0.0, 3.0],
        ];
        let wall = quad(&mut gfx, wall, [1.0, 0.0, 0.0]);
        gfx.lights = crate::Lights {
            ambient: if sun { Color::BLACK } else { Color::WHITE },
            ambient_intensity: 0.5,
            // Low, from behind the wall: it would shade the floor by it, had it a shadow map.
            directional: sun.then_some(crate::DirectionalLight {
                direction: [-1.0, 0.3, 0.0],
                color: Color::WHITE,
                intensity: 1.0,
                shadow: None,
            }),
            occlusion: occlusion.then(|| crate::Occlusion::new(0.5).with_contact_shadows(0.3)),
            ..Default::default()
        };
        gfx.camera3d.eye = [3.0, 2.5, 0.0];
        gfx.camera3d.target = [0.8, 0.0, 0.0];
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(&mut gfx);
        painter.mesh(ground, crate::transform::identity(), [1.0; 4]);
        painter.mesh(wall, crate::transform::identity(), [1.0; 4]);
        drop(painter);
        gfx.present(frame);
        let texels = occlusion.then(|| occlusion_texels(&gfx));
        let at = |x: f32| {
            let [px, py] = gfx.camera3d.world_to_screen([x, 0.0, 0.0], [64.0, 64.0])?;
            let [px, py] = [px as u32, py as u32];
            let texel = texels.as_ref().map(|t| t[(py * 64 + px) as usize]);
            Some((presented(&gfx, [px, py])[1], texel))
        };
        Some((at(0.08)?, at(2.0)?))
    };
    for sun in [false, true] {
        let Some(((open_near, _), (open_far, _))) = floor(sun, false) else {
            return;
        };
        let light = if sun { "sun" } else { "ambient" };
        assert!(
            open_near.abs_diff(open_far) < 10 && open_far > 60,
            "{light}: evenly lit without: {open_near} {open_far}"
        );
        let ((near, near_texel), (far, far_texel)) = floor(sun, true).expect("a GPU, as before");
        let [near_texel, far_texel] = [near_texel, far_texel].map(|t| t.expect("texels"));
        // Ambient occlusion in x, the contact shadow in y.
        let i = usize::from(sun);
        assert!(
            near_texel[i] < 0.85 && far_texel[i] > 0.95,
            "{light}: the occlusion by the wall and away from it: {near_texel:?} {far_texel:?}"
        );
        assert!(
            far.abs_diff(open_far) < 10,
            "{light}: away from the wall: {far} {open_far}"
        );
        assert!(near + 5 < far, "{light}: darker by the wall: {near} {far}");
    }
}

/// A pass of `Frame::custom_motion` draws into the motion vectors, and the background pass
/// leaves what it covered alone.
#[test]
fn custom_motion_passes_draw_into_the_motion_vectors() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        hdr: true,
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    let copy = std::sync::Arc::new(gfx.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.motion"),
        size: 256 * 32,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    }));
    gfx.add_post_effect(crate::PostStage::Scene, MotionProbe { copy: copy.clone() });
    let quad = lit_quad(&mut gfx);
    let mut pipeline = None;
    let mut frame = gfx.begin_frame().expect("a headless frame");
    frame.painter(&mut gfx).mesh_ex(
        quad,
        crate::MeshInstance::new(crate::transform::identity(), [1.0; 4]),
        crate::MaterialId::DEFAULT,
    );
    frame.custom_motion(&mut gfx, |motion| {
        // The left half, near the camera, moving by (7, -3) pixels on a 32-pixel screen.
        let source = format!(
            "{}
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
    let p = array(vec2(-1.0, -1.0), vec2(0.0, -1.0), vec2(-1.0, 1.0), vec2(0.0, 1.0));
    return vec4<f32>(p[i], {}, 1.0);
}}
@fragment fn fs() -> @location(0) vec4<f32> {{
    return vec4<f32>(motion.size.x / 32.0 * vec2<f32>(7.0, -3.0), 0.0, 0.0);
}}",
            crate::MOTION_WGSL,
            if motion.reversed_z { 0.9 } else { 0.1 },
        );
        let device = motion.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test.custom_motion"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(motion.layout)],
            immediate_size: 0,
        });
        let made = pipeline.insert(device.create_render_pipeline(
            &wgpu::RenderPipelineDescriptor {
                label: Some("test.custom_motion"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: crate::MotionPass::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(crate::MotionPass::FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            },
        ));
        motion.pass.set_pipeline(made);
        motion.pass.draw(0..4, 0..1);
    });
    gfx.present(frame);
    copy.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    gfx.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the copy is read back");
    let bytes = copy.slice(..).get_mapped_range().expect("mapped");
    let at = |[x, y]: [usize; 2]| {
        let texel = &bytes[y * 256 + x * 4..][..4];
        [&texel[..2], &texel[2..]].map(|h| half::f16::from_le_bytes([h[0], h[1]]).to_f32())
    };
    assert_eq!(at([4, 16]), [7.0, -3.0], "the custom pass's vectors");
    assert_eq!(at([28, 16]), [0.0, 0.0], "the camera stood still");
}

/// The motion vectors follow a moving instance and the camera, but leave out the lens shift
/// a jittered camera changes; the sky moves with the camera's turn only.
#[test]
fn motion_vectors_follow_instances_and_the_camera_but_not_the_jitter() {
    for msaa_samples in [1, 4] {
        let Some(gpu) = gpu() else {
            return;
        };
        let config = crate::GraphicsConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            msaa_samples,
            hdr: true,
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
        let copy = std::sync::Arc::new(gfx.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("test.motion"),
            size: 256 * 32,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }));
        let probe =
            gfx.add_post_effect(crate::PostStage::Scene, MotionProbe { copy: copy.clone() });
        let quad = lit_quad(&mut gfx);
        // The motion at the middle and in a corner, where the quad is not, after a frame with
        // the quad's instance.
        let motion = |gfx: &mut crate::Graphics, instance: crate::MeshInstance| {
            let mut frame = gfx.begin_frame().expect("a headless frame");
            let mut painter = frame.painter(gfx);
            painter.mesh_ex(quad, instance, crate::MaterialId::DEFAULT);
            drop(painter);
            gfx.present(frame);
            copy.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            gfx.device()
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("the copy is read back");
            let at = |[x, y]: [usize; 2]| {
                let bytes = copy.slice(..).get_mapped_range().expect("mapped");
                let texel = &bytes[y * 256 + x * 4..][..4];
                [&texel[..2], &texel[2..]].map(|h| half::f16::from_le_bytes([h[0], h[1]]).to_f32())
            };
            let got = [at([16, 16]), at([1, 1])];
            copy.unmap();
            got
        };
        let still = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4]);
        let still_at = |m: &[[f32; 2]]| m.as_flattened().iter().all(|v| v.abs() < 1e-3);
        let got = motion(&mut gfx, still);
        assert!(still_at(&got), "{msaa_samples}x: nothing moves: {got:?}");

        // Half a unit to the right since the frame before: it came from the left. At 5 units
        // away, with 60 degrees over 32 pixels, a unit is 16 / (5 tan 30) pixels.
        let unit = 16.0 / (5.0 * 30_f32.to_radians().tan());
        let moved = still.with_previous(crate::transform::translation([-0.5, 0.0, 0.0]));
        let [middle, corner] = motion(&mut gfx, moved);
        assert!(
            (middle[0] + 0.5 * unit).abs() < 0.1 && middle[1].abs() < 0.01,
            "{msaa_samples}x: the quad came from the left: {middle:?}"
        );
        assert!(
            still_at(&[corner]),
            "{msaa_samples}x: the sky stays: {corner:?}"
        );

        // The camera half a unit to the right: the quad was right of where it is now.
        gfx.camera3d.eye = [0.5, 0.0, 5.0];
        gfx.camera3d.target = [0.5, 0.0, 0.0];
        let [middle, _] = motion(&mut gfx, still);
        assert!(
            (middle[0] - 0.5 * unit).abs() < 0.1 && middle[1].abs() < 0.01,
            "{msaa_samples}x: the camera moved: {middle:?}"
        );

        // Jitter: the lens shifted by most of a pixel.
        gfx.camera3d.shift = [0.05, -0.04];
        let got = motion(&mut gfx, still);
        assert!(still_at(&got), "{msaa_samples}x: no jitter: {got:?}");

        // The camera turned: the sky turns along.
        gfx.camera3d.target = [1.5, 0.0, 0.0];
        let [_, corner] = motion(&mut gfx, still);
        assert!(
            corner[0] > 1.0,
            "{msaa_samples}x: the sky turns: {corner:?}"
        );

        // Without an effect that asks, nothing is drawn; asked again, the motion starts over
        // from that frame's camera instead of the one before the pause.
        gfx.set_post_effect_enabled(probe, false);
        gfx.camera3d.eye = [-3.0, 1.0, 5.0];
        let mut frame = gfx.begin_frame().expect("a headless frame");
        frame
            .painter(&mut gfx)
            .mesh_ex(quad, moved, crate::MaterialId::DEFAULT);
        gfx.present(frame);
        gfx.set_post_effect_enabled(probe, true);
        let got = motion(&mut gfx, still);
        assert!(still_at(&got), "{msaa_samples}x: starts over: {got:?}");
    }
}

/// Light probes catch light bouncing off the scene: a ceiling that no light reaches turns red
/// above a lit red floor, and stays dark without them.
#[test]
fn light_probes_catch_light_bouncing_off_a_lit_floor() {
    for probes in [false, true] {
        let Some(gpu) = gpu() else {
            return;
        };
        let config = crate::GraphicsConfig {
            depth_format: Some(wgpu::TextureFormat::Depth32Float),
            msaa_samples: 4,
            hdr: true,
            ..Default::default()
        };
        let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
        // A square of 4 by 4 in the xz plane, facing `up`.
        let square = |gfx: &mut crate::Graphics, y: f32, up: f32| {
            let corners = [[-2.0, -2.0], [2.0, -2.0], [2.0, 2.0], [-2.0, 2.0]];
            let vertices = corners.map(|[x, z]| crate::MeshVertex::new([x, y, z], [0.0, up, 0.0]));
            gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3])
        };
        let floor = square(&mut gfx, 0.0, 1.0);
        let ceiling = square(&mut gfx, 1.0, -1.0);
        gfx.lights = crate::Lights {
            ambient: Color::BLACK,
            directional: Some(crate::DirectionalLight {
                direction: [0.0, 1.0, 0.0],
                color: Color::WHITE,
                intensity: 1.0,
                shadow: None,
            }),
            probes: probes.then(|| {
                crate::ProbeVolume::new([0.0, 0.5, 0.0], [4.0, 1.0, 4.0], [2, 2, 2])
                    .with_per_frame(8)
            }),
            ..Default::default()
        };
        // From between them, looking up at the ceiling.
        gfx.camera3d.eye = [0.0, 0.3, 0.0];
        gfx.camera3d.target = [0.0, 1.0, 0.0];
        gfx.camera3d.up = [0.0, 0.0, 1.0];
        // The first frame catches the floor's light; the second shows it on the ceiling.
        for _ in 0..2 {
            let mut frame = gfx.begin_frame().expect("a headless frame");
            let mut painter = frame.painter(&mut gfx);
            painter.mesh(floor, crate::transform::identity(), [1.0, 0.0, 0.0, 1.0]);
            painter.mesh(ceiling, crate::transform::identity(), [1.0; 4]);
            drop(painter);
            gfx.present(frame);
        }
        let [r, g, b, _] = presented(&gfx, [16, 16]);
        if probes {
            assert!(
                r > 40 && r > 2 * g && r > 2 * b,
                "the ceiling is lit red from below: {r} {g} {b}"
            );
        } else {
            assert!(r < 5 && g < 5 && b < 5, "no light reaches it: {r} {g} {b}");
        }
    }
}

/// A material's own texture arrays: zeros until they are set, then each layer as it was given,
/// colours decoded from sRGB and values as they are, with as many layers as WebGL2 takes for
/// cubes. Each material made with them is a material of its own.
#[test]
fn material_textures_bind_texture_arrays_for_the_material() {
    let Some(gpu) = gpu() else {
        return;
    };
    let config = crate::GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    let mut gfx = crate::Graphics::offscreen(gpu, [32, 32], &config);
    let quad = lit_quad(&mut gfx);
    let desc = crate::MaterialDesc::new(
        "layers",
        "@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
            let colour = textureSampleLevel(material_texture_0, material_sampler, in.uv, 1, 0.0);
            let value = textureSampleLevel(material_texture_1, material_sampler, in.uv, 5, 0.0);
            return vec4<f32>(colour.rgb + value.rgb, 1.0);
        }",
    )
    .with_material_textures(2);
    let material = gfx.create_material(&desc);
    assert_ne!(
        gfx.create_material(&desc),
        material,
        "a material of its own"
    );

    let draw = |gfx: &mut crate::Graphics| {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let instance = crate::MeshInstance::new(crate::transform::identity(), [1.0; 4]);
        frame.painter(gfx).mesh_ex(quad, instance, material);
        gfx.present(frame);
        presented(gfx, [16, 16])
    };
    let [r, g, b, _] = draw(&mut gfx);
    assert!(r < 3 && g < 3 && b < 3, "zeros until set: {r} {g} {b}");

    // Two by two texels of a colour in each layer.
    let filled = |rgba: [u8; 4]| rgba.repeat(4);
    let colours = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]].map(filled);
    let colours = colours.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let colours = gfx
        .create_texture_array([2, 2], &colours, Some("colours"))
        .expect("an array of colours");
    let values: Vec<Vec<u8>> = (0..6).map(|i| filled([0, 0, 40 * i, 255])).collect();
    let values = values.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let values = gfx
        .create_texture_array_linear([2, 2], &values, Some("values"))
        .expect("an array of values");
    assert!(
        !gfx.set_material_textures(material, &[colours]),
        "two are read"
    );
    assert!(gfx.set_material_textures(material, &[colours, values]));
    let [r, g, b, _] = draw(&mut gfx);
    // Value 200 of 255 is linear 0.78, which the sRGB output stores as 229.
    assert!(
        r < 3 && g > 250 && (224..=234).contains(&b),
        "layer 1 of the colours and layer 5 of the values: {r} {g} {b}"
    );
    assert!(
        gfx.create_texture_array([2, 2], &[&[0; 3]], None).is_err(),
        "the bytes must fit the size"
    );
}
