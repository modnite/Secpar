//! Being reachable without the meeting point (docs/remote-protocol.md, "Introductions"): the
//! addresses this computer tells its devices, and the other computers it waits at so they can
//! introduce a device to it.
use super::{relay, rooms::{self, Rooms}, AgentHandle, Ctx};
use crate::proto::ServerMsg;
use crate::rendezvous;
use futures_util::StreamExt;
use secpar_network::public::is_public;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// The capability of a host that makes introductions and takes them.
pub const CAP: &str = "intro";
const MAX_WAITS: usize = 32;
const MAX_PER_DEVICE: usize = 8;
const MAX_ADDRESSES: usize = 12;
/// A computer that never answered for this long is forgotten. A device brings it back.
const FORGET_AFTER: u64 = 30 * 24 * 3600;
const BACKOFF_S: [u64; 7] = [1, 2, 5, 15, 60, 180, 300];

/// A computer where this one waits for a device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wait {
    /// Its PC id, addresses and certificate.
    pub pc: String,
    pub at: Vec<String>,
    pub fp: String,
    /// The room there: the device as that computer knows it, and the room's key.
    pub dev: String,
    pub key: String,
    /// Who told this computer about it: the device here.
    pub by: String,
    /// When it last answered, or was told.
    #[serde(default)]
    pub seen: u64,
}

pub(crate) struct Intro {
    pub rooms: Rooms,
    /// Where this computer can be reached: `ip:port`, best first. Empty while nobody knows.
    pub ways: watch::Sender<Vec<String>>,
    waits: Mutex<Waits>,
}
impl Default for Intro {
    fn default() -> Self {
        Self { rooms: Rooms::default(), ways: watch::channel(Vec::new()).0, waits: Mutex::default() }
    }
}
#[derive(Default)]
struct Waits {
    file: Option<PathBuf>,
    list: Vec<Wait>,
    running: HashMap<(String, String), AbortHandle>,
}
impl Waits {
    fn save(&self) {
        let Some(file) = &self.file else { return };
        let temp = file.with_extension("tmp");
        if serde_json::to_vec(&self.list).is_ok_and(|b| std::fs::write(&temp, b).is_ok()) {
            let _ = std::fs::rename(&temp, file);
        }
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The ways a device hears of: a friend only gets what the internet sees anyway.
pub(crate) fn ways_for(all: &[String], friend: bool) -> Vec<String> {
    all.iter().filter(|a| !friend || a.parse::<SocketAddr>().is_ok_and(|a| is_public(a.ip()))).take(MAX_ADDRESSES).cloned().collect()
}

impl Ctx {
    pub(crate) fn room_for(&self, pc: &str, dev: &str) -> Option<ServerMsg> {
        let key = rooms::key_for(self, pc, dev)?;
        Some(ServerMsg::IntroRoom { pc: pc.into(), dev: dev.into(), key: rendezvous::b64url(&key) })
    }
}

/// The wait as it may be kept, or None. `friend`: only public addresses.
fn checked(mut w: Wait, friend: bool) -> Option<Wait> {
    let id = |v: &str| !v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    w.at.retain(|a| a.parse::<SocketAddr>().is_ok_and(|a| a.port() >= 1024 && !a.ip().is_unspecified() && !a.ip().is_multicast() && (!friend || is_public(a.ip()))));
    w.at.truncate(MAX_ADDRESSES);
    let key = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &w.key).ok()?;
    (id(&w.pc) && id(&w.dev) && key.len() == 32 && fingerprint(&w.fp).is_some() && !w.at.is_empty()).then_some(w)
}

fn fingerprint(hex: &str) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

impl AgentHandle {
    /// Waits again at the computers from before, and keeps the list in `file` from now on.
    pub fn wait_at_saved(&self, file: PathBuf) {
        let saved: Vec<Wait> = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        self.ctx.intro.waits.lock().unwrap().file = Some(file);
        for w in saved {
            self.keep_waiting(w);
        }
    }

    /// Where devices can reach this computer without help. They hear of a change at once.
    pub fn set_ways(&self, ways: Vec<String>) {
        self.ctx.intro.ways.send_if_modified(|now| {
            let changed = *now != ways;
            *now = ways;
            changed
        });
    }

    /// A device told this computer where it can be introduced. `friend`: it isn't the owner's.
    pub(crate) fn wait_at(&self, w: Wait, friend: bool) -> bool {
        let Some(mut w) = checked(w, friend) else { return false };
        w.seen = now();
        self.keep_waiting(w)
    }

    fn keep_waiting(&self, w: Wait) -> bool {
        let who = (w.pc.clone(), w.dev.clone());
        let mut waits = self.ctx.intro.waits.lock().unwrap();
        match waits.list.iter().position(|o| (&o.pc, &o.dev) == (&who.0, &who.1)) {
            Some(i) => {
                let same = Wait { seen: 0, ..waits.list[i].clone() } == Wait { seen: 0, ..w.clone() };
                waits.list[i] = w;
                if same {
                    return true;
                }
            }
            None => {
                if waits.list.iter().filter(|o| o.by == w.by).count() >= MAX_PER_DEVICE || waits.list.len() >= MAX_WAITS {
                    return false;
                }
                waits.list.push(w);
            }
        }
        waits.save();
        let task = tokio::spawn(stay(self.clone(), who.clone()));
        if let Some(old) = waits.running.insert(who, task.abort_handle()) {
            old.abort();
        }
        true
    }

