//! The host side of "connect anywhere" for one PRS stream socket, shared by every desktop host
//! (docs/remote-protocol.md): phone candidates and the punching window, an optional TURN
//! allocation on the same socket, which peers arrive through it, and the relay packet-rate gate.
//! Std only: no platform API, so Windows, Linux and macOS hosts use the same code.

use crate::marks::{Change, Class, Marks};
use crate::six::Six;
use crate::turn::{self, Renewed, Turn};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Packet rate through a TURN relay. Relays drop bursts above their packet-rate limit
/// (Cloudflare: 5-10 kpps per allocation), which keyframes hit.
pub const RELAY_PPS: u64 = 3_000;
/// Phone candidates kept per stream.
pub const MAX_CANDS: usize = 16;

/// When the relay is renewed.
#[derive(Clone, Copy)]
struct Timing {
    /// Permissions last five minutes.
    every: Duration,
    /// After a renewal that got no answer: the next one in four minutes would be too late.
    again: Duration,
    /// A relay without an answer for this long is given up.
    give_up: Duration,
}

pub struct Link {
    cands: Mutex<Vec<SocketAddr>>,
    punch_until: Mutex<Option<Instant>>,
    /// Our own TURN allocation, when NATs need relay-to-relay.
    turn: Mutex<Option<Arc<Turn>>>,
    /// Peers whose packets arrived through `turn`: replies go back the same way.
    via_relay: Mutex<HashSet<SocketAddr>>,
    /// The device's own relay addresses (`stream.cand`): packets to them cross a relay even when
    /// this host has none.
    device_relays: Mutex<HashSet<SocketAddr>>,
    gate: Mutex<Option<Instant>>,
    /// With TURN over TLS: the loopback address the relay's frames come from on the stream socket.
    tls_inbox: Mutex<Option<SocketAddr>>,
    /// Relay setups in progress (UDP or TLS): the stream must outlive them.
    setting_up: std::sync::atomic::AtomicUsize,
    /// Wi-Fi priority for the packets to the device.
    marks: Marks,
    /// The IPv6 socket, once the device asked for that way, and the loopback address its packets
    /// come from on the stream socket.
    six: std::sync::OnceLock<(Six, SocketAddr)>,
    /// The device is reached over it.
    on_six: std::sync::atomic::AtomicBool,
    /// To the thread that sends lost packets again through a relay.
    again: std::sync::OnceLock<std::sync::mpsc::SyncSender<(SocketAddr, Vec<Vec<u8>>)>>,
    timing: Timing,
    /// Called when the relay is lost while the stream runs.
    on_lost: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Someone is getting a relay: see [`Link::opening`].
    opening: std::sync::atomic::AtomicBool,
}

/// The right to open the relay, given back when dropped.
pub struct Opening<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Default for Link {
    fn default() -> Self {
        Link {
            cands: Mutex::default(),
            punch_until: Mutex::default(),
            turn: Mutex::default(),
            via_relay: Mutex::default(),
            device_relays: Mutex::default(),
            gate: Mutex::default(),
            tls_inbox: Mutex::default(),
            setting_up: Default::default(),
            marks: Marks::new(Class::Video),
            six: Default::default(),
            on_six: Default::default(),
            again: Default::default(),
            timing: Timing { every: Duration::from_secs(240), again: Duration::from_secs(5), give_up: Duration::from_secs(60) },
            on_lost: Mutex::default(),
            opening: Default::default(),
        }
    }
}

/// Counts a relay setup in progress for as long as it lives.
struct SettingUp<'a>(&'a std::sync::atomic::AtomicUsize);

impl<'a> SettingUp<'a> {
    fn new(n: &'a std::sync::atomic::AtomicUsize) -> Self {
        n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        SettingUp(n)
    }
}

impl Drop for SettingUp<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Link {
    pub fn new() -> Link {
        Link::default()
    }

    /// Adds phone candidates and (re)starts the punching window of `window`.
    pub fn punch(&self, add: impl IntoIterator<Item = SocketAddr>, window: Duration) {
        let mut c = self.cands.lock().unwrap();
        for a in add {
            if c.len() < MAX_CANDS && !c.contains(&a) {
                c.push(a);
            }
        }
        if !c.is_empty() {
            *self.punch_until.lock().unwrap() = Some(Instant::now() + window);
        }
    }

    /// Still looking for the phone: no authenticated PROBE yet (`peer_known` false) and inside the window.
    pub fn punching(&self, peer_known: bool) -> bool {
        !peer_known && self.punch_until.lock().unwrap().is_some_and(|t| Instant::now() < t)
    }

    /// The device is still offering ways in (a candidate inside the window, even after the first
    /// PROBE) or a relay is being set up: a host must not end the stream for silence yet. A device
    /// whose direct path dies after one PROBE offers its relay a few seconds later.
    pub fn searching(&self) -> bool {
        self.setting_up.load(std::sync::atomic::Ordering::SeqCst) > 0 || self.punch_until.lock().unwrap().is_some_and(|t| Instant::now() < t)
    }

