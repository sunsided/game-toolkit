use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextureId(pub u32);

/// Layers of pictures of one size in one texture, for a material's own textures; see
/// [`crate::Graphics::create_texture_array`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextureArrayId(pub u32);

/// What a texture shows for UVs outside `0..1`. Set per texture with
/// [`crate::Graphics::set_texture_wrap`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextureWrap {
    /// Repeat the edge texels (default). Right for sprites and atlas regions, which sample up
    /// to their edges and would bleed in the opposite edge with wrapping.
    #[default]
    Clamp,
    /// Tile the texture: a UV of `2.5` samples the same texel as `0.5`.
    Repeat,
    /// Tile, mirroring every other repetition so the seams match.
    MirrorRepeat,
}

impl TextureWrap {
    const ALL: [Self; 3] = [Self::Clamp, Self::Repeat, Self::MirrorRepeat];

    fn address_mode(self) -> wgpu::AddressMode {
        match self {
            Self::Clamp => wgpu::AddressMode::ClampToEdge,
            Self::Repeat => wgpu::AddressMode::Repeat,
            Self::MirrorRepeat => wgpu::AddressMode::MirrorRepeat,
        }
    }

    /// Position in [`TextureWrap::ALL`] and the registry's sampler array.
    fn index(self) -> usize {
        match self {
            Self::Clamp => 0,
            Self::Repeat => 1,
            Self::MirrorRepeat => 2,
        }
    }
}

/// How a texture is sampled where its texels and the pixels of the picture differ in size. Set
/// per texture with [`crate::Graphics::set_texture_filter`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextureFilter {
    /// The nearest texel (default): crisp squares, right for pixel art.
    #[default]
    Nearest,
    /// A blend of the four texels around: smooth when drawn larger, for pictures, gradients
    /// and textures that are drawn about as large as they are (a scene view, a UI image).
    Linear,
    /// [`Self::Linear`], and smaller copies of the texture (mipmaps) where it is drawn
    /// smaller, also at a slant (anisotropic): for the surfaces of a 3D scene, which else
    /// flicker in the distance. The copies take a third more memory and are made when this
    /// is set, for textures the toolkit made itself (loaded, or from RGBA pixels); one
    /// registered from outside uses the levels it comes with.
    Smooth,
}

impl TextureFilter {
    const ALL: [Self; 3] = [Self::Nearest, Self::Linear, Self::Smooth];

    /// Position in [`TextureFilter::ALL`] and the registry's sampler array.
    fn index(self) -> usize {
        match self {
            Self::Nearest => 0,
            Self::Linear => 1,
            Self::Smooth => 2,
        }
    }
}

/// Halves a level of a texture into the next: each texel the mean of the four it covers,
/// weighted by their alpha so that see-through texels do not tint the edges of what is not.
const MIP_WGSL: &str = "
@group(0) @binding(0) var source: texture_2d<f32>;

@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fs_main(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let last = vec2<i32>(textureDimensions(source)) - 1;
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 4; i++) {
        let texel = min(vec2<i32>(at.xy) * 2 + vec2<i32>(i & 1, i >> 1), last);
        let c = textureLoad(source, texel, 0);
        sum += vec4<f32>(c.rgb * c.a, c.a);
    }
    return vec4<f32>(sum.rgb / max(sum.a, 1e-6), sum.a * 0.25);
}
";

/// What the textures the registry makes are used for: drawn, written, and copied into one with
/// smaller levels.
const OWN_USAGES: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::COPY_DST)
    .union(wgpu::TextureUsages::COPY_SRC);

/// The format of the textures the registry makes from RGBA pixels that are colours.
const RGBA_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// The format of those it makes from RGBA pixels that are values (a normal map): they are
/// sampled, blended and scaled down as stored.
const LINEAR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Whether the registry makes textures of `format` itself.
fn is_own_format(format: wgpu::TextureFormat) -> bool {
    format == RGBA_FORMAT || format == LINEAR_FORMAT
}

