//! "Relay for others": this computer lends spare upload to the community relay network.
//!
//! Off by default. When on, the computer runs a small TURN relay
//! ([`secpar_network::relay_server`]), opens its ports on the router (UPnP or NAT-PMP), registers
//! with its account server and checks in every minute. It takes no one new while this computer
//! is streaming, and never goes past the owner's upload and monthly limits. The relay only sees
//! encrypted packets, and it refuses to forward into private networks.

use crate::account::Account;
use reqwest::Method;
use secpar_network::relay_server::{Config, Relay};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::Ipv4Addr;
use std::path::PathBuf;

use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The port clients reach and the ports allocations use, one each.
pub const PORT: u16 = 3478;
pub const RELAY_PORTS: (u16, u16) = (3479, 3486);

/// What the owner set in Host settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub on: bool,
    pub upload_mbps: u32,
    pub monthly_gb: u32,
}

#[derive(Default, Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Usage {
    month: String,
    bytes: u64,
}

static STATUS: Mutex<Option<Value>> = Mutex::new(None);

/// For the Host settings screen: `{"state": "off"|"starting"|"on"|"paused"|"limit"|"unreachable",
/// "relaying": n, "month_bytes": n}`.
pub fn status() -> Value {
    STATUS.lock().unwrap().clone().unwrap_or_else(|| json!({"state": "off", "relaying": 0, "month_bytes": 0}))
}

fn set_status(state: &str, relaying: usize, month_bytes: u64) {
    *STATUS.lock().unwrap() = Some(json!({"state": state, "relaying": relaying, "month_bytes": month_bytes}));
}

/// "2026-12" for a time in Unix seconds (UTC).
fn month_of(unix: u64) -> String {
    // Civil-from-days (Howard Hinnant), enough for a month key.
    let z = (unix / 86400) as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}")
}

fn this_month() -> String {
    month_of(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

/// Bytes still allowed this month, or `u64::MAX` when the owner set no monthly limit.
fn budget(limits: &Limits, used: u64) -> u64 {
    if limits.monthly_gb == 0 {
        return u64::MAX;
    }
    (limits.monthly_gb as u64 * 1_000_000_000).saturating_sub(used)
}

/// Forwards the relay's ports on the router. True when this computer can be reached from the
/// internet on them: mapped, or on a public address of its own.
fn open_ports() -> bool {
    let ports: Vec<u16> = std::iter::once(PORT).chain(RELAY_PORTS.0..=RELAY_PORTS.1).collect();
    if let Ok(g) = secpar_network::upnp::Gateway::discover(Duration::from_secs(2)) {
        if let Some(ip) = g.local_ip() {
            if ports.iter().all(|p| g.map(secpar_network::upnp::Proto::Udp, *p, std::net::SocketAddrV4::new(ip, *p)).is_ok()) {
                return true;
            }
        }
    }
    if let Some(r) = secpar_network::natpmp::Router::discover() {
        // Two hours, renewed every check-in hour by calling this again.
        if ports.iter().all(|p| r.map(secpar_network::natpmp::Proto::Udp, *p, *p, 7200).ok() == Some(*p)) {
            return true;
        }
    }
    // A computer straight on the internet needs no forwarding.
    match secpar_network::iface::local_toward(std::net::IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))) {
        Some(std::net::IpAddr::V4(v4)) => secpar_network::turn::is_public(&std::net::SocketAddrV4::new(v4, PORT)),
        _ => false,
    }
}

struct Running {
    relay: Relay,
    ip: Ipv4Addr,
    reachable: bool,
    last_sent: u64,
}

