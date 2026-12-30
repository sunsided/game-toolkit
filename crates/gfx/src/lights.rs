//! Scene lighting and fog for the 3D path: [`Lights`] on [`crate::Graphics::lights`], uploaded
//! each frame to a uniform the built-in mesh shader and your own shaders ([`SCENE_WGSL`]) read.

use bytemuck::{Pod, Zeroable};

use crate::camera3d::{Camera, Camera3D};
use crate::casters::ShadowArea;
use crate::clusters::ClusterView;
use crate::color::Color;
use crate::ibl::Environment;
use crate::transform::{Mat4, identity, mul, scale};

/// How many [`PointLight`]s every pixel looks at. Further ones are sorted into clusters of the
/// view, and cast no shadows; see [`Lights::points`].
pub const MAX_POINT_LIGHTS: usize = 8;

/// How many point lights cast shadows: the first ones with [`PointLight::shadow`] set.
pub const MAX_POINT_SHADOWS: usize = 4;

/// How many areas the [`DirectionalLight`] casts shadows in: [`DirectionalLight::shadow`] and
/// the first ones of [`Graphics::outer_shadows`](crate::Graphics::outer_shadows).
pub const MAX_DIRECTIONAL_SHADOWS: usize = 4;

/// WGSL for your own shaders: the `scene` uniform at `@group(1) @binding(0)` (bind
/// `Graphics::scene_bind_group` there) and `scene_light(world, normal)`, the light arriving at a
/// surface point (multiply with the albedo), and `scene_fog(world, color)`, which fades a
/// colour into the fog. `scene_lit(world, normal, shininess)` gives that light as `diffuse`
/// together with the Blinn-Phong highlights of the lights as `specular`, to add on top.
/// Everything in linear colour.
pub const SCENE_WGSL: &str = include_str!("scene.wgsl");

/// Light from one direction, like the sun.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct DirectionalLight {
    /// Direction from the scene towards the light; need not be unit length.
    pub direction: [f32; 3],
    pub color: Color,
    /// Scales `color`. Above 1 only makes sense with an HDR target.
    pub intensity: f32,
    /// Cast shadows from meshes; `None` for none.
    pub shadow: Option<DirectionalShadow>,
}

impl DirectionalLight {
    /// Light along `direction` (from the light into the scene), without a shadow.
    pub fn new(direction: [f32; 3], color: Color, intensity: f32) -> Self {
        Self {
            direction,
            color,
            intensity,
            shadow: None,
        }
    }
}

crate::with_setters!(DirectionalLight {
    with_direction(direction): [f32; 3],
    with_color(color): Color,
    with_intensity(intensity): f32,
    with_shadow(shadow): Some(DirectionalShadow),
});

/// The region a [`DirectionalLight`] casts shadows in: a ball around a point, usually the
/// part of the level around the player. The shadow map's resolution is spread over it, so a
/// smaller ball gives sharper shadows; larger ones around it go into
/// [`Graphics::outer_shadows`](crate::Graphics::outer_shadows). The map moves in steps of its
/// texels, so shadows do not crawl while `center` moves and `radius` stays.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct DirectionalShadow {
    /// Centre of the shadowed region.
    pub center: [f32; 3],
    /// Radius of the shadowed region, in world units. Casters and receivers outside it get
    /// no shadow.
    pub radius: f32,
    /// The share of the map's texels along each edge that the region gets, from 1/16 to 1: half
    /// draws a quarter of the texels, with shadows half as sharp. Large outer areas need fewer,
    /// and drawing their casters, often many and wide, takes less. 1 by default.
    pub resolution: f32,
    /// Keep the map from frame to frame: while this is the same `Some` and the light's direction
    /// and the area stay the same, the map is drawn once and reused. For the large outer areas,
    /// whose casters are many and mostly stand still.
    ///
    /// A kept map holds only what stands still: instance sets
    /// ([`Graphics::create_instance_set`](crate::Graphics::create_instance_set)) and what
    /// [`Frame::cast_shadows`](crate::Frame::cast_shadows) draws. Meshes queued one by one, as
    /// with [`Painter::mesh`](crate::Painter::mesh), cast no shadow into it, as it would stay
    /// behind when they move; they still cast into the areas that are not kept. Sets drawn
    /// indirectly are kept as their records were in the frame that drew the map.
    /// Drawing it takes all the sets it touches, also those a smaller area shades by itself, as
    /// that one may move away while the map is kept.
    ///
    /// Change it, e.g. count it up, when sets are added, updated or removed. Move
    /// [`Self::center`] in large steps, as each draws the map again. So does a smaller area that
    /// leaves this one's ball, or a larger one that moves: all areas share their depth range.
    /// `None`, the default, draws the map every frame.
    pub keep: Option<u64>,
}

impl DirectionalShadow {
    /// Shadows within `radius` of `center`, at full resolution; see the fields.
    pub fn new(center: [f32; 3], radius: f32) -> Self {
        Self {
            center,
            radius,
            resolution: 1.0,
            keep: None,
        }
    }

    /// The edge length of its map in texels, of [`DIR_SHADOW_SIZE`].
    pub(crate) fn texels(&self) -> u32 {
        let share = if self.resolution.is_finite() {
            self.resolution.clamp(1.0 / 16.0, 1.0)
        } else {
            1.0
        };
        ((DIR_SHADOW_SIZE as f32 * share).round() as u32).clamp(1, DIR_SHADOW_SIZE)
    }
}

crate::with_setters!(DirectionalShadow {
    with_center(center): [f32; 3],
    with_radius(radius): f32,
    with_resolution(resolution): f32,
    with_keep(keep): Some(u64),
});

