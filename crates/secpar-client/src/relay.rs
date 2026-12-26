//! This device's own relay (TURN) for one stream: credentials ahead of time, UDP and TLS tried
//! side by side, and the way back to a direct path once one answers.

use crate::session::GuestTurn;
use secpar_network::turn::{Renewed, Turn};
use crate::control::Computer;
use serde_json::Value;
use std::collections::HashMap;
use std::net::{SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// How long a direct path gets, after the computer answered from outside this network, before the
/// relay opens beside it.
pub const REMOTE_WAIT: Duration = Duration::from_millis(700);
/// The same when the computer was reached on this network: the direct path all but always works.
pub const LOCAL_WAIT: Duration = Duration::from_secs(3);
/// UDP's lead over TLS on the way to the relay.
const TLS_AFTER: Duration = Duration::from_millis(300);
/// Credentials last six hours and the service hands out ones up to four hours old.
const KEEP_CREDS: Duration = Duration::from_secs(60 * 60);
/// Permissions on the relay last five minutes.
const RENEW: Duration = Duration::from_secs(200);
/// After a renewal without an answer: the next one in 200 s would be too late.
const RENEW_AGAIN: Duration = Duration::from_secs(5);
/// A relay without an answer for this long is given up.
const GIVE_UP: Duration = Duration::from_secs(60);

/// The relay's address over UDP, and over TLS for networks that block UDP.
#[derive(Clone)]
pub struct TurnCreds {
    udp: Option<SocketAddr>,
    tls: Option<(String, u16)>,
    user: String,
    pass: String,
}

/// The account's relay credentials as the stream uses them: UDP to the server, and the same
/// server over TLS on 443 for networks that block UDP.
async fn guest_credentials(t: &GuestTurn) -> Option<TurnCreds> {
    let host = t.server.rsplit_once(':').map(|(h, _)| h.to_string())?;
    let udp = tokio::net::lookup_host(t.server.as_str()).await.ok()?.find(SocketAddr::is_ipv4);
    // A community relay has no TLS, only Secpar's behind it does.
    let tls = t.fallback.is_none().then_some((host, 443));
    Some(TurnCreds { udp, tls, user: t.user.clone(), pass: t.pass.clone() })
}

async fn turn_credentials(computer: &Computer) -> Option<TurnCreds> {
    let r = computer.relay.as_ref()?;
    let url = r
        .signed_url(&computer.id, crate::session::now_s(), "turn")
        .ok()?
        .replacen("wss://", "https://", 1);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
        .ok()?;
    let body: Value = client
        .post(url)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let ice = &body["iceServers"];
    let servers: Vec<_> = ice
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_else(|| vec![ice]);
    for server in servers {
        let (Some(user), Some(pass)) = (server["username"].as_str(), server["credential"].as_str())
        else {
            continue;
        };
        let urls: Vec<_> = server["urls"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_else(|| server["urls"].as_str().into_iter().collect());
        let mut creds = TurnCreds { udp: None, tls: None, user: user.into(), pass: pass.into() };
        for u in &urls {
            if let Some(rest) = u.strip_prefix("turns:") {
                let hp = rest.split('?').next().unwrap_or("");
                let (host, port) = hp.rsplit_once(':').map(|(h, p)| (h, p.parse().unwrap_or(5349))).unwrap_or((hp, 5349));
                // Port 443 gets through the most firewalls.
                if creds.tls.as_ref().is_none_or(|(_, p)| *p != 443) {
                    creds.tls = Some((host.to_string(), port));
                }
                continue;
            }
            if creds.udp.is_some() || !u.starts_with("turn:") || u.contains("transport=tcp") {
                continue;
            }
            let Some(hp) = u.trim_start_matches("turn:").split('?').next() else { continue };
            let hp = if hp.contains(':') { hp.to_string() } else { format!("{hp}:3478") };
            if let Ok(mut addrs) = tokio::net::lookup_host(hp).await {
                creds.udp = addrs.find(SocketAddr::is_ipv4);
            }
        }
        if creds.udp.is_some() || creds.tls.is_some() {
            return Some(creds);
        }
    }
    None
}

static KEPT: Mutex<Option<HashMap<String, (Instant, TurnCreds)>>> = Mutex::new(None);

/// Relay credentials: the account's for a friend's computer, else the ones kept for this
/// computer or fresh ones. `fresh` skips the kept ones, and for a friend's computer takes Secpar's
/// relay instead of the community one.
pub async fn credentials(computer: &Computer, guest: Option<&GuestTurn>, fresh: bool) -> Option<TurnCreds> {
    if let Some(t) = guest {
        return guest_credentials(if fresh { t.fallback.as_deref()? } else { t }).await;
    }
    if !fresh {
        let kept = KEPT.lock().unwrap().as_ref().and_then(|k| k.get(&computer.id).cloned());
        if let Some((_, creds)) = kept.filter(|(at, _)| at.elapsed() < KEEP_CREDS) {
            return Some(creds);
        }
    }
    let creds = turn_credentials(computer).await?;
    KEPT.lock().unwrap().get_or_insert_default().insert(computer.id.clone(), (Instant::now(), creds.clone()));
    Some(creds)
}

/// What the stream's receive loop reads the current relay from.
pub type Slot = Arc<Mutex<Option<Arc<Turn>>>>;

/// Opens the relay over UDP and, 300 ms behind, over TLS on 443 for networks that block UDP. The
/// first to allocate goes in `slot`. `deliver` takes relayed packets that arrive over TLS. When the
/// relay is lost later on, `slot` is emptied and `lost` runs, unless `slot` was emptied before.
pub async fn open(
    creds: TurnCreds,
    socket: Arc<UdpSocket>,
    slot: Slot,
    peers: Vec<SocketAddrV4>,
    live: Arc<AtomicBool>,
    deliver: impl Fn(SocketAddrV4, Vec<u8>) + Send + 'static,
    lost: impl FnOnce() + Send + 'static,
) -> Option<SocketAddrV4> {
    let udp = async {
        let t = Arc::new(Turn::new(creds.udp?, creds.user.clone(), creds.pass.clone()));
        *slot.lock().unwrap() = Some(t.clone());
        allocate(t, socket.clone()).await
    };
    let tls = async {
        let (host, port) = creds.tls.clone()?;
        if creds.udp.is_some() {
            tokio::time::sleep(TLS_AFTER).await;
        }
        // Weak: the connection must close with its Turn, and this callback lives in its reader.
        let own: Arc<OnceLock<Weak<Turn>>> = Arc::default();
        let to = own.clone();
        let frames = move |b: &[u8]| {
            if let Some((peer, data)) = to.get().and_then(Weak::upgrade).and_then(|t| t.on_packet(b)) {
                deliver(peer, data);
            }
        };
        let (link, addr) = crate::turn_tls::connect(&host, port, frames).await.ok()?;
        let t = Arc::new(Turn::new(addr, creds.user.clone(), creds.pass.clone()).with_link(link));
        let _ = own.set(Arc::downgrade(&t));
        allocate(t, socket.clone()).await
    };
    let won = {
        tokio::pin!(udp, tls);
        tokio::select! {
            r = &mut udp => if r.is_some() { r } else { tls.await },
            r = &mut tls => if r.is_some() { r } else { udp.await },
        }
    };
    let Some((turn, relayed)) = won else {
        *slot.lock().unwrap() = None;
        return None;
    };
    *slot.lock().unwrap() = Some(turn.clone());
    tokio::spawn(async move {
        let (t, s) = (turn.clone(), socket.clone());
        let permitted = tokio::task::spawn_blocking(move || t.permit(&s, &peers)).await.unwrap_or(false);
        if keep(&turn, &socket, &live, permitted).await {
            let mut now = slot.lock().unwrap();
            // Another one, or none: the stream let go of this one itself.
            if !now.as_ref().is_some_and(|t| Arc::ptr_eq(t, &turn)) {
                return;
            }
            *now = None;
            drop(now);
            lost();
        }
    });
    Some(relayed)
}

/// Renews the relay until the stream ends (false) or the relay is lost (true).
async fn keep(turn: &Arc<Turn>, socket: &Arc<UdpSocket>, live: &AtomicBool, permitted: bool) -> bool {
    let mut next = Instant::now() + if permitted { RENEW } else { RENEW_AGAIN };
    let mut silent: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if !live.load(Ordering::Relaxed) {
            return false;
        }
        if !turn.alive() {
            return true;
        }
        if Instant::now() < next {
            continue;
        }
        let (t, s) = (turn.clone(), socket.clone());
        next = Instant::now() + match tokio::task::spawn_blocking(move || t.renew(&s, &[])).await {
            Ok(Renewed::Done) => {
                silent = None;
                RENEW
            }
            Ok(Renewed::Unanswered) if silent.get_or_insert_with(Instant::now).elapsed() < GIVE_UP => RENEW_AGAIN,
            _ => return true,
        };
    }
}

async fn allocate(t: Arc<Turn>, socket: Arc<UdpSocket>) -> Option<(Arc<Turn>, SocketAddrV4)> {
    tokio::task::spawn_blocking(move || t.allocate(&socket).map(|a| (t, a))).await.ok().flatten()
}

/// Round trips to each of the computer's own addresses while the stream runs through a relay.
#[derive(Default)]
pub struct DirectTimes {
    seen: HashMap<SocketAddr, (Vec<u16>, bool)>,
    silent: u32,
}

impl DirectTimes {
    /// A new round of tests goes out: an address that missed the last one starts over.
    pub fn round(&mut self) {
        self.seen.retain(|_, (_, answered)| std::mem::take(answered));
        self.silent = if self.seen.is_empty() { self.silent + 1 } else { 0 };
    }
    pub fn answer(&mut self, from: SocketAddr, ms: u16) {
        let (times, answered) = self.seen.entry(from).or_default();
        *answered = true;
        if times.len() == 5 {
            times.remove(0);
        }
        times.push(ms);
    }
    /// Every second, then every five once ten rounds went unanswered.
    pub fn every(&self) -> Duration {
        Duration::from_secs(if self.silent > 10 { 5 } else { 1 })
    }
    /// The quickest address that answered three rounds in a row and isn't clearly slower than
    /// the relay: a direct path has none of the relay's limits, so about as quick is enough.
    pub fn good(&self, relay_ms: u16) -> Option<SocketAddr> {
        let limit = (relay_ms as u32 * 13 / 10).max(relay_ms as u32 + 15);
        self.seen
            .iter()
            .filter(|(_, (times, _))| times.len() >= 3)
            .map(|(a, (times, _))| {
                let mut t = times.clone();
                t.sort_unstable();
                (t[t.len() / 2], *a)
            })
            .min()
            .filter(|(ms, _)| *ms as u32 <= limit)
            .map(|(_, a)| a)
    }
}

/// One relayed way to the computer: an address of its own through our relay in that slot, or its
/// relay's address (None).
pub type Way = (SocketAddr, Option<usize>);

/// Round trips over the other relayed ways while a stream runs through a relay. The first that
/// answered got the stream, and each end had picked its relay by its own half of the way.
#[derive(Default)]
pub struct WayTimes {
    seen: HashMap<Way, (Vec<u16>, bool)>,
    rounds: u32,
}

/// How much shorter another relayed way must be, in ms.
pub const SHORTER: u16 = 15;

impl WayTimes {
    /// A new round of tests goes out: a way that missed the last one starts over.
    pub fn round(&mut self) {
        self.seen.retain(|_, (_, answered)| std::mem::take(answered));
        self.rounds += 1;
    }
    pub fn answer(&mut self, way: Way, ms: u16) {
        let (times, answered) = self.seen.entry(way).or_default();
        *answered = true;
        if times.len() == 5 {
            times.remove(0);
        }
        times.push(ms);
    }
    /// Every second at first, then every five.
    pub fn every(&self) -> Duration {
        Duration::from_secs(if self.rounds > 15 { 5 } else { 1 })
    }
    /// More rounds a second apart, for a way that has just opened.
    pub fn again(&mut self) {
        self.rounds = 0;
    }
    /// The shortest way by the middle of five round trips, when it saves [`SHORTER`].
    pub fn better(&self, current_ms: u16) -> Option<Way> {
        self.seen
            .iter()
            .filter(|(_, (times, _))| times.len() == 5)
            .map(|(w, (times, _))| {
                let mut t = times.clone();
                t.sort_unstable();
                (t[2], *w)
            })
            .min()
            .filter(|(ms, _)| ms + SHORTER <= current_ms)
            .map(|(_, w)| w)
    }
}

/// The community relay with the shortest whole way, from our round trips and the computer's, when
/// that is clearly shorter than the stream's `current_ms` now.
pub fn nearer<'a>(near: &'a [(GuestTurn, u16)], host: &[(String, u16)], current_ms: u16) -> Option<&'a GuestTurn> {
    near.iter()
        .filter_map(|(t, ms)| Some((ms.saturating_add(host.iter().find(|(a, _)| *a == t.server)?.1), t)))
        .min_by_key(|(ms, _)| *ms)
        .filter(|(ms, _)| ms.saturating_add(SHORTER) <= current_ms)
        .map(|(_, t)| t)
}

