//! This client against the real host engine, through relays that stand in for the meeting point
//! and through another host that makes an introduction.
use super::*;
use crate::met;

use secpar_host_core::{agent::{Agent, AgentHandle, BoxFut, Handlers, Outbox, Session}, proto::{ClientMsg, PcInfo, ServerMsg}, IdentitySource, PairingStore};

use std::sync::atomic::Ordering;


struct Identity(Vec<u8>, Vec<u8>);
impl IdentitySource for Identity {
    fn certificate(&self) -> &[u8] { &self.0 }
    fn private_key(&self) -> &[u8] { &self.1 }
}
struct Store { id: u8, gone: bool }
impl PairingStore for Store {
    fn take_otp(&mut self, _: &str) -> bool { false }
    fn add_device(&mut self, _: &str) -> std::io::Result<(String, String)> { Err(std::io::Error::other("no")) }
    fn auth(&self, token: &str) -> Result<String, &'static str> {
        if token == "token" && !self.gone { Ok("dev1".into()) } else { Err("unauthorized") }
    }
    fn revoke(&mut self, _: &str) -> std::io::Result<()> { self.gone = true; Ok(()) }
    fn has(&self, d: &str) -> bool { d == "dev1" && !self.gone }
    fn ticket(&self, d: &str) -> [u8; 32] {
        ring::digest::digest(&ring::digest::SHA256, format!("{}{d}", self.id).as_bytes()).as_ref().try_into().unwrap()
    }
}
struct Host(String, Vec<String>);
impl Handlers for Host {
    fn pc_info(&self) -> BoxFut<PcInfo> {
        let id = self.0.clone();
        Box::pin(async move { PcInfo { id, name: "Fixture".into(), user: String::new(), macs: vec![], os: "test".into() } })
    }
    fn caps(&self) -> Vec<String> { self.1.clone() }
    fn session(&self, _: &str, out: Outbox) -> Box<dyn Session> { Box::new(Echo(out)) }
}
/// Answers `text` with a file-sized piece, and a file piece with nothing.
struct Echo(Outbox);
impl Session for Echo {
    fn on_msg(&mut self, m: ClientMsg) -> Option<ServerMsg> {
        if let ClientMsg::Text { .. } = m {
            let out = self.0.clone();
            tokio::spawn(async move { out.send_bin((0..200_000u32).map(|i| i as u8).collect()).await });
        }
        None
    }
}
struct Made { agent: AgentHandle, pin: [u8; 32], id: String }
async fn host(n: u8, caps: &[&str]) -> Made {
    secpar_network::public::LOOPBACK_COUNTS.store(true, Ordering::Relaxed);
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let made = rcgen::generate_simple_self_signed(vec!["host".into()]).unwrap();
    let identity = Identity(made.cert.der().to_vec(), made.signing_key.serialize_der());
    let pin = ring::digest::digest(&ring::digest::SHA256, &identity.0).as_ref().try_into().unwrap();
    let id = format!("pc{n}");
    let handlers = Arc::new(Host(id.clone(), caps.iter().map(|c| c.to_string()).collect()));
    let store = Arc::new(Mutex::new(Store { id: n, gone: false }));
    let agent = Agent::start(&identity, store, handlers, "127.0.0.1:0".parse().unwrap(), Duration::from_secs(20), None).await.unwrap();
    Made { agent, pin, id }
}
/// A meeting point that hands every connection to `agent`, and keeps what it could read.
async fn relay(agent: AgentHandle, old: bool) -> (String, Arc<Mutex<Vec<u8>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/phone", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let saw = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (agent, saw) = (agent.clone(), saw.clone());
            tokio::spawn(async move {
                let (tx, rx) = tokio_tungstenite::accept_async(tcp).await.unwrap().split();
                let (a, b) = (saw.clone(), saw);
                let rx = rx.filter_map(|m| std::future::ready(m.ok())).map(move |m| {
                    a.lock().unwrap().extend_from_slice(&m.clone().into_data());
                    // A host from before sealed connections doesn't know that field.
                    match m.to_text().ok().and_then(|t| serde_json::from_str::<Value>(t).ok()) {
                        Some(mut v) if old && v["seal"].is_string() => { v.as_object_mut().unwrap().remove("seal"); Message::text(v.to_string()) }
                        _ => m,
                    }
                });
                let tx = tx.with(move |m: Message| {
                    b.lock().unwrap().extend_from_slice(&m.clone().into_data());
                    std::future::ready(Ok::<_, tokio_tungstenite::tungstenite::Error>(m))
                });
                agent.serve(Box::pin(rx), Box::pin(tx)).await;
            });
        }
    });
    (url, seen)
}
fn holds(seen: &Mutex<Vec<u8>>, what: &str) -> bool {
    seen.lock().unwrap().windows(what.len()).any(|w| w == what.as_bytes())
}
async fn hello(s: &mut Socket) -> Value {
    send(s, json!({"t":"hello","v":1,"token":"token","device":"Laptop"})).await.unwrap();
    next(s).await.unwrap()
}
const LIMIT: Duration = Duration::from_secs(5);

