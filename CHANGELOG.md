# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.21.7] - 2026-12-30

### Added

- `DirectionalShadow::keep` (`with_keep`): draw the shadow map of a large outer area once and reuse
  it until the key, the area or the light's direction changes. Only instance sets and
  `Frame::cast_shadows` cast into a kept map, so nothing that moves leaves its shadow behind.

## [0.21.6] - 2026-12-30

### Fixed

- `GAME_TOOLKIT_OFFSCREEN=1` no longer shows a blank window: it stays hidden. `Context::capture_mouse`
  does nothing in such a run, and succeeds.

## [0.21.5] - 2026-12-29

### Fixed

- X11: a new window is black until the first frame. It showed what was on the screen before, for as
  long as the GPU setup and `Game::init` took.

## [0.21.4] - 2026-12-28

### Added

- Indirect mesh draws, for culling on the GPU: `Painter::instances_indirect(set, &records, count)`
  (also on `ScenePainter`, and `Graphics::draw_instance_set_indirect`) draws an instance set with
  the arguments in a GPU buffer, which a compute shader may write, with the toolkit's materials.
- Mesh arenas: `Graphics::create_mesh_arena` makes a mesh with room for many, so one indirect draw
  can pick any of them; `add_to_mesh_arena` returns a `MeshSlice` and `remove_from_mesh_arena`
  frees it. Example `26_indirect`: 10 000 meshes culled by a compute shader.
- `UiFont` and `Graphics::set_ui_font`: draw `Painter::text` in the system's sans-serif (the
  default), serif or monospace font.

## [0.21.3] - 2026-12-24

### Added

- `AppConfig::pixel_scale` and `GraphicsConfig::pixel_scale` (`with_pixel_scale`): draw into a
  canvas of `window / pixel_scale` pixels that follows the window as it resizes, so pixels keep
  their size on screen. The default stays `1` (off); it wins over `virtual_resolution`.
- `MaterialDesc::atlas`: an unlit material for atlas billboards, sprites and impostors, with
  smooth cut-out edges under MSAA and cut-out shadows. `MeshInstance::with_uv_rect` sets the part
  of the texture that an instance shows; by default it shows all of it.

## [0.21.2] - 2026-12-23

### Added

- `DirectionalShadow::resolution` (`with_resolution`): the share of the shadow map's texels along
  each edge that an area gets, from 1/16 to 1 (the default). A coarser area draws into a corner of
  its layer, so wide outer areas cost less to fill: in a forest of cut-out leaves, two outer
  areas at half resolution took the casters' shadow passes from 2.35 to 1.47 ms a frame.

## [0.21.1] - 2026-12-22

### Added

- `AppConfig::frame_latency` and `GraphicsConfig::frame_latency` (`with_frame_latency`): how many
  frames the CPU may queue ahead of the display. The default stays `2`; `3` keeps the GPU busy
  while the compositor holds swapchain images, which on a hybrid (PRIME) laptop raised the frame
  rate of a heavy scene from 17 to 21 frames per second.

### Changed

- Queued meshes cost less CPU time: the queue keeps an instance's `previous` matrix out of the
  entries it sorts, and only for instances that moved. The 3D benchmark scenes spend 6 to 16% less
  CPU time a frame.

## [0.21.0] - 2026-12-21

### Added

- `examples/25_ray_reconstruction`: a room path traced with one light path per pixel in a
  `PostStage::Scene` effect, denoised and upscaled by DLSS Ray Reconstruction through
  `dlss_wgpu`. Like `22_dlaa` it needs an NVIDIA RTX GPU and the DLSS SDK, and is built on its
  own (`task example:rr`).

### Changed

