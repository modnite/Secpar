//! The refresh clock shared by three threads: the display link counts refreshes, the decoder says
//! that a picture has come, the window takes pictures out. Plain code, so the order in which the
//! three meet is tested on any computer. Times are nanoseconds from [`nanos`].
use super::meter::Meter;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// No refresh for this long: the display link has stopped (a display asleep or unplugged), and
/// pictures go by time until it counts again.
const STOPPED: u64 = 100_000_000;
/// The compositor takes what was drawn up to about this long before a refresh.
const LATCH_LEAD: i64 = 1_500_000;
/// SECPAR_PACE_AT_LATCH=1: a held picture goes out this long after the compositor took the last one.
const AFTER_LATCH: i64 = 500_000;

/// A moment as nanoseconds since the first one asked for (never 0, which means "never").
pub fn nanos(at: Instant) -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    at.saturating_duration_since(*START.get_or_init(|| at)).as_nanos() as u64 + 1
}

#[derive(Default)]
pub struct Gate {
    ticks: AtomicU64,
    /// The refresh the newest picture was taken out in.
    shown: AtomicU64,
    /// Draw the window at the next refresh.
    wake: AtomicBool,
    ticked_at: AtomicU64,
    /// When a refresh last asked for a frame, until a picture is taken out.
    woken_at: AtomicU64,
    /// One moment at which the compositor takes the window's picture, and the time between two.
    latch: AtomicU64,
    period: AtomicU64,
    /// Refreshes each picture stays up: two for 60 pictures a second on a 120 Hz display, when the person
    /// wants even motion. Otherwise one, and 0 counts as one.
    every: AtomicU64,
    /// A refresh is counted just after the compositor took its picture (trial.rs).
    pub at_latch: AtomicBool,
    /// For the log.
    pub display: AtomicU32,
    pub measured: AtomicU64,
    pub rebinds: AtomicU32,
    pub recreations: AtomicU32,
    pub meter: Mutex<Meter>,
}

#[derive(Debug, PartialEq)]
pub enum Turn {
    /// The first picture of this refresh.
    Open,
    /// This refresh has had its picture; the next one draws the window.
    Held,
    /// The clock has stopped.
    Timed,
}

impl Gate {
    /// A refresh. Returns whether to draw the window.
    pub fn tick(&self, now: u64) -> bool {
        self.ticked_at.store(now, SeqCst);
        step();
        let tick = self.ticks.fetch_add(1, SeqCst) + 1;
        step();
        // Not this one's turn yet: the wake stays for the next refresh.
        if self.every.load(SeqCst) > 1 && !self.due(tick, self.shown.load(SeqCst)) { return false; }
        step();
        let draw = self.wake.swap(false, SeqCst);
        if draw { self.woken_at.store(now, SeqCst); }
        draw
    }

    /// The picture taken out at refresh `shown` has been up long enough at refresh `tick`.
    fn due(&self, tick: u64, shown: u64) -> bool { tick.wrapping_sub(shown) >= self.every.load(SeqCst).max(1) }
    pub fn every(&self, refreshes: u64) { self.every.store(refreshes, SeqCst); }

    /// A picture was queued. Returns whether to draw the window now; if not, the next refresh does.
    pub fn arrived(&self, now: u64) -> bool {
        if self.stopped(now) { return true; }
        step();
        let shown = self.shown.load(SeqCst);
        step();
        if self.due(self.ticks.load(SeqCst), shown) { return true; }
        step();
        self.wake.store(true, SeqCst);
        // A refresh between the check and the line above saw nothing to draw. Whichever of the
        // two takes the wake back asks for the frame, so it is asked for once.
        step();
        self.due(self.ticks.load(SeqCst), shown) && { step(); self.wake.swap(false, SeqCst) }
    }

    /// The window has a picture to show. The caller holds the queue's lock, as [`Gate::arrived`]'s
    /// caller did when it queued the picture.
    pub fn turn(&self, now: u64) -> Turn {
        if self.stopped(now) { return Turn::Timed; }
        // Only the window writes `shown`, so it can't change here.
        let shown = self.shown.load(SeqCst);
        step();
        if self.due(self.ticks.load(SeqCst), shown) { return Turn::Open; }
        step();
        self.wake.store(true, SeqCst);
        step();
        if self.due(self.ticks.load(SeqCst), shown) { Turn::Open } else { Turn::Held }
    }

