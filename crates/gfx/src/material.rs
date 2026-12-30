//! Mesh materials: the built-in lit material and your own WGSL ones
//! ([`crate::Graphics::create_material`]), and the batcher that draws mesh instances with
//! them: opaque and cut-out ones grouped by material and mesh, the nearest group first within a
//! material, transparent ones sorted back to front after them, and the casters into the shadow
//! maps.

use std::collections::HashMap;
use std::ops::Range;

use crate::casters::{self, ShadowArea};
use crate::frustum::Frustum;
use crate::mesh::{Bounds, DrawnInstance, MeshId, MeshInstance, MeshRegistry, MeshVertex};
use crate::target::Targets;
use crate::texture::{TextureId, TextureRegistry};
use crate::timing::PassTimer;
use crate::transform::Mat4;

/// WGSL every material is compiled with, ahead of its own source: the vertex and instance
/// attributes (`MeshVertexIn`, `mesh_model`), the camera (`camera.view_proj`, group 0), the
/// scene (`scene`, `scene_light`, `scene_fog`, group 1), `srgb_to_linear`, and the toolkit's
/// vertex stage (`VsOut`, `mesh_vertex`). Here for reference: don't prepend it yourself.
pub const MATERIAL_WGSL: &str = concat!(
    include_str!("srgb.wgsl"),
    include_str!("mesh_prelude.wgsl"),
    include_str!("mesh_camera.wgsl"),
    include_str!("scene.wgsl"),
    include_str!("mesh_vs.wgsl"),
);

/// WGSL added after [`MATERIAL_WGSL`] for a textured material ([`MaterialDesc::with_texture`]):
/// `mesh_texture` and `mesh_sampler` at group 2. Here for reference, like [`MATERIAL_WGSL`].
pub const MATERIAL_TEXTURE_WGSL: &str = include_str!("mesh_texture.wgsl");

/// WGSL added after [`MATERIAL_TEXTURE_WGSL`] for a material with a normal map
/// ([`MaterialDesc::with_normal_map`]): `mesh_mapped_normal(in)`, and the map at group 3. Here
/// for reference, like [`MATERIAL_WGSL`].
pub const MATERIAL_NORMAL_MAP_WGSL: &str = include_str!("mesh_normal_map.wgsl");

/// WGSL added after [`MATERIAL_NORMAL_MAP_WGSL`] for a material with a surface map
/// ([`MaterialDesc::with_surface_map`]): `mesh_surface(in)`, and the map at group 3 beside the
/// normal map. Here for reference, like [`MATERIAL_WGSL`].
pub const MATERIAL_SURFACE_MAP_WGSL: &str = include_str!("mesh_surface_map.wgsl");

/// A mesh material from [`crate::Graphics::create_material`], for
/// [`crate::Painter::mesh_ex`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MaterialId(pub(crate) u32);

impl MaterialId {
    /// The built-in material: vertex and instance tint, lit by the scene lights and fogged.
    pub const DEFAULT: Self = Self(0);
}

/// Mesh instances kept on the GPU between frames, from
/// [`crate::Graphics::create_instance_set`], for [`crate::Painter::instances`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct InstanceSetId(pub(crate) u32);

/// How a material's output combines with what is behind it.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum MaterialBlend {
    /// Solid: writes depth; alpha blends over what was drawn before (keep it 1).
    #[default]
    Opaque,
    /// Cut-outs (leaves, grass cards): alpha decides how many MSAA samples a pixel covers, so
    /// the edges are smooth and the order doesn't matter. Writes depth. Needs
    /// `msaa_samples` above 1; without MSAA, `discard` below an alpha threshold in the shader.
    AlphaToCoverage,
    /// See-through (glass, steam): drawn after everything else, farthest instance first, alpha
    /// blended, depth-tested but not writing depth.
    Transparent,
}

/// A material: your fragment stage (and optionally vertex stage) for toolkit meshes.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct MaterialDesc<'a> {
    pub label: &'a str,
    /// WGSL compiled after [`MATERIAL_WGSL`]. It defines
    /// `@fragment fn fs_main(in: VsOut) -> @location(0) vec4<f32>` (linear colour, alpha),
    /// and may define `@vertex fn vs_main(in: MeshVertexIn) -> VsOut`, e.g. to bend `in.pos`
    /// before calling `mesh_vertex(in)`. The scene's time is `scene.eye_time.w`.
    ///
    /// A cut-out may also define `@fragment fn fs_shadow(in: VsOut)`, which returns nothing
    /// and `discard`s where the material is not there: the shadow maps then take the shape
    /// that is left, not the whole card. It runs once per shadow map, so keep it to the test
    /// (`in`, `scene` and, for a textured material, `mesh_texture` are there; the lights and
    /// the shadow maps are not, as they are being drawn).
    pub wgsl: &'a str,
    pub blend: MaterialBlend,
    /// Whether instances drawn with it cast shadows, through its own vertex stage and its
    /// `fs_shadow`, if it has one.
    pub casts_shadows: bool,
    /// Whether the fragment stage samples a texture, chosen per draw with
    /// [`crate::Painter::mesh_textured`]: `mesh_texture` and `mesh_sampler` are then in scope
    /// ([`MATERIAL_TEXTURE_WGSL`]). `mesh_ex` draws it with a white texture.
    pub textured: bool,
    /// Whether the fragment stage reads a normal map: `mesh_mapped_normal(in)` is then in
    /// scope ([`MATERIAL_NORMAL_MAP_WGSL`]) and gives the normal to light with. The map is the
    /// one paired with the draw's texture by
    /// [`Graphics::set_normal_map`](crate::Graphics::set_normal_map), flat where there is
    /// none. Such a material is textured too.
    pub normal_mapped: bool,
    /// Whether the fragment stage reads a surface map, the occlusion, roughness and metallic
    /// values of a physically based material: `mesh_surface(in)` is then in scope
    /// ([`MATERIAL_SURFACE_MAP_WGSL`]). The map is the one paired with the draw's texture by
    /// [`Graphics::set_surface_map`](crate::Graphics::set_surface_map), white where there is
    /// none. Such a material is textured and normal-mapped too.
    pub surface_mapped: bool,
    /// How far its own `vs_main` moves a vertex at most from where `mesh_vertex` puts it, in
    /// world units and in any direction. (What it moves along the light only while it draws
    /// shadow maps does not count.) With it, the scene pass skips the instances the camera
    /// cannot see, a shadow area of the directional light those it doesn't need and a face of
    /// a point light's shadow cube those out of its sight; `None`, the default, draws every
    /// instance in all of them. Not needed without an own `vs_main`: those
    /// instances are always sorted out by the box around their mesh.
    pub vertex_reach: Option<f32>,
    /// Which side of its triangles is not drawn: `None`, the default, draws both.
    /// `Some(wgpu::Face::Back)` skips the triangles seen from behind, which a closed mesh or a
    /// ground seen from above hides anyway; they then cost nothing. The front is the side from
    /// which the corners run counter-clockwise. The shadow maps take both sides regardless.
    pub cull_mode: Option<wgpu::Face>,
    /// How many texture arrays of its own the material reads, bound once for the material
    /// rather than per draw: `material_texture_0` up to `material_texture_<n - 1>`
    /// (`texture_2d_array<f32>`) and `material_sampler` (repeating, trilinear, anisotropic)
    /// are then in scope, at group 3. Give it the arrays with
    /// [`Graphics::set_material_textures`](crate::Graphics::set_material_textures); they read
    /// as zeros until then. Such a material is textured too, and it cannot have a normal or a
    /// surface map, which take group 3 themselves. 0, the default, for none.
    pub material_textures: u32,
    /// Draw the instances of each mesh nearest first, not only the meshes among each other.
    /// Off by default: sorting costs CPU time for every instance, every frame. It pays for
    /// instances that cover each other a lot under a costly fragment stage, like dense
    /// foliage or a crowd; measure with `Graphics::set_pass_timing`. Only with a depth
    /// buffer, and not for transparent materials, which always draw farthest first.
    pub sort_instances: bool,
}