    pub fn cands(&self) -> Vec<SocketAddr> {
        self.cands.lock().unwrap().clone()
    }

    /// Our relay, while it works: one whose TLS connection ended is gone, so another can open.
    pub fn turn(&self) -> Option<Arc<Turn>> {
        self.turn.lock().unwrap().clone().filter(|t| t.alive())
    }

    /// `f` runs, on a thread of its own, when the relay is lost while the stream runs: its
    /// connection ended, it stopped answering, or it no longer takes our credentials.
    pub fn on_lost(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_lost.lock().unwrap() = Some(Arc::new(f));
    }

    /// For the one that gets this stream a relay. None: there is a relay, or someone is at it.
    pub fn opening(&self) -> Option<Opening<'_>> {
        if self.turn().is_some() || self.opening.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        Some(Opening(&self.opening))
    }

    /// Takes `t` out of use. Peers that came in through it are reached directly until they come in
    /// through another.
    fn forget(&self, t: &Arc<Turn>) {
        let mut turn = self.turn.lock().unwrap();
        if turn.as_ref().is_some_and(|now| Arc::ptr_eq(now, t)) {
            *turn = None;
            *self.tls_inbox.lock().unwrap() = None;
            self.via_relay.lock().unwrap().clear();
        }
    }

    pub fn is_relayed(&self, peer: &SocketAddr) -> bool {
        self.via_relay.lock().unwrap().contains(peer)
    }

    /// The device talks to us from `peer` now, over our relay or straight. The same address can come
    /// in both ways, and once it had used the relay it was answered there for good. True when that changed.
    pub fn arrived(&self, peer: SocketAddr, relayed: bool) -> bool {
        let mut via = self.via_relay.lock().unwrap();
        // What comes over IPv6 reaches us through a loopback socket too, but no relay.
        if relayed && peer.is_ipv4() { via.insert(peer) } else { via.remove(&peer) }
    }

    /// `addr` is the device's own relay address (it sends one as `stream.cand`).
    pub fn device_relay(&self, addr: SocketAddr) {
        let mut d = self.device_relays.lock().unwrap();
        if d.len() < MAX_CANDS {
            d.insert(addr);
        }
    }

    /// Packets to `peer` cross a relay, ours or the device's: they keep to [`RELAY_PPS`], and the
    /// bitrate must fit in it.
    pub fn crosses_relay(&self, peer: &SocketAddr) -> bool {
        self.is_relayed(peer) || self.device_relays.lock().unwrap().contains(peer)
    }

    /// Sends a sealed packet to `to`: wrapped for the relay when that peer came in through it.
    pub fn transmit(&self, sock: &UdpSocket, to: SocketAddr, pkt: &[u8]) -> bool {
        if to.is_ipv6() {
            return self.six.get().is_some_and(|(s, _)| s.marks.send(&s.sock, Class::of(pkt), || s.sock.send_to(pkt, to).is_ok()));
        }
        if let (Some(t), SocketAddr::V4(v4)) = (self.turn(), to) {
            if self.is_relayed(&to) {
                self.marks.send(sock, Class::of(pkt), || t.send_raw(sock, &t.wrap(v4, pkt)));
                return true;
            }
        }
        self.marks.send(sock, Class::of(pkt), || sock.send_to(pkt, to).is_ok())
    }

    /// Sends a sealed packet back the way one from `to` came, whichever way the stream goes.
    pub fn answer(&self, sock: &UdpSocket, to: SocketAddr, pkt: &[u8], relayed: bool) -> bool {
        match (self.turn(), to) {
            (Some(t), SocketAddr::V4(v4)) if relayed => {
                t.send_raw(sock, &t.wrap(v4, pkt));
                true
            }
            _ if to.is_ipv6() => self.six.get().is_some_and(|(s, _)| s.sock.send_to(pkt, to).is_ok()),
            _ => sock.send_to(pkt, to).is_ok(),
        }
    }

    /// The device answered from `peer`: the stream goes there from now on.
    pub fn on_path(&self, sock: &UdpSocket, peer: SocketAddr) {
        self.on_six.store(peer.is_ipv6(), std::sync::atomic::Ordering::Relaxed);
        if let Some((s, _)) = self.six.get().filter(|_| peer.is_ipv6()) {
            return s.marks.path(&s.sock, peer, None);
        }
        let relay = self.turn().filter(|_| self.is_relayed(&peer)).map(|t| t.server);
        self.marks.path(sock, peer, relay);
    }

    /// The device's report: of `packets` it should have got since the last one, `loss` ‰ are
    /// missing. Some: what that says about marked packets on this network.
    pub fn on_report(&self, sock: &UdpSocket, packets: u16, loss: u16) -> Option<Change> {
        let packets = packets as u32;
        if let Some((s, _)) = self.six.get().filter(|_| self.on_six.load(std::sync::atomic::Ordering::Relaxed)) {
            return s.marks.report(&s.sock, packets, packets * loss as u32 / 1000);
        }
        self.marks.report(sock, packets, packets * loss as u32 / 1000)
    }

    /// The relay copy of a punching packet: for public candidates not (yet) reached through it.
    pub fn transmit_punch_copy(&self, sock: &UdpSocket, to: SocketAddr, pkt: &[u8]) {
        if let (Some(t), SocketAddr::V4(v4)) = (self.turn(), to) {
            if turn::is_public(&v4) && !self.is_relayed(&to) {
                t.send_raw(sock, &t.wrap(v4, pkt));
            }
        }
    }

    /// Classifies one received datagram. None: a TURN answer, already delivered to the waiting
    /// request. Some((peer, None)): a direct packet from `from`. Some((peer, Some(data))): relayed
    /// data from `peer`.
    pub fn unwrap(&self, from: SocketAddr, pkt: &[u8]) -> Option<(SocketAddr, Option<Vec<u8>>)> {
        if self.six.get().is_some_and(|(_, inbox)| *inbox == from) {
            let (at, data) = pkt.split_first_chunk::<18>()?;
            let ip = <[u8; 16]>::try_from(&at[..16]).ok()?;
            return Some((SocketAddr::new(ip.into(), u16::from_be_bytes([at[16], at[17]])), Some(data.to_vec())));
        }
        match self.turn() {
            Some(t) if from == t.server || Some(from) == *self.tls_inbox.lock().unwrap() => {
                let (peer, data) = t.on_packet(pkt)?;
                Some((SocketAddr::V4(peer), Some(data)))
            }
            _ => Some((from, None)),
        }
    }

    /// The device has no direct way in over IPv4 and offers its IPv6 address: opens ours, once, and
    /// returns what to tell the device. None: this computer has none. What arrives there is handed
    /// to the stream socket from a loopback socket, as with a relay over TLS: the host has one
    /// receive loop, and only the device's few packets come this way.
    pub fn open_six(&self, sock: &UdpSocket, stopped: impl Fn() -> bool + Send + 'static) -> Option<SocketAddr> {
        self.open_six_on(sock, stopped, crate::six::own_address()?)
    }

    fn open_six_on(&self, sock: &UdpSocket, stopped: impl Fn() -> bool + Send + 'static, ip: std::net::Ipv6Addr) -> Option<SocketAddr> {
        if let Some((s, _)) = self.six.get() {
            return Some(s.at);
        }
        let six = Six::on(ip, Class::Video)?;
        let (at, reader) = (six.at, six.sock.try_clone().ok()?);
        let target = SocketAddr::from(([127, 0, 0, 1], sock.local_addr().ok()?.port()));
        let inject = UdpSocket::bind("127.0.0.1:0").ok()?;
        if self.six.set((six, inject.local_addr().ok()?)).is_err() {
            return self.six.get().map(|(s, _)| s.at);
        }
        let _ = reader.set_read_timeout(Some(Duration::from_millis(500)));
        std::thread::spawn(move || {
            let mut b = [0; 2048];
            while !stopped() {
                let Ok((n, SocketAddr::V6(from))) = reader.recv_from(&mut b[18..]) else { continue };
                b[..16].copy_from_slice(&from.ip().octets());
                b[16..18].copy_from_slice(&from.port().to_be_bytes());
                let _ = inject.send_to(&b[..18 + n], target);
            }
        });
        Some(at)
    }

    /// Allocates our own relay (blocking, ~100 ms), permits the phone's candidates and keeps the
    /// allocation alive until `stopped()`. Returns the relayed address to tell the phone.
    /// `sock` is the stream socket; its receive loop must hand the server's answers to
    /// [`Link::unwrap`] while this runs.
    pub fn start_turn(
        self: &Arc<Self>,
        sock: &UdpSocket,
        stopped: impl Fn() -> bool + Send + Sync + 'static,
        server: SocketAddr,
        user: String,
        pass: String,
        diagnostics: Option<fn(&str)>,
    ) -> Option<SocketAddrV4> {
        if self.turn().is_some() {
            return None;
        }
        let _busy = SettingUp::new(&self.setting_up);
        self.allocate_on(sock, Arc::new(stopped), Turn::new(server, user, pass), diagnostics, None)
    }

    /// [`Link::start_turn`] over TLS to `host:port`, for networks that block UDP to the relay
    /// (offices). The relay still reaches the device over UDP; only this host's leg is TCP. Its
    /// frames are handed to the stream socket from a loopback socket, so the receive loop treats
    /// them as the server's.
    #[cfg(feature = "tls")]
    pub fn start_turn_tls(
        self: &Arc<Self>,
        sock: &UdpSocket,
        stopped: impl Fn() -> bool + Send + Sync + 'static,
        host: String,
        port: u16,
        user: String,
        pass: String,
        diagnostics: Option<fn(&str)>,
    ) -> Option<SocketAddrV4> {
        if self.turn().is_some() {
            return None;
        }
        let _busy = SettingUp::new(&self.setting_up);
        let stopped: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(stopped);
        let target = SocketAddr::from(([127, 0, 0, 1], sock.local_addr().ok()?.port()));
        let inject = UdpSocket::bind("127.0.0.1:0").ok()?;
        let inbox = inject.local_addr().ok()?;
        let (tx, rx) = std::sync::mpsc::channel();
        // The relay's answers go straight to the waiting request; only relayed stream packets go
        // through the stream socket's receive loop.
        let slot: Arc<Mutex<std::sync::Weak<Turn>>> = Arc::default();
        let frames = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (slot_in, frames_in) = (slot.clone(), frames.clone());
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                let _ = tx.send(None);
                return;
            };
            rt.block_on(async move {
                let deliver = move |b: &[u8]| {
                    frames_in.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let turn = slot_in.lock().unwrap().upgrade();
                    if turn.is_some_and(|t| t.on_packet(b).is_some()) {
                        let _ = inject.send_to(b, target);
                    }
                };
                match crate::turn_tls::connect(&host, port, deliver).await {
                    Ok((link, addr)) => {
                        let _ = tx.send(Some((link.clone(), addr)));
                        drop(tx);
                        // The connection lives as long as its allocation.
                        while Arc::strong_count(&link) > 1 && crate::turn::Link::alive(&*link) {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                        drop(link);
                    }
                    Err(e) => {
                        if let Some(d) = diagnostics {
                            d(&format!("turn: no TLS connection to the relay: {e}"));
                        }
                        let _ = tx.send(None);
                    }
                }
            });
        });
        let connected = rx.recv_timeout(Duration::from_secs(10));
        drop(rx);
        let Ok(Some((link, server))) = connected else {
            if let Some(d) = diagnostics {
                d("turn: no TLS connection to the relay within 10 s");
            }
            return None;
        };
        if let Some(d) = diagnostics {
            d(&format!("turn: TLS connected to {server}"));
        }
        *self.tls_inbox.lock().unwrap() = Some(inbox);
        let relayed = self.allocate_on(sock, stopped, Turn::new(server, user, pass).with_link(link), diagnostics, Some(slot));
        if relayed.is_none() {
            if let Some(d) = diagnostics {
                d(&format!("turn: {} frames came back over TLS", frames.load(std::sync::atomic::Ordering::Relaxed)));
            }
        }
        relayed
    }

    fn allocate_on(
        self: &Arc<Self>,
        sock: &UdpSocket,
        stopped: Arc<dyn Fn() -> bool + Send + Sync>,
        mut t: Turn,
        diagnostics: Option<fn(&str)>,
        tls_slot: Option<Arc<Mutex<std::sync::Weak<Turn>>>>,
    ) -> Option<SocketAddrV4> {
        if let Some(d) = diagnostics {
            t = t.with_diagnostics(d);
        }
        let t = Arc::new(t);
        let (link, own) = (self.clone(), sock.try_clone().ok()?);
        if let Some(slot) = tls_slot {
            *slot.lock().unwrap() = Arc::downgrade(&t);
        }
        *self.turn.lock().unwrap() = Some(t.clone()); // the receive loop now routes the server's answers to it
        let Some(relayed) = t.allocate(sock) else {
            self.forget(&t);
            if let Some(d) = diagnostics {
                d("turn: allocation failed");
            }
            return None;
        };
        let permitted = t.permit(sock, &v4(&self.cands()));
        if let Some(d) = diagnostics {
            d(&format!("turn: relaying at {relayed}"));
        }
        std::thread::spawn(move || {
            let why = link.keep_relay(&t, &own, &*stopped, permitted);
            link.forget(&t);
            drop(t); // closes a TLS connection
            let Some(why) = why else { return };
            if let Some(d) = diagnostics {
                d(&format!("turn: relay lost: {why}"));
            }
            let f = link.on_lost.lock().unwrap().clone();
            if let Some(f) = f {
                f();
            }
        });
        Some(relayed)
    }

    /// Renews the relay until the stream stops (None) or the relay is lost (why).
    fn keep_relay(&self, t: &Turn, sock: &UdpSocket, stopped: &dyn Fn() -> bool, permitted: bool) -> Option<&'static str> {
        let Timing { every, again, give_up } = self.timing;
        let mut next = Instant::now() + if permitted { every } else { again };
        let mut silent: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_secs(1).min(again));
            if stopped() {
                let _ = t.refresh(sock, 0); // free the allocation now
                return None;
            }
            if !t.alive() {
                return Some("its connection ended");
            }
            if Instant::now() < next {
                continue;
            }
            next = Instant::now() + match t.renew(sock, &v4(&self.cands())) {
                Renewed::Done => {
                    silent = None;
                    every
                }
                Renewed::Unanswered if silent.get_or_insert_with(Instant::now).elapsed() < give_up => again,
                Renewed::Unanswered => return Some("no answer"),
                Renewed::Gone => return Some("it refused to go on"),
            };
        }
    }

    /// Permits one new phone candidate on our relay, if we have one (off the calling thread).
    pub fn permit_in_background(&self, sock: &UdpSocket, a: SocketAddr) {
        if let (Some(t), SocketAddr::V4(v4)) = (self.turn(), a) {
            if let Ok(sock) = sock.try_clone() {
                std::thread::spawn(move || t.permit(&sock, &[v4]));
            }
        }
    }

    /// Sends lost packets again. Through a relay they wait for their slots on a thread of their
    /// own: the caller reads the stream socket, and input and reports waited there for as long as a
    /// lost key frame took to go out again (200 packets: 67 ms).
    pub fn resend(self: &Arc<Self>, sock: &UdpSocket, to: SocketAddr, pkts: Vec<Vec<u8>>) {
        if !self.crosses_relay(&to) {
            for pkt in &pkts {
                self.transmit(sock, to, pkt);
            }
            return;
        }
        let queue = self.again.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::sync_channel::<(SocketAddr, Vec<Vec<u8>>)>(32);
            if let Ok(sock) = sock.try_clone() {
                let link = Arc::downgrade(self); // ends with the link, which holds the sender
                std::thread::spawn(move || {
                    while let Ok((to, pkts)) = rx.recv() {
                        for pkt in &pkts {
                            let Some(link) = link.upgrade() else { return };
                            link.throttle(&to);
                            link.transmit(&sock, to, pkt);
                        }
                    }
                });
            }
            tx
        });
        let _ = queue.try_send((to, pkts)); // full: the device asks again
    }

    /// Blocks until this packet's slot when sending through the relay at [`RELAY_PPS`].
    /// Does nothing for direct peers.
    pub fn throttle(&self, peer: &SocketAddr) {
        if !self.crosses_relay(peer) {
            return;
        }
        let now = Instant::now();
        let slot = {
            let mut g = self.gate.lock().unwrap();
            let slot = g.map_or(now, |n| n.max(now));
            *g = Some(slot + Duration::from_micros(1_000_000 / RELAY_PPS));
            slot
        };
        let wait = slot.saturating_duration_since(now);
        if wait > Duration::from_micros(500) {
            std::thread::sleep(wait);
        }
    }
}