    /// A picture was taken out. `more`: another waits for the next refresh. Returns when a refresh
    /// asked for this frame, if one did.
    pub fn released(&self, more: bool) -> Option<u64> {
        // Before `ticks` is read: a refresh after it then finds the wake.
        step();
        self.wake.store(more, SeqCst);
        step();
        let tick = self.ticks.load(SeqCst);
        step();
        self.shown.store(tick, SeqCst);
        match self.woken_at.swap(0, SeqCst) { 0 => None, at => Some(at) }
    }

    /// Nothing waits.
    pub fn idle(&self) { step(); self.wake.store(false, SeqCst); }

    /// Whether this refresh has had its picture.
    #[cfg(test)]
    pub fn used(&self) -> bool { self.ticks.load(SeqCst) == self.shown.load(SeqCst) }

    pub fn stopped(&self, now: u64) -> bool {
        let at = self.ticked_at.load(SeqCst);
        at == 0 || now.saturating_sub(at) >= STOPPED
    }

    /// The display's timing: a moment the compositor takes pictures, and the refresh period.
    pub fn timing(&self, latch: u64, period: u64) {
        self.latch.store(latch, SeqCst);
        self.period.store(period, SeqCst);
    }
    pub fn latch(&self) -> Option<(u64, u64)> {
        let (latch, period) = (self.latch.load(SeqCst), self.period.load(SeqCst));
        (period > 0).then_some((latch, period))
    }
    /// The refresh period in nanoseconds, while the clock runs.
    pub fn refresh(&self, now: u64) -> Option<u64> {
        let period = match self.period.load(SeqCst) { 0 => self.measured.load(SeqCst), period => period };
        (period > 0 && !self.stopped(now)).then_some(period)
    }
}

/// From a display link callback: when the compositor takes the picture for the refresh before the
/// one announced (`until_output` from now). Chromium measured the callback about one and a half
/// refreshes before its output time.
pub fn latch_in(until_output: i64, period: i64) -> i64 {
    until_output - period - LATCH_LEAD
}

/// How long the callback waits so that a refresh is counted just after the compositor took its
/// picture. A held picture then has almost a whole refresh to be drawn, not half of one.
pub fn latch_wait(latch_in: i64, period: i64) -> u64 {
    if period <= 0 { return 0; }
    let wait = (latch_in + AFTER_LATCH).rem_euclid(period);
    // Nearly a whole refresh means the moment has only just passed.
    if wait > period / 4 * 3 { 0 } else { wait as u64 }
}

/// A display or a window: left, top, width, height in points.
pub type Area = [f64; 4];

/// The display that holds the largest part of the window. None: no display does.
pub fn display_of(window: Area, displays: &[(u32, Area)]) -> Option<u32> {
    let shared = |d: &Area| {
        let side = |i: usize| ((window[i] + window[i + 2]).min(d[i] + d[i + 2]) - window[i].max(d[i])).max(0.0);
        side(0) * side(1)
    };
    displays.iter().map(|(id, area)| (*id, shared(area))).filter(|(_, part)| *part > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1)).map(|(id, _)| id)
}

/// What to do about the display link, asked every half second.
#[derive(Debug, PartialEq)]
pub enum Act { Nothing, Rebind(u32), Recreate(u32) }

#[derive(Default)]
pub struct Watch { tried_at: Option<u64>, tries: u32 }
impl Watch {
    /// `bound`: the link's display (None: there is no link). `wanted`: the window's display.
    pub fn check(&mut self, bound: Option<u32>, wanted: u32, stopped: bool, now: u64) -> Act {
        if bound.is_some() && !stopped { self.tries = 0; self.tried_at = None; }
        if bound.is_some_and(|b| b != wanted) { self.tried_at = Some(now); return Act::Rebind(wanted); }
        if bound.is_some() && !stopped { return Act::Nothing; }
        // Once a second, then ever less often: displays may be asleep for hours.
        let pause = (1_000_000_000u64 << self.tries.min(5)).min(30_000_000_000);
        if self.tried_at.is_some_and(|at| now.saturating_sub(at) < pause) { return Act::Nothing; }
        if self.tried_at.is_some() { self.tries += 1; }
        self.tried_at = Some(now);
        Act::Recreate(wanted)
    }
}

/// Between any two reads or writes of the clock; the tests stop threads here.
#[cfg(not(test))]
#[inline(always)]
fn step() {}
#[cfg(test)]
use super::order::step;