impl<'a> MaterialDesc<'a> {
    /// An opaque material casting shadows.
    pub fn new(label: &'a str, wgsl: &'a str) -> Self {
        Self {
            label,
            wgsl,
            blend: MaterialBlend::Opaque,
            casts_shadows: true,
            textured: false,
            normal_mapped: false,
            surface_mapped: false,
            material_textures: 0,
            vertex_reach: None,
            cull_mode: None,
            sort_instances: false,
        }
    }

    /// Set the blend; cut-out and transparent materials then cast no shadows (the shadow
    /// maps hold depth only, so a cut-out would cast its whole card), unless the WGSL has an
    /// `fs_shadow` that cuts the shadow out too (see [`Self::wgsl`]).
    pub fn with_blend(mut self, blend: MaterialBlend) -> Self {
        self.blend = blend;
        self.casts_shadows = blend == MaterialBlend::Opaque || has_shadow_fragment(self.wgsl);
        self
    }

    pub fn with_casts_shadows(mut self, casts: bool) -> Self {
        self.casts_shadows = casts;
        self
    }

    /// Sample a texture in the fragment stage; see [`Self::textured`].
    pub fn with_texture(mut self) -> Self {
        self.textured = true;
        self
    }

    /// Sample a texture and read its normal map in the fragment stage; see
    /// [`Self::normal_mapped`].
    pub fn with_normal_map(mut self) -> Self {
        self.textured = true;
        self.normal_mapped = true;
        self
    }

    /// Sample a texture, its normal map and its surface map in the fragment stage; see
    /// [`Self::surface_mapped`].
    pub fn with_surface_map(mut self) -> Self {
        self.textured = true;
        self.normal_mapped = true;
        self.surface_mapped = true;
        self
    }

    /// Read `count` texture arrays of the material's own; see [`Self::material_textures`].
    pub fn with_material_textures(mut self, count: u32) -> Self {
        self.textured = true;
        self.material_textures = count;
        self
    }

    /// The toolkit's physically based material (metallic-roughness, as glTF has it): the
    /// draw's texture times the tint is the base colour, its normal map tilts the normals, and
    /// its surface map (see [`Graphics::set_surface_map`](crate::Graphics::set_surface_map))
    /// scales the instance's factors: set them with
    /// [`MeshInstance::with_pbr`](crate::MeshInstance::with_pbr). Lit by GGX highlights, with
    /// the ambient light standing in for surroundings to mirror. Opaque; change that with
    /// [`Self::with_blend`].
    pub fn pbr() -> Self {
        Self::new("mesh.pbr", include_str!("mesh_pbr.wgsl")).with_surface_map()
    }

    /// An unlit material for atlas billboards, sprites and impostors: the draw's texture over
    /// the instance's atlas sub-rect ([`MeshInstance::with_uv_rect`](crate::MeshInstance::with_uv_rect))
    /// times the tint, fogged, with cutout alpha: the shape ends at half alpha. Smooth
    /// edged with MSAA (alpha to coverage), hard cut without, and it casts its cutout
    /// silhouette into the shadow maps rather than its whole card. Draw it with
    /// [`Painter::mesh_textured`](crate::Painter::mesh_textured).
    pub fn atlas() -> Self {
        Self::new("mesh.atlas", include_str!("mesh_atlas.wgsl"))
            .with_blend(MaterialBlend::AlphaToCoverage)
            .with_texture()
            .with_vertex_reach(0.0)
    }

    /// Bound how far the vertex stage moves a vertex; see [`Self::vertex_reach`].
    pub fn with_vertex_reach(mut self, reach: f32) -> Self {
        self.vertex_reach = Some(reach);
        self
    }

    /// Skip one side of the triangles; see [`Self::cull_mode`].
    pub fn with_cull_mode(mut self, face: Option<wgpu::Face>) -> Self {
        self.cull_mode = face;
        self
    }

    /// Draw the instances of each mesh nearest first; see [`Self::sort_instances`].
    pub fn with_sorted_instances(mut self) -> Self {
        self.sort_instances = true;
        self
    }
}

/// What the mesh pass binds: the colour format of its targets (picks the pipeline), the bind
/// groups, and the eye transparent instances are sorted from.
#[derive(Copy, Clone)]
pub(crate) struct MeshBinds<'a> {
    /// Colour format of the targets drawn into.
    pub format: wgpu::TextureFormat,
    /// Group 0: the 3D camera.
    pub camera: &'a wgpu::BindGroup,
    /// Group 1: lights, fog and shadow maps.
    pub scene: &'a wgpu::BindGroup,
    /// The camera position.
    pub eye: [f32; 3],
    /// World to the camera's clip space: instances it cannot see are not drawn.
    pub view_proj: Mat4,
    pub timer: &'a PassTimer,
}

/// What the shadow passes bind.
#[derive(Copy, Clone)]
pub(crate) struct ShadowBinds<'a> {
    /// The maps to draw, with their cameras.
    pub passes: &'a [crate::shadow::ShadowPass],
    /// What the first passes draw: the directional light's areas.
    pub areas: &'a [ShadowArea],
    /// Group 1: the scene uniform only, as the maps are being drawn.
    pub scene: &'a wgpu::BindGroup,
    /// Whether the maps hold other casters of this frame already.
    pub state: crate::shadow::ShadowState,
    /// The camera position, for sorting transparent instances.
    pub eye: [f32; 3],
    /// World to the scene camera's clip space, see [`MeshBinds::view_proj`]: the instances
    /// are sorted out once for the shadow passes and the scene pass.
    pub view_proj: Mat4,
    pub timer: &'a PassTimer,
}

/// The layouts and target configuration every material pipeline is built for.
pub(crate) struct PipelineSetup<'a> {
    /// Colour formats meshes draw into: the painter's, and the HDR scene's.
    pub formats: &'a [wgpu::TextureFormat],
    pub camera_bgl: &'a wgpu::BindGroupLayout,
    pub scene_bgl: &'a wgpu::BindGroupLayout,
    /// The scene group of the shadow passes: the uniform only, as the maps are being drawn.
    pub scene_uniform_bgl: &'a wgpu::BindGroupLayout,
    /// Group 2 of textured materials: the texture registry's texture and sampler.
    pub texture_bgl: &'a wgpu::BindGroupLayout,
    /// Group 3 of materials with a surface map: the normal map and the surface map.
    pub maps_bgl: &'a wgpu::BindGroupLayout,
    pub sample_count: u32,
    pub depth_format: Option<wgpu::TextureFormat>,
    /// Depth test for reversed Z (`Greater`) instead of standard Z (`Less`).
    pub reversed_z: bool,
}

/// One material's pipelines.
struct Material {
    blend: MaterialBlend,
    /// Its colour pipelines bind a texture at group 2.
    textured: bool,
    /// Its shadow pipeline does too: it is textured and cuts its shadow out in `fs_shadow`.
    shadow_textured: bool,
    /// Its colour pipelines bind the texture's normal map at group 3.
    normal_mapped: bool,
    /// They bind the normal map and the surface map at group 3 instead.
    surface_mapped: bool,
    /// Or the material's own textures.
    own_textures: Option<OwnTextures>,
    /// How far its vertex stage moves a vertex at most; `None` if that is unknown.
    vertex_reach: Option<f32>,
    /// Whether it has a vertex stage of its own, which the motion pass cannot follow.
    own_vertices: bool,
    /// Whether its instances draw nearest first within a mesh.
    sort_instances: bool,
    /// One per colour format.
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    /// Depth-only, into the shadow maps, when it casts shadows.
    shadow: Option<wgpu::RenderPipeline>,
    /// Depth-only, into the depth of the occlusion prepass, unless it is transparent.
    prepass: Option<wgpu::RenderPipeline>,
}

