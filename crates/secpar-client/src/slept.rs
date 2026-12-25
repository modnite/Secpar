//! Notices that this computer slept. `Instant` stands still during sleep on macOS and Linux, so
//! every timeout here thinks no time passed. A second clock that keeps counting shows the gap.
//! Neither clock can be set, so a new date or time never looks like sleep.
use std::time::{Duration, Instant};

/// The host ends a stream after this much silence.
pub const HOST_WAITS: Duration = Duration::from_secs(5);
/// How long after a short sleep the host's packets may take to show up again.
const GRACE: Duration = Duration::from_secs(2);

/// Time since boot, sleep included. None on Windows, where `Instant` counts sleep itself.
fn since_boot() -> Option<Duration> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        #[repr(C)]
        struct Timespec {
            secs: std::ffi::c_long,
            nanos: std::ffi::c_long,
        }
        unsafe extern "C" {
            fn clock_gettime(clock: i32, out: *mut Timespec) -> i32;
        }
        // CLOCK_MONOTONIC_RAW on macOS, CLOCK_BOOTTIME on Linux.
        const CLOCK: i32 = if cfg!(target_os = "macos") { 4 } else { 7 };
        let mut t = Timespec { secs: 0, nanos: 0 };
        // SAFETY: fills the struct it is given.
        (unsafe { clock_gettime(CLOCK, &mut t) } == 0).then(|| Duration::new(t.secs as u64, t.nanos as u32))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    None
}

/// Both clocks, read together: `all` counts sleep and is read between the other two.
#[derive(Clone, Copy)]
struct Reading {
    before: Duration,
    all: Duration,
    after: Duration,
}

/// The sleep between two readings, never more than there was: a pause between two clock reads
/// (a busy machine, a debugger) only makes it smaller.
fn between(old: Reading, new: Reading) -> Duration {
    (new.all + old.before).saturating_sub(new.after + old.all)
}

pub struct Watch {
    base: Instant,
    last: Option<Reading>,
}
impl Default for Watch {
    fn default() -> Self {
        let mut w = Watch { base: Instant::now(), last: None };
        w.last = w.read();
        w
    }
}
impl Watch {
    fn read(&self) -> Option<Reading> {
        let before = self.base.elapsed();
        let all = since_boot()?;
        Some(Reading { before, all, after: self.base.elapsed() })
    }
    /// How long the computer slept since the last call.
    pub fn take(&mut self) -> Duration {
        let now = self.read();
        let slept = self.last.zip(now).map_or(Duration::ZERO, |(old, new)| between(old, new));
        self.last = now.or(self.last);
        slept
    }
}

/// Whether the host has given up on the stream after a sleep of `slept`: surely after a long one,
/// and after a short one when nothing arrives any more.
pub fn stream_over(slept: Duration, awake: Duration, silent: Duration) -> bool {
    slept >= crate::session::RIDE_OUT || slept >= HOST_WAITS && awake >= GRACE && silent >= GRACE
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(n: f32) -> Duration {
        Duration::from_secs_f32(n)
    }
    fn at(awake: f32, all: f32) -> Reading {
        Reading { before: s(awake), all: s(all), after: s(awake) }
    }

    #[test]
    fn only_sleep_counts() {
        assert_eq!(between(at(1., 101.), at(1.5, 101.5)), Duration::ZERO);
        assert_eq!(between(at(1., 101.), at(90., 190.)), Duration::ZERO, "a slow machine or a debugger");
        assert_eq!(between(at(1., 101.), at(2., 162.)), s(60.));
        assert_eq!(between(at(1., 101.), at(2., 101.5)), Duration::ZERO);
    }

    #[test]
    fn a_pause_between_the_clocks_is_not_sleep() {
        let old = at(1., 101.);
        for paused in [Reading { before: s(2.), all: s(142.), after: s(42.) }, Reading { before: s(2.), all: s(102.), after: s(42.) }] {
            assert_eq!(between(old, paused), Duration::ZERO);
            assert_eq!(between(paused, at(43., 143.)), Duration::ZERO);
        }
    }

    #[test]
    fn the_real_clocks_agree_while_awake() {
        let mut w = Watch::default();
        std::thread::sleep(Duration::from_millis(30));
        assert!(w.take() < Duration::from_millis(5));
    }

    #[test]
    fn a_stream_ends_only_when_the_host_gave_up() {
        assert!(!stream_over(s(0.), s(100.), s(14.)), "never slept: the ordinary timeout decides");
        assert!(!stream_over(s(4.), s(10.), s(10.)));
        assert!(!stream_over(s(8.), s(1.), s(1.)), "the network needs a moment");
        assert!(!stream_over(s(8.), s(10.), s(0.1)), "packets still arrive");
        assert!(stream_over(s(8.), s(2.), s(2.)));
        assert!(stream_over(s(20.), s(0.), s(0.)));
    }
}
