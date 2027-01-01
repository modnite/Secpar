//! One phone connection: TLS → WebSocket `/v1` (or a relayed connection) → pair|hello → message loop.

use super::guest::{self, Filtered, Link, OwnerWatch};
use super::{intro, rooms, Bin, Ctx, Event, Out, Outbox, Session, MAX_FRAME};
use crate::proto::{ClientMsg, ServerMsg};
use secpar_network::seal;
use tokio_tungstenite::tungstenite::protocol::Role;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;

/// Either half of a phone connection: a direct WebSocket or a relayed one.
pub trait Rx: Stream<Item = Message> + Unpin + Send {}
impl<T: Stream<Item = Message> + Unpin + Send> Rx for T {}
pub trait Tx: Sink<Message> + Unpin + Send {}
impl<T: Sink<Message> + Unpin + Send> Tx for T {}

async fn send(ws: &mut impl Tx, m: &ServerMsg) -> bool {
    ws.send(Message::text(m.json())).await.is_ok()
}

async fn fail(ws: &mut impl Tx, code: &str, msg: &str) {
    let _ = send(ws, &ServerMsg::error(code, msg, None)).await;
    let _ = ws.send(Message::Close(None)).await;
}

enum Frame {
    Text(String),
    Bin(Vec<u8>),
    Other, // ping/pong: activity only
}

// Async cancellation skips code after an await. Keep the connection registry
// consistent even when a relay task is aborted while its writer is blocked.
struct Registration(Arc<Ctx>, u64);
impl Drop for Registration {
    fn drop(&mut self) { self.0.unregister(self.1); }
}

/// The next frame, or None on close, error or `idle` silence.
async fn next_frame(ws: &mut impl Rx, idle: std::time::Duration) -> Option<Frame> {
    match timeout(idle, ws.next()).await {
        Ok(Some(Message::Text(t))) => Some(Frame::Text(t.to_string())),
        Ok(Some(Message::Binary(b))) => Some(Frame::Bin(b.to_vec())),
        Ok(Some(Message::Close(_))) | Ok(None) | Err(_) => None,
        Ok(Some(_)) => Some(Frame::Other),
    }
}

/// `remote` for a paired phone, when a Worker is configured.
fn remote(ctx: &Ctx, dev: &str) -> Option<ServerMsg> {
    let url = ctx.relay_url.as_deref()?;
    let ticket = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        ctx.store.lock().unwrap().ticket(dev),
    );
    Some(ServerMsg::Remote {
        url: url.into(),
        dev: dev.into(),
        ticket,
    })
}

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME))
}

/// `place`: a connection from outside, which holds its place among the strangers until it has
/// said who it is.
pub(crate) async fn run(tcp: TcpStream, acceptor: tokio_rustls::TlsAcceptor, ctx: Arc<Ctx>, place: Option<tokio::sync::OwnedSemaphorePermit>) {
    // Only a device on this computer's own network may ask to be trusted without an account.
    let local = place.is_none() && tcp.peer_addr().is_ok_and(|a| same_network(a.ip()));
    let idle = if place.is_some() { ctx.idle.min(SEALED_HELLO) } else { ctx.idle };
    let accepted = match ctx.home.get() {
        None => timeout(idle, acceptor.accept(tcp)).await,
        // The same port leads to the owner's account server, for those who ask for it by name.
        Some(home) => {
            let from = tcp.peer_addr().ok().map(|a| a.ip());
            let hello = tokio_rustls::LazyConfigAcceptor::new(tokio_rustls::rustls::server::Acceptor::default(), tcp);
            let Ok(Ok(hello)) = timeout(idle, hello).await else { return };
            if home.is_for(hello.client_hello().server_name()) {
                let Some(config) = home.tls() else { return };
                if let Ok(Ok(tls)) = timeout(idle, hello.into_stream(config)).await {
                    drop(place);
                    crate::home::serve(home.clone(), tls, from).await;
                }
                return;
            }
            timeout(idle, hello.into_stream(acceptor.config().clone())).await
        }
    };
    let Ok(Ok(tls)) = accepted else {
        return;
    };
    let mut visit = None;
    #[allow(clippy::result_large_err)] // signature fixed by tungstenite
    let only_v1 = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        if req.uri().path() == "/v1" {
            return Ok(resp);
        }
        visit = rooms::visit(&ctx, req.uri().path(), req.uri().query().unwrap_or_default());
        if visit.is_some() {
            Ok(resp)
        } else {
            let mut e = ErrorResponse::new(None);
            *e.status_mut() = StatusCode::NOT_FOUND;
            Err(e)
        }
    };
    let Ok(Ok(ws)) = timeout(
        idle,
        tokio_tungstenite::accept_hdr_async_with_config(tls, only_v1, Some(ws_config())),
    )
    .await
    else {
        return;
    };
    let (tx, rx) = ws.split();
    // a read error ends the connection like a close
    let mut rx = rx
        .take_while(|r| std::future::ready(r.is_ok()))
        .filter_map(|r| std::future::ready(r.ok()));
    if let Some(who) = visit {
        drop(place);
        return rooms::come_in(ctx, who, rx, tx).await;
    }
    let Some(first) = first_message(&mut rx, idle).await else { return };
    drop(place);
    serve_first(first, rx, tx, ctx, local).await
}

/// Private, link-local and loopback addresses: a direct connection from the same network.
pub(crate) fn same_network(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => same_network(std::net::IpAddr::V4(v4)),
            // fc00::/7 unique local, fe80::/10 link-local
            None => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
        },
    }
}

/// The agent protocol over any connection; returns when it ends.
#[cfg(test)]
pub(crate) async fn serve(mut inc: impl Rx, ws: impl Tx, ctx: Arc<Ctx>, local: bool) {
    let Some(first) = first_message(&mut inc, ctx.idle).await else { return };
    serve_first(first, inc, ws, ctx, local).await
}

/// The first message, None inside when it isn't one. None when the connection ended before it.
async fn first_message(inc: &mut impl Rx, idle: std::time::Duration) -> Option<Option<ClientMsg>> {
    loop {
        match next_frame(inc, idle).await? {
            Frame::Text(t) => return Some(serde_json::from_str::<ClientMsg>(&t).ok()),
            Frame::Other => continue,
            Frame::Bin(_) => return Some(None),
        }
    }
}

/// How long a sealed connection may take until it says who it is.
const SEALED_HELLO: std::time::Duration = std::time::Duration::from_secs(10);

/// A connection somebody else passes along: sealed when the device asks for that.
pub(crate) async fn relayed(mut inc: impl Rx, mut ws: impl Tx, ctx: Arc<Ctx>, sealed_only: bool) {
    let Some(first) = first_message(&mut inc, ctx.idle).await else { return };
    let (bytes, acceptor) = match (&first, &ctx.tls) {
        (Some(ClientMsg::Guest { seal, .. }), Some(tls)) if !seal.is_empty() => (seal::first_bytes(seal), tls.clone()),
        _ if sealed_only => return fail(&mut ws, "bad_request", "not a sealed connection").await,
        _ => return serve_first(first, inc, ws, ctx, false).await,
    };
    let Some(bytes) = bytes else {
        return fail(&mut ws, "bad_request", "not a sealed connection").await;
    };
    let (tls, mut from_tls, mut to_tls) = seal::pipe();
    // Owns its ends of the pipe, so TLS hears when the relay's connection is over.
    let carry = async move {
        if !seal::give(&mut to_tls, &bytes).await {
            return;
        }
        let Some(answer) = seal::answer(&mut from_tls).await else { return };
        if ws.send(Message::text(answer)).await.is_err() {
            return;
        }
        let sending = async {
            while let Some(b) = seal::take(&mut from_tls, seal::CHUNK).await {
                if ws.send(Message::binary(b)).await.is_err() {
                    return;
                }
            }
        };
        let receiving = async {
            while let Some(m) = inc.next().await {
                match m {
                    Message::Binary(b) if !seal::give(&mut to_tls, &b).await => return,
                    Message::Close(_) => return,
                    _ => {}
                }
            }
        };
        // Whatever the session still had to say goes out before the end.
        tokio::select! { _ = sending => {}, _ = receiving => {} }
    };
    let session = async {
        let start = async {
            let tls = acceptor.accept(tls).await.ok()?;
            let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(tls, Role::Server, Some(ws_config())).await;
            let (tx, rx) = ws.split();
            let mut rx = rx.take_while(|r| std::future::ready(r.is_ok())).filter_map(|r| std::future::ready(r.ok()));
            let first = first_message(&mut rx, SEALED_HELLO).await?;
            Some((first, rx, tx))
        };
        if let Ok(Some((first, rx, tx))) = timeout(SEALED_HELLO, start).await {
            serve_first(first, rx, tx, ctx.clone(), false).await;
        }
    };
    tokio::join!(carry, session);
}

