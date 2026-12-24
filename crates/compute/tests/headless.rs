//! The compute helpers on a device made here with plain wgpu: no window, no game-toolkit-gfx
//! (run with `--no-default-features` to check that too). Skips when there is no GPU adapter,
//! unless `GPU_TESTS_REQUIRED` is set (any value), as in CI; see `game-toolkit-gfx`'s GPU tests.

use std::sync::OnceLock;

use game_toolkit_compute::wgpu;
use game_toolkit_compute::{Binding, ComputeSubmitter, Kernel, PingPong, ReadbackRing};

/// Set (to any value) to turn a missing adapter or device into a test failure.
const REQUIRED_ENV: &str = "GPU_TESTS_REQUIRED";

/// The device and queue that all tests here share, or `None` (test skips) when there is no
/// usable adapter. Lavapipe crashed in CI when test threads made devices in parallel (#149).
///
/// # Panics
///
/// As [`create_device`].
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    static SHARED: OnceLock<Option<(wgpu::Device, wgpu::Queue)>> = OnceLock::new();
    SHARED.get_or_init(create_device).clone()
}

/// A headless device and queue, or `None` when there is no usable adapter. The instance
/// honours `WGPU_BACKEND`.
///
/// # Panics
///
/// When no adapter or device is available and [`REQUIRED_ENV`] is set.
fn create_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }));
    let adapter = match adapter {
        Ok(adapter) => adapter,
        Err(e) => return skip(&format!("no GPU adapter ({e})")),
    };

    match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) {
        Ok(device) => Some(device),
        Err(e) => skip(&format!("no GPU device ({e})")),
    }
}

/// Skip the calling test with `reason`, or panic when [`REQUIRED_ENV`] is set.
fn skip<T>(reason: &str) -> Option<T> {
    assert!(
        std::env::var_os(REQUIRED_ENV).is_none(),
        "{reason}, but {REQUIRED_ENV} is set (any value counts, even 0; unset it to skip): \
         install a GPU or software Vulkan driver (lavapipe)"
    );
    eprintln!("{reason}; skipping");
    None
}

/// Each step adds 1 to every element (read front, write back); after `STEPS` steps through
/// a `ComputeSubmitter`, a `ReadbackRing` brings the values back.
#[test]
fn simulation_steps_and_reads_back_without_a_window() {
    const LEN: u32 = 1000;
    const STEPS: u32 = 5;
    let Some((device, queue)) = device() else {
        return;
    };
    let kernel = Kernel::builder(
        "inc",
        "@group(0) @binding(0) var<storage, read> src: array<u32>;
         @group(0) @binding(1) var<storage, read_write> dst: array<u32>;
         @compute @workgroup_size(WORKGROUP_SIZE_X)
         fn main(@builtin(global_invocation_id) id: vec3<u32>) {
             if id.x < arrayLength(&dst) { dst[id.x] = src[id.x] + 1u; }
         }",
    )
    .workgroup_size([64, 1, 1])
    .bindings(&[Binding::StorageRead, Binding::StorageReadWrite])
    .build(&device);
    let initial: Vec<u32> = (0..LEN).collect();
    let mut cells = PingPong::new(&device, "cells", &initial);
    let groups = cells.bind_groups(&device, &kernel, &[]);
    let sim = ComputeSubmitter::new("sim", 2);
    let mut ring = ReadbackRing::<u32>::new(&device, "cells", LEN as usize, 2);

    let mut steps = 0;
    while steps < STEPS {
        if sim.try_submit(&device, &queue, |encoder| {
            kernel.dispatch_for(encoder, groups.current(&cells), LEN, 1);
            cells.swap();
        }) {
            steps += 1;
        } else {
            device.poll(wgpu::PollType::Poll).expect("poll");
        }
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    assert!(ring.request(&mut encoder, cells.front(), 0..LEN as usize));
    queue.submit([encoder.finish()]);

    let values = loop {
        if let Some(values) = ring.try_take(&device) {
            break values;
        }
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
    };
    let expected: Vec<u32> = (0..LEN).map(|i| i + STEPS).collect();
    assert_eq!(values, expected);
}

/// A newer request that maps first waits behind an older one still in flight, so
/// `try_take` hands results back in request order.
#[test]
fn readback_ring_returns_results_in_request_order() {
    let Some((device, queue)) = device() else {
        return;
    };
    let src = PingPong::new(&device, "src", &[7u32, 9]);
    let mut ring = ReadbackRing::<u32>::new(&device, "order", 1, 2);

    // The older request stays unsubmitted while the newer one is submitted and mapped.
    let mut older = device.create_command_encoder(&Default::default());
    assert!(ring.request(&mut older, src.front(), 0..1));
    let mut newer = device.create_command_encoder(&Default::default());
    assert!(ring.request(&mut newer, src.front(), 1..2));
    queue.submit([newer.finish()]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    assert_eq!(
        ring.try_take(&device),
        None,
        "newer result jumped the queue"
    );

    queue.submit([older.finish()]);
    let take = |ring: &mut ReadbackRing<u32>| loop {
        if let Some(values) = ring.try_take(&device) {
            break values;
        }
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
    };
    assert_eq!(take(&mut ring), vec![7]);
    assert_eq!(take(&mut ring), vec![9]);
}
