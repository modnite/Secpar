//! How connections from outside get to the account service, and how the meeting point knows where
//! it is.
use super::{keys::Saved, Home, Inside};
use crate::rendezvous::host_sig;
use futures_util::{SinkExt, StreamExt};
use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderName, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

type Body = BoxBody<Bytes, hyper::Error>;

/// Connections at a time.
const MOST: usize = 500;
/// An app keeps its connection this long between requests.
const QUIET: Duration = Duration::from_secs(120);
/// Messages waiting for one connection before it counts as stuck.
const WAITING: usize = 128;

static OPEN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MOST);

fn text(body: impl Into<Bytes>) -> Body {
    Full::new(body.into()).map_err(|never| match never {}).boxed()
}
fn say(status: StatusCode, body: serde_json::Value) -> Response<Body> {
    let mut answer = Response::new(text(body.to_string()));
    *answer.status_mut() = status;
    answer.headers_mut().insert("content-type", HeaderValue::from_static("application/json"));
    answer
}

/// Serves one connection that has already said it wants this server.
pub(crate) async fn serve(home: Home, tls: tokio_rustls::server::TlsStream<impl AsyncRead + AsyncWrite + Unpin + Send + 'static>, from: Option<IpAddr>) {
    let Ok(_place) = OPEN.try_acquire() else { return };
    let from = from.map(|ip| ip.to_canonical().to_string());
    let answer = hyper::service::service_fn(move |request| {
        let (home, from) = (home.clone(), from.clone());
        async move { Ok::<_, std::convert::Infallible>(pass(home, request, from).await) }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(QUIET)
        .max_headers(64)
        .serve_connection(TokioIo::new(tls), answer)
        .with_upgrades()
        .await;
}

async fn pass(home: Home, mut request: Request<Incoming>, from: Option<String>) -> Response<Body> {
    let path = request.uri().path().to_string();
    if path == "/.secpar/ways" {
        return say(StatusCode::OK, serde_json::json!(*home.0.ways.lock().unwrap()));
    }
    if path == "/v1/app/register" && !home.signups() {
        return say(StatusCode::FORBIDDEN, serde_json::json!({"error": "closed", "message": "This server takes no new accounts."}));
    }
    let Some(inside) = home.0.inside.lock().unwrap().clone() else {
        return say(StatusCode::SERVICE_UNAVAILABLE, serde_json::json!({"error": "unavailable"}));
    };
    // Only what this side says about who asks counts.
    let ours: Vec<HeaderName> = request.headers().keys().filter(|k| ["x-secpar-key", "x-secpar-inside"].contains(&k.as_str()) || k.as_str().starts_with("cf-")).cloned().collect();
    for name in ours {
        request.headers_mut().remove(name);
    }
    if let Some(value) = from.and_then(|f| HeaderValue::from_str(&f).ok()) {
        request.headers_mut().insert("cf-connecting-ip", value);
    }
    let at = request.uri().path_and_query().map_or("/", |p| p.as_str()).to_string();
    let Ok(uri) = at.parse() else { return say(StatusCode::BAD_REQUEST, serde_json::json!({"error": "bad_request"})) };
    *request.uri_mut() = uri;
    let upgrade = request.headers().contains_key("upgrade").then(|| hyper::upgrade::on(&mut request));
    match forward(&inside, request.map(|b| b.boxed())).await {
        Some(mut answer) => {
            if let (StatusCode::SWITCHING_PROTOCOLS, Some(app)) = (answer.status(), upgrade) {
                let service = hyper::upgrade::on(&mut answer);
                tokio::spawn(async move {
                    if let (Ok(app), Ok(service)) = tokio::join!(app, service) {
                        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(app), &mut TokioIo::new(service)).await;
                    }
                });
            }
            answer.map(|b| b.boxed())
        }
        None => say(StatusCode::SERVICE_UNAVAILABLE, serde_json::json!({"error": "unavailable"})),
    }
}

async fn forward(inside: &Inside, mut request: Request<Body>) -> Option<Response<Incoming>> {
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", inside.port)).await.ok()?;
    let _ = tcp.set_nodelay(true);
    let (mut to, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await.ok()?;
    tokio::spawn(connection.with_upgrades());
    request.headers_mut().insert("host", HeaderValue::from_static("home"));
    request.headers_mut().insert("x-secpar-key", HeaderValue::from_str(&inside.key).ok()?);
    to.send_request(request).await.ok()
}

/// A question of the app's own to the service.
pub(crate) async fn ask(inside: &Inside, path: &str, body: Option<String>) -> Option<Vec<u8>> {
    let request = Request::builder().method(if body.is_some() { "POST" } else { "GET" }).uri(path)
        .header("x-secpar-inside", "1").body(text(body.unwrap_or_default())).ok()?;
    let answer = tokio::time::timeout(Duration::from_secs(20), async {
        let answer = forward(inside, request).await?;
        let ok = answer.status().is_success();
        let body = answer.into_body().collect().await.ok()?.to_bytes();
        ok.then(|| body.to_vec())
    });
    answer.await.ok()?
}

pub(super) fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn url(saved: &Saved, what: &str, register: bool) -> String {
    let (ts, room) = (now(), format!("home:{}{what}", saved.name));
    let register = if register { format!("&register={}", saved.register()) } else { String::new() };
    format!("{}/v1/home?name={}&ts={ts}&sig={}{register}", secpar_home::meeting(), saved.name, host_sig(&saved.meeting_key(), &room, ts))
}
fn http(url: String) -> String {
    url.replacen("ws", "http", 1)
}
fn client() -> Option<reqwest::Client> {
    reqwest::Client::builder().timeout(Duration::from_secs(10)).build().ok()
}

/// Takes the name for this server.
pub(crate) async fn claim(saved: &Saved) -> Result<(), String> {
    use tokio_tungstenite::tungstenite::Error;
    match tokio::time::timeout(Duration::from_secs(20), secpar_home::pipe::connect(&url(saved, "", true))).await {
        Ok(Ok(mut ws)) => {
            let _ = ws.close(None).await;
            Ok(())
        }
        Ok(Err(Error::Http(answer))) => Err(match answer.status().as_u16() {
            409 | 400 => "That name is taken.",
            429 => "Too many new names today. Try again tomorrow.",
            401 => "Check this computer's clock.",
            _ => "Could not reach Secpar. Try again.",
        }.into()),
        _ => Err("Could not reach Secpar. Check the internet connection.".into()),
    }
}
/// Gives the name up.
pub(crate) async fn release(saved: &Saved) -> bool {
    let Some(client) = client() else { return false };
    client.delete(http(url(saved, ":release", false))).send().await.is_ok_and(|r| r.status().is_success())
}
/// What streams go through when no direct path works, as the account service hands it out.
pub(crate) async fn turn(saved: &Saved) -> Option<String> {
    let answer = client()?.get(format!("{}&turn=1", http(url(saved, "", false)))).send().await.ok()?;
    if !answer.status().is_success() { return None; }
    answer.text().await.ok().filter(|t| t.len() < 16384)
}

/// Stays connected to the meeting point. Ends only when the server runs on another computer now.
pub(crate) async fn meet(home: Home, saved: Saved) {
    let Some(tls) = saved.tls() else { return std::future::pending().await };
    let mut wait = Duration::from_secs(1);
    loop {
        let started = Instant::now();
        let replaced = session(&home, &saved, tls.clone()).await;
        home.show(|v| v.met = false);
        if replaced { return; }
        if started.elapsed() > Duration::from_secs(60) { wait = Duration::from_secs(1); }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(30));
    }
}

/// True when another computer took over.
async fn session(home: &Home, saved: &Saved, tls: Arc<tokio_rustls::rustls::ServerConfig>) -> bool {
    // The meeting point may have lost the name, or be a new one: then it is taken again.
    let mut ws = None;
    for register in [false, true] {
        if let Ok(Ok(open)) = tokio::time::timeout(Duration::from_secs(20), secpar_home::pipe::connect(&url(saved, "", register))).await {
            ws = Some(open);
            break;
        }
    }
    let Some(ws) = ws else { return false };
    home.show(|v| v.met = true);
    let (mut to, mut from) = ws.split();
    let (out, mut outgoing) = mpsc::channel::<Message>(64);
    let mut open: HashMap<u32, mpsc::Sender<Bytes>> = HashMap::new();
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            message = from.next() => {
                heard = Instant::now();
                match message {
                    Some(Ok(Message::Binary(b))) if b.len() >= 4 => {
                        let c = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                        // Full: that connection is stuck and must not hold up the others.
                        if open.get(&c).is_some_and(|to| to.try_send(Bytes::from(b).slice(4..)).is_err()) {
                            open.remove(&c);
                        }
                    }
                    Some(Ok(Message::Text(t))) => {
                        let Ok(e) = serde_json::from_str::<serde_json::Value>(&t) else { continue };
                        let Some(c) = e["c"].as_u64().and_then(|c| u32::try_from(c).ok()) else { continue };
                        match e["o"].as_str() {
                            Some("open") => {
                                let (tx, rx) = mpsc::channel(WAITING);
                                open.insert(c, tx);
                                open.retain(|_, tx| !tx.is_closed());
                                let ip = e["ip"].as_str().and_then(|ip| ip.parse().ok());
                                tokio::spawn(one(home.clone(), tls.clone(), c, ip, rx, out.clone()));
                            }
                            Some("close") => { open.remove(&c); }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(why))) => return why.is_some_and(|w| u16::from(w.code) == 4409),
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return false,
                }
            }
            Some(message) = outgoing.recv() => if to.send(message).await.is_err() { return false; },
            _ = ping.tick() => {
                // Gone quiet: the line is dead even if this side can't tell.
                if heard.elapsed() > Duration::from_secs(70) { return false; }
                if to.send(Message::text("ping")).await.is_err() { return false; }
            }
        }
    }
}

