//! TLS WebSocket agent on 48999 (docs/protocol.md).

mod session;
pub mod guest;
pub mod intro;
pub mod relay;
mod rooms;
pub use guest::{GuestAdmission, Pass};
pub use session::{Rx, Tx};

use crate::proto::{ClientMsg, PcInfo, ServerMsg};
use crate::{IdentitySource, PairingStore};
type DeviceId = String;

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio_rustls::rustls::{self, pki_types::PrivatePkcs8KeyDer};

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Largest WebSocket message accepted: an 8 MB clipboard image as base64, plus slack.
pub const MAX_FRAME: usize = 12 << 20;

/// One authenticated phone connection's state on the host side. Dropping it ends
/// everything the session started (held keys, subscriptions, pads, transfers).
pub trait Session: Send {
    /// An authenticated, sanitised message other than ping/pair/hello.
    fn on_msg(&mut self, m: ClientMsg) -> Option<ServerMsg>;
    /// A binary frame (file chunk).
    fn on_binary(&mut self, _b: &[u8]) -> Option<ServerMsg> {
        None
    }
}

/// Lets a session push to its phone at any time. Binary frames go through a small
/// bounded queue, so a fast producer (a file upload) waits for the socket.
#[derive(Clone)]
pub struct Outbox {
    ctl: mpsc::UnboundedSender<Out>,
    bin: mpsc::Sender<Bin>,
    /// The connection comes from the same network, not through the relay or the internet.
    local: bool,
}

/// What travels through the binary queue: frames, and messages that must not overtake them.
pub(crate) enum Bin {
    Frame(Vec<u8>),
    Then(ServerMsg),
}

impl Outbox {
    /// False once the session is gone.
    pub fn send(&self, m: ServerMsg) -> bool {
        self.ctl.send(Out::Msg(m)).is_ok()
    }
    pub async fn send_bin(&self, b: Vec<u8>) -> bool {
        self.bin.send(Bin::Frame(b)).await.is_ok()
    }
    /// For blocking threads (file upload).
    pub fn send_bin_blocking(&self, b: Vec<u8>) -> bool {
        self.bin.blocking_send(Bin::Frame(b)).is_ok()
    }
    /// Sends `m` after every binary frame queued so far (`file.end` after the last chunk).
    pub fn send_after_bin_blocking(&self, m: ServerMsg) -> bool {
        self.bin.blocking_send(Bin::Then(m)).is_ok()
    }
    /// Whether the device is on the same network as this computer.
    pub fn local(&self) -> bool {
        self.local
    }
    pub fn is_closed(&self) -> bool {
        self.ctl.is_closed()
    }

    /// An outbox with no socket behind it, and the end that reads what a session sent. For tests
    /// of `Session` implementations in other crates.
    /// An outbox that hands everything to whichever outbox `to` holds at the time: a stream that
    /// outlives its control connection keeps talking to the next one. Needs a Tokio runtime.
    pub fn forwarding(to: std::sync::Arc<std::sync::Mutex<Outbox>>) -> Outbox {
        let local = to.lock().unwrap().local;
        let (ctl, mut ctl_rx) = mpsc::unbounded_channel::<Out>();
        let (bin, mut bin_rx) = mpsc::channel::<Bin>(64);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    m = ctl_rx.recv() => {
                        let Some(m) = m else { break };
                        let o = to.lock().unwrap().clone();
                        let _ = o.ctl.send(m);
                    }
                    b = bin_rx.recv() => {
                        let Some(b) = b else { break };
                        let o = to.lock().unwrap().clone();
                        let _ = o.bin.send(b).await;
                    }
                }
            }
        });
        Outbox { ctl, bin, local }
    }
    pub fn pair() -> (Outbox, OutboxRx) {
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let (bin, bin_rx) = mpsc::channel(64);
        (Outbox { ctl, bin, local: true }, OutboxRx { ctl: ctl_rx, bin: bin_rx, frames: Default::default(), msgs: Default::default() })
    }
}

/// What a test `Outbox` received so far (see `Outbox::pair`).
pub struct OutboxRx {
    ctl: mpsc::UnboundedReceiver<Out>,
    bin: mpsc::Receiver<Bin>,
    frames: std::collections::VecDeque<Vec<u8>>,
    msgs: std::collections::VecDeque<ServerMsg>,
}

