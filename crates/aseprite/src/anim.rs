//! Time-driven playback of a single [`Animation`] tag over a [`SpriteSheet`].

use crate::sheet::SpriteSheet;
use crate::tag::{Animation, Direction};

/// Advances one tag's frames using each frame's own duration.
///
/// ```ignore
/// let mut player = AnimationPlayer::new(&sheet, "walk").unwrap();
/// // each frame:
/// player.advance(&sheet, dt);
/// let (uv_min, uv_max) = player.current_uv(&sheet);
/// painter.sprite_ex(sheet.texture, SpriteInstance::at(pos, size).with_uv(uv_min, uv_max), 0, BlendMode::Alpha);
/// ```
pub struct AnimationPlayer {
    anim: Animation,
    /// Offset within the tag span, `0..anim.len()`.
    local: usize,
    /// Seconds spent on the current frame.
    elapsed: f32,
    /// Ping-pong sweep direction; unused for forward/reverse.
    forward: bool,
}

impl AnimationPlayer {
    /// Create a player for tag `name`, or `None` if the sheet has no such tag.
    pub fn new(sheet: &SpriteSheet, name: &str) -> Option<Self> {
        Some(Self::from_animation(sheet.animation(name)?.clone()))
    }

    /// Create a player directly from an [`Animation`] (e.g. [`SpriteSheet::full_animation`]
    /// for sheets without tags).
    pub fn from_animation(anim: Animation) -> Self {
        let (local, forward) = match anim.direction {
            Direction::Reverse => (anim.len().saturating_sub(1), false),
            _ => (0, true),
        };
        Self {
            anim,
            local,
            elapsed: 0.0,
            forward,
        }
    }

    /// Global frame index of the frame currently showing.
    pub fn current_index(&self) -> usize {
        self.anim.from + self.local
    }

    /// UV rect of the frame currently showing, clamped to the sheet's frame range.
    pub fn current_uv(&self, sheet: &SpriteSheet) -> ([f32; 2], [f32; 2]) {
        let last = sheet.frames.len().saturating_sub(1);
        let frame = &sheet.frames[self.current_index().min(last)];
        (frame.uv_min, frame.uv_max)
    }

    /// Accumulate `dt` seconds, stepping through as many frames as their durations allow.
    ///
    /// A `dt` that is zero, negative, NaN or infinite is ignored.
    pub fn advance(&mut self, sheet: &SpriteSheet, dt: f32) {
        let len = self.anim.len();
        // A non-finite `dt` would leave `elapsed` above every duration and loop forever.
        if len <= 1 || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.elapsed += dt;
        // Whole cycles end where they started, so dropping them leaves the frame unchanged
        // and bounds the loop below to one cycle's steps however large `dt` is.
        let cycle = self.cycle_duration(sheet);
        if self.elapsed >= cycle {
            self.elapsed %= cycle;
        }

        loop {
            let dur = self.frame_duration(sheet, self.local);
            if self.elapsed < dur {
                break;
            }
            self.elapsed -= dur;
            self.step(len);
        }
    }

    /// Seconds frame `local` (an offset within the tag) shows for. A missing frame counts as
    /// 0.1 s, and every frame lasts at least 0.1 ms so a zero duration cannot spin the loop.
    fn frame_duration(&self, sheet: &SpriteSheet, local: usize) -> f32 {
        sheet
            .frames
            .get(self.anim.from + local)
            .map_or(0.1, |f| f.duration)
            .max(1e-4)
    }

    /// Seconds until playback returns to the same frame and sweep direction: every frame once,
    /// plus the inner frames a second time on the way back for ping-pong.
    fn cycle_duration(&self, sheet: &SpriteSheet) -> f32 {
        let len = self.anim.len();
        let once: f32 = (0..len).map(|i| self.frame_duration(sheet, i)).sum();
        let back: f32 = match self.anim.direction {
            Direction::PingPong => (1..len - 1).map(|i| self.frame_duration(sheet, i)).sum(),
            Direction::Forward | Direction::Reverse => 0.0,
        };

        once + back
    }

