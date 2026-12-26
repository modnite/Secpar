mod events;
use events::UiEvents;
use crate::{
    control::{self, Computer, Connected},
    receiver::{Receiver, VideoFrame},
    relay,
};
use base64::Engine;
use secpar_network::{iface::is_local, lan_access, marks::{self, Marks}, six::Six, stun, turn::Turn, yielding};
use secpar_stream::{camera, Type};
use serde_json::{json, Value};
use std::{
    net::{SocketAddr, SocketAddrV4, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;

pub enum Command {
    Input(Value),
    Stop,
    Keyframe,
    Display(String),
    /// Resize the running stream (0×0 = the host's native size).
    Size(u32,u32),
    /// Ask for the same stream again in full colour (4:4:4) or normal colour: the host has no
    /// switch for a running stream, so this stops it and starts it again on the same route, as the
    /// Android client does when full colour is too slow.
    FullColour(bool),
    /// Rather a smaller picture than fewer frames, on a host whose encoder is too slow for both.
    Smooth(bool),
    /// Ask for the same stream again at another frame rate and bitrate ceiling (kb/s, 0 = the
    /// host's own ceiling). A restart on the same route, as for full colour.
    Rate(u32,u32),
    /// The formats to ask for from now on, best first: the stream starts again when that changes it.
    Codecs(Vec<String>),
    Clipboard(String),
    ClipboardSharing(bool),
    /// Start or stop sending this device's microphone (hosts that list `mic`).
    Mic(bool),
    /// Where the microphone's packets come from once the host made its microphone ready
    /// ([Event::Mic] on): (packet number, `captureUs` u64 then 20 ms of Opus). A channel of its
    /// own, so a busy microphone never crowds out input. Dropping the sender ends the feed.
    MicFeed(mpsc::Receiver<(u32, Vec<u8>)>),
    /// Start sending this device's camera at this height (720 or 1080), or stop (hosts that list `cam`).
    Cam(Option<u32>),
    /// Where the camera's frames come from once the host made its camera ready ([Event::Cam] on):
    /// (frame number, `captureUs` u64 then one 1280x720 JPEG). Dropping the sender ends the feed.
    CamFeed(mpsc::Receiver<(u32, Vec<u8>)>),
    /// Allow or deny a device on the host's network that asked to connect ([Event::NearbyAsk]).
    NearbyAnswer(String, bool),
}
/// Plaintext bytes in one CAM packet: the same as a video shard (docs/stream-protocol.md, Camera).
pub const CAM_PIECE: usize = 1152;
pub enum Event {
    Paired(Computer),
    /// A device on the host's network asks to connect: (request id, its name). Any trusted
    /// device may answer with [Command::NearbyAnswer].
    NearbyAsk(String, String),
    /// That request was answered or ran out.
    NearbyDone(String),
    Status(String),
    Video(VideoFrame),
    Audio {sound:Sound,received_at:Instant},
    /// `name`: the standard cursor it is, by CSS name (`text`, `pointer`…), when the host knows.
    CursorShape { png: Vec<u8>, hotspot: [i32; 2], name: Option<String> },
    Displays(Value),
    Cursor { x: i16, y: i16, visible: bool },
    Ended(String),
    Clipboard(String),
    ClipboardUnavailable(String),
    AudioUnavailable(String),
    StreamInfo {width:u32,height:u32,fps:u32},
    /// The frames carry 4:4:4 packed into twice the stream's height (sent before StreamInfo).
    /// Frames from before the change can still be on their way: see `packed`.
    FullColour(bool),
    /// What holds the picture back on the host: "slow" (its encoder can't keep up), "software"
    /// (its processor encodes) or nothing (empty).
    HostEncoder(String),
    /// Full colour was asked for and the host turned it off or back on: a short line to show.
    ColourNotice(String),
    /// Loss in tenths of a percent: `down_loss` host to this device, `up_loss` this device to the host
    /// (None until a host that counts it has answered twice).
    Stats {rtt_ms:Option<u16>,mbps:f32,received_fps:f32,down_loss:u16,up_loss:Option<u16>,
        /// The delay up to a frame's arrival, once it is known.
        arrival:Option<secpar_stream::delay::Arrival>},
    /// Latest rumble (large, small motor) the host asked for, per controller id 0..=3.
    Rumble([(u8,u8);4]),
    /// Whether the host can create virtual controllers. Sent once, only when the host listed its abilities.
    PadSupport(bool),
    /// A Mac on Wi-Fi whose AirDrop radio is up. `gaps`: the stream stops at an even pace because of it.
    AirDrop { gaps: bool },
    /// A refusal that leaves the session open, such as a message the grant does not allow.
    Notice(String),
    /// What the host allows this connection to do, from a friend's `welcome`.
    Caps(Vec<String>),
    /// The host's microphone for this device is ready (`on`), or it stopped or was refused, with
    /// the host's reason when it gave one.
    Mic { on: bool, reason: Option<String> },
    /// The same for the camera.
    /// `height`: of the host's camera, 720 or 1080.
    Cam { on: bool, height: u32, reason: Option<String> },
    /// The stream runs in the bundled component on the managed engine, so this
    /// window keeps its normal page instead of showing a picture of its own.
    Managed(bool),
}
/// Errors that must not end a session: the host refused one message and carries on.
/// A friend's line when the host owner changes their keyboard, mouse or microphone mid-session:
/// "Keyboard access off", "Keyboard and mouse access on".
pub fn access_notice(v:&Value)->Option<String> {
    let names=|key:&str|->Vec<&'static str>{v[key].as_array().map(|a|a.iter().filter_map(|x|match x.as_str()?{"keyboard"=>Some("keyboard"),"mouse"=>Some("mouse"),"mic"=>Some("microphone"),"cam"=>Some("camera"),_=>None}).collect()).unwrap_or_default()};
    let line=|n:Vec<&str>,state:&str|{
        let list=match n.as_slice(){[one]=>one.to_string(),[rest@..,last]=>format!("{} and {last}",rest.join(", ")),[]=>return None};
        let mut c=list.chars();Some(format!("{}{} access {state}",c.next()?.to_uppercase(),c.as_str()))
    };
    let (off,on)=(names("off"),names("on"));
    if !off.is_empty(){line(off,"off")} else {line(on,"on")}
}
pub fn soft_error(v:&Value)->Option<&'static str> {
    match (v["code"].as_str().unwrap_or(""),v["of"].as_str().unwrap_or("")) {
        ("forbidden",_)=>Some("The computer does not allow that."),
        ("pad_limit",_)=>Some("This computer allows no more controllers."),
        ("unsupported","pad")=>Some("Controllers are not available on this computer."),
        _=>None,
    }
}
/// One packet of the host's sound, in order.
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct Sound {
    pub opus:Vec<u8>,
    /// The first packet after the host was silent.
    pub after_pause:bool,
    /// Packets lost just before it, with no spare that arrived.
    pub lost:u32,
    /// The host sends every packet twice: a lost one arrives with the next, 10 ms late.
    pub twice:bool,
}
/// How long after the last lost packet the client still asks for its sound twice.
const TWICE_FOR:Duration=Duration::from_secs(60);
#[derive(Clone)]
pub struct Options {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub max_kbps: u32,
    pub discover_public: bool,
    pub audio: bool,
    /// Optional nonblocking audio delivery independent of UI event consumption.
    pub audio_sink: Option<Arc<dyn Fn(Sound)+Send+Sync>>,
    /// Whether the sound is played right now. A host sends none while it isn't.
    pub sound_on: Option<fn()->bool>,
    /// Optional nonblocking decoder delivery independent of UI event consumption.
    pub video_sink: Option<Arc<dyn Fn(VideoFrame)+Send+Sync>>,
    pub clipboard: bool,
    /// The display to stream (an id from `stream.displays`); empty for the one set on the computer.
    pub display: String,
    /// Ask for full colour (4:4:4 packed into a double-height frame).
    pub chroma444: bool,
    /// Rather a smaller picture than fewer frames, when the host's encoder is too slow for both.
    pub smooth: bool,
    /// The video formats to ask for ("hevc", "h264"), best first. Shared, so what is learned during
    /// a stream (a decoder that can't take HEVC) holds for its reconnects too.
    pub codecs: Arc<std::sync::Mutex<Vec<String>>>,
    /// What controllers appear as on the host (`x360`, `ds4`, `dualsense`, `ns2pro`). Sent only to
    /// hosts that offer it as `pad.<kind>`; others create Xbox 360 controllers.
    pub pad_kind: String,
    /// Relay credentials from the account, for a friend's computer: there is no relay key to
    /// ask with, and without a relay a friend behind a strict NAT gets no video at all.
    pub turn: Option<GuestTurn>,
    /// This device's name, for connecting the control connection again under a running stream.
    /// Empty: a dropped control connection ends the stream, as before.
    pub device: String,
}
/// A TURN server (`host:port`, UDP) with its username and password.
#[derive(Clone, Debug, PartialEq)]
pub struct GuestTurn {
    pub server: String,
    pub user: String,
    pub pass: String,
    /// Secpar's own relay, when this is a community one: that can fill up or stop at any moment.
    pub fallback: Option<Box<GuestTurn>>,
    /// The community relays that answered, with their round trips in ms: a running stream may find
    /// one of them on a shorter way to the computer.
    pub near: Vec<(GuestTurn, u16)>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            max_kbps: 30_000,
            discover_public: true,
            audio: true,
            audio_sink: None,
            sound_on: None,
            video_sink: None,
            clipboard: true,
            display: String::new(),
            chroma444: false,
            smooth: false,
            codecs: Arc::new(std::sync::Mutex::new(vec!["h264".into()])),
            pad_kind: String::new(),
            turn: None,
            device: String::new(),
        }
    }
}

