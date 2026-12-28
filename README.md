# game-toolkit

[![Crates.io](https://img.shields.io/crates/v/game-toolkit.svg)](https://crates.io/crates/game-toolkit)
[![docs.rs](https://img.shields.io/docsrs/game-toolkit)](https://docs.rs/game-toolkit)
[![license](https://img.shields.io/badge/license-EUPL--1.2%20OR%20MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![unsafe forbidden](https://img.shields.io/badge/unsafe-forbidden-success.svg)](https://github.com/rust-secure-code/safety-dance/)

A Rust workspace of small, focused crates for 2D and 3D game jams. Drop in, implement
`Game::init` / `update` / `render`, and ship. Draw 2D with a batched painter (sprites, shapes,
text, tilemaps, optional vello vector graphics) and 3D with instanced, depth-tested meshes.
Both go into the same frame, so a 3D scene gets a 2D HUD on top for free. Each subsystem is
its own crate, so a jam pulls only what it uses, and there are starter templates for both.

Built on `wgpu`, `winit` 0.30, `kira`, `glyphon` (cosmic-text), `image`, and `bytemuck`,
with optional `egui` tooling overlays, Aseprite asset loading and [synthie] chiptune music
and effects.

![The 20_lit_scene example: standing stones in wind-blown grass, lit by a warm and a cool point light with bloom](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/20_lit_scene.png)

The **[guide](https://docs.rs/game-toolkit/latest/game_toolkit/guide/)** covers the whole API on
one page: the game loop, `Context`, drawing and draw order, input, audio, configuration,
features, assets and the web build.

## Quick start

```rust
use game_toolkit::prelude::*;

struct Game1;

impl Game for Game1 {
    fn init(_ctx: &mut Context) -> Result<Self> {
        Ok(Self)
    }

    fn update(&mut self, ctx: &mut Context, _dt: f32) {
        if ctx.input.key_pressed(Key::Escape) {
            ctx.quit();
        }
    }

    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) {
        let mut p = frame.painter(&mut ctx.gfx);
        p.clear([0.1, 0.1, 0.15, 1.0]);
        p.text([24.0, 24.0], "hello, jam", 28.0, [1.0, 1.0, 1.0, 1.0]);
    }
}

fn main() -> Result<()> {
    env_logger::init();
    run::<Game1>(AppConfig::new("my-jam").with_size(800, 600))
}
```

`AppConfig::asset_root` defaults to `./assets` relative to the working directory. Binaries
that load files and want to run from anywhere (and in the browser) should set it with the
`asset_root!()` macro: the crate's `assets/` directory natively, `assets` next to `index.html`
on the web. Load files through `ctx.load_texture("player.png")` / `ctx.load_sound("boom.wav")`
(and `ctx.load_aseprite(..)` with the `aseprite` feature), which resolve against it.

```rust
asset_root: asset_root!(),
```

Debug builds with unoptimized dependencies can be too slow to play (audio and image decoding,
thousands of sprites a frame). Optimize just the dependencies in your game's `Cargo.toml`, so
your own code still builds fast and debugs normally (the jam templates already do this):

```toml
[profile.dev.package."*"]
opt-level = 3
```

`AppConfig` also exposes `msaa_samples` (e.g. `4` for anti-aliasing; default `1`) and
`depth_format` (`Some(wgpu::TextureFormat::Depth32Float)` to allocate a depth buffer;
default `None`). The built-in 2D pipelines never write depth, so enabling it is harmless
and is there to support depth-tested rendering. Games that record their own compute or render
passes through `ctx.gfx.device()` are bound by the device limits; the ones that bite first are
usually `max_storage_buffers_per_shader_stage` and `max_storage_buffer_binding_size`. Outside
WebGL2 the toolkit already prefers `wgpu::Limits::default()` (the WebGPU guarantees, e.g. 8
storage buffers per stage) where the adapter has them. To be sure of more, ask with
`required_limits` and `required_features` (merged with the toolkit's; only the fields you raise
matter; init fails with a `DeviceRequirementsError` naming what the adapter lacks, or with
`continue_without_requirements` starts without them and reports them in
`ctx.gfx.unmet_requirements()`), ask for `preferred_limits` / `preferred_features` that are
clamped to the adapter and never fail, or edit the request in `device_hook`. Experimental wgpu
features such as mesh shaders also need `experimental_features` (the game makes the token with
`unsafe { wgpu::ExperimentalFeatures::enabled() }`); with a mesh-shader or ray-tracing feature
granted, its limits follow the adapter.
For pixel art, `virtual_resolution: Some((320, 180))` makes the painter draw into a canvas of
that size, scaled onto the window by `scale_mode` (`ScaleMode::Integer` by default: whole
multiples, the rest of the window is `border_color`; or `Fit` / `Stretch`). `ctx.gfx.size()`
and `ctx.input.mouse_pos()` are then in canvas pixels; `ctx.gfx.window_size()` and
`ctx.input.mouse_pos_window()` keep the window's. Pixel fonts keep text on that grid: `p.pixel_text(pos, s, scale, color)` uses the built-in
5 × 7 font, `p.bitmap_text(&font, ..)` a `BitmapFont` loaded from a glyph sheet
(`ctx.load_bitmap_font`) or a BMFont `.fnt` (`ctx.load_bmfont`). Full-screen post effects run after the scene:
`ctx.gfx.add_post_effect(PostStage::Window, effect)` takes a `ShaderEffect` (one WGSL fragment
shader) or any `PostEffect`; the `crt` feature adds `CrtEffect` with presets, an optional
electron-beam model and monochrome phosphors, over the canvas or a texture of your own. The `indexed`
feature draws palette indices (`Color::index`, indexed PNGs, or your own shaders through
`INDEX_WGSL`) and resolves them through a `Palette` at the end of the frame, with palette
cycling and crossfades; post effects still see the indices, so the CRT bloom can glow only for
chosen palette entries (`BloomSource::indices`).
`AppConfig::random_seed` seeds the deterministic
per-`Context` RNG (`ctx.rng`); a fixed seed reproduces a run.

## Drawing

In `render`, `frame.painter(&mut ctx.gfx)` returns a `Painter`; it queues draw calls and
flushes them when it drops. Positions are pixels from the top-left. Colors are a `Color`
(`Color::hex(0xff8800)`, `Color::WHITE.with_alpha(0.5)`) or an `[r, g, b, a]` array in
`0.0..=1.0`; layers are a `Layer` (`const HUD: Layer = Layer(3);`) or a plain integer.

| Call | Draws |
|------|-------|
| `clear(color)` | the background |
| `sprite(tex, pos, size)`, `sprite_region(tex, src_pos, src_size, pos, size)` | a texture, or a pixel rectangle of an atlas |
| `sprite_ex(tex, SpriteInstance, layer, blend)` | a sprite with UVs, tint, rotation, flips, layer and `BlendMode` |
| `rect`, `rect_outline`, `line` (+ `_ex` with layer and blend) | untextured rectangles and lines |
| `circle`, `circle_outline`, `circle_ex` | SDF circles and rings |
| `quad`, `polygon`, `triangles` (+ `_colored`, `_ex`, `_textured`) | filled convex shapes, gradients, perspective-textured quads |
| `text(pos, s, size_px, color)`, `text_ex(.., layer)` | text on top of everything, or sorted with a layer |
| `measure_text(s, size_px)` | a string's `[width, height]`, for aligning or sizing a box |
| `draw_sprite(..)`, `draw_rect(..)`, `draw_text(..)` | builders for draws with options: `.region(..)`, `.flip_x()`, `.layer(..)`, `.blend(..)`, `.align(..)`, …; queued when dropped |
| `mesh(mesh, model, color)` | a 3D mesh, depth-tested under all 2D content |
| `custom(layer, \|pass\| ..)` | your own render pass at a layer (e.g. a shader background under the sprites), in the frame's encoder |

**Draw order.** Lower layers draw under higher ones; the calls without a layer argument use
layer 0. Within a layer: sprites and rects/lines first (grouped by blend mode, then texture;
untextured shapes sort *under* textured sprites), then filled shapes, then circles, then
layered text. Call order only holds within one such group, so put a HUD rect over a sprite
scene on a higher layer with `rect_ex` rather than relying on call order. The [`Painter`
docs](https://docs.rs/game-toolkit-gfx/latest/game_toolkit_gfx/struct.Painter.html) and the
[guide](https://docs.rs/game-toolkit/latest/game_toolkit/guide/) have the details.

## Start a new jam

Generate a project from a template with [cargo-generate](https://cargo-generate.github.io):

```sh
cargo generate --git https://github.com/sunsided/game-toolkit templates/jam --name my-jam
# or the 3D starter (spinning cube):
cargo generate --git https://github.com/sunsided/game-toolkit templates/jam-3d --name my-jam
```

Each template is a minimal `Game` (window + Esc-to-quit + a drawn title) depending on
`game-toolkit` with the `ui` feature on, plus an `assets/` directory. `cd my-jam && cargo run`.
Generated projects also include a `CLAUDE.md` cheatsheet of the toolkit API, so coding agents
working in the new repo are productive without first spelunking the toolkit source. It's the
same text as the [guide](https://docs.rs/game-toolkit/latest/game_toolkit/guide/), plus
template-specific commands and conventions.

## Crates

| Crate | What it gives you |
|-------|-------------------|
| `game-toolkit-core` | App loop on winit 0.30 `ApplicationHandler`, the `Game` trait, `Context`, time, optional fixed timestep, and a deterministic seedable RNG (`ctx.rng`). |
| `game-toolkit-gfx` | wgpu init + surface management, sprite batcher, SDF circle/ring primitives, glyphon text, atlas tilemap, the `Painter` API. |
| `game-toolkit-input` | Keyboard, mouse and gamepads (via gilrs) with held / just-pressed / just-released semantics, hot-plug, and rumble. |
| `game-toolkit-audio` | Sound loading + playback on `kira`; degrades gracefully to muted when no device is available. Optional chiptune music and effects (`synth` feature, via [synthie]). |
| `game-toolkit-assets` | Asset path resolution, in-memory/preloaded assets (web), optional hot-reload watcher (`notify`). |
| `game-toolkit-aseprite` | Load native `.aseprite` files and exported PNG + JSON sheets into a GPU-ready `SpriteSheet` with animation playback. |
| `game-toolkit-gltf` | Load glTF 2.0 models (`.glb`, `.gltf`) into meshes, textures and materials (feature `gltf`). |
| `game-toolkit-ecs` | Small glue (component data, command queue) for the `sillyecs` compile-time archetype ECS. |
| `game-toolkit-ui` | egui overlay integration for debug tooling (feature-gated). |
| `game-toolkit-compute` | GPU compute helpers (feature `compute`): WGSL kernels dispatched over a grid, ping-pong storage buffers, non-blocking read-back ring, storage textures drawn by the `Painter`. |
| `game-toolkit` | Umbrella crate - depend on this one and `use game_toolkit::prelude::*;`. Default features: `audio`, `gamepad` (drop with `default-features = false` to build without ALSA, D-Bus and udev on Linux). Optional: `ui`, `aseprite`, `gltf`, `ecs`, `synth`, `vector`, `crt`, `indexed`, `compute`. |

The dependency direction is one-way: `game-toolkit-aseprite`, `game-toolkit-gltf` and `game-toolkit-compute` depend on
`game-toolkit-gfx`, never the reverse, so the renderer stays unaware of asset formats and compute.

## Companion crates

Built on game-toolkit, published separately:

| Crate | What it gives you |
|-------|-------------------|
| [`game-toolkit-platformer`](https://github.com/sunsided/game-toolkit-platformer) | A pluggable platforming controller: snappy movement (jump buffer, coyote time, wall jumps, dashes, climbing) with feel presets, control schemes for game-toolkit input, and an animation state graph that follows it. `Platformer::on(&level, preset)`, `update(&input, &mut level, dt)`, draw `sprite()` at `position()`. |
| [`game-toolkit-dosvideo`](https://github.com/sunsided/game-toolkit-dosvideo) | DOS-era PC video, emulated at the register level with a beam-accurate CRT: VGA (mode 13h, Mode X, 16-color planar, text), EGA, CGA (composite artifact colors, snow), Hercules, Tandy 1000 and VESA SVGA, plus the PC speaker (through `game-toolkit-dosaudio`). Program it through I/O ports and memory pokes or higher-level helpers; implement `DosGame` and `run` it with a `DosConfig`. |
| [`game-toolkit-dosaudio`](https://github.com/sunsided/game-toolkit-dosaudio) | DOS-era PC sound devices for any Rust game: PC speaker, Sound Blaster (SB1 to SB16 with DMA), AdLib OPL2/OPL3, Tandy PSG and MPU-401 MIDI on one shared hardware clock. Plays IMF, DRO, VGM and Standard MIDI files, and renders offline to WAV without an audio device. |

## Examples

Run any example with `cargo run -p <package>`.

| | | |
|---|---|---|
| [![Sprites drawn plain, spinning, tinted and mirrored](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/02_sprite.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/02_sprite) | [![SDF shapes, gradients and lines](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/03_primitives.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/03_primitives) | [![An instanced atlas tilemap](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/05_tilemap.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/05_tilemap) |
| `02_sprite` | `03_primitives` | `05_tilemap` |
| [![Depth-tested 3D cubes with a 2D HUD](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/07_3d.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/07_3d) | [![Particles driven by the sillyecs ECS](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/11_ecs.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/11_ecs) | [![Vector shapes drawn with vello](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/12_vector.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/12_vector) |
| `07_3d` | `11_ecs` | `12_vector` |
| [![A CPU-rendered plasma uploaded every frame](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/14_framebuffer.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/14_framebuffer) | [![Game of Life on a GPU compute kernel](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/16_compute.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/16_compute) | [![A 320 x 180 pixel-art scene scaled to the window](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/17_virtual_resolution.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/17_virtual_resolution) |
| `14_framebuffer` | `16_compute` | `17_virtual_resolution` |
| [![The CRT post-processing filter](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/18_post.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/18_post) | [![Indexed colour with dithering and palette cycling](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/19_palette.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/19_palette) | [![An egui inspector overlay](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/06_egui.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/06_egui) |
| `18_post` | `19_palette` | `06_egui` |
| [![An impossible building drawn as a blueprint: a long tunnel inside a thin slab](https://raw.githubusercontent.com/sunsided/game-toolkit/main/docs/screenshots/21_noneuclidean.png)](https://github.com/sunsided/game-toolkit/tree/main/examples/21_noneuclidean) | | |
| `21_noneuclidean` | | |

| Run | Package | Shows |
|-----|---------|-------|
| `01_window` | `ex_01_window` | Minimal window with an animated clear color; Esc quits. |
| `02_sprite` | `ex_02_sprite` | Load a PNG via `ctx.load_texture`, draw it plain, spinning, and tinted. |
| `03_primitives` | `ex_03_primitives` | SDF circles, rings, lines, rectangles; F12 saves a screenshot. |
| `04_text` | `ex_04_text` | Text rendering through glyphon. |
| `05_tilemap` | `ex_05_tilemap` | Instanced atlas tilemap. |
| `06_egui` | `ex_06_egui` | egui debug overlay (uses the `ui` feature). |
| `07_3d` | `ex_07_3d` | Depth-tested cubes (instanced meshes) with a 2D HUD on top; O toggles an orthographic camera. |
| `07_audio` | `ex_07_audio` | Play a WAV (Space), synthesized retro effects (1/2/3), a jingle (5), a looping synth song (M, C for a live crash) and a generated tone stream (4); runs muted with no device. |
| `08_hot_reload` | `ex_08_hot_reload` | Edit `assets/reload_me.png` while it runs and watch the texture update live. |
| `09_aseprite` | `ex_09_aseprite` | Load a native `.aseprite`, pack its frames into an atlas, and play a tagged animation. |
| `10_gamepad` | `ex_10_gamepad` | Live gamepad overlay: sticks, buttons, stick-clicks, and rumble on A. |
| `11_ecs` | `ex_11_ecs` | Bouncing particles driven by the `sillyecs` archetype ECS (build.rs codegen). |
| `12_vector` | `ex_12_vector` | Vector graphics (filled circles, stroked path) via the optional vello backend. |
| `13_web` | `ex_13_web` | Same code natively and in the browser: sprite, text, sound on click, synth music, gamepad. `task web`. |
| `14_framebuffer` | `ex_14_framebuffer` | A CPU-rendered plasma uploaded every frame with `update_texture_rgba`. |
| `15_touch` | `ex_15_touch` | Every finger as a ring, taps vs. swipes, counters, touch-as-mouse toggle. Best on a phone: `task web:lan WEB_DIR=examples/15_touch`. |
| `16_compute` | `ex_16_compute` | Game of Life offloaded to the GPU (`compute` feature): `update` submits generations through a `ComputeSubmitter`, a ping-pong kernel paints a storage texture, the live-cell count comes back via a non-blocking read-back ring. |
| `17_virtual_resolution` | `ex_17_virtual_resolution` | A 320 × 180 scene scaled onto the window: integer, fit and stretch modes, nearest vs. linear, mouse in canvas pixels, built-in pixel font. |
| `18_post` | `ex_18_post` | Post-processing: the `crt` feature's CRT filter (presets, afterglow, curvature) and a custom WGSL posterize effect on the canvas. |
| `19_palette` | `ex_19_palette` | Indexed colour: palette cycling, a day-night palette crossfade, an indexed sprite and Bayer-dithered shading. |
| `20_lit_scene` | `ex_20_lit_scene` | Lit 3D scene in HDR: point lights brighter than white, ground mist, bloom and ACES tonemapping; native and web. |
| `21_noneuclidean` | `ex_21_noneuclidean` | An impossible building to walk through, drawn as a blueprint: a tunnel that is 40 m long inside a thin slab and 3 m on the way back, stairs that lead down to where they began, a room that takes two laps around its pillar, a passage that puts the player on the wall of the hall it left (around a mandelbulb in a jar), one that lets out an eighth the size beside a model of the building, which is the building, and a gate on the lawn that leads somewhere from its front only. Doorways show the next place through scene views; native and web. |
| `22_dlaa` | `ex_22_dlaa` | DLAA (DLSS at native resolution) on the HDR scene through `dlss_wgpu`: camera jitter, the toolkit's motion vectors with a turning tower, DLSS's own instance and device via `instance_factory` / `device_factory`. NVIDIA RTX and Vulkan only; outside the workspace, as it needs the DLSS SDK to build: `DLSS_SDK=... task example:dlaa`. |
| `23_pbr` | `ex_23_pbr` | Physically based materials (`MaterialDesc::pbr`): spheres sweeping metallic against roughness, a floor with a base colour and a surface map (occlusion, roughness, metallic), two orbiting lamps, image-based lighting from the sky or a studio `.hdr` (E), auto exposure (X), subsurface scattering in wax, jade and a leaf (S), ambient occlusion and contact shadows (O), AgX tonemapping; native and web. |
| `24_probes` | `ex_24_probes` | Light probes (`Lights::probes`) in a room with a red and a green wall and a circling lamp: bounce light tints the blocks and fills their shadows (G); traced where the GPU has ray queries; native and web. |
| `25_ray_reconstruction` | `ex_25_ray_reconstruction` | A path-traced room, one light path per pixel with wgpu's ray queries, denoised and upscaled by DLSS Ray Reconstruction through `dlss_wgpu`, as a `PostStage::Scene` effect. NVIDIA RTX and Vulkan only; outside the workspace, as it needs the DLSS SDK to build: `DLSS_SDK=... task example:rr`. |
| `26_indirect` | `ex_26_indirect` | 10 000 meshes in one indirect draw (`compute` feature): a mesh arena, an instance set, and a compute shader that culls against the camera's view each frame; F shows from above what it left out. |
| `bouncing_ball` | `bouncing_ball` | A faux-3D tumbling beachball shaded through the sprite batcher. |

## Audio

`ctx.audio` is an `Option<Audio>` (`None` when there is no output device; the game runs muted).
Every play call returns a `SoundHandle` that controls that instance, so volume, pausing and
looping need no direct `kira` dependency (`kira` is re-exported from the prelude for anything
beyond that, at the toolkit's version):

```rust
let music = ctx.load_sound("music.ogg")?;           // Option<SoundId>; load in init
if let (Some(audio), Some(id)) = (&mut ctx.audio, music) {
    // Loop at 30% volume; `deferred` queues it until the browser allows audio.
    let handle = audio.play_with(id, PlayOptions::looped().volume(0.3).deferred())?;
    handle.set_volume(0.5);                          // or set_volume_db / fade_volume
    handle.pause();                                  // resume, stop, is_playing, is_finished
}
```

Plain `audio.play(id)` plays once. On the web it fails with `AudioError::NotStarted` until the
player's first key press, click or touch, so log or ignore its error rather than `?`-ing it in
`update`. `examples/07_audio` shows one-shots, synthesized effects, synth music and a stream.

Audio produced while it plays (a running synth, an emulated sound chip) goes through
`play_stream`: the source is any `FnMut(&mut [f32]) + Send` (or an `AudioStream`), called on the
audio thread for mono samples at the rate you name, and the returned `StreamHandle` controls
it. No decoder thread is involved, so it works on the web as well:

```rust
let mut phase = 0.0f32;
let tone = audio.play_stream(
    move |out: &mut [f32]| {
        for s in out {
            *s = (phase * std::f32::consts::TAU).sin() * 0.2;
            phase = (phase + 440.0 / 48_000.0).fract();
        }
    },
    48_000,
)?;
tone.set_volume(0.5);                                // pause, resume, stop
```

### Chiptune music and effects (`synth` feature)

The optional `synth` feature plays music and effects without any audio files, on [synthie],
a SID-flavoured chiptune synthesizer (oscillators, filters, envelopes, arpeggiator, drum
machine, effects). It is off by default; turn it on with
`cargo add game-toolkit --features synth` (or add `"synth"` to the dependency's `features`).

Music is written in tracker notation, one lane per synth channel and one cell per row, and
played live with `play_synth`. It's sequenced sample-accurately on the audio thread and mixed by
kira like every other sound, so it works on the web too:

```rust
use synth::{ChannelNo, DrumHit, Preset, Song, Tempo};

let song = Song::new(Tempo::bpm(128.0, 2))           // one row per eighth note
    .patch(Preset::PwmLead.params())                 // @0
    .patch(Preset::C64Bass.params())                 // @1
    .lane(ChannelNo(0), "A4@0 . C5 . E5 . D5 C5 | E5 . . . - . . .")?
    .lane(ChannelNo(1), "A2@1 A3 A2 A3 A2 A3 A2 A3 | E2 E3 E2 E3 E2 E3 E2 -")?
    .lane(ChannelNo(3), "k+c h s h k k s h | k h s h k s s s")?;
let music = audio.play_synth(song, PlayOptions::looped().volume(0.4).deferred())?;
music.fade_volume(0.1, Duration::from_millis(300)); // duck; pause, resume, stop
let _ = music.drum(DrumHit::Crash);                  // live events on top of the song
```

Keep the returned `SynthHandle`: dropping its last clone stops the music. A song played without
`looped` ends by itself once its tails have rung out.

Effects and jingles render to mono PCM once with `Synth` and play with `play_samples`:
`blip` / `coin` / `thud`, a single note (`render`), timed overlapping notes and drum hits
(`render_phrase`), or one pass of a `Song` (`render_song`). See the synthie
[pattern notation](https://docs.rs/synthie/latest/synthie/pattern/) for every cell type.

## Aseprite

`game-toolkit-aseprite` reads both Aseprite formats into the same `SpriteSheet`:

```rust
// Native binary: frames are flattened and packed into one atlas texture.
let sheet = ctx.load_aseprite("character.aseprite")?;

// Exported sprite sheet: a PNG atlas plus its Aseprite JSON sidecar.
let sheet = ctx.load_aseprite_json("sheet.png", "sheet.json")?;

// Play a tag (or `sheet.full_animation()` when a sheet has no tags).
let mut player = AnimationPlayer::new(&sheet, "walk").unwrap();
player.advance(&sheet, dt);
let (uv_min, uv_max) = player.current_uv(&sheet);
```

`ctx.load_aseprite*` (from the prelude's `LoadAseprite` trait) read through `ctx.assets`, so
they work on the web too. The underlying `SpriteSheet::from_aseprite_bytes` /
`from_aseprite_json_bytes` take bytes; the path-taking `SpriteSheet::load_aseprite` /
`from_aseprite_json` are native-only.

Both the hash and array `frames` layouts of the exported JSON are accepted, and tag
directions (forward / reverse / ping-pong) drive playback.

## Tools

`tools/atlas-packer` is an offline CLI that packs a directory of PNGs into one atlas:

```sh
cargo run -p atlas-packer -- --input sprites/ --output atlas.png --metadata atlas.json
# options: --max-size 2048 --padding 2
```

It writes the atlas PNG plus an Aseprite-compatible JSON sidecar, so the result loads with
no extra code via `SpriteSheet::from_aseprite_json(&mut ctx.gfx, "atlas.png", "atlas.json")`.

`ctx.gfx.request_screenshot("shot.png")` saves a PNG of the next presented frame, read back
from the surface with [miniscreenshot-wgpu](https://github.com/sunsided/miniscreenshot).

`tools/bench` draws fixed 2D and 3D scenes and reports, per scene, the CPU time of the draw
calls and the GPU time of each render pass (`ctx.gfx.set_pass_timing`):

```sh
task bench                                 # every suite: 2d, pixel, 3d, 3d-hdr
task bench -- --save target/bench.tsv      # keep the numbers of a known-good build
task bench -- --compare target/bench.tsv   # fails when a scene's GPU time grew by 15 % (CPU: 40 %)
```

The numbers belong to one machine and picture size, so a saved run is not committed. It draws
without a window, frame after frame, so it needs no display and none paces it (a GPU that waits
for one clocks down, and every pass reads longer), but nothing else should be on the GPU.
`--window` draws into a window instead and adds `2d/egui`.

## 3D

Static meshes are drawn instanced and depth-tested through a `Camera3D`, under
the 2D layers, which composite on top (HUD, menus, text). It needs a depth buffer
(`AppConfig::depth_format`); `templates/jam-3d` starts from a spinning cube with a 2D HUD.

```rust
let cube = ctx.gfx.create_mesh(&vertices, &indices); // [MeshVertex] + [u16]
ctx.gfx.camera3d.eye = [0.0, 1.6, 6.0];              // perspective Camera3D
// ctx.gfx.camera3d.ortho_height = Some(6.0);        // orthographic instead: 6 world units tall

// each frame, via the painter:
let model = transform::mul(&transform::translation([x, 0.0, 0.0]), &transform::rotation_y(t));
p.mesh(cube, model, [0.4, 0.8, 0.45, 1.0]);
```

Mesh vertices carry a position, normal, UV, sRGB tint and four free floats, with `u16` or `u32`
indices; instances are tinted and carry four free floats. The built-in shader lights them from
`ctx.gfx.lights`: ambient, one directional light and hundreds of point lights (Lambert diffuse; all
but the first eight are sorted into clusters of the view), with optional distance and height fog and shadows from the directional light (cascaded, if you give
it several areas) and up to four point lights. Materials (`create_material`) plug your own WGSL
fragment and vertex stages into the same pass, with cut-out (alpha-to-coverage) and sorted
transparent blending; `MESH_WGSL`, `SCENE_WGSL` and the exposed vertex layouts and bind groups
let fully custom pipelines draw the same meshes with the same lighting. Mesh textures, glTF loading and a follow
camera are future work.

## Vector graphics

The optional `vector` feature adds a [vello](https://github.com/linebender/vello) backend
for high-quality 2D vector content. `painter.vector(|scene| ...)` hands the frame's
`vello::Scene`; vello renders it to an offscreen target that composites on top of the
sprite/primitive/text layers. It is compute-based and needs higher device limits, so it is
off by default. On adapters without compute shaders (WebGL2 in the browser) vector drawing is
skipped with a logged error.

```rust
use vello::{kurbo::{Affine, Circle}, peniko::{Color, Fill}};
p.vector(|scene| {
    scene.fill(Fill::NonZero, Affine::IDENTITY, Color::from_rgb8(240, 140, 168), None,
               &Circle::new((400.0, 300.0), 120.0));
});
```

## GPU compute

The optional `compute` feature (`game_toolkit::compute`, crate `game-toolkit-compute`) wraps the
wgpu plumbing GPU simulations repeat. A `Kernel` is a WGSL compute shader with its `@group(0)`
layout; `PingPong<T>` holds two storage buffers with bind groups prebuilt for both orderings;
`ReadbackRing<T>` copies small results into a ring of staging buffers and returns them a few
frames later without blocking (so it works on WebGPU); `StorageTexture` is written by a kernel
and drawn like any texture. `ComputeSubmitter` offloads a simulation: it submits steps from
`update` in their own submissions at the simulation's rate, separate from the frame, and skips
a step while the GPU is still busy with earlier ones, so simulation load can't stall
rendering. Rendering stays on the GPU too: draw the `StorageTexture`, or use a `PingPong`
buffer directly as a vertex/instance buffer in your own pass.

```rust
// init
let kernel = Kernel::builder("life", include_str!("life.wgsl"))
    .workgroup_size([8, 8, 1]) // the shader can use @workgroup_size(WORKGROUP_SIZE_X, WORKGROUP_SIZE_Y)
    .bindings(&[Binding::StorageRead, Binding::StorageReadWrite, Binding::StorageTextureWrite(StorageTexture::FORMAT)])
    .build(ctx.gfx.device());
let tex = StorageTexture::new(&mut ctx.gfx, 256, 256, "life");
let groups = cells.bind_groups(ctx.gfx.device(), &kernel, &[tex.binding()]);
let sim = ComputeSubmitter::new("life", 2);

// update: offload a step, unless the GPU still has two in flight
sim.try_submit(ctx.gfx.device(), ctx.gfx.queue(), |encoder| {
    kernel.dispatch_for(encoder, groups.current(&cells), 256, 256);
    cells.swap();
});

// render: draws the latest submitted state (`frame.encoder_mut()` also works for
// per-frame compute)
p.sprite(tex.id(), [0.0, 0.0], [512.0, 512.0]);
```

There is no compute on WebGL2 (the browser fallback without WebGPU): check
`ctx.gfx.supports_compute()` first. `examples/16_compute` is the full version. Simulation
crates that shouldn't depend on the toolkit can use `game-toolkit-compute` with
`default-features = false`: everything but `StorageTexture` then needs only `wgpu` (re-exported
as `game_toolkit_compute::wgpu`), no window.
`Graphics::register_texture` makes any wgpu texture of your own drawable as a `TextureId`.

## Web (wasm32)

The toolkit builds for the browser (`wasm32-unknown-unknown`) from the same game code. wgpu uses
WebGPU where the browser has it and falls back to WebGL2 otherwise; audio goes through WebAudio and
gamepads through the Gamepad API. [trunk](https://trunkrs.dev) does the bundling:

```sh
rustup target add wasm32-unknown-unknown
cargo install trunk --locked
task web                              # serve examples/13_web at http://localhost:8080
task web:lan                          # same, reachable from phones on your network
PROFILE=release task web:build        # dist/ ready to upload (itch.io, GitHub Pages)
```

A crate needs an `index.html` (`<link data-trunk rel="rust">` plus `<link data-trunk
rel="copy-dir" href="assets">`) and a `Trunk.toml`; `examples/13_web` and both jam templates ship
one. Differences from native:

- **Assets are preloaded.** The browser can only fetch asynchronously, so before `Game::init`
  the toolkit fetches every file listed in `assets/manifest.txt` (one path per line;
  `task assets:manifest` regenerates it) or in `AppConfig::web_preload`. After that,
  `ctx.load_*` and `ctx.assets.read` work synchronously as usual. Native debug builds read
  the manifest too and log a warning when a loaded file isn't listed, so a forgotten entry
  shows up before the web build breaks. The path-taking
  `Graphics::load_texture` / `Audio::load_sound` are native-only; use the `*_bytes` variants or
  the `ctx.load_*` helpers.
- **Audio starts on the first key press, click or touch** (browsers block audio before a user
  gesture). Sounds can be loaded right away; `Audio::play` fails with `AudioError::NotStarted`
  until then, and `PlayOptions::deferred` plays queue until it happens.
- **Not available:** hot-reload (`Assets::watch` is a no-op), `Graphics::request_screenshot`,
  and vello on WebGL2. `ctx.quit()` stops the loop but leaves the page.
- **Black canvas on a dual-GPU laptop:** Chrome may fail to present from the discrete GPU. The
  toolkit then logs `wgpu device lost` and sends `GameEvent::DeviceLost`. Set
  `AppConfig::power_preference` to `wgpu::PowerPreference::LowPower`, or force WebGL2 (no
  compute, no vello) with `AppConfig::backends` set to `wgpu::Backends::GL` on the web.
- **Text** uses an embedded DejaVu Sans, since there are no system fonts
  (`Graphics::load_font_bytes` adds more).
- Logs and panics go to the browser console (unless the game installs its own logger).
- `AppConfig::canvas_id` renders into an existing `<canvas id="...">`; by default a canvas is
  appended to `<body>`.

A release build of `13_web` is about 6.8 MB of wasm (2.6 MB gzipped).

## Randomness

`game-toolkit-core` ships a small deterministic xorshift64* generator, exposed per-`Context` as
`ctx.rng` and seeded by `AppConfig::random_seed`. The same seed reproduces the same sequence across
runs and platforms, which is handy for debugging and replays. It is not cryptographically secure -
use it for gameplay (procedural generation, jitter, AI variation), not secrets.

```rust
let r = ctx.rng.next_f32();         // [0.0, 1.0)
let face = ctx.rng.range_u32(1..7); // 1..=6
ctx.rng.reseed(seed);               // restart the stream
```

## Development

Common tasks run through [go-task](https://taskfile.dev) (`Taskfile.dist.yaml`):

```sh
task               # list tasks
task ci            # fmt check + clippy + tests
task run:3d        # run an example (see task --list for example:* shortcuts)
task web           # serve examples/13_web in the browser (WEB_DIR=... for another crate)
task web:lan       # same, on all interfaces, to open it on a phone (trunk prints the LAN URLs)
task check:wasm    # clippy for wasm32-unknown-unknown (part of task check)
task atlas -- --input sprites/ --output a.png --metadata a.json
task publish:dry   # trial publish all crates in order (task publish releases for real)
```

The generated jam templates ship their own `Taskfile.yaml` too.

## How it compares

game-toolkit is a library, not an engine: you own the game loop and the state, it brings a
window, a renderer, input, audio and assets. There is no editor, scene graph, physics or
required ECS. What it adds instead is aimed at the 48 hours of a jam: a working native + web
project from a template, Aseprite files loaded as they are, music and effects without audio
files, retro presentation (virtual resolution, CRT, indexed palettes), and direct access to
wgpu when you need your own pass or compute shader.

| | Model | Rendering | 2D / 3D | Editor | Web |
|-|-------|-----------|---------|--------|-----|
| **game-toolkit** | `Game` trait with `init` / `update` / `render` and a batched `Painter` | wgpu, open to custom passes and compute | 2D, plus instanced 3D meshes under a 2D HUD | no | yes, same code (WebGPU, WebGL2 fallback) |
| [Bevy](https://bevy.org) | ECS, plugins, everything is systems | wgpu | both, full feature set | no | yes |
| [Fyrox](https://fyrox.rs) | scene graph with scripts, "like Godot, but in Rust" | own renderer | both | yes | examples run in the browser |
| [Godot](https://godotengine.org) + [godot-rust](https://godot-rust.github.io/) | Rust classes in a Godot 4 project via GDExtension | Godot's | both | yes, Godot's | Godot export; Rust on web is experimental |
| [macroquad](https://github.com/not-fl3/macroquad) | immediate-mode free functions, async main loop | miniquad (OpenGL) | 2D-focused | no | yes |
| [ggez](https://github.com/ggez/ggez) | `EventHandler` trait, LÖVE-inspired | wgpu | 2D, some 3D | no | not officially |

Roughly:

- **Bevy** when the game will grow past the jam, or you want ECS everywhere, a large plugin
  ecosystem and a full 3D renderer. You pay for it in compile times, a new mental model, and
  breaking releases about every three months.
- **Fyrox** or **Godot with godot-rust** when you want an editor to lay out levels and scenes.
  Godot also brings its mature tooling, export pipeline and asset library.
- **macroquad** for the smallest dependency tree and fastest builds, with free functions and
  no structure to learn.
- **ggez** for the closest model to game-toolkit (a trait you implement, on wgpu), if you do not
  need the browser.
- **game-toolkit** when you want macroquad-level directness on wgpu, the web build working from
  minute one, and the jam extras above in one dependency.

Others on [Are we game yet?](https://arewegameyet.rs/ecosystem/engines/) include
[Notan](https://github.com/Nazariglez/notan) (2D, glow, strong web support; in slow maintenance
mode), [Tetra](https://github.com/17cupsofcoffee/tetra), [Piston](https://github.com/PistonDevelopers/piston),
[nannou](https://nannou.cc) for creative coding, and bindings to raylib and SDL3.
[Comfy](https://github.com/darthdeus/comfy), a wgpu-based 2D toolkit with similar goals, is
archived.

## Status

Published on [crates.io](https://crates.io/crates/game-toolkit). The 2D runtime, input
(keyboard / mouse / gamepad), audio, assets, text, tilemap, egui overlay, Aseprite loading,
optional depth/MSAA, the 3D mesh path, a deterministic seedable RNG, browser (wasm32) builds, ECS glue, synthie chiptune music, the atlas-packer CLI, and
`cargo-generate` jam templates are all in place. Still pre-1.0, so the API may shift between minor versions; roadmap and
open workstreams live in the [toolkit epic](https://github.com/sunsided/game-toolkit/issues/15).

## License

Licensed under any of, at your option:

- [European Union Public Licence v. 1.2](https://github.com/sunsided/game-toolkit/blob/main/LICENSE-EUPL-1.2) (`EUPL-1.2`)
- [MIT License](https://github.com/sunsided/game-toolkit/blob/main/LICENSE-MIT) (`MIT`)
- [Apache License, Version 2.0](https://github.com/sunsided/game-toolkit/blob/main/LICENSE-APACHE-2.0) (`Apache-2.0`)

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this work by you shall be licensed as above, without any additional terms or conditions.

## Made with game-toolkit

- [**Cookie D'oh!**](https://github.com/sunsided/cookie-doh) ([play in the browser](https://sunsided.github.io/cookie-doh/)):
  a C64/Amiga-era arcade game about accepting every cookie the Internet throws at you. A complete
  game on the toolkit, native and web from the same code, with keyboard, gamepad and touch.
- [**Cheesed!**](https://github.com/sunsided/cheesed) ([play in the browser](https://sunsided.github.io/cheesed/)):
  a thrilling action adventure in DOS-era dress. The Mouse. The Cheese. The Destiny. Native and
  web from the same code, with procedural music from title-screen metal to a music-box minuet.
- [**QBasic Gorillas**](https://github.com/sunsided/gorillas.rs) ([play in the browser](https://games.markusmayer.dev/gorillas/)):
  GORILLAS.BAS of 1991, ported statement by statement onto
  [game-toolkit-dosvideo](https://github.com/sunsided/game-toolkit-dosvideo)'s emulated VGA card
  and PC speaker, and checked pixel for pixel against QBasic. Native and web.
- [**SPORAGON**](https://github.com/sunsided/sporagon) ([play in the browser](https://games.markusmayer.dev/sporagon/)):
  a Hexxagon-style mould war on a cracked egg tray in a rundown fridge, in 640x480 with 256
  colours on [game-toolkit-dosvideo](https://github.com/sunsided/game-toolkit-dosvideo)'s VESA
  SVGA card. Every colony, slime bridge and stain is painted procedurally at startup. Native and
  web.
- [**The Lock-Keeper's Night**](https://github.com/sunsided/lock-keeper) ([play in the browser](https://games.markusmayer.dev/lock-keeper/)):
  a 1923 canal murder, written into a constable's notebook by candlelight. Interactive fiction
  on [loremaster](https://github.com/sunsided/loremaster) and game-toolkit. Native and web.

[synthie]: https://github.com/sunsided/synth