/// A light at a point, shining in all directions, e.g. a torch or a lamp.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct PointLight {
    pub position: [f32; 3],
    pub color: Color,
    /// Brightness right at the light. It halves one world unit away and keeps falling with
    /// the square of the distance.
    pub intensity: f32,
    /// Distance at which the light has faded to nothing, in world units; also how far its
    /// shadows reach.
    pub range: f32,
    /// Cast shadows from meshes (a depth cube map around the light); `None` for none. Only
    /// the first [`MAX_POINT_SHADOWS`] lights with one get it.
    pub shadow: Option<PointShadow>,
    /// Shine only into a cone, as a spot light, a torch or a headlight does; `None` shines
    /// in all directions.
    pub cone: Option<SpotCone>,
}

impl PointLight {
    /// A light at `position` that reaches `range`, without a shadow or a cone.
    pub fn new(position: [f32; 3], color: Color, intensity: f32, range: f32) -> Self {
        Self {
            position,
            color,
            intensity,
            range,
            shadow: None,
            cone: None,
        }
    }
}

crate::with_setters!(PointLight {
    with_position(position): [f32; 3],
    with_color(color): Color,
    with_intensity(intensity): f32,
    with_range(range): f32,
    with_shadow(shadow): Some(PointShadow),
    with_cone(cone): Some(SpotCone),
});

/// A white light at the origin that reaches 10 units, without shadows, in all directions:
/// for `PointLight::default().with_position(position)`.
impl Default for PointLight {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            color: Color::WHITE,
            intensity: 1.0,
            range: 10.0,
            shadow: None,
            cone: None,
        }
    }
}

/// The cone a [`PointLight`] shines into, which makes it a spot light.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SpotCone {
    /// Where the light points, from its position; of any length. One without a length points
    /// nowhere, and the light shines in all directions.
    pub direction: [f32; 3],
    /// Angle from [`Self::direction`], in radians, up to which the light has its full
    /// strength.
    pub inner: f32,
    /// Angle from [`Self::direction`], in radians, from which on there is no light; between
    /// the two it fades. A wide torch has about 0.3 and 0.5.
    pub outer: f32,
}

impl SpotCone {
    /// A cone along `direction`, full inside `inner` and dark outside `outer` (radians).
    pub fn new(direction: [f32; 3], inner: f32, outer: f32) -> Self {
        Self {
            direction,
            inner,
            outer,
        }
    }
}

crate::with_setters!(SpotCone {
    with_direction(direction): [f32; 3],
    with_inner(inner): f32,
    with_outer(outer): f32,
});

/// The cone of `light` as `scene.wgsl` reads it: the unit direction it shines in with the
/// cosine of its outer angle, and one over the span of cosines across which it fades. For a
/// light without one, values that leave no place outside.
pub(crate) fn cone(light: &PointLight) -> ([f32; 4], f32) {
    const ALL_AROUND: ([f32; 4], f32) = ([0.0, 0.0, 0.0, -1.0], 1.0);
    let Some(cone) = light.cone else {
        return ALL_AROUND;
    };
    let [x, y, z] = cone.direction;
    let len = (x * x + y * y + z * z).sqrt();
    // A direction without a length would leave every place outside the cone: a light that is
    // seen to shine everywhere is found sooner than one that is dark.
    if !(len > 0.0 && len.is_finite()) {
        return ALL_AROUND;
    }
    let outer = cone.outer.clamp(0.0, std::f32::consts::PI);
    let inner = cone.inner.clamp(0.0, outer);
    let fade = 1.0 / (inner.cos() - outer.cos()).max(1e-4);
    ([x / len, y / len, z / len, outer.cos()], fade)
}

/// Shadows of a [`PointLight`].
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct PointShadow {
    /// Nearest distance from the light that casts a shadow, in world units. Keep it as large
    /// as you can: a lamp's own housing inside it doesn't block its light, and depth
    /// precision improves.
    pub near: f32,
    /// Keep the shadow cube from frame to frame: while this is the same `Some` and the light's
    /// position, range and [`Self::near`] stay the same, the cube is drawn once and reused, and
    /// neither meshes nor [`Frame::cast_shadows`](crate::Frame::cast_shadows) draw into it
    /// again. Change it, e.g. count it up, when the casters within the light's range move,
    /// come or go. For lights that stand still among casters that do too, such as street
    /// lamps. `None`, the default, draws the cube every frame.
    pub keep: Option<u64>,
}

crate::with_setters!(PointShadow {
    with_near(near): f32,
    with_keep(keep): Some(u64),
});

impl Default for PointShadow {
    fn default() -> Self {
        Self {
            near: 0.05,
            keep: None,
        }
    }
}

/// Distance fog, optionally with a layer of ground mist that thins out with height.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Fog {
    /// Colour distant things fade to.
    pub color: Color,
    /// Extinction per world unit everywhere: a third of the view is lost after `1 / density`.
    pub density: f32,
    /// Ground mist on top of [`Self::density`]; `None` for none.
    pub height: Option<HeightFog>,
}

impl Fog {
    /// Fog of `color` and `density`, the same at every height.
    pub fn new(color: Color, density: f32) -> Self {
        Self {
            color,
            density,
            height: None,
        }
    }
}

crate::with_setters!(Fog {
    with_color(color): Color,
    with_density(density): f32,
    with_height(height): Some(HeightFog),
});

/// Mist whose density falls off exponentially with height.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct HeightFog {
    /// Height at which the mist has [`Self::density`].
    pub base: f32,
    /// Height gain over which the density drops to 1/e.
    pub falloff: f32,
    /// Extinction per world unit at [`Self::base`].
    pub density: f32,
}

impl HeightFog {
    /// Fog that thins out above `base`; see the fields.
    pub fn new(base: f32, falloff: f32, density: f32) -> Self {
        Self {
            base,
            falloff,
            density,
        }
    }
}

