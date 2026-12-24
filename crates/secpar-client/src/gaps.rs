//! Finds gaps in the stream's packets that come at an even pace. A Mac's AirDrop radio (awdl0)
//! takes the Wi-Fi away for some 50 to 100 ms about once a second, and that looks like this.
use std::time::{Duration, Instant};

const SHORT: Duration = Duration::from_millis(40);
const LONG: Duration = Duration::from_millis(400);
/// Packets a second before a gap: a still screen has gaps of its own.
const STEADY: f32 = 50.;
/// Fewer gaps than this prove no pace.
const ENOUGH: usize = 5;

#[derive(Default)]
pub struct Gaps {
    last: Option<Instant>,
    /// Since the last gap: its end, and the packets after it.
    run: Option<(Instant, u32)>,
    found: Vec<(Instant, Duration)>,
}
impl Gaps {
    /// A packet arrived.
    pub fn add(&mut self, now: Instant) {
        let quiet = self.last.replace(now).map_or(Duration::ZERO, |l| now.saturating_duration_since(l));
        let (began, packets) = self.run.get_or_insert((now, 0));
        if quiet >= SHORT {
            let lasted = now.saturating_duration_since(*began).saturating_sub(quiet).as_secs_f32().max(0.1);
            if quiet <= LONG && *packets as f32 / lasted >= STEADY && self.found.len() < 256 {
                self.found.push((now, quiet));
            }
            (*began, *packets) = (now, 0);
        }
        *packets += 1;
    }
    /// The line for the log about the gaps since the last call, when they came at an even pace.
    pub fn take(&mut self) -> Option<String> {
        let found = std::mem::take(&mut self.found);
        let ends: Vec<Instant> = found.iter().map(|f| f.0).collect();
        let every = pace(&ends)?;
        let longest = found.iter().map(|f| f.1).max()?;
        let sum: Duration = found.iter().map(|f| f.1).sum();
        Some(format!("{} even gaps, one every {} ms, {} ms avg, {} ms longest", found.len(), every.as_millis(),
            (sum / found.len() as u32).as_millis(), longest.as_millis()))
    }
}

/// The time between `ends` when most follow each other evenly. One may be missing here and there.
fn pace(ends: &[Instant]) -> Option<Duration> {
    if ends.len() < ENOUGH {
        return None;
    }
    let steps: Vec<f32> = ends.windows(2).map(|w| (w[1] - w[0]).as_secs_f32()).collect();
    let mut sorted = steps.clone();
    sorted.sort_by(f32::total_cmp);
    let every = sorted[sorted.len() / 2];
    if !(0.3..=3.).contains(&every) {
        return None;
    }
    let even = steps.iter().filter(|s| {
        let times = (*s / every).round();
        (1. ..=3.).contains(&times) && (*s - times * every).abs() <= every * 0.15
    }).count();
    (even * 5 >= steps.len() * 4).then(|| Duration::from_secs_f32(every))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten seconds of packets 4 ms apart, with a gap of `ms` at each of `at` (milliseconds).
    fn stream(at: &[u64], ms: u64) -> Option<String> {
        let start = Instant::now();
        let mut g = Gaps::default();
        for t in (0..10_000).step_by(4).filter(|t| !at.iter().any(|a| (*a..a + ms).contains(t))) {
            g.add(start + Duration::from_millis(t));
        }
        g.take()
    }

    #[test]
    fn even_gaps_are_named() {
        let line = stream(&[600, 1624, 2648, 3672, 4696, 5720, 6744, 7768, 8792], 80).unwrap();
        assert_eq!(line, "9 even gaps, one every 1024 ms, 84 ms avg, 84 ms longest");
        assert!(line.len() <= 90, "the log cuts longer lines");
        assert!(stream(&[600, 1650, 2620, 4700, 5710, 6760, 7750], 60).is_some(), "a little uneven, one missing");
    }

    #[test]
    fn other_gaps_are_not() {
        assert_eq!(stream(&[], 0), None);
        assert_eq!(stream(&[600, 1624, 2648], 80), None, "too few");
        assert_eq!(stream(&[600, 900, 2900, 3300, 5900, 6200, 8800], 80), None, "no pace");
        assert_eq!(stream(&[600, 1624, 2648, 3672, 4696, 5720], 20), None, "too short to see");
        assert_eq!(stream(&[600, 2000, 3400, 4800, 6200, 7600], 600), None, "an outage, not the radio");
    }

    #[test]
    fn a_still_screen_has_gaps_of_its_own() {
        // A blinking cursor: three packets twice a second.
        let start = Instant::now();
        let mut g = Gaps::default();
        for blink in 0..20 {
            for p in 0..3 { g.add(start + Duration::from_millis(blink * 350 + p)); }
        }
        assert_eq!(g.take(), None);
    }

    #[test]
    fn each_log_line_starts_over() {
        let start = Instant::now();
        let mut g = Gaps::default();
        for t in (0..10_000u64).step_by(4).filter(|t| t % 1000 >= 80) { g.add(start + Duration::from_millis(t)); }
        assert!(g.take().is_some());
        assert_eq!(g.take(), None);
    }
}
