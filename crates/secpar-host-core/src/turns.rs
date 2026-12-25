//! Viewers' frames take turns on the host's upload link. Several viewers capture the same refresh,
//! so their frames were ready in the same few milliseconds and left as one burst, which overflowed
//! the router's queue and cost packets on all of them.
//!
//! Only streams that share that link take part: a viewer on the local network has its own path, and
//! packets through a relay are already spread by the relay's gate. A frame's place is never wider
//! than its share of the frame time, so frames can't fall further behind with every viewer added:
//! three viewers at 120 fps once needed 12 ms out of every 8.3.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A frame leaves over about this long (from 3 ms before its deadline to 1 ms after).
const WIDTH: Duration = Duration::from_millis(4);
/// A viewer that sent nothing for this long isn't counted.
const RECENT: Duration = Duration::from_millis(100);
/// Frames this small are no burst.
const SMALL: usize = 8;
/// For how long after a larger one they still take a place.
const KEPT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Link {
    /// Each viewer's newest place, by its id, and when its last frame over [`SMALL`] was due.
    places: Vec<(u64, Instant, Instant)>,
}

impl Link {
    const fn new() -> Link {
        Link { places: Vec::new() }
    }

    fn next(&mut self, id: u64, due: Instant, interval: Duration, small: bool) -> Instant {
        // A stream whose frames are now a little over [`SMALL`] and now under keeps its place: jumping
        // between the first and the third showed as a frame twice as long.
        let large = if small { self.places.iter().find(|p| p.0 == id).map(|p| p.2).filter(|&t| t + KEPT > due) } else { Some(due) };
        let Some(large) = large else { return due };
        self.places.retain(|(other, at, _)| *other != id && *at + RECENT > due);
        let others = self.places.len() as u32;
        let width = WIDTH.min(interval / (others + 1));
        let mut at = due;
        // After the others that are still going out, in order; at most one place for each of them.
        self.places.sort_by_key(|p| p.1);
        for &(_, other, _) in &self.places {
            if at < other + width && other < at + width {
                at = other + width;
            }
        }
        at = at.min(due + width * others);
        self.places.push((id, at, large));
        at
    }
}

static LINK: Mutex<Link> = Mutex::new(Link::new());
static IDS: AtomicU64 = AtomicU64::new(0);

/// One viewer's place in the order.
pub struct Turn(u64);

impl Default for Turn {
    fn default() -> Self {
        Turn(IDS.fetch_add(1, Ordering::Relaxed))
    }
}

impl Turn {
    /// When a frame of `packets` that is due at `due` goes out. `shares`: its packets go over the
    /// upload link that the other remote viewers use, and not through a relay.
    pub fn next(&self, due: Instant, packets: usize, interval: Duration, shares: bool) -> Instant {
        if !shares {
            return due;
        }
        LINK.lock().unwrap_or_else(|e| e.into_inner()).next(self.0, due, interval, packets <= SMALL)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        LINK.lock().unwrap_or_else(|e| e.into_inner()).places.retain(|p| p.0 != self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(viewers: u64, fps: u32) -> Vec<Vec<Duration>> {
        let (mut link, start, interval) = (Link::default(), Instant::now(), Duration::from_secs(1) / fps);
        (0..fps * 5)
            .map(|n| {
                let due = start + interval * n;
                (0..viewers).map(|v| link.next(v, due, interval, false) - start).collect()
            })
            .collect()
    }

    #[test]
    fn one_viewer_is_never_delayed() {
        for (n, at) in run(1, 60).iter().enumerate() {
            assert_eq!(at[0], Duration::from_secs(1) / 60 * n as u32);
        }
    }

    #[test]
    fn frames_of_several_viewers_dont_overlap() {
        for (viewers, fps) in [(2, 60), (3, 60), (2, 120), (3, 120), (4, 120)] {
            let interval = Duration::from_secs(1) / fps;
            let width = WIDTH.min(interval / viewers as u32) - Duration::from_micros(1);
            for at in run(viewers, fps).iter().skip(1) {
                let mut at = at.clone();
                at.sort();
                assert!(at.windows(2).all(|w| w[1] - w[0] >= width), "{viewers} at {fps}: {at:?}");
            }
        }
    }

    #[test]
    fn delay_doesnt_grow_with_time() {
        for (viewers, fps) in [(2, 60), (3, 60), (3, 120), (4, 120), (8, 120)] {
            let interval = Duration::from_secs(1) / fps;
            for (n, at) in run(viewers, fps).iter().enumerate() {
                let worst = *at.iter().max().unwrap() - interval * n as u32;
                assert!(worst < interval, "{viewers} at {fps}: frame {n} waits {worst:?}");
            }
        }
    }

    #[test]
    fn a_viewer_that_left_holds_nobody_up() {
        let (a, b) = (Turn::default(), Turn::default());
        let (due, interval) = (Instant::now(), Duration::from_millis(16));
        let _ = a.next(due, 40, interval, true);
        assert!(b.next(due, 40, interval, true) > due);
        assert_eq!(b.next(due, 40, interval, false), due, "on the local network");
        let c = Turn::default();
        assert_eq!(c.next(due, 4, interval, true), due, "a small frame");
        assert!(b.next(due, 4, interval, true) > due, "one among larger ones");
        drop(a);
        assert_eq!(b.next(due, 40, interval, true), due);
    }
}