impl GuestTurn {
    /// To open a community relay beside the one in use: over UDP only.
    pub fn community(&self) -> Option<TurnCreds> {
        Some(TurnCreds { udp: Some(self.server.parse().ok()?), tls: None, user: self.user.clone(), pass: self.pass.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relayed_stream_takes_the_way_that_is_shorter_as_a_whole() {
        let (own, theirs): (Way, Way) = (("192.0.2.1:47800".parse().unwrap(), Some(0)), ("198.51.100.7:5000".parse().unwrap(), None));
        let mut w = WayTimes::default();
        for i in 0..5 {
            w.round();
            w.answer(own, 80);
            w.answer(theirs, 60);
            assert_eq!(w.better(75), (i == 4).then_some(theirs), "five round trips first");
        }
        assert_eq!(w.better(74), None, "14 ms is not worth a move");
        w.round();
        w.round();
        assert_eq!(w.better(500), None, "it stopped answering");
    }

    #[test]
    fn a_volunteer_between_both_ends_beats_the_one_nearest_to_either() {
        let t = |server: &str| GuestTurn { server: server.into(), user: "u".into(), pass: "p".into(), fallback: None, near: vec![] };
        let near = [(t("192.0.2.1:3478"), 5), (t("192.0.2.2:3478"), 30), (t("192.0.2.3:3478"), 1)];
        let host = [("192.0.2.1:3478".to_string(), 90), ("192.0.2.2:3478".to_string(), 30)];
        assert_eq!(nearer(&near, &host, 95).unwrap().server, "192.0.2.2:3478");
        assert!(nearer(&near, &host, 74).is_none());
        assert!(nearer(&near, &[], 300).is_none(), "the computer's times are missing");
    }

    #[test]
    fn direct_returns_after_three_answers_in_a_row_unless_clearly_slower() {
        let (a, b): (SocketAddr, SocketAddr) = ("192.0.2.1:47800".parse().unwrap(), "192.0.2.2:47800".parse().unwrap());
        let mut d = DirectTimes::default();
        for _ in 0..2 {
            d.round();
            d.answer(a, 50);
        }
        assert_eq!(d.good(50), None, "two are not enough");
        d.round();
        d.answer(a, 50);
        assert_eq!(d.good(50), Some(a));
        assert_eq!(d.good(35), Some(a), "15 ms slower still beats the relay's limits");
        assert_eq!(d.good(30), None);
        for _ in 0..3 {
            d.round();
            d.answer(a, 50);
            d.answer(b, 20);
        }
        assert_eq!(d.good(50), Some(b), "the quicker address");
        d.round(); // nothing answers this one
        d.round();
        assert_eq!(d.good(50), None);
    }

    #[test]
    fn a_blocked_direct_path_is_tried_less_often() {
        let mut d = DirectTimes::default();
        for _ in 0..12 {
            d.round();
        }
        assert_eq!(d.every(), Duration::from_secs(5));
        d.answer("192.0.2.1:47800".parse().unwrap(), 9);
        d.round();
        assert_eq!(d.every(), Duration::from_secs(1));
    }

    /// A TURN server on this machine: 401, then success. `slow` leaves requests unanswered.
    fn server(answers: bool) -> SocketAddr {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = s.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut b = [0; 2048];
            while let Ok((n, from)) = s.recv_from(&mut b) {
                let (Some(m), true) = (secpar_network::turn::Msg::decode(&b[..n]), answers) else { continue };
                let mut r = secpar_network::turn::Msg::new(if m.get(0x0006).is_some() { m.typ | 0x0100 } else { m.typ | 0x0110 });
                r.txid = m.txid;
                r = if m.get(0x0006).is_some() {
                    r.add(0x0016, secpar_network::turn::xor_addr("198.51.100.7:5000".parse().unwrap()))
                } else {
                    r.add(0x0009, [0u8, 0, 4, 1]).add(0x0014, *b"r").add(0x0015, *b"n")
                };
                let _ = s.send_to(&r.encode(None), from);
            }
        });
        at
    }

    async fn try_udp(answers: bool) -> (Option<SocketAddrV4>, bool, Duration) {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let slot: Slot = Arc::default();
        let live = Arc::new(AtomicBool::new(true));
        let (s, t, l) = (socket.clone(), slot.clone(), live.clone());
        socket.set_read_timeout(Some(Duration::from_millis(30))).unwrap();
        std::thread::spawn(move || {
            let mut b = [0; 2048];
            while l.load(Ordering::Relaxed) {
                let Ok((n, _)) = s.recv_from(&mut b) else { continue };
                if let Some(t) = t.lock().unwrap().clone() {
                    t.on_packet(&b[..n]);
                }
            }
        });
        let creds = TurnCreds { udp: Some(server(answers)), tls: None, user: "u".into(), pass: "p".into() };
        let began = Instant::now();
        let got = open(creds, socket, slot.clone(), vec![], live.clone(), |_, _| {}, || {}).await;
        live.store(false, Ordering::Relaxed);
        let kept = slot.lock().unwrap().is_some();
        (got, kept, began.elapsed())
    }

    #[tokio::test]
    async fn a_community_relay_leaves_secpar_s_behind_it_for_the_second_try() {
        let t = |server: &str, fallback| GuestTurn { server: server.into(), user: "u".into(), pass: "p".into(), fallback, near: vec![] };
        let secpar = t("192.0.2.1:3478", None);
        let both = t("192.0.2.9:3478", Some(Box::new(secpar.clone())));
        let first = guest_credentials(&both).await.unwrap();
        assert_eq!((first.udp, first.tls), (Some("192.0.2.9:3478".parse().unwrap()), None), "no TLS to a community relay");
        let second = guest_credentials(both.fallback.as_deref().unwrap()).await.unwrap();
        assert_eq!((second.udp, second.tls), (Some("192.0.2.1:3478".parse().unwrap()), Some(("192.0.2.1".into(), 443))));
    }

    /// The relay connection's end, as a TLS connection has one.
    struct Cable(AtomicBool);
    impl secpar_network::turn::Link for Cable {
        fn send(&self, _: &[u8]) {}
        fn alive(&self) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[tokio::test]
    async fn a_relay_whose_connection_ended_is_lost_and_one_of_an_ended_stream_is_not() {
        let cable = Arc::new(Cable(AtomicBool::new(true)));
        let turn = Arc::new(Turn::new("192.0.2.1:443".parse().unwrap(), "u".into(), "p".into()).with_link(cable.clone()));
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let live = AtomicBool::new(true);
        assert!(tokio::time::timeout(Duration::from_millis(1_200), keep(&turn, &socket, &live, true)).await.is_err(), "it works");
        cable.0.store(false, Ordering::Relaxed);
        assert!(keep(&turn, &socket, &live, true).await);
        live.store(false, Ordering::Relaxed);
        assert!(!keep(&turn, &socket, &live, true).await);
    }

    #[tokio::test]
    async fn the_relay_opens_over_udp_and_leaves_nothing_behind_when_it_fails() {
        let (got, kept, took) = try_udp(true).await;
        assert_eq!(got, Some("198.51.100.7:5000".parse().unwrap()));
        assert!(kept && took < Duration::from_secs(1), "{took:?}");
        let (got, kept, _) = try_udp(false).await;
        assert!(got.is_none() && !kept);
    }
}
