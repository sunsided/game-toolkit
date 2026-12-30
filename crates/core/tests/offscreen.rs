//! A game run with `GAME_TOOLKIT_OFFSCREEN=1` gets frames while its window stays hidden, and can
//! capture the mouse. Skips (passes with a note) without a display or a GPU adapter, unless
//! `GPU_TESTS_REQUIRED` is set (any value), as in CI, which runs it under Xvfb.
//!
//! It has no test harness: an event loop has to run on the main thread.

fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    native::main();
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::process::{Command, exit};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use anyhow::Result;
    use game_toolkit_core::{AppConfig, Context, Game, run};
    use game_toolkit_gfx::Frame;

    const OFFSCREEN_VAR: &str = "GAME_TOOLKIT_OFFSCREEN";
    /// The game got as far as `init`, so there is a display and an adapter.
    static STARTED: AtomicBool = AtomicBool::new(false);
    /// The game drew its frames and quit by itself.
    static FINISHED: AtomicBool = AtomicBool::new(false);

    struct Hidden {
        frames: u32,
    }

    impl Game for Hidden {
        fn init(ctx: &mut Context) -> Result<Self> {
            STARTED.store(true, Ordering::Relaxed);
            ctx.capture_mouse(true)?;
            Ok(Self { frames: 0 })
        }

        fn update(&mut self, ctx: &mut Context, _dt: f32) {
            // Wayland can't tell (`None`).
            assert_ne!(ctx.window.is_visible(), Some(true), "the window is shown");
            // Long enough for the windowing system to report a window that was shown.
            if self.frames >= 10 && ctx.time.elapsed > Duration::from_millis(500) {
                FINISHED.store(true, Ordering::Relaxed);
                ctx.quit();
            }
        }

        fn render(&mut self, _ctx: &mut Context, _frame: &mut Frame) {
            self.frames += 1;
        }
    }

    pub fn main() {
        // cargo-nextest asks for the tests first, then for the ignored ones.
        if std::env::args().any(|arg| arg == "--list") {
            if !std::env::args().any(|arg| arg == "--ignored") {
                println!("offscreen_window_stays_hidden: test");
            }
            return;
        }
        // Setting a variable of this process is unsafe, so run again with it.
        if std::env::var_os(OFFSCREEN_VAR).is_none() {
            let this = std::env::current_exe().expect("the path of this test");
            let status = Command::new(this).env(OFFSCREEN_VAR, "1").status();
            exit(i32::from(
                !status.expect("running this test again").success(),
            ));
        }
        // A loop that waits for a redraw of the hidden window would wait forever. The limit is
        // generous: on a busy machine the GPU setup alone took half a minute.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(180));
            eprintln!("the game got no frames, or too few, in 180 s");
            exit(1);
        });
        let result = run::<Hidden>(AppConfig::new("offscreen test"));
        if !STARTED.load(Ordering::Relaxed) && std::env::var_os("GPU_TESTS_REQUIRED").is_none() {
            eprintln!("skipped: no display or no GPU adapter: {result:?}");
            return;
        }
        assert!(
            FINISHED.load(Ordering::Relaxed),
            "the game did not start or finish: {result:?}"
        );
    }
}