crate::with_setters!(HeightFog {
    with_base(base): f32,
    with_falloff(falloff): f32,
    with_density(density): f32,
});

/// The lights and fog of the 3D scene, read by the built-in mesh shader and by shaders that
/// use [`SCENE_WGSL`]. The default is one white directional light from the upper right front
/// plus ambient light, and no fog: the look the mesh path has always had.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Lights {
    /// Light arriving from everywhere. An [`Self::environment`] takes its place.
    pub ambient: Color,
    /// Scales [`Self::ambient`].
    pub ambient_intensity: f32,
    pub directional: Option<DirectionalLight>,
    /// Point lights. The first [`MAX_POINT_LIGHTS`] light everything, and
    /// [`MAX_POINT_SHADOWS`] of them can cast shadows. There may be hundreds or thousands
    /// more: each pixel only looks at those that reach its part of the view, so the cost grows
    /// with how many overlap rather than with how many there are. Give them a
    /// [`range`](PointLight::range) that is no larger than it has to be. They only light what
    /// `Graphics::camera3d` sees, e.g. not what a custom pass draws from elsewhere.
    pub points: Vec<PointLight>,
    pub fog: Option<Fog>,
    /// The sky behind the scene; `None` leaves the clear colour there.
    pub sky: Option<Sky>,
    /// Surroundings that light the scene from all around in place of [`Self::ambient`]:
    /// brighter from where they are bright, and mirrored by physically based materials.
    pub environment: Option<Environment>,
    /// A grid of light probes that catch the light bouncing off the scene, in place of
    /// [`Self::ambient`] and [`Self::environment`]'s diffuse light within it; see
    /// [`ProbeVolume`](crate::ProbeVolume). Needs HDR and a depth buffer.
    pub probes: Option<crate::ProbeVolume>,
    /// Ambient occlusion and contact shadows from the depth of what the camera sees; see
    /// [`Occlusion`](crate::Occlusion). Needs HDR and a depth buffer.
    pub occlusion: Option<crate::Occlusion>,
}

crate::with_setters!(Lights {
    with_ambient(ambient): Color,
    with_ambient_intensity(ambient_intensity): f32,
    with_directional(directional): Some(DirectionalLight),
    with_points(points): Vec<PointLight>,
    with_fog(fog): Some(Fog),
    with_sky(sky): Some(Sky),
    with_environment(environment): Some(Environment),
    with_probes(probes): Some(crate::ProbeVolume),
    with_occlusion(occlusion): Some(crate::Occlusion),
});

/// A sky behind the 3D scene, in place of the clear colour: a gradient from the horizon up
/// and down, with the sun where the directional light comes from. It is drawn wherever no
/// mesh is, also in scene views, and leaves the depth buffer as cleared. Your own shaders
/// read it with `scene_sky(direction)` from [`SCENE_WGSL`], e.g. for reflections. A
/// [`Fog`] of the horizon's colour meets it without a seam.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Sky {
    /// Colour straight up.
    pub zenith: Color,
    /// Colour at eye level.
    pub horizon: Color,
    /// Colour below the horizon.
    pub ground: Color,
    /// Radius of the sun's disc as an angle, in radians; 0 for none. The real sun has 0.005;
    /// something like 0.03 reads better in a game.
    pub sun_size: f32,
    /// How bright the disc is, as a multiple of the directional light. With HDR, values
    /// above 1 make it bloom.
    pub sun_intensity: f32,
}

crate::with_setters!(Sky {
    with_zenith(zenith): Color,
    with_horizon(horizon): Color,
    with_ground(ground): Color,
    with_sun_size(sun_size): f32,
    with_sun_intensity(sun_intensity): f32,
});

/// A clear day.
impl Default for Sky {
    fn default() -> Self {
        Self {
            zenith: Color::rgb(0.15, 0.35, 0.75),
            horizon: Color::rgb(0.62, 0.76, 0.9),
            ground: Color::rgb(0.28, 0.26, 0.24),
            sun_size: 0.03,
            sun_intensity: 6.0,
        }
    }
}

impl Default for Lights {
    fn default() -> Self {
        Self {
            ambient: Color::WHITE,
            ambient_intensity: 0.25,
            directional: Some(DirectionalLight::new([0.4, 0.8, 0.6], Color::WHITE, 0.75)),
            points: Vec::new(),
            fog: None,
            sky: None,
            environment: None,
            probes: None,
            occlusion: None,
        }
    }
}

/// One point light as `scene.wgsl` reads it.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug, Default)]
struct PointGpu {
    /// xyz: position; w: range.
    pos_range: [f32; 4],
    /// rgb: linear colour times intensity.
    color: [f32; 4],
    /// x: shadow cube (0 to 3) or -1 for none; y: near; z: far (the range); w: one over the
    /// span of cosines across which the cone fades.
    shadow: [f32; 4],
    /// xyz: unit direction of the cone; w: cosine of its outer angle. See [`cone`].
    cone: [f32; 4],
}

