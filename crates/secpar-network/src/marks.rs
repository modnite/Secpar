//! Asks the network to send the stream first. Wi-Fi keeps separate queues for sound, video and
//! everything else, and picks the queue by a mark in the packet (DSCP). Sound and input are marked
//! highest and video one step below, so a full Wi-Fi network still leaves room for others.
//!
//! Some networks drop marked packets. So the marks start when a path answers, and the first
//! seconds on it are a trial ([`Judge`]): if they go badly the marks go off, and if things then get
//! better and a second try goes badly too, they stay off and the network is remembered.
//!
//! Linux, macOS: the mark is a socket option, set again whenever the kind of packet changes.
//! Windows ignores that option and marks a whole socket through its QoS service, so a host's
//! socket is marked as video and a client's as voice until its camera is on.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What a packet carries, as far as the marks care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Sound, input and the small control packets.
    Live,
    /// Video, its repair packets and the camera.
    Video,
}

impl Class {
    /// From a sealed stream packet, whose kind is readable in its first byte.
    pub fn of(packet: &[u8]) -> Class {
        // Video, FEC, camera (secpar-stream header.rs)
        if packet.first().is_some_and(|b| matches!(b & 0x0F, 1 | 2 | 12)) { Class::Video } else { Class::Live }
    }

    /// The IP header's byte: EF for sound, AF41 for video (RFC 8837).
    #[cfg_attr(windows, allow(dead_code))]
    fn tos(self) -> i32 {
        match self {
            Class::Live => 46 << 2,
            Class::Video => 34 << 2,
        }
    }
}

/// How long a try lasts, and the pause between two.
const TRY: Duration = Duration::from_secs(5);
/// No packet arriving for this long while some went out: the path takes none of them.
const SILENT: Duration = Duration::from_millis(1500);
/// Loss that counts as going badly, ‰, and the fewest packets to say so.
const BAD: u32 = 50;
const ENOUGH: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// No path yet.
    Idle,
    /// Marks on, first or second time.
    Try(u8),
    /// Marks off after a bad first try that lost this much, ‰.
    Rest(u32),
    /// Decided.
    Done(bool),
}

/// Decides whether a path takes marked packets, from what arrives.
#[derive(Debug)]
struct Judge {
    phase: Phase,
    since: Instant,
    expected: u32,
    lost: u32,
    heard: Instant,
    /// Packets sent since the last one was heard to arrive.
    unheard: u32,
}

/// What a report changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The first seconds went badly: off for now.
    Paused,
    /// Better without marks: tried once more.
    Again,
    /// Bad both times: off, and this network is remembered.
    Off,
}

impl Change {
    /// A line for the log.
    pub fn line(self) -> &'static str {
        match self {
            Change::Paused => "Wi-Fi priority off for now, packets went missing",
            Change::Again => "Wi-Fi priority on again",
            Change::Off => "Wi-Fi priority off, this network drops marked packets",
        }
    }
}

impl Judge {
    fn new(now: Instant) -> Judge {
        Judge { phase: Phase::Idle, since: now, expected: 0, lost: 0, heard: now, unheard: 0 }
    }

    fn enter(&mut self, phase: Phase, now: Instant) {
        *self = Judge { phase, ..Judge::new(now) };
    }

    fn on(&self) -> bool {
        matches!(self.phase, Phase::Try(_) | Phase::Done(true))
    }

