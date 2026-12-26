//! The host's TURN credentials from the rendezvous Worker (`POST /v1/turn?role=host`,
//! docs/remote-protocol.md), the same for every desktop host.

use secpar_network::link::Link;
use std::net::{SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

/// A UDP TURN server with the long-term credentials to use on it.
#[derive(Clone, PartialEq)]
pub struct TurnServer {
    pub addr: SocketAddr,
    pub user: String,
    pub pass: String,
    /// The same relay over TLS (host name and port), for networks that block UDP to it.
    pub tls: Option<(String, u16)>,
    /// The relay to use when this one gives no allocation: Secpar's, behind a community relay.
    pub fallback: Option<Box<TurnServer>>,
}

impl std::fmt::Debug for TurnServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TurnServer({})", self.addr) // never the credentials
    }
}

/// `https://...` base of a `wss://`/`ws://` Worker URL.
pub fn http_base(url: &str) -> String {
    url.replacen("wss://", "https://", 1).replacen("ws://", "http://", 1)
}

/// `<base>/v1/turn?role=host&pc=..&ts=..&sig=..`; `sig_hex` is the host signature for `pc`/`ts`
/// (`secpar_network::relay_auth::host_signature`, hex).
pub fn turn_url(base: &str, pc: &str, ts: u64, sig_hex: &str) -> String {
    format!("{}/v1/turn?role=host&pc={pc}&ts={ts}&sig={sig_hex}", http_base(base))
}

/// The first UDP `turn:` server in the Worker's `iceServers` reply.
pub fn parse_turn_reply(body: &serde_json::Value) -> Option<TurnServer> {
    let ice = &body["iceServers"];
    let servers: Vec<&serde_json::Value> = ice.as_array().map(|a| a.iter().collect()).unwrap_or_else(|| vec![ice]);
    let urls_of = |s: &serde_json::Value| -> Vec<String> {
        match &s["urls"] {
            serde_json::Value::Array(a) => a.iter().filter_map(|u| u.as_str().map(str::to_string)).collect(),
            u => u.as_str().map(str::to_string).into_iter().collect(),
        }
    };
    // `turns:host:port`, preferring 443 (the port offices leave open); else the UDP server's name on 443.
    let mut tls: Option<(String, u16)> = None;
    for u in servers.iter().flat_map(|s| urls_of(s)) {
        let Some(rest) = u.strip_prefix("turns:") else { continue };
        let hp = rest.split('?').next().unwrap_or_default();
        let (host, port) = match hp.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().unwrap_or(443)),
            None => (hp.to_string(), 443),
        };
        if !host.is_empty() && (tls.is_none() || port == 443) {
            tls = Some((host, port));
        }
    }
    for s in servers {
        let (Some(user), Some(pass)) = (s["username"].as_str(), s["credential"].as_str()) else { continue };
        let urls: Vec<&str> = match &s["urls"] {
            serde_json::Value::Array(a) => a.iter().filter_map(|u| u.as_str()).collect(),
            u => u.as_str().into_iter().collect(),
        };
        for u in urls {
            if !u.starts_with("turn:") || (u.contains("transport=") && !u.contains("transport=udp")) {
                continue;
            }
            let hp = u.trim_start_matches("turn:").split('?').next()?;
            let name = hp.split(':').next().unwrap_or_default();
            let hp = if hp.contains(':') { hp.to_string() } else { format!("{hp}:3478") };
            if let Some(addr) = hp.to_socket_addrs().ok()?.find(|a| a.is_ipv4()) {
                let tls = tls.or_else(|| (name.parse::<std::net::IpAddr>().is_err() && !name.is_empty()).then(|| (name.to_string(), 443)));
                return Some(TurnServer { addr, user: user.to_string(), pass: pass.to_string(), tls, fallback: None });
            }
        }
    }
    None
}

