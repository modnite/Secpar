//! Where the stream's delay comes from, for Stats for nerds: the host's and the network's part come
//! with the stream (`secpar_stream::delay`), decoding and display are timed here.
use secpar_stream::delay::Arrival;
use std::{sync::Mutex, time::Duration};

#[derive(Clone, Copy)]
struct Mean { sum: Duration, n: u32, shown: Option<f32> }
impl Mean {
    const NEW: Self = Self { sum: Duration::ZERO, n: 0, shown: None };
    fn add(&mut self, took: Duration) {
        if took < Duration::from_secs(1) { self.sum += took; self.n += 1; }
    }
    fn take(&mut self) -> Option<f32> {
        if self.n > 0 {
            let ms = self.sum.as_secs_f32() * 1000. / self.n as f32;
            self.shown = Some(self.shown.map_or(ms, |old| old + (ms - old) * 0.3));
            (self.sum, self.n) = (Duration::ZERO, 0);
        }
        self.shown
    }
}
/// Decode, display.
static HERE: Mutex<[Mean; 2]> = Mutex::new([Mean::NEW; 2]);

/// From a frame's arrival until its picture was ready.
pub fn decoded(took: Duration) { HERE.lock().unwrap()[0].add(took); }
/// From there until it was drawn.
pub fn drawn(took: Duration) { HERE.lock().unwrap()[1].add(took); }
/// A new stream starts counting again.
pub fn reset() { *HERE.lock().unwrap() = [Mean::NEW; 2]; }

pub type Parts = Vec<(&'static str, f32)>;

/// Each part's name and time in ms, in the order a frame goes through them. A part nobody measured
/// is left out.
pub fn parts(arrival: Option<Arrival>) -> Parts {
    let [decode, display] = &mut *HERE.lock().unwrap();
    rows(arrival, decode.take(), display.take())
}
fn rows(arrival: Option<Arrival>, decode: Option<f32>, display: Option<f32>) -> Parts {
    let mut rows = Vec::new();
    if let Some(a) = arrival {
        match a.host {
            Some([capture, encode, send]) => rows.extend([("Capture", capture), ("Encode", encode), ("Send", send), ("Network", a.network)]),
            None => rows.push(("Host and network", a.network)),
        }
    }
    rows.extend(decode.map(|ms| ("Decode", ms)));
    rows.extend(display.map(|ms| ("Display", ms)));
    rows
}

pub fn label(ms: f32) -> String {
    if ms < 0.5 { "<1 ms".into() } else { format!("{ms:.0} ms") }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_older_host_has_one_row_and_unmeasured_parts_have_none() {
        let names = |rows: Parts| rows.iter().map(|r| r.0).collect::<Vec<_>>();
        let new = Arrival { host: Some([2., 4., 5.]), network: 3. };
        assert_eq!(names(rows(Some(new), Some(4.), Some(8.))), ["Capture", "Encode", "Send", "Network", "Decode", "Display"]);
        assert_eq!(names(rows(Some(Arrival { host: None, network: 14. }), Some(4.), None)), ["Host and network", "Decode"]);
        assert!(rows(None, None, None).is_empty());
        assert_eq!((label(0.2), label(12.6)), ("<1 ms".into(), "13 ms".into()));
    }
}
