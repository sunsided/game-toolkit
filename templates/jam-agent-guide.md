<!-- source note
Source of truth for the game-toolkit guide. `task sync:templates` (tools/sync-guide.sh) stamps
it into templates/*/CLAUDE.md whole, and into crates/prelude/src/guide.md (docs.rs) without the
agent-only blocks. Edit here, never the copies. No literal double braces (cargo-generate).
-->
<!-- agent-only -->
# Agent guide

This is a [game-toolkit](https://github.com/sunsided/game-toolkit) jam project. The whole
runtime API is re-exported from one prelude, so you don't need to read the toolkit's source to
write a game - this file is the cheatsheet. For depth: [docs.rs/game-toolkit](https://docs.rs/game-toolkit),
and the runnable upstream examples (see the bottom of this file).
<!-- /agent-only -->

```rust
use game_toolkit::prelude::*;
```

## The game loop

Implement the `Game` trait and hand it to `run`. Only `init` / `update` / `render` are required:

```rust
struct MyGame { /* your state */ }

impl Game for MyGame {
    fn init(ctx: &mut Context) -> Result<Self> { Ok(Self { /* ... */ }) }
    fn update(&mut self, ctx: &mut Context, dt: f32) { /* input + simulation, dt in seconds */ }
    fn render(&mut self, ctx: &mut Context, frame: &mut Frame) { /* draw */ }

    // Optional hooks (default no-ops):
    fn event(&mut self, ctx: &mut Context, e: &GameEvent) {}        // Resized / FocusChanged / CloseRequested / CanvasAttached / DeviceError (web) / DeviceLost
    fn raw_window_event(&mut self, ctx: &mut Context, e: &winit::event::WindowEvent) -> bool { false } // return true = consumed (egui)
    fn shutdown(&mut self, ctx: &mut Context) {}
}
```

There is no `fixed_update`: set `AppConfig::fixed_timestep` instead and `update` is called with a
fixed `dt` (zero, one or several times per frame); leave it `None` for variable `dt`. `render`
runs once per frame either way; with a fixed step, `ctx.time.alpha` (`0.0..1.0`) is how far the
frame is into the next step, for interpolating positions. `dt` is capped at
`AppConfig::max_frame_time` (250 ms), so a long frame or time in the background slows the game
down for one frame instead of fast-forwarding it. With a sillyecs world, leave `fixed_timestep`
at `None`: the world runs its own fixed phases (see the `game-toolkit-ecs` docs).

## Context

`ctx` carries the whole runtime. Fields:

| Field | Type | Use |
|-------|------|-----|
| `ctx.gfx` | `Graphics` | renderer: textures, meshes, cameras, screenshots, `size()` |
| `ctx.input` | `Input` | keyboard / mouse / gamepad |
| `ctx.audio` | `Option<Audio>` | sound - `None` when no device (runs muted); guard with `if let Some(a) = &mut ctx.audio` |
| `ctx.assets` | `Assets` | asset bytes (`read`), path resolution, hot-reload watcher |
| `ctx.time` | `Time` | `elapsed`, `delta` (`Duration`), `frame: u64`, `fps: f32`, `alpha: f32` (fixed-step interpolation) |
| `ctx.rng` | `Rng` | deterministic xorshift64* RNG: `next_f32()`, `range_u32(a..b)`, `range_usize(a..b)`, `reseed(seed)` |
| `ctx.window` | `Arc<Window>` | the winit window |
| `ctx.quit()` | | request shutdown |
| `ctx.load_texture(p)` | `Result<TextureId>` | PNG from the asset root (native + web, hot-reloadable natively) |
| `ctx.load_sound(p)` | `Result<Option<SoundId>>` | wav/ogg/flac/mp3 from the asset root; `Ok(None)` when muted |

## Virtual resolution (pixel art)

Chain `.with_virtual_resolution((320, 180))` onto `AppConfig` to draw everything into a small canvas
that is scaled onto the window with crisp pixels. `scale_mode`: `ScaleMode::Integer` (default;
whole multiples, the leftover window is `border_color`), `ScaleMode::Fit` (fractional, keeps
aspect) or `ScaleMode::Stretch`; `scale_filter`: `ScaleFilter::Nearest` (default) or `Linear`.
With a canvas, `ctx.gfx.size()`, the cameras, `ctx.input.mouse_pos()`/`mouse_delta()` and touch
positions are all in canvas pixels, so layout code is unchanged; `ctx.gfx.window_size()` and
`ctx.input.mouse_pos_window()` give the window's. All change at runtime:
`ctx.gfx.set_virtual_resolution(..)`, `ctx.gfx.set_scale_mode(..)`, `ctx.gfx.set_scale_filter(..)`,
`ctx.gfx.set_border_color(..)`.
Text is drawn at canvas resolution too. For your own render passes, `p.custom(layer, |pass| ..)`
(see Drawing) runs them at a painter layer, so they can go under sprites and text;
`ctx.gfx.canvas_view()` is the canvas itself, for passes after the painter has flushed.
`ctx.gfx.flush_pending(frame)` (or the end of the frame) scales the canvas onto the window, after
which overlays like egui draw at window resolution.

## Pixel fonts

TrueType text (`p.text`) is anti-aliased; on a pixel-art canvas use bitmap fonts instead. They
draw at whole-number scales on the pixel grid, as sprites (so they sort with sprites by layer):

```rust
p.pixel_text([4.0, 4.0], "SCORE 1200", 1, Color::WHITE);   // built-in 5x7 font, 8 px lines
let size = ctx.gfx.builtin_font().measure("SCORE 1200", 1); // [w, h] in whole pixels
let font = ctx.load_bitmap_font("font.png", &GridLayout::ascii(8, 8))?; // glyph sheet
let fnt = ctx.load_bmfont("fonts/tiny.fnt")?;               // BMFont text .fnt + its page
p.bitmap_text(&font, [10.0, 20.0], "Hello\nworld", 2, Color::WHITE);
```

`GridLayout { cell, chars, proportional, spacing }`: `proportional: true` trims each glyph to its
inked columns. Draw sheets in white and colour with the tint. `bitmap_text_ex` /
`pixel_text_ex` take a layer.

## Post-processing

Full-screen effects run after the scene, in two stages: `PostStage::Canvas` (at the virtual
resolution, before the upscale: palette tricks, dithering) and `PostStage::Window` (after it, at
window resolution: scanlines, masks, bloom). Without a virtual resolution both run at window size.
With `hdr: true` a third stage, `PostStage::Scene`, runs on the HDR 3D scene before bloom and the
tonemap; its `PostPass` also has `depth` and `camera` (a `SceneCamera`), for fog or ambient
occlusion. Implement `PostEffect` for it; `ShaderEffect` doesn't bind the depth. With MSAA the
depth is a copy that costs a pass over the scene: an effect of yours that doesn't read it says so
with `fn uses_depth(&self) -> bool { false }`. A temporal effect (TAA, motion blur, DLSS) asks
for motion vectors with `fn uses_motion(&self) -> bool { true }` and reads `pass.motion` (where
each pixel was the frame before minus where it is, in pixels, without the `Camera3D::shift`
jitter). Moving meshes then say where they were:
`MeshInstance::new(model, tint).with_previous(last_frames_model)`. What moves in a vertex stage
of your own (wind in a `frame.custom` pass) draws its vectors again in
`frame.custom_motion(&mut ctx.gfx, |m| ..)`: a pipeline on `MotionPass::FORMAT` and
`DEPTH_FORMAT`, `m.layout` at group 0, WGSL starting with `MOTION_WGSL`, placing the vertex at
`motion.drawn * world_now` and writing
`vec4(motion_between(motion.then * world_then, motion.now * world_now), 0.0, 0.0)`: the
matrices take world positions to clip space, `world_then` is where the vertex was with last
frame's wind.

```rust
let fx = ShaderEffect::new(&ctx.gfx, "invert", r#"
    @fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
        let c = textureSample(input_tex, nearest_sampler, in.uv);
        return vec4<f32>(1.0 - c.rgb, c.a);
    }