    fn step(&mut self, len: usize) {
        match self.anim.direction {
            Direction::Forward => self.local = (self.local + 1) % len,
            Direction::Reverse => {
                self.local = if self.local == 0 {
                    len - 1
                } else {
                    self.local - 1
                }
            }
            Direction::PingPong => {
                if self.forward {
                    if self.local + 1 >= len {
                        self.forward = false;
                        self.local = len.saturating_sub(2);
                    } else {
                        self.local += 1;
                    }
                } else if self.local == 0 {
                    self.forward = true;
                    self.local = (len > 1) as usize;
                } else {
                    self.local -= 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use game_toolkit_gfx::TextureId;

    use super::AnimationPlayer;
    use crate::sheet::{FrameRect, SpriteSheet};
    use crate::tag::{Animation, Direction};

    /// A sheet of `n` frames, each lasting `dur` seconds, tagged "t" with `dir`.
    fn sheet(n: usize, dur: f32, dir: Direction) -> SpriteSheet {
        let frames = (0..n)
            .map(|_| FrameRect {
                uv_min: [0.0, 0.0],
                uv_max: [1.0, 1.0],
                size: [1, 1],
                duration: dur,
            })
            .collect();
        let mut animations = HashMap::new();
        animations.insert(
            "t".to_string(),
            Animation {
                name: "t".to_string(),
                from: 0,
                to: n - 1,
                direction: dir,
            },
        );
        SpriteSheet {
            texture: TextureId(0),
            size: [1, 1],
            frames,
            animations,
        }
    }

    #[test]
    fn forward_wraps() {
        let s = sheet(3, 0.1, Direction::Forward);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        assert_eq!(p.current_index(), 0);
        p.advance(&s, 0.1);
        assert_eq!(p.current_index(), 1);
        p.advance(&s, 0.1);
        assert_eq!(p.current_index(), 2);
        p.advance(&s, 0.1);
        assert_eq!(p.current_index(), 0);
    }

    #[test]
    fn dt_below_duration_holds_frame() {
        let s = sheet(3, 0.1, Direction::Forward);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        p.advance(&s, 0.05);
        assert_eq!(p.current_index(), 0);
        p.advance(&s, 0.05); // accumulates to one full frame
        assert_eq!(p.current_index(), 1);
    }

    #[test]
    fn duration_rollover_steps_multiple_frames() {
        let s = sheet(4, 0.1, Direction::Forward);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        p.advance(&s, 0.25); // two full frames consumed, 0.05 left over
        assert_eq!(p.current_index(), 2);
    }

    #[test]
    fn reverse_starts_at_end_and_wraps() {
        let s = sheet(3, 0.1, Direction::Reverse);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        assert_eq!(p.current_index(), 2);
        p.advance(&s, 0.1);
        assert_eq!(p.current_index(), 1);
        p.advance(&s, 0.1);
        assert_eq!(p.current_index(), 0);
        p.advance(&s, 0.1);
        assert_eq!(p.current_index(), 2);
    }

    #[test]
    fn pingpong_bounces_at_endpoints() {
        let s = sheet(3, 0.1, Direction::PingPong);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        let seq: Vec<usize> = (0..6)
            .map(|_| {
                let i = p.current_index();
                p.advance(&s, 0.1);
                i
            })
            .collect();
        assert_eq!(seq, vec![0, 1, 2, 1, 0, 1]);
    }

    #[test]
    fn single_frame_tag_is_stable() {
        let s = sheet(1, 0.1, Direction::Forward);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        p.advance(&s, 1.0);
        assert_eq!(p.current_index(), 0);
    }

    /// NaN or infinite `dt` returns at once instead of spinning, and leaves the frame alone.
    #[test]
    fn non_finite_dt_is_ignored() {
        let s = sheet(3, 0.1, Direction::Forward);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            p.advance(&s, dt);
        }
        assert_eq!(p.current_index(), 0);
        p.advance(&s, 0.1);
        assert_eq!(p.current_index(), 1);
    }

    /// A huge finite `dt` wraps whole cycles away instead of stepping through each one.
    #[test]
    fn huge_dt_terminates() {
        for dir in [Direction::Forward, Direction::Reverse, Direction::PingPong] {
            let s = sheet(3, 0.1, dir);
            let mut p = AnimationPlayer::new(&s, "t").unwrap();
            p.advance(&s, 1e30);
            assert!(p.current_index() < 3);
        }
    }

    /// Whole cycles (ping-pong: 0 1 2 1, i.e. 0.4 s) land back on the same frame.
    #[test]
    fn whole_cycles_keep_the_frame() {
        let s = sheet(3, 0.125, Direction::PingPong);
        let mut p = AnimationPlayer::new(&s, "t").unwrap();
        p.advance(&s, 0.125);
        assert_eq!(p.current_index(), 1);
        p.advance(&s, 0.5 * 4.0);
        assert_eq!(p.current_index(), 1);
        p.advance(&s, 0.125);
        assert_eq!(p.current_index(), 2);
    }

    #[test]
    fn wrapped_ping_pong_matches_step_by_step_playback() {
        // Frames 0 1 2 3 2 1 | 0 ...: one cycle is 6 frame times, the inner frames twice.
        let s = sheet(4, 0.125, Direction::PingPong);
        for steps in 0..20 {
            let mut stepped = AnimationPlayer::new(&s, "t").unwrap();
            for _ in 0..steps {
                stepped.advance(&s, 0.125);
            }
            let mut wrapped = AnimationPlayer::new(&s, "t").unwrap();
            wrapped.advance(&s, 0.125 * steps as f32 + 0.75 * 1000.0);
            assert_eq!(
                wrapped.current_index(),
                stepped.current_index(),
                "after {steps} steps"
            );
        }
    }
}