struct Packet {
    data: Vec<u8>,
    from: SocketAddr,
    relayed: bool,
    /// Which of our two relays it came through.
    slot: usize,
}
/// Packets between the reader thread and the session. When the queue is full they are dropped on
/// this device, which looks like loss on the network from outside.
#[derive(Clone)]
struct Queue {
    tx: mpsc::Sender<Packet>,
    dropped: Arc<AtomicU64>,
    longest: Arc<AtomicUsize>,
}
impl Queue {
    fn new(size: usize) -> (Queue, mpsc::Receiver<Packet>) {
        let (tx, rx) = mpsc::channel(size);
        (Queue { tx, dropped: Default::default(), longest: Default::default() }, rx)
    }
    fn push(&self, p: Packet) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(p) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        self.longest.fetch_max(self.tx.max_capacity() - self.tx.capacity(), Ordering::Relaxed);
    }
    /// The line for connect.log since the last one, also when nothing was dropped.
    fn line(&self) -> String {
        let (dropped, longest) = (self.dropped.swap(0, Ordering::Relaxed), self.longest.swap(0, Ordering::Relaxed));
        format!("dropped {dropped}, longest queue {longest} of {}", self.tx.max_capacity())
    }
}
/// A direct path over IPv4 answers well within this; a relay is asked for at 0.7 s.
const SIX_AFTER: Duration = Duration::from_millis(400);
struct Peer {
    socket: Arc<UdpSocket>,
    /// The IPv6 socket, once the stream has found no direct way over IPv4.
    six: Option<Arc<Six>>,
    /// Our relay, and room for another beside it while the stream moves; `slot` is the one in use.
    turns: [relay::Slot; 2],
    slot: usize,
    targets: Vec<SocketAddr>,
    confirmed: Option<(SocketAddr, bool)>,
    live: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
    /// Where relayed packets that arrive over TLS join the UDP ones.
    packets: Queue,
    /// Wi-Fi priority, on the route that answered.
    marks: Marks,
    /// Even gaps in what arrives. Only a Mac looks for them.
    gaps: Arc<Mutex<crate::gaps::Gaps>>,
    /// The question for the public address, when the host takes it later.
    asked: Option<Arc<Mutex<Arc<stun::Query>>>>,
}
fn ask_public(socket: &Arc<UdpSocket>) -> Arc<stun::Query> {
    let weak = Arc::downgrade(socket);
    stun::Query::start(move |b, server| weak.upgrade().is_some_and(|s| { let _ = s.send_to(b, server); true }))
}
impl Peer {
    /// `public`: ask for this socket's public address and send it there when it arrives.
    fn new(socket: UdpSocket, public: Option<mpsc::Sender<SocketAddr>>) -> (Self, mpsc::Receiver<Packet>) {
        // A key frame arrives as a burst of a few hundred kilobytes within milliseconds. The
        // system's default receive buffer (64 KB on Windows) overflowed whenever the reader thread
        // was descheduled, and that loss on this machine looked like loss on the link.
        let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(4 << 20);
        let socket = Arc::new(socket);
        let turns: [relay::Slot; 2] = Default::default();
        let live = Arc::new(AtomicBool::new(true));
        let (s, t, l) = (socket.clone(), turns.clone(), live.clone());
        let (packets, rx) = Queue::new(1024);
        let queue = packets.clone();
        let gaps = Arc::new(Mutex::new(crate::gaps::Gaps::default()));
        let seen = gaps.clone();
        let asked = public.map(|tell| (Arc::new(Mutex::new(ask_public(&socket))), tell));
        let question = asked.as_ref().map(|(q, _)| q.clone());
        let reader = std::thread::spawn(move || {
            crate::priority::raise();
            let _ = s.set_read_timeout(Some(Duration::from_millis(30)));
            let mut b = [0; 2048];
            while l.load(Ordering::Relaxed) {
                let Ok((n, from)) = s.recv_from(&mut b) else {
                    continue;
                };
                // Before the relay's packets: both services can share one address.
                if let Some((query, tell)) = asked.as_ref().filter(|_| stun::is_stun(&b[..n])) {
                    let query = query.lock().unwrap().clone();
                    if let Some(a) = query.on_packet(&b[..n]) {
                        let _ = tell.try_send(a);
                        continue;
                    }
                }
                let relay = |slot: usize| t[slot].lock().unwrap().clone().filter(|t| t.server == from).map(|t| (slot, t));
                let packet = if let Some((slot, t)) = relay(0).or_else(|| relay(1)) {
                    t.on_packet(&b[..n]).map(|(peer, data)| Packet {
                        data,
                        from: peer.into(),
                        relayed: true,
                        slot,
                    })
                } else if n > 0 && b[0] >> 4 == 1 {
                    Some(Packet {
                        data: b[..n].to_vec(),
                        from,
                        relayed: false,
                        slot: 0,
                    })
                } else {
                    None
                };
                if let Some(p) = packet {
                    if cfg!(target_os = "macos") {
                        seen.lock().unwrap().add(Instant::now());
                    }
                    queue.push(p);
                }
            }
        });
        (
            Self {
                socket,
                six: None,
                turns,
                slot: 0,
                targets: vec![],
                confirmed: None,
                live,
                reader: Some(reader),
                packets,
                marks: Marks::new(marks::Class::Live),
                gaps,
                asked: question,
            },
            rx,
        )
    }
    /// Opens the IPv6 socket and says what to tell the host. None: this computer has no address for it.
    fn open_six(&mut self) -> Option<SocketAddr> {
        if self.six.is_none() {
            #[cfg(not(test))]
            let six = Six::open(marks::Class::Live);
            #[cfg(test)]
            let six = Six::on(std::net::Ipv6Addr::LOCALHOST, marks::Class::Live);
            let six = Arc::new(six?);
            let _ = six.sock.set_read_timeout(Some(Duration::from_millis(500)));
            // The reader ends with the socket's place in here.
            let (weak, queue, seen) = (Arc::downgrade(&six), self.packets.clone(), self.gaps.clone());
            std::thread::spawn(move || {
                crate::priority::raise();
                let mut b = [0; 2048];
                while let Some(six) = weak.upgrade() {
                    let Ok((n, from)) = six.sock.recv_from(&mut b) else { continue };
                    if n > 0 && b[0] >> 4 == 1 {
                        if cfg!(target_os = "macos") {
                            seen.lock().unwrap().add(Instant::now());
                        }
                        queue.push(Packet { data: b[..n].to_vec(), from, relayed: false, slot: 0 });
                    }
                }
            });
            self.six = Some(six);
        }
        self.six.as_ref().map(|s| s.at)
    }
    /// The socket and the marks for packets to `addr`.
    fn way_out(&self, addr: SocketAddr) -> (&UdpSocket, &Marks) {
        match &self.six {
            Some(s) if addr.is_ipv6() => (&s.sock, &s.marks),
            _ => (&self.socket, &self.marks),
        }
    }
    fn on_marks_report(&self, sent: u32, lost: u32) -> Option<marks::Change> {
        let (socket, marks) = self.confirmed.map_or((&*self.socket, &self.marks), |c| self.way_out(c.0));
        marks.report(socket, sent, lost)
    }
    /// This computer is on another network: its public address is another one, and the relay knew it by
    /// the old one.
    fn moved(&mut self) {
        if let Some(q) = &self.asked {
            *q.lock().unwrap() = ask_public(&self.socket);
        }
        self.six = None;
        for t in &self.turns {
            t.lock().unwrap().take();
        }
    }
    fn turn(&self) -> Option<Arc<Turn>> {
        self.turns[self.slot].lock().unwrap().clone()
    }
    /// Lets go of the relay in `slot`, and of its address there.
    fn close(&self, slot: usize) {
        if let Some(t) = self.turns[slot].lock().unwrap().take() {
            let socket = self.socket.clone();
            std::thread::spawn(move || t.refresh(&socket, 0));
        }
    }
    /// The route the stream uses from now on.
    fn on_route(&mut self, addr: SocketAddr, via: bool) {
        self.confirmed = Some((addr, via));
        let relay = via.then(|| self.turn().map(|t| t.server)).flatten();
        let (socket, marks) = self.way_out(addr);
        marks.path(socket, addr, relay);
    }
    fn send(&self, b: &[u8]) {
        if let Some((to, _)) = self.confirmed {
            let (socket, marks) = self.way_out(to);
            marks.send(socket, marks::Class::of(b), || self.send_out(b));
        } else {
            self.marks.plain(&self.socket, || self.send_out(b));
        }
    }
    fn send_out(&self, b: &[u8]) {
        let turn = self.turn();
        let targets = self
            .confirmed
            .map(|p| vec![p])
            .unwrap_or_else(|| self.targets.iter().map(|p| (*p, false)).collect());
        for (addr, via) in targets {
            if !via {
                lan_access::sent(addr, self.way_out(addr).0.send_to(b, addr));
            }
            if via || self.confirmed.is_none() {
                if let (Some(t), SocketAddr::V4(to)) = (&turn, addr) {
                    t.send_raw(&self.socket, &t.wrap(to, b));
                }
            }
        }
    }
    /// One packet on one route: `via` true goes through our relay.
    fn send_on(&self, b: &[u8], addr: SocketAddr, via: bool) {
        self.send_way(b, (addr, via.then_some(self.slot)));
    }
    fn send_way(&self, b: &[u8], (addr, via): relay::Way) {
        let Some(slot) = via else {
            lan_access::sent(addr, self.way_out(addr).0.send_to(b, addr));
            return;
        };
        if let (Some(t), SocketAddr::V4(to)) = (self.turns[slot].lock().unwrap().clone(), addr) {
            t.send_raw(&self.socket, &t.wrap(to, b));
        }
    }
    fn permit(&self) {
        if let Some(t) = self.turn() {
            let s = self.socket.clone();
            let targets: Vec<_> = self
                .targets
                .iter()
                .filter_map(|a| {
                    if let SocketAddr::V4(a) = a {
                        Some(*a)
                    } else {
                        None
                    }
                })
                .collect();
            std::thread::spawn(move || t.permit(&s, &targets));
        }
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Relaxed);
        self.close(0);
        self.close(1);
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

pub(crate) fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn emit(receiver: &mut Receiver, peer: &Peer, typ: Type, body: &[u8]) -> Result<(), String> {
    let packet = receiver
        .seal(typ, body)
        .ok_or("Stream packet sequence exhausted; reconnect to rekey")?;
    peer.send(&packet);
    Ok(())
}
/// Round trips on the current path and on the other one (direct or relay), five each.
#[derive(Default)]
struct PathTimes {
    current: std::collections::VecDeque<u16>,
    other: std::collections::VecDeque<u16>,
    /// Tests of the other path sent since its last answer.
    unanswered: u8,
}
impl PathTimes {
    /// A test goes out on the other path, one a second. Two without an answer and its times are
    /// forgotten: they stayed for good, and a slow moment here moved the stream to a dead relay.
    fn test(&mut self) {
        self.unanswered = self.unanswered.saturating_add(1);
        if self.unanswered > 2 {
            self.other.clear();
        }
    }
    fn push(v: &mut std::collections::VecDeque<u16>, ms: u16) {
        if v.len() == 5 {
            v.pop_front();
        }
        v.push_back(ms);
    }
    fn current(&mut self, ms: u16) {
        Self::push(&mut self.current, ms);
    }
    fn other(&mut self, ms: u16) {
        self.unanswered = 0;
        Self::push(&mut self.other, ms);
    }
    fn median(v: &std::collections::VecDeque<u16>) -> u16 {
        let mut s: Vec<u16> = v.iter().copied().collect();
        s.sort_unstable();
        s[s.len() / 2]
    }
    /// The current path's round trip, once there are three samples.
    fn current_ms(&self) -> Option<u16> {
        (self.current.len() >= 3).then(|| Self::median(&self.current))
    }
    /// The other path is clearly quicker: five samples each, 30 % and 20 ms faster by the median,
    /// and it answered the test before the one just sent.
    fn other_faster(&self) -> bool {
        if self.current.len() < 5 || self.other.len() < 5 || self.unanswered > 1 {
            return false;
        }
        let (cur, other) = (Self::median(&self.current) as u32, Self::median(&self.other) as u32);
        other * 10 < cur * 7 && cur >= other + 20
    }
    /// The other path answers, and not much later than the current one.
    fn other_close(&self) -> bool {
        if self.current.len() < 5 || self.other.len() < 5 || self.unanswered > 2 {
            return false;
        }
        let (cur, other) = (Self::median(&self.current) as u32, Self::median(&self.other) as u32);
        other <= (cur * 13 / 10).max(cur + 30)
    }
}

/// Whether a route goes through a relay: ours (`via`), or the host's by its address.
fn relayed_by(host_relays: &[SocketAddr], (addr, via): (SocketAddr, bool)) -> bool {
    via || host_relays.contains(&addr)
}

/// The line to show when a stream.ready changes full colour that was asked for: off (with the
/// host's reason) on the first ready or after it was on, back on after it was off.
fn colour_notice(before:Option<bool>,now:bool,why:Option<&str>)->Option<String> {
    match (before,now) {
        (Some(false),true)=>Some("Full colour on".into()),
        (None|Some(true),false)=>Some(match why {
            Some("bitrate")=>"Full colour off · bitrate too low",
            Some("encoder")=>"Full colour off · host encoder too slow",
            Some("size")=>"Full colour off · resolution too high",
            _=>"Full colour off",
        }.into()),
        _=>None,
    }
}

#[cfg(test)]
mod path_tests {
    use super::PathTimes;
    #[test]
    fn switches_only_for_a_clearly_faster_path() {
        let mut p = PathTimes::default();
        for _ in 0..5 {
            p.current(200);
            p.other(60);
        }
        assert!(p.other_faster());
        let mut q = PathTimes::default();
        for _ in 0..5 {
            q.current(40);
            q.other(25);
        }
        assert!(!q.other_faster(), "15 ms is not worth a switch");
        let mut r = PathTimes::default();
        for _ in 0..4 {
            r.current(300);
            r.other(30);
        }
        assert!(!r.other_faster(), "needs five samples each");
    }
    #[test]
    fn a_relay_that_stopped_answering_is_not_switched_to() {
        let mut p = PathTimes::default();
        for _ in 0..5 {
            p.test();
            p.current(45);
            p.other(30);
        }
        p.test();
        assert!(!p.other_faster(), "this path is good enough");
        for _ in 0..5 {
            p.current(400);
        }
        assert!(p.other_faster());
        p.test();
        assert!(!p.other_faster(), "the last test went unanswered");
        p.other(30);
        p.test();
        assert!(p.other_faster(), "one lost test costs nothing");
        p.test();
        p.test();
        p.other(30);
        assert!(!p.other_faster(), "gone for a while: measured again from nothing");
    }
}

/// The `pad.kind` message for a chosen controller kind, when the host can create it.
fn pad_kind_message(kind:&str,caps:&[String])->Option<serde_json::Value> {
    (!kind.is_empty() && kind!="x360" && caps.iter().any(|c|c.strip_prefix("pad.")==Some(kind)))
        .then(||json!({"t":"pad.kind","kind":kind}))
}

/// Runs a paired control connection and its PRS stream until Stop, disconnect or UI closure.
/// UI state is bounded/coalesced; a stalled UI cannot stop network keepalives.
pub async fn run(
    conn: Connected,
    options: Options,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
) -> Result<(), String> {
    run_with(conn, options, &mut commands, events).await
}

/// An ending a fresh connection may get past: the host went away (restarted for an update,
/// its network blinked) rather than refused or ended the stream on purpose.
pub fn host_went_away(error: &str) -> bool {
    ["Host ended the stream", "Connection closed", "Stream packets stopped arriving"].iter().any(|e| error.starts_with(e))
}

/// How to get the control connection back under a running stream: the account's own computers know
/// this device, and a friend's computer keeps the stream for one that has its word.
fn way_back(conn: &Connected, options: &Options) -> Option<control::WayBack> {
    match (&conn.back, &options.turn) {
        (Some(back), _) => Some(control::WayBack::Friend(back.clone())),
        (None, None) if !options.device.is_empty() => Some(control::WayBack::Own(Box::new(conn.computer.clone()), options.device.clone())),
        _ => None,
    }
}

/// The host ended the stream on purpose: its owner disconnected this device, or ended a friend's
/// session. Nothing failed, so there is nothing to retry. Matches the host's own words
/// (secpar-host-core agent/session.rs), which 4.3.0 hosts already send.
pub fn kicked(error: &str) -> bool {
    ["Disconnected on the host PC", "The owner ended this session", "The owner ended the session"].iter().any(|e| error.starts_with(e))
}

/// The host answered and said no (the device was removed, pairing refused): not worth retrying.
pub fn refused(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    ["not paired", "unauthorized", "refused", "revoked"].iter().any(|w| e.contains(w))
}

#[cfg(test)]
mod access_tests {
    use serde_json::json;
    #[test]
    fn a_friend_hears_what_the_owner_changed() {
        let n=|v|super::access_notice(&v);
        assert_eq!(n(json!({"t":"access","off":["keyboard"],"on":[],"by":"che"})).as_deref(),Some("Keyboard access off"));
        assert_eq!(n(json!({"t":"access","off":["keyboard","mouse"],"on":[]})).as_deref(),Some("Keyboard and mouse access off"));
        assert_eq!(n(json!({"t":"access","off":[],"on":["mic"]})).as_deref(),Some("Microphone access on"));
        assert_eq!(n(json!({"t":"access","off":["cam"]})).as_deref(),Some("Camera access off"));
        assert_eq!(n(json!({"t":"access","off":[],"on":[]})),None);
        assert_eq!(n(json!({"t":"access","off":["printer"]})),None);
    }
}
#[cfg(test)]
mod reconnect_tests {
    #[test]
    fn a_host_restart_is_worth_reconnecting_but_a_refusal_is_not() {
        assert!(super::host_went_away("Host ended the stream"));
        assert!(super::kicked("Disconnected on the host PC"));
        assert!(super::kicked("The owner ended this session."));
        assert!(super::kicked("The owner ended the session."));
        assert!(!super::kicked("Host ended the stream"));
        assert!(!super::kicked("This PC was locked."));
        assert!(!super::kicked("This device was removed on the host PC"));
        assert!(super::host_went_away("Connection closed"));
        assert!(super::host_went_away("Stream packets stopped arriving for 15 seconds"));
        assert!(super::host_went_away("Stream packets stopped arriving during sleep"));
        assert!(!super::host_went_away("Host did not negotiate H.264"));
        assert!(super::refused("this device is not paired"));
        assert!(!super::refused("Computer is offline"));
    }
    #[test]
    fn rtt_window_reads_range_and_jitter() {
        let mut w = super::RttWindow::default();
        assert_eq!(w.take(), None);
        for us in [4000, 6000, 5000, 12000] { w.add(us); }
        assert_eq!(w.take().as_deref(), Some("rtt 4.0-12.0 ms avg 6.8 jitter 3.3 ms, 4 probes"));
        assert_eq!(w.take(), None);
    }
}

/// How long a running stream waits for its control connection to come back (the host keeps it as long).
pub const RIDE_OUT: Duration = Duration::from_secs(20);
/// A control connection that says nothing for this long, though it is asked every 10 s, is dead.
const CONTROL_SILENT: Duration = Duration::from_secs(25);

/// Another relay beside ours, to see if the way over it is shorter. Tried once a stream.
enum Second {
    No,
    Opening,
    /// Its address, until when it has time to prove itself, and whether the stream uses it now.
    Open(SocketAddrV4, Instant, Arc<AtomicBool>),
    Done,
}

/// A control message, dropped while the control connection is coming back under the stream.
async fn ctl(socket: &mut control::Socket, down: bool, value: Value) -> Result<(), String> {
    if down { return Ok(()); }
    control::send(socket, value).await
}

/// Round trips over one log window, in microseconds: "rtt 3-12 ms avg 5.1 jitter 1.4 ms, 20 probes".
/// Jitter is the mean change between one probe and the next, as RTP counts it.
#[derive(Default)]
struct RttWindow { count: u32, min: u64, max: u64, sum: u64, last: Option<u64>, jitter_sum: u64 }
impl RttWindow {
    fn add(&mut self, us: u64) {
        if self.count == 0 { self.min = us; self.max = us; }
        self.min = self.min.min(us); self.max = self.max.max(us);
        self.sum += us; self.count += 1;
        if let Some(last) = self.last { self.jitter_sum += last.abs_diff(us); }
        self.last = Some(us);
    }
    /// The window's line, and a fresh window. None when no probe came back.
    fn take(&mut self) -> Option<String> {
        let w = std::mem::take(self);
        if w.count == 0 { return None; }
        let ms = |us: u64| us as f64 / 1000.;
        let jitter = if w.count > 1 { w.jitter_sum as f64 / (w.count - 1) as f64 / 1000. } else { 0. };
        Some(format!("rtt {:.1}-{:.1} ms avg {:.1} jitter {jitter:.1} ms, {} probes", ms(w.min), ms(w.max), ms(w.sum) / w.count as f64, w.count))
    }
}

/// Whether a decoded frame of `frame` pixels is a full colour one, the picture on top of its
/// colour, on a stream of `stream` pixels: it is twice as tall for its width. Told from the frame
/// itself, because the host's word about a change and the frames race each other.
pub fn packed(frame: [usize; 2], stream: [usize; 2]) -> bool {
    frame[1] % 2 == 0 && stream[1] > 0 && frame[0] * stream[1] * 4 < frame[1] * stream[0] * 3
}

/// `dev.start` with the height of the camera to make, or `dev.stop`.
fn cam_message(on: Option<u32>, caps: &[String]) -> Value {
    match on {
        None => json!({"t":"dev.stop","kind":"cam"}),
        Some(1080) if caps.iter().any(|c| c == "cam1080") => json!({"t":"dev.start","kind":"cam","h":1080}),
        Some(_) => json!({"t":"dev.start","kind":"cam"}),
    }
}

/// The camera picture on its way out. Its pieces go over a few ticks: seventy packets at once filled
/// Wi-Fi and router queues, and input waited behind them.
#[derive(Default)]
struct CamOut {
    number: u32,
    picture: Vec<u8>,
    /// For hosts that list `camspare`, while packets get lost ([camera::Spares]).
    spares: Vec<Vec<u8>>,
    sent: usize,
    burst: usize,
}
impl CamOut {
    /// Ticks (5 ms) one picture goes out over.
    const TICKS: usize = 4;
    fn take(&mut self, number: u32, picture: Vec<u8>, spare_percent: u8) {
        let count = picture.len().div_ceil(CAM_PIECE);
        // The host refuses a picture in more pieces than this.
        if count > 2048 { return; }
        let spares = camera::spares(&picture, spare_percent);
        *self = CamOut { number, burst: (count + spares.len()).div_ceil(Self::TICKS), picture, spares, sent: 0 };
    }
    fn next(&mut self, r: &mut Receiver, peer: &Peer) -> Result<(), String> { self.send(r, peer, self.burst) }
    fn send(&mut self, r: &mut Receiver, peer: &Peer, most: usize) -> Result<(), String> {
        let count = self.picture.len().div_ceil(CAM_PIECE);
        for (i, piece) in self.picture.chunks(CAM_PIECE).chain(self.spares.iter().map(Vec::as_slice)).enumerate().skip(self.sent).take(most) {
            let packet = r.seal_piece(Type::Cam, self.number, i as u16, count as u16, piece).ok_or("Stream packet sequence exhausted; reconnect to rekey")?;
            peer.send(&packet);
            self.sent = i + 1;
        }
        if self.sent == count + self.spares.len() { self.picture.clear(); self.spares.clear(); self.sent = 0; }
        Ok(())
    }
}

fn marks_note(id: &str, change: marks::Change) {
    crate::connlog::note(&crate::connlog::short_label(id), "marks", change.line(), 0);
}

/// A Wi-Fi line for connect.log.
fn wlan_note(line: &str) {
    crate::connlog::note("wlan", "client", line.trim_start_matches("wlan: "), 0);
}

/// [`run`], keeping the command channel so a reconnect can carry on with it.
pub async fn run_with(
    mut conn: Connected,
    options: Options,
    commands: &mut mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
) -> Result<(), String> {
    let mut events=UiEvents::new(events);
    // Windows: keeps the Wi-Fi card on its channel for the whole session (no-op elsewhere).
    // Its lines go in connect.log, so Send logs show when the card reset (sleep, a new network).
    let _wlan = secpar_network::wlan::hold(Some(wlan_note));
    events.emit(Event::Paired(conn.computer.clone()))?;
    if !conn.caps.is_empty(){events.emit(Event::Caps(conn.caps.clone()))?;events.emit(Event::PadSupport(conn.caps.iter().any(|c|c=="pad")))?;}
    events.emit(Event::Status("Finding a stream route".into()))?;
    // Reached through the relay service: a direct stream path is far from certain, so the relay's
    // credentials are fetched now and the relay opens soon after the stream is ready.
    let remote = conn.direct_host.is_none();
    let has_relay = conn.computer.relay.is_some() || options.turn.is_some();
    let mut early_creds = (remote && has_relay).then(|| {
        let (computer, guest) = (conn.computer.clone(), options.turn.clone());
        tokio::spawn(async move { relay::credentials(&computer, guest.as_ref(), false).await })
    });
    let direct = conn.direct_host.clone();
    // A host that takes the public address later gets the start at once; it follows when it's known.
    let late = options.discover_public && conn.caps.iter().any(|c| c == "latecand");
    let discover_public = options.discover_public && !late;
    let (socket, mut cands) = tokio::task::spawn_blocking(move || {
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|_| "Could not open a stream socket")?;
        let route = UdpSocket::bind("0.0.0.0:0").map_err(|_| "Could not inspect local route")?;
        let remote = direct
            .as_deref()
            .unwrap_or("1.1.1.1")
            .parse::<std::net::IpAddr>()
            .map_err(|_| "Invalid route address")?;
        let _ = route.connect(SocketAddr::new(remote, 53));
        let mut cands = vec![];
        if let Ok(local) = route.local_addr() {
            cands
                .push(SocketAddr::new(local.ip(), socket.local_addr().unwrap().port()).to_string());
        }
        if discover_public {
            if let Some(public) = stun::public_addr(&socket) {
                cands.push(public.to_string());
            }
        }
        Ok::<_, String>((socket, cands))
    })
    .await
    .map_err(|_| "Stream socket setup failed")??;
    let (public_tx, mut public_rx) = mpsc::channel::<SocketAddr>(1);
    let (peer, mut packets) = Peer::new(socket, late.then_some(public_tx));
    let mut peer = peer;
    // The system can give less than was asked for.
    if let Ok(bytes)=socket2::SockRef::from(&*peer.socket).recv_buffer_size() {crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"socket",&format!("receive buffer {} KB",bytes/1024),0);}
    let start_message=|cands:&[String],w:u32,h:u32,display:&str,chroma444:bool,smooth:bool,fps:u32,kbps:u32|json!({"t":"stream.start","w":w,"h":h,"fps":fps,"maxKbps":kbps,"codecs":*options.codecs.lock().unwrap(),"audio":options.audio,"cands":cands,"display":display,"chroma":if chroma444 {"444"} else {""},"smooth":smooth,"lateCands":late});
    control::send(&mut conn.socket,start_message(&cands,options.width,options.height,&options.display,options.chroma444,options.smooth,options.fps,options.max_kbps)).await?;
    // What the stream is now, so a restart for full colour or a new rate keeps what was picked since.
    let (mut now_size,mut now_display)=((options.width,options.height),options.display.clone());
    let (mut now_chroma,mut now_smooth,mut now_rate)=(options.chroma444,options.smooth,(options.fps,options.max_kbps));
    // Whether the last stream.ready since full colour was asked for carried it.
    let mut colour_shown:Option<bool>=None;
    if let Some(kind)=pad_kind_message(&options.pad_kind,&conn.caps) {control::send(&mut conn.socket,kind).await?;}
    let mut clipboard_enabled=options.clipboard;
    if clipboard_enabled {control::send(&mut conn.socket,json!({"t":"clip.sub","on":true})).await?;}
    let mut receiver = None::<Receiver>;
    let mut session_id = None;
    let mut peer_t = 0u64;
    let mut cursor_seq = None::<u32>;
    let start = Instant::now();
    // NACKs, the frame gap wait and frame release run on this tick. Windows' default 15.6 ms
    // timer turned the 5 ms tick into 16 ms steps and released frames in batches.
    let _timer = FineTimer::new();
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    let mut queue = crate::receiver::QueueDelay::new(start);
    let mut queue_route = None;
    let (mut probe_at, mut report_at, mut ping_at, mut idr_at) = (
        Instant::now() - Duration::from_secs(1),
        Instant::now(),
        Instant::now(),
        Instant::now() - Duration::from_secs(1),
    );
    let (mut high_seq, mut report_base, mut received, mut last_frame, mut rtt) =
        (None::<u32>, 0u32, 0u32, 0u32, 0u16);
    // Packets expected and missing since the last stats sample, and the host's counts of ours.
    let (mut stats_expected, mut stats_missing) = (0u32, 0u32);
    let mut sound_order = secpar_stream::sound::Order::default();
    let mut lost_at = None::<Instant>;
    let mut delay = secpar_stream::delay::Delay::default();
    let mut up_loss = secpar_stream::uplink::Loss::default();
    let mut last_packet = Instant::now();
    // The last sleep of this computer long enough for the host to notice: when it ended, its length.
    let (mut clocks,mut woke)=(crate::slept::Watch::default(),None::<(Instant,Duration)>);
    let mut received_authenticated=false;
    // Path-test answers that left a hole in the packet numbers, or will: not packets lost on the way here.
    let mut test_holes=0u32;
    let mut turn_started = false;
    // Whether this computer changed networks, and its public address there.
    let (mut moved, mut moved_to) = (crate::moved::Moved::new(), None::<String>);
    // After a relay was lost: when to open another, and how many more tries.
    let (mut turn_after, mut turn_tries) = (None::<Instant>, 0u8);
    // Timing the other path (direct or relay) against the current one; hosts listing `pathprobe`
    // answer test probes without moving the stream.
    let path_test = conn.caps.iter().any(|c| c == "pathprobe");
    // The other relayed ways, on hosts that answer each test the way it came (`relaypaths`).
    let ipv6 = remote && conn.caps.iter().any(|c| c == "ipv6");
    // The stream both ends told their IPv6 addresses for.
    let mut six_for = None;
    let relay_paths = conn.caps.iter().any(|c| c == "relaypaths");
    let (mut ways, mut ways_at) = (relay::WayTimes::default(), Instant::now());
    // The computer's round trips to the community relays, and one of those opened beside ours.
    let (mut host_times, mut second) = (Vec::<(String, u16)>::new(), Second::No);
    let mut closing = None::<(usize, Instant)>;
    let mut second_used = Arc::new(AtomicBool::new(false));
    let (second_tx, mut second_rx) = mpsc::channel::<Option<SocketAddrV4>>(1);
    // Our relay's address, and whether the host was told: not while a direct path works.
    let (mut own_relay, mut relay_offered) = (None::<SocketAddrV4>, false);
    let mut ready_at: Option<Instant> = None;
    // The host's own relayed addresses: a stream to one of them is relayed too.
    let mut host_relays: Vec<SocketAddr> = vec![];
    // The host's public addresses that came after its stream.ready, or before it: with their session.
    let mut late_targets: Vec<(u64, SocketAddr)> = vec![];
    let files = yielding::Stream::open(&conn.computer.id);
    let (mut rtt_least, mut mbps) = (u16::MAX, 0f32);
    let mut paths = PathTimes::default();
    let mut direct_paths = relay::DirectTimes::default();
    // Leaving a direct path that loses packets, and the address the stream left that way.
    let (mut lossy, mut left_path) = (crate::lossy::Lossy::default(), None::<SocketAddr>);
    let mut test_at = Instant::now();
    // After a switch, packets still on their way on the old path must not switch back.
    let mut switched_at: Option<Instant> = None;
    let (turn_tx, mut turn_rx) = mpsc::channel::<Option<SocketAddrV4>>(1);
    let mut inputs = crate::input_log::InputLog::default();
    let mut mic_feed: Option<mpsc::Receiver<(u32, Vec<u8>)>> = None;
    let mut cam_feed: Option<mpsc::Receiver<(u32, Vec<u8>)>> = None;
    let (mut mic_numbers, mut cam_numbers) = (camera::Numbers::default(), camera::Numbers::default());
    let mut cam_out = CamOut::default();
    let mut cam_rate = None::<camera::Rate>;
    // Whether the camera goes out as H.264. It stays so until the camera starts again.
    let mut cam_video = false;
    let mut cam_local = false;
    let mut cam_spares = camera::Spares::default();
    let mut rumble=[(0u8,0u8);4];
    let (mut stats_at,mut stats_bytes,mut stats_frames,mut rtt_known)=(Instant::now(),0u64,0u32,false);
    // Every 10 s into the connection log ("Send logs"): what this device received and asked for.
    let (mut log_at,mut log_bytes,mut log_frames,mut log_dropped,mut log_keys,mut log_resends)=(Instant::now(),0u64,0u32,0u64,0u32,0u32);
    // Round trips in the current 10 s log window, for the "net" line: lowest, highest and jitter.
    let mut rtt_window=RttWindow::default();
    // The link line (Wi-Fi signal and rates, or the cable's speed) goes in every 30 s.
    let mut link_at=Instant::now()-Duration::from_secs(25);
    // On a Mac's Wi-Fi while its AirDrop radio is up.
    let shared_radio=Arc::new(AtomicBool::new(false));
    let (mut radio_told,mut even_gaps)=(false,0u32);
    let mut wired=secpar_network::iface::Wired::default();
    let mut log_hidden=0u64;
    // The control connection may drop under a running stream (a relay or Wi-Fi blip). The video
    // and input keep their own UDP path and the host keeps the stream for twenty seconds, so the
    // control connection comes back underneath it instead of the stream restarting (owner,
    // 2026-12-11). Control messages meanwhile are dropped; a host that gave up says goodbye.
    let mut control_down: Option<Instant> = None;
    // The last message from the host on the control connection.
    let mut control_heard = Instant::now();
    // When this device last asked the host to restart the stream (full colour, another screen).
    let mut restart_at: Option<Instant> = None;
    let mut redial: Option<std::pin::Pin<Box<dyn std::future::Future<Output=Result<Connected,String>>+Send>>> = None;
    // The rate or colour changed: a host listing `liverate` changes the running stream, any other
    // (or one that refused) gets a new one.
    let (mut ask_again,mut live_refused)=(false,false);
    // Another format always takes a new stream.
    let (mut new_format,mut now_codec)=(false,String::new());
    let result:Result<(),String>=async {loop{
        if std::mem::take(&mut ask_again) {
            if !std::mem::take(&mut new_format) && !live_refused && conn.caps.iter().any(|c|c=="liverate") {
                ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.rate","fps":now_rate.0,"maxKbps":now_rate.1,"chroma":if now_chroma {"444"} else {""},"smooth":now_smooth})).await?;
            } else {
                // The new stream.ready carries a new session, which resets the receiver.
                ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.stop"})).await?;
                ctl(&mut conn.socket,control_down.is_some(),start_message(&cands,now_size.0,now_size.1,&now_display,now_chroma,now_smooth,now_rate.0,now_rate.1)).await?;
                // The old session is over from here: its goodbye, which can beat the new
                // stream.ready here, must not end the stream (owner, 2026-12-13).
                receiver=None;session_id=None;high_seq=None;cursor_seq=None;restart_at=Some(Instant::now());
            }
        }
        tokio::select!{
            command=commands.recv()=>match command{
                None|Some(Command::Stop)=>break Ok(()),
                Some(Command::Display(id))=>{now_display=id.clone();restart_at=Some(Instant::now());ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.display","id":id})).await?},
                Some(Command::Size(w,h))=>{now_size=(w,h);ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.size","w":w,"h":h})).await?},
                Some(Command::FullColour(on))=>if control_down.is_none() {
                    now_chroma=on;colour_shown=None;
                    ask_again=true;
                },
                Some(Command::Smooth(on))=>if control_down.is_none() {now_smooth=on;ask_again=true;},
                Some(Command::Rate(fps,kbps))=>if control_down.is_none() && now_rate!=(fps,kbps) {
                    now_rate=(fps,kbps);
                    ask_again=true;
                },
                Some(Command::Codecs(list))=>{
                    let had=std::mem::replace(&mut *options.codecs.lock().unwrap(),list.clone());
                    // Already in the only format left: nothing to change.
                    if had!=list && !(list.len()==1 && now_codec==list[0]) {ask_again=control_down.is_none();new_format=true;}
                },
                Some(Command::Keyframe)=>if let Some(r)=receiver.as_mut(){emit(r,&peer,Type::Idr,&[])?;},
                Some(Command::Clipboard(text))=>if clipboard_enabled && text.len()<=1_000_000 {
                    ctl(&mut conn.socket,control_down.is_some(),json!({"t":"clip","mime":"text/plain","data":text})).await?;
                },
                Some(Command::Mic(on))=>ctl(&mut conn.socket,control_down.is_some(),json!({"t":if on {"dev.start"} else {"dev.stop"},"kind":"mic"})).await?,
                Some(Command::MicFeed(feed))=>{mic_numbers.restart();mic_feed=Some(feed)},
                Some(Command::Cam(on))=>ctl(&mut conn.socket,control_down.is_some(),cam_message(on,&conn.caps)).await?,
                Some(Command::CamFeed(feed))=>{
                    cam_numbers.restart();cam_feed=Some(feed);
                    cam_local=peer.confirmed.is_some_and(|c|!relayed_by(&host_relays,c)&&is_local(c.0.ip()));
                    let rate=cam_rate.get_or_insert_with(||camera::Rate::new(cam_local,Instant::now()));
                    cam_video=conn.caps.iter().any(|c|c=="cam264")&&camera::as_video(cam_local,rate.step());
                    crate::camera::set(rate.step(),cam_video);
                },
                Some(Command::NearbyAnswer(id,allow))=>ctl(&mut conn.socket,control_down.is_some(),json!({"t":"nearby.answer","id":id,"allow":allow})).await?,
                Some(Command::ClipboardSharing(on))=>{
                    clipboard_enabled=on;
                    ctl(&mut conn.socket,control_down.is_some(),json!({"t":"clip.sub","on":on})).await?;
                },
                Some(Command::Input(value))=>{
                    let typ=value["t"].as_str().unwrap_or("");
                    if !matches!(typ,"key"|"mouse.move"|"mouse.button"|"mouse.scroll"|"mouse.pos"|"pad"|"pad.off"){continue;}
                    if let Some(r)=receiver.as_mut(){
                        emit(r,&peer,Type::Input,inputs.push(value,Instant::now()).ok_or("Invalid input event")?)?;
                    }
                }
            },
            packet=async{match mic_feed.as_mut(){Some(feed)=>feed.recv().await,None=>std::future::pending().await}}=>match packet{
                Some((number,payload))=>if let Some(r)=receiver.as_mut(){
                    if payload.len()<=secpar_stream::MAX_PLAIN {
                        let packet=r.seal_numbered(Type::Mic,mic_numbers.number(number),&payload).ok_or("Stream packet sequence exhausted; reconnect to rekey")?;
                        peer.send(&packet);
                    }
                },
                None=>mic_feed=None,
            },
            frame=async{match cam_feed.as_mut(){Some(feed)=>feed.recv().await,None=>std::future::pending().await}}=>match frame{
                Some((number,frame))=>if let Some(r)=receiver.as_mut(){
                    // What is left of the picture before this one goes first.
                    cam_out.send(r,&peer,usize::MAX)?;
                    let spare=if conn.caps.iter().any(|c|c=="camspare") {cam_spares.percent(Instant::now())} else {0};
                    cam_out.take(cam_numbers.number(number),frame,spare);
                    cam_out.next(r,&peer)?;
                },
                None=>cam_feed=None,
            },
            back=async{redial.as_mut().unwrap().await}, if redial.is_some()=>{
                redial=None;
                let lost=control_down.map_or(Duration::ZERO,|t|t.elapsed());
                match back {
                    Ok(c)=>{
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"control","back_under_stream",lost.as_millis() as u64);
                        conn.socket=c.socket;conn.caps=c.caps;conn.back=c.back;
                        control_down=None;control_heard=Instant::now();
                        // The relay offer may have gone into the dead connection.
                        relay_offered&=peer.confirmed.is_some();
                        if let Some(c)=moved_to.as_ref().filter(|_|moved.fresh(Instant::now())) {
                            ctl(&mut conn.socket,false,json!({"t":"stream.cand","c":c,"public":true})).await?;
                        }
                        // Another format was wanted while the control connection was away.
                        ask_again|=new_format;
                        if clipboard_enabled {ctl(&mut conn.socket,false,json!({"t":"clip.sub","on":true})).await?;}
                        if let Some(kind)=pad_kind_message(&options.pad_kind,&conn.caps) {ctl(&mut conn.socket,false,kind).await?;}
                        events.emit(Event::Status(if peer.confirmed.is_some_and(|c|relayed_by(&host_relays,c)){"Relay"}else{"Direct"}.into()))?;
                    }
                    Err(e) if lost>=RIDE_OUT || refused(&e) || conn.back.is_some() && e.starts_with("Access was removed")=>return Err("Connection closed".into()),
                    Err(_)=>{
                        let Some(back)=way_back(&conn,&options) else {return Err("Connection closed".into())};
                        redial=Some(Box::pin(async move{tokio::time::sleep(Duration::from_secs(1)).await;back.go().await}));
                    }
                }
            }
            message=control::next(&mut conn.socket), if control_down.is_none()=>{
                control_heard=Instant::now();
                let v=match message {
                    Ok(v)=>v,
                    Err(e) if session_id.is_some() && way_back(&conn,&options).is_some()=>{
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"control","dropped_under_stream",start.elapsed().as_millis() as u64);
                        events.emit(Event::Status("Reconnecting…".into()))?;
                        let _=e;
                        control_down=Some(Instant::now());
                        let Some(back)=way_back(&conn,&options) else {return Err("Connection closed".into())};
                        redial=Some(Box::pin(async move{back.go().await}));
                        continue;
                    }
                    Err(e)=>return Err(e),
                };
                match v["t"].as_str().unwrap_or(""){
                    "nearby.ask"=>if let (Some(id),Some(device))=(v["id"].as_str(),v["device"].as_str()) {
                        let device:String=device.chars().filter(|c|!c.is_control()).take(64).collect();
                        events.emit(Event::NearbyAsk(id.chars().take(64).collect(),device))?;
                    },
                    "nearby.done"=>if let Some(id)=v["id"].as_str() {events.emit(Event::NearbyDone(id.chars().take(64).collect()))?;},
                    "stream.ready"=>{
                        now_codec=v["codec"].as_str().unwrap_or("").into();
                        if !matches!(now_codec.as_str(),"h264"|"hevc") {return Err("The host sent a video format this app doesn't know".into());}
                        events.emit(Event::FullColour(v["chroma"]=="444"))?;
                        let encoder=v["encoder"].as_str().unwrap_or("");
                        events.emit(Event::HostEncoder(encoder.into()))?;
                        if !encoder.is_empty() {crate::connlog::note("video","host encoder",if encoder=="software" {"the processor"} else {"too slow for the rate asked"},0);}
                        let got=v["chroma"]=="444";
                        if now_chroma {
                            if let Some(line)=colour_notice(colour_shown,got,v["colour"].as_str()) {events.emit(Event::ColourNotice(line))?;}
                            colour_shown=Some(got);
                        }
                        // Which colour the host actually sends: it can turn full colour down (too little
                        // bitrate, an encoder too slow for the taller frame) and back up.
                        crate::connlog::note("video","colour",match (v["chroma"]=="444",now_chroma) {(true,_)=>"full colour (4:4:4)",(false,true)=>"4:2:0, full colour asked",_=>"4:2:0"},0);
                        events.emit(Event::StreamInfo {
                            width:v["w"].as_u64().unwrap_or(options.width as u64).clamp(1,8192) as u32,
                            height:v["h"].as_u64().unwrap_or(options.height as u64).clamp(1,8192) as u32,
                            fps:v["fps"].as_u64().unwrap_or(options.fps as u64).clamp(1, 120) as u32,
                        })?;
                        let id=v["session"].as_u64().and_then(|v|u32::try_from(v).ok()).ok_or("Invalid stream session")?;
                        if session_id!=Some(id){
                            let key: [u8;32]=base64::engine::general_purpose::STANDARD.decode(v["key"].as_str().ok_or("Missing stream key")?).map_err(|_|"Invalid stream key")?.try_into().map_err(|_|"Invalid stream key length")?;
                            receiver=Some(Receiver::new(&key,id));session_id=Some(id);high_seq=None;cursor_seq=None;received=0;inputs=Default::default();
                        }
                        if let Some(cands)=v["cands"].as_array(){peer.targets=cands.iter().filter_map(Value::as_str).filter_map(|s|s.parse().ok()).filter(SocketAddr::is_ipv4).take(32).collect();}
                        for (_,a) in late_targets.iter().filter(|(s,_)|*s==id as u64) {if !peer.targets.contains(a) {peer.targets.push(*a);}}
                        if let (Some(host),Some(port))=(&conn.direct_host,v["port"].as_u64().and_then(|p|u16::try_from(p).ok())){if let Ok(ip)=host.parse(){let a=SocketAddr::new(ip,port);if !peer.targets.contains(&a){peer.targets.push(a);}}}
                        peer.permit();ready_at.get_or_insert_with(Instant::now);
                    }
                    "stream.cand" if v["public"]==true=>if let (Some(a),Some(of))=(v["c"].as_str().and_then(|s|s.parse::<SocketAddr>().ok()).filter(|a|a.is_ipv4()||peer.six.is_some()),v["session"].as_u64().or(session_id.map(u64::from))) {
                        if late_targets.len()>=16 {late_targets.remove(0);}
                        late_targets.push((of,a));
                        if session_id.map(u64::from)==Some(of) && peer.targets.len()<32 && !peer.targets.contains(&a) {
                            crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream",if a.is_ipv6(){"host_ipv6"}else{"host_public_address"},start.elapsed().as_millis() as u64);
                            peer.targets.push(a);peer.permit();
                            // Through a relay by now: the new address is tried at once.
                            test_at=Instant::now()-Duration::from_secs(60);
                        }
                    },
                    "stream.cand"=>{if let Some(list)=v["relays"].as_array() {
                        host_times=list.iter().take(16).filter_map(|r|Some((r[0].as_str()?.to_string(),r[1].as_u64()?.min(u16::MAX as u64) as u16))).collect();
                    }if let Some(c)=v["c"].as_str().and_then(|s|s.parse::<SocketAddr>().ok()).filter(SocketAddr::is_ipv4){if host_relays.len()<32 && !host_relays.contains(&c){host_relays.push(c);}if peer.targets.len()<32 && !peer.targets.contains(&c){crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"turn","host_candidate",0);peer.targets.push(c);peer.permit();}}},
                    "stream.displays"=>events.emit(Event::Displays(v))?,
                    "rumble"=>if let Some(slot)=v["id"].as_u64().and_then(|i|rumble.get_mut(i as usize)){
                        *slot=(v["lo"].as_u64().unwrap_or(0).min(255) as u8,v["hi"].as_u64().unwrap_or(0).min(255) as u8);
                        events.emit(Event::Rumble(rumble))?;
                    },
                    "cursor.shape"=>{
                        if let(Some(encoded),Some(hx),Some(hy))=(v["png"].as_str().filter(|s|s.len()<=350_000),v["hx"].as_i64().and_then(|n|i32::try_from(n).ok()),v["hy"].as_i64().and_then(|n|i32::try_from(n).ok())) {
                            let name=v["name"].as_str().filter(|n|n.len()<=32&&n.bytes().all(|b|b.is_ascii_lowercase()||b==b'-')).map(str::to_owned);
                            if let Ok(png)=base64::engine::general_purpose::STANDARD.decode(encoded){events.emit(Event::CursorShape{png,hotspot:[hx,hy],name})?;}
                        }
                    },
                    "clip"=>if clipboard_enabled && v["mime"]=="text/plain" {
                        if let Some(text)=v["data"].as_str().filter(|s|s.len()<=1_000_000){events.emit(Event::Clipboard(text.into()))?;}
                    },
                    "dev.ready" if v["kind"]=="mic"=>events.emit(Event::Mic{on:true,reason:None})?,
                    "dev.stop" if v["kind"]=="mic"=>events.emit(Event::Mic{on:false,reason:v["msg"].as_str().map(str::to_string)})?,
                    "dev.ready" if v["kind"]=="cam"=>events.emit(Event::Cam{on:true,height:if v["h"]==1080 {1080} else {720},reason:None})?,
                    "dev.key" if v["kind"]=="cam"=>crate::camera::ask_full(),
                    "dev.stop" if v["kind"]=="cam"=>events.emit(Event::Cam{on:false,height:0,reason:v["msg"].as_str().map(str::to_string)})?,
                    // A host that predates the microphone: never end the stream over it.
                    // The error does not say which device: both stop, and only one that was asked for says why.
                    "error" if matches!(v["of"].as_str(),Some("dev.start"|"dev.stop"))=>{
                        events.emit(Event::Mic{on:false,reason:v["msg"].as_str().map(str::to_string)})?;
                        events.emit(Event::Cam{on:false,height:0,reason:v["msg"].as_str().map(str::to_string)})?;
                    },
                    "access"=>{
                        // The host lets go of the device at once; capture here stops with it.
                        let off=|kind:&str|v["off"].as_array().is_some_and(|a|a.iter().any(|x|x==kind));
                        if off("mic") {events.emit(Event::Mic{on:false,reason:None})?;}
                        if off("cam") {events.emit(Event::Cam{on:false,height:0,reason:None})?;}
                        if let Some(text)=access_notice(&v){events.emit(Event::Notice(text))?;}
                    },
                    "error" if v["of"]=="stream.rate"=>{live_refused=true;ask_again=true;},
                    "error" if soft_error(&v).is_some()=>events.emit(Event::Notice(soft_error(&v).unwrap_or_default().into()))?,
                    "error" if v["code"]=="audio_unavailable"=>events.emit(Event::AudioUnavailable(v["msg"].as_str().unwrap_or("Host audio is unavailable").into()))?,
                    "error" if matches!(v["of"].as_str(),Some("clip"|"clip.sub"))=>{
                        clipboard_enabled=false;
                        events.emit(Event::ClipboardUnavailable(v["msg"].as_str().unwrap_or("Clipboard sharing is unavailable on the host").into()))?;
                    },
                    "stream.error"|"error"=>return Err(v["msg"].as_str().unwrap_or("Host refused the stream").to_string()),
                    _=>{},
                }
            },
            Some(packet)=packets.recv()=>{
                let Some(r)=receiver.as_mut()else{continue;};let Some((h,plain))=r.open(&packet.data)else{continue;};
                stats_bytes=stats_bytes.saturating_add(packet.data.len() as u64);
                let route=Some((packet.from,packet.relayed));
                let test_reply=h.typ==Type::Probe && h.flags & secpar_stream::header::PATH_TEST!=0;
                if !test_reply && peer.confirmed!=route && switched_at.is_none_or(|t|t.elapsed()>Duration::from_secs(2)) {peer.on_route(packet.from,packet.relayed);rtt_least=u16::MAX;paths=PathTimes::default();direct_paths=Default::default();ways=Default::default();lossy.moved();left_path=None;crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream",if packet.relayed{"relay"}else{"direct"},start.elapsed().as_millis() as u64);events.emit(Event::Status(if relayed_by(&host_relays,(packet.from,packet.relayed)){"Relay"}else{"Direct"}.into()))?;}
                // An answer to a path test says nothing about this path: a relay that still answered kept the
                // stream on a direct path that was gone.
                if !test_reply {last_packet=Instant::now();if !packet.relayed {lan_access::worked(packet.from);}}
                received_authenticated=true;
                if high_seq.is_none() && matches!(h.typ,Type::Video|Type::Fec){report_base=h.seq;high_seq=Some(h.seq);}
                if test_reply {
                    let over_relay=|c|relayed_by(&host_relays,c);
                    // Answers from the other path are expected holes since their test went out; the rest aren't.
                    let other=peer.confirmed.is_some_and(|c|over_relay(c)!=over_relay((packet.from,packet.relayed)));
                    let ours=plain.get(8..16).is_some_and(|t|lossy.answer(u64::from_be_bytes(t.try_into().unwrap()),other));
                    let counted=other && (ours || packet.relayed);
                    // Its number is one of the stream's. One that comes ahead, or after its report went out, leaves a hole there.
                    if let Some(high)=high_seq {
                        if h.seq>high {test_holes=if counted {test_holes.max(1)} else {test_holes+1};}
                        else if h.seq>report_base {received=received.saturating_add(1);test_holes-=(counted && test_holes>0) as u32;}
                    }
                } else if let Some(high)=high_seq.as_mut(){*high=(*high).max(h.seq);
                    // A resent packet carries its first number: counted, it hid as much real loss.
                    if h.seq>report_base {received=received.saturating_add(1);}}
                match h.typ{
                    Type::Video|Type::Fec=>{
                        let now=Instant::now();
                        // One packet can complete several frames: a resent one releases those waiting behind it.
                        let first=r.assembler.push(h,plain,now);
                        let mut frames:Vec<_>=first.into_iter().collect();
                        while let Some(f)=r.assembler.pop(){frames.push(f);}
                        for frame in frames {last_frame=frame.id;delay.frame(start.elapsed().as_micros() as u64,frame.header.capture_us);stats_frames+=1;secpar_stream::timing::mark(secpar_stream::timing::Stage::Arrive);if let Some(sink)=&options.video_sink {sink(frame);}else{events.emit(Event::Video(frame))?;}}
                        for (id,frags) in r.assembler.nacks(now){log_resends+=1;emit(r,&peer,Type::Nack,&secpar_stream::nack::encode(id,&frags))?;}
                    },
                    Type::Audio if plain.len()>8 => {
                        let Some((spare,own))=secpar_stream::sound::pieces(h.frame_id,h.flags,&plain)else{continue;};
                        let twice=h.flags & secpar_stream::sound::PAIRED!=0;
                        for piece in spare.into_iter().chain([own]) {
                            let Some(place)=sound_order.place(piece.number,piece.capture_us)else{continue;};
                            let sound=Sound{opus:piece.opus.to_vec(),after_pause:place.after_pause,lost:place.lost,twice};
                            if let Some(sink)=&options.audio_sink{sink(sound);}
                            else{events.emit(Event::Audio{sound,received_at:Instant::now()})?;}
                        }
                    },
                    Type::Probe if plain.len()>=16 && test_reply=>{let echo=u64::from_be_bytes(plain[8..16].try_into().unwrap());let now=start.elapsed().as_micros() as u64;if echo>0 && now>=echo{let ms=((now-echo)/1000).min(u16::MAX as u64) as u16;if !packet.relayed && peer.confirmed.is_some_and(|c|relayed_by(&host_relays,c)){if !host_relays.contains(&packet.from){direct_paths.answer(packet.from,ms);}else{ways.answer((packet.from,None),ms);}}else if packet.relayed{if peer.confirmed.is_some_and(|c|relayed_by(&host_relays,c)){ways.answer((packet.from,Some(packet.slot)),ms);}else{paths.other(ms);}}}},
                    Type::Probe if plain.len()>=16=>{peer_t=u64::from_be_bytes(plain[..8].try_into().unwrap());let echo=u64::from_be_bytes(plain[8..16].try_into().unwrap());let (sent,lost)=up_loss.on_answer(&plain[16..]);if let Some(change)=peer.on_marks_report(sent,lost) {marks_note(&conn.computer.id,change);}if let Some(again)=inputs.on_answer(&plain[16..],Instant::now()){emit(r,&peer,Type::Input,again)?;}let now=start.elapsed().as_micros() as u64;if echo>0 && now>=echo{rtt=((now-echo)/1000).min(u16::MAX as u64) as u16;rtt_known=true;rtt_least=rtt_least.min(rtt);rtt_window.add(now-echo);cam_spares.answer(Instant::now(),sent,lost);if cam_feed.is_some() {
                        let rate=cam_rate.get_or_insert_with(||camera::Rate::new(cam_local,Instant::now()));
                        let before=rate.step();let step=rate.answer(Instant::now(),sent,lost,rtt);cam_video|=conn.caps.iter().any(|c|c=="cam264")&&camera::as_video(cam_local,step);let video=cam_video;crate::camera::set(step,video);
                        if step!=before {crate::connlog::note("cam","client",&if video {format!("{} kb/s at {} fps",step.kbps(720),step.video_fps)} else {format!("quality {} at {} fps",step.quality,step.fps)},0);}
                    } else if cam_rate.take().is_some() {crate::camera::set(camera::STEPS[0],false);}
                    delay.answer(now,now-echo,peer_t,plain.get(32..).unwrap_or_default());r.assembler.on_rtt(Duration::from_millis(rtt as u64));paths.current(rtt);}},
                    // One that was overtaken on the way would put the pointer back where it was.
                    Type::Cursor if plain.len()>=5 && cursor_seq.is_none_or(|n| (h.seq.wrapping_sub(n) as i32) > 0)=>{
                        cursor_seq=Some(h.seq);
                        events.emit(Event::Cursor{x:i16::from_be_bytes(plain[..2].try_into().unwrap()),y:i16::from_be_bytes(plain[2..4].try_into().unwrap()),visible:plain[4]!=0})?
                    },
                    // A stream this device just asked to restart (full colour, another screen) says goodbye
                    // on its way out; the new one follows on the control connection.
                    Type::Bye if restart_at.is_some_and(|t|t.elapsed()<Duration::from_secs(5))=>{},
                    Type::Bye=>return Err("Host ended the stream".into()),
                    _=>{},
                }
            },
            Some(relayed)=turn_rx.recv()=>{
                match (own_relay,relayed) {
                    (_,Some(_))=>turn_tries=3,
                    (Some(_),None)=>{
                        // Lost under the stream: get another, and tell the host its address.
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"turn","lost",start.elapsed().as_millis() as u64);
                        turn_started=false;turn_after=Some(Instant::now()+Duration::from_secs(2));relay_offered=false;
                        if matches!(second,Second::Open(..)) {second=Second::Done;peer.close(1-peer.slot);}
                        if peer.confirmed.is_some_and(|c|c.1) {peer.confirmed=None;probe_at=Instant::now()-Duration::from_secs(1);}
                    }
                    (None,None) if turn_tries>0=>{turn_tries-=1;turn_started=false;turn_after=Some(Instant::now()+Duration::from_secs(20));}
                    _=>{}
                }
                own_relay=relayed;
            }
            Some(relayed)=second_rx.recv()=>{
                crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"turn",if relayed.is_some(){"second_allocated"}else{"second_not_allocated"},start.elapsed().as_millis() as u64);
                second=match relayed {
                    Some(_) if own_relay.is_none()=>{peer.close(1-peer.slot);Second::Done},
                    Some(at)=>{ways.again();Second::Open(at,Instant::now()+Duration::from_secs(20),second_used.clone())},
                    None=>Second::Done,
                };
            }
            Some(public)=public_rx.recv()=>{
                crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream","public_address",start.elapsed().as_millis() as u64);
                cands.push(public.to_string());
                moved_to=Some(public.to_string());
                ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.cand","c":public.to_string(),"public":true})).await?;
            },
            _=tick.tick()=>{
                events.flush()?;
                if stats_at.elapsed()>=Duration::from_millis(500) {
                    let seconds=stats_at.elapsed().as_secs_f32();
                    let down_loss=if stats_expected==0 {0} else {(stats_missing as u64*1000/stats_expected as u64).min(1000) as u16};
                    events.emit(Event::Stats{rtt_ms:rtt_known.then_some(rtt),mbps:{mbps=stats_bytes as f32*8./seconds/1_000_000.;mbps},received_fps:stats_frames as f32/seconds,down_loss,up_loss:up_loss.permille(),arrival:delay.arrival()})?;
                    (stats_expected,stats_missing)=(0,0);
                    log_bytes+=stats_bytes;log_frames+=stats_frames;
                    stats_at=Instant::now();stats_bytes=0;stats_frames=0;
                }
                if log_at.elapsed()>=Duration::from_secs(10) {
                    let secs=log_at.elapsed().as_secs_f32();
                    let dropped=receiver.as_ref().map_or(log_dropped,|r|r.assembler.dropped);
                    let hidden=receiver.as_ref().map_or(log_hidden,|r|r.assembler.concealed);
                    // Kept under the log's 90-character detail limit.
                    crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stats",&format!("{:.0} fps in, {:.1} Mbps, rtt {rtt} ms, lost {}, hidden {}, key asks {log_keys}, resends {log_resends}",log_frames as f32/secs,log_bytes as f32*8./secs/1_000_000.,dropped.saturating_sub(log_dropped),hidden.saturating_sub(log_hidden)),start.elapsed().as_millis() as u64);
                    if let Some(line)=rtt_window.take() {crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"net",&line,start.elapsed().as_millis() as u64);}
                    (log_at,log_bytes,log_frames,log_dropped,log_keys,log_resends,log_hidden)=(Instant::now(),0,0,dropped,0,0,hidden);
                    crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"queue",&peer.packets.line(),start.elapsed().as_millis() as u64);
                    let even=peer.gaps.lock().unwrap().take();
                    let shared=shared_radio.load(Ordering::Relaxed);
                    if shared && !std::mem::replace(&mut radio_told,true) {events.emit(Event::AirDrop{gaps:false})?;}
                    // Once can be chance.
                    if shared && even.is_some() {even_gaps+=1;if even_gaps==3 {events.emit(Event::AirDrop{gaps:true})?;}}
                    if let Some(line)=even.filter(|_|shared) {crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"gaps",&format!("{line}, awdl0 up"),start.elapsed().as_millis() as u64);}
                    // This device can change networks while the host's address stays the same.
                    if let Some((addr,via))=peer.confirmed {peer.on_route(addr,via);}
                    if link_at.elapsed()>=Duration::from_secs(30) {
                        link_at=Instant::now();
                        let toward=peer.confirmed.map(|(a,_)|a.ip()).or_else(||conn.direct_host.as_deref().and_then(|h|h.parse().ok()));
                        if let Some(ip)=toward {
                            let label=crate::connlog::short_label(&conn.computer.id);
                            let shared=shared_radio.clone();
                            tokio::task::spawn_blocking(move||if let Some(line)=secpar_network::iface::describe_toward(ip) {shared.store(line.starts_with("link: Wi-Fi ")&&secpar_network::mac_wifi::awdl_up(),Ordering::Relaxed);crate::connlog::note(&label,"link",line.trim_start_matches("link: "),0);});
                        }
                    }
                    // How long frames waited for resends: the delay on top of the network a far viewer feels.
                    if let Some((n,avg,max))=receiver.as_mut().map(|r|r.assembler.take_held()).filter(|h|h.0>0) {
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"held",&format!("{n} frames waited for resent packets, {} ms avg, {} ms longest",avg.as_millis(),max.as_millis()),start.elapsed().as_millis() as u64);
                    }
                }
                let slept=clocks.take();
                if slept>=crate::slept::HOST_WAITS && session_id.is_some() {
                    woke=Some((Instant::now(),slept));
                    crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"sleep",&format!("this computer slept {} s",slept.as_secs()),start.elapsed().as_millis() as u64);
                }
                if woke.is_some_and(|(at,slept)|crate::slept::stream_over(slept,at.elapsed(),last_packet.elapsed())) {
                    return Err("Stream packets stopped arriving during sleep".into());
                }
                if woke.is_some_and(|(at,_)|at.elapsed()>Duration::from_secs(15)) {woke=None;}
                if start.elapsed()>Duration::from_secs(20) && last_packet.elapsed()>Duration::from_secs(15){
                    return Err(if received_authenticated{"Stream packets stopped arriving for 15 seconds"}else{"Host control connected, but no authenticated stream packets arrived"}.into());
                }
                if moved.check(Instant::now()) {
                    crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream","network_changed",start.elapsed().as_millis() as u64);
                    peer.moved();moved_to=None;six_for=None;
                    if peer.confirmed.is_some_and(|c|c.1) {peer.confirmed=None;probe_at=Instant::now()-Duration::from_secs(1);}
                    if own_relay.take().is_some() {turn_started=false;turn_after=None;relay_offered=false;}
                    if matches!(second,Second::Open(..)) {second=Second::Done;}
                    turn_tries=3;
                    ping_at=Instant::now()-Duration::from_secs(20);
                }
                if peer.confirmed.is_some() && last_packet.elapsed()>moved.path_lost_after(Instant::now()) {
                    peer.confirmed=None;probe_at=Instant::now()-Duration::from_secs(1);
                    events.emit(Event::Status("Reconnecting stream route".into()))?;
                }
                if let Some(r)=receiver.as_mut(){
                    cam_out.next(r,&peer)?;
                    let now=Instant::now();
                    if let Some(again)=inputs.due(now){emit(r,&peer,Type::Input,again)?;}
                    r.assembler.tick(now);
                    while let Some(frame)=r.assembler.pop(){last_frame=frame.id;stats_frames+=1;if let Some(sink)=&options.video_sink {sink(frame);}else{events.emit(Event::Video(frame))?;}}
                    for (id,frags) in r.assembler.nacks(now){log_resends+=1;emit(r,&peer,Type::Nack,&secpar_stream::nack::encode(id,&frags))?;}
                    if queue_route!=peer.confirmed {queue_route=peer.confirmed;queue.reset(Instant::now());}
                    for (capture_us,arrived) in r.assembler.arrivals.drain(..){queue.add(capture_us,arrived);}
                    if probe_at.elapsed()>Duration::from_millis(if peer.confirmed.is_some(){500}else{200}){probe_at=Instant::now();let mut body=(start.elapsed().as_micros() as u64).to_be_bytes().to_vec();body.extend(peer_t.to_be_bytes());emit(r,&peer,Type::Probe,&body)?;}
                    if report_at.elapsed()>Duration::from_millis(100){report_at=Instant::now();let expected=high_seq.map(|h|h.saturating_sub(report_base)).unwrap_or(0);let holes=test_holes.min(expected.saturating_sub(received));test_holes-=holes;received=received.saturating_add(holes);let loss=if expected==0{0}else{expected.saturating_sub(received).saturating_mul(1000)/expected};stats_expected=stats_expected.saturating_add(expected);stats_missing=stats_missing.saturating_add(expected.saturating_sub(received));if expected>received{lost_at=Some(Instant::now());}lossy.report(start.elapsed().as_micros() as u64,expected,expected.saturating_sub(received),r.assembler.dropped+r.assembler.concealed);let mut body=[0;17];body[16]=secpar_stream::frame::NAMES_LOSSES|options.sound_on.is_some_and(|on|!on()) as u8|(peer.confirmed.is_some_and(|(a,_)|wired.toward(a.ip())) as u8)<<1;if lost_at.is_some_and(|t|t.elapsed()<TWICE_FOR){body[16]|=secpar_stream::sound::TWICE;}body[..4].copy_from_slice(&last_frame.to_be_bytes());body[4..6].copy_from_slice(&(loss.min(1000) as u16).to_be_bytes());body[10..12].copy_from_slice(&rtt.to_be_bytes());let queue_ms=queue.take_ms();body[12..14].copy_from_slice(&queue_ms.to_be_bytes());
                        if peer.confirmed.is_some() {if let Some(change)=peer.on_marks_report(0,0) {marks_note(&conn.computer.id,change);}}
                        files.report(yielding::Report{
                            remote:peer.confirmed.is_some_and(|c|relayed_by(&host_relays,c)||!is_local(c.0.ip())),
                            // A still picture needs little now and more the moment it moves.
                            kbps:((mbps*1000.) as u32).max(2_000),
                            loss_permille:(loss.min(1000) as u16).max(up_loss.permille().unwrap_or(0)),
                            queue_ms:{r.assembler.full=queue_ms>=crate::receiver::FULL_MS;queue_ms.max(rtt.saturating_sub(rtt_least))},full_ms:20,
                        });
                        body[14..16].copy_from_slice(&(expected.min(u16::MAX as u32) as u16).to_be_bytes());emit(r,&peer,Type::Report,&body)?;report_base=high_seq.unwrap_or(0);received=0;}
                    if (r.assembler.needs_keyframe() || r.assembler.recover || events.needs_keyframe()) && idr_at.elapsed()>Duration::from_millis(250){idr_at=Instant::now();log_keys+=1;
                        // Only a lost frame on a refreshing stream: [1], a refresh sweep heals it. Anything else needs a key frame.
                        let sweep=!(r.assembler.needs_keyframe()||events.needs_keyframe()||r.assembler.recover_whole);
                        // A decoder that failed lost no frame: that says nothing about the link.
                        let lost=if events.needs_keyframe() {None} else {r.assembler.lost_from()};
                        (r.assembler.recover,r.assembler.recover_whole)=(false,false);
                        emit(r,&peer,Type::Idr,&secpar_stream::frame::repair_request(sweep,lost))?;}
                }
                if let (Some(r),Some((addr,via)))=(receiver.as_mut(),peer.confirmed) {
                    let settled=switched_at.is_none_or(|t|t.elapsed()>Duration::from_secs(10));
                    let probe=||{let mut body=(start.elapsed().as_micros() as u64).to_be_bytes().to_vec();body.extend(peer_t.to_be_bytes());body};
                    let (mut to,mut for_loss,mut change)=(None,false,None);
                    let now=start.elapsed().as_micros() as u64;
                    let relayed=relayed_by(&host_relays,(addr,via));
                    // Several of these can be on their way at once.
                    let holes=2+(rtt as u64*1000/crate::lossy::TEST_EVERY) as u32;
                    // A direct path that loses packets, and the relay beside it; on the relay, the path that was left.
                    if path_test && settled && (left_path.is_some()==relayed) && (relayed || own_relay.is_some() && !is_local(addr.ip())) && lossy.test_due(now) {
                        let mut body=now.to_be_bytes().to_vec();body.extend(peer_t.to_be_bytes());
                        lossy.sent(now);test_holes=(test_holes+1).min(holes.max(test_holes));
                        for (to,relay) in if let Some(left)=left_path {[Some((left,false)),None]} else {[Some((addr,false)),Some((addr,true))]}.into_iter().flatten() {
                            up_loss.sent_test(r.next_seq());if let Some(pkt)=r.seal_flags(Type::Probe,secpar_stream::header::PATH_TEST,&body){peer.send_on(&pkt,to,relay);}
                        }
                    }
                    if !path_test || !settled {
                    } else if relayed {
                        // Relayed: try the computer's own addresses, and leave the relay when one answers.
                        if test_at.elapsed()>direct_paths.every() {
                            test_at=Instant::now();direct_paths.round();
                            for target in peer.targets.iter().filter(|a|!host_relays.contains(a)).take(8) {
                                up_loss.sent_test(r.next_seq());if let Some(pkt)=r.seal_flags(Type::Probe,secpar_stream::header::PATH_TEST,&probe()){peer.send_on(&pkt,*target,false);}
                            }
                        }
                        to=paths.current_ms().and_then(|ms|direct_paths.good(ms)).filter(|_|lossy.may_return(now)).map(|a|(a,false));
                    } else if own_relay.is_some() && test_at.elapsed()>Duration::from_secs(1) {
                        test_at=Instant::now();test_holes=(test_holes+1).min(holes.max(test_holes));paths.test();
                        up_loss.sent_test(r.next_seq());if let Some(pkt)=r.seal_flags(Type::Probe,secpar_stream::header::PATH_TEST,&probe()){peer.send_on(&pkt,addr,true);}
                        for_loss=!paths.other_faster() && paths.other_close() && !is_local(addr.ip()) && lossy.leave(now,mbps);
                        to=(for_loss || paths.other_faster()).then_some((addr,true));
                    }
                    if let Some((slot,_))=closing.filter(|c|Instant::now()>=c.1) {closing=None;peer.close(slot);}
                    if path_test && relay_paths && settled && relayed && to.is_none() {
                        let current=paths.current_ms();
                        if ways_at.elapsed()>ways.every() {
                            ways_at=Instant::now();ways.round();
                            let slots=[own_relay.map(|_|peer.slot),matches!(second,Second::Open(..)).then_some(1-peer.slot)];
                            let options=peer.targets.iter().flat_map(|a|{
                                let own=!host_relays.contains(a);
                                let far=matches!(a,SocketAddr::V4(v) if secpar_network::turn::is_public(v));
                                [(!own).then_some((*a,None)),slots[0].filter(|_|own&&far).map(|s|(*a,Some(s))),slots[1].filter(|_|own&&far).map(|s|(*a,Some(s)))]
                            }).flatten();
                            for way in options.filter(|w|*w!=(addr,via.then_some(peer.slot))).take(8) {
                                up_loss.sent_test(r.next_seq());if let Some(pkt)=r.seal_flags(Type::Probe,secpar_stream::header::PATH_TEST,&probe()){peer.send_way(&pkt,way);}
                            }
                        }
                        change=current.and_then(|ms|ways.better(ms));
                        match &second {
                            Second::Open(_,until,_) if change.is_none() && Instant::now()>*until=>{second=Second::Done;peer.close(1-peer.slot);}
                            Second::No if own_relay.is_some()=>if let Some(c)=current.and_then(|ms|relay::nearer(options.turn.as_ref().map_or(&[],|t|&t.near[..]),&host_times,ms)).filter(|t|peer.turn().is_none_or(|now|now.server.to_string()!=t.server)).and_then(GuestTurn::community) {
                                second=Second::Opening;
                                let (used,lost,tx)=(Arc::new(AtomicBool::new(false)),turn_tx.clone(),second_tx.clone());
                                let (socket,slot,live)=(peer.socket.clone(),peer.turns[1-peer.slot].clone(),peer.live.clone());
                                let to:Vec<_>=peer.targets.iter().filter_map(|a|if let SocketAddr::V4(a)=a{Some(*a)}else{None}).collect();
                                second_used=used.clone();
                                tokio::spawn(async move{
                                    // Lost before the stream came over: nothing was.
                                    let gone=move||if used.load(Ordering::Relaxed) {tokio::spawn(async move{let _=lost.send(None).await;});};
                                    let _=tx.send(relay::open(c,socket,slot,to,live,|_,_|{},gone).await).await;
                                });
                            },
                            _=>{},
                        }
                    }
                    if let Some((a,slot))=change {
                        if slot==Some(1-peer.slot) {
                            // Over to the relay beside ours. What is still on its way through the old one gets here first.
                            if let Second::Open(at,_,used)=std::mem::replace(&mut second,Second::Done) {
                                used.store(true,Ordering::Relaxed);
                                closing=Some((peer.slot,Instant::now()+Duration::from_secs(3)));peer.slot=1-peer.slot;
                                own_relay=Some(at);relay_offered=false;
                            }
                        }
                        to=Some((a,slot.is_some()));
                    }
                    if let Some(route)=to {
                        ways=Default::default();
                        peer.on_route(route.0,route.1);rtt_least=u16::MAX;switched_at=Some(Instant::now());paths=PathTimes::default();direct_paths=Default::default();
                        if for_loss {lossy.left(now);left_path=Some(addr);}else if change.is_none() {lossy.moved();left_path=None;}
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream",if for_loss{"switched_relay_loss"}else if change.is_some(){"switched_relay_shorter"}else if route.1{"switched_relay"}else{"switched_direct"},start.elapsed().as_millis() as u64);
                        events.emit(Event::Status(if relayed_by(&host_relays,route){"Relay"}else{"Direct"}.into()))?;
                        // The host only knows a relay by being told: taken for a direct path, it got key
                        // frames in one burst and no limit on the bitrate, and dropped packets.
                        if let (true,Some(c),false,None)=(route.1,own_relay,relay_offered,control_down) {
                            relay_offered=true;ctl(&mut conn.socket,false,json!({"t":"stream.cand","c":c.to_string()})).await?;
                        }
                        // a normal probe on the new path moves the host's stream there
                        emit(r,&peer,Type::Probe,&probe())?;
                    }
                }
                if ping_at.elapsed()>Duration::from_secs(10){ping_at=Instant::now();ctl(&mut conn.socket,control_down.is_some(),json!({"t":"ping"})).await?;}
                // The host answers pings. A connection that died without a word (another network, a router's
                // restart) stays open here for minutes, and the host ends the healthy stream after 30-60 s.
                if control_down.is_none() && (control_heard.elapsed()>CONTROL_SILENT || moved.control_gone(Instant::now(),control_heard)) && session_id.is_some() && way_back(&conn,&options).is_some() {
                    crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"control","silent_under_stream",start.elapsed().as_millis() as u64);
                    events.emit(Event::Status("Reconnecting…".into()))?;
                    control_down=Some(Instant::now());
                    let Some(back)=way_back(&conn,&options) else {return Err("Connection closed".into())};
                    redial=Some(Box::pin(async move{back.go().await}));
                }
                let test_relay=path_test && peer.confirmed.is_some_and(|c|!c.1) && start.elapsed()>Duration::from_secs(8);
                let waited=if remote {ready_at.is_some_and(|t|t.elapsed()>relay::REMOTE_WAIT)} else {start.elapsed()>relay::LOCAL_WAIT};
                if !turn_started && has_relay && turn_after.is_none_or(|t|Instant::now()>=t) && (test_relay || peer.confirmed.is_none() && waited) {
                    turn_started=true;let computer=conn.computer.clone();let guest=options.turn.clone();let early=early_creds.take();let socket=peer.socket.clone();let slot_no=peer.slot;let slot=peer.turns[slot_no].clone();let peers:Vec<_>=peer.targets.iter().filter_map(|a|if let SocketAddr::V4(a)=a{Some(*a)}else{None}).collect();let tx=turn_tx.clone();let live=peer.live.clone();
                    let packets=peer.packets.clone();
                    tokio::spawn(async move{
                        // Each relay step goes in the log: a friend's network can stop it anywhere.
                        let log=crate::connlog::Conn::new(&computer.id);
                        let early=match early {Some(t)=>t.await.ok().flatten(),None=>None};
                        let mut creds=match early {Some(c)=>Some(c),None=>relay::credentials(&computer,guest.as_ref(),false).await};
                        let mut allocated=None;
                        for fresh in [false,true] {
                            if fresh {creds=relay::credentials(&computer,guest.as_ref(),true).await;}
                            log.note("turn",if creds.is_some(){"credentials"}else{"no_credentials"},0);
                            let Some(c)=creds.take() else {break};
                            let (packets,lost)=(packets.clone(),tx.clone());
                            allocated=relay::open(c,socket.clone(),slot.clone(),peers.clone(),live.clone(),move|peer,data|packets.push(Packet{data,from:peer.into(),relayed:true,slot:slot_no}),move||{tokio::spawn(async move{let _=lost.send(None).await;});}).await;
                            if allocated.is_some() || guest.as_ref().is_some_and(|g|g.fallback.is_none()) {break;}
                        }
                        log.note("turn",if allocated.is_some(){"allocated"}else{"not_allocated"},log.began().elapsed().as_millis() as u64);
                        let _=tx.send(allocated).await;
                    });
                }
                // No direct way over IPv4 so far: both ends try IPv6 as well.
                if ipv6 && six_for!=session_id && control_down.is_none() && ready_at.is_some_and(|t|t.elapsed()>SIX_AFTER) && peer.confirmed.is_none_or(|c|relayed_by(&host_relays,c)) {
                    six_for=session_id;
                    let ours=peer.open_six();
                    crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream",if ours.is_some(){"asks_ipv6"}else{"no_ipv6_here"},start.elapsed().as_millis() as u64);
                    if let Some(c)=ours {ctl(&mut conn.socket,false,json!({"t":"stream.cand","c":c.to_string(),"public":true})).await?;}
                }
                if let (Some(c),false,None,None)=(own_relay,relay_offered,peer.confirmed,control_down) {
                    relay_offered=true;ctl(&mut conn.socket,false,json!({"t":"stream.cand","c":c.to_string()})).await?;
                }
            }
        }
    }}.await;
    if let Some(r) = receiver.as_mut() {
        let _ = emit(r, &peer, Type::Bye, &[]);
    }
    let _ = ctl(&mut conn.socket,control_down.is_some(), json!({"t":"stream.stop"})).await;
    let _ = conn.socket.close(None).await;
    result
}