#[tokio::test]
async fn whoever_passes_it_along_reads_nothing_and_large_messages_arrive_whole() {
    let h = host(1, &["seal"]).await;
    let (url, seen) = relay(h.agent.clone(), false).await;
    let mut s = passed_along(&url, h.pin, LIMIT, None).await.unwrap();
    assert_eq!(hello(&mut s).await["t"], "welcome");
    send(&mut s, json!({"t":"text","s":"secret words"})).await.unwrap();
    let Incoming::Binary(b) = next_incoming(&mut s).await.unwrap() else { panic!("no piece") };
    assert!(b.len() == 200_000 && b.iter().enumerate().all(|(i, x)| *x == i as u8));
    for word in ["token", "hello", "secret words", "Fixture"] {
        assert!(!holds(&seen, word), "the relay read {word}");
    }
    assert!(holds(&seen, "\"seal\""));
}

#[tokio::test]
async fn an_older_host_still_connects_but_one_that_sealed_once_never_goes_back() {
    let h = host(2, &[]).await;
    let (url, seen) = relay(h.agent.clone(), true).await;
    let mut s = passed_along(&url, h.pin, LIMIT, None).await.unwrap();
    assert_eq!(hello(&mut s).await["t"], "welcome");
    assert!(holds(&seen, "token"), "this is the open way");
    met::welcomed(&h.pin, &["seal".into()]);
    let e = passed_along(&url, h.pin, LIMIT, None).await.err().unwrap();
    assert!(e.contains("refused a sealed"), "{e}");
}

#[tokio::test]
async fn a_go_between_with_its_own_certificate_is_turned_away() {
    let (h, other) = (host(3, &["seal"]).await, host(4, &["seal"]).await);
    let (url, seen) = relay(other.agent.clone(), false).await;
    let e = passed_along(&url, h.pin, LIMIT, None).await.err().unwrap();
    assert!(e.contains("changed"), "{e}");
    assert!(!holds(&seen, "token"));
}

fn computer(h: &Made, at: SocketAddr, relay: Option<Relay>) -> Computer {
    Computer { id: h.id.clone(), name: "Fixture".into(), hosts: vec![at.ip().to_string()], port: at.port(), fingerprint: h.pin, token: "token".into(), relay }
}
/// Reads until the computer has said everything about introductions.
async fn settle(c: &mut Connected) {
    while tokio::time::timeout(Duration::from_millis(300), next_incoming(&mut c.socket)).await.is_ok_and(|m| m.is_ok()) {}
}