"#);
let id = ctx.gfx.add_post_effect(PostStage::Canvas, fx);
ctx.gfx.set_post_effect_enabled(id, false);
```

The shader gets `input_tex`, `nearest_sampler`, `linear_sampler`, `history_tex` (previous output,
with `.with_history()`), the `post` uniform (`size`, `canvas_size`, `window_size`,
`canvas_origin`, `canvas_extent`, `time`, `frame`, `indexed`) and `VsOut { pos, uv }`; it defines
`fs_main`. With indexed colour, `indices_tex` / `index_at(canvas_px)` give the palette index
behind each canvas pixel (`post.indexed == 1u`), e.g. to make only some entries glow.
`.with_source(texture_id)` binds a texture of your own as `source_tex` (`post.source == 1u`),
e.g. an emulated screen uploaded each frame with `ctx.gfx.update_texture_rgba`; a hand-written
`PostEffect` gets any texture through `pass.texture(id)`.
`ShaderEffect::with_params(&gfx, label, wgsl, &pod)` adds `@group(1) @binding(0) var<uniform>
params`, updated with `gfx.post_effect_mut::<ShaderEffect>(id).unwrap().set_params(&pod)`.
Implement `PostEffect` for multi-pass effects. Feature `crt`: `CrtEffect::new(&ctx.gfx,
CrtSettings::arcade())` (also `subtle`, `consumer_tv`, `pc_monitor`) in `PostStage::Window`, with
scanlines locked to canvas rows; it also makes fractional `ScaleMode::Fit` look even. Its bloom
follows brightness, or only chosen palette entries on an indexed canvas:
`.with_bloom_source(BloomSource::indices(LAVA..LAVA + 8))`. `.with_beam(CrtBeam::new(min, max, blur))`
models the electron beam (lines that widen with brightness, a horizontal blur that melts
dithering), `.with_monochrome(color)` makes a green or amber screen
(`CrtSettings::monochrome_monitor(color)`), `corner_radius` rounds the tube.
`.with_source(CrtSource::new(texture, rect, region))` filters a texture of your own (an emulated
screen) into a rectangle instead of the canvas, with scanlines on its lines.

## Indexed colour (feature `indexed`)

Draw palette indices instead of colours; the end of the frame looks them up in a 256-entry
`Palette`, so swapping, crossfading or cycling palette entries recolours the screen for free.

```rust
ctx.gfx.enable_indexed(&Palette::from_hex(&[0x000000, 0x8cc8f0, 0x4a9a3a]));
ctx.gfx.set_palette(1, &night);                 // rows 0..PALETTE_ROWS (16)
ctx.gfx.set_palette_blend(0, 1, t);             // crossfade row 0 -> 1
ctx.gfx.add_palette_cycle(PaletteCycle { start: 16, len: 8, speed: 10.0 }); // steps/s, <0 reverses
let (tex, png_palette) = ctx.load_indexed_texture("tiles.png")?; // indexed PNG, kept as indices
p.rect(pos, size, Color::index(2));             // shapes, text: palette index as colour
```

Indices ride in the canvas's red channel, so draw them fully opaque and untinted (circle edges
are anti-aliased and blend indices). `IndexedImage` builds index textures by hand
(`create_indexed_texture`). Your own shaders (a `p.custom` pass) write index `i` by returning
`index_out(i)` and read one back with `index_in(texel)`, from `INDEX_WGSL` (prepend it), with
blending off. Post effects see the resolved colours, plus the indices (see Post-processing).
Every effect shader also has
`bayer4(p)` / `bayer8(p)` ordered-dither thresholds (`BAYER_WGSL` for your own shaders); add a
world-anchored offset to `p` so the pattern doesn't crawl.

## Drawing: the Painter

In `render`, get a `Painter` for the frame, then issue draw calls. The painter flushes on drop.
All positions are pixels (top-left origin). Colors are `impl Into<Color>`: a `Color`
(`Color::WHITE`, `Color::hex(0xff8800)`, `Color::rgb8(..)`, `.with_alpha(0.5)`, `.lerp(..)`) or
an `[r, g, b, a]` array in `0.0..=1.0`. Layers are `impl Into<Layer>`: a bare integer or a named
`const HUD: Layer = Layer(3);`.

```rust
let mut p = frame.painter(&mut ctx.gfx);
p.clear([0.07, 0.08, 0.11, 1.0]);
p.rect(pos, size, color);                 // also rect_outline(pos, size, thickness, color)
p.circle(center, radius, color);          // also circle_outline(center, radius, thickness, color)
p.line(a, b, thickness, color);
p.quad([a, b, c, d], color, layer);       // filled convex quad; also polygon(&points, color, layer)
p.triangles(&verts, &indices, color, layer); // raw filled triangle list
// gradients: quad_colored(points, [c0, c1, c2, c3], layer), polygon_colored, triangles_colored
// blend modes: quad_ex / polygon_ex / triangles_ex(..., layer, BlendMode::Additive)
// textured, perspective-correct (road segments, mode-7 floors). UVs past 0..1 clamp, or
// tile after ctx.gfx.set_texture_wrap(tex, TextureWrap::Repeat) (keep atlases on Clamp):
p.quad_textured(tex, [a, b, c, d], [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], color, layer, BlendMode::Alpha);
p.text(pos, "hi", 24.0, color);           // unlayered: on top of everything
p.text_ex(pos, "hi", 24.0, color, layer); // layered: covered by higher layers (pause overlay)
let [w, h] = p.measure_text("hi", 24.0);  // also ctx.gfx.measure_text, outside render
p.sprite(tex, pos, size);                 // tex: TextureId from ctx.load_texture(...)
p.sprite_region(tex, src_pos, src_size, pos, size); // pixel rect of an atlas
p.mesh(mesh, model, color);               // 3D, depth-tested under all 2D content
```

Builders for draws with several options; each queues its draw when dropped, at the end
of the statement:

```rust
p.draw_sprite(tex, pos, size).region(src_pos, src_size).layer(CARS).flip_x_if(facing_left);
p.draw_rect(pos, size).color(Color::BLACK.with_alpha(0.6)).layer(Layer::TOP); // .outline(2.0)
p.draw_text([w / 2.0, 20.0], "PAUSED").size(48.0).align(Align::Center).layer(HUD);
```

Sprite builder: `region` (pixels), `uv`, `color`, `rotation`, `flip_x` / `flip_y` /
`flip_x_if(bool)`, `layer`, `blend`. Text builder: `size` (default 16), `color`, `align`
(`Left` / `Center` / `Right`, around `pos.x`), `layer` (default: unlayered).

Lower-level variants take an explicit layer: `sprite_ex(tex, SpriteInstance, layer, BlendMode)`,
`rect_ex(pos, size, color, layer, BlendMode)` (also `rect_outline_ex`, `line_ex`),
`circle_ex(center, radius, thickness, color, layer)`. Also `visible_rect()`. With the `vector`
feature: `p.vector(|scene| { /* vello::Scene */ })`.

Your own GPU work at a layer: `p.custom(layer, move |pass| ..)` runs when that layer draws,
before its sprites, shapes and text, in the frame's encoder. A full-screen shader background goes
under everything on `Layer::BOTTOM`. Build the pipeline for `ctx.gfx.surface_format()`,
`ctx.gfx.multisample()` and `ctx.gfx.depth_stencil()` and clone what it needs into the closure:

```rust
let (pipeline, bind_group) = (self.pipeline.clone(), self.bind_group.clone());
p.custom(Layer::BOTTOM, move |pass| {
    let mut rp = pass.begin_render_pass("background"); // loads, attaches depth
    rp.set_pipeline(&pipeline);
    rp.set_bind_group(0, &bind_group, &[]);
    rp.draw(0..3, 0..1);
});
```

For passes set up by hand, `pass.view`, `pass.resolve_target` and `pass.depth_view` are fields
next to `pass.encoder`, so `record(pass.encoder, pass.view)` borrow-checks. Draw into
`pass.view` and attach `pass.resolve_target` as it is: with MSAA it is `None` on a layer, where
the painter resolves once after all its passes.

Draw order: lower layers draw under higher ones. Within one layer, call order holds only for
draws with the same blend mode and texture, and untextured shapes (`rect`, `line`) sort under
textured sprites. Filled shapes (`quad*`, `polygon*`, `triangles*`) draw above a layer's
sprites and rects and below its circles, grouped by blend mode and texture like sprites; plain
alpha-blended shapes on one layer keep call order. Layered text (`text_ex`, or `draw_text`
with `.layer`) draws last within its layer; `p.text` draws above every layer. To draw a HUD
rect over a sprite scene, give it a higher layer with `rect_ex` instead of relying on call
order. Text positions are screen pixels: text doesn't follow the 2D camera.

Several painters per frame are fine: each one flushes when it drops, and a later painter draws
on top of everything an earlier one drew, custom passes included. So a 3D scene in one
painter's `p.custom` plus a HUD from a second `frame.painter(..)` shows in the same frame.

Atlas sprites with a layer or mirroring: `p.draw_sprite(..).region(..)` above, or
`SpriteInstance::at(pos, size).with_pixel_region(src_pos, src_size).flip_x()` into `sprite_ex`
(the painter looks the texture size up). `flip_x` / `flip_y` work on any UV range.

## Input

```rust
ctx.input.key_pressed(Key::Space)   // also key_held / key_released
ctx.input.mouse_pressed(MouseButton::Left) // mouse_held / mouse_released / mouse_pos() / mouse_delta() / scroll()
ctx.capture_mouse(true)?             // first-person look: hide and lock the cursor (web: on a click)
ctx.input.mouse_motion()             // raw movement this frame, also while the cursor is locked
ctx.input.any_pressed()             // "press any key": any non-modifier key, mouse/pad button or touch
// also any_key_pressed / any_mouse_pressed / keys_pressed() (iterator) / pad.any_button_pressed()
for t in ctx.input.touches_started() { /* t.id(), t.pos() */ } // touches() / touch(id) / touches_ended()
ctx.input.set_touch_emulates_mouse(true) // first finger = mouse + Left button (AppConfig::touch_emulates_mouse)
if let Some(pad) = ctx.input.first_gamepad() {
    let id = pad.id();
    let move_x = pad.axis(Axis::LeftStickX);   // -1.0..=1.0, feed into movement
    if pad.button_held(Button::South) {        // also button_pressed / button_released
        ctx.input.set_rumble(id, 0.6, 200);    // magnitude, duration_ms
    }
}
```

## Audio (`Option`)

```rust
// In init: load once. `None` = no audio device, the game runs muted.
let boom: Option<SoundId> = ctx.load_sound("boom.wav")?;
let music: Option<SoundId> = ctx.load_sound("music.ogg")?;