- **Breaking:** the settings and data structs are `#[non_exhaustive]`, so that a field added
  later is no longer a breaking change: `AppConfig`, `GraphicsConfig`, `MaterialDesc`,
  `Camera3D`, `Lights`, `DirectionalLight`, `DirectionalShadow`, `PointLight`, `PointShadow`,
  `SpotCone`, `Fog`, `HeightFog`, `Sky`, `Environment`, `ProbeVolume`, `Occlusion`, `Tonemap`,
  `AutoExposure`, `CrtSettings`, `CrtBeam`, `CrtSource`, `MeshVertex`, `MeshInstance`,
  `MeshBuffers`, `SpriteInstance`, `PlayOptions`, `PassTiming`, `MissingLimit`,
  `DeviceRequirementsError`, `SceneCamera`, `PostGlobals`, `MotionPass`, gltf's `Part` and its
  `*Data` types. Outside the toolkit, struct literals and `..Default::default()` no longer
  compile for them; their fields stay public, to read and assign. Make them with `new` or
  `Default` and chain `with_<field>` setters, which every settings field now has (an `Option`
  field's setter takes the value or `None`):
  `AppConfig::new("game").with_size(1280, 720).with_hdr(true)`,
  `PointLight::new(position, color, intensity, range).with_shadow(PointShadow::default())`.
  New constructors: `AppConfig::new(title)`, `DirectionalLight::new`, `DirectionalShadow::new`,
  `PointLight::new`, `SpotCone::new`, `Fog::new`, `HeightFog::new`, `CrtBeam::new`,
  `CrtSource::new` and `PassTiming::new`. The device hooks' setters
  (`with_device_hook`, `with_instance_factory`, `with_device_factory`) take the closure itself.
  `ProbeVolume::new` and its setters are `const fn`.

## [0.20.1] - 2026-12-20

### Added

- `GAME_TOOLKIT_OFFSCREEN=1` runs a game natively with its frames drawn into a texture instead of
  onto the window, paced only by the GPU, so scripted runs that save screenshots carry on while
  the window is hidden. `Graphics::offscreen_window` makes such a `Graphics` (headless, but
  keeping the window for input and egui).
- Textures of a material's own: `MaterialDesc::with_material_textures(n)` gives its shader
  `material_texture_0` to `material_texture_<n - 1>` (texture arrays) and a repeating,
  trilinear `material_sampler` at group 3, bound once for the material beside the per-draw
  texture. `Graphics::create_texture_array` (and `_linear`) makes the arrays from RGBA8 layers,
  with mipmaps, and keeps their layer count clear of those WebGL2 takes for other textures;
  `Graphics::set_material_textures` binds them, `remove_texture_array` drops one. Such a
  material cannot also have a normal or surface map, and each one made is a material of its
  own. `MaterialDesc` gains the `material_textures` field.
- Light probes trace rays on a device with `PROBE_TRACING` (wgpu's experimental ray queries,
  asked for in your own `device_factory`): every probe each frame, shadowed by the meshes
  themselves, and with what each probe sees along its axes, which keeps light from leaking
  through walls. Rays see each mesh in its instance tint; transparent instances let them
  through. `Graphics::traces_probes` says whether they are on; `examples/24_probes` asks for
  them natively where the GPU has them.

### Fixed

- Drawing meshes took 25 to 45 % more CPU time per frame since 0.20.0, and more with many
  shadow views: the batcher copies each instance once for every view that draws it (each shadow
  area and cube face, the camera's), and 0.20.0 had made each instance 64 bytes larger with
  `MeshInstance::previous`. Those copies leave it out now; it reaches the GPU in a buffer of its
  own, and only while a scene effect reads motion vectors.
- A window the compositor doesn't show (on Wayland: another workspace, or covered) no longer
  keeps a CPU core busy: the loop spun asking for frames that never came. Each frame now asks
  for the next one, and the loop sleeps until it comes; after a second without one it logs that
  the game is paused.
- On the GL backend (WebGL2 among them) an environment's diffuse light and its blurrier
  reflections took in light from the far side of the sky: the passes that filter it read the
  cube through the image's sampler, which repeats around, and GL wraps a cube's lookups at the
  edges of a face as the sampler says where other backends go on into the next face. The cube
  is read through a clamped sampler now.

## [0.20.0] - 2026-12-20

### Added

- `AppConfig::instance_factory` and `device_factory` (`GraphicsConfig` too; types
  `InstanceFactory`, `DeviceFactory`): make the wgpu instance, or the device and queue, yourself
  instead of the toolkit. The instance factory gets the descriptor with the backends applied; the
  device factory gets the adapter and the final descriptor, after the `device_hook`. For libraries
  that must open them with extra Vulkan extensions, such as DLSS through `dlss_wgpu`.
- `Graphics::adapter`: the adapter the device was created on, e.g. for `dlss_wgpu`'s `render`.
- Example `22_dlaa`: DLAA through `dlss_wgpu` on the HDR scene, with camera jitter and motion
  vectors from depth. Outside the workspace, as it needs the NVIDIA DLSS SDK to build
  (`task example:dlaa`).
- `Tonemap::curve` (`TonemapCurve`): `Agx` tonemaps with AgX, which rolls highlights off softer
  than ACES and lets very bright colours fade to white instead of clipping to their hue. `Aces`,
  the default, keeps the picture as before. Example `20_lit_scene` switches them with T.
- Physically based materials. `MaterialDesc::pbr()` is a built-in metallic-roughness material
  (GGX highlights, Smith visibility, Schlick Fresnel; the ambient light stands in for
  surroundings to mirror, so metals are not black); `MeshInstance::with_pbr(metallic, roughness)`
  sets its factors. `Graphics::set_surface_map` pairs a texture with a surface map (occlusion,
  roughness, metallic in red, green, blue, as glTF packs them) like `set_normal_map`, and
  `MaterialDesc::with_surface_map` lets your own materials read it (`mesh_surface(in)`,
  `MATERIAL_SURFACE_MAP_WGSL`). Your own WGSL gets `scene_pbr` and `scene_lit_pbr`; Blinn-Phong
  materials stay as they were. Example `23_pbr`.
- Image-based lighting. `Lights::environment` lights the scene from its surroundings in place of
  the flat ambient light: `Environment::sky()` from the sky's gradient, `Environment::image(id)`
  from an equirectangular image loaded with `ctx.load_environment` (or
  `Graphics::load_environment` / `load_environment_bytes`; Radiance `.hdr` now decodes). Its
  diffuse light comes from an irradiance cube, and physically based materials mirror a
  prefiltered cube, sharp or blurred by their roughness. Your own WGSL reads them with
  `scene_ambient(normal)` and `scene_reflected(direction, roughness)`. Example `23_pbr` switches
  between the ambient light, the sky and a studio image with E.
- Subsurface scattering for the physically based material: `MeshInstance::with_subsurface(distance)`
  (your own WGSL: `scene_pbr_subsurface`) lets light travel `distance` world units under the
  surface, for skin, wax, marble, jade or leaves. Diffuse light wraps past the shadow line,
  tinted by the base colour, and light from behind comes through where the far side, that deep,
  is lit, so a shadow-casting light still tells a thin leaf from a thick block, and an occluder
  still blocks it. It works per material in the forward pass, also on WebGL2. Example `23_pbr`
  shows wax, jade and a leaf (S).
- Auto exposure. `Tonemap::auto_exposure: Some(AutoExposure { key, min, max, speed })` meters
  the HDR scene every frame (the geometric mean of its luminance, reduced on the GPU without a
  read-back, so it runs on WebGL2 too) and eases the exposure towards the one that brings it to
  `key`, within `min`..`max`; `exposure` scales the result. Example `23_pbr` has it on (X).
- Light probes: `Lights::probes: Some(ProbeVolume::new(center, size, counts))` fills a box
  with probes that catch the light bouncing off the scene, and lights meshes in it with that
  in place of the ambient light: walls tint what stands near them, and sides no light reaches
  are lit by what is around them. Each probe renders the frame's meshes into a small HDR cube
  with the scene's own pipelines, shaded with the probes caught before, so the light bounces
  once more each time; `per_frame` of them look around each frame, so the light follows moving
  lights and objects with a delay. Fragment passes only, so it runs on WebGL2 too. Needs HDR
  and a depth buffer. Example `24_probes` (G).
- Ambient occlusion and contact shadows: `Lights::occlusion: Some(Occlusion::new(radius)
  .with_contact_shadows(length))`. A depth prepass draws the opaque meshes in view with their
  own vertex stages; a pass over that depth finds how much of the sky around each pixel's
  surface the geometry nearby shuts out (ground-truth ambient occlusion over two slices, with a
  4x4 pattern that a depth-aware blur averages out), and marches a short ray towards the
  directional light for the small shadows where things meet the ground. The scene's shaders
  darken only the ambient light (and what the environment mirrors) and the directional light
  by them, so lamps are not darkened as by an effect over the finished picture. Your own
  shaders read it with `scene_occlusion_at(world)`. Fragment passes only, so it runs on WebGL2
  too. Needs HDR and a depth buffer. Example `23_pbr` (O).
- Motion vectors for the scene stage: an effect whose `PostEffect::uses_motion` returns `true`
  gets `PostPass::motion`, per pixel where it was on screen the frame before minus where it is
  now, in pixels. Moving instances say where they were with `MeshInstance::with_previous`;
  everything else moves with the camera. Changes of `Camera3D::shift` are left out, so a
  jittered camera gives motion without the jitter, as temporal anti-aliasing and DLSS want.
  Drawn only while an effect asks, as a pass over the opaque meshes. Example `22_dlaa` uses
  them, with a turning tower. `Frame::custom_motion` draws into them from a pass of your own
  (`MotionPass`, `MOTION_WGSL`), for what moves in a vertex stage of yours, such as grass in
  the wind. The camera's motion goes from clip space to clip space through matrices composed in
  `f64`, so it stays on the pixel kilometres from the origin.

### Changed

- `MeshInstance` has a new field, `previous` (the model matrix of the frame before, all zeros
  for "did not move"), and grew from 96 to 160 bytes: add `previous: [[0.0; 4]; 4]` where a
  literal named every field, and mind the stride where you read instance buffers yourself.
  `MeshInstance::LAYOUT` has its columns at locations 11 to 14.
- glTF models are lit physically based, and read the metallic-roughness texture, the occlusion
  texture and its strength. Metals now mirror the ambient light instead of keeping a third of
  their diffuse light, so models look different. `MaterialData` has the new fields
  `metallic_roughness_texture`, `occlusion_texture` and `occlusion_strength`.
- `Tonemap` has a new field, `auto_exposure`: add `auto_exposure: None` or
  `..Default::default()` where a literal named every field.
- `Lights` has new fields, `environment`, `probes` and `occlusion`: add
  `environment: None, probes: None, occlusion: None` or
  `..Default::default()` where a literal named every field.
- `MaterialDesc` has a new field, `surface_mapped`: write `MaterialDesc::new(..)` with the
  `with_*` methods where a literal named every field.

- `Tonemap` has a new field, `curve`: write `Tonemap { exposure, ..Default::default() }` where
  a literal named every field.

## [0.19.1] - 2026-12-19

### Added

- `PointShadow::keep`: keep a point light's shadow cube from frame to frame. While it is the same
  `Some` and the light's position, range and `near` stay the same, the cube is drawn once and
  reused: neither meshes nor `Frame::cast_shadows` draw into it again. Count it up when the
  casters near the light change. A light that keeps its shadow keeps its cube when other
  shadowed lights come or go before it. `None`, the default, draws the cube every frame as
  before. For street lamps and other lights that stand still among casters that do too.

### Changed

- `PointShadow` has a new field, `keep`: write `PointShadow { near, ..Default::default() }`
  where a literal named only `near`.

## [0.19.0] - 2026-12-19

### Added

- `MaterialDesc::cull_mode` and `with_cull_mode`: a material can skip the back (or front) of its
  triangles in the colour passes. `None`, the default, draws both sides as before. The front is
  the side whose corners run counter-clockwise.
- `MaterialDesc::sort_instances` and `with_sorted_instances`: also draw the instances of each
  mesh nearest first. Off by default, as it costs CPU time for every instance (0.6 to 0.8 ms for
  10 000 in the benchmark); it pays where instances cover each other under a costly fragment stage.
- GPU time per render pass: `Graphics::set_pass_timing(true)` times the toolkit's passes
  (`shadow.pass`, `mesh.pass`, `painter.pass`, `hdr.tonemap`, `post.pass`, `blit.pass`, ...) and
  those of `CustomPass::begin_render_pass` and `ShadowCast::begin_render_pass` on the GPU's clock,
  and `take_pass_timings` returns them as `PassTiming { label, start_ms, duration_ms }`. It needs
  `wgpu::Features::TIMESTAMP_QUERY` (`AppConfig::preferred_features`) and returns `false`
  without; nothing waits for the GPU, so not every frame is measured. Passes set up by hand join
  in with `pass_timestamps(label)` on `Graphics`, `CustomPass` and `PostPass`; the egui pass does.
- `Graphics::headless(width, height, &config)`: a `Graphics` without a window, for tests, tools
  and servers that render images. Frames take the usual way (`begin_frame`, painters, `present`)
  into a texture, `Graphics::output_texture`; `resize` and `request_screenshot` work on it, and
  `Graphics::read_output` returns its pixels (not on the web).
  `Graphics::window` panics on a headless one.
- glTF models: the new crate `game-toolkit-gltf` (feature `gltf` of `game-toolkit`) loads
  `.glb` and `.gltf` files. `ctx.load_gltf("ship.glb")?` gives a `Model`, and
  `model.draw(&mut p, transform)` draws its meshes where its nodes put them, with base colour
  factor and texture, normal map, alpha mode (cut-outs cast the shadow of their shape) and
  `doubleSided`, lit by the scene's lights. `ModelData::from_slice(bytes)` reads a file into
  plain data without a GPU; `upload(&mut gfx)` makes the meshes and textures and
  `Model::remove` frees them. The lighting is the toolkit's, not physically based: roughness
  sets the size of the highlight, metallic tints it. Emission, occlusion, the
  metallic-roughness texture, cameras, lights and morph targets are not read.
- glTF animations and skins: `model.animate(&mut ctx.gfx, animation, time)` poses a `Model` as
  an animation has it at a time: nodes move their parts, and the joints of a skin move the
  vertices of its mesh (on the CPU, through `Graphics::update_mesh`, so shadows and culling
  follow). `model.animation("walk")` finds one by name, `model.duration(..)` gives its length
  for looping, and `model.node_transform(model.node("hand")?)` says where a node is, to hang
  something on it. Cubic spline keys are played as straight lines.
- Normal maps: a material made `.with_normal_map()` gets `mesh_mapped_normal(in)`, the normal
  of the fragment tilted by the map of the texture it draws, and
  `Graphics::set_normal_map(texture, Some(normal_map))` gives a texture its map (a flat one
  without). Meshes need UVs and no tangents: the axes of the map come from screen-space
  derivatives. `MATERIAL_NORMAL_MAP_WGSL` is the source, for reference.
- Textures of values: `Context::load_texture_linear`, `Graphics::load_texture_linear`,
  `load_texture_bytes_linear` and `create_texture_rgba_linear` make a texture that is sampled,
  blended and scaled down as stored, where the others decode it from sRGB. For normal maps
  and other data; hot-reload keeps the kind.
- Billboards: `Painter::billboard(texture, center, size, color)` draws a texture in the 3D
  scene on a quad that faces the camera, unlit, blended and sorted with the transparent
  meshes: particles, glows, markers. Also on a scene view's painter, where it faces the view's
  camera. `mesh_billboard(in)` in the material WGSL is the vertex stage behind it, for
  billboard materials of your own (lit, cut out, in instance sets).
- `Painter::line_3d(from, to, color)`: a line in the 3D scene, one pixel wide, hidden by nearer
  meshes: for rays, paths, bounding boxes and other things to see while making a game. All
  lines of a flush draw in one `lines.pass`.
- Sky: `Lights::sky: Option<Sky { zenith, horizon, ground, sun_size, sun_intensity }>` draws a
  gradient behind the 3D scene in place of the clear colour, with the sun's disc where the
  directional light comes from (it blooms with HDR). It shows in scene views too and leaves the
  depth buffer as cleared, so effects that find the sky by its depth still do.
  `scene_sky(direction)` in `SCENE_WGSL` gives its colour to your own shaders. `Sky::default()`
  is a clear day.
- Spot lights: `PointLight::cone: Option<SpotCone { direction, inner, outer }>` narrows a point
  light to a cone, at full strength up to the angle `inner` from its axis and gone from `outer`
  on. Any point light can be one, the clustered ones too, and its shadow cube works as before.
  `PointLight` now implements `Default`.
- Highlights: `scene_lit(world, normal, shininess)` in `SCENE_WGSL` (and so in every material)
  returns `SceneLit { diffuse, specular }`: the light `scene_light` gives, plus the Blinn-Phong
  highlights of the directional and the point lights for the eye of `camera3d`, none from a
  shadowed light. Each shadow is looked up once for both. `scene_light` and the built-in
  material are unchanged, in look and in cost.
- Cut-out shadows: a material whose WGSL defines `@fragment fn fs_shadow(in: VsOut)` runs it in
  the shadow maps, where it `discard`s what is not there (by `in`, `scene` or, if textured,
  `mesh_texture`). Leaves and fences then cast their shape instead of their whole card.
  `MaterialDesc::with_blend` keeps `casts_shadows` on for such a material.
- `CustomPass::sampled_depth()` and `sampled_scene()`: a custom pass reads what was drawn before
  it, for soft particles, water, glass and decals. `sampled_depth` is the depth as a
  `texture_2d<f32>` with any sample count (with MSAA a copy of the first sample of each pixel,
  not on WebGL2; without MSAA the depth buffer itself). `sampled_scene` is the colour of the open
  HDR scene, resolved or copied, for a `Frame::custom` pass that draws into that scene.
- Scene views: `Graphics::create_scene_view(width, height)` makes a texture that meshes are drawn
  into from a camera of their own, for portals, mirrors and monitors in the scene.
  `Frame::scene_view(&mut gfx, view, &camera)` returns a `ScenePainter` (`clear`, `mesh`, `mesh_ex`,
  `mesh_textured`) that draws into it when dropped, and `SceneView::texture` is what a later mesh
  or sprite shows. `resize_scene_view`, `scene_view_size` and `remove_scene_view` manage it. A
  view uses the frame's lights and shadow maps, casts no shadows, and takes no custom passes
  yet.
- `Graphics::set_texture_filter(id, TextureFilter)`: a texture is sampled `Nearest` (as before,
  and by default), `Linear`, or `Smooth`: linear with mipmaps and anisotropic filtering, for the
  surfaces of a 3D scene. The mipmaps are made on the GPU when `Smooth` is set (colour weighted
  by alpha) and again after `update_texture_rgba` and a hot-reload. It holds for textured mesh
  materials and sprites alike; `texture_filter` reads it back.
- Picking and labels in 3D: `Camera3D::screen_ray(at, size)` gives the `Ray` into the scene under
  a pixel, with `Ray::hits_plane` (the place on the ground under the mouse), `hits_sphere` and
  `at`; `Camera3D::world_to_screen(world, size)` gives the pixel a place shows at. `Graphics`
  has both for its own camera and size: `gfx.screen_ray(x, y)`, `gfx.world_to_screen(world)`.
- Instance sets: `Graphics::create_instance_set(mesh, material, &instances)` (and
  `_textured`) keeps mesh instances on the GPU, and `Painter::instances(set)` /
  `ScenePainter::instances(set)` draws them all without queueing, sorting and uploading each
  every frame, for scenery that stays where it is. A set is drawn or left out as a whole, by the
  box around its instances, in the camera's view and in each shadow area; `update_instance_set`
  replaces its instances and `remove_instance_set` frees it. In the benchmark, 10 000 cubes in
  100 sets take under a tenth of the CPU time of queueing them every frame (`3d/retained`).
- `Graphics::set_scene_scale(scale)`: draw the HDR scene at a fraction of the painter's size and
  let the tonemap stretch it, with 2D content at full size on top. Meshes, scene passes and
  scene effects then run on fewer pixels: at 0.75 the benchmark's frames take 13 to 25 % less GPU
  time (the mesh pass 21 to 37 %, the resolve about 40 %); shadow maps are not affected. `scene_size`
  gives the scene's size, which `CustomPass::size` reports while the scene is open. Only with
  HDR. `tools/bench` takes `--scene-scale`.
- Example `21_noneuclidean`: a building that cannot be built, to walk through. A tunnel in a thin
  slab is 40 m long from the inside and 3 m on the way back, and stairs lead down from a balcony
  to a door onto the same balcony. A room takes two laps around its pillar to be the same again,
  a passage rolls a quarter and comes out on the wall of the hall it left, around a mandelbulb in
  a jar, and another lets out an eighth the size on a table with a model of the building, whose
  doorways lead into the building. A gate on the lawn leads into the hall from its front and is
  an empty frame from behind. A tunnel walked backwards stays as it was while it is in the
  picture. Its doorways show the next place through scene views, and one shader draws everything
  as a ruled technical drawing.
- `tools/bench` (`task bench`): draws fixed 2D and 3D scenes and reports the CPU time of their
  draw calls and the GPU time of each pass, with `--save` and `--compare` against an earlier run
  on the same machine. It draws without a window (`Graphics::headless`), so no display paces the
  frames; `--window` draws into one.

### Changed

- `Graphics::create_material` gives the material it already made when it is asked for the
  same description again (label, WGSL and options), so loaders can ask per model.
- With a depth buffer, the opaque and cut-out meshes of one material draw nearest first (by the
  box around each mesh) instead of in the order of their mesh ids, so the depth test rejects what
  is hidden before it is shaded and written. The instances of one mesh keep the order they were
  queued in, unless the material asks otherwise (`sort_instances`). Without a depth buffer the
  order is as before.
- With HDR and MSAA, the passes into the 3D scene no longer resolve its samples each; the scene
  is resolved once, when it is complete. `CustomPass::resolve_target` is `None` in a
  `Frame::custom` pass into the HDR scene, so the resolved scene can no longer be read between
  scene passes.
- Bloom and the tonemap read the output of the `PostStage::Scene` effects directly instead of a
  copy of it in the scene texture.
- Mesh instances that the camera cannot see are no longer drawn in the scene pass: the box around
  each is tested against the camera's view, for the frame's camera and for the camera of each
  scene view. A material with its own `vs_main` takes part only if it gives `vertex_reach`,
  which must now bound what it moves a vertex by in every direction; without it all its
  instances are drawn as before. Shadow passes draw what they did. The test takes about 0.03 ms
  of CPU time for every 1 000 queued instances; instances in a set are tested as one.
  `tools/bench` has the scene `3d/inside` for it.
- A point light's shadow cube draws into each of its six faces only the casters that face may
  see, and none that the light does not reach, instead of every caster into all six. In the
  benchmark's scene with two shadowed point lights among 2 500 cubes the shadow passes take
  0.10 ms instead of 0.52 ms. A material with its own `vs_main` and no `vertex_reach` is drawn
  into every face as before.
- `MaterialDesc` has the new public fields `cull_mode` and `sort_instances`.
- `MaterialDesc` has the new public field `normal_mapped`: a struct literal needs
  `normal_mapped: false` (or build it with `MaterialDesc::new`).
- `Lights` has the new public field `sky`: add `sky: None` or `..Lights::default()` to a struct
  literal. The `Scene` uniform of `SCENE_WGSL` ends with four new fields for it.
- `PointLight` has the new public field `cone`: add `cone: None` or `..Default::default()` to a
  struct literal. In `SCENE_WGSL`, `ScenePoint` has a `cone` after `shadow`, and a light in
  `scene_cluster_lights` takes three texels instead of two.
- `MAX_POINT_SHADOWS` is 4 instead of 2: four point lights can cast shadows. The cubes of the
  third and fourth are `scene_cube_shadow_2` and `_3` at bindings 7 and 8 of the scene group in
  `SCENE_WGSL`; no other binding moved. A cube takes memory only once a light uses it.
- Transparent mesh instances are ordered farthest first by the middle of their mesh (the box
  around its vertices, placed with the instance's transform) instead of by the instance's origin.
  Meshes modelled away from their origin, such as the panes of one house drawn with one
  transform, now blend in the right order. Where every mesh is centred on its origin nothing
  changes.
- With MSAA, the depth of the HDR scene is copied for the scene effects only when an enabled one
  reads it: `PostEffect::uses_depth` (new, `true` by default) says so, and `ShaderEffect` and
  `CrtEffect` return `false`. `PostPass::depth` is `None` otherwise. A scene with one
  `ShaderEffect` saves that pass: 5.04 ms instead of 5.44 ms of GPU time in the bench's
  `3d-hdr/graded`.
- Multisampled without HDR, the passes of a painter (meshes, each run of 2D layers, custom passes
  on a layer) no longer each resolve the MSAA texture into the target: one `resolve.pass` does
  it after the last of them, which takes 6 to 19 % off the GPU time of the bench's 3D scenes
  (3 to 12 % with HDR, for the passes after the tonemap).
  `CustomPass::resolve_target` is therefore `None` in a `Painter::custom` pass, as it already
  was in the open HDR scene. A pass set up by hand that attaches `pass.resolve_target` is
  unaffected; one that drew single-sampled straight into the resolve target is painted over by
  the resolve and has to draw into `pass.view`. `Frame::custom` passes resolve as before.

### Fixed

- Emoji and icons in egui overlays (the `ui` feature) showed as boxes: egui ships the fonts for
  them behind a feature of its own, `monochrome_emoji_fonts`, which the toolkit now enables.
  This adds about 0.75 MB of font data to a game that uses `ui`.
- A `ShaderEffect` in `PostStage::Scene` no longer fails wgpu's validation: it was built for the
  frame's format only, and now follows the format of the stage it runs in.

## [0.18.0] - 2026-12-17

### Added

- `PostStage::Scene`: post effects on the HDR 3D scene, before bloom and the tonemap, for
  ambient occlusion, fog, sky and light shafts. Their `PostPass` carries the scene depth
  (`PostPass::depth`) and the camera (`PostPass::camera`, a `SceneCamera` with `view_proj`, its
  inverse, the previous frame's `view_proj`, the eye and `reversed_z`). With MSAA the depth is the
  first sample of each pixel in an `R32Float` texture. On the GL backend (WebGL2) it is `None`:
  there the depth read back only as its clear value. The stage needs `AppConfig::hdr`, and needs no
  canvas.
- `transform::inverse` inverts a `Mat4`.

### Changed

- `PostStage` has a new variant, so exhaustive `match`es on it need an arm for `Scene`.
- `PostPass` has the new public fields `depth` and `camera`.
- Off WebGL2, a multisampled depth buffer is `TEXTURE_BINDING` too, so the scene effects can copy
  it.

## [0.17.0] - 2026-12-17

### Added

- Textures on meshes: `MaterialDesc::with_texture` puts `mesh_texture` and `mesh_sampler` in a
  material's scope (`MATERIAL_TEXTURE_WGSL`), and `Painter::mesh_textured` /
  `Graphics::draw_mesh_textured` choose the texture per draw. `MaterialDesc` has a new public
  field `textured`, so struct literals need it; `MaterialDesc::new` sets it to `false`.
- `Graphics::remove_texture` frees a texture's GPU memory; later draws of it show white.
- First-person mouse look: `Context::capture_mouse` hides and locks the cursor (confines it on
  X11), and `Input::mouse_motion` reports raw mouse movement, which goes on while the cursor
  cannot move.
- Cascaded shadows for the directional light: `Graphics::outer_shadows` adds larger areas around
  `DirectionalLight::shadow`, up to `MAX_DIRECTIONAL_SHADOWS` (4) in all, each with a 2048² map of
  its own. `scene_light` takes the first area that holds a place and blends into the next one near
  the edge. All areas are as deep as the largest, so a tower outside a small one still shadows it.
- Many point lights: `Lights::points` beyond the first `MAX_POINT_LIGHTS` (8) light the scene as
  well, without shadows. They are sorted on the CPU into 16 x 9 x 24 clusters of the view, and each
  pixel only looks at those that reach its own. This works on WebGL2 too. `SCENE_WGSL` has
  `scene_points_light`, the light of all point lights without the rest of `scene_light`.
- `MaterialDesc::vertex_reach` / `with_vertex_reach` bound how far a material's own `vs_main` moves
  vertices. Shadow areas then skip instances that don't touch them or that a finer area covers
  completely; materials without an own `vs_main` always do. This is another new public field for
  struct literals of `MaterialDesc`.
- `Frame::cast_shadows` lets a custom renderer draw its own casters into the shadow maps, through a
  `ShadowCast` per map, next to the meshes. `Graphics::shadow_depth_stencil` and
  `Graphics::shadow_scene_bind_group_layout` are for its pipelines.
- `mesh_shadow_texel()` in `MATERIAL_WGSL`: the texel size of the directional shadow area that the
  vertex stage is drawing, 0 in the picture and in point light cubes.
- Screen readers can read and operate egui overlays: the `ui` feature connects the window to
  AccessKit natively (AT-SPI on Linux, UI Automation on Windows, NSAccessibility on macOS).
  `Ui` picks the connection up by itself, so games need no change. egui describes its widgets only
  while a screen reader listens. Nothing changes on the web, where AccessKit has no backend.

### Changed

- Point lights beyond the first `MAX_POINT_LIGHTS` are no longer ignored. A scene with more of them
  gets brighter; cut the list off to keep it as it was.
- `Graphics::scene_bind_group_layout` has two more textures, at bindings 5 and 6.
- The directional shadow map moves in steps of its texels, so shadows no longer crawl while
  `DirectionalShadow::center` moves. It may be off by up to half a texel from where it was.
- The directional shadow map at binding 1 of `Graphics::scene_bind_group_layout` is a
  `texture_depth_2d_array`, with at least two layers (16 MB more than before with a single area:
  WebGL2 cannot bind an array of one layer). Shaders that use `SCENE_WGSL` need no change, unless
  they sample `scene_dir_shadow` themselves: they have to pass the layer, 0 for the first area.

## [0.16.0] - 2026-12-12

### Changed

- Licensed under `EUPL-1.2 OR MIT OR Apache-2.0`, at your option, instead of EUPL-1.2 only. The
  published crates now include the license texts.
- **Breaking:** `sillyecs` / `sillyecs-build` 0.3 → 0.4, which has the same three licenses.
  `ChannelQueue` implements sillyecs 0.4's `CommandSender` and `CommandReceiver`, so games using
  `game-toolkit-ecs` move to sillyecs 0.4 too.

## [0.15.0] - 2026-12-12

### Added

- `AppConfig::power_preference` and `AppConfig::backends` (also on `GraphicsConfig`) choose the
  GPU and the graphics APIs. On some dual-GPU laptops Chrome can't present from the discrete GPU
  and the canvas stays black; `PowerPreference::LowPower`, or `Backends::GL` (WebGL2) on the web,
  avoids that. The defaults are unchanged: `HighPerformance`, and WebGPU with a WebGL2 fallback on
  the web, `PRIMARY` natively (#157).
- `GameEvent::DeviceLost` and `Graphics::take_device_lost()`: losing the GPU device is logged with
  `log::error!` and reaches the game, on the web and natively. Before, the screen stayed black
  without an error from the toolkit (#157).

## [0.14.0] - 2026-12-11

### Added

- Opt-in reversed-Z scene depth: `AppConfig::reversed_z` (and `GraphicsConfig::reversed_z`)
  clears the depth buffer to `0.0`, tests meshes with `Greater` and projects `camera3d` with 1
  at the near plane, so a float depth buffer keeps its precision far into the scene and a
  perspective `Camera3D` may use `far: f32::INFINITY`. Custom passes that share the depth
  buffer with a reversed-Z renderer now occlude both ways; `CustomPass::reversed_z` and
  `Graphics::reversed_z` report the mode, and `Camera3D::view_proj_reversed_z` builds the
  matching matrix. Shadow maps keep standard Z. Off by default (#155).

## [0.13.0] - 2026-12-10

### Added

- `CustomPass::view`, `CustomPass::resolve_target` and `CustomPass::depth_view` are public
  fields as well as methods, so a pass can hold a target view while it records into
  `CustomPass::encoder` without cloning the view first (#126).
- `DeviceHook` in `game_toolkit::prelude`, so a crate that hands out a ready-made
  `AppConfig::device_hook` can name its type without depending on `game-toolkit-gfx` (#125).
- Custom passes can sample the depth buffer: with `AppConfig::msaa_samples == 1` the depth
  texture also has `TEXTURE_BINDING`, so `CustomPass::depth_view` binds as an unfilterable
  `texture_2d<f32>` for SSAO, soft particles or a depth pyramid. With MSAA it stays a plain attachment. The
  rustdoc of `CustomPass::depth_view` documents the depth convention (range, clear value,
  compare function, who writes it) and how to sample it without a usage conflict (#127).
- `AppConfig::experimental_features` / `GraphicsConfig::experimental_features` forward a
  `wgpu::ExperimentalFeatures` token to the device request, so mesh shaders and other
  `EXPERIMENTAL_*` features need no `device_hook`. The game makes the token itself (`unsafe`); the
  toolkit keeps `forbid(unsafe_code)`. When `EXPERIMENTAL_MESH_SHADER` is required or preferred
  and the adapter has it, the mesh-shader limits follow the adapter, as every `Limits` preset
  sets them to 0. Preferred experimental features without the token are skipped instead of
  failing init (#124).
- `Graphics::remove_mesh` frees a mesh's GPU buffers; draws that still name it are skipped (#151).

### Changed

- Outside WebGL2 the device now asks for `wgpu::Limits::default()` (the WebGPU guarantees) on top
  of the `Limits::downlevel_defaults()` floor, clamped to the adapter so init never fails. Custom
  compute and render passes get 8 storage buffers per shader stage instead of 4 wherever the
  adapter has them. `CustomPass`, `GraphicsConfig::required_limits` and the agent guide name the
  limits custom passes hit first and how to raise them (#123).
- Circle edges are antialiased over about one screen pixel at any camera zoom (`fwidth`) instead
  of one world unit. The fade sits inside the radius, so circles look about half a pixel smaller
  (#151).
- `rect_outline` draws four non-overlapping rects: solid corners, no double-blended overlap
  (#151).
- Pixel scroll deltas (browsers, macOS touchpads) are converted to lines at 100 px per line, so
  `scroll()` is in lines everywhere. Before, it ran about 100x faster in Chrome (#151).
- The first `mouse_delta` after the cursor enters the window is zero instead of the jump from
  `(0, 0)` or the exit point (#151).
- After focus returns or the canvas is reattached, the next frame's `delta` is zero instead of
  replaying up to `max_frame_time` (#151).
- `first_gamepad()` returns the connected pad with the lowest id; before, it depended on hash
  order (#151).
- On the web, touch unlocks audio when the finger lifts, and Escape does not unlock it, following
  the browser's user-activation rules (#151).
- On the web, an asset that fails to download during preload is logged and skipped instead of
  stopping the game from starting; reading it later says it failed to preload (#151).
- `AnimationPlayer::advance` ignores a `dt` that is zero, negative, NaN or infinite (#151).
- Aseprite tags whose range is inverted or past the last frame, and native `.aseprite` atlases
  larger than the GPU texture limit, fail to load with an error (#151).
- Texture uploads with a zero side, a wrong byte count or a side over the device limit log an
  error and use the white texture instead of hitting a wgpu validation error (#151).
- With MSAA, vector content is composited into the multisampled target, so a later painter no
  longer erases it. Window overlays (egui) must be drawn after the last painter (#151).
- The 2D batchers share one render pass across layers; only custom passes end it, which saves an
  MSAA resolve per batcher and layer. Scrolling a tilemap by `origin` no longer rebuilds every
  chunk, and per-frame allocations and bind groups are reused (#151).
- `ReadbackRing::try_take` returns results strictly in request order (#151).
- `atlas-packer` orders frames naturally (`f_2` before `f_10`), validates `--max-size` and
  `--padding`, and packs sprites that fit the atlas exactly (#151).

### Fixed

- A minimized window (Windows, `0 x 0`) pauses the game: the loop sleeps until the next event
  instead of running `update` at full speed with nothing to present. The paused time is not
  replayed after the restore, and the `0 x 0` resize is not passed to the game (#151, #153).
- Text at size 0 or NaN no longer panics, and the text cache and glyph atlas are trimmed even
  when a later painter of the frame draws no text; before, they grew without bound (#151).
- Key, mouse-button and touch releases reach `Input` even when egui consumed them, so nothing
  stays held after releasing over an egui panel (#151).
- `AppConfig::fixed_timestep = Some(Duration::ZERO)` counts as no fixed step instead of hanging
  the first frame (#151).
- Recovering from a lost surface resizes it to the window, not to the virtual resolution (#151).
- Mesh normals stay correct under non-uniform and mirrored instance scale (#151).
- A NaN or infinite volume no longer reaches kira as NaN decibels, and
  `AnimationPlayer::advance` can no longer hang on a huge `dt` (#151).
- A `manifest.txt` with a UTF-8 BOM loads; native debug builds warn about listed files that do
  not exist (#151).
- Compute dispatches above `max_compute_workgroups_per_dimension` are logged and skipped instead
  of panicking in wgpu (#151).
- A required `EXPERIMENTAL_*` feature without `experimental_features` is reported as missing
  (`DeviceRequirementsError`, or the `continue_without_requirements` fallback). Before, it passed
  the check on an adapter that has it, and `request_device` then failed init with a plain error,
  so the game broke only on the better hardware (#142).
- With `EXPERIMENTAL_RAY_QUERY` or `EXPERIMENTAL_RAY_TRACING_PIPELINES` granted, the
  acceleration-structure limits (and for pipelines `max_ray_dispatch_count` and
  `max_ray_recursion_depth`) follow the adapter, like the mesh-shader limits. Before, they stayed
  at 0 and the first `create_tlas` failed (#141).
- `Time` starts after `Game::init` returns. Before, the first frame's `delta` was the whole init
  time and `elapsed` jumped by it, so a slow init fired timers due "2 s after start" at once.
  `fps` is seeded from the first frame instead of climbing up from zero (#128).

## [0.12.0] - 2026-12-09

### Added

- Default features `audio` and `gamepad` on `game-toolkit` (forwarded through
  `game-toolkit-core`; `gamepad` also on `game-toolkit-input`). With `default-features = false`
  the toolkit builds without the ALSA, D-Bus and udev headers on Linux, for tools and CI jobs that
  need only a window, the painter, keyboard, mouse and touch. Without `audio`, `Context::audio`,
  `Context::load_sound`, `Context::start_audio_if_allowed` and the audio prelude items are
  compiled out; without `gamepad`, `Gamepad`, `GamepadId`, `Button`, `Axis` and the gamepad
  methods on `Input` are. `synth` now turns on `audio` (#109).
  **Breaking** for crates that already depend on `game-toolkit` with `default-features = false`:
  they now build without audio and gamepads; add `features = ["audio", "gamepad"]` to keep them.
- `AppConfig::web_css_size`: on the web, leave the canvas's size to the page's CSS instead of
  pinning it to `width` x `height` with inline styles, for canvases that fill the window.
- `GameEvent::DeviceError` and `Graphics::take_device_errors()`: on the web, GPU errors nothing
  caught (validation, out of memory) are logged with `log::error!` and reach the game. Before,
  they only showed up as browser console warnings. Natively wgpu still panics on them.

- Meshes for your own shaders (part of #110). `MeshVertex` has `uv`, `color` (an sRGB tint) and
  `data` (four free floats) besides `pos` and `normal`, and `MeshInstance` has `params` (four
  free floats). `MeshVertex::new` and `MeshInstance::new` fill the new fields in with neutral
  values. **Breaking** for code that builds either with a struct literal.
- `Graphics::create_mesh` takes `u16` or `u32` indices (`MeshIndex`), for meshes with more than
  65,536 vertices.
- `MESH_WGSL`, `MeshVertex::LAYOUT`, `MeshInstance::LAYOUT`, `Graphics::mesh_buffers`,
  `Graphics::camera_bind_group_layout`, `Graphics::camera3d_bind_group` and
  `CustomPass::camera3d_bind_group`: draw toolkit meshes in the toolkit's 3D view with your own
  pipeline.
- `Frame::custom(&mut gfx, |pass| ..)`: a custom pass that runs right away and may borrow, so a
  long-lived renderer draws with `&mut self` instead of through `Rc<RefCell<..>>`.
- Lights and fog for the 3D path (part of #110): `Graphics::lights` (`Lights`) with ambient
  light, an optional `DirectionalLight`, up to `MAX_POINT_LIGHTS` `PointLight`s with a range,
  and `Fog` with optional `HeightFog` (ground mist integrated along the view ray). The default
  matches the old fixed light exactly. `SCENE_WGSL`, `Graphics::scene_bind_group(_layout)` and
  `CustomPass::scene_bind_group` give your own shaders the same `scene_light` and `scene_fog`.
- Mesh materials (closes #110): `Graphics::create_material(&MaterialDesc)` compiles your own
  WGSL fragment stage, and optionally vertex stage, for toolkit meshes, with the vertex layout,
  camera, scene lights, fog and shadows in scope (`MATERIAL_WGSL`). `Painter::mesh_ex` /
  `Graphics::draw_mesh_with` draw with one. `MaterialBlend::AlphaToCoverage` gives cut-outs
  smooth MSAA edges; `MaterialBlend::Transparent` instances draw after the opaque ones,
  farthest first, without depth writes. Materials cast shadows through their own vertex
  stage, so wind-bent geometry shadows where it is drawn. `20_lit_scene` adds wind-blown grass
  and glowing lamp glass.
- Shadows for the 3D path (part of #110): `DirectionalLight::shadow` (`DirectionalShadow`: an
  orthographic 2048² depth map over a ball you place) and `PointLight::shadow` (`PointShadow`:
  a 512² depth cube out to the light's `range`, for up to `MAX_POINT_SHADOWS` lights). Meshes
  cast and receive; five-tap filtered comparisons soften the edges, and a slope-scaled depth
  bias plus a normal offset that follows the texel size keep lit faces clean. The maps are
  only allocated once a light asks for shadows. `scene_light` in `SCENE_WGSL` applies them.
  `20_lit_scene` shows all three lights casting.
- HDR for the 3D path (part of #110): `AppConfig::hdr` draws meshes and `Frame::custom` scene
  passes into an `Rgba16Float` target (MSAA as configured, sharing the depth buffer), blooms
  its bright parts down a six-level mip chain and tonemaps it with the ACES fit into the
  painter's target before the frame's first 2D content. `Graphics::tonemap` (`Tonemap`:
  exposure, bloom threshold, knee and strength) is read every frame. Turns itself off with a
  warning when the adapter can't render, filter and blend the format at the sample count
  (`Graphics::hdr_active`), and for frames with indexed colour. `Graphics::scene_format` and
  `HDR_FORMAT` for scene pipelines. New example `20_lit_scene` (native and web).
- `Camera3D::shift` (lens shift: look up or sideways without tilting, verticals stay vertical)
  and `Camera3D::design_aspect` (keep the horizontal field of view of a given aspect on
  narrower targets). **Breaking** for code that builds a `Camera3D` with a struct literal.

### Fixed

- Draws from a second `frame.painter(..)` in the same frame (for example a HUD after a painter
  that ran a `p.custom` pass) were held back and shown one frame late. Each painter now flushes
  when it drops, and a later one draws on top of the earlier ones (#111).
- The window surface is scaled down to fit `max_texture_dimension_2d` (keeping the aspect
  ratio) when the window is larger, with a warning, instead of failing to configure and leaving
  a black canvas (#111).

### Changed

- **Breaking:** `synthie` 0.8 → 0.11 (re-exported by the `synth` feature). `AudioEvent` gained
  the `PitchBend`, `DrumVelocity` and `Vibrato` variants, so exhaustive matches need new arms;
  `ArpParams` lost `notes` and `count`. See synthie's changelog.
- **Breaking:** `sillyecs` / `sillyecs-build` 0.2 → 0.3. `ChannelQueue` implements sillyecs 0.3's
  `CommandSender` and `CommandReceiver`, so games using `game-toolkit-ecs` move to sillyecs 0.3 too.
- egui / egui-wgpu / egui-winit 0.37 → 0.38, vello 0.11 → 0.12, notify 8 → 9.
- wgpu stays on 30: glyphon, egui-wgpu and vello have no release on wgpu 31 yet.

## [0.11.5] - 2026-11-16

### Added

- `Camera3D::ortho_height`: `Some(h)` switches the 3D camera to an orthographic projection
  showing `h` world units vertically, for isometric and top-down views. `None` (the default)
  keeps the perspective projection. Code that builds a `Camera3D` with a struct literal needs
  the new field; `Camera3D::new` and `gfx.camera3d` are unaffected.
- `Graphics::overlay_format()` and `Frame::overlay_view_and_encoder()`: the window through a
  non-sRGB view, for overlay passes that output gamma-space colours.

### Fixed

- `Ui` (egui) rendered into the sRGB view of the window. egui-wgpu warned about a linear
  framebuffer at startup and blended egui's gamma-space colours in linear space. It now draws
  through a non-sRGB view of the window where the backend supports surface view formats
  (#106).

## [0.11.4] - 2026-11-15

### Added

- `Graphics::update_mesh(mesh, vertices)` rewrites a mesh's vertices in place, for meshes that
  deform every frame. The vertex count must match `create_mesh`; unknown ids and mismatches are
  logged and skipped, as with `update_texture_rgba`.

## [0.11.3] - 2026-11-08

### Changed

- Every crate's package metadata now links the project site, https://game-toolkit.dev/, as its
  homepage (shown on crates.io); `repository` still points at GitHub.
- The README compares game-toolkit with Bevy, Fyrox, Godot (godot-rust), macroquad and ggez.

## [0.11.2] - 2026-11-08

### Added

- `CrtEffect` learns what `game-toolkit-dosvideo`'s own CRT filter had, so that crate can drop
  its filter and use this one:
  - `CrtSettings::beam: Option<CrtBeam>` (`min`, `max`, `blur`): an electron-beam model. Each
    source line is a Gaussian stripe of light that grows with brightness (bright lines close
    the gaps between scanlines, dark ones leave them open), blurred horizontally like the
    beam's spot, which melts dither patterns into the intended colours. The gaps fade out
    below about two output pixels per line instead of aliasing. `None` (all existing presets)
    keeps the row darkening as before.
  - `CrtMask::SlotMask`: staggered RGB slots with gaps, as on most TVs.
  - `CrtSettings::monochrome: Option<Color>`: show only brightness, in a phosphor colour; the
    `CrtSettings::monochrome_monitor(color)` preset is a green or amber screen.
  - `CrtSettings::corner_radius`: rounded tube corners.
  - `CrtEffect::with_source(CrtSource { texture, rect, region })` / `set_source`: filter a
    painter texture of the game's own (an emulated screen with its border) into a rectangle
    instead of the canvas, with scanlines and blur on the texture's lines and pixels. Outside
    the rectangle the input passes through.

### Changed

- `CrtSettings` has three new fields (`beam`, `monochrome`, `corner_radius`): struct literals
  need them, or `..CrtSettings::arcade()` style updates.
- `CrtMask` has a new variant, `SlotMask`: exhaustive `match`es need an arm for it.

## [0.11.1] - 2026-11-06

### Added

- Stereo streams: `StereoStream` (implemented for `FnMut(&mut [[f32; 2]])`) and
  `Audio::play_stereo_stream` / `play_stereo_stream_with` play audio generated while it plays
  with separate left and right channels, resampled like `Audio::play_stream`. Mono streams
  behave as before (the same sample on both channels).

## [0.11.0] - 2026-11-06

### Added

- `AppConfig::required_limits` and `AppConfig::required_features` let a game request more
  than the toolkit's own device limits and features (e.g. more storage buffers per shader
  stage for compute). They are merged with what the toolkit needs; when the adapter can't
  provide them, init fails with a `DeviceRequirementsError` that names each missing limit and
  feature. `AppConfig::device_hook` edits the device request with the adapter at hand (#87).
- `Graphics::adapter_info()`, `Graphics::backend()` and `Graphics::supports_compute()`, e.g.
  to show a "WebGPU required" message on WebGL2 instead of failing.
- `AppConfig::preferred_limits` / `preferred_features`: limits and features a game would like
  but can do without. Each limit is requested up to what the adapter offers and each feature
  only where the adapter has it, so they never fail init; read the result from
  `ctx.gfx.device().limits()` / `features()`. E.g. 8 storage buffers per stage on WebGPU and
  native, WebGL2's own limits there.
- `AppConfig::continue_without_requirements` (default `false`): when the adapter can't meet
  `required_limits` / `required_features`, start anyway without them and report the
  `DeviceRequirementsError` through `Graphics::unmet_requirements()`, so `Game::init` can draw
  a "WebGPU required" screen through the painter instead of the game never starting.
- `game-toolkit-compute`, a new crate (umbrella feature `compute`, `game_toolkit::compute`)
  for GPU simulations: `Kernel` builds a WGSL compute pipeline with its bind-group layout and
  dispatches it over a grid (workgroup counts rounded up) into the frame's encoder;
  `PingPong<T>` holds a read/write pair of storage buffers with bind groups for both
  orderings; `ReadbackRing<T>` reads small results back through a ring of staging buffers a
  few frames later without blocking, so it works on WebGPU; `StorageTexture` is an RGBA
  texture a kernel writes and the `Painter` draws. `ComputeSubmitter` offloads a simulation:
  steps go in their own submissions from `update`, decoupled from the frame, and are skipped
  while the GPU still has `max_in_flight` of them running, so a heavy simulation can't stall
  rendering; `PingPong` buffers carry `VERTEX` usage so render passes can draw straight from
  simulation state. New example `16_compute`: Game of Life offloaded to the GPU with a
  live-cell count read back (#92).
- `Graphics::register_texture` makes a game's own `wgpu::Texture` (a compute output, a render
  target) drawable as a `TextureId` (#92).
- `game-toolkit-compute` without its default `gfx` feature depends only on `wgpu` (re-exported
  as `game_toolkit_compute::wgpu`) and `bytemuck`, not on game-toolkit-gfx or winit: `Kernel`,
  `PingPong`, `ReadbackRing` and `ComputeSubmitter` work on any wgpu device, e.g. in a
  simulation crate or a headless runner. `StorageTexture` needs `gfx`. CI checks the
  dependency tree.

- Virtual resolution (#88): `AppConfig::virtual_resolution: Option<(u32, u32)>` makes the
  painter (sprites, shapes, text, tilemaps, vector art, 3D meshes) draw into a canvas of that
  size, which is scaled onto the window with `AppConfig::scale_mode` (`ScaleMode::Integer`,
  the default, by whole multiples with a `border_color` border; `Fit`, fractional; `Stretch`)
  and `scale_filter` (`Nearest` or `Linear`). All of them can change at runtime through
  `Graphics::set_virtual_resolution`, `set_scale_mode`, `set_scale_filter` and
  `set_border_color`. `Graphics::canvas_rect()` says where the canvas lands,
  `Graphics::canvas_view()` and `Frame::target_view()` give games the canvas for their own
  passes. New example `17_virtual_resolution`.
- `Input::mouse_pos`, `mouse_delta` and touch positions are reported in canvas pixels while a
  virtual resolution is set (the toolkit installs a `PointerMapping` each frame);
  `Input::mouse_pos_window()` keeps the raw window position.
- `Graphics::window_size()`: the window's size, whatever the drawing size is.
- The pointer mapping is re-synced after every `update` step, so a virtual resolution or scale
  mode changed in `update` applies to the next step's and `render`'s `mouse_pos` and touches
  rather than a frame later.

- Post-processing (#89): `Graphics::add_post_effect(stage, effect)` runs full-screen effects
  after the scene, in `PostStage::Canvas` (at the virtual resolution, before the upscale) or
  `PostStage::Window` (after it), ping-ponging between textures, with an optional history
  texture holding the stage's previous output. `ShaderEffect` wraps one WGSL fragment shader
  (the toolkit prepends `SHADER_PRELUDE` with the bindings and a `post` uniform of frame
  values), with an optional parameter block; implement `PostEffect` for anything else. Effects
  can be removed, switched off and on, and reached by type with `post_effect_mut`.
- Feature `crt`: `CrtEffect` with `CrtSettings` presets (`subtle`, `arcade`, `consumer_tv`,
  `pc_monitor`): scanlines locked to canvas rows, aperture grille or shadow mask, bloom,
  phosphor afterglow, curvature, vignette and sharp-bilinear sampling for fractional scales.
  New example `18_post`.
- `PostPass::indices`: with indexed colour on, every post effect (both stages) gets the
  canvas's palette indices before the lookup, at canvas size. `ShaderEffect` shaders get them as
  `indices_tex`, with `index_at(canvas_px)`, `index_in` / `index_out` and the `post.indexed`
  flag in the prelude.
- `CrtSettings::bloom_source`: `BloomSource::Luminance` (default, as before) or
  `BloomSource::IndexMask` (`BloomSource::indices(48..56)`), where only the listed palette
  indices glow, so a lava ramp blooms and equally bright snow doesn't. It falls back to
  luminance without an indexed canvas.
- Post effects can read a texture of the game's own besides the scene (#100):
  `ShaderEffect::with_source(texture_id)` / `set_source` bind it as `source_tex` (with
  `post.source` set), and `PostPass::texture(id)` / `texture_size(id)` look up any painter
  texture for hand-written `PostEffect`s. It is resolved on every run, so a frame uploaded each
  frame with `update_texture_rgba` (an emulated screen, a video frame) or a hot-reloaded file
  is picked up, and the effect runs in either stage, ordered with the others.

- Bitmap pixel fonts (#91): `BitmapFont`, drawn with `Painter::bitmap_text` / `bitmap_text_ex`
  at whole-number scales on whole pixels, through the sprite batcher so text sorts with
  sprites by layer. Load one from a glyph sheet (`BitmapFont::from_grid` with a `GridLayout`,
  monospaced or trimmed per glyph; `Context::load_bitmap_font`) or from an AngelCode BMFont
  text `.fnt` with kerning (`BitmapFont::from_bmfont`, `Context::load_bmfont`).
  `BitmapFont::measure` returns whole-pixel sizes. A built-in 5 × 7 ASCII font (6 × 8 cells,
  drawn for the toolkit) works out of the box: `Painter::pixel_text`, `Graphics::builtin_font`.

- Indexed colour (#90), feature `indexed`: `Graphics::enable_indexed(&Palette)` makes the
  canvas hold palette indices, resolved through a palette lookup texture (`Rgba8UnormSrgb`, so
  authored colours come out exactly) before post effects and the upscale. `PALETTE_ROWS`
  (16) palette rows with `set_palette` and `set_palette_blend` for crossfades; `PaletteCycle`
  rotates index ranges over time (`add_palette_cycle`). Draw indices with `Color::index` and
  textures from indexed PNGs, decoded without RGBA conversion (`IndexedImage::from_png`,
  `Graphics::load_indexed_texture`, `Context::load_indexed_texture`). New example `19_palette`.
- `bayer4` / `bayer8` ordered-dithering helpers in the post-effect shader prelude, also as
  `BAYER_WGSL` for games' own shaders.

- `Painter::custom(layer, |pass| ...)` records a game's own GPU work at a painter layer: it
  runs after the clear and the layers below and before that layer's sprites, shapes and text,
  so a shader-generated background (a map, a sky) can sit under painter content in the same
  encoder and submission. `CustomPass::begin_render_pass` attaches the target the way the
  painter does (load, MSAA resolve, depth); `Graphics::multisample()` and
  `Graphics::depth_stencil()` give the matching pipeline state.
- `INDEX_WGSL` (feature `indexed`): `index_out(i)` / `index_in(texel)`, the documented way for
  custom passes and post effects to write and read indices on the indexed canvas. The resolve
  pass uses the same helpers. `19_palette` now draws its dithered sky in a custom pass.
- `Frame::target_is_indexed()` and `CustomPass::is_indexed()` say whether the painter's
  target holds palette indices, so a game's own RGBA pass into `Frame::target_view()` /
  `Graphics::canvas_view()` can tell it would write meaningless indices; those views now
  document it.

### Changed

- `PostPass` can no longer be built with a struct literal outside the toolkit: it gained the
  `indices` field and a private texture-registry field for `PostPass::texture`. Effects only ever
  receive a `PostPass`, so `PostEffect` implementations are unaffected.
- `Graphics::size()` is the size the painter draws at: the virtual resolution when one is set,
  otherwise (as before) the window size. Layout code keeps working with a canvas.
- `Graphics::flush_pending` also scales the canvas onto the window, so egui and other window
  overlays drawn after it land on top at window resolution. `game-toolkit-ui` sizes egui by
  `window_size()`.

- **Breaking:** `Graphics::new` takes a `GraphicsConfig` instead of positional `vsync`,
  `depth_format` and `msaa_samples` arguments. `AppConfig::graphics_config()` builds it.

## [0.10.0] - 2026-11-02

### Added

- Web: the audio stops while the host page has the game's canvas out of the document (an SPA
  route change, a component unmounting). A `MutationObserver` suspends the `AudioContext` the
  moment the canvas is detached and resumes it when it's back; no frame is needed, which
  matters because the browser sends none to a detached canvas. Games hear about it as
  `GameEvent::CanvasAttached(bool)` on the next frame and through `Context::canvas_attached()`
  (#81).
- Web: audio starts without a click on the canvas when the page already had a user gesture and
  the browser allows it (the player clicked through to the game on the host site). A throwaway
  `AudioContext` probes whether autoplay is allowed; where `navigator.userActivation` exists,
  only after a gesture. Chromium answers at once, so audio is started before `Game::init`;
  Firefox and WebKit report a fresh context `suspended` for ~300 ms even when allowed, so the
  probe is polled each frame and gives up after 1.5 s. `Audio::is_started()` tells the game,
  e.g. to skip a "click to start" screen (#82).
- `Context::start_audio_if_allowed()` runs the probe again, for when the host page says the
  player is back and may have interacted with the page since. A no-op natively.
- `Audio::suspend` / `Audio::resume` / `Audio::is_suspended` pause and continue everything that
  plays, on every target. Independent of the detach handling: reattaching the canvas doesn't
  undo a game's own suspend (#81).

### Changed

- **Breaking:** `GameEvent` is now `#[non_exhaustive]` and has the new `CanvasAttached`
  variant, so exhaustive matches on it need a wildcard arm.
- On the web, `Audio` runs on the toolkit's own kira backend (`DetachHandle`), the same cpal
  setup as kira's but with a stream the toolkit can suspend. All sounds now play through a sub
  track (the bus `Audio::suspend` pauses) instead of directly on the main track.

### Known issues

- Web: when the audio output can't be opened (e.g. a headless browser with no output device,
  which reports a destination with 0 channels), the game continues muted as before, but cpal
  leaves the `AudioContext` it created for the failed stream running. Fixed upstream in
  [RustAudio/cpal#1420](https://github.com/RustAudio/cpal/pull/1420); it reaches the toolkit
  once kira moves to a cpal release that includes it.

## [0.9.0] - 2026-11-02

### Added

- `synth::Preset`, synthie's typed preset bank (re-exported with `UnknownPreset`), with six new
  patches: Drive Guitar, Rock Lead, Music Box, Tri Bass, Brass and Echo Lead. The guide,
  README and examples now use `Preset::PwmLead.params()` instead of
  `preset("PWM Lead").unwrap()` (#79).
- Chord cells in the song notation (`E2+B2+E3`, `E2^07c!`), from synthie 0.8.

### Changed

- **Breaking:** the `synthie` re-export is now 0.8 (was 0.7). Among other changes,
  `synthie::pattern::Action` has a new `Chord` variant, so exhaustive matches on it need an arm.
- `synth::preset(name)` parses the name through `Preset::from_str` instead of building the
  whole bank per call. It is meant for names from data (config files, a UI) and still returns
  `None` for unknown names.

## [0.8.0] - 2026-11-02

### Added

- Live chiptune music with the `synth` feature: `Audio::play_synth(song, PlayOptions)` plays a
  synthie `Song` (lanes of tracker notation at a tempo) through kira, sequenced
  sample-accurately on the audio thread, natively and on the web. `play_synth_sound` takes a
  hand-built `SynthSoundData` (custom sequencer, channel count). `PlayOptions` decide looping,
  volume and deferred start like every other play call; a song played once ends by itself after
  its tails (#74).
- `SynthHandle`: volume and fades, pause / resume / stop, and live events (`send`, `drum`,
  `note_on` / `note_off`). A deferred synth queues all of it until audio starts. Dropping the
  last clone stops the synth (#74).
- `Synth::render_phrase` renders timed events (overlapping notes, drum hits) sample-accurately
  into one PCM buffer, and `Synth::render_song` renders one pass of a `Song`, for jingles (#75).
- A public `synth` module (in the prelude) re-exporting what writing a song needs (`Song`,
  `Tempo`, `ChannelNo`, `DrumHit`, `AudioEvent`, ...) plus `preset(name)` for the built-in
  patches.
- `examples/07_audio` plays a synth song (C for a live crash) and a `render_phrase` jingle (5);
  `examples/13_web` plays deferred synth music in the browser (M pauses).
- The guide and README document the notation and both paths; the README links Cheesed! as a
  game made with the toolkit.

### Changed

- **Breaking:** synthie, re-exported as `game_toolkit::prelude::synthie` with the `synth`
  feature, is now 0.7 (was 0.6). Code naming synthie types through the re-export may need
  updating.
- The `synth` feature now enables synthie's `kira` and `arp` features.

## [0.7.0] - 2026-11-01

### Added

- "Press any key" queries on `Input`: `any_pressed` (any non-modifier key, mouse button or
  gamepad button this frame), `any_key_pressed`, `any_mouse_pressed`, and `keys_pressed()`,
  an iterator over every key that went down this frame; plus `Gamepad::any_button_pressed`.
  Modifier keys alone don't count as "any key", so holding Shift or Alt-Tabbing away doesn't
  skip a screen (#67).
- Touch input on `Input`: `touches()` (fingers currently down) and `touch(id)`, plus
  `touches_started()` / `touches_ended()` for this frame's edges. Each `Touch` carries its
  `id`, `pos`, `start_pos` (tap vs. swipe) and per-frame `delta`, in physical pixels like
  `mouse_pos`. Cancelled touches vanish without counting as ended. `any_pressed` now includes
  a finger going down (`any_touch_pressed`) (#69).
- `examples/15_touch`: every finger as a ring, taps vs. swipes, and counters, for checking
  touch on a phone or tablet.
- `task web:lan` (toolkit and both templates) serves the web build on all interfaces, so a
  phone on the same network can open it; trunk prints the LAN URLs. Over plain http browsers
  offer only WebGL2, not WebGPU.
- Opt-in touch-as-mouse: `AppConfig::touch_emulates_mouse` / `Input::set_touch_emulates_mouse`
  let the first finger move `mouse_pos` and press, hold and release `MouseButton::Left`, so a
  mouse-only game works on a phone. Off by default. No effect on Windows, where the OS already
  turns touches into mouse events. `15_touch` has a button to toggle it (#70).

### Changed

- The web example and both templates set `touch-action: none` on the canvas, so the browser
  hands touches to the game instead of scrolling or zooming the page (#69).

## [0.6.1] - 2026-10-31

### Added

- `Audio::play_stream` / `play_stream_with` play audio generated while it plays (a running
  synth, an emulated sound chip): an `AudioStream` (any `FnMut(&mut [f32]) + Send`) is asked
  for mono samples on the audio thread and resampled to the output rate, without a decoder
  thread, so it works on the web. `StreamHandle` controls volume, pause and stop, and ramps
  each change over one audio block so it does not click (#65, #66).
- `Graphics::update_texture_rgba` overwrites an existing texture's pixels in place, for content
  that changes every frame such as a software-rendered framebuffer (#64).
- `examples/14_framebuffer` draws a CPU-rendered plasma through `update_texture_rgba`, and
  `examples/07_audio` plays a generated tone through `play_stream` (key 4) (#66).

## [0.6.0] - 2026-10-28

### Changed

- **Breaking:** synthie 0.6 behind the `synth` feature. `Synth`'s API is unchanged, but the
  re-exported `game_toolkit::synthie` is now 0.6, so games that name synthie types and depend on
  `synthie = "0.4"` themselves need `synthie = "0.6"`.
- `Synth` renders with synthie's voice normalization off, so a note is no longer divided by the
  polyphony (4) before the peak normalization. With `target_peak` at `0.0` the raw output is
  about four times louder than before.

### Fixed

- `Synth` no longer lets a previous render's reverb, delay or chorus tail bleed into the next
  one (synthie 0.6 clears the FX on panic).

## [0.5.0] - 2026-10-25

### Added

- `SoundHandle`, a toolkit-owned handle to a playing sound: `set_volume` (linear) /
  `set_volume_db`, `fade_volume` / `fade_volume_db`, `pause`, `resume`, `stop`, `is_playing`,
  `is_paused`, `is_finished`, and `with_kira` for the underlying kira handle (#38).
- `Audio::play_with` / `play_samples_with` and `PlayOptions` (`looped`, `volume`, `deferred`),
  so looping music at a set volume is one call (#38).
- `PlayOptions::deferred` queues a sound while audio hasn't started (web, before the first user
  gesture) and starts it once it has; its handle is pending until then (#39).
- `kira`, `SoundHandle`, `PlayOptions` and `AudioError` are re-exported from the prelude, so
  games don't need their own `kira` dependency (#51).
- `examples/07_audio` plays a looping track (M pauses, Up/Down change its volume).
- `AppConfig::max_frame_time` (default 250 ms) caps the time one frame advances the game;
  `Duration::ZERO` disables the cap (#45).
- `Time::alpha`: with a fixed timestep, how far the frame is into the next step, for
  interpolating motion in `render` (#45).
- `ChannelQueue` implements sillyecs' `CommandSender` / `CommandReceiver` for any command type,
  so `ChannelQueue<WorldCommand<U>>` is a world command queue without any impls in the game
  (#43).
- The jam agent guide is published as the umbrella crate's `game_toolkit::guide` module on
  docs.rs, generated from the same source as the templates' `CLAUDE.md` (agent-only sections
  are left out). The README links it and gains a Drawing section with the `Painter` calls and
  draw-order rules (#49).
- The jam templates optimize dependencies in dev builds (`[profile.dev.package."*"]
  opt-level = 3`); the README and guide recommend it for other projects (#48).
- Per-texture wrap modes: `Graphics::set_texture_wrap(id, TextureWrap::Repeat)` (or
  `MirrorRepeat`) makes UVs outside `0..1` tile, so a scrolling road or a repeating floor is one
  `quad_textured` instead of a quad per tile. `TextureWrap::Clamp` stays the default, so sprites
  and atlas regions are unaffected; the mode survives hot-reloads. `Graphics::texture_wrap`
  reads it back. `examples/03_primitives` scrolls a tiled road (#37).
- Native debug builds check asset loads against the web preload list (`manifest.txt` under
  the asset root, or `AppConfig::web_preload`) and log a warning, once per file, for files
  the web build wouldn't preload. `Assets::check_web_listed` runs the check for files read by
  path; `Assets::set_web_preload` replaces the list; `parse_manifest` is public (#46).
- `Color` (`rgb` / `rgba` / `rgb8` / `rgba8` / `hex` / `hex_rgba`, named constants,
  `with_alpha`, `lerp`) and `Layer(i16)` (`DEFAULT`, `BOTTOM`, `TOP`). Painter calls take
  `impl Into<Color>` and `impl Into<Layer>`, so existing `[f32; 4]` and integer arguments keep
  compiling (#42).
- Draw builders that queue on drop: `Painter::draw_sprite` (`region`, `uv`, `color`,
  `rotation`, `flip_x` / `flip_y` / `flip_x_if`, `layer`, `blend`), `Painter::draw_rect`
  (`color`, `outline`, `layer`, `blend`) and `Painter::draw_text` (`size`, `color`, `align`,
  `layer`) (#42).
- `SpriteInstance::with_pixel_region(src_pos, src_size)`: an atlas region in pixels, resolved
  against the texture's size when `sprite_ex` draws it, so a layered or mirrored atlas sprite
  needs no `texture_size` lookup (#41).
- Layered text: `Painter::text_ex(pos, s, size_px, color, layer)` sorts with sprites and
  shapes, drawing last within its layer. `Painter::text` still draws above every layer (#40).
- `Graphics::measure_text` / `Painter::measure_text` return a string's `[width, height]` with
  the same layout as drawing, and `Align` (`Left` / `Center` / `Right`) aligns builder text
  around its position (#47).
- `examples/04_text` right-aligns, sizes a box to its label and fades a pause overlay over
  layered text; `examples/02_sprite` draws a mirrored pixel region with the builder.

### Changed

- **Breaking:** `Audio::play` and `Audio::play_samples` return `Result<SoundHandle, AudioError>`
  instead of `anyhow::Result<StaticSoundHandle>`. `AudioError::NotStarted` tells "audio not
  started yet" apart from real failures (`UnknownSound`, `Backend`) (#39). `play` and
  `play_samples` are documented, including the web caveat (#51).
- **Breaking:** sillyecs 0.2, and `game-toolkit-ecs` depends on it. Games need `sillyecs = "0.2"`
  and `sillyecs-build = "0.2"`, and drop their own command-queue impls for `ChannelQueue`, which
  now conflict with sillyecs' blanket impls. The `game-toolkit-ecs` docs ask for sillyecs' `wasm`
  feature on the web (#44), and explain how sillyecs' fixed phases relate to `fixed_timestep`,
  and resetting the world's clock after a gap (#50). `examples/11_ecs` does that reset, includes
  the generated code with `sillyecs::include_ecs!`, and needs no lint allows for it.
- **Colors are sRGB everywhere.** Sprite tints, rects, lines, filled shapes, circles, mesh
  tints and the clear color used to reach the sRGB surface as linear values, so they showed
  lighter than written (and lighter than text in the same color). They are now decoded from
  sRGB in the shaders, so `[0.5, 0.5, 0.5, 1.0]` or `Color::hex(0x808080)` shows as `#808080`
  everywhere. Existing games get darker, more saturated mid-tones; adjust colors tuned by eye
  to the old look (#58).
- Frames always render through an sRGB view: on surfaces without an sRGB format (WebGPU
  canvases) the sRGB variant is used as a view format, so textures, text and colors look the
  same as natively. `Graphics::surface_format` returns that render format.
- `AppConfig::fixed_timestep` documents that `update` may run zero or several times per frame
  and that `render` runs once (#50).
- `task sync:templates` / `task check:templates` and CI's sync check run
  `tools/sync-guide.sh`, which also writes `crates/prelude/src/guide.md`.
- `SpriteInstance::with_color` and `Painter::mesh` / `clear` take `impl Into<Color>`.
- The text atlas is trimmed after each frame, so glyphs no longer drawn free their space.
- The README, crate READMEs, crate metadata and the jam guide describe the toolkit as being for
  2D and 3D game jams instead of "2D-first", and the README's 3D section states what the mesh
  path covers (#62).

### Fixed

- vello content was encoded to sRGB twice when composited, so vector colors showed lighter
  than given; the composite now decodes it first.
- The fixed-timestep accumulator was unbounded: after a long frame the game fast-forwarded
  through every missed step, and could fall into a spiral of death. It is capped at
  `max_frame_time` and reset when the window regains focus. Variable-`dt` games get `dt`
  capped the same way (#45).
- With a fixed timestep, frames that ran no `update` cleared input edges anyway, so key and
  button presses were lost when the display rate was above the step rate. Edges now reach
  the first `update` after they happen, and only once.

## [0.4.0] - 2026-10-25

### Added

- Filled shapes in the layered 2D pass: `Painter::quad` (convex quad), `Painter::polygon`
  (convex, fan-triangulated) and `Painter::triangles` (indexed triangle list). They interleave
  with sprites and circles by layer; within a layer they draw above sprites and rects and below
  circles, grouped by blend mode and then texture like sprites, with call order kept within a
  group (so plain alpha-blended shapes on one layer keep their order). Malformed triangle
  lists draw nothing: a debug-build panic, one logged warning in release builds (#28).
- Per-vertex colours for filled shapes, interpolated across each triangle:
  `Painter::quad_colored`, `polygon_colored` and `triangles_colored` (#33).
- Blend modes for filled shapes: `Painter::quad_ex`, `polygon_ex` and `triangles_ex` take a
  `BlendMode`, like `sprite_ex` (#32).
- Textured filled shapes: `Painter::quad_textured` maps a texture onto a convex quad
  perspective-correctly (as a flat rectangle seen in perspective, e.g. a road segment), and
  `Painter::triangles_textured` maps per-vertex UVs affinely. UVs outside `0..1` clamp to the
  edge texels; textures don't tile yet (#37) (#34).
- `Painter::rect_ex`, `Painter::rect_outline_ex` and `Painter::line_ex`, which take a layer and
  `BlendMode` like `sprite_ex`, so untextured shapes can draw above a sprite scene (#27).
- `Graphics::texture_size` / `Painter::texture_size`, the pixel size of a loaded texture
  (follows hot-reloads) (#26).
- `SpriteInstance::with_region(min, size, tex_size)` for drawing a pixel rectangle of an atlas,
  `SpriteInstance::flip_x` / `flip_y` for mirroring any UV range, and
  `Painter::sprite_region(tex, src_pos, src_size, pos, size)` as the layer-0 shorthand (#26).
- `examples/03_primitives` demonstrates layered, gradient, additive and textured filled shapes,
  including the same road segment textured perspective-correctly and affinely side by side.

### Changed

- The `Painter` docs and the jam agent guide describe the 2D draw order: layers first; within
  a layer sprites and rects, then filled shapes, then circles, each grouped by blend mode and
  texture with call order kept only within a group; text last. Untextured shapes use the white
  texture, which sorts under every loaded texture on the same layer, so a `rect` drawn after a
  sprite on the same layer still lands under it (#27).

## [0.3.1] - 2026-10-25

### Fixed

- Generated jam projects (`templates/jam`, `templates/jam-3d`) have a `Cargo.toml` again; the
  manifest was left behind as `Cargo.toml.template`, so `cargo run` failed until it was renamed
  by hand.
- Generated jam projects pass their own `cargo fmt --check` for any project name length.
- Tagged releases create a GitHub release with that version's changelog section after
  publishing to crates.io.

### Changed

- `game-toolkit-ecs` docs and `examples/11_ecs` target sillyecs 0.0.7. The toolkit's API is
  unchanged, but games that move to sillyecs 0.0.7 must adapt: the code generator now lives
  in `sillyecs-build` (`[build-dependencies]`, `use sillyecs_build::EcsCode;` in `build.rs`),
  and `sillyecs` becomes a regular dependency because the generated code refers to its runtime
  types (`sillyecs::EntityId`, ...). Generated `WorldCommand` is generic over a user-command
  type, so the command queue must implement `WorldUserCommand` and the world
  `WorldUserCommandHandler` (`std::convert::Infallible` works when a game has no custom
  commands), and per-entity lookups are now `get_<archetype>_entity` from the generated
  `EntityAccess` trait. `examples/11_ecs` shows the updated pattern.

## [0.3.0] - 2026-10-15

### Added

- Browser support: the toolkit builds and runs on `wasm32-unknown-unknown` from the same game
  code. wgpu uses WebGPU where the browser has it and falls back to WebGL2 (also when a browser
  exposes WebGPU but offers no adapter); audio goes through WebAudio and gamepads through the
  Gamepad API. Bundling is done with [trunk](https://trunkrs.dev).
- On the web, the files listed in `assets/manifest.txt` (or the new `AppConfig::web_preload`)
  are fetched before `Game::init`, so asset loading stays synchronous. `AppConfig::canvas_id`
  renders into an existing `<canvas>`; by default one is appended to `<body>`. Logs and panics go
  to the browser console, and audio starts on the first key press, click or touch.
- `ctx.load_texture(path)` and `ctx.load_sound(path)`, which load from the asset root on every
  platform (natively, `load_texture` still registers the file for hot-reload), and the prelude's
  `LoadAseprite` trait for `ctx.load_aseprite` / `ctx.load_aseprite_json` (`aseprite` feature).
- `asset_root!()`: the calling crate's `assets/` directory natively, `assets` next to the page on
  the web.
- Bytes-based loaders: `Graphics::load_texture_bytes`, `Graphics::load_font_bytes`,
  `Audio::load_sound_bytes`, `SpriteSheet::from_aseprite_bytes` and
  `SpriteSheet::from_aseprite_json_bytes`, plus `Assets::insert` / `Assets::is_loaded` for
  in-memory assets (consulted before the filesystem).
- `Audio::start` / `Audio::is_started`: on the web the audio backend opens lazily on the first
  user gesture; natively it opens immediately as before.
- `examples/13_web`, which runs natively and in the browser, and trunk setup (`index.html`,
  `Trunk.toml`, `assets/manifest.txt`) plus `web`, `web:build`, `assets:manifest` and
  `check:wasm` tasks in both jam templates.
- A CI job that lints the workspace for wasm32 and builds the web example.

### Changed

- **Breaking:** moved the render stack to wgpu 30 - glyphon 0.12, egui / egui-wgpu / egui-winit
  0.37 and vello 0.11 move with it. Consumer code that names `wgpu`, `egui` or `vello` types
  directly must follow those crates' upgrade notes (e.g. `Context::run` → `Context::run_pass`).
- **Breaking:** `Graphics::load_texture`, `Audio::load_sound`, `SpriteSheet::load_aseprite` and
  `SpriteSheet::from_aseprite_json` take file paths and are now native-only (they no longer exist
  on wasm32). Prefer the new `ctx.load_*` helpers, which work everywhere.
- The vello vector pass is skipped, with a logged error, on adapters without compute shaders
  (WebGL2) instead of failing device setup.
- Startup resizes the surface to the window's current size before `Game::init`.
- egui is built with `default_fonts`, which egui 0.37 no longer enables by default; without it the
  debug overlay rendered no text.
- Minimum supported Rust version is now declared: `rust-version = "1.95"` (set by egui 0.37), with
  Cargo's MSRV-aware resolver 3 and a CI job that checks the workspace on exactly that toolchain.
- pollster 1.0; lockfile refreshed to the latest compatible versions.

### Fixed

- The 2D jam template no longer fails its own `task check` on clippy's `needless_range_loop`.

## [0.2.0] - 2026-06-08

### Added

- Deterministic pseudo-random generator in `game-toolkit-core` (`Rng`, an xorshift64* generator),
  exposed as `ctx.rng` and seeded by the new `AppConfig::random_seed` field; re-exported from the
  prelude. For a given seed the sequence is reproducible across runs and platforms. Not
  cryptographically secure - intended for gameplay randomness only.
- A bundled `CLAUDE.md` agent cheatsheet in the generated jam templates (2D and 3D), documenting
  the toolkit API surface so freshly generated projects carry it. It is kept byte-identical to the
  canonical `templates/jam-agent-guide.md` by a `task sync:templates` step and a CI drift guard. A
  contributor-focused root `CLAUDE.md` was added alongside it.

### Fixed

- Stop Cargo from parsing the jam template manifests when `game-toolkit` is consumed as a git
  dependency.

## [0.1.0] - 2026-05-30

Initial public release. A 2D-first Rust game-jam toolkit split into focused crates behind
the `game-toolkit` umbrella; add one dependency and `use game_toolkit::prelude::*;` to start.

### Added

- Core runtime (`game-toolkit-core`): the `Game` trait (`init` / `update` / `render`), the
  winit 0.30 run loop, `Context`, and frame timing with an optional fixed timestep.
- Rendering (`game-toolkit-gfx`): wgpu sprite / primitive / text batchers, an atlas tilemap, a
  layered `Painter`, optional depth buffer + MSAA, an instanced 3D mesh pipeline, and an
  optional vello vector backend (`vector` feature).
- Input (`game-toolkit-input`): keyboard, mouse and gamepad (gilrs) with held / just-pressed /
  just-released semantics, hot-plug and rumble.
- Audio (`game-toolkit-audio`): kira sound loading and playback, with optional synthie
  chiptune synthesis (`synth` feature).
- Assets (`game-toolkit-assets`): asset-root path resolution and optional file hot-reload via
  `notify`.
- Aseprite (`game-toolkit-aseprite`): load native `.aseprite` binaries (via `ah-asefile`) and
  exported PNG + JSON sheets into a GPU-ready `SpriteSheet`, with `AnimationPlayer` for
  tag-driven playback (forward / reverse / ping-pong). Behind the prelude's `aseprite` feature.
- ECS (`game-toolkit-ecs`): glue for the sillyecs compile-time archetype ECS (`Vec2`,
  `ChannelQueue`), behind the `ecs` feature.
- UI (`game-toolkit-ui`): egui debug-overlay integration (egui-wgpu + egui-winit), behind the
  `ui` feature.
- `atlas-packer` CLI for packing a directory of PNGs into a texture atlas plus an
  Aseprite-compatible JSON sidecar.
- `cargo-generate` jam templates (2D and 3D).
- 14 runnable examples under `examples/`, plus a Taskfile to build, lint, test and run them.
- Top-level and per-crate `README.md`s, crates.io metadata, and `#![forbid(unsafe_code)]`
  across every crate.

[Unreleased]: https://github.com/sunsided/game-toolkit/compare/v0.21.7...HEAD
[0.21.7]: https://github.com/sunsided/game-toolkit/compare/v0.21.6...v0.21.7
[0.21.6]: https://github.com/sunsided/game-toolkit/compare/v0.21.5...v0.21.6
[0.21.5]: https://github.com/sunsided/game-toolkit/compare/v0.21.4...v0.21.5
[0.21.4]: https://github.com/sunsided/game-toolkit/compare/v0.21.3...v0.21.4
[0.21.3]: https://github.com/sunsided/game-toolkit/compare/v0.21.2...v0.21.3
[0.21.2]: https://github.com/sunsided/game-toolkit/compare/v0.21.1...v0.21.2
[0.21.1]: https://github.com/sunsided/game-toolkit/compare/v0.21.0...v0.21.1
[0.21.0]: https://github.com/sunsided/game-toolkit/compare/v0.20.1...v0.21.0
[0.20.1]: https://github.com/sunsided/game-toolkit/compare/v0.20.0...v0.20.1
[0.20.0]: https://github.com/sunsided/game-toolkit/compare/v0.19.1...v0.20.0
[0.19.1]: https://github.com/sunsided/game-toolkit/compare/v0.19.0...v0.19.1
[0.19.0]: https://github.com/sunsided/game-toolkit/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/sunsided/game-toolkit/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/sunsided/game-toolkit/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/sunsided/game-toolkit/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/sunsided/game-toolkit/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/sunsided/game-toolkit/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/sunsided/game-toolkit/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/sunsided/game-toolkit/compare/v0.11.5...v0.12.0
[0.11.5]: https://github.com/sunsided/game-toolkit/compare/v0.11.4...v0.11.5
[0.11.4]: https://github.com/sunsided/game-toolkit/compare/v0.11.3...v0.11.4
[0.11.3]: https://github.com/sunsided/game-toolkit/compare/v0.11.2...v0.11.3
[0.11.2]: https://github.com/sunsided/game-toolkit/compare/v0.11.1...v0.11.2
[0.11.1]: https://github.com/sunsided/game-toolkit/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/sunsided/game-toolkit/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/sunsided/game-toolkit/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/sunsided/game-toolkit/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/sunsided/game-toolkit/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/sunsided/game-toolkit/compare/v0.6.1...v0.7.0
[0.6.1]: https://github.com/sunsided/game-toolkit/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/sunsided/game-toolkit/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/sunsided/game-toolkit/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/sunsided/game-toolkit/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/sunsided/game-toolkit/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/sunsided/game-toolkit/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/sunsided/game-toolkit/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/sunsided/game-toolkit/releases/tag/v0.1.0
