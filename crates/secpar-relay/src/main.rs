//! A standalone Secpar relay for a self-hosted server: the same small TURN relay the apps use for
//! "Relay for others", configured from the environment. It takes the shared-secret credentials
//! the server's relay service hands out (`TURN_SECRET`), and refuses private peers.
//!
//! SECPAR_RELAY_SECRET   the server's TURN_SECRET (required)
//! SECPAR_RELAY_IP       this machine's public IPv4 address (found with STUN when left out)
//! SECPAR_RELAY_PORT     where clients reach it, default 3478
//! SECPAR_RELAY_PORTS    ports for relayed addresses, default 49160-49260
//! SECPAR_RELAY_MBPS     upload limit in Mbps, default none
//! SECPAR_RELAY_MAX      most allocations at once, default 100

use secpar_network::relay_server::{Config, Relay};
use std::net::{Ipv4Addr, UdpSocket};
use std::time::Duration;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn fail(why: &str) -> ! {
    eprintln!("secpar-relay: {why}");
    std::process::exit(2)
}

fn public_ip() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    match secpar_network::stun::public_addr(&sock)?.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        _ => None,
    }
}

fn main() {
    let secret = var("SECPAR_RELAY_SECRET").unwrap_or_else(|| fail("set SECPAR_RELAY_SECRET to the server's TURN_SECRET"));
    if secret.len() < 16 {
        fail("SECPAR_RELAY_SECRET is too short; use a long random secret");
    }
    let ip = match var("SECPAR_RELAY_IP") {
        Some(ip) => ip.parse().unwrap_or_else(|_| fail("SECPAR_RELAY_IP is not an IPv4 address")),
        None => public_ip().unwrap_or_else(|| fail("could not find this machine's public address; set SECPAR_RELAY_IP")),
    };
    let port: u16 = var("SECPAR_RELAY_PORT").map_or(3478, |p| p.parse().unwrap_or_else(|_| fail("SECPAR_RELAY_PORT is not a port")));
    let ports = var("SECPAR_RELAY_PORTS")
        .map(|r| {
            let (a, b) = r.split_once('-').unwrap_or_else(|| fail("SECPAR_RELAY_PORTS is first-last, like 49160-49260"));
            match (a.trim().parse::<u16>(), b.trim().parse::<u16>()) {
                (Ok(a), Ok(b)) if a > 0 && a <= b => (a, b),
                _ => fail("SECPAR_RELAY_PORTS is first-last, like 49160-49260"),
            }
        })
        .unwrap_or((49160, 49260));
    let mut cfg = Config::new(ip, secret.into_bytes());
    cfg.listen = format!("0.0.0.0:{port}").parse().unwrap();
    cfg.ports = ports;
    cfg.max_allocations = var("SECPAR_RELAY_MAX").and_then(|v| v.parse().ok()).unwrap_or(100);
    cfg.rate = var("SECPAR_RELAY_MBPS").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) * 125_000;
    let relay = Relay::start(cfg).unwrap_or_else(|e| fail(&format!("port {port}: {e}")));
    println!("secpar-relay: {ip}:{port}, relayed ports {}-{}", ports.0, ports.1);
    let (mut last, mut last_dropped) = (0, 0);
    loop {
        std::thread::sleep(Duration::from_secs(300));
        let (sent, dropped) = (relay.bytes_sent(), relay.packets_dropped());
        println!("secpar-relay: {} relaying, {:.1} MB sent and {} packets over the upload limit in the last 5 minutes", relay.allocations(), (sent - last) as f64 / 1e6, dropped - last_dropped);
        (last, last_dropped) = (sent, dropped);
    }
}