    /// A device was removed: no more waiting for it.
    pub(crate) fn stop_waiting_for(&self, by: &str) {
        let mut waits = self.ctx.intro.waits.lock().unwrap();
        let gone: Vec<_> = waits.list.iter().filter(|w| w.by == by).map(|w| (w.pc.clone(), w.dev.clone())).collect();
        if gone.is_empty() {
            return;
        }
        waits.list.retain(|w| w.by != by);
        for who in gone {
            if let Some(task) = waits.running.remove(&who) {
                task.abort();
            }
        }
        waits.save();
    }

    fn waiting(&self, who: &(String, String)) -> Option<Wait> {
        self.ctx.intro.waits.lock().unwrap().list.iter().find(|w| (&w.pc, &w.dev) == (&who.0, &who.1)).cloned()
    }

    fn waited(&self, who: &(String, String)) {
        let mut waits = self.ctx.intro.waits.lock().unwrap();
        if let Some(w) = waits.list.iter_mut().find(|w| (&w.pc, &w.dev) == (&who.0, &who.1)) {
            w.seen = now();
        }
        waits.save();
    }
}

/// Keeps one connection open at the computer in `who`, for as long as it is on the list.
async fn stay(agent: AgentHandle, who: (String, String)) {
    let mut fails = 0usize;
    while let Some(w) = agent.waiting(&who) {
        let me = agent.ctx.handlers.pc_info().await.id;
        if w.pc == me {
            return;
        }
        if !agent.ctx.knows(&w.by).await {
            // Removed here. A friend may also just be unknown while the account can't be reached.
            if !w.by.starts_with("g_") {
                return agent.stop_waiting_for(&w.by);
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
            continue;
        }
        match enter(&w, &me).await {
            Some(ws) => {
                agent.waited(&who);
                let (writer, reader) = ws.split();
                let since = std::time::Instant::now();
                relay::serve_sealed(agent.clone(), reader, writer).await;
                fails = if since.elapsed() > Duration::from_secs(60) { 0 } else { fails + 1 };
            }
            None => {
                fails += 1;
                if w.seen + FORGET_AFTER < now() {
                    let mut waits = agent.ctx.intro.waits.lock().unwrap();
                    waits.list.retain(|o| (&o.pc, &o.dev) != (&who.0, &who.1));
                    waits.running.remove(&who);
                    waits.save();
                    return;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(BACKOFF_S[fails.min(BACKOFF_S.len() - 1)])).await;
    }
}

/// Connects to the waiting room, over whichever address answers first.
async fn enter(w: &Wait, me: &str) -> Option<rendezvous::Ws> {
    let pin = fingerprint(&w.fp)?;
    let key = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &w.key).ok()?;
    let mut tries = tokio::task::JoinSet::new();
    for at in &w.at {
        let Ok(at) = at.parse::<SocketAddr>() else { continue };
        let ts = now();
        let url = format!("{}&dev={}", rendezvous::host_url(&format!("wss://{at}"), me, &key, ts, false), w.dev);
        tries.spawn(async move { tokio::time::timeout(Duration::from_secs(8), rendezvous::connect_pinned(&url, at, pin)).await.ok()?.ok() });
    }
    while let Some(done) = tries.join_next().await {
        if let Ok(Some(ws)) = done {
            return Some(ws);
        }
    }
    None
}


#[cfg(test)]
mod tests {
    use super::*;

    fn wait(at: &[&str]) -> Wait {
        Wait { pc: "pc2".into(), at: at.iter().map(|a| a.to_string()).collect(), fp: "ab".repeat(32), dev: "d1".into(), key: rendezvous::b64url(&[7; 32]), by: "d1".into(), seen: 0 }
    }

    #[test]
    fn a_friend_can_not_point_this_computer_into_a_network() {
        let at = ["192.168.1.1:48997", "127.0.0.1:48997", "100.64.0.1:48997", "[fd00::1]:48997", "[::ffff:10.0.0.1]:48997", "93.184.216.34:80", "93.184.216.34:48997", "nonsense"];
        assert_eq!(checked(wait(&at), true).unwrap().at, ["93.184.216.34:48997"]);
        assert!(checked(wait(&at[..5]), true).is_none());
        assert_eq!(checked(wait(&at), false).unwrap().at.len(), 6, "the owner's device may: both can be at home");
    }

    #[test]
    fn a_wait_without_a_proper_key_or_certificate_is_refused() {
        let good = wait(&["93.184.216.34:48997"]);
        assert!(checked(good.clone(), true).is_some());
        assert!(checked(Wait { key: "AAAA".into(), ..good.clone() }, true).is_none());
        assert!(checked(Wait { fp: "zz".repeat(32), ..good.clone() }, true).is_none());
        assert!(checked(Wait { pc: "a&b=c".into(), ..good }, true).is_none());
    }
}
