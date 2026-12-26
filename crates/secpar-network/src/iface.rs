//! One line about the network link a stream uses, for the logs: which kind of link (Wi-Fi,
//! Ethernet, other), its speed and, on Wi-Fi, signal, rates and band. Logged when a stream
//! starts and every 30 s, by clients and hosts, so a stutter in a log can be matched with a
//! weak signal, a slow rate or a 100 Mbps cable. Best effort, no crates: it asks the system's
//! own tools (Linux sysfs and `iw`, macOS `ifconfig`, CoreWLAN and `airport`, Windows PowerShell) and
//! says less when they are missing. Call it off the stream's own threads: a tool can take a
//! second to answer.
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// This computer's address on the route to `peer` (no packet is sent).
pub fn local_toward(peer: IpAddr) -> Option<IpAddr> {
    let socket = UdpSocket::bind(if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    socket.connect(SocketAddr::new(peer, 53)).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

/// Each network this computer is on: its own address there and the one that reaches everyone.
pub fn broadcasts() -> Vec<(std::net::Ipv4Addr, std::net::Ipv4Addr)> {
    get_if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter_map(|i| match i.addr {
        get_if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() => Some((a.ip, a.broadcast.unwrap_or_else(|| (u32::from(a.ip) | !u32::from(a.netmask)).into()))),
        _ => None,
    }).collect()
}

/// The link toward `peer`, as one line: "link: Wi-Fi wlan0, signal -58 dBm, rx 866 Mbps tx 650
/// Mbps, 5 GHz" or "link: Ethernet eth0, 1000 Mbps". None when nothing could be found.
pub fn describe_toward(peer: IpAddr) -> Option<String> {
    let local = local_toward(peer)?;
    describe(local).map(|d| format!("link: {d}"))
}

/// Whether a [`describe_toward`] line names a cable. A VPN, a virtual switch or anything unknown isn't.
fn is_cable(line: &str) -> bool {
    line.starts_with("link: Ethernet ")
}

/// Whether this computer is on a cable, kept up to date without holding up the caller.
#[derive(Default)]
pub struct Wired {
    looked: Option<Instant>,
    local: Option<IpAddr>,
    cable: Arc<AtomicBool>,
}

impl Wired {
    const EVERY: Duration = Duration::from_secs(5);

    /// Whether the link toward `peer` is a cable; false until known. Cheap enough for every
    /// report: the address in use is looked up every 5 s, and the system's tools are asked again
    /// (on a thread of their own) only when it changed.
    pub fn toward(&mut self, peer: IpAddr) -> bool {
        if self.looked.is_none_or(|at| at.elapsed() >= Self::EVERY) {
            self.looked = Some(Instant::now());
            let local = local_toward(peer);
            if local != self.local {
                self.local = local;
                self.cable = Arc::default();
                let cable = self.cable.clone();
                let _ = std::thread::Builder::new().name("link-kind".into()).spawn(move || {
                    cable.store(describe_toward(peer).is_some_and(|l| is_cable(&l)), Ordering::Relaxed);
                });
            }
        }
        self.cable.load(Ordering::Relaxed)
    }
}

/// Keeps a line to what the logs take: plain words and numbers.
fn clean(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_alphanumeric() || " .,-/:()".contains(*c)).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(target_os = "linux")]
fn describe(local: IpAddr) -> Option<String> {
    let name = name_of(local)?;
    let sys = std::path::Path::new("/sys/class/net").join(&name);
    if sys.join("wireless").exists() || sys.join("phy80211").exists() {
        let mut parts = vec![format!("Wi-Fi {name}")];
        // `iw` has signal, both rates and the frequency; /proc/net/wireless has the signal only.
        if let Ok(out) = std::process::Command::new("iw").args(["dev", &name, "link"]).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let field = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key).map(|v| v.trim().to_string()));
            if let Some(s) = field("signal:") { parts.push(format!("signal {s}")); }
            let rate = |v: Option<String>| v.and_then(|v| v.split_whitespace().next().map(str::to_string));
            if let Some(r) = rate(field("rx bitrate:")) { parts.push(format!("rx {r} Mbps")); }
            if let Some(t) = rate(field("tx bitrate:")) { parts.push(format!("tx {t} Mbps")); }
            if let Some(f) = field("freq:") { parts.push(format!("{} MHz", f.split('.').next().unwrap_or(&f))); }
        }
        if parts.len() == 1 {
            if let Ok(text) = std::fs::read_to_string("/proc/net/wireless") {
                if let Some(line) = text.lines().find(|l| l.trim_start().starts_with(&format!("{name}:"))) {
                    let cols: Vec<&str> = line.split_whitespace().collect();
                    if let Some(level) = cols.get(3) { parts.push(format!("signal {} dBm", level.trim_end_matches('.'))); }
                }
            }
        }
        return Some(clean(&parts.join(", ")));
    }
    let speed = std::fs::read_to_string(sys.join("speed")).ok().and_then(|s| s.trim().parse::<i64>().ok()).filter(|s| *s > 0);
    let kind = if sys.join("device").exists() { "Ethernet" } else { "virtual or other" };
    Some(clean(&match speed { Some(s) => format!("{kind} {name}, {s} Mbps"), None => format!("{kind} {name}") }))
}