#[cfg(test)]
mod guest_tests {
    use super::*;
    #[test]
    fn pad_kind_is_sent_only_to_hosts_that_offer_it() {
        let caps=|v:&[&str]|v.iter().map(|s|s.to_string()).collect::<Vec<_>>();
        assert_eq!(pad_kind_message("ds4",&caps(&["pad","pad.ds4"])),Some(json!({"t":"pad.kind","kind":"ds4"})));
        assert_eq!(pad_kind_message("ds4",&caps(&["pad"])),None);
        assert_eq!(pad_kind_message("x360",&caps(&["pad","pad.ds4"])),None);
        assert_eq!(pad_kind_message("",&caps(&["pad.ds4"])),None);
    }
    #[test]
    fn refusals_of_one_message_do_not_end_the_session() {
        assert!(soft_error(&json!({"t":"error","code":"forbidden"})).is_some());
        assert!(soft_error(&json!({"t":"error","code":"pad_limit"})).is_some());
        assert!(soft_error(&json!({"t":"error","code":"unsupported","of":"pad"})).is_some());
        for end in [json!({"code":"guest_ended"}),json!({"code":"busy"}),json!({"code":"locked"}),json!({"code":"unsupported","of":"clip"}),json!({})] {
            assert!(soft_error(&end).is_none(),"{end} must end the session");
        }
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    #[test]
    fn a_full_queue_counts_what_it_drops() {
        let (q,mut rx)=Queue::new(4);
        let packet=||Packet{data:vec![],from:"192.0.2.1:9".parse().unwrap(),relayed:false,slot:0};
        for _ in 0..3 {q.push(packet());}
        assert_eq!(q.line(),"dropped 0, longest queue 3 of 4");
        for _ in 0..3 {q.push(packet());}
        assert_eq!(q.line(),"dropped 2, longest queue 4 of 4");
        while rx.try_recv().is_ok() {}
        q.push(packet());
        assert_eq!(q.line(),"dropped 0, longest queue 1 of 4");
    }
}

/// 1 ms system timer resolution while a stream runs (Windows; elsewhere timers are already fine).
struct FineTimer;
impl FineTimer {
    fn new() -> Self {
        #[cfg(windows)]
        // SAFETY: balanced with timeEndPeriod in Drop.
        unsafe { winmm::timeBeginPeriod(1); }
        FineTimer
    }
}
impl Drop for FineTimer {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: matches the timeBeginPeriod in new.
        unsafe { winmm::timeEndPeriod(1); }
    }
}
#[cfg(windows)]
mod winmm {
    #[link(name = "winmm")]
    unsafe extern "system" {
        pub fn timeBeginPeriod(period: u32) -> u32;
        pub fn timeEndPeriod(period: u32) -> u32;
    }
}