    /// `sent` more packets went out since the last call; of those before, `expected` should have
    /// arrived and `lost` did not. Nothing expected: nothing was heard.
    fn step(&mut self, now: Instant, sent: u32, expected: u32, lost: u32) -> Option<Change> {
        if matches!(self.phase, Phase::Idle | Phase::Done(_)) {
            return None;
        }
        self.unheard = self.unheard.saturating_add(sent);
        if expected > 0 {
            (self.heard, self.unheard) = (now, 0);
        }
        self.expected += expected;
        self.lost += lost;
        let silent = self.unheard >= 3 && now.duration_since(self.heard) >= SILENT;
        let loss = if silent { 1000 } else if self.expected >= ENOUGH { self.lost * 1000 / self.expected } else { 0 };
        let over = now.duration_since(self.since) >= TRY;
        match self.phase {
            // A burst of loss at the very start is a stream finding its rate, so loss is judged at the end.
            Phase::Try(n) if silent || over && loss >= BAD => {
                self.enter(if n == 1 { Phase::Rest(loss) } else { Phase::Done(false) }, now);
                Some(if n == 1 { Change::Paused } else { Change::Off })
            }
            Phase::Try(_) if over => {
                self.phase = Phase::Done(true);
                None
            }
            Phase::Rest(before) if over => {
                // As bad without marks: they weren't the reason.
                let same = silent || loss * 2 >= before;
                self.enter(if same { Phase::Done(true) } else { Phase::Try(2) }, now);
                Some(Change::Again)
            }
            _ => None,
        }
    }
}

struct Path {
    judge: Judge,
    /// Where the packets go: the peer, and through which relay.
    route: Option<(SocketAddr, Option<SocketAddr>)>,
    key: String,
}

/// One stream socket's marks.
pub struct Marks {
    /// Marks wanted right now; the sending threads read it for every packet.
    on: AtomicBool,
    sent: AtomicU32,
    path: Mutex<Path>,
    sock: Mutex<imp::Socket>,
}

impl Default for Marks {
    fn default() -> Self {
        Marks {
            on: AtomicBool::new(false),
            sent: AtomicU32::new(0),
            path: Mutex::new(Path { judge: Judge::new(Instant::now()), route: None, key: String::new() }),
            sock: Mutex::default(),
        }
    }
}

impl Marks {
    /// `highest`: what this socket mostly sends, for Windows, where one mark covers all of it.
    pub fn new(highest: Class) -> Marks {
        imp::prepare();
        Marks { sock: Mutex::new(imp::Socket::new(highest)), ..Default::default() }
    }

    /// The stream's packets go to `peer` from now on, wrapped for `relay` when there is one. A
    /// path that carried none before starts with a trial.
    /// This computer can change networks under the same peer: call it again now and then.
    pub fn path(&self, sock: &UdpSocket, peer: SocketAddr, relay: Option<SocketAddr>) {
        self.path_on(sock, peer, relay, network(peer.ip(), relay.is_some()));
    }

    fn path_on(&self, sock: &UdpSocket, peer: SocketAddr, relay: Option<SocketAddr>, key: String) {
        let mut p = self.path.lock().unwrap();
        if p.route == Some((peer, relay)) && p.key == key {
            return;
        }
        p.route = Some((peer, relay));
        // Another port of the same network, such as a router that moved the stream: carry on.
        if p.key != key || p.judge.phase == Phase::Idle {
            let good = !disabled() && !known_bad(&key);
            p.judge.enter(if good { Phase::Try(1) } else { Phase::Done(false) }, Instant::now());
            p.key = key;
        }
        self.apply(sock, &p);
    }

    /// Hears how packets arrive: `expected` should have since the last call, `lost` did not.
    /// Zero expected means nothing was heard. Call it a few times a second.
    pub fn report(&self, sock: &UdpSocket, expected: u32, lost: u32) -> Option<Change> {
        let mut p = self.path.lock().unwrap();
        let change = p.judge.step(Instant::now(), self.sent.swap(0, Ordering::Relaxed), expected, lost);
        if change == Some(Change::Off) {
            remember(&p.key);
        }
        // Windows' QoS service can take a moment to start: tried again until it took the socket.
        self.apply(sock, &p);
        change
    }

    /// Runs `send` unmarked: to an address that hasn't answered yet.
    pub fn plain<T>(&self, sock: &UdpSocket, send: impl FnOnce() -> T) -> T {
        let mut s = self.sock.lock().unwrap();
        s.mark(sock, None);
        if imp::PER_PACKET { send() } else { drop(s); send() }
    }

