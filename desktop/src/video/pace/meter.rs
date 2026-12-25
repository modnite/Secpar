//! What the pacing did, for the log. "Refresh" here is the compositor's estimated turn to take the
//! window's picture, which is what decides whether a picture is ever seen.
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering::Relaxed;
use super::{gate::Gate, trial::{Smaller, Trial}};

/// Longer than this without a picture is a still screen or a stalled stream, not a missed refresh.
const PAUSE: u64 = 100_000_000;

#[derive(Default)]
pub struct Meter {
    fps: u32,
    last: Option<u64>,
    pictures: u32,
    /// Pictures shown by time while the display link did not count.
    timed: u32,
    missed: u64,
    pauses: u32,
    doubled: u32,
    /// Decides over the whole stream, not from one report to the next.
    trial: Trial,
    smaller: Smaller,
    /// Microseconds from a refresh asking for a frame to the end of its swap.
    drawing: Vec<u32>,
}

impl Meter {
    /// A new picture's swap returned at `now`. `woken`: when a refresh asked for the frame.
    /// Returns whether to release at the latch.
    fn swapped(&mut self, now: u64, woken: Option<u64>, timing: Option<(u64, u64)>) -> bool {
        let doubled = self.doubled;
        self.count(now, woken, timing);
        let drawing = woken.map(|at| (now.saturating_sub(at) / 1000) as u32);
        super::SMALLER.store(self.smaller.picture(drawing, super::MAY_SHRINK.load(Relaxed)), Relaxed);
        self.trial.picture(self.doubled > doubled, drawing)
    }
    pub fn other_display(&mut self) { self.trial.restart(); }
    fn count(&mut self, now: u64, woken: Option<u64>, timing: Option<(u64, u64)>) {
        self.pictures += 1;
        if let Some(at) = woken { if self.drawing.len() < 4096 { self.drawing.push((now.saturating_sub(at) / 1000) as u32); } }
        let last = self.last.replace(now);
        let (Some(last), Some((latch, period))) = (last, timing) else { return };
        let turn = |at: u64| (at as i64 - latch as i64).div_euclid(period as i64);
        let turns = (turn(now) - turn(last)).max(0) as u64;
        // A stream of 60 on 144 Hz has a picture every second or third refresh.
        let expected = ((1e9 / self.fps.max(1) as f64 / period as f64 - 0.05).ceil() as u64).max(1);
        if turns == 0 { self.doubled += 1; }
        else if now - last > PAUSE { self.pauses += 1; }
        else { self.missed += turns.saturating_sub(expected); }
    }

    fn report(&mut self) -> String {
        self.drawing.sort_unstable();
        let ms = |n: Option<&u32>| n.map_or("-".to_string(), |us| format!("{:.1}", *us as f32 / 1000.));
        let text = format!("pictures {} (by time {}), refreshes without a new picture {} (pauses {}), two pictures in one refresh {}, refresh to swapped {} ms median {} ms worst ({} drawn at a refresh)",
            self.pictures, self.timed, self.missed, self.pauses, self.doubled,
            ms(self.drawing.get(self.drawing.len() / 2)), ms(self.drawing.last()), self.drawing.len());
        *self = Meter { fps: self.fps, last: self.last, trial: std::mem::take(&mut self.trial), smaller: std::mem::take(&mut self.smaller), ..Default::default() };
        text
    }
}

/// The picture taken out for the frame being drawn.
static DRAWING: Mutex<Option<(Arc<Gate>, Option<u64>)>> = Mutex::new(None);

/// A picture was taken out of the queue for this frame.
pub fn taken(gate: &Arc<Gate>, fps: u32, timed: bool, woken: Option<u64>) {
    let mut meter = gate.meter.lock().unwrap();
    meter.fps = fps;
    meter.timed += u32::from(timed);
    drop(meter);
    *DRAWING.lock().unwrap() = Some((gate.clone(), woken));
}

/// The window's frame was drawn and its swap returned.
pub fn swapped(now: std::time::Instant) {
    let Some((gate, woken)) = DRAWING.lock().unwrap().take() else { return };
    let timing = gate.latch();
    let at_latch = gate.meter.lock().unwrap().swapped(super::gate::nanos(now), woken, timing);
    gate.at_latch.store(at_latch, Relaxed);
}

pub fn report(gate: &Gate) -> String {
    use Relaxed;
    let measured = gate.measured.load(Relaxed);
    let hz = if measured == 0 { 0.0 } else { 1e9 / measured as f64 };
    format!("display {} at {hz:.2} Hz, display changes {}, clock restarts {}, {}",
        gate.display.load(Relaxed), gate.rebinds.load(Relaxed), gate.recreations.load(Relaxed), gate.meter.lock().unwrap().report())
}

#[cfg(test)]
mod tests {
    use super::*;
    const MS: u64 = 1_000_000;

    #[test]
    fn counts_doubled_and_missed_refreshes() {
        let mut m = Meter { fps: 60, ..Default::default() };
        // Taken at 5, 21, 37 ... ms (16 ms apart to keep the sums plain).
        let t = Some((5 * MS, 16 * MS));
        for at in [1, 17, 33] { m.swapped(at * MS, None, t); }
        assert_eq!((m.doubled, m.missed), (0, 0));
        m.swapped(36 * MS, None, t); // the turn at 37 has two
        m.swapped(60 * MS, Some(57 * MS), t); // the turn at 53 has none
        assert_eq!((m.doubled, m.missed, m.pauses), (1, 1, 0));
        m.swapped(400 * MS, None, t);
        assert_eq!((m.missed, m.pauses), (1, 1));
        let text = m.report();
        assert!(text.contains("3.0 ms median 3.0 ms worst (1 drawn"), "{text}");
        assert_eq!((m.pictures, m.doubled), (0, 0));
    }

    #[test]
    fn a_slower_stream_misses_nothing() {
        let mut m = Meter { fps: 60, ..Default::default() };
        let t = Some((0, 6_944_444));
        for i in 1..60u64 { m.swapped(i * 16_666_667, None, t); }
        assert_eq!((m.doubled, m.missed), (0, 0));
    }
}
