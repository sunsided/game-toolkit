//! Scene lighting and fog for the 3D path: [`Lights`] on [`crate::Graphics::lights`], uploaded
//! each frame to a uniform the built-in mesh shader and your own shaders ([`SCENE_WGSL`]) read.

use bytemuck::{Pod, Zeroable};

use crate::color::Color;

/// How many [`PointLight`]s the scene uniform holds; extra ones are ignored.
pub const MAX_POINT_LIGHTS: usize = 8;

/// WGSL for your own shaders: the `scene` uniform at `@group(1) @binding(0)` (bind
/// `Graphics::scene_bind_group` there) and `scene_light(world, normal)`, the light arriving at a
/// surface point (multiply with the albedo), and `scene_fog(world, color)`, which fades a
/// colour into the fog. Everything in linear colour.
pub const SCENE_WGSL: &str = include_str!("scene.wgsl");

/// Light from one direction, like the sun.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DirectionalLight {
    /// Direction from the scene towards the light; need not be unit length.
    pub direction: [f32; 3],
    pub color: Color,
    /// Scales `color`. Above 1 only makes sense with an HDR target.
    pub intensity: f32,
}

/// A light at a point, shining in all directions, e.g. a candle or a lamp.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PointLight {
    pub position: [f32; 3],
    pub color: Color,
    /// Brightness right at the light. It halves one world unit away and keeps falling with
    /// the square of the distance.
    pub intensity: f32,
    /// Distance at which the light has faded to nothing, in world units.
    pub range: f32,
}

/// Distance fog, optionally with a layer of ground mist that thins out with height.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Fog {
    /// Colour distant things fade to.
    pub color: Color,
    /// Extinction per world unit everywhere: a third of the view is lost after `1 / density`.
    pub density: f32,
    /// Ground mist on top of [`Self::density`]; `None` for none.
    pub height: Option<HeightFog>,
}

/// Mist whose density falls off exponentially with height.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct HeightFog {
    /// Height at which the mist has [`Self::density`].
    pub base: f32,
    /// Height gain over which the density drops to 1/e.
    pub falloff: f32,
    /// Extinction per world unit at [`Self::base`].
    pub density: f32,
}

/// The lights and fog of the 3D scene, read by the built-in mesh shader and by shaders that
/// use [`SCENE_WGSL`]. The default is one white directional light from the upper right front
/// plus ambient light, and no fog: the look the mesh path has always had.
#[derive(Clone, Debug, PartialEq)]
pub struct Lights {
    /// Light arriving from everywhere.
    pub ambient: Color,
    /// Scales [`Self::ambient`].
    pub ambient_intensity: f32,
    pub directional: Option<DirectionalLight>,
    /// Up to [`MAX_POINT_LIGHTS`] point lights.
    pub points: Vec<PointLight>,
    pub fog: Option<Fog>,
}

impl Default for Lights {
    fn default() -> Self {
        Self {
            ambient: Color::WHITE,
            ambient_intensity: 0.25,
            directional: Some(DirectionalLight {
                direction: [0.4, 0.8, 0.6],
                color: Color::WHITE,
                intensity: 0.75,
            }),
            points: Vec::new(),
            fog: None,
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
    points: [PointGpu; MAX_POINT_LIGHTS],
}

/// `color` times `intensity` in linear RGB.
fn linear(color: Color, intensity: f32) -> [f32; 4] {
    let l = |c: f32| crate::graphics::srgb_to_linear(c) as f32 * intensity;
    [l(color.r), l(color.g), l(color.b), 0.0]
}

impl SceneUniform {
    pub(crate) fn new(lights: &Lights, eye: [f32; 3], time: f32) -> Self {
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
        for (gpu, p) in points.iter_mut().zip(&lights.points) {
            let [x, y, z] = p.position;
            gpu.pos_range = [x, y, z, p.range.max(1e-4)];
            gpu.color = linear(p.color, p.intensity);
        }
        Self {
            eye_time: [eye[0], eye[1], eye[2], time],
            ambient: linear(lights.ambient, lights.ambient_intensity),
            dir_direction,
            dir_color,
            fog,
            height_fog,
            counts: [lights.points.len().min(MAX_POINT_LIGHTS) as u32, 0, 0, 0],
            points,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_matches_the_wgsl_struct_size() {
        // 7 vec4s plus 8 point lights of 2 vec4s, std140-compatible without padding.
        assert_eq!(size_of::<SceneUniform>(), (7 + 2 * MAX_POINT_LIGHTS) * 16);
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
        let light = PointLight {
            position: [0.0; 3],
            color: Color::WHITE,
            intensity: 1.0,
            range: 5.0,
        };
        let lights = Lights {
            points: vec![light; MAX_POINT_LIGHTS + 3],
            ..Lights::default()
        };
        let u = SceneUniform::new(&lights, [0.0; 3], 0.0);
        assert_eq!(u.counts[0] as usize, MAX_POINT_LIGHTS);
    }
}
