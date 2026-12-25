//! A small TURN relay (RFC 5766, UDP only) for the opt-in community relay network and for
//! self-hosted servers. It forwards packets it can't read: Secpar streams are encrypted end to
//! end before they reach a relay.
//!
//! Credentials are the shared-secret kind TURN servers commonly use: the user name is
//! `<expiry unix seconds>:<anything>` and the password is base64(HMAC-SHA1(secret, user name)).
//! The account server holds the secret and hands out short-lived credentials to signed-in
//! devices only.
//!
//! The relay refuses private, loopback and link-local peers, so it can't be used to reach the
//! owner's own network, and it never forwards more than the owner's caps allow.
//!
//! A relay that takes no one new (paused, full, or out of its monthly budget) doesn't answer
//! pings either, so devices choosing a relay pass it by.

use crate::turn::{is_public, md5, read_xor_addr, xor_addr, Msg};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BINDING: u16 = 0x0001;
const ALLOCATE: u16 = 0x0003;
const REFRESH: u16 = 0x0004;
const SEND: u16 = 0x0016;
const DATA: u16 = 0x0017;
const CREATE_PERMISSION: u16 = 0x0008;
const CHANNEL_BIND: u16 = 0x0009;

const A_USERNAME: u16 = 0x0006;
const A_INTEGRITY: u16 = 0x0008;
const A_ERROR: u16 = 0x0009;
const A_CHANNEL: u16 = 0x000C;
const A_LIFETIME: u16 = 0x000D;
const A_PEER: u16 = 0x0012;
const A_DATA: u16 = 0x0013;
const A_REALM: u16 = 0x0014;
const A_NONCE: u16 = 0x0015;
const A_RELAYED: u16 = 0x0016;
const A_TRANSPORT: u16 = 0x0019;
const A_MAPPED: u16 = 0x0020;
const A_SOFTWARE: u16 = 0x8022;

const DEFAULT_LIFETIME: u32 = 600;
const MAX_LIFETIME: u32 = 3600;
const PERMISSION: Duration = Duration::from_secs(300);
const CHANNEL: Duration = Duration::from_secs(600);
const NONCE_ROTATE: Duration = Duration::from_secs(300);

/// What may go out at once under an upload cap, at least: one large key frame.
const KEY_FRAME: f64 = 400_000.0;
/// An allocation quiet for this long leaves its share of the upload to the others.
const QUIET: Duration = Duration::from_secs(1);

/// The upload cap, shared fairly. Allocations send as they like while there is room. Once the
/// room is down to the reserve, each gets an equal share of the cap, so one heavy stream can't
/// push out the others.
struct Upload {
    left: f64,
    at: Instant,
    /// What each busy allocation may still take from the reserve, and when it last sent.
    shares: HashMap<SocketAddr, (f64, Instant)>,
}

impl Upload {
    fn free(rate: f64) -> f64 {
        (rate / 4.0).max(KEY_FRAME)
    }
    fn new(rate: f64, now: Instant) -> Upload {
        Upload { left: Self::free(rate) * 1.5, at: now, shares: HashMap::new() }
    }
    /// `n` bytes for `who` at `rate` bytes per second: true when they may go.
    fn take(&mut self, who: SocketAddr, n: f64, rate: f64, now: Instant) -> bool {
        let reserve = Self::free(rate) / 2.0;
        self.left = (self.left + now.duration_since(self.at).as_secs_f64() * rate).min(reserve * 3.0);
        self.at = now;
        self.shares.retain(|_, (_, last)| now.duration_since(*last) < QUIET);
        let busy = self.shares.len() + usize::from(!self.shares.contains_key(&who));
        let most = (reserve / busy as f64).max(3_000.0);
        let (own, last) = self.shares.entry(who).or_insert((most, now));
        *own = (*own + now.duration_since(*last).as_secs_f64() * rate / busy as f64).min(most);
        *last = now;
        if self.left < n || (self.left - n < reserve && *own < n) {
            return false;
        }
        self.left -= n;
        *own = (*own - n).max(0.0);
        true
    }
}