impl OutboxRx {
    /// The next control message, if one is waiting. Messages queued behind binary frames come
    /// out here too; the frames they skipped stay available from `bin`.
    pub fn msg(&mut self) -> Option<ServerMsg> {
        loop {
            if let Some(m) = self.msgs.pop_front() {
                return Some(m);
            }
            match self.ctl.try_recv() {
                Ok(Out::Msg(m)) => return Some(m),
                Ok(Out::Close(_)) => continue,
                Err(_) => {}
            }
            match self.bin.try_recv().ok()? {
                Bin::Frame(f) => self.frames.push_back(f),
                Bin::Then(m) => return Some(m),
            }
        }
    }
    /// The next binary frame, if one is waiting.
    pub fn bin(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some(f) = self.frames.pop_front() {
                return Some(f);
            }
            match self.bin.try_recv().ok()? {
                Bin::Frame(f) => return Some(f),
                Bin::Then(m) => self.msgs.push_back(m),
            }
        }
    }
}

/// What the agent needs from the rest of the host.
pub trait Handlers: Send + Sync + 'static {
    fn pc_info(&self) -> BoxFut<PcInfo>;
    /// Capabilities for `welcome`.
    fn caps(&self) -> Vec<String>;
    fn session(&self, device: &str, out: Outbox) -> Box<dyn Session>;
    /// For `welcome.locked`.
    fn locked(&self) -> bool {
        false
    }
    /// Whether a friend must be refused or stopped because the desktop is locked. Unlike
    /// `locked`, a host that cannot tell should answer true.
    fn guest_locked(&self) -> bool {
        self.locked()
    }
    /// Friend sessions. None (the default) refuses every guest.
    fn guests(&self) -> Option<Arc<GuestAdmission>> {
        None
    }
    /// A local reason to refuse friends right now (sharing switched off), as a short message.
    fn guest_refusal(&self) -> Option<&'static str> {
        None
    }
    /// The platform session for a friend. The agent filters it by `gate`; the platform also
    /// hands `gate` to its stream and UDP input paths.
    fn guest_session(&self, _gate: &crate::guest_policy::Gate, _guest: &str, _out: Outbox) -> Option<Box<dyn Session>> {
        None
    }
    /// Whether the platform kept the stream of this friend, whose connection just dropped.
    fn guest_kept(&self, _guest: &str) -> bool {
        false
    }
    /// A friend whose stream was kept didn't come back, or may not: ends the stream.
    fn guest_gone(&self, _guest: &str) {}
    /// A line for the host's own log.
    fn log(&self, _line: &str) {}
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Paired { device: DeviceId },
    Connected { device: DeviceId },
    Disconnected { device: DeviceId },
    /// `device` is the name of the friend's device, empty when its app is older than 4.3.2.
    GuestConnected { guest: String, handle: String, device: String },
    GuestDisconnected { guest: String },
    /// A device on the same network asks to be let in: show Allow and Deny, answer with
    /// [`AgentHandle::answer_nearby`].
    NearbyAsk { id: String, device: String },
    /// That ask was answered or ran out.
    NearbyDone { id: String },
}

pub(crate) enum Out {
    Msg(ServerMsg),
    Close(&'static str),
}

pub(crate) struct Ctx {
    pub store: Arc<Mutex<dyn PairingStore>>,
    pub relay_url: Option<String>,
    pub handlers: Arc<dyn Handlers>,
    /// TLS with this host's certificate, for sealed connections through the relay.
    pub tls: Option<tokio_rustls::TlsAcceptor>,
    /// The owner's own account server, when this host can run one.
    pub home: std::sync::OnceLock<crate::home::Home>,
    pub idle: Duration,
    pub sessions: Mutex<HashMap<u64, (DeviceId, mpsc::UnboundedSender<Out>)>>,
    /// Sessions the device actually uses. Another computer of the owner keeps a session open
    /// for card previews; that alone is not "connected".
    pub(crate) in_use: Mutex<std::collections::HashSet<u64>>,
    pub events: broadcast::Sender<Event>,
    next_id: AtomicU64,
    /// The rendezvous socket's outbox while it's connected.
    relay: Mutex<Option<mpsc::Sender<tokio_tungstenite::tungstenite::Message>>>,
    pub guest: guest::GuestState,
    /// Devices nearby waiting for a yes: id → (name, where the answer goes).
    pub(crate) nearby: Mutex<HashMap<String, (String, tokio::sync::oneshot::Sender<bool>)>>,
    pub(crate) intro: intro::Intro,
}

impl Ctx {
    /// Whether a room's device is still one of the owner's, or a friend's.
    pub(crate) async fn knows(&self, dev: &str) -> bool {
        match dev.strip_prefix("g_") {
            Some(guest) => match self.handlers.guests() {
                Some(g) => g.is_friend(guest).await,
                None => false,
            },
            None => self.store.lock().unwrap().has(dev),
        }
    }

