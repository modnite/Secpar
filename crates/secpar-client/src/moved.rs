//! Notices that this computer went to another network: a laptop that leaves Wi-Fi for a cable or a
//! phone's hotspot. Hosts that list `roam` keep the stream for a silent device for 12 s, so it can go
//! on over the new network instead of starting again.
use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

/// How often the address is looked up. It asks the system's routes and sends nothing.
const EVERY: Duration = Duration::from_millis(500);
/// A change matters for this long.
const FRESH: Duration = Duration::from_secs(12);
/// Silence after which the path counts as lost, before and after a change.
const LOST: Duration = Duration::from_secs(2);
const LOST_AFTER_MOVE: Duration = Duration::from_millis(700);
/// The control connection gets this long to answer on the new network. The old one hardly ever does,
/// and without a word from the system it would stay open for minutes.
const CONTROL: Duration = Duration::from_secs(3);

pub struct Moved {
    looked: Option<Instant>,
    address: Option<IpAddr>,
    at: Option<Instant>,
}

impl Moved {
    pub fn new() -> Moved {
        Moved { looked: None, address: None, at: None }
    }

    /// Whether the network changed since the last call.
    pub fn check(&mut self, now: Instant) -> bool {
        if self.looked.is_some_and(|t| now.saturating_duration_since(t) < EVERY) {
            return false;
        }
        self.looked = Some(now);
        self.seen(now, own_address())
    }

    fn seen(&mut self, now: Instant, address: Option<IpAddr>) -> bool {
        // Between two networks there is no address; the same one again is no change.
        let Some(address) = address else { return false };
        let moved = self.address.replace(address).is_some_and(|before| before != address);
        if moved {
            self.at = Some(now);
        }
        moved
    }

    /// It changed not long ago.
    pub fn fresh(&self, now: Instant) -> bool {
        self.at.is_some_and(|t| now.saturating_duration_since(t) < FRESH)
    }

    /// Without a packet for this long, every way to the host is tried.
    pub fn path_lost_after(&self, now: Instant) -> Duration {
        if self.fresh(now) { LOST_AFTER_MOVE } else { LOST }
    }

    /// The control connection was last heard at `heard`, before the change, and had its chance since.
    pub fn control_gone(&self, now: Instant, heard: Instant) -> bool {
        self.at.is_some_and(|t| heard < t && now.saturating_duration_since(t) > CONTROL)
    }
}

/// The address packets to the internet leave from.
fn own_address() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect(SocketAddr::from(([1, 1, 1, 1], 53))).ok()?;
    s.local_addr().ok().map(|a| a.ip()).filter(|a| !a.is_unspecified())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_address_is_a_move_and_a_gap_is_not() {
        let (mut m, t) = (Moved::new(), Instant::now());
        let ip = |s: &str| Some(s.parse().unwrap());
        assert!(!m.seen(t, ip("192.168.1.5")), "the first is where it started");
        assert!(!m.seen(t, None) && !m.seen(t, ip("192.168.1.5")), "back on the same network");
        assert!(!m.fresh(t));
        assert_eq!(m.path_lost_after(t), LOST);
        assert!(!m.seen(t, None) && m.seen(t, ip("10.0.0.7")));
        assert!(m.fresh(t) && !m.seen(t, ip("10.0.0.7")));
        assert_eq!(m.path_lost_after(t), LOST_AFTER_MOVE);
        assert_eq!(m.path_lost_after(t + FRESH), LOST);
    }

    #[test]
    fn a_control_connection_gets_three_seconds_on_the_new_network() {
        let (mut m, t) = (Moved::new(), Instant::now());
        let s = Duration::from_secs;
        assert!(!m.control_gone(t + s(20), t));
        m.seen(t, "192.168.1.5".parse().ok());
        m.seen(t + s(1), "10.0.0.7".parse().ok());
        assert!(!m.control_gone(t + s(3), t));
        assert!(m.control_gone(t + s(5), t));
        assert!(!m.control_gone(t + s(5), t + s(2)), "it answered");
    }
}
