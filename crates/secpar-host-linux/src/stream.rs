//! Owner-authenticated PRS media transport; one Linux stream at a time.
use crate::{
    capture::{Capture, VideoOptions},
    input::{pack_size, Input},
    now_us,
    pointer::CursorMode,
    portal::Portal,
    store::random,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use secpar_host_core::{
    agent::Outbox,
    bitrate::Bitrate,
    proto::{ClientMsg, ServerMsg},
    Display,
};
use secpar_network::{link::Link, reach::Mapping, stun, yielding};
use secpar_stream::{
    frame::{packetize, Codec, FrameHeader},
    Crypt, Dir, Header, Type,
};
use std::{
    collections::HashSet,
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

mod busy;
mod cursor;
mod group;

/// REPORT plaintext: (lossPermille, rttMs), as the Windows host reads it.
/// (loss ‰, RTT ms, frame queueing delay ms: bytes 12-13, zero from clients before 4.2.0-r22).
/// (loss ‰, rtt ms, queue ms, packets the report covers; 0 from clients that don't count them).
fn parse_report(p: &[u8]) -> Option<(u16, u16, u16, u16)> {
    (p.len() >= 16).then(|| (u16::from_be_bytes([p[4], p[5]]), u16::from_be_bytes([p[10], p[11]]), u16::from_be_bytes([p[12], p[13]]), u16::from_be_bytes([p[14], p[15]])))
}
fn header(typ: Type, frame_id: u32) -> Header {
    Header {
        typ,
        frame_id,
        flags: 0,
        k: 0,
        seq: 0,
        frag: 0,
        count: 0,
    }
}
struct Shared {
    socket: UdpSocket,
    crypt: Crypt,
    peer: Mutex<Option<SocketAddr>>,
    seq: AtomicU32,
    stop: AtomicBool,
    idr: AtomicBool,
    /// The first frame it misses, for a repair from an older picture, and whether it knows those.
    lost: Mutex<Option<u32>>,
    names_losses: AtomicBool,
    /// The last key frame asked for on this viewer's behalf, and its round trip, which spaces them.
    last_key: Mutex<Option<Instant>>,
    rtt_ms: AtomicU32,
    /// Frames its sending thread has yet to finish.
    waiting: AtomicU32,
    /// Bitrate the client's reports allow, kbps; the video thread applies it to the encoder.
    kbps: AtomicU32,
    /// FEC (% parity) the client's reports and resends call for; the video thread packs with it.
    fec: AtomicU8,
    /// From the video thread to the receive thread, which owns the bitrate: a new cap, and the
    /// bitrate to go up to at once (full colour needs it; 0: none).
    limit: Mutex<Option<(u32, u32)>>,
    /// Phone candidates, punching window and our TURN allocation (shared with every host).
    link: Arc<Link>,
    /// Sealed video packets of the last frames, sent again when the client asks (`Type::Nack`).
    history: Mutex<secpar_stream::nack::History>,
    /// This host's own encode-and-send delay, taken off the client's queueing reports.
    host_delay: Mutex<secpar_host_core::bitrate::HostDelay>,
    /// How long frames take through this computer, for the client's stats.
    times: Mutex<secpar_stream::delay::HostTimes>,
    /// The client isn't playing the sound, by its last report.
    muted: AtomicBool,
    /// Nothing heard for [`QUIET`]: only probes go out.
    quiet: AtomicBool,
    /// When the device last said its held keys are still down, by [`now_us`].
    heard: AtomicU64,
    /// The client lost packets lately and wants its sound twice, by its last report.
    twice: AtomicBool,
    /// How long this viewer's packets are spread over.
    spread: secpar_host_core::spread::Spread,
    /// Its frames' turns on the upload link, and the time between two frames, µs.
    turn: secpar_host_core::turns::Turn,
    every: AtomicU32,
    /// Asks for this socket's public address; whoever reads the socket finds the answer.
    query: Arc<stun::Query>,
    /// File transfers make way for this stream.
    files: yielding::Stream,
}
/// The computer's sound, captured once for every viewer.
static SOUND: secpar_host_core::sound::Hub = secpar_host_core::sound::Hub::new();
/// How long a new candidate keeps the punching going (docs/remote-protocol.md).
const PUNCH_FOR: Duration = Duration::from_secs(10);
/// Credentials for a TURN relay of our own (`/v1/turn?role=host`); None when this host has no relay access.
pub type RelayProvider = Arc<dyn Fn() -> Option<secpar_host_core::relay::TurnServer> + Send + Sync>;
/// Silence that ends a stream: long enough for a device that changes networks to connect again and
/// say where it is now.
const TIMEOUT: Duration = Duration::from_secs(12);
/// Silence after which the picture and sound wait for the device instead of filling the line.
const QUIET: Duration = Duration::from_secs(5);
/// Without word from the device for this long, the key it holds is let go until there is some. Less
/// than any desktop waits before it repeats a key, so a tap with a late release types one letter.
const HEARD: Duration = Duration::from_millis(400);
/// The older of two frame ids, which go round.
fn older(a: Option<u32>, b: u32) -> u32 {
    a.filter(|&a| secpar_host_core::lanes::later_id(a, b) == b).unwrap_or(b)
}
/// A client asks for a repair at most every 250 ms, and a retry may come a little early.
const REPAIR_EVERY: Duration = Duration::from_millis(125);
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
        *lost = Some(older(*lost, id));
    }
    fn send(&self, mut h: Header, plain: &[u8]) {
        if matches!(h.typ, Type::Video | Type::Fec | Type::Audio) && self.quiet.load(Ordering::Relaxed) {
            return;
        }
        let peer = *self.peer.lock().unwrap();
        if let Some(peer) = peer {
            h.seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let pkt = self.crypt.seal(Dir::HostToPhone, &h, plain);
            if matches!(h.typ, Type::Video | Type::Fec) {
                self.history.lock().unwrap().record(h.frame_id, h.frag, h.count, &pkt);
            }
            // through a relay at most RELAY_PPS packets a second, like every host
            self.link.throttle(&peer);
            self.link.transmit(&self.socket, peer, &pkt);
        }
    }
    /// The public address, if its answer is on the socket already or comes within `most`. Only
    /// before the receive thread reads the socket.
    fn answered(&self, most: Duration) -> Option<SocketAddr> {
        let (until, mut buf) = (Instant::now() + most, [0u8; 2048]);
        loop {
            let _ = self.socket.set_read_timeout(Some(until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))));
            match self.socket.recv_from(&mut buf) {
                Ok((n, _)) => if let Some(a) = self.query.on_packet(&buf[..n]) { return Some(a) },
                Err(_) if Instant::now() >= until => return None,
                Err(_) => {}
            }
        }
    }
    /// Sends the packets a client lost again, as they were sealed the first time.
    /// False when it has nothing of that frame, or they `may` not go out now.
    fn resend(&self, frame_id: u32, frags: &[u16], may: impl FnOnce(usize) -> bool) -> bool {
        let Some(peer) = *self.peer.lock().unwrap() else { return true };
        let pkts = self.history.lock().unwrap().take(frame_id, frags);
        if pkts.is_empty() || !may(pkts.iter().map(Vec::len).sum()) {
            return false;
        }
        self.link.resend(&self.socket, peer, pkts);
        true
    }
    /// A path-test PROBE's answer, to where it came from and marked the same way.
    fn probe_reply_to(&self, to: SocketAddr, echo: &[u8], relayed: bool) {
        let mut h = header(Type::Probe, 0);
        h.flags = secpar_stream::header::PATH_TEST;
        h.seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut reply = [0u8; 16];
        reply[..8].copy_from_slice(&now_us().to_be_bytes());
        reply[8..].copy_from_slice(echo);
        let pkt = self.crypt.seal(Dir::HostToPhone, &h, &reply);
        self.link.answer(&self.socket, to, &pkt, relayed);
    }
    fn probe_to(&self, peer: SocketAddr) {
        let mut h = header(Type::Probe, 0);
        h.seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut p = [0; 16];
        p[..8].copy_from_slice(&now_us().to_be_bytes());
        let pkt = self.crypt.seal(Dir::HostToPhone, &h, &p);
        self.link.transmit(&self.socket, peer, &pkt);
        self.link.transmit_punch_copy(&self.socket, peer, &pkt);
    }
}
pub struct Stream {
    shared: Arc<Shared>,
    input: mpsc::Sender<ClientMsg>,
    portal: Arc<Portal>,
    out: Outbox,
    relay: Option<RelayProvider>,
    /// The router's mapping of the stream port, held while the stream runs.
    _mapping: Mapping,
    /// A size the client asked for (`stream.size`), picked up by the video thread.
    resize: Arc<Mutex<Option<(u32, u32)>>>,
    /// New rates it asked for (`stream.rate`), picked up by the video thread.
    rate: Arc<Mutex<Option<Rate>>>,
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
pub struct Options {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    pub codecs: Vec<String>,
    /// Settings › Picture: the encoder tried first and the software encoder's speed.
    pub encoder: String,
    pub preset: String,
    pub candidates: Vec<SocketAddr>,
    pub audio: bool,
    /// Where to get TURN credentials for a relay of our own; None until this host has relay access.
    pub relay: Option<RelayProvider>,
    /// The session's virtual controllers: `pad` events that arrive over the media channel go here.
    pub pads: SharedPads,
    /// Set for a friend: frames and input stop when it closes, and input is filtered by it.
    pub gate: Option<secpar_host_core::guest_policy::Gate>,
    /// The client can show 4:4:4 packed into a double-height frame.
    pub chroma444: bool,
    /// Rather a smaller picture than fewer frames, when the encoder is too slow for both.
    pub smooth: bool,
    /// The client takes public addresses later, so the answer doesn't wait for them.
    pub late_cands: bool,
    /// The screen to share: "portal" (the first one picked), a saved `screen-N`, or "new".
    pub display: String,
    /// The screens to offer in `stream.displays`, and which one this is.
    pub displays: Vec<Display>,
    /// The client's microphone on this computer, once `dev.start` made it: MIC packets go here.
    pub mic: SharedMic,
    /// The client's camera on this computer, once `dev.start` made it: CAM packets go here.
    pub cam: SharedCam,
    /// Whose stream this is, for the bitrate it starts at.
    pub device: String,
}
/// Shared between the control connection (which makes and removes it) and the media channel.
pub type SharedMic = Arc<Mutex<Option<crate::mic::Mic>>>;
/// The same, for the camera.
pub type SharedCam = Arc<Mutex<Option<crate::cam::Cam>>>;
/// Shared between the control connection and the media channel (both carry `pad`).
pub type SharedPads = Arc<Mutex<Option<secpar_host_core::pad::Pads>>>;
/// The most addresses a pairing link carries. The client refuses a link with more.
pub const MAX_ADDRESSES: usize = 16;

/// This host's IPv4 addresses, best first, at most [`MAX_ADDRESSES`]. A client tries them side by
/// side, but every dead one still costs a socket and, on a slow path, time.
pub fn local_addresses() -> Vec<String> {
    let found = get_if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !is_down(&i.name))
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(ip) => Some((i.name, ip)),
            _ => None,
        })
        .collect();
    rank_addresses(found, default_route_interface().as_deref())
}

