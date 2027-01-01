//! What this device remembers about computers it has met, by certificate: whether they take
//! sealed connections, where they were last, and which others can introduce it to them
//! (docs/remote-protocol.md, "Introductions").
//! The app decides where it is kept ([`keep_in`]); without that it lasts until the app closes.
use secpar_network::public::is_public;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    sync::{Mutex, OnceLock},
};

pub type Fingerprint = [u8; 32];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Met {
    /// It takes sealed connections, and never gets an open one again. Some(false): it said no.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sealed: Option<bool>,
    /// The computer's id, and whether it is this person's own (not a friend's).
    pub pc: String,
    pub own: bool,
    /// It makes introductions and takes them.
    pub intro: bool,
    /// Where it said it can be reached, `ip:port`.
    pub at: Vec<String>,
    /// The rooms where it may be waiting, by the certificate of the computer that has the room.
    pub rooms: BTreeMap<String, Room>,
    /// When it was last connected to, in seconds.
    pub seen: u64,
}

/// A room at another computer: who this device is there, and the room's key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub dev: String,
    pub key: String,
}

/// A computer that can introduce this device, at one of its addresses.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Introducer {
    pub fingerprint: Fingerprint,
    pub at: SocketAddr,
    pub room: Room,
}

const MAX_ADDRESSES: usize = 12;
/// Introducers asked at once, and given to one computer.
const INTRODUCERS: usize = 3;

/// Where the app keeps what this module knows. The text holds secrets.
pub struct Keep {
    pub load: Box<dyn Fn() -> Option<String> + Send + Sync>,
    pub save: Box<dyn Fn(&str) + Send + Sync>,
}

static KEEP: OnceLock<Keep> = OnceLock::new();

fn all() -> &'static Mutex<BTreeMap<String, Met>> {
    static ALL: OnceLock<Mutex<BTreeMap<String, Met>>> = OnceLock::new();
    ALL.get_or_init(|| {
        let saved = KEEP.get().and_then(|k| (k.load)()).and_then(|t| serde_json::from_str(&t).ok());
        Mutex::new(saved.unwrap_or_default())
    })
}

/// Call once, before the first connection.
pub fn keep_in(keep: Keep) {
    let _ = KEEP.set(keep);
}

pub fn get(fp: &Fingerprint) -> Met {
    all().lock().unwrap().get(&crate::control::hex32(fp)).cloned().unwrap_or_default()
}

/// Changes what is known about one computer, and keeps it when that made a difference.
pub(crate) fn change(fp: &Fingerprint, f: impl FnOnce(&mut Met)) {
    let mut map = all().lock().unwrap();
    let key = crate::control::hex32(fp);
    let mut now = map.get(&key).cloned().unwrap_or_default();
    f(&mut now);
    if map.get(&key) == Some(&now) {
        return;
    }
    map.insert(key, now);
    if let (Some(keep), Ok(text)) = (KEEP.get(), serde_json::to_string(&*map)) {
        (keep.save)(&text);
    }
}

/// Reachable from anywhere, by its looks.
fn public(at: &str) -> bool {
    at.parse::<SocketAddr>().is_ok_and(|a| is_public(a.ip()))
}
fn known() -> BTreeMap<String, Met> {
    all().lock().unwrap().clone()
}

/// The computers that may introduce this device to `fp`, latest seen first.
pub(crate) fn introducers(fp: &Fingerprint) -> Vec<Introducer> {
    let map = known();
    let Some(met) = map.get(&crate::control::hex32(fp)) else { return vec![] };
    let mut with: Vec<(&Room, &Met, Fingerprint)> = met.rooms.iter()
        .filter_map(|(k, room)| Some((room, map.get(k)?, crate::control::unhex32(k)?)))
        .collect();
    with.sort_by_key(|(_, k, _)| std::cmp::Reverse(k.seen));
    with.into_iter()
        .filter_map(|(room, k, fingerprint)| {
            let at = k.at.iter().find(|a| public(a))?.parse().ok()?;
            Some(Introducer { fingerprint, at, room: room.clone() })
        })
        .take(INTRODUCERS)
        .collect()
}

/// What to say to a computer right after connecting, so it can be found without the meeting point
/// next time: asks for its addresses and for rooms where it introduces this device to others, and
/// tells it where to wait. Two friends' computers never hear of each other.
pub(crate) fn greet(fp: &Fingerprint, pc: &str, own: bool, caps: &[String], now: u64) -> Vec<Value> {
    let intro = caps.iter().any(|c| c == "intro");
    if !intro {
        // A friend's preview lists less than the computer can do, so only the owner's word counts.
        if own {
            change(fp, |m| m.intro = false);
        }
        return vec![];
    }
    change(fp, |m| {
        m.pc = pc.into();
        m.own = own;
        m.intro = true;
        // Once a minute is enough: every change is written to disk.
        if m.seen + 60 < now { m.seen = now; }
    });
    let map = known();
    let me = crate::control::hex32(fp);
    let met = &map[&me];
    let mut others: Vec<(&String, &Met)> = map.iter().filter(|(k, m)| **k != me && m.intro && !m.pc.is_empty() && (m.own || own)).collect();
    others.sort_by_key(|(_, m)| std::cmp::Reverse(m.seen));
    let mut say = vec![json!({"t": "ways.sub"})];
    for (_, other) in &others {
        if !other.rooms.contains_key(&me) && say.len() <= 8 {
            say.push(json!({"t": "intro.room", "pc": other.pc}));
        }
    }
    for (k, other, room) in others.iter()
        .filter_map(|(k, other)| Some((k, other, met.rooms.get(*k)?)))
        .filter(|(_, other, _)| other.at.iter().any(|a| public(a)))
        .take(INTRODUCERS)
    {
        say.push(json!({"t": "intro.wait", "pc": other.pc, "at": other.at, "fp": k, "dev": room.dev, "key": room.key}));
    }
    say
}

/// Takes what a computer said about introductions. False: it is about something else.
pub(crate) fn heard(fp: &Fingerprint, v: &Value) -> bool {
    match v["t"].as_str() {
        Some("ways") => {
            let at: Vec<String> = v["at"].as_array().into_iter().flatten().filter_map(Value::as_str)
                .filter(|a| a.parse::<SocketAddr>().is_ok_and(|a| a.port() >= 1024 && !a.ip().is_unspecified() && (!a.ip().is_loopback() || is_public(a.ip()))))
                .take(MAX_ADDRESSES).map(String::from).collect();
            let mut new = false;
            // An empty list only means it can't tell right now. The old one may still be right.
            if !at.is_empty() {
                change(fp, |m| {
                    new = m.at != at;
                    m.at = at;
                });
            }
            if new {
                crate::control::ways_changed(fp);
            }
            true
        }
        Some("intro.room") => {
            let (Some(pc), Some(dev), Some(key)) = (v["pc"].as_str(), v["dev"].as_str(), v["key"].as_str()) else { return true };
            let to: Vec<Fingerprint> = known().iter().filter(|(_, m)| m.pc == pc).filter_map(|(k, _)| crate::control::unhex32(k)).collect();
            for other in to {
                change(&other, |m| {
                    m.rooms.insert(crate::control::hex32(fp), Room { dev: dev.into(), key: key.into() });
                });
            }
            true
        }
        _ => false,
    }
}

/// The host listed its capabilities.
pub(crate) fn welcomed(fp: &Fingerprint, caps: &[String]) {
    let seals = caps.iter().any(|c| c == secpar_network::seal::CAP);
    change(fp, |m| {
        if seals || m.sealed != Some(true) {
            m.sealed = Some(seals);
        }
    });
}
