use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextureId(pub u32);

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

pub struct Texture {
    pub size: [u32; 2],
    pub(crate) bind_group: wgpu::BindGroup,
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    pub(crate) wrap: TextureWrap,
    /// Debug label, reapplied when the bind group is rebuilt for a new wrap mode.
    pub(crate) label: Option<String>,
}

pub(crate) struct TextureRegistry {
    map: HashMap<TextureId, Texture>,
    next: u32,
    pub(crate) layout: wgpu::BindGroupLayout,
    /// One sampler per [`TextureWrap`], indexed by [`TextureWrap::index`].
    samplers: [wgpu::Sampler; 3],
    white: TextureId,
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

        let samplers = TextureWrap::ALL.map(|wrap| {
            let mode = wrap.address_mode();
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("sprite.sampler"),
                address_mode_u: mode,
                address_mode_v: mode,
                address_mode_w: mode,
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            })
        });

        let mut me = Self {
            map: HashMap::new(),
            next: 1,
            layout,
            samplers,
            white: TextureId(0),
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

    /// Drop a texture; `false` if there is none under `id` or it is the shared white one.
    pub fn remove(&mut self, id: TextureId) -> bool {
        id != self.white && self.map.remove(&id).is_some()
    }

    /// Switch `id` to `wrap` by rebuilding its bind group with the matching sampler. Returns
    /// `false` for an unknown id.
    pub fn set_wrap(&mut self, device: &wgpu::Device, id: TextureId, wrap: TextureWrap) -> bool {
        let Some(tex) = self.map.get(&id) else {
            return false;
        };
        if tex.wrap != wrap {
            let bind_group = self.create_bind_group(device, &tex.view, wrap, tex.label.as_deref());
            let tex = self.map.get_mut(&id).expect("checked above");
            tex.bind_group = bind_group;
            tex.wrap = wrap;
        }
        true
    }

    fn create_bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        wrap: TextureWrap,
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
                    resource: wgpu::BindingResource::Sampler(&self.samplers[wrap.index()]),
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
    ) -> Result<TextureId> {
        let path = path.as_ref();
        let img = image::open(path).with_context(|| format!("loading {}", path.display()))?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        check_rgba_upload(device, w, h, rgba.len())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("loading {}", path.display()))?;
        Ok(self.create_from_rgba(
            device,
            queue,
            w,
            h,
            rgba.as_raw(),
            path.file_name().and_then(|s| s.to_str()),
        ))
    }

    /// Decode an encoded image (PNG) held in memory and upload it.
    pub fn load_bytes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bytes: &[u8],
        label: Option<&str>,
    ) -> Result<TextureId> {
        let img = image::load_from_memory(bytes)
            .with_context(|| format!("decoding {}", label.unwrap_or("image")))?;
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        check_rgba_upload(device, w, h, rgba.len())
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("decoding {}", label.unwrap_or("image")))?;
        Ok(self.create_from_rgba(device, queue, w, h, rgba.as_raw(), label))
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

        let wrap = self.map.get(&id).map(|t| t.wrap).unwrap_or_default();
        let new_id = self.create_from_rgba(device, queue, width, height, rgba, label);
        // Keep the wrap mode across hot-reloads.
        self.set_wrap(device, new_id, wrap);
        if let Some(new_tex) = self.map.remove(&new_id) {
            self.map.insert(id, new_tex);
        }
    }

    /// Overwrite the pixels of `id` in place. `rgba` must hold exactly `width * height * 4`
    /// bytes for the texture's current size. Returns `false` (and writes nothing) for an
    /// unknown id or a size mismatch.
    pub fn write_rgba(&self, queue: &wgpu::Queue, id: TextureId, rgba: &[u8]) -> bool {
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
        let bind_group = self.create_bind_group(device, &view, TextureWrap::Clamp, label);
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
                label: label.map(str::to_owned),
            },
        );
        id
    }

    /// Put `texture` in the place of the one under `id`, which keeps its wrap mode; draws of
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
        let (wrap, label) = (old.wrap, old.label.clone());
        let bind_group = self.create_bind_group(device, &view, wrap, label.as_deref());
        let size = [texture.width(), texture.height()];
        let new = Texture {
            size,
            bind_group,
            texture,
            view,
            wrap,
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
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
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
    }
}
