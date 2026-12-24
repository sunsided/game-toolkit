//! Settings [`Graphics::new`](crate::Graphics::new) creates the device and surface with.

use std::fmt;

use crate::canvas::{ScaleFilter, ScaleMode};
use crate::color::Color;

/// Called with the adapter and the device descriptor the toolkit is about to request, after
/// it has merged its own limits and features with [`GraphicsConfig::required_limits`] and
/// [`GraphicsConfig::required_features`]. Change the descriptor to request more (or less)
/// once you have looked at what the adapter offers, e.g. `adapter.features()`.
///
/// Whatever the hook asks for is passed to `request_device` as is, without the clear
/// "missing limit" error the config fields get.
///
/// A closure can capture runtime settings (a user's quality preset, a command-line flag):
///
/// ```
/// # use std::sync::Arc;
/// # use game_toolkit_gfx::{DeviceHook, wgpu};
/// let want_f16 = true; // e.g. from a settings file
/// let hook: DeviceHook = Arc::new(move |adapter, desc| {
///     if want_f16 && adapter.features().contains(wgpu::Features::SHADER_F16) {
///         desc.required_features |= wgpu::Features::SHADER_F16;
///     }
/// });
/// ```
pub type DeviceHook =
    std::sync::Arc<dyn Fn(&wgpu::Adapter, &mut wgpu::DeviceDescriptor<'_>) + Send + Sync>;

/// Makes the wgpu instance in place of the toolkit, from the descriptor it built
/// ([`GraphicsConfig::backends`] already applied). For libraries that must create the
/// instance themselves, e.g. with extra Vulkan instance extensions (DLSS through
/// `dlss_wgpu::create_instance`). Replaces the toolkit's WebGPU-to-WebGL2 fallback on the web.
pub type InstanceFactory =
    std::sync::Arc<dyn Fn(wgpu::InstanceDescriptor) -> wgpu::Instance + Send + Sync>;

/// Makes the device and queue in place of `adapter.request_device`, from the final
/// descriptor (after the [`DeviceHook`]). For libraries that must open the device
/// themselves, e.g. with extra Vulkan device extensions (DLSS through
/// `dlss_wgpu::request_device`). An error fails `Graphics::new` like a failed
/// `request_device`.
pub type DeviceFactory = std::sync::Arc<
    dyn Fn(
            &wgpu::Adapter,
            &wgpu::DeviceDescriptor<'_>,
        ) -> anyhow::Result<(wgpu::Device, wgpu::Queue)>
        + Send
        + Sync,
>;

/// Settings for [`Graphics::new`](crate::Graphics::new).
///
/// Make it with `GraphicsConfig::default()` and the `with_*` setters, or assign its fields; it
/// is `#[non_exhaustive]`, so fields added in later releases don't break your call site. Games
/// usually set these through `AppConfig`, which forwards them.
#[derive(Clone)]
#[non_exhaustive]
pub struct GraphicsConfig {
    pub vsync: bool,
    /// How many frames the CPU may queue ahead of the display: the surface's
    /// `desired_maximum_frame_latency`. `2` (default) keeps input latency low; `3` lets the
    /// GPU keep working while the compositor holds swapchain images, which helps on hybrid
    /// laptops whose display GPU is not the one rendering (PRIME), at the cost of a frame
    /// of latency. wgpu clamps it to what the surface supports.
    pub frame_latency: u32,
    /// Depth attachment format, `None` for none. See `AppConfig::depth_format`.
    pub depth_format: Option<wgpu::TextureFormat>,
    /// MSAA sample count; `1` disables MSAA.
    pub msaa_samples: u32,
    /// Draw meshes into a floating-point HDR target with bloom and an ACES tonemap. See
    /// `AppConfig::hdr`.
    pub hdr: bool,
    /// Reversed-Z scene depth: 1 at the near plane, 0 at the far plane. See
    /// `AppConfig::reversed_z`.
    pub reversed_z: bool,
    /// Which GPU to ask for when there are several. Default
    /// `PowerPreference::HighPerformance`, usually the discrete one.
    ///
    /// Some browser and driver combinations on dual-GPU laptops can't present from the
    /// discrete GPU: the canvas stays black and the device is lost (see
    /// [`Graphics::take_device_lost`](crate::Graphics::take_device_lost)). `LowPower` or
    /// WebGL2 through [`Self::backends`] avoids that.
    pub power_preference: wgpu::PowerPreference,
    /// Graphics APIs wgpu may use. Default: `BROWSER_WEBGPU | GL` on the web
    /// (WebGPU, or WebGL2 where there is no WebGPU adapter), `PRIMARY` (Vulkan, Metal,
    /// DX12) natively. [`Graphics::new`](crate::Graphics::new) fails when none of them has an
    /// adapter.
    ///
    /// A game that doesn't need WebGPU can ask for WebGL2, which has no compute shaders (and
    /// so no `vector` drawing). The value applies to every platform, so keep the native
    /// default:
    ///
    /// ```
    /// # use game_toolkit_gfx::{GraphicsConfig, wgpu};
    /// let config = GraphicsConfig::default();
    /// ```
    pub backends: wgpu::Backends,
    /// Device limits the game needs beyond the toolkit's own. `None` (default) requires only
    /// what the toolkit needs: `Limits::downlevel_defaults()` (`Limits::default()` with the
    /// `vector` feature, `downlevel_webgl2_defaults()` on WebGL2). On every backend but WebGL2
    /// the toolkit also asks for `Limits::default()` (the WebGPU guarantees) as far as the
    /// adapter has them, so most adapters already give e.g. 8 storage buffers per stage.
    ///
    /// Your own passes ([`CustomPass`](crate::CustomPass), compute) are bound by these device
    /// limits. The first ones to hit are usually `max_storage_buffers_per_shader_stage` and
    /// `max_storage_buffer_binding_size`; going over panics natively when the pipeline is
    /// created. To be sure of a limit, require it here. With `Some(limits)`, each limit is the
    /// better of the two, so set only the fields you raise on top of a base:
    /// `Some(wgpu::Limits { max_storage_buffers_per_shader_stage: 8,
    /// ..wgpu::Limits::downlevel_defaults() })`.
    ///
    /// If the adapter can't provide a limit, [`Graphics::new`](crate::Graphics::new) fails
    /// with a [`DeviceRequirementsError`] naming it.
    pub required_limits: Option<wgpu::Limits>,
    /// Optional device features the game needs (`SHADER_F16`, `TIMESTAMP_QUERY`, ...).
    /// Default `Features::empty()`. Missing ones fail init with a [`DeviceRequirementsError`].
    pub required_features: wgpu::Features,
    /// Device limits the game would like but can do without. Each is requested up to what the
    /// adapter offers and never fails init; read what you got from
    /// `Graphics::device().limits()`. `None` (default) asks for nothing extra. E.g. `Some(Limits
    /// { max_storage_buffers_per_shader_stage: 8, ..Limits::downlevel_defaults() })` gets 8 on
    /// WebGPU and native, and whatever WebGL2 has there.
    pub preferred_limits: Option<wgpu::Limits>,
    /// Device features the game would like but can do without: the ones the adapter has are
    /// enabled, the others skipped. Check `Graphics::device().features()`.
    pub preferred_features: wgpu::Features,
    /// What to do when the adapter lacks a [`Self::required_limits`] or
    /// [`Self::required_features`] entry. `false` (default): [`Graphics::new`](crate::Graphics::new)
    /// fails with a [`DeviceRequirementsError`]. `true`: create the device without them and
    /// report the error through `Graphics::unmet_requirements()`, so the game can start and
    /// explain itself (e.g. a "WebGPU required" screen on WebGL2).
    pub continue_without_requirements: bool,
    /// The token that lets the device use wgpu's `EXPERIMENTAL_*` features, e.g.
    /// `EXPERIMENTAL_MESH_SHADER`. It goes to `DeviceDescriptor::experimental_features` as is.
    /// Default `ExperimentalFeatures::disabled()`.
    ///
    /// The game makes the token with `unsafe { wgpu::ExperimentalFeatures::enabled() }`, so the
    /// game, not the toolkit, accepts wgpu's terms for these features. Without the token, required
    /// experimental features count as missing (a [`DeviceRequirementsError`], or the
    /// `continue_without_requirements` fallback), and the toolkit drops preferred ones.
    ///
    /// Every `Limits` preset sets the limits of these features to 0, so when one is required or
    /// preferred and the adapter has it, its limits follow the adapter:
    /// - `EXPERIMENTAL_MESH_SHADER`: the mesh-shader limits (`max_task_workgroups_per_dimension`,
    ///   `max_mesh_output_vertices`, ...).
    /// - `EXPERIMENTAL_RAY_QUERY` or `EXPERIMENTAL_RAY_TRACING_PIPELINES`: the
    ///   acceleration-structure limits (`max_tlas_instance_count`, `max_blas_primitive_count`,
    ///   `max_acceleration_structures_per_shader_stage`, ...).
    /// - `EXPERIMENTAL_RAY_TRACING_PIPELINES`: `max_ray_dispatch_count` and
    ///   `max_ray_recursion_depth`.
    pub experimental_features: wgpu::ExperimentalFeatures,
    /// Last look at the device request before it is sent; see [`DeviceHook`].
    pub device_hook: Option<DeviceHook>,
    /// Creates the wgpu instance instead of the toolkit; see [`InstanceFactory`].
    pub instance_factory: Option<InstanceFactory>,
    /// Creates the device and queue instead of `request_device`; see [`DeviceFactory`].
    pub device_factory: Option<DeviceFactory>,
    /// Draw into a fixed-size canvas of `(width, height)` pixels (e.g. `(320, 180)`) and
    /// scale it onto the window with [`Self::scale_mode`], for crisp pixel art. `None`
    /// (default) draws straight into the window.
    ///
    /// With a canvas, everything the painter draws (sprites, shapes, text, tilemaps, vector
    /// art, 3D meshes) lands in it; [`Graphics::size`](crate::Graphics::size) and the
    /// cameras report the canvas size, and the toolkit's input reports the mouse and touches
    /// in canvas pixels. [`Graphics::window_size`](crate::Graphics::window_size) and
    /// `Frame::view` still give the window.
    pub virtual_resolution: Option<(u32, u32)>,
    /// Render into a canvas of `window / pixel_scale` pixels that tracks the window as it
    /// resizes, scaled back up with [`Self::scale_mode`]: crisp pixels that keep the same size
    /// on screen while the view grows and shrinks with the window. `1` (default) draws straight
    /// into the window. Unlike a fixed [`Self::virtual_resolution`], the canvas follows the
    /// window; if both are set, `pixel_scale` wins and `virtual_resolution` is ignored.
    pub pixel_scale: u32,
    /// How the canvas is scaled onto the window; default [`ScaleMode::Integer`].
    pub scale_mode: ScaleMode,
    /// Filter for scaling the canvas; default [`ScaleFilter::Nearest`].
    pub scale_filter: ScaleFilter,
    /// Colour around the canvas; default black.
    pub border_color: Color,
}

impl GraphicsConfig {
    /// Sets [`Self::device_hook`]: `hook` edits the device request; see [`DeviceHook`].
    #[must_use]
    pub fn with_device_hook(
        mut self,
        hook: impl Fn(&wgpu::Adapter, &mut wgpu::DeviceDescriptor<'_>) + Send + Sync + 'static,
    ) -> Self {
        self.device_hook = Some(std::sync::Arc::new(hook));
        self
    }

    /// Sets [`Self::instance_factory`]: `factory` makes the wgpu instance; see
    /// [`InstanceFactory`].
    #[must_use]
    pub fn with_instance_factory(
        mut self,
        factory: impl Fn(wgpu::InstanceDescriptor) -> wgpu::Instance + Send + Sync + 'static,
    ) -> Self {
        self.instance_factory = Some(std::sync::Arc::new(factory));
        self
    }

    /// Sets [`Self::device_factory`]: `factory` opens the device; see [`DeviceFactory`].
    #[must_use]
    pub fn with_device_factory(
        mut self,
        factory: impl Fn(
            &wgpu::Adapter,
            &wgpu::DeviceDescriptor<'_>,
        ) -> anyhow::Result<(wgpu::Device, wgpu::Queue)>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.device_factory = Some(std::sync::Arc::new(factory));
        self
    }
}

crate::with_setters!(GraphicsConfig {
    with_vsync(vsync): bool,
    with_frame_latency(frame_latency): u32,
    with_depth_format(depth_format): Some(wgpu::TextureFormat),
    with_msaa_samples(msaa_samples): u32,
    with_hdr(hdr): bool,
    with_reversed_z(reversed_z): bool,
    with_power_preference(power_preference): wgpu::PowerPreference,
    with_backends(backends): wgpu::Backends,
    with_required_limits(required_limits): Some(wgpu::Limits),
    with_required_features(required_features): wgpu::Features,
    with_preferred_limits(preferred_limits): Some(wgpu::Limits),
    with_preferred_features(preferred_features): wgpu::Features,
    with_continue_without_requirements(continue_without_requirements): bool,
    with_experimental_features(experimental_features): wgpu::ExperimentalFeatures,
    with_virtual_resolution(virtual_resolution): Some((u32, u32)),
    with_pixel_scale(pixel_scale): u32,
    with_scale_mode(scale_mode): ScaleMode,
    with_scale_filter(scale_filter): ScaleFilter,
    with_border_color(border_color): Color,
});

impl Default for GraphicsConfig {
    fn default() -> Self {
        Self {
            vsync: true,
            frame_latency: 2,
            depth_format: None,
            msaa_samples: 1,
            hdr: false,
            reversed_z: false,
            power_preference: wgpu::PowerPreference::HighPerformance,
            backends: if cfg!(target_arch = "wasm32") {
                wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
            } else {
                wgpu::Backends::PRIMARY
            },
            required_limits: None,
            required_features: wgpu::Features::empty(),
            preferred_limits: None,
            preferred_features: wgpu::Features::empty(),
            continue_without_requirements: false,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            device_hook: None,
            instance_factory: None,
            device_factory: None,
            virtual_resolution: None,
            pixel_scale: 1,
            scale_mode: ScaleMode::Integer,
            scale_filter: ScaleFilter::Nearest,
            border_color: Color::BLACK,
        }
    }
}

impl fmt::Debug for GraphicsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GraphicsConfig")
            .field("vsync", &self.vsync)
            .field("frame_latency", &self.frame_latency)
            .field("depth_format", &self.depth_format)
            .field("msaa_samples", &self.msaa_samples)
            .field("hdr", &self.hdr)
            .field("reversed_z", &self.reversed_z)
            .field("power_preference", &self.power_preference)
            .field("backends", &self.backends)
            .field("required_limits", &self.required_limits)
            .field("required_features", &self.required_features)
            .field("preferred_limits", &self.preferred_limits)
            .field("preferred_features", &self.preferred_features)
            .field(
                "continue_without_requirements",
                &self.continue_without_requirements,
            )
            .field("experimental_features", &self.experimental_features)
            .field("device_hook", &self.device_hook.is_some())
            .field("instance_factory", &self.instance_factory.is_some())
            .field("device_factory", &self.device_factory.is_some())
            .field("virtual_resolution", &self.virtual_resolution)
            .field("pixel_scale", &self.pixel_scale)
            .field("scale_mode", &self.scale_mode)
            .field("scale_filter", &self.scale_filter)
            .field("border_color", &self.border_color)
            .finish()
    }
}