    fn apply(&self, sock: &UdpSocket, p: &Path) {
        let on = p.judge.on();
        self.on.store(on, Ordering::Relaxed);
        if let Some((peer, relay)) = p.route {
            self.sock.lock().unwrap().route(sock, relay.unwrap_or(peer), on);
        }
    }

    /// Runs `send` with the socket marked for `class`.
    pub fn send<T>(&self, sock: &UdpSocket, class: Class, send: impl FnOnce() -> T) -> T {
        self.sent.fetch_add(1, Ordering::Relaxed);
        let mut s = self.sock.lock().unwrap();
        s.mark(sock, self.on.load(Ordering::Relaxed).then_some(class));
        if imp::PER_PACKET { send() } else { drop(s); send() }
    }
}

/// For comparing a stream with and without marks.
fn disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::var_os("SECPAR_NO_MARKS").is_some())
}

/// The way to a peer: this computer's network and the peer's.
fn network(peer: IpAddr, relayed: bool) -> String {
    let part = |ip: IpAddr| match ip {
        IpAddr::V4(v) => { let [a, b, c, _] = v.octets(); format!("{a}.{b}.{c}") }
        IpAddr::V6(v) => v.segments()[..4].iter().map(|s| format!("{s:x}")).collect::<Vec<_>>().join(":"),
    };
    let here = crate::iface::local_toward(peer).map_or_else(|| "-".into(), part);
    format!("{here}/{}", if relayed { "relay".into() } else { part(peer) })
}

/// Networks that dropped marked packets, and when (seconds since 1970).
#[derive(Default)]
struct Bad {
    file: Option<PathBuf>,
    networks: HashMap<String, u64>,
}
static BAD_NETWORKS: Mutex<Option<Bad>> = Mutex::new(None);
/// Networks change: after a week one gets another try.
const KEEP: u64 = 7 * 24 * 3600;

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Reads the networks earlier runs found and keeps them in `file` from now on, one a line.
pub fn load(file: PathBuf) {
    let networks = std::fs::read_to_string(&file).unwrap_or_default().lines()
        .filter_map(|l| { let (k, at) = l.rsplit_once(' ')?; Some((k.to_string(), at.parse().ok()?)) })
        .filter(|(_, at)| now_s().saturating_sub(*at) < KEEP).collect();
    *BAD_NETWORKS.lock().unwrap() = Some(Bad { file: Some(file), networks });
}

fn known_bad(key: &str) -> bool {
    BAD_NETWORKS.lock().unwrap().as_ref().and_then(|b| b.networks.get(key)).is_some_and(|at| now_s().saturating_sub(*at) < KEEP)
}

fn remember(key: &str) {
    let mut bad = BAD_NETWORKS.lock().unwrap();
    let bad = bad.get_or_insert_default();
    bad.networks.insert(key.into(), now_s());
    if let Some(file) = &bad.file {
        let _ = std::fs::write(file, bad.networks.iter().map(|(k, at)| format!("{k} {at}\n")).collect::<String>());
    }
}

#[cfg(unix)]
mod imp {
    use super::Class;
    use std::ffi::{c_int, c_void};
    use std::net::{SocketAddr, UdpSocket};
    use std::os::fd::AsRawFd;

    /// The mark must hold while the packet is handed over.
    pub const PER_PACKET: bool = true;
    const IPPROTO_IP: c_int = 0;
    const IPPROTO_IPV6: c_int = 41;
    #[cfg(target_os = "linux")]
    const IPV6_TCLASS: c_int = 67;
    #[cfg(not(target_os = "linux"))]
    const IPV6_TCLASS: c_int = 36;
    #[cfg(target_os = "linux")]
    const IP_TOS: c_int = 1;
    #[cfg(not(target_os = "linux"))]
    const IP_TOS: c_int = 3;

