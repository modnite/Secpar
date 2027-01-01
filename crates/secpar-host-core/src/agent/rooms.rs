//! This computer as the meeting point for others (docs/remote-protocol.md, "Introductions"). A
//! computer that one of this computer's devices also uses waits here, and that device reaches it
//! through here when it has no direct way. It speaks the meeting point's own protocol, and it only
//! passes along sealed connections, which it can't read.
//!
//! A room belongs to one waiting computer and one device. Its key comes from this host's own, so
//! nothing is stored per room.
use super::{session::{Rx, Tx}, Ctx};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{protocol::{frame::coding::CloseCode, CloseFrame}, Message};

const MAX_ROOMS: usize = 64;
const MAX_IN_ROOM: usize = 6;
/// Messages waiting for one end. More wait at the sender.
const WAITING: usize = 32;
/// The largest message passed along: a sealed piece and its envelope.
const LARGEST: usize = secpar_network::seal::CHUNK + 1024;
/// Files go through at this pace, so an introduction never fills this computer's upload.
const BYTES_PER_SECOND: f64 = 1_500_000.0;
/// An end that takes nothing for this long is gone.
const STALLED: Duration = Duration::from_secs(20);
/// Waiting computers send a ping every 15 s, devices one every 10 s.
const SILENT: Duration = Duration::from_secs(45);

type Key = (String, String);
struct Room {
    id: u64,
    host: mpsc::Sender<Message>,
    devices: HashMap<u32, mpsc::Sender<Message>>,
}
#[derive(Default)]
pub(crate) struct Rooms {
    rooms: Mutex<HashMap<Key, Room>>,
    next: AtomicU64,
}

/// Who asks to come in, from a request that proved it holds the room's key.
#[derive(Debug, PartialEq)]
pub(crate) enum Visit {
    Waits { pc: String, dev: String },
    Asks { pc: String, dev: String },
}

fn id(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The key of the room where `pc` waits for `dev`, given out by this host only.
pub(crate) fn key(ctx: &Ctx, pc: &str, dev: &str) -> [u8; 32] {
    ctx.store.lock().unwrap().ticket(&format!("room:{pc}:{dev}"))
}

pub(crate) fn key_for(ctx: &Ctx, pc: &str, dev: &str) -> Option<[u8; 32]> {
    (id(pc) && id(dev)).then(|| key(ctx, pc, dev))
}

/// Checks a request for `/v1/host` or `/v1/phone`. None: not one, or without the room's key.
pub(crate) fn visit(ctx: &Ctx, path: &str, query: &str) -> Option<Visit> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    visit_at(ctx, path, query, now)
}

fn visit_at(ctx: &Ctx, path: &str, query: &str, now: u64) -> Option<Visit> {
    let q: HashMap<&str, &str> = query.split('&').filter_map(|p| p.split_once('=')).collect();
    let (pc, dev, ts, sig) = (*q.get("pc")?, *q.get("dev")?, *q.get("ts")?, *q.get("sig")?);
    if !id(pc) || !id(dev) || ts.parse::<u64>().ok()?.abs_diff(now) > 600 {
        return None;
    }
    let said = match path {
        "/v1/host" => format!("host:{pc}:{ts}"),
        "/v1/phone" => format!("phone:{pc}:{dev}:{ts}"),
        _ => return None,
    };
    let sig = unhex(sig)?;
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &key(ctx, pc, dev));
    ring::hmac::verify(&key, said.as_bytes(), &sig).ok()?;
    let (pc, dev) = (pc.to_string(), dev.to_string());
    Some(if path == "/v1/host" { Visit::Waits { pc, dev } } else { Visit::Asks { pc, dev } })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (s.len() == 64 && s.is_ascii()).then(|| (0..32).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect())?
}

pub(crate) async fn come_in(ctx: Arc<Ctx>, who: Visit, inc: impl Rx, mut out: impl Tx) {
    let (Visit::Waits { dev, .. } | Visit::Asks { dev, .. }) = &who;
    if !ctx.knows(dev).await {
        // Removed here since it got the key.
        let _ = put(&mut out, Message::Close(Some(CloseFrame { code: CloseCode::from(4401), reason: "revoked".into() }))).await;
        return;
    }
    match who {
        Visit::Waits { pc, dev } => waits(&ctx, (pc, dev), inc, out).await,
        Visit::Asks { pc, dev } => asks(&ctx, (pc, dev), inc, out).await,
    }
}

async fn put(out: &mut impl Tx, m: Message) -> bool {
    matches!(tokio::time::timeout(STALLED, out.send(m)).await, Ok(Ok(())))
}
async fn pass(to: &mpsc::Sender<Message>, m: Message) -> bool {
    matches!(tokio::time::timeout(STALLED, to.send(m)).await, Ok(Ok(())))
}
async fn pace(bytes: usize) {
    if bytes > 4096 {
        tokio::time::sleep(Duration::from_secs_f64(bytes as f64 / BYTES_PER_SECOND)).await;
    }
}