#[cfg(target_os = "macos")]
fn describe(local: IpAddr) -> Option<String> {
    let name = name_of(local)?;
    let out = std::process::Command::new("ifconfig").arg(&name).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let media = text.lines().find_map(|l| l.trim().strip_prefix("media:").map(|v| v.trim().to_string())).unwrap_or_default();
    // Every cable's media has "base" in it (1000baseT, 10Gbase-T); Wi-Fi's never does.
    let cable = media.to_ascii_lowercase().contains("base");
    if let Some(line) = (!cable).then(|| crate::mac_wifi::read(&name)).flatten().and_then(|r| r.line(&name)) {
        return Some(clean(&line));
    }
    // Older Macs: `airport -I` (gone in macOS 14.4) has signal, noise, rate and channel.
    const AIRPORT: &str = "/System/Library/PrivateFrameworks/Apple80211.framework/Versions/Current/Resources/airport";
    if let Some(out) = (!cable).then(|| std::process::Command::new(AIRPORT).arg("-I").output().ok()).flatten() {
        let text = String::from_utf8_lossy(&out.stdout);
        let field = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key).map(|v| v.trim().to_string()));
        if let Some(rssi) = field("agrCtlRSSI:") {
            let mut parts = vec![format!("Wi-Fi {name}, signal {rssi} dBm")];
            if let Some(n) = field("agrCtlNoise:") { parts.push(format!("noise {n} dBm")); }
            if let Some(r) = field("lastTxRate:") { parts.push(format!("tx {r} Mbps")); }
            if let Some(c) = field("channel:") { parts.push(format!("channel {c}")); }
            return Some(clean(&parts.join(", ")));
        }
    }
    let kind = if cable || media.contains("Ethernet") { "Ethernet" } else if media.is_empty() { "link" } else { "Wi-Fi or other" };
    Some(clean(&if media.is_empty() { format!("{kind} {name}") } else { format!("{kind} {name}, {media}") }))
}

#[cfg(windows)]
fn describe(local: IpAddr) -> Option<String> {
    use std::os::windows::process::CommandExt;
    // One PowerShell call: the adapter that holds this address, its kind and link speed. Wi-Fi
    // signal and rates come from the wlan lines beside this one.
    let script = format!(
        "$a=(Get-NetIPAddress -IPAddress '{local}' -ErrorAction SilentlyContinue).InterfaceAlias; if($a){{$n=Get-NetAdapter -Name $a; \"$($n.PhysicalMediaType)|$($n.Name)|$($n.LinkSpeed)|$($n.InterfaceDescription)\"}}"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut cols = text.trim().splitn(4, '|');
    let (media, name, speed, desc) = (cols.next()?, cols.next()?, cols.next()?, cols.next().unwrap_or(""));
    let kind = if media.contains("802.11") || media.contains("Wireless") { "Wi-Fi" } else if media.contains("802.3") { "Ethernet" } else { "other" };
    Some(clean(&format!("{kind} {name}, {speed}, {desc}")))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn describe(_: IpAddr) -> Option<String> {
    None
}

/// The interface's name for one of its addresses.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn name_of(local: IpAddr) -> Option<String> {
    get_if_addrs::get_if_addrs().ok()?.into_iter().find(|i| i.ip() == local).map(|i| i.name)
}

/// Addresses that stay on the local network (private, link-local, loopback, CGNAT excluded).
pub fn is_local(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local(),
        std::net::IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lines_keep_plain_words_and_numbers() {
        assert_eq!(super::clean("Wi-Fi  wlan0, signal -58 dBm\n"), "Wi-Fi wlan0, signal -58 dBm");
        assert_eq!(super::clean("Ethernet \"eth0\", 1 Gbps"), "Ethernet eth0, 1 Gbps");
    }
    #[test]
    fn only_a_cable_counts_as_wired() {
        assert!(super::is_cable("link: Ethernet eth0, 1000 Mbps"));
        for other in ["link: Wi-Fi wlan0, signal -58 dBm", "link: virtual or other tun0", "link: other vEthernet, 10 Gbps", "link: Wi-Fi or other en1"] {
            assert!(!super::is_cable(other), "{other}");
        }
    }
    #[test]
    fn a_loopback_link_is_not_a_cable() {
        let mut wired = super::Wired::default();
        for _ in 0..20 {
            assert!(!wired.toward("127.0.0.1".parse().unwrap()));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    #[test]
    fn loopback_has_a_local_address() {
        assert_eq!(super::local_toward("127.0.0.1".parse().unwrap()), Some("127.0.0.1".parse().unwrap()));
    }
}