/// The kernel reports the interface as down, or its cable is out. An address stays configured
/// on such an interface, but nothing can reach it.
fn is_down(name: &str) -> bool {
    std::fs::read_to_string(format!("/sys/class/net/{name}/operstate"))
        .is_ok_and(|state| matches!(state.trim(), "down" | "lowerlayerdown" | "notpresent"))
}

/// Interfaces a phone cannot be on: containers, VMs and their bridges.
fn is_virtual(name: &str) -> bool {
    ["docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "lxc", "lxd", "cni", "flannel", "podman", "incus"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Loopback and link-local dropped. Real network first, private ranges before others, the default
/// route's interface first of those. Container and VM bridges are left out, unless nothing else is
/// left. Stable, so each address appears once, and cut to [`MAX_ADDRESSES`].
pub fn rank_addresses(mut found: Vec<(String, std::net::Ipv4Addr)>, default: Option<&str>) -> Vec<String> {
    found.retain(|(_, ip)| !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local());
    if found.iter().any(|(name, _)| !is_virtual(name)) {
        found.retain(|(name, _)| !is_virtual(name));
    }
    found.sort_by_key(|(name, ip)| (is_virtual(name), !ip.is_private(), Some(name.as_str()) != default));
    let mut seen = HashSet::new();
    found.into_iter().filter(|(_, ip)| seen.insert(*ip)).map(|(_, ip)| ip.to_string()).take(MAX_ADDRESSES).collect()
}

/// The interface the IPv4 default route leaves through, from `/proc/net/route`.
fn default_route_interface() -> Option<String> {
    let table = std::fs::read_to_string("/proc/net/route").ok()?;
    table.lines().skip(1).find_map(|line| {
        let mut columns = line.split_whitespace();
        let (name, destination) = (columns.next()?, columns.next()?);
        (destination == "00000000").then(|| name.to_string())
    })
}

#[cfg(test)]
mod address_order_tests {
    use super::*;

    fn ip(s: &str) -> std::net::Ipv4Addr {
        s.parse().unwrap()
    }

    #[test]
    fn real_network_comes_first_and_bridges_are_left_out() {
        let found = vec![
            ("docker0".into(), ip("172.17.0.1")),
            ("lo".into(), ip("127.0.0.1")),
            ("tailscale0".into(), ip("100.101.102.103")),
            ("wlan0".into(), ip("192.168.1.20")),
            ("enp0s25".into(), ip("10.0.0.5")),
            ("wlan0".into(), ip("169.254.3.4")),
            ("br-1a2b".into(), ip("172.18.0.1")),
            ("virbr0".into(), ip("192.168.122.1")),
        ];
        assert_eq!(rank_addresses(found.clone(), Some("wlan0")), ["192.168.1.20", "10.0.0.5", "100.101.102.103"]);
        assert_eq!(rank_addresses(found, None)[0], "192.168.1.20", "without a default route the order is stable");
    }

    #[test]
    fn bridges_are_kept_when_they_are_all_there_is() {
        let found = vec![("docker0".into(), ip("172.17.0.1")), ("lo".into(), ip("127.0.0.1")), ("br-1a2b".into(), ip("172.18.0.1"))];
        assert_eq!(rank_addresses(found, None), ["172.17.0.1", "172.18.0.1"]);
    }

    #[test]
    fn a_link_never_carries_more_than_the_client_accepts() {
        let mut found: Vec<(String, std::net::Ipv4Addr)> = (1..=40).map(|n| (format!("eth{n}"), ip(&format!("10.1.{n}.1")))).collect();
        found.extend((1..=30).map(|n| (format!("br-{n}"), ip(&format!("172.20.{n}.1")))));
        let listed = rank_addresses(found, Some("eth7"));
        assert_eq!(listed.len(), MAX_ADDRESSES);
        assert_eq!(listed[0], "10.1.7.1", "the default route's address survives the cut as the first");
        // Pairing::parse in the client refuses more than 16, so a longer list would make the whole link unusable.
        assert!(listed.len() <= 16);
    }

    #[test]
    fn the_same_address_is_listed_once() {
        let found = vec![("wlan0".into(), ip("192.168.1.20")), ("wlan0:1".into(), ip("192.168.1.20"))];
        assert_eq!(rank_addresses(found, None), ["192.168.1.20"]);
    }
}
/// Captures and encodes the screen for a viewer with nobody to join.
async fn open_capture(portal: &Arc<Portal>, options: &Options, codecs: Vec<String>, kbps: u32, chroma444: bool) -> Result<(Capture, group::Info), String> {
    let p = portal.clone();
    let (codecs, worth_it) = busy::worth_trying(codecs, (options.width, options.height), chroma444, &options.preset, options.fps);
    let known_slow = chroma444 && !worth_it;
    if known_slow {
        eprintln!("secpar: full colour was too slow on this computer in an earlier stream; using 4:2:0");
    }
    let video_options = VideoOptions {
        width: options.width,
        height: options.height,
        fps: options.fps,
        kbps,
        codecs,
        encoder: options.encoder.clone(),
        preset: options.preset.clone(),
        chroma444: worth_it,
    };
    let capture = tokio::task::spawn_blocking(move || Capture::start(p, video_options))
        .await
        .map_err(|_| "Video initialization failed")??;
    let codec_name = capture.codec().to_string();
    let codec = match codec_name.as_str() {
        "h264" => Codec::H264,
        "hevc" => Codec::Hevc,
        _ => return Err("Unsupported negotiated codec".into()),
    };
    let info = group::Info { codec, codec_name, size: capture.size(), native: capture.native(), fps: capture.fps(), packed: capture.packed(), no_colour: chroma444 && !capture.packed(), known_slow, software: busy::software(capture.encoder_name()) };
    Ok((capture, info))
}
impl Stream {
    pub async fn start(
        portal: Arc<Portal>,
        options: Options,
        out: Outbox,
        guard: secpar_host_core::limits::StreamPermit,
    ) -> Result<(Self, ServerMsg), String> {
        let (displays, current_display) = (options.displays.clone(), options.display.clone());
        // The socket opens first, so its public address and the router's mapping are looked up
        // while the screen capture and the encoder start.
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|_| "Could not open streaming socket")?;
        secpar_network::big_receive_buffer(&socket);
        let port = socket.local_addr().map_err(|_| "Could not read stream port")?.port();
        let gather_started = Instant::now();
        let asking = socket.try_clone().map_err(|_| "Could not open streaming socket")?;
        let query = stun::Query::start(move |b, server| { let _ = asking.send_to(b, server); true });
        let mapping = Mapping::start(port);
        // Starts below the client's cap and follows its reports, like the Windows host: a fixed rate
        // above the path's upload queues up in the router and the picture falls seconds behind.
        let mut bitrate = Bitrate::new(options.kbps, 0);
        bitrate.remember(&options.device);
        // A screen already streaming to another viewer: join its capture and encoder.
        // Full colour only when the client's bitrate can carry the taller frame (see full_colour_fits).
        let full_colour = options.chroma444
            && secpar_host_core::bitrate::full_colour_fits(options.kbps, if options.width == 0 || options.height == 0 { (1920, 1080) } else { (options.width, options.height) }, options.fps);
        if options.chroma444 && !full_colour {
            eprintln!("secpar: full colour needs more than {} kbps at this size; using 4:2:0", options.kbps);
        }
        if full_colour {
            // Start at the rate full colour needs, not 12 Mbps (see Bitrate::start_at).
            let size = if options.width == 0 || options.height == 0 { (1920, 1080) } else { (options.width, options.height) };
            bitrate.start_at(secpar_host_core::bitrate::full_colour_kbps(size, options.fps));
        }
        // Two viewers starting together: the second waits here and then joins the first one's.
        let mut turn = Some(group::opening(&options.display).await);
        let mut join = group::find(&options.display, &options.codecs);
        if join.is_some() {
            turn = None;
        }
        let (capture, info) = match &join {
            // Its own encoder carries its own colour; the video thread says so if it turns out otherwise.
            Some((_, info)) => {
                let mut info = info.clone();
                info.packed = false;
                group::own_picture(&mut info, (options.width, options.height), options.fps);
                let (packed, _) = secpar_host_core::bitrate::full_colour_for(options.chroma444, options.kbps, info.size, info.fps, info.no_colour);
                (None, group::Info { packed, ..info })
            }
            None => {
                secpar_host_core::known::on(&busy::gpus(&options.encoder));
                let codecs = secpar_host_core::broken::usable(&options.codecs);
                let (capture, info) = open_capture(&portal, &options, codecs, bitrate.target().kbps, full_colour).await?;
                (Some(capture), info)
            }
        };
        let (width, height) = info.size;
        let fps = info.fps;
        let codec_name = info.codec_name.clone();
        let key = random::<32>();
        let session = u32::from_be_bytes(random::<4>());
        let shared = Arc::new(Shared {
            socket,
            crypt: Crypt::new(&key, session),
            peer: Mutex::new(None),
            seq: AtomicU32::new(0),
            stop: AtomicBool::new(false),
            idr: AtomicBool::new(true),
            lost: Mutex::default(),
            names_losses: AtomicBool::new(false),
            last_key: Mutex::default(),
            rtt_ms: AtomicU32::new(0),
            waiting: AtomicU32::new(0),
            kbps: AtomicU32::new(bitrate.target().kbps),
            fec: AtomicU8::new(bitrate.target().fec),
            limit: Mutex::default(),
            link: Arc::new(Link::new()),
            history: Mutex::default(),
            host_delay: Mutex::default(),
            times: Mutex::default(),
            muted: AtomicBool::new(false),
            quiet: AtomicBool::new(false),
            heard: AtomicU64::new(0),
            twice: AtomicBool::new(false),
            spread: Default::default(),
            turn: Default::default(),
            every: AtomicU32::new(1_000_000 / fps.max(1)),
            query,
            files: yielding::Stream::open(&options.device),
        });
        // What is known by now goes in the answer and the rest follows it, for a client that takes
        // it later. Any other waits as it always did, up to 2 s from the start.
        let late_cands = options.late_cands;
        let left = if late_cands { Duration::ZERO } else { Duration::from_secs(2).saturating_sub(gather_started.elapsed()) };
        let late = {
            let (shared, out) = (Arc::downgrade(&shared), out.clone());
            move |a: SocketAddr| {
                if shared.upgrade().is_some_and(|s| !s.stop.load(Ordering::Relaxed)) {
                    eprintln!("secpar: stream: public address {a} after {} ms", gather_started.elapsed().as_millis());
                    out.send(ServerMsg::StreamCand { c: a.to_string(), public: true, session: Some(session), relays: vec![] });
                }
            }
        };
        let (reflexive, mapped, mapping) = {
            let (shared, late) = (shared.clone(), late.clone());
            tokio::task::spawn_blocking(move || {
                let reflexive = shared.answered(left);
                let mapped = if late_cands {
                    mapping.now_or(move |m| if let Some(ip) = m.public { late(SocketAddr::new(ip, m.port)) })
                } else {
                    mapping.wait(Duration::from_secs(2).saturating_sub(gather_started.elapsed()))
                };
                (reflexive, mapped, mapping)
            })
            .await
            .map_err(|_| "Could not configure streaming socket")?
        };
        eprintln!(
            "secpar: stream: port {port} router {} public {} in {} ms; device gave {} candidates",
            mapped.as_ref().map_or("unmapped yet".to_string(), |m| m.port.to_string()),
            reflexive.map_or("unknown yet".to_string(), |a| a.to_string()),
            gather_started.elapsed().as_millis(),
            options.candidates.len()
        );
        shared
            .socket
            .set_read_timeout(Some(Duration::from_millis(25)))
            .map_err(|_| "Could not configure streaming socket")?;
        shared.link.punch(options.candidates.iter().copied(), PUNCH_FOR);
        let (input, input_rx) = mpsc::channel::<ClientMsg>(INPUT_QUEUE);
        let input_portal = portal.clone();
        let input_shared = shared.clone();
        let picture = Arc::new(AtomicU64::new(pack_size(width, height)));
        let input_picture = picture.clone();
        let pads = options.pads.clone();
        let input_gate = options.gate.clone();
        tokio::spawn(async move {
            let mut input_rx = input_rx;
            // Only the owner's session may type into the lock screen; friends never get input there.
            let mut target = Input::new(input_portal, input_picture, input_gate.is_none());
            let mut let_go = false;
            loop {
                if input_shared.stop.load(Ordering::Relaxed) {
                    break;
                }
                // Keys and buttons don't stay down for a device that went silent.
                let quiet = input_shared.quiet.load(Ordering::Relaxed) || input_gate.as_ref().is_some_and(|g| g.away());
                if quiet && !let_go {
                    target.release_all().await;
                }
                let_go = quiet;
                // Only with nothing waiting: a release in the queue comes before pressing the key again.
                let heard = now_us().saturating_sub(input_shared.heard.load(Ordering::Acquire)) < HEARD.as_micros() as u64;
                if input_rx.is_empty() && !quiet {
                    target.hold(heard, HEARD).await;
                }
                tokio::select! {msg=input_rx.recv()=>match msg {Some(msg)=>{
                    // The UDP input path asks the same gate as the control connection.
                    if let Some(g)=&input_gate {
                        if !matches!(secpar_host_core::agent::guest::verdict(&msg,g),secpar_host_core::agent::guest::Verdict::Allow) {continue}
                    }
                    if let Some(pad) = pad_message(&msg) {
                        pad.apply(&pads);
                        continue;
                    }
                    if target.apply(msg).await.is_err(){break}
                    if let Some((x,y))=target.take_pos() {
                        let mut packet=[0u8;5];
                        packet[..2].copy_from_slice(&(x.clamp(i16::MIN as i32,i16::MAX as i32) as i16).to_be_bytes());
                        packet[2..4].copy_from_slice(&(y.clamp(i16::MIN as i32,i16::MAX as i32) as i16).to_be_bytes());
                        packet[4]=1;
                        input_shared.send(header(Type::Cursor,0),&packet);
                    }
                },None=>break},_=tokio::time::sleep(Duration::from_millis(20))=>{}}
            }
            let _ = target.release_all().await;
        });
        let rx_shared = shared.clone();
        let rx_input = input.clone();
        let (rx_mic, rx_cam, rx_gate, rx_out) = (options.mic.clone(), options.cam.clone(), options.gate.clone(), out.clone());
        let mut bitrate = bitrate;
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let mut up = secpar_stream::uplink::Counter::default();
            let (mut seen, mut probe_seq) = (None::<u64>, None::<u32>);
            let mut last_rx = Instant::now();
            let mut last_repair = None;
            let mut word = secpar_host_core::word::Word::default();
            let begun = Instant::now();
            let mut last_punch = Instant::now() - Duration::from_secs(1);
            while !rx_shared.stop.load(Ordering::Relaxed) {
                if let Some((max, at_least)) = rx_shared.limit.lock().unwrap().take() {
                    bitrate.set_max(max);
                    if at_least > 0 {
                        bitrate.start_at(at_least);
                    }
                    rx_shared.kbps.store(bitrate.target().kbps, Ordering::Relaxed);
                }
                let known = rx_shared.peer.lock().unwrap().is_some();
                let punching = rx_shared.link.punching(known);
                if punching && last_punch.elapsed() > Duration::from_millis(100) {
                    for peer in rx_shared.link.cands() {
                        rx_shared.probe_to(peer)
                    }
                    last_punch = Instant::now();
                }
                if known && last_rx.elapsed() > QUIET && !rx_shared.quiet.swap(true, Ordering::Relaxed) {
                    eprintln!("secpar: stream: nothing from the device for 5 s, waiting for it");
                }
                if begun.elapsed() > Duration::from_secs(10)
                    && last_rx.elapsed() > TIMEOUT
                    && !punching
                    && !rx_shared.link.searching()
                {
                    break;
                }
                let Ok((n, from)) = rx_shared.socket.recv_from(&mut buf) else {
                    continue;
                };
                if stun::is_stun(&buf[..n]) {
                    if let Some(a) = rx_shared.query.on_packet(&buf[..n]) {
                        if late_cands {
                            late(a);
                        }
                        continue;
                    }
                }
                // Packets from our TURN server: answers go to the waiting request, relayed data
                // carries the phone's own address.
                let Some((from, relayed)) = rx_shared.link.unwrap(from, &buf[..n]) else {
                    continue;
                };
                let pkt = relayed.as_deref().unwrap_or(&buf[..n]);
                let Some((h, p)) = rx_shared.crypt.open(Dir::PhoneToHost, pkt) else {
                    continue;
                };
                if h.typ != Type::Probe && *rx_shared.peer.lock().unwrap() != Some(from) {
                    continue;
                }
                last_rx = Instant::now();
                if rx_shared.quiet.swap(false, Ordering::Relaxed) {
                    rx_shared.idr.store(true, Ordering::Relaxed);
                }
                up.on_packet(h.seq, h.flags & secpar_stream::header::PATH_TEST != 0);
                let holding = if h.typ == Type::Input { word.input(&p) } else { word.other() };
                match h.typ {
                    Type::Probe if p.len() >= 16 && h.flags & secpar_stream::header::PATH_TEST != 0 => {
                        // A client timing another path: answer there, the stream stays put.
                        rx_shared.probe_reply_to(from, &p[..8], relayed.is_some());
                    }
                    // One that a slower path held up would move the stream back to it.
                    Type::Probe if p.len() >= 16 && probe_seq.is_none_or(|s| h.seq > s) => {
                        probe_seq = Some(h.seq);
                        let other_way = rx_shared.link.arrived(from, relayed.is_some());
                        if rx_shared.peer.lock().unwrap().replace(from) != Some(from) || other_way {
                            eprintln!("secpar: stream: device answered from {from} ({})", if relayed.is_some() { "relay" } else { "direct" });
                            rx_shared.link.on_path(&rx_shared.socket, from);
                        }
                        // Bytes 16-23: what reached us, for the client's loss on the way up. Bytes 24-31:
                        // the newest input event seen, so the client repeats one that got lost. Bytes
                        // 32-37: how long frames take through this computer.
                        let mut reply = [0u8; 38];
                        reply[..8].copy_from_slice(&now_us().to_be_bytes());
                        reply[8..16].copy_from_slice(&p[..8]);
                        reply[16..24].copy_from_slice(&up.tail());
                        reply[24..32].copy_from_slice(&seen.unwrap_or(0).to_be_bytes());
                        reply[32..].copy_from_slice(&rx_shared.times.lock().unwrap().tail());
                        rx_shared.send(header(Type::Probe, 0), &reply);
                    }
                    Type::Input => {
                        for msg in dedup_inputs(&p, &mut seen) {
                            if !queue_input(&rx_input, msg) {
                                rx_shared.stop.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                    }
                    // [1] and the first frame it lost: one that a repair can heal. Else a key frame.
                    Type::Idr => {
                        let lost = secpar_stream::frame::lost_from(&p).filter(|_| p.first() == Some(&1));
                        if let Some(id) = lost {
                            if last_repair.is_none_or(|t: Instant| t.elapsed() >= REPAIR_EVERY) {
                                last_repair = Some(Instant::now());
                                rx_shared.misses(id);
                            }
                        } else if rx_shared.key_due() {
                            rx_shared.idr.store(true, Ordering::Relaxed);
                        }
                    }
                    Type::Report => {
                        rx_shared.muted.store(secpar_host_core::sound::report_muted(&p), Ordering::Relaxed);
                        rx_shared.twice.store(secpar_host_core::sound::report_twice(&p), Ordering::Relaxed);
                        rx_shared.names_losses.store(secpar_stream::frame::names_losses(&p), Ordering::Relaxed);
                        if let Some((loss, rtt, queue, packets)) = parse_report(&p) {
                            rx_shared.rtt_ms.store(rtt as u32, Ordering::Relaxed);
                            let host = rx_shared.host_delay.lock().unwrap().take_ms();
                            let seen = secpar_host_core::spread::Seen {
                                from, relayed: rx_shared.link.crosses_relay(&from), wired: secpar_host_core::spread::report_wired(&p),
                                loss_permille: loss, queue_ms: queue.saturating_sub(host),
                            };
                            if let Some(ms) = rx_shared.spread.on_report(seen) {
                                eprintln!("secpar: stream: packets now spread over {ms} ms (loss {loss}‰, queue {} ms)", seen.queue_ms);
                            }
                            if let Some(change) = rx_shared.link.on_report(&rx_shared.socket, packets, loss) {
                                eprintln!("secpar: stream: {}", change.line());
                            }
                            let remote = rx_shared.link.crosses_relay(&from) || !secpar_host_core::uplink::is_local(from.ip());
                            rx_shared.files.report(yielding::Report { remote, kbps: rx_shared.kbps.load(Ordering::Relaxed), loss_permille: loss, queue_ms: seen.queue_ms, full_ms: 10 });
                            bitrate.set_peer(from.ip());
                            bitrate.set_relayed(rx_shared.link.crosses_relay(&from));
                            if let Some(t) = bitrate.on_report_counted(begun.elapsed(), loss, rtt, queue, host, packets) {
                                rx_shared.kbps.store(t.kbps, Ordering::Relaxed);
                                rx_shared.fec.store(t.fec, Ordering::Relaxed);
                            }
                            let has = u32::from_be_bytes([p[0], p[1], p[2], p[3]]);
                            let unseen = rx_shared.history.lock().unwrap().unseen(has, Duration::from_millis(rtt as u64), rx_shared.kbps.load(Ordering::Relaxed));
                            if let Some(id) = unseen {
                                rx_shared.resend(id, &[], |bytes| bitrate.may_resend(begun.elapsed(), bytes));
                            }
                        }
                    }
                    Type::Nack => {
                        if let Some((frame_id, frags)) = secpar_stream::nack::decode(&p) {
                            bitrate.on_nack(begun.elapsed(), frame_id);
                            rx_shared.spread.on_nack();
                            // Not here: never sent, because this viewer's sending was behind, or too long ago.
                            // Or the link is full of resends as it is.
                            // A key frame at once spares the client the wait for a resend that can't come.
                            if !rx_shared.resend(frame_id, &frags, |bytes| bitrate.may_resend(begun.elapsed(), bytes)) {
                                if rx_shared.names_losses.load(Ordering::Relaxed) {
                                    rx_shared.misses(frame_id);
                                } else if rx_shared.key_due() {
                                    rx_shared.idr.store(true, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    Type::Mic => {
                        // The same gate as the control connection: the owner can take it away mid-session.
                        if rx_gate.as_ref().is_some_and(|g| !g.has("mic")) {
                            if rx_mic.lock().unwrap().take().is_some() {
                                rx_out.send(ServerMsg::DevStop { kind: "mic".into(), code: "not_allowed".into(), msg: "Your microphone is no longer allowed on this computer.".into() });
                            }
                        } else if let Some(mic) = rx_mic.lock().unwrap().as_ref() {
                            mic.push(h.frame_id, &p);
                        }
                    }
                    Type::Cam => {
                        // As the microphone: the owner can take a friend's camera away mid-session.
                        if rx_gate.as_ref().is_some_and(|g| !g.has("cam")) {
                            if rx_cam.lock().unwrap().take().is_some() {
                                rx_out.send(ServerMsg::DevStop { kind: "cam".into(), code: "not_allowed".into(), msg: "Your camera is no longer allowed on this computer.".into() });
                            }
                        } else if let Some(cam) = rx_cam.lock().unwrap().as_mut() {
                            cam.push(h.frame_id, h.frag, h.count, &p);
                        }
                    }
                    Type::Bye => break,
                    _ => {}
                }
                // After its events are in the queue: a release in the packet comes first.
                if holding {
                    rx_shared.heard.store(now_us(), Ordering::Release);
                }
            }
            rx_shared.stop.store(true, Ordering::Relaxed);
        });
        // `stream.ready` as sent now and again whenever the size changes mid-stream
        eprintln!("secpar: stream colour {}", if info.packed { "full colour (4:4:4)" } else if options.chroma444 { "4:2:0, full colour asked" } else { "4:2:0" });
        let mut ready_template = ServerMsg::StreamReady {
            chroma: info.packed.then(|| "444".into()),
            colour: (options.chroma444 && !info.packed).then(|| if full_colour { "encoder" } else { "bitrate" }.into()),
            encoder: info.software.then(|| "software".into()),
            codec: codec_name.clone(),
            w: width,
            h: height,
            fps,
            port,
            session,
            key: STANDARD.encode(key),
            // LAN, router-mapped public, STUN-reflexive: the same order as the Windows host
            cands: secpar_network::link::host_cands(
                &local_addresses(),
                port,
                mapped.as_ref().map_or(0, |m| m.port),
                mapped.as_ref().and_then(|m| m.public),
                reflexive,
            ),
        };
        let resize = Arc::new(Mutex::new(None));
        let rate = Arc::new(Mutex::new(None::<Rate>));
        // Its own thread paces this viewer's packets out, so a slow one never holds up the others.
        let (send, packets_rx) = std::sync::mpsc::sync_channel::<group::Outgoing>(3);
        let sender_shared = shared.clone();
        std::thread::spawn(move || {
            while let Ok((packets, (encode, encoded))) = packets_rx.recv() {
                group::pace(&sender_shared, &packets);
                if let Some(fh) = packets.first().filter(|(h, _)| h.typ == Type::Video && h.frag == 0).and_then(|(_, p)| FrameHeader::decode(p)) {
                    let sent = crate::now_us();
                    sender_shared.host_delay.lock().unwrap().add(fh.capture_us, sent);
                    sender_shared.times.lock().unwrap().add(fh.capture_us, encode, encoded, sent);
                }
                sender_shared.waiting.fetch_sub(1, Ordering::Relaxed);
            }
        });
        let mut viewer = group::Viewer {
            shared: shared.clone(),
            out: out.clone(),
            ready: ready_template.clone(),
            gate: options.gate.clone(),
            picture: picture.clone(),
            resize: resize.clone(),
            rate: rate.clone(),
            max_kbps: options.kbps,
            chroma444: options.chroma444,
            smooth: options.smooth,
            fps_asked: None,
            wants: ((options.width, options.height), options.fps),
            send,
            announced: ((width, height), info.packed, fps),
            started: false,
            key_asked: false,
            behind: false,
            skipped: None,
            pointer: None,
            _permit: guard,
        };
        if let Some(capture) = capture {
            group::lead(capture, options.display.clone(), info, portal.clone(), viewer);
        } else {
            while let Some((g, _)) = join {
                eprintln!("secpar: joining the {} stream already running", options.display);
                let Err(back) = g.add(viewer) else { break };
                // Its last viewer left in the meantime: another one, or a capture of our own.
                viewer = back;
                turn = Some(group::opening(&options.display).await);
                join = group::find(&options.display, std::slice::from_ref(&codec_name));
                if join.is_none() {
                    // The codec stays: this viewer's bitrate and sound are set up already.
                    let opened = open_capture(&portal, &options, vec![codec_name.clone()], shared.kbps.load(Ordering::Relaxed), full_colour).await;
                    let (capture, info) = match opened {
                        Ok(opened) => opened,
                        Err(error) => {
                            shared.stop.store(true, Ordering::Relaxed);
                            return Err(error);
                        }
                    };
                    viewer.starts_over(&info);
                    ready_template = viewer.ready.clone();
                    group::lead(capture, options.display.clone(), info, portal.clone(), viewer);
                    break;
                }
            }
        }
        drop(turn);
        if options.audio {
            let audio_shared = shared.clone();
            let audio_out = out.clone();
            std::thread::spawn(move || {
                let sound = SOUND.join(|feed| {
                    std::thread::spawn(move || {
                        if let Err(e) = audio::run(feed.stop(), |opus, us| feed.send(opus, us)) { feed.fail(&e); }
                    });
                });
                let played = sound.play(&audio_shared.stop, &audio_shared.muted, &audio_shared.twice, |n, packet, before| {
                    let (flags, packet) = secpar_stream::sound::packet(packet, before);
                    audio_shared.send(Header { flags, ..header(Type::Audio, n) }, &packet);
                    true
                });
                if let Err(e) = played {
                    audio_out.send(ServerMsg::error(
                        "audio_unavailable",
                        &e,
                        Some("stream.start"),
                    ));
                }
            });
        }
        // When the frames carry no pointer, clients draw this one at the position we send. When they do,
        // the video already shows the real pointer and a second one would be a fake.
        if portal.cursor != CursorMode::Embedded {
            out.send(cursor::first_shape(&portal.pointer, picture.load(Ordering::Relaxed).wrapping_shr(32) as u32));
        }
        out.send(ServerMsg::StreamDisplays { list: displays, current: current_display });
        let ready = ready_template;
        Ok((
            Self {
                shared,
                input,
                portal,
                out,
                relay: options.relay,
                _mapping: mapping,
                resize,
                rate,
            },
            ready,
        ))
    }
    pub fn input(&self, m: ClientMsg) {
        if !queue_input(&self.input, m) {
            self.shared.stop.store(true, Ordering::Relaxed);
        }
    }
    /// `stream.size`: resize the running stream (0x0 = the display's own size).
    pub fn resize(&self, w: u32, h: u32) {
        *self.resize.lock().unwrap() = Some((w.min(7680), h.min(4320)));
    }
    /// `stream.rate`: a new frame rate, bitrate cap and colour without restarting the stream.
    pub fn set_rate(&self, r: Rate) {
        *self.rate.lock().unwrap() = Some(r);
    }
    /// Stops this stream from elsewhere: another session of the same device starting its own
    /// stream. True when it was still running.
    pub fn ender(&self) -> impl Fn() -> bool + Send + 'static {
        let shared = Arc::downgrade(&self.shared);
        move || {
            shared.upgrade().is_some_and(|shared| {
                let running = !shared.stop.swap(true, Ordering::Relaxed);
                if running {
                    shared.send(header(Type::Bye, 0), &[]);
                }
                running
            })
        }
    }
    pub fn alive(&self) -> bool {
        !self.shared.stop.load(Ordering::Relaxed)
    }
    /// The device found no direct way over IPv4 and offers its IPv6 address: both ends send at the
    /// same moment, which opens each router's way in.
    fn meet_over_six(&self, peer: SocketAddr) {
        let stopped = Arc::downgrade(&self.shared);
        let Some(ours) = self.shared.link.open_six(&self.shared.socket, move || stopped.upgrade().is_none_or(|s| s.stop.load(Ordering::Relaxed))) else {
            eprintln!("secpar: stream: the device offers IPv6, this computer has none");
            return;
        };
        eprintln!("secpar: stream: IPv6 {ours}, the device's {peer}");
        self.shared.link.punch([peer], PUNCH_FOR);
        self.out.send(ServerMsg::StreamCand { c: ours.to_string(), public: true, session: None, relays: vec![] });
        let shared = Arc::downgrade(&self.shared);
        std::thread::spawn(move || {
            // The first ones can arrive before the device's router has let anything out.
            for _ in 0..5 {
                let Some(shared) = shared.upgrade() else { return };
                shared.probe_to(peer);
                drop(shared);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }
    /// A phone candidate from `stream.cand`: punch to it (restarting the window) and permit it on
    /// our relay. When we have no relay yet, get one too so both ends talk relay-to-relay
    /// (carrier NATs), and tell the phone our relayed address.
    /// A `public` one is only an address to punch to.
    pub fn add_candidate(&self, peer: SocketAddr, public: bool) {
        if peer.is_ipv6() {
            return self.meet_over_six(peer);
        }
        if public {
            self.shared.link.punch([peer], PUNCH_FOR);
            self.shared.probe_to(peer);
            self.shared.link.permit_in_background(&self.shared.socket, peer);
            return;
        }
        self.shared.link.device_relay(peer);
        self.shared.link.punch([peer], PUNCH_FOR);
        self.shared.probe_to(peer);
        self.shared.link.permit_in_background(&self.shared.socket, peer);
        // Each relay step goes to the journal: a friend's network can stop it anywhere.
        let Some(server) = self.relay.clone() else { eprintln!("secpar: turn: no relay configured on this host"); return };
        if self.shared.link.turn().is_some() {
            return;
        }
        let (shared, out) = (self.shared.clone(), self.out.clone());
        std::thread::spawn(move || {
            let (stopped, told) = (Arc::downgrade(&shared), Arc::downgrade(&shared));
            secpar_host_core::relay::open(&shared.link, &shared.socket, secpar_host_core::relay::Needs {
                stopped: Arc::new(move || stopped.upgrade().is_none_or(|s| s.stop.load(Ordering::Relaxed))),
                server,
                tell: Arc::new(move |relayed| {
                    if let Some(shared) = told.upgrade() {
                        shared.link.punch([], PUNCH_FOR);
                        out.send(ServerMsg::StreamCand { c: relayed.to_string(), public: false, session: None, relays: secpar_host_core::relay::times() });
                    }
                }),
                note: |m| eprintln!("secpar: {m}"),
            });
        });
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.send(header(Type::Bye, 0), &[]);
        // The screen-sharing session that feeds others' shared stream stays until that stream ends.
        if group::keeps_portal(&self.portal) {
            return;
        }
        let p = self.portal.clone();
        tokio::spawn(async move {
            let _ = p.close().await;
        });
    }
}
/// A gamepad message from the media channel, ready to apply to the session's controllers.
pub enum PadMessage {
    State(u8, secpar_host_core::pad::PadState),
    Off(u8),
}
pub fn pad_message(msg: &ClientMsg) -> Option<PadMessage> {
    match *msg {
        ClientMsg::Pad { id, btn, lt, rt, lx, ly, rx, ry } => Some(PadMessage::State(id, secpar_host_core::pad::PadState { btn, lt, rt, lx, ly, rx, ry })),
        ClientMsg::PadOff { id } => Some(PadMessage::Off(id)),
        _ => None,
    }
}
impl PadMessage {
    pub fn apply(&self, pads: &SharedPads) {
        if let Some(p) = pads.lock().unwrap().as_mut() {
            match self {
                PadMessage::State(id, state) => {
                    let _ = p.pad(*id, state);
                }
                PadMessage::Off(id) => p.off(*id),
            }
        }
    }
}
/// Input waiting for the desktop to take it.
const INPUT_QUEUE: usize = 1024;
/// False when the stream has to end: nobody takes input any more, or keys and clicks don't fit.
/// While the desktop is held up, pointer moves are left out from half full on: 128 of them (an
/// eighth of a second of a fast mouse) used to end the stream.
fn queue_input(to: &mpsc::Sender<ClientMsg>, msg: ClientMsg) -> bool {
    let moves = matches!(msg, ClientMsg::MouseMove { .. } | ClientMsg::MousePos { .. });
    if moves && !to.is_closed() && to.capacity() < INPUT_QUEUE / 2 {
        return true;
    }
    to.try_send(msg).is_ok()
}
#[cfg(test)]
#[test]
fn a_held_up_desktop_loses_pointer_moves_and_not_the_stream() {
    let (tx, mut rx) = mpsc::channel(INPUT_QUEUE);
    for _ in 0..5_000 {
        assert!(queue_input(&tx, ClientMsg::MouseMove { dx: 1, dy: 0 }));
    }
    assert!(queue_input(&tx, ClientMsg::MouseButton { b: "left".into(), down: false }), "a click still fits");
    let mut last = None;
    while let Ok(m) = rx.try_recv() {
        last = Some(m);
    }
    assert!(matches!(last, Some(ClientMsg::MouseButton { .. })));
    drop(rx);
    assert!(!queue_input(&tx, ClientMsg::MouseMove { dx: 1, dy: 0 }), "nobody takes input any more");
}
fn dedup_inputs(bytes: &[u8], last: &mut Option<u64>) -> Vec<ClientMsg> {
    let Ok(items) = serde_json::from_slice::<Vec<serde_json::Value>>(bytes) else {
        return vec![];
    };
    let mut result: Vec<_> = items
        .into_iter()
        .take(64)
        .filter_map(|v| {
            let id = v["i"].as_u64()?;
            let msg = serde_json::from_value::<ClientMsg>(v).ok()?.sanitize();
            matches!(
                msg,
                ClientMsg::MouseMove { .. }
                    | ClientMsg::MousePos { .. }
                    | ClientMsg::Pen(_)
                    | ClientMsg::MouseButton { .. }
                    | ClientMsg::MouseScroll { .. }
                    | ClientMsg::Key { .. }
                    | ClientMsg::Text { .. }
                    | ClientMsg::Pad { .. }
                    | ClientMsg::PadOff { .. }
            )
            .then_some((id, msg))
        })
        .filter(|(id, _)| last.is_none_or(|n| *id > n))
        .collect();
    result.sort_by_key(|(id, _)| *id);
    result.dedup_by_key(|(id, _)| *id);
    if let Some((id, _)) = result.last() {
        *last = Some(*id)
    }
    result.into_iter().map(|(_, m)| m).collect()
}

mod audio {
    use super::*;
    use gstreamer::{self as gst, prelude::*};
    pub(super) fn default_monitor() -> Result<String,String> {
        gst::init().map_err(|_| "Could not initialize desktop audio")?;
        let provider=gst::DeviceProviderFactory::by_name("pulsedeviceprovider")
            .ok_or("Desktop audio device discovery is unavailable")?;
        provider.start().map_err(|_|"Could not connect to the desktop sound service")?;
        let sink=provider.devices().into_iter().find(|device|
            device.device_class().as_str()=="Audio/Sink" && device.properties()
                .and_then(|p|p.get::<bool>("is-default").ok())==Some(true))
            .and_then(|device|device.create_element(None).ok())
            .and_then(|element|element.property::<Option<String>>("device"));
        provider.stop();
        // Select only the default speaker's monitor, never the default source
        // (which can be a microphone). No external pactl executable is needed.
        sink.filter(|s|!s.is_empty()).map(|s|format!("{s}.monitor"))
            .ok_or_else(||"No default system audio output is available".into())
    }
    pub fn run(stop: &AtomicBool, send: impl FnMut(&[u8], u64)) -> Result<(), String> {
        let monitor=default_monitor()?;
        let source = gst::ElementFactory::make("pulsesrc")
            .property("device", monitor)
            .property("do-timestamp", true)
            .build()
            .map_err(|_| "Install GStreamer PulseAudio support")?;
        run_source(stop,send,source)
    }
    pub(super) fn run_source(stop: &AtomicBool,mut send: impl FnMut(&[u8], u64),source: gst::Element) -> Result<(),String> {
        let convert = gst::ElementFactory::make("audioconvert")
            .build()
            .map_err(|_| "Missing audio converter")?;
        let resample = gst::ElementFactory::make("audioresample")
            .build()
            .map_err(|_| "Missing audio resampler")?;
        let caps = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("audio/x-raw")
                    .field("format", "F32LE")
                    .field("rate", 48000i32)
                    .field("channels", 2i32)
                    .field("layout", "interleaved")
                    .build(),
            )
            .build()
            .map_err(|_| "Missing audio filter")?;
        let appsink = gstreamer_app::AppSink::builder()
            .sync(false)
            .max_buffers(8)
            .drop(true)
            .build();
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([&source, &convert, &resample, &caps, appsink.upcast_ref()])
            .map_err(|_| "Could not build audio pipeline")?;
        gst::Element::link_many([&source, &convert, &resample, &caps, appsink.upcast_ref()])
            .map_err(|_| "Could not link audio pipeline")?;
        if pipeline.set_state(gst::State::Playing).is_err() {
            let error=output_error(&pipeline).unwrap_or_else(||"Could not start system audio capture".into());
            let _=pipeline.set_state(gst::State::Null);
            return Err(error);
        }
        let result = (|| {
            let mut encoder =
                opus::Encoder::new(48000, opus::Channels::Stereo, opus::Application::LowDelay)
                    .map_err(|_| "Could not start Opus encoder")?;
            encoder
                .set_bitrate(opus::Bitrate::Bits(128000))
                .map_err(|_| "Could not configure Opus encoder")?;
            let mut frames = secpar_host_core::audio::AudioFrames::default();
            let mut silence = secpar_host_core::sound::SilenceGate::default();
            while !stop.load(Ordering::Relaxed) {
                let Some(sample) = appsink.try_pull_sample(gst::ClockTime::from_mseconds(100))
                else {
                    if let Some(error)=output_error(&pipeline) {return Err(error);}
                    continue;
                };
                let Some(buffer) = sample.buffer() else {
                    continue;
                };
                let map = buffer
                    .map_readable()
                    .map_err(|_| "Could not read captured audio")?;
                let lag = pipeline.current_running_time()
                    .and_then(|n| buffer.pts().map(|p| n.saturating_sub(p)))
                    .map(|d| d.useconds()).unwrap_or(0);
                let capture_us = now_us().saturating_sub(lag);
                let pcm: Vec<_> = map.as_slice().chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
                frames.push(&pcm, capture_us);
                while let Some((frame, capture_us)) = frames.next_frame() {
                    for (frame, capture_us) in silence.frame(frame, capture_us) {
                        let mut packet = [0u8; 1100];
                        let n = encoder
                            .encode_float(&frame, &mut packet)
                            .map_err(|_| "Could not encode audio")?;
                        send(&packet[..n], capture_us);
                    }
                }
            }
            Ok(())
        })();
        let _ = pipeline.set_state(gst::State::Null);
        result
    }
    fn output_error(pipeline:&gst::Pipeline)->Option<String> {
        let message=pipeline.bus()?.pop_filtered(&[gst::MessageType::Error,gst::MessageType::Eos])?;
        Some(match message.view() {
            gst::MessageView::Error(error)=>format!("System audio capture stopped: {}",error.error()),
            _=>"System audio capture ended".into(),
        })
    }
}
#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "Requires isolated synthetic Pulse service and named output monitor"]
    fn desktop_output_monitor_is_discovered_without_pactl() {
        assert_eq!(std::env::var("SECPAR_AUDIO_REVIEW").as_deref(),Ok("1"));
        assert_eq!(super::audio::default_monitor().unwrap(),"secpar_review.monitor");
    }
    use super::*;
    use gstreamer::{self as gst,prelude::*};
    #[test]
    fn udp_input_deduplicates_and_cannot_start_other_operations() {
        let mut last = None;
        let p=br#"[{"i":2,"t":"mouse.move","dx":5,"dy":0},{"i":1,"t":"mouse.move","dx":1,"dy":0},{"i":3,"t":"power","a":"shutdown"}]"#;
        assert_eq!(dedup_inputs(p, &mut last).len(), 2);
        assert!(dedup_inputs(p, &mut last).is_empty());
    }
    #[test]
    fn udp_input_carries_gamepad_state_to_the_session_controllers() {
        let mut last = None;
        let p=br#"[{"i":1,"t":"pad","id":1,"btn":4096,"lt":0,"rt":255,"lx":0,"ly":0,"rx":0,"ry":0},{"i":2,"t":"pad.off","id":1},{"i":3,"t":"pad","id":9,"btn":0,"lt":0,"rt":0,"lx":0,"ly":0,"rx":0,"ry":0}]"#;
        let msgs = dedup_inputs(p, &mut last);
        assert_eq!(msgs.len(), 3);
        let pads: SharedPads = Arc::new(Mutex::new(None));
        for m in &msgs { pad_message(m).unwrap().apply(&pads); } // no controllers yet: ignored
        assert!(pad_message(&ClientMsg::Ping).is_none());
        let log = Arc::new(Mutex::new(Vec::<String>::new()));
        struct Bus(Arc<Mutex<Vec<String>>>);
        struct Target(u8, Arc<Mutex<Vec<String>>>);
        impl secpar_host_core::pad::Bus for Bus {
            fn plug(&self, id: u8, _: secpar_host_core::pad::Rumble) -> Option<Box<dyn secpar_host_core::pad::Target>> { self.0.lock().unwrap().push(format!("plug {id}")); Some(Box::new(Target(id, self.0.clone()))) }
        }
        impl secpar_host_core::pad::Target for Target {
            fn update(&mut self, s: &secpar_host_core::pad::PadState) -> bool { self.1.lock().unwrap().push(format!("update {} {} {}", self.0, s.btn, s.rt)); true }
        }
        impl Drop for Target { fn drop(&mut self) { self.1.lock().unwrap().push(format!("unplug {}", self.0)); } }
        *pads.lock().unwrap() = Some(secpar_host_core::pad::Pads::new(Arc::new(Bus(log.clone())), Box::new(|_, _, _| {})));
        for m in &msgs { pad_message(m).unwrap().apply(&pads); }
        assert_eq!(*log.lock().unwrap(), ["plug 1", "update 1 4096 255", "unplug 1"], "id 9 is out of range and ignored");
    }
    pub(super) fn synthetic_shared()->Arc<Shared> {
        Arc::new(Shared {heard:AtomicU64::new(0),socket:UdpSocket::bind("127.0.0.1:0").unwrap(),crypt:Crypt::new(&[7;32],9),peer:Mutex::new(None),seq:AtomicU32::new(0),stop:AtomicBool::new(false),idr:AtomicBool::new(false),lost:Mutex::default(),names_losses:AtomicBool::new(false),last_key:Mutex::default(),rtt_ms:AtomicU32::new(0),waiting:AtomicU32::new(0),kbps:AtomicU32::new(12_000),fec:AtomicU8::new(15),limit:Mutex::default(),link:Arc::new(Link::new()),history:Mutex::default(),host_delay:Mutex::default(),times:Mutex::default(),muted:AtomicBool::new(false),quiet:AtomicBool::new(false),query:stun::Query::start(|_,_|false),files:yielding::Stream::open("test"),twice:AtomicBool::new(false),spread:Default::default(),turn:Default::default(),every:AtomicU32::new(16_667)})
    }
    /// The receive loop's job for a relay: the TURN server's answers go to the link.
    fn serve_relay_answers(shared: &Arc<Shared>) {
        let (s, sock) = (shared.clone(), shared.socket.try_clone().unwrap());
        sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while !s.stop.load(Ordering::Relaxed) {
                if let Ok((n, from)) = sock.recv_from(&mut buf) {
                    let _ = s.link.unwrap(from, &buf[..n]);
                }
            }
        });
    }
    #[test]
    fn media_goes_through_the_relay_when_the_phone_came_in_through_it() {
        use secpar_network::testing::FakeServer;
        let server = FakeServer::start();
        let shared = synthetic_shared();
        serve_relay_answers(&shared);
        let phone: SocketAddr = "203.0.113.9:4000".parse().unwrap();
        shared.link.punch([phone], PUNCH_FOR);
        let stop = shared.clone();
        let weak = Arc::downgrade(&shared);
        let relayed = shared.link.start_turn(&shared.socket, move || weak.upgrade().is_none_or(|s| s.stop.load(Ordering::Relaxed)), server.addr, "u".into(), "p".into(), None);
        assert!(relayed.is_some(), "the relay answered the allocation");
        assert!(server.log().contains(&"permit 203.0.113.9:4000".to_string()), "the phone's candidate is permitted: {:?}", server.log());

        // the phone's first PROBE arrived as relayed data: replies go back the same way
        *shared.peer.lock().unwrap() = Some(phone);
        assert!(shared.link.arrived(phone, true));
        shared.send(header(Type::Video, 1), b"video through the relay");
        let deadline = Instant::now() + Duration::from_secs(1);
        while server.relayed().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = server.relayed();
        assert_eq!(got.len(), 1, "{:?}", server.log());
        let (h, p) = shared.crypt.open(Dir::HostToPhone, &got[0]).expect("the relay carries the sealed packet unchanged");
        assert_eq!((h.typ, p.as_slice()), (Type::Video, &b"video through the relay"[..]));

        // the same pacing rule as the Windows host: at most RELAY_PPS packets a second
        let t0 = Instant::now();
        for i in 0..300 {
            shared.send(header(Type::Video, i), &[0u8; 8]);
        }
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(80), "300 packets at 3000 pps take 100 ms, took {took:?}");
        stop.stop.store(true, Ordering::Relaxed);
    }
    #[test]
    fn direct_peers_are_not_paced_or_wrapped() {
        let shared = synthetic_shared();
        let phone = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        *shared.peer.lock().unwrap() = Some(phone.local_addr().unwrap());
        let t0 = Instant::now();
        for i in 0..300 {
            shared.send(header(Type::Video, i), &[1u8; 8]);
        }
        assert!(t0.elapsed() < Duration::from_millis(60));
        let mut b = [0u8; 2048];
        let n = phone.recv(&mut b).unwrap();
        assert_eq!(shared.crypt.open(Dir::HostToPhone, &b[..n]).unwrap().0.typ, Type::Video, "plain sealed packet to the phone");
    }
    #[test]
    fn stream_cand_punches_through_the_relay_and_restarts_the_window() {
        use secpar_network::testing::FakeServer;
        let server = FakeServer::start();
        let shared = synthetic_shared();
        serve_relay_answers(&shared);
        let weak = Arc::downgrade(&shared);
        shared.link.start_turn(&shared.socket, move || weak.upgrade().is_none_or(|s| s.stop.load(Ordering::Relaxed)), server.addr, "u".into(), "p".into(), None).unwrap();
        let relayed_phone: SocketAddr = "198.51.100.5:6000".parse().unwrap();
        shared.link.punch([relayed_phone], Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(80));
        assert!(!shared.link.punching(false), "window over");
        // what Stream::add_candidate does
        shared.link.punch([relayed_phone], PUNCH_FOR);
        shared.probe_to(relayed_phone);
        shared.link.permit_in_background(&shared.socket, relayed_phone);
        assert!(shared.link.punching(false));
        std::thread::sleep(Duration::from_millis(400));
        let log = server.log();
        assert!(log.contains(&"permit 198.51.100.5:6000".to_string()), "{log:?}");
        let n = server.relayed().len();
        assert!(n >= 1, "the PROBE also went out through our relay: {log:?}");
        let probe = server.relayed().into_iter().find_map(|d| shared.crypt.open(Dir::HostToPhone, &d)).expect("a sealed PROBE");
        assert_eq!(probe.0.typ, Type::Probe);
        shared.stop.store(true, Ordering::Relaxed);
    }
    #[test]
    fn unavailable_audio_source_preserves_video_transport() {
        gst::init().unwrap();
        // Explicit nonexistent server: never connect to this machine's audio session.
        let source=gst::ElementFactory::make("pulsesrc")
            .property("server","unix:/tmp/secpar-no-audio-review-server")
            .property("device","secpar_missing_monitor.monitor").build().unwrap();
        let shared=synthetic_shared();
        let error=audio::run_source(&shared.stop,|_,_|{},source).expect_err("Missing virtual output must fail");
        eprintln!("Synthetic host audio startup failure: {error}");
        assert!(!shared.stop.load(Ordering::Relaxed),"Optional audio must not stop media");
        let receiver=UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        *shared.peer.lock().unwrap()=Some(receiver.local_addr().unwrap());
        shared.send(header(Type::Video,1),b"synthetic-video-after-audio-failure");
        let mut packet=[0u8;2048];
        let size=receiver.recv(&mut packet).unwrap();
        let (h,p)=shared.crypt.open(Dir::HostToPhone,&packet[..size]).unwrap();
        assert_eq!(h.typ,Type::Video);assert_eq!(p,b"synthetic-video-after-audio-failure");
    }
    #[test]
    fn asynchronous_audio_pipeline_error_is_reported_instead_of_hanging() {
        gst::init().unwrap();
        let source=gst::parse::bin_from_description("audiotestsrc is-live=true ! identity error-after=2",true).unwrap();
        let shared=synthetic_shared();
        let started=Instant::now();
        let error=audio::run_source(&shared.stop,|_,_|{},source.upcast()).expect_err("Synthetic source must fail");
        eprintln!("Synthetic asynchronous host audio failure: {error}");
        assert!(started.elapsed()<Duration::from_secs(3),"Asynchronous failure must not loop forever");
        assert!(error.contains("System audio capture stopped"),"{error}");
        assert!(!shared.stop.load(Ordering::Relaxed));
    }
}