pub struct Texture {
    pub size: [u32; 2],
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    pub(crate) wrap: TextureWrap,
    pub(crate) filter: TextureFilter,
    /// Debug label, reapplied when the bind group is rebuilt for a new wrap mode.
    pub(crate) label: Option<String>,
}

pub(crate) struct TextureRegistry {
    map: HashMap<TextureId, Texture>,
    next: u32,
    pub(crate) layout: wgpu::BindGroupLayout,
    /// A sampler for each [`TextureFilter`] and [`TextureWrap`], indexed by their `index`.
    samplers: [[wgpu::Sampler; 3]; 3],
    /// Draws a level of a texture into the next, made when the first texture asks for them:
    /// one for [`RGBA_FORMAT`], one for [`LINEAR_FORMAT`].
    mip_pipelines: [OnceLock<wgpu::RenderPipeline>; 2],
    white: TextureId,
    /// The normal map that tilts nothing, made for the first material with a normal map.
    flat: Option<TextureId>,
    /// The normal map of a texture; see [`Self::set_normal_map`].
    normal_maps: HashMap<TextureId, TextureId>,
    /// The surface map of a texture; see [`Self::set_surface_map`].
    surface_maps: HashMap<TextureId, TextureId>,
    /// Group 3 of a material with a surface map: the normal map and the surface map, each
    /// with its sampler.
    pub(crate) maps_layout: wgpu::BindGroupLayout,
    /// The texture arrays, as the materials bind them.
    arrays: HashMap<TextureArrayId, wgpu::TextureView>,
    /// The number of the next texture array; never reused.
    next_array: u32,
    /// The group-3 bind group of each texture drawn with such a material, made on first use,
    /// with the bind groups of the two maps it was made from: when either map changes (a new
    /// pairing, wrap, filter or hot reload gives it a new bind group), it is made again.
    maps_groups: Mutex<HashMap<TextureId, MapsGroup>>,
}

/// A cached group-3 bind group; see [`TextureRegistry::maps_groups`].
struct MapsGroup {
    /// The bind groups of the normal map and the surface map it was made from.
    from: [wgpu::BindGroup; 2],
    group: wgpu::BindGroup,
}