/// What the owner set, plus where to listen.
#[derive(Clone, Debug)]
pub struct Config {
    /// Where clients reach the relay, usually `0.0.0.0:3478`.
    pub listen: SocketAddr,
    /// Ports for relayed addresses, one per allocation: `first..=last`. `(0, 0)` lets the OS pick.
    pub ports: (u16, u16),
    /// The address put in relayed addresses: the public address clients and peers reach.
    pub public_ip: Ipv4Addr,
    pub secret: Vec<u8>,
    pub realm: String,
    pub max_allocations: usize,
    /// Upload cap in bytes per second; 0 is none.
    pub rate: u64,
    /// Only for tests on loopback: private peers are always refused otherwise.
    #[doc(hidden)]
    pub allow_private: bool,
}

impl Config {
    pub fn new(public_ip: Ipv4Addr, secret: Vec<u8>) -> Config {
        Config { listen: "0.0.0.0:3478".parse().unwrap(), ports: (3479, 3486), public_ip, secret, realm: "secpar".into(), max_allocations: 8, rate: 0, allow_private: false }
    }
}

/// `user`'s password for `secret`, as the account server makes it.
pub fn password(secret: &[u8], user: &str) -> String {
    let tag = ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret), user.as_bytes());
    base64(tag.as_ref())
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    o
}

struct Alloc {
    relay: Arc<UdpSocket>,
    relayed: SocketAddrV4,
    expires: Instant,
    key: Vec<u8>,
    perms: HashMap<Ipv4Addr, Instant>,
    channels: HashMap<u16, (SocketAddrV4, Instant)>,
}

impl Alloc {
    fn permitted(&self, ip: &Ipv4Addr, now: Instant) -> bool {
        self.perms.get(ip).is_some_and(|t| *t > now)
    }
    fn channel_for(&self, peer: SocketAddrV4, now: Instant) -> Option<u16> {
        self.channels.iter().find(|(_, (p, t))| *p == peer && *t > now).map(|(c, _)| *c)
    }
}

/// The next step for a packet a client sent through its allocation.
enum Way {
    Out(Arc<UdpSocket>, SocketAddrV4),
    /// To another client of this relay: its address, its channel for the sender, the sender's
    /// relayed address.
    Here(SocketAddr, Option<u16>, SocketAddrV4),
}

struct Shared {
    cfg: Config,
    sock: UdpSocket,
    allocs: Mutex<HashMap<SocketAddr, Alloc>>,
    nonces: Mutex<([u8; 16], [u8; 16], Instant)>,
    paused: AtomicBool,
    stopped: AtomicBool,
    rate: AtomicU64,
    upload: Mutex<Upload>,
    sent: AtomicU64,
    /// Packets left out because of the owner's caps.
    dropped: AtomicU64,
    /// Bytes still allowed this month; `u64::MAX` is no cap.
    budget: AtomicU64,
    count: AtomicUsize,
}

/// A running relay. Dropping it stops it.
pub struct Relay {
    shared: Arc<Shared>,
    pub addr: SocketAddr,
}

impl Relay {
    pub fn start(cfg: Config) -> std::io::Result<Relay> {
        let sock = UdpSocket::bind(cfg.listen)?;
        big_buffers(&sock);
        sock.set_read_timeout(Some(Duration::from_millis(250)))?;
        let addr = sock.local_addr()?;
        let rate = cfg.rate;
        let shared = Arc::new(Shared {
            cfg,
            sock,
            allocs: Mutex::new(HashMap::new()),
            nonces: Mutex::new((crate::random(), crate::random(), Instant::now())),
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            rate: AtomicU64::new(rate),
            upload: Mutex::new(Upload::new(rate as f64, Instant::now())),
            sent: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            budget: AtomicU64::new(u64::MAX),
            count: AtomicUsize::new(0),
        });
        let s = shared.clone();
        std::thread::Builder::new().name("secpar-relay".into()).spawn(move || s.serve())?;
        Ok(Relay { shared, addr })
    }

    /// While paused, no new allocations; the ones in use carry on within the caps.
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }
    pub fn paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }
    /// Upload cap in bytes per second; 0 is none.
    pub fn set_rate(&self, bytes_per_sec: u64) {
        self.shared.rate.store(bytes_per_sec, Ordering::Relaxed);
    }
    /// Bytes still allowed (the rest of the owner's monthly cap); `u64::MAX` is no cap.
    pub fn set_budget(&self, bytes: u64) {
        self.shared.budget.store(bytes, Ordering::Relaxed);
    }
    /// Everything the relay has sent since it started.
    pub fn bytes_sent(&self) -> u64 {
        self.shared.sent.load(Ordering::Relaxed)
    }
    /// Packets it didn't forward because of the owner's upload or monthly cap, since it started.
    pub fn packets_dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }
    /// It would take a new allocation now.
    pub fn takes_new(&self) -> bool {
        self.shared.open(self.allocations())
    }
    pub fn allocations(&self) -> usize {
        self.shared.count.load(Ordering::Relaxed)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Relaxed);
        self.shared.allocs.lock().unwrap().clear();
    }
}