    pub fn register(&self, dev: &DeviceId, tx: mpsc::UnboundedSender<Out>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.sessions.lock().unwrap().insert(id, (dev.clone(), tx));
        id
    }

    /// The first message that is more than background upkeep makes the session count as connected.
    /// Preview pictures, network checks, the controller type and the clipboard subscription come
    /// from apps that only show this computer in their list (Android sends the controller type on
    /// every connection), so they never make anyone "connected".
    pub fn used(&self, id: u64, m: &ClientMsg) {
        if is_background(m) || !self.in_use.lock().unwrap().insert(id) {
            return;
        }
        if let Some((dev, _)) = self.sessions.lock().unwrap().get(&id) {
            let _ = self.events.send(Event::Connected { device: dev.clone() });
        }
    }

    /// Asks the host and every trusted device whether `device` may come in. False after two
    /// minutes without an answer.
    pub(crate) async fn ask_nearby(&self, device: &str) -> bool {
        let id = crate::pairing_codes::random_id();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.nearby.lock().unwrap().insert(id.clone(), (device.to_string(), tx));
        let _ = self.events.send(Event::NearbyAsk { id: id.clone(), device: device.to_string() });
        self.tell_owners(ServerMsg::NearbyAsk { id: id.clone(), device: device.to_string() });
        let allowed = matches!(tokio::time::timeout(Duration::from_secs(120), rx).await, Ok(Ok(true)));
        self.nearby.lock().unwrap().remove(&id);
        let _ = self.events.send(Event::NearbyDone { id: id.clone() });
        self.tell_owners(ServerMsg::NearbyDone { id });
        allowed
    }

    /// The first answer wins; false when there is no such ask (already answered or gone).
    pub(crate) fn answer_nearby(&self, id: &str, allow: bool) -> bool {
        match self.nearby.lock().unwrap().remove(id) {
            Some((_, tx)) => tx.send(allow).is_ok(),
            None => false,
        }
    }

    fn tell_owners(&self, m: ServerMsg) {
        for (_, tx) in self.sessions.lock().unwrap().values() {
            let _ = tx.send(Out::Msg(m.clone()));
        }
    }

    pub fn unregister(&self, id: u64) {
        let was_used = self.in_use.lock().unwrap().remove(&id);
        if let Some((dev, _)) = self.sessions.lock().unwrap().remove(&id).filter(|_| was_used) {
            let _ = self.events.send(Event::Disconnected { device: dev });
        }
    }
}

/// Messages an app sends without anyone using this computer.
fn is_background(m: &ClientMsg) -> bool {
    matches!(m, ClientMsg::ThumbSub { .. } | ClientMsg::Net | ClientMsg::PadKind { .. } | ClientMsg::ClipSub { .. } | ClientMsg::NearbyAnswer { .. }
        | ClientMsg::WaysSub | ClientMsg::IntroRoom { .. } | ClientMsg::IntroWait { .. })
}

#[cfg(test)]
mod connected_tests {
    use super::*;

