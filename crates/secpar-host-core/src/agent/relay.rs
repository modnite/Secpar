//! Platform-neutral Worker multiplexing. Sessions still use the agent's own auth.
//! Bounded queues and cancellation keep a stalled relay from retaining sessions.
use super::{revoke_envelope, AgentHandle, MAX_FRAME};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, Notify, OwnedSemaphorePermit, Semaphore},
    task::{AbortHandle, JoinSet},
};
use tokio_tungstenite::tungstenite::Message;

const MAX_PEERS: usize = 16;
const QUEUED_BYTES: usize = 16 << 20;
/// How long the socket may take for a message: this, and its size at about 1 Mbps. A picture on the
/// clipboard is 11 MB, which no 18 Mbps upload sends in the 5 s that used to be the limit for all
/// of them; the connection then ended for every device on it.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const SLOWEST_BYTES_PER_SECOND: u64 = 128 << 10;
/// The Worker answers a ping at once. Without an answer the connection is dead, and devices that
/// connect meanwhile reach nobody.
const PING_EVERY: Duration = Duration::from_secs(15);
const SILENT_FOR: Duration = Duration::from_secs(40);
/// Messages from one device that may wait for its session. A sealed connection splits a large
/// message into 64 KB pieces; the bytes have their own limit.
const WAITING_IN: usize = 512;
/// Messages one device may have waiting; its session waits for a place.
const WAITING: usize = 4;
/// Up to this size a message goes before the other devices' file chunks and pictures.
const SMALL: usize = 16 << 10;

struct Queued {
    message: Message,
    _permit: OwnedSemaphorePermit,
    _place: Option<OwnedSemaphorePermit>,
}
fn queued(message: Message, budget: &Arc<Semaphore>) -> Option<Queued> {
    if message.len() > MAX_FRAME + 64 {
        return None;
    }
    let permit = budget
        .clone()
        .try_acquire_many_owned(message.len().max(1).try_into().ok()?)
        .ok()?;
    Some(Queued {
        message,
        _permit: permit,
        _place: None,
    })
}
struct Peer {
    input: mpsc::Sender<Queued>,
    abort: AbortHandle,
    generation: u64,
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.abort.abort();
    }
}
struct RelayRegistration(AgentHandle);
impl Drop for RelayRegistration {
    fn drop(&mut self) {
        self.0.set_relay(None);
    }
}

#[derive(Debug, PartialEq)]
enum Incoming {
    Open(u32),
    Close(u32),
    Data(u32, Message),
}
fn parse(message: Message) -> Option<Incoming> {
    #[derive(Deserialize)]
    struct Envelope {
        c: u32,
        o: Option<String>,
        m: Option<String>,
    }
    match message {
        Message::Binary(bytes) if bytes.len() >= 4 => Some(Incoming::Data(
            u32::from_be_bytes(bytes[..4].try_into().ok()?),
            Message::Binary(bytes.slice(4..)),
        )),
        Message::Text(text) => {
            let e: Envelope = serde_json::from_str(&text).ok()?;
            match (e.o.as_deref(), e.m) {
                (Some("open"), None) => Some(Incoming::Open(e.c)),
                (Some("close"), None) => Some(Incoming::Close(e.c)),
                (None, Some(text)) => Some(Incoming::Data(e.c, Message::text(text))),
                _ => None,
            }
        }
        _ => None,
    }
}
fn close(cid: u32) -> Message {
    Message::text(serde_json::json!({"c":cid,"o":"close"}).to_string())
}
fn envelope(cid: u32, message: Message) -> Option<Message> {
    match message {
        Message::Text(text) => Some(Message::text(
            serde_json::json!({"c":cid,"m":text.as_str()}).to_string(),
        )),
        Message::Binary(bytes) => {
            let mut data = Vec::with_capacity(4 + bytes.len());
            data.extend_from_slice(&cid.to_be_bytes());
            data.extend_from_slice(&bytes);
            Some(Message::binary(data))
        }
        _ => None,
    }
}
async fn write(writer: &mut (impl Sink<Message> + Unpin), message: Message) -> bool {
    let most = WRITE_TIMEOUT + Duration::from_secs(message.len() as u64 / SLOWEST_BYTES_PER_SECOND);
    matches!(
        tokio::time::timeout(most, writer.send(message)).await,
        Ok(Ok(()))
    )
}