// Later: one-shot effect.
if let (Some(audio), Some(id)) = (&mut ctx.audio, boom) {
    let _ = audio.play(id); // -> Result<SoundHandle, AudioError>
}

// Music, e.g. in init: loop at 30% volume. `deferred` queues it until audio may start (web).
if let (Some(audio), Some(id)) = (&mut ctx.audio, music) {
    let handle = audio.play_with(id, PlayOptions::looped().volume(0.3).deferred())?;
    handle.set_volume(0.5); // linear; also set_volume_db, fade_volume(v, Duration)
    handle.pause();         // resume, stop, is_playing, is_paused, is_finished
}
```

Keep the `SoundHandle` to control the sound later; dropping it lets the sound play out.

In the browser, audio starts on the player's first key press / click / touch (a browser rule),
or without one if the page already had one (the player clicked through to the game). Chromium
says so at once, so `audio.is_started()` is already `true` in `init`; Firefox and Safari take up
to ~1.5 s, so audio starts a few frames in - poll `is_started()` before showing a "click to
start" screen. If the host page tells the game the player is back (they may have clicked the
page since), call `ctx.start_audio_if_allowed()` to check again. Before audio starts `play` fails with `AudioError::NotStarted` (check `audio.is_started()`), so don't
`?` it in `update` - log or ignore it, or use `PlayOptions::deferred` for music.

`audio.suspend()` / `audio.resume()` pause and continue everything at once (a pause menu). On
the web, if the host page takes the canvas out of the document, the toolkit suspends the audio
by itself and sends `GameEvent::CanvasAttached(false)` / `(true)` on the first frame after the
canvas is back - pause gameplay there if you want to.

### Chiptune music and effects (`synth` feature)

No audio files needed: write music in tracker notation and play it live on the built-in synth
(synthie), sequenced sample-accurately on the audio thread. Each lane is one synth channel and one
cell per row: a note (`C4`, `F#3`, `Bb2`), a chord (`E2+B2+E3`, or `E2^07c!` as hex semitone
offsets: a power chord), `.` hold, `-` release, `@n` switch to the song's patch `n`, drums `k`
`s` `h` `o` `c` `x` (kick, snare, closed / open hat, crash, clap), `k+c` together, `|` a bar
line for readability. Patches come from the typed `Preset` bank: `C64Bass`, `ArpLead`,
`PluckyPulse`, `PwmLead`, `MetalPulse`, `NoiseSnare`, `SlideBass`, `TriPad`, `DriveGuitar`,
`RockLead`, `MusicBox`, `TriBass`, `Brass`, `EchoLead` (`Preset::ALL`; `preset(name)` looks one
up by display name, e.g. from a config file).