async fn serve_first(first: Option<ClientMsg>, mut inc: impl Rx, mut ws: impl Tx, ctx: Arc<Ctx>, local: bool) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut guest: Option<(Arc<guest::GuestAdmission>, guest::Pass)> = None;
    let mut returned = None;
    let device = match first {
        Some(ClientMsg::Pair { otp, device, .. }) => {
            let device: String = device.trim().chars().take(40).collect();
            let paired = ctx.store.lock().unwrap().pair_device(&otp, &device);
            let (id, token) = match paired {
                Ok(paired) => paired,
                Err("bad_otp") => return fail(&mut ws, "bad_otp", "code is wrong or expired").await,
                Err(_) => return fail(&mut ws, "internal", "could not save the device").await,
            };
            let _ = ctx.events.send(Event::Paired { device: id.clone() });
            let pc = ctx.handlers.pc_info().await;
            if !send(&mut ws, &ServerMsg::Paired { token, pc }).await {
                return;
            }
            if let Some(m) = remote(&ctx, &id) {
                let _ = send(&mut ws, &m).await;
            }
            id
        }
        Some(ClientMsg::Nearby { device }) => {
            if !local {
                return fail(&mut ws, "not_nearby", "Only on the same network").await;
            }
            let device: String = device.trim().chars().filter(|c| !c.is_control()).take(40).collect();
            let device = if device.is_empty() { "Device".to_string() } else { device };
            let open = ctx.store.lock().unwrap().nearby_open();
            if !open {
                if !send(&mut ws, &ServerMsg::NearbyWaiting).await {
                    return;
                }
                if !ctx.ask_nearby(&device).await {
                    return fail(&mut ws, "denied", "Not allowed").await;
                }
            }
            let added = {
                let mut store = ctx.store.lock().unwrap();
                let added = store.add_device(&device);
                if added.is_ok() {
                    store.close_nearby();
                }
                added
            };
            let Ok((id, token)) = added else { return fail(&mut ws, "internal", "could not save the device").await };
            let _ = ctx.events.send(Event::Paired { device: id.clone() });
            let pc = ctx.handlers.pc_info().await;
            if !send(&mut ws, &ServerMsg::Paired { token, pc }).await {
                return;
            }
            if let Some(m) = remote(&ctx, &id) {
                let _ = send(&mut ws, &m).await;
            }
            id
        }
        Some(ClientMsg::Hello { token, device, .. }) => {
            let auth = ctx.store.lock().unwrap().auth(&token);
            match auth {
                Ok(id) => {
                    ctx.store.lock().unwrap().adopt_name(&id, &device);
                    let pc = ctx.handlers.pc_info().await;
                    if !send(
                        &mut ws,
                        &ServerMsg::Welcome {
                            v: 1,
                            pc,
                            caps: ctx.handlers.caps(),
                            locked: ctx.handlers.locked(),
                            back: None,
                        },
                    )
                    .await
                    {
                        return;
                    }
                    if let Some(m) = remote(&ctx, &id) {
                        let _ = send(&mut ws, &m).await;
                    }
                    id
                }
                Err(code) => return fail(&mut ws, code, "this device is not paired").await,
            }
        }
        Some(ClientMsg::Guest { grant, device, keep, back, pass, .. }) => match admit_or_return(&ctx, &mut ws, &grant, &back, &pass, &device).await {
            Ok((adm, pass, link)) => {
                if link.is_some() {
                    guest::log(&ctx, &pass.guest, "connection is back");
                } else {
                    if keep {
                        pass.gate.may_return(base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, crate::files::random_id()));
                    }
                }
                returned = link;
                let pc = ctx.handlers.pc_info().await;
                let pc = crate::proto::PcInfo { macs: Vec::new(), user: String::new(), ..pc };
                let welcome = ServerMsg::Welcome {
                    v: 1,
                    pc,
                    caps: guest::caps(&ctx.handlers.caps(), &pass.gate),
                    locked: false,
                    back: pass.gate.return_word().map(String::from),
                };
                if !send(&mut ws, &welcome).await {
                    pass.gate.close();
                    return;
                }
                guest = Some((adm, pass));
                String::new()
            }
            Err((code, msg)) => return fail(&mut ws, code, &msg).await,
        },
        _ => {
            return fail(
                &mut ws,
                "unauthorized",
                "first message must be pair, hello, nearby or guest",
            )
            .await
        }
    };

    let (bin_tx, mut bin_rx) = mpsc::channel(4);
    let outbox = Outbox { ctl: tx.clone(), bin: bin_tx, local };
    // A friend is never registered as an owner device.
    let (mut session, registration, link, gate) = match &guest {
        None => {
            let inner = ctx.handlers.session(&device, outbox.clone());
            let session: Box<dyn Session> = Box::new(OwnerWatch { inner, ctx: ctx.clone(), streaming: false });
            let sid = ctx.register(&device, tx);
            (session, Some(Registration(ctx.clone(), sid)), None, None)
        }
        Some((adm, pass)) => {
            let Some(inner) = ctx.handlers.guest_session(&pass.gate, &pass.guest, outbox) else {
                pass.gate.close();
                return fail(&mut ws, "guest_refused", "This PC does not accept friends yet.").await;
            };
            let session: Box<dyn Session> = Box::new(Filtered { inner, gate: pass.gate.clone(), ctx: ctx.clone(), guest_id: pass.guest.clone() });
            let link = returned.unwrap_or_else(|| Link::start(ctx.clone(), adm.clone(), pass));
            (session, None, Some(link), Some(pass.gate.clone()))
        }
    };
    // The owner can change a friend's keyboard, mouse and microphone mid-session (the gate follows
    // within seconds). The friend is told, so input doesn't just stop working.
    let access_of = |g: &crate::guest_policy::Gate| (g.keyboard(), g.mouse(), g.has("mic"), g.has("cam"));
    let mut access = None;
    let mut access_tick = tokio::time::interval(std::time::Duration::from_secs(1));
    let owner = guest.as_ref().map(|(adm, _)| adm.clone());
    // Introductions: who the device is in this computer's rooms, and whether it follows `ways`.
    let known_as = guest.as_ref().map_or_else(|| device.clone(), |(_, pass)| format!("g_{}", pass.guest));
    let introduces = gate.as_ref().is_none_or(|g| !g.is_preview());
    let (mut ways, mut tells_ways) = (ctx.intro.ways.subscribe(), false);
    // Kept outside the loop: every other branch starts `next_frame` over, and its limit with it. A
    // friend who dropped without a close stayed connected for as long as the access tick ran.
    let mut heard = tokio::time::Instant::now();
    let why = loop {
        tokio::select! {
            // The desktop app's previews of a friend's computer never ping. They give way to anyone anyway.
            _ = tokio::time::sleep_until(heard + ctx.idle), if gate.as_ref().is_none_or(|g| !g.is_preview()) => break "nothing heard",
            _ = access_tick.tick(), if gate.is_some() => {
                let g = gate.as_ref().unwrap();
                let now = access_of(g);
                // Until the first recheck the gate is still settling to the owner's choices: no notice.
                if !g.was_checked() { continue }
                if access.is_none() { access = Some(now); continue }
                if let Some(was) = access.filter(|was| *was != now) {
                    access = Some(now);
                    let (mut off, mut on) = (Vec::new(), Vec::new());
                    for (name, before, after) in [("keyboard", was.0, now.0), ("mouse", was.1, now.1), ("mic", was.2, now.2), ("cam", was.3, now.3)] {
                        if before && !after { off.push(name.to_string()) } else if !before && after { on.push(name.to_string()) }
                    }
                    let by = match &owner { Some(adm) => adm.owner_handle().await, None => String::new() };
                    if !send(&mut ws, &ServerMsg::Access { off, on, by }).await { break "write failed" }
                }
            },
            _ = async { gate.as_ref().unwrap().closed().await }, if gate.is_some() => {
                let reason = gate.as_ref().unwrap().reason();
                fail(&mut ws, "guest_ended", guest_reason(reason)).await;
                break "ended here";
            },
            _ = async { gate.as_ref().unwrap().left().await }, if gate.is_some() => break "came back on another connection",
            f = next_frame(&mut inc, ctx.idle) => {
                heard = tokio::time::Instant::now();
                let reply = match f {
                    None => break "connection closed",
                    Some(Frame::Other) => None,
                    Some(Frame::Bin(b)) => session.on_binary(&b),
                    // Unknown types and malformed messages are ignored, per protocol.
                    Some(Frame::Text(t)) => match serde_json::from_str::<ClientMsg>(&t) {
                        Ok(ClientMsg::Ping) => Some(ServerMsg::Pong),
                        // Only the owner's trusted devices answer, never a friend.
                        Ok(ClientMsg::NearbyAnswer { id, allow }) if gate.is_none() => {
                            ctx.answer_nearby(&id, allow);
                            None
                        }
                        Ok(ClientMsg::WaysSub) if introduces => {
                            tells_ways = true;
                            ways.mark_unchanged();
                            let pass = guest.as_ref().map(|(_, pass)| guest::pass_for(&ctx, pass));
                            Some(ServerMsg::Ways { at: intro::ways_for(&ways.borrow(), gate.is_some()), pass })
                        }
                        Ok(ClientMsg::IntroRoom { pc }) if introduces => ctx.room_for(&pc, &known_as),
                        Ok(ClientMsg::IntroWait { pc, at, fp, dev, key }) if introduces => {
                            let wait = intro::Wait { pc, at, fp, dev, key, by: known_as.clone(), seen: 0 };
                            super::AgentHandle { addr: ([0, 0, 0, 0], 0).into(), ctx: ctx.clone() }.wait_at(wait, gate.is_some());
                            None
                        }
                        Ok(ClientMsg::WaysSub | ClientMsg::IntroRoom { .. } | ClientMsg::IntroWait { .. }) => None,
                        Ok(m @ (ClientMsg::Pair { .. } | ClientMsg::Hello { .. } | ClientMsg::Nearby { .. } | ClientMsg::NearbyAnswer { .. })) => {
                            Some(ServerMsg::error("bad_request", "already authenticated", Some(m.t())))
                        }
                        Ok(m) => {
                            if let Some(Registration(ctx, sid)) = &registration { ctx.used(*sid, &m); }
                            session.on_msg(m.sanitize())
                        }
                        Err(_) => None,
                    },
                };
                if let Some(r) = reply {
                    if !send(&mut ws, &r).await { break "write failed" }
                }
            },
            _ = ways.changed(), if tells_ways => {
                let at = intro::ways_for(&ways.borrow_and_update(), gate.is_some());
                if !send(&mut ws, &ServerMsg::Ways { at, pass: None }).await { break "write failed" }
            }
            Some(b) = bin_rx.recv() => match b {
                Bin::Frame(b) => {
                    // A leading 0x02 is a thumbnail (view). Everything else is file data.
                    if gate.as_ref().is_some_and(|g| if b.first() == Some(&2) { !g.view() } else { !g.has("files") }) { continue }
                    if ws.send(Message::binary(b)).await.is_err() { break "write failed" }
                }
                Bin::Then(m) => {
                    if gate.as_ref().is_some_and(|g| !guest::out_allowed(&m, g)) { continue }
                    if !send(&mut ws, &m).await { break "write failed" }
                }
            },
            o = rx.recv() => match o {
                Some(Out::Msg(m)) => {
                    if gate.as_ref().is_some_and(|g| !guest::out_allowed(&m, g)) { continue }
                    if !send(&mut ws, &m).await { break "write failed" }
                }
                Some(Out::Close(code)) => {
                    // `disconnected`: the owner ended this device's session on the host on purpose.
                    // Clients must not reconnect by themselves after it. `revoked`: it was removed.
                    // Clients match these words to tell a kick from a drop (secpar_client::session::kicked).
                    let msg = if code == "disconnected" { "Disconnected on the host PC" } else { "This device was removed on the host PC" };
                    fail(&mut ws, code, msg).await;
                    break "ended here"
                }
                None => break "ended here",
            },
        }
    };
    if let Some((_, pass)) = guest.as_ref().filter(|(_, p)| !p.gate.is_preview()) {
        guest::log(&ctx, &pass.guest, &format!("connection over, {why}"));
    }
    drop(registration);
    // A friend's stream waits a few seconds for its control connection, as the owner's does. A gate
    // that is closed (removed, locked, ended by the owner) keeps nothing.
    if let Some(g) = gate.filter(|g| g.is_open() && g.return_word().is_some()) {
        g.set_away(true);
    }
    drop(session); // releases held keys/buttons, stops subscriptions
    if let (Some(link), Some((admission, pass))) = (link, guest) {
        if pass.gate.away() && ctx.handlers.guest_kept(&pass.guest) {
            return guest::keep(&ctx, guest::Kept { admission, pass, link });
        }
        drop(link); // closes the gate, stops the lease watcher
    }
}