/// Takes the room away with everyone in it, when it is still this visit's.
struct Stay<'a>(&'a Ctx, Key, u64);
impl Drop for Stay<'_> {
    fn drop(&mut self) {
        let mut rooms = self.0.intro.rooms.rooms.lock().unwrap();
        if rooms.get(&self.1).is_some_and(|r| r.id == self.2) {
            rooms.remove(&self.1);
        }
    }
}

async fn waits(ctx: &Ctx, key: Key, mut inc: impl Rx, mut out: impl Tx) {
    let (tx, mut rx) = mpsc::channel(WAITING);
    let id = ctx.intro.rooms.next.fetch_add(1, Ordering::Relaxed);
    {
        let mut rooms = ctx.intro.rooms.rooms.lock().unwrap();
        if rooms.len() >= MAX_ROOMS && !rooms.contains_key(&key) {
            return;
        }
        // A newer connection of the same computer takes the place of the old one.
        rooms.insert(key.clone(), Room { id, host: tx, devices: HashMap::new() });
    }
    let _stay = Stay(ctx, key.clone(), id);
    let device = |cid: u32| ctx.intro.rooms.rooms.lock().unwrap().get(&key).filter(|r| r.id == id).and_then(|r| r.devices.get(&cid).cloned());
    let forget = |cid: u32| {
        if let Some(r) = ctx.intro.rooms.rooms.lock().unwrap().get_mut(&key).filter(|r| r.id == id) {
            r.devices.remove(&cid);
        }
    };
    let pong = tokio::sync::Notify::new();
    let sending = async {
        loop {
            tokio::select! {
                m = rx.recv() => match m { Some(m) => if !put(&mut out, m).await { return }, None => return },
                _ = pong.notified() => if !put(&mut out, Message::text("pong")).await { return },
            }
        }
    };
    let receiving = async {
        while let Ok(Some(m)) = tokio::time::timeout(SILENT, inc.next()).await {
            if m.len() > LARGEST * 2 {
                return;
            }
            match m {
                Message::Text(t) if t.as_str() == "ping" => pong.notify_one(),
                Message::Text(t) => {
                    let Ok(e) = serde_json::from_str::<serde_json::Value>(&t) else { continue };
                    let Some(cid) = e["c"].as_u64().and_then(|c| u32::try_from(c).ok()) else { continue };
                    if e["o"] == "close" {
                        forget(cid);
                    } else if let (Some(text), Some(to)) = (e["m"].as_str(), device(cid)) {
                        if !pass(&to, Message::text(text.to_string())).await { forget(cid) }
                    }
                }
                Message::Binary(b) if b.len() >= 4 => {
                    let cid = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                    if let Some(to) = device(cid) {
                        pace(b.len()).await;
                        if !pass(&to, Message::Binary(b.slice(4..))).await { forget(cid) }
                    }
                }
                Message::Close(_) => return,
                _ => {}
            }
        }
    };
    tokio::select! { _ = sending => {}, _ = receiving => {} }
}

async fn asks(ctx: &Ctx, key: Key, mut inc: impl Rx, mut out: impl Tx) {
    let (tx, mut rx) = mpsc::channel(WAITING);
    let cid = ctx.intro.rooms.next.fetch_add(1, Ordering::Relaxed) as u32;
    let host = {
        let mut rooms = ctx.intro.rooms.rooms.lock().unwrap();
        match rooms.get_mut(&key).filter(|r| r.devices.len() < MAX_IN_ROOM) {
            Some(room) => {
                room.devices.insert(cid, tx);
                Some(room.host.clone())
            }
            None => None,
        }
    };
    let Some(host) = host else {
        let _ = put(&mut out, Message::Close(Some(CloseFrame { code: CloseCode::from(4404), reason: "pc_offline".into() }))).await;
        return;
    };
    if !pass(&host, Message::text(serde_json::json!({"c": cid, "o": "open"}).to_string())).await {
        return;
    }
    let sending = async {
        // Some connections say nothing for minutes; their answers show they are still there.
        let mut ping = tokio::time::interval(SILENT / 3);
        loop {
            let m = tokio::select! {
                m = rx.recv() => match m { Some(m) => m, None => break },
                _ = ping.tick() => Message::Ping(Default::default()),
            };
            if !put(&mut out, m).await { return }
        }
        let _ = put(&mut out, Message::Close(None)).await;
    };
    let receiving = async {
        while let Ok(Some(m)) = tokio::time::timeout(SILENT, inc.next()).await {
            if m.len() > LARGEST {
                return;
            }
            let on = match m {
                Message::Text(t) => Message::text(serde_json::json!({"c": cid, "m": t.as_str()}).to_string()),
                Message::Binary(b) => {
                    pace(b.len()).await;
                    let mut v = Vec::with_capacity(4 + b.len());
                    v.extend_from_slice(&cid.to_be_bytes());
                    v.extend_from_slice(&b);
                    Message::binary(v)
                }
                Message::Close(_) => return,
                _ => continue,
            };
            if !pass(&host, on).await {
                return;
            }
        }
    };
    tokio::select! { _ = sending => {}, _ = receiving => {} }
    if let Some(r) = ctx.intro.rooms.rooms.lock().unwrap().get_mut(&key) {
        r.devices.remove(&cid);
    }
    let _ = pass(&host, Message::text(serde_json::json!({"c": cid, "o": "close"}).to_string())).await;
}