/// Fetches the credentials. Err is a message safe to log (no credentials, no URL).
pub async fn fetch_turn(url: &str) -> Result<TurnServer, String> {
    let r = reqwest::Client::new().post(url).timeout(Duration::from_secs(5)).send().await.map_err(|e| format!("credentials request failed: {}", e.without_url()))?;
    if !r.status().is_success() {
        return Err(format!("credentials refused ({})", r.status()));
    }
    let body: serde_json::Value = r.json().await.map_err(|e| format!("bad credentials reply: {}", e.without_url()))?;
    parse_turn_reply(&body).ok_or_else(|| "no UDP TURN server in the reply".to_string())
}

/// [`fetch_turn`] for callers on a plain thread (never on an async worker thread), then the
/// relay to use: Secpar's, or a community relay that answers about as fast.
pub fn fetch_turn_blocking(url: &str) -> Result<TurnServer, String> {
    let secpar = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(fetch_turn(url));
    nearest(secpar, community())
}

static COMMUNITY: std::sync::Mutex<Vec<TurnServer>> = std::sync::Mutex::new(Vec::new());

/// Community relays near this computer, as its account server last listed them.
pub fn set_community(relays: Vec<TurnServer>) {
    *COMMUNITY.lock().unwrap() = relays;
}
pub fn community() -> Vec<TurnServer> {
    COMMUNITY.lock().unwrap().clone()
}

/// Round trips to the community relays that answered [`nearest`] last, in ms.
static TIMES: std::sync::Mutex<Vec<(String, u16)>> = std::sync::Mutex::new(Vec::new());
pub fn times() -> Vec<(String, u16)> {
    TIMES.lock().unwrap().clone()
}

/// The account server's `{"relays":[{"server":"ip:port","username":..,"credential":..}]}`.
pub fn parse_community(body: &serde_json::Value) -> Vec<TurnServer> {
    let Some(list) = body["relays"].as_array() else { return vec![] };
    list.iter()
        .take(8)
        .filter_map(|r| {
            let addr: SocketAddr = r["server"].as_str()?.parse().ok()?;
            let text = |k: &str| r[k].as_str().filter(|s| !s.is_empty() && s.len() <= 512).map(str::to_string);
            addr.is_ipv4().then(|| Some(TurnServer { addr, user: text("username")?, pass: text("credential")?, tls: None, fallback: None }))?
        })
        .collect()
}

/// Pings Secpar's relay and the community ones and keeps the one [`secpar_network::relay_pick`]
/// picks. A community relay keeps Secpar's behind it: it can fill up or stop at any moment.
pub fn nearest(secpar: Result<TurnServer, String>, community: Vec<TurnServer>) -> Result<TurnServer, String> {
    if community.is_empty() {
        return secpar;
    }
    let mut all: Vec<(TurnServer, bool)> = community.into_iter().map(|t| (t, true)).collect();
    if let Ok(s) = &secpar {
        all.insert(0, (s.clone(), false));
    }
    let candidates: Vec<(SocketAddr, bool)> = all.iter().map(|(t, c)| (t.addr, *c)).collect();
    let (picked, times) = secpar_network::relay_pick::pick_timed(&candidates, Duration::from_millis(600));
    *TIMES.lock().unwrap() = candidates.iter().zip(times).filter(|((_, community), _)| *community)
        .filter_map(|((a, _), t)| Some((a.to_string(), t?.as_millis().min(u16::MAX as u128) as u16))).collect();
    match picked {
        Some(i) => {
            let (mut t, community) = all.swap_remove(i);
            t.fallback = secpar.ok().filter(|_| community).map(Box::new);
            Ok(t)
        }
        None => secpar,
    }
}

/// What a stream needs to get itself a relay.
#[derive(Clone)]
pub struct Needs {
    /// The stream ended.
    pub stopped: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Credentials, fresh each time.
    pub server: Arc<dyn Fn() -> Option<TurnServer> + Send + Sync>,
    /// Tells the device the relayed address.
    pub tell: Arc<dyn Fn(SocketAddrV4) + Send + Sync>,
    pub note: fn(&str),
}

/// Waits before each try to replace a relay that was lost.
const REPLACE: [Duration; 5] = [Duration::ZERO, Duration::from_secs(5), Duration::from_secs(15), Duration::from_secs(30), Duration::from_secs(60)];

