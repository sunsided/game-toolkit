// The texture of a textured material's draw (`Painter::mesh_textured`). sRGB textures sample as
// linear colour; filtering is nearest, wrapping as set with `Graphics::set_texture_wrap`.
@group(2) @binding(0) var mesh_texture: texture_2d<f32>;
@group(2) @binding(1) var mesh_sampler: sampler;
