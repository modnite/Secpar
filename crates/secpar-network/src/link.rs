//! The host side of "connect anywhere" for one PRS stream socket, shared by every desktop host
//! (docs/remote-protocol.md): phone candidates and the punching window, an optional TURN
//! allocation on the same socket, which peers arrive through it, and the relay packet-rate gate.
//! Std only: no platform API, so Windows, Linux and macOS hosts use the same code.

use crate::marks::{Change, Class, Marks};
use crate::turn::{self, Turn};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Packet rate through a TURN relay. Relays drop bursts above their packet-rate limit
/// (Cloudflare: 5-10 kpps per allocation), which keyframes hit.
pub const RELAY_PPS: u64 = 3_000;
/// Phone candidates kept per stream.
pub const MAX_CANDS: usize = 16;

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
    /// To the thread that sends lost packets again through a relay.
    again: std::sync::OnceLock<std::sync::mpsc::SyncSender<(SocketAddr, Vec<Vec<u8>>)>>,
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
            again: Default::default(),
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

    pub fn turn(&self) -> Option<Arc<Turn>> {
        self.turn.lock().unwrap().clone()
    }

    pub fn is_relayed(&self, peer: &SocketAddr) -> bool {
        self.via_relay.lock().unwrap().contains(peer)
    }

    /// Records that `peer` reached us through the relay; true the first time.
    pub fn mark_relayed(&self, peer: SocketAddr) -> bool {
        self.via_relay.lock().unwrap().insert(peer)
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
        if let (Some(t), SocketAddr::V4(v4)) = (self.turn(), to) {
            if self.is_relayed(&to) {
                self.marks.send(sock, Class::of(pkt), || t.send_raw(sock, &t.wrap(v4, pkt)));
                return true;
            }
        }
        self.marks.send(sock, Class::of(pkt), || sock.send_to(pkt, to).is_ok())
    }

    /// The device answered from `peer`: the stream goes there from now on.
    pub fn on_path(&self, sock: &UdpSocket, peer: SocketAddr) {
        let relay = self.turn().filter(|_| self.is_relayed(&peer)).map(|t| t.server);
        self.marks.path(sock, peer, relay);
    }

    /// The device's report: of `packets` it should have got since the last one, `loss` ‰ are
    /// missing. Some: what that says about marked packets on this network.
    pub fn on_report(&self, sock: &UdpSocket, packets: u16, loss: u16) -> Option<Change> {
        let packets = packets as u32;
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
        match self.turn() {
            Some(t) if from == t.server || Some(from) == *self.tls_inbox.lock().unwrap() => {
                let (peer, data) = t.on_packet(pkt)?;
                Some((SocketAddr::V4(peer), Some(data)))
            }
            _ => Some((from, None)),
        }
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
        let keep = stopped.clone();
        // The relay's answers go straight to the waiting request; only relayed stream packets go
        // through the stream socket's receive loop.
        let slot: Arc<Mutex<Option<Arc<Turn>>>> = Arc::default();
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
                    let turn = slot_in.lock().unwrap().clone();
                    if turn.is_some_and(|t| t.on_packet(b).is_some()) {
                        let _ = inject.send_to(b, target);
                    }
                };
                match crate::turn_tls::connect(&host, port, deliver).await {
                    Ok((link, addr)) => {
                        let _ = tx.send(Some((link.clone(), addr)));
                        // The connection lives as long as the stream.
                        while !keep() {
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
        let Ok(Some((link, server))) = rx.recv_timeout(Duration::from_secs(10)) else {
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
            *self.tls_inbox.lock().unwrap() = None;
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
        tls_slot: Option<Arc<Mutex<Option<Arc<Turn>>>>>,
    ) -> Option<SocketAddrV4> {
        if let Some(d) = diagnostics {
            t = t.with_diagnostics(d);
        }
        let t = Arc::new(t);
        if let Some(slot) = tls_slot {
            *slot.lock().unwrap() = Some(t.clone());
        }
        *self.turn.lock().unwrap() = Some(t.clone()); // the receive loop now routes the server's answers to it
        let Some(relayed) = t.allocate(sock) else {
            *self.turn.lock().unwrap() = None;
            if let Some(d) = diagnostics {
                d("turn: allocation failed");
            }
            return None;
        };
        t.permit(sock, &v4(&self.cands()));
        if let Some(d) = diagnostics {
            d(&format!("turn: relaying at {relayed}"));
        }
        let (link, sock) = (self.clone(), sock.try_clone().ok()?);
        std::thread::spawn(move || loop {
            for _ in 0..240 {
                std::thread::sleep(Duration::from_secs(1));
                if stopped() {
                    t.refresh(&sock, 0); // free the allocation now
                    return;
                }
            }
            t.refresh(&sock, 600);
            t.permit(&sock, &v4(&link.cands()));
        });
        Some(relayed)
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
        assert!(link.mark_relayed(from));
        assert!(!link.mark_relayed(from), "only the first one is news");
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
}
