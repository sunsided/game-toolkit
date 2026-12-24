//! Light probes that trace rays ([`PROBE_TRACING`]). Turning that on takes wgpu's experimental
//! features, which only `unsafe` code may enable: hence a test of its own, outside the crate,
//! which forbids it. Skips (passes with a note) where the adapter cannot trace rays, as
//! lavapipe before Mesa 25.1 and every GL adapter.
#![cfg(not(target_arch = "wasm32"))]
#![allow(unsafe_code)]

use std::sync::{Mutex, MutexGuard, PoisonError};

use game_toolkit_gfx::{
    Color, DirectionalLight, Graphics, GraphicsConfig, Lights, MeshId, MeshVertex, PROBE_TRACING,
    ProbeVolume, transform,
};

/// Held by the test whose device exists. Lavapipe crashed in CI when test threads made devices
/// in parallel (#149).
static DEVICE: Mutex<()> = Mutex::new(());

/// A headless `Graphics` of 32 by 32 pixels whose device traces probes, or `None` (with a note)
/// when the adapter cannot. Keep the guard until the `Graphics` is dropped: bind it first.
fn tracing_graphics() -> Option<(MutexGuard<'static, ()>, Graphics)> {
    // A test that failed leaves nothing behind that the next one could trip over.
    let guard = DEVICE.lock().unwrap_or_else(PoisonError::into_inner);
    let config = GraphicsConfig::default()
        .with_backends(wgpu::Backends::from_env().unwrap_or(wgpu::Backends::all()))
        .with_depth_format(wgpu::TextureFormat::Depth32Float)
        .with_msaa_samples(4)
        .with_hdr(true)
        // SAFETY: the toolkit uses the experimental features only through wgpu's own
        // validated ray-query API, which is what they are enabled for.
        .with_device_factory(|adapter, desc| {
            anyhow::ensure!(
                adapter.features().contains(PROBE_TRACING),
                "{} cannot trace rays",
                adapter.get_info().name
            );
            let mut desc = desc.clone();
            desc.required_features |= PROBE_TRACING;
            desc.required_limits = desc
                .required_limits
                .using_minimum_supported_acceleration_structure_values();
            desc.experimental_features = unsafe { wgpu::ExperimentalFeatures::enabled() };
            Ok(pollster::block_on(adapter.request_device(&desc))?)
        });
    match pollster::block_on(Graphics::headless(32, 32, &config)) {
        Ok(gfx) => {
            assert!(gfx.traces_probes(), "the device has PROBE_TRACING");
            Some((guard, gfx))
        }
        Err(e) => {
            eprintln!("skipped: {e:#}");
            None
        }
    }
}

/// A quad over the corners `corners`, in order around it, facing the side they go
/// anticlockwise around.
fn quad(gfx: &mut Graphics, corners: [[f32; 3]; 4]) -> MeshId {
    let [a, b, c, _] = corners;
    let (u, v) = (sub(b, a), sub(c, a));
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let length = n.iter().map(|x| x * x).sum::<f32>().sqrt();
    let vertices = corners.map(|p| MeshVertex::new(p, n.map(|x| x / length)));
    gfx.create_mesh(&vertices, &[0_u16, 1, 2, 0, 2, 3])
}

/// `a` minus `b`.
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