/// One connection that came through the meeting point.
async fn one(home: Home, tls: Arc<tokio_rustls::rustls::ServerConfig>, c: u32, ip: Option<IpAddr>, mut arrived: mpsc::Receiver<Bytes>, out: mpsc::Sender<Message>) {
    let (near, far) = tokio::io::duplex(secpar_home::pipe::ROOM);
    let (mut read, mut write) = tokio::io::split(far);
    let inward = async {
        while let Some(bytes) = arrived.recv().await {
            if write.write_all(&bytes).await.is_err() { break; }
        }
    };
    let outward = async {
        let mut buffer = vec![0u8; 4 + secpar_home::pipe::CHUNK];
        buffer[..4].copy_from_slice(&c.to_be_bytes());
        while let Ok(n) = tokio::io::AsyncReadExt::read(&mut read, &mut buffer[4..]).await {
            if n == 0 || out.send(Message::binary(buffer[..4 + n].to_vec())).await.is_err() { break; }
        }
    };
    let service = async {
        if let Ok(Ok(tls)) = tokio::time::timeout(Duration::from_secs(10), tokio_rustls::TlsAcceptor::from(tls).accept(near)).await {
            serve(home, tls, ip).await;
        }
        // An upgraded connection lives on in a task of its own, so the pipe decides when it is over.
        std::future::pending::<()>().await;
    };
    tokio::select! { _ = inward => {}, _ = outward => {}, _ = service => {} }
    let _ = out.send(Message::text(serde_json::json!({"c": c, "o": "close"}).to_string())).await;
}

