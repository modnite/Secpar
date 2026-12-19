//! Hosts on the same network, over mDNS: `_pcremote._udp.local` (docs/protocol.md), with TXT
//! `id`, `v`, `name` and `fp` (the host certificate's SHA-256, so a device nearby can pin it).

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::time::{Duration, Instant};

pub const SERVICE: &str = "_pcremote._udp.local.";

/// A host seen on this network.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub hosts: Vec<String>,
    pub port: u16,
    /// Hex SHA-256 of the host certificate; older hosts don't say.
    pub fingerprint: Option<String>,
}

fn found(info: &mdns_sd::ResolvedService) -> Option<Found> {
    let id = info.get_property_val_str("id").filter(|s| !s.is_empty() && s.len() <= 64)?.to_string();
    let name = info.get_property_val_str("name").unwrap_or_default().chars().filter(|c| !c.is_control()).take(64).collect();
    let fingerprint = info.get_property_val_str("fp").filter(|f| f.len() == 64 && f.bytes().all(|b| b.is_ascii_hexdigit())).map(|f| f.to_ascii_lowercase());
    let mut hosts: Vec<String> = info.get_addresses().iter().map(|a| a.to_ip_addr()).filter(|a| a.is_ipv4()).map(|a| a.to_string()).collect();
    hosts.sort();
    hosts.dedup();
    // This computer's own loopback only matters when nothing else was given.
    if hosts.iter().any(|h| !h.starts_with("127.")) {
        hosts.retain(|h| !h.starts_with("127."));
    }
    (!hosts.is_empty()).then(|| Found { id, name, hosts, port: info.get_port(), fingerprint })
}

/// Looks for hosts for `wait`. Blocking.
pub fn browse(wait: Duration) -> Vec<Found> {
    let Ok(daemon) = ServiceDaemon::new() else { return vec![] };
    let Ok(rx) = daemon.browse(SERVICE) else { return vec![] };
    let mut out: Vec<Found> = Vec::new();
    let end = Instant::now() + wait;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                if let Some(f) = found(&info) {
                    match out.iter_mut().find(|o| o.id == f.id) {
                        Some(o) => *o = f,
                        None => out.push(f),
                    }
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = daemon.shutdown();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// This host, announced while the value lives.
pub struct Advert(ServiceDaemon);

impl Drop for Advert {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

/// The instance label can't hold dots and is at most 63 bytes.
fn label(name: &str) -> String {
    let mut label: String = name.chars().map(|c| if c == '.' { '-' } else { c }).collect();
    while label.len() > 63 {
        label.pop();
    }
    if label.is_empty() { "PC".into() } else { label }
}

pub fn advertise(id: &str, name: &str, fingerprint: &str, port: u16) -> Result<Advert, String> {
    let daemon = ServiceDaemon::new().map_err(|e| e.to_string())?;
    let host = format!("secpar-{}.local.", id.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect::<String>());
    let props = [("id", id), ("v", "2"), ("name", name), ("fp", fingerprint)];
    let info = ServiceInfo::new(SERVICE, &label(name), &host, "", port, &props[..]).map_err(|e| e.to_string())?.enable_addr_auto();
    daemon.register(info).map_err(|e| e.to_string())?;
    Ok(Advert(daemon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_have_no_dots_and_fit() {
        assert_eq!(label("my.pc"), "my-pc");
        assert_eq!(label(""), "PC");
        assert_eq!(label(&"x".repeat(80)).len(), 63);
    }
}
