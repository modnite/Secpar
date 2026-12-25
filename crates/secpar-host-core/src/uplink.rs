//! One upload link for every stream that leaves the local network. Each stream's bitrate
//! controller only sees its own path, so two remote viewers (a phone and a laptop on the same
//! office network, owner 2026-12-11) each climbed into the room the other needed, the host's
//! upload queued, and both lost packets and resent hundreds every 10 s. When a remote stream
//! cuts for congestion while another remote stream's path is strained too, the total they were
//! sending becomes a shared ceiling (one viewer on a thin line of its own says nothing about the
//! upload, and held the others back): no stream climbs past it, and one above its fair share comes down to it so the
//! other gets room. The ceiling rises 5% a second (3.5% while one of them is quiet) while nobody queues, and goes once no stream
//! is held by it. Streams on the local network never share it.
//!
//! What a stream doesn't use is the others' to take: someone looking at a still screen needs a
//! tenth of what their stream may send. A quarter of their share stays free for them, and the
//! others give the rest back at their next report once it is used.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::bitrate::FLOOR_KBPS;

/// How fast an unchallenged ceiling opens up again, per second.
const OPEN_PER_SECOND: f64 = 1.05;
/// The same while a stream uses little of its share: the ceiling then has no unused bitrate in it,
/// and at the full speed the busy stream ran into the end of the link more often.
const OPEN_WHILE_QUIET: f64 = 1.035;
/// A stream that hasn't reported for this long has ended.
const GONE: Duration = Duration::from_secs(5);
/// A full upload link shows on every stream that leaves through it within this long.
const TOGETHER: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Uplink {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next: u64,
    streams: HashMap<u64, Entry>,
    /// Kbps for all remote streams together, and when it was last brought up to date.
    ceiling: Option<(f64, Instant)>,
}

struct Entry {
    kbps: u32,
    remote: bool,
    seen: Instant,
    /// The most it sent within a report's time, in this second and the one before. None: the client doesn't count.
    used: Option<[u32; 2]>,
    used_since: Instant,
    /// When its path last showed queueing or heavy loss.
    strained: Option<Instant>,
}

impl Entry {
    /// What it takes of the link, with a quarter of `share` kept free for it.
    fn takes(&self, share: f64) -> f64 {
        let kbps = self.kbps as f64;
        // A little more than it used: the next picture can be bigger.
        self.used.map_or(kbps, |[a, b]| (a.max(b) as f64 * 1.25).max(share / 4.0).min(kbps))
    }
}

impl Uplink {
    pub fn global() -> &'static Uplink {
        static U: std::sync::OnceLock<Uplink> = std::sync::OnceLock::new();
        U.get_or_init(Uplink::default)
    }

    pub fn join(&'static self) -> Share {
        let mut s = self.state.lock().unwrap();
        s.next += 1;
        Share { id: s.next, uplink: self }
    }

    /// One stream's report: its wanted kbps, whether it leaves the local network, and whether it
    /// just cut for congestion; `strained`: its path shows queueing or heavy loss; `used`: the kbps
    /// it sent since its last report. Returns the kbps it may send.
    #[allow(clippy::too_many_arguments)]
    fn report(&self, id: u64, kbps: u32, remote: bool, congested: bool, strained: bool, used: Option<u32>, now: Instant) -> u32 {
        let mut s = self.state.lock().unwrap();
        let was = s.streams.remove(&id);
        let strained = if strained { Some(now) } else { was.as_ref().and_then(|e| e.strained) };
        let (before, since) = was.map_or((None, now), |e| (e.used, e.used_since));
        let next = now.saturating_duration_since(since) >= Duration::from_secs(1);
        let used = used.map(|u| match before {
            Some([a, _]) if next => [u, a],
            Some([a, b]) => [a.max(u), b],
            // Nothing is known yet: not quiet.
            None => [u, u32::MAX],
        });
        s.streams.insert(id, Entry { kbps, remote, seen: now, used, used_since: if next { now } else { since }, strained });
        s.streams.retain(|_, e| now.saturating_duration_since(e.seen) < GONE);
        let remotes: Vec<(u64, u32)> = s.streams.iter().filter(|(_, e)| e.remote).map(|(&i, e)| (i, e.kbps)).collect();
        if !remote || remotes.len() < 2 {
            if remotes.len() < 2 {
                s.ceiling = None;
            }
            return kbps;
        }
        let total: f64 = remotes.iter().map(|&(_, k)| k as f64).sum();
        let others_too = s.streams.iter().any(|(&i, e)| i != id && e.remote && e.strained.is_some_and(|t| now.saturating_duration_since(t) < TOGETHER));
        if congested && others_too {
            // The total after this stream's cut is what the link carries for now.
            let total = kbps as f64 + s.streams.iter().filter(|(&i, e)| i != id && e.remote).map(|(_, e)| e.takes(e.kbps as f64)).sum::<f64>();
            let c = s.ceiling.map_or(total, |(c, _)| c.min(total));
            s.ceiling = Some((c, now));
        }
        let Some((c, at)) = s.ceiling else { return kbps };
        let half = c / 2.0;
        let quiet = s.streams.values().any(|e| e.remote && e.takes(half) < e.kbps as f64 * 0.7);
        let c = c * if quiet { OPEN_WHILE_QUIET } else { OPEN_PER_SECOND }.powf(now.saturating_duration_since(at).as_secs_f64());
        s.ceiling = Some((c, now));
        if total <= c {
            // Nobody is held: once there is clear room above everyone, the ceiling goes.
            if total * 1.5 < c {
                s.ceiling = None;
            }
            return kbps;
        }
        let fair = c / remotes.len() as f64;
        let others = s.streams.iter().filter(|(&i, e)| i != id && e.remote).map(|(_, e)| e.takes(fair)).sum::<f64>();
        let allowed = fair.max(c - others).max(FLOOR_KBPS as f64) as u32;
        let allowed = allowed.min(kbps);
        if let Some(e) = s.streams.get_mut(&id) {
            e.kbps = allowed;
        }
        allowed
    }

    fn leave(&self, id: u64) {
        let mut s = self.state.lock().unwrap();
        s.streams.remove(&id);
        if s.streams.values().filter(|e| e.remote).count() < 2 {
            s.ceiling = None;
        }
    }
}