impl Material {
    fn new(device: &wgpu::Device, setup: &PipelineSetup<'_>, desc: &MaterialDesc<'_>) -> Self {
        let mut source = String::from(MATERIAL_WGSL);
        let normal_mapped = desc.normal_mapped || desc.surface_mapped;
        if normal_mapped && desc.material_textures > 0 {
            log::warn!(
                "material {}: textures of its own and a normal or surface map both take group 3; \
                 its own are left out",
                desc.label
            );
        }
        let own_textures = (!normal_mapped && desc.material_textures > 0)
            .then(|| OwnTextures::new(device, desc.material_textures));
        let textured = desc.textured || normal_mapped || own_textures.is_some();
        if textured {
            source.push_str(MATERIAL_TEXTURE_WGSL);
        }
        if normal_mapped {
            source.push_str(MATERIAL_NORMAL_MAP_WGSL);
        }
        if desc.surface_mapped {
            source.push_str(MATERIAL_SURFACE_MAP_WGSL);
        }
        if let Some(own) = &own_textures {
            source.push_str(&OwnTextures::wgsl(own.count));
        }
        // For the built-in cut-outs: alpha covers samples only where there are several.
        let multisampled = setup.sample_count > 1;
        source.push_str(&format!("const MATERIAL_MULTISAMPLED = {multisampled};\n"));
        source.push_str(desc.wgsl);
        // shortcut: a text search, so a `vs_main` in a comment counts; parse with naga if
        // that ever bites.
        let has_own_vertices = desc.wgsl.contains("fn vs_main");
        if !has_own_vertices {
            source.push_str(include_str!("mesh_vs_main.wgsl"));
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(desc.label),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let mut groups = vec![Some(setup.camera_bgl), Some(setup.scene_bgl)];
        if textured {
            groups.push(Some(setup.texture_bgl));
        }
        if desc.surface_mapped {
            groups.push(Some(setup.maps_bgl));
        } else if normal_mapped {
            groups.push(Some(setup.texture_bgl));
        } else if let Some(own) = &own_textures {
            groups.push(Some(&own.layout));
        }
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(desc.label),
            bind_group_layouts: &groups,
            immediate_size: 0,
        });
        let vertex = wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(MeshVertex::LAYOUT), Some(DrawnInstance::LAYOUT)],
        };
        let (blend, depth_write, a2c) = match desc.blend {
            MaterialBlend::Opaque => (Some(wgpu::BlendState::ALPHA_BLENDING), true, false),
            MaterialBlend::AlphaToCoverage => (None, true, setup.sample_count > 1),
            MaterialBlend::Transparent => (Some(wgpu::BlendState::ALPHA_BLENDING), false, false),
        };
        let pipeline = |format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(desc.label),
                layout: Some(&layout),
                vertex: vertex.clone(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                // No culling unless asked for: an opaque mesh relies on the depth test to hide
                // its back faces, which keeps callers from having to match a winding order.
                primitive: wgpu::PrimitiveState {
                    cull_mode: desc.cull_mode,
                    ..Default::default()
                },
                depth_stencil: setup.depth_format.map(|format| wgpu::DepthStencilState {
                    depth_write_enabled: Some(depth_write),
                    ..crate::target::depth_test(format, setup.reversed_z)
                }),
                multisample: wgpu::MultisampleState {
                    alpha_to_coverage_enabled: a2c,
                    ..crate::target::multisample(setup.sample_count)
                },
                multiview_mask: None,
                cache: None,
            })
        };
        // Depth only: a fragment stage is there just to discard, with the texture it may read.
        let shadow_fragment = has_shadow_fragment(desc.wgsl);
        let shadow_textured = shadow_fragment && textured;
        let mut depth_groups = vec![Some(setup.camera_bgl), Some(setup.scene_uniform_bgl)];
        if shadow_textured {
            depth_groups.push(Some(setup.texture_bgl));
        }
        let depth_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh.depth.layout"),
            bind_group_layouts: &depth_groups,
            immediate_size: 0,
        });
        let depth_only = |label, primitive, depth_stencil| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&depth_layout),
                vertex: vertex.clone(),
                fragment: shadow_fragment.then(|| wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_shadow"),
                    compilation_options: Default::default(),
                    targets: &[],
                }),
                primitive,
                depth_stencil: Some(depth_stencil),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow = desc.casts_shadows.then(|| {
            depth_only(
                "mesh.shadow.pipeline",
                wgpu::PrimitiveState::default(),
                crate::shadow::depth_stencil(),
            )
        });
        let has_depth = setup.depth_format.is_some();
        let prepass = (desc.blend != MaterialBlend::Transparent && has_depth).then(|| {
            depth_only(
                "mesh.prepass.pipeline",
                wgpu::PrimitiveState {
                    cull_mode: desc.cull_mode,
                    ..Default::default()
                },
                crate::target::depth_test(crate::occlusion::PREPASS_FORMAT, setup.reversed_z),
            )
        });
        Self {
            blend: desc.blend,
            textured,
            shadow_textured,
            normal_mapped,
            surface_mapped: desc.surface_mapped,
            own_textures,
            vertex_reach: if has_own_vertices {
                desc.vertex_reach
            } else {
                Some(0.0)
            },
            own_vertices: has_own_vertices,
            sort_instances: desc.sort_instances,
            pipelines: setup.formats.iter().map(|&f| (f, pipeline(f))).collect(),
            shadow,
            prepass,
        }
    }
}

/// A material's own texture arrays ([`MaterialDesc::material_textures`]) and their group.
struct OwnTextures {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    count: u32,
    group: wgpu::BindGroup,
}

impl OwnTextures {
    fn new(device: &wgpu::Device, count: u32) -> Self {
        let array = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        };
        let mut entries: Vec<_> = (0..count).map(array).collect();
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: count,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material.textures"),
            entries: &entries,
        });
        // wgpu lowers the anisotropy to what the device can do.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("material.textures"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        // Zeros until the game gives it arrays; two layers, as GL takes one for a 2D texture.
        let empty = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("material.textures.empty"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 2,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
        let views = vec![&empty; count as usize];
        let group = Self::group(device, (&layout, &sampler), &views);
        Self {
            layout,
            sampler,
            count,
            group,
        }
    }

    /// The group of `views` and `sampler`, laid out as `layout`.
    fn group(
        device: &wgpu::Device,
        (layout, sampler): (&wgpu::BindGroupLayout, &wgpu::Sampler),
        views: &[&wgpu::TextureView],
    ) -> wgpu::BindGroup {
        let mut entries: Vec<_> = views
            .iter()
            .enumerate()
            .map(|(i, view)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::TextureView(view),
            })
            .collect();
        entries.push(wgpu::BindGroupEntry {
            binding: views.len() as u32,
            resource: wgpu::BindingResource::Sampler(sampler),
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("material.textures"),
            layout,
            entries: &entries,
        })
    }

    /// The WGSL declaring `count` arrays and the sampler.
    fn wgsl(count: u32) -> String {
        let mut wgsl: String = (0..count)
            .map(|i| {
                format!(
                    "@group(3) @binding({i}) var material_texture_{i}: texture_2d_array<f32>;\n"
                )
            })
            .collect();
        wgsl.push_str(&format!(
            "@group(3) @binding({count}) var material_sampler: sampler;\n"
        ));
        wgsl
    }
}

/// Whether a material's `wgsl` has a fragment stage for the shadow maps.
// shortcut: a text search, as for `vs_main`: an `fs_shadow` in a comment counts.
fn has_shadow_fragment(wgsl: &str) -> bool {
    wgsl.contains("fn fs_shadow")
}

/// What group 3 of a colour pass holds.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Maps {
    /// This normal map.
    Normal(TextureId),
    /// The normal map and the surface map of this texture.
    Of(TextureId),
}

/// Which of a material's pipelines a pass uses.
#[derive(Copy, Clone)]
enum Stage<'a> {
    Shadow,
    /// The depth prepass of the ambient occlusion.
    Prepass,
    Colour(wgpu::TextureFormat),
    /// The motion pass, with its one pipeline for all materials it can draw.
    Motion(&'a wgpu::RenderPipeline),
}

