//! What gives when a host's encoder is too slow for the frame rate asked for, and when it comes
//! back. Decided per window of about three seconds by the video thread.
use std::time::{Duration, Instant};

/// How a window went.
#[derive(Clone, Copy)]
pub struct Window {
    /// Encoding time per new picture, every viewer's encoder together. Zero: there was none.
    pub each: Duration,
    /// It says enough to call the encoder slow (see [`crate::care::busy`]).
    pub busy: bool,
    /// How long the screen has been still.
    pub still: Duration,
}

/// What the stream runs at and could run at.
#[derive(Clone, Copy)]
pub struct Now {
    /// The frame rate asked for, and the one it has.
    pub asked: u32,
    pub fps: u32,
    /// Steps down in size, and how many there are.
    pub notch: u8,
    pub notches: u8,
    /// Every viewer prefers smooth motion over a sharp picture.
    pub smooth: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Size(u8),
    Rate(u32),
}

/// Below this, fewer frames look worse than uneven ones.
const LEAST_FPS: u32 = 20;
/// Between steps, unless the screen has gone still.
const EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Speed {
    changed: Option<Instant>,
    /// Windows in a row that were too slow, or had room for more.
    late: u32,
    roomy: u32,
    /// The size came back because the screen went still: the first slow window takes it down again.
    rested: bool,
    /// How often going back up didn't last; each time it waits twice as long.
    relapses: u32,
    went_up: Option<Instant>,
}

fn frame(fps: u32) -> Duration {
    Duration::from_secs(1) / fps.max(1)
}

/// Pictures a second the encoder makes when it does nothing else. It is what the stream reaches
/// anyway; asked for as a rate they come evenly, and each gets its share of the bitrate.
fn reach(each: Duration) -> u32 {
    (Duration::from_secs(1).as_micros() * 97 / 100 / each.as_micros().max(1)).min(1000) as u32
}

fn down(each: Duration, n: Now) -> Option<Step> {
    if n.smooth && n.notch < n.notches && each * 10 > frame(n.fps) * 9 {
        return Some(Step::Size(n.notch + 1));
    }
    let fps = reach(each).max(LEAST_FPS);
    // Within a tenth nobody sees the difference, and most encoders start over for a new rate.
    (each > frame(n.fps) && fps * 10 < n.fps * 9).then_some(Step::Rate(fps))
}

impl Speed {
    /// The first step of a new stream, from what this format took in an earlier one.
    pub fn start(&mut self, each: Duration, n: Now, now: Instant) -> Option<Step> {
        let step = down(each, n);
        if step.is_some() {
            self.changed = Some(now);
        }
        step
    }

    pub fn review(&mut self, w: Window, n: Now, now: Instant) -> Option<Step> {
        // A still screen shows text: the full size, however slow, costs nothing there.
        if n.notch > 0 && w.still >= Duration::from_secs(2) && self.waited(now, EVERY) {
            self.rested = true;
            return self.take(Step::Size(0), now);
        }
        if w.each.is_zero() {
            return None;
        }
        let step = down(w.each, n).filter(|_| w.busy);
        self.late = if step.is_some() { self.late + 1 } else { 0 };
        if let Some(step) = step {
            self.roomy = 0;
            if self.late < 2 && !self.rested {
                return None;
            }
            if !self.rested && self.went_up.take().is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(60)) {
                self.relapses = (self.relapses + 1).min(4);
            }
            self.rested = false;
            return self.take(step, now);
        }
        // The frame rate first, then the size: going up one costs at most 1.8 times the pixels.
        let up = if n.fps < n.asked {
            let fps = reach(w.each);
            if fps as u64 * 100 >= n.asked as u64 * 115 { Some(Step::Rate(n.asked)) }
            else { (fps * 10 >= n.fps * 12).then_some(Step::Rate(fps.min(n.asked))) }
        } else {
            (n.notch > 0 && w.each * 10 < frame(n.fps) * 4).then(|| Step::Size(n.notch - 1))
        };
        self.roomy = if up.is_some() { self.roomy + 1 } else { 0 };
        let up = up.filter(|_| self.roomy >= 2 && self.waited(now, EVERY * (1 << self.relapses)))?;
        self.went_up = Some(now);
        self.take(up, now)
    }

    /// Whoever watches asked for something else: judge it afresh.
    pub fn restart(&mut self) {
        *self = Speed::default();
    }

    fn waited(&self, now: Instant, long: Duration) -> bool {
        self.changed.is_none_or(|t| now.saturating_duration_since(t) >= long)
    }

    fn take(&mut self, step: Step, now: Instant) -> Option<Step> {
        (self.changed, self.late, self.roomy) = (Some(now), 0, 0);
        Some(step)
    }
}

