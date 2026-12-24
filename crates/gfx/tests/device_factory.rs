//! A `Graphics` on an instance and a device that the game makes. This is the only test in its
//! binary, because lavapipe crashed in CI when test threads made devices in parallel (#149).
//! Skips (passes with a note) without a GPU adapter, unless `GPU_TESTS_REQUIRED` is set.
#![cfg(not(target_arch = "wasm32"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use game_toolkit_gfx::{Graphics, GraphicsConfig};

/// A game that makes the instance and device itself (as DLSS must, with extra Vulkan
/// extensions) gets them used: both factories run once, the device gets the toolkit's final
/// descriptor, and a frame draws on it.
#[test]
fn factory_made_instance_and_device_draw_a_frame() {
    let instances = Arc::new(AtomicUsize::new(0));
    let devices = Arc::new(AtomicUsize::new(0));
    let config = GraphicsConfig::default()
        .with_backends(wgpu::Backends::from_env().unwrap_or(wgpu::Backends::all()))
        .with_instance_factory({
            let instances = Arc::clone(&instances);
            move |desc| {
                instances.fetch_add(1, Ordering::Relaxed);
                wgpu::Instance::new(desc)
            }
        })
        .with_device_factory({
            let devices = Arc::clone(&devices);
            move |adapter, desc| {
                devices.fetch_add(1, Ordering::Relaxed);
                assert_eq!(desc.label, Some("toolkit.device"));
                Ok(pollster::block_on(adapter.request_device(desc))?)
            }
        });

    let mut gfx = match pollster::block_on(Graphics::headless(8, 8, &config)) {
        Ok(gfx) => gfx,
        // Without a call to the device factory there was no adapter to make a device on.
        Err(e) if devices.load(Ordering::Relaxed) == 0 => {
            assert!(
                std::env::var_os("GPU_TESTS_REQUIRED").is_none(),
                "GPU_TESTS_REQUIRED is set, but there is no GPU adapter: {e:#}"
            );
            eprintln!("skipped: {e:#}");
            return;
        }
        Err(e) => panic!("no headless Graphics from the factories: {e:#}"),
    };
    assert_eq!(instances.load(Ordering::Relaxed), 1);
    assert_eq!(devices.load(Ordering::Relaxed), 1);
    assert_eq!(gfx.adapter().get_info().name, gfx.adapter_info().name);

    let mut frame = gfx.begin_frame().expect("a headless frame");
    frame.clear_color = [0.0, 1.0, 0.0, 1.0];
    gfx.present(frame);
    let pixels = gfx.read_output().expect("a headless Graphics");
    let (pixels, _) = pixels.as_chunks::<4>();
    assert!(pixels.iter().all(|p| *p == [0, 255, 0, 255]));
}