/// The pixel in the middle of what `gfx` presented last.
fn middle(gfx: &Graphics) -> [u8; 3] {
    let pixels = gfx.read_output().expect("a headless Graphics");
    let i = (16 * 32 + 16) * 4;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

/// Light from straight above, without shadow maps: only traced rays see what blocks it.
fn sun_above(probes: ProbeVolume) -> Lights {
    Lights::default()
        .with_ambient(Color::BLACK)
        .with_directional(DirectionalLight::new([0.0, 1.0, 0.0], Color::WHITE, 1.0))
        .with_probes(probes)
}

/// Draw `meshes` (each with its tint) for two frames: the first traces the probes, the second
/// shows their light.
fn draw(gfx: &mut Graphics, meshes: &[(MeshId, [f32; 4])]) {
    for _ in 0..2 {
        let mut frame = gfx.begin_frame().expect("a headless frame");
        let mut painter = frame.painter(gfx);
        for &(mesh, tint) in meshes {
            painter.mesh(mesh, transform::identity(), tint);
        }
        drop(painter);
        gfx.present(frame);
    }
    assert_eq!(gfx.take_device_errors(), Vec::<String>::new());
}

/// Traced probes catch light bouncing off the scene in one frame, all of them at once: a
/// ceiling that no light reaches turns red above a red floor, lit where the ceiling leaves it
/// in the sun.
#[test]
fn traced_probes_catch_light_bouncing_off_a_lit_floor() {
    let Some((_guard, mut gfx)) = tracing_graphics() else {
        return;
    };
    let floor = quad(
        &mut gfx,
        [
            [-4.0, 0.0, -4.0],
            [-4.0, 0.0, 4.0],
            [4.0, 0.0, 4.0],
            [4.0, 0.0, -4.0],
        ],
    );
    let ceiling = quad(
        &mut gfx,
        [
            [-1.0, 1.0, -1.0],
            [1.0, 1.0, -1.0],
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, 1.0],
        ],
    );
    // One probe a frame, which all of them ignore.
    gfx.lights = sun_above(ProbeVolume::new(
        [0.0, 0.5, 0.0],
        [4.0, 1.0, 4.0],
        [2, 2, 2],
    ));
    gfx.camera3d.eye = [0.0, 0.3, 0.0];
    gfx.camera3d.target = [0.0, 1.0, 0.0];
    gfx.camera3d.up = [0.0, 0.0, 1.0];
    draw(
        &mut gfx,
        &[(floor, [1.0, 0.0, 0.0, 1.0]), (ceiling, [1.0; 4])],
    );
    let [r, g, b] = middle(&gfx).map(u32::from);
    assert!(
        r > 40 && r > 2 * g && r > 2 * b,
        "the ceiling is lit red from below: {r} {g} {b}"
    );
}

/// Light stays on its side of a wall: in a closed room beside a lit red floor, the ceiling
/// stays dark although a probe outside is as near as one inside.
#[test]
fn traced_probes_keep_light_out_of_a_closed_room() {
    let Some((_guard, mut gfx)) = tracing_graphics() else {
        return;
    };
    let ground = quad(
        &mut gfx,
        [
            [-4.0, 0.0, -4.0],
            [-4.0, 0.0, 4.0],
            [4.0, 0.0, 4.0],
            [4.0, 0.0, -4.0],
        ],
    );
    // The room: x from -2 to 0, y from 0 to 1, z from -1 to 1, on the ground; its walls and
    // its ceiling face in.
    let walls = [
        [
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 1.0],
            [0.0, 1.0, -1.0],
        ],
        [
            [-2.0, 0.0, -1.0],
            [-2.0, 1.0, -1.0],
            [-2.0, 1.0, 1.0],
            [-2.0, 0.0, 1.0],
        ],
        [
            [-2.0, 0.0, -1.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, -1.0],
            [-2.0, 1.0, -1.0],
        ],
        [
            [-2.0, 0.0, 1.0],
            [-2.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
            [0.0, 0.0, 1.0],
        ],
        [
            [-2.0, 1.0, -1.0],
            [0.0, 1.0, -1.0],
            [0.0, 1.0, 1.0],
            [-2.0, 1.0, 1.0],
        ],
    ]
    .map(|corners| (quad(&mut gfx, corners), [1.0; 4]));
    // A probe in the middle of the room and one outside, each a metre from the wall.
    gfx.lights = sun_above(ProbeVolume::new(
        [0.0, 0.5, 0.0],
        [4.0, 1.0, 2.0],
        [2, 1, 1],
    ));
    // Inside, looking up at the ceiling near the wall.
    gfx.camera3d.eye = [-1.5, 0.3, 0.0];
    gfx.camera3d.target = [-0.3, 1.0, 0.0];
    let mut meshes = vec![(ground, [1.0, 0.0, 0.0, 1.0])];
    meshes.extend(walls);
    draw(&mut gfx, &meshes);
    let [r, g, b] = middle(&gfx);
    assert!(r < 8 && g < 8 && b < 8, "no light gets in: {r} {g} {b}");
}