/// One device limit the adapter can't provide.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MissingLimit {
    /// The `wgpu::Limits` field, e.g. `max_storage_buffers_per_shader_stage`.
    pub name: &'static str,
    pub requested: u64,
    pub available: u64,
}

/// The adapter can't provide the limits or features the game asked for in
/// [`GraphicsConfig`]. Returned (inside the `anyhow::Error`) by
/// [`Graphics::new`](crate::Graphics::new); `downcast_ref` it to tell it apart from other init
/// failures.
///
/// WebGL2 (the web fallback when the browser has no WebGPU) has no compute shaders and much
/// lower limits, so a game that requires compute fails here there. To show a "WebGPU
/// required" screen instead, set `continue_without_requirements` and check
/// `Graphics::unmet_requirements()`, or ask with `preferred_limits` and check
/// [`Graphics::supports_compute`](crate::Graphics::supports_compute) and
/// `ctx.gfx.device().limits()` in `Game::init`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceRequirementsError {
    /// The adapter's name, as wgpu reports it.
    pub adapter: String,
    pub backend: wgpu::Backend,
    pub missing_limits: Vec<MissingLimit>,
    pub missing_features: wgpu::Features,
}

impl fmt::Display for DeviceRequirementsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "adapter {:?} ({:?}) can't provide the requested device",
            self.adapter, self.backend
        )?;
        if !self.missing_features.is_empty() {
            write!(f, "; missing features: {:?}", self.missing_features)?;
        }
        if self
            .missing_features
            .intersects(wgpu::Features::all_experimental_mask())
        {
            write!(
                f,
                " (experimental features also need `experimental_features`)"
            )?;
        }
        for m in &self.missing_limits {
            write!(
                f,
                "; limit {}: requested {}, available {}",
                m.name, m.requested, m.available
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for DeviceRequirementsError {}

/// The limits the toolkit itself needs on `backend`.
pub(crate) fn toolkit_limits(backend: wgpu::Backend) -> wgpu::Limits {
    // WebGL2 can't meet even the downlevel limits (and has no compute, so no vello).
    // Otherwise vello needs the standard (non-downlevel) limits; bump them when it's on.
    if backend == wgpu::Backend::Gl {
        wgpu::Limits::downlevel_webgl2_defaults()
    } else if cfg!(feature = "vector") {
        wgpu::Limits::default()
    } else {
        wgpu::Limits::downlevel_defaults()
    }
}

/// Merge the toolkit's limits for `backend` with the game's, and the features likewise.
/// Texture dimensions follow the adapter (as before: the toolkit asks for the largest the
/// adapter supports) unless the game asked for more. On every backend but GL the toolkit also
/// prefers `Limits::default()` (the WebGPU guarantees). Preferred limits and features are
/// clamped to the adapter, so they never make the request fail; required ones are added as
/// asked when `with_required` is set. `adapter_features` is what [`usable_features`] returns,
/// so experimental features need [`GraphicsConfig::experimental_features`]. With mesh shaders
/// or ray tracing granted, their limits follow the adapter.
pub(crate) fn merged_requirements(
    config: &GraphicsConfig,
    backend: wgpu::Backend,
    adapter_limits: &wgpu::Limits,
    adapter_features: wgpu::Features,
    with_required: bool,
) -> (wgpu::Limits, wgpu::Features) {
    let mut limits = toolkit_limits(backend).using_resolution(adapter_limits.clone());
    let mut features = config.preferred_features & adapter_features;

    if backend != wgpu::Backend::Gl {
        // The WebGPU guarantees (e.g. 8 storage buffers per stage instead of 4), where the
        // adapter has them, so custom passes don't hit the downlevel floor.
        limits = prefer(limits, &wgpu::Limits::default(), adapter_limits);
    }
    if let Some(preferred) = &config.preferred_limits {
        limits = prefer(limits, preferred, adapter_limits);
    }
    if with_required {
        if let Some(extra) = &config.required_limits {
            limits = limits.or_better_values_from(extra);
        }
        features |= config.required_features;
    }

    (
        with_experimental_limits(limits, features & adapter_features, adapter_limits),
        features,
    )
}

/// Raise the limits of the granted experimental features to the adapter's values. Every
/// `Limits` preset sets them to 0, so without this a mesh pipeline or an acceleration structure
/// fails even with its feature on. `granted` holds the features both requested and offered.
fn with_experimental_limits(
    mut limits: wgpu::Limits,
    granted: wgpu::Features,
    adapter_limits: &wgpu::Limits,
) -> wgpu::Limits {
    let ray_query = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let ray_pipelines = wgpu::Features::EXPERIMENTAL_RAY_TRACING_PIPELINES;

    if granted.contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER) {
        limits = with_mesh_shader_limits(limits, adapter_limits);
    }

    if granted.intersects(ray_query | ray_pipelines) {
        let structures = limits
            .clone()
            .using_acceleration_structure_values(adapter_limits.clone());
        limits = limits.or_better_values_from(&structures);
    }

    if granted.contains(ray_pipelines) {
        let rays = wgpu::Limits {
            max_ray_dispatch_count: adapter_limits.max_ray_dispatch_count,
            max_ray_recursion_depth: adapter_limits.max_ray_recursion_depth,
            ..limits.clone()
        };
        limits = limits.or_better_values_from(&rays);
    }

    limits
}

/// Raise the mesh-shader limits in `limits` to the adapter's values. Every `Limits` preset
/// sets them to 0, so without this a mesh pipeline fails even with the feature on. A higher
/// value the game asked for stays, so a check against the adapter still reports it.
fn with_mesh_shader_limits(limits: wgpu::Limits, adapter_limits: &wgpu::Limits) -> wgpu::Limits {
    let a = adapter_limits;
    let mesh = wgpu::Limits {
        max_task_workgroup_total_count: a.max_task_workgroup_total_count,
        max_task_workgroups_per_dimension: a.max_task_workgroups_per_dimension,
        max_mesh_workgroup_total_count: a.max_mesh_workgroup_total_count,
        max_mesh_workgroups_per_dimension: a.max_mesh_workgroups_per_dimension,
        max_task_invocations_per_workgroup: a.max_task_invocations_per_workgroup,
        max_task_invocations_per_dimension: a.max_task_invocations_per_dimension,
        max_mesh_invocations_per_workgroup: a.max_mesh_invocations_per_workgroup,
        max_mesh_invocations_per_dimension: a.max_mesh_invocations_per_dimension,
        max_task_payload_size: a.max_task_payload_size,
        max_mesh_output_vertices: a.max_mesh_output_vertices,
        max_mesh_output_primitives: a.max_mesh_output_primitives,
        max_mesh_output_layers: a.max_mesh_output_layers,
        max_mesh_multiview_view_count: a.max_mesh_multiview_view_count,
        ..limits.clone()
    };
    limits.or_better_values_from(&mesh)
}

/// Raise `limits` towards `preferred`, but only as far as `adapter_limits` allows, so the
/// result never asks for more than the adapter offers where `limits` did not already.
fn prefer(
    limits: wgpu::Limits,
    preferred: &wgpu::Limits,
    adapter_limits: &wgpu::Limits,
) -> wgpu::Limits {
    limits.or_better_values_from(&preferred.clone().or_worse_values_from(adapter_limits))
}

/// The adapter's features a device can get. wgpu refuses experimental features without
/// [`GraphicsConfig::experimental_features`], so without the token they count as missing:
/// preferred ones are dropped, required ones fail [`check_requirements`].
pub(crate) fn usable_features(
    config: &GraphicsConfig,
    adapter_features: wgpu::Features,
) -> wgpu::Features {
    if config.experimental_features.is_enabled() {
        adapter_features
    } else {
        adapter_features - wgpu::Features::all_experimental_mask()
    }
}

/// Check `limits` and `features` against what the adapter offers.
pub(crate) fn check_requirements(
    adapter: &str,
    backend: wgpu::Backend,
    adapter_limits: &wgpu::Limits,
    adapter_features: wgpu::Features,
    limits: &wgpu::Limits,
    features: wgpu::Features,
) -> Result<(), DeviceRequirementsError> {
    let mut missing_limits = Vec::new();
    limits.check_limits_with_fail_fn(adapter_limits, false, |name, requested, available| {
        missing_limits.push(MissingLimit {
            name,
            requested,
            available,
        });
    });
    let missing_features = features - adapter_features;
    if missing_limits.is_empty() && missing_features.is_empty() {
        return Ok(());
    }
    Err(DeviceRequirementsError {
        adapter: adapter.to_owned(),
        backend,
        missing_limits,
        missing_features,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_limits_raise_only_what_they_ask_for() {
        let config = GraphicsConfig::default().with_required_limits(wgpu::Limits {
            max_storage_buffers_per_shader_stage: 8,
            ..wgpu::Limits::downlevel_defaults()
        });
        let adapter = wgpu::Limits::default();
        let (limits, _) = merged_requirements(
            &config,
            wgpu::Backend::Vulkan,
            &adapter,
            wgpu::Features::empty(),
            true,
        );
        assert_eq!(limits.max_storage_buffers_per_shader_stage, 8);
        let base = toolkit_limits(wgpu::Backend::Vulkan);
        assert_eq!(limits.max_bind_groups, base.max_bind_groups);
        // Texture sizes follow the adapter.
        assert_eq!(
            limits.max_texture_dimension_2d,
            adapter.max_texture_dimension_2d
        );
    }

    #[test]
    fn webgpu_defaults_are_preferred_up_to_the_adapter() {
        let config = GraphicsConfig::default();

        // A WebGPU-class adapter gets 8 storage buffers per stage, not the downlevel 4.
        let webgpu = wgpu::Limits::default();
        let (limits, _) = merged_requirements(
            &config,
            wgpu::Backend::Vulkan,
            &webgpu,
            wgpu::Features::empty(),
            true,
        );
        assert_eq!(limits.max_storage_buffers_per_shader_stage, 8);

        // An adapter below the WebGPU defaults gets what it has, above the toolkit's floor.
        let small = wgpu::Limits {
            max_storage_buffers_per_shader_stage: 6,
            ..wgpu::Limits::default()
        };
        let (limits, features) = merged_requirements(
            &config,
            wgpu::Backend::Vulkan,
            &small,
            wgpu::Features::empty(),
            true,
        );
        let floor = toolkit_limits(wgpu::Backend::Vulkan).max_storage_buffers_per_shader_stage;
        assert_eq!(limits.max_storage_buffers_per_shader_stage, floor.max(6));
        if floor <= 6 {
            // The preference alone never asks for more than the adapter has.
            assert!(
                check_requirements(
                    "t",
                    wgpu::Backend::Vulkan,
                    &small,
                    wgpu::Features::empty(),
                    &limits,
                    features
                )
                .is_ok()
            );
        }

        // GL stays at the WebGL2 limits even when the adapter could do more.
        let (limits, _) = merged_requirements(
            &config,
            wgpu::Backend::Gl,
            &webgpu,
            wgpu::Features::empty(),
            true,
        );
        assert_eq!(limits.max_storage_buffers_per_shader_stage, 0);
    }

    /// An adapter with mesh shaders and the limits a typical desktop GPU reports for them.
    fn mesh_adapter() -> (wgpu::Limits, wgpu::Features) {
        let limits = wgpu::Limits::default().using_recommended_minimum_mesh_shader_values();
        (limits, wgpu::Features::EXPERIMENTAL_MESH_SHADER)
    }

    /// An adapter with ray queries and ray-tracing pipelines and non-zero limits for both.
    fn ray_adapter() -> (wgpu::Limits, wgpu::Features) {
        let limits = wgpu::Limits {
            max_ray_dispatch_count: 1 << 30,
            max_ray_recursion_depth: 31,
            ..wgpu::Limits::default().using_acceleration_structure_values(wgpu::Limits {
                max_blas_primitive_count: 1 << 28,
                max_blas_geometry_count: 1 << 24,
                max_tlas_instance_count: 1 << 24,
                max_acceleration_structures_per_shader_stage: 16,
                max_buffers_and_acceleration_structures_per_shader_stage: 44,
                ..wgpu::Limits::default()
            })
        };
        let features = wgpu::Features::EXPERIMENTAL_RAY_QUERY
            | wgpu::Features::EXPERIMENTAL_RAY_TRACING_PIPELINES;
        (limits, features)
    }

    /// Ray queries raise the acceleration-structure limits, ray-tracing pipelines also the
    /// ray limits, and a higher value the game required stays.
    #[test]
    fn granted_ray_tracing_follows_the_adapter_limits() {
        let (adapter, adapter_features) = ray_adapter();
        let required = |features| {
            GraphicsConfig::default()
                .with_required_features(features)
                .with_required_limits(wgpu::Limits {
                    max_tlas_instance_count: 1 << 25,
                    ..wgpu::Limits::downlevel_defaults()
                })
        };
        let merge = |config: &GraphicsConfig| {
            merged_requirements(
                config,
                wgpu::Backend::Vulkan,
                &adapter,
                adapter_features,
                true,
            )
            .0
        };

        let limits = merge(&required(wgpu::Features::EXPERIMENTAL_RAY_QUERY));
        assert_eq!(
            limits.max_blas_primitive_count,
            adapter.max_blas_primitive_count
        );
        assert_eq!(
            limits.max_acceleration_structures_per_shader_stage,
            adapter.max_acceleration_structures_per_shader_stage
        );
        assert_eq!(
            limits.max_tlas_instance_count,
            1 << 25,
            "the game's value stays"
        );
        assert_eq!(limits.max_ray_dispatch_count, 0);

        let limits = merge(&required(
            wgpu::Features::EXPERIMENTAL_RAY_TRACING_PIPELINES,
        ));
        assert_eq!(
            limits.max_blas_geometry_count,
            adapter.max_blas_geometry_count
        );
        assert_eq!(
            limits.max_ray_dispatch_count,
            adapter.max_ray_dispatch_count
        );
        assert_eq!(
            limits.max_ray_recursion_depth,
            adapter.max_ray_recursion_depth
        );

        let limits = merge(&GraphicsConfig::default());
        assert_eq!(limits.max_tlas_instance_count, 0);
        assert_eq!(limits.max_ray_recursion_depth, 0);
    }

    #[test]
    fn granted_mesh_shaders_follow_the_adapter_limits() {
        let (adapter, adapter_features) = mesh_adapter();
        // The crate forbids unsafe code, so the test can't make the token. The required
        // path doesn't need it here: the token only matters to `request_device`.
        let config = GraphicsConfig::default()
            .with_required_features(wgpu::Features::EXPERIMENTAL_MESH_SHADER);
        let (limits, features) = merged_requirements(
            &config,
            wgpu::Backend::Vulkan,
            &adapter,
            adapter_features,
            true,
        );
        assert!(features.contains(wgpu::Features::EXPERIMENTAL_MESH_SHADER));
        assert_eq!(
            limits.max_mesh_output_vertices,
            adapter.max_mesh_output_vertices
        );
        assert_eq!(
            limits.max_task_workgroups_per_dimension,
            adapter.max_task_workgroups_per_dimension
        );
        assert!(
            check_requirements(
                "t",
                wgpu::Backend::Vulkan,
                &adapter,
                adapter_features,
                &limits,
                features
            )
            .is_ok()
        );

        // Without the feature the mesh-shader limits stay at 0.
        let (limits, _) = merged_requirements(
            &GraphicsConfig::default(),
            wgpu::Backend::Vulkan,
            &adapter,
            adapter_features,
            true,
        );
        assert_eq!(limits.max_mesh_output_vertices, 0);
    }

    #[test]
    fn preferred_experimental_features_need_the_token() {
        let (adapter, adapter_features) = mesh_adapter();
        let config = GraphicsConfig::default()
            .with_preferred_features(wgpu::Features::EXPERIMENTAL_MESH_SHADER);
        let (limits, features) = merged_requirements(
            &config,
            wgpu::Backend::Vulkan,
            &adapter,
            usable_features(&config, adapter_features),
            true,
        );
        assert!(features.is_empty());
        assert_eq!(limits.max_mesh_output_vertices, 0);
    }

    /// Without the token a required experimental feature is missing, also on an adapter
    /// that has it, so it reaches `DeviceRequirementsError` and the fallback.
    #[test]
    fn required_experimental_features_need_the_token() {
        let (adapter, adapter_features) = mesh_adapter();
        let config = GraphicsConfig::default()
            .with_required_features(wgpu::Features::EXPERIMENTAL_MESH_SHADER);
        let usable = usable_features(&config, adapter_features);
        let (limits, features) =
            merged_requirements(&config, wgpu::Backend::Vulkan, &adapter, usable, true);

        let err = check_requirements(
            "t",
            wgpu::Backend::Vulkan,
            &adapter,
            usable,
            &limits,
            features,
        )
        .expect_err("the token is missing");
        assert_eq!(
            err.missing_features,
            wgpu::Features::EXPERIMENTAL_MESH_SHADER
        );
        assert!(err.to_string().contains("experimental_features"));
    }

    #[test]
    fn missing_limits_and_features_are_named() {
        let adapter = wgpu::Limits::downlevel_defaults();
        let wanted = wgpu::Limits {
            max_storage_buffers_per_shader_stage: 16,
            ..adapter.clone()
        };
        let err = check_requirements(
            "test",
            wgpu::Backend::Vulkan,
            &adapter,
            wgpu::Features::empty(),
            &wanted,
            wgpu::Features::SHADER_F16,
        )
        .unwrap_err();
        assert_eq!(
            err.missing_limits,
            vec![MissingLimit {
                name: "max_storage_buffers_per_shader_stage",
                requested: 16,
                available: u64::from(adapter.max_storage_buffers_per_shader_stage),
            }]
        );
        assert_eq!(err.missing_features, wgpu::Features::SHADER_F16);
        let msg = err.to_string();
        assert!(
            msg.contains("max_storage_buffers_per_shader_stage"),
            "{msg}"
        );
        assert!(msg.contains("SHADER_F16"), "{msg}");
    }

    #[test]
    fn satisfiable_requirements_pass() {
        let adapter = wgpu::Limits::default();
        assert!(
            check_requirements(
                "test",
                wgpu::Backend::Vulkan,
                &adapter,
                wgpu::Features::empty(),
                &wgpu::Limits::downlevel_defaults(),
                wgpu::Features::empty(),
            )
            .is_ok()
        );
    }

    #[test]
    fn preferred_limits_are_clamped_to_the_adapter() {
        let config = GraphicsConfig::default()
            .with_preferred_limits(wgpu::Limits {
                max_storage_buffers_per_shader_stage: 8,
                ..wgpu::Limits::downlevel_defaults()
            })
            .with_preferred_features(wgpu::Features::SHADER_F16 | wgpu::Features::TIMESTAMP_QUERY);
        // A WebGPU-class adapter has the limit and one of the features.
        let webgpu = wgpu::Limits::default();
        let (limits, features) = merged_requirements(
            &config,
            wgpu::Backend::BrowserWebGpu,
            &webgpu,
            wgpu::Features::SHADER_F16,
            true,
        );
        assert_eq!(limits.max_storage_buffers_per_shader_stage, 8);
        assert_eq!(features, wgpu::Features::SHADER_F16);
        assert!(
            check_requirements(
                "t",
                wgpu::Backend::BrowserWebGpu,
                &webgpu,
                features,
                &limits,
                features
            )
            .is_ok()
        );

        // WebGL2 has no storage buffers at all: the request is clamped, never failing.
        let gl = wgpu::Limits::downlevel_webgl2_defaults();
        let (limits, features) = merged_requirements(
            &config,
            wgpu::Backend::Gl,
            &gl,
            wgpu::Features::empty(),
            true,
        );
        assert_eq!(limits.max_storage_buffers_per_shader_stage, 0);
        assert!(features.is_empty());
        assert!(
            check_requirements("t", wgpu::Backend::Gl, &gl, features, &limits, features).is_ok()
        );
    }

    #[test]
    fn without_required_leaves_out_only_the_required_part() {
        let config = GraphicsConfig::default()
            .with_required_limits(wgpu::Limits {
                max_storage_buffers_per_shader_stage: 8,
                ..wgpu::Limits::downlevel_defaults()
            })
            .with_required_features(wgpu::Features::SHADER_F16);
        let gl = wgpu::Limits::downlevel_webgl2_defaults();
        let (limits, features) = merged_requirements(
            &config,
            wgpu::Backend::Gl,
            &gl,
            wgpu::Features::empty(),
            true,
        );
        assert!(
            check_requirements(
                "t",
                wgpu::Backend::Gl,
                &gl,
                wgpu::Features::empty(),
                &limits,
                features
            )
            .is_err()
        );
        let (limits, features) = merged_requirements(
            &config,
            wgpu::Backend::Gl,
            &gl,
            wgpu::Features::empty(),
            false,
        );
        assert!(
            check_requirements(
                "t",
                wgpu::Backend::Gl,
                &gl,
                wgpu::Features::empty(),
                &limits,
                features
            )
            .is_ok()
        );
    }
}
