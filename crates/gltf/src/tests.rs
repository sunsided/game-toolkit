//! A model built in memory, read back and drawn.

use game_toolkit_gfx::{
    Color, DirectionalLight, Graphics, GraphicsConfig, Lights, TextureWrap, wgpu,
};

use crate::data::{AlphaMode, ModelData, to_srgb, trs};

/// A binary glTF of `json` and the buffer `bin`.
fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let padded = |bytes: &[u8], with: u8| {
        let mut bytes = bytes.to_vec();
        bytes.resize(bytes.len().next_multiple_of(4), with);
        bytes
    };
    let (json, bin) = (padded(json.as_bytes(), b' '), padded(bin, 0));
    let length = 12 + 8 + json.len() + 8 + bin.len();
    let mut out = b"glTF".to_vec();
    out.extend(2_u32.to_le_bytes());
    out.extend((length as u32).to_le_bytes());
    for (kind, chunk) in [(b"JSON", &json), (b"BIN\0", &bin)] {
        out.extend((chunk.len() as u32).to_le_bytes());
        out.extend(kind);
        out.extend(chunk);
    }
    out
}

/// A quad of 2 x 2 units without normals, on a node scaled by 2 under one moved by 1 along
/// x. Its material is half grey and cut out below an alpha of 0.3, with a texture that is
/// white on the left and see-through on the right. `material` is what the primitive says of
/// its material: `"material":0,` or nothing.
fn quad(material: &str) -> Vec<u8> {
    let floats = |values: &[f32]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let positions = floats(&[
        -1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0,
    ]);
    let uvs = floats(&[0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
    let indices: Vec<u8> = [0_u16, 1, 2, 0, 2, 3]
        .iter()
        .flat_map(|i| i.to_le_bytes())
        .collect();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_raw(2, 1, vec![255, 255, 255, 255, 255, 255, 255, 0])
        .expect("two pixels")
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("a PNG");
    let png = png.into_inner();
    let bin = [positions, uvs, indices, png.clone()].concat();
    let json = format!(
        r#"{{
        "asset": {{"version": "2.0"}},
        "scene": 0,
        "scenes": [{{"nodes": [0]}}],
        "nodes": [
            {{"name": "root", "translation": [1, 0, 0], "children": [1]}},
            {{"name": "quad", "scale": [2, 2, 2], "mesh": 0}}
        ],
        "meshes": [{{"primitives": [{{
            "attributes": {{"POSITION": 0, "TEXCOORD_0": 1}}, {material} "indices": 2
        }}]}}],
        "materials": [{{
            "name": "paint",
            "pbrMetallicRoughness": {{
                "baseColorFactor": [0.5, 0.5, 0.5, 1],
                "baseColorTexture": {{"index": 0}},
                "metallicFactor": 0,
                "roughnessFactor": 1
            }},
            "alphaMode": "MASK",
            "alphaCutoff": 0.3,
            "doubleSided": true
        }}],
        "textures": [{{"source": 0, "sampler": 0}}],
        "samplers": [{{"magFilter": 9728, "wrapS": 33071, "wrapT": 33071}}],
        "images": [{{"bufferView": 3, "mimeType": "image/png"}}],
        "accessors": [
            {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
              "min": [-1, -1, 0], "max": [1, 1, 0]}},
            {{"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC2"}},
            {{"bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR"}}
        ],
        "bufferViews": [
            {{"buffer": 0, "byteOffset": 0, "byteLength": 48}},
            {{"buffer": 0, "byteOffset": 48, "byteLength": 32}},
            {{"buffer": 0, "byteOffset": 80, "byteLength": 12}},
            {{"buffer": 0, "byteOffset": 92, "byteLength": {}}}
        ],
        "buffers": [{{"byteLength": {}}}]
        }}"#,
        png.len(),
        bin.len()
    );
    glb(&json, &bin)
}