impl TextureRegistry {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sprite.texture_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let maps_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mesh.maps_bgl"),
            entries: &[0, 2]
                .map(|first| {
                    [
                        wgpu::BindGroupLayoutEntry {
                            binding: first,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: first + 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                    ]
                })
                .concat(),
        });

        let samplers = TextureFilter::ALL.map(|filter| {
            let (texels, levels, anisotropy) = match filter {
                TextureFilter::Nearest => (
                    wgpu::FilterMode::Nearest,
                    wgpu::MipmapFilterMode::Nearest,
                    1,
                ),
                TextureFilter::Linear => {
                    (wgpu::FilterMode::Linear, wgpu::MipmapFilterMode::Nearest, 1)
                }
                // wgpu lowers the anisotropy to what the device can do.
                TextureFilter::Smooth => {
                    (wgpu::FilterMode::Linear, wgpu::MipmapFilterMode::Linear, 16)
                }
            };
            // A texture keeps the smaller levels it got for `Smooth`: the other filters must
            // not read them.
            let smallest = if filter == TextureFilter::Smooth {
                32.0
            } else {
                0.0
            };
            TextureWrap::ALL.map(|wrap| {
                let mode = wrap.address_mode();
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("sprite.sampler"),
                    address_mode_u: mode,
                    address_mode_v: mode,
                    address_mode_w: mode,
                    mag_filter: texels,
                    min_filter: texels,
                    mipmap_filter: levels,
                    lod_max_clamp: smallest,
                    anisotropy_clamp: anisotropy,
                    ..Default::default()
                })
            })
        });

        let mut me = Self {
            map: HashMap::new(),
            next: 1,
            layout,
            samplers,
            mip_pipelines: [OnceLock::new(), OnceLock::new()],
            white: TextureId(0),
            flat: None,
            normal_maps: HashMap::new(),
            surface_maps: HashMap::new(),
            maps_layout,
            maps_groups: Mutex::default(),
            arrays: HashMap::new(),
            next_array: 0,
        };
        me.white = me.create_from_rgba(device, queue, 1, 1, &[255, 255, 255, 255], Some("white"));
        me
    }

    pub fn white(&self) -> TextureId {
        self.white
    }

    pub fn bind_group(&self, id: TextureId) -> &wgpu::BindGroup {
        &self
            .map
            .get(&id)
            .unwrap_or_else(|| self.map.get(&self.white).expect("white texture"))
            .bind_group
    }

    pub fn get(&self, id: TextureId) -> Option<&Texture> {
        self.map.get(&id)
    }

    /// Make the flat normal map, if there is none yet.
    pub fn ensure_flat_normal_map(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.flat.is_none() {
            let flat = self.create_from_rgba_as(
                (device, queue),
                [1, 1],
                &[128, 128, 255, 255],
                Some("flat"),
                true,
            );
            self.flat = Some(flat);
        }
    }

    /// Pair `texture` with `normal_map`, for materials that read one; `None` unpairs it.
    pub fn set_normal_map(&mut self, texture: TextureId, normal_map: Option<TextureId>) {
        let map = normal_map.and_then(|map| self.map.get(&map));
        if map.is_some_and(|map| map.texture.format().has_srgb_suffix()) {
            log::warn!(
                "the normal map of texture {} is a colour texture: its values are decoded as \
                 sRGB and tilt the normals wrongly; load it with one of the `_linear` functions",
                texture.0
            );
        }
        match normal_map {
            Some(map) => self.normal_maps.insert(texture, map),
            None => self.normal_maps.remove(&texture),
        };
    }

    /// Pair `texture` with `surface_map`, for materials that read one; `None` unpairs it.
    pub fn set_surface_map(&mut self, texture: TextureId, surface_map: Option<TextureId>) {
        let map = surface_map.and_then(|map| self.map.get(&map));
        if map.is_some_and(|map| map.texture.format().has_srgb_suffix()) {
            log::warn!(
                "the surface map of texture {} is a colour texture: its values are decoded as \
                 sRGB and come out too dark; load it with one of the `_linear` functions",
                texture.0
            );
        }
        match surface_map {
            Some(map) => self.surface_maps.insert(texture, map),
            None => self.surface_maps.remove(&texture),
        };
    }

    /// The surface map drawn with `texture`: its own, else white (the factors alone).
    fn surface_map_of(&self, texture: TextureId) -> TextureId {
        self.surface_maps
            .get(&texture)
            .copied()
            .unwrap_or(self.white)
    }

    /// Group 3 of a material with a surface map, for draws with `texture`: its normal map and
    /// its surface map.
    pub fn maps_bind_group(&self, device: &wgpu::Device, texture: TextureId) -> wgpu::BindGroup {
        let maps = [self.normal_map_of(texture), self.surface_map_of(texture)]
            .map(|id| self.map.get(&id).unwrap_or_else(|| &self.map[&self.white]));
        let from = maps.map(|m| m.bind_group.clone());
        let mut groups = self
            .maps_groups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = groups.get(&texture).filter(|c| c.from == from) {
            return cached.group.clone();
        }
        let sampler = |m: &Texture| &self.samplers[m.filter.index()][m.wrap.index()];
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mesh.maps"),
            layout: &self.maps_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&maps[0].view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler(maps[0])),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&maps[1].view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(sampler(maps[1])),
                },
            ],
        });
        groups.insert(
            texture,
            MapsGroup {
                from,
                group: group.clone(),
            },
        );
        group
    }

    /// The normal map drawn with `texture`: its own, else the flat one.
    pub fn normal_map_of(&self, texture: TextureId) -> TextureId {
        let own = self.normal_maps.get(&texture).copied();
        own.or(self.flat).unwrap_or(self.white)
    }

    /// Drop a texture; `false` if there is none under `id` or it is one of the shared ones.
    /// What it was paired with as or with a normal map falls back to the flat one.
    pub fn remove(&mut self, id: TextureId) -> bool {
        if id == self.white || Some(id) == self.flat {
            return false;
        }
        self.normal_maps
            .retain(|texture, map| *texture != id && *map != id);
        self.surface_maps
            .retain(|texture, map| *texture != id && *map != id);
        self.maps_groups
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        self.map.remove(&id).is_some()
    }

    /// Switch `id` to `wrap` by rebuilding its bind group with the matching sampler. Returns
    /// `false` for an unknown id.
    pub fn set_wrap(&mut self, device: &wgpu::Device, id: TextureId, wrap: TextureWrap) -> bool {
        let Some(tex) = self.map.get(&id) else {
            return false;
        };
        if tex.wrap != wrap {
            let sampling = (wrap, tex.filter);
            let bind_group =
                self.create_bind_group(device, &tex.view, sampling, tex.label.as_deref());
            let tex = self.map.get_mut(&id).expect("checked above");
            tex.bind_group = bind_group;
            tex.wrap = wrap;
        }
        true
    }

    /// Switch `id` to `filter`, with the smaller levels [`TextureFilter::Smooth`] reads if
    /// the texture can have them. Returns `false` for an unknown id.
    pub fn set_filter(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: TextureId,
        filter: TextureFilter,
    ) -> bool {
        let Some(tex) = self.map.get(&id) else {
            return false;
        };
        if tex.filter == filter {
            return true;
        }
        let with_levels = (filter == TextureFilter::Smooth)
            .then(|| self.with_levels(device, queue, &tex.texture, tex.label.as_deref()))
            .flatten();
        let view = with_levels.as_ref().map_or(&tex.view, |(_, view)| view);
        let sampling = (tex.wrap, filter);
        let bind_group = self.create_bind_group(device, view, sampling, tex.label.as_deref());
        let tex = self.map.get_mut(&id).expect("checked above");
        if let Some((texture, view)) = with_levels {
            (tex.texture, tex.view) = (texture, view);
        }
        tex.bind_group = bind_group;
        tex.filter = filter;
        true
    }

    /// A copy of `texture` with all its smaller levels, if it is one of the registry's own
    /// that has none yet.
    fn with_levels(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        label: Option<&str>,
    ) -> Option<(wgpu::Texture, wgpu::TextureView)> {
        let (width, height) = (texture.width(), texture.height());
        let is_own = is_own_format(texture.format())
            && texture.usage().contains(wgpu::TextureUsages::COPY_SRC);
        if !is_own || texture.mip_level_count() > 1 || width.max(height) < 2 {
            return None;
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let leveled = device.create_texture(&wgpu::TextureDescriptor {
            label,
            size,
            mip_level_count: size.max_mips(wgpu::TextureDimension::D2),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: texture.format(),
            usage: OWN_USAGES | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_texture(texture.as_image_copy(), leveled.as_image_copy(), size);
        queue.submit([encoder.finish()]);
        self.fill_levels(device, queue, &leveled);
        let view = leveled.create_view(&wgpu::TextureViewDescriptor::default());
        Some((leveled, view))
    }

    /// Make a texture of `layers` RGBA8 pictures of `width` x `height`, with all its smaller
    /// levels, as colours or, with `linear`, as values. Errs when a layer's bytes do not fit
    /// the size, or the size or the number of layers is beyond the device.
    pub fn create_array(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        [width, height]: [u32; 2],
        layers: &[&[u8]],
        (label, linear): (Option<&str>, bool),
    ) -> Result<TextureArrayId> {
        let name = label.unwrap_or("texture array");
        anyhow::ensure!(!layers.is_empty(), "{name}: no layers");
        for (i, layer) in layers.iter().enumerate() {
            check_rgba_upload(device, width, height, layer.len())
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("{name}: layer {i}"))?;
        }
        let count = array_layers(layers.len() as u32);
        let most = device.limits().max_texture_array_layers;
        anyhow::ensure!(
            count <= most,
            "{name}: {} layers, the device takes {most}",
            layers.len()
        );
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: count,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label,
            size,
            mip_level_count: size.max_mips(wgpu::TextureDimension::D2),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if linear { LINEAR_FORMAT } else { RGBA_FORMAT },
            usage: OWN_USAGES | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        for (z, layer) in layers.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: z as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                layer,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * width),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    depth_or_array_layers: 1,
                    ..size
                },
            );
        }
        self.fill_levels(device, queue, &texture);
        let id = TextureArrayId(self.next_array);
        self.next_array += 1;
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        self.arrays.insert(id, view);
        Ok(id)
    }

    /// The view of texture array `id`, if it exists.
    pub fn array(&self, id: TextureArrayId) -> Option<&wgpu::TextureView> {
        self.arrays.get(&id)
    }

    /// Drop texture array `id`; `false` if it was unknown. Materials that bind it keep it until
    /// they are given others.
    pub fn remove_array(&mut self, id: TextureArrayId) -> bool {
        self.arrays.remove(&id).is_some()
    }

    /// Draw each level of `texture` after the first from the one before it, in each layer.
    fn fill_levels(&self, device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) {
        let format = texture.format();
        let pipeline = self.mip_pipelines[usize::from(format == LINEAR_FORMAT)].get_or_init(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("texture.mips"),
                source: wgpu::ShaderSource::Wgsl(MIP_WGSL.into()),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("texture.mips"),
                bind_group_layouts: &[Some(&self.layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("texture.mips"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(format.into())],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        let level = |i: u32, layer: u32| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: i,
                mip_level_count: Some(1),
                base_array_layer: layer,
                array_layer_count: Some(1),
                ..Default::default()
            })
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let levels = 1..texture.mip_level_count();
        let layers = 0..texture.depth_or_array_layers();
        for (layer, i) in layers.flat_map(|layer| levels.clone().map(move |i| (layer, i))) {
            let sampling = (TextureWrap::Clamp, TextureFilter::Nearest);
            let source = self.create_bind_group(device, &level(i - 1, layer), sampling, None);
            let target = level(i, layer);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("texture.mips"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &source, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
    }

    fn create_bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        (wrap, filter): (TextureWrap, TextureFilter),
        label: Option<&str>,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(
                        &self.samplers[filter.index()][wrap.index()],
                    ),
                },
            ],
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_file(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: impl AsRef<Path>,
        linear: bool,
    ) -> Result<TextureId> {
        let path = path.as_ref();
        let img = image::open(path).with_context(|| format!("loading {}", path.display()))?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        check_rgba_upload(device, w, h, rgba.len())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("loading {}", path.display()))?;
        Ok(self.create_from_rgba_as(
            (device, queue),
            [w, h],
            rgba.as_raw(),
            path.file_name().and_then(|s| s.to_str()),
            linear,
        ))
    }

    /// Decode an encoded image (PNG) held in memory and upload it, as colours or, with
    /// `linear`, as values.
    pub fn load_bytes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bytes: &[u8],
        label: Option<&str>,
        linear: bool,
    ) -> Result<TextureId> {
        let img = image::load_from_memory(bytes)
            .with_context(|| format!("decoding {}", label.unwrap_or("image")))?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        check_rgba_upload(device, w, h, rgba.len())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("decoding {}", label.unwrap_or("image")))?;
        Ok(self.create_from_rgba_as((device, queue), [w, h], rgba.as_raw(), label, linear))
    }

    /// Replace the contents of `id` with a freshly decoded copy of `path`. Keeps the same
    /// `TextureId` so anything already holding it stays valid.
    pub fn reload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: TextureId,
        path: impl AsRef<Path>,
    ) -> Result<()> {
        let path = path.as_ref();
        let img = image::open(path).with_context(|| format!("reloading {}", path.display()))?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        check_rgba_upload(device, w, h, rgba.len())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("reloading {}", path.display()))?;
        self.replace(
            device,
            queue,
            id,
            w,
            h,
            rgba.as_raw(),
            path.file_name().and_then(|s| s.to_str()),
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn replace(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: TextureId,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: Option<&str>,
    ) {
        // Without this, an invalid upload would yield the white fallback and move it to `id`.
        if let Err(e) = check_rgba_upload(device, width, height, rgba.len()) {
            log::error!(
                "replace texture {}: {e}; keeping the old contents",
                label.unwrap_or("?")
            );
            return;
        }

        let old = self.map.get(&id);
        let (wrap, filter) = old.map(|t| (t.wrap, t.filter)).unwrap_or_default();
        let linear = old.is_some_and(|t| t.texture.format() == LINEAR_FORMAT);
        let new_id =
            self.create_from_rgba_as((device, queue), [width, height], rgba, label, linear);
        // Keep the wrap mode, the filter and the kind of pixels across hot-reloads.
        self.set_wrap(device, new_id, wrap);
        self.set_filter(device, queue, new_id, filter);
        if let Some(new_tex) = self.map.remove(&new_id) {
            self.map.insert(id, new_tex);
        }
    }

    /// Overwrite the pixels of `id` in place. `rgba` must hold exactly `width * height * 4`
    /// bytes for the texture's current size. Returns `false` (and writes nothing) for an
    /// unknown id or a size mismatch.
    pub fn write_rgba(
        &self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        id: TextureId,
        rgba: &[u8],
    ) -> bool {
        let Some(tex) = self.map.get(&id) else {
            return false;
        };
        // A texture registered from outside may not be writable or 4 bytes per texel.
        if !tex.texture.usage().contains(wgpu::TextureUsages::COPY_DST)
            || tex.texture.format().block_copy_size(None) != Some(4)
        {
            return false;
        }
        let [width, height] = tex.size;
        // u64 so the expected size cannot wrap on 32-bit targets (wasm32).
        if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
            return false;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        // The smaller levels are copies of the pixels just replaced.
        let draws = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let has_levels = tex.texture.mip_level_count() > 1 && tex.texture.usage().contains(draws);
        if has_levels && is_own_format(tex.texture.format()) {
            self.fill_levels(device, queue, &tex.texture);
        }
        true
    }

    /// Adopt a texture created elsewhere, drawn through `view`.
    pub fn register(
        &mut self,
        device: &wgpu::Device,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
        label: Option<&str>,
    ) -> TextureId {
        let sampling = (TextureWrap::Clamp, TextureFilter::Nearest);
        let bind_group = self.create_bind_group(device, &view, sampling, label);
        let id = TextureId(self.next);
        self.next += 1;
        self.map.insert(
            id,
            Texture {
                size: [texture.width(), texture.height()],
                bind_group,
                texture,
                view,
                wrap: TextureWrap::Clamp,
                filter: TextureFilter::Nearest,
                label: label.map(str::to_owned),
            },
        );
        id
    }

    /// Put `texture` in the place of the one under `id`, which keeps its wrap and filter; draws of
    /// `id` show the new one from then on. Nothing for an unknown id.
    pub fn exchange(
        &mut self,
        device: &wgpu::Device,
        id: TextureId,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    ) {
        let Some(old) = self.map.get(&id) else {
            return;
        };
        let (wrap, filter, label) = (old.wrap, old.filter, old.label.clone());
        let bind_group = self.create_bind_group(device, &view, (wrap, filter), label.as_deref());
        let size = [texture.width(), texture.height()];
        let new = Texture {
            size,
            bind_group,
            texture,
            view,
            wrap,
            filter,
            label,
        };
        self.map.insert(id, new);
    }

    /// Upload `width` x `height` tightly packed RGBA8 (sRGB) pixels as a new texture.
    ///
    /// Invalid input (a zero side, a side above the device's `max_texture_dimension_2d`, or
    /// `rgba.len() != width * height * 4`) is logged and yields the [`white`](Self::white)
    /// fallback instead of a wgpu validation error.
    pub fn create_from_rgba(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: Option<&str>,
    ) -> TextureId {
        self.create_from_rgba_as((device, queue), [width, height], rgba, label, false)
    }

    /// [`Self::create_from_rgba`], with `linear` for pixels that are values, not colours:
    /// they are then sampled as stored.
    pub fn create_from_rgba_as(
        &mut self,
        (device, queue): (&wgpu::Device, &wgpu::Queue),
        [width, height]: [u32; 2],
        rgba: &[u8],
        label: Option<&str>,
        linear: bool,
    ) -> TextureId {
        if let Err(e) = check_rgba_upload(device, width, height, rgba.len()) {
            log::error!("create texture {}: {e}; using white", label.unwrap_or("?"));
            return self.white;
        }

        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if linear { LINEAR_FORMAT } else { RGBA_FORMAT },
            usage: OWN_USAGES,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.register(device, texture, view, label)
    }
}