/// Gets the stream on `sock` a relay unless it has one, and another whenever that one is lost.
/// Blocks for as long as the first takes. `needs` must not keep the stream alive.
pub fn open(link: &Arc<Link>, sock: &UdpSocket, needs: Needs) {
    if let Ok(own) = sock.try_clone() {
        let (weak, needs) = (Arc::downgrade(link), needs.clone());
        link.on_lost(move || {
            for wait in REPLACE {
                for _ in 0..wait.as_secs() {
                    std::thread::sleep(Duration::from_secs(1));
                    if (needs.stopped)() {
                        return;
                    }
                }
                let Some(link) = weak.upgrade().filter(|l| l.turn().is_none() && !(needs.stopped)()) else { return };
                if open_once(&link, &own, &needs) {
                    return;
                }
            }
        });
    }
    open_once(link, sock, &needs);
}

/// True unless no relay took us.
fn open_once(link: &Arc<Link>, sock: &UdpSocket, needs: &Needs) -> bool {
    let Some(_opening) = link.opening() else { return true };
    // Each step is logged: a network can stop the relay at any of them.
    let mut next = (needs.server)().map(Box::new);
    if next.is_none() {
        (needs.note)("turn: no relay credentials for this computer");
    }
    while let Some(t) = next {
        let stopped = needs.stopped.clone();
        let mut relayed = link.start_turn(sock, move || stopped(), t.addr, t.user.clone(), t.pass.clone(), Some(needs.note));
        if let (None, Some((host, port))) = (relayed, t.tls) {
            // Offices often block UDP to the relay but leave TLS on 443 open.
            (needs.note)(&format!("turn: no allocation from {} over UDP; trying TLS", t.addr));
            let stopped = needs.stopped.clone();
            relayed = link.start_turn_tls(sock, move || stopped(), host, port, t.user, t.pass, Some(needs.note));
        }
        if let Some(r) = relayed {
            (needs.note)(&format!("turn: relayed at {r}, sent to the device"));
            (needs.tell)(r);
            return true;
        }
        next = t.fallback;
        (needs.note)(if next.is_some() { "turn: no allocation from the community relay; trying Secpar's" } else { "turn: no allocation" });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn url_matches_the_worker_contract() {
        assert_eq!(turn_url("wss://w.example", "pc1", 7, "ab"), "https://w.example/v1/turn?role=host&pc=pc1&ts=7&sig=ab");
        assert_eq!(http_base("ws://127.0.0.1:1"), "http://127.0.0.1:1");
    }

    #[test]
    fn picks_the_first_udp_turn_url() {
        let reply = json!({"iceServers":[{"urls":["stun:1.2.3.4:3478","turn:127.0.0.1:3478?transport=tcp","turn:127.0.0.1:53?transport=udp","turn:127.0.0.1:3478"],"username":"u","credential":"c"}]});
        let s = parse_turn_reply(&reply).unwrap();
        assert_eq!((s.addr, s.user.as_str(), s.pass.as_str()), ("127.0.0.1:53".parse().unwrap(), "u", "c"));
        assert_eq!(format!("{s:?}"), "TurnServer(127.0.0.1:53)", "Debug never shows credentials");
        // a single object instead of a list, and the default port
        let cloudflare = json!({"iceServers":[{"urls":["turn:127.0.0.1:3478?transport=udp","turns:turn.cloudflare.com:5349?transport=tcp","turns:turn.cloudflare.com:443?transport=tcp"],"username":"u","credential":"c"}]});
        assert_eq!(parse_turn_reply(&cloudflare).unwrap().tls, Some(("turn.cloudflare.com".to_string(), 443)), "TLS on 443 for offices");
        let single = json!({"iceServers":{"urls":"turn:127.0.0.1","username":"u","credential":"c"}});
        assert_eq!(parse_turn_reply(&single).unwrap().addr, "127.0.0.1:3478".parse().unwrap());
        assert!(parse_turn_reply(&json!({"iceServers":[{"urls":["stun:x:1"],"username":"u","credential":"c"}]})).is_none());
        assert!(parse_turn_reply(&json!({"iceServers":[{"urls":["turn:127.0.0.1"]}]})).is_none(), "no credentials");
        assert!(parse_turn_reply(&json!({})).is_none());
    }

    #[tokio::test]
    async fn fetches_from_a_fake_worker() {
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/v1/turn")).and(query_param("role", "host")).and(query_param("pc", "pc1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"iceServers":[{"urls":["turn:127.0.0.1:3478?transport=udp"],"username":"u","credential":"c"}]})))
            .mount(&server).await;
        let url = turn_url(&server.uri(), "pc1", 1, "sig");
        assert_eq!(fetch_turn(&url).await.unwrap().addr, "127.0.0.1:3478".parse().unwrap());
        let bad = turn_url(&server.uri(), "other", 1, "sig");
        assert!(fetch_turn(&bad).await.unwrap_err().contains("refused"));
    }

    #[test]
    fn community_relays_come_from_the_account_server_answer() {
        let body = serde_json::json!({"relays": [
            {"server": "203.0.113.9:3478", "username": "1:secpar", "credential": "x"},
            {"server": "relay.example.com:3478", "username": "1:secpar", "credential": "x"},
            {"server": "[2001:db8::1]:3478", "username": "1:secpar", "credential": "x"},
            {"server": "198.51.100.2:3478", "username": "", "credential": "x"}
        ]});
        let r = parse_community(&body);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].addr, "203.0.113.9:3478".parse().unwrap());
        assert!(parse_community(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn without_community_relays_secpar_s_is_used_unchanged() {
        let s = TurnServer { addr: "192.0.2.1:3478".parse().unwrap(), user: "u".into(), pass: "p".into(), tls: None, fallback: None };
        assert_eq!(nearest(Ok(s.clone()), vec![]), Ok(s));
        assert!(nearest(Err("down".into()), vec![]).is_err());
    }

    fn relay(secret: &[u8]) -> (secpar_network::relay_server::Relay, TurnServer) {
        use secpar_network::relay_server::{password, Config, Relay};
        let mut cfg = Config::new([203, 0, 113, 50].into(), secret.to_vec());
        cfg.listen = "127.0.0.1:0".parse().unwrap();
        cfg.ports = (0, 0);
        let r = Relay::start(cfg).unwrap();
        let user = "4000000000:secpar".to_string();
        let t = TurnServer { addr: r.addr, pass: password(secret, &user), user, tls: None, fallback: None };
        (r, t)
    }

    #[test]
    fn a_community_relay_that_fails_leaves_secpar_s() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (secpar, s) = relay(b"secpar");
        let (community, c) = relay(b"community");
        // Two relays on one computer answer about as fast, and on a busy one either can win.
        secpar.set_paused(true);
        let picked = nearest(Ok(s.clone()), vec![c.clone()]).unwrap();
        secpar.set_paused(false);
        assert_eq!((picked.addr, picked.fallback.clone()), (c.addr, Some(Box::new(s.clone()))));
        community.set_paused(true);
        assert_eq!(nearest(Ok(s.clone()), vec![c]).unwrap(), s, "a relay that takes no one isn't picked");

        // It filled up after the pick.
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let (link, stop) = (Arc::new(Link::new()), Arc::new(AtomicBool::new(false)));
        let (l, rx, ended) = (link.clone(), sock.try_clone().unwrap(), stop.clone());
        let reader = std::thread::spawn(move || {
            let mut b = [0; 2048];
            while !ended.load(Ordering::Relaxed) {
                if let Ok((n, from)) = rx.recv_from(&mut b) {
                    l.unwrap(from, &b[..n]);
                }
            }
        });
        let (told, ended) = (Arc::new(std::sync::Mutex::new(vec![])), stop.clone());
        let tell = told.clone();
        open(&link, &sock, Needs {
            stopped: Arc::new(move || ended.load(Ordering::Relaxed)),
            server: Arc::new(move || Some(picked.clone())),
            tell: Arc::new(move |a| tell.lock().unwrap().push(a)),
            note: |_| {},
        });
        assert_eq!((community.allocations(), secpar.allocations()), (0, 1));
        assert_eq!(told.lock().unwrap().len(), 1);
        assert_eq!(link.turn().unwrap().server, s.addr);
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
    }
}