impl Material {
    /// The pipeline for `stage`; `None` for a shadow pass of a material that casts none, and
    /// for the motion pass of one it cannot draw.
    fn pipeline<'a>(&'a self, stage: Stage<'a>) -> Option<&'a wgpu::RenderPipeline> {
        match stage {
            Stage::Shadow => self.shadow.as_ref(),
            Stage::Prepass => self.prepass.as_ref(),
            // shortcut: cut-outs would move as whole cards and an own vertex stage is not
            // followed, so both keep the camera's motion of what is behind them; give the
            // materials a motion entry point if games need theirs.
            Stage::Motion(p) => {
                (self.blend == MaterialBlend::Opaque && !self.own_vertices).then_some(p)
            }
            Stage::Colour(format) => {
                let found = self.pipelines.iter().find(|(f, _)| *f == format);
                if found.is_none() {
                    log::error!("no mesh pipeline for {format:?}; meshes skipped");
                }
                found.map(|(_, p)| p)
            }
        }
    }
}

/// One queued mesh instance. Queues sort and filter these by the thousand, so the moving
/// instance's `previous` stays out of it, in [`MeshBatcher::previous`].
pub(crate) struct Draw {
    pub material: MaterialId,
    pub mesh: MeshId,
    /// What a textured material samples; `None` for white. Ignored by the others.
    pub texture: Option<TextureId>,
    pub instance: DrawnInstance,
    /// Where the instance's `previous` is in [`MeshBatcher::previous`]; out of its range for
    /// one that did not move, whose `previous` is all zeros.
    pub previous: u32,
}

impl Draw {
    /// The instance's model matrix of the frame before, all zeros if it did not move.
    fn previous(&self, all: &[Mat4]) -> Mat4 {
        all.get(self.previous as usize).copied().unwrap_or_default()
    }

    /// Draws with the same key share pipeline, texture and buffers, so they form one call.
    fn key(&self) -> (MaterialId, Option<u32>, MeshId) {
        (self.material, self.texture.map(|t| t.0), self.mesh)
    }
}

/// Order the opaque and cut-out draws: those of one [`Draw::key`] next to each other, in the
/// order they were queued, or nearest first (smallest `nearness`) where `sorted` says so of
/// their material.
fn order_solid(
    solid: &mut [Draw],
    sorted: impl Fn(MaterialId) -> bool,
    nearness: impl Fn(&Draw) -> u32,
) {
    if solid.iter().any(|d| sorted(d.material)) {
        solid.sort_by_cached_key(|d| {
            let near = if sorted(d.material) { nearness(d) } else { 0 };
            (d.key(), near)
        });
    } else {
        // The common case: already grouped draws cost one pass.
        solid.sort_by_key(Draw::key);
    }
}

/// Instances next to each other in the instance buffer that share a [`Draw::key`].
#[derive(Clone)]
struct Run {
    key: (MaterialId, Option<u32>, MeshId),
    texture: Option<TextureId>,
    instances: Range<u32>,
    /// Set if the instances are those of an instance set, in its buffer.
    set: Option<SetRun>,
    /// Set if the draws of the set come from a buffer.
    indirect: Option<Indirect>,
}

/// Draws whose arguments are on the GPU: `count` `DrawIndexedIndirectArgs` in `records`.
#[derive(Clone)]
pub(crate) struct Indirect {
    pub records: wgpu::Buffer,
    pub count: u32,
}

/// An instance set to draw: each instance once, or as `indirect` says.
struct SetDraw {
    id: InstanceSetId,
    indirect: Option<Indirect>,
}

/// What draws the instance set of a [`Run`]: the set is drawn as a whole or not at all.
#[derive(Copy, Clone)]
struct SetRun {
    id: InstanceSetId,
    /// The shadow areas of the directional light that draw it: a bit for each.
    areas: u8,
    /// Whether the camera may see any of it.
    in_view: bool,
    /// The faces of the point lights' shadow cubes that may see any of it: a bit for each.
    faces: u32,
}

/// Instances in a buffer of their own, which stays as it is from frame to frame.
struct InstanceSet {
    buffer: wgpu::Buffer,
    /// The `previous` of each instance, for the motion vectors.
    previous: wgpu::Buffer,
    /// How many instances `buffer` has room for.
    capacity: usize,
    count: u32,
    material: MaterialId,
    mesh: MeshId,
    texture: Option<TextureId>,
    /// The box in the world around all of them, as their mesh was when they were set. `None`
    /// without instances or without the mesh: the set is then never sorted out.
    bounds: Option<Bounds>,
    /// A copy of the instances for the light probes to trace rays against, on a device that
    /// traces them (`Features::EXPERIMENTAL_RAY_QUERY`); empty on others.
    traced: Vec<DrawnInstance>,
}

/// What an instance set draws with.
#[derive(Copy, Clone)]
pub(crate) struct SetDesc {
    pub mesh: MeshId,
    pub material: MaterialId,
    pub texture: Option<TextureId>,
}

/// The instances of a flush as the instance buffer gets them: each queued one, then again for
/// every view that draws only some of a run's. While the motion vectors are drawn, `previous`
/// keeps where each was the frame before, at the same index; else it stays empty.
#[derive(Default)]
struct Flat {
    drawn: Vec<DrawnInstance>,
    previous: Vec<Mat4>,
    tracks_motion: bool,
}

impl Flat {
    fn clear(&mut self, tracks_motion: bool) {
        self.drawn.clear();
        self.previous.clear();
        self.tracks_motion = tracks_motion;
    }

    fn len(&self) -> usize {
        self.drawn.len()
    }

    fn model(&self, i: usize) -> &Mat4 {
        &self.drawn[i].model
    }

    fn push(&mut self, draw: &Draw, previous: &[Mat4]) {
        self.drawn.push(draw.instance);
        if self.tracks_motion {
            self.previous.push(draw.previous(previous));
        }
    }

    /// Append the instances at `range` once more.
    fn copy(&mut self, range: Range<usize>) {
        self.drawn.extend_from_within(range.clone());
        if self.tracks_motion {
            self.previous.extend_from_within(range);
        }
    }
}

/// Append the instances of `draws`, whose `previous` are in `previous`, to `flat`, and return
/// the runs they form there.
fn collect_runs<'a>(
    draws: impl Iterator<Item = &'a Draw>,
    previous: &[Mat4],
    flat: &mut Flat,
) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for draw in draws {
        let at = flat.len() as u32;
        flat.push(draw, previous);
        match runs.last_mut() {
            Some(run) if run.key == draw.key() => run.instances.end = at + 1,
            _ => runs.push(Run {
                key: draw.key(),
                texture: draw.texture,
                instances: at..at + 1,
                set: None,
                indirect: None,
            }),
        }
    }
    runs
}

/// Append the instances of `runs` that have `bit` set in `areas`, one entry for each of them, to
/// `flat` once more, and return the runs they form there.
fn runs_of_area(runs: &[Run], areas: &[u8], bit: u8, flat: &mut Flat) -> Vec<Run> {
    let mut picked = Vec::new();
    for run in runs {
        if let Some(set) = run.set {
            if set.areas & bit != 0 {
                picked.push(run.clone());
            }
            continue;
        }
        let start = flat.len() as u32;
        for i in run.instances.clone().map(|i| i as usize) {
            if areas[i] & bit != 0 {
                flat.copy(i..i + 1);
            }
        }
        let instances = start..flat.len() as u32;
        if !instances.is_empty() {
            picked.push(Run {
                instances,
                ..run.clone()
            });
        }
    }
    picked
}

/// The `runs` that `view` may see any of, each with the instances it may see: the run as it
/// is if that is all of them, else those appended to `flat` once more. `reach` gives the box
/// around a run's mesh and how far its material's vertex stage moves a vertex; a run without
/// them is kept whole. An instance set is in view as a whole or not at all, as `sees_set`
/// says.
fn runs_in_view(
    runs: &[Run],
    reach: impl Fn(MaterialId, MeshId) -> Option<(Bounds, f32)>,
    (view, sees_set): (&Frustum, impl Fn(&SetRun) -> bool),
    flat: &mut Flat,
) -> Vec<Run> {
    let mut picked = Vec::with_capacity(runs.len());
    for run in runs {
        if let Some(set) = run.set {
            if sees_set(&set) {
                picked.push(run.clone());
            }
            continue;
        }
        let (material, _, mesh) = run.key;
        let Some((bounds, reach)) = reach(material, mesh) else {
            picked.push(run.clone());
            continue;
        };
        let range = run.instances.start as usize..run.instances.end as usize;
        let sees = |model: &Mat4| view.sees(model, &bounds, reach);
        // Most runs are in view as a whole, or not at all: copy nothing until one differs.
        let hidden = range.clone().position(|i| !sees(flat.model(i)));
        let instances = match hidden {
            None => run.instances.clone(),
            Some(first) => {
                let start = flat.len();
                flat.copy(range.start..range.start + first);
                for i in range.start + first + 1..range.end {
                    if sees(flat.model(i)) {
                        flat.copy(i..i + 1);
                    }
                }
                start as u32..flat.len() as u32
            }
        };
        if !instances.is_empty() {
            picked.push(Run {
                instances,
                ..run.clone()
            });
        }
    }
    picked
}

