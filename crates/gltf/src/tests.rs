//! A model built in memory, read back and drawn.

use std::sync::{Mutex, MutexGuard, PoisonError};

use game_toolkit_gfx::{
    Color, DirectionalLight, Graphics, GraphicsConfig, Lights, TextureWrap, wgpu,
};

use crate::data::{AlphaMode, ModelData, to_srgb, trs};
use game_toolkit_gfx::transform::{identity, translation};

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

/// Held by the test whose device exists. Lavapipe crashed in CI when test threads made devices
/// in parallel (#149).
static DEVICE: Mutex<()> = Mutex::new(());

/// A headless `Graphics`, or `None` on a machine without a GPU, unless the tests are told
/// to need one (`GPU_TESTS_REQUIRED`, as in CI). Keep the guard until the `Graphics` is
/// dropped: bind it first.
fn graphics() -> Option<(MutexGuard<'static, ()>, Graphics)> {
    // A test that failed leaves nothing behind that the next one could trip over.
    let guard = DEVICE.lock().unwrap_or_else(PoisonError::into_inner);
    let config = GraphicsConfig::default().with_depth_format(wgpu::TextureFormat::Depth32Float);
    match pollster::block_on(Graphics::headless(32, 32, &config)) {
        Ok(gfx) => Some((guard, gfx)),
        Err(e) if std::env::var_os("GPU_TESTS_REQUIRED").is_some() => panic!("no GPU: {e:#}"),
        Err(_) => None,
    }
}

/// The model draws where its nodes put it, in its base colour, cut out where its texture is
/// see-through; and a second model shares its material.
#[test]
fn uploaded_model_draws_its_parts() {
    let Some((_guard, mut gfx)) = graphics() else {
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
    gfx.lights = Lights::default()
        .with_ambient_intensity(0.0)
        .with_directional(DirectionalLight::new([0.0, 0.0, 1.0], Color::WHITE, 1.0));
    let mut frame = gfx.begin_frame().expect("a headless frame");
    let mut painter = frame.painter(&mut gfx);
    model.draw(&mut painter, identity());
    drop(painter);
    gfx.present(frame);
    let pixels = gfx.read_output().expect("a headless Graphics");
    let at = |x: usize| pixels[(16 * 32 + x) * 4];
    // The camera sees x from -2.9 to 2.9; the quad reaches from -1 to 3, white up to 1.
    assert_eq!(at(3), 0, "left of the quad");
    assert!(at(14).abs_diff(188) <= 2, "half grey: {}", at(14));
    assert_eq!(at(28), 0, "cut out");
}

/// A quad of 2 x 2 units bound to one joint, "bone", which the animation "slide" moves 2
/// along x over a second and "turn" turns a quarter about z over two.
fn rigged() -> Vec<u8> {
    rigged_at(None)
}

/// [`rigged`] with the bone at `bone` when the quad was bound, which the file then says with
/// the bone's translation and an inverse bind matrix; without, the bone is at the origin
/// and the file has no such matrix.
fn rigged_at(bone: Option<[f32; 3]>) -> Vec<u8> {
    let floats = |values: &[f32]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let half = std::f32::consts::FRAC_PI_4;
    let bin = [
        floats(&[
            -1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0,
        ]),
        // Every vertex hangs on joint 0 alone.
        [0_u8; 16].to_vec(),
        floats(&[1.0, 0.0, 0.0, 0.0].repeat(4)),
        [0_u16, 1, 2, 0, 2, 3]
            .iter()
            .flat_map(|i| i.to_le_bytes())
            .collect(),
        floats(&[0.0, 1.0]),
        floats(&[0.0, 0.0, 0.0, 2.0, 0.0, 0.0]),
        floats(&[0.0, 2.0]),
        floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, half.sin(), half.cos()]),
        // The inverse bind matrix: from the mesh to the bone, so the bone's place undone.
        bone.map_or_else(Vec::new, |[x, y, z]| {
            floats(&translation([-x, -y, -z]).concat())
        }),
    ]
    .concat();
    let (place, bind, accessor, view) = match bone {
        Some(at) => (
            format!(r#", "translation": {at:?}"#),
            r#", "inverseBindMatrices": 8"#,
            r#", {"bufferView": 8, "componentType": 5126, "count": 1, "type": "MAT4"}"#,
            r#", {"buffer": 0, "byteOffset": 212, "byteLength": 64}"#,
        ),
        None => (String::new(), "", "", ""),
    };
    let json = format!(
        r#"{{
        "asset": {{"version": "2.0"}},
        "scenes": [{{"nodes": [0, 1]}}],
        "nodes": [{{"name": "body", "mesh": 0, "skin": 0}}, {{"name": "bone"{place}}}],
        "skins": [{{"joints": [1]{bind}}}],
        "meshes": [{{"primitives": [{{
            "attributes": {{"POSITION": 0, "JOINTS_0": 1, "WEIGHTS_0": 2}}, "indices": 3
        }}]}}],
        "animations": [
            {{"name": "slide",
              "channels": [{{"sampler": 0, "target": {{"node": 1, "path": "translation"}}}}],
              "samplers": [{{"input": 4, "output": 5}}]}},
            {{"name": "turn",
              "channels": [{{"sampler": 0, "target": {{"node": 1, "path": "rotation"}}}}],
              "samplers": [{{"input": 6, "output": 7, "interpolation": "STEP"}}]}}
        ],
        "accessors": [
            {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
              "min": [-1, -1, 0], "max": [1, 1, 0]}},
            {{"bufferView": 1, "componentType": 5121, "count": 4, "type": "VEC4"}},
            {{"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC4"}},
            {{"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"}},
            {{"bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR",
              "min": [0], "max": [1]}},
            {{"bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3"}},
            {{"bufferView": 6, "componentType": 5126, "count": 2, "type": "SCALAR",
              "min": [0], "max": [2]}},
            {{"bufferView": 7, "componentType": 5126, "count": 2, "type": "VEC4"}}{accessor}
        ],
        "bufferViews": [
            {{"buffer": 0, "byteOffset": 0, "byteLength": 48}},
            {{"buffer": 0, "byteOffset": 48, "byteLength": 16}},
            {{"buffer": 0, "byteOffset": 64, "byteLength": 64}},
            {{"buffer": 0, "byteOffset": 128, "byteLength": 12}},
            {{"buffer": 0, "byteOffset": 140, "byteLength": 8}},
            {{"buffer": 0, "byteOffset": 148, "byteLength": 24}},
            {{"buffer": 0, "byteOffset": 172, "byteLength": 8}},
            {{"buffer": 0, "byteOffset": 180, "byteLength": 32}}{view}
        ],
        "buffers": [{{"byteLength": {}}}]
        }}"#,
        bin.len()
    );
    glb(&json, &bin)
}

