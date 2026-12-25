//! Letting up to three pictures be in the decoder at once, on a Mac. Only for streams whose pictures
//! take most of the time until the next one: everything else is decoded one at a time, as before.
use std::{collections::VecDeque, time::Duration};

pub const MOST: usize = 3;
/// Pictures measured before deciding.
const WINDOW: u32 = 60;
/// Failures after which this decoder stays with one at a time.
const TRIES: u8 = 3;

#[derive(Default)]
pub struct Overlap { on: bool, count: u32, total: Duration, stops: u8 }
impl Overlap {
    pub fn on(&self) -> bool { self.on }
    /// One picture decoded by itself. True when that turned overlapping on.
    pub fn took(&mut self, took: Duration, fps: u32) -> bool {
        if self.on || self.stops >= TRIES { return false; }
        self.count += 1;
        self.total += took;
        if self.count < WINDOW { return false; }
        // 70% of the time a picture has.
        self.on = self.total.as_secs_f64() / self.count as f64 >= 0.7 / fps.max(1) as f64;
        (self.count, self.total) = (0, Duration::ZERO);
        self.on
    }
    /// Back to one at a time. `failed`: not only for a moment.
    pub fn stop(&mut self, failed: bool) {
        self.stops += u8::from(self.on && failed);
        (self.on, self.count, self.total) = (false, 0, Duration::ZERO);
    }
}

/// The pictures in the decoder, by number, so that an error finds its own.
pub struct Flight<T> { next: usize, out: VecDeque<(usize, T)>, shown: usize, quiet: u8, failed: bool }
impl<T> Default for Flight<T> {
    fn default() -> Self { Self { next: 1, out: VecDeque::new(), shown: 0, quiet: 0, failed: false } }
}
impl<T> Flight<T> {
    pub fn len(&self) -> usize { self.out.len() }
    pub fn failed(&self) -> bool { self.failed }
    pub fn fail(&mut self) { self.failed = true; }
    /// Never 0, which stands for a picture decoded by itself.
    pub fn leave(&mut self, picture: T) -> usize {
        self.next += 1;
        self.out.push_back((self.next, picture));
        self.next
    }
    /// The decoder is done with `number`. Returns it when it can be shown: pictures after a failed one
    /// may build on it, and one that comes after its successor is late.
    pub fn land(&mut self, number: usize, fine: bool, has_picture: bool) -> Option<T> {
        let at = self.out.iter().position(|(n, _)| *n == number)?;
        let (_, picture) = self.out.remove(at)?;
        self.quiet = if has_picture { 0 } else { self.quiet + 1 };
        self.failed |= !fine || self.quiet >= 30;
        if self.failed || !has_picture || number < self.shown { return None; }
        self.shown = number;
        Some(picture)
    }
    /// All are back. Returns whether one failed, and starts over.
    pub fn clear(&mut self) -> bool {
        self.out.clear();
        self.quiet = 0;
        std::mem::take(&mut self.failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn only_slow_pictures_overlap() {
        let mut overlap = Overlap::default();
        for _ in 0..600 { assert!(!overlap.took(5 * MS, 120), "5 of 8.3 ms"); }
        for _ in 0..600 { assert!(!overlap.took(10 * MS, 60), "10 of 16.7 ms"); }
        assert!((0..60).any(|_| overlap.took(7 * MS, 120)));
        assert!(overlap.on());
        // A loss only pauses it, failures end it.
        for _ in 0..10 { overlap.stop(false); assert!((0..60).any(|_| overlap.took(7 * MS, 120))); }
        for _ in 0..2 { overlap.stop(true); assert!((0..60).any(|_| overlap.took(7 * MS, 120))); }
        overlap.stop(true);
        assert!(!(0..600).any(|_| overlap.took(7 * MS, 120)));
    }

    #[test]
    fn an_error_finds_its_own_picture() {
        let mut flight = Flight::default();
        let n: Vec<usize> = ["a", "b", "c", "d"].into_iter().map(|p| flight.leave(p)).collect();
        assert_eq!(flight.len(), 4);
        assert_eq!(flight.land(n[0], true, true), Some("a"));
        assert_eq!(flight.land(n[2], true, true), Some("c"));
        assert_eq!(flight.land(n[1], true, true), None, "c is on screen already");
        assert_eq!(flight.land(n[1], true, true), None, "twice");
        let e = flight.leave("e");
        assert_eq!(flight.land(n[3], false, false), None);
        assert_eq!(flight.land(e, true, true), None, "it builds on the failed one");
        assert!(flight.failed() && flight.clear() && !flight.clear());
        let f = flight.leave("f");
        assert_eq!(flight.land(f, true, true), Some("f"));
        for _ in 0..30 { let n = flight.leave("g"); assert_eq!(flight.land(n, true, false), None); }
        assert!(flight.failed(), "nothing comes out any more");
    }
}