/// What waits for the socket, per device. They used to share one queue of 32 messages: a file
/// transfer filled it with 8 MB, and everyone else's input and sign-in waited behind that.
#[derive(Default)]
struct Outgoing {
    state: Mutex<Waiting>,
    more: Notify,
    writing: AtomicBool,
}
#[derive(Default)]
struct Waiting {
    /// Closes, revocations and pings: before everything else.
    first: VecDeque<Message>,
    peers: BTreeMap<u32, VecDeque<Queued>>,
    /// The device served last; the next one in turn goes now.
    last: u32,
}
impl Outgoing {
    fn first(&self, message: Message) {
        self.state.lock().unwrap().first.push_back(message);
        self.more.notify_one();
    }
    fn push(&self, cid: u32, message: Queued) {
        self.state.lock().unwrap().peers.entry(cid).or_default().push_back(message);
        self.more.notify_one();
    }
    /// The device is gone, and what waited for it with it.
    fn forget(&self, cid: u32) {
        self.state.lock().unwrap().peers.remove(&cid);
    }
    fn take(&self) -> Option<(Message, Option<Queued>)> {
        let mut s = self.state.lock().unwrap();
        if let Some(m) = s.first.pop_front() {
            return Some((m, None));
        }
        let after = s.last;
        let turn = |small: bool| {
            let ready = |(cid, q): (&u32, &VecDeque<Queued>)| q.front().filter(|q| !small || q.message.len() <= SMALL).map(|_| *cid);
            s.peers.range(after.saturating_add(1)..).find_map(ready).or_else(|| s.peers.iter().find_map(ready))
        };
        let cid = turn(true).or_else(|| turn(false))?;
        s.last = cid;
        let q = s.peers.get_mut(&cid)?;
        let next = q.pop_front()?;
        if q.is_empty() {
            s.peers.remove(&cid);
        }
        Some((next.message.clone(), Some(next)))
    }
    /// Writes what waits, until a write fails.
    async fn run(&self, writer: &mut (impl Sink<Message> + Unpin)) {
        loop {
            while let Some((message, _held)) = self.take() {
                self.writing.store(true, Ordering::Relaxed);
                if !write(writer, message).await {
                    return;
                }
                self.writing.store(false, Ordering::Relaxed);
            }
            self.more.notified().await;
        }
    }
}

/// Serve one already-authenticated host WebSocket. The platform owns TLS,
/// registration/reconnect policy and persistent revoked ids. Cancellation drops
/// the registration and aborts every child agent session, releasing its inputs.
pub async fn serve<E>(
    agent: AgentHandle,
    incoming: impl Stream<Item = Result<Message, E>> + Unpin,
    writer: impl Sink<Message> + Unpin,
    revoked: Vec<String>,
) -> &'static str {
    carry(agent, incoming, writer, revoked, false).await
}

/// The same at another computer that makes introductions: sealed connections only, and removed
/// devices are none of its business.
pub(crate) async fn serve_sealed<E>(
    agent: AgentHandle,
    incoming: impl Stream<Item = Result<Message, E>> + Unpin,
    writer: impl Sink<Message> + Unpin,
) -> &'static str {
    carry(agent, incoming, writer, vec![], true).await
}