#[test]
fn reads_skins_and_animations() {
    use crate::data::Values;

    let data = ModelData::from_slice(&rigged()).expect("a valid glTF");
    assert_eq!(data.nodes[0].skin, Some(0));
    assert_eq!(data.skins[0].joints, [1]);
    // The file gives no bind matrices: the joint was bound where the mesh is.
    assert_eq!(data.skins[0].inverse_bind, [identity()]);
    let primitive = &data.meshes[0][0];
    assert_eq!(primitive.joints, [[0; 4]; 4]);
    assert_eq!(primitive.weights, [[1.0, 0.0, 0.0, 0.0]; 4]);

    let [slide, turn] = data.animations.as_slice() else {
        panic!("two animations");
    };
    assert_eq!(
        (slide.name.as_deref(), slide.duration),
        (Some("slide"), 1.0)
    );
    let channel = &slide.channels[0];
    assert_eq!((channel.node, channel.step), (1, false));
    assert_eq!(channel.times, [0.0, 1.0]);
    assert_eq!(
        channel.values,
        Values::Translation(vec![[0.0; 3], [2.0, 0.0, 0.0]])
    );
    assert_eq!((turn.duration, turn.channels[0].step), (2.0, true));
}

/// A channel blends between its keys, holds outside of them, and a stepped one does not
/// blend at all; rotations go along the arc.
#[test]
fn channels_give_their_value_at_a_time() {
    use crate::data::{ChannelData, Values};

    let rest = ([9.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]);
    let at = |channel: &ChannelData, time: f32| {
        let mut local = rest;
        channel.apply(time, &mut local);
        local
    };
    let mut slide = ChannelData {
        node: 0,
        times: vec![1.0, 2.0, 4.0],
        values: Values::Translation(vec![[0.0; 3], [2.0, 0.0, 0.0], [2.0, 4.0, 0.0]]),
        step: false,
    };
    assert_eq!(at(&slide, 0.0).0, [0.0; 3], "before the first key");
    assert_eq!(at(&slide, 1.5).0, [1.0, 0.0, 0.0]);
    assert_eq!(at(&slide, 2.0).0, [2.0, 0.0, 0.0]);
    assert_eq!(at(&slide, 3.0).0, [2.0, 2.0, 0.0]);
    assert_eq!(at(&slide, 9.0).0, [2.0, 4.0, 0.0], "after the last key");
    // Only what the channel animates changes.
    assert_eq!((at(&slide, 1.5).1, at(&slide, 1.5).2), (rest.1, rest.2));
    slide.step = true;
    assert_eq!(at(&slide, 1.9).0, [0.0; 3]);
    assert_eq!(at(&slide, 2.0).0, [2.0, 0.0, 0.0]);

    // Half of a quarter turn about z is an eighth, also the long way round the sign.
    let quarter = std::f32::consts::FRAC_PI_4;
    let eighth = quarter / 2.0;
    for sign in [1.0, -1.0] {
        let turn = ChannelData {
            node: 0,
            times: vec![0.0, 1.0],
            values: Values::Rotation(vec![
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 0.0, sign * quarter.sin(), sign * quarter.cos()],
            ]),
            step: false,
        };
        let [x, y, z, w] = at(&turn, 0.5).1;
        assert!((x.abs() + y.abs()) < 1e-6);
        assert!(
            (z - eighth.sin()).abs() < 1e-5 && (w - eighth.cos()).abs() < 1e-5,
            "{z} {w}"
        );
    }
    let empty = ChannelData {
        node: 0,
        times: Vec::new(),
        values: Values::Scale(Vec::new()),
        step: false,
    };
    assert_eq!(at(&empty, 1.0), rest);
}

