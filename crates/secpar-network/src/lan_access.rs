//! macOS 15 asks before an app may reach the local network. Refused, every send to it fails at
//! once with "No route to host", and nothing else says why. This notices the pattern.
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// EHOSTUNREACH on macOS. A computer that is only off gives EHOSTDOWN (64) or a timeout.
const NO_ROUTE: i32 = 65;
/// The first sends fail too while macOS still shows its question.
const STILL_ASKING: Duration = Duration::from_secs(10);

/// What the local network answered so far.
#[derive(Default)]
struct Seen {
    refused: Option<Instant>,
    /// Looked at last, and not on a network of this computer.
    elsewhere: Option<IpAddr>,
}
impl Seen {
    /// A send to the local network was refused. True when that has gone on long enough.
    fn refuse(&mut self, now: Instant) -> bool {
        now.saturating_duration_since(*self.refused.get_or_insert(now)) >= STILL_ASKING
    }
}
static SEEN: Mutex<Seen> = Mutex::new(Seen { refused: None, elsewhere: None });
/// Decided: the local network works, or its refusal was found.
static DONE: AtomicBool = AtomicBool::new(false);
static REFUSED: AtomicBool = AtomicBool::new(false);

fn on_link(ip: Ipv4Addr, nets: &[(Ipv4Addr, Ipv4Addr)]) -> bool {
    nets.iter().any(|(own, mask)| {
        let mask = u32::from(*mask);
        mask != 0 && mask != u32::MAX && *own != ip && u32::from(*own) & mask == u32::from(ip) & mask
    })
}

/// A VPN isn't the local network, and macOS doesn't ask for it.
#[cfg(any(target_os = "macos", test))]
fn is_lan_interface(name: &str) -> bool {
    !["lo", "utun", "ppp", "ipsec", "tun", "tap"].iter().any(|p| name.starts_with(p))
}

#[cfg(target_os = "macos")]
fn networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    get_if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter(|i| is_lan_interface(&i.name))
        .filter_map(|i| match i.addr { get_if_addrs::IfAddr::V4(a) => Some((a.ip, a.netmask)), _ => None }).collect()
}
#[cfg(not(target_os = "macos"))]
fn networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    vec![]
}

/// Whether `to` is on a network this computer is part of.
fn is_near(seen: &mut Seen, to: SocketAddr) -> bool {
    let IpAddr::V4(ip) = to.ip() else { return false };
    if seen.elsewhere == Some(to.ip()) {
        return false;
    }
    let near = on_link(ip, &networks());
    if !near {
        seen.elsewhere = Some(to.ip());
    }
    near
}

/// Hears how a send or a connection to `to` went.
pub fn sent<T>(to: SocketAddr, result: io::Result<T>) {
    let Err(e) = result else { return };
    if !cfg!(target_os = "macos") || e.raw_os_error() != Some(NO_ROUTE) || DONE.load(Ordering::Relaxed) {
        return;
    }
    let mut seen = SEEN.lock().unwrap();
    if is_near(&mut seen, to) && seen.refuse(Instant::now()) {
        DONE.store(true, Ordering::Relaxed);
        REFUSED.store(true, Ordering::Relaxed);
    }
}

/// `from` answered: the local network is open to this app. Cheap enough for every packet.
pub fn worked(from: SocketAddr) {
    if !cfg!(target_os = "macos") || DONE.load(Ordering::Relaxed) || !crate::iface::is_local(from.ip()) {
        return;
    }
    if is_near(&mut SEEN.lock().unwrap(), from) {
        DONE.store(true, Ordering::Relaxed);
    }
}

/// True once, when macOS keeps this app off the local network.
pub fn take_refused() -> bool {
    REFUSED.load(Ordering::Relaxed) && REFUSED.swap(false, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_neighbours_are_on_the_link() {
        let nets = [("192.168.1.20".parse().unwrap(), "255.255.255.0".parse().unwrap()), ("10.8.0.2".parse().unwrap(), "255.255.255.255".parse().unwrap())];
        let near = |ip: &str| on_link(ip.parse().unwrap(), &nets);
        assert!(near("192.168.1.7"));
        assert!(!near("192.168.1.20"), "this computer");
        assert!(!near("192.168.2.7") && !near("172.17.0.1") && !near("10.8.0.2") && !near("203.0.113.9"));
        assert!(!on_link("192.168.1.7".parse().unwrap(), &[]), "offline");
    }

    #[test]
    fn a_vpn_is_not_the_local_network() {
        assert!(is_lan_interface("en0") && is_lan_interface("bridge100"));
        assert!(!is_lan_interface("utun3") && !is_lan_interface("lo0") && !is_lan_interface("ppp0"));
    }

    #[test]
    fn the_question_on_screen_gets_time() {
        let start = Instant::now();
        let mut seen = Seen::default();
        assert!(!seen.refuse(start));
        assert!(!seen.refuse(start + Duration::from_secs(9)));
        assert!(seen.refuse(start + Duration::from_secs(10)));
    }
}