fn big_buffers(sock: &UdpSocket) {
    crate::big_receive_buffer(sock);
    let _ = socket2::SockRef::from(sock).set_send_buffer_size(4 << 20);
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The MESSAGE-INTEGRITY of `raw` checks out with `key`. Attributes after it are ignored, as
/// RFC 5389 says (a FINGERPRINT may follow).
fn integrity_ok(raw: &[u8], key: &[u8]) -> bool {
    if raw.len() < 20 {
        return false;
    }
    let end = (20 + u16::from_be_bytes([raw[2], raw[3]]) as usize).min(raw.len());
    let mut i = 20;
    while i + 4 <= end {
        let t = u16::from_be_bytes([raw[i], raw[i + 1]]);
        let l = u16::from_be_bytes([raw[i + 2], raw[i + 3]]) as usize;
        if t == A_INTEGRITY {
            if l != 20 || i + 24 > raw.len() {
                return false;
            }
            let mut signed = raw[..i].to_vec();
            signed[2..4].copy_from_slice(&((i - 20 + 24) as u16).to_be_bytes());
            let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
            return ring::hmac::verify(&k, &signed, &raw[i + 4..i + 24]).is_ok();
        }
        i += 4 + l.div_ceil(4) * 4;
    }
    false
}

fn error(req: &Msg, code: u16, reason: &str) -> Msg {
    let mut v = vec![0, 0, (code / 100) as u8, (code % 100) as u8];
    v.extend_from_slice(reason.as_bytes());
    Msg { typ: req.typ | 0x0110, txid: req.txid, attrs: vec![(A_ERROR, v)] }
}

fn success(req: &Msg) -> Msg {
    Msg { typ: req.typ | 0x0100, txid: req.txid, attrs: vec![] }
}

impl Shared {
    fn serve(self: Arc<Self>) {
        let mut buf = [0u8; 65536];
        let mut tidy = Instant::now();
        while !self.stopped.load(Ordering::Relaxed) {
            if tidy.elapsed() > Duration::from_secs(5) {
                tidy = Instant::now();
                self.tidy();
            }
            let Ok((n, from)) = self.sock.recv_from(&mut buf) else { continue };
            let pkt = &buf[..n];
            if n >= 4 && (0x40..0x80).contains(&pkt[0]) {
                self.channel_in(from, pkt);
            } else if let Some(m) = Msg::decode(pkt) {
                if m.typ & 0x0110 == 0 {
                    if let Some(answer) = self.request(from, &m, pkt) {
                        let _ = self.sock.send_to(&answer, from);
                    }
                } else if m.typ == SEND {
                    self.send_indication(from, &m);
                }
            }
        }
    }

    fn tidy(&self) {
        let now = Instant::now();
        let mut a = self.allocs.lock().unwrap();
        a.retain(|_, al| al.expires > now);
        for al in a.values_mut() {
            al.perms.retain(|_, t| *t > now);
            al.channels.retain(|_, (_, t)| *t > now);
        }
        self.count.store(a.len(), Ordering::Relaxed);
        let mut n = self.nonces.lock().unwrap();
        if n.2.elapsed() > NONCE_ROTATE {
            *n = (crate::random(), n.0, Instant::now());
        }
    }

    /// Counts `n` bytes for the allocation of `who` against the caps; false drops the packet.
    fn spend(&self, who: SocketAddr, n: usize) -> bool {
        let ok = self.within_caps(who, n as u64);
        (if ok { &self.sent } else { &self.dropped }).fetch_add(if ok { n as u64 } else { 1 }, Ordering::Relaxed);
        ok
    }

    fn within_caps(&self, who: SocketAddr, n: u64) -> bool {
        if self.budget.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |b| if b == u64::MAX { Some(b) } else { b.checked_sub(n) }).is_err() {
            self.budget.store(0, Ordering::Relaxed); // used up: takes no one new either
            return false;
        }
        let rate = self.rate.load(Ordering::Relaxed);
        rate == 0 || self.upload.lock().unwrap().take(who, n as f64, rate as f64, Instant::now())
    }

    /// Takes new allocations: not paused, not full, and with some of the month's budget left.
    fn open(&self, allocations: usize) -> bool {
        !self.paused.load(Ordering::Relaxed) && allocations < self.cfg.max_allocations && self.budget.load(Ordering::Relaxed) > 0
    }

    /// `data` from `peer` to `client`, counted for the allocation of `who`.
    fn to_client(&self, who: SocketAddr, client: SocketAddr, channel: Option<u16>, peer: SocketAddrV4, data: &[u8]) {
        let b = match channel {
            Some(ch) => crate::turn::channel_data(ch, data),
            None => Msg::new(DATA).add(A_PEER, xor_addr(peer)).add(A_DATA, data.to_vec()).encode(None),
        };
        if self.spend(who, b.len()) {
            let _ = self.sock.send_to(&b, client);
        }
    }

    /// Where data from the allocation `a` for `peer` goes, if `a` may send there.
    fn way(&self, allocs: &HashMap<SocketAddr, Alloc>, a: &Alloc, peer: SocketAddrV4, now: Instant) -> Option<Way> {
        if !a.permitted(peer.ip(), now) {
            return None;
        }
        // Both ends on this relay: handed over here. Many routers don't send packets back in that
        // go to their own public address.
        if *peer.ip() == self.cfg.public_ip {
            if let Some((client, b)) = allocs.iter().find(|(_, b)| b.relayed == peer) {
                return b.permitted(a.relayed.ip(), now).then(|| Way::Here(*client, b.channel_for(a.relayed, now), a.relayed));
            }
        }
        Some(Way::Out(a.relay.clone(), peer))
    }

    fn forward(&self, from: SocketAddr, way: Way, data: &[u8]) {
        match way {
            Way::Here(client, channel, relayed) => self.to_client(from, client, channel, relayed, data),
            Way::Out(relay, peer) => if self.spend(from, data.len()) {
                let _ = relay.send_to(data, peer);
            },
        }
    }

    /// The key for `m`'s user name, if the credentials are current and signed with our secret.
    fn key_for(&self, m: &Msg) -> Option<Vec<u8>> {
        let user = std::str::from_utf8(m.get(A_USERNAME)?).ok()?;
        let expiry: u64 = user.split(':').next()?.parse().ok()?;
        if expiry < now_unix() {
            return None;
        }
        let pass = password(&self.cfg.secret, user);
        Some(md5(format!("{user}:{}:{pass}", self.cfg.realm).as_bytes()).to_vec())
    }

    fn unauthorized(&self, m: &Msg, code: u16) -> Msg {
        let nonce = hex(&self.nonces.lock().unwrap().0);
        error(m, code, if code == 438 { "Stale Nonce" } else { "Unauthorized" })
            .add(A_REALM, self.cfg.realm.as_bytes().to_vec())
            .add(A_NONCE, nonce.into_bytes())
    }

    fn request(self: &Arc<Self>, from: SocketAddr, m: &Msg, raw: &[u8]) -> Option<Vec<u8>> {
        let method = m.typ & 0x3EEF;
        if method == BINDING {
            let SocketAddr::V4(v4) = from else { return None };
            if !self.open(self.allocs.lock().unwrap().len()) {
                return None;
            }
            return Some(success(m).add(A_MAPPED, xor_addr(v4)).encode(None));
        }
        if !matches!(method, ALLOCATE | REFRESH | CREATE_PERMISSION | CHANNEL_BIND) {
            return Some(error(m, 400, "Bad Request").encode(None));
        }
        // Long-term credentials: a known user name, our realm, a nonce we gave out, a good signature.
        if m.get(A_USERNAME).is_none() || m.get(A_INTEGRITY).is_none() {
            return Some(self.unauthorized(m, 401).encode(None));
        }
        // Credentials that ran out keep an allocation made with them: a long stream carries on.
        let live = || self.allocs.lock().unwrap().get(&from).filter(|a| method != ALLOCATE && a.expires > Instant::now()).map(|a| a.key.clone());
        let Some(key) = self.key_for(m).or_else(live) else { return Some(self.unauthorized(m, 401).encode(None)) };
        if !integrity_ok(raw, &key) {
            return Some(self.unauthorized(m, 401).encode(None));
        }
        let nonce_ok = {
            let n = self.nonces.lock().unwrap();
            m.get(A_NONCE).is_some_and(|v| v == hex(&n.0).as_bytes() || v == hex(&n.1).as_bytes())
        };
        if !nonce_ok {
            return Some(self.unauthorized(m, 438).encode(None));
        }
        let answer = match method {
            ALLOCATE => self.allocate(from, m, &key),
            REFRESH => self.refresh(from, m, &key),
            CREATE_PERMISSION => self.permit(from, m, &key),
            _ => self.bind(from, m, &key),
        };
        Some(answer.add(A_SOFTWARE, b"secpar-relay".to_vec()).encode(Some(&key)))
    }

    fn allocate(self: &Arc<Self>, from: SocketAddr, m: &Msg, key: &[u8]) -> Msg {
        let SocketAddr::V4(client) = from else { return error(m, 440, "Address Family not Supported") };
        if m.get(A_TRANSPORT).and_then(|v| v.first()) != Some(&17) {
            return error(m, 442, "Unsupported Transport Protocol");
        }
        let mut allocs = self.allocs.lock().unwrap();
        if let Some(a) = allocs.get(&from) {
            // A retransmitted Allocate from the same client and key gets the same answer.
            if a.key == key {
                return success(m).add(A_RELAYED, xor_addr(a.relayed)).add(A_MAPPED, xor_addr(client)).add(A_LIFETIME, DEFAULT_LIFETIME.to_be_bytes().to_vec());
            }
            return error(m, 437, "Allocation Mismatch");
        }
        if !self.open(allocs.len()) {
            return error(m, 486, "Allocation Quota Reached");
        }
        let Some(sock) = self.relay_socket(&allocs) else { return error(m, 508, "Insufficient Capacity") };
        let port = sock.local_addr().map(|a| a.port()).unwrap_or(0);
        let relayed = SocketAddrV4::new(self.cfg.public_ip, port);
        let lifetime = m.get(A_LIFETIME).filter(|v| v.len() == 4).map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]])).unwrap_or(DEFAULT_LIFETIME).clamp(1, MAX_LIFETIME);
        let relay = Arc::new(sock);
        allocs.insert(from, Alloc { relay: relay.clone(), relayed, expires: Instant::now() + Duration::from_secs(lifetime as u64), key: key.to_vec(), perms: HashMap::new(), channels: HashMap::new() });
        self.count.store(allocs.len(), Ordering::Relaxed);
        drop(allocs);
        let me = self.clone();
        let _ = std::thread::Builder::new().name("secpar-relay-peer".into()).spawn(move || me.peer_loop(from, relay));
        success(m).add(A_RELAYED, xor_addr(relayed)).add(A_MAPPED, xor_addr(client)).add(A_LIFETIME, lifetime.to_be_bytes().to_vec())
    }

    fn relay_socket(&self, allocs: &HashMap<SocketAddr, Alloc>) -> Option<UdpSocket> {
        let ip = match self.cfg.listen { SocketAddr::V4(a) => *a.ip(), _ => Ipv4Addr::UNSPECIFIED };
        let (first, last) = self.cfg.ports;
        let sock = if first == 0 {
            UdpSocket::bind(SocketAddrV4::new(ip, 0)).ok()?
        } else {
            let used: Vec<u16> = allocs.values().map(|a| a.relayed.port()).collect();
            (first..=last).filter(|p| !used.contains(p)).find_map(|p| UdpSocket::bind(SocketAddrV4::new(ip, p)).ok())?
        };
        sock.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
        big_buffers(&sock);
        Some(sock)
    }

    fn refresh(&self, from: SocketAddr, m: &Msg, key: &[u8]) -> Msg {
        let mut allocs = self.allocs.lock().unwrap();
        let Some(a) = allocs.get_mut(&from).filter(|a| a.key == key) else { return error(m, 437, "Allocation Mismatch") };
        let lifetime = m.get(A_LIFETIME).filter(|v| v.len() == 4).map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]])).unwrap_or(DEFAULT_LIFETIME).min(MAX_LIFETIME);
        if lifetime == 0 {
            allocs.remove(&from);
            self.count.store(allocs.len(), Ordering::Relaxed);
        } else {
            a.expires = Instant::now() + Duration::from_secs(lifetime as u64);
        }
        success(m).add(A_LIFETIME, lifetime.to_be_bytes().to_vec())
    }

    fn peer_ok(&self, p: &SocketAddrV4) -> bool {
        is_public(p) || self.cfg.allow_private
    }

    fn peers(m: &Msg) -> Vec<SocketAddrV4> {
        m.attrs.iter().filter(|(t, _)| *t == A_PEER).filter_map(|(_, v)| read_xor_addr(v)).collect()
    }

    fn permit(&self, from: SocketAddr, m: &Msg, key: &[u8]) -> Msg {
        let peers = Self::peers(m);
        if peers.is_empty() {
            return error(m, 400, "Bad Request");
        }
        if !peers.iter().all(|p| self.peer_ok(p)) {
            return error(m, 403, "Forbidden");
        }
        let mut allocs = self.allocs.lock().unwrap();
        let Some(a) = allocs.get_mut(&from).filter(|a| a.key == key) else { return error(m, 437, "Allocation Mismatch") };
        let until = Instant::now() + PERMISSION;
        for p in peers {
            a.perms.insert(*p.ip(), until);
        }
        success(m)
    }

    fn bind(&self, from: SocketAddr, m: &Msg, key: &[u8]) -> Msg {
        let peers = Self::peers(m);
        let (Some(ch), [peer]) = (m.get(A_CHANNEL).filter(|v| v.len() >= 2).map(|v| u16::from_be_bytes([v[0], v[1]])), peers.as_slice()) else {
            return error(m, 400, "Bad Request");
        };
        let peer = *peer;
        if !(0x4000..=0x7FFF).contains(&ch) {
            return error(m, 400, "Bad Request");
        }
        if !self.peer_ok(&peer) {
            return error(m, 403, "Forbidden");
        }
        let mut allocs = self.allocs.lock().unwrap();
        let Some(a) = allocs.get_mut(&from).filter(|a| a.key == key) else { return error(m, 437, "Allocation Mismatch") };
        let now = Instant::now();
        // A channel belongs to one peer and a peer to one channel while bound.
        if a.channels.get(&ch).is_some_and(|(p, t)| *p != peer && *t > now) || a.channel_for(peer, now).is_some_and(|c| c != ch) {
            return error(m, 400, "Bad Request");
        }
        a.channels.insert(ch, (peer, now + CHANNEL));
        a.perms.insert(*peer.ip(), now + PERMISSION);
        success(m)
    }

    fn send_indication(&self, from: SocketAddr, m: &Msg) {
        let peers = Self::peers(m);
        let (Some(data), [peer]) = (m.get(A_DATA), peers.as_slice()) else { return };
        let way = {
            let allocs = self.allocs.lock().unwrap();
            allocs.get(&from).and_then(|a| self.way(&allocs, a, *peer, Instant::now()))
        };
        if let Some(way) = way {
            self.forward(from, way, data);
        }
    }

    fn channel_in(&self, from: SocketAddr, pkt: &[u8]) {
        let ch = u16::from_be_bytes([pkt[0], pkt[1]]);
        let len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
        let Some(data) = pkt.get(4..4 + len) else { return };
        let way = {
            let allocs = self.allocs.lock().unwrap();
            let Some(a) = allocs.get(&from) else { return };
            let now = Instant::now();
            let Some((peer, t)) = a.channels.get(&ch) else { return };
            if *t <= now {
                return;
            }
            self.way(&allocs, a, *peer, now)
        };
        if let Some(way) = way {
            self.forward(from, way, data);
        }
    }

    /// Packets from peers to the relayed address, back to the client while the allocation lives.
    fn peer_loop(self: Arc<Self>, client: SocketAddr, relay: Arc<UdpSocket>) {
        let mut buf = [0u8; 65536];
        loop {
            if self.stopped.load(Ordering::Relaxed) {
                return;
            }
            let got = relay.recv_from(&mut buf);
            let channel = {
                let allocs = self.allocs.lock().unwrap();
                match allocs.get(&client) {
                    Some(a) if Arc::ptr_eq(&a.relay, &relay) => match got {
                        Ok((_, SocketAddr::V4(peer))) if a.permitted(peer.ip(), Instant::now()) => Some(a.channel_for(peer, Instant::now())),
                        _ => None,
                    },
                    _ => return, // the allocation ended; its port closes with this thread
                }
            };
            let (Some(channel), Ok((n, SocketAddr::V4(peer)))) = (channel, got) else { continue };
            self.to_client(client, client, channel, peer, &buf[..n]);
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
