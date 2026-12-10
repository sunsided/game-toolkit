use std::time::Duration;

// `std::time::Instant::now` panics on wasm32-unknown-unknown; web-time re-exports std's
// `Instant` on native and uses `performance.now()` in the browser.
use web_time::Instant;

/// Frame timing, as `ctx.time`.
pub struct Time {
    /// Time since the clock started, right after [`Game::init`](crate::Game::init) returned.
    /// Init time does not count.
    pub elapsed: Duration,
    /// Real time since the previous frame, uncapped, except that it is zero on the first frame
    /// after the window regains focus or the canvas is put back into the page, so the time
    /// spent away is not replayed. The `dt` passed to `Game::update` is
    /// this capped at [`AppConfig::max_frame_time`](crate::AppConfig::max_frame_time) (or the
    /// fixed step, with [`AppConfig::fixed_timestep`](crate::AppConfig::fixed_timestep)).
    pub delta: Duration,
    /// Frames since startup.
    pub frame: u64,
    /// Smoothed frames per second.
    pub fps: f32,
    /// With a fixed timestep: how far this frame is into the next step, in `0.0..1.0`. Draw
    /// `previous + (current - previous) * alpha` in `render` for motion that's smooth at
    /// display rates above the step rate. Always `0.0` without a fixed timestep.
    pub alpha: f32,
    start: Instant,
    last_frame: Instant,
    fps_accum: f32,
    /// Set by [`Time::skip_next_delta`]: the next [`Time::tick`] reports a zero `delta`.
    skip_next_delta: bool,
}

impl Time {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            elapsed: Duration::ZERO,
            delta: Duration::ZERO,
            frame: 0,
            fps: 0.0,
            alpha: 0.0,
            start: now,
            last_frame: now,
            fps_accum: 0.0,
            skip_next_delta: false,
        }
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        self.delta = now - self.last_frame;
        self.elapsed = now - self.start;
        self.last_frame = now;
        self.frame += 1;
        if std::mem::take(&mut self.skip_next_delta) {
            // The gap is time spent away, not a slow frame: leave `fps` alone too.
            self.delta = Duration::ZERO;
            return;
        }

        let inst = 1.0 / self.delta.as_secs_f32().max(1e-6);
        // Seed the average with the first measured frame (a skipped tick measures nothing),
        // so `fps` does not climb up from zero.
        self.fps_accum = if self.fps_accum <= 0.0 {
            inst
        } else {
            self.fps_accum * 0.95 + inst * 0.05
        };
        self.fps = self.fps_accum;
    }

    /// Make the next [`Time::tick`] report a zero `delta`, e.g. after the window regained
    /// focus, so the game does not advance by the time it spent in the background.
    pub(crate) fn skip_next_delta(&mut self) {
        self.skip_next_delta = true;
    }
}

impl Default for Time {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Time};

    /// The first tick reports the instantaneous rate, not 5% of it.
    #[test]
    fn first_tick_seeds_fps() {
        let mut time = Time::new();
        time.tick();

        let inst = 1.0 / time.delta.as_secs_f32().max(1e-6);
        assert!(
            (time.fps - inst).abs() <= inst * 1e-6,
            "fps {} != {inst}",
            time.fps
        );
    }

    /// A skipped tick reports no time passing and keeps `fps`; the tick after it is normal.
    #[test]
    fn skip_next_delta_zeroes_one_tick() {
        let mut time = Time::new();
        time.tick();
        let fps = time.fps;

        time.skip_next_delta();
        std::thread::sleep(Duration::from_millis(2));
        time.tick();
        assert_eq!(time.delta, Duration::ZERO);
        assert_eq!(time.fps.to_bits(), fps.to_bits());
        assert_eq!(time.frame, 2);

        std::thread::sleep(Duration::from_millis(2));
        time.tick();
        assert!(time.delta >= Duration::from_millis(2));
    }

    /// Skipping the very first tick (focus arrives before the first frame) still seeds `fps`
    /// from the first measured frame.
    #[test]
    fn skipped_first_tick_still_seeds_fps() {
        let mut time = Time::new();
        time.skip_next_delta();
        time.tick();
        assert_eq!(time.fps.to_bits(), 0.0_f32.to_bits());

        std::thread::sleep(Duration::from_millis(2));
        time.tick();
        let inst = 1.0 / time.delta.as_secs_f32().max(1e-6);
        assert!(
            (time.fps - inst).abs() <= inst * 1e-6,
            "fps {} != {inst}",
            time.fps
        );
    }
}