/// How one encoder's full colour follows its bitrate. It needs about twice the bits: on a link that
/// stays too thin for it the stream goes on in 4:2:0, instead of a soupy picture.
#[derive(Debug, Default)]
pub struct Thin {
    /// Since when the bitrate has been too low for full colour.
    since: Option<Instant>,
    /// That turned full colour off, and since when the bitrate has had room for it again.
    off: bool,
    wide_since: Option<Instant>,
    /// How often a thin link has taken full colour away; each time it waits longer to come back.
    drops: u32,
}

impl Thin {
    /// Whether full colour should go (false) or come back (true) at `kbps`. The same answer comes
    /// again until [`Thin::changed`]. `full`: it is on. `allowed`: its viewers want it and nothing
    /// else keeps it off.
    ///
    /// A dip (a Wi-Fi hiccup) shouldn't cost full colour for the rest of the stream: it comes back
    /// once the bitrate has 10% to spare. Each switch restarts the encoder with a key frame, so a
    /// link that keeps dipping (weak Wi-Fi) waits 60 s the first time, then 2, 4 and at most 8 minutes.
    pub fn review(&mut self, full: bool, allowed: bool, kbps: u32, size: (u32, u32), fps: u32, now: Instant) -> Option<bool> {
        let least = crate::bitrate::full_colour_kbps(size, fps);
        let long = |since: &mut Option<Instant>, most| now.saturating_duration_since(*since.get_or_insert(now)) >= most;
        if full {
            if kbps >= least {
                self.since = None;
                return None;
            }
            return long(&mut self.since, Duration::from_secs(5)).then_some(false);
        }
        if !self.off || !allowed || (kbps as u64) * 100 < least as u64 * 110 {
            self.wide_since = None;
            return None;
        }
        long(&mut self.wide_since, colour_back_after(self.drops)).then_some(true)
    }

    /// The switch [`Thin::review`] asked for was made. One to full colour that failed counts as
    /// another drop (`changed(false)`), so it is tried less often.
    pub fn changed(&mut self, full: bool) {
        *self = Thin { off: !full, drops: self.drops + !full as u32, ..Thin::default() };
    }

    /// Full colour was chosen or taken away for another reason.
    pub fn restart(&mut self) {
        *self = Thin { drops: self.drops, ..Thin::default() };
    }

    /// A thin link keeps full colour off.
    pub fn off(&self) -> bool {
        self.off
    }
}

/// How long there must be room before full colour comes back after its `drops`-th loss.
pub fn colour_back_after(drops: u32) -> Duration {
    Duration::from_secs(60u64 << drops.saturating_sub(1).min(3))
}

/// Full colour that a slow encoder took away. It comes back once encoding has had plenty of room
/// for a while, at a moment when the screen is still: every switch sends a key frame.
#[derive(Default)]
pub struct Colour {
    off: bool,
    drops: u32,
    since: Option<Instant>,
}

impl Colour {
    pub fn dropped(&mut self) {
        (self.off, self.since) = (true, None);
        self.drops += 1;
    }

    /// It was turned off or on by hand.
    pub fn restart(&mut self) {
        *self = Colour::default();
    }

    /// Full colour doubles the work, and more than 60% of the frame time is too much for it.
    pub fn back(&mut self, w: Window, fps: u32, now: Instant) -> bool {
        if !self.off {
            return false;
        }
        if !w.each.is_zero() {
            if w.each * 4 > frame(fps) {
                self.since = None;
                return false;
            }
            self.since.get_or_insert(now);
        }
        let back = w.still >= Duration::from_secs(2) && self.since.is_some_and(|t| now.saturating_duration_since(t) >= colour_back_after(self.drops));
        if back {
            (self.off, self.since) = (false, None);
        }
        back
    }
}

