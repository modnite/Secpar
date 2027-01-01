//! A host that takes public addresses later (`latecand`), and one that doesn't, against the real
//! client session: a control connection without TLS and the stream's UDP sockets on this machine.

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use secpar_client::{control::{Computer, Connected}, session::{self, Command, Event, Options}};
use secpar_stream::{crypt::{Crypt, Dir}, header::{Header, Type}};
use serde_json::{json, Value};
use std::{net::{SocketAddr, UdpSocket}, time::{Duration, Instant}};
use tokio::{net::{TcpListener, TcpStream}, sync::mpsc};
use tokio_tungstenite::{tungstenite::Message, MaybeTlsStream, WebSocketStream};

const KEY: [u8; 32] = [7; 32];
const SESSION: u32 = 77;

type Host = WebSocketStream<TcpStream>;

async fn pair(caps: &[&str]) -> (Host, Connected) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let (host, client) = tokio::join!(
        async { tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap() },
        async {
            let tcp = TcpStream::connect(at).await.unwrap();
            tokio_tungstenite::client_async(format!("ws://{at}/"), secpar_client::control::Io::from(MaybeTlsStream::Plain(tcp))).await.unwrap().0
        }
    );
    let computer = Computer { id: "test".into(), name: "test".into(), hosts: vec![], port: 1, fingerprint: [0; 32], token: String::new(), relay: None };
    let caps = caps.iter().map(|c| c.to_string()).collect();
    (host, Connected { socket: client, computer, direct_host: None, caps, route_log: vec![], relay_learned: false, back: None, introduced: false, macs: vec![] })
}

async fn next(host: &mut Host, t: &str) -> Value {
    loop {
        if let Message::Text(m) = tokio::time::timeout(Duration::from_secs(8), host.next()).await.expect("in time").unwrap().unwrap() {
            let v: Value = serde_json::from_str(&m).unwrap();
            if v["t"] == t {
                return v;
            }
        }
    }
}

async fn send(host: &mut Host, v: Value) {
    host.send(Message::text(v.to_string())).await.unwrap();
}

fn ready() -> Value {
    // The only address in it leads nowhere.
    json!({"t":"stream.ready","codec":"h264","w":1280,"h":720,"fps":60,"port":9,"session":SESSION,
        "key":base64::engine::general_purpose::STANDARD.encode(KEY),"cands":["127.0.0.1:9"]})
}

fn public(at: SocketAddr, session: u32) -> Value {
    json!({"t":"stream.cand","c":at.to_string(),"public":true,"session":session})
}

/// The client's first authenticated PROBE on this socket, answered.
async fn probed(socket: UdpSocket) -> bool {
    tokio::task::spawn_blocking(move || {
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let (crypt, mut b, until) = (Crypt::new(&KEY, SESSION), [0u8; 2048], Instant::now() + Duration::from_secs(3));
        while Instant::now() < until {
            let Ok((n, from)) = socket.recv_from(&mut b) else { return false };
            let Some((h, _)) = crypt.open(Dir::PhoneToHost, &b[..n]) else { continue };
            if h.typ == Type::Probe {
                let h = Header { typ: Type::Probe, flags: 0, k: 0, seq: 1, frame_id: 0, frag: 0, count: 0 };
                socket.send_to(&crypt.seal(Dir::HostToPhone, &h, &[0; 16]), from).unwrap();
                return true;
            }
        }
        false
    })
    .await
    .unwrap()
}

fn start(conn: Connected, discover_public: bool) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>) {
    let (tx, commands) = mpsc::channel(8);
    let (events, rx) = mpsc::channel(64);
    tokio::spawn(session::run(conn, Options { discover_public, clipboard: false, audio: false, ..Default::default() }, commands, events));
    (tx, rx)
}

async fn direct(rx: &mut mpsc::Receiver<Event>) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(e) = rx.recv().await {
            if matches!(e, Event::Status(s) if s == "Direct") {
                return;
            }
        }
        panic!("the stream ended");
    })
    .await
    .expect("a direct stream");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_public_address_works_before_and_after_the_answer() {
    for before in [true, false] {
        let (mut host, conn) = pair(&["stream", "latecand"]).await;
        let (_commands, mut events) = start(conn, true);
        let began = Instant::now();
        let asked = next(&mut host, "stream.start").await;
        assert_eq!(asked["lateCands"], true);
        assert_eq!(asked["cands"].as_array().unwrap().len(), 1, "only the local address so far");
        assert!(began.elapsed() < Duration::from_millis(500), "asked without waiting");
        let (right, wrong) = (UdpSocket::bind("127.0.0.1:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
        let late = [public(wrong.local_addr().unwrap(), SESSION + 1), public(right.local_addr().unwrap(), SESSION)];
        if !before {
            send(&mut host, ready()).await;
        }
        for v in late {
            send(&mut host, v).await;
        }
        if before {
            send(&mut host, ready()).await;
        }
        assert!(probed(right).await, "tried, sent before the answer: {before}");
        direct(&mut events).await;
        wrong.set_nonblocking(true).unwrap();
        assert!(wrong.recv_from(&mut [0; 64]).is_err(), "another stream's address is left alone");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_host_is_asked_as_before() {
    let (mut host, conn) = pair(&["stream"]).await;
    let (_commands, _events) = start(conn, true);
    assert_eq!(next(&mut host, "stream.start").await["lateCands"], false);
}