    #[test]
    fn previews_and_settings_never_count_as_connected() {
        for m in [ClientMsg::ThumbSub { on: true, hd: false }, ClientMsg::Net, ClientMsg::PadKind { kind: crate::pad::PadKind::Ds4 }, ClientMsg::ClipSub { on: true }] {
            assert!(is_background(&m), "{m:?}");
        }
        assert!(!is_background(&ClientMsg::Key { vk: 0x41, down: true, pos: None }));
        assert!(!is_background(&ClientMsg::MediaSub { on: true }));
    }
}

#[derive(Clone)]
pub struct AgentHandle {
    pub addr: SocketAddr,
    ctx: Arc<Ctx>,
}

impl AgentHandle {
    /// Revokes the device and closes only its sessions with `revoked`. The Worker hears it now,
    /// or on its next connection.
    pub fn revoke(&self, device: &str) {
        let _ = self.ctx.store.lock().unwrap().revoke(device);
        self.stop_waiting_for(device);
        if let Some(tx) = self.ctx.relay.lock().unwrap().as_ref() {
            let _ = tx.try_send(revoke_envelope(device));
        }
        for (dev, tx) in self.ctx.sessions.lock().unwrap().values() {
            if dev == device {
                let _ = tx.send(Out::Close("revoked"));
            }
        }
    }

    /// Account ids of friends with a running session.
    pub fn guests(&self) -> Vec<String> {
        self.ctx.guest.ids()
    }

    /// Ends a friend's session now.
    pub fn disconnect_guest(&self, guest: &str) {
        self.ctx.guest.close_one(guest, "owner");
    }

    /// Ends the sessions of one of the owner's devices now. It stays paired.
    pub fn disconnect(&self, device: &str) {
        for (dev, tx) in self.ctx.sessions.lock().unwrap().values() {
            if dev == device {
                let _ = tx.send(Out::Close("disconnected"));
            }
        }
    }

    /// Takes connections from outside on `bind` as well. They never count as coming from this
    /// computer's own network, whatever address the router shows.
    pub fn set_home(&self, home: crate::home::Home) {
        let mut ways = self.ctx.intro.ways.subscribe();
        let to = home.clone();
        if self.ctx.home.set(home).is_err() { return; }
        tokio::spawn(async move {
            loop {
                let now = ways.borrow_and_update().clone();
                to.set_ways(now);
                if ways.changed().await.is_err() { return; }
            }
        });
    }
    pub async fn listen_outside(&self, bind: SocketAddr) -> std::io::Result<Outside> {
        let listener = if bind.is_ipv6() {
            let socket = socket2::Socket::new(socket2::Domain::IPV6, socket2::Type::STREAM, None)?;
            // Windows keeps IPv4 out unless told otherwise.
            socket.set_only_v6(false)?;
            #[cfg(unix)]
            socket.set_reuse_address(true)?;
            socket.set_nonblocking(true)?;
            socket.bind(&bind.into())?;
            socket.listen(64)?;
            tokio::net::TcpListener::from_std(socket.into())?
        } else {
            tokio::net::TcpListener::bind(bind).await?
        };
        let addr = listener.local_addr()?;
        let Some(acceptor) = self.ctx.tls.clone() else { return Err(std::io::Error::other("no certificate")) };
        let task = tokio::spawn(accept(listener, acceptor, self.ctx.clone(), true)).abort_handle();
        Ok(Outside { addr, task })
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.ctx.events.subscribe()
    }

    /// Sends to every open session of every phone.
    pub fn broadcast(&self, m: ServerMsg) {
        for (_, tx) in self.ctx.sessions.lock().unwrap().values() {
            let _ = tx.send(Out::Msg(m.clone()));
        }
    }

    /// Sends to every open session of `device`; returns how many got it.
    pub fn send(&self, device: &str, m: ServerMsg) -> usize {
        let sessions = self.ctx.sessions.lock().unwrap();
        sessions
            .values()
            .filter(|(d, tx)| d == device && tx.send(Out::Msg(m.clone())).is_ok())
            .count()
    }

    pub fn set_relay(&self, tx: Option<mpsc::Sender<tokio_tungstenite::tungstenite::Message>>) {
        *self.ctx.relay.lock().unwrap() = tx;
    }

    /// Runs the agent protocol over a relayed connection, exactly as over a direct one.
    pub async fn serve(&self, rx: impl session::Rx, tx: impl session::Tx) {
        self.serve_relayed(rx, tx, false).await
    }

    pub(crate) async fn serve_relayed(&self, rx: impl session::Rx, tx: impl session::Tx, sealed_only: bool) {
        session::relayed(rx, tx, self.ctx.clone(), sealed_only).await
    }

