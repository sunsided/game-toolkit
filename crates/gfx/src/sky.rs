//! The sky behind the 3D scene ([`Lights::sky`](crate::Lights::sky)): drawn over the cleared
//! target before any mesh, without a depth test and without writing depth, so that everything
//! covers it and the depth buffer still says where nothing is.

use crate::lights::SCENE_WGSL;

/// The pipelines that draw the sky, one per colour format of the scene.
pub(crate) struct SkyPass {
    pipelines: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
}

impl SkyPass {
    /// For targets of `formats` with `sample_count` samples and a depth buffer of
    /// `depth_format`; `layouts` are the 3D camera's and the scene's bind group layouts.
    pub fn new(
        device: &wgpu::Device,
        formats: &[wgpu::TextureFormat],
        layouts: [&wgpu::BindGroupLayout; 2],
        sample_count: u32,
        (depth_format, reversed_z): (Option<wgpu::TextureFormat>, bool),
    ) -> Self {
        let near = if reversed_z { "1.0" } else { "0.0" };
        let source = format!(
            "{SCENE_WGSL}\nconst SKY_NEAR: f32 = {near};\n{}",
            include_str!("sky.wgsl")
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sky.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky.layout"),
            bind_group_layouts: &layouts.map(Some),
            immediate_size: 0,
        });
        let pipeline = |format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("sky.pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: depth_format.map(crate::target::no_write_depth),
                multisample: crate::target::multisample(sample_count),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            pipelines: formats.iter().map(|&f| (f, pipeline(f))).collect(),
        }
    }

    /// Draw the sky over the whole target of `pass`, which is of `format`; `binds` are the 3D
    /// camera's and the scene's bind groups. Nothing for a format the scene does not use.
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        format: wgpu::TextureFormat,
        [camera, scene]: [&wgpu::BindGroup; 2],
    ) {
        let Some((_, pipeline)) = self.pipelines.iter().find(|(f, _)| *f == format) else {
            return;
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, camera, &[]);
        pass.set_bind_group(1, scene, &[]);
        pass.draw(0..3, 0..1);
    }
}