/// Whether an encoder for `one` more pixels a picture still fits in a frame beside those for
/// `running`, which take `each` per picture together. Unknown (zero): it is tried.
pub fn room_for_another(each: Duration, running: &[u64], one: u64, fps: u32) -> bool {
    let all: u64 = running.iter().sum();
    if all == 0 {
        return true;
    }
    // A small picture takes less time, but not in proportion.
    let one = one.max(all / running.len().max(1) as u64 / 3);
    !crate::lanes::overloaded(each.mul_f64((all + one) as f64 / all as f64), frame(fps))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    fn at(t: Instant, s: u64) -> Instant {
        t + Duration::from_secs(s)
    }
    fn busy(us: u64) -> Window {
        Window { each: Duration::from_micros(us), busy: true, still: Duration::ZERO }
    }
    fn sharp(fps: u32) -> Now {
        Now { asked: 60, fps, notch: 0, notches: 3, smooth: false }
    }

    #[test]
    fn full_colour_leaves_a_thin_link_and_comes_back() {
        let (mut thin, t0, size) = (Thin::default(), Instant::now(), (1920, 1080));
        let least = crate::bitrate::full_colour_kbps(size, 60);
        let at = |s: u64| t0 + Duration::from_secs(s);
        // A dip of four seconds costs nothing.
        assert_eq!(thin.review(true, true, least - 1, size, 60, at(0)), None);
        assert_eq!(thin.review(true, true, least - 1, size, 60, at(4)), None);
        assert_eq!(thin.review(true, true, least, size, 60, at(5)), None);
        assert_eq!(thin.review(true, true, least - 1, size, 60, at(6)), None);
        for _ in 0..2 {
            assert_eq!(thin.review(true, true, least - 1, size, 60, at(11)), Some(false), "until it is done");
        }
        thin.changed(false);
        assert!(thin.off());
        // It comes back after a minute with a tenth to spare, and only if it may.
        assert_eq!(thin.review(false, true, least, size, 60, at(100)), None);
        assert_eq!(thin.review(false, true, least * 2, size, 60, at(200)), None);
        assert_eq!(thin.review(false, false, least * 2, size, 60, at(230)), None);
        assert_eq!(thin.review(false, true, least * 2, size, 60, at(240)), None);
        assert_eq!(thin.review(false, true, least * 2, size, 60, at(299)), None);
        assert_eq!(thin.review(false, true, least * 2, size, 60, at(300)), Some(true));
        thin.changed(true);
        // The next time it waits twice as long.
        thin.review(true, true, 1, size, 60, at(400));
        assert_eq!(thin.review(true, true, 1, size, 60, at(405)), Some(false));
        thin.changed(false);
        thin.review(false, true, least * 2, size, 60, at(500));
        assert_eq!(thin.review(false, true, least * 2, size, 60, at(619)), None);
        assert_eq!(thin.review(false, true, least * 2, size, 60, at(620)), Some(true));
        // Off for another reason: not this one's to bring back.
        thin.restart();
        assert_eq!(thin.review(false, true, least * 2, size, 60, at(2000)), None);
    }

    #[test]
    fn a_fast_encoder_is_left_alone() {
        let (mut s, t) = (Speed::default(), Instant::now());
        for i in 0..20 {
            assert_eq!(s.review(busy(16_000), sharp(60), at(t, i * 3)), None);
        }
    }

    #[test]
    fn the_rate_never_goes_below_what_the_encoder_reached() {
        for us in (16_800..60_000).step_by(100) {
            let (mut s, t) = (Speed::default(), Instant::now());
            assert_eq!(s.review(busy(us), sharp(60), t), None, "one window can be a game loading");
            if let Some(step) = s.review(busy(us), sharp(60), at(t, 3)) {
                let Step::Rate(fps) = step else { panic!("the size stays") };
                let reached = 1e6 / us as f64;
                assert!(fps as f64 >= reached * 0.97 - 1. && (fps as f64) < 60., "{us} µs: {fps} for {reached:.1}");
            } else {
                assert!(us < 18_100, "{us} µs");
            }
        }
    }

    #[test]
    fn a_chosen_rate_holds_and_comes_back_with_room() {
        let (mut s, t) = (Speed::default(), Instant::now());
        s.review(busy(22_000), sharp(60), t);
        assert_eq!(s.review(busy(22_000), sharp(60), at(t, 3)), Some(Step::Rate(44)));
        for i in 2..12 {
            assert_eq!(s.review(busy(22_000), sharp(44), at(t, i * 3)), None);
        }
        assert_eq!(s.review(busy(10_000), sharp(44), at(t, 36)), None);
        assert_eq!(s.review(busy(10_000), sharp(44), at(t, 39)), Some(Step::Rate(60)));
        // It doesn't last: the next time takes longer.
        s.review(busy(22_000), sharp(60), at(t, 42));
        assert_eq!(s.review(busy(22_000), sharp(60), at(t, 45)), Some(Step::Rate(44)));
        s.review(busy(10_000), sharp(44), at(t, 75));
        assert_eq!(s.review(busy(10_000), sharp(44), at(t, 78)), None);
        assert_eq!(s.review(busy(10_000), sharp(44), at(t, 106)), Some(Step::Rate(60)));
    }

    #[test]
    fn a_still_screen_says_nothing_about_speed() {
        let (mut s, t) = (Speed::default(), Instant::now());
        for i in 0..20 {
            let w = Window { busy: false, ..busy(40_000) };
            assert_eq!(s.review(w, sharp(60), at(t, i * 3)), None);
        }
    }

    #[test]
    fn smooth_motion_costs_size_first_and_text_gets_it_back() {
        let (mut s, t) = (Speed::default(), Instant::now());
        let n = |notch| Now { notch, notches: 1, smooth: true, ..sharp(60) };
        s.review(busy(30_000), n(0), t);
        assert_eq!(s.review(busy(30_000), n(0), at(t, 3)), Some(Step::Size(1)));
        // No smaller size left: the rate.
        s.review(busy(20_000), n(1), at(t, 6));
        assert_eq!(s.review(busy(20_000), n(1), at(t, 9)), Some(Step::Rate(48)));
        let still = Window { each: Duration::ZERO, busy: false, still: Duration::from_secs(3) };
        assert_eq!(s.review(still, n(1), at(t, 20)), None, "not that soon");
        assert_eq!(s.review(still, n(1), at(t, 40)), Some(Step::Size(0)));
        // Moving again: at once.
        assert_eq!(s.review(busy(30_000), n(0), at(t, 43)), Some(Step::Size(1)));
    }

    #[test]
    fn a_new_stream_starts_where_the_last_one_ended_up() {
        let t = Instant::now();
        assert_eq!(Speed::default().start(22 * MS, sharp(60), t), Some(Step::Rate(44)));
        assert_eq!(Speed::default().start(12 * MS, sharp(60), t), None);
        assert_eq!(Speed::default().start(Duration::ZERO, sharp(60), t), None);
    }

    #[test]
    fn colour_waits_for_room_and_a_still_screen() {
        let (mut c, t) = (Colour::default(), Instant::now());
        let still = Window { each: Duration::ZERO, busy: false, still: Duration::from_secs(4) };
        assert!(!c.back(still, 60, at(t, 500)), "it was never taken away");
        c.dropped();
        assert!(!c.back(still, 60, at(t, 500)), "nothing measured yet");
        assert!(!c.back(busy(4_000), 60, at(t, 510)));
        assert!(!c.back(still, 60, at(t, 560)));
        assert!(!c.back(busy(4_000), 60, at(t, 571)), "moving");
        assert!(c.back(still, 60, at(t, 574)));
        c.dropped();
        c.back(busy(4_000), 60, at(t, 600));
        assert!(!c.back(still, 60, at(t, 700)), "twice as long");
        assert!(!c.back(busy(9_000), 60, at(t, 710)));
        c.back(busy(4_000), 60, at(t, 713));
        assert!(!c.back(still, 60, at(t, 800)), "a slow window starts it over");
        assert!(c.back(still, 60, at(t, 840)));
    }

    #[test]
    fn a_second_encoder_only_where_it_fits() {
        assert!(room_for_another(Duration::ZERO, &[9], 9, 60));
        assert!(room_for_another(5 * MS, &[9], 9, 60));
        assert!(!room_for_another(9 * MS, &[9], 9, 60));
        assert!(!room_for_another(9 * MS, &[9, 9], 9, 60));
        // A phone's small picture beside a big one, and the other way round.
        assert!(room_for_another(8 * MS, &[90], 10, 60) && !room_for_another(5 * MS, &[10], 90, 60));
    }
}
