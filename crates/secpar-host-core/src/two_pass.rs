//! When an encoder may look at each frame twice (NVIDIA's two-pass mode): only while it finishes
//! well inside the frame time. The second look spreads the bits better, and costs time.

use std::time::{Duration, Instant};

/// Frames per decision, about a second at 60 fps.
const WINDOW: u32 = 60;
/// How long it stays off after it was too slow, doubled every time.
const PAUSE: Duration = Duration::from_secs(20);

pub struct TwoPass {
    on: bool,
    frames: u32,
    us: u64,
    pause: Duration,
    not_before: Option<Instant>,
}

impl Default for TwoPass {
    fn default() -> TwoPass {
        TwoPass { on: false, frames: 0, us: 0, pause: PAUSE, not_before: None }
    }
}

impl TwoPass {
    /// One frame took `us` to encode at `fps`. Says when to turn it on or off.
    pub fn frame(&mut self, now: Instant, us: u64, fps: u32) -> Option<bool> {
        self.frames += 1;
        self.us += us;
        if self.frames < WINDOW {
            return None;
        }
        let share = (self.us / self.frames as u64) as f64 * fps.max(1) as f64 / 1e6;
        (self.frames, self.us) = (0, 0);
        if self.on && share > 1.0 / 3.0 {
            self.not_before = Some(now + self.pause);
            self.pause = (self.pause * 2).min(Duration::from_secs(600));
            self.on = false;
            return Some(false);
        }
        // On at a sixth: the first look costs about as much again.
        if !self.on && share < 1.0 / 6.0 && self.not_before.is_none_or(|t| now >= t) {
            self.on = true;
            return Some(true);
        }
        None
    }

    /// The encoder refused the change.
    pub fn refused(&mut self, now: Instant) {
        self.on = false;
        self.not_before = Some(now + Duration::from_secs(24 * 3600));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn second(t: &mut TwoPass, now: Instant, us: u64) -> Option<bool> {
        (0..WINDOW).find_map(|_| t.frame(now, us, 60))
    }

    #[test]
    fn on_with_time_to_spare_and_off_without() {
        let (mut t, start) = (TwoPass::default(), Instant::now());
        let at = |s| start + Duration::from_secs(s);
        assert_eq!(second(&mut t, at(0), 4_000), None, "a quarter of the frame leaves no room for a second look");
        assert_eq!(second(&mut t, at(1), 2_000), Some(true));
        assert_eq!(second(&mut t, at(2), 4_000), None, "under a third: stays");
        assert_eq!(second(&mut t, at(3), 6_000), Some(false));
        assert_eq!(second(&mut t, at(4), 2_000), None, "not back at once");
        assert_eq!(second(&mut t, at(24), 2_000), Some(true));
        assert_eq!(second(&mut t, at(25), 6_000), Some(false));
        assert_eq!(second(&mut t, at(50), 2_000), None, "waits longer the second time");
        assert_eq!(second(&mut t, at(66), 2_000), Some(true));
        t.refused(at(67));
        assert_eq!(second(&mut t, at(700), 2_000), None);
    }
}
