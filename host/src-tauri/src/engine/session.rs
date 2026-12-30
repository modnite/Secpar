//! One PRS stream to one phone: the UDP socket, PROBE address learning, video/audio threads,
//! input, REPORT-driven bitrate and the 5 s timeout. Dropping it ends everything.

use super::bitrate::{full_colour_for, notch_size, notches_below, Bitrate, Target};
use super::capture::{self, SharedCapture};
use super::convert::{fit, Convert};
use super::encode::{codec_name, parse_codec, Encoder};
use super::input::Dedup;
use super::{audio, cursor, now_us, Com};
use crate::proto::{ClientMsg, ServerMsg};
use secpar_host_core::speed::{Speed, Step};
use secpar_network::link::{self, Link};
use secpar_network::{stun, yielding};
use crate::prs::frame::{packetize, Codec, FrameHeader};
use crate::prs::{Crypt, Dir, Header, Type};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};


/// Enforce the host's advertised resolution/frame-rate ceiling for every client.
pub fn quality_limit(profile: &str, w:u32, h:u32, fps:u32)->(u32,u32,u32) {
    let (mw,mh,mfps)=match profile {"battery"=>(1280,720,60),"smooth"=>(1920,1080,120),"sharp"=>(2560,1440,120),"2160p60"=>(3840,2160,120),_=>(0,0,0)};
    if mw==0 {return (w,h,fps)}
    (if w==0 {mw}else{w.min(mw)},if h==0 {mh}else{h.min(mh)},fps.min(mfps))
}

/// Long enough for a device that changes networks to connect again and say where it is now.
pub const TIMEOUT: Duration = Duration::from_secs(12);
/// Silence after which the picture and sound wait for the device instead of filling the line.
const QUIET: Duration = Duration::from_secs(5);
/// Key frame and refresh-sweep requests are each honoured at most this often (separately: a
/// sweep request must not swallow a key frame request that follows it).
const IDR_EVERY: Duration = Duration::from_millis(250);
/// Hole punching (docs/remote-protocol.md): PROBE every phone candidate this often, for this long.
const PUNCH_EVERY: Duration = Duration::from_millis(100);
const PUNCH_FOR: Duration = Duration::from_secs(10);
/// How long `stream.ready` waits for the public address when the client can't take it later.
const PUBLIC_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct Params {
    pub w: u32,
    pub h: u32,
    pub fps: u32,
    pub codecs: Vec<String>,
    pub max_kbps: u32,
    pub encoder: super::encode::Settings,
    pub audio: bool,
    /// The phone's PRS addresses to punch towards.
    pub cands: Vec<SocketAddr>,
    /// The router's public IP when UPnP mapped the stream port.
    pub public: Option<IpAddr>,
    /// Windows device name of the display to stream; empty = primary.
    pub display: String,
    /// Set for a friend's stream: frames stop when it closes, loses view, or the desktop locks.
    pub gate: Option<secpar_host_core::guest_policy::Gate>,
    /// Where this session's absolute input lands: set to the captured display while streaming.
    pub rect: crate::input::Rect,
    /// The client can show 4:4:4 packed into a double-height 4:2:0 frame (convert_ps).
    pub chroma444: bool,
    /// The session's microphone on this PC: MIC packets go to it once `dev.start` made it.
    pub mic: crate::mic::Slot,
    /// The session's camera on this PC: CAM packets go to it once `dev.start` made it.
    pub cam: crate::cam::Slot,
    /// Whose stream this is, for the bitrate it starts at.
    pub device: String,
    /// The client takes public addresses later, so the answer doesn't wait for them.
    pub late_cands: bool,
    /// Rather a smaller picture than fewer frames, when the encoder is too slow for both.
    pub smooth: bool,
}

/// What `stream.rate` changes on a running stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub fps: u32,
    pub max_kbps: u32,
    pub chroma444: bool,
    /// Rather a smaller picture than fewer frames.
    pub smooth: bool,
}

/// Packed 4:4:4 doubles the frame height; encoders handle up to 4096 in each direction.
fn can_pack((w, h): (u32, u32)) -> bool {
    w <= 4096 && h * 2 <= 4096
}

/// The UDP port streams use when it's free (mapped on the router by `net`).
pub const STREAM_PORT: u16 = 48998;

/// Pushes an agent message to the phone (`cursor.shape`, a new `stream.ready`).
pub type Notify = Arc<dyn Fn(ServerMsg) + Send + Sync>;
/// This socket's own public address, asked for as the stream starts.
struct Asking {
    query: Arc<stun::Query>,
    /// Tells a client that takes the address after `stream.ready`.
    late: Option<Box<dyn Fn(SocketAddr) + Send + Sync>>,
}

/// Applies one deduplicated input event.
pub type InputSink = Box<dyn FnMut(ClientMsg) + Send>;

/// The PC's sound, captured once for every viewer.
static SOUND: secpar_host_core::sound::Hub = secpar_host_core::sound::Hub::new();

pub struct Shared {
    _stream_slot: Option<secpar_host_core::limits::StreamPermit>,
    crypt: Crypt,
    sock: UdpSocket,
    seq: AtomicU32,
    peer: Mutex<Option<SocketAddr>>,
    stop: AtomicBool,
    idr: AtomicBool,
    /// The client lost a frame and a refresh sweep heals it (IDR request with body [1]).
    sweep: AtomicBool,
    /// The oldest frame it said it lost, since the video thread last looked. With `sweep` and without a
    /// frame here, it didn't say.
    lost: Mutex<Option<u32>>,
    /// Losses it named, since the video thread last looked, and the frame named last.
    losses: AtomicU32,
    lost_last: Mutex<Option<u32>>,
    /// The client names what it lost and knows repairs from a kept picture, by its last report.
    names_losses: AtomicBool,
    /// The client is on this network or as good as.
    near: AtomicBool,
    target: Mutex<Target>,
    punch_every: Duration,
    punch_for: Duration,
    /// Phone candidates, the punching window and our own TURN allocation (shared with every host).
    link: Arc<Link>,
    /// A display the phone asked to switch to (`stream.display`), picked up by the video thread.
    switch: Mutex<Option<String>>,
    /// A size the client asked for (`stream.size`), picked up by the video thread.
    resize: Mutex<Option<(u32, u32)>>,
    /// A frame rate, bitrate cap and colour the client asked for (`stream.rate`), picked up by the
    /// video thread.
    rate: Mutex<Option<Rate>>,
    /// From the video thread to the control thread, which owns the bitrate: a new cap, and the
    /// bitrate to go up to at once (full colour needs it; 0: none).
    limit: Mutex<Option<(u32, u32)>>,
    /// Sealed video packets of the last frames, sent again when the client asks (`Type::Nack`).
    history: Mutex<secpar_stream::nack::History>,
    /// This host's own encode-and-send delay, taken off the client's queueing reports.
    host_delay: Mutex<secpar_host_core::bitrate::HostDelay>,
    /// How long frames take through this PC, for the client's stats.
    times: Mutex<secpar_stream::delay::HostTimes>,
    /// The client isn't playing the sound, by its last report.
    muted: AtomicBool,
    /// Nothing heard for [`QUIET`]: only probes go out.
    quiet: AtomicBool,
    /// The client lost packets lately and wants its sound twice, by its last report.
    twice: AtomicBool,
    /// How long this viewer's packets are spread over.
    spread: secpar_host_core::spread::Spread,
    /// Its frames' turns on the upload link, and the time between two frames, µs.
    turn: secpar_host_core::turns::Turn,
    every: AtomicU32,
    /// Its last key frame request that was let through, and its round trip, which spaces them.
    last_key: Mutex<Option<Instant>>,
    rtt_ms: AtomicU32,
    /// Frames its sending thread has yet to finish.
    waiting: AtomicU32,
    /// Where MIC packets go, and the friend's gate that may take the microphone away.
    mic: Option<(crate::mic::Slot, Option<secpar_host_core::guest_policy::Gate>)>,
    /// Where CAM packets go, and the friend's gate that may take the camera away.
    cam: Option<(crate::cam::Slot, Option<secpar_host_core::guest_policy::Gate>)>,
    asking: OnceLock<Asking>,
    /// File transfers make way for this stream.
    files: Option<yielding::Stream>,
}

/// Frame ids go round.
fn newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

fn hdr(typ: Type, frame_id: u32) -> Header {
    Header { typ, flags: 0, k: 0, seq: 0, frame_id, frag: 0, count: 0 }
}

impl Shared {
    /// Whether this viewer may have another key frame now; if so it counts as asked for.
    fn key_due(&self) -> bool {
        let mut last = self.last_key.lock().unwrap();
        let spacing = secpar_host_core::bitrate::key_spacing(self.rtt_ms.load(Ordering::Relaxed) as u16);
        let due = last.is_none_or(|t| t.elapsed() >= spacing);
        if due {
            *last = Some(Instant::now());
        }
        due
    }