#[test]
fn reads_nodes_meshes_materials_and_textures() {
    let data = ModelData::from_slice(&quad(r#""material": 0,"#)).expect("a valid glTF");

    assert_eq!(data.roots, [0]);
    assert_eq!(data.nodes[1].name.as_deref(), Some("quad"));
    assert_eq!(
        (data.nodes[1].parent, data.nodes[1].mesh),
        (Some(0), Some(0))
    );
    // Scaled, then moved by the parent.
    let world = data.world(|node| data.nodes[node].local());
    let quad = world[1].expect("the quad is in the scene");
    assert_eq!(
        (quad[0], quad[3]),
        ([2.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 1.0])
    );

    let primitive = &data.meshes[0][0];
    assert_eq!(primitive.indices, [0, 1, 2, 0, 2, 3]);
    assert_eq!(primitive.vertices.len(), 4);
    assert_eq!(primitive.vertices[2].pos, [1.0, 1.0, 0.0]);
    assert_eq!(primitive.vertices[2].uv, [1.0, 0.0]);
    // The file has no normals: they come from the triangles, which face +z.
    assert!(
        primitive
            .vertices
            .iter()
            .all(|v| v.normal == [0.0, 0.0, 1.0])
    );

    let material = &data.materials[primitive.material];
    assert_eq!(material.name.as_deref(), Some("paint"));
    assert_eq!(material.base_color, [0.5, 0.5, 0.5, 1.0]);
    assert_eq!(material.alpha, AlphaMode::Mask(0.3));
    assert!(material.double_sided);
    assert_eq!((material.metallic, material.roughness), (0.0, 1.0));
    assert_eq!(material.normal_texture, None);
    let texture = &data.textures[material.base_color_texture.expect("it has a texture")];
    assert_eq!((texture.width, texture.height), (2, 1));
    assert_eq!(texture.rgba, [255, 255, 255, 255, 255, 255, 255, 0]);
    assert_eq!((texture.wrap, texture.smooth), (TextureWrap::Clamp, false));
}

/// A primitive that names no material gets the default one, after the file's; and a texture
/// no material in use names is still read once, with the material that names it.
#[test]
fn primitive_without_a_material_gets_the_default_one() {
    let data = ModelData::from_slice(&quad("")).expect("a valid glTF");
    assert_eq!(data.materials.len(), 2);
    let material = &data.materials[data.meshes[0][0].material];
    assert_eq!(data.meshes[0][0].material, 1);
    assert_eq!(material.base_color, [1.0; 4]);
    assert_eq!(
        (material.alpha, material.double_sided),
        (AlphaMode::Opaque, false)
    );
    assert_eq!(material.base_color_texture, None);
    assert_eq!(data.textures.len(), 1);
}

#[test]
fn bytes_that_are_no_gltf_are_an_error() {
    assert!(ModelData::from_slice(b"not a model").is_err());
}

#[test]
fn trs_scales_then_turns_then_moves() {
    // A quarter turn about z takes x to y.
    let half = std::f32::consts::FRAC_PI_4;
    let m = trs(
        [5.0, 6.0, 7.0],
        [0.0, 0.0, half.sin(), half.cos()],
        [2.0, 3.0, 4.0],
    );
    let close = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6);
    assert!(close(m[0], [0.0, 2.0, 0.0, 0.0]), "{:?}", m[0]);
    assert!(close(m[1], [-3.0, 0.0, 0.0, 0.0]), "{:?}", m[1]);
    assert!(close(m[2], [0.0, 0.0, 4.0, 0.0]), "{:?}", m[2]);
    assert_eq!(m[3], [5.0, 6.0, 7.0, 1.0]);
}

/// The toolkit's tints are sRGB, glTF's factors linear: half as much light is the grey 188.
#[test]
fn linear_factors_become_srgb_tints() {
    let [r, _, _, a] = to_srgb([0.5, 0.0, 1.0, 0.25]);
    assert_eq!(((r * 255.0).round(), a), (188.0, 0.25));
}

/// A headless `Graphics`, or `None` on a machine without a GPU, unless the tests are told
/// to need one (`GPU_TESTS_REQUIRED`, as in CI).
fn graphics() -> Option<Graphics> {
    let config = GraphicsConfig {
        depth_format: Some(wgpu::TextureFormat::Depth32Float),
        ..Default::default()
    };
    match pollster::block_on(Graphics::headless(32, 32, &config)) {
        Ok(gfx) => Some(gfx),
        Err(e) if std::env::var_os("GPU_TESTS_REQUIRED").is_some() => panic!("no GPU: {e:#}"),
        Err(_) => None,
    }
}

/// The model draws where its nodes put it, in its base colour, cut out where its texture is
/// see-through; and a second model shares its material.
#[test]
fn uploaded_model_draws_its_parts() {
    let Some(mut gfx) = graphics() else {
        return;
    };
    let data = ModelData::from_slice(&quad(r#""material": 0,"#)).expect("a valid glTF");
    let model = data.upload(&mut gfx);
    assert_eq!(model.parts.len(), 1);
    assert_eq!(model.parts[0].node, 1);
    let again = data.upload(&mut gfx);
    assert_eq!(again.parts[0].material, model.parts[0].material);
    assert_ne!(again.parts[0].mesh, model.parts[0].mesh);
    again.remove(&mut gfx);

    // All the light there is comes straight at the quad.
    gfx.lights = Lights {
        ambient_intensity: 0.0,
        directional: Some(DirectionalLight {
            direction: [0.0, 0.0, 1.0],
            color: Color::WHITE,
            intensity: 1.0,
            shadow: None,
        }),
        ..Default::default()
    };
    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut painter = frame.painter(&mut gfx);
    model.draw(&mut painter, game_toolkit_gfx::transform::identity());
    drop(painter);
    gfx.present(frame);
    let pixels = gfx.read_output().expect("a headless Graphics");
    let at = |x: usize| pixels[(16 * 32 + x) * 4];
    // The camera sees x from -2.9 to 2.9; the quad reaches from -1 to 3, white up to 1.
    assert_eq!(at(3), 0, "left of the quad");
    assert!(at(14).abs_diff(188) <= 2, "half grey: {}", at(14));
    assert_eq!(at(28), 0, "cut out");
}