    /// Device ids with an open session (one entry per session).
    /// Every open owner session, previews included.
    pub fn registered(&self) -> Vec<DeviceId> {
        self.ctx.sessions.lock().unwrap().values().map(|(d, _)| d.clone()).collect()
    }

    /// The host's own answer to a device nearby (its Allow or Deny).
    pub fn answer_nearby(&self, id: &str, allow: bool) -> bool {
        self.ctx.answer_nearby(id, allow)
    }

    /// Devices nearby waiting for an answer: (id, name).
    pub fn nearby_waiting(&self) -> Vec<(String, String)> {
        self.ctx.nearby.lock().unwrap().iter().map(|(id, (name, _))| (id.clone(), name.clone())).collect()
    }

    pub fn connected(&self) -> Vec<DeviceId> {
        self.ctx
            .sessions
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| self.ctx.in_use.lock().unwrap().contains(id))
            .map(|(_, (d, _))| d.clone())
            .collect()
    }
}

pub struct Agent;

impl Agent {
    pub async fn start(
        identity: &dyn IdentitySource,
        store: Arc<Mutex<dyn PairingStore>>,
        handlers: Arc<dyn Handlers>,
        bind: SocketAddr,
        idle: Duration,
        relay_url: Option<String>,
    ) -> std::io::Result<AgentHandle> {
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(std::io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(
            vec![identity.certificate().to_vec().into()],
            PrivatePkcs8KeyDer::from(identity.private_key().to_vec()).into(),
        )
        .map_err(std::io::Error::other)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
        let listener = tokio::net::TcpListener::bind(bind).await?;
        let addr = listener.local_addr()?;
        let ctx = Arc::new(Ctx {
            home: Default::default(),
            store,
            relay_url,
            handlers,
            tls: Some(acceptor.clone()),
            idle,
            sessions: Mutex::default(),
            in_use: Mutex::default(),
            events: broadcast::channel(32).0,
            next_id: AtomicU64::new(0),
            relay: Mutex::default(),
            guest: Default::default(),
            nearby: Mutex::default(),
            intro: Default::default(),
        });
        tokio::spawn(accept(listener, acceptor, ctx.clone(), false));
        Ok(AgentHandle { addr, ctx })
    }
}

/// The listener for connections from outside. Dropping it stops taking new ones.
pub struct Outside {
    pub addr: SocketAddr,
    task: tokio::task::AbortHandle,
}
impl Drop for Outside {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Connections from outside that have not said who they are yet.
const STRANGERS: usize = 24;

async fn accept(listener: tokio::net::TcpListener, acceptor: tokio_rustls::TlsAcceptor, ctx: Arc<Ctx>, outside: bool) {
    let strangers = Arc::new(tokio::sync::Semaphore::new(STRANGERS));
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let _ = tcp.set_nodelay(true);
        let place = if outside {
            // Full: closed at once, so a flood can't pile up here.
            let Ok(place) = strangers.clone().try_acquire_owned() else { continue };
            Some(place)
        } else {
            None
        };
        tokio::spawn(session::run(tcp, acceptor.clone(), ctx.clone(), place));
    }
}

/// Existing rendezvous envelope; no platform-specific host state is required.
pub fn revoke_envelope(device: &str) -> tokio_tungstenite::tungstenite::Message {
    tokio_tungstenite::tungstenite::Message::text(
        serde_json::json!({"o":"revoke","dev":device}).to_string(),
    )
}

#[cfg(test)]
mod outbox_tests {
    use super::*;

    #[tokio::test]
    async fn test_outbox_delivers_messages_and_frames_in_order_and_reports_a_closed_peer() {
        let (out, mut rx) = Outbox::pair();
        assert!(rx.msg().is_none() && rx.bin().is_none());
        assert!(out.send(ServerMsg::Pong));
        assert!(out.send(ServerMsg::Ok { of: "x".into() }));
        assert!(out.send_bin(vec![2, 1]).await);
        assert_eq!(rx.msg(), Some(ServerMsg::Pong));
        assert_eq!(rx.msg(), Some(ServerMsg::Ok { of: "x".into() }));
        assert_eq!(rx.bin(), Some(vec![2, 1]));
        assert!(!out.is_closed());
        drop(rx);
        assert!(out.is_closed());
        assert!(!out.send(ServerMsg::Pong));
    }
}