type Admitted = (Arc<guest::GuestAdmission>, guest::Pass, Option<Link>);

/// A friend with a new grant, or one coming back to a stream that was kept.
async fn admit_or_return(ctx: &Arc<Ctx>, ws: &mut impl Tx, grant: &str, back: &str, pass: &str, device: &str) -> Result<Admitted, (&'static str, String)> {
    if back.is_empty() {
        return admit_guest(ctx, ws, grant, pass, device).await.map(|(adm, pass)| (adm, pass, None));
    }
    match guest::returning(ctx, back).await {
        Some(k) => Ok((k.admission, k.pass, Some(k.link))),
        None => Err(("guest_refused", "This session ended.".into())),
    }
}

/// Every online and local check for a friend, then consumes the grant. Order matters: the grant
/// is spent only after the busy and lock checks, so a refused attempt can be retried.
async fn admit_guest(ctx: &Arc<Ctx>, ws: &mut impl Tx, grant: &str, pass: &str, device: &str) -> Result<(Arc<guest::GuestAdmission>, guest::Pass), (&'static str, String)> {
    let refuse = |code, msg: &str| Err((code, msg.to_string()));
    let Some(adm) = ctx.handlers.guests() else {
        return refuse("guest_refused", "This PC does not accept friends yet.");
    };
    if let Some(why) = ctx.handlers.guest_refusal() {
        return refuse("guest_refused", why);
    }
    let checked = if grant.is_empty() && !pass.is_empty() { adm.check_pass(ctx, pass).await } else { adm.check(grant).await.map(|p| (p, false)) };
    let (pass, ask) = match checked {
        Ok(checked) => checked,
        Err(e) => return refuse("guest_refused", &e),
    };
    pass.gate.set_device(device);
    let real = !pass.gate.is_preview();
    // Card previews are refused all the time beside a stream, so they aren't logged.
    let refuse = |code, msg: &str| {
        if real {
            guest::log(ctx, &pass.guest, &format!("refused, {msg}"));
        }
        Err((code, msg.to_string()))
    };
    if ctx.handlers.guest_locked() {
        return refuse("locked", "This PC is locked.");
    }
    // A card preview gives way to a real connection, of the same friend or of another.
    // So does a stream kept for a friend who is away, but only to a real connection. And so does
    // what the same device left behind, which may look connected until it has been silent for `idle`.
    let mut evicted = false;
    if ctx.guest.has(&pass.guest) {
        let replaced = real && ctx.guest.replace(&pass.guest, &pass.gate);
        if !ctx.guest.evict_idle(Some(&pass.guest), real) && !replaced {
            return refuse("busy", "You are already connected to this PC.");
        }
        evicted = true;
    }
    if ctx.guest.count() >= guest::MAX_FRIENDS && !evicted {
        if !ctx.guest.evict_idle(None, real) {
            return refuse("busy", "Three friends are already connected.");
        }
        evicted = true;
    }
    if evicted {
        // The closed sessions release their seats as they end. Give them a moment.
        for _ in 0..40 {
            if !ctx.guest.has(&pass.guest) && ctx.guest.count() < guest::MAX_FRIENDS {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        if ctx.guest.has(&pass.guest) || ctx.guest.count() >= guest::MAX_FRIENDS {
            return refuse("busy", "Three friends are already connected.");
        }
    }
    if ask {
        // Nobody else can ask the owner now, so this computer does.
        let who = if pass.handle.is_empty() { "A friend".to_string() } else { format!("@{}", pass.handle) };
        if ctx.nearby.lock().unwrap().values().any(|(name, _)| *name == who) {
            return refuse("busy", "Already asking.");
        }
        if !send(ws, &ServerMsg::NearbyWaiting).await || !ctx.ask_nearby(&who).await {
            return refuse("guest_refused", "Not allowed");
        }
    }
    if adm.consume(&pass).is_err() {
        return refuse("guest_refused", "This grant was already used.");
    }
    Ok((adm, pass))
}

fn guest_reason(reason: &str) -> &'static str {
    match reason {
        // Clients match these words to tell a kick from a drop (secpar_client::session::kicked).
        "owner" => "The owner ended this session.",
        "locked" => "This PC was locked.",
        "offline" => "Lost contact with Secpar accounts.",
        "revoked" => "Your access was changed or removed.",
        _ => "This session ended.",
    }
}

#[cfg(test)]
mod guest_tests {
    use super::*;
    use crate::agent::{BoxFut, Handlers};
    use crate::guest_grant::tests::{signed, COMPUTER};
    use crate::guest_policy::{admit, Gate, Lease, Roster};
    use crate::proto::PcInfo;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Friend `n` and the request it claimed. Friend 0 is the one most tests use.
    fn guest_id(n: u8) -> String {
        format!("00000000-0000-4000-8000-0000000000a{n}")
    }
    fn request_id(n: u8) -> String {
        format!("00000000-0000-4000-8000-0000000000b{n}")
    }

    struct Store;
    impl crate::PairingStore for Store {
        fn take_otp(&mut self, _: &str) -> bool { false }
        fn add_device(&mut self, _: &str) -> std::io::Result<(String, String)> { Err(std::io::Error::other("friends never pair")) }
        fn auth(&self, _: &str) -> Result<String, &'static str> { Err("unauthorized") }
        fn revoke(&mut self, _: &str) -> std::io::Result<()> { Ok(()) }
        fn has(&self, _: &str) -> bool { true }
        fn ticket(&self, _: &str) -> [u8; 32] { [0; 32] }
    }
    struct Recorder(Arc<Mutex<Vec<&'static str>>>);
    impl Session for Recorder {
        fn on_msg(&mut self, m: ClientMsg) -> Option<ServerMsg> {
            self.0.lock().unwrap().push(m.t());
            None
        }
    }
    struct Host {
        admission: Arc<guest::GuestAdmission>,
        seen: Arc<Mutex<Vec<&'static str>>>,
        locked: AtomicBool,
        gates: Mutex<Vec<Gate>>,
        gone: Mutex<Vec<String>>,
        log: Mutex<Vec<String>>,
    }
    impl Handlers for Host {
        fn pc_info(&self) -> BoxFut<PcInfo> {
            Box::pin(async { PcInfo { id: "pc".into(), name: "Studio".into(), user: "owner".into(), macs: vec!["aa".into()], os: "test".into() } })
        }
        fn caps(&self) -> Vec<String> {
            ["input", "power", "files", "clip", "stream", "unlock", "fsbrowse", "net"].map(String::from).to_vec()
        }
        fn session(&self, _: &str, _: Outbox) -> Box<dyn Session> {
            Box::new(Recorder(Default::default()))
        }
        fn locked(&self) -> bool {
            self.locked.load(Ordering::SeqCst)
        }
        fn guests(&self) -> Option<Arc<guest::GuestAdmission>> {
            Some(self.admission.clone())
        }
        fn guest_session(&self, gate: &Gate, _: &str, _: Outbox) -> Option<Box<dyn Session>> {
            self.gates.lock().unwrap().push(gate.clone());
            Some(Box::new(Recorder(self.seen.clone())))
        }
        fn guest_kept(&self, _: &str) -> bool {
            true
        }
        fn guest_gone(&self, guest: &str) {
            self.gone.lock().unwrap().push(guest.into());
        }
        fn log(&self, line: &str) {
            self.log.lock().unwrap().push(line.into());
        }
    }

    struct Rig {
        host: Arc<Host>,
        ctx: Arc<Ctx>,
        server: MockServer,
    }
    async fn rig(input: &str, connect: &str, lease_active: bool) -> Rig {
        let server = MockServer::start().await;
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../cloud/accounts/test/fixtures/guest-grant.json")).unwrap();
        Mock::given(method("GET")).and(path("/.well-known/jwks.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "keys": fixture["keys"] })))
            .mount(&server).await;
        friends(&server, input, connect).await;
        lease(&server, lease_active).await;
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        let account = crate::account::Account::linked_for_test(&server.uri());
        let admission = guest::GuestAdmission::with_timing(account, Duration::from_millis(20), Duration::from_millis(60));
        let host = Arc::new(Host { admission, seen: Default::default(), locked: AtomicBool::new(false), gates: Default::default(), gone: Default::default(), log: Default::default() });
        let ctx = Arc::new(Ctx {
            home: Default::default(),
            store: Arc::new(Mutex::new(Store)),
            relay_url: None,
            tls: None,
            intro: Default::default(),
            handlers: host.clone(),
            idle: Duration::from_secs(5),
            sessions: Mutex::default(),
            in_use: Mutex::default(),
            events: tokio::sync::broadcast::channel(32).0,
            next_id: AtomicU64::new(0),
            relay: Mutex::default(),
            guest: Default::default(),
            nearby: Mutex::default(),
        });
        Rig { host, ctx, server }
    }
    async fn friends(server: &MockServer, input: &str, connect: &str) {
        Mock::given(method("GET")).and(path("/v1/host/friends"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::Value::Array(
                (0..4u8).map(|n| serde_json::json!({"id":guest_id(n),"handle":format!("friend{n}"),"input":input,"connect":connect})).collect(),
            )))
            .mount(server).await;
    }
    async fn lease(server: &MockServer, active: bool) {
        for n in 0..4u8 {
            Mock::given(method("GET")).and(path(format!("/v1/host/requests/{}", request_id(n))))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
                    {"id":request_id(n),"guest":guest_id(n),"approved":["keyboard","view"],"state":"claimed","expires":1,"active":active})))
                .mount(server).await;
        }
    }
    fn token() -> String {
        token_for(0)
    }
    fn token_for(n: u8) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let (token, _) = signed(|_, c| {
            c["sub"] = guest_id(n).into();
            c["jti"] = request_id(n).into();
            c["aud"] = COMPUTER.into();
            c["iat"] = now.into();
            c["exp"] = (now + 30).into();
            c["permissions"] = serde_json::json!(["keyboard", "view"]);
        });
        token
    }

    struct Conn {
        tx: mpsc::Sender<Message>,
        rx: mpsc::Receiver<Message>,
    }
    fn connect(ctx: &Arc<Ctx>) -> Conn {
        let (tx, mut in_rx) = mpsc::channel::<Message>(64);
        let (out_tx, rx) = mpsc::channel::<Message>(64);
        let incoming = futures_util::stream::poll_fn(move |cx| in_rx.poll_recv(cx));
        let writer = Box::pin(futures_util::sink::unfold(out_tx, |out, m| async move {
            out.send(m).await.map(|_| out).map_err(|_| ())
        }));
        tokio::spawn(serve(incoming, writer, ctx.clone(), true));
        Conn { tx, rx }
    }
    impl Conn {
        async fn say(&self, m: serde_json::Value) {
            self.tx.send(Message::text(m.to_string())).await.unwrap();
        }
        async fn next(&mut self) -> Option<serde_json::Value> {
            loop {
                match tokio::time::timeout(Duration::from_secs(3), self.rx.recv()).await {
                    Ok(Some(Message::Text(t))) => return serde_json::from_str(&t).ok(),
                    Ok(Some(_)) => continue,
                    _ => return None,
                }
            }
        }
    }
    fn start() -> ClientMsg {
        ClientMsg::StreamStart { w: 0, h: 0, fps: 0, codecs: vec![], max_kbps: 0, audio: false, cands: vec![], display: String::new(), chroma: String::new(), late_cands: false, smooth: false }
    }

    #[tokio::test]
    async fn a_friend_gets_a_filtered_session_and_nothing_an_owner_gets() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        let welcome = c.next().await.unwrap();
        assert_eq!(welcome["t"], "welcome");
        assert_eq!(welcome["caps"], serde_json::json!(["input", "stream"]));
        assert_eq!(welcome["pc"]["user"], "");
        assert_eq!(welcome["pc"]["macs"], serde_json::json!([]));
        c.say(serde_json::json!({"t":"key","vk":65,"down":true})).await;
        c.say(serde_json::json!({"t":"power","a":"sleep"})).await;
        let denied = c.next().await.unwrap();
        assert_eq!((denied["t"].as_str(), denied["code"].as_str()), (Some("error"), Some("forbidden")));
        c.say(serde_json::json!({"t":"fs.list","path":"C:/"})).await;
        assert_eq!(c.next().await.unwrap()["code"], "forbidden");
        c.say(serde_json::json!({"t":"ping"})).await;
        assert_eq!(c.next().await.unwrap()["t"], "pong");
        assert_eq!(*r.host.seen.lock().unwrap(), vec!["key"]);
        assert!(r.ctx.guest.any());
    }

    async fn down(r: &Rig) {
        r.server.reset().await;
        Mock::given(wiremock::matchers::any()).respond_with(ResponseTemplate::new(503)).mount(&r.server).await;
    }
    /// Connects with a grant and returns the pass the friend's app keeps.
    async fn passed(r: &Rig) -> String {
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(c.next().await.unwrap()["t"], "welcome");
        c.say(serde_json::json!({"t":"ways.sub"})).await;
        loop {
            let m = c.next().await.unwrap();
            if m["t"] == "ways" { break m["pass"].as_str().unwrap().to_string(); }
        }
    }

    #[tokio::test]
    async fn a_friend_stays_and_comes_back_while_the_accounts_are_down() {
        let r = rig("full", "always", true).await;
        let pass = passed(&r).await;
        // The pass is no way around a service that answers.
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":"","pass":pass})).await;
        assert_eq!(c.next().await.unwrap()["t"], "error");
        down(&r).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":"","pass":pass})).await;
        let welcome = c.next().await.unwrap();
        assert_eq!(welcome["t"], "welcome", "{welcome}");
        // Many rechecks later it is still there, with what the owner allowed.
        tokio::time::sleep(Duration::from_millis(500)).await;
        c.say(serde_json::json!({"t":"ping"})).await;
        assert_eq!(c.next().await.unwrap()["t"], "pong");
        let mut forged = connect(&r.ctx);
        forged.say(serde_json::json!({"t":"guest","grant":"","pass":pass.replace("view", "view,files")})).await;
        assert_eq!(forged.next().await.unwrap()["t"], "error");
    }

    #[tokio::test]
    async fn the_owner_is_asked_about_a_friend_who_needs_a_yes_while_the_accounts_are_down() {
        let r = rig("full", "ask", true).await;
        let pass = passed(&r).await;
        down(&r).await;
        let mut events = r.ctx.events.subscribe();
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":"","pass":pass})).await;
        assert_eq!(c.next().await.unwrap()["t"], "nearby.waiting");
        let id = loop {
            if let Event::NearbyAsk { id, device } = events.recv().await.unwrap() { assert_eq!(device, "@friend0"); break id; }
        };
        r.ctx.answer_nearby(&id, true);
        assert_eq!(c.next().await.unwrap()["t"], "welcome");
    }

    #[tokio::test]
    async fn a_friend_is_announced_with_the_device_they_connect_from() {
        let r = rig("full", "always", true).await;
        let mut events = r.ctx.events.subscribe();
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token(),"device":"Bed PC\u{7}"})).await;
        assert_eq!(c.next().await.unwrap()["t"], "welcome");
        let mut device = None;
        while let Ok(e) = events.try_recv() {
            if let Event::GuestConnected { device: d, .. } = e { device = Some(d); }
        }
        assert_eq!(device.as_deref(), Some("Bed PC"), "named, control characters dropped");
    }

    #[tokio::test]
    async fn a_view_only_friend_cannot_type_even_with_a_signed_keyboard_grant() {
        let r = rig("view", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(c.next().await.unwrap()["caps"], serde_json::json!(["stream"]));
        c.say(serde_json::json!({"t":"key","vk":65,"down":true})).await;
        c.say(serde_json::json!({"t":"ping"})).await;
        assert_eq!(c.next().await.unwrap()["t"], "pong");
        assert!(r.host.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_friend_is_told_when_the_owner_turns_their_input_off_mid_session() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(c.next().await.unwrap()["t"], "welcome");
        // Settling to the owner's choices at the start says nothing.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        r.server.reset().await;
        friends(&r.server, "view", "always").await;
        lease(&r.server, true).await;
        let access = loop {
            let m = c.next().await.expect("an access notice");
            if m["t"] == "access" { break m }
        };
        assert_eq!(access["off"], serde_json::json!(["keyboard", "mouse"]));
        assert_eq!(access["on"], serde_json::json!([]));
    }

    /// A streaming friend whose app can come back; what it says to do so.
    async fn streaming_friend(r: &Rig) -> (Conn, String) {
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token(),"keep":true})).await;
        let back = c.next().await.unwrap()["back"].as_str().expect("a word to come back with").to_string();
        (c, back)
    }

    #[tokio::test]
    async fn a_friend_comes_back_to_a_kept_stream_and_types_only_then() {
        let r = rig("full", "always", true).await;
        let (c, back) = streaming_friend(&r).await;
        let gate = r.host.gates.lock().unwrap()[0].clone();
        assert!(gate.keyboard());
        drop(c);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(gate.view() && gate.away() && !gate.keyboard() && !gate.mouse(), "the picture goes on, input doesn't");
        assert!(r.ctx.guest.has(&guest_id(0)));
        let mut again = connect(&r.ctx);
        again.say(serde_json::json!({"t":"guest","grant":"used up","keep":true,"back":back})).await;
        assert_eq!(again.next().await.unwrap()["back"], back.as_str());
        assert!(gate.keyboard() && !gate.away());
        assert!(r.host.gates.lock().unwrap()[1].same(&gate), "the stream's own gate goes on");
        assert!(r.host.gone.lock().unwrap().is_empty());
        // The old connection still looked open to the host this time.
        let mut third = connect(&r.ctx);
        third.say(serde_json::json!({"t":"guest","grant":"used up","keep":true,"back":back})).await;
        assert_eq!(third.next().await.unwrap()["t"], "welcome");
        assert!(again.next().await.is_none(), "the older connection ends");
    }

    #[tokio::test]
    async fn a_kept_stream_ends_with_the_friends_permission() {
        let r = rig("full", "always", true).await;
        let (c, back) = streaming_friend(&r).await;
        drop(c);
        tokio::time::sleep(Duration::from_millis(100)).await;
        r.ctx.guest.close_one(&guest_id(0), "owner");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*r.host.gone.lock().unwrap(), [guest_id(0)]);
        assert!(!r.ctx.guest.any());
        let mut again = connect(&r.ctx);
        again.say(serde_json::json!({"t":"guest","grant":token(),"keep":true,"back":back})).await;
        assert_eq!(again.next().await.unwrap()["code"], "guest_refused");
    }

    #[tokio::test]
    async fn a_friend_who_was_removed_meanwhile_does_not_come_back() {
        let r = rig("full", "always", true).await;
        let (c, back) = streaming_friend(&r).await;
        r.server.reset().await;
        friends(&r.server, "full", "always").await;
        lease(&r.server, false).await;
        drop(c);
        let mut again = connect(&r.ctx);
        again.say(serde_json::json!({"t":"guest","grant":"","keep":true,"back":back})).await;
        assert_eq!(again.next().await.unwrap()["code"], "guest_refused");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!r.ctx.guest.any());
    }

    #[tokio::test]
    async fn an_older_app_ends_its_stream_with_the_connection() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert!(c.next().await.unwrap().get("back").is_none());
        drop(c);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!r.ctx.guest.any());
    }

    #[tokio::test]
    async fn a_kept_stream_gives_its_place_to_a_real_connection_not_to_a_preview() {
        let r = rig("full", "always", true).await;
        let (c, _) = streaming_friend(&r).await;
        drop(c);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!r.ctx.guest.evict_idle(Some(&guest_id(0)), false));
        let mut again = connect(&r.ctx);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let (fresh, _) = signed(|_, c| {
            c["sub"] = guest_id(0).into();
            c["jti"] = request_id(1).into();
            c["aud"] = COMPUTER.into();
            c["iat"] = now.into();
            c["exp"] = (now + 30).into();
            c["permissions"] = serde_json::json!(["keyboard", "view"]);
        });
        r.server.reset().await;
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../cloud/accounts/test/fixtures/guest-grant.json")).unwrap();
        Mock::given(method("GET")).and(path("/.well-known/jwks.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "keys": fixture["keys"] })))
            .mount(&r.server).await;
        friends(&r.server, "full", "always").await;
        for n in [0u8, 1] {
            Mock::given(method("GET")).and(path(format!("/v1/host/requests/{}", request_id(n))))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
                    {"id":request_id(n),"guest":guest_id(0),"approved":["keyboard","view"],"state":"claimed","expires":1,"active":true})))
                .mount(&r.server).await;
        }
        again.say(serde_json::json!({"t":"guest","grant":fresh,"keep":true})).await;
        assert_eq!(again.next().await.unwrap()["t"], "welcome");
        assert_eq!(*r.host.gone.lock().unwrap(), [guest_id(0)], "the kept stream made room");
    }

    #[tokio::test]
    async fn a_grant_works_once() {
        let r = rig("full", "always", true).await;
        let grant = token();
        let mut first = connect(&r.ctx);
        first.say(serde_json::json!({"t":"guest","grant":grant})).await;
        assert_eq!(first.next().await.unwrap()["t"], "welcome");
        drop(first);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut again = connect(&r.ctx);
        again.say(serde_json::json!({"t":"guest","grant":grant})).await;
        assert_eq!(again.next().await.unwrap()["code"], "guest_refused");
    }

    #[tokio::test]
    async fn a_locked_pc_is_refused_and_the_grant_is_not_spent() {
        let r = rig("full", "always", true).await;
        r.host.locked.store(true, Ordering::SeqCst);
        let grant = token();
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":grant})).await;
        assert_eq!(c.next().await.unwrap()["code"], "locked");
        r.host.locked.store(false, Ordering::SeqCst);
        let mut again = connect(&r.ctx);
        again.say(serde_json::json!({"t":"guest","grant":grant})).await;
        assert_eq!(again.next().await.unwrap()["t"], "welcome");
    }

    #[tokio::test]
    async fn three_friends_connect_at_once_and_a_fourth_waits() {
        let r = rig("full", "always", true).await;
        let mut seats = Vec::new();
        for n in 0..3u8 {
            let mut c = connect(&r.ctx);
            c.say(serde_json::json!({"t":"guest","grant":token_for(n)})).await;
            assert_eq!(c.next().await.unwrap()["t"], "welcome", "friend {n}");
            seats.push(c);
        }
        assert_eq!(r.ctx.guest.count(), 3);
        let fourth_grant = token_for(3);
        let mut fourth = connect(&r.ctx);
        fourth.say(serde_json::json!({"t":"guest","grant":fourth_grant})).await;
        let refused = fourth.next().await.unwrap();
        assert_eq!((refused["code"].as_str(), refused["msg"].as_str()), (Some("busy"), Some("Three friends are already connected.")));
        // The refused grant was not spent: a seat opens and the same grant works.
        drop(seats.remove(0));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut retry = connect(&r.ctx);
        retry.say(serde_json::json!({"t":"guest","grant":fourth_grant})).await;
        assert_eq!(retry.next().await.unwrap()["t"], "welcome");
    }

    fn preview_token(n: u8) -> String {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let (token, _) = signed(|_, c| {
            c["sub"] = guest_id(n).into();
            c["jti"] = format!("00000000-0000-4000-8000-0000000000c{n}").into();
            c["aud"] = COMPUTER.into();
            c["iat"] = now.into();
            c["exp"] = (now + 30).into();
            c["permissions"] = serde_json::json!(["view"]);
        });
        token
    }
    #[tokio::test]
    async fn a_card_preview_gives_way_to_the_same_friend_and_to_a_full_house() {
        let r = rig("full", "always", true).await;
        // The lease for the preview request approves only view.
        for n in 0..4u8 {
            Mock::given(method("GET")).and(path(format!("/v1/host/requests/00000000-0000-4000-8000-0000000000c{n}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
                    {"id":format!("00000000-0000-4000-8000-0000000000c{n}"),"guest":guest_id(n),"approved":["view"],"state":"claimed","expires":1,"active":true})))
                .mount(&r.server).await;
        }
        let mut preview = connect(&r.ctx);
        preview.say(serde_json::json!({"t":"guest","grant":preview_token(0)})).await;
        assert_eq!(preview.next().await.unwrap()["t"], "welcome");
        // The same friend connecting for real replaces the preview.
        let mut real = connect(&r.ctx);
        real.say(serde_json::json!({"t":"guest","grant":token_for(0)})).await;
        assert_eq!(real.next().await.unwrap()["t"], "welcome");
        assert_eq!(r.ctx.guest.count(), 1);
        // Two more friends fill the house with previews. A fourth, real one still gets in.
        let mut held = Vec::new();
        for n in 1..3u8 {
            let mut c = connect(&r.ctx);
            c.say(serde_json::json!({"t":"guest","grant":preview_token(n)})).await;
            assert_eq!(c.next().await.unwrap()["t"], "welcome");
            held.push(c);
        }
        assert_eq!(r.ctx.guest.count(), 3);
        let mut fourth = connect(&r.ctx);
        fourth.say(serde_json::json!({"t":"guest","grant":token_for(3)})).await;
        assert_eq!(fourth.next().await.unwrap()["t"], "welcome");
        assert_eq!(r.ctx.guest.count(), 3);
        // A real session is never pushed out by another preview.
        let mut late = connect(&r.ctx);
        late.say(serde_json::json!({"t":"guest","grant":preview_token(0)})).await;
        assert_eq!(late.next().await.unwrap()["msg"], "You are already connected to this PC.");
    }

    #[tokio::test]
    async fn a_preview_is_quiet_until_the_friend_starts_a_stream() {
        let r = rig("full", "always", true).await;
        let mut events = r.ctx.events.subscribe();
        let id = "00000000-0000-4000-8000-0000000000c0";
        Mock::given(method("GET")).and(path(format!("/v1/host/requests/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
                {"id":id,"guest":guest_id(0),"approved":["view"],"state":"claimed","expires":1,"active":true})))
            .mount(&r.server).await;
        let mut preview = connect(&r.ctx);
        preview.say(serde_json::json!({"t":"guest","grant":preview_token(0)})).await;
        assert_eq!(preview.next().await.unwrap()["t"], "welcome");
        assert!(events.try_recv().is_err(), "a preview must not announce the friend");
        // The friend starts a stream on the same session: now the owner hears about it, once.
        let set: std::collections::BTreeSet<String> = ["view".to_string()].into();
        let roster = Roster::parse(&serde_json::json!([{"id":"x","handle":"x"}])).unwrap();
        let lease = Lease { guest: "x".into(), approved: set.clone(), active: true };
        let gate = admit(&roster, &lease, &set, "x").unwrap().gate().clone();
        gate.set_handle("friend0");
        let mut f = Filtered { inner: Box::new(Recorder(Default::default())), gate: gate.clone(), ctx: r.ctx.clone(), guest_id: guest_id(0) };
        f.on_msg(start());
        f.on_msg(start());
        assert!(matches!(events.try_recv(), Ok(Event::GuestConnected { handle, .. }) if handle == "friend0"));
        assert!(events.try_recv().is_err());
        assert!(!gate.is_preview());
    }

    /// Friend 0 again with another request, from `device`.
    async fn connects_again(r: &Rig, perms: &[&str], device: &str) -> (Conn, serde_json::Value) {
        let id = format!("00000000-0000-4000-8000-0000000000d{}", perms.len());
        Mock::given(method("GET")).and(path(format!("/v1/host/requests/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
                {"id":id,"guest":guest_id(0),"approved":perms,"state":"claimed","expires":1,"active":true})))
            .mount(&r.server).await;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let (grant, _) = signed(|_, c| {
            c["sub"] = guest_id(0).into();
            c["jti"] = id.clone().into();
            c["aud"] = COMPUTER.into();
            c["iat"] = now.into();
            c["exp"] = (now + 30).into();
            c["permissions"] = serde_json::json!(perms);
        });
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":grant,"device":device,"keep":true})).await;
        let answer = c.next().await.unwrap();
        (c, answer)
    }

    #[tokio::test]
    async fn a_silent_friend_gives_the_seat_back_and_one_who_pings_keeps_it() {
        let mut r = rig("full", "always", true).await;
        Arc::get_mut(&mut r.ctx).unwrap().idle = Duration::from_secs(2);
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(c.next().await.unwrap()["t"], "welcome");
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            c.say(serde_json::json!({"t":"ping"})).await;
        }
        assert!(r.ctx.guest.has(&guest_id(0)));
        // Silent from here, and never closed.
        tokio::time::sleep(Duration::from_millis(3500)).await;
        assert!(!r.ctx.guest.any());
        assert!(r.host.log.lock().unwrap().iter().any(|l| l == "friend 00000000: connection over, nothing heard"));
    }

    #[tokio::test]
    async fn a_silent_preview_stays() {
        let mut r = rig("full", "always", true).await;
        Arc::get_mut(&mut r.ctx).unwrap().idle = Duration::from_secs(2);
        let (_preview, welcome) = connects_again(&r, &["view"], "Laptop").await;
        assert_eq!(welcome["t"], "welcome");
        tokio::time::sleep(Duration::from_millis(3500)).await;
        assert!(r.ctx.guest.has(&guest_id(0)));
    }

    #[tokio::test]
    async fn the_same_device_takes_over_what_it_left_behind() {
        let r = rig("full", "always", true).await;
        let mut old = connect(&r.ctx);
        old.say(serde_json::json!({"t":"guest","grant":token(),"device":"Laptop","keep":true})).await;
        assert_eq!(old.next().await.unwrap()["t"], "welcome");
        // Another device of the friend, and a card preview, leave it alone.
        let (_other, refused) = connects_again(&r, &["keyboard", "view"], "Desktop").await;
        assert_eq!(refused["msg"], "You are already connected to this PC.");
        let (_preview, refused) = connects_again(&r, &["view"], "Laptop").await;
        assert_eq!(refused["code"], "busy");
        let (_new, welcome) = connects_again(&r, &["keyboard", "view"], "Laptop").await;
        assert_eq!(welcome["t"], "welcome");
        assert_eq!(r.ctx.guest.count(), 1);
        assert_eq!(old.next().await.unwrap()["code"], "guest_ended");
        let log = r.host.log.lock().unwrap().clone();
        assert!(log.iter().any(|l| l == "friend 00000000: refused, You are already connected to this PC."));
        assert!(log.iter().any(|l| l == "friend 00000000: session over (replaced)"));
        assert_eq!(log.iter().filter(|l| l.ends_with(": connected")).count(), 2);
    }

    #[tokio::test]
    async fn one_friend_cannot_hold_two_seats() {
        let r = rig("full", "always", true).await;
        let mut first = connect(&r.ctx);
        first.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(first.next().await.unwrap()["t"], "welcome");
        let mut twice = connect(&r.ctx);
        twice.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(twice.next().await.unwrap()["msg"], "You are already connected to this PC.");
    }

    #[tokio::test]
    async fn three_friends_stay_when_the_owner_streams_too() {
        let r = rig("full", "always", true).await;
        let mut seats = Vec::new();
        for n in 0..3u8 {
            let mut c = connect(&r.ctx);
            c.say(serde_json::json!({"t":"guest","grant":token_for(n)})).await;
            c.next().await.unwrap();
            seats.push(c);
        }
        let mut owner = OwnerWatch { inner: Box::new(Recorder(Default::default())), ctx: r.ctx.clone(), streaming: false };
        owner.on_msg(start());
        assert_eq!(r.ctx.guest.count(), 3, "the owner's stream takes no friend's seat");
        for c in seats.iter_mut() {
            assert!(tokio::time::timeout(std::time::Duration::from_millis(100), c.next()).await.is_err(), "the friend stays connected");
        }
    }

    #[tokio::test]
    async fn an_inactive_lease_or_a_garbage_grant_never_starts_a_session() {
        let r = rig("full", "always", false).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(c.next().await.unwrap()["code"], "guest_refused");
        assert!(!r.ctx.guest.any());
        let mut bad = connect(&r.ctx);
        bad.say(serde_json::json!({"t":"guest","grant":"not.a.token"})).await;
        assert_eq!(bad.next().await.unwrap()["code"], "guest_refused");
    }

    #[tokio::test]
    async fn revoking_the_lease_ends_a_running_session_and_closes_its_gate() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        assert_eq!(c.next().await.unwrap()["t"], "welcome");
        r.server.reset().await;
        Mock::given(method("GET")).and(path("/v1/host/friends"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([]))).mount(&r.server).await;
        lease(&r.server, true).await;
        let end = c.next().await.unwrap();
        assert_eq!((end["code"].as_str(), end["msg"].as_str()), (Some("guest_ended"), Some("Your access was changed or removed.")));
        assert!(!r.host.gates.lock().unwrap()[0].is_open());
    }

    #[tokio::test]
    async fn lowering_a_friend_to_view_only_stops_typing_without_ending_the_session() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        c.next().await.unwrap();
        r.server.reset().await;
        friends(&r.server, "view", "always").await;
        lease(&r.server, true).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        c.say(serde_json::json!({"t":"key","vk":65,"down":true})).await;
        c.say(serde_json::json!({"t":"ping"})).await;
        assert_eq!(c.next().await.unwrap()["t"], "pong");
        assert!(r.host.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn locking_the_pc_ends_a_running_session() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        c.next().await.unwrap();
        r.host.locked.store(true, Ordering::SeqCst);
        assert_eq!(c.next().await.unwrap()["msg"], "This PC was locked.");
    }

    #[tokio::test]
    async fn losing_contact_with_accounts_for_a_week_ends_a_running_session() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        c.next().await.unwrap();
        r.server.reset().await;
        Mock::given(method("GET")).and(path("/v1/host/friends")).respond_with(ResponseTemplate::new(503)).mount(&r.server).await;
        assert!(tokio::time::timeout(Duration::from_millis(500), c.next()).await.is_err(), "the last known friends count for some days");
        r.host.admission.a_week_passes();
        assert_eq!(c.next().await.unwrap()["msg"], "Lost contact with Secpar accounts.");
    }

    #[tokio::test]
    async fn the_owner_streaming_leaves_friends_connected_and_free_to_stream() {
        let r = rig("full", "always", true).await;
        let mut c = connect(&r.ctx);
        c.say(serde_json::json!({"t":"guest","grant":token()})).await;
        c.next().await.unwrap();
        let mut owner = OwnerWatch { inner: Box::new(Recorder(Default::default())), ctx: r.ctx.clone(), streaming: false };
        owner.on_msg(start());
        assert!(tokio::time::timeout(std::time::Duration::from_millis(200), c.next()).await.is_err(), "the friend stays connected");
        let set: std::collections::BTreeSet<String> = ["view".to_string()].into();
        let roster = Roster::parse(&serde_json::json!([{"id":"x","handle":"x"}])).unwrap();
        let lease = Lease { guest: "x".into(), approved: set.clone(), active: true };
        let gate = admit(&roster, &lease, &set, "x").unwrap().gate().clone();
        let mut f = Filtered { inner: Box::new(Recorder(Default::default())), gate, ctx: r.ctx.clone(), guest_id: guest_id(0) };
        assert_ne!(f.on_msg(start()).and_then(|m| serde_json::to_value(m).ok()).and_then(|v| v["code"].as_str().map(str::to_string)).as_deref(), Some("busy"));
        drop(owner);
        assert_eq!(r.ctx.guest.owner_streams.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod nearby_tests {
    use super::*;
    use crate::agent::{BoxFut, Event, Handlers};
    use crate::proto::PcInfo;
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;
    use std::time::Duration;

    #[derive(Default)]
    struct Store {
        open: bool,
        devices: Vec<(String, String)>,
    }
    impl crate::PairingStore for Store {
        fn take_otp(&mut self, _: &str) -> bool { false }
        fn add_device(&mut self, name: &str) -> std::io::Result<(String, String)> {
            let id = format!("dev{}", self.devices.len());
            self.devices.push((id.clone(), name.to_string()));
            Ok((id.clone(), format!("token-{id}")))
        }
        fn auth(&self, token: &str) -> Result<String, &'static str> {
            self.devices.iter().find(|(id, _)| format!("token-{id}") == token).map(|d| d.0.clone()).ok_or("unauthorized")
        }
        fn revoke(&mut self, _: &str) -> std::io::Result<()> { Ok(()) }
        fn has(&self, _: &str) -> bool { true }
        fn ticket(&self, _: &str) -> [u8; 32] { [0; 32] }
        fn nearby_open(&self) -> bool { self.open }
        fn close_nearby(&mut self) { self.open = false; }
    }
    struct Quiet;
    impl Session for Quiet {
        fn on_msg(&mut self, _: ClientMsg) -> Option<ServerMsg> { None }
    }
    struct Host;
    impl Handlers for Host {
        fn pc_info(&self) -> BoxFut<PcInfo> {
            Box::pin(async { PcInfo { id: "pc".into(), name: "Studio".into(), user: "owner".into(), macs: vec![], os: "test".into() } })
        }
        fn caps(&self) -> Vec<String> { vec![] }
        fn session(&self, _: &str, _: Outbox) -> Box<dyn Session> { Box::new(Quiet) }
        fn locked(&self) -> bool { false }
    }
    fn ctx(open: bool) -> (Arc<Ctx>, Arc<Mutex<Store>>) {
        let store = Arc::new(Mutex::new(Store { open, ..Default::default() }));
        let ctx = Arc::new(Ctx {
            home: Default::default(),
            store: store.clone(),
            relay_url: None,
            tls: None,
            intro: Default::default(),
            handlers: Arc::new(Host),
            idle: Duration::from_secs(5),
            sessions: Mutex::default(),
            in_use: Mutex::default(),
            events: tokio::sync::broadcast::channel(32).0,
            next_id: AtomicU64::new(0),
            relay: Mutex::default(),
            guest: Default::default(),
            nearby: Mutex::default(),
        });
        (ctx, store)
    }
    struct Conn {
        tx: mpsc::Sender<Message>,
        rx: mpsc::Receiver<Message>,
    }
    fn connect(ctx: &Arc<Ctx>, local: bool) -> Conn {
        let (tx, mut in_rx) = mpsc::channel::<Message>(64);
        let (out_tx, rx) = mpsc::channel::<Message>(64);
        let incoming = futures_util::stream::poll_fn(move |cx| in_rx.poll_recv(cx));
        let writer = Box::pin(futures_util::sink::unfold(out_tx, |out, m| async move { out.send(m).await.map(|_| out).map_err(|_| ()) }));
        tokio::spawn(serve(incoming, writer, ctx.clone(), local));
        Conn { tx, rx }
    }
    impl Conn {
        async fn say(&self, m: serde_json::Value) {
            self.tx.send(Message::text(m.to_string())).await.unwrap();
        }
        async fn next(&mut self) -> Option<serde_json::Value> {
            loop {
                match tokio::time::timeout(Duration::from_secs(3), self.rx.recv()).await {
                    Ok(Some(Message::Text(t))) => return serde_json::from_str(&t).ok(),
                    Ok(Some(_)) => continue,
                    _ => return None,
                }
            }
        }
    }

    #[test]
    fn only_private_link_local_and_loopback_count_as_the_same_network() {
        for ip in ["192.168.1.2", "10.0.0.5", "172.20.1.1", "127.0.0.1", "169.254.3.4", "::1", "fd00::1", "fe80::1", "::ffff:192.168.1.2"] {
            assert!(same_network(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.64.0.1", "2001:db8::1", "::ffff:8.8.8.8"] {
            assert!(!same_network(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn the_first_device_after_setup_is_trusted_then_the_window_closes() {
        let (ctx, store) = ctx(true);
        let mut c = connect(&ctx, true);
        c.say(serde_json::json!({"t":"nearby","device":"Living room TV"})).await;
        let m = c.next().await.unwrap();
        assert_eq!(m["t"], "paired");
        assert_eq!(m["token"], "token-dev0");
        assert!(!store.lock().unwrap().open, "one device only");
        // The second waits for an answer.
        let mut second = connect(&ctx, true);
        second.say(serde_json::json!({"t":"nearby","device":"Phone"})).await;
        assert_eq!(second.next().await.unwrap()["t"], "nearby.waiting");
    }

    #[tokio::test]
    async fn a_relayed_connection_never_asks() {
        let (ctx, store) = ctx(true);
        let mut c = connect(&ctx, false);
        c.say(serde_json::json!({"t":"nearby","device":"Phone"})).await;
        let m = c.next().await.unwrap();
        assert_eq!((m["t"].as_str(), m["code"].as_str()), (Some("error"), Some("not_nearby")));
        assert!(store.lock().unwrap().devices.is_empty());
    }

    #[tokio::test]
    async fn a_trusted_device_lets_a_new_one_in_and_the_host_sees_it() {
        let (ctx, store) = ctx(false);
        store.lock().unwrap().devices.push(("dev9".into(), "Laptop".into()));
        let mut events = ctx.events.subscribe();
        let mut trusted = connect(&ctx, true);
        trusted.say(serde_json::json!({"t":"hello","v":1,"token":"token-dev9","device":"Laptop"})).await;
        assert_eq!(trusted.next().await.unwrap()["t"], "welcome");
        let mut new = connect(&ctx, true);
        new.say(serde_json::json!({"t":"nearby","device":"Phone"})).await;
        assert_eq!(new.next().await.unwrap()["t"], "nearby.waiting");
        let ask = loop {
            let m = trusted.next().await.unwrap();
            if m["t"] == "nearby.ask" { break m; }
        };
        assert_eq!(ask["device"], "Phone");
        let id = ask["id"].as_str().unwrap().to_string();
        assert!(matches!(events.recv().await, Ok(Event::NearbyAsk { device, .. }) if device == "Phone"));
        trusted.say(serde_json::json!({"t":"nearby.answer","id":id,"allow":true})).await;
        assert_eq!(new.next().await.unwrap()["t"], "paired");
        assert_eq!(store.lock().unwrap().devices.len(), 2);
        let done = loop {
            let m = trusted.next().await.unwrap();
            if m["t"] == "nearby.done" { break m; }
        };
        assert_eq!(done["id"].as_str(), Some(id.as_str()));
    }

    #[tokio::test]
    async fn the_host_can_say_no() {
        let (ctx, store) = ctx(false);
        let mut events = ctx.events.subscribe();
        let mut new = connect(&ctx, true);
        new.say(serde_json::json!({"t":"nearby","device":"Phone"})).await;
        assert_eq!(new.next().await.unwrap()["t"], "nearby.waiting");
        let Ok(Event::NearbyAsk { id, .. }) = events.recv().await else { panic!("no ask") };
        assert!(ctx.answer_nearby(&id, false));
        assert!(!ctx.answer_nearby(&id, true), "answered once");
        let m = new.next().await.unwrap();
        assert_eq!((m["t"].as_str(), m["code"].as_str()), (Some("error"), Some("denied")));
        assert!(store.lock().unwrap().devices.is_empty());
    }
}