/// One stream's place on the [`Uplink`]; leaves it when dropped.
pub struct Share {
    id: u64,
    uplink: &'static Uplink,
}

impl Share {
    pub fn report(&self, kbps: u32, remote: bool, congested: bool, strained: bool, used: Option<u32>) -> u32 {
        self.uplink.report(self.id, kbps, remote, congested, strained, used, Instant::now())
    }
    #[cfg(test)]
    fn report_at(&self, kbps: u32, remote: bool, congested: bool, now: Instant) -> u32 {
        self.uplink.report(self.id, kbps, remote, congested, congested, None, now)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.uplink.leave(self.id);
    }
}

pub use secpar_network::iface::is_local;

#[cfg(test)]
mod tests {
    use super::*;

    fn uplink() -> &'static Uplink {
        Box::leak(Box::new(Uplink::default()))
    }

    #[test]
    fn a_lone_stream_or_a_local_one_is_never_held() {
        let u = uplink();
        let (a, b) = (u.join(), u.join());
        let t = Instant::now();
        assert_eq!(a.report_at(20_000, true, true, t), 20_000);
        assert_eq!(b.report_at(20_000, false, true, t), 20_000);
        assert_eq!(a.report_at(25_000, true, false, t), 25_000);
    }

    #[test]
    fn congestion_shares_the_link_and_the_ceiling_opens_again() {
        let u = uplink();
        let (a, b) = (u.join(), u.join());
        let t = Instant::now();
        a.uplink.report(a.id, 14_000, true, false, true, None, t); // a's packets queue as well
        b.report_at(4_000, true, false, t);
        // b queues and cuts to 3000: 17 Mbps is what the link carries
        assert_eq!(b.report_at(3_000, true, true, t), 3_000);
        assert_eq!(a.report_at(14_000, true, false, t), 14_000, "the total still fits");
        // b is below its fair share (8.5 Mbps): it may climb, and a gives way to it
        assert_eq!(b.report_at(6_000, true, false, t), 6_000);
        assert_eq!(a.report_at(15_000, true, false, t), 11_000, "17 Mbps less b's 6");
        // after a few calm seconds the ceiling has opened up
        let later = t + Duration::from_secs(4);
        assert_eq!(b.report_at(5_000, true, false, later), 5_000);
        drop(a);
        assert_eq!(b.report_at(30_000, true, false, later), 30_000, "alone again: no ceiling");
    }

    #[test]
    fn a_greedy_stream_comes_down_to_its_share() {
        let u = uplink();
        let (a, b) = (u.join(), u.join());
        let t = Instant::now();
        a.uplink.report(a.id, 4_000, true, false, true, None, t);
        b.report_at(8_000, true, true, t); // ceiling 12 Mbps
        assert_eq!(a.report_at(10_000, true, false, t), 6_000, "fair share: half of 12");
    }

    #[test]
    fn what_a_quiet_viewer_leaves_goes_to_the_busy_one_and_comes_back_at_once() {
        let u = uplink();
        let (busy, quiet) = (u.join(), u.join());
        let mut now = Instant::now();
        let mut both = |kbps: (u32, u32), used: u32, cut: bool| {
            now += Duration::from_millis(100);
            let q = quiet.uplink.report(quiet.id, kbps.1, true, false, cut, Some(used), now);
            (busy.uplink.report(busy.id, kbps.0, true, cut, cut, Some(kbps.0), now), q)
        };
        for _ in 0..30 {
            both((20_000, 10_000), 400, false);
        }
        both((18_000, 10_000), 400, true); // 18 and the quarter kept for the other: 20.5 Mbps
        assert!(both((18_000, 10_000), 400, false).0 > 17_900, "it keeps what it had");
        let mut kept = 0;
        for _ in 0..20 {
            kept = both((18_000, 10_000), 400, false).0;
        }
        assert_eq!(kept, 18_000);
        // The quiet screen starts to move.
        assert!(both((18_000, 10_000), 9_000, false).0 < 13_000, "the next report gives it back");
    }

    #[test]
    fn a_viewer_on_a_thin_line_of_its_own_holds_nobody_back() {
        let u = uplink();
        let (good, thin) = (u.join(), u.join());
        let t = Instant::now();
        good.report_at(20_000, true, false, t);
        for i in 0..100u64 {
            let now = t + Duration::from_millis(i * 100);
            thin.report_at(4_000, true, i % 3 == 0, now);
            assert_eq!(good.report_at(20_000 + i as u32 * 100, true, false, now), 20_000 + i as u32 * 100);
        }
        // The good one's packets queue too: now it is the upload.
        let now = t + Duration::from_secs(10);
        good.uplink.report(good.id, 30_000, true, false, true, None, now);
        thin.report_at(4_000, true, true, now);
        assert_eq!(good.report_at(36_000, true, false, now), 30_000);
    }

    #[test]
    fn local_addresses() {
        assert!(is_local("192.168.1.4".parse().unwrap()));
        assert!(is_local("10.0.0.2".parse().unwrap()));
        assert!(!is_local("100.64.1.1".parse().unwrap()));
        assert!(!is_local("8.8.8.8".parse().unwrap()));
    }
}
