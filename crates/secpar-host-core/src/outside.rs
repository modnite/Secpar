//! Direct connections from outside this network (docs/remote-protocol.md, "Ways"): a listener of
//! their own, a port for it on the router, and what devices hear about how to get here.
use crate::agent::AgentHandle;
use secpar_network::{iface, natpmp, public::is_public, six, upnp};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

/// Apart from the port for this network, so a router that shows its own address for everyone can't
/// make an outsider look like a neighbour.
pub const PORT: u16 = 48997;
/// The router's promise is renewed well before it ends.
const LEASE_S: u32 = 7200;
const RENEW: Duration = Duration::from_secs(30 * 60);
/// Addresses change without notice: a new network, a new address from the provider.
const LOOK: Duration = Duration::from_secs(60);

/// The port asked for on the router, always the same for one computer. Two computers in one home
/// ask for different ones.
fn outer_port(pc: &str) -> u16 {
    let d = ring::digest::digest(&ring::digest::SHA256, format!("outside:{pc}").as_bytes());
    20_000 + u16::from_be_bytes([d.as_ref()[0], d.as_ref()[1]]) % 28_000
}

/// Opens `outer` on the router towards `inner` here. Returns what the internet sees.
fn open_on_router(outer: u16, inner: u16) -> Option<SocketAddr> {
    if let Ok(g) = upnp::Gateway::discover(Duration::from_secs(2)) {
        if let (Some(ip), Some(seen)) = (g.local_ip(), g.external_ip().filter(|ip| is_public(*ip))) {
            if g.map(upnp::Proto::Tcp, outer, SocketAddrV4::new(ip, inner)).is_ok() {
                return Some(SocketAddr::new(seen, outer));
            }
        }
    }
    let r = natpmp::Router::discover()?;
    let seen = r.external_ip().map(IpAddr::V4).filter(|ip| is_public(*ip))?;
    Some(SocketAddr::new(seen, r.map(natpmp::Proto::Tcp, inner, outer, LEASE_S).ok()?))
}

fn close_on_router(outer: u16, inner: u16) {
    if let Ok(g) = upnp::Gateway::discover(Duration::from_secs(2)) {
        let _ = g.unmap(upnp::Proto::Tcp, outer);
    }
    if let Some(r) = natpmp::Router::discover() {
        let _ = r.map(natpmp::Proto::Tcp, inner, 0, 0);
    }
}

/// This computer's own IPv4 addresses, the one it reaches the internet from first.
fn own4() -> Vec<Ipv4Addr> {
    let main = match iface::local_toward(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))) {
        Some(IpAddr::V4(v4)) => Some(v4),
        _ => None,
    };
    let rest = iface::broadcasts().into_iter().map(|(ip, _)| ip).filter(|ip| Some(*ip) != main && !ip.is_loopback() && !ip.is_link_local());
    main.into_iter().chain(rest).take(6).collect()
}

/// Every way here, best first. `home`: the port for this network.
fn ways(mapped: Option<SocketAddr>, own: &[Ipv4Addr], own6: Option<IpAddr>, home: u16, outside: Option<u16>) -> Vec<String> {
    let mut all: Vec<SocketAddr> = vec![];
    if let Some(port) = outside {
        all.extend(mapped);
        // Straight on the internet: no router in between.
        all.extend(own.iter().filter(|ip| is_public(IpAddr::V4(**ip))).map(|ip| SocketAddr::from((*ip, port))));
        all.extend(own6.filter(|ip| is_public(*ip)).map(|ip| SocketAddr::new(ip, port)));
    }
    all.extend(own.iter().filter(|ip| !is_public(IpAddr::V4(**ip))).map(|ip| SocketAddr::from((*ip, home))));
    all.dedup();
    all.iter().map(|a| a.to_string()).collect()
}

/// Runs for as long as the host does. `on`: the owner allows direct connections from outside.
pub async fn run(agent: AgentHandle, pc: String, on: impl Fn() -> bool + Send, log: impl Fn(&str) + Send) {
    let (home, outer) = (agent.addr.port(), outer_port(&pc));
    let mut listening: Option<crate::agent::Outside> = None;
    let mut mapped: Option<SocketAddr> = None;
    let mut asked: Option<(tokio::time::Instant, Vec<Ipv4Addr>)> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    let mut looked: Option<tokio::time::Instant> = None;
    let mut was_on = None;
    loop {
        tick.tick().await;
        let on = on();
        // The switch works within seconds; everything else once a minute.
        if was_on == Some(on) && looked.is_some_and(|t| t.elapsed() < LOOK) {
            continue;
        }
        looked = Some(tokio::time::Instant::now());
        was_on = Some(on);
        if on && listening.is_none() {
            // Both kinds of address on one socket where the system has IPv6.
            listening = match agent.listen_outside(SocketAddr::from(([0u16; 8], PORT))).await {
                Ok(l) => Some(l),
                Err(_) => agent.listen_outside(SocketAddr::from(([0, 0, 0, 0], PORT))).await.ok(),
            };
            if listening.is_none() {
                log("outside: the port is taken");
            }
        }
        let (own, own6) = tokio::task::spawn_blocking(|| (own4(), six::own_address().map(IpAddr::V6))).await.unwrap_or_default();
        if !on && (listening.take().is_some() || mapped.is_some()) {
            mapped = None;
            asked = None;
            let _ = tokio::task::spawn_blocking(move || close_on_router(outer, PORT)).await;
        }
        let port = listening.as_ref().map(|l| l.addr.port());
        // A computer with a public address of its own has no router to ask.
        let behind = own.first().is_some_and(|ip| !is_public(IpAddr::V4(*ip)));
        if let (Some(port), true) = (port, behind) {
            if asked.as_ref().is_none_or(|(at, from)| at.elapsed() > RENEW || *from != own) {
                let now = tokio::task::spawn_blocking(move || open_on_router(outer, port)).await.ok().flatten();
                if now != mapped || asked.is_none() {
                    log(if now.is_some() { "outside: the router lets devices in" } else { "outside: the router opens no port" });
                }
                mapped = now;
                asked = Some((tokio::time::Instant::now(), own.clone()));
            }
        } else {
            mapped = None;
        }
        agent.set_ways(ways(mapped, &own, own6, home, port));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_hear_the_routers_address_first_and_nothing_public_when_switched_off() {
        let own = ["192.168.1.20".parse().unwrap(), "10.0.0.2".parse().unwrap()];
        let six = Some("2a00:1450::5".parse().unwrap());
        let seen = Some("93.184.216.34:30000".parse().unwrap());
        assert_eq!(ways(seen, &own, six, 48999, Some(48997)), ["93.184.216.34:30000", "[2a00:1450::5]:48997", "192.168.1.20:48999", "10.0.0.2:48999"]);
        assert_eq!(ways(None, &own, six, 48999, None), ["192.168.1.20:48999", "10.0.0.2:48999"]);
        let straight = ["93.184.216.34".parse().unwrap()];
        assert_eq!(ways(None, &straight, None, 48999, Some(48997)), ["93.184.216.34:48997"]);
    }

    #[test]
    fn a_computer_keeps_its_port_on_the_router() {
        assert_eq!(outer_port("a"), outer_port("a"));
        assert_ne!(outer_port("a"), outer_port("b"));
        assert!((20_000..48_000).contains(&outer_port("a")));
    }
}
