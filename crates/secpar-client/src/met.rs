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
    /// A friend's computer: the account's id for it, its relay and what the owner allowed, and what
    /// lets this device back in while the account service is down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub friend: Option<Friend>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pass: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Friend {
    pub computer: String,
    pub relay: String,
    pub permissions: Vec<String>,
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

/// Notes how the account service led to a friend's computer, for when it is down.
pub fn led_to(fp: &Fingerprint, pc: &str, friend: Friend) {
    change(fp, |m| {
        m.pc = pc.into();
        m.friend = Some(friend);
    });
}
/// The friend's computer with this id at the account service, if it can be joined without it.
pub fn without_accounts(computer: &str) -> Option<(Fingerprint, Met)> {
    known().into_iter()
        .find(|(_, m)| !m.pass.is_empty() && m.friend.as_ref().is_some_and(|f| f.computer == computer))
        .and_then(|(k, m)| Some((crate::control::unhex32(&k)?, m)))
}
/// Signed out: whatever was known belongs to the account.
pub fn forget_all() {
    all().lock().unwrap().clear();
    if let Some(keep) = KEEP.get() {
        (keep.save)("{}");
    }
}
/// Encrypts what [`Keep`] saves, with a key from the system's store of secrets.
pub fn lock_up(key: &[u8; 32], text: &str) -> Option<Vec<u8>> {
    use ring::{aead, rand::{SecureRandom, SystemRandom}};
    let mut nonce = [0u8; 12];
    SystemRandom::new().fill(&mut nonce).ok()?;
    let mut data = text.as_bytes().to_vec();
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).ok()?);
    key.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::empty(), &mut data).ok()?;
    Some([nonce.as_slice(), &data].concat())
}
pub fn unlock(key: &[u8; 32], locked: &[u8]) -> Option<String> {
    use ring::aead;
    let (nonce, data) = locked.split_at_checked(12)?;
    let mut data = data.to_vec();
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, key).ok()?);
    let text = key.open_in_place(aead::Nonce::try_assume_unique_for_key(nonce).ok()?, aead::Aad::empty(), &mut data).ok()?;
    String::from_utf8(text.to_vec()).ok()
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
            let pass = v["pass"].as_str().filter(|p| p.len() <= 1024);
            if let Some(pass) = pass {
                change(fp, |m| m.pass = pass.into());
            }
            // An IPv6 address changes every day and often leads nowhere: no news by itself.
            let four = |at: &[String]| at.iter().filter(|a| public(a) && !a.starts_with('[')).cloned().collect::<Vec<_>>();
            let mut new = false;
            // An empty list only means it can't tell right now. The old one may still be right.
            if !at.is_empty() {
                change(fp, |m| {
                    let now = four(&at);
                    new = !now.is_empty() && four(&m.at) != now;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> Vec<String> {
        vec!["seal".into(), "intro".into()]
    }
    fn says(v: &[Value], t: &str) -> usize {
        v.iter().filter(|m| m["t"] == t).count()
    }

    #[test]
    fn two_friends_never_hear_of_each_other() {
        // Certificates of their own: the store is shared by every test here.
        let (mine, one, two) = ([71; 32], [72; 32], [73; 32]);
        for (fp, pc, own) in [(&mine, "met-mine", true), (&one, "met-one", false), (&two, "met-two", false)] {
            greet(fp, pc, own, &caps(), 100);
            heard(fp, &json!({"t":"ways","at":["93.184.216.34:30000", "192.168.1.2:48999", "127.0.0.1:80", "junk"]}));
        }
        assert_eq!(get(&one).at, ["93.184.216.34:30000", "192.168.1.2:48999"]);
        let to_one = greet(&one, "met-one", false, &caps(), 200);
        let asked: Vec<&str> = to_one.iter().filter_map(|m| m["pc"].as_str()).collect();
        assert!(asked.contains(&"met-mine") && !asked.contains(&"met-two"), "{asked:?}");
        // The friend's computer made a room for mine, and the other way round.
        heard(&one, &json!({"t":"intro.room","pc":"met-mine","dev":"g_x","key":"k1"}));
        let to_mine = greet(&mine, "met-mine", true, &caps(), 300);
        let wait = to_mine.iter().find(|m| m["t"] == "intro.wait" && m["pc"] == "met-one").expect("a wait");
        assert_eq!((wait["dev"].as_str(), wait["key"].as_str(), wait["fp"].as_str()), (Some("g_x"), Some("k1"), Some("48".repeat(32).as_str())));
        assert!(introducers(&mine).iter().any(|i| i.fingerprint == one));
    }

    #[test]
    fn a_computer_without_introductions_hears_nothing_new() {
        assert!(greet(&[74; 32], "met-old", true, &["input".into()], 1).is_empty());
        assert_eq!(says(&greet(&[74; 32], "met-old", true, &caps(), 1), "ways.sub"), 1);
    }

    #[test]
    fn what_is_kept_can_not_be_read_or_changed_without_the_key() {
        let locked = lock_up(&[1; 32], "secret").unwrap();
        assert!(!locked.windows(6).any(|w| w == b"secret"));
        assert_eq!(unlock(&[1; 32], &locked).as_deref(), Some("secret"));
        assert_eq!(unlock(&[2; 32], &locked), None);
        assert_eq!(unlock(&[1; 32], b"short"), None);
    }
}