```rust
use synth::{ChannelNo, DrumHit, Preset, Song, Tempo};

// In init. Tempo::bpm(bpm, rows_per_beat): 2 = one row per eighth note.
let song = Song::new(Tempo::bpm(128.0, 2))
    .patch(Preset::PwmLead.params())                           // @0
    .patch(Preset::C64Bass.params())                           // @1
    .lane(ChannelNo(0), "A4@0 . C5 . E5 . D5 C5 | E5 . . . - . . .")?
    .lane(ChannelNo(1), "A2@1 A3 A2 A3 A2 A3 A2 A3 | E2 E3 E2 E3 E2 E3 E2 -")?
    .lane(ChannelNo(3), "k+c h s h k k s h | k h s h k s s s")?;
let music: Option<SynthHandle> = ctx.audio.as_mut().and_then(|a| {
    a.play_synth(song, PlayOptions::looped().volume(0.4).deferred()).ok()
});

// Later (keep the handle in your state: dropping the last clone stops the music).
music.fade_volume(0.1, Duration::from_millis(300)); // duck; set_volume, pause, resume, stop
let _ = music.drum(DrumHit::Crash);                  // live events: send(AudioEvent), note_on
```

Effects and jingles render to PCM once (e.g. in `init`) and play with `play_samples`:

```rust
use synth::{AudioEvent, MidiNote, SynthParams};

let mut sfx = Synth::new(44_100);
let coin = sfx.coin();                                   // also blip(), thud()
let zap = sfx.render(Preset::MetalPulse.params(), 84, 0.05, 0.2); // note, hold s, release s
let jingle = sfx.render_phrase(&[                         // (seconds, event); notes overlap
    (0.00, AudioEvent::NoteOn(MidiNote(72))),
    (0.08, AudioEvent::NoteOn(MidiNote(76))),
    (0.30, AudioEvent::NoteOff(MidiNote(72))),
    (0.30, AudioEvent::NoteOff(MidiNote(76))),
], SynthParams::default(), 0.4);                          // patch, tail s
let fanfare = sfx.render_song(Song::new(Tempo::bpm(160.0, 4)).lane(ChannelNo(0), "C5 E5 G5 C6 -")?, 0.5);
let _ = audio.play_samples(&jingle, sfx.sample_rate());
```

### Raw PCM and streams

`play_samples` / `play_samples_with` take mono PCM (e.g. from `Synth`). For audio produced while
it plays by your own code (a custom synth, an emulated sound chip), `play_stream(source, sample_rate)` /
`play_stream_with` call `source` (any `FnMut(&mut [f32]) + Send`, or an `AudioStream`) for mono
samples on the audio thread, and return a `StreamHandle` (`set_volume`, `pause`, `resume`,
`stop`). It works on the web too. The prelude re-exports `kira` for anything else
(`handle.with_kira(|h| ...)`); don't add your own `kira` dependency.

## Randomness

`ctx.rng` is a deterministic xorshift64* generator: the same `AppConfig::random_seed` reproduces
the same run, which is handy for debugging and replays.

```rust
let r = ctx.rng.next_f32();                  // [0.0, 1.0)
let face = ctx.rng.range_u32(1..7);          // 1..=6
let i = ctx.rng.range_usize(0..items.len()); // panics if the range is empty
ctx.rng.reseed(42);                          // restart the stream
```

Not cryptographically secure - gameplay use only (procedural generation, jitter, AI variation).

## Graphics essentials

```rust
let (w, h) = ctx.gfx.size();
let tex = ctx.load_texture("player.png")?;            // -> TextureId (relative to asset_root)
let mesh = ctx.gfx.create_mesh(&vertices, &indices);  // &[MeshVertex], &[u16] or &[u32] -> MeshId
ctx.gfx.camera3d.eye = [2.5, 2.0, 3.5];               // perspective Camera3D (3D path)
// ctx.gfx.camera3d.ortho_height = Some(6.0);         // orthographic instead: 6 world units tall
// ctx.gfx.camera3d.shift = [0.0, 0.2];               // lens shift: look up, verticals stay vertical
// ctx.gfx.camera3d.design_aspect = Some(16.0 / 9.0); // keep a 16:9 width on narrower windows
let (x, y) = ctx.input.mouse_pos();
let ray = ctx.gfx.screen_ray(x, y);                   // Ray { origin, direction } under the mouse
p.line_3d(ray.origin, ray.at(10.0), Color::RED);      // a line in the 3D scene, for debugging
p.billboard(texture, [0.0, 2.0, 0.0], [1.0, 1.0], Color::WHITE); // a textured quad facing the camera
let ground = ray.hits_plane([0.0; 3], [0.0, 1.0, 0.0]); // Option<[f32; 3]>; hits_sphere(center, r) -> distance
let label = ctx.gfx.world_to_screen([0.0, 2.0, 0.0]); // Option<[f32; 2]>: pixels, None behind the camera
ctx.gfx.request_screenshot("shot.png");               // saves the next presented frame (native only)
let rt = ctx.gfx.register_texture(texture, view, Some("rt")); // your own wgpu::Texture + view -> TextureId
// ctx.gfx.camera is the 2D Camera2D.
```

Without a window (a test, a tool that renders images):
`Graphics::headless(width, height, &AppConfig::default().graphics_config())` is `async` and gives a
`Graphics`
that draws the same frames (`begin_frame`, `frame.painter(&mut gfx)`, `present`) into
`gfx.output_texture()`; `request_screenshot` saves it and (not on the web) `gfx.read_output()` returns its pixels.

A window the compositor doesn't show (another workspace, covered, minimized) gets no frames: the
game pauses until it is shown, and logs so after a second. For scripted runs that take
screenshots, run the game with `GAME_TOOLKIT_OFFSCREEN=1` (native): its window stays
hidden and every frame goes into a texture as fast as the GPU allows; `request_screenshot` works
as usual.

`MeshVertex::new(pos, normal)` takes optional `.with_uv(..)`, `.with_color(..)` (sRGB tint) and
`.with_data(..)` (four free floats for your own shaders); `MeshInstance` has free `params` the
same way. To draw toolkit meshes with your own WGSL, prepend `MESH_WGSL` (vertex and instance
attributes, `mesh_model(in)`), build the pipeline with `MeshVertex::LAYOUT`,
`MeshInstance::LAYOUT` and `ctx.gfx.camera_bind_group_layout()`, and draw from
`ctx.gfx.mesh_buffers(id)` with `ctx.gfx.camera3d_bind_group()` (also `pass.camera3d_bind_group()`
in a custom pass). For a long-lived renderer, `frame.custom(&mut ctx.gfx, |pass| ..)` runs right
away with a borrowing closure, on top of what painters drew so far. A pass that has to read what
is behind it (soft particles, water, glass) gets `pass.sampled_depth()`, the depth so far as a
`texture_2d<f32>` to `textureLoad(..).x` with any sample count (without MSAA it is the depth
buffer itself: don't attach it in that pass), and in the open HDR scene `pass.sampled_scene()`,
the colours so far. Each call costs a pass or a copy: ask once and keep the view. To let it cast
shadows too, call `frame.cast_shadows(&mut ctx.gfx, |cast| ..)` before the first painter that draws
meshes: the
closure runs once per shadow map, and `cast.begin_render_pass(..)` has the light's view at group 0
and the scene uniform at group 1. Pipelines for it take `ctx.gfx.shadow_depth_stencil()`,
`ctx.gfx.shadow_scene_bind_group_layout()`, no colour target and one sample.

Reading scene depth (SSAO, soft particles, fog from depth, a depth pyramid): with
`msaa_samples: 1` the depth buffer is bindable. Bind `pass.depth_view` as `texture_2d<f32>`
(`TextureSampleType::Float { filterable: false }`; works on WebGL2 too) and read
`textureLoad(..).x`, in a compute pass or a render pass on
`pass.view` with no depth attachment (not `pass.begin_render_pass`, which attaches it). Depth is
`[0, 1]` (near is 0), cleared to `1.0` once per frame, written by meshes with `Less`; 2D content
and transparent materials don't write it. `AppConfig::reversed_z: true` flips that (near is 1,
cleared to `0.0`, `Greater`; check `pass.reversed_z()`): better depth precision far away, and
`camera3d.far` may be `f32::INFINITY`. With MSAA it is not sampleable. A resize
recreates it, so build the bind group inside the pass.

