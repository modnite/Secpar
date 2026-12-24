//! The bitrate each device settled at, so its next stream on the same network starts near it
//! instead of climbing from 12 Mbps for ten seconds or more.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Networks change: an entry this old is forgotten (seconds).
const KEEP: u64 = 7 * 24 * 3600;
const MOST: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// The rate the stream held without a cut, kbps.
    pub kbps: u32,
    /// The network held it there (it cut for congestion), so a new stream shouldn't start above it.
    pub limited: bool,
    /// Seconds since 1970.
    at: u64,
}

#[derive(Default)]
struct Known {
    file: Option<PathBuf>,
    entries: HashMap<String, Entry>,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl Known {
    fn tidy(&mut self, now: u64) {
        self.entries.retain(|_, e| now.saturating_sub(e.at) < KEEP);
        while self.entries.len() > MOST {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) else { return };
            self.entries.remove(&oldest);
        }
    }
}

/// Reads what earlier runs of this host learned and keeps it in `file` from now on.
pub fn load(file: PathBuf) {
    let entries = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut known = Known { file: Some(file), entries };
    known.tidy(now());
    *KNOWN.lock().unwrap() = Some(known);
}

/// One device on one network: a home and an office connection, or a direct and a relayed one,
/// carry very different rates.
pub fn key(device: &str, peer: IpAddr, relayed: bool) -> String {
    let network = match peer {
        _ if relayed => "relay".to_string(),
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            format!("{a}.{b}.{c}")
        }
        IpAddr::V6(v) => v.segments()[..4].iter().map(|s| format!("{s:x}")).collect::<Vec<_>>().join(":"),
    };
    format!("{device} {network}")
}

pub fn get(key: &str) -> Option<Entry> {
    let known = KNOWN.lock().unwrap();
    known.as_ref()?.entries.get(key).copied().filter(|e| now().saturating_sub(e.at) < KEEP)
}

pub fn put(key: &str, kbps: u32, limited: bool) {
    let mut known = KNOWN.lock().unwrap();
    let known = known.get_or_insert_default();
    known.entries.insert(key.to_string(), Entry { kbps, limited, at: now() });
    known.tidy(now());
}

pub fn forget(key: &str) {
    if let Some(known) = KNOWN.lock().unwrap().as_mut() {
        known.entries.remove(key);
    }
}

/// Writes the file, when there is one: at the end of a stream.
pub fn save() {
    let known = KNOWN.lock().unwrap();
    let Some(Known { file: Some(file), entries }) = known.as_ref() else { return };
    if let Ok(b) = serde_json::to_vec(entries) {
        let part = file.with_extension("part");
        if std::fs::write(&part, b).is_ok() {
            let _ = std::fs::rename(&part, file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_and_paths_are_apart() {
        let ip = |s: &str| s.parse().unwrap();
        assert_eq!(key("a", ip("192.0.2.4"), false), key("a", ip("192.0.2.9"), false), "a new lease on the same network");
        assert_ne!(key("a", ip("192.0.2.4"), false), key("a", ip("192.0.3.4"), false));
        assert_ne!(key("a", ip("192.0.2.4"), false), key("b", ip("192.0.2.4"), false));
        assert_eq!(key("a", ip("192.0.2.4"), true), key("a", ip("198.51.100.4"), true), "relays differ from day to day");
    }

    #[test]
    fn old_and_surplus_entries_go() {
        let mut k = Known::default();
        for i in 0..70u64 {
            k.entries.insert(i.to_string(), Entry { kbps: 1, limited: false, at: KEEP + i });
        }
        k.tidy(KEEP + 70);
        assert_eq!(k.entries.len(), MOST);
        assert!(!k.entries.contains_key("0") && k.entries.contains_key("69"));
        k.tidy(2 * KEEP + 68);
        assert_eq!(k.entries.len(), 1);
    }
}