async fn carry<E>(
    agent: AgentHandle,
    mut incoming: impl Stream<Item = Result<Message, E>> + Unpin,
    mut writer: impl Sink<Message> + Unpin,
    revoked: Vec<String>,
    sealed_only: bool,
) -> &'static str {
    let (control, mut control_rx) = mpsc::channel(32);
    let _registration = (!sealed_only).then(|| {
        agent.set_relay(Some(control.clone()));
        RelayRegistration(agent.clone())
    });
    for device in revoked {
        if !write(&mut writer, revoke_envelope(&device)).await {
            return "a write failed or timed out";
        }
    }
    let out = Arc::new(Outgoing::default());
    let mut writing = std::pin::pin!(out.run(&mut writer));
    let input_budget = Arc::new(Semaphore::new(QUEUED_BYTES));
    let output_budget = Arc::new(Semaphore::new(QUEUED_BYTES));
    let mut peers = HashMap::<u32, Peer>::new();
    let mut tasks = JoinSet::new();
    let mut generation = 0u64;
    let mut ping = tokio::time::interval_at(
        tokio::time::Instant::now() + PING_EVERY,
        PING_EVERY,
    );
    let mut last_rx = tokio::time::Instant::now();
    // Why the Worker connection ended, for the host log (every phone on it goes with it).
    let why: &'static str = loop {
        tokio::select! {
            message = incoming.next() => {
                let message = match message {
                    Some(Ok(m)) => m,
                    Some(Err(_)) => break "the connection failed",
                    None => break "the Worker closed the connection",
                };
                if matches!(message,Message::Close(_)) { break "the Worker closed the connection"; }
                if message.len() > MAX_FRAME+64 { break "an oversized frame arrived"; }
                last_rx = tokio::time::Instant::now();
                match parse(message) {
                    Some(Incoming::Open(cid)) => {
                        if peers.contains_key(&cid) || peers.len() >= MAX_PEERS {
                            peers.remove(&cid);
                            out.forget(cid);
                            out.first(close(cid));
                            continue;
                        }
                        let (tx,mut rx) = mpsc::channel::<Queued>(WAITING_IN);
                        generation = generation.wrapping_add(1);
                        let current = generation;
                        let (agent,out,budget) = (agent.clone(),out.clone(),output_budget.clone());
                        let abort = tasks.spawn(async move {
                            let places = Arc::new(Semaphore::new(WAITING));
                            let (close_out, close_budget) = (out.clone(), budget.clone());
                            let input = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)).map(|q|q.message);
                            let output = Box::pin(futures_util::sink::unfold(out,move |out,message| {
                                let (budget,places) = (budget.clone(),places.clone());
                                async move {
                                    if let Some(message) = envelope(cid,message).filter(|m|m.len()<=MAX_FRAME+64) {
                                        let place = places.acquire_owned().await.map_err(|_|())?;
                                        let permit = budget.acquire_many_owned(message.len().max(1) as u32).await.map_err(|_|())?;
                                        out.push(cid,Queued {message,_permit:permit,_place:Some(place)});
                                    }
                                    Ok::<_,()>(out)
                                }
                            }));
                            agent.serve_relayed(input,output,sealed_only).await;
                            // Keep close behind the session's queued replies; a
                            // separate control queue could overtake an auth error.
                            let message = close(cid);
                            if let Ok(permit) = close_budget.acquire_many_owned(message.len() as u32).await {
                                close_out.push(cid,Queued {message,_permit:permit,_place:None});
                            }
                            (cid,current)
                        });
                        peers.insert(cid,Peer {input:tx,abort,generation:current});
                    }
                    Some(Incoming::Close(cid)) => {
                        // The Worker closed this phone: end its session, then confirm.
                        if peers.remove(&cid).is_some() {
                            tokio::task::yield_now().await;
                            out.forget(cid);
                            out.first(close(cid));
                        }
                    }
                    Some(Incoming::Data(cid,message)) => {
                        let Some(peer) = peers.get(&cid) else { continue; };
                        let accepted = queued(message,&input_budget).is_some_and(|q|peer.input.try_send(q).is_ok());
                        if !accepted {
                            peers.remove(&cid);
                            out.forget(cid);
                            out.first(close(cid));
                        }
                    }
                    None => {} // Includes the Worker's plain "pong".
                }
            }
            Some(message) = control_rx.recv() => out.first(message),
            // Beside the reading: one device's large message used to hold up everyone's input.
            () = &mut writing => break "a write failed or timed out",
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                if let Ok((cid,current)) = done {
                    if peers.get(&cid).is_some_and(|p|p.generation==current) { peers.remove(&cid); }
                }
            }
            _ = ping.tick() => {
                // A ping behind a large message hasn't left yet; that write has its own limit.
                if last_rx.elapsed()>SILENT_FOR && !out.writing.load(Ordering::Relaxed) { break "nothing arrived for 40 s"; }
                out.first(Message::text("ping"));
            }
        }
    };
    // JoinSet also aborts on cancellation, including while the socket writer stalls.
    peers.clear();
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    why
}

