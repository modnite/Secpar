//! Waking your own computers from sleep: a host names its network cards each time this one connects,
//! and the last ones heard are kept by computer, so an offline one can be sent the magic packet.

use std::collections::HashMap;
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

type Known = HashMap<String, Vec<String>>;
/// How long "Waking…" shows before the computer counts as asleep still.
const PATIENCE: Duration = Duration::from_secs(90);

fn path() -> Option<std::path::PathBuf> { crate::client_settings::path().map(|p| p.with_file_name("wake.json")) }

fn known() -> MutexGuard<'static, Known> {
    static KNOWN: OnceLock<Mutex<Known>> = OnceLock::new();
    KNOWN.get_or_init(|| Mutex::new(path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()))
        .lock().unwrap_or_else(|e| e.into_inner())
}
fn save(known: &Known) {
    let Some(path) = path() else { return };
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    if let Ok(text) = serde_json::to_vec(known) { let _ = std::fs::write(path, text); }
}

/// Keeps the network cards computer `id` just named. Writes only when they changed.
pub fn learn(id: &str, macs: &[String]) {
    let macs: Vec<String> = macs.iter().filter(|m| packet(m).is_some()).cloned().collect();
    if macs.is_empty() { return }
    let mut known = known();
    if known.get(id) == Some(&macs) { return }
    known.insert(id.into(), macs);
    save(&known);
}
/// A computer taken off the account is not woken again.
pub fn forget(id: &str) {
    let mut known = known();
    if known.remove(id).is_some() { save(&known); }
}
pub fn can(id: &str) -> bool { known().contains_key(id) }

/// 6 bytes of 0xFF, then the card's address 16 times.
fn packet(mac: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = mac.split([':', '-']).map(|part| u8::from_str_radix(part, 16)).collect::<Result<_, _>>().ok()?;
    (bytes.len() == 6 && bytes.iter().any(|b| *b != 0)).then(|| [vec![0xFF; 6], bytes.repeat(16)].concat())
}

/// Sends the packet to every network this computer is on, a few times: one can get lost.
pub fn send(id: &str) {
    let packets: Vec<Vec<u8>> = known().get(id).into_iter().flatten().filter_map(|m| packet(m)).collect();
    if packets.is_empty() { return }
    let _ = std::thread::Builder::new().name("wake".into()).spawn(move || for round in 0..3 {
        if round > 0 { std::thread::sleep(Duration::from_millis(400)); }
        let mut ways = secpar_network::iface::broadcasts();
        ways.push((Ipv4Addr::UNSPECIFIED, Ipv4Addr::BROADCAST));
        for (from, to) in ways {
            let Ok(socket) = UdpSocket::bind((from, 0)) else { continue };
            if socket.set_broadcast(true).is_err() { continue }
            for packet in &packets { for port in [9, 7] { let _ = socket.send_to(packet, (to, port)); } }
        }
    });
}

/// The computers asked to wake a moment ago.
#[derive(Default)]
pub struct Waking(HashMap<String, Instant>);
impl Waking {
    pub fn start(&mut self, id: &str) { self.0.insert(id.into(), Instant::now()); }
    pub fn is(&self, id: &str) -> bool { self.0.get(id).is_some_and(|t| t.elapsed() < PATIENCE) }
    /// Time until the next one has had its chance, for the frame that takes "Waking…" away.
    pub fn next(&self) -> Option<Duration> { self.0.values().filter_map(|t| PATIENCE.checked_sub(t.elapsed())).filter(|d| !d.is_zero()).min() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_is_six_ff_then_the_address_sixteen_times() {
        let p = packet("AA:BB:CC:DD:EE:0f").unwrap();
        assert_eq!(p.len(), 102);
        assert_eq!(&p[..12], &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x0F]);
        assert_eq!(&p[96..], &[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0x0F]);
        assert_eq!(packet("aa-bb-cc-dd-ee-0f"), Some(p));
        for bad in ["", "AA:BB:CC:DD:EE", "AA:BB:CC:DD:EE:GG", "00:00:00:00:00:00", "AA:BB:CC:DD:EE:FF:00"] { assert!(packet(bad).is_none(), "{bad}"); }
    }

    #[test]
    fn waking_shows_until_it_had_its_chance() {
        let mut waking = Waking::default();
        assert!(!waking.is("a") && waking.next().is_none());
        waking.start("a");
        assert!(waking.is("a") && waking.next().is_some());
        waking.0.insert("a".into(), Instant::now() - PATIENCE);
        assert!(!waking.is("a") && waking.next().is_none());
    }
}
