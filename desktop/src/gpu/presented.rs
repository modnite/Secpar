//! What Metal says about the pictures it showed, counted for the log.
pub struct Times { began: bool, last: f64, shown: u32, missed: u32, late: Vec<u32>, steps: Vec<u32> }
impl Times {
    pub const fn new() -> Self { Self { began: false, last: 0., shown: 0, missed: 0, late: Vec::new(), steps: Vec::new() } }
    /// Drawn at `drawn`, on the display at `at` (seconds of one clock); 0 for never.
    pub fn presented(&mut self, drawn: f64, at: f64) {
        self.began = true;
        if at <= 0. { self.missed += 1; return; }
        self.shown += 1;
        if self.late.len() < 10_000 { self.late.push(((at - drawn).max(0.) * 1e6) as u32); }
        let step = at - self.last;
        // A longer one is a pause of the stream.
        if self.last > 0. && step > 0. && step < 0.1 && self.steps.len() < 10_000 { self.steps.push((step * 1e6) as u32); }
        self.last = at;
    }
    /// None when Metal showed nothing since the last one.
    pub fn report(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.began) { return None; }
        self.late.sort_unstable();
        self.steps.sort_unstable();
        let at = |v: &[u32], share: usize| v.get((v.len() * share / 100).min(v.len().saturating_sub(1))).map_or("-".into(), |us| format!("{:.1}", *us as f32 / 1000.));
        let usual = self.steps.get(self.steps.len() / 2).copied().unwrap_or(0);
        let uneven = self.steps.iter().filter(|s| s.abs_diff(usual) * 4 > usual).count();
        let text = format!("shown {}, never shown {}, drawn to on screen {} ms median {} ms 95%, step {} ms with {uneven} uneven",
            self.shown, self.missed, at(&self.late, 50), at(&self.late, 95), at(&self.steps, 50));
        (self.shown, self.missed) = (0, 0);
        self.late.clear();
        self.steps.clear();
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_uneven_steps_and_pictures_never_shown() {
        let mut times = Times::new();
        assert_eq!(times.report(), None);
        let mut at = 1.;
        for n in 0..61 {
            times.presented(at - 0.005, at);
            at += if n == 30 { 0.0333 } else { 0.0167 };
        }
        times.presented(at, 0.);
        assert_eq!(times.report().unwrap(), "shown 61, never shown 1, drawn to on screen 5.0 ms median 5.0 ms 95%, step 16.7 ms with 1 uneven");
        assert_eq!(times.report(), None);
    }
}