#[tokio::test]
async fn after_the_first_meeting_no_meeting_point_is_needed() {
    let all = ["seal", "intro"];
    let (a, b) = (host(5, &all).await, host(6, &all).await);
    let outside = a.agent.listen_outside("127.0.0.1:0".parse().unwrap()).await.unwrap();
    a.agent.set_ways(vec![outside.addr.to_string()]);
    // At home once: this device meets both, twice, because each has to hear of the other.
    for h in [&a, &b, &a, &b] {
        let mut c = Connected::reconnect(computer(h, h.agent.addr, None), "Laptop").await.unwrap();
        settle(&mut c).await;
    }
    // Away: the saved addresses lead nowhere, and there is no relay at all.
    let nowhere: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let mut known = Connected::reconnect(computer(&a, nowhere, None), "Laptop").await.unwrap();
    assert!(known.direct_host.is_none() && !known.introduced, "straight to its last known address");
    settle(&mut known).await;
    let b_away = computer(&b, nowhere, None);
    let mut came = None;
    for _ in 0..20 {
        // The other computer goes to wait as soon as it hears of the room.
        if let Ok(c) = Connected::reconnect(b_away.clone(), "Laptop").await { came = Some(c); break }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut c = came.expect("an introduction");
    assert!(c.introduced);
    send(&mut c.socket, json!({"t":"text","s":"hi"})).await.unwrap();
    assert!(matches!(next_incoming(&mut c.socket).await.unwrap(), Incoming::Binary(b) if b.len() == 200_000));
    drop(c);

    // Removed on the computer in between: it stops making introductions for this device.
    a.agent.revoke("dev1");
    assert!(Connected::reconnect(b_away, "Laptop").await.is_err());
}

#[tokio::test]
async fn a_room_opens_only_with_its_key_and_only_for_sealed_connections() {
    let a = host(7, &["seal", "intro"]).await;
    let outside = a.agent.listen_outside("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let wrong = Relay { url: format!("wss://{}", outside.addr), dev: "dev1".into(), ticket: base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, [1; 32]) };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let url = wrong.signed_url("pc9", now, "phone").unwrap();
    assert!(open_with(&url, Some(a.pin), LIMIT, LIMIT, None).await.is_err());
    // Trust without an account is for the same network. From outside nobody can ask for it.
    let mut s = open_with(&format!("wss://{}/v1", outside.addr), Some(a.pin), LIMIT, LIMIT, None).await.unwrap();
    send(&mut s, json!({"t":"nearby","device":"Stranger"})).await.unwrap();
    assert_eq!(next(&mut s).await.unwrap()["code"], "not_nearby");
}

/// The same hosts for the Android client's tests (`RealHostTest`): where they are goes into the file
/// that `SECPAR_REAL_HOST` names, and they stay until it is gone.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn hosts_for_the_android_client() {
    let file = std::env::var("SECPAR_REAL_HOST").unwrap();
    let all = ["seal", "intro"];
    let (a, b, old, other) = (host(21, &all).await, host(22, &all).await, host(23, &[]).await, host(24, &all).await);
    let outside = a.agent.listen_outside("127.0.0.1:0".parse().unwrap()).await.unwrap();
    a.agent.set_ways(vec![outside.addr.to_string()]);
    let (url, seen) = relay(b.agent.clone(), false).await;
    let (old_url, _) = relay(old.agent.clone(), true).await;
    let (wrong_url, _) = relay(other.agent.clone(), false).await;
    let about = |h: &Made| json!({"id":h.id,"port":h.agent.addr.port(),"pin":h.pin.iter().map(|b| format!("{b:02x}")).collect::<String>()});
    std::fs::write(&file, json!({"a":about(&a),"b":about(&b),"old":about(&old),"relay":url,"old_relay":old_url,"wrong_relay":wrong_url}).to_string()).unwrap();
    while std::path::Path::new(&file).exists() { tokio::time::sleep(Duration::from_millis(200)).await }
    assert!(!holds(&seen, "token") && !holds(&seen, "Phone"), "the meeting point read a message");
}