/// The `Scene` uniform of `scene.wgsl`, field for field.
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable, Debug)]
pub(crate) struct SceneUniform {
    /// xyz: camera eye; w: seconds since start.
    eye_time: [f32; 4],
    /// rgb: ambient light.
    ambient: [f32; 4],
    /// xyz: unit direction towards the light.
    dir_direction: [f32; 4],
    /// rgb: directional light (black when off).
    dir_color: [f32; 4],
    /// rgb: fog colour; a: extinction per unit.
    fog: [f32; 4],
    /// Height fog: base, falloff, density at the base.
    height_fog: [f32; 4],
    /// x: number of point lights.
    counts: [u32; 4],
    /// World to the first directional shadow map's clip space.
    dir_shadow: Mat4,
    /// x: number of directional shadow areas; y: normal offset of the first in world units;
    /// z: [`DIR_SHADOW_BLEND`].
    dir_shadow_params: [f32; 4],
    points: [PointGpu; MAX_POINT_LIGHTS],
    /// World to the clip space of the outer areas' maps.
    outer_shadows: [Mat4; MAX_DIRECTIONAL_SHADOWS - 1],
    /// Normal offsets of the outer areas in world units.
    outer_shadow_offsets: [f32; 4],
    /// Where to find the point lights beyond `points`.
    clusters: ClusterView,
    /// Clip space to the world, for the ray of each pixel of the sky.
    sky_inverse: Mat4,
    /// rgb: the sky straight up; a: 1 with a sky, else 0.
    sky_zenith: [f32; 4],
    /// rgb: the sky at eye level; a: cosine of the sun's radius, or 2 without a sun.
    sky_horizon: [f32; 4],
    /// rgb: the sky below the horizon; a: brightness of the sun's disc.
    sky_ground: [f32; 4],
    /// x: brightness of the environment, 0 without one; y: the specular cube's level for
    /// roughness 1.
    environment: [f32; 4],
    /// The light probes: xyz the volume's lowest corner, w how bright their light counts.
    probes_min: [f32; 4],
    /// xyz: the size of a probe's cell; w: 1 while the probes are in use, else 0.
    probes_cell: [f32; 4],
    /// xyz: probes along each axis.
    probes_counts: [u32; 4],
    /// World to clip space as the occlusion's depth was drawn.
    occlusion_view: Mat4,
    /// xyz: the eye it was drawn from.
    occlusion_eye: [f32; 4],
    /// xyz: the camera's unit forward; w: 1 while the occlusion is in use, else 0.
    occlusion_forward: [f32; 4],
    /// For each directional area, the share of its layer that its map takes, from the corner at
    /// the origin of the texture's coordinates (`DirectionalShadow::resolution`).
    dir_shadow_scales: [f32; 4],
}

/// Edge length of each directional shadow map, in texels.
pub(crate) const DIR_SHADOW_SIZE: u32 = 2048;
/// Share of an area's radius, at its edge, over which the next area takes over.
pub(crate) const DIR_SHADOW_BLEND: f32 = 0.125;
/// Edge length of each face of a point light's shadow cube, in texels.
pub(crate) const CUBE_SHADOW_SIZE: u32 = 512;