/// Runs for the life of the host. `limits` is read every minute, `hosting` says whether this
/// computer is streaming, and usage is kept in `dir/relay-usage.json`.
pub async fn run(account: Arc<Account>, dir: PathBuf, limits: impl Fn() -> Limits + Send + 'static, hosting: impl Fn() -> bool + Send + 'static) {
    let usage_file = dir.join("relay-usage.json");
    let mut usage: Usage = std::fs::read(&usage_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut running: Option<Running> = None;
    let mut registered = false;
    let mut minutes = 0u32;
    let mut timer = tokio::time::interval(Duration::from_secs(60));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        minutes = minutes.wrapping_add(1);
        let l = limits();
        let month = this_month();
        if usage.month != month {
            usage = Usage { month, bytes: 0 };
        }
        let linked = account.computer().await.is_some();
        if !l.on || !linked {
            if running.take().is_some() || registered {
                let _ = account.relay_call(Method::DELETE, "/v1/host/relay", None).await;
                registered = false;
            }
            set_status("off", 0, usage.bytes);
            continue;
        }
        if running.is_none() {
            set_status("starting", 0, usage.bytes);
            match start(&account).await {
                Ok(r) => {
                    registered = true;
                    running = Some(r);
                }
                Err(e) => {
                    set_status("unreachable", 0, usage.bytes);
                    if let Some(v) = STATUS.lock().unwrap().as_mut() {
                        v["error"] = json!(e);
                    }
                    continue;
                }
            }
        }
        let Some(r) = running.as_mut() else { continue };
        // Count what went out since the last check.
        let sent = r.relay.bytes_sent();
        usage.bytes = usage.bytes.saturating_add(sent.saturating_sub(r.last_sent));
        r.last_sent = sent;
        let _ = std::fs::write(&usage_file, serde_json::to_vec(&usage).unwrap_or_default());
        let left = budget(&l, usage.bytes);
        r.relay.set_budget(left);
        r.relay.set_rate(l.upload_mbps as u64 * 125_000);
        let streaming = hosting();
        r.relay.set_paused(streaming || left == 0);
        // Ports on the router are renewed hourly.
        if minutes % 60 == 0 {
            r.reachable = tokio::task::spawn_blocking(open_ports).await.unwrap_or(false);
        }
        let active = r.reachable && !streaming && left > 0;
        match account.relay_call(Method::POST, "/v1/host/relay/beat", Some(json!({"active": active}))).await {
            // A new public address: start again on it.
            Ok(v) if v["ip"].as_str().and_then(|s| s.parse::<Ipv4Addr>().ok()).is_some_and(|ip| ip != r.ip) => {
                running = None;
                continue;
            }
            Ok(_) => {}
            Err((status, _)) if status == reqwest::StatusCode::NOT_FOUND => {
                running = None;
                continue;
            }
            Err(_) => {}
        }
        let state = if !r.reachable { "unreachable" } else if left == 0 { "limit" } else if streaming { "paused" } else { "on" };
        set_status(state, r.relay.allocations(), usage.bytes);
    }
}

async fn start(account: &Account) -> Result<Running, String> {
    let reachable = tokio::task::spawn_blocking(open_ports).await.unwrap_or(false);
    let answer = account.relay_call(Method::PUT, "/v1/host/relay", Some(json!({"port": PORT}))).await.map_err(|(s, e)| format!("{s} {e}"))?;
    let ip: Ipv4Addr = answer["ip"].as_str().and_then(|s| s.parse().ok()).ok_or("no address from the account server")?;
    let secret = answer["secret"].as_str().filter(|s| s.len() >= 32).ok_or("no relay secret from the account server")?;
    let mut cfg = Config::new(ip, secret.as_bytes().to_vec());
    cfg.ports = RELAY_PORTS;
    let relay = Relay::start(cfg).map_err(|e| format!("port {PORT}: {e}"))?;
    Ok(Running { relay, ip, reachable, last_sent: 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_are_utc_calendar_months() {
        assert_eq!(month_of(0), "1970-01");
        assert_eq!(month_of(1_767_225_599), "2025-12"); // 2025-12-31 23:59:59
        assert_eq!(month_of(1_767_225_600), "2026-01");
        assert_eq!(month_of(1_709_164_800), "2024-02"); // leap day
    }

    #[test]
    fn the_monthly_limit_leaves_what_is_left() {
        let l = Limits { on: true, upload_mbps: 10, monthly_gb: 100 };
        assert_eq!(budget(&l, 0), 100_000_000_000);
        assert_eq!(budget(&l, 99_000_000_000), 1_000_000_000);
        assert_eq!(budget(&l, 200_000_000_000), 0);
        assert_eq!(budget(&Limits { monthly_gb: 0, ..l }, 5), u64::MAX);
    }
}
