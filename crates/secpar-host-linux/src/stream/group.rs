//! Viewers of one screen share its capture and encoder, as on Windows hosts: a laptop's GPU runs
//! one 60 fps encode easily and three side by side poorly.
use super::*;
use secpar_host_core::guest_policy::Gate;
use secpar_host_core::limits::StreamPermit;

/// One frame's packets, shared by every viewer's sending thread.
pub(super) type Packets = Arc<Vec<(Header, Vec<u8>)>>;

/// What a pipeline streams; a joining viewer's `stream.ready` comes from it.
#[derive(Clone)]
pub(super) struct Info {
    pub codec: Codec,
    pub codec_name: String,
    pub size: (u32, u32),
    pub fps: u32,
    pub packed: bool,
}

/// One viewer of a pipeline: its own socket, keys and messages, fed by the shared encoder.
pub(super) struct Viewer {
    pub shared: Arc<Shared>,
    pub out: Outbox,
    /// Its `stream.ready`, repeated with a new size when the picture changes.
    pub ready: ServerMsg,
    pub gate: Option<Gate>,
    pub picture: Arc<AtomicU64>,
    pub resize: Arc<Mutex<Option<(u32, u32)>>>,
    /// To its sending thread, which paces the packets out.
    pub send: std::sync::mpsc::SyncSender<Packets>,
    pub announced: ((u32, u32), bool),
    /// Frames go out from the first key frame on: a viewer joining mid-stream can't decode before it.
    pub started: bool,
    pub key_asked: bool,
    pub _permit: StreamPermit,
}

impl Viewer {
    fn peer(&self) -> bool {
        self.shared.peer.lock().unwrap().is_some()
    }

    fn keep(&self) -> bool {
        if self.shared.stop.load(Ordering::Relaxed) {
            return false;
        }
        if self.gate.as_ref().is_some_and(|g| !g.view()) {
            self.end();
            return false;
        }
        true
    }

    fn end(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.send(header(Type::Bye, 0), &[]);
    }

    /// A `stream.ready` with the picture's size when it differs from the last one this viewer got.
    fn announce(&mut self, size: (u32, u32), packed: bool) {
        if self.announced == (size, packed) {
            return;
        }
        self.announced = (size, packed);
        self.picture.store(pack_size(size.0, size.1), Ordering::Relaxed);
        if let ServerMsg::StreamReady { codec, fps, port, session, key, cands, colour, .. } = &self.ready {
            self.out.send(ServerMsg::StreamReady { chroma: packed.then(|| "444".into()), colour: colour.clone().filter(|_| !packed), codec: codec.clone(), w: size.0, h: size.1, fps: *fps, port: *port, session: *session, key: key.clone(), cands: cands.clone() });
        }
    }

    fn deliver(&mut self, packets: &Packets, key: bool) {
        if !self.peer() || !(self.started || key) {
            return;
        }
        self.started = true;
        // Full only when its sending is frames behind; the client asks for what it missed.
        let _ = self.send.try_send(packets.clone());
    }
}

/// One frame's packets over about 4 ms, so a burst doesn't overflow Wi-Fi queues.
pub(super) fn pace(shared: &Shared, packets: &[(Header, Vec<u8>)]) {
    let count = packets.len().div_ceil(4).max(1);
    let start = Instant::now();
    for (index, chunk) in packets.chunks(count).enumerate() {
        if let Some(wait) = (start + Duration::from_millis(index as u64)).checked_duration_since(Instant::now()) {
            std::thread::sleep(wait)
        }
        for (h, p) in chunk {
            shared.send(*h, p)
        }
    }
}

/// One encoder and the viewers it feeds.
struct Lane {
    /// The capture's lane id (0: the chain's own encoder).
    id: u32,
    viewers: Vec<Viewer>,
    kbps: u32,
    /// Its next frame must be a key frame.
    key: bool,
    /// Frame ids are per lane: each viewer sees one lane's frames, in order.
    frame: u32,
    /// Whether the encoder answers those requests.
    watch: crate::capture::KeyWatch,
}

impl Lane {
    /// Takes in another lane's viewers. They start again on this lane's next key frame, with ids
    /// past the ones they had (clients drop older ids).
    fn absorb(&mut self, other: Lane) {
        self.frame = secpar_host_core::lanes::later_id(self.frame, other.frame);
        for mut v in other.viewers {
            (v.started, v.key_asked) = (false, false);
            self.viewers.push(v);
        }
        self.key = true;
    }
}

