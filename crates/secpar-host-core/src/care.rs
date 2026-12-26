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

/// Whether a viewer's link loses frames often enough to keep older pictures to go back to, which costs a
/// little picture while nothing is lost.
#[derive(Default)]
pub struct Losses {
    last: Option<Instant>,
    often: bool,
}

impl Losses {
    pub fn lost(&mut self, now: Instant) {
        self.often |= self.last.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(60));
        self.last = Some(now);
    }
    /// From the second loss within a minute until five minutes without one.
    pub fn often(&mut self, now: Instant) -> bool {
        self.often &= self.last.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(300));
        self.often
    }
}

/// The last picture sent that the encoder keeps to go back to, by the encoder's number and its frame id.
#[derive(Default, Clone, Copy)]
pub struct Kept(Option<(u32, u32)>);

impl Kept {
    /// Frame `id` went out. `mark`: above bit 0 its number, when it is a kept picture.
    pub fn sent(&mut self, id: u32, key: bool, mark: u32) {
        if key {
            self.0 = None; // the encoder forgot the older ones
        }
        if mark >> 1 != 0 {
            self.0 = Some((mark >> 1, id));
        }
    }
    /// Whether going back heals viewers that miss frame `lost` and maybe later ones: they have the kept
    /// picture, and the encoder (`now`: the number of its kept picture) hasn't replaced it since.
    pub fn heals(&self, now: u32, lost: Option<u32>) -> bool {
        self.0.zip(lost).is_some_and(|((number, id), lost)| number == now && crate::lanes::later_id(id, lost) == lost && id != lost)
    }
    /// How many frames before frame `id` it was, for a frame predicted from it alone; 0 when that is unknown.
    pub fn back(&self, id: u32, mark: u32) -> u16 {
        self.0.filter(|_| mark & 1 != 0).map_or(0, |(_, kept)| u16::try_from(id.wrapping_sub(kept)).unwrap_or(0))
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

    #[test]
    fn a_kept_picture_heals_only_what_was_lost_after_it() {
        let mut k = Kept::default();
        assert!(!k.heals(0, Some(5)) && k.back(9, 1) == 0);
        k.sent(u32::MAX, false, 3 << 1);
        assert!(k.heals(3, Some(0)) && k.heals(3, Some(7)), "ids go round");
        assert!(!k.heals(3, Some(u32::MAX)) && !k.heals(3, Some(u32::MAX - 4)), "the viewer may not have it");
        assert!(!k.heals(4, Some(7)), "a newer one that hasn't gone out yet replaced it");
        assert!(!k.heals(3, None));
        assert_eq!((k.back(4, 1), k.back(4, 0)), (5, 0));
        k.sent(8, true, 0);
        assert!(!k.heals(3, Some(9)));
    }

    #[test]
    fn older_pictures_are_kept_only_while_losses_come_often() {
        let (t, s) = (Instant::now(), Duration::from_secs);
        let mut l = Losses::default();
        assert!(!l.often(t));
        l.lost(t);
        l.lost(t + s(100));
        assert!(!l.often(t + s(101)), "one now and then costs its key frame");
        l.lost(t + s(130));
        assert!(l.often(t + s(131)) && l.often(t + s(400)) && !l.often(t + s(431)));
        l.lost(t + s(440));
        assert!(!l.often(t + s(441)));
    }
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