#[cfg(test)]
mod tests {
    use super::super::{BoxFut, Ctx, Handlers, Outbox, Session};
    use super::*;
    use crate::{
        proto::{ClientMsg, PcInfo, ServerMsg},
        PairingStore,
    };
    use std::sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Mutex,
    };
    use tokio::sync::broadcast;

    struct Store {
        revoked: bool,
    }
    impl PairingStore for Store {
        fn take_otp(&mut self, _: &str) -> bool {
            false
        }
        fn add_device(&mut self, _: &str) -> std::io::Result<(String, String)> {
            unreachable!()
        }
        fn auth(&self, token: &str) -> Result<String, &'static str> {
            match token {
                "one" if !self.revoked => Ok("dev1".into()),
                "two" => Ok("dev2".into()),
                _ => Err("unauthorized"),
            }
        }
        fn revoke(&mut self, id: &str) -> std::io::Result<()> {
            if id == "dev1" {
                self.revoked = true;
            }
            Ok(())
        }
        fn has(&self, _: &str) -> bool { true }
        fn ticket(&self, _: &str) -> [u8; 32] {
            [0; 32]
        }
    }
    struct Sessions(Arc<AtomicUsize>);
    impl Handlers for Sessions {
        fn pc_info(&self) -> BoxFut<PcInfo> {
            Box::pin(async {
                PcInfo {
                    id: "fixture".into(),
                    name: "Fixture".into(),
                    user: String::new(),
                    macs: vec![],
                    os: "test".into(),
                }
            })
        }
        fn caps(&self) -> Vec<String> {
            vec!["input".into()]
        }
        fn session(&self, _: &str, _: Outbox) -> Box<dyn Session> {
            Box::new(HeldInput(self.0.clone()))
        }
    }
    struct HeldInput(Arc<AtomicUsize>);
    impl Session for HeldInput {
        fn on_msg(&mut self, _: ClientMsg) -> Option<ServerMsg> {
            None
        }
    }
    impl Drop for HeldInput {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    struct Fixture {
        agent: AgentHandle,
        input: mpsc::Sender<Message>,
        output: mpsc::Receiver<Message>,
        task: tokio::task::JoinHandle<&'static str>,
        dropped: Arc<AtomicUsize>,
    }
    fn fixture(output_capacity: usize) -> Fixture {
        let dropped = Arc::new(AtomicUsize::new(0));
        let agent = AgentHandle {
            addr: "127.0.0.1:0".parse().unwrap(),
            ctx: Arc::new(Ctx {
                home: Default::default(),
                store: Arc::new(Mutex::new(Store { revoked: false })),
                relay_url: None,
                tls: None,
                intro: Default::default(),
                handlers: Arc::new(Sessions(dropped.clone())),
                idle: Duration::from_secs(60),
                sessions: Mutex::default(),
                in_use: Mutex::default(),
                events: broadcast::channel(32).0,
                next_id: AtomicU64::new(0),
                relay: Mutex::default(),
                guest: Default::default(),
                nearby: Mutex::default(),
            }),
        };
        let (input, mut rx) = mpsc::channel(128);
        let (tx, output) = mpsc::channel(output_capacity);
        let incoming =
            futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)).map(Ok::<Message, ()>);
        let writer = Box::pin(futures_util::sink::unfold(tx, |tx, message| async move {
            tx.send(message).await.map(|_| tx)
        }));
        let task = tokio::spawn(serve(agent.clone(), incoming, writer, vec![]));
        Fixture {
            agent,
            input,
            output,
            task,
            dropped,
        }
    }
    async fn connect(f: &Fixture, cid: u32, token: &str) {
        f.input
            .send(Message::text(
                serde_json::json!({"c":cid,"o":"open"}).to_string(),
            ))
            .await
            .unwrap();
        let hello =
            serde_json::json!({"t":"hello","v":1,"token":token,"device":"Fixture"}).to_string();
        f.input
            .send(envelope(cid, Message::text(hello)).unwrap())
            .await
            .unwrap();
    }
    async fn until(mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !condition() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Relay lifecycle must settle");
    }
    async fn next(f: &mut Fixture) -> Message {
        tokio::time::timeout(Duration::from_secs(2), f.output.recv())
            .await
            .unwrap()
            .unwrap()
    }
    #[test]
    fn worker_framing_and_global_queue_budget_are_bounded() {
        assert_eq!(
            parse(Message::text(r#"{"c":4,"o":"open"}"#)),
            Some(Incoming::Open(4))
        );
        assert_eq!(
            parse(Message::text(r#"{"c":4,"o":"open","m":"bad"}"#)),
            None
        );
        assert_eq!(parse(Message::binary(vec![0, 0, 0])), None);
        assert_eq!(
            parse(envelope(258, Message::binary(vec![9, 8])).unwrap()),
            Some(Incoming::Data(258, Message::binary(vec![9, 8])))
        );
        let budget = Arc::new(Semaphore::new(8));
        let held = queued(Message::binary(vec![0; 8]), &budget).unwrap();
        assert!(queued(Message::binary(vec![0]), &budget).is_none());
        drop(held);
        assert!(queued(Message::binary(vec![0; 8]), &budget).is_some());
    }
    #[tokio::test]
    async fn real_agent_auth_revocation_and_cancellation_are_isolated() {
        let mut f = fixture(32);
        connect(&f, 1, "bad").await;
        let message = next(&mut f).await;
        let Some(Incoming::Data(1, Message::Text(text))) = parse(message) else {
            panic!("Expected authentication refusal")
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["code"],
            "unauthorized"
        );
        until(|| f.agent.registered().is_empty()).await;
        connect(&f, 2, "one").await;
        connect(&f, 3, "two").await;
        until(|| f.agent.registered().len() == 2).await;
        f.agent.revoke("dev1");
        until(|| {
            f.agent.registered() == vec!["dev2".to_string()] && f.dropped.load(Ordering::SeqCst) == 1
        })
        .await;
        f.task.abort();
        let _ = f.task.await;
        until(|| f.agent.registered().is_empty() && f.dropped.load(Ordering::SeqCst) == 2).await;
        assert!(f.agent.ctx.relay.lock().unwrap().is_none());
    }
    #[tokio::test]
    async fn stalled_socket_cancellation_releases_registered_sessions() {
        let f = fixture(1);
        connect(&f, 1, "one").await;
        connect(&f, 2, "two").await;
        until(|| f.agent.registered().len() == 2).await;
        // One welcome fills the socket, the other stalls its writer. Cancellation
        // must still drop both actual sessions and their connection registrations.
        f.task.abort();
        let _ = f.task.await;
        until(|| f.agent.registered().is_empty() && f.dropped.load(Ordering::SeqCst) == 2).await;
    }
    #[tokio::test]
    async fn pending_auth_connections_have_a_hard_limit() {
        let mut f = fixture(32);
        for cid in 0..=MAX_PEERS as u32 {
            f.input
                .send(Message::text(
                    serde_json::json!({"c":cid,"o":"open"}).to_string(),
                ))
                .await
                .unwrap();
        }
        assert_eq!(next(&mut f).await, close(MAX_PEERS as u32));
        assert!(f.agent.registered().is_empty());
        f.task.abort();
        let _ = f.task.await;
    }
    #[tokio::test]
    async fn worker_disconnect_releases_sessions_and_relay_registration() {
        let f = fixture(32);
        connect(&f, 1, "one").await;
        until(|| f.agent.registered().len() == 1).await;
        drop(f.input);
        tokio::time::timeout(Duration::from_secs(2), f.task)
            .await
            .unwrap()
            .unwrap();
        assert!(f.agent.registered().is_empty());
        assert_eq!(f.dropped.load(Ordering::SeqCst), 1);
        assert!(f.agent.ctx.relay.lock().unwrap().is_none());
    }
    #[test]
    fn devices_take_turns_and_small_messages_go_before_file_chunks() {
        let (out, budget) = (Outgoing::default(), Arc::new(Semaphore::new(QUEUED_BYTES)));
        let push = |cid: u32, tag: u8, len: usize| out.push(cid, queued(Message::binary(vec![tag; len]), &budget).unwrap());
        for tag in 0..3 {
            push(1, tag, 256 << 10);
            push(2, 10 + tag, 256 << 10);
        }
        push(3, 20, 40);
        push(3, 21, 40);
        out.first(close(9));
        let mut order = vec![];
        while let Some((m, _)) = out.take() {
            order.push(match m { Message::Binary(b) => b[0], _ => 99 });
        }
        assert_eq!(order, [99, 20, 21, 0, 10, 1, 11, 2, 12]);
        assert_eq!(budget.available_permits(), QUEUED_BYTES);
        assert!(out.state.lock().unwrap().peers.is_empty());
    }

    /// A socket that takes 100 ms for a large message, like a home upload.
    #[tokio::test(start_paused = true)]
    async fn a_file_transfer_doesnt_hold_up_another_devices_answers() {
        let (tx, mut sent) = mpsc::channel::<Message>(1);
        let mut writer = Box::pin(futures_util::sink::unfold(tx, |tx, message: Message| async move {
            tokio::time::sleep(Duration::from_millis(message.len() as u64 / 2_600)).await;
            tx.send(message).await.map(|_| tx)
        }));
        let out = Arc::new(Outgoing::default());
        let run = out.clone();
        let task = tokio::spawn(async move { run.run(&mut writer).await });
        let budget = Arc::new(Semaphore::new(QUEUED_BYTES));
        for _ in 0..WAITING {
            out.push(1, queued(Message::binary(vec![1; 256 << 10]), &budget).unwrap());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        let asked = tokio::time::Instant::now();
        out.push(2, queued(Message::text("answer"), &budget).unwrap());
        while sent.recv().await != Some(Message::text("answer")) {}
        assert!(asked.elapsed() <= Duration::from_millis(110), "{:?}", asked.elapsed());
        task.abort();
    }
}
