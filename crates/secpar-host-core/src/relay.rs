//! The host's TURN credentials from the rendezvous Worker (`POST /v1/turn?role=host`,
//! docs/remote-protocol.md), the same for every desktop host.

use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Duration;

/// A UDP TURN server with the long-term credentials to use on it.
#[derive(Clone, PartialEq)]
pub struct TurnServer {
    pub addr: SocketAddr,
    pub user: String,
    pub pass: String,
    /// The same relay over TLS (host name and port), for networks that block UDP to it.
    pub tls: Option<(String, u16)>,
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
                return Some(TurnServer { addr, user: user.to_string(), pass: pass.to_string(), tls });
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

/// The account server's `{"relays":[{"server":"ip:port","username":..,"credential":..}]}`.
pub fn parse_community(body: &serde_json::Value) -> Vec<TurnServer> {
    let Some(list) = body["relays"].as_array() else { return vec![] };
    list.iter()
        .take(8)
        .filter_map(|r| {
            let addr: SocketAddr = r["server"].as_str()?.parse().ok()?;
            let text = |k: &str| r[k].as_str().filter(|s| !s.is_empty() && s.len() <= 512).map(str::to_string);
            addr.is_ipv4().then(|| Some(TurnServer { addr, user: text("username")?, pass: text("credential")?, tls: None }))?
        })
        .collect()
}

/// Pings Secpar's relay and the community ones and keeps the one [`secpar_network::relay_pick`] picks.
pub fn nearest(secpar: Result<TurnServer, String>, community: Vec<TurnServer>) -> Result<TurnServer, String> {
    if community.is_empty() {
        return secpar;
    }
    let mut all: Vec<(TurnServer, bool)> = community.into_iter().map(|t| (t, true)).collect();
    if let Ok(s) = &secpar {
        all.insert(0, (s.clone(), false));
    }
    let candidates: Vec<(SocketAddr, bool)> = all.iter().map(|(t, c)| (t.addr, *c)).collect();
    match secpar_network::relay_pick::pick(&candidates, Duration::from_millis(600)) {
        Some(i) => Ok(all.swap_remove(i).0),
        None => secpar,
    }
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
        let s = TurnServer { addr: "192.0.2.1:3478".parse().unwrap(), user: "u".into(), pass: "p".into(), tls: None };
        assert_eq!(nearest(Ok(s.clone()), vec![]), Ok(s));
        assert!(nearest(Err("down".into()), vec![]).is_err());
    }
}
