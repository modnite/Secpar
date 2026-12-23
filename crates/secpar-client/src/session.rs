mod events;
use events::UiEvents;
use crate::{
    control::{self, Computer, Connected},
    receiver::{Receiver, VideoFrame},
};
use base64::Engine;
use secpar_network::{stun, turn::Turn};
use secpar_stream::Type;
use serde_json::{json, Value};
use std::{
    net::{SocketAddr, SocketAddrV4, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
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
    /// Start or stop sending this device's camera (hosts that list `cam`).
    Cam(bool),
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
    Audio {packet:Vec<u8>,received_at:Instant},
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
    /// Full colour was asked for and the host turned it off or back on: a short line to show.
    ColourNotice(String),
    /// Loss in tenths of a percent: `down_loss` host to this device, `up_loss` this device to the host
    /// (None until a host that counts it has answered twice).
    Stats {rtt_ms:Option<u16>,mbps:f32,received_fps:f32,down_loss:u16,up_loss:Option<u16>},
    /// Latest rumble (large, small motor) the host asked for, per controller id 0..=3.
    Rumble([(u8,u8);4]),
    /// Whether the host can create virtual controllers. Sent once, only when the host listed its abilities.
    PadSupport(bool),
    /// A refusal that leaves the session open, such as a message the grant does not allow.
    Notice(String),
    /// What the host allows this connection to do, from a friend's `welcome`.
    Caps(Vec<String>),
    /// The host's microphone for this device is ready (`on`), or it stopped or was refused, with
    /// the host's reason when it gave one.
    Mic { on: bool, reason: Option<String> },
    /// The same for the camera.
    Cam { on: bool, reason: Option<String> },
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
#[derive(Clone)]
pub struct Options {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub max_kbps: u32,
    pub discover_public: bool,
    pub audio: bool,
    /// Optional nonblocking audio delivery independent of UI event consumption.
    pub audio_sink: Option<Arc<dyn Fn(Vec<u8>)+Send+Sync>>,
    /// Optional nonblocking decoder delivery independent of UI event consumption.
    pub video_sink: Option<Arc<dyn Fn(VideoFrame)+Send+Sync>>,
    pub clipboard: bool,
    /// The display to stream (an id from `stream.displays`); empty for the one set on the computer.
    pub display: String,
    /// Ask for full colour (4:4:4 packed into a double-height frame).
    pub chroma444: bool,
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
            video_sink: None,
            clipboard: true,
            display: String::new(),
            chroma444: false,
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
}
struct Peer {
    socket: Arc<UdpSocket>,
    turn: Arc<Mutex<Option<Arc<Turn>>>>,
    targets: Vec<SocketAddr>,
    confirmed: Option<(SocketAddr, bool)>,
    live: Arc<AtomicBool>,
    reader: Option<std::thread::JoinHandle<()>>,
    /// Where relayed packets that arrive over TLS join the UDP ones.
    packets: mpsc::Sender<Packet>,
}
impl Peer {
    fn new(socket: UdpSocket) -> (Self, mpsc::Receiver<Packet>) {
        // A key frame arrives as a burst of a few hundred kilobytes within milliseconds. The
        // system's default receive buffer (64 KB on Windows) overflowed whenever the reader thread
        // was descheduled, and that loss on this machine looked like loss on the link.
        let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(4 << 20);
        let socket = Arc::new(socket);
        let turn = Arc::new(Mutex::new(None::<Arc<Turn>>));
        let live = Arc::new(AtomicBool::new(true));
        let (s, t, l) = (socket.clone(), turn.clone(), live.clone());
        let (tx, rx) = mpsc::channel(1024);
        let packets = tx.clone();
        let reader = std::thread::spawn(move || {
            let _ = s.set_read_timeout(Some(Duration::from_millis(30)));
            let mut b = [0; 2048];
            while l.load(Ordering::Relaxed) {
                let Ok((n, from)) = s.recv_from(&mut b) else {
                    continue;
                };
                let relay = t.lock().unwrap().clone();
                let packet = if let Some(t) = relay.filter(|t| t.server == from) {
                    t.on_packet(&b[..n]).map(|(peer, data)| Packet {
                        data,
                        from: peer.into(),
                        relayed: true,
                    })
                } else if n > 0 && b[0] >> 4 == 1 {
                    Some(Packet {
                        data: b[..n].to_vec(),
                        from,
                        relayed: false,
                    })
                } else {
                    None
                };
                if let Some(p) = packet {
                    let _ = tx.try_send(p);
                }
            }
        });
        (
            Self {
                socket,
                turn,
                targets: vec![],
                confirmed: None,
                live,
                reader: Some(reader),
                packets,
            },
            rx,
        )
    }
    fn send(&self, b: &[u8]) {
        let turn = self.turn.lock().unwrap().clone();
        let targets = self
            .confirmed
            .map(|p| vec![p])
            .unwrap_or_else(|| self.targets.iter().map(|p| (*p, false)).collect());
        for (addr, via) in targets {
            if !via {
                let _ = self.socket.send_to(b, addr);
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
        if !via {
            let _ = self.socket.send_to(b, addr);
        } else if let (Some(t), SocketAddr::V4(to)) = (self.turn.lock().unwrap().clone(), addr) {
            t.send_raw(&self.socket, &t.wrap(to, b));
        }
    }
    fn permit(&self) {
        if let Some(t) = self.turn.lock().unwrap().clone() {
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
        if let Some(t) = self.turn.lock().unwrap().take() {
            let socket = self.socket.clone();
            std::thread::spawn(move || t.refresh(&socket, 0));
        }
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

fn now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
/// The relay's address over UDP, and over TLS for networks that block UDP.
struct TurnCreds {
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
    Some(TurnCreds { udp, tls: Some((host, 443)), user: t.user.clone(), pass: t.pass.clone() })
}

async fn turn_credentials(computer: &Computer) -> Option<TurnCreds> {
    let r = computer.relay.as_ref()?;
    let url = r
        .signed_url(&computer.id, now_s(), "turn")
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

/// Allocates on `t`, permits the computer's addresses and keeps the allocation fresh.
async fn start_relay(t: Arc<Turn>, socket: Arc<UdpSocket>, peers: Vec<SocketAddrV4>, live: Arc<AtomicBool>) -> Option<SocketAddrV4> {
    let result = tokio::task::spawn_blocking({ let t = t.clone(); let socket = socket.clone(); let peers = peers.clone(); move || { let a = t.allocate(&socket); if a.is_some() { t.permit(&socket, &peers); } a } }).await.ok().flatten();
    if result.is_some() {
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(200)).await;
                if !live.load(Ordering::Relaxed) { break; }
                let (t, s, peers) = (t.clone(), socket.clone(), peers.clone());
                let _ = tokio::task::spawn_blocking(move || { t.refresh(&s, 600); t.permit(&s, &peers); }).await;
            }
        });
    }
    result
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
}
impl PathTimes {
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
        Self::push(&mut self.other, ms);
    }
    fn median(v: &std::collections::VecDeque<u16>) -> u16 {
        let mut s: Vec<u16> = v.iter().copied().collect();
        s.sort_unstable();
        s[s.len() / 2]
    }
    /// The other path is clearly quicker: five samples each, 30 % and 20 ms faster by the median.
    fn other_faster(&self) -> bool {
        if self.current.len() < 5 || self.other.len() < 5 {
            return false;
        }
        let (cur, other) = (Self::median(&self.current) as u32, Self::median(&self.other) as u32);
        other * 10 < cur * 7 && cur >= other + 20
    }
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
    let direct = conn.direct_host.clone();
    let discover_public = options.discover_public;
    let (socket, cands) = tokio::task::spawn_blocking(move || {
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
    let (peer, mut packets) = Peer::new(socket);
    let mut peer = peer;
    let start_message=|w:u32,h:u32,display:&str,chroma444:bool,fps:u32,kbps:u32|json!({"t":"stream.start","w":w,"h":h,"fps":fps,"maxKbps":kbps,"codecs":*options.codecs.lock().unwrap(),"audio":options.audio,"cands":cands,"display":display,"chroma":if chroma444 {"444"} else {""}});
    control::send(&mut conn.socket,start_message(options.width,options.height,&options.display,options.chroma444,options.fps,options.max_kbps)).await?;
    // What the stream is now, so a restart for full colour or a new rate keeps what was picked since.
    let (mut now_size,mut now_display)=((options.width,options.height),options.display.clone());
    let (mut now_chroma,mut now_rate)=(options.chroma444,(options.fps,options.max_kbps));
    // Whether the last stream.ready since full colour was asked for carried it.
    let mut colour_shown:Option<bool>=None;
    if let Some(kind)=pad_kind_message(&options.pad_kind,&conn.caps) {control::send(&mut conn.socket,kind).await?;}
    let mut clipboard_enabled=options.clipboard;
    if clipboard_enabled {control::send(&mut conn.socket,json!({"t":"clip.sub","on":true})).await?;}
    let mut receiver = None::<Receiver>;
    let mut session_id = None;
    let mut peer_t = 0u64;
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
    let mut up_loss = secpar_stream::uplink::Loss::default();
    let mut last_packet = Instant::now();
    let mut received_authenticated=false;
    let mut turn_started = false;
    // Timing the other path (direct or relay) against the current one; hosts listing `pathprobe`
    // answer test probes without moving the stream.
    let path_test = conn.caps.iter().any(|c| c == "pathprobe");
    let (mut relay_for_test, mut relay_ready) = (false, false);
    let mut paths = PathTimes::default();
    let mut test_at = Instant::now();
    // After a switch, packets still on their way on the old path must not switch back.
    let mut switched_at: Option<Instant> = None;
    let (turn_tx, mut turn_rx) = mpsc::channel::<Option<SocketAddrV4>>(1);
    let mut inputs = std::collections::VecDeque::new();
    let mut mic_feed: Option<mpsc::Receiver<(u32, Vec<u8>)>> = None;
    let mut cam_feed: Option<mpsc::Receiver<(u32, Vec<u8>)>> = None;
    let mut rumble=[(0u8,0u8);4];
    let mut input_id = 0u64;
    let (mut stats_at,mut stats_bytes,mut stats_frames,mut rtt_known)=(Instant::now(),0u64,0u32,false);
    // Every 10 s into the connection log ("Send logs"): what this device received and asked for.
    let (mut log_at,mut log_bytes,mut log_frames,mut log_dropped,mut log_keys,mut log_resends)=(Instant::now(),0u64,0u32,0u64,0u32,0u32);
    // Round trips in the current 10 s log window, for the "net" line: lowest, highest and jitter.
    let mut rtt_window=RttWindow::default();
    // The link line (Wi-Fi signal and rates, or the cable's speed) goes in every 30 s.
    let mut link_at=Instant::now()-Duration::from_secs(25);
    let mut log_hidden=0u64;
    // The control connection may drop under a running stream (a relay or Wi-Fi blip). The video
    // and input keep their own UDP path and the host keeps the stream for twenty seconds, so the
    // control connection comes back underneath it instead of the stream restarting (owner,
    // 2026-12-11). Control messages meanwhile are dropped; a host that gave up says goodbye.
    let mut control_down: Option<Instant> = None;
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
                ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.rate","fps":now_rate.0,"maxKbps":now_rate.1,"chroma":if now_chroma {"444"} else {""}})).await?;
            } else {
                // The new stream.ready carries a new session, which resets the receiver.
                ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.stop"})).await?;
                ctl(&mut conn.socket,control_down.is_some(),start_message(now_size.0,now_size.1,&now_display,now_chroma,now_rate.0,now_rate.1)).await?;
                // The old session is over from here: its goodbye, which can beat the new
                // stream.ready here, must not end the stream (owner, 2026-12-13).
                receiver=None;session_id=None;high_seq=None;restart_at=Some(Instant::now());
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
                Some(Command::MicFeed(feed))=>mic_feed=Some(feed),
                Some(Command::Cam(on))=>ctl(&mut conn.socket,control_down.is_some(),json!({"t":if on {"dev.start"} else {"dev.stop"},"kind":"cam"})).await?,
                Some(Command::CamFeed(feed))=>cam_feed=Some(feed),
                Some(Command::NearbyAnswer(id,allow))=>ctl(&mut conn.socket,control_down.is_some(),json!({"t":"nearby.answer","id":id,"allow":allow})).await?,
                Some(Command::ClipboardSharing(on))=>{
                    clipboard_enabled=on;
                    ctl(&mut conn.socket,control_down.is_some(),json!({"t":"clip.sub","on":on})).await?;
                },
                Some(Command::Input(mut value))=>{
                    let typ=value["t"].as_str().unwrap_or("");
                    if !matches!(typ,"key"|"mouse.move"|"mouse.button"|"mouse.scroll"|"mouse.pos"|"pad"|"pad.off"){continue;}
                    if let Some(r)=receiver.as_mut(){
                        input_id=input_id.checked_add(1).ok_or("Input sequence exhausted")?;
                        let object=value.as_object_mut().ok_or("Invalid input event")?;object.insert("i".into(),input_id.into());
                        inputs.push_back(value);while inputs.len()>3{inputs.pop_front();}
                        let bytes=serde_json::to_vec(&inputs).map_err(|_|"Invalid input event")?;
                        emit(r,&peer,Type::Input,&bytes)?;
                    }
                }
            },
            packet=async{match mic_feed.as_mut(){Some(feed)=>feed.recv().await,None=>std::future::pending().await}}=>match packet{
                Some((number,payload))=>if let Some(r)=receiver.as_mut(){
                    if payload.len()<=secpar_stream::MAX_PLAIN {
                        let packet=r.seal_numbered(Type::Mic,number,&payload).ok_or("Stream packet sequence exhausted; reconnect to rekey")?;
                        peer.send(&packet);
                    }
                },
                None=>mic_feed=None,
            },
            frame=async{match cam_feed.as_mut(){Some(feed)=>feed.recv().await,None=>std::future::pending().await}}=>match frame{
                Some((number,frame))=>if let Some(r)=receiver.as_mut(){
                    // A frame in pieces of one video shard each; the host drops a frame missing one.
                    let pieces:Vec<&[u8]>=frame.chunks(CAM_PIECE).collect();
                    if pieces.len()<=2048 {
                        for (i,piece) in pieces.iter().enumerate(){
                            let packet=r.seal_piece(Type::Cam,number,i as u16,pieces.len() as u16,piece).ok_or("Stream packet sequence exhausted; reconnect to rekey")?;
                            peer.send(&packet);
                        }
                    }
                },
                None=>cam_feed=None,
            },
            back=async{redial.as_mut().unwrap().await}, if redial.is_some()=>{
                redial=None;
                let lost=control_down.map_or(Duration::ZERO,|t|t.elapsed());
                match back {
                    Ok(c)=>{
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"control","back_under_stream",lost.as_millis() as u64);
                        conn.socket=c.socket;conn.caps=c.caps;
                        control_down=None;
                        // Another format was wanted while the control connection was away.
                        ask_again|=new_format;
                        if clipboard_enabled {ctl(&mut conn.socket,false,json!({"t":"clip.sub","on":true})).await?;}
                        if let Some(kind)=pad_kind_message(&options.pad_kind,&conn.caps) {ctl(&mut conn.socket,false,kind).await?;}
                        events.emit(Event::Status(if peer.confirmed.is_some_and(|c|c.1){"Relay"}else{"Direct"}.into()))?;
                    }
                    Err(e) if lost>=RIDE_OUT || refused(&e)=>return Err("Connection closed".into()),
                    Err(_)=>{
                        let (computer,device)=(conn.computer.clone(),options.device.clone());
                        redial=Some(Box::pin(async move{tokio::time::sleep(Duration::from_secs(1)).await;Connected::reconnect(computer,&device).await}));
                    }
                }
            }
            message=control::next(&mut conn.socket), if control_down.is_none()=>{
                let v=match message {
                    Ok(v)=>v,
                    Err(e) if session_id.is_some() && !options.device.is_empty() && options.turn.is_none()=>{
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"control","dropped_under_stream",start.elapsed().as_millis() as u64);
                        events.emit(Event::Status("Reconnecting…".into()))?;
                        let _=e;
                        control_down=Some(Instant::now());
                        let (computer,device)=(conn.computer.clone(),options.device.clone());
                        redial=Some(Box::pin(async move{Connected::reconnect(computer,&device).await}));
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
                            receiver=Some(Receiver::new(&key,id));session_id=Some(id);high_seq=None;received=0;inputs.clear();input_id=0;
                        }
                        if let Some(cands)=v["cands"].as_array(){peer.targets=cands.iter().filter_map(Value::as_str).filter_map(|s|s.parse().ok()).filter(SocketAddr::is_ipv4).take(32).collect();}
                        if let (Some(host),Some(port))=(&conn.direct_host,v["port"].as_u64().and_then(|p|u16::try_from(p).ok())){if let Ok(ip)=host.parse(){let a=SocketAddr::new(ip,port);if !peer.targets.contains(&a){peer.targets.push(a);}}}
                        peer.permit();
                    }
                    "stream.cand"=>if let Some(c)=v["c"].as_str().and_then(|s|s.parse::<SocketAddr>().ok()).filter(SocketAddr::is_ipv4){if peer.targets.len()<32 && !peer.targets.contains(&c){crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"turn","host_candidate",0);peer.targets.push(c);peer.permit();}},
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
                    "dev.ready" if v["kind"]=="cam"=>events.emit(Event::Cam{on:true,reason:None})?,
                    "dev.stop" if v["kind"]=="cam"=>events.emit(Event::Cam{on:false,reason:v["msg"].as_str().map(str::to_string)})?,
                    // A host that predates the microphone: never end the stream over it.
                    // The error does not say which device: both stop, and only one that was asked for says why.
                    "error" if matches!(v["of"].as_str(),Some("dev.start"|"dev.stop"))=>{
                        events.emit(Event::Mic{on:false,reason:v["msg"].as_str().map(str::to_string)})?;
                        events.emit(Event::Cam{on:false,reason:v["msg"].as_str().map(str::to_string)})?;
                    },
                    "access"=>if let Some(text)=access_notice(&v){events.emit(Event::Notice(text))?;},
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
                if !test_reply && peer.confirmed!=route && switched_at.is_none_or(|t|t.elapsed()>Duration::from_secs(2)) {peer.confirmed=route;crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream",if packet.relayed{"relay"}else{"direct"},start.elapsed().as_millis() as u64);events.emit(Event::Status(if packet.relayed{"Relay"}else{"Direct"}.into()))?;}
                last_packet=Instant::now();received_authenticated=true;
                if high_seq.is_none() && matches!(h.typ,Type::Video|Type::Fec){report_base=h.seq;high_seq=Some(h.seq);}
                if let Some(high)=high_seq.as_mut(){*high=(*high).max(h.seq);received=received.saturating_add(1);}
                match h.typ{
                    Type::Video|Type::Fec=>{
                        let now=Instant::now();
                        // One packet can complete several frames: a resent one releases those waiting behind it.
                        let first=r.assembler.push(h,plain,now);
                        let mut frames:Vec<_>=first.into_iter().collect();
                        while let Some(f)=r.assembler.pop(){frames.push(f);}
                        for frame in frames {last_frame=frame.id;stats_frames+=1;secpar_stream::timing::mark(secpar_stream::timing::Stage::Arrive);if let Some(sink)=&options.video_sink {sink(frame);}else{events.emit(Event::Video(frame))?;}}
                        for (id,frags) in r.assembler.nacks(now){log_resends+=1;emit(r,&peer,Type::Nack,&secpar_stream::nack::encode(id,&frags))?;}
                    },
                    Type::Audio if plain.len()>8 => {
                        let packet=plain[8..].to_vec();
                        if let Some(sink)=&options.audio_sink{sink(packet);}
                        else{events.emit(Event::Audio{packet,received_at:Instant::now()})?;}
                    },
                    Type::Probe if plain.len()>=16 && test_reply=>{let echo=u64::from_be_bytes(plain[8..16].try_into().unwrap());let now=start.elapsed().as_micros() as u64;if echo>0 && now>=echo{paths.other(((now-echo)/1000).min(u16::MAX as u64) as u16);}},
                    Type::Probe if plain.len()>=16=>{peer_t=u64::from_be_bytes(plain[..8].try_into().unwrap());let echo=u64::from_be_bytes(plain[8..16].try_into().unwrap());up_loss.on_answer(&plain[16..]);let now=start.elapsed().as_micros() as u64;if echo>0 && now>=echo{rtt=((now-echo)/1000).min(u16::MAX as u64) as u16;rtt_known=true;rtt_window.add(now-echo);r.assembler.rtt=Duration::from_millis(rtt as u64);paths.current(rtt);}},
                    Type::Cursor if plain.len()>=5=>events.emit(Event::Cursor{x:i16::from_be_bytes(plain[..2].try_into().unwrap()),y:i16::from_be_bytes(plain[2..4].try_into().unwrap()),visible:plain[4]!=0})?,
                    // A stream this device just asked to restart (full colour, another screen) says goodbye
                    // on its way out; the new one follows on the control connection.
                    Type::Bye if restart_at.is_some_and(|t|t.elapsed()<Duration::from_secs(5))=>{},
                    Type::Bye=>return Err("Host ended the stream".into()),
                    _=>{},
                }
            },
            Some(relayed)=turn_rx.recv()=>if relay_for_test {relay_ready=relayed.is_some();} else if let Some(c)=relayed{ctl(&mut conn.socket,control_down.is_some(),json!({"t":"stream.cand","c":c.to_string()})).await?;},
            _=tick.tick()=>{
                events.flush()?;
                if stats_at.elapsed()>=Duration::from_millis(500) {
                    let seconds=stats_at.elapsed().as_secs_f32();
                    let down_loss=if stats_expected==0 {0} else {(stats_missing as u64*1000/stats_expected as u64).min(1000) as u16};
                    events.emit(Event::Stats{rtt_ms:rtt_known.then_some(rtt),mbps:stats_bytes as f32*8./seconds/1_000_000.,received_fps:stats_frames as f32/seconds,down_loss,up_loss:up_loss.permille()})?;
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
                    if link_at.elapsed()>=Duration::from_secs(30) {
                        link_at=Instant::now();
                        let toward=peer.confirmed.map(|(a,_)|a.ip()).or_else(||conn.direct_host.as_deref().and_then(|h|h.parse().ok()));
                        if let Some(ip)=toward {
                            let label=crate::connlog::short_label(&conn.computer.id);
                            tokio::task::spawn_blocking(move||if let Some(line)=secpar_network::iface::describe_toward(ip) {crate::connlog::note(&label,"link",line.trim_start_matches("link: "),0);});
                        }
                    }
                    // How long frames waited for resends: the delay on top of the network a far viewer feels.
                    if let Some((n,avg,max))=receiver.as_mut().map(|r|r.assembler.take_held()).filter(|h|h.0>0) {
                        crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"held",&format!("{n} frames waited for resent packets, {} ms avg, {} ms longest",avg.as_millis(),max.as_millis()),start.elapsed().as_millis() as u64);
                    }
                }
                if start.elapsed()>Duration::from_secs(20) && last_packet.elapsed()>Duration::from_secs(15){
                    return Err(if received_authenticated{"Stream packets stopped arriving for 15 seconds"}else{"Host control connected, but no authenticated stream packets arrived"}.into());
                }
                if peer.confirmed.is_some() && last_packet.elapsed()>Duration::from_secs(2) {
                    peer.confirmed=None;probe_at=Instant::now()-Duration::from_secs(1);
                    events.emit(Event::Status("Reconnecting stream route".into()))?;
                }
                if let Some(r)=receiver.as_mut(){
                    let now=Instant::now();
                    r.assembler.tick(now);
                    while let Some(frame)=r.assembler.pop(){last_frame=frame.id;stats_frames+=1;if let Some(sink)=&options.video_sink {sink(frame);}else{events.emit(Event::Video(frame))?;}}
                    for (id,frags) in r.assembler.nacks(now){log_resends+=1;emit(r,&peer,Type::Nack,&secpar_stream::nack::encode(id,&frags))?;}
                    if queue_route!=peer.confirmed {queue_route=peer.confirmed;queue.reset(Instant::now());}
                    for (capture_us,arrived) in r.assembler.arrivals.drain(..){queue.add(capture_us,arrived);}
                    if probe_at.elapsed()>Duration::from_millis(if peer.confirmed.is_some(){500}else{200}){probe_at=Instant::now();let mut body=(start.elapsed().as_micros() as u64).to_be_bytes().to_vec();body.extend(peer_t.to_be_bytes());emit(r,&peer,Type::Probe,&body)?;}
                    if report_at.elapsed()>Duration::from_millis(100){report_at=Instant::now();let expected=high_seq.map(|h|h.saturating_sub(report_base)).unwrap_or(0);let loss=if expected==0{0}else{expected.saturating_sub(received).saturating_mul(1000)/expected};stats_expected=stats_expected.saturating_add(expected);stats_missing=stats_missing.saturating_add(expected.saturating_sub(received));let mut body=[0;16];body[..4].copy_from_slice(&last_frame.to_be_bytes());body[4..6].copy_from_slice(&(loss.min(1000) as u16).to_be_bytes());body[10..12].copy_from_slice(&rtt.to_be_bytes());body[12..14].copy_from_slice(&queue.take_ms().to_be_bytes());body[14..16].copy_from_slice(&(expected.min(u16::MAX as u32) as u16).to_be_bytes());emit(r,&peer,Type::Report,&body)?;report_base=high_seq.unwrap_or(0);received=0;}
                    if (r.assembler.needs_keyframe() || r.assembler.recover || events.needs_keyframe()) && idr_at.elapsed()>Duration::from_millis(250){idr_at=Instant::now();log_keys+=1;
                        // Only a lost frame on a refreshing stream: [1], a refresh sweep heals it. Anything else needs a key frame.
                        let sweep=!(r.assembler.needs_keyframe()||events.needs_keyframe());
                        r.assembler.recover=false;
                        emit(r,&peer,Type::Idr,if sweep {&[1]} else {&[]})?;}
                }
                if let (Some(r),Some((addr,via)))=(receiver.as_mut(),peer.confirmed) {
                    // the other path: our relay when direct; direct when relayed through ours
                    let other_ok=if via {true} else {relay_ready};
                    if path_test && other_ok && test_at.elapsed()>Duration::from_secs(1) && switched_at.is_none_or(|t|t.elapsed()>Duration::from_secs(10)) {
                        test_at=Instant::now();
                        let mut body=(start.elapsed().as_micros() as u64).to_be_bytes().to_vec();body.extend(peer_t.to_be_bytes());
                        up_loss.sent_test(r.next_seq());if let Some(pkt)=r.seal_flags(Type::Probe,secpar_stream::header::PATH_TEST,&body){peer.send_on(&pkt,addr,!via);}
                        if paths.other_faster() {
                            peer.confirmed=Some((addr,!via));switched_at=Some(Instant::now());paths=PathTimes::default();
                            crate::connlog::note(&crate::connlog::short_label(&conn.computer.id),"stream",if via{"switched_direct"}else{"switched_relay"},start.elapsed().as_millis() as u64);
                            events.emit(Event::Status(if via{"Direct"}else{"Relay"}.into()))?;
                            // a normal probe on the new path moves the host's stream there
                            let mut body=(start.elapsed().as_micros() as u64).to_be_bytes().to_vec();body.extend(peer_t.to_be_bytes());emit(r,&peer,Type::Probe,&body)?;
                        }
                    }
                }
                if ping_at.elapsed()>Duration::from_secs(10){ping_at=Instant::now();ctl(&mut conn.socket,control_down.is_some(),json!({"t":"ping"})).await?;}
                let test_relay=path_test && peer.confirmed.is_some_and(|c|!c.1) && start.elapsed()>Duration::from_secs(8);
                if !turn_started && (peer.confirmed.is_none() || test_relay) && start.elapsed()>Duration::from_secs(3) && (conn.computer.relay.is_some() || options.turn.is_some()){
                    turn_started=true;relay_for_test=peer.confirmed.is_some();let computer=conn.computer.clone();let guest_turn=options.turn.clone();let socket=peer.socket.clone();let slot=peer.turn.clone();let peers:Vec<_>=peer.targets.iter().filter_map(|a|if let SocketAddr::V4(a)=a{Some(*a)}else{None}).collect();let tx=turn_tx.clone();let live=peer.live.clone();
                    let packets=peer.packets.clone();
                    tokio::spawn(async move{
                        let mut allocated=None;
                        // Each relay step goes in the log: a friend's network can stop it anywhere.
                        let log=crate::connlog::Conn::new(&computer.id);
                        let creds=match &guest_turn { Some(t)=>guest_credentials(t).await, None=>turn_credentials(&computer).await };
                        log.note("turn",if creds.is_some(){"credentials"}else{"no_credentials"},0);
                        if let Some(c)=creds{
                            if let Some(server)=c.udp{
                                let t=Arc::new(Turn::new(server,c.user.clone(),c.pass.clone()));*slot.lock().unwrap()=Some(t.clone());
                                allocated=start_relay(t,socket.clone(),peers.clone(),live.clone()).await;
                            }
                            // UDP to the relay blocked (many offices): the same relay over TLS on 443.
                            if let (None,Some((host,port)))=(allocated,c.tls.clone()){
                                let (frames,to)=(slot.clone(),packets);
                                let delivered=move|b:&[u8]|{if let Some(t)=frames.lock().unwrap().clone(){if let Some((peer,data))=t.on_packet(b){let _=to.try_send(Packet{data,from:peer.into(),relayed:true});}}};
                                if let Ok((link,addr))=crate::turn_tls::connect(&host,port,delivered).await{
                                    let t=Arc::new(Turn::new(addr,c.user,c.pass).with_link(link));*slot.lock().unwrap()=Some(t.clone());
                                    allocated=start_relay(t,socket,peers,live).await;
                                }
                            }
                        }
                        log.note("turn",if allocated.is_some(){"allocated"}else{"not_allocated"},log.began().elapsed().as_millis() as u64);
                        let _=tx.send(allocated).await;
                    });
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