fn v4(c: &[SocketAddr]) -> Vec<SocketAddrV4> {
    c.iter().filter_map(|a| if let SocketAddr::V4(v) = a { Some(*v) } else { None }).collect()
}

/// `stream.ready` candidates in the order every host advertises them: LAN addresses, the
/// router-mapped public one (only when the stream socket is on the `mapped_port` the router maps),
/// then the STUN-reflexive one. Duplicates removed.
pub fn host_cands(lan: &[String], port: u16, mapped_port: u16, public: Option<IpAddr>, reflexive: Option<SocketAddr>) -> Vec<String> {
    let mut v: Vec<String> = lan.iter().map(|ip| format!("{ip}:{port}")).collect();
    v.extend(public.filter(|_| port == mapped_port).map(|ip| SocketAddr::new(ip, port).to_string()));
    v.extend(reflexive.map(|a| a.to_string()));
    let mut seen = HashSet::new();
    v.retain(|c| seen.insert(c.clone()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeServer;
    use crate::turn::{xor_addr, Msg};

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    /// Network: over TLS, the relay answers the allocation (made-up credentials: refused).
    #[cfg(feature = "tls")]
    #[test]
    #[ignore]
    fn tls_relay_answers_the_allocation() {
        static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let sock = UdpSocket::bind("0.0.0.0:0").unwrap();
        let link = Arc::new(Link::new());
        let relayed = link.start_turn_tls(&sock, || false, "turn.cloudflare.com".into(), 443, "nobody".into(), "wrong".into(), Some(|m| SEEN.lock().unwrap().push(m.to_string())));
        let seen = SEEN.lock().unwrap().clone();
        assert!(relayed.is_none(), "made-up credentials");
        assert!(seen.iter().any(|m| m.starts_with("turn: TLS connected")), "{seen:?}");
        assert!(seen.iter().any(|m| m.starts_with("turn: request 0003 failed")), "the relay answered: {seen:?}");
    }

    #[test]
    fn candidates_in_order_without_duplicates() {
        let lan = ["192.168.0.126".to_string(), "10.0.0.2".to_string()];
        let pub_ip = Some(IpAddr::from([203, 0, 113, 7]));
        let refl = Some(sa("203.0.113.7:48998"));
        assert_eq!(host_cands(&lan, 48998, 48998, pub_ip, refl), ["192.168.0.126:48998", "10.0.0.2:48998", "203.0.113.7:48998"]);
        let refl = Some(sa("198.51.100.4:6100"));
        assert_eq!(host_cands(&lan[..1], 50000, 48998, pub_ip, refl), ["192.168.0.126:50000", "198.51.100.4:6100"], "the router maps only one port");
        assert_eq!(host_cands(&[], 5, 5, None, None), Vec::<String>::new());
    }

    #[test]
    fn punch_window_candidates_and_cap() {
        let l = Link::new();
        assert!(!l.punching(false), "nothing to punch yet");
        l.punch([], Duration::from_secs(1));
        assert!(!l.punching(false), "no candidates, no window");
        l.punch([sa("203.0.113.9:1000"), sa("203.0.113.9:1000")], Duration::from_millis(80));
        assert_eq!(l.cands().len(), 1, "deduplicated");
        assert!(l.punching(false));
        assert!(!l.punching(true), "stops at the first authenticated PROBE");
        assert!(l.searching(), "but a stream stays open while the device offers candidates");
        std::thread::sleep(Duration::from_millis(120));
        assert!(!l.punching(false), "window over");
        assert!(!l.searching());
        let busy = SettingUp::new(&l.setting_up);
        assert!(l.searching(), "a relay being set up");
        drop(busy);
        assert!(!l.searching());
        l.punch((1..40).map(|p| sa(&format!("203.0.113.9:{p}"))), Duration::from_secs(1));
        assert_eq!(l.cands().len(), MAX_CANDS);
        assert!(l.punching(false), "a new candidate restarts the window");
    }

    /// Runs the stream socket's receive loop the way a host does: server answers go to the link.
    fn receive_loop(link: Arc<Link>, sock: UdpSocket, stop: Arc<std::sync::atomic::AtomicBool>) {
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
                let _ = link.unwrap(from, &buf[..n]);
            }
        });
    }

    #[test]
    fn stun_reflexive_against_a_fake_server() {
        let server = FakeServer::start();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        assert_eq!(crate::stun::reflexive(&sock, server.addr), Some(sock.local_addr().unwrap()));
        assert_eq!(server.log(), ["binding"]);
    }

    #[test]
    fn relay_allocation_permit_refresh_and_release() {
        let server = FakeServer::start();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let link = Arc::new(Link::new());
        let phone = sa("203.0.113.9:4000");
        link.punch([phone, sa("192.168.1.5:1")], Duration::from_secs(5));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        receive_loop(link.clone(), sock.try_clone().unwrap(), stop.clone());
        let flag = stop.clone();
        let relayed = link.start_turn(&sock, move || flag.load(std::sync::atomic::Ordering::Relaxed), server.addr, "u".into(), "p".into(), None);
        assert_eq!(relayed, Some(FakeServer::RELAYED.parse().unwrap()));
        let log = server.log();
        assert!(log.contains(&"allocate".to_string()), "{log:?}");
        assert!(log.contains(&"permit 203.0.113.9:4000".to_string()), "{log:?}");
        assert!(log.contains(&"bind 203.0.113.9:4000".to_string()), "{log:?}");
        assert!(!log.iter().any(|l| l.contains("192.168")), "private candidates are never permitted: {log:?}");
        assert!(link.start_turn(&sock, || true, server.addr, "u".into(), "p".into(), None).is_none(), "one allocation per stream");

        // a candidate that arrives later is permitted off-thread
        link.permit_in_background(&sock, sa("203.0.113.10:4001"));
        std::thread::sleep(Duration::from_millis(400));
        assert!(server.log().contains(&"permit 203.0.113.10:4001".to_string()), "{:?}", server.log());

        // stopping frees the allocation (refresh with lifetime 0)
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(1600));
        assert!(server.log().contains(&"refresh 0".to_string()), "{:?}", server.log());
    }

    #[test]
    fn a_relay_whose_connection_ended_makes_room_for_another() {
        struct Cable(std::sync::atomic::AtomicBool);
        impl turn::Link for Cable {
            fn send(&self, _: &[u8]) {}
            fn alive(&self) -> bool {
                self.0.load(std::sync::atomic::Ordering::Relaxed)
            }
        }
        let cable = Arc::new(Cable(true.into()));
        let link = Link::new();
        *link.turn.lock().unwrap() = Some(Arc::new(Turn::new(sa("192.0.2.1:443"), "u".into(), "p".into()).with_link(cable.clone())));
        assert!(link.turn().is_some() && link.opening().is_none());
        cable.0.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(link.turn().is_none());
        let first = link.opening();
        assert!(first.is_some() && link.opening().is_none(), "one at a time");
        drop(first);
        assert!(link.opening().is_some());
    }

    /// A relay that says yes to everything (0), nothing at all (1), or no (2). Lists the requests.
    fn moody_relay() -> (SocketAddr, Arc<std::sync::atomic::AtomicU8>, Arc<Mutex<Vec<u16>>>) {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (at, mood, seen) = (s.local_addr().unwrap(), Arc::new(std::sync::atomic::AtomicU8::new(0)), Arc::new(Mutex::new(vec![])));
        let (m, l) = (mood.clone(), seen.clone());
        std::thread::spawn(move || {
            let mut b = [0u8; 2048];
            while let Ok((n, from)) = s.recv_from(&mut b) {
                let Some(q) = Msg::decode(&b[..n]) else { continue };
                l.lock().unwrap().push(q.typ);
                let answer = match (m.load(std::sync::atomic::Ordering::Relaxed), q.get(0x0006).is_some()) {
                    (1, _) => continue,
                    (0, true) => Msg::new(q.typ | 0x0100).add(0x0016, xor_addr("198.51.100.7:5000".parse().unwrap())),
                    (0, false) => Msg::new(q.typ | 0x0110).add(0x0009, [0u8, 0, 4, 1]).add(0x0014, *b"r").add(0x0015, *b"n"),
                    _ => Msg::new(q.typ | 0x0110).add(0x0009, [0u8, 0, 4, 37]),
                };
                let _ = s.send_to(&Msg { txid: q.txid, ..answer }.encode(None), from);
            }
        });
        (at, mood, seen)
    }

    fn eventually(what: &str, f: impl Fn() -> bool) {
        let t0 = Instant::now();
        while !f() {
            assert!(t0.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_renewal_without_an_answer_is_tried_again_and_a_lost_relay_is_replaced() {
        use std::sync::atomic::Ordering::Relaxed;
        let (server, mood, seen) = moody_relay();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let link = Arc::new(Link {
            timing: Timing { every: Duration::from_millis(1_500), again: Duration::from_millis(50), give_up: Duration::from_secs(1) },
            ..Link::default()
        });
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        receive_loop(link.clone(), sock.try_clone().unwrap(), stop.clone());
        let lost = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = lost.clone();
        link.on_lost(move || { n.fetch_add(1, Relaxed); });
        let open = || {
            let ended = stop.clone();
            link.start_turn(&sock, move || ended.load(Relaxed), server, "u".into(), "p".into(), None)
        };
        let peer = sa("203.0.113.9:4000");
        link.punch([peer], Duration::from_secs(5));
        assert!(open().is_some());
        link.arrived(peer, true);

        // One renewal gets no answer to any of its three sends.
        mood.store(1, Relaxed);
        seen.lock().unwrap().clear();
        eventually("a renewal", || seen.lock().unwrap().len() == 3);
        mood.store(0, Relaxed);
        eventually("the next one renews the permission too", || seen.lock().unwrap().contains(&0x0009));
        assert!(link.turn().is_some());

        // The relay no longer knows us.
        mood.store(2, Relaxed);
        eventually("lost", || lost.load(Relaxed) == 1);
        assert!(link.turn().is_none() && !link.is_relayed(&peer));
        assert!(link.opening().is_some(), "another may open");
        mood.store(0, Relaxed);
        assert!(open().is_some());

        // The relay's computer was switched off.
        mood.store(1, Relaxed);
        eventually("given up", || lost.load(Relaxed) == 2);
        assert!(link.turn().is_none());
        stop.store(true, Relaxed);
    }

    #[test]
    fn a_channel_counts_once_the_relay_confirmed_it() {
        use std::sync::atomic::Ordering::Relaxed;
        let (server, mood, _) = moody_relay();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let link = Arc::new(Link::new());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        receive_loop(link.clone(), sock.try_clone().unwrap(), stop.clone());
        let ended = stop.clone();
        link.start_turn(&sock, move || ended.load(Relaxed), server, "u".into(), "p".into(), None).unwrap();
        let (t, peer) = (link.turn().unwrap(), "203.0.113.9:4000".parse().unwrap());
        mood.store(1, Relaxed);
        assert!(!t.permit(&sock, &[peer]));
        assert_eq!(t.wrap(peer, b"x")[0], 0x00, "a Send indication");
        assert_eq!(t.peers(), [peer], "still renewed later");
        mood.store(0, Relaxed);
        assert!(t.permit(&sock, &[peer]));
        assert_eq!(t.wrap(peer, b"x")[0], 0x40, "ChannelData");
        stop.store(true, Relaxed);
    }

    #[test]
    fn failed_allocation_leaves_no_relay() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let dead = UdpSocket::bind("127.0.0.1:0").unwrap(); // nobody answers
        let link = Arc::new(Link::new());
        let r = link.start_turn(&sock, || true, dead.local_addr().unwrap(), "u".into(), "p".into(), None);
        assert_eq!(r, None);
        assert!(link.turn().is_none(), "direct sending continues untouched");
    }

    #[test]
    fn relayed_peers_get_wrapped_replies_and_the_rate_gate() {
        let server = FakeServer::start();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let link = Arc::new(Link::new());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        receive_loop(link.clone(), sock.try_clone().unwrap(), stop.clone());
        let flag = stop.clone();
        link.start_turn(&sock, move || flag.load(std::sync::atomic::Ordering::Relaxed), server.addr, "u".into(), "p".into(), None).unwrap();

        let peer = sa("203.0.113.9:4000");
        let direct = UdpSocket::bind("127.0.0.1:0").unwrap();
        direct.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        // direct before the peer is known to be relayed
        assert!(link.transmit(&sock, direct.local_addr().unwrap(), b"hello"));
        let mut b = [0u8; 64];
        assert_eq!(direct.recv(&mut b).unwrap(), 5);

        // a Data indication from the server: peer address unwrapped, then marked as relayed
        let data = Msg::new(0x0017).add(0x0012, xor_addr(match peer { SocketAddr::V4(v) => v, _ => unreachable!() })).add(0x0013, b"pkt".to_vec()).encode(None);
        let (from, d) = link.unwrap(server.addr, &data).unwrap();
        assert_eq!((from, d.as_deref()), (peer, Some(&b"pkt"[..])));
        assert!(link.arrived(from, true));
        assert!(!link.arrived(from, true), "only the first one is news");
        assert!(link.arrived(from, false) && !link.is_relayed(&from), "it came straight: answered there");
        assert!(!link.arrived(from, false) && link.arrived(from, true));
        assert!(link.unwrap(direct.local_addr().unwrap(), b"x").unwrap().1.is_none(), "other sources are direct");

        // replies to that peer go to the server, as ChannelData (bound by the permit) or a Send indication
        let before = server.log().len();
        link.permit_in_background(&sock, peer);
        // Waits for the server's log instead of fixed sleeps: a busy PC missed 100 ms.
        let wait_for = |what: &dyn Fn(&str) -> bool| {
            let t0 = Instant::now();
            while !server.log()[before..].iter().any(|l| what(l)) && t0.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for(&|l| l.starts_with("bind"));
        assert!(link.transmit(&sock, peer, b"reply"));
        wait_for(&|l| l.starts_with("channeldata 4000") || l == "send");
        let log = server.log();
        assert!(log[before..].iter().any(|l| l.starts_with("channeldata 4000") || l == "send"), "{log:?}");

        // The rate gate must enforce its minimum interval. Scheduler delays may add time.
        let t0 = Instant::now();
        for _ in 0..300 {
            link.throttle(&peer);
        }
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(80), "{took:?}");
        // Direct packets must bypass the gate without reserving any relay slots.
        // Checking its state avoids imposing a wall-clock deadline on the CI scheduler.
        let gate_before = *link.gate.lock().unwrap();
        for _ in 0..300 {
            link.throttle(&sa("203.0.113.99:1"));
        }
        assert_eq!(*link.gate.lock().unwrap(), gate_before);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn resends_through_a_relay_dont_hold_up_the_caller() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let device = UdpSocket::bind("127.0.0.1:0").unwrap();
        device.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let to = device.local_addr().unwrap();
        let link = Arc::new(Link::new());
        link.device_relay(to);
        let t0 = Instant::now();
        link.resend(&sock, to, vec![b"again".to_vec(); 300]);
        let returned = t0.elapsed();
        let mut b = [0u8; 16];
        for _ in 0..300 {
            assert_eq!(device.recv(&mut b).unwrap(), 5);
        }
        assert!(t0.elapsed() >= Duration::from_millis(80), "still at the relay's rate");
        assert!(returned < t0.elapsed() / 2, "{returned:?}");
        // The thread ends with the stream and lets go of its socket.
        let weak = Arc::downgrade(&link);
        drop(link);
        let t0 = Instant::now();
        while weak.upgrade().is_some() && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5)); // the thread is done with the last packet soon
        }
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn punch_copy_only_for_public_candidates_through_a_relay() {
        let server = FakeServer::start();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let link = Arc::new(Link::new());
        link.transmit_punch_copy(&sock, sa("203.0.113.9:1"), b"x");
        std::thread::sleep(Duration::from_millis(60));
        assert!(server.log().is_empty(), "no relay, no copy");
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        receive_loop(link.clone(), sock.try_clone().unwrap(), stop.clone());
        let flag = stop.clone();
        link.start_turn(&sock, move || flag.load(std::sync::atomic::Ordering::Relaxed), server.addr, "u".into(), "p".into(), None).unwrap();
        let n = server.log().len();
        link.transmit_punch_copy(&sock, sa("192.168.1.5:1"), b"x");
        link.transmit_punch_copy(&sock, sa("203.0.113.9:1"), b"x");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(server.log()[n..], ["send".to_string()], "only the public candidate");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn a_device_over_ipv6_is_answered_there_and_counts_as_direct() {
        let Ok(device) = UdpSocket::bind("[::1]:0") else {
            assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "this runner has no IPv6, so nothing was tested");
            return;
        };
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        device.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let link = Link::new();
        let to = device.local_addr().unwrap();
        assert!(!link.transmit(&sock, to, b"early"), "nothing to send it from yet");
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        let at = link.open_six_on(&sock, move || stopping.load(std::sync::atomic::Ordering::Relaxed), "::1".parse().unwrap()).unwrap();
        assert_eq!(link.open_six_on(&sock, || true, "::1".parse().unwrap()), Some(at), "opened once");

        device.send_to(b"hello", at).unwrap();
        let mut b = [0; 2048];
        let (n, from) = sock.recv_from(&mut b).unwrap();
        let (peer, data) = link.unwrap(from, &b[..n]).unwrap();
        assert_eq!((peer, data.as_deref()), (to, Some(&b"hello"[..])));
        link.arrived(peer, data.is_some());
        assert!(!link.crosses_relay(&peer));
        link.on_path(&sock, peer);
        for sent in [link.transmit(&sock, peer, b"one"), link.answer(&sock, peer, b"two", true)] {
            assert!(sent);
            let (_, from) = device.recv_from(&mut b).unwrap();
            assert_eq!(from, at);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