    extern "C" {
        fn setsockopt(fd: c_int, level: c_int, name: c_int, value: *const c_void, len: u32) -> c_int;
    }
    fn set(sock: &UdpSocket, level: c_int, name: c_int, value: c_int) {
        // SAFETY: the value outlives the call and its size is given. A refusal changes nothing.
        unsafe { setsockopt(sock.as_raw_fd(), level, name, &value as *const c_int as *const c_void, 4) };
    }

    pub fn prepare() {}

    #[derive(Default)]
    pub struct Socket {
        now: Option<Class>,
        /// Whether it is an IPv6 socket, once known: those have an option of their own.
        six: Option<bool>,
    }

    impl Socket {
        pub fn new(_: Class) -> Socket {
            Socket::default()
        }
        pub fn route(&mut self, _: &UdpSocket, _: SocketAddr, _: bool) {}
        pub fn mark(&mut self, sock: &UdpSocket, class: Option<Class>) {
            if self.now == class {
                return;
            }
            self.now = class;
            let six = *self.six.get_or_insert_with(|| sock.local_addr().is_ok_and(|a| a.is_ipv6()));
            let (level, name) = if six { (IPPROTO_IPV6, IPV6_TCLASS) } else { (IPPROTO_IP, IP_TOS) };
            set(sock, level, name, class.map_or(0, Class::tos));
            // macOS picks the Wi-Fi queue by its own service type: 3 video, 4 voice (sys/socket.h).
            #[cfg(target_os = "macos")]
            set(sock, 0xffff, 0x1116, match class { None => 0, Some(Class::Video) => 3, Some(Class::Live) => 4 });
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::Class;
    use std::ffi::c_void;
    use std::net::{SocketAddr, UdpSocket};
    use std::os::windows::io::AsRawSocket;
    use std::sync::OnceLock;

    /// The mark belongs to the socket and its destination, not to a packet.
    pub const PER_PACKET: bool = false;
    /// qos2.h
    const TRAFFIC_AUDIO_VIDEO: i32 = 3;
    const TRAFFIC_VOICE: i32 = 4;
    const NON_ADAPTIVE_FLOW: u32 = 2;
    const SEARCH_SYSTEM32: u32 = 0x800;

    #[repr(C)]
    struct Version(u16, u16);
    #[repr(C)]
    struct SockAddrV4 { family: u16, port: [u8; 2], ip: [u8; 4], zero: [u8; 8] }
    #[repr(C)]
    struct SockAddrV6 { family: u16, port: [u8; 2], flow: u32, ip: [u8; 16], scope: u32 }
    type Create = unsafe extern "system" fn(*const Version, *mut *mut c_void) -> i32;
    type Add = unsafe extern "system" fn(*mut c_void, usize, *const c_void, i32, u32, *mut u32) -> i32;
    type Remove = unsafe extern "system" fn(*mut c_void, usize, u32, u32) -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    struct Service { handle: *mut c_void, add: Add, remove: Remove }
    // SAFETY: the handle is a process-wide QoS handle, which any thread may use.
    unsafe impl Send for Service {}
    unsafe impl Sync for Service {}

    /// Open for as long as the program runs. None: Windows has no QoS service (some servers).
    static SERVICE: OnceLock<Option<Service>> = OnceLock::new();

    /// Opens the service on a thread of its own: Windows may have to start it first.
    pub fn prepare() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = std::thread::Builder::new().name("qos".into()).spawn(|| SERVICE.get_or_init(open));
        });
    }

    fn open() -> Option<Service> {
        let name: Vec<u16> = "qwave.dll\0".encode_utf16().collect();
        // SAFETY: the names end in zero, the function types are those of qos2.h, and the library
        // stays loaded.
        unsafe {
            let lib = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), SEARCH_SYSTEM32);
            if lib.is_null() {
                return None;
            }
            let find = |name: &'static [u8]| { let f = GetProcAddress(lib, name.as_ptr()); (!f.is_null()).then_some(f) };
            let create: Create = std::mem::transmute::<*mut c_void, Create>(find(b"QOSCreateHandle\0")?);
            let add: Add = std::mem::transmute::<*mut c_void, Add>(find(b"QOSAddSocketToFlow\0")?);
            let remove: Remove = std::mem::transmute::<*mut c_void, Remove>(find(b"QOSRemoveSocketFromFlow\0")?);
            let mut handle = std::ptr::null_mut();
            (create(&Version(1, 0), &mut handle) != 0).then_some(Service { handle, add, remove })
        }
    }

    #[derive(Default)]
    pub struct Socket {
        class: Option<Class>,
        /// What the service was last asked for, and the flow it made (0: none, or refused).
        asked: Option<(SocketAddr, Class)>,
        flow: u32,
    }

    impl Socket {
        pub fn new(class: Class) -> Socket {
            Socket { class: Some(class), ..Default::default() }
        }

        /// A camera on a client's socket: the whole socket steps down to video.
        pub fn mark(&mut self, _: &UdpSocket, class: Option<Class>) {
            if class == Some(Class::Video) {
                self.class = class;
            }
        }

        pub fn route(&mut self, sock: &UdpSocket, to: SocketAddr, on: bool) {
            let want = self.class.filter(|_| on).map(|c| (to, c));
            if want == self.asked {
                return;
            }
            let Some(Some(qos)) = SERVICE.get() else { return };
            let raw = sock.as_raw_socket() as usize;
            // SAFETY: the socket is open for both calls, and the address outlives them.
            unsafe {
                if self.flow != 0 {
                    (qos.remove)(qos.handle, raw, self.flow, 0);
                    self.flow = 0;
                }
                if let Some((to, class)) = want {
                    let port = to.port().to_be_bytes();
                    let (four, six);
                    let addr = match to {
                        SocketAddr::V4(a) => {
                            four = SockAddrV4 { family: 2, port, ip: a.ip().octets(), zero: [0; 8] };
                            &four as *const SockAddrV4 as *const c_void
                        }
                        SocketAddr::V6(a) => {
                            six = SockAddrV6 { family: 23, port, flow: 0, ip: a.ip().octets(), scope: 0 };
                            &six as *const SockAddrV6 as *const c_void
                        }
                    };
                    let traffic = if class == Class::Live { TRAFFIC_VOICE } else { TRAFFIC_AUDIO_VIDEO };
                    let mut flow = 0;
                    if (qos.add)(qos.handle, raw, addr, traffic, NON_ADAPTIVE_FLOW, &mut flow) != 0 {
                        self.flow = flow;
                    }
                }
            }
            self.asked = want;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reports every 100 ms for `secs`, each with ten packets sent and `lost` of them missing.
    fn run(j: &mut Judge, now: &mut Instant, secs: f32, lost: impl Fn(bool) -> Option<u32>) -> Vec<Change> {
        (0..(secs * 10.0) as u32).filter_map(|_| {
            *now += Duration::from_millis(100);
            match lost(j.on()) {
                Some(l) => j.step(*now, 10, 10, l),
                None => j.step(*now, 10, 0, 0),
            }
        }).collect()
    }
    fn start() -> (Judge, Instant) {
        let now = Instant::now();
        let mut j = Judge::new(now);
        j.enter(Phase::Try(1), now);
        (j, now)
    }

    #[test]
    fn a_clean_path_keeps_its_marks() {
        let (mut j, mut now) = start();
        assert_eq!(run(&mut j, &mut now, 20.0, |_| Some(0)), []);
        assert_eq!(j.phase, Phase::Done(true));
        assert_eq!(run(&mut j, &mut now, 20.0, |_| Some(5)), [], "decided: later loss is not the marks' fault");
    }

    #[test]
    fn a_network_that_drops_marked_packets_is_found_out() {
        let (mut j, mut now) = start();
        assert_eq!(run(&mut j, &mut now, 20.0, |on| Some(if on { 2 } else { 0 })), [Change::Paused, Change::Again, Change::Off]);
        assert!(!j.on());
        // and one that takes none of them, much sooner
        let (mut j, mut now) = start();
        assert_eq!(run(&mut j, &mut now, 2.0, |on| (!on).then_some(0)), [Change::Paused]);
        assert_eq!(run(&mut j, &mut now, 10.0, |on| (!on).then_some(0)), [Change::Again, Change::Off]);
    }

    #[test]
    fn a_bad_link_does_not_lose_its_marks() {
        let (mut j, mut now) = start();
        assert_eq!(run(&mut j, &mut now, 20.0, |_| Some(1)), [Change::Paused, Change::Again]);
        assert_eq!(j.phase, Phase::Done(true));
    }

    #[test]
    fn a_still_screen_is_no_proof_of_anything() {
        let (mut j, mut now) = start();
        for _ in 0..100 {
            now += Duration::from_millis(100);
            assert_eq!(j.step(now, 0, 0, 0), None);
        }
        assert!(j.on());
    }

    #[test]
    fn another_network_gets_its_own_trial() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = "192.0.2.7:5000".parse().unwrap();
        let marks = Marks::new(Class::Live);
        let phase = || marks.path.lock().unwrap().judge.phase;
        marks.path_on(&sock, peer, None, "home/there".into());
        marks.path.lock().unwrap().judge.phase = Phase::Done(true);
        marks.path_on(&sock, peer, None, "home/there".into());
        assert_eq!(phase(), Phase::Done(true), "nothing changed");
        marks.path_on(&sock, "192.0.2.7:5001".parse().unwrap(), None, "home/there".into());
        assert_eq!(phase(), Phase::Done(true), "another port of the same network");
        marks.path_on(&sock, "192.0.2.7:5001".parse().unwrap(), None, "vpn/there".into());
        assert_eq!(phase(), Phase::Try(1));
    }

    #[test]
    fn bad_networks_are_remembered_for_a_week() {
        let file = std::env::temp_dir().join(format!("secpar-marks-{}", std::process::id()));
        std::fs::write(&file, format!("10.9.8/relay {}\nold/net 5\nnonsense\n", now_s() - 60)).unwrap();
        load(file.clone());
        assert!(known_bad("10.9.8/relay") && !known_bad("old/net"));
        remember("10.9.8/203.0.113");
        load(file.clone());
        assert!(known_bad("10.9.8/relay") && known_bad("10.9.8/203.0.113"));
        let _ = std::fs::remove_file(file);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn packets_carry_the_mark_of_their_kind() {
        use std::ffi::{c_int, c_void};
        use std::os::fd::AsRawFd;
        extern "C" {
            fn setsockopt(fd: c_int, level: c_int, name: c_int, value: *const c_void, len: u32) -> c_int;
            fn getsockopt(fd: c_int, level: c_int, name: c_int, value: *mut c_void, len: *mut u32) -> c_int;
        }
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let one: c_int = 1;
        unsafe { setsockopt(peer.as_raw_fd(), 0, 13, &one as *const c_int as *const c_void, 4) };
        let tos = || {
            let (mut v, mut len) = (0 as c_int, 4u32);
            unsafe { getsockopt(sock.as_raw_fd(), 0, 1, &mut v as *mut c_int as *mut c_void, &mut len) };
            v
        };
        let marks = Marks::new(Class::Video);
        let to = peer.local_addr().unwrap();
        let send = |b: &[u8]| { marks.send(&sock, Class::of(b), || sock.send_to(b, to)).unwrap(); tos() };
        assert_eq!(send(&[0x13]), 0, "nothing is marked before the path answered");
        marks.path(&sock, to, None);
        assert_eq!(send(&[0x13]), 46 << 2, "sound");
        assert_eq!(send(&[0x11]), 34 << 2, "video");
        assert_eq!(send(&[0x12]), 34 << 2, "its repair packets");
        assert_eq!(send(&[0x14]), 46 << 2, "input");
    }
}