#[cfg(test)]
mod colour_notice_tests {
    use super::colour_notice;
    #[test]
    fn a_full_colour_frame_is_told_by_its_shape() {
        use super::packed;
        assert!(packed([1920,2160],[1920,1080]));
        assert!(!packed([1920,1080],[1920,1080]));
        // Frames from before a change of size, in either colour.
        assert!(packed([3840,4320],[1920,1080]) && !packed([3840,2160],[1920,1080]));
        assert!(packed([1280,1440],[2560,1440]) && !packed([1280,720],[2560,1440]));
        // Decoders round up: 1088 rows, 2176 rows.
        assert!(packed([1920,2176],[1920,1080]) && !packed([1920,1088],[1920,1080]));
        assert!(!packed([1920,1080],[0,0]));
    }
    #[test]
    fn full_colour_lines_only_when_it_changes() {
        assert_eq!(colour_notice(None,true,None),None);
        assert_eq!(colour_notice(Some(true),true,None),None);
        assert_eq!(colour_notice(Some(false),false,Some("bitrate")),None);
        assert_eq!(colour_notice(None,false,Some("bitrate")).as_deref(),Some("Full colour off · bitrate too low"));
        assert_eq!(colour_notice(Some(true),false,Some("encoder")).as_deref(),Some("Full colour off · host encoder too slow"));
        assert_eq!(colour_notice(Some(true),false,None).as_deref(),Some("Full colour off"));
        assert_eq!(colour_notice(Some(false),true,None).as_deref(),Some("Full colour on"));
    }
}