/// A vertex buffer with room for `capacity` of `T`.
fn instance_buffer<T>(device: &wgpu::Device, label: &str, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (capacity.max(1) * size_of::<T>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// The meshes and textures queued draws name.
#[derive(Copy, Clone)]
pub(crate) struct Registries<'a> {
    pub meshes: &'a MeshRegistry,
    pub textures: &'a TextureRegistry,
}

pub(crate) struct MeshBatcher {
    materials: Vec<Material>,
    /// The materials made so far by their description, so the same one is made once.
    known: HashMap<String, MaterialId>,
    /// Whether the queue is sorted and in `instance_vb`.
    uploaded: bool,
    instance_vb: wgpu::Buffer,
    /// The `previous` of each instance in `instance_vb`, at the same index, while the motion
    /// vectors are drawn.
    previous_vb: wgpu::Buffer,
    capacity: usize,
    /// Whether this frame draws motion vectors, which read `previous_vb`.
    tracks_motion: bool,
    /// Opaque and cut-out instances; sorted by material and mesh, then nearest first, on upload.
    solid: Vec<Draw>,
    /// Transparent instances; sorted back to front on upload. In `instance_vb` after `solid`.
    transparent: Vec<Draw>,
    /// The `previous` of the queued instances that moved, which [`Draw::previous`] points into.
    previous: Vec<Mat4>,
    /// Scratch for the flattened `solid` then `transparent` instances on upload, then those of
    /// each shadow area, kept to reuse its allocation across frames.
    flat: Flat,
    /// `solid` then `transparent` in `instance_vb`.
    runs: Vec<Run>,
    /// What each shadow area of the directional light draws of them, in `instance_vb` as well.
    area_runs: Vec<Vec<Run>>,
    /// What the camera may see of them, which is what the scene pass draws; in `instance_vb`
    /// as well.
    view_runs: Vec<Run>,
    /// What each face of the point lights' shadow cubes may see of them, in `instance_vb` as
    /// well.
    face_runs: Vec<Vec<Run>>,
    /// Whether the colour passes test depth, so that the order of opaque instances is free.
    depth_tested: bool,
    /// Instances that stay on the GPU, by the number of their [`InstanceSetId`].
    sets: HashMap<u32, InstanceSet>,
    /// The number of the next set; never reused.
    next_set: u32,
    /// The sets to draw in this flush, in the order they were queued.
    set_draws: Vec<SetDraw>,
}

impl MeshBatcher {
    pub fn new(device: &wgpu::Device, setup: &PipelineSetup<'_>) -> Self {
        let capacity = 256usize;
        let instance_vb = instance_buffer::<DrawnInstance>(device, "mesh.instances", capacity);
        let previous_vb = instance_buffer::<Mat4>(device, "mesh.previous", capacity);
        let builtin = MaterialDesc::new("mesh.material", include_str!("mesh.wgsl"));
        Self {
            materials: vec![Material::new(device, setup, &builtin)],
            known: HashMap::new(),
            uploaded: false,
            instance_vb,
            previous_vb,
            capacity,
            tracks_motion: false,
            solid: Vec::new(),
            transparent: Vec::new(),
            previous: Vec::new(),
            flat: Flat::default(),
            runs: Vec::new(),
            area_runs: Vec::new(),
            view_runs: Vec::new(),
            face_runs: Vec::new(),
            depth_tested: setup.depth_format.is_some(),
            sets: HashMap::new(),
            next_set: 0,
            set_draws: Vec::new(),
        }
    }

    pub fn add_material(
        &mut self,
        device: &wgpu::Device,
        setup: &PipelineSetup<'_>,
        desc: &MaterialDesc<'_>,
    ) -> MaterialId {
        // Everything a material is made from, its WGSL included. One with textures of its own
        // is new each time: each gets its own.
        let key = format!("{desc:?}");
        let shared = desc.material_textures == 0;
        if let Some(&known) = self.known.get(&key).filter(|_| shared) {
            return known;
        }
        self.materials.push(Material::new(device, setup, desc));
        let id = MaterialId(self.materials.len() as u32 - 1);
        if shared {
            self.known.insert(key, id);
        }
        id
    }

    /// Bind `views` as the own textures of `material`. `false`, changing nothing, for an
    /// unknown material, one without textures of its own, or one of another count.
    pub fn set_material_textures(
        &mut self,
        device: &wgpu::Device,
        material: MaterialId,
        views: &[&wgpu::TextureView],
    ) -> bool {
        let own = self.materials.get_mut(material.0 as usize);
        let Some(own) = own.and_then(|m| m.own_textures.as_mut()) else {
            log::warn!("set_material_textures: {material:?} has no textures of its own");
            return false;
        };
        if views.len() != own.count as usize {
            log::warn!(
                "set_material_textures: {material:?} reads {} arrays, got {}",
                own.count,
                views.len()
            );
            return false;
        }
        own.group = OwnTextures::group(device, (&own.layout, &own.sampler), views);
        true
    }

    /// Queue `instance` of `mesh`, drawn with `material` sampling `texture`.
    pub fn push(
        &mut self,
        material: MaterialId,
        mesh: MeshId,
        texture: Option<TextureId>,
        instance: &MeshInstance,
    ) {
        let Some(m) = self.materials.get(material.0 as usize) else {
            log::warn!("unknown {material:?}; mesh skipped");
            return;
        };
        let previous = if instance.previous == Mat4::default() {
            u32::MAX
        } else {
            self.previous.push(instance.previous);
            self.previous.len() as u32 - 1
        };
        let draw = Draw {
            material,
            mesh,
            texture,
            instance: instance.drawn(),
            previous,
        };
        let queue = if m.blend == MaterialBlend::Transparent {
            &mut self.transparent
        } else {
            &mut self.solid
        };
        queue.push(draw);
        self.uploaded = false;
    }

    /// Put `instances` into a buffer of their own that stays until [`Self::remove_set`].
    pub fn create_set(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        meshes: &MeshRegistry,
        desc: SetDesc,
        instances: &[MeshInstance],
    ) -> InstanceSetId {
        let SetDesc {
            mesh,
            material,
            texture,
        } = desc;
        if self.materials.get(material.0 as usize).is_none() {
            log::warn!("instance set: unknown {material:?}; it will not be drawn");
        }
        let id = InstanceSetId(self.next_set);
        self.next_set += 1;
        let capacity = instances.len().max(1);
        let set = InstanceSet {
            buffer: instance_buffer::<DrawnInstance>(device, "mesh.instance_set", capacity),
            previous: instance_buffer::<Mat4>(device, "mesh.instance_set.previous", capacity),
            capacity,
            count: 0,
            material,
            mesh,
            texture,
            bounds: None,
            traced: Vec::new(),
        };
        self.sets.insert(id.0, set);
        self.update_set((device, queue), meshes, id, instances);
        id
    }

    /// Replace the instances of `id`. Returns `false` for an unknown set.
    pub fn update_set(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        meshes: &MeshRegistry,
        id: InstanceSetId,
        instances: &[MeshInstance],
    ) -> bool {
        let Some(set) = self.sets.get_mut(&id.0) else {
            log::warn!("update_instance_set: unknown {id:?}");
            return false;
        };
        if instances.len() > set.capacity {
            set.capacity = instances.len();
            set.buffer =
                instance_buffer::<DrawnInstance>(device, "mesh.instance_set", set.capacity);
            set.previous =
                instance_buffer::<Mat4>(device, "mesh.instance_set.previous", set.capacity);
        }
        let drawn: Vec<_> = instances.iter().map(MeshInstance::drawn).collect();
        queue.write_buffer(&set.buffer, 0, bytemuck::cast_slice(&drawn));
        let previous: Vec<_> = instances.iter().map(|i| i.previous).collect();
        queue.write_buffer(&set.previous, 0, bytemuck::cast_slice(&previous));
        set.count = instances.len() as u32;
        if device
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        {
            set.traced.clear();
            set.traced.extend(instances.iter().map(MeshInstance::drawn));
        }
        let mesh = meshes.map.get(&set.mesh);
        if mesh.is_none() {
            log::warn!("instance set: unknown {:?}", set.mesh);
        }
        set.bounds = mesh.and_then(|m| m.bounds.around(instances.iter().map(|i| &i.model)));
        self.uploaded = false;
        true
    }

    /// Free the instances of `id`. Returns `false` for an unknown set.
    pub fn remove_set(&mut self, id: InstanceSetId) -> bool {
        self.uploaded = false;
        self.sets.remove(&id.0).is_some()
    }

    /// Draw the instances of `id` in this flush, each once or as `indirect` says.
    pub fn push_set(&mut self, id: InstanceSetId, indirect: Option<Indirect>) {
        // With its validation on, wgpu 30 draws the first record even for a count of 0.
        if indirect.as_ref().is_some_and(|i| i.count == 0) {
            return;
        }
        self.set_draws.push(SetDraw { id, indirect });
        self.uploaded = false;
    }

    /// The runs of the queued instance sets whose material blends like `transparent` says,
    /// in the order they were queued, as the camera at `eye` with `view`, the shadow `areas`
    /// and the `faces` of the shadow cubes have to draw them. Each comes with how near it is,
    /// see `upload`.
    fn set_runs(
        &self,
        transparent: bool,
        (eye, view): ([f32; 3], &Frustum),
        (areas, faces): (&[ShadowArea], &[Frustum]),
    ) -> Vec<(Run, u32)> {
        let whole = crate::transform::identity();
        let run = |draw: &SetDraw| {
            let set = self.sets.get(&draw.id.0).filter(|set| set.count > 0)?;
            let material = self.materials.get(set.material.0 as usize)?;
            if (material.blend == MaterialBlend::Transparent) != transparent {
                return None;
            }
            // The box around the set stands for all its instances, where it is known and the
            // vertex stage moves them by a known distance; else the set is drawn everywhere.
            // So is one drawn indirectly: which meshes its instances are, only the GPU knows.
            let set_bounds = set.bounds.filter(|_| draw.indirect.is_none());
            let bounds = set_bounds.zip(material.vertex_reach);
            let areas = match (material.shadow.is_some(), bounds) {
                (false, _) => 0,
                (true, Some((bounds, reach))) => {
                    casters::areas_to_draw(areas, &whole, &bounds, reach)
                }
                (true, None) => u8::MAX,
            };
            let sees =
                |view: &Frustum| bounds.is_none_or(|(b, reach)| view.sees(&whole, &b, reach));
            let faces = faces.iter().enumerate().filter(|(_, face)| sees(face));
            let faces = faces.fold(0, |bits, (i, _)| bits | 1 << i);
            let near = set_bounds.filter(|_| self.depth_tested);
            let near = near.map_or(0, |b| b.distance_squared(&whole, eye).to_bits());
            let run = Run {
                key: (set.material, set.texture.map(|t| t.0), set.mesh),
                texture: set.texture,
                instances: 0..set.count,
                set: Some(SetRun {
                    id: draw.id,
                    areas,
                    in_view: sees(view),
                    faces,
                }),
                indirect: draw.indirect.clone(),
            };
            Some((run, near))
        };
        self.set_draws.iter().filter_map(run).collect()
    }

    /// Sort the queued instances and upload them, once per flush: the shadow passes and the
    /// scene pass read the same buffer. `areas` are the directional light's, if shadows are
    /// drawn in this flush.
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        (eye, view_proj): ([f32; 3], &Mat4),
        meshes: &MeshRegistry,
        (areas, faces): (&[ShadowArea], &[Mat4]),
    ) {
        if self.uploaded {
            return;
        }
        self.uploaded = true;
        // Group by material, texture and mesh so each binds once per group. With a depth test
        // the nearest group of a material comes first, and within a group the nearest
        // instance where the material asks for that: the test then spares the fragment stage,
        // and the target, what is hidden behind it. Without one the order decides what shows,
        // so it stays as it is.
        let depth_tested = self.depth_tested;
        let nearness = |mesh: MeshId, model: &Mat4| {
            let bounds = meshes.map.get(&mesh).filter(|_| depth_tested);
            bounds.map_or(0, |m| m.bounds.distance_squared(model, eye).to_bits())
        };
        let materials = &self.materials;
        let sorted = |id: MaterialId| depth_tested && materials[id.0 as usize].sort_instances;
        order_solid(&mut self.solid, sorted, |d| {
            nearness(d.mesh, &d.instance.model)
        });
        // Farthest first, by the middle of the instance's mesh: the origin says little about a
        // mesh modelled away from it, as the panes of one house or patches of water are.
        let distance = |d: &Draw| {
            let bounds = meshes.map.get(&d.mesh).map(|m| m.bounds);
            let bounds = bounds.unwrap_or(Bounds {
                center: [0.0; 3],
                half: [0.0; 3],
            });
            bounds.center_distance_squared(&d.instance.model, eye)
        };
        // A squared distance is not negative, so its bits order as it does.
        self.transparent
            .sort_by_cached_key(|d| std::cmp::Reverse(distance(d).to_bits()));
        self.flat.clear(self.tracks_motion);
        let view = Frustum::new(view_proj);
        let flat = &mut self.flat;
        let batched = collect_runs(self.solid.iter(), &self.previous, flat)
            .into_iter()
            .map(|run| {
                let near = nearness(run.key.2, flat.model(run.instances.start as usize));
                (run, near)
            });
        let mut solid: Vec<_> = batched.collect();
        let faces: Vec<_> = faces.iter().map(Frustum::new).collect();
        solid.extend(self.set_runs(false, (eye, &view), (areas, &faces)));
        solid.sort_by_key(|(run, near)| (run.key.0, *near));
        self.runs = solid.into_iter().map(|(run, _)| run).collect();
        let transparent = collect_runs(self.transparent.iter(), &self.previous, &mut self.flat);
        self.runs.extend(transparent);
        // Sets are not sorted with the instances behind them: they draw after those, in the
        // order they were queued.
        let sets = self.set_runs(true, (eye, &view), (areas, &faces));
        self.runs.extend(sets.into_iter().map(|(run, _)| run));
        let needed = self.areas_to_draw(meshes, areas);
        self.area_runs = (0..areas.len())
            .map(|i| {
                let before = self.flat.len();
                let runs = runs_of_area(&self.runs, &needed, 1 << i, &mut self.flat);
                log::trace!("shadow area {i}: {} instances", self.flat.len() - before);
                runs
            })
            .collect();
        let before = self.flat.len();
        let materials = &self.materials;
        // A vertex stage that moves vertices by an unknown distance may bring any instance
        // into view.
        let reach = |material: MaterialId, mesh: MeshId| {
            let reach = materials[material.0 as usize].vertex_reach?;
            Some((meshes.map.get(&mesh)?.bounds, reach))
        };
        let camera = (&view, |set: &SetRun| set.in_view);
        self.view_runs = runs_in_view(&self.runs, reach, camera, &mut self.flat);
        log::trace!(
            "in view: {} of {} runs, {} instances copied",
            self.view_runs.len(),
            self.runs.len(),
            self.flat.len() - before
        );
        // Each face of a point light's shadow cube is a view of its own, a quarter turn wide
        // and as deep as the light reaches. Most of a scene is out of a light's reach: that
        // is sorted out once for the six faces.
        let before = self.flat.len();
        self.face_runs.clear();
        for (cube, faces) in faces.chunks(6).enumerate() {
            let first = cube * 6;
            let reached = (&Frustum::within_reach(faces), |set: &SetRun| {
                set.faces >> first & 0x3f != 0
            });
            let reached = runs_in_view(&self.runs, reach, reached, &mut self.flat);
            for (i, face) in faces.iter().enumerate() {
                let face = (face, |set: &SetRun| set.faces & (1 << (first + i)) != 0);
                self.face_runs
                    .push(runs_in_view(&reached, reach, face, &mut self.flat));
            }
        }
        log::trace!(
            "shadow cube faces: {}, {} instances copied",
            faces.len(),
            self.flat.len() - before
        );
        if self.flat.len() > self.capacity {
            self.capacity = self.flat.len().next_power_of_two();
            self.instance_vb =
                instance_buffer::<DrawnInstance>(device, "mesh.instances", self.capacity);
            self.previous_vb = instance_buffer::<Mat4>(device, "mesh.previous", self.capacity);
        }
        queue.write_buffer(&self.instance_vb, 0, bytemuck::cast_slice(&self.flat.drawn));
        if self.flat.tracks_motion {
            queue.write_buffer(
                &self.previous_vb,
                0,
                bytemuck::cast_slice(&self.flat.previous),
            );
        }
    }

    /// Which of `areas` have to draw each of the queued instances, see
    /// [`casters::areas_to_draw`].
    fn areas_to_draw(&self, meshes: &MeshRegistry, areas: &[ShadowArea]) -> Vec<u8> {
        if areas.is_empty() {
            return Vec::new();
        }
        let with_movers = casters::areas_with_movers(areas);
        // One entry for each instance in `flat`, which the runs do not follow in order.
        let mut needed = vec![0; self.flat.len()];
        // The instances of a set are not in `flat`: its run says which areas draw it.
        for run in self.runs.iter().filter(|run| run.set.is_none()) {
            let (material, _, id) = run.key;
            let material = &self.materials[material.0 as usize];
            let mesh = meshes.map.get(&id).filter(|_| material.shadow.is_some());
            let range = run.instances.start as usize..run.instances.end as usize;
            for (need, drawn) in needed[range.clone()]
                .iter_mut()
                .zip(&self.flat.drawn[range])
            {
                *need = match (mesh, material.vertex_reach) {
                    (Some(mesh), Some(reach)) => {
                        casters::areas_to_draw(areas, &drawn.model, &mesh.bounds, reach)
                    }
                    (Some(_), None) => u8::MAX,
                    (None, _) => 0,
                } & with_movers;
            }
        }
        needed
    }

    /// Draw `runs` into `pass`, with each material's pipeline for `stage`.
    fn record(
        &self,
        device: &wgpu::Device,
        pass: &mut wgpu::RenderPass<'_>,
        registries: Registries<'_>,
        runs: &[Run],
        stage: Stage<'_>,
    ) {
        let is_motion = matches!(stage, Stage::Motion(_));
        pass.set_vertex_buffer(1, self.instance_vb.slice(..));
        if is_motion {
            pass.set_vertex_buffer(2, self.previous_vb.slice(..));
        }
        // The set whose buffer holds the instances; `None` for the batcher's own.
        let mut bound_set = None;
        let mut bound = None;
        let mut bound_texture = None;
        let mut bound_maps = None;
        for run in runs {
            let (material, _, id) = run.key;
            let m = &self.materials[material.0 as usize];
            let Some(p) = m.pipeline(stage) else {
                continue;
            };
            // A shadow pipeline has a texture group only where its `fs_shadow` may read it.
            let is_colour = matches!(stage, Stage::Colour(_));
            if bound != Some(material) {
                pass.set_pipeline(p);
                bound = Some(material);
                if let Some(own) = m.own_textures.as_ref().filter(|_| is_colour) {
                    pass.set_bind_group(3, &own.group, &[]);
                    bound_maps = None;
                }
            }
            // Depth only, as the shadow pipeline is.
            let is_shadow = matches!(stage, Stage::Shadow | Stage::Prepass);
            if m.textured && (is_colour || is_shadow && m.shadow_textured) {
                let texture = run.texture.unwrap_or(registries.textures.white());
                if bound_texture != Some(texture) {
                    pass.set_bind_group(2, registries.textures.bind_group(texture), &[]);
                    bound_texture = Some(texture);
                }
                let maps = match (is_colour, m.surface_mapped, m.normal_mapped) {
                    (false, ..) => None,
                    (true, true, _) => Some(Maps::Of(texture)),
                    (true, false, true) => {
                        Some(Maps::Normal(registries.textures.normal_map_of(texture)))
                    }
                    (true, false, false) => None,
                };
                if let Some(maps) = maps.filter(|maps| bound_maps != Some(*maps)) {
                    match maps {
                        Maps::Normal(id) => {
                            pass.set_bind_group(3, registries.textures.bind_group(id), &[]);
                        }
                        Maps::Of(texture) => {
                            let group = registries.textures.maps_bind_group(device, texture);
                            pass.set_bind_group(3, &group, &[]);
                        }
                    }
                    bound_maps = Some(maps);
                }
            }
            let Some(mesh) = registries.meshes.map.get(&id) else {
                continue;
            };
            let set = run.set.map(|set| set.id);
            if set != bound_set {
                let (instances, previous) = match set {
                    Some(id) => match self.sets.get(&id.0) {
                        Some(set) => (&set.buffer, &set.previous),
                        None => continue,
                    },
                    None => (&self.instance_vb, &self.previous_vb),
                };
                pass.set_vertex_buffer(1, instances.slice(..));
                if is_motion {
                    pass.set_vertex_buffer(2, previous.slice(..));
                }
                bound_set = set;
            }
            pass.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
            pass.set_index_buffer(mesh.index_buf.slice(..), mesh.index_format);
            match &run.indirect {
                Some(i) => pass.multi_draw_indexed_indirect(&i.records, 0, i.count),
                None => pass.draw_indexed(0..mesh.index_count, 0, run.instances.clone()),
            }
        }
    }

    /// Draw the queued shadow casters into the shadow maps of `binds.passes` but the kept ones,
    /// clearing each first unless it holds other casters of this frame.
    pub fn draw_shadows(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registries: Registries<'_>,
        encoder: &mut wgpu::CommandEncoder,
        binds: ShadowBinds<'_>,
    ) {
        let ShadowBinds {
            passes,
            areas,
            scene,
            state,
            eye,
            view_proj,
            timer,
        } = binds;
        if self.is_empty() || passes.is_empty() {
            return;
        }
        // The passes after those of the areas are the faces of the shadow cubes.
        let faces = passes.iter().skip(areas.len()).map(|pass| pass.view_proj);
        let faces: Vec<Mat4> = faces.collect();
        let meshes = registries.meshes;
        self.upload(device, queue, (eye, &view_proj), meshes, (areas, &faces));
        for (i, target) in passes.iter().enumerate().filter(|(_, pass)| !pass.kept) {
            let load = state.load();
            let mut pass = crate::shadow::begin_pass(encoder, "shadow.pass", target, load, timer);
            pass.set_bind_group(0, &target.camera, &[]);
            pass.set_bind_group(1, scene, &[]);
            // All of them, should the instances have been sorted out for other maps.
            let picked = match i.checked_sub(areas.len()) {
                None => self.area_runs.get(i),
                Some(face) => self.face_runs.get(face),
            };
            let runs = picked.unwrap_or(&self.runs);
            self.record(device, &mut pass, registries, runs, Stage::Shadow);
        }
    }

    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        registries: Registries<'_>,
        encoder: &mut wgpu::CommandEncoder,
        targets: &Targets<'_>,
        binds: MeshBinds<'_>,
    ) {
        if self.is_empty() {
            return;
        }
        let meshes = registries.meshes;
        self.upload(
            device,
            queue,
            (binds.eye, &binds.view_proj),
            meshes,
            (&[], &[]),
        );
        let stage = Stage::Colour(binds.format);

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("mesh.pass"),
            color_attachments: &[Some(targets.color_attachment(wgpu::LoadOp::Load))],
            depth_stencil_attachment: targets.depth_attachment(wgpu::LoadOp::Load),
            occlusion_query_set: None,
            timestamp_writes: binds.timer.writes("mesh.pass"),
            multiview_mask: None,
        });
        pass.set_bind_group(0, binds.camera, &[]);
        pass.set_bind_group(1, binds.scene, &[]);
        self.record(device, &mut pass, registries, &self.view_runs, stage);
    }

    /// Draw all queued instances into `pass`, whose groups 0 and 1 the caller has bound, with
    /// the pipelines for `format`: for views the camera's culling does not cover.
    pub fn record_all(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        pass: &mut wgpu::RenderPass<'_>,
        registries: Registries<'_>,
        (eye, view_proj): ([f32; 3], &Mat4),
        format: wgpu::TextureFormat,
    ) {
        if self.is_empty() {
            return;
        }
        self.upload(
            device,
            queue,
            (eye, view_proj),
            registries.meshes,
            (&[], &[]),
        );
        self.record(device, pass, registries, &self.runs, Stage::Colour(format));
    }

    /// Draw the instances in the camera's view but the transparent ones into `pass`, the depth
    /// prepass of the ambient occlusion, whose groups 0 and 1 the caller has bound.
    pub fn draw_prepass(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        pass: &mut wgpu::RenderPass<'_>,
        registries: Registries<'_>,
        (eye, view_proj): ([f32; 3], &Mat4),
    ) {
        if self.is_empty() {
            return;
        }
        self.upload(
            device,
            queue,
            (eye, view_proj),
            registries.meshes,
            (&[], &[]),
        );
        self.record(device, pass, registries, &self.view_runs, Stage::Prepass);
    }

    /// Draw what the last [`Self::draw`] drew of the opaque instances into the motion
    /// vectors; see [`crate::motion::Motion`].
    pub fn draw_motion(
        &self,
        device: &wgpu::Device,
        registries: Registries<'_>,
        encoder: &mut wgpu::CommandEncoder,
        motion: &crate::motion::Motion,
        timer: &PassTimer,
    ) {
        if self.is_empty() {
            return;
        }
        let Some((mut pass, pipeline)) = motion.begin_meshes(encoder, timer) else {
            return;
        };
        self.record(
            device,
            &mut pass,
            registries,
            &self.view_runs,
            Stage::Motion(pipeline),
        );
    }

    /// Take the queued draws that sample `texture` out of the queue. Returns how many.
    pub fn remove_draws_of(&mut self, texture: TextureId) -> usize {
        let before = self.solid.len() + self.transparent.len() + self.set_draws.len();
        self.solid.retain(|d| d.texture != Some(texture));
        self.transparent.retain(|d| d.texture != Some(texture));
        let sets = &self.sets;
        self.set_draws.retain(|draw| {
            sets.get(&draw.id.0)
                .is_none_or(|set| set.texture != Some(texture))
        });
        self.uploaded = false;
        before - self.solid.len() - self.transparent.len() - self.set_draws.len()
    }

    /// Whether the frames from now on draw motion vectors, so the instances' `previous` has
    /// to reach the GPU. Takes effect with the next upload.
    pub fn set_tracks_motion(&mut self, on: bool) {
        if self.tracks_motion != on {
            self.tracks_motion = on;
            self.uploaded = false;
        }
    }

    pub fn clear(&mut self) {
        self.solid.clear();
        self.transparent.clear();
        self.previous.clear();
        self.set_draws.clear();
        self.uploaded = false;
    }

    /// No instances queued since the last [`Self::clear`].
    pub fn is_empty(&self) -> bool {
        self.solid.is_empty() && self.transparent.is_empty() && self.set_draws.is_empty()
    }

    /// The queued instances that are not transparent, with their meshes: what the light probes
    /// trace rays against. Those of instance sets are there on a device that traces them, but
    /// for sets drawn indirectly, whose meshes only the GPU knows.
    pub fn traced(&self) -> impl Iterator<Item = (MeshId, &DrawnInstance)> {
        let solid = |set: &&InstanceSet| {
            let material = self.materials.get(set.material.0 as usize);
            material.is_some_and(|m| m.blend != MaterialBlend::Transparent)
        };
        let direct = self.set_draws.iter().filter(|draw| draw.indirect.is_none());
        let sets = direct.filter_map(|draw| self.sets.get(&draw.id.0));
        let sets = sets.filter(solid);
        let drawn = self.solid.iter().map(|d| (d.mesh, &d.instance));
        drawn.chain(sets.flat_map(|set| set.traced.iter().map(move |i| (set.mesh, i))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A draw of `mesh` at depth `z`, which is also its nearness.
    fn draw(material: u32, mesh: u32, z: f32) -> Draw {
        let model = crate::transform::translation([0.0, 0.0, z]);
        Draw {
            material: MaterialId(material),
            mesh: MeshId(mesh),
            texture: None,
            instance: MeshInstance::new(model, [1.0; 4]).drawn(),
            previous: u32::MAX,
        }
    }

    #[test]
    fn instances_sort_nearest_first_only_where_the_material_asks() {
        let order = |sorted: u32| {
            let mut solid = vec![
                draw(1, 7, 3.0),
                draw(0, 7, 9.0),
                draw(1, 7, 1.0),
                draw(0, 7, 4.0),
                draw(1, 7, 2.0),
            ];
            let near = |d: &Draw| d.instance.model[3][2] as u32;
            order_solid(&mut solid, |m| m.0 == sorted, near);
            let seen = solid.iter().map(|d| (d.material.0, d.instance.model[3][2]));
            seen.collect::<Vec<_>>()
        };
        // Material 1 sorts, material 0 keeps the order it was queued in.
        let sorted = [(0, 9.0), (0, 4.0), (1, 1.0), (1, 2.0), (1, 3.0)];
        assert_eq!(order(1), sorted);
        // No material sorts: grouped, each in the order it was queued in.
        let queued = [(0, 9.0), (0, 4.0), (1, 3.0), (1, 1.0), (1, 2.0)];
        assert_eq!(order(99), queued);
    }

    #[test]
    fn the_scene_pass_draws_only_the_instances_in_view() {
        let bounds = Bounds {
            center: [0.0; 3],
            half: [0.5; 3],
        };
        let mut camera = crate::Camera3D::new(1.0);
        (camera.eye, camera.target) = ([0.0; 3], [0.0, 0.0, -1.0]);
        let view = Frustum::new(&crate::Camera::view_proj(&camera));

        // Material 0 and 1 leave vertices where they are, 2 moves them by who knows how much;
        // mesh 9 is not known.
        let reach = |material: MaterialId, mesh: MeshId| {
            (material.0 < 2 && mesh.0 < 9).then_some((bounds, 0.0))
        };
        let (ahead, behind) = (-10.0, 10.0);
        let mut draws = [
            draw(0, 7, ahead),
            draw(0, 7, ahead),
            draw(0, 8, behind),
            draw(1, 7, ahead),
            draw(1, 7, behind),
            draw(1, 7, ahead),
            draw(2, 7, behind),
            draw(0, 9, behind),
        ];
        // Each moved by one along z since the frame before.
        let mut previous = Vec::new();
        for (i, d) in draws.iter_mut().enumerate() {
            d.previous = i as u32;
            previous.push(crate::transform::translation([
                0.0,
                0.0,
                d.instance.model[3][2] + 1.0,
            ]));
        }
        let mut flat = Flat::default();
        flat.clear(true);
        let runs = collect_runs(draws.iter(), &previous, &mut flat);
        let seen = runs_in_view(&runs, reach, (&view, |_: &SetRun| true), &mut flat);

        let ranges: Vec<_> = seen
            .iter()
            .map(|run| (run.key.0.0, run.instances.clone()))
            .collect();
        // All in view: the run as it is. None: no run. Some: copies after what was there.
        // Unknown reach or mesh: the run as it is.
        assert_eq!(ranges, [(0, 0..2), (1, 8..10), (2, 6..7), (0, 7..8)]);
        assert_eq!(flat.len(), 10);
        assert!(flat.drawn[8..].iter().all(|i| i.model[3][2] == ahead));
        // Each copy keeps where its instance was the frame before.
        assert_eq!(flat.previous.len(), flat.len());
        for (drawn, previous) in flat.drawn.iter().zip(&flat.previous) {
            assert_eq!(previous[3][2], drawn.model[3][2] + 1.0);
        }
    }
}