    /// This viewer misses frame `id`, and maybe some after it.
    fn misses(&self, id: u32) {
        let mut lost = self.lost.lock().unwrap();
        *lost = Some(lost.map_or(id, |old| if newer(old, id) { id } else { old }));
    }
    /// It said so. A client asks again until it is whole, which is still one loss.
    fn lost_frame(&self, id: u32) {
        self.misses(id);
        if self.lost_last.lock().unwrap().replace(id) != Some(id) {
            self.losses.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn new(sock: UdpSocket, key: &[u8; 32], session: u32, target: Target) -> Shared {
        Shared {
            _stream_slot: None,
            crypt: Crypt::new(key, session),
            sock,
            seq: AtomicU32::new(0),
            peer: Mutex::new(None),
            stop: AtomicBool::new(false),
            idr: AtomicBool::new(false),
            sweep: AtomicBool::new(false),
            lost: Mutex::default(),
            losses: AtomicU32::new(0),
            lost_last: Mutex::default(),
            names_losses: AtomicBool::new(false),
            near: AtomicBool::new(false),
            target: Mutex::new(target),
            punch_every: PUNCH_EVERY,
            punch_for: PUNCH_FOR,
            link: Arc::new(Link::new()),
            switch: Mutex::default(),
            resize: Mutex::default(),
            rate: Mutex::default(),
            limit: Mutex::default(),
            history: Mutex::default(),
            host_delay: Mutex::default(),
            times: Mutex::default(),
            muted: AtomicBool::new(false),
            quiet: AtomicBool::new(false),
            twice: AtomicBool::new(false),
            spread: Default::default(),
            turn: Default::default(),
            every: AtomicU32::new(16_667),
            last_key: Mutex::new(None),
            rtt_ms: AtomicU32::new(0),
            waiting: AtomicU32::new(0),
            mic: None,
            cam: None,
            asking: OnceLock::new(),
            files: None,
        }
    }

    /// Adds phone candidates and (re)starts the punching window.
    pub fn punch(&self, add: impl IntoIterator<Item = SocketAddr>) {
        self.link.punch(add, self.punch_for);
    }

    /// Still looking for the phone: no authenticated PROBE yet and inside the window.
    fn punching(&self) -> bool {
        self.link.punching(self.peer().is_some())
    }

    pub fn peer(&self) -> Option<SocketAddr> {
        *self.peer.lock().unwrap()
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Seals and sends to the phone's learned address; false before the first PROBE.
    pub fn send(&self, h: Header, plain: &[u8]) -> bool {
        if matches!(h.typ, Type::Video | Type::Fec | Type::Audio) && self.quiet.load(Ordering::Relaxed) {
            return false;
        }
        self.peer().is_some_and(|to| self.send_to(to, h, plain))
    }

    fn send_to(&self, to: SocketAddr, mut h: Header, plain: &[u8]) -> bool {
        h.seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let pkt = self.crypt.seal(Dir::HostToPhone, &h, plain);
        if matches!(h.typ, Type::Video | Type::Fec) {
            self.history.lock().unwrap().record(h.frame_id, h.frag, h.count, &pkt);
        }
        self.link.transmit(&self.sock, to, &pkt)
    }

    /// Sends the packets a client lost again, as they were sealed the first time.
    fn resend(&self, frame_id: u32, frags: &[u16], may: impl FnOnce(usize) -> bool) -> usize {
        let Some(to) = self.peer() else { return 0 };
        let pkts = self.history.lock().unwrap().take(frame_id, frags);
        let n = pkts.len();
        if n == 0 || !may(pkts.iter().map(Vec::len).sum()) {
            return 0;
        }
        self.link.resend(&self.sock, to, pkts);
        n
    }

    /// Punching PROBE to one candidate: direct, and through our relay when we have one.
    fn punch_one(&self, to: SocketAddr) {
        self.send_to(to, hdr(Type::Probe, 0), &probe(0));
        if self.link.turn().is_some() {
            let mut h = hdr(Type::Probe, 0);
            h.seq = self.seq.fetch_add(1, Ordering::Relaxed);
            self.link.transmit_punch_copy(&self.sock, to, &self.crypt.seal(Dir::HostToPhone, &h, &probe(0)));
        }
    }

    /// Gets our own relay, and another when it is lost, until the stream stops. Blocking.
    pub fn open_relay(&self, needs: secpar_host_core::relay::Needs) {
        secpar_host_core::relay::open(&self.link, &self.sock, needs);
    }

    /// A new phone candidate: punch to it, and permit it on our relay if we have one.
    pub fn add_cand(self: &Arc<Self>, a: SocketAddr) {
        self.link.device_relay(a);
        self.punch([a]);
        self.link.permit_in_background(&self.sock, a);
    }

    /// The phone's own public address, found after it asked for the stream: only something to punch to.
    pub fn add_public(self: &Arc<Self>, a: SocketAddr) {
        self.punch([a]);
        self.punch_one(a);
        self.link.permit_in_background(&self.sock, a);
    }

    /// The device found no direct way over IPv4 and offers its IPv6 address: both ends send at the
    /// same moment, which opens each router's way in. `tell` gets ours.
    pub fn meet_over_six(self: &Arc<Self>, a: SocketAddr, tell: impl FnOnce(SocketAddr)) {
        let stopped = Arc::downgrade(self);
        let Some(ours) = self.link.open_six(&self.sock, move || stopped.upgrade().is_none_or(|s| s.stopped())) else {
            crate::log::line("stream: the device offers IPv6, this computer has none");
            return;
        };
        crate::log::line(&format!("stream: IPv6 {ours}"));
        self.punch([a]);
        tell(ours);
        let sh = Arc::downgrade(self);
        std::thread::spawn(move || {
            // The first ones can arrive before the device's router has let anything out.
            for _ in 0..5 {
                let Some(sh) = sh.upgrade() else { return };
                sh.punch_one(a);
                drop(sh);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }

    /// Asks for this socket's public address. Holds the socket only while the stream does: the
    /// fixed port must be free again for the next one.
    fn ask_public(self: &Arc<Self>, late: Option<Box<dyn Fn(SocketAddr) + Send + Sync>>) {
        let weak = Arc::downgrade(self);
        let query = stun::Query::start(move |b, server| {
            weak.upgrade().filter(|sh| !sh.stopped()).is_some_and(|sh| {
                let _ = sh.sock.send_to(b, server);
                true
            })
        });
        let _ = self.asking.set(Asking { query, late });
    }

    /// The public address, if its answer comes within `most`. Only before the control thread
    /// reads the socket.
    fn answered(&self, most: Duration) -> Option<SocketAddr> {
        let query = &self.asking.get()?.query;
        let (until, mut buf) = (Instant::now() + most, [0u8; 2048]);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let _ = self.sock.set_read_timeout(Some(left.max(Duration::from_millis(1))));
            if let Ok((n, _)) = self.sock.recv_from(&mut buf) {
                if let Some(a) = query.on_packet(&buf[..n]) {
                    return Some(a);
                }
            }
            if Instant::now() >= until {
                return None;
            }
        }
    }

    /// One frame's packets, spread over at most ~4 ms so a burst doesn't overflow Wi-Fi queues
    /// (less between two cables, see [`secpar_host_core::spread`]).
    /// Through a TURN relay, at most [`link::RELAY_PPS`] packets a second instead: relays drop bursts
    /// above their packet-rate limit (Cloudflare: 5–10 kpps per allocation), which keyframes hit.
    fn send_paced_at(&self, pkts: &[(Header, Vec<u8>)], frame_due: Instant) {
        // Several viewers (a phone and a Mac at once, owner 2026-12-11) capture the same refresh, so
        // their frames used to leave in the same few milliseconds and stack into one burst on the
        // home uplink, which dropped packets on both. Frames of remote viewers take turns there.
        let Some(to) = self.peer() else { return };
        if self.link.crosses_relay(&to) {
            // The gate that resends and sound go through too: together they stay under the limit.
            // The packets start as early as a direct viewer's, not at the deadline.
            let first = frame_due.checked_sub(Duration::from_millis(3) + secpar_host_core::spread::head_start(pkts.len())).unwrap_or(frame_due);
            if let Some(wait)=first.checked_duration_since(Instant::now()) {std::thread::sleep(wait);}
            for (h, p) in pkts {
                self.link.throttle(&to);
                self.send(*h, p);
            }
            return;
        }
        let every = Duration::from_micros(self.every.load(Ordering::Relaxed) as u64);
        let away = !secpar_host_core::uplink::is_local(to.ip());
        let frame_due = self.turn.next(frame_due, pkts.len(), every, away);
        let (width, mut lead) = video_packet_schedule(pkts, self.spread.ms());
        if away {
            lead += secpar_host_core::spread::head_start(pkts.len());
        }
        // Finish systematic data at the frame deadline, not several ms after it.
        // A late encoder still retains packet spacing rather than bursting.
        let first=frame_due.checked_sub(lead).unwrap_or(frame_due).max(Instant::now());
        for (g, chunk) in pkts.chunks(width).enumerate() {
            if let Some(wait) = (first + Duration::from_millis(g as u64)).checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            for (h, p) in chunk {
                self.send(*h, p);
            }
        }
    }
}

/// Without loss, the last systematic shard completes the frame. Keep its batch
/// on the deadline for every frame size; otherwise small frames arrive immediately and
/// larger ones arrive 2–3 ms later despite identical encoder frame spacing.
/// Parity after that batch retains its spacing for recovery.
/// Returns the packets per batch (one batch a millisecond, over `spread` ms) and how long
/// before the deadline the first one leaves.
fn video_packet_schedule(pkts: &[(Header, Vec<u8>)], spread: u8) -> (usize, Duration) {
    let groups = if pkts.len() <= 8 { 1 } else { spread as usize + 1 };
    let width = pkts.len().div_ceil(groups).max(1);
    let last_data = pkts.iter().rposition(|(h, _)| h.typ == Type::Video)
        .unwrap_or(pkts.len().saturating_sub(1));
    (width, Duration::from_millis((last_data / width) as u64))
}

fn encoded_packets(id:u32,e:&super::encode::Encoded,codec:Codec,fec:usize)->Vec<(Header,Vec<u8>)> {
    let fh=FrameHeader{len:e.data.len() as u32,capture_us:e.capture_us,keyframe:e.key,refresh:e.refresh,back:e.back,codec};
    let timing=secpar_stream::timing::begin();
    let packets=packetize(id,&fh,&e.data,fec);
    secpar_stream::timing::elapsed(secpar_stream::timing::Stage::Packetize,timing);
    packets
}

fn idle_repeat_due(since_send: Duration, recovery_requested: bool) -> bool {
    recovery_requested || since_send >= Duration::from_millis(500)
}

/// Near-equal display rates are matched (e.g. 59.94 rather than 60) so a
/// nominal stream clock cannot slowly run ahead of the captured display.
fn stream_interval(fps: u32, refresh: Option<(u32,u32)>) -> Duration {
    let fps = fps.max(1) as u128;
    if let Some((num,den)) = refresh.filter(|(n,d)| *n>0 && *d>0) {
        let (num,den) = (num as u128,den as u128);
        let divisor = num.div_ceil(fps*den).max(1);
        let requested = fps*den*divisor;
        if num <= requested && num*100 >= requested*99 {
            return Duration::from_nanos((1_000_000_000*den*divisor/num) as u64);
        }
    }
    Duration::from_nanos((1_000_000_000/fps) as u64)
}

fn source_deadline(capture_us:u64, clock_us:u64, now:Instant, budget:Duration) -> Option<Instant> {
    let age = Duration::from_micros(clock_us.checked_sub(capture_us)?);
    if age > budget { return None; } // initial duplication can contain an old still image
    now.checked_sub(age)?.checked_add(budget)
}

fn source_in_slot(capture_us:u64, clock_us:u64, now:Instant, slot:Instant) -> bool {
    let target = if slot >= now { clock_us.saturating_add((slot-now).as_micros() as u64) }
        else { clock_us.saturating_sub((now-slot).as_micros() as u64) };
    // Tolerate small compositor timestamp variation, not a whole older frame.
    capture_us.saturating_add(2_000) >= target
}

/// REPORT plaintext: (lossPermille, rttMs).
/// (loss ‰, RTT ms, frame queueing delay ms: bytes 12-13, zero from clients before 4.2.0-r22).
/// (loss ‰, rtt ms, queue ms, packets the report covers; 0 from clients that don't count them).
fn parse_report(p: &[u8]) -> Option<(u16, u16, u16, u16)> {
    (p.len() >= 16).then(|| (u16::from_be_bytes([p[4], p[5]]), u16::from_be_bytes([p[10], p[11]]), u16::from_be_bytes([p[12], p[13]]), u16::from_be_bytes([p[14], p[15]])))
}

fn probe(echo: u64) -> [u8; 16] {
    let mut p = [0u8; 16];
    p[..8].copy_from_slice(&now_us().to_be_bytes());
    p[8..].copy_from_slice(&echo.to_be_bytes());
    p
}

/// Keys and buttons a device holds down, let go while nothing is heard from it.
#[derive(Default)]
struct Held(Vec<ClientMsg>);

impl Held {
    fn see(&mut self, ev: &ClientMsg) {
        let (up, down) = match ev {
            ClientMsg::Key { vk, down, .. } => (ClientMsg::Key { vk: *vk, down: false, pos: None }, *down),
            ClientMsg::MouseButton { b, down } => (ClientMsg::MouseButton { b: b.clone(), down: false }, *down),
            ClientMsg::Pen(pen) => (ClientMsg::Pen(Default::default()), pen.on),
            _ => return,
        };
        self.0.retain(|held| *held != up);
        if down {
            self.0.push(up);
        }
    }

    /// The press of the newest key held, to say again that it is.
    fn still(&self) -> Option<ClientMsg> {
        self.0.iter().rev().find_map(|up| match up {
            ClientMsg::Key { vk, .. } => Some(ClientMsg::Key { vk: *vk, down: true, pos: None }),
            _ => None,
        })
    }

    fn release(&mut self) -> Vec<ClientMsg> {
        std::mem::take(&mut self.0)
    }
}

/// The receive loop: runs until BYE, `timeout` of silence (new candidates and relay setup extend
/// it), or `stop`.
pub fn control(sh: &Shared, input: &mut dyn FnMut(ClientMsg), br: &mut Bitrate, timeout: Duration) {
    let start = Instant::now();
    let (mut wait, mut next_punch) = (Duration::ZERO, start);
    let (mut last_rx, mut probe_seq) = (Instant::now(), None::<u32>);
    let mut last_sweep = None::<Instant>;
    let mut rtt_ms = 0u16;
    let mut dedup = Dedup::default();
    let mut held = Held::default();
    let mut word = secpar_host_core::word::Word::default();
    let mut said = Instant::now();
    let (mut input_pkts, mut input_log) = (0u64, Instant::now());
    let (mut resent, mut resent_log) = (0u64, Instant::now());
    let mut buf = [0u8; 2048];
    let mut up = secpar_stream::uplink::Counter::default();
    loop {
        let punching = sh.punching();
        if sh.stopped() || (last_rx.elapsed() >= timeout && !punching && !sh.link.searching()) {
            break;
        }
        if last_rx.elapsed() >= QUIET && !sh.quiet.swap(true, Ordering::Relaxed) {
            crate::log::line("stream: nothing from the device for 5 s, waiting for it");
            held.release().into_iter().for_each(&mut *input);
        }
        // A friend whose control connection dropped: nothing stays pressed until it is back.
        if sh.mic.as_ref().and_then(|(_, gate)| gate.as_ref()).is_some_and(|g| g.away()) {
            held.release().into_iter().for_each(&mut *input);
        }
        if let Some((max, at_least)) = sh.limit.lock().unwrap().take() {
            br.set_max(max);
            if at_least > 0 {
                br.start_at(at_least);
            }
            *sh.target.lock().unwrap() = br.target();
        }
        let now = Instant::now();
        if punching && now >= next_punch {
            for to in sh.link.cands() {
                sh.punch_one(to);
            }
            next_punch = now + sh.punch_every;
        }
        let w = if punching { next_punch.saturating_duration_since(now).max(Duration::from_millis(1)) } else { Duration::from_millis(100) };
        if w != wait {
            wait = w;
            let _ = sh.sock.set_read_timeout(Some(w));
        }
        // Errors include Windows' WSAECONNRESET after an ICMP "port unreachable": keep going.
        let Ok((n, mut from)) = sh.sock.recv_from(&mut buf) else { continue };
        if let Some(a) = sh.asking.get().filter(|_| stun::is_stun(&buf[..n])).and_then(|q| q.query.on_packet(&buf[..n]).map(|a| (q, a))) {
            if let (Asking { late: Some(tell), .. }, a) = a {
                tell(a);
            }
            continue;
        }
        let Some((peer, relayed)) = sh.link.unwrap(from, &buf[..n]) else { continue }; // else a TURN answer, delivered to the waiting request
        from = peer;
        let pkt = relayed.as_deref().unwrap_or(&buf[..n]);
        if crate::remote::stun::is_stun(pkt) {
            continue; // a late STUN answer
        }
        let Some((h, p)) = sh.crypt.open(Dir::PhoneToHost, pkt) else { continue };
        last_rx = Instant::now();
        if sh.quiet.swap(false, Ordering::Relaxed) {
            sh.idr.store(true, Ordering::Relaxed);
        }
        up.on_packet(h.seq, h.flags & secpar_stream::header::PATH_TEST != 0);
        let holding = if h.typ == Type::Input { word.input(&p) } else { word.other() };
        match h.typ {
            Type::Probe if p.len() >= 16 && h.flags & secpar_stream::header::PATH_TEST != 0 => {
                // A client timing another path: answer there, the stream stays put.
                let mut r = hdr(Type::Probe, 0);
                r.flags = secpar_stream::header::PATH_TEST;
                r.seq = sh.seq.fetch_add(1, Ordering::Relaxed);
                let pkt = sh.crypt.seal(Dir::HostToPhone, &r, &probe(u64::from_be_bytes(p[..8].try_into().unwrap())));
                sh.link.answer(&sh.sock, from, &pkt, relayed.is_some());
            }
            Type::Probe if p.len() >= 16 && probe_seq.is_none_or(|s| h.seq > s) => {
                probe_seq = Some(h.seq);
                let other_way = sh.link.arrived(from, relayed.is_some());
                if other_way && relayed.is_some() {
                    crate::log::line(&format!("turn: phone {from} reached us through the relay"));
                }
                let prev = sh.peer.lock().unwrap().replace(from);
                if prev != Some(from) || other_way {
                    crate::log::line(&format!("stream: phone at {from}{}", if prev.is_some() { " (moved)" } else { "" }));
                    sh.link.on_path(&sh.sock, from);
                }
                let first = prev.is_none();
                if first {
                    sh.idr.store(true, Ordering::Relaxed);
                }
                // The answer carries what reached us, for the client's loss on the way up.
                let mut answer = probe(u64::from_be_bytes(p[..8].try_into().unwrap())).to_vec();
                answer.extend(up.tail());
                // The newest input event seen, so the client repeats one that got lost.
                answer.extend(dedup.last().to_be_bytes());
                answer.extend(sh.times.lock().unwrap().tail());
                sh.send(hdr(Type::Probe, 0), &answer);
            }
            Type::Input => {
                let evs = dedup.take(&p);
                if input_log.elapsed() >= Duration::from_secs(5) || input_pkts == 0 {
                    crate::log::line(&format!("stream: input packet {} bytes, {} new events (packets so far {input_pkts})", p.len(), evs.len()));
                    input_log = Instant::now();
                }
                input_pkts += 1;
                for ev in evs {
                    held.see(&ev);
                    input(ev);
                }
            }
            Type::Report => {
                sh.muted.store(secpar_host_core::sound::report_muted(&p), Ordering::Relaxed);
                sh.twice.store(secpar_host_core::sound::report_twice(&p), Ordering::Relaxed);
                sh.names_losses.store(secpar_stream::frame::names_losses(&p), Ordering::Relaxed);
                if let Some((loss, rtt, queue, packets)) = parse_report(&p) {
                    rtt_ms = rtt;
                    sh.rtt_ms.store(rtt as u32, Ordering::Relaxed);
                    let host = sh.host_delay.lock().unwrap().take_ms();
                    let seen = secpar_host_core::spread::Seen {
                        from, relayed: sh.link.crosses_relay(&from), wired: secpar_host_core::spread::report_wired(&p),
                        loss_permille: loss, queue_ms: queue.saturating_sub(host),
                    };
                    if let Some(ms) = sh.spread.on_report(seen) {
                        crate::log::line(&format!("stream: packets now spread over {ms} ms (loss {loss}‰, queue {} ms)", seen.queue_ms));
                    }
                    if let Some(change) = sh.link.on_report(&sh.sock, packets, loss) {
                        crate::log::line(&format!("stream: {}", change.line()));
                    }
                    if let Some(files) = &sh.files {
                        let remote = seen.relayed || !secpar_host_core::uplink::is_local(from.ip());
                        let kbps = sh.target.lock().unwrap().kbps;
                        files.report(yielding::Report { remote, kbps, loss_permille: loss, queue_ms: seen.queue_ms, full_ms: 10 });
                    }
                    br.set_peer(from.ip());
                    br.set_relayed(sh.link.crosses_relay(&from));
                    sh.near.store(br.near(), Ordering::Relaxed);
                    if let Some(t) = br.on_report_counted(start.elapsed(), loss, rtt, queue, host, packets) {
                        if t.notch != sh.target.lock().unwrap().notch || t.kbps * 4 < sh.target.lock().unwrap().kbps * 3 {
                            crate::log::line(&format!("bitrate: {} kbps, fec {}%, notch {} (loss {loss}‰, rtt {rtt} ms, queue {queue} ms)", t.kbps, t.fec, t.notch));
                        }
                        *sh.target.lock().unwrap() = t;
                    }
                    let (has, kbps) = (u32::from_be_bytes([p[0], p[1], p[2], p[3]]), sh.target.lock().unwrap().kbps);
                    let unseen = sh.history.lock().unwrap().unseen(has, Duration::from_millis(rtt as u64), kbps);
                    if let Some(id) = unseen {
                        resent += sh.resend(id, &[], |bytes| br.may_resend(start.elapsed(), bytes)) as u64;
                    }
                }
            }
            // [1]: a lost frame that a refresh sweep can heal; empty or [0]: a real key frame. Newer
            // clients add the first frame they lost.
            // Sweeps are cheap; the client asks at most every 250 ms, and jitter must not make
            // the host drop a retry that arrives a little early (a broken area would stay).
            Type::Idr if p.first() == Some(&1) && last_sweep.is_none_or(|t: Instant| t.elapsed() >= IDR_EVERY / 2) => {
                last_sweep = Some(Instant::now());
                if let Some(id) = secpar_stream::frame::lost_from(&p) {
                    sh.lost_frame(id);
                }
                sh.sweep.store(true, Ordering::Release);
            }
            Type::Idr if p.first() != Some(&1) && sh.key_due() => {
                if let Some(id) = secpar_stream::frame::lost_from(&p) {
                    sh.lost_frame(id);
                }
                sh.idr.store(true, Ordering::Relaxed);
                if secpar_stream::timing::enabled() {eprintln!("frame_timing stage=host.key_request");}
            }
            Type::Nack => {
                if let Some((frame_id, frags)) = secpar_stream::nack::decode(&p) {
                    br.on_nack(start.elapsed(), frame_id);
                    sh.spread.on_nack();
                    let sent = sh.resend(frame_id, &frags, |bytes| br.may_resend(start.elapsed(), bytes));
                    resent += sent as u64;
                    // Not here: never sent, because this viewer's sending was behind, or too long ago. Or
                    // the link is full of resends as it is.
                    // A sweep at once spares the client the wait for a resend that can't come.
                    if sent == 0 && sh.peer().is_some() && last_sweep.is_none_or(|t: Instant| t.elapsed() >= secpar_host_core::bitrate::key_spacing(rtt_ms)) {
                        last_sweep = Some(Instant::now());
                        sh.misses(frame_id);
                        sh.sweep.store(true, Ordering::Release);
                    }
                    if resent_log.elapsed() >= Duration::from_secs(10) && resent > 0 {
                        crate::log::line(&format!("stream: resent {resent} lost packets in the last 10 s"));
                        (resent, resent_log) = (0, Instant::now());
                    }
                }
            }
            Type::Mic => {
                if let Some((slot, gate)) = &sh.mic {
                    // The same permission as the control connection: the owner can take it away mid-stream.
                    if gate.as_ref().is_some_and(|g| !g.has("mic")) {
                        if let Some(mic) = slot.lock().unwrap().take() {
                            std::thread::spawn(move || drop(mic));
                        }
                    } else if let Some(mic) = slot.lock().unwrap().as_ref() {
                        mic.push(h.frame_id, &p);
                    }
                }
            }
            Type::Cam => {
                if let Some((slot, gate)) = &sh.cam {
                    // As the microphone: the owner can take a friend's camera away mid-stream.
                    if gate.as_ref().is_some_and(|g| !g.has("cam")) {
                        if let Some(cam) = slot.lock().unwrap().take() {
                            std::thread::spawn(move || drop(cam));
                        }
                    } else if let Some(cam) = slot.lock().unwrap().as_mut() {
                        cam.push(h.frame_id, h.frag, h.count, &p);
                    }
                }
            }
            Type::Bye => break,
            _ => {}
        }
        // After the packet's own events: a release in it comes first.
        if holding && said.elapsed() >= Duration::from_millis(30) {
            if let Some(key) = held.still() {
                said = Instant::now();
                input(key);
            }
        }
    }
    sh.stop.store(true, Ordering::Relaxed);
}

/// What `stream.ready` repeats on every resolution change.
#[derive(Clone)]
struct ReadyInfo {
    codec: Codec,
    fps: u32,
    port: u16,
    session: u32,
    key: String,
    cands: Vec<String>,
}

impl ReadyInfo {
    fn msg(&self, (w, h): (u32, u32), packed: bool, colour_off: Option<&str>, encoder: Option<&str>) -> ServerMsg {
        ServerMsg::StreamReady {
            chroma: packed.then(|| "444".into()),
            colour: colour_off.filter(|_| !packed).map(Into::into),
            encoder: encoder.map(Into::into),
            codec: codec_name(self.codec).into(),
            w,
            h,
            fps: self.fps,
            port: self.port,
            session: self.session,
            key: self.key.clone(),
            cands: self.cands.clone(),
        }
    }
}

/// Capture → convert → encode → packetize, on its own thread (D3D/MF objects stay on it).
struct Video {
    dev: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    ctx: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    luid: i64,
    cap: SharedCapture,
    /// The encoder `open` started with, until `run` hands it to the first lane.
    first: Option<Opened>,
    codec: Codec,
    /// The first lane's picture. An encoder's frame is twice as tall when packed.
    size: (u32, u32),
    /// The encoders keep a converted frame after `encode` returns (the converter keeps a ring).
    retains: bool,
    /// Stream size at notch 0.
    base: (u32, u32),
    fps: u32,
    /// The highest frame rate asked for: an encoder that can't keep it gets a lower one. Lanes that
    /// want fewer frames leave some out ([`Lane::every`]).
    asked: u32,
    /// The most frames a second, while more would leave no time for every viewer's encoder.
    most: u32,
    /// No graphics chip encodes here: the processor does, a small picture at a low rate.
    software: bool,
    /// The encoder can't keep the frame rate asked for. The viewers are told.
    slow: bool,
    /// Full colour was left out because it was too slow in an earlier stream.
    known_slow: bool,
    /// What a picture took in the last busy stretch, every encoder together, and when that was.
    each: (Duration, Option<Instant>),
    /// The frame rate is another one: the video thread starts its timing over.
    changed: bool,
    /// So is the size it starts from.
    resized: bool,
    /// The display being captured.
    shown: capture::Display,
    /// The encoder refused full colour's taller frame or was too slow for it: not tried again for
    /// other viewers.
    no_colour: bool,
}

/// An encoder and the colour it carries.
struct Opened {
    enc: Encoder,
    /// Frames carry 4:4:4 packed: the encoder's frame is twice the picture's height.
    packed: bool,
    /// Why full colour is off for a viewer who asked for it ("bitrate", "encoder", "size"):
    /// `stream.ready` carries it, so the client can say so.
    colour_off: Option<&'static str>,
}

impl Video {
    #[allow(clippy::result_large_err)] // once per stream start
    /// `any_way`: on the processor when no graphics chip encodes.
    fn open(p: &Params, kbps: u32, any_way: bool) -> Result<Video, ServerMsg> {
        let err = |code: &str, msg: &str| ServerMsg::StreamError { code: code.into(), msg: msg.into() };
        crate::win::desk::wake_display(); // a display asleep from inactivity has nothing to capture
        let cap = SharedCapture::open(&p.display).ok_or_else(|| err("capture_failed", "the desktop can't be captured right now (locked?)"))?;
        let (capture_dev, capture_ctx, luid, shown) = cap.device();
        let (dev, ctx) = if capture::isolated_gpu() {
            // Conversion and encoding get their own device, avoiding DXGI
            // capture's immediate-context lock while the encoder waits for output.
            let (dev, ctx, _, adapter) = capture::device(&shown.id)
                .ok_or_else(|| err("no_encoder", "the encoder GPU device could not be opened"))?;
            if adapter != luid { return Err(err("no_encoder", "capture and encoder GPUs do not match")); }
            (dev, ctx)
        } else { (capture_dev, capture_ctx) };
        let mut base=fit(cap.size().unwrap_or((1,1)),(p.w,p.h));
        let asked=p.fps.clamp(1, 120);
        let mut fps=asked;
        use secpar_host_core::known;
        known::on(&super::encode::gpu(&dev));
        let frame_time=Duration::from_secs(1)/fps;
        let took=|codec:Codec,packed:bool|known::time(&known::format(codec_name(codec),base,packed,&p.encoder.preset));
        let mut known_slow=false;
        let mut failure="No supported client codec".to_string();
        let mut encoder=None;
        // 4:4:4 first when asked for; an encoder that refuses the taller frame falls back to 4:2:0.
        // Only when the client's bitrate can carry the taller frame; a soupy 4:4:4 looks worse than 4:2:0.
        let (full, off) = full_colour_for(p.chroma444, p.max_kbps, base, fps, false);
        if off == Some("bitrate") {
            crate::log::line(&format!("stream: full colour needs more than {} kbps at this size; using 4:2:0", p.max_kbps));
        }
        let tries: &[bool] = if full { &[true, false] } else { &[false] };
        'tries: for &packed in tries {
            let frame = if packed { (base.0, base.1 * 2) } else { base };
            // The client's first codec that opens, unless the GPU can only run it in its slow mode
            // and a later one runs in its fast mode (HEVC on older Intel GPUs: about 30 fps).
            let mut slow=None;
            let mut codecs: Vec<Codec> = secpar_host_core::broken::usable(&p.codecs).iter().filter_map(|c|parse_codec(c)).collect();
            // What earlier streams on this chip showed to be too slow.
            if packed {
                let before=codecs.len();
                codecs.retain(|&c|took(c,true)*100<=frame_time*60);
                known_slow=before>0 && codecs.is_empty();
                if known_slow {crate::log::line("stream: full colour was too slow on this GPU in an earlier stream; using 4:2:0");}
            } else if codecs.iter().any(|&c|took(c,false)<=frame_time*5/4) {
                codecs.retain(|&c|took(c,false)<=frame_time*5/4);
            }
            for codec in codecs {
                match Encoder::selected(&dev,luid,codec,frame,fps,kbps,&p.encoder) {
                    Ok(found) if found.fast()=>{encoder=Some((found,packed));break 'tries;}
                    Ok(found)=>{if slow.is_none(){slow=Some(found);}}
                    Err(error)=>failure=error.message(),
                }
            }
            if let Some(found)=slow {encoder=Some((found,packed));break 'tries;}
        }
        let mut software=false;
        if encoder.is_none() && any_way {
            crate::log::line(&format!("stream: no graphics chip encodes here ({failure})"));
            (base,fps)=(fit(base,super::encode::software::SIZE),fps.min(super::encode::software::FPS));
            let settings=super::encode::Settings {software:true,..p.encoder.clone()};
            match Encoder::selected(&dev,luid,Codec::H264,base,fps,kbps,&settings) {
                Ok(e)=>{software=true;encoder=Some((e,false));}
                Err(e)=>crate::log::line(&format!("stream: nor does the processor: {}",e.message())),
            }
        }
        let (enc,packed)=encoder.ok_or_else(||err("no_encoder",&failure))?;
        let (codec, retains) = (enc.codec(), enc.retains_conversion_input());
        let no_colour = full && !packed;
        let colour_off = if no_colour { Some("encoder") } else { off };
        Ok(Video { dev, ctx, luid, cap, first: Some(Opened { enc, packed, colour_off }), codec, size: base, retains, base, fps, asked, most: u32::MAX, software, slow: false, known_slow, each: (Duration::ZERO, None), changed: false, resized: false, shown, no_colour })
    }

    /// One more encoder in the same format, at `kbps`.
    fn encoder(&self, ((w, h), fps): Shape, packed: bool, kbps: u32, settings: &super::encode::Settings) -> windows::core::Result<Encoder> {
        let settings = super::encode::Settings { software: self.software, ..settings.clone() };
        Encoder::selected(&self.dev, self.luid, self.codec, if packed { (w, h * 2) } else { (w, h) }, fps, kbps, &settings)
    }

    /// An encoder with the colour asked for, or 4:2:0 when it won't take the taller frame.
    fn open_lane(&mut self, shape: Shape, packed: bool, colour_off: Option<&'static str>, kbps: u32, settings: &super::encode::Settings) -> windows::core::Result<Opened> {
        if packed {
            match self.encoder(shape, true, kbps, settings) {
                Ok(enc) => return Ok(Opened { enc, packed, colour_off: None }),
                Err(e) => {
                    crate::log::line(&format!("stream: no full colour encoder ({}); using 4:2:0", e.message()));
                    self.no_colour = true;
                }
            }
        }
        let enc = self.encoder(shape, false, kbps, settings)?;
        Ok(Opened { enc, packed: false, colour_off: if packed { Some("encoder") } else { colour_off } })
    }

    /// After a failed encode: logs it and opens the lane's encoder again, so one bad frame does
    /// not end the stream. False when the encoder can't be reopened or keeps failing.
    fn recover(&self, lane: &mut Lane, e: &windows::core::Error, settings: &super::encode::Settings) -> bool {
        let fails = lane.fails.failed();
        crate::log::line(&format!("stream: encode failed ({fails}): {}", e.message()));
        if self.device_lost() || self.software || fails > if self.codec == Codec::H264 { 3 } else { 1 } {
            return false;
        }
        // The same encoder failed twice: Intel's and AMD's are tried through FFmpeg before giving up.
        lane.through_ffmpeg |= fails > 1;
        match self.encoder((lane.size, lane.fps), lane.packed, lane.applied.kbps, &lane.settings(settings)) {
            Ok(enc) => {
                lane.enc = enc;
                (lane.kept, lane.keeps) = Default::default();
                lane.key_all = true; // a new encoder starts with a key frame
                true
            }
            Err(e) => {
                crate::log::line(&format!("stream: the encoder could not be reopened: {}", e.message()));
                false
            }
        }
    }

    /// The graphics driver restarted (or was updated, or the GPU went away): nothing made on this
    /// device works again.
    fn device_lost(&self) -> bool {
        // SAFETY: a live device; the call only reads its state.
        self.cap.lost() || unsafe { self.dev.GetDeviceRemovedReason() }.is_err()
    }

    /// After that: the same display, size and format on a new device, with an encoder for every lane.
    /// The driver can take a few seconds to come back, and so can an external display. The colour each
    /// lane had stays: what its viewers can show, its link and the encoder's speed decided that.
    fn revive(&mut self, lanes: &mut [Lane], settings: &super::encode::Settings) -> bool {
        crate::log::line("stream: the graphics driver restarted; opening the screen and the encoder again");
        let t0 = Instant::now();
        let kbps = lanes[0].target().kbps;
        let codecs = [self.codec, Codec::H264].map(|c| codec_name(c).to_string()).to_vec();
        let want = lanes[0].want;
        let p = Params { display: self.shown.id.clone(), w: want.0, h: want.1, fps: lanes[0].asked, chroma444: lanes[0].packed, codecs, encoder: settings.clone(), ..lanes[0].members[0].p.clone() };
        while t0.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(250));
            if lanes.iter().all(|l| l.members.iter().all(|m| m.sh.stopped())) {
                return false;
            }
            // Its driver may still be on its way: the processor only when time runs out.
            let Ok(mut v) = Video::open(&p, kbps, t0.elapsed() >= Duration::from_secs(14)) else { continue };
            let Some(opened) = v.first.take() else { continue };
            // The main display stands in for a missing one, but only when the right one stays away.
            if v.shown.id != self.shown.id && t0.elapsed() < Duration::from_secs(10) {
                continue;
            }
            v.no_colour |= self.no_colour;
            let mut fresh = vec![opened];
            let mut bases = vec![v.base];
            let first = v.fps;
            (v.asked, v.most) = (self.asked, self.most);
            v.fps = if v.software { v.fps } else { v.asked };
            for l in &lanes[1..] {
                let base = v.base_for(l.want);
                bases.push(base);
                match v.open_lane((base, l.fps), l.packed, l.colour_off, l.applied.kbps, settings) {
                    Ok(o) => fresh.push(o),
                    Err(_) => break,
                }
            }
            if fresh.len() < lanes.len() {
                continue;
            }
            *self = v;
            lanes[0].fps = first; // the others kept theirs
            for ((l, o), base) in lanes.iter_mut().zip(fresh).zip(bases) {
                (l.base, l.size) = (base, base);
                let off = l.colour_off.filter(|_| !o.packed && !l.packed);
                l.replace(o);
                l.colour_off = off.or(l.colour_off);
                (l.fails, l.rates, l.through_ffmpeg) = Default::default();
                l.pending = false;
                l.members.iter_mut().for_each(|m| m.cursor = None);
                self.announce(l, true);
            }
            lanes[0].applied.kbps = kbps;
            crate::log::line(&format!("stream: going on after {:.1} s", t0.elapsed().as_secs_f64()));
            return true;
        }
        crate::log::line("stream: the graphics driver didn't come back; ending the stream");
        false
    }

    /// The encoder keeps failing in a newer format: everyone goes on in H.264, which every client
    /// decodes. False when that is what failed, or H.264 doesn't open either.
    fn fall_back(&mut self, lanes: &mut [Lane], settings: &super::encode::Settings) -> bool {
        if self.software {
            crate::log::line("stream: the encoder keeps failing; ending the stream");
            return false;
        }
        if self.codec == Codec::H264 {
            crate::log::line("stream: the encoder keeps failing; going on without the graphics chip");
            use super::encode::software;
            (self.software, self.no_colour, self.changed, self.resized) = (true, true, true, true);
            self.base = fit(self.base, software::SIZE);
            (self.size, self.fps) = (self.base, self.asked.min(software::FPS));
            for l in lanes.iter_mut() {
                (l.base, l.size, l.fps, l.every) = (self.base, self.size, self.fps, 1);
            }
            for l in lanes.iter_mut().filter(|l| l.packed) {
                l.plain("encoder");
            }
        } else {
            crate::log::line(&format!("stream: {:?} keeps failing on this GPU; going on in H.264", self.codec));
            secpar_host_core::broken::mark(codec_name(self.codec));
            self.codec = Codec::H264;
        }
        for l in lanes.iter_mut() {
            match self.open_lane((l.size, l.fps), l.packed, l.colour_off, l.applied.kbps, settings) {
                Ok(o) => l.replace(o),
                Err(e) => {
                    crate::log::line(&format!("stream: H.264 did not open: {}", e.message()));
                    return false;
                }
            }
            l.fails = Default::default();
            self.announce(l, true);
        }
        self.retains = lanes.first().is_some_and(|l| l.enc.retains_conversion_input());
        true
    }

    /// The picture a viewer who asked for `want` gets. The processor encodes one for everybody.
    fn base_for(&self, want: (u32, u32)) -> (u32, u32) {
        match self.cap.size() {
            Some(desk) if !self.software => fit(desk, want),
            _ => self.base,
        }
    }

    fn converter(&self, input: (u32, u32), size: (u32, u32), packed: bool) -> Option<Convert> {
        Convert::for_stream(&self.dev, &self.ctx, input, size, packed, self.retains).ok()
    }

    fn info(&self) -> GroupInfo {
        GroupInfo { shown: self.shown.id.clone(), codec: self.codec, no_colour: self.no_colour, fps: self.fps, desk: self.cap.size().filter(|_| !self.software), picture: self.size, limit: self.limit() }
    }

    /// Points the viewer's input at the display and lists the displays, with the pointer's shape.
    fn show_to(&self, m: &Member, size: (u32, u32), shape: &Option<Drawn>) {
        *m.p.rect.lock().unwrap() = Some(self.shown.rect);
        (m.notify)(ServerMsg::StreamDisplays { list: capture::displays(), current: self.shown.id.clone() });
        if let Some(s) = shape.as_ref().and_then(|s| s.msg(size)) {
            (m.notify)(s);
        }
    }

    /// What holds the picture back, for `stream.ready`.
    fn limit(&self) -> Option<&'static str> {
        if self.software { Some("software") } else { self.slow.then_some("slow") }
    }

    /// A `stream.ready` for the lane's viewers whose picture changed (or `always`: after a display
    /// switch, and as the answer to `stream.rate`).
    fn announce(&self, l: &mut Lane, always: bool) {
        let now = (self.codec, l.size, l.packed, l.fps);
        for m in &mut l.members {
            if always || m.announced != Some(now) {
                (m.ready.codec, m.ready.fps) = (now.0, now.3);
                (m.notify)(m.ready.msg(now.1, now.2, l.colour_off.filter(|_| m.p.chroma444), self.limit()));
                m.announced = Some(now);
            }
        }
    }

    /// A viewer joining a running pipeline: its own encoder while there is room for one, so its
    /// link's bitrate, losses, key frames and colour stay its own. Otherwise the lane nearest its
    /// bitrate whose colour it can show.
    fn seat(&mut self, lanes: &mut Vec<Lane>, m: Member, settings: &super::encode::Settings) {
        let kbps = m.sh.target.lock().unwrap().kbps;
        // Encoders that would make every picture late aren't tried first: they would be merged again
        // after three seconds of stutter for everyone.
        let each = if self.each.1.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) { self.each.0 } else { Duration::ZERO };
        let (want, asked) = ((m.p.w, m.p.h), m.p.fps.clamp(1, 120));
        let base = self.base_for(want);
        let size = notch_size(base.0, base.1, m.sh.target.lock().unwrap().notch);
        let pixels = |(w, h): (u32, u32)| w as u64 * h as u64;
        let running: Vec<u64> = lanes.iter().map(|l| pixels(l.size)).collect();
        let room = |fps| secpar_host_core::speed::room_for_another(each, &running, pixels(size), fps);
        // More frames than now for this one leave less time for everybody's.
        let raised = if self.software || self.fps < self.asked { self.fps } else { asked.min(self.most).max(self.fps) };
        let fits = room(raised) || room(self.fps);
        let fps = if room(raised) { raised } else { self.fps };
        let shape = (size, secpar_host_core::lanes::even_rate(fps, asked).0);
        if !fits {
            crate::log::line(&format!("stream: no room for another encoder ({:.0} ms a frame now)", each.as_secs_f64() * 1000.));
        }
        if fits && lanes.len() < secpar_host_core::lanes::MAX_LANES {
            let (packed, off) = full_colour_for(m.p.chroma444, m.p.max_kbps, size, shape.1, self.no_colour);
            match self.open_lane(shape, packed, off, kbps, settings) {
                Ok(o) => {
                    if fps < raised {
                        self.most = fps;
                    }
                    let mut l = Lane::new(o, vec![m], View { want, base, asked, shape });
                    self.announce(&mut l, false);
                    lanes.push(l);
                    crate::log::line(&format!("stream: the viewer gets its own encoder ({} encoders)", lanes.len()));
                    return;
                }
                Err(e) => crate::log::line(&format!("stream: another encoder would not open ({}); the viewer shares one", e.message())),
            }
        }
        let open: Vec<usize> = (0..lanes.len()).filter(|&i| m.p.chroma444 || !lanes[i].packed).collect();
        let rates: Vec<u32> = open.iter().map(|&i| lanes[i].applied.kbps).collect();
        let i = match secpar_host_core::lanes::closest(&rates, kbps) {
            Some(i) => open[i],
            // Everyone else has full colour, which this viewer can't show: one of them gives it up.
            None => {
                let rates: Vec<u32> = lanes.iter().map(|l| l.applied.kbps).collect();
                let i = secpar_host_core::lanes::closest(&rates, kbps).unwrap_or(0);
                lanes[i].plain("encoder");
                i
            }
        };
        lanes[i].take_in(m);
        self.announce(&mut lanes[i], false);
        crate::log::line(&format!("stream: the viewer shares encoder {} ({} kbps)", i + 1, lanes[i].applied.kbps));
    }

    /// Encodes one frame for every lane in `jobs`: all of them go to the GPU first, then their
    /// output is collected, so an encoder doesn't wait for the one before it. What came out is in
    /// the lane's `prepared`. False when an encoder can't be recovered.
    fn encode(&self, lanes: &mut [Lane], jobs: &[Job], interval: Duration, st: &mut Pace, settings: &super::encode::Settings) -> bool {
        let mut inside = Vec::with_capacity(jobs.len());
        for j in jobs {
            let l = &mut lanes[j.lane];
            let force = l.take_key(l.fps);
            st.keys += force as u32;
            if force && secpar_stream::timing::enabled() {
                eprintln!("frame_timing stage=host.key_encode repeat={}", j.repeat);
            }
            let (timing, t0) = (secpar_stream::timing::begin(), Instant::now());
            l.making(j.stamp, j.begun);
            inside.push((timing, t0, l.enc.submit(&j.tex, j.stamp, force)));
        }
        for (j, (timing, t0, sent)) in jobs.iter().zip(inside) {
            let l = &mut lanes[j.lane];
            let interval = interval * l.every;
            let encoded = sent.and_then(|()| l.enc.collect());
            let took = t0.elapsed();
            st.encode.add(took);
            st.late += (took > interval) as u32;
            st.slow(took, interval, l.enc.stages(), j.repeat, l.last_new);
            match encoded {
                Ok(outs) => {
                    secpar_stream::timing::elapsed(secpar_stream::timing::Stage::Encode, timing);
                    l.made_now(&outs);
                    l.fails.made(outs.len());
                    l.prepared.extend(outs);
                    l.pending = false;
                    l.held = !j.repeat && !l.enc.fast();
                    l.repeat = j.repeat;
                }
                Err(e) => {
                    if !self.recover(l, &e, settings) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn run(mut self, group: &Group, first: Vec<Member>) {
        // A host on Wi-Fi: no background scans while it streams (12-29% loss seen on a Windows laptop).
        let _wlan = secpar_network::wlan::hold(Some(crate::log::line));
        let mut link_at = Instant::now() - Duration::from_secs(25);
        // The host's encoder settings: the same in every viewer's parameters.
        let mut settings = first[0].p.encoder.clone();
        // Encode time per frame slot, all lanes together, while gradual refresh is on: on some
        // Intel GPUs it costs half the frame rate.
        // (since, time spent on new pictures, slots with new pictures, all slots encoded)
        let mut cost = (Instant::now(), Duration::ZERO, 0u32, 0u32);
        // Size steps taken because encoding took too long for the frame rate, for viewers who prefer
        // smooth motion. Capture waits for encoding, so a slow encoder caps the frame rate (a
        // friend's busy Intel GPU: 23 ms a frame, 40 fps); a smaller picture keeps 60.
        let mut speed_notch = 0u8;
        let mut speed = Speed::default();
        let mut slow_colour = secpar_host_core::speed::Colour::default();
        // A new pipeline: what this chip needed for the format in earlier streams counts from the start.
        let mut fresh = true;
        let mut interval = stream_interval(self.fps, self.cap.refresh_rate());
        let mut budget = Budget::new(interval);
        let mut work_budget = budget.current;
        // One send per frame interval, sampled from the newest captured image. Sending on DXGI
        // delivery made arrival spacing follow capture jitter, which a client on a fixed refresh
        // turns into held and doubled pictures.
        let mut next_due = Instant::now();
        let mut started = false;
        let mut source_clock = false;
        // When the graphics driver restarted during this stream.
        let mut restarts: Vec<Instant> = Vec::new();
        // When the loop last came round: a pass that takes far longer than a frame is logged.
        let mut last_pass = Instant::now();
        let mut img: Option<Arc<capture::FrameTexture>> = None;
        // One conversion for each picture size and colour that is watched.
        let mut conv: Vec<Converting> = Vec::new();
        let mut cap_us = 0u64;
        let (mut pointer_visible, mut hotspot) = (true, (0i32, 0i32));
        // The pointer's shape, for viewers that join later.
        let mut shape: Option<Drawn> = None;
        // Counts the send slots, of which a lane with a lower frame rate leaves some out.
        let mut slot = 0u32;
        let mut lats: Vec<u64> = Vec::new();
        let mut st = Pace::new();
        let Some(opened) = self.first.take() else { return };
        let view = View { want: (first[0].p.w, first[0].p.h), base: self.base, asked: self.asked, shape: (self.size, self.fps) };
        let mut lanes = vec![Lane::new(opened, first, view)];
        // The encoder gave up for good: the viewers are told.
        let mut failed = false;
        // How many encoders ran in a frame's time, once more of them turned out not to.
        let mut most_lanes = secpar_host_core::lanes::MAX_LANES;
        let mut again = secpar_host_core::lanes::Again::default();
        if self.known_slow {
            slow_colour.dropped();
        }
        self.announce(&mut lanes[0], false);
        for m in &lanes[0].members {
            self.show_to(m, self.size, &shape);
        }
        'stream: loop {
            st.lanes = lanes.len();
            st.maybe_log();
            let pass = last_pass.elapsed();
            if pass >= Duration::from_millis(500) {
                crate::log::line(&format!("stream: the video thread was held up for {} ms", pass.as_millis()));
            }
            last_pass = Instant::now();
            let joined = std::mem::take(&mut *group.joining.lock().unwrap());
            for m in joined {
                let sh = m.sh.clone();
                self.seat(&mut lanes, m, &settings);
                for (l, m) in lanes.iter().flat_map(|l| l.members.iter().map(move |m| (l, m))).filter(|(_, m)| Arc::ptr_eq(&m.sh, &sh)) {
                    self.show_to(m, l.size, &shape);
                }
                let watching: usize = lanes.iter().map(|l| l.members.len()).sum();
                crate::log::line(&format!("stream: a viewer joined the {} stream ({} watching)", self.shown.id, watching));
            }
            let watched_by = |lanes: &[Lane]| lanes.iter().map(|l| l.members.len()).sum::<usize>();
            let viewers = watched_by(&lanes);
            for l in &mut lanes {
                l.members.retain(Member::keep);
            }
            let left = watched_by(&lanes) < viewers;
            let before = lanes.len();
            lanes.retain(|l| !l.members.is_empty());
            if lanes.is_empty() {
                if group.close(false) {
                    break;
                }
                continue;
            }
            if std::mem::take(&mut self.changed) {
                interval = stream_interval(self.fps, self.cap.refresh_rate());
                budget = Budget::new(interval);
                work_budget = budget.current;
                source_clock = false;
                conv.clear();
                if std::mem::take(&mut self.resized) {
                    speed_notch = 0;
                }
                cost = (Instant::now(), Duration::ZERO, 0, 0);
                *group.info.lock().unwrap() = self.info();
            }
            if self.device_lost() {
                // A restart soon after another may be our own doing: a format this GPU chokes on. Each
                // one also blanks the host's screen, and Windows gives up after a few.
                restarts.retain(|t: &Instant| t.elapsed() < Duration::from_secs(120));
                restarts.push(Instant::now());
                if restarts.len() == 2 {
                    crate::log::line("stream: the graphics driver restarted twice; going on in H.264 without gradual refresh");
                    secpar_host_core::broken::mark(codec_name(self.codec));
                    self.codec = Codec::H264;
                    settings.no_refresh = true;
                }
                if restarts.len() > 2 || !self.revive(&mut lanes, &settings) {
                    failed = true;
                    break;
                }
                interval = stream_interval(self.fps, self.cap.refresh_rate());
                budget = Budget::new(interval);
                work_budget = budget.current;
                source_clock = false;
                img = None;
                conv.clear();
                (speed_notch, fresh) = (0, true);
                *group.info.lock().unwrap() = self.info();
                for l in &lanes {
                    l.members.iter().for_each(|m| self.show_to(m, l.size, &shape));
                }
                last_pass = Instant::now();
            }
            if lanes.len() < before {
                crate::log::line(&format!("stream: {} encoders after a viewer left", lanes.len()));
            }
            if left {
                self.most = u32::MAX;
            }
            // Viewers that share an encoder because there were too many: with one less, there is
            // room again. They stayed at the worse link's bitrate for the rest of the stream.
            if left && lanes.len() < most_lanes {
                if let Some(m) = Lane::one_too_many(&mut lanes) {
                    self.seat(&mut lanes, m, &settings);
                }
            }
            for l in &mut lanes {
                for m in &mut l.members {
                    if m.catches_up() {
                        m.sh.idr.store(true, Ordering::Relaxed);
                    }
                    // A viewer starts on a key frame of its lane: the first one after its address is known.
                    if !m.started && !m.key_asked && m.sh.peer().is_some() {
                        m.key_asked = true;
                        l.key_all = true;
                    }
                }
            }
            for m in lanes.iter_mut().flat_map(|l| l.members.iter_mut()) {
                if let Some(size) = m.sh.resize.lock().unwrap().take() {
                    (m.p.w, m.p.h) = size;
                }
            }
            let watching: usize = lanes.iter().map(|l| l.members.len()).sum();
            if watching == 1 {
                let want = lanes[0].want;
                let (new_display, new_size, mp) = {
                    let m = &lanes[0].members[0];
                    let d = m.sh.switch.lock().unwrap().take().filter(|id| *id != self.shown.id);
                    let s = Some((m.p.w, m.p.h)).filter(|s| *s != want);
                    (d, s, m.p.clone())
                };
                // Another way to ask for the size that is on: nothing to open again.
                let new_size = match new_size {
                    Some(s) if new_display.is_none() && self.cap.size().is_some_and(|c| fit(c, s) == lanes[0].base) => { lanes[0].want = s; None }
                    s => s,
                };
                if new_display.is_some() || new_size.is_some() {
                    let want = new_size.unwrap_or(want);
                    lanes[0].want = want;
                    let changed_display = new_display.is_some();
                    let kbps = lanes[0].target().kbps;
                    // same codec (the decoder is set up for it), then the current notch below
                    let p = Params { display: new_display.unwrap_or_else(|| self.shown.id.clone()), w: want.0, h: want.1, codecs: vec![codec_name(self.codec).into()], encoder: settings.clone(), ..mp };
                    if let Ok(mut v) = Video::open(&p, kbps, true) {
                        crate::log::line(&format!("stream: switched to {}", v.shown.id));
                        let Some(opened) = v.first.take() else { break };
                        self = v;
                        interval = stream_interval(self.fps, self.cap.refresh_rate());
                        budget = Budget::new(interval);
                        work_budget = budget.current;
                        source_clock = false;
                        img = None;
                        conv.clear();
                        let l = &mut lanes[0];
                        (l.base, l.size, l.asked, l.fps, l.every) = (self.base, self.size, self.asked, self.fps, 1);
                        l.replace(opened);
                        l.thin = Default::default();
                        l.pending = false;
                        l.members[0].cursor = None;
                        l.applied = Target { kbps, ..l.applied };
                        (speed_notch, fresh) = (0, true);
                        *group.info.lock().unwrap() = self.info();
                        self.announce(&mut lanes[0], true);
                        self.show_to(&lanes[0].members[0], self.size, &shape);
                        if changed_display {
                            let [l, t, r, b] = self.shown.rect;
                            // SAFETY: move only for an explicitly selected display, never a stream resize.
                            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos((l + r) / 2, (t + b) / 2) };
                        }
                    }
                }
            } else {
                // A viewer moving to another display leaves for that display's pipeline.
                for l in &mut lanes {
                    let mut i = 0;
                    while i < l.members.len() {
                        let id = l.members[i].sh.switch.lock().unwrap().take().filter(|id| *id != self.shown.id);
                        match id {
                            Some(id) => {
                                let mut m = l.members.remove(i);
                                m.p.display = id;
                                (m.announced, m.started, m.key_asked, m.cursor) = (None, false, false, None);
                                place(m);
                            }
                            None => i += 1,
                        }
                    }
                }
                lanes.retain(|l| !l.members.is_empty());
                if lanes.is_empty() {
                    continue;
                }
                // Each encoder has the size its viewer asked for. One that several share keeps its own
                // until one of them has it alone.
                for l in lanes.iter_mut().filter(|l| l.members.len() == 1 && !self.software) {
                    let want = (l.members[0].p.w, l.members[0].p.h);
                    if want == l.want {
                        continue;
                    }
                    let base = self.base_for(want);
                    if base != l.base {
                        l.back.get_or_insert((l.base, l.size));
                        l.base = base;
                    }
                    l.want = want;
                }
            }
            // New rates (`stream.rate`), without a restart. The frame rate changes once its viewer has
            // an encoder alone, as the size does.
            let mut smooth = false;
            for l in &mut lanes {
                let mut colour = false;
                for m in &mut l.members {
                    let Some(r) = m.sh.rate.lock().unwrap().take() else { continue };
                    crate::log::line(&format!("stream: the viewer asked for {} fps, {} kbps{}", r.fps, r.max_kbps, if r.chroma444 { ", full colour" } else { "" }));
                    colour |= m.p.chroma444 != r.chroma444;
                    if m.p.smooth != r.smooth {
                        m.p.smooth = r.smooth;
                        smooth = true;
                    }
                    (m.p.max_kbps, m.p.chroma444, m.p.fps) = (r.max_kbps, r.chroma444, r.fps.clamp(1, 120));
                    self.most = u32::MAX;
                    (m.asked, l.tell) = (true, true);
                    if colour && r.chroma444 {
                        self.no_colour = self.software; // asked for by hand: try again
                        slow_colour.restart();
                    }
                }
                if colour {
                    l.recoloured = true;
                }
                if let [m] = l.members.as_slice() {
                    l.asked = m.p.fps.clamp(1, 120);
                }
            }
            // The capture runs at the highest rate anyone asked for.
            let asked = lanes.iter().map(|l| l.asked).max().unwrap_or(self.asked).min(self.most);
            if asked != self.asked {
                self.asked = asked;
                let fps = if self.software { asked.min(super::encode::software::FPS) } else { asked };
                (self.fps, self.slow) = (fps, speed_notch > 0);
                speed.restart();
                interval = stream_interval(self.fps, self.cap.refresh_rate());
                budget = Budget::new(interval);
                work_budget = budget.current;
                source_clock = false;
                cost = (Instant::now(), Duration::ZERO, 0, 0);
            }
            for l in &mut lanes {
                let rate = if self.software { (self.fps, 1) } else { secpar_host_core::lanes::even_rate(self.fps, l.asked) };
                if rate != (l.fps, l.every) {
                    l.tell |= rate.0 != l.fps;
                    l.reopen |= rate.0 != l.fps && !l.enc.set_fps(rate.0);
                    (l.fps, l.every) = rate;
                }
                if l.tell {
                    let colour = std::mem::take(&mut l.recoloured);
                    l.choose_colour(l.size, l.fps, self.no_colour, colour);
                    let at_least = if l.packed { secpar_host_core::bitrate::full_colour_kbps(l.size, l.fps) } else { 0 };
                    for m in &mut l.members {
                        if std::mem::take(&mut m.asked) {
                            *m.sh.limit.lock().unwrap() = Some((m.p.max_kbps, at_least));
                        }
                    }
                }
            }
            if smooth {
                // The other way of keeping up from here: back to what was asked for, then down again.
                speed.restart();
                let pace = self.pace(&lanes, speed_notch);
                if pace.notch > 0 {
                    self.step(Step::Size(0), &mut lanes, &mut speed_notch);
                }
                if pace.fps < pace.asked {
                    self.step(Step::Rate(pace.asked), &mut lanes, &mut speed_notch);
                }
                fresh = true;
            }
            if std::mem::take(&mut fresh) && !self.software {
                speed.restart();
                let each = secpar_host_core::known::time(&known(&self, lanes[0].packed, &settings));
                if let Some(step) = speed.start(each, self.pace(&lanes, 0), Instant::now()) {
                    crate::log::line(&format!("stream: this format took {:.0} ms a frame in an earlier stream", each.as_secs_f64() * 1000.));
                    self.step(step, &mut lanes, &mut speed_notch);
                }
            }
            if cost.0.elapsed() >= Duration::from_secs(3) {
                // Per frame slot, every lane's encoding together.
                let avg = if cost.2 == 0 { Duration::ZERO } else { cost.1 / cost.2 };
                // Judged on a busy stream only, against the whole frame time: the first frames of a
                // new encoder and a few frames of a still desktop ran 11-14 ms on the main PC's NVENC
                // (8 ms after), and losing gradual refresh there turned every loss into a key
                // frame, which pulsed on a lossy link.
                let busy = secpar_host_core::care::busy(cost.2, cost.3, cost.1, cost.0.elapsed());
                if busy {
                    self.each = (avg, Some(Instant::now()));
                    if lanes.len() == 1 && !self.software {
                        secpar_host_core::known::took(&known(&self, lanes[0].packed, &settings), avg);
                    }
                }
                let window = secpar_host_core::speed::Window {
                    each: if cost.2 >= 10 { avg } else { Duration::ZERO },
                    busy,
                    still: lanes.iter().filter_map(|l| l.last_new).map(|t| t.elapsed()).min().unwrap_or(Duration::ZERO),
                };
                let (full, plain) = (lanes.iter().any(|l| l.packed), lanes.iter().any(|l| !l.packed));
                if full && plain && busy && secpar_host_core::lanes::overloaded(avg, interval) {
                    // Two conversions and an encoder at twice the height: everyone gets 4:2:0.
                    crate::log::line(&format!("stream: full colour for some viewers and not others takes {:.0} ms a frame, too slow for {} fps; 4:2:0 for all", avg.as_secs_f64() * 1000., self.fps));
                    self.no_colour = true;
                    slow_colour.dropped();
                    lanes.iter_mut().filter(|l| l.packed).for_each(|l| l.plain("encoder"));
                } else if lanes.len() > 1 && busy && secpar_host_core::lanes::overloaded(avg, interval) {
                    // Encoders for every viewer don't fit in a frame: the two nearest in bitrate, or
                    // two with the same picture, share one again before anything else gives (colour,
                    // gradual refresh). It keeps the picture of the one that was there first.
                    let rates: Vec<u32> = lanes.iter().map(|l| l.applied.kbps).collect();
                    if let Some((into, from)) = secpar_host_core::lanes::merge_alike(&rates, &lanes.iter().map(|l| (l.size, l.fps)).collect::<Vec<_>>()) {
                        let gone = lanes.remove(from);
                        lanes[into].absorb(gone);
                        most_lanes = lanes.len();
                        again.folded(Instant::now());
                        crate::log::line(&format!("stream: {} encoders take {:.0} ms a frame, too slow for {} fps; {} and {} kbps viewers now share one",
                            lanes.len() + 1, avg.as_secs_f64() * 1000., self.fps, rates[into], rates[from]));
                    }
                // Full colour doubles the encoder's work (a frame twice the height). When it uses
                // more than 60% of the frame time, a few frames a second miss their slot and show
                // as doubled ones (main PC's NVENC: 11 ms on average, 26-36 ms at worst every
                // 10 s). 4:2:0 halves it and keeps gradual refresh.
                } else if full && busy && avg * 100 > interval * 60 {
                    crate::log::line(&format!("stream: full colour takes {:.0} ms a frame, too slow for {} fps; switching to 4:2:0", avg.as_secs_f64() * 1000., self.fps));
                    self.no_colour = true;
                    slow_colour.dropped();
                    lanes.iter_mut().filter(|l| l.packed).for_each(|l| l.plain("encoder"));
                } else if !settings.no_refresh && lanes.iter().any(|l| l.enc.refreshing()) && busy && avg * 100 > interval * 85 {
                    crate::log::line(&format!("stream: gradual refresh slows this encoder ({:.0} ms a frame); recovering with key frames instead", avg.as_secs_f64() * 1000.));
                    settings.no_refresh = true;
                    lanes.iter_mut().for_each(|l| l.reopen = true);
                } else if lanes.len() < secpar_host_core::lanes::MAX_LANES
                    && lanes.iter().any(|l| l.members.len() > 1)
                    && speed_notch == 0
                    && (self.fps == self.asked || self.software)
                    && again.due(window.each, lanes.len(), interval, Instant::now())
                {
                    crate::log::line(&format!("stream: encoding takes {:.0} ms a frame; room for another encoder again", avg.as_secs_f64() * 1000.));
                    self.each = (avg, Some(Instant::now()));
                    let before = lanes.len();
                    if let Some(m) = Lane::one_too_many(&mut lanes) {
                        self.seat(&mut lanes, m, &settings);
                    }
                    most_lanes = most_lanes.max(lanes.len());
                    if lanes.len() == before {
                        again.folded(Instant::now());
                    }
                } else if slow_colour.back(window, self.asked, Instant::now()) {
                    self.no_colour = false;
                    for l in &mut lanes {
                        if l.colour_after_slow(l.size, l.fps) {
                            crate::log::line("stream: encoding has room for full colour again; switching back");
                        }
                    }
                } else if let Some(step) = speed.review(window, self.pace(&lanes, speed_notch), Instant::now()) {
                    crate::log::line(&format!("stream: encoding takes {:.0} ms a frame at {} fps", avg.as_secs_f64() * 1000., self.fps));
                    self.step(step, &mut lanes, &mut speed_notch);
                }
                cost = (Instant::now(), Duration::ZERO, 0, 0);
            }
            let mut targets: Vec<Target> = lanes.iter().map(Lane::target).collect();
            for (l, t) in lanes.iter_mut().zip(&targets) {
                // Fewer pixels when this host's encoder can't keep the frame rate (above).
                let size = notch_size(l.base.0, l.base.1, t.notch.max(speed_notch));
                l.follow_bitrate(t.kbps, size, l.fps, self.no_colour);
                if size != l.size {
                    if l.back.is_some() {
                        l.choose_colour(size, l.fps, self.no_colour, false);
                    }
                    (l.size, l.reopen) = (size, true);
                    // The pointer is drawn at the picture's scale.
                    if let Some(msg) = shape.as_ref().and_then(|s| s.msg(size)) {
                        l.members.iter().for_each(|m| (m.notify)(msg.clone()));
                    }
                }
            }
            let mut opened = false;
            for (l, t) in lanes.iter_mut().zip(&mut targets) {
                if !l.reopen {
                    let (enc, rates) = (&l.enc, &mut l.rates);
                    (t.kbps, l.reopen) = rates.follow(Instant::now(), l.applied.kbps, t.kbps, |kbps| match enc.set_bitrate(kbps) {
                        Ok(()) => true,
                        Err(e) => {
                            crate::log::line(&format!("stream: the encoder won't go to {kbps} kbps while it runs ({})", e.message()));
                            false
                        }
                    });
                    if l.keep_pictures(Instant::now()) {
                        l.reopen = true; // done below, with the bitrate it has to have
                    }
                    l.reopen |= l.more_room(Instant::now());
                    if l.reopen && l.enc.renew(t.kbps) {
                        l.reopen = false;
                        l.key_all = true; // the new bitrate starts with one
                    }
                }
                if std::mem::take(&mut l.reopen) {
                    // The new encoder opens while the old one still exists, so a refusal can fall back.
                    let t0 = Instant::now();
                    match self.open_lane((l.size, l.fps), l.packed, l.colour_off, t.kbps, &l.settings(&settings)) {
                        Ok(o) => {
                            l.back = None;
                            l.replace(o);
                            crate::log::line(&format!("stream: new encoder in {:.0} ms", t0.elapsed().as_secs_f64() * 1000.));
                        }
                        Err(e) if l.stay() => {
                            crate::log::line(&format!("stream: no new encoder ({}); the running one goes on", e.message()));
                            t.kbps = l.applied.kbps;
                        }
                        Err(_) if self.device_lost() => continue 'stream,
                        Err(e) => {
                            crate::log::line(&format!("stream: no encoder at the new size: {}", e.message()));
                            failed = true;
                            break 'stream;
                        }
                    }
                    (opened, l.tell) = (true, true);
                }
                if std::mem::take(&mut l.tell) {
                    self.announce(l, true);
                }
            }
            if opened {
                self.retains = lanes[0].enc.retains_conversion_input();
                *group.info.lock().unwrap() = self.info();
            }
            // A conversion nobody watches any more goes.
            conv.retain(|c| lanes.iter().any(|l| (l.size, l.packed) == c.0));
            if (self.base, self.size) != (lanes[0].base, lanes[0].size) || group.info.lock().unwrap().fps != self.fps {
                (self.base, self.size) = (lanes[0].base, lanes[0].size);
                *group.info.lock().unwrap() = self.info();
            }
            for (l, t) in lanes.iter_mut().zip(targets) {
                l.applied = t;
            }

            // Pull the newest capture without waiting, then convert and encode it at once. The
            // send deadline then only pays for packetising, so arrival spacing is the grid.
            // The pointer straight from Windows, every pass: capture reports pointer moves late on
            // some displays (a virtual display gets them only with new frames), so the drawn cursor
            // trailed behind. Capture still says whether it is visible and gives its shape.
            let mut at = windows::Win32::Foundation::POINT::default();
            // SAFETY: plain out-param call. It fails off the input desktop; capture's position is used then.
            let polled = unsafe { windows::Win32::UI::WindowsAndMessaging::GetPhysicalCursorPos(&mut at) }.is_ok();
            if polled {
                // Desktop pixels → the picture: the pointer's hot spot, where clients put the shape's hotspot.
                let [l, t, r, b] = self.shown.rect;
                let inside = at.x >= l && at.x < r && at.y >= t && at.y < b;
                for lane in &mut lanes {
                    let (pw, ph) = lane.size;
                    let c = ((at.x - l) * pw as i32 / (r - l).max(1), (at.y - t) * ph as i32 / (b - t).max(1), inside && pointer_visible);
                    lane.members.iter_mut().for_each(|m| m.pointer(c));
                }
            } else {
                for m in lanes.iter_mut().flat_map(|l| l.members.iter_mut()) {
                    if let Some((c, _)) = m.cursor {
                        m.pointer(c);
                    }
                }
            }
            if let Some(f) = self.cap.next(Duration::ZERO) {
                let desk = self.cap.size().unwrap_or(self.base);
                if let Some(p) = &f.pointer {
                    pointer_visible = p.visible;
                    if !polled {
                        // Positions are for the picture, not a packed (4:4:4) frame twice its height.
                        // Capture gives the shape's top-left corner; clients place the hot spot.
                        for l in &mut lanes {
                            let (sw, sh_) = l.size;
                            let c = ((p.x + hotspot.0) * sw as i32 / desk.0.max(1) as i32, (p.y + hotspot.1) * sh_ as i32 / desk.1.max(1) as i32, p.visible);
                            l.members.iter_mut().for_each(|m| m.pointer(c));
                        }
                    }
                }
                if let Some(s) = f.shape {
                    hotspot = (s.hx, s.hy);
                    let drawn = Drawn { shape: s, name: cursor::standard_name(), desk: desk.0 };
                    let mut done: Vec<((u32, u32), Option<ServerMsg>)> = Vec::new();
                    for l in &lanes {
                        if !done.iter().any(|d| d.0 == l.size) {
                            done.push((l.size, drawn.msg(l.size)));
                        }
                        if let Some(msg) = done.iter().find(|d| d.0 == l.size).and_then(|d| d.1.as_ref()) {
                            l.members.iter().for_each(|m| (m.notify)(msg.clone()));
                        }
                    }
                    // One that can't be drawn leaves the last one up.
                    if done.iter().any(|d| d.1.is_some()) {
                        shape = Some(drawn);
                    }
                }
                if f.tex.is_some() {
                    st.captured += 1;
                    img = f.tex.clone();
                    cap_us = f.capture_us;
                    for l in &mut lanes {
                        l.pending = true;
                    }
                    if !source_clock {
                        if let Some(due) = source_deadline(cap_us, now_us(), Instant::now(), work_budget) {
                            next_due = due;
                            source_clock = true;
                            if secpar_stream::timing::enabled() { eprintln!("frame_timing stage=host.source_clock budget_us={} period_ns={}", work_budget.as_micros(), interval.as_nanos()); }
                        } else if !started {
                            next_due = Instant::now() + work_budget;
                        }
                        started = true;
                    }
                }
            }
            if std::mem::take(&mut self.cap.reinit) {
                conv.clear();
                interval = stream_interval(self.fps, self.cap.refresh_rate());
                budget = Budget::new(interval);
                work_budget = budget.current;
                source_clock = false;
                for l in &mut lanes {
                    l.key_all = true;
                }
            }
            // The deadline is shared, so the viewer that needs the longest spread sets it.
            let spread = lanes.iter().flat_map(|l| l.members.iter()).map(|m| m.sh.spread.ms()).max().unwrap_or(secpar_host_core::spread::FULL);
            if let Some(b) = budget.spread(spread).or_else(|| budget.review(Instant::now())) {
                crate::log::line(&format!("stream: pictures now leave {:.1} ms after capture (convert and encode take up to {:.1} ms)", b.as_secs_f64() * 1000., budget.worst.as_secs_f64() * 1000.));
                work_budget = b;
                source_clock = false; // the send slots move to the new distance from capture
            }
            let watched = lanes.iter().flat_map(|l| l.members.iter()).any(|m| m.sh.peer().is_some());
            // The host's own link toward each viewer (Wi-Fi signal and rates, or the cable's speed),
            // every 30 s, so a stutter in the log can be matched with this side's network too.
            if link_at.elapsed() >= Duration::from_secs(30) {
                link_at = Instant::now();
                let peers: Vec<std::net::IpAddr> = lanes.iter().flat_map(|l| l.members.iter()).filter_map(|m| m.sh.peer().map(|p| p.ip())).collect();
                if !peers.is_empty() {
                    let _ = std::thread::Builder::new().name("link-line".into()).spawn(move || {
                        let mut seen = Vec::new();
                        for ip in peers {
                            if let Some(line) = secpar_network::iface::describe_toward(ip).filter(|l| !seen.contains(l)) {
                                crate::log::line(&line);
                                seen.push(line);
                            }
                        }
                    });
                }
            }
            // Sample the source slot, not an old capture encoded early and held
            // for a send timer. Faster capture rates keep only their newest image.
            let encode_due = next_due.checked_sub(work_budget).unwrap_or(next_due);
            let now = Instant::now();
            // A frame not sent yet also counts when it is at most one interval old. A game that
            // presents its own 60 fps drifts against this grid; requiring its frames to land inside
            // each slot turned about every other one into a repeat (30 fps from a 60 fps game).
            let age = now_us().saturating_sub(cap_us);
            let current = !source_clock || source_in_slot(cap_us, now_us(), now, encode_due);
            let early = |l: &Lane| l.pending && l.prepared.is_empty() && !l.asleep() && l.takes(slot) && (current || age <= (interval * l.every).as_micros() as u64);
            // Encoding is timed when every lane takes the frame: that is what has to fit.
            let full = lanes.iter().all(|l| l.asleep() || l.takes(slot));
            // This pass's converted pictures (4:2:0, full colour), shared by the lanes that encode them.
            let mut nv12: Vec<Picture> = Vec::new();
            if watched && now >= encode_due && lanes.iter().any(early) {
                if let (Some(src), Some(size)) = (img.as_ref(), self.cap.size()) {
                    let work = Instant::now();
                    let begun = now_us();
                    let mut jobs = Vec::with_capacity(lanes.len());
                    for (lane, l) in lanes.iter().enumerate().filter(|(_, l)| early(l)) {
                        if let Some(tex) = self.picture(&mut nv12, &mut conv, (l.size, l.packed), src, size, &mut st) {
                            jobs.push(Job { lane, tex, stamp: cap_us, begun, repeat: false });
                        }
                    }
                    if !jobs.is_empty() {
                        let t0 = Instant::now();
                        if !self.encode(&mut lanes, &jobs, interval, &mut st, &settings) {
                            if self.device_lost() || self.fall_back(&mut lanes, &settings) {
                                *group.info.lock().unwrap() = self.info();
                                continue 'stream;
                            }
                            failed = true;
                            break 'stream;
                        }
                        if full {
                            cost = (cost.0, cost.1 + t0.elapsed(), cost.2 + 1, cost.3 + 1);
                        }
                        budget.add(work.elapsed());
                    }
                }
            }
            for l in &mut lanes {
                if l.prepared_packets.is_none() {
                    l.label();
                    if let Some(e) = l.prepared.front() {
                        l.prepared_packets = Some(Arc::new(encoded_packets(l.frame_id, e, self.codec, l.applied.fec as usize)));
                    }
                }
            }
            let first_due = lanes.iter().filter_map(|l| l.prepared_packets.as_deref().map(|p| (l, p))).map(|(l, packets)| {
                let (_,mut lead)=video_packet_schedule(packets,spread);
                if l.members.iter().any(|m| m.sh.peer().is_some_and(|p| !secpar_host_core::uplink::is_local(p.ip()))) {
                    lead += secpar_host_core::spread::head_start(packets.len());
                }
                next_due.checked_sub(lead).unwrap_or(next_due)
            }).min().unwrap_or(next_due);
            let now = Instant::now();
            if now < first_due {
                // DXGI's own timeouts run on the coarse system tick: poll at 1 ms.
                std::thread::sleep((first_due - now).min(Duration::from_millis(1)));
                continue;
            }
            // Due: each lane sends a fresh picture, or a keepalive when its last picture is still
            // on screen.
            secpar_stream::timing::mark(secpar_stream::timing::Stage::Selected);
            let frame_due=next_due;
            next_due += interval;
            if next_due <= now {
                next_due = now + interval;
                source_clock = false; // reacquire the capture phase after a real stall
            }
            // Lanes with nothing ready encode now: a new picture that just missed its slot, or a repeat.
            let mut jobs = Vec::new();
            for (lane, l) in lanes.iter().enumerate().filter(|(_, l)| l.prepared.is_empty() && !l.asleep() && l.takes(slot)) {
                // A sweep needs a run of frames: repeats keep coming at the full rate while one
                // runs, so a loss on a still screen heals without a key frame (each was a visible flash).
                if !l.pending && !l.held && l.settle_left == 0 && l.sweep_remaining == 0 && !idle_repeat_due(l.last_send.elapsed(), l.key_all || l.members.iter().any(|m| {
                    m.sh.idr.load(Ordering::Relaxed) || m.sh.sweep.load(Ordering::Relaxed)
                })) {
                    continue;
                }
                let (Some(src), Some(size)) = (img.as_ref().filter(|_| watched), self.cap.size()) else { continue };
                let begun = now_us();
                if let Some(tex) = self.picture(&mut nv12, &mut conv, (l.size, l.packed), src, size, &mut st) {
                    let stamp = if l.pending { cap_us } else { now_us() };
                    jobs.push(Job { lane, tex, stamp, begun: begun.max(stamp), repeat: !l.pending });
                }
            }
            if !jobs.is_empty() {
                let t0 = Instant::now();
                if !self.encode(&mut lanes, &jobs, interval, &mut st, &settings) {
                    if self.device_lost() || self.fall_back(&mut lanes, &settings) {
                        *group.info.lock().unwrap() = self.info();
                        continue 'stream;
                    }
                    failed = true;
                    break 'stream;
                }
                // Only new pictures count towards the encoder's speed: a still screen lets the GPU
                // clock down, and its repeats took 13-14 ms on the main PC's NVENC (full colour)
                // while busy frames took 11. Judged on those, gradual refresh went off for the
                // rest of the stream and every loss after it was a key frame (pulsing).
                if full && jobs.iter().any(|j| !j.repeat) {
                    cost.1 += t0.elapsed();
                    cost.2 += 1;
                }
                cost.3 += full as u32;
            }
            slot = slot.wrapping_add(1);
            let (mut sent, mut repeats) = (false, false);
            for l in &mut lanes {
                l.label();
                let Some(e) = l.prepared.pop_front() else { continue };
                l.kept.sent(l.frame_id, e.key, e.mark);
                if e.key && secpar_stream::timing::enabled() {eprintln!("frame_timing stage=host.key_output");}
                secpar_stream::timing::mark(secpar_stream::timing::Stage::Encoded);
                let made = l.made(e.capture_us);
                let packets=l.prepared_packets.take().unwrap_or_else(||Arc::new(encoded_packets(l.frame_id,&e,self.codec,l.applied.fec as usize)));
                let timing=secpar_stream::timing::begin();
                for m in &mut l.members {
                    m.deliver(&packets, frame_due, made, l.frame_id, e.key);
                    m.sh.every.store((interval * l.every).as_micros() as u32, Ordering::Relaxed);
                }
                let repeat = std::mem::take(&mut l.repeat);
                sent = true;
                repeats |= repeat;
                l.sweep_remaining = l.sweep_remaining.saturating_sub(1);
                l.settle_left = if repeat {
                    l.settle_left.saturating_sub(1)
                } else {
                    // A full settle run after motion or a big change (a soft picture to sharpen); a
                    // lone small change (a caret, a clock) is sharp in its own frame and gets a few.
                    let moving = l.last_new.is_some_and(|at| at.elapsed() < interval * 4 * l.every);
                    let budget = (l.applied.kbps as usize * 1000 / 8 / l.fps.max(1) as usize).max(1);
                    l.last_new = Some(Instant::now());
                    if moving || e.key || e.data.len() * 4 >= budget { (l.fps / 2).max(10) } else { l.settle_left.max(3) }
                };
                secpar_stream::timing::elapsed(secpar_stream::timing::Stage::Send,timing);
                secpar_stream::timing::mark(secpar_stream::timing::Stage::Sent);
                l.last_send = Instant::now();
                if !repeat && secpar_stream::timing::enabled() {
                    lats.push(now_us().saturating_sub(e.capture_us));
                    if lats.len() == 300 {
                        let mut s = lats.clone(); s.sort_unstable();
                        let g = |p: f64| s[((s.len() - 1) as f64 * p).round() as usize];
                        eprintln!("frame_timing stage=host.capture_to_sent n={} p50_us={} p95_us={} max_us={}", s.len(), g(0.5), g(0.95), s.last().copied().unwrap_or(0));
                        lats.clear();
                    }
                }
                l.frame_id = l.frame_id.wrapping_add(1);
            }
            st.sent += sent as u32;
            st.repeats += (sent && repeats) as u32;
        }
        group.close(true);
        for m in lanes.iter().flat_map(|l| l.members.iter()) {
            if failed {
                // Without this the last picture stayed up with the pointer still moving over it.
                (m.notify)(ServerMsg::StreamError { code: "no_encoder".into(), msg: "The video encoder stopped working".into() });
            }
            m.sh.stop.store(true, Ordering::Relaxed);
        }
    }

    fn pace(&self, lanes: &[Lane], notch: u8) -> secpar_host_core::speed::Now {
        secpar_host_core::speed::Now {
            asked: if self.software { self.asked.min(super::encode::software::FPS) } else { self.asked },
            fps: self.fps,
            notch,
            notches: notches_below(self.base.1).len() as u8,
            smooth: lanes.iter().all(|l| l.members.iter().all(|m| m.p.smooth)),
        }
    }

    /// A slow encoder gets a smaller picture or a lower rate, or gets it back.
    fn step(&mut self, step: Step, lanes: &mut [Lane], notch: &mut u8) {
        match step {
            Step::Size(n) => {
                crate::log::line(&format!("stream: size step {n}"));
                *notch = n; // applied with the links' own steps
            }
            Step::Rate(fps) => {
                crate::log::line(&format!("stream: now {fps} fps of {} asked for", self.asked));
                self.fps = fps;
            }
        }
        self.slow = self.fps < self.asked || *notch > 0;
        for l in lanes {
            l.tell = true;
            if matches!(step, Step::Rate(_)) {
                (l.fps, l.every) = if self.software { (self.fps, 1) } else { secpar_host_core::lanes::even_rate(self.fps, l.asked) };
                l.reopen |= !l.enc.set_fps(l.fps);
            }
        }
        self.changed |= matches!(step, Step::Rate(_));
    }

    /// This pass's picture in the size and colour a lane carries, converted once however many lanes
    /// take it.
    fn picture(&self, done: &mut Vec<Picture>, conv: &mut Vec<Converting>, what: ((u32, u32), bool), src: &Arc<capture::FrameTexture>, desk: (u32, u32), st: &mut Pace)
        -> Option<windows::Win32::Graphics::Direct3D11::ID3D11Texture2D> {
        if let Some(p) = done.iter().find(|p| p.0 == what) {
            return Some(p.1.clone());
        }
        let i = match conv.iter().position(|c| c.0 == what) {
            Some(i) => i,
            None => {
                conv.push((what, self.converter(desk, what.0, what.1)?));
                conv.len() - 1
            }
        };
        let (timing, t0) = (secpar_stream::timing::begin(), Instant::now());
        let tex = conv[i].1.convert_frame(src).ok();
        st.convert.add(t0.elapsed());
        secpar_stream::timing::elapsed(secpar_stream::timing::Stage::Convert, timing);
        done.push((what, tex?));
        done.last().map(|p| p.1.clone())
    }

    /// Starts a pipeline for its first viewer and lets others join it.
    fn lead(self, first: Member) {
        let group = Arc::new(Group { info: Mutex::new(self.info()), joining: Mutex::default(), closed: AtomicBool::new(false) });
        GROUPS.lock().unwrap().push(group.clone());
        self.run(&group, vec![first]);
    }
}

/// A picture's size and frame rate.
type Shape = ((u32, u32), u32);
/// A picture's size and whether it carries 4:4:4, with its conversion and with this pass's frame.
type Converting = (((u32, u32), bool), Convert);
type Picture = (((u32, u32), bool), windows::Win32::Graphics::Direct3D11::ID3D11Texture2D);

/// The pointer's shape as Windows has it, and how wide the desktop is it was made for.
struct Drawn {
    shape: capture::Shape,
    name: Option<&'static str>,
    desk: u32,
}

impl Drawn {
    /// At the picture's scale: a desktop streamed smaller gets a cursor as much smaller.
    fn msg(&self, size: (u32, u32)) -> Option<ServerMsg> {
        let (png, hx, hy) = cursor::png(&self.shape, size.0 as f32 / self.desk.max(1) as f32)?;
        Some(ServerMsg::CursorShape { png: STANDARD.encode(&png), hx, hy, name: self.name.map(str::to_owned) })
    }
}

/// What a lane's viewer asked for and gets.
struct View {
    want: (u32, u32),
    base: (u32, u32),
    asked: u32,
    shape: Shape,
}

/// One encoder of a pipeline and the viewers it feeds (see [`secpar_host_core::lanes`]): its
/// bitrate, FEC, key frames and refresh sweeps follow only its own viewers' links.
struct Lane {
    enc: Encoder,
    /// The size its viewer asked for (0 x 0: the display's own), that on this display, and the
    /// picture now, which a slow encoder can make smaller.
    want: (u32, u32),
    base: (u32, u32),
    size: (u32, u32),
    /// `base` and `size` before a change whose encoder has not opened yet.
    back: Option<((u32, u32), (u32, u32))>,
    /// The frame rate its viewer asked for, what it gets, and every how many of the capture's
    /// frames that is one ([`secpar_host_core::lanes::even_rate`]).
    asked: u32,
    fps: u32,
    every: u32,
    /// Its viewers asked for the other colour.
    recoloured: bool,
    /// This lane's frames carry 4:4:4 packed; if not, why, for a viewer who asked for it.
    packed: bool,
    colour_off: Option<&'static str>,
    thin: secpar_host_core::speed::Thin,
    /// Open the encoder again (a new size, colour, or frame rate, or new settings).
    reopen: bool,
    /// Its viewers asked for new rates: they get a `stream.ready` with what they have now.
    tell: bool,
    /// The newest encoded frame shows a picture sent before.
    repeat: bool,
    members: Vec<Member>,
    /// What the encoder runs at now.
    applied: Target,
    /// Encoded units waiting for their send slot. Encoding never runs at the deadline.
    prepared: std::collections::VecDeque<super::encode::Encoded>,
    prepared_packets: Option<Arc<Vec<(Header, Vec<u8>)>>>,
    /// The last frames' capture stamp and when their encoding began and ended (0: not yet), host clock.
    times: std::collections::VecDeque<(u64, u64, u64)>,
    /// The newest capture hasn't been through this lane's encoder yet.
    pending: bool,
    /// An encoder with two frames in flight (Quick Sync without low power) holds the newest
    /// picture until the next one goes in: on a still screen a repeat pushes it out at the
    /// next slot instead of the idle repeat half a second later.
    held: bool,
    /// Frames of a refresh sweep still to send at the full rate.
    sweep_remaining: u32,
    /// Frames still encoded at the full rate after the screen stops changing. CBR spends them
    /// sharpening the last, soft-from-motion picture; at the half-second idle cadence that took
    /// seconds and the picture visibly sharpened in steps.
    settle_left: u32,
    /// When the last new picture went out. A blinking caret or a ticking clock changes the
    /// screen twice a second; each change re-armed the whole settle run, so a still desktop
    /// went on encoding about 58 repeats a second for hours (an NVENC busy half the time,
    /// 1-2 Mbps for nothing), and the first moving frames after it often took 25-37 ms.
    last_new: Option<Instant>,
    last_send: Instant,
    /// The next frame is a key frame for everyone in the lane (a viewer started or moved in).
    key_all: bool,
    fails: secpar_host_core::care::Failures,
    rates: secpar_host_core::care::Rates,
    /// The GPU's native encoder kept failing: this lane's is opened through FFmpeg from now on.
    through_ffmpeg: bool,
    /// The last picture sent that its encoder can go back to, whether the encoder was told to keep any,
    /// and how often its viewers lose frames.
    kept: secpar_host_core::care::Kept,
    keeps: bool,
    /// When [`Lane::more_room`] may next start the encoder over.
    room_from: Instant,
    losses: secpar_host_core::care::Losses,
    /// Frame ids are per lane: each viewer sees one lane's frames, in order.
    frame_id: u32,
}

/// What a video runs as, by its name in [`secpar_host_core::known`].
fn known(v: &Video, packed: bool, settings: &super::encode::Settings) -> String {
    secpar_host_core::known::format(codec_name(v.codec), v.size, packed, &settings.preset)
}

/// One lane's frame to encode.
struct Job {
    lane: usize,
    tex: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    stamp: u64,
    /// When its conversion began, host clock.
    begun: u64,
    repeat: bool,
}

impl Lane {
    fn new(Opened { enc, packed, colour_off }: Opened, members: Vec<Member>, View { want, base, asked, shape: (size, fps) }: View) -> Lane {
        let frame_id = members.iter().filter_map(|m| m.next_id).reduce(secpar_host_core::lanes::later_id).unwrap_or(0);
        let mut l = Lane {
            enc, want, base, size, back: None, asked, fps, every: 1, recoloured: false, packed, colour_off, thin: Default::default(), reopen: false, tell: false, repeat: false, members, applied: Target { kbps: 0, fec: 0, notch: 0 }, prepared: Default::default(), prepared_packets: None, times: Default::default(),
            pending: false, held: false, sweep_remaining: 0, settle_left: 0, last_new: None,
            last_send: Instant::now() - Duration::from_secs(1), key_all: false, fails: Default::default(), rates: Default::default(), through_ffmpeg: false, kept: Default::default(), keeps: false, room_from: Instant::now() + Duration::from_secs(5), losses: Default::default(), frame_id,
        };
        l.applied = l.target();
        l
    }

    /// The frame captured at `stamp` goes to the encoder; its conversion began at `begun`.
    fn making(&mut self, stamp: u64, begun: u64) {
        if self.times.len() >= 8 {
            self.times.pop_front();
        }
        self.times.push_back((stamp, begun, 0));
    }
    /// The encoder gave these out: some hold a frame until the next goes in.
    fn made_now(&mut self, outs: &[super::encode::Encoded]) {
        let now = now_us();
        for t in self.times.iter_mut().filter(|t| t.2 == 0 && outs.iter().any(|e| e.capture_us == t.0)) {
            t.2 = now;
        }
    }
    /// When the encoding of the frame captured at `stamp` began and ended.
    fn made(&self, stamp: u64) -> (u64, u64) {
        self.times.iter().rfind(|t| t.0 == stamp).map_or((0, 0), |t| (t.1, t.2))
    }

    /// Whether it takes the frame of this send slot.
    fn takes(&self, slot: u32) -> bool {
        slot.is_multiple_of(self.every)
    }

    /// The lowest bitrate and size this lane's viewers' links take, and the most FEC any asks for.
    fn target(&self) -> Target {
        combined(&self.members)
    }

    /// The rest of the stream in 4:2:0.
    fn plain(&mut self, why: &'static str) {
        (self.packed, self.colour_off, self.reopen) = (false, Some(why), true);
        self.thin.restart();
    }

    /// Full colour or 4:2:0 after its viewers asked for new rates. `colour`: they changed the colour
    /// itself; otherwise full colour that a slow encoder or a thin link took away stays off.
    fn choose_colour(&mut self, size: (u32, u32), fps: u32, no_colour: bool, colour: bool) {
        if !(colour || self.packed || (self.colour_off == Some("bitrate") && !self.thin.off())) {
            return;
        }
        let max = self.members.iter().map(|m| m.p.max_kbps).min().unwrap_or(0);
        let all = self.members.iter().all(|m| m.p.chroma444);
        let (packed, off) = full_colour_for(all, max, size, fps, no_colour);
        self.reopen |= packed != self.packed;
        (self.packed, self.colour_off) = (packed, off);
        self.thin.restart();
    }

    /// Full colour goes while this lane's link is too thin for it, see [`secpar_host_core::speed::Thin`].
    fn follow_bitrate(&mut self, kbps: u32, size: (u32, u32), fps: u32, no_colour: bool) {
        let allowed = !no_colour && can_pack(size) && self.members.iter().all(|m| m.p.chroma444);
        match self.thin.review(self.packed, allowed, kbps, size, fps, Instant::now()) {
            Some(false) => {
                crate::log::line(&format!("stream: {kbps} kbps is too little for full colour; switching to 4:2:0"));
                self.plain("bitrate");
                self.thin.changed(false);
            }
            Some(true) => {
                crate::log::line(&format!("stream: {kbps} kbps has room for full colour again; switching back"));
                (self.packed, self.colour_off, self.reopen) = (true, None, true);
                self.thin.changed(true);
            }
            None => {}
        }
    }

    /// Full colour again, after a slow encoder took it away. False for a lane that lost it otherwise.
    fn colour_after_slow(&mut self, size: (u32, u32), fps: u32) -> bool {
        let wanted = self.members.iter().all(|m| m.p.chroma444);
        if self.packed || self.colour_off != Some("encoder") || !wanted || !can_pack(size) || !secpar_host_core::bitrate::full_colour_fits(self.applied.kbps, size, fps) {
            return false;
        }
        (self.packed, self.colour_off, self.reopen) = (true, None, true);
        true
    }

    /// A new encoder in place of this one.
    fn replace(&mut self, Opened { enc, packed, colour_off }: Opened) {
        (self.enc, self.packed, self.colour_off) = (enc, packed, colour_off);
        self.reset();
    }

    /// Takes a viewer out of an encoder it shares, for one of its own.
    fn one_too_many(lanes: &mut [Lane]) -> Option<Member> {
        let shares: Vec<Vec<u32>> = lanes.iter().map(|l| l.members.iter().map(|m| m.sh.target.lock().unwrap().kbps).collect()).collect();
        let (lane, member) = secpar_host_core::lanes::split(&shares)?;
        let mut m = lanes[lane].members.remove(member);
        (m.started, m.key_asked, m.announced) = (false, false, None);
        Some(m)
    }

    /// Everybody it encodes for went silent: nothing is encoded until one is back.
    fn asleep(&self) -> bool {
        !self.members.is_empty() && self.members.iter().all(|m| m.sh.quiet.load(Ordering::Relaxed))
    }

    fn settings(&self, host: &super::encode::Settings) -> super::encode::Settings {
        super::encode::Settings { through_ffmpeg: self.through_ffmpeg, ..host.clone() }
    }

    /// Keeps the running encoder after a new one wouldn't open, with the picture it was opened for
    /// when its viewer had asked for another. False when that one no longer fits the picture's size,
    /// or a viewer can't show its colour.
    fn stay(&mut self) -> bool {
        if let Some(back) = self.back.take() {
            // What the viewer asked for stays noted (`want`), so it isn't tried again.
            (self.base, self.size) = back;
        }
        let (w, h) = self.size;
        let packed = self.enc.size == (w, h * 2);
        if !(packed || self.enc.size == (w, h)) || (packed && !self.members.iter().all(|m| m.p.chroma444)) {
            return false;
        }
        self.colour_off = if packed { None } else { self.colour_off.or(Some("encoder")) };
        self.packed = packed;
        true
    }

    /// One more viewer. It starts on this lane's next key frame, past the ids it has seen.
    fn take_in(&mut self, m: Member) {
        if let Some(id) = m.next_id {
            self.frame_id = secpar_host_core::lanes::later_id(self.frame_id, id);
            self.prepared_packets = None; // packed under the old id
        }
        self.members.push(m);
    }

    /// After a new encoder: nothing it didn't make goes out, and it starts with a key frame.
    fn reset(&mut self) {
        self.prepared.clear();
        self.prepared_packets = None;
        self.sweep_remaining = 0;
        self.held = false;
        (self.kept, self.keeps) = Default::default();
        self.key_all = true;
        self.pending = true;
    }

    /// Whether every viewer here can be healed from a kept picture.
    fn names_losses(&self) -> bool {
        self.members.iter().all(|m| m.sh.names_losses.load(Ordering::Relaxed))
    }

    /// Has the encoder keep pictures to go back to while its viewers lose frames often, where it heals
    /// losses in no other way. True when it has to start over for that now; to stop, it waits for the
    /// next change of bitrate.
    fn keep_pictures(&mut self, now: Instant) -> bool {
        for m in &self.members {
            for _ in 0..m.sh.losses.swap(0, Ordering::Relaxed).min(2) {
                self.losses.lost(now);
            }
        }
        let want = self.losses.often(now) && self.names_losses();
        if want == self.keeps || !self.enc.keep(want) {
            return false;
        }
        self.keeps = want;
        if want {
            crate::log::line("stream: frames get lost; keeping a picture every second to repair them from");
        }
        want
    }

    /// Whether to start the encoder over with more room for hard pictures, as every viewer is close by.
    fn more_room(&mut self, now: Instant) -> bool {
        let near = self.members.iter().all(|m| m.sh.near.load(Ordering::Relaxed));
        if !self.enc.roomy(near) || now < self.room_from {
            return false;
        }
        self.room_from = now + Duration::from_secs(60);
        true
    }

    /// What clients are told about the next frame to send.
    fn label(&mut self) {
        if !self.keeps {
            return;
        }
        let names = self.names_losses();
        let (kept, id) = (self.kept, self.frame_id);
        if let Some(e) = self.prepared.front_mut() {
            e.refresh = names;
            e.back = kept.back(id, e.mark);
        }
    }

    /// Whether the encoder can heal this loss from the picture it keeps: one its viewers have.
    fn goes_back(&mut self, lost: Option<u32>) -> bool {
        let can = self.keeps && self.kept.heals(self.enc.kept(), lost);
        if can {
            self.enc.go_back();
        }
        can
    }

    /// Whether this frame must be a key frame. A loss heals with a refresh sweep where the
    /// encoder can start one.
    fn take_key(&mut self, fps: u32) -> bool {
        let (join, asked, lost) = take_key(&self.members, &mut self.key_all);
        let back = !join && asked && self.goes_back(lost);
        let force = join || (asked && !back && !self.enc.recover());
        if force {
            self.sweep_remaining = 0;
        } else if back {
            self.sweep_remaining = 3; // it is one frame, which may come out with the next ones
        } else if asked {
            self.sweep_remaining = (fps / 2).max(10);
        }
        force
    }

    /// Takes in another lane's viewers (its encoder closes). They start again on this lane's next
    /// key frame, with ids past the ones they had.
    fn absorb(&mut self, other: Lane) {
        self.frame_id = secpar_host_core::lanes::later_id(self.frame_id, other.frame_id);
        for mut m in other.members {
            (m.started, m.key_asked) = (false, false);
            self.members.push(m);
        }
        self.prepared.clear();
        self.prepared_packets = None;
        self.key_all = true;
        self.pending = true;
    }
}

/// Packets of one frame, when its sending should finish, and when its encoding began and ended
/// (host clock, µs).
type Outgoing = (Arc<Vec<(Header, Vec<u8>)>>, Instant, (u64, u64));

/// A pointer that moved is sent at once. One at rest goes out again every half second: a lost last
/// packet left it in the wrong place, or shown after a program hid it, until it moved again.
fn pointer_due(last: Option<((i32, i32, bool), Instant)>, c: (i32, i32, bool), now: Instant) -> bool {
    last.is_none_or(|(was, at)| was != c || now.saturating_duration_since(at) >= Duration::from_millis(500))
}

/// One viewer of a pipeline: its own socket, keys, address and messages, fed by the shared encoder.
struct Member {
    sh: Arc<Shared>,
    p: Params,
    notify: Notify,
    ready: ReadyInfo,
    /// To this viewer's sending thread, which paces the packets out.
    out: std::sync::mpsc::SyncSender<Outgoing>,
    /// What its last `stream.ready` said; None when it needs a new one.
    announced: Option<(Codec, (u32, u32), bool, u32)>,
    /// Frames go out from the first key frame on: a viewer that joins mid-stream can't decode before it.
    started: bool,
    key_asked: bool,
    /// The pointer it was last sent, and when.
    cursor: Option<((i32, i32, bool), Instant)>,
    /// It asked for new rates and its bitrate cap hasn't been passed on yet.
    asked: bool,
    /// The frame id after the last one it was sent. Clients drop older ids, so a pipeline or lane
    /// it moves to goes on from here.
    next_id: Option<u32>,
    /// A frame found no room in its queue: what follows can't be shown before a key frame.
    behind: bool,
}

impl Member {
    /// Whether to ask for the key frame it waits for: once there is room to send one.
    fn catches_up(&self) -> bool {
        self.behind && self.sh.waiting.load(Ordering::Relaxed) <= 1 && self.sh.key_due()
    }

    /// Still watching. Checked before every frame: a friend never follows the owner onto the lock screen.
    fn keep(&self) -> bool {
        if self.sh.stopped() {
            return false;
        }
        if let Some(g) = &self.p.gate {
            if crate::win::desk::locked_or_unknown() {
                g.close_because("locked");
            }
            if !g.view() {
                self.sh.stop.store(true, Ordering::Relaxed);
                return false;
            }
        }
        true
    }

    fn pointer(&mut self, c: (i32, i32, bool)) {
        let now = Instant::now();
        if pointer_due(self.cursor, c, now) && self.sh.send(hdr(Type::Cursor, 0), &cursor::packet(c.0, c.1, c.2)) {
            self.cursor = Some((c, now));
        }
    }

    fn deliver(&mut self, packets: &Arc<Vec<(Header, Vec<u8>)>>, due: Instant, made: (u64, u64), id: u32, key: bool) {
        // One that went silent takes no turn in the sending order; it comes back with a key frame.
        self.started &= !self.sh.quiet.load(Ordering::Relaxed);
        if self.sh.peer().is_none() || self.sh.quiet.load(Ordering::Relaxed) || !(self.started || key) {
            return;
        }
        if self.behind && !key {
            return;
        }
        self.started = true;
        self.next_id = Some(id.wrapping_add(1));
        self.sh.waiting.fetch_add(1, Ordering::Relaxed);
        let sent = self.out.try_send((packets.clone(), due, made));
        if sent.is_err() {
            self.sh.waiting.fetch_sub(1, Ordering::Relaxed);
        }
        self.behind = matches!(sent, Err(std::sync::mpsc::TrySendError::Full(_)));
    }
}

/// What the shared encoder runs at: the lowest bitrate and size any viewer's link takes, and the
/// most FEC any asks for.
fn combined(members: &[Member]) -> Target {
    // One that went silent holds nobody down.
    let awake = |m: &&Member| !m.sh.quiet.load(Ordering::Relaxed);
    let first = members.iter().find(awake).unwrap_or(&members[0]);
    let mut t = *first.sh.target.lock().unwrap();
    for m in members.iter().filter(awake) {
        let o = *m.sh.target.lock().unwrap();
        t.kbps = t.kbps.min(o.kbps);
        t.notch = t.notch.max(o.notch);
        t.fec = t.fec.max(o.fec);
    }
    t
}

/// A key frame when any viewer asked for one.
/// (a key frame is needed: a viewer joined or asked for one; a viewer lost a frame that a refresh
/// sweep can heal; the oldest frame lost, if each of those said which).
fn take_key(members: &[Member], all: &mut bool) -> (bool, bool, Option<u32>) {
    let (mut key, mut sweep) = (std::mem::take(all), false);
    let (mut lost, mut unknown) = (None::<u32>, false);
    for m in members {
        key |= m.sh.idr.swap(false, Ordering::Relaxed);
        let asked = m.sh.sweep.swap(false, Ordering::Acquire);
        sweep |= asked;
        match m.sh.lost.lock().unwrap().take() {
            Some(id) => lost = Some(lost.map_or(id, |old| if newer(old, id) { id } else { old })),
            None => unknown |= asked,
        }
    }
    (key, sweep, lost.filter(|_| !unknown))
}

/// Viewers of one display share its capture and one encoder: a Windows laptop's Quick Sync ran two 60 fps
/// encodes but not three. Viewers joining wait in `joining` for the video thread.
struct Group {
    info: Mutex<GroupInfo>,
    joining: Mutex<Vec<Member>>,
    closed: AtomicBool,
}

#[derive(Clone)]
struct GroupInfo {
    shown: String,
    codec: Codec,
    /// Full colour was refused or too slow here.
    no_colour: bool,
    fps: u32,
    /// The display's size; None when one picture is for everybody.
    desk: Option<(u32, u32)>,
    picture: (u32, u32),
    /// What holds the picture back ([`Video::limit`]).
    limit: Option<&'static str>,
}

static GROUPS: Mutex<Vec<Arc<Group>>> = Mutex::new(Vec::new());

impl GroupInfo {
    /// A viewer can watch this pipeline: same display and a codec it decodes. Colour is per
    /// viewer (see [`Lane::packed`]).
    fn fits(&self, p: &Params, shown: Option<&str>) -> bool {
        shown == Some(self.shown.as_str())
            && p.codecs.iter().filter_map(|c| parse_codec(c)).any(|c| c == self.codec)
    }
}

impl Group {
    /// Hands the viewer back when the pipeline closed in the meantime.
    fn add(&self, m: Member) -> Result<(), Member> {
        let mut joining = self.joining.lock().unwrap();
        if self.closed.load(Ordering::Relaxed) {
            return Err(m);
        }
        joining.push(m);
        Ok(())
    }

    /// Takes the pipeline off the list. Without `force`, only while nobody is joining.
    fn close(&self, force: bool) -> bool {
        let mut groups = GROUPS.lock().unwrap();
        let mut joining = self.joining.lock().unwrap();
        if !force && !joining.is_empty() {
            return false;
        }
        self.closed.store(true, Ordering::Relaxed);
        groups.retain(|g| !std::ptr::eq(g.as_ref(), self));
        for m in joining.drain(..) {
            m.sh.stop.store(true, Ordering::Relaxed);
        }
        true
    }
}

/// The display a stream of `display` captures (empty or unknown: the primary one).
fn shown_for(display: &str) -> Option<String> {
    let all = capture::displays();
    all.iter().find(|d| !display.is_empty() && d.id == display).or_else(|| all.iter().find(|d| d.primary)).map(|d| d.id.clone())
}

/// The open pipeline a viewer with these parameters can join.
fn find_group(p: &Params) -> Option<(Arc<Group>, GroupInfo)> {
    let shown = shown_for(&p.display);
    let groups = GROUPS.lock().unwrap();
    groups.iter().find_map(|g| {
        let info = g.info.lock().unwrap().clone();
        (!g.closed.load(Ordering::Relaxed) && info.fits(p, shown.as_deref())).then(|| (g.clone(), info))
    })
}

/// Puts a viewer into the pipeline already streaming its display, or starts one for it.
fn place(m: Member) {
    let m = match find_group(&m.p) {
        Some((g, _)) => match g.add(m) {
            Ok(()) => return,
            Err(m) => m,
        },
        None => m,
    };
    std::thread::spawn(move || {
        let _com = Com::init();
        let _prio = Realtime::enter();
        let kbps = m.sh.target.lock().unwrap().kbps;
        match Video::open(&m.p, kbps, true) {
            Ok(v) => v.lead(m),
            Err(e) => {
                crate::log::line(&format!("stream: no pipeline for {}: {e:?}", m.p.display));
                m.sh.stop.store(true, Ordering::Relaxed);
            }
        }
    });
}

/// Ten seconds of the video thread in one log line: where a host short of frames loses them
/// (capture, conversion, encoding), without the frame-timing build.
struct Pace {
    since: Instant,
    captured: u32,
    sent: u32,
    repeats: u32,
    /// Frames whose encoding took longer than a frame: each misses its slot (a doubled frame).
    late: u32,
    /// The slowest of those: how long, its stages, a repeat or not, and how long the screen had
    /// been still before it.
    slowest: Option<(Duration, Option<[u64; 6]>, bool, Option<Duration>)>,
    convert: Spread,
    encode: Spread,
    /// Encoders running (one per lane).
    lanes: usize,
    /// Key frames forced (a viewer started, asked for one, or lost a frame a sweep can't heal).
    keys: u32,
}

#[derive(Default)]
struct Spread {
    n: u32,
    total: Duration,
    max: Duration,
}

impl Spread {
    fn add(&mut self, d: Duration) {
        self.n += 1;
        self.total += d;
        self.max = self.max.max(d);
    }
    fn text(&self) -> String {
        let avg = if self.n == 0 { 0. } else { self.total.as_secs_f64() * 1000. / self.n as f64 };
        format!("{avg:.1} ms avg, {:.1} max", self.max.as_secs_f64() * 1000.)
    }
}

impl Pace {
    /// Keeps the slowest encode that missed its slot.
    fn slow(&mut self, took: Duration, interval: Duration, stages: Option<[u64; 6]>, repeat: bool, last_new: Option<Instant>) {
        if took > interval && self.slowest.is_none_or(|(t, ..)| took > t) {
            self.slowest = Some((took, stages, repeat, last_new.map(|at| at.elapsed())));
        }
    }
    fn new() -> Self {
        Pace { since: Instant::now(), captured: 0, sent: 0, repeats: 0, late: 0, slowest: None, convert: Spread::default(), encode: Spread::default(), lanes: 1, keys: 0 }
    }
    fn maybe_log(&mut self) {
        let secs = self.since.elapsed().as_secs_f64();
        if secs < 10. {
            return;
        }
        crate::log::line(&format!(
            "stream: per second {:.0} captured, {:.0} sent ({:.0} repeats); convert {}; encode {} ({} too slow for their slot); {} key frames{}",
            self.captured as f64 / secs, self.sent as f64 / secs, self.repeats as f64 / secs, self.convert.text(), self.encode.text(), self.late, self.keys,
            if self.lanes > 1 { format!("; {} encoders", self.lanes) } else { String::new() }
        ));
        if let Some((took, stages, repeat, still)) = self.slowest {
            let parts = stages.map_or(String::new(), |s| format!(": map {}, submit {}, GPU {}, lock {}, copy {}, unmap {} µs", s[0], s[1], s[2], s[3], s[4], s[5]));
            let still = still.map_or("first picture".to_string(), |d| format!("{} ms after the last new picture", d.as_millis()));
            crate::log::line(&format!("stream: slowest encode {:.1} ms ({}, {}){parts}", took.as_secs_f64() * 1000., if repeat { "repeat" } else { "new picture" }, still));
        }
        let lanes = self.lanes;
        *self = Pace::new();
        self.lanes = lanes;
    }
}

/// How long before its send deadline a picture is taken: time to convert and encode it, then
/// the 3 ms its packets are spread over (video_packet_schedule). It was a fixed 10 ms, so a
/// picture an NVENC encodes in 3-4 ms sat ready for 3 ms or more of every frame, which a viewer
/// a long way off felt on top of the network. It now follows the slowest recent encodes (the
/// 98th percentile over two seconds), never under 5 ms and never over the old 10 ms. Packets
/// spread over less than 3 ms take that much off both.
struct Budget {
    cap: Duration,
    current: Duration,
    /// What the packets are spread over.
    spread: Duration,
    recent: std::collections::VecDeque<Duration>,
    reviewed: Instant,
    /// What the last review saw as the slowest work.
    worst: Duration,
}

impl Budget {
    /// The least time for work, beside the spread.
    const FLOOR: Duration = Duration::from_millis(2);
    /// Room for a slower frame than any recent one.
    const MARGIN: Duration = Duration::from_micros(1_500);
    const WINDOW: usize = 120;
    const EVERY: Duration = Duration::from_secs(2);

    fn new(interval: Duration) -> Budget {
        let cap = interval.min(Duration::from_millis(10));
        Budget { cap, current: cap, spread: Duration::from_millis(secpar_host_core::spread::FULL as u64), recent: Default::default(), reviewed: Instant::now(), worst: Duration::ZERO }
    }

    /// Converting and encoding one new picture took `d`.
    fn add(&mut self, d: Duration) {
        if self.recent.len() == Self::WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(d);
    }

    /// The packets are spread over `ms` from now on. A longer spread needs its time at once, so
    /// it comes back as a new budget; a shorter one waits for the next review.
    fn spread(&mut self, ms: u8) -> Option<Duration> {
        let (old, new) = (self.spread, Duration::from_millis(ms as u64));
        self.spread = new;
        let want = (self.current + new.checked_sub(old)?).min(self.cap);
        (want > self.current).then(|| { self.current = want; want })
    }

    /// A new budget, when the recent work calls for one at least 1 ms away. A slower stretch
    /// raises it at the next review; a faster one lowers it only after a full window.
    fn review(&mut self, now: Instant) -> Option<Duration> {
        if now.duration_since(self.reviewed) < Self::EVERY || self.recent.len() < Self::WINDOW / 2 {
            return None;
        }
        self.reviewed = now;
        let mut sorted: Vec<Duration> = self.recent.iter().copied().collect();
        sorted.sort_unstable();
        self.worst = sorted[(sorted.len() - 1) * 98 / 100];
        let want = (self.worst + self.spread + Self::MARGIN).clamp((self.spread + Self::FLOOR).min(self.cap), self.cap);
        // Whole half milliseconds, so the slots don't move on noise.
        let want = Duration::from_micros(want.as_micros().div_ceil(500) as u64 * 500).min(self.cap);
        let lower = want < self.current;
        if lower && self.recent.len() < Self::WINDOW {
            return None;
        }
        let apart = if lower { self.current - want } else { want - self.current };
        if apart < Duration::from_millis(1) {
            return None;
        }
        self.current = want;
        Some(want)
    }
}

/// Frame-pacing scheduling for the video thread: a 1 ms system timer so
/// sleeps land on the frame deadline (the default tick is 15.6 ms), and the "Games" MMCSS class
/// so a busy desktop doesn't delay capture and encode.
struct Realtime(Option<usize>);

impl Realtime {
    fn enter() -> Realtime {
        use windows::core::w;
        use windows::Win32::Media::timeBeginPeriod;
        use windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let mut task = 0u32;
        // SAFETY: plain calls with a valid out pointer; undone in Drop.
        unsafe {
            timeBeginPeriod(1);
            let h = AvSetMmThreadCharacteristicsW(w!("Games"), &mut task).ok();
            Realtime(h.map(|h| h.0 as usize))
        }
    }
}

impl Drop for Realtime {
    fn drop(&mut self) {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Media::timeEndPeriod;
        use windows::Win32::System::Threading::AvRevertMmThreadCharacteristics;
        // SAFETY: balances the calls in enter.
        unsafe {
            if let Some(h) = self.0.take() {
                let _ = AvRevertMmThreadCharacteristics(HANDLE(h as *mut _));
            }
            timeEndPeriod(1);
        }
    }
}

/// `stream.ready` candidates: LAN addresses, the UPnP-mapped public one, the STUN-reflexive one.
fn host_cands(lan: &[String], port: u16, public: Option<IpAddr>, reflexive: Option<SocketAddr>) -> Vec<String> {
    link::host_cands(lan, port, STREAM_PORT, public, reflexive) // UPnP maps only the fixed port
}

static ACTIVE: OnceLock<Arc<secpar_host_core::limits::StreamSlots>> = OnceLock::new();

/// A streaming slot. The stream this device just ended gives its slot back once its video thread
/// has noticed, so a full house is looked at again for up to `most`.
fn free_slot(slots: &Arc<secpar_host_core::limits::StreamSlots>, most: Duration) -> Option<secpar_host_core::limits::StreamPermit> {
    let (begun, mut asked) = (Instant::now(), false);
    loop {
        let permit = slots.try_acquire();
        if permit.is_some() || begun.elapsed() >= most {
            return permit;
        }
        if !asked {
            asked = secpar_host_core::guest_policy::give_up_a_kept_stream();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub struct StreamSession {
    sh: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
    rect: crate::input::Rect,
    /// The games frame rate cap this stream holds (Host setting, win::framecap): lifted once
    /// the stream has stopped.
    cap: Option<crate::win::framecap::Hold>,
}

impl StreamSession {
    /// Stops this stream from elsewhere: another session of the same device starting its own
    /// stream. True when it was still running.
    pub fn ender(&self) -> impl Fn() -> bool + Send + 'static {
        let sh = Arc::downgrade(&self.sh);
        move || {
            sh.upgrade().is_some_and(|sh| {
                let running = !sh.stop.swap(true, Ordering::Relaxed);
                if running {
                    sh.send(hdr(Type::Bye, 0), &[]);
                }
                running
            })
        }
    }

    /// Opens capture and the encoder, binds the UDP socket on `bind` and starts streaming as
    /// soon as the phone's first PROBE arrives. Err is the `stream.error` to send.
    #[allow(clippy::result_large_err)] // once per stream start
    pub fn start(p: Params, bind: IpAddr, notify: Notify, mut input: InputSink) -> Result<(ServerMsg, StreamSession), ServerMsg> {
        let err = |code: &str, msg: &str| ServerMsg::StreamError { code: code.into(), msg: msg.into() };
        let permit = free_slot(ACTIVE.get_or_init(Default::default), Duration::from_secs(1))
            .ok_or_else(|| err("connection_limit", secpar_host_core::limits::LIMIT_MESSAGE))?;
        // The fixed port only matters when UPnP mapped it (access from anywhere). Otherwise a fresh
        // port per stream: a relay keeps a killed run's allocation for its address pair (437).
        let fixed = if p.public.is_some() { STREAM_PORT } else { 0 };
        let sock = UdpSocket::bind((bind, fixed))
            .or_else(|_| UdpSocket::bind((bind, 0)))
            .map_err(|e| err("capture_failed", &e.to_string()))?;
        secpar_network::big_receive_buffer(&sock);
        let port = sock.local_addr().map_err(|e| err("capture_failed", &e.to_string()))?.port();
        let key: [u8; 32] = crate::store::random();
        let session = u32::from_be_bytes(crate::store::random());
        let mut shared = Shared::new(sock, &key, session, Bitrate::new(p.max_kbps, 0).target());
        shared._stream_slot = Some(permit);
        shared.mic = Some((p.mic.clone(), p.gate.clone()));
        shared.cam = Some((p.cam.clone(), p.gate.clone()));
        shared.files = Some(yielding::Stream::open(&p.device));
        let sh = Arc::new(shared);
        let asked = Instant::now();
        if !bind.is_loopback() {
            let to = notify.clone();
            sh.ask_public(p.late_cands.then(|| -> Box<dyn Fn(SocketAddr) + Send + Sync> {
                Box::new(move |a| {
                    crate::log::line(&format!("stream: public address {a} after {} ms", asked.elapsed().as_millis()));
                    to(ServerMsg::StreamCand { c: a.to_string(), public: true, session: Some(session), relays: vec![] });
                })
            }));
        }

        // A display already streaming to another viewer: join its pipeline. Otherwise a video
        // thread opens one, reports the codec and size it got, then waits for its first viewer.
        let join = find_group(&p);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let (first_tx, first_rx) = std::sync::mpsc::sync_channel::<Member>(1);
        if join.is_none() {
            let vp = p.clone();
            let kbps = sh.target.lock().unwrap().kbps;
            std::thread::spawn(move || {
                let _com = Com::init();
                let _prio = Realtime::enter();
                static GPU_PRIORITY: std::sync::Once = std::sync::Once::new();
                GPU_PRIORITY.call_once(|| crate::log::line(&crate::win::gpu_priority::raise()));
                match Video::open(&vp, kbps, true) {
                    Ok(v) => {
                        let colour = v.first.as_ref().map_or((false, None), |o| (o.packed, o.colour_off));
                        let _ = tx.send(Ok((v.info(), colour)));
                        if let Ok(m) = first_rx.recv() {
                            v.lead(m);
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                    }
                }
            });
        }
        // While the encoder opens: this socket's public address, for the phone to punch towards. One
        // that isn't here by then follows `stream.ready`; a client that can't take it later waits.
        let mut opened = join.as_ref().map(|(_, info)| {
            // What its own encoder will carry; the video thread says so if it turns out otherwise.
            let mut info = info.clone();
            if let Some(desk) = info.desk {
                info.picture = fit(desk, (p.w, p.h));
                info.fps = secpar_host_core::lanes::even_rate(info.fps.max(p.fps.clamp(1, 120)), p.fps).0;
            }
            let colour = full_colour_for(p.chroma444, p.max_kbps, info.picture, info.fps, info.no_colour);
            Ok((info, colour))
        });
        let mut reflexive = None;
        let crashed = || err("capture_failed", "video pipeline crashed");
        let (info, (packed, colour_off)) = loop {
            if opened.is_none() {
                opened = match rx.try_recv() {
                    Ok(r) => Some(r),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err(crashed())),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                };
            }
            let looking = reflexive.is_none() && sh.asking.get().is_some();
            match opened.take() {
                Some(Err(e)) => return Err(e),
                Some(Ok(r)) if !looking || p.late_cands || asked.elapsed() >= PUBLIC_WAIT => break r,
                still => opened = still,
            }
            if looking {
                reflexive = sh.answered(Duration::from_millis(5));
            } else if opened.is_none() {
                opened = Some(rx.recv().unwrap_or_else(|_| Err(crashed())));
            }
        };
        let lan = crate::commands::rank_ips(crate::win::sys::adapters().0);
        let cands = host_cands(&lan, port, p.public, reflexive);
        let ready = ReadyInfo { codec: info.codec, fps: info.fps, port, session, key: STANDARD.encode(key), cands };
        let (w, h) = info.picture;
        let shared = if join.is_some() { " (shared encoder)" } else { "" };
        let colour = match (packed, p.chroma444) { (true, _) => " full colour", (false, true) => " 4:2:0 (full colour asked)", _ => "" };
        crate::log::line(&format!("stream: ready {:?} {w}x{h}{colour} on {port}{shared}, host cands {:?}, phone cands {:?}", info.codec, ready.cands, p.cands));
        // Its own thread paces this viewer's packets out, so a slow one never holds up the others.
        let (out, out_rx) = std::sync::mpsc::sync_channel::<Outgoing>(3);
        let member = Member { sh: sh.clone(), p: p.clone(), notify: notify.clone(), ready: ready.clone(), out, announced: Some((info.codec, info.picture, packed, info.fps)), started: false, key_asked: false, cursor: None, asked: false, next_id: None, behind: false };
        match join {
            Some((g, _)) => {
                if let Err(m) = g.add(member) {
                    place(m);
                }
            }
            None => {
                let _ = first_tx.send(member);
            }
        }
        sh.punch(p.cands.iter().copied());
        // step-down notches follow the size actually streamed
        // No resolution notches: the controller adapts bitrate and FEC only, so the picture never
        // drops to a smaller size on its own (owner, 2026-12-04).
        let mut br = Bitrate::new(p.max_kbps, 0);
        br.remember(&p.device);
        if packed {
            br.start_at(secpar_host_core::bitrate::full_colour_kbps(info.picture, info.fps));
            *sh.target.lock().unwrap() = br.target();
        }
        let ssh = sh.clone();
        // The sender and the control thread (NACKs, reports, key requests) get the video thread's
        // scheduling too: on a busy host (a build on all cores) they were starved, packets went out
        // in late bursts and a Wi-Fi client lost them.
        let sender = std::thread::spawn(move || {
            let _prio = Realtime::enter();
            while let Ok((packets, due, (encode, encoded))) = out_rx.recv() {
                ssh.send_paced_at(&packets, due);
                ssh.waiting.fetch_sub(1, Ordering::Relaxed);
                if let Some(fh) = packets.first().filter(|(h, _)| h.typ == Type::Video && h.frag == 0).and_then(|(_, p)| FrameHeader::decode(p)) {
                    let sent = now_us();
                    ssh.host_delay.lock().unwrap().add(fh.capture_us, sent);
                    ssh.times.lock().unwrap().add(fh.capture_us, encode, encoded, sent);
                }
            }
        });
        let mut threads = vec![sender];
        let csh = sh.clone();
        threads.push(std::thread::spawn(move || {
            let _prio = Realtime::enter();
            control(&csh, &mut input, &mut br, TIMEOUT)
        }));
        if p.audio && p.gate.as_ref().is_none_or(|g| g.has("audio")) {
            let ash = sh.clone();
            threads.push(std::thread::spawn(move || {
                let _prio = Realtime::enter();
                let sound = SOUND.join(|feed| {
                    std::thread::spawn(move || {
                        let _com = Com::init();
                        audio::run(audio::Wasapi::open, feed.stop(), |opus, us| feed.send(opus, us));
                    });
                });
                let _ = sound.play(&ash.stop, &ash.muted, &ash.twice, |n, packet, before| {
                    let (flags, packet) = secpar_stream::sound::packet(packet, before);
                    ash.send(Header { flags, ..hdr(Type::Audio, n) }, &packet)
                });
            }));
        }
        Ok((ready.msg(info.picture, packed, colour_off.filter(|_| p.chroma444), info.limit), StreamSession { sh, threads, rect: p.rect.clone(), cap: None }))
    }

    /// A phone candidate from `stream.cand`: punch towards it too, restarting the window.
    pub fn add_cand(&self, a: SocketAddr) {
        self.sh.add_cand(a);
    }

    /// The phone's public address, sent after `stream.start`.
    pub fn add_public(&self, a: SocketAddr) {
        self.sh.add_public(a);
    }

    pub fn meet_over_six(&self, a: SocketAddr, tell: impl FnOnce(SocketAddr)) {
        self.sh.meet_over_six(a, tell);
    }

    pub fn shared(&self) -> Arc<Shared> {
        self.sh.clone()
    }

    /// `stream.display`: switch to another display without restarting the stream.
    pub fn switch_display(&self, id: String) {
        *self.sh.switch.lock().unwrap() = Some(id);
    }

    /// `stream.size`: change the stream's size without restarting it.
    pub fn resize(&self, w: u32, h: u32) {
        *self.sh.resize.lock().unwrap() = Some((w.min(7680), h.min(4320)));
    }

    /// `stream.rate`: a new frame rate, bitrate cap and colour without restarting the stream.
    pub fn set_rate(&self, r: Rate) {
        *self.sh.rate.lock().unwrap() = Some(r);
    }

    pub fn alive(&self) -> bool {
        !self.sh.stopped()
    }

    /// Keeps games capped at this stream's frame rate while it runs.
    pub fn cap_games(&mut self, fps: u32) {
        self.cap = Some(crate::win::framecap::hold(fps));
    }
}

impl Drop for StreamSession {
    fn drop(&mut self) {
        self.sh.stop.store(true, Ordering::Relaxed);
        self.sh.send(hdr(Type::Bye, 0), &[]);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        *self.rect.lock().unwrap() = None;
        self.cap = None;
    }
}

#[cfg(test)]
mod tests;