/// Check an RGBA8 upload against `device`'s limits; see [`validate_rgba_upload`].
/// The layers of a texture array that holds `layers` pictures: one more where the GL backend
/// (WebGL2) would take a texture of that many for something else, a single picture (2D) or six
/// times as many (cubes).
fn array_layers(layers: u32) -> u32 {
    if layers == 1 || layers.is_multiple_of(6) {
        layers + 1
    } else {
        layers
    }
}

fn check_rgba_upload(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    len: usize,
) -> Result<(), String> {
    validate_rgba_upload(width, height, len, device.limits().max_texture_dimension_2d)
}

/// Whether a `width` x `height` RGBA8 upload of `len` bytes makes a valid 2D texture: both
/// sides in `1..=max_side` and exactly `width * height * 4` bytes. The error says which rule
/// failed.
fn validate_rgba_upload(width: u32, height: u32, len: usize, max_side: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err(format!("zero-sized texture {width}x{height}"));
    }

    if width > max_side || height > max_side {
        return Err(format!(
            "texture {width}x{height} exceeds the device limit of {max_side} per side"
        ));
    }

    // u64 so the expected size cannot wrap on 32-bit targets (wasm32).
    let expected = u64::from(width) * u64::from(height) * 4;
    if len as u64 != expected {
        return Err(format!(
            "texture {width}x{height} needs {expected} bytes of RGBA, got {len}"
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A texture array never has as many layers as GL takes for a 2D texture or for cubes.
    #[test]
    fn texture_arrays_keep_clear_of_the_layer_counts_of_other_kinds() {
        assert_eq!([1, 2, 5, 6, 7, 12].map(array_layers), [2, 2, 5, 7, 7, 13]);
    }

    /// Each invalid shape is rejected and a well-formed upload passes.
    #[test]
    fn validate_rgba_upload_rejects_bad_shapes() {
        assert!(validate_rgba_upload(2, 2, 16, 8).is_ok());
        assert!(validate_rgba_upload(8, 8, 256, 8).is_ok());
        assert!(validate_rgba_upload(0, 2, 0, 8).is_err());
        assert!(validate_rgba_upload(2, 0, 0, 8).is_err());
        assert!(validate_rgba_upload(9, 1, 36, 8).is_err());
        assert!(validate_rgba_upload(1, 9, 36, 8).is_err());
        assert!(validate_rgba_upload(2, 2, 15, 8).is_err());
        assert!(validate_rgba_upload(2, 2, 17, 8).is_err());
    }

    #[test]
    fn index_matches_position_in_all() {
        for (i, wrap) in TextureWrap::ALL.into_iter().enumerate() {
            assert_eq!(wrap.index(), i);
        }
        for (i, filter) in TextureFilter::ALL.into_iter().enumerate() {
            assert_eq!(filter.index(), i);
        }
    }
}
