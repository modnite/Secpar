//! When a host replaces, restarts or gives up on a video encoder. Used by the video thread.
use std::time::{Duration, Instant};

/// Whether the last `window` says enough about how fast encoding is. `pictures` were new, out of
/// `slots` encoded, and took `spent` together. A still screen says nothing: its few frames are slow
/// because the GPU clocks down. But an encoder that takes 40 ms a frame never reaches 30 pictures
/// a second either; what gives it away is that it works most of the time.
pub fn busy(pictures: u32, slots: u32, spent: Duration, window: Duration) -> bool {
    let steady = pictures * 4 >= slots * 3;
    let many = pictures as u128 * 1000 >= 30 * window.as_millis();
    steady && (many || (pictures >= 20 && spent * 10 >= window * 6))
}

/// Failed frames in a row, or nearly: an encoder that fails, restarts, gives a frame and fails again
/// is still a broken one.
#[derive(Default)]
pub struct Failures {
    count: u32,
    good: u32,
}

/// Frames without a failure after which the earlier ones are forgotten (2 s at 60 fps).
const FORGOTTEN_AFTER: u32 = 120;

impl Failures {
    /// One more; how many that makes.
    pub fn failed(&mut self) -> u32 {
        self.good = 0;
        self.count += 1;
        self.count
    }
    /// The encoder gave out `frames`.
    pub fn made(&mut self, frames: usize) {
        self.good = self.good.saturating_add(frames as u32);
        if self.good >= FORGOTTEN_AFTER {
            self.count = 0;
        }
    }
}

/// An encoder that won't change its bitrate while it runs is opened again for a new one, with a key
/// frame, so not for every change. A link that can no longer carry the picture can't wait long.
fn reopen_after(current: u32, wanted: u32) -> Duration {
    Duration::from_secs(if wanted > current { 15 } else if wanted as u64 * 4 > current as u64 * 3 { 5 } else { 1 })
}

/// Bitrate changes for one viewer's encoder.
#[derive(Default)]
pub struct Rates {
    reopened: Option<Instant>,
    /// The encoder opened then has refused a change too.
    refused: bool,
}

impl Rates {
    /// The bitrate to run at after `now`, going from `current` to `wanted`, and whether the encoder
    /// has to be opened again for it. `change` asks the running one. A refused change waits while
    /// the last reopening is recent, so `current` is what it answers then.
    pub fn follow(&mut self, now: Instant, current: u32, wanted: u32, change: impl FnOnce(u32) -> bool) -> (u32, bool) {
        if current == wanted {
            return (current, false);
        }
        let recent = self.reopened.is_some_and(|t| now.saturating_duration_since(t) < reopen_after(current, wanted));
        // The video thread comes by about every millisecond, and asking costs the encoder a flush.
        if recent && self.refused {
            return (current, false);
        }
        if change(wanted) {
            return (wanted, false);
        }
        self.refused = recent;
        if recent {
            return (current, false);
        }
        self.reopened = Some(now);
        (wanted, true)
    }
}

/// Checks that a refresh sweep carries its recovery point mark. Without one clients can't tell when
/// the picture is whole again, and each loss would freeze them until they ask for a key frame.
#[derive(Default)]
pub struct SweepMark {
    left: u32,
}

impl SweepMark {
    /// A sweep of `frames` begins; up to four older frames may still come out of the encoder first.
    pub fn begin(&mut self, frames: u32) {
        self.left = frames + 4;
    }
    /// A frame came out. True when the whole sweep passed without a mark.
    pub fn frame(&mut self, marked: bool) -> bool {
        if marked || self.left == 0 {
            self.left = 0;
            return false;
        }
        self.left -= 1;
        self.left == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const WINDOW: Duration = Duration::from_secs(3);
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_very_slow_encoder_counts_as_busy_and_a_still_screen_does_not() {
        assert!(busy(180, 180, ms(180 * 11), WINDOW), "60 fps");
        assert!(busy(75, 75, ms(75 * 40), WINDOW), "25 fps because each frame takes 40 ms");
        assert!(busy(72, 72, ms(72 * 35), WINDOW), "24 fps asked for, 35 ms each");
        assert!(!busy(72, 72, ms(72 * 10), WINDOW), "24 fps with time to spare");
        assert!(!busy(6, 6, ms(6 * 14), WINDOW), "a clock and a caret");
        assert!(!busy(60, 180, ms(60 * 35), WINDOW), "mostly repeats");
        assert!(!busy(0, 0, Duration::ZERO, WINDOW));
    }

    #[test]
    fn an_encoder_that_gives_a_frame_between_failures_still_runs_out() {
        let mut f = Failures::default();
        for n in 1..=4 {
            assert_eq!(f.failed(), n);
            f.made(0);
            f.made(1);
        }
        f.made(119);
        assert_eq!(f.failed(), 1, "forgotten after two good seconds");
    }

    #[test]
    fn a_sweep_without_its_mark_is_noticed_once() {
        let mut m = SweepMark::default();
        assert!(!m.frame(false), "no sweep");
        m.begin(6);
        assert!((0..9).all(|_| !m.frame(false)));
        assert!(m.frame(false));
        assert!(!m.frame(false));
        m.begin(6);
        assert!(!m.frame(false) && !m.frame(true));
        assert!((0..20).all(|_| !m.frame(false)));
    }

    #[test]
    fn a_refused_bitrate_opens_the_encoder_again_but_not_on_every_change() {
        let t = Instant::now();
        let mut r = Rates::default();
        assert_eq!(r.follow(t, 8000, 6000, |_| true), (6000, false));
        assert_eq!(r.follow(t, 6000, 4000, |_| false), (4000, true));
        assert_eq!(r.follow(t + ms(50), 4000, 3500, |_| true), (3500, false), "the new encoder may take it");
        assert_eq!(r.follow(t + ms(100), 3500, 4000, |_| false), (3500, false));
        assert_eq!(r.follow(t + ms(101), 3500, 4000, |_| panic!("asked again too soon")), (3500, false));
        assert_eq!(r.follow(t + ms(5000), 3500, 2500, |_| false), (2500, true));
        assert_eq!(r.follow(t + ms(7000), 2500, 3000, |_| false), (2500, false), "a raise waits");
        assert_eq!(r.follow(t + ms(7001), 2500, 1000, |_| false), (1000, true), "a deep cut does not");
        assert_eq!(r.follow(t + ms(20000), 2500, 2500, |_| panic!("nothing changed")), (2500, false));
    }
}
