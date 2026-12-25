//! How long one viewer's video packets are spread over. A burst overflows Wi-Fi queues, so a
//! frame's packets leave over 3 ms. A cable takes them closer together: when both ends are wired
//! and the stream stays on the local network, the spread goes to 2 ms and then 1 ms, one step for
//! every [`CLEAN`] without a lost packet or a late frame. The first of either puts it back to 3 ms
//! for the rest of the stream (a cable into a wireless bridge looks wired from both ends).
use secpar_network::iface::Wired;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The spread every stream starts with, ms.
pub const FULL: u8 = 3;
const LEAST: u8 = 1;
const CLEAN: Duration = Duration::from_secs(10);
/// Frames held up this long on the network, ms over the recent minimum, count as late.
const LATE_MS: u16 = 5;

/// How much earlier a frame of `packets` starts out to a viewer elsewhere. The link there takes longer
/// for a larger one: 100 µs a packet at 100 Mbps. At most the 1.5 ms the frame is ready early anyway.
/// On the local network it takes next to nothing, and starting early would make frames uneven.
pub fn head_start(packets: usize) -> Duration {
    Duration::from_micros((packets.saturating_sub(12) as u64 * 100).min(1_500))
}

/// Whether a client's REPORT says it is on a cable (byte 16, bit 1; absent from older clients).
pub fn report_wired(report: &[u8]) -> bool {
    report.get(16).is_some_and(|flags| flags & 2 != 0)
}

/// What one report says about the way to a viewer.
#[derive(Clone, Copy)]
pub struct Seen {
    pub from: SocketAddr,
    /// The path crosses a relay.
    pub relayed: bool,
    /// The client is on a cable ([`report_wired`]).
    pub wired: bool,
    pub loss_permille: u16,
    /// Queueing on the network, this computer's own delay taken off.
    pub queue_ms: u16,
}

pub struct Spread {
    ms: AtomicU8,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    here: Wired,
    from: Option<SocketAddr>,
    clean: Option<Instant>,
    /// A packet asked for again since the last report.
    resent: bool,
    /// A fault with a short spread: 3 ms from here on.
    spent: bool,
}

impl Default for Spread {
    fn default() -> Self {
        Spread { ms: AtomicU8::new(FULL), state: Mutex::default() }
    }
}

impl Spread {
    /// The spread now, ms.
    pub fn ms(&self) -> u8 {
        self.ms.load(Ordering::Relaxed)
    }

    /// The client asked for a lost packet again.
    pub fn on_nack(&self) {
        self.state.lock().unwrap().resent = true;
    }

    /// Takes one report in; the new spread when it changed.
    pub fn on_report(&self, seen: Seen) -> Option<u8> {
        let local = seen.wired && !seen.relayed && crate::uplink::is_local(seen.from.ip());
        let both = local && self.state.lock().unwrap().here.toward(seen.from.ip());
        self.step(Instant::now(), seen, both)
    }

    fn step(&self, now: Instant, seen: Seen, both_wired: bool) -> Option<u8> {
        let mut s = self.state.lock().unwrap();
        let old = self.ms();
        let moved = s.from.replace(seen.from) != Some(seen.from);
        let fault = std::mem::take(&mut s.resent) || seen.loss_permille > 0 || seen.queue_ms >= LATE_MS;
        s.spent |= fault && old < FULL;
        let ms = if s.spent || !both_wired || moved || fault {
            s.clean = None;
            FULL
        } else if now.duration_since(*s.clean.get_or_insert(now)) >= CLEAN && old > LEAST {
            s.clean = Some(now);
            old - 1
        } else {
            old
        };
        self.ms.store(ms, Ordering::Relaxed);
        (ms != old).then_some(ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen() -> Seen {
        Seen { from: "192.168.1.20:5000".parse().unwrap(), relayed: false, wired: true, loss_permille: 0, queue_ms: 0 }
    }
    /// Reports every 100 ms for `secs`; the spread at the end.
    fn run(s: &Spread, t: &mut Instant, secs: u64, seen: Seen, both: bool) -> u8 {
        for _ in 0..secs * 10 {
            *t += Duration::from_millis(100);
            s.step(*t, seen, both);
        }
        s.ms()
    }

    #[test]
    fn a_clean_cable_goes_to_1_ms_in_two_steps() {
        let (s, mut t) = (Spread::default(), Instant::now());
        assert_eq!(run(&s, &mut t, 9, seen(), true), 3);
        assert_eq!(run(&s, &mut t, 3, seen(), true), 2);
        assert_eq!(run(&s, &mut t, 60, seen(), true), 1);
    }

    #[test]
    fn wifi_at_either_end_keeps_3_ms() {
        let (s, mut t) = (Spread::default(), Instant::now());
        assert_eq!(run(&s, &mut t, 60, seen(), false), 3);
        // The client moves to Wi-Fi and back: no fault, so it may shorten again.
        assert_eq!(run(&s, &mut t, 60, seen(), true), 1);
        assert_eq!(run(&s, &mut t, 1, seen(), false), 3);
        assert_eq!(run(&s, &mut t, 60, seen(), true), 1);
    }

    #[test]
    fn the_first_fault_ends_it_for_the_stream() {
        let lost = |s: &Spread| { s.on_nack(); seen() };
        let loss = |_: &Spread| Seen { loss_permille: 1, ..seen() };
        let late = |_: &Spread| Seen { queue_ms: LATE_MS, ..seen() };
        for fault in [&lost as &dyn Fn(&Spread) -> Seen, &loss, &late] {
            let (s, mut t) = (Spread::default(), Instant::now());
            run(&s, &mut t, 60, seen(), true);
            let bad = fault(&s);
            assert_eq!(s.step(t, bad, true), Some(3));
            assert_eq!(run(&s, &mut t, 120, seen(), true), 3);
        }
    }

    #[test]
    fn a_fault_at_3_ms_only_starts_the_wait_again() {
        let (s, mut t) = (Spread::default(), Instant::now());
        run(&s, &mut t, 9, seen(), true);
        s.step(t, Seen { loss_permille: 4, ..seen() }, true);
        assert_eq!(run(&s, &mut t, 9, seen(), true), 3);
        assert_eq!(run(&s, &mut t, 30, seen(), true), 1);
    }

    #[test]
    fn larger_frames_leave_a_little_earlier() {
        let us = |n| head_start(n).as_micros();
        assert_eq!((us(0), us(12), us(17), us(27), us(500)), (0, 0, 500, 1_500, 1_500));
    }

    #[test]
    fn only_a_wired_local_direct_viewer_is_looked_at() {
        let s = Spread::default();
        for other in [
            Seen { wired: false, ..seen() },
            Seen { relayed: true, ..seen() },
            Seen { from: "203.0.113.7:5000".parse().unwrap(), ..seen() },
        ] {
            assert_eq!(s.on_report(other), None);
        }
        assert!(!report_wired(&[0xff; 16]), "older clients say nothing");
        assert!(!report_wired(&[&[0; 16][..], &[1]].concat()));
        assert!(report_wired(&[&[0; 16][..], &[2]].concat()));
    }
}