Lighting: `ctx.gfx.lights` (`Lights`) holds `ambient` + `ambient_intensity`, an optional
`directional: DirectionalLight::new(direction, color, intensity)` (plus `.with_shadow(..)`),
`points: Vec<PointLight>` (`PointLight::new(position, color, intensity, range)`, a spot light with
`.with_cone(SpotCone::new(direction, inner, outer))`, angles in radians from the axis) and an
optional `fog: Fog::new(color, density)` (`.with_height(HeightFog::new(base, falloff, density))`),
and `sky: Some(Sky::default())` (fields `zenith`, `horizon`, `ground`, `sun_size`, `sun_intensity`) puts a
gradient with the sun's disc behind the scene, in place of the clear colour; give the fog the
horizon's colour. `environment: Some(Environment::sky())` lights the scene from that sky (or
the default sky) in place of `ambient`: more from above than below, and physically based metals
mirror it. `let studio = ctx.load_environment("studio.hdr")?;` once, then
`Environment::image(studio)` does the same with an equirectangular image (a Radiance `.hdr`;
its middle looks along -z, its top straight up), `.with_intensity(0.3)` to scale it. It is not
drawn behind the scene. Changing the environment redraws its light, a few milliseconds; keep
it between frames. `probes: Some(ProbeVolume::new(center, size, [6, 4, 6]))` (needs HDR and a
depth buffer) fills a box with light probes that catch light bouncing off the scene: inside a
room, walls tint what stands near them and sides the lights miss are lit by the walls around
them. `.with_per_frame(n)` probes look around again each frame (default 1; each draws the
frame's meshes six times into a tiny target), so the bounce follows moving lights with a delay.
Space probes about a room's or pillar's width apart and keep them out of walls. On a GPU that
traces rays they trace instead, all of them each frame, and light no longer leaks through walls:
ask for `PROBE_TRACING` natively in your own `AppConfig::device_factory` (see `PROBE_TRACING`'s
docs and `examples/24_probes`; it takes `unsafe`, as wgpu's ray queries are experimental), and
`ctx.gfx.traces_probes()` says whether it is on. Traced rays see each mesh in its tint only.
`occlusion: Some(Occlusion::new(0.5).with_contact_shadows(0.3))` (needs HDR and a depth buffer)
darkens creases, corners and the ground under things where the ambient light cannot reach
(radius 0.5 units), and adds small shadows towards the directional light (0.3 units long) where
things meet the ground, finer than the shadow maps. It works from the depth of the opaque meshes
the camera sees: a depth prepass, then a pass over it, and the scene's shaders read the result,
so only ambient light and the sun are darkened, not lamps. `.with_intensity(1.5)` darkens it
more. Your own shaders get it with `scene_occlusion_at(world)` (x ambient, y sun). The default
is the classic look: a white light from the upper right plus 25% ambient, no fog, no sky. Your own
shaders get the same lighting by prepending `SCENE_WGSL` and binding
`ctx.gfx.scene_bind_group()` at group 1: `scene_light(world, normal)` and
`scene_fog(world, color)`. For highlights (wet stone, metal, water) use
`let lit = scene_lit(world, normal, shininess);` and `color * lit.diffuse + mirrors * lit.specular`
(Blinn-Phong: 8 is a dull sheen, 64 plastic, 500 polished; shadowed lights give none), or
physically based: `scene_pbr(world, normal, base, metallic, roughness, occlusion)` gives the lit
colour (GGX highlights; metals mirror the environment, or the ambient light without one), and
`scene_lit_pbr(world, normal, f0, roughness, occlusion)` its diffuse and specular parts. There may
be hundreds of `points`: only the first
`MAX_POINT_LIGHTS` (8) cost something in every pixel and may cast shadows, all others are sorted
by the part of `camera3d`'s view they reach. Keep their `range` small.

Physically based meshes need no WGSL: `let pbr = ctx.gfx.create_material(&MaterialDesc::pbr());`
once, then `p.mesh_ex(mesh, MeshInstance::new(model, color).with_pbr(metallic, roughness), pbr)`
(metallic 0 paint, wood, stone, to 1 metal; roughness 0 mirror to 1 chalk), or
`p.mesh_textured(..)` for a base colour texture. That texture's normal map
(`ctx.gfx.set_normal_map`) and surface map (`ctx.gfx.set_surface_map(texture, Some(orm))`: red
ambient occlusion, green roughness, blue metallic, as glTF packs them; load it with
`ctx.load_texture_linear`) scale the factors. `.with_subsurface(distance)` (before or after
`.with_pbr(..)`) lets light under the surface for skin, wax, marble, jade or leaves: `distance` is how far it
travels inside, in world units (a leaf 0.1, a wax candle 0.3). Shadow lines turn soft and tinted
by the base colour, and parts thinner than `distance` glow lit from behind; only shadow-casting
lights tell thin from thick. Your own WGSL: `scene_pbr_subsurface(world, normal, base, metallic,
roughness, occlusion, distance)`. Metals look best with an `environment` to
mirror; without one they mirror the flat `ambient`.

Materials: your own WGSL for toolkit meshes, lit and fogged like the rest:

```rust
let grass = ctx.gfx.create_material(
    &MaterialDesc::new("grass", GRASS_WGSL).with_blend(MaterialBlend::AlphaToCoverage),
);
p.mesh_ex(mesh, MeshInstance::new(model, color).with_params([phase, 0.0, 0.0, 0.0]), grass);
```

The source defines `@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32>` (linear colour;
`in` has `normal`, `color`, `world`, `uv`, `data`, `params`) and may define
`@vertex fn vs_main(in: MeshVertexIn) -> VsOut` to move `in.pos` before `return
mesh_vertex(in);` (wind: time is `scene.eye_time.w`). `scene_light`, `scene_fog`, `camera` and
`srgb_to_linear` are in scope (`MATERIAL_WGSL` shows all of it). Blends: `Opaque` (default),
`AlphaToCoverage` (cut-outs with smooth MSAA edges; needs `msaa_samples` > 1, else `discard`)
and `Transparent` (drawn after the rest, farthest first by the middle of each instance's mesh,
without depth writes; instance sets after the single instances, in the order queued). Only
opaque materials cast shadows by default (`.with_casts_shadows(..)`), through their own `vs_main`.
A cut-out (leaves, fences) that also defines `@fragment fn fs_shadow(in: VsOut)`, which returns
nothing and `discard`s like its `fs_main` does, casts the shadow of its shape instead of its whole
card; it may read `mesh_texture`, but not the lights.
`MaterialDesc::new(..).with_texture()` adds `mesh_texture` and `mesh_sampler` to the scope;
`p.mesh_textured(mesh, instance, material, texture)` picks the texture per draw, and
`.with_normal_map()` adds `mesh_mapped_normal(in)`, the normal to hand to `scene_light`/`scene_lit`
in place of `in.normal`: it reads the map given to that texture with
`ctx.gfx.set_normal_map(texture, Some(normal_map))` (flat without one; green up, as glTF; the mesh
needs UVs, no tangents). Load the map with `ctx.load_texture_linear(..)`: its pixels are values,
not colours. `.with_surface_map()` adds `mesh_surface(in)` (occlusion, roughness, metallic from
`set_surface_map`, white without one) as well. For textures that belong to the material rather
than the draw (a ground's layers of soil, sand and moss), `.with_material_textures(2)` adds
`material_texture_0`, `material_texture_1` (`texture_2d_array<f32>`) and `material_sampler`
(repeating, trilinear): make each array once with
`ctx.gfx.create_texture_array([w, h], &[&rgba_a, &rgba_b], None)?` (`_linear` for normal or
height maps; mipmaps made, any layer count works on WebGL2), bind them with
`ctx.gfx.set_material_textures(material, &[colours, normals])`, and sample a layer with
`textureSample(material_texture_0, material_sampler, uv, layer)`. It takes group 3, so not with a
normal or surface map, and the draw's own texture still comes from `p.mesh_textured`;
a material whose `vs_main` is `return mesh_billboard(in);` turns its meshes to face the camera
(`p.billboard(..)` is that with a quad, unlit and blended; no particle emitter comes with it);
`ctx.gfx.remove_texture(id)` frees one. Textures sample the nearest texel (pixel art) until
`ctx.gfx.set_texture_filter(tex, TextureFilter::Smooth)`: blended texels, mipmaps (made then) and
anisotropic filtering, which is what the surfaces of a 3D scene want, as they flicker in the
distance without. `TextureFilter::Linear` blends without mipmaps, for pictures drawn about as
large as they are and for scene views. Sprites of that texture follow the filter too.
`.with_cull_mode(Some(wgpu::Face::Back))` skips triangles seen from behind (the front is the side
whose corners run counter-clockwise): cheaper for closed meshes and for ground seen from above.
With a depth buffer, the meshes of a material draw nearest first by themselves;
`.with_sorted_instances()` also sorts the instances of each mesh, which costs CPU time per
instance and pays for dense foliage or crowds under a costly fragment stage.

A second camera (a portal, a mirror, a monitor): `let view = ctx.gfx.create_scene_view(w, h)`
once, then each frame `let mut v = frame.scene_view(&mut ctx.gfx, view, &camera)`, `v.clear(..)`
and `v.mesh(..)` like a painter, and drop it: the meshes are drawn into `view.texture()` as `camera` sees them.
Show that texture with `p.mesh_textured(..)` on a mesh of the scene (or as a sprite). For a
portal the material reads the texel under each pixel,
`textureLoad(mesh_texture, vec2<i32>(in.clip.xy), 0)`, with a view as large as the scene
(`ctx.gfx.resize_scene_view(view, w, h)` does nothing when the size is unchanged). Draw only what
lies beyond the portal into its view. Views cast no shadows and can't show themselves.

Shadows: `.with_shadow(DirectionalShadow::new(center, radius))` on the directional light
shadows meshes inside that ball (smaller is sharper; follow the player with `center`, and keep
`radius` constant while it moves, so edges stay still), and
`.with_shadow(PointShadow::default())` (or `PointShadow::default().with_near(near)`) on up
to `MAX_POINT_SHADOWS` (4) point lights shadows within their `range`. Each redraws a cube of six
maps every frame; a light that stands still among still casters (a street lamp) can keep it with
`.with_keep(n)`, drawn once and reused until `n`, its position, range or `near` change (bump `n`
when casters near it move). Every mesh drawn with
`p.mesh` casts and receives; meshes of the frame's first painter that draws any cast, later
ones only receive. `scene_light` in your own shaders includes them. For crisp shadows nearby and
complete ones far away, add larger areas around the first (cascades), smallest first, up to
`MAX_DIRECTIONAL_SHADOWS` (4) in all: `ctx.gfx.outer_shadows = vec![DirectionalShadow::new(center,
60.0)]`. Each is another pass; give materials with their own `vs_main`
`.with_vertex_reach(metres)`, the most it moves a vertex, so areas can skip what they don't need.
Large outer areas over still scenery can keep their map with `.with_keep(n)`: drawn once and reused
until `n`, the area or the light's direction changes. Only instance sets (below) and
`frame.cast_shadows` cast into a kept map, `p.mesh` draws don't, so leave the area around the
player without it. Bump `n` when sets change, and move its `center` in large steps, not every frame.

Meshes the camera cannot see are not drawn (the box around each instance against the camera's
view), so queue the whole level if that is simpler. A material with its own `vs_main` is only
sorted out with `.with_vertex_reach(metres)`: without it every instance is drawn, as the toolkit
cannot know where the vertices end up.

Scenery that stays where it is (trees, rocks, the props of a level) need not be queued every
frame: `let set = ctx.gfx.create_instance_set(mesh, MaterialId::DEFAULT, &instances)` (a
`Vec<MeshInstance>`; `create_instance_set_textured` for a textured material) keeps the instances
on the GPU, and `p.instances(set)` draws them, at the cost of one draw however many there are. A
set is in view, and in a shadow map, as a whole or not at all, so make one for each part of the
world (a cell of a grid) and not one for everything. `update_instance_set(set, &instances)`
replaces them, `remove_instance_set(set)` frees them. Things that move every frame stay with
`p.mesh`.

To let a compute shader decide what is drawn (GPU culling of thousands of meshes), put the meshes
into one arena: `ctx.gfx.create_mesh_arena(max_vertices, max_indices)` returns a `MeshId` for
`create_instance_set`, and `add_to_mesh_arena(arena, &vertices, &indices)` a `MeshSlice` (`None`
when full; `remove_from_mesh_arena` frees it). Fill a buffer (`INDIRECT | STORAGE | COPY_DST`) with
`slice.args(instance)` records, have the shader set each `instance_count` to 1 or 0 in
`frame.encoder_mut()`, then draw with `p.instances_indirect(set, &records, count)`. It needs
`wgpu::Features::INDIRECT_FIRST_INSTANCE` in `AppConfig::required_features` and does not run on
WebGL2. Shadow maps draw the same records, so keep casters just out of view, or turn the
material's shadows off. Only worth it when the many draws or hidden triangles are what costs time.

HDR: `AppConfig::hdr: true` draws meshes into a floating-point target, so lights may be
brighter than white (`intensity` above 1), then blooms the bright parts and tonemaps it
before the 2D layers draw on top: ACES by default, or AgX with
`ctx.gfx.tonemap.curve = TonemapCurve::Agx` (softer, and very bright colours fade to white
instead of clipping to their hue). The clear colour goes through the tonemap too, so fog of the
same colour meets it seamlessly. Tune `ctx.gfx.tonemap` (fields `exposure`,
`bloom_threshold`, `bloom_knee`, `bloom_strength`, `curve`, `auto_exposure`; strength `0.0` turns
bloom off) any frame. `auto_exposure: Some(AutoExposure::default())` meters the scene each frame and
eases the exposure, as an eye adapts, towards bringing its mean brightness to `key` (0.18, mid
grey), within `min`..`max` (1/16 to 16 times), at `speed` per second; `exposure` then scales
the metered exposure. Dark backgrounds count too: lower `key` if a night scene gets too bright.
`ctx.gfx.hdr_active()` is `false` where the device can't (it warns) and indexed colour skips
it. The scene stays HDR until the first 2D content of the frame: `frame.custom` passes before
that draw into it (build their pipelines for `ctx.gfx.scene_format()`, or read
`pass.format()`), while `p.custom` passes and anything after the first 2D draw go to the
normal target.

Where the frame time goes: with `preferred_features: wgpu::Features::TIMESTAMP_QUERY` in
`AppConfig`, `ctx.gfx.set_pass_timing(true)` (returns `false` where the adapter can't) times every
render pass on the GPU, and `ctx.gfx.take_pass_timings()` gives the latest measured frame as
`Vec<PassTiming { label, start_ms, duration_ms }>` (`None` until a new one is back; not every
frame is measured). Labels are the toolkit's (`shadow.pass`, `mesh.pass`, `lines.pass`, `painter.pass`,
`resolve.pass`, `hdr.resolve`, `hdr.bloom`, `hdr.tonemap`, `post.pass`, `blit.pass`) and those
you give `pass.begin_render_pass(label)`. A pass set up by hand joins in with
`timestamp_writes: pass.pass_timestamps("name")`. Measure before optimising: a slow `mesh.pass`
with few triangles is overdraw or a costly fragment shader, not the draw calls. If the pixels of
the 3D scene are what costs, `ctx.gfx.set_scene_scale(0.75)` (HDR only) draws the scene on 56 % of
them and stretches it under the 2D content, which stays sharp; `ctx.gfx.scene_size()` is the
size scene passes then draw at.

## AppConfig (in `main`)

```rust
fn main() -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    env_logger::init();
    run::<MyGame>(
        AppConfig::new("my-jam")
            .with_size(1280, 720)
            // The crate's assets/ natively (so `cargo run` works from any directory),
            // "assets" next to index.html on the web:
            .with_asset_root(asset_root!())
            .with_canvas_id("game"), // web: render into index.html's <canvas id="game">
    )
}
```

The toolkit's settings structs (`AppConfig`, `GraphicsConfig`, `Lights`, `PointLight`, `Fog`,
`Tonemap`, `CrtSettings`, `MaterialDesc`, `MeshInstance`, ...) are `#[non_exhaustive]`: struct
literals and `..Default::default()` don't compile. Start from `Type::new(..)` or
`Type::default()` and chain `with_<field>(value)` setters (an `Option` field's setter takes the
value, or `None`), or assign fields on a `let mut` value.

All fields: `title`, `width`, `height`, `vsync` (default `true`), `fixed_timestep: Option<Duration>`
(default `None`), `max_frame_time: Duration` (default 250 ms; caps `dt`), `asset_root` (default `./assets`), `web_preload: Option<Vec<String>>` (web: files to
fetch instead of `assets/manifest.txt`), `canvas_id: Option<String>` (web: existing canvas; `None`
appends one), `web_css_size` (web: size the canvas from the page's CSS instead of inline
`width`/`height`, e.g. `canvas { width: 100vw; height: 100vh; display: block; }`; it renders
at that size times `devicePixelRatio`), `random_seed: u64` (seeds `ctx.rng`; default is
a fixed nonzero constant, so runs are reproducible until you change it), `depth_format:
Option<wgpu::TextureFormat>` (default `None`; set `Some(wgpu::TextureFormat::Depth32Float)` for 3D),
`msaa_samples` (default `1`; `4` for anti-aliasing), `touch_emulates_mouse` (default `false`),
`required_limits: Option<wgpu::Limits>` / `required_features: wgpu::Features` (extra device
limits and features for your own compute or render passes; merged with the toolkit's, and init
fails naming whatever the adapter lacks; set only the fields you raise, e.g.
`Some(wgpu::Limits { max_storage_buffers_per_shader_stage: 8, ..wgpu::Limits::downlevel_defaults() })`), `preferred_limits` / `preferred_features` (the same,
but each is clamped to what the adapter has and never fails; read the result from
`ctx.gfx.device().limits()`), `continue_without_requirements` (default `false`; `true` starts
without unmet required limits and reports them in `ctx.gfx.unmet_requirements()`, so `init` can
draw a "WebGPU required" screen), `experimental_features` (the token for wgpu's `EXPERIMENTAL_*`
features such as mesh shaders: `unsafe { wgpu::ExperimentalFeatures::enabled() }`; with
a granted mesh-shader or ray-tracing feature, its limits follow the adapter), `device_hook`
(edit the device request with the adapter at hand), `instance_factory` / `device_factory`
(make the wgpu instance, or the device and queue from the final descriptor, yourself: for
libraries that need extra Vulkan extensions, such as DLSS through `dlss_wgpu::create_instance`
and `dlss_wgpu::request_device`; `ctx.gfx.adapter()` hands such a library the adapter later),
`power_preference` (default
`wgpu::PowerPreference::HighPerformance`) and `backends: wgpu::Backends` (default WebGPU with a
WebGL2 fallback on the web, `PRIMARY` natively). WebGL2 has no compute: to degrade instead of failing, check
`ctx.gfx.supports_compute()` in `init`.

Your own passes are bound by the device limits. Outside WebGL2 the toolkit asks for the WebGPU
defaults (`wgpu::Limits::default()`) as far as the adapter has them; the floor it requires is
`Limits::downlevel_defaults()`. The limits custom passes hit first are
`max_storage_buffers_per_shader_stage` (4 on the floor, 8 on WebGPU) and
`max_storage_buffer_binding_size`. Going over one panics natively at `create_*_pipeline` ("Too
many bindings of type StorageBuffers"). Put what your shaders need in `required_limits`.

## Features

<!-- agent-only -->
This template enables `ui`.
<!-- /agent-only -->
All optional features and what they add to the prelude:

| Feature | Adds | For |
|---------|------|-----|
| `ui` | `Ui`, `egui` | egui debug overlays |
| `aseprite` | `SpriteSheet`, `AnimationPlayer`, `Animation`, `Direction`, `FrameRect`, `LoadAseprite` (`ctx.load_aseprite(p)`) | load `.aseprite` / exported sheets + play tagged animations |
| `gltf` | `Model`, `ModelData`, `LoadGltf` (`ctx.load_gltf(p)`) | load glTF 2.0 models (`.glb`, `.gltf`): `model.draw(&mut p, transform)` draws the meshes with their textures, normal maps and materials, lit physically based (metallic-roughness factors and textures, occlusion); `model.animate(&mut ctx.gfx, walk, t % model.duration(walk))` with `walk = model.animation("walk")?` poses it (node animation and skins, skinned on the CPU; one pose per `Model`); `ModelData::from_slice(bytes)` reads without a GPU, `.upload(&mut ctx.gfx)` makes the `Model`; on the web use `.glb` |
| `ecs` | `ChannelQueue`, `Vec2` (sillyecs glue) | archetype ECS |
| `synth` | `Synth`, `SynthHandle`, `synth` (`Song`, `Tempo`, `Preset`, ...), `synthie` | chiptune music (`audio.play_synth`) and effects |
| `vector` | `vello` | high-quality 2D vector graphics (WebGPU only: skipped on WebGL2) |
| `crt` | `CrtEffect`, `CrtSettings`, `CrtMask` | built-in CRT post-processing filter (see Post-processing) |
| `indexed` | `Palette`, `PaletteCycle`, `IndexedImage`, `Color::index` | indexed-colour canvas with palette cycling (see Indexed colour) |
| `compute` | `Kernel`, `Binding`, `PingPong`, `PingPongBindGroups`, `ReadbackRing`, `StorageTexture`, `ComputeSubmitter` | GPU simulations offloaded from `update` (`ComputeSubmitter::try_submit`, throttled by in-flight work) or recorded into `frame.encoder_mut()`; read/write buffer pairs drawable as vertex buffers, non-blocking read-back a few frames late (WebGPU only: check `ctx.gfx.supports_compute()`) |

Enable in `Cargo.toml`: `game-toolkit = { ..., features = ["ui", "aseprite"] }`.

Two features are on by default:

| Feature | Adds | Needs on Linux |
|---------|------|----------------|
| `audio` | `ctx.audio`, `ctx.load_sound`, `ctx.start_audio_if_allowed`, `Audio`, `SoundId`, `PlayOptions`, streams, `kira` | `libasound2-dev`, `libdbus-1-dev` |
| `gamepad` | `Gamepad`, `GamepadId`, `Button`, `Axis`, `input.gamepads()` / `first_gamepad()` / `set_rumble()` | `libudev-dev` |

Tools, visualisations and CI jobs that need neither can drop them and build without those system
headers: `game-toolkit = { ..., default-features = false, features = ["ui"] }`. Keyboard, mouse
and touch stay. The items above are compiled out, not stubbed; `synth` turns `audio` back on.

## Fast dev builds

Unoptimized dependencies make debug builds of a game slow enough to be unplayable (audio
decoding, image decoding, thousands of sprites per frame). Optimize just the dependencies, so
your own code still compiles fast and debugs well. The jam templates ship this in `Cargo.toml`:

```toml
[profile.dev.package."*"]
opt-level = 3
```

## Assets

Put art / audio / fonts under `assets/`. They load relative to `AppConfig::asset_root`; use the
`ctx.load_*` helpers (or `ctx.assets.read(p)` for raw bytes) so the same code works on the web.
Natively, `ctx.assets.watch()` + `ctx.assets.drain_changes()` hot-reload changed files, and
`ctx.gfx.refresh_textures(paths)` re-uploads textures loaded with `ctx.load_texture` live.

## Shipping to the browser

The same code builds for the web (wasm32, WebGPU with a WebGL2 fallback) via
[trunk](https://trunkrs.dev): `rustup target add wasm32-unknown-unknown`,
`cargo install trunk --locked`, then `task web` (dev server) or `PROFILE=release task web:build`
in a jam-template project, or `trunk serve` / `trunk build --release` directly (zip `dist/`
and upload it to itch.io as an HTML game).

What's different on the web:

- **Assets are preloaded.** Before `init`, the toolkit fetches every file listed in
  `assets/manifest.txt`; `task web` / `task web:build` regenerate it (`task assets:manifest`).
  A file missing from the manifest fails to load at runtime. Native debug builds warn
  (`asset ... is not listed in .../manifest.txt`) when the game loads a file the manifest
  doesn't list, so watch the log after adding assets.
- **No filesystem paths.** Load through `ctx.load_texture` / `ctx.load_sound` /
  `ctx.load_aseprite` / `ctx.assets.read`, not `std::fs` or the path-taking `ctx.gfx.load_texture`
  (native only).
- **Audio after the first gesture**, gamepads after the first button press (browser rules).
- **Not available:** hot-reload (`watch` is a no-op), `request_screenshot`, `ctx.quit()` just
  stops the loop. `std::time::Instant::now()` panics in wasm - use `ctx.time`.
- **Black canvas on a dual-GPU laptop:** Chrome may fail to present from the discrete GPU; the
  console then shows `wgpu device lost` and the game gets `GameEvent::DeviceLost`. Set
  `power_preference: wgpu::PowerPreference::LowPower`, or, if the game needs no compute or
  `vector`, force WebGL2 with `backends: if cfg!(target_arch = "wasm32") { wgpu::Backends::GL }
  else { wgpu::Backends::PRIMARY }`.
- Logs and panics go to the browser console.

<!-- agent-only -->
## Commands

This project ships its own `Taskfile.yaml` (needs [go-task](https://taskfile.dev)):

```sh
task run                 # cargo run (PROFILE=release for a release build)
task build               # cargo build
task test                # cargo test
task lint                # clippy, warnings as errors
task fmt                 # cargo fmt --all
task check               # fmt --check AND clippy -D warnings  (run before you call it done)
task check:wasm          # clippy for the browser target
task web                 # serve in the browser at http://localhost:8080 (trunk)
task web:lan             # same, reachable from phones on the network (prints LAN URLs)
task web:build           # browser build into dist/ (PROFILE=release for upload)
```

Plain `cargo run` works too. `task check` here enforces `rustfmt` - keep code formatted.

## Conventions

- Reach for the prelude first; don't hand-roll types the toolkit already provides.
- Set `asset_root: asset_root!()` (above) so the binary runs from anywhere and on the web.
- 2D and 3D share one frame: meshes draw first, depth-tested, and all 2D content composites on
  top. The 3D path needs `AppConfig::depth_format = Some(..)` (the jam-3d template's
  `src/main.rs` shows a full cube + 2D HUD).
- Keep the `Game` struct small; push reusable systems into modules.
<!-- /agent-only -->

## Upstream examples

Browse the [game-toolkit repo](https://github.com/sunsided/game-toolkit) `examples/` for runnable
references: `01_window`, `02_sprite`, `03_primitives`, `04_text`, `05_tilemap`, `06_egui`,
`07_3d`, `07_audio`, `08_hot_reload`, `09_aseprite`, `10_gamepad`, `11_ecs`, `12_vector`,
`13_web` (runs natively and in the browser), `16_compute` (GPU Game of Life, `compute` feature),
`26_indirect` (meshes culled by a compute shader),
`bouncing_ball`.