/// An animated joint takes the skinned quad along; the model reports where its nodes are.
#[test]
fn animated_model_moves_its_skinned_mesh() {
    let Some((_guard, mut gfx)) = graphics() else {
        return;
    };
    let data = ModelData::from_slice(&rigged()).expect("a valid glTF");
    let mut model = data.upload(&mut gfx);
    let names: Vec<_> = model.animations().collect();
    assert_eq!(names, [Some("slide"), Some("turn")]);
    let slide = model.animation("slide").expect("it is in the file");
    assert_eq!(model.duration(slide), 1.0);
    assert_eq!((model.animation("jump"), model.duration(7)), (None, 0.0));
    let bone = model.node("bone").expect("it is in the file");

    gfx.lights = Lights::default()
        .with_ambient_intensity(1.0)
        .with_directional(None);
    // Which of the columns 13, 19 and 25 of the middle row show the quad: it is 11 pixels
    // wide, around column 16 where it was bound.
    let shown = |gfx: &mut Graphics, model: &crate::Model| {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(gfx);
        model.draw(&mut painter, identity());
        drop(painter);
        gfx.present(frame);
        let pixels = gfx.read_output().expect("a headless Graphics");
        [13, 19, 25].map(|x: usize| pixels[(16 * 32 + x) * 4] > 60)
    };
    assert_eq!(shown(&mut gfx, &model), [true, true, false], "as bound");
    model.animate(&mut gfx, slide, 0.5);
    assert_eq!(shown(&mut gfx, &model), [false, true, true], "moved by 1");
    assert_eq!(
        model.node_transform(bone).map(|m| m[3]),
        Some([1.0, 0.0, 0.0, 1.0])
    );
    model.animate(&mut gfx, slide, 5.0);
    assert_eq!(
        shown(&mut gfx, &model),
        [false, false, true],
        "held at its end"
    );
    // An animation that leaves the translation alone has it as in the file.
    let turn = model.animation("turn").expect("it is in the file");
    model.animate(&mut gfx, turn, 0.0);
    assert_eq!(
        shown(&mut gfx, &model),
        [true, true, false],
        "back where it was bound"
    );
}

/// A bone that was not at the origin when the mesh was bound turns the mesh about itself:
/// the file's inverse bind matrix takes a vertex to the bone before the bone moves it.
#[test]
fn skinned_mesh_turns_about_its_bone() {
    let Some((_guard, mut gfx)) = graphics() else {
        return;
    };
    let data = ModelData::from_slice(&rigged_at(Some([0.0, 1.0, 0.0]))).expect("a valid glTF");
    assert_eq!(data.skins[0].inverse_bind, [translation([0.0, -1.0, 0.0])]);
    let mut model = data.upload(&mut gfx);

    gfx.lights = Lights::default()
        .with_ambient_intensity(1.0)
        .with_directional(None);
    // Whether the quad shows below left of the middle and far above right of it.
    let shown = |gfx: &mut Graphics, model: &crate::Model| {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(gfx);
        model.draw(&mut painter, identity());
        drop(painter);
        gfx.present(frame);
        let pixels = gfx.read_output().expect("a headless Graphics");
        [[13, 19], [24, 8]].map(|[x, y]: [usize; 2]| pixels[(y * 32 + x) * 4] > 60)
    };
    // Bone and inverse bind matrix cancel: the quad is where its vertices are, around the
    // middle.
    assert_eq!(shown(&mut gfx, &model), [true, false], "as bound");
    // A quarter turn about the bone at (0, 1) takes the quad from (-1..1, -1..1) to
    // (0..2, 0..2); about the origin it would cover itself.
    let turn = model.animation("turn").expect("it is in the file");
    model.animate(&mut gfx, turn, 2.0);
    assert_eq!(
        shown(&mut gfx, &model),
        [false, true],
        "turned about the bone"
    );
}