/// View direction and up vector of each cube face, in the order of the cube's layers.
const CUBE_FACES: [([f32; 3], [f32; 3]); 6] = [
    ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
    ([-1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
    ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
    ([0.0, -1.0, 0.0], [0.0, 0.0, -1.0]),
    ([0.0, 0.0, 1.0], [0.0, -1.0, 0.0]),
    ([0.0, 0.0, -1.0], [0.0, -1.0, 0.0]),
];

/// The views the shadow maps are rendered from this frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ShadowViews {
    /// The directional light's areas, in the order the shader tries them.
    pub directional: Vec<ShadowArea>,
    /// Each shadowed point light's six cube-face view-projections.
    pub cubes: Vec<[Mat4; 6]>,
    /// For each of `cubes` that may be kept from an earlier frame, what it is drawn for.
    pub keys: Vec<Option<CubeKey>>,
    /// The cube map each of `cubes` goes into, from
    /// [`ShadowMaps::prepare`](crate::shadow::ShadowMaps::prepare); in order while empty.
    pub slots: Vec<usize>,
}

/// What a kept shadow cube was drawn for: the light's position, the near and far plane, and
/// [`PointShadow::keep`].
pub(crate) type CubeKey = ([f32; 3], f32, f32, u64);

/// The directional shadow map's view-projection: looking along `-direction` (unit length) at
/// the ball, from `toward` before its centre to `away` behind it.
fn directional_view(
    direction: [f32; 3],
    shadow: DirectionalShadow,
    [toward, away]: [f32; 2],
) -> Mat4 {
    let texels = shadow.texels();
    let [cx, cy, cz] = shadow.center;
    let [dx, dy, dz] = direction;
    // Any up vector that isn't parallel to the view.
    let up = if dy.abs() > 0.99 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let camera = Camera3D::new(1.0)
        .with_eye([cx + dx * toward, cy + dy * toward, cz + dz * toward])
        .with_target(shadow.center)
        .with_up(up)
        .with_ortho_height(2.0 * shadow.radius)
        .with_aspect(1.0)
        .with_near(0.0)
        .with_far(toward + away);
    let mut view = camera.view_proj();
    // The world's origin falls onto the corner of a texel, and with it everything that stands
    // still keeps its place among the texels wherever the ball goes.
    let texel = 2.0 / texels as f32;
    for shift in &mut view[3][..2] {
        *shift = (*shift / texel).round() * texel;
    }
    view
}

/// The maps of `shadows` for light from `direction` (unit length). All of them are as deep as
/// all balls together: what casts a shadow into a small ball may stand outside it.
fn directional_areas(direction: [f32; 3], shadows: &[DirectionalShadow]) -> Vec<ShadowArea> {
    let along = |p: [f32; 3]| p[0] * direction[0] + p[1] * direction[1] + p[2] * direction[2];
    let area = |shadow: &DirectionalShadow| {
        let furthest = |sign: f32| {
            shadows
                .iter()
                .map(|s| (along(s.center) - along(shadow.center)) * sign + s.radius)
                .fold(shadow.radius, f32::max)
        };
        let range = [furthest(1.0), furthest(-1.0)];
        ShadowArea {
            view_proj: directional_view(direction, *shadow, range),
            radius: shadow.radius,
            texels: shadow.texels(),
            keep: shadow.keep,
        }
    };
    shadows.iter().map(area).collect()
}

/// The view-projection of cube face `face` around a light at `pos`. Cube maps are
/// left-handed; mirroring the image vertically makes the faces fit.
fn cube_face_view(pos: [f32; 3], face: usize, near: f32, far: f32) -> Mat4 {
    let (dir, up) = CUBE_FACES[face];
    let camera = Camera3D::new(1.0)
        .with_eye(pos)
        .with_target([pos[0] + dir[0], pos[1] + dir[1], pos[2] + dir[2]])
        .with_up(up)
        .with_fov_y(std::f32::consts::FRAC_PI_2)
        .with_aspect(1.0)
        .with_near(near)
        .with_far(far);
    mul(&scale([1.0, -1.0, 1.0]), &camera.view_proj())
}

/// Near and far plane of a shadowed point light.
fn cube_planes(light: &PointLight, shadow: PointShadow) -> (f32, f32) {
    let far = light.range.max(1e-3);
    (shadow.near.clamp(1e-4, far * 0.5), far)
}

impl ShadowViews {
    /// The views for `lights`, with the `outer` areas around that of the directional light.
    pub(crate) fn new(lights: &Lights, outer: &[DirectionalShadow]) -> Self {
        let directional = lights.directional.and_then(|d| {
            let [x, y, z] = d.direction;
            let len = (x * x + y * y + z * z).sqrt().max(1e-6);
            let shadows: Vec<_> = std::iter::once(d.shadow?)
                .chain(outer.iter().copied())
                .take(MAX_DIRECTIONAL_SHADOWS)
                .map(|s| s.with_radius(s.radius.max(1e-3)))
                .collect();
            Some(directional_areas([x / len, y / len, z / len], &shadows))
        });
        let (cubes, keys) = shadowed_points(lights)
            .map(|(p, s)| {
                let (near, far) = cube_planes(p, s);
                let faces = std::array::from_fn(|face| cube_face_view(p.position, face, near, far));
                (faces, s.keep.map(|keep| (p.position, near, far, keep)))
            })
            .unzip();
        Self {
            directional: directional.unwrap_or_default(),
            cubes,
            keys,
            slots: Vec::new(),
        }
    }
}

/// The point lights that get a shadow cube, with their shadow settings.
fn shadowed_points(lights: &Lights) -> impl Iterator<Item = (&PointLight, PointShadow)> {
    lights
        .points
        .iter()
        .take(MAX_POINT_LIGHTS)
        .filter_map(|p| p.shadow.map(|s| (p, s)))
        .take(MAX_POINT_SHADOWS)
}

/// `color` times `intensity` in linear RGB.
pub(crate) fn linear(color: Color, intensity: f32) -> [f32; 4] {
    let l = |c: f32| crate::graphics::srgb_to_linear(c) as f32 * intensity;
    [l(color.r), l(color.g), l(color.b), 0.0]
}

impl SceneUniform {
    /// The same scene lit by an environment of `brightness` (0 for none) whose specular cube
    /// has `levels` levels.
    pub(crate) fn with_environment(mut self, brightness: f32, levels: u32) -> Self {
        self.environment = [brightness, levels.saturating_sub(1) as f32, 0.0, 0.0];
        self
    }

    /// The same scene seen from `eye` with the camera `view_proj`.
    pub(crate) fn seen_from(mut self, [x, y, z]: [f32; 3], view_proj: &Mat4) -> Self {
        self.eye_time = [x, y, z, self.eye_time[3]];
        self.sky_inverse = crate::transform::inverse(view_proj).unwrap_or_default();
        self
    }

    /// The uniform for `lights` seen from `eye`, computing the shadow views itself. Use
    /// [`Self::with_shadows`] when the caller already has them.
    pub(crate) fn new(lights: &Lights, eye: [f32; 3], time: f32) -> Self {
        let shadows = ShadowViews::new(lights, &[]);
        Self::with_shadows(lights, (&shadows, &ClusterView::default()), eye, time)
    }

    /// The uniform for `lights` seen from `eye`, taking the directional shadow matrices and the
    /// cube of each shadowed point light from `shadows` (built from the same `lights`) so a frame
    /// builds [`ShadowViews`] only once. The lights beyond the first [`MAX_POINT_LIGHTS`] are in
    /// `clusters`.
    pub(crate) fn with_shadows(
        lights: &Lights,
        (shadows, clusters): (&ShadowViews, &ClusterView),
        eye: [f32; 3],
        time: f32,
    ) -> Self {
        let (dir_direction, dir_color) = match lights.directional {
            Some(d) => {
                let [x, y, z] = d.direction;
                let len = (x * x + y * y + z * z).sqrt().max(1e-6);
                (
                    [x / len, y / len, z / len, 0.0],
                    linear(d.color, d.intensity),
                )
            }
            None => ([0.0, 1.0, 0.0, 0.0], [0.0; 4]),
        };
        let (fog, height_fog) = match lights.fog {
            Some(f) => {
                let mut color = linear(f.color, 1.0);
                color[3] = f.density.max(0.0);
                let height = f.height.map_or([0.0, 1.0, 0.0, 0.0], |h| {
                    [h.base, h.falloff.max(1e-4), h.density.max(0.0), 0.0]
                });
                (color, height)
            }
            None => ([0.0; 4], [0.0, 1.0, 0.0, 0.0]),
        };
        let mut points = [PointGpu::default(); MAX_POINT_LIGHTS];
        let mut cube = 0;
        for (gpu, p) in points.iter_mut().zip(&lights.points) {
            let [x, y, z] = p.position;
            gpu.pos_range = [x, y, z, p.range.max(1e-4)];
            gpu.color = linear(p.color, p.intensity);
            let fade;
            (gpu.cone, fade) = cone(p);
            gpu.shadow = [-1.0, 0.0, 0.0, fade];
            if let Some(s) = p.shadow
                && cube < MAX_POINT_SHADOWS
            {
                let (near, far) = cube_planes(p, s);
                let slot = shadows.slots.get(cube).copied().unwrap_or(cube);
                gpu.shadow = [slot as f32, near, far, fade];
                cube += 1;
            }
        }
        let areas = &shadows.directional;
        let view = |i: usize| areas.get(i).map_or_else(identity, |area| area.view_proj);
        // About one and a half shadow texels, against acne on surfaces facing the light.
        let offset = |i: usize| {
            areas
                .get(i)
                .map_or(0.0, |area| 3.0 * area.radius / area.texels as f32)
        };
        let scale = |i: usize| {
            areas
                .get(i)
                .map_or(1.0, |area| area.texels as f32 / DIR_SHADOW_SIZE as f32)
        };
        let sky = |color: Color, a: f32| {
            let [r, g, b, _] = linear(color, 1.0);
            [r, g, b, a]
        };
        let [sky_zenith, sky_horizon, sky_ground] = match lights.sky {
            Some(s) => {
                let sun = if s.sun_size > 0.0 {
                    s.sun_size.cos()
                } else {
                    2.0
                };
                [
                    sky(s.zenith, 1.0),
                    sky(s.horizon, sun),
                    sky(s.ground, s.sun_intensity.max(0.0)),
                ]
            }
            None => [[0.0; 4], [0.0, 0.0, 0.0, 2.0], [0.0; 4]],
        };
        Self {
            eye_time: [eye[0], eye[1], eye[2], time],
            ambient: linear(lights.ambient, lights.ambient_intensity),
            dir_direction,
            dir_color,
            fog,
            height_fog,
            counts: [lights.points.len().min(MAX_POINT_LIGHTS) as u32, 0, 0, 0],
            dir_shadow: view(0),
            dir_shadow_params: [areas.len() as f32, offset(0), DIR_SHADOW_BLEND, 0.0],
            points,
            outer_shadows: std::array::from_fn(|i| view(i + 1)),
            outer_shadow_offsets: std::array::from_fn(|i| offset(i + 1)),
            clusters: *clusters,
            sky_inverse: identity(),
            sky_zenith,
            sky_horizon,
            sky_ground,
            environment: [0.0; 4],
            probes_min: [0.0; 4],
            probes_cell: [0.0; 4],
            probes_counts: [0; 4],
            occlusion_view: [[0.0; 4]; 4],
            occlusion_eye: [0.0; 4],
            occlusion_forward: [0.0; 4],
            dir_shadow_scales: std::array::from_fn(scale),
        }
    }

    /// Darken the scene by the occlusion found in the depth that `camera` drew with
    /// `view_proj`.
    pub(crate) fn with_occlusion(mut self, camera: &Camera3D, view_proj: &Mat4) -> Self {
        let [x, y, z] = camera.eye;
        let forward: [f32; 3] = std::array::from_fn(|i| camera.target[i] - camera.eye[i]);
        let len = forward.iter().map(|f| f * f).sum::<f32>().sqrt().max(1e-12);
        self.occlusion_view = *view_proj;
        self.occlusion_eye = [x, y, z, 0.0];
        self.occlusion_forward = [forward[0] / len, forward[1] / len, forward[2] / len, 1.0];
        self
    }

    /// Light the scene from the probes of `volume`.
    pub(crate) fn with_probes(mut self, volume: &crate::ProbeVolume) -> Self {
        let (min, cell, counts) = volume.grid();
        self.probes_min = [min[0], min[1], min[2], volume.intensity.max(0.0)];
        self.probes_cell = [cell[0], cell[1], cell[2], 1.0];
        self.probes_counts = [counts[0], counts[1], counts[2], 0];
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The faces of a shadow cube see, between them, everything around the light up to its
    /// range, and each sees what lies along its own axis: what the shadow passes rely on to
    /// leave the casters out that a face cannot see.
    #[test]
    fn the_faces_of_a_shadow_cube_see_all_around_the_light() {
        use crate::frustum::Frustum;
        use crate::mesh::Bounds;

        let light = [3.0, -2.0, 5.0];
        let faces: Vec<_> = (0..6)
            .map(|face| Frustum::new(&cube_face_view(light, face, 0.1, 8.0)))
            .collect();
        let speck = Bounds {
            center: [0.0; 3],
            half: [0.01; 3],
        };
        let seen_by = |offset: [f32; 3]| {
            let at = crate::transform::translation([0, 1, 2].map(|i| light[i] + offset[i]));
            let sees = |face: &Frustum| face.sees(&at, &speck, 0.0);
            faces.iter().map(sees).collect::<Vec<_>>()
        };
        // The box around what the light reaches holds what any face sees.
        let reach = Frustum::within_reach(&faces);
        let reached = |offset: [f32; 3]| {
            let at = crate::transform::translation([0, 1, 2].map(|i| light[i] + offset[i]));
            reach.sees(&at, &speck, 0.0)
        };
        assert!(reached([7.9, -7.9, 7.9]) && reached([0.0, 0.05, 0.0]));
        for (face, (axis, _)) in CUBE_FACES.iter().enumerate() {
            assert!(reached(axis.map(|v| v * 7.9)) && !reached(axis.map(|v| v * 8.1)));
            let seen = seen_by(axis.map(|v| v * 4.0));
            let only: Vec<bool> = (0..6).map(|i| i == face).collect();
            assert_eq!(seen, only, "along {axis:?}");
            assert_eq!(
                seen_by(axis.map(|v| v * 9.0)),
                [false; 6],
                "out of its reach"
            );
        }
        // Directions all around, also along the edges and into the corners of the cube.
        for i in 0..1000 {
            let (turn, tilt) = (i as f32 * 0.61, (i as f32 * 0.37).sin());
            let flat = (1.0 - tilt * tilt).sqrt();
            let offset = [turn.cos() * flat, tilt, turn.sin() * flat].map(|v| v * 3.0);
            let seen = seen_by(offset);
            assert!(seen.contains(&true), "nothing sees {offset:?}");
            // The face its direction points into most is among them.
            let most = (0..3).max_by(|a, b| offset[*a].abs().total_cmp(&offset[*b].abs()));
            let most = most.expect("three axes");
            let face = most * 2 + usize::from(offset[most] < 0.0);
            assert!(seen[face], "face {face} misses {offset:?}");
        }
    }

    #[test]
    fn uniform_matches_the_wgsl_struct_size() {
        // 7 vec4s, a mat4, a vec4, 8 point lights of 4 vec4s, then a mat4 per outer area and a
        // vec4, the same for the clusters, a mat4 and 3 vec4s for the sky, and a vec4 for the
        // environment, 3 for the probes, a mat4 and 2 vec4s for the occlusion, and a vec4 for
        // the scales of the directional areas: std140-compatible without padding.
        let outer = 4 * MAX_DIRECTIONAL_SHADOWS + 2;
        assert_eq!(
            size_of::<SceneUniform>(),
            (12 + 4 * MAX_POINT_LIGHTS + outer + 18) * 16
        );
    }

    #[test]
    fn the_sky_is_packed_with_the_cosine_of_its_sun() {
        let mut lights = Lights::default();
        let u = SceneUniform::new(&lights, [0.0; 3], 0.0);
        // No sky: black, and a cosine no direction reaches.
        assert_eq!((u.sky_zenith, u.sky_horizon[3]), ([0.0; 4], 2.0));
        lights.sky = Some(
            Sky::default()
                .with_zenith(Color::WHITE)
                .with_sun_size(std::f32::consts::FRAC_PI_3)
                .with_sun_intensity(4.0),
        );
        let u = SceneUniform::new(&lights, [0.0; 3], 0.0);
        assert_eq!(u.sky_zenith, [1.0; 4]);
        assert!((u.sky_horizon[3] - 0.5).abs() < 1e-6);
        assert_eq!(u.sky_ground[3], 4.0);
        // Seen through a camera, a pixel's ray comes from that camera's inverse.
        let view_proj = crate::transform::translation([1.0, 2.0, 3.0]);
        let seen = u.seen_from([0.0; 3], &view_proj);
        assert_eq!(seen.sky_inverse[3], [-1.0, -2.0, -3.0, 1.0]);
    }

    #[test]
    fn a_cone_is_packed_as_its_direction_and_cosines() {
        let all_around = PointLight::default();
        // Nowhere is the cosine to the direction below -1: nothing is outside.
        assert_eq!(cone(&all_around), ([0.0, 0.0, 0.0, -1.0], 1.0));
        let spot = all_around.with_cone(SpotCone::new(
            [0.0, -2.0, 0.0],
            0.0,
            std::f32::consts::FRAC_PI_3,
        ));
        let (packed, fade) = cone(&spot);
        assert_eq!(packed[..3], [0.0, -1.0, 0.0]);
        // From the cosine 0.5 at the edge to 1 on the axis.
        assert!((packed[3] - 0.5).abs() < 1e-6 && (fade - 2.0).abs() < 1e-5);
        // Pointing nowhere, the light shines all around.
        let nowhere = SpotCone::new([0.0; 3], 0.2, 0.4);
        let lost = all_around.with_cone(nowhere);
        assert_eq!(cone(&lost), cone(&all_around));
    }

    #[test]
    fn default_lights_reproduce_the_old_fixed_shading() {
        let u = SceneUniform::new(&Lights::default(), [0.0; 3], 0.0);
        assert!((u.ambient[0] - 0.25).abs() < 1e-6);
        assert!((u.dir_color[0] - 0.75).abs() < 1e-6);
        let len = (0.4f32 * 0.4 + 0.8 * 0.8 + 0.6 * 0.6).sqrt();
        assert!((u.dir_direction[1] - 0.8 / len).abs() < 1e-6);
        assert_eq!(u.fog[3], 0.0);
        assert_eq!(u.counts[0], 0);
    }

    #[test]
    fn extra_point_lights_are_dropped() {
        let light =
            PointLight::new([0.0; 3], Color::WHITE, 1.0, 5.0).with_shadow(PointShadow::default());
        let lights = Lights::default().with_points(vec![light; MAX_POINT_LIGHTS + 3]);
        let u = SceneUniform::new(&lights, [0.0; 3], 0.0);
        assert_eq!(u.counts[0] as usize, MAX_POINT_LIGHTS);
        // Only the first lights with a shadow get a cube.
        assert_eq!(u.points[MAX_POINT_SHADOWS - 1].shadow[0], 3.0);
        assert_eq!(u.points[MAX_POINT_SHADOWS].shadow[0], -1.0);
        assert_eq!(
            ShadowViews::new(&lights, &[]).cubes.len(),
            MAX_POINT_SHADOWS
        );
    }

    /// Apply `m` to the point `p`, with the perspective divide.
    fn project(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
        let v = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
        let w = v(3);
        [v(0) / w, v(1) / w, v(2) / w]
    }

    #[test]
    fn each_cube_face_sees_what_lies_along_its_axis() {
        let light = [1.0, 2.0, 3.0];
        for (face, (dir, _)) in CUBE_FACES.iter().enumerate() {
            let m = cube_face_view(light, face, 0.1, 10.0);
            let p = [
                light[0] + 2.0 * dir[0],
                light[1] + 2.0 * dir[1],
                light[2] + 2.0 * dir[2],
            ];
            let [x, y, z] = project(&m, p);
            assert!(
                x.abs() < 1e-4 && y.abs() < 1e-4,
                "face {face} looks elsewhere"
            );
            assert!((0.0..1.0).contains(&z));
        }
    }

    #[test]
    fn the_directional_map_covers_its_ball() {
        let shadow = DirectionalShadow::new([5.0, 0.0, -2.0], 4.0);
        let m = directional_view([0.0, 1.0, 0.0], shadow, [4.0, 4.0]);
        // The centre lands in the middle; the near (towards the light) and far ends of the
        // ball at the depth range's ends.
        let [x, y, z] = project(&m, [5.0, 0.0, -2.0]);
        assert!(x.abs() < 1e-4 && y.abs() < 1e-4 && (z - 0.5).abs() < 1e-4);
        assert!(project(&m, [5.0, 3.9, -2.0])[2] < 0.05);
        assert!(project(&m, [5.0, -3.9, -2.0])[2] > 0.95);
        // Sideways to the edge of the ball: the edge of the map.
        assert!((project(&m, [9.0, 0.0, -2.0])[0].abs() - 1.0).abs() < 1e-4);
    }
    /// The sun in the tests below: neither straight above nor along an axis.
    const SUN: [f32; 3] = [0.48, 0.6, 0.64];

    #[test]
    fn what_stands_still_keeps_its_place_among_the_texels() {
        let texel = |center: [f32; 3]| {
            let area = DirectionalShadow::new(center, 30.0);
            let m = directional_areas(SUN, &[area])[0].view_proj;
            let [x, y, _] = project(&m, [3.0, 1.0, -2.0]);
            [x, y].map(|c| (c + 1.0) * 0.5 * DIR_SHADOW_SIZE as f32)
        };
        let before = texel([0.0; 3]);
        for step in 1..50 {
            let t = step as f32;
            let after = texel([0.031 * t, 0.002 * t, -0.017 * t]);
            for (a, b) in before.iter().zip(after) {
                let moved = b - a;
                assert!((moved - moved.round()).abs() < 1e-2, "{moved} texels");
            }
        }
    }

    #[test]
    fn coarser_areas_take_a_corner_and_snap_to_their_own_texels() {
        let fine = DirectionalShadow::new([0.0; 3], 30.0);
        let coarse = fine.with_resolution(0.5);
        assert_eq!(fine.texels(), DIR_SHADOW_SIZE);
        assert_eq!(coarse.texels(), DIR_SHADOW_SIZE / 2);
        assert_eq!(fine.with_resolution(0.0).texels(), DIR_SHADOW_SIZE / 16);
        assert_eq!(fine.with_resolution(f32::NAN).texels(), DIR_SHADOW_SIZE);
        let texel = |center: [f32; 3]| {
            let m = directional_areas(SUN, &[coarse.with_center(center)])[0].view_proj;
            let [x, y, _] = project(&m, [3.0, 1.0, -2.0]);
            [x, y].map(|c| (c + 1.0) * 0.5 * coarse.texels() as f32)
        };
        let before = texel([0.0; 3]);
        let after = texel([0.37, 0.05, -0.21]);
        for (a, b) in before.iter().zip(after) {
            let moved = b - a;
            assert!((moved - moved.round()).abs() < 1e-2, "{moved} texels");
        }

        let mut lights = Lights::default();
        lights.directional.as_mut().unwrap().shadow = Some(fine);
        let views = ShadowViews::new(&lights, &[coarse.with_radius(90.0)]);
        let u =
            SceneUniform::with_shadows(&lights, (&views, &ClusterView::default()), [0.0; 3], 0.0);
        assert_eq!(u.dir_shadow_scales, [1.0, 0.5, 1.0, 1.0]);
        // One and a half of its own texels off the surface.
        let offset = 3.0 * 90.0 / (DIR_SHADOW_SIZE / 2) as f32;
        assert!((u.outer_shadow_offsets[0] - offset).abs() < 1e-6);
    }

    #[test]
    fn small_areas_reach_as_far_towards_the_light_as_large_ones() {
        let area = |radius| DirectionalShadow::new([0.0, 0.0, 0.0], radius);
        let areas = directional_areas(SUN, &[area(5.0), area(80.0)]);
        // A roof far outside the small ball, right between its centre and the sun.
        let roof = SUN.map(|c| c * 70.0);
        let [x, y, z] = project(&areas[0].view_proj, roof);
        assert!(x.abs() < 1e-3 && y.abs() < 1e-3 && (0.0..0.5).contains(&z));
        // Depth means the same in all of them.
        assert!((project(&areas[1].view_proj, roof)[2] - z).abs() < 1e-5);
    }

    #[test]
    fn extra_areas_are_dropped() {
        let area = DirectionalShadow::new([0.0; 3], 1.0);
        let mut lights = Lights::default();
        let outer = [area; MAX_DIRECTIONAL_SHADOWS + 2];
        // Without the first one there are none.
        assert!(ShadowViews::new(&lights, &outer).directional.is_empty());
        lights.directional.as_mut().unwrap().shadow = Some(area);
        let views = ShadowViews::new(&lights, &outer);
        assert_eq!(views.directional.len(), MAX_DIRECTIONAL_SHADOWS);
        let u =
            SceneUniform::with_shadows(&lights, (&views, &ClusterView::default()), [0.0; 3], 0.0);
        assert_eq!(u.dir_shadow_params[0], MAX_DIRECTIONAL_SHADOWS as f32);
    }
}