pub(super) struct Group {
    display: String,
    info: Mutex<Info>,
    /// The first viewer's screen-sharing session, which the capture reads from.
    portal: Arc<Portal>,
    /// That viewer left while others watched: the pipeline closes the session when it ends.
    orphaned: AtomicBool,
    joining: Mutex<Vec<Viewer>>,
    closed: AtomicBool,
}

static GROUPS: Mutex<Vec<Arc<Group>>> = Mutex::new(Vec::new());

/// The open pipeline a viewer of `display` can join: a codec it decodes, 4:4:4 only if it shows it.
/// A new screen pick ("new") always gets its own.
pub(super) fn find(display: &str, codecs: &[String], chroma444: bool) -> Option<(Arc<Group>, Info)> {
    if display == "new" {
        return None;
    }
    GROUPS.lock().unwrap().iter().find_map(|g| {
        let info = g.info.lock().unwrap().clone();
        let fits = !g.closed.load(Ordering::Relaxed)
            && g.display == display
            && codecs.iter().any(|c| c.eq_ignore_ascii_case(&info.codec_name))
            && (!info.packed || chroma444);
        fits.then(|| (g.clone(), info))
    })
}

/// A stream ending: true when its screen-sharing session still feeds a pipeline, which then closes
/// it when the pipeline ends.
pub(super) fn keeps_portal(portal: &Arc<Portal>) -> bool {
    let groups = GROUPS.lock().unwrap();
    match groups.iter().find(|g| Arc::ptr_eq(&g.portal, portal) && !g.closed.load(Ordering::Relaxed)) {
        Some(g) => {
            g.orphaned.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

impl Group {
    /// Hands the viewer back when the pipeline closed in the meantime.
    pub(super) fn add(&self, v: Viewer) -> Result<(), Viewer> {
        let mut joining = self.joining.lock().unwrap();
        if self.closed.load(Ordering::Relaxed) {
            return Err(v);
        }
        joining.push(v);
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
        for v in joining.drain(..) {
            v.end();
        }
        true
    }
}

/// Starts the pipeline for its first viewer on its own thread.
pub(super) fn lead(mut capture: Capture, display: String, info: Info, portal: Arc<Portal>, first: Viewer) {
    let group = Arc::new(Group { display, info: Mutex::new(info.clone()), portal, orphaned: AtomicBool::new(false), joining: Mutex::default(), closed: AtomicBool::new(false) });
    GROUPS.lock().unwrap().push(group.clone());
    let runtime = tokio::runtime::Handle::try_current().ok();
    std::thread::spawn(move || {
        // One encoder per viewer (see `secpar_host_core::lanes`): lane 0 is the chain's own
        // encoder, the others hang off its tee. Each lane's bitrate and key frames follow only
        // its own viewers, so a far-off viewer no longer pulls a nearby one down with it.
        let mut lanes = vec![Lane { id: 0, viewers: vec![first], kbps: 0, key: true, frame: 0, watch: Default::default() }];
        // A panic in here must end these streams and say why. It would otherwise end only this
        // thread and leave the sessions open with a picture that never moves.
        let mut stats = Stats::default();
        // The pointer from the frames' metadata goes to the viewers as the compositor reports it.
        let targets: Arc<Mutex<Vec<super::cursor::Target>>> = Arc::default();
        let listening = (group.portal.cursor == CursorMode::Metadata).then(|| super::cursor::forward(&group.portal.pointer, targets.clone()));
        let mut repeated = Instant::now();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loop {
                let joined = std::mem::take(&mut *group.joining.lock().unwrap());
                for mut v in joined {
                    v.announce(capture.size(), capture.packed());
                    let kbps = v.shared.kbps.load(Ordering::Relaxed);
                    let own = (lanes.len() < secpar_host_core::lanes::MAX_LANES).then(|| capture.add_lane(kbps)).flatten();
                    match own {
                        Some(id) => {
                            lanes.push(Lane { id, viewers: vec![v], kbps, key: true, frame: 0, watch: Default::default() });
                            eprintln!("secpar: the viewer gets its own encoder ({} encoders)", lanes.len());
                        }
                        None => {
                            let rates: Vec<u32> = lanes.iter().map(|l| l.kbps).collect();
                            let i = secpar_host_core::lanes::closest(&rates, kbps).unwrap_or(0);
                            lanes[i].viewers.push(v);
                            eprintln!("secpar: the viewer shares encoder {} ({} kbps)", i + 1, rates[i]);
                        }
                    }
                    let watching: usize = lanes.iter().map(|l| l.viewers.len()).sum();
                    eprintln!("secpar: a viewer joined the shared stream ({watching} watching)");
                }
                for l in &mut lanes {
                    l.viewers.retain(Viewer::keep);
                }
                // The chain's own encoder can't be taken off: when its viewers leave, another
                // lane's viewers move onto it and that lane's encoder goes.
                if lanes[0].viewers.is_empty() {
                    if let Some(i) = (1..lanes.len()).rev().find(|&i| !lanes[i].viewers.is_empty()) {
                        let other = lanes.remove(i);
                        capture.remove_lane(other.id);
                        lanes[0].absorb(other);
                    }
                }
                let before = lanes.len();
                lanes.retain(|l| {
                    let keep = l.id == 0 || !l.viewers.is_empty();
                    if !keep {
                        capture.remove_lane(l.id);
                    }
                    keep
                });
                if lanes.len() < before {
                    eprintln!("secpar: {} encoders after a viewer left", lanes.len());
                }
                if listening.is_some() {
                    let mut t = targets.lock().unwrap();
                    t.clear();
                    t.extend(lanes.iter().flat_map(|l| l.viewers.iter()).filter(|v| v.gate.as_ref().is_none_or(|g| g.view())).map(|v| super::cursor::Target {
                        shared: v.shared.clone(),
                        out: v.out.clone(),
                        picture: v.picture.clone(),
                    }));
                    drop(t);
                    if repeated.elapsed() >= Duration::from_millis(500) {
                        repeated = Instant::now();
                        super::cursor::repeat(&group.portal.pointer, &targets);
                    }
                }
                if lanes.iter().all(|l| l.viewers.is_empty()) {
                    if group.close(false) {
                        return None;
                    }
                    continue;
                }
                for l in &mut lanes {
                    for v in &mut l.viewers {
                        // A viewer starts on a key frame of its lane: the first one after its address is known.
                        if !v.started && !v.key_asked && v.peer() {
                            v.key_asked = true;
                            l.key = true;
                        }
                    }
                }
                if !lanes.iter().flat_map(|l| l.viewers.iter()).any(Viewer::peer) {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                // A shared picture keeps its size until one viewer has it alone.
                if lanes.len() == 1 && lanes[0].viewers.len() == 1 {
                    let wanted = lanes[0].viewers[0].resize.lock().unwrap().take();
                    if let Some(wanted) = wanted {
                        // the encoder renegotiates on the new size and opens with a keyframe
                        if let Some((w, h)) = capture.set_size(wanted) {
                            eprintln!("secpar: stream is now {w}x{h} (asked for {}x{})", wanted.0, wanted.1);
                            let mut i = group.info.lock().unwrap();
                            (i.size, i.packed) = ((w, h), capture.packed());
                            drop(i);
                            lanes[0].viewers[0].announce((w, h), capture.packed());
                            lanes[0].key = true;
                        }
                    }
                }
                for l in &mut lanes {
                    // The lowest bitrate this lane's viewers' links take.
                    let wanted = l.viewers.iter().map(|v| v.shared.kbps.load(Ordering::Relaxed)).min().unwrap_or(l.kbps);
                    if wanted != l.kbps && wanted > 0 {
                        l.kbps = wanted;
                        capture.set_lane_bitrate(l.id, wanted);
                        eprintln!("secpar: bitrate {wanted} kbps (encoder {})", l.id + 1);
                    }
                    for v in &l.viewers {
                        l.key |= v.shared.idr.swap(false, Ordering::Relaxed);
                    }
                    if std::mem::take(&mut l.key) {
                        l.watch.asked(Instant::now());
                        capture.lane_keyframe(l.id);
                    }
                }
                // A friend never follows the owner onto the lock screen.
                let locked = lanes.iter().flat_map(|l| l.viewers.iter()).any(|v| v.gate.is_some()) && crate::lock::locked_or_unknown();
                for v in lanes.iter().flat_map(|l| l.viewers.iter()) {
                    if let Some(g) = v.gate.as_ref().filter(|g| locked || !g.view()) {
                        g.close_because("locked");
                    }
                }
                // The chain's own encoder paces the loop; the others' frames of the same picture
                // follow it within a few milliseconds.
                for i in 0..lanes.len() {
                    let mut wait = if i == 0 { Duration::from_millis(100) } else { Duration::from_millis(4) };
                    loop {
                        let frame = match capture.lane_frame(lanes[i].id, wait) {
                            Ok(Some(f)) => f,
                            Ok(None) => break,
                            Err(error) => return Some(error),
                        };
                        let l = &mut lanes[i];
                        let fh = FrameHeader { refresh: false, len: frame.data.len() as u32, capture_us: frame.capture_us, keyframe: frame.key, codec: info.codec };
                        // The encoder's viewers share its packets, so they carry the most parity any of them needs.
                        let fec = l.viewers.iter().map(|v| v.shared.fec.load(Ordering::Relaxed)).max().unwrap_or(15);
                        let packets: Packets = Arc::new(packetize(l.frame, &fh, &frame.data, fec as usize));
                        for v in l.viewers.iter_mut().filter(|v| v.gate.as_ref().is_none_or(|g| g.view())) {
                            v.deliver(&packets, frame.key);
                        }
                        l.frame = l.frame.wrapping_add(1);
                        if l.watch.frame(frame.key, Instant::now()) {
                            // Asked again at once: a viewer may still be waiting for its first picture.
                            l.key = true;
                            capture.ignores_requests();
                        }
                        if i == 0 {
                            stats.add(&frame.data, frame.key, frame.capture_us, fec);
                            if let Some(line) = stats.line() {
                                eprintln!("secpar: video {line}");
                            }
                            break;
                        }
                        wait = Duration::ZERO; // then whatever else is ready
                    }
                }
            }
        }));
        if let Some(id) = listening {
            group.portal.pointer.unlisten(id);
        }
        targets.lock().unwrap().clear();
        let why = match outcome {
            Ok(error) => error,
            Err(_) => Some("Desktop capture stopped unexpectedly.".to_string()),
        };
        group.close(true);
        let viewers: Vec<Viewer> = lanes.into_iter().flat_map(|l| l.viewers).collect();
        for v in &viewers {
            if let Some(why) = &why {
                v.out.send(ServerMsg::error("capture_failed", why, Some("stream.start")));
            }
            v.end();
        }
        drop(viewers);
        drop(capture);
        if group.orphaned.load(Ordering::Relaxed) {
            let portal = group.portal.clone();
            if let Some(rt) = runtime {
                rt.spawn(async move {
                    let _ = portal.close().await;
                });
            }
        }
    });
}

/// Every 10 s, what the first encoder sent: frames, rate, time from capture to sending, key
/// frames and parity, so Send logs show whether a low frame rate comes from this PC.
#[derive(Default)]
struct Stats {
    since: Option<std::time::Instant>,
    frames: u32,
    keys: u32,
    bytes: u64,
    delay_us: u64,
    delay_max_us: u64,
    fec: u8,
}
impl Stats {
    fn add(&mut self, data: &[u8], key: bool, capture_us: u64, fec: u8) {
        self.since.get_or_insert_with(std::time::Instant::now);
        let delay = crate::now_us().saturating_sub(capture_us);
        self.frames += 1;
        self.keys += u32::from(key);
        self.bytes += data.len() as u64;
        self.delay_us += delay;
        self.delay_max_us = self.delay_max_us.max(delay);
        self.fec = self.fec.max(fec);
    }
    fn line(&mut self) -> Option<String> {
        let secs = self.since?.elapsed().as_secs_f64();
        if secs < 10.0 {
            return None;
        }
        let line = format!(
            "{:.0} fps {:.1} Mbps, capture to send {:.1} ms avg {:.1} max, {} key frames, fec up to {}%",
            self.frames as f64 / secs,
            self.bytes as f64 * 8.0 / secs / 1e6,
            self.delay_us as f64 / self.frames.max(1) as f64 / 1000.0,
            self.delay_max_us as f64 / 1000.0,
            self.keys,
            self.fec
        );
        *self = Self::default();
        Some(line)
    }
}
