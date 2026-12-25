//! One upload link for every stream that leaves the local network. Each stream's bitrate
//! controller only sees its own path, so two remote viewers (a phone and a laptop on the same
//! office network, owner 2026-12-11) each climbed into the room the other needed, the host's
//! upload queued, and both lost packets and resent hundreds every 10 s. When a remote stream
//! cuts for congestion while another remote stream's path is strained too, the total they were
//! sending becomes a shared ceiling (one viewer on a thin line of its own says nothing about the
//! upload, and held the others back): no stream climbs past it, and one above its fair share comes down to it so the
//! other gets room. The ceiling rises 5% a second while nobody queues, and goes once no stream
//! is held by it. Streams on the local network never share it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::bitrate::FLOOR_KBPS;

/// How fast an unchallenged ceiling opens up again, per second.
const OPEN_PER_SECOND: f64 = 1.05;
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
    /// When its path last showed queueing or heavy loss.
    strained: Option<Instant>,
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
    /// just cut for congestion; `strained`: its path shows queueing or heavy loss. Returns the kbps
    /// it may send.
    fn report(&self, id: u64, kbps: u32, remote: bool, congested: bool, strained: bool, now: Instant) -> u32 {
        let mut s = self.state.lock().unwrap();
        let strained = if strained { Some(now) } else { s.streams.get(&id).and_then(|e| e.strained) };
        s.streams.insert(id, Entry { kbps, remote, seen: now, strained });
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
            let c = s.ceiling.map_or(total, |(c, _)| c.min(total));
            s.ceiling = Some((c, now));
        }
        let Some((c, at)) = s.ceiling else { return kbps };
        let c = c * OPEN_PER_SECOND.powf(now.saturating_duration_since(at).as_secs_f64());
        s.ceiling = Some((c, now));
        if total <= c {
            // Nobody is held: once there is clear room above everyone, the ceiling goes.
            if total * 1.5 < c {
                s.ceiling = None;
            }
            return kbps;
        }
        let others = total - kbps as f64;
        let fair = c / remotes.len() as f64;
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
    pub fn report(&self, kbps: u32, remote: bool, congested: bool, strained: bool) -> u32 {
        self.uplink.report(self.id, kbps, remote, congested, strained, Instant::now())
    }
    #[cfg(test)]
    fn report_at(&self, kbps: u32, remote: bool, congested: bool, now: Instant) -> u32 {
        self.uplink.report(self.id, kbps, remote, congested, congested, now)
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
        a.uplink.report(a.id, 14_000, true, false, true, t); // a's packets queue as well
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
        a.uplink.report(a.id, 4_000, true, false, true, t);
        b.report_at(8_000, true, true, t); // ceiling 12 Mbps
        assert_eq!(a.report_at(10_000, true, false, t), 6_000, "fair share: half of 12");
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
        good.uplink.report(good.id, 30_000, true, false, true, now);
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
