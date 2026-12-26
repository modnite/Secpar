//! Viewers of one screen share its capture and encoder, as on Windows hosts: a laptop's GPU runs
//! one 60 fps encode easily and three side by side poorly.
use super::busy::Give;
use crate::capture::{Change, Look};
use super::*;
use secpar_host_core::bitrate::full_colour_for;
use secpar_host_core::guest_policy::Gate;
use secpar_host_core::limits::StreamPermit;

/// One frame's packets, shared by every viewer's sending thread.
pub(super) type Packets = Arc<Vec<(Header, Vec<u8>)>>;
/// A frame's packets and when its encoding began and ended (host clock, µs).
pub(super) type Outgoing = (Packets, (u64, u64));

/// What a pipeline streams; a joining viewer's `stream.ready` comes from it.
#[derive(Clone)]
pub(super) struct Info {
    pub codec: Codec,
    pub codec_name: String,
    pub size: (u32, u32),
    /// The display's own size.
    pub native: (u32, u32),
    pub fps: u32,
    pub packed: bool,
    /// Full colour was refused or too slow here: not tried again for other viewers.
    pub no_colour: bool,
    /// It was left out because an earlier stream showed it to be too slow.
    pub known_slow: bool,
    /// The processor encodes.
    pub software: bool,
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
    pub rate: Arc<Mutex<Option<super::Rate>>>,
    pub max_kbps: u32,
    pub chroma444: bool,
    /// Rather a smaller picture than fewer frames.
    pub smooth: bool,
    /// The frame rate it asked for with `stream.rate`, until it has an encoder alone. The size waits
    /// in `resize`.
    pub fps_asked: Option<u32>,
    /// The size and frame rate it asked for last.
    pub wants: ((u32, u32), u32),
    /// To its sending thread, which paces the packets out.
    pub send: std::sync::mpsc::SyncSender<Outgoing>,
    pub announced: ((u32, u32), bool, u32),
    /// Frames go out from the first key frame on: a viewer joining mid-stream can't decode before it.
    pub started: bool,
    pub key_asked: bool,
    /// A frame was left out because its sending is behind: nothing more until a key frame or a repair.
    pub behind: bool,
    /// The first frame it wasn't sent for that.
    pub skipped: Option<u32>,
    /// Where its pointer positions go, once the frames' metadata reports them.
    pub pointer: Option<Arc<super::cursor::Mail>>,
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

    /// The format its frames come in from now on. True when it was another one.
    fn speak(&mut self, name: &str) -> bool {
        match &mut self.ready {
            ServerMsg::StreamReady { codec, .. } if codec != name => {
                *codec = name.into();
                true
            }
            _ => false,
        }
    }

    /// It shares another's picture for now. Its own comes once it has an encoder alone.
    fn waits(&mut self) {
        self.resize.lock().unwrap().get_or_insert(self.wants.0);
        self.fps_asked = Some(self.wants.1);
    }

    /// The picture it asked for.
    fn look(&self, packed: bool) -> Look {
        Look { packed, size: self.wants.0, fps: self.wants.1.clamp(1, 120) }
    }

    /// What holds the picture back, for its `stream.ready`. True when that is new.
    fn limited(&mut self, limit: Option<&str>) -> bool {
        match &mut self.ready {
            ServerMsg::StreamReady { encoder, .. } if encoder.as_deref() != limit => {
                *encoder = limit.map(Into::into);
                true
            }
            _ => false,
        }
    }

    /// A `stream.ready` when the picture differs from the last one this viewer got (or `always`: the
    /// answer to `stream.rate`). `off`: why full colour is off, for a viewer who asked for it.
    fn announce(&mut self, size: (u32, u32), packed: bool, fps: u32, off: Option<&str>, always: bool) {
        self.shared.every.store(1_000_000 / fps.max(1), Ordering::Relaxed);
        if self.announced == (size, packed, fps) && !always {
            return;
        }
        self.announced = (size, packed, fps);
        self.picture.store(pack_size(size.0, size.1), Ordering::Relaxed);
        if let ServerMsg::StreamReady { codec, encoder, port, session, key, cands, .. } = &self.ready {
            self.out.send(ServerMsg::StreamReady { chroma: packed.then(|| "444".into()), colour: off.filter(|_| !packed && self.chroma444).map(Into::into), encoder: encoder.clone(), codec: codec.clone(), w: size.0, h: size.1, fps, port: *port, session: *session, key: key.clone(), cands: cands.clone() });
        }
    }

    /// Frame `id`. `kept`: it was made from that one alone.
    fn deliver(&mut self, id: u32, packets: &Packets, made: (u64, u64), key: bool, kept: Option<u32>) {
        // One that went silent takes no turn in the sending order; it comes back with a key frame.
        let quiet = self.shared.quiet.load(Ordering::Relaxed);
        self.started &= !quiet;
        if !self.peer() || quiet || !(self.started || key) {
            return;
        }
        let heals = self.skipped.zip(kept).is_some_and(|(skipped, kept)| kept != skipped && super::older(Some(kept), skipped) == kept);
        if self.behind && !key && !heals {
            return;
        }
        self.started = true;
        self.shared.waiting.fetch_add(1, Ordering::Relaxed);
        let sent = self.send.try_send((packets.clone(), made));
        if sent.is_err() {
            self.shared.waiting.fetch_sub(1, Ordering::Relaxed);
        }
        // Full only when its sending is frames behind. What follows a missing frame can't be shown.
        self.behind = matches!(sent, Err(std::sync::mpsc::TrySendError::Full(_)));
        self.skipped = self.behind.then(|| if key { id } else { self.skipped.unwrap_or(id) });
    }

    /// Whether to ask for the key frame it waits for: once there is room to send one.
    fn catches_up(&self) -> bool {
        self.behind && self.shared.waiting.load(Ordering::Relaxed) <= 1 && self.shared.key_due()
    }

    /// Before it leads a capture of its own after all: what that one streams, in place of what it
    /// was about to join.
    pub(super) fn starts_over(&mut self, info: &Info) {
        self.speak(&info.codec_name);
        if let ServerMsg::StreamReady { chroma, colour, w, h, fps, .. } = &mut self.ready {
            (*w, *h, *fps, *chroma) = (info.size.0, info.size.1, info.fps, info.packed.then(|| "444".into()));
            *colour = full_colour_for(self.chroma444, self.max_kbps, info.size, info.fps, info.no_colour).1.map(Into::into);
        }
        self.announced = (info.size, info.packed, info.fps);
        self.picture.store(pack_size(info.size.0, info.size.1), Ordering::Relaxed);
        self.shared.every.store(1_000_000 / info.fps.max(1), Ordering::Relaxed);
        *self.resize.lock().unwrap() = None;
        self.fps_asked = None;
    }
}

/// One frame's packets over about 4 ms, so a burst doesn't overflow Wi-Fi queues (less between
/// two cables, see [`secpar_host_core::spread`]).
pub(super) fn pace(shared: &Shared, packets: &[(Header, Vec<u8>)]) {
    let count = packets.len().div_ceil(shared.spread.ms() as usize + 1).max(1);
    let every = Duration::from_micros(shared.every.load(Ordering::Relaxed) as u64);
    let shares = shared.peer.lock().unwrap().is_some_and(|p| !shared.link.crosses_relay(&p) && !secpar_host_core::uplink::is_local(p.ip()));
    let start = shared.turn.next(Instant::now(), packets.len(), every, shares);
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
pub(super) struct Lane {
    /// The capture's lane id (0: the chain's own encoder).
    id: u32,
    pub viewers: Vec<Viewer>,
    kbps: u32,
    /// When that was set.
    rated: Option<Instant>,
    /// Its picture, but for the first lane's: that is the chain's own ([`look`]).
    size: (u32, u32),
    fps: u32,
    /// It has given a picture.
    gave: bool,
    /// Its frames carry 4:4:4 packed; if not, why, for viewers who asked for it.
    pub packed: bool,
    off: Option<&'static str>,
    thin: secpar_host_core::speed::Thin,
    /// Its next frame must be a key frame.
    pub key: bool,
    /// Frame ids are per lane: each viewer sees one lane's frames, in order.
    frame: u32,
    /// Whether the encoder answers those requests.
    watch: crate::capture::KeyWatch,
    /// Its encoder keeps a picture a second to heal losses from, and the last one that went out.
    keeps: bool,
    kept: secpar_host_core::care::Kept,
}

impl Lane {
    fn new(id: u32, viewers: Vec<Viewer>, kbps: u32, look: Look, off: Option<&'static str>) -> Lane {
        Lane { id, viewers, kbps, rated: None, size: look.size, fps: look.fps, gave: false, packed: look.packed, off, thin: Default::default(), key: true, frame: 0, watch: Default::default(), keeps: false, kept: Default::default() }
    }

    /// What its viewers miss: the next frame heals it, or is a key frame.
    fn asks(&mut self, capture: &Capture) {
        let (mut lost, mut due) = (None, false);
        for v in &self.viewers {
            self.key |= v.shared.idr.swap(false, Ordering::Relaxed);
            let said = v.shared.lost.lock().unwrap().take();
            let skipped = v.catches_up().then(|| {
                due = true;
                v.skipped
            }).flatten();
            for id in said.into_iter().chain(skipped) {
                lost = Some(super::older(lost, id));
            }
        }
        if self.key || (lost.is_none() && !due) {
            return;
        }
        if self.keeps && self.kept.heals(capture.kept(self.id), lost) {
            capture.go_back(self.id);
        } else {
            self.key = due || self.viewers.iter().any(|v| v.shared.key_due());
        }
    }

    /// Another lane's viewers move here, where nobody is, to the picture they have.
    fn take_over(&mut self, other: Lane) {
        self.frame = secpar_host_core::lanes::later_id(self.frame, other.frame);
        for mut v in other.viewers {
            (v.started, v.key_asked) = (false, false);
            self.viewers.push(v);
        }
        self.key = true;
    }

    /// Takes in another lane's viewers. They start again on this lane's next key frame, with ids
    /// past the ones they had (clients drop older ids).
    fn absorb(&mut self, other: Lane) {
        self.frame = secpar_host_core::lanes::later_id(self.frame, other.frame);
        for mut v in other.viewers {
            (v.started, v.key_asked) = (false, false);
            v.waits();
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

/// The open pipeline a viewer of `display` can join, with a codec it decodes. Colour is per viewer.
/// A new screen pick ("new") always gets its own.
pub(super) fn find(display: &str, codecs: &[String]) -> Option<(Arc<Group>, Info)> {
    if display == "new" {
        return None;
    }
    GROUPS.lock().unwrap().iter().find_map(|g| {
        let info = g.info.lock().unwrap().clone();
        let fits = !g.closed.load(Ordering::Relaxed)
            && g.display == display
            && codecs.iter().any(|c| c.eq_ignore_ascii_case(&info.codec_name));
        fits.then(|| (g.clone(), info))
    })
}

/// What a viewer who joins will get, for its first `stream.ready`: the picture it asked for.
pub(super) fn own_picture(info: &mut Info, size: (u32, u32), fps: u32) {
    if !ONE_PICTURE.load(Ordering::Relaxed) {
        (info.size, info.fps) = (crate::capture::picture(info.native, size, false), fps.clamp(1, 120));
    }
}

/// The turn to look for a pipeline of `display` and open one: held until it can be found.
pub(super) async fn opening(display: &str) -> tokio::sync::OwnedMutexGuard<()> {
    static TURNS: Mutex<Vec<(String, Arc<tokio::sync::Mutex<()>>)>> = Mutex::new(Vec::new());
    let turn = {
        let mut turns = TURNS.lock().unwrap();
        turns.retain(|(d, t)| d == display || Arc::strong_count(t) > 1);
        match turns.iter().find(|(d, _)| d == display) {
            Some((_, t)) => t.clone(),
            None => {
                turns.push((display.into(), Arc::default()));
                turns[turns.len() - 1].1.clone()
            }
        }
    };
    turn.lock_owned().await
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

/// Whether the encoder gets a new bitrate now. With `costly` every change starts it over with a key
/// frame, and a link that opens up asks for a little more every second: rises wait until they add up.
fn due(now: u32, wanted: u32, since: Option<Duration>, costly: bool) -> bool {
    if wanted == 0 || wanted == now {
        return false;
    }
    let since = since.unwrap_or(Duration::MAX);
    !costly || wanted < now || since >= Duration::from_secs(10) || (since >= Duration::from_secs(2) && wanted as u64 * 5 >= now as u64 * 6)
}

fn codec_of(name: &str) -> Codec {
    if name == "hevc" { Codec::Hevc } else { Codec::H264 }
}

/// A lane's picture. The first one's is the chain's, which also changes by itself (`busy`).
fn look(capture: &Capture, l: &Lane) -> Look {
    if l.id == 0 { capture.look() } else { Look { packed: l.packed, size: l.size, fps: l.fps } }
}

/// Its size on the wire's terms, and its frame rate.
fn shown(capture: &Capture, l: &Lane) -> ((u32, u32), u32) {
    if l.id == 0 { (capture.size(), capture.fps()) } else { (capture.picture(look(capture, l)), l.fps) }
}

/// Set when an encoder with a picture of its own never gave one: everybody gets the first one's then.
static ONE_PICTURE: AtomicBool = AtomicBool::new(false);

/// After the capture took another encoder by itself: the lanes go on with the new chain, and every
/// viewer hears about its format and colour.
fn changed_encoder(capture: &mut Capture, lanes: &mut Vec<Lane>) {
    if lanes[0].packed && !capture.packed() {
        lanes[0].off = Some("encoder");
    }
    (lanes[0].packed, lanes[0].kbps) = (capture.packed(), capture.kbps());
    again(capture, lanes);
    for l in lanes.iter_mut() {
        let (size, fps) = shown(capture, l);
        for v in &mut l.viewers {
            // Frames in the new format only from its key frame on.
            (v.started, v.key_asked) = (false, false);
            let always = v.speak(capture.codec());
            v.announce(size, l.packed, fps, l.off, always);
        }
    }
}

/// Starts the pipeline for its first viewer on its own thread.
pub(super) fn lead(mut capture: Capture, display: String, info: Info, portal: Arc<Portal>, first: Viewer) {
    let group = Arc::new(Group { display, info: Mutex::new(info.clone()), portal, orphaned: AtomicBool::new(false), joining: Mutex::default(), closed: AtomicBool::new(false) });
    GROUPS.lock().unwrap().push(group.clone());
    let runtime = tokio::runtime::Handle::try_current().ok();
    let full_speed = runtime.as_ref().map(crate::power::hold);
    std::thread::spawn(move || {
        let _full_speed = full_speed;
        // One encoder per viewer (see `secpar_host_core::lanes`): lane 0 is the chain's own
        // encoder, the others hang off its tee. Each lane's bitrate and key frames follow only
        // its own viewers, so a far-off viewer no longer pulls a nearby one down with it.
        let off = first_reason(&first, &info);
        let mut lanes = vec![Lane::new(0, vec![first], capture.kbps(), capture.look(), off)];
        let mut no_colour = info.no_colour;
        // A new chain that would not start: not tried again until the viewers change.
        let mut stuck = false;
        let mut load = Load::default();
        // Encoders this computer runs at once: fewer after too many were too slow, or one failed.
        let mut most_lanes = secpar_host_core::lanes::MAX_LANES;
        let mut busy = super::busy::Busy::new(info.known_slow);
        let mut again = secpar_host_core::lanes::Again::default();
        // Viewers whose encoder needs a new chain, and a change of colour that does. The new chain
        // starts beside the running one, so whoever watches already notices nothing.
        let mut waiting: Vec<Viewer> = Vec::new();
        let mut giving: Option<Give> = None;
        // Since when, the pictures encoded and the time every lane together took for them.
        let mut cost = (Instant::now(), 0u32, Duration::ZERO);
        // A panic in here must end these streams and say why. It would otherwise end only this
        // thread and leave the sessions open with a picture that never moves.
        let mut stats = Stats::default();
        // The pointer from the frames' metadata goes to the viewers as the compositor reports it.
        let targets: Arc<Mutex<Vec<super::cursor::Target>>> = Arc::default();
        let listening = (group.portal.cursor == CursorMode::Metadata).then(|| super::cursor::forward(&group.portal.pointer, targets.clone()));
        let mut repeated = Instant::now();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            'stream: loop {
                capture.forget_unwanted();
                let mut joined = std::mem::take(&mut waiting);
                joined.append(&mut group.joining.lock().unwrap());
                for mut v in joined {
                    if !v.keep() {
                        continue;
                    }
                    if lanes.iter().any(|l| !l.viewers.is_empty()) && !seat_ready(&mut capture, &lanes, &v, no_colour) {
                        waiting.push(v);
                        continue;
                    }
                    stuck = false;
                    if v.speak(capture.codec()) {
                        // The format changed while it was on its way in.
                        v.announce(capture.size(), capture.packed(), capture.fps(), None, true);
                    }
                    seat(&mut capture, &mut lanes, v, &mut no_colour);
                    let watching: usize = lanes.iter().map(|l| l.viewers.len()).sum();
                    eprintln!("secpar: a viewer joined the shared stream ({watching} watching)");
                }
                let watched_by = |lanes: &[Lane]| lanes.iter().map(|l| l.viewers.len()).sum::<usize>();
                let viewers = watched_by(&lanes);
                for l in &mut lanes {
                    l.viewers.retain(Viewer::keep);
                }
                let left = watched_by(&lanes) < viewers;
                stuck |= !lead_lane(&mut capture, &mut lanes, stuck);
                let before = lanes.len();
                lanes.retain(|l| {
                    let keep = l.id == 0 || !l.viewers.is_empty();
                    if !keep {
                        capture.remove_lane(l.id);
                    }
                    keep
                });
                if lanes.len() < before {
                    stuck = false;
                    eprintln!("secpar: {} encoders after a viewer left", lanes.len());
                }
                // Viewers that share an encoder because there were too many: with one less, there
                // is room again.
                if left && lanes.len() < most_lanes {
                    part(&mut capture, &mut lanes, &mut no_colour);
                }
                if listening.is_some() {
                    let mut t = targets.lock().unwrap();
                    t.clear();
                    t.extend(lanes.iter_mut().flat_map(|l| l.viewers.iter_mut()).filter(|v| v.gate.as_ref().is_none_or(|g| g.view())).map(|v| super::cursor::Target {
                        pointer: v.pointer.get_or_insert_with(|| super::cursor::mail(&v.shared)).clone(),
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
                    if waiting.is_empty() && group.close(false) {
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
                for v in lanes.iter_mut().flat_map(|l| l.viewers.iter_mut()) {
                    if let Some(size) = *v.resize.lock().unwrap() {
                        v.wants.0 = size;
                    }
                }
                // An encoder that several share keeps its picture until one viewer has it alone.
                if pictures(&mut capture, &mut lanes) {
                    load = Load::default();
                }
                if lanes.len() == 1 && lanes[0].viewers.len() == 1 {
                    let wanted = *lanes[0].viewers[0].resize.lock().unwrap();
                    if let Some(wanted) = wanted.filter(|&size| capture.prepared(Change { size: Some(size), ..Change::default() }, &[])) {
                        lanes[0].viewers[0].resize.lock().unwrap().take_if(|w| *w == wanted);
                        busy.resized();
                        // the encoder renegotiates on the new size and opens with a keyframe
                        if let Some((w, h)) = capture.set_size(wanted) {
                            eprintln!("secpar: stream is now {w}x{h} (asked for {}x{})", wanted.0, wanted.1);
                            lanes[0].packed = capture.packed();
                            lanes[0].key = true;
                        }
                    }
                }
                if rates(&mut capture, &mut lanes, &mut no_colour) {
                    busy.colour_by_hand();
                }
                if let Some(give) = giving.take_if(|g| change_ready(&mut capture, &lanes, *g)) {
                    if give == Give::ColourBack {
                        colour_back(&mut capture, &mut lanes, &mut no_colour);
                    } else {
                        all_plain(&mut capture, &mut lanes);
                    }
                    load = Load::default();
                    busy.restart();
                }
                if giving.is_none() && lanes.len() == 1 && !lanes[0].viewers.is_empty() {
                    match busy.review(&mut capture, &mut lanes[0], Instant::now()) {
                        Some(Give::Codec) => {
                            eprintln!("secpar: this GPU encodes HEVC slower than {} fps; going on in H.264", capture.fps());
                            changed_encoder(&mut capture, &mut lanes);
                        }
                        Some(Give::LowPower) => {
                            eprintln!("secpar: the encoder is too slow for {} fps; going on with {}", capture.fps(), capture.encoder_name());
                            changed_encoder(&mut capture, &mut lanes);
                        }
                        Some(Give::Colour) => {
                            eprintln!("secpar: full colour is too slow for {} fps here; 4:2:0", capture.fps());
                            no_colour = true;
                            giving = Some(Give::Colour);
                        }
                        Some(Give::ColourBack) => giving = Some(Give::ColourBack),
                        None => {}
                    }
                } else {
                    busy.restart();
                }
                let limit = busy.limit(capture.encoder_name());
                let ids: Vec<(u32, u32)> = lanes.iter().filter(|l| !l.viewers.is_empty()).map(|l| (l.id, shown(&capture, l).1)).collect();
                if ids.len() > 1 {
                    let mixed = lanes.iter().any(|l| l.packed) && lanes.iter().any(|l| !l.packed && !l.viewers.is_empty());
                    let late = load.late(ids, Instant::now(), || capture.arrived());
                    if mixed && late && giving.is_none() {
                        // Two colours at once cost a second conversion and a taller encode. When that
                        // makes frames run late, everyone gets 4:2:0.
                        eprintln!("secpar: full colour for some viewers and not others is too slow here; 4:2:0 for all");
                        no_colour = true;
                        giving = Some(Give::Colour);
                        load = Load::default();
                    } else if !mixed && (late || load.heavy()) {
                        if let Some((a, b)) = merge(&mut capture, &mut lanes) {
                            eprintln!("secpar: {} encoders are too slow for {} fps; the {a} and {b} kbps viewers now share one", lanes.len() + 1, capture.fps());
                            most_lanes = lanes.len();
                            again.folded(Instant::now());
                        }
                        load = Load::default();
                    }
                } else {
                    load = Load::default();
                }
                if cost.0.elapsed() >= Duration::from_secs(3) {
                    let each = if cost.1 >= 10 { cost.2 / cost.1 } else { Duration::ZERO };
                    cost = (Instant::now(), 0, Duration::ZERO);
                    let shared = lanes.len() < secpar_host_core::lanes::MAX_LANES && lanes.iter().any(|l| l.viewers.len() > 1);
                    let shown = lanes.iter().map(|l| shown(&capture, l).1);
                    let most = shown.chain(lanes.iter().flat_map(|l| l.viewers.iter().map(|v| v.wants.1.min(120)))).max().unwrap_or(1);
                    if shared && !busy.slow && again.due(each, lanes.len(), Duration::from_secs(1) / most.max(1), Instant::now()) {
                        eprintln!("secpar: encoding takes {:.1} ms a frame; room for another encoder again", each.as_secs_f64() * 1000.);
                        let before = lanes.len();
                        part(&mut capture, &mut lanes, &mut no_colour);
                        most_lanes = most_lanes.max(lanes.len());
                        if lanes.len() == before {
                            again.folded(Instant::now());
                        }
                        busy.restart();
                    }
                }
                for l in &mut lanes {
                    let (size, fps) = shown(&capture, l);
                    for v in &mut l.viewers {
                        let news = v.limited(limit);
                        v.announce(size, l.packed, fps, l.off, news);
                    }
                }
                if giving.is_none() && follow_bitrate(&mut capture, &mut lanes, no_colour, Instant::now()) {
                    load = Load::default();
                    busy.restart();
                }
                {
                    let mut i = group.info.lock().unwrap();
                    (i.size, i.packed, i.fps, i.no_colour) = (capture.size(), capture.packed(), capture.fps(), no_colour);
                    if i.codec_name != capture.codec() {
                        (i.codec, i.codec_name) = (codec_of(capture.codec()), capture.codec().into());
                    }
                }
                for l in &mut lanes {
                    // The lowest bitrate this lane's viewers' links take.
                    // One that went silent holds nobody down.
                    let awake = l.viewers.iter().filter(|v| !v.shared.quiet.load(Ordering::Relaxed));
                    let wanted = awake.map(|v| v.shared.kbps.load(Ordering::Relaxed)).min().unwrap_or(l.kbps);
                    if due(l.kbps, wanted, l.rated.map(|t| t.elapsed()), capture.bitrate_costs_a_key()) {
                        (l.kbps, l.rated) = (wanted, Some(Instant::now()));
                        capture.set_lane_bitrate(l.id, wanted);
                        eprintln!("secpar: bitrate {wanted} kbps (encoder {})", l.id + 1);
                    }
                    l.keeps = capture.keep_pictures(l.id, l.viewers.iter().all(|v| v.shared.names_losses.load(Ordering::Relaxed)));
                    l.asks(&capture);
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
                // Whichever encoder has a frame: none waits for another.
                capture.wait_frame(Duration::from_millis(100));
                let mut failed = Vec::new();
                for i in 0..lanes.len() {
                    loop {
                        let frame = match capture.lane_frame(lanes[i].id, Duration::ZERO) {
                            Ok(Some(f)) => f,
                            Ok(None) => break,
                            Err(error) if i > 0 => {
                                eprintln!("secpar: encoder {} failed: {error}", lanes[i].id + 1);
                                failed.push(lanes[i].id);
                                break;
                            }
                            Err(error) => {
                                if !capture.go_on(&error) {
                                    return Some(error);
                                }
                                changed_encoder(&mut capture, &mut lanes);
                                busy.restart();
                                continue 'stream;
                            }
                        };
                        let l = &mut lanes[i];
                        let back = l.kept.back(l.frame, frame.mark);
                        let kept = (back > 0).then(|| l.frame.wrapping_sub(back as u32));
                        l.kept.sent(l.frame, frame.key, frame.mark);
                        let fh = FrameHeader { refresh: l.keeps, back, len: frame.data.len() as u32, capture_us: frame.capture_us, keyframe: frame.key, codec: codec_of(capture.codec()) };
                        // The encoder's viewers share its packets, so they carry the most parity any of them needs.
                        let fec = l.viewers.iter().map(|v| v.shared.fec.load(Ordering::Relaxed)).max().unwrap_or(15);
                        let packets: Packets = Arc::new(packetize(l.frame, &fh, &frame.data, fec as usize));
                        for v in l.viewers.iter_mut().filter(|v| v.gate.as_ref().is_none_or(|g| g.view())) {
                            v.deliver(l.frame, &packets, (frame.encode_us, frame.encoded_us), frame.key, kept);
                        }
                        (l.frame, l.gave) = (l.frame.wrapping_add(1), true);
                        let took = Duration::from_micros(frame.encoded_us.saturating_sub(frame.encode_us));
                        load.sent(l.id, took);
                        (cost.1, cost.2) = (cost.1 + (i == 0) as u32, cost.2 + took);
                        if l.watch.frame(frame.key, Instant::now()) {
                            // Asked again at once: a viewer may still be waiting for its first picture.
                            l.key = true;
                            capture.ignores_requests();
                        }
                        if i == 0 {
                            if frame.encode_us > frame.capture_us {
                                busy.frame(frame.encoded_us.saturating_sub(frame.encode_us));
                            }
                            stats.add(&frame.data, frame.key, frame.capture_us, fec);
                            if let Some(line) = stats.line() {
                                eprintln!("secpar: video {line}");
                            }
                        }
                    }
                }
                for id in failed {
                    drop_lane(&mut capture, &mut lanes, id, &mut no_colour);
                    most_lanes = lanes.len();
                    again.folded(Instant::now());
                    eprintln!("secpar: its viewers share another one ({} encoders)", lanes.len());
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
        let viewers: Vec<Viewer> = lanes.into_iter().flat_map(|l| l.viewers).chain(waiting).collect();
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

/// Why the first viewer's full colour is off, as its first `stream.ready` said.
fn first_reason(v: &Viewer, info: &Info) -> Option<&'static str> {
    if info.packed { None } else { full_colour_for(v.chroma444, v.max_kbps, info.size, info.fps, info.no_colour).1 }
}

/// The other encoders' bitrates and colours, for a new chain ([`Capture::prepared`]).
fn others(capture: &Capture, lanes: &[Lane], but: usize) -> Vec<(u32, Look)> {
    lanes.iter().enumerate().skip(1).filter(|&(i, l)| i != but && !l.viewers.is_empty()).map(|(_, l)| (l.kbps.max(1), look(capture, l))).collect()
}

/// What [`seat`] tries for a viewer: the picture it asked for, in full colour or not, and why not.
fn wanted(capture: &Capture, v: &Viewer, no_colour: bool) -> (Look, Option<&'static str>) {
    let mut look = if ONE_PICTURE.load(Ordering::Relaxed) { capture.look() } else { v.look(false) };
    let (full, off) = full_colour_for(v.chroma444, v.max_kbps, capture.picture(look), look.fps, no_colour);
    look.packed = full;
    (look, off)
}

/// An encoder for `look`, or else one in that colour with the first one's size and frame rate.
fn encoder(capture: &mut Capture, kbps: u32, look: Look) -> Option<(u32, Look)> {
    let as_first = Look { packed: look.packed, ..capture.look() };
    let id = capture.add_lane_with(kbps, look).map(|id| (id, look));
    id.or_else(|| if look == as_first { None } else { capture.add_lane_with(kbps, as_first).map(|id| (id, as_first)) })
}

/// Whether [`seat`] has its encoder without a pause for those already watching.
fn seat_ready(capture: &mut Capture, lanes: &[Lane], v: &Viewer, no_colour: bool) -> bool {
    let (want, _) = wanted(capture, v, no_colour);
    if lanes.len() < secpar_host_core::lanes::MAX_LANES {
        let kbps = v.shared.kbps.load(Ordering::Relaxed).max(1);
        return capture.prepared(Change { beside: Some(want.packed), ..Change::default() }, &[(kbps, want)]);
    }
    v.chroma444 || lanes.iter().any(|l| !l.packed) || change_ready(capture, lanes, Give::Colour)
}

/// Whether [`all_plain`] or [`colour_back`] can go ahead without a pause.
fn change_ready(capture: &mut Capture, lanes: &[Lane], give: Give) -> bool {
    let on = give == Give::ColourBack;
    if !on && lanes[0].packed {
        let plain: Vec<_> = others(capture, lanes, 0).into_iter().map(|(kbps, look)| (kbps, Look { packed: false, ..look })).collect();
        return capture.prepared(Change { colour: Some(false), ..Change::default() }, &plain);
    }
    !on || !can_be_back(capture, lanes) || capture.prepared(Change { colour: Some(true), ..Change::default() }, &[])
}

/// A joining viewer's own encoder while there is room for one, in its own colour; otherwise it
/// shares the one nearest its bitrate that it can show.
fn seat(capture: &mut Capture, lanes: &mut Vec<Lane>, mut v: Viewer, no_colour: &mut bool) {
    let kbps = v.shared.kbps.load(Ordering::Relaxed);
    let (want, off) = wanted(capture, &v, *no_colour);
    let room = lanes.len() < secpar_host_core::lanes::MAX_LANES;
    let mut own = room.then(|| encoder(capture, kbps, want)).flatten().map(|(id, look)| (id, look, off));
    if own.is_none() && room && want.packed {
        own = encoder(capture, kbps, Look { packed: false, ..want }).map(|(id, look)| (id, look, Some("encoder")));
    }
    match own {
        Some((id, look, off)) => {
            v.resize.lock().unwrap().take_if(|size| *size == look.size);
            v.fps_asked.take_if(|_| look.fps == v.wants.1.clamp(1, 120));
            lanes.push(Lane::new(id, vec![v], kbps, look, off));
            eprintln!("secpar: the viewer gets its own encoder ({} encoders)", lanes.len());
        }
        None => {
            share(capture, lanes, v, no_colour);
        }
    }
}

/// Puts a viewer on the encoder nearest its bitrate that it can show.
fn share(capture: &mut Capture, lanes: &mut Vec<Lane>, mut v: Viewer, no_colour: &mut bool) {
    v.waits();
    let kbps = v.shared.kbps.load(Ordering::Relaxed);
    if !lanes.iter().any(|l| v.chroma444 || !l.packed) {
        // Everyone else has full colour, which this viewer can't show.
        *no_colour = true;
        all_plain(capture, lanes);
    }
    let open: Vec<usize> = (0..lanes.len()).filter(|&i| v.chroma444 || !lanes[i].packed).collect();
    let rates: Vec<u32> = open.iter().map(|&i| lanes[i].kbps).collect();
    let Some(i) = secpar_host_core::lanes::closest(&rates, kbps).map(|i| open[i]) else {
        v.end();
        return;
    };
    lanes[i].viewers.push(v);
    eprintln!("secpar: the viewer shares encoder {} ({} kbps)", i + 1, lanes[i].kbps);
}

/// A lane whose encoder failed goes, and its viewers move to others.
fn drop_lane(capture: &mut Capture, lanes: &mut Vec<Lane>, id: u32, no_colour: &mut bool) {
    let Some(i) = lanes.iter().position(|l| l.id == id) else { return };
    let gone = lanes.remove(i);
    capture.remove_lane(id);
    let first = capture.look();
    let alone = !gone.gave && !capture.alike(Look { packed: gone.packed, ..first }, look(capture, &gone));
    if alone && !ONE_PICTURE.swap(true, Ordering::Relaxed) {
        eprintln!("secpar: no picture in another size or frame rate here; everyone gets the first one's");
    }
    for mut v in gone.viewers {
        (v.started, v.key_asked) = (false, false);
        let who = v.shared.clone();
        if alone {
            seat(capture, lanes, v, no_colour);
        } else {
            share(capture, lanes, v, no_colour);
        }
        if let Some((i, _)) = locate(lanes, &who) {
            let l = &mut lanes[i];
            l.frame = secpar_host_core::lanes::later_id(l.frame, gone.frame); // clients drop older ids
            l.key = true;
            if gone.packed && !l.packed {
                l.off.get_or_insert("encoder");
            }
        }
    }
}

/// Folds the two encoders nearest in bitrate, or two with the same picture, into one that keeps the
/// picture of whoever was there first; their bitrates.
fn merge(capture: &mut Capture, lanes: &mut Vec<Lane>) -> Option<(u32, u32)> {
    let rates: Vec<u32> = lanes.iter().map(|l| l.kbps).collect();
    // The chain's own encoder is the first lane, so it is never the one that goes.
    let (into, from) = {
        let pictures: Vec<_> = lanes.iter().map(|l| shown(capture, l)).collect();
        secpar_host_core::lanes::merge_alike(&rates, &pictures)?
    };
    let gone = lanes.remove(from);
    capture.remove_lane(gone.id);
    lanes[into].absorb(gone);
    Some((rates[into], rates[from]))
}

/// Gives a viewer that shares an encoder its own.
fn part(capture: &mut Capture, lanes: &mut Vec<Lane>, no_colour: &mut bool) {
    let shares: Vec<Vec<u32>> = lanes.iter().map(|l| l.viewers.iter().map(|v| v.shared.kbps.load(Ordering::Relaxed)).collect()).collect();
    let Some((i, n)) = secpar_host_core::lanes::split(&shares) else { return };
    let mut v = lanes[i].viewers.remove(n);
    (v.started, v.key_asked) = (false, false);
    let (who, seen) = (v.shared.clone(), lanes[i].frame);
    seat(capture, lanes, v, no_colour);
    if let Some((i, _)) = locate(lanes, &who) {
        lanes[i].frame = secpar_host_core::lanes::later_id(lanes[i].frame, seen); // clients drop older ids
    }
}

/// The chain's own encoder can't be taken off: when its viewers leave, another
/// lane's viewers move onto it and that lane's encoder goes. False when the chain could not change to the
/// colour that is left (`stuck`: it already failed).
fn lead_lane(capture: &mut Capture, lanes: &mut Vec<Lane>, stuck: bool) -> bool {
    if lanes[0].viewers.is_empty() {
        let own = capture.look();
        let left: Vec<usize> = (1..lanes.len()).rev().filter(|&i| !lanes[i].viewers.is_empty()).collect();
        let alike = left.iter().copied().find(|&i| capture.alike(look(capture, &lanes[i]), own));
        let same_colour = left.iter().copied().find(|&i| lanes[i].packed == own.packed);
        if let Some(i) = alike {
            let other = lanes.remove(i);
            capture.remove_lane(other.id);
            lanes[0].take_over(other);
        } else if let Some(i) = left.first().copied().filter(|_| !stuck) {
            // Only another picture is watched: the chain itself changes to it.
            let (look, off, kbps) = (look(capture, &lanes[i]), lanes[i].off, lanes[i].kbps);
            if !capture.prepared(Change { size: Some(look.size), fps: Some(look.fps), colour: Some(look.packed), beside: None }, &others(capture, lanes, i)) {
                return true; // they watch on until the new chain is there
            }
            if capture.set_look(look, kbps).is_some() {
                let other = lanes.remove(i);
                lanes[0].take_over(other);
                (lanes[0].packed, lanes[0].kbps) = (capture.packed(), kbps);
                lanes[0].off = if look.packed && !capture.packed() { Some("encoder") } else { off };
                again(capture, lanes);
            } else if let Some(i) = same_colour {
                // No room for a new one: the picture that is there, instead of an encoder for nobody.
                let other = lanes.remove(i);
                capture.remove_lane(other.id);
                lanes[0].absorb(other);
            } else {
                return false;
            }
        }
    }
    true
}

/// Where a viewer is: its lane and place in it.
fn locate(lanes: &[Lane], who: &Arc<Shared>) -> Option<(usize, usize)> {
    lanes.iter().enumerate().find_map(|(i, l)| l.viewers.iter().position(|v| Arc::ptr_eq(&v.shared, who)).map(|n| (i, n)))
}

/// Gives viewers the size and frame rate they asked for while others watch too, one change a pass.
/// Whoever is the only viewer gets them on the chain itself. True when an encoder changed.
fn pictures(capture: &mut Capture, lanes: &mut Vec<Lane>) -> bool {
    if lanes.len() < 2 || ONE_PICTURE.load(Ordering::Relaxed) {
        return false;
    }
    for i in 0..lanes.len() {
        let [v] = lanes[i].viewers.as_slice() else { continue };
        let size = *v.resize.lock().unwrap();
        if size.is_none() && v.fps_asked.is_none() {
            continue;
        }
        let now = look(capture, &lanes[i]);
        let want = Look { packed: lanes[i].packed, size: size.unwrap_or(now.size), fps: v.fps_asked.unwrap_or(now.fps).clamp(1, 120) };
        let kbps = lanes[i].kbps.max(1);
        let mut done = false;
        if !capture.alike(want, now) {
            if i == 0 {
                if !capture.prepared(Change { size: Some(want.size), fps: Some(want.fps), ..Change::default() }, &others(capture, lanes, 0)) {
                    continue;
                }
                done = capture.set_look(want, kbps).is_some();
                if done {
                    (lanes[0].packed, lanes[0].kbps) = (capture.packed(), capture.kbps());
                    again(capture, lanes);
                }
            } else if let Some(id) = capture.add_lane_with(kbps, want) {
                let l = &mut lanes[i];
                capture.remove_lane(std::mem::replace(&mut l.id, id));
                (l.size, l.fps, l.key, l.gave, l.watch) = (want.size, want.fps, true, false, Default::default());
                done = true;
            }
            eprintln!("secpar: encoder {} {} {:?} at {} fps", i + 1, if done { "now makes" } else { "could not change to" }, capture.picture(want), want.fps);
        }
        // Asked for and answered. One that was refused isn't tried again.
        let Some(v) = lanes.get_mut(i).and_then(|l| l.viewers.first_mut()) else { return done };
        v.resize.lock().unwrap().take_if(|s| Some(*s) == size);
        v.fps_asked = None;
        if done {
            return true;
        }
    }
    false
}

/// Applies what viewers asked for with `stream.rate`, without a restart. The frame rate changes here
/// for a viewer who has the picture alone, and in [`pictures`] for the others. True when full colour
/// or the frame rate was changed by hand.
fn rates(capture: &mut Capture, lanes: &mut Vec<Lane>, no_colour: &mut bool) -> bool {
    let mut by_hand = false;
    let everyone: Vec<Arc<Shared>> = lanes.iter().flat_map(|l| l.viewers.iter()).map(|v| v.shared.clone()).collect();
    for who in &everyone {
        let Some((i, n)) = locate(lanes, who) else { continue };
        if !rate_ready(capture, lanes, i, n, *no_colour) {
            continue;
        }
        let v = &mut lanes[i].viewers[n];
        let asked = v.rate.lock().unwrap().take();
        let mut colour = false;
        if let Some(r) = asked {
            eprintln!("secpar: the viewer asked for {} fps, {} kbps{}", r.fps, r.max_kbps, if r.chroma444 { ", full colour" } else { "" });
            colour = v.chroma444 != r.chroma444;
            if colour && r.chroma444 {
                *no_colour = false; // asked for by hand: try again
            }
            by_hand |= colour;
            (v.max_kbps, v.chroma444, v.smooth, v.fps_asked) = (r.max_kbps, r.chroma444, r.smooth, Some(r.fps));
            v.wants.1 = r.fps;
        }
        let fps = if everyone.len() == 1 && lanes.len() == 1 { lanes[i].viewers[n].fps_asked.take() } else { None };
        if asked.is_none() && fps.is_none() {
            continue;
        }
        if let Some(fps) = fps.filter(|&fps| fps != capture.fps()) {
            by_hand = true;
            if colour {
                lanes[i].thin.restart();
            }
            let v = &lanes[i].viewers[n];
            let (want, off) = colour_for(&lanes[i], (v.chroma444, v.max_kbps), capture.size(), fps, *no_colour);
            let done = if want == lanes[i].packed {
                capture.set_fps(fps)
            } else {
                let kbps = colour_kbps(v, want, capture.size(), fps);
                let done = capture.set_rate(fps, want, kbps);
                if done.is_some() {
                    *no_colour |= want && !capture.packed();
                    (lanes[i].kbps, lanes[i].off, lanes[i].watch) = (kbps, off, Default::default());
                }
                done
            };
            match done {
                Some(fps) => eprintln!("secpar: stream is now {fps} fps"),
                None => eprintln!("secpar: the stream could not change to {fps} fps"),
            }
            (lanes[i].packed, lanes[i].key) = (capture.packed(), true);
        }
        let v = &lanes[i].viewers[n];
        let max = v.max_kbps;
        // Full colour a slow encoder took away stays off until it is asked for again.
        if colour {
            lanes[i].thin.restart();
        }
        let v = &lanes[i].viewers[n];
        let (size, fps) = shown(capture, &lanes[i]);
        let (want, off) = colour_for(&lanes[i], (v.chroma444, max), size, fps, *no_colour);
        let least = secpar_host_core::bitrate::full_colour_kbps(size, fps);
        if want != lanes[i].packed {
            let kbps = colour_kbps(v, want, size, fps);
            recolour(capture, lanes, who, want, off, kbps, no_colour);
        } else if colour || lanes[i].viewers.len() == 1 {
            lanes[i].off = off;
        }
        // Its lane may be another one now.
        let Some((i, n)) = locate(lanes, who) else { continue };
        let (packed, off) = (lanes[i].packed, lanes[i].off);
        *who.limit.lock().unwrap() = Some((max, if packed { least } else { 0 }));
        let (size, fps) = shown(capture, &lanes[i]);
        lanes[i].viewers[n].announce(size, packed, fps, off, true);
    }
    by_hand
}

/// As [`full_colour_for`], but full colour that a thin link took away comes back by itself
/// ([`follow_bitrate`]) or when somebody asks for it by hand.
fn colour_for(l: &Lane, (chroma444, max): (bool, u32), size: (u32, u32), fps: u32, no_colour: bool) -> (bool, Option<&'static str>) {
    if chroma444 && !no_colour && l.thin.off() {
        return (false, Some("bitrate"));
    }
    full_colour_for(chroma444, max, size, fps, no_colour)
}

/// Full colour goes where the link stays too thin for it, and comes back with room. True when an
/// encoder changed.
fn follow_bitrate(capture: &mut Capture, lanes: &mut Vec<Lane>, no_colour: bool, now: Instant) -> bool {
    let due = |l: &mut Lane| {
        let allowed = !no_colour && l.viewers.iter().all(|v| v.chroma444);
        let watched = l.viewers.iter().any(|v| !v.shared.quiet.load(Ordering::Relaxed));
        let (size, fps) = shown(capture, l);
        l.thin.review(l.packed, allowed, l.kbps, size, fps, now).filter(|_| watched)
    };
    let Some((i, on)) = lanes.iter_mut().enumerate().find_map(|(i, l)| Some((i, due(l)?))) else { return false };
    let kbps = lanes[i].kbps.max(1);
    let mut fresh = false;
    let done = if i == 0 {
        if !capture.prepared(Change { colour: Some(on), ..Change::default() }, &others(capture, lanes, 0)) {
            return false;
        }
        fresh = capture.set_colour(on, kbps).is_some();
        fresh && capture.packed() == on
    } else {
        let want = Look { packed: on, ..look(capture, &lanes[i]) };
        if !capture.prepared(Change { beside: Some(on), ..Change::default() }, &[(kbps, want)]) {
            return false;
        }
        match capture.add_lane_with(kbps, want) {
            Some(id) => {
                capture.remove_lane(std::mem::replace(&mut lanes[i].id, id));
                (lanes[i].key, lanes[i].watch) = (true, Default::default());
                true
            }
            None => false,
        }
    };
    // One that would not start is tried again later, as after another drop.
    lanes[i].thin.changed(on && done);
    if done {
        eprintln!("secpar: {kbps} kbps {}", if on { "has room for full colour again; switching back" } else { "is too little for full colour; 4:2:0" });
        (lanes[i].packed, lanes[i].off) = (on, (!on).then_some("bitrate"));
    }
    if fresh {
        lanes[0].packed = capture.packed();
        again(capture, lanes);
    }
    done
}

/// The bitrate a viewer's encoder starts with in its new colour.
fn colour_kbps(v: &Viewer, full: bool, size: (u32, u32), fps: u32) -> u32 {
    let now = v.shared.kbps.load(Ordering::Relaxed);
    if full { now.max(secpar_host_core::bitrate::full_colour_kbps(size, fps)) } else { now }.min(v.max_kbps)
}

/// Whether what a viewer asked for with `stream.rate` can be had without a pause.
fn rate_ready(capture: &mut Capture, lanes: &[Lane], i: usize, n: usize, no_colour: bool) -> bool {
    let v = &lanes[i].viewers[n];
    let asked = *v.rate.lock().unwrap();
    let alone = lanes.len() == 1 && lanes[0].viewers.len() == 1;
    let (max, chroma444, fps) = match asked {
        Some(r) => (r.max_kbps, r.chroma444, Some(r.fps)),
        None if alone && v.fps_asked.is_some() => (v.max_kbps, v.chroma444, v.fps_asked),
        None => return true,
    };
    let (size, now) = shown(capture, &lanes[i]);
    let fps = if alone { fps.unwrap_or(now) } else { now };
    let by_hand = chroma444 && !v.chroma444;
    let (want, _) = if chroma444 == v.chroma444 {
        colour_for(&lanes[i], (chroma444, max), size, fps, no_colour)
    } else {
        full_colour_for(chroma444, max, size, fps, no_colour && !by_hand)
    };
    if alone {
        capture.prepared(Change { fps: Some(fps), colour: Some(want), ..Change::default() }, &[])
    } else {
        want == lanes[i].packed || capture.prepared(Change { beside: Some(want), ..Change::default() }, &[(v.shared.kbps.load(Ordering::Relaxed).max(1), Look { packed: want, ..look(capture, &lanes[i]) })])
    }
}

/// Whether the one viewer can have full colour again.
fn can_be_back(capture: &Capture, lanes: &[Lane]) -> bool {
    let [l] = lanes else { return false };
    let [v] = l.viewers.as_slice() else { return false };
    let least = secpar_host_core::bitrate::full_colour_kbps(capture.size(), capture.fps());
    full_colour_for(v.chroma444, v.max_kbps, capture.size(), capture.fps(), false).0 && !l.packed && !l.thin.off() && l.kbps >= least
}

/// Full colour again after a slow encoder took it away, for a viewer who has the picture alone.
fn colour_back(capture: &mut Capture, lanes: &mut Vec<Lane>, no_colour: &mut bool) {
    if !can_be_back(capture, lanes) {
        return;
    }
    let (who, kbps) = (lanes[0].viewers[0].shared.clone(), lanes[0].kbps);
    *no_colour = false;
    eprintln!("secpar: encoding has room for full colour again; switching back");
    recolour(capture, lanes, &who, true, None, kbps, no_colour);
}

/// Gives one viewer the other colour. Alone, the chain itself changes; with others watching, the
/// viewer moves to an encoder of its own and theirs run on.
fn recolour(capture: &mut Capture, lanes: &mut Vec<Lane>, who: &Arc<Shared>, want: bool, off: Option<&'static str>, kbps: u32, no_colour: &mut bool) {
    let Some((i, n)) = locate(lanes, who) else { return };
    if lanes.len() == 1 && lanes[0].viewers.len() == 1 {
        let changed = capture.set_colour(want, kbps).is_some();
        let refused = want && !capture.packed();
        *no_colour |= refused;
        let l = &mut lanes[0];
        (l.packed, l.off) = (capture.packed(), if refused { Some("encoder") } else { off });
        if changed {
            (l.key, l.kbps, l.watch) = (true, kbps, Default::default());
        }
        return;
    }
    // An encoder nobody else uses goes when its viewer leaves it.
    let frees = i > 0 && lanes[i].viewers.len() == 1;
    let id = if lanes.len() < secpar_host_core::lanes::MAX_LANES || frees {
        capture.add_lane_with(kbps, Look { packed: want, ..look(capture, &lanes[i]) })
    } else {
        None
    };
    match id {
        Some(id) => {
            let mut v = lanes[i].viewers.remove(n);
            (v.started, v.key_asked) = (false, false);
            let mut l = Lane::new(id, vec![v], kbps, Look { packed: want, ..look(capture, &lanes[i]) }, off);
            l.frame = lanes[i].frame; // clients drop older ids
            lanes.push(l);
        }
        None if want => lanes[i].off = Some("encoder"),
        None => {}
    }
}

/// Everyone gets 4:2:0.
fn all_plain(capture: &mut Capture, lanes: &mut Vec<Lane>) {
    if lanes[0].packed {
        // The chain itself carries full colour: a new one, and the other encoders on it again.
        if capture.set_colour(false, lanes[0].kbps.max(1)).is_none() {
            return;
        }
        for l in lanes.iter_mut() {
            if std::mem::take(&mut l.packed) {
                l.off = Some("encoder");
            }
        }
        again(capture, lanes);
        return;
    }
    for i in (1..lanes.len()).rev().filter(|&i| lanes[i].packed).collect::<Vec<_>>() {
        capture.remove_lane(lanes[i].id);
        (lanes[i].packed, lanes[i].off) = (false, Some("encoder"));
        reopen(capture, lanes, i);
    }
}

/// After a new chain, which has only its own encoder: the others' again.
fn again(capture: &mut Capture, lanes: &mut Vec<Lane>) {
    (lanes[0].key, lanes[0].watch) = (true, Default::default());
    for i in (1..lanes.len()).rev() {
        if i < lanes.len() {
            reopen(capture, lanes, i);
        }
    }
}

/// A lane's encoder anew. When it won't start, its viewers share the chain's own.
fn reopen(capture: &mut Capture, lanes: &mut Vec<Lane>, i: usize) {
    let kbps = lanes[i].kbps.max(1);
    match encoder(capture, kbps, look(capture, &lanes[i])) {
        Some((id, look)) => {
            let l = &mut lanes[i];
            (l.id, l.size, l.fps, l.key, l.gave, l.watch) = (id, look.size, look.fps, true, false, Default::default());
        }
        None => {
            let other = lanes.remove(i);
            let fits = !lanes[0].packed || other.viewers.iter().all(|v| v.chroma444);
            if !fits && capture.set_colour(false, kbps).is_some() {
                // Lanes opened on the old chain went with it; the caller's loop has not reached the rest.
                (lanes[0].packed, lanes[0].off) = (false, Some("encoder"));
                for l in lanes.drain(1..).collect::<Vec<_>>() {
                    lanes[0].absorb(l);
                }
            }
            lanes[0].absorb(other);
        }
    }
}

/// Whether several encoders keep up: frames sent against frames the screen handed over, and the time
/// encoding takes.
#[derive(Default)]
struct Load {
    since: Option<Instant>,
    /// The lanes measured; other ones start it over.
    ids: Vec<u32>,
    /// Their frame rates.
    fps: Vec<u32>,
    sent: Vec<u32>,
    /// Time spent encoding those.
    spent: Vec<Duration>,
    /// Late stretches in a row. One can be an encoder starting up.
    late: u32,
    /// Stretches in a row in which a frame took too much of its time.
    slow: u32,
}
impl Load {
    const EVERY: Duration = Duration::from_secs(3);

    fn sent(&mut self, id: u32, took: Duration) {
        if let Some(i) = self.ids.iter().position(|&l| l == id) {
            self.sent[i] += 1;
            self.spent[i] += took;
        }
    }

    /// `arrived` hands over the count of frames from the screen and starts it over.
    /// `lanes`: their ids and frame rates.
    fn late(&mut self, lanes: Vec<(u32, u32)>, now: Instant, arrived: impl FnOnce() -> u32) -> bool {
        let (ids, fps): (Vec<u32>, Vec<u32>) = lanes.into_iter().unzip();
        let Some(since) = self.since.filter(|_| ids == self.ids && fps == self.fps) else {
            arrived();
            *self = Load { since: Some(now), sent: vec![0; ids.len()], spent: vec![Duration::ZERO; ids.len()], ids, fps, late: 0, slow: 0 };
            return false;
        };
        let took = now.duration_since(since);
        if took < Self::EVERY {
            return false;
        }
        // A still screen hands over few frames and says nothing about the encoders.
        let (arrived, secs) = (arrived() as f64, took.as_secs_f64());
        let each = || self.fps.iter().zip(self.sent.iter().zip(&self.spent)).map(|(&fps, (&n, &t))| (fps, n, t));
        let behind = each().any(|(fps, n, _)| {
            let due = arrived.min(fps as f64 * secs) as u32;
            due as f64 >= secs * fps.min(30) as f64 * 0.99 && arrived >= 30. * secs && n * 100 < due * 85
        });
        // They work side by side, so the time each takes for a picture is what counts. Only a busy screen
        // does: a graphics card left mostly idle slows down.
        let heavy = each().any(|(fps, n, t)| n > 0 && arrived >= secs * fps as f64 * 0.75 && secpar_host_core::lanes::overloaded(t / n, Duration::from_secs(1) / fps.max(1)));
        self.late = if behind { self.late + 1 } else { 0 };
        self.slow = if heavy { self.slow + 1 } else { 0 };
        self.since = Some(now);
        self.sent.fill(0);
        self.spent.fill(Duration::ZERO);
        self.late >= 2
    }

    fn heavy(&self) -> bool {
        self.slow >= 2
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::VideoOptions;
    use secpar_host_core::limits::StreamSlots;

    fn ready() -> ServerMsg {
        ServerMsg::StreamReady { chroma: None, colour: None, encoder: None, codec: "h264".into(), w: 320, h: 180, fps: 30, port: 1, session: 7, key: String::new(), cands: vec![] }
    }

    struct Seen {
        packets: std::sync::mpsc::Receiver<Outgoing>,
        out: secpar_host_core::agent::OutboxRx,
        shared: Arc<Shared>,
        rate: Arc<Mutex<Option<crate::stream::Rate>>>,
    }

    fn viewer(max_kbps: u32, chroma444: bool) -> (Viewer, Seen) {
        let (send, packets) = std::sync::mpsc::sync_channel(500);
        let (out, rx) = secpar_host_core::agent::Outbox::pair();
        let shared = crate::stream::tests::synthetic_shared();
        *shared.peer.lock().unwrap() = Some("127.0.0.1:9".parse().unwrap());
        let rate = Arc::new(Mutex::new(None));
        let v = Viewer {
            shared: shared.clone(), out, ready: ready(), gate: None, picture: Arc::default(), resize: Arc::default(), rate: rate.clone(), max_kbps, chroma444, smooth: false,
            fps_asked: None, wants: ((0, 0), 30), send, announced: ((320, 180), chroma444, 30), started: false, key_asked: false, behind: false, skipped: None, pointer: None, _permit: Arc::new(StreamSlots::default()).try_acquire().unwrap(),
        };
        (v, Seen { packets, out: rx, shared, rate })
    }

    impl Seen {
        /// The newest `stream.ready`: colour, reason it is off, frame rate.
        fn ready(&mut self) -> Option<(bool, Option<String>, u32)> {
            let mut last = None;
            while let Some(m) = self.out.msg() {
                if let ServerMsg::StreamReady { chroma, colour, fps, session, .. } = m {
                    assert_eq!(session, 7, "the session stays");
                    last = Some((chroma.is_some(), colour, fps));
                }
            }
            last
        }

        /// Frames since the last call: how many, and whether the first is a key frame. Ids only go up.
        fn frames(&self, last: &mut Option<u32>) -> (usize, bool) {
            let (mut n, mut key) = (0, false);
            while let Ok((p, _)) = self.packets.try_recv() {
                let (h, plain) = &p[0];
                assert!(last.is_none_or(|l| h.frame_id > l), "frame {} after {last:?}", h.frame_id);
                *last = Some(h.frame_id);
                if n == 0 {
                    key = FrameHeader::decode(plain).unwrap().keyframe;
                }
                n += 1;
            }
            (n, key)
        }
    }

    #[test]
    fn a_silent_viewer_is_sent_nothing_and_comes_back_with_a_key_frame() {
        let (mut v, seen) = viewer(8_000, false);
        let packets: Packets = Arc::new(vec![]);
        let sent = |v: &mut Viewer, key| {
            v.deliver(1, &packets, (0, 0), key, None);
            seen.packets.try_recv().is_ok()
        };
        assert!(!sent(&mut v, false));
        assert!(sent(&mut v, true) && sent(&mut v, false));
        v.shared.quiet.store(true, Ordering::Relaxed);
        assert!(!sent(&mut v, false) && !sent(&mut v, true));
        v.shared.quiet.store(false, Ordering::Relaxed);
        assert!(!sent(&mut v, false), "it needs a key frame first");
        assert!(sent(&mut v, true) && sent(&mut v, false));
    }

    /// The part of the video thread's loop that needs no screen-sharing session.
    fn turn(capture: &mut Capture, lanes: &mut Vec<Lane>, no_colour: &mut bool, passes: u32) {
        for _ in 0..passes {
            for l in lanes.iter_mut() {
                l.viewers.retain(Viewer::keep);
            }
            assert!(lead_lane(capture, lanes, false));
            lanes.retain(|l| {
                let keep = l.id == 0 || !l.viewers.is_empty();
                if !keep {
                    capture.remove_lane(l.id);
                }
                keep
            });
            for v in lanes.iter_mut().flat_map(|l| l.viewers.iter_mut()) {
                if let Some(size) = *v.resize.lock().unwrap() {
                    v.wants.0 = size;
                }
            }
            pictures(capture, lanes);
            rates(capture, lanes, no_colour);
            for l in lanes.iter_mut() {
                let (size, fps) = shown(capture, l);
                for v in &mut l.viewers {
                    v.announce(size, l.packed, fps, l.off, false);
                }
                if std::mem::take(&mut l.key) {
                    capture.lane_keyframe(l.id);
                }
                while let Ok(Some(f)) = capture.lane_frame(l.id, Duration::from_millis(if l.id == 0 { 50 } else { 3 })) {
                    assert_eq!((f.width, f.height), shown(capture, l).0, "the picture, not the packed frame");
                    let fh = FrameHeader { refresh: false, back: 0, len: f.data.len() as u32, capture_us: 1, keyframe: f.key, codec: Codec::H264 };
                    let packets: Packets = Arc::new(packetize(l.frame, &fh, &f.data, 0));
                    l.viewers.iter_mut().for_each(|v| v.deliver(l.frame, &packets, (f.encode_us, f.encoded_us), f.key, None));
                    l.frame += 1;
                    if l.id == 0 {
                        break;
                    }
                }
            }
        }
    }

    fn start(max_kbps: u32, chroma444: bool) -> (Capture, Vec<Lane>, Seen) {
        let capture = Capture::synthetic(VideoOptions { width: 0, height: 0, fps: 30, kbps: 4000, codecs: vec!["h264".into()], encoder: "software".into(), preset: "fast".into(), chroma444 });
        assert_eq!(capture.packed(), chroma444);
        let (v, seen) = viewer(max_kbps, chroma444);
        let lanes = vec![Lane::new(0, vec![v], 4000, capture.look(), None)];
        (capture, lanes, seen)
    }

    #[test]
    fn rates_and_colour_change_on_the_running_stream() {
        let (mut capture, mut lanes, mut a) = start(20_000, false);
        let (mut no_colour, mut last) = (false, None);
        turn(&mut capture, &mut lanes, &mut no_colour, 15);
        assert!(a.frames(&mut last).0 > 0);
        for (fps, max_kbps, chroma444) in [(60, 20_000, false), (60, 8_000, false), (60, 20_000, true), (30, 20_000, true), (30, 20_000, false)] {
            *a.rate.lock().unwrap() = Some(crate::stream::Rate { fps, max_kbps, chroma444, smooth: false });
            turn(&mut capture, &mut lanes, &mut no_colour, 40);
            assert_eq!(a.ready(), Some((chroma444, None, fps)), "{fps} fps, {max_kbps} kbps, full colour {chroma444}");
            assert!(a.frames(&mut last).0 > 5, "video goes on after {fps} fps, full colour {chroma444}");
            let limit = a.shared.limit.lock().unwrap().take().unwrap();
            assert_eq!((limit.0, limit.1 > 0), (max_kbps, chroma444));
        }
        // Too little for full colour: 4:2:0, and the client hears why.
        *a.rate.lock().unwrap() = Some(crate::stream::Rate { fps: 60, max_kbps: 400, chroma444: true, smooth: false });
        turn(&mut capture, &mut lanes, &mut no_colour, 5);
        assert_eq!(a.ready(), Some((false, Some("bitrate".into()), 60)));
    }

    #[test]
    fn full_colour_too_slow_goes_and_comes_back_with_room() {
        let (mut capture, mut lanes, mut a) = start(20_000, true);
        let mut no_colour = false;
        turn(&mut capture, &mut lanes, &mut no_colour, 10);
        lanes[0].kbps = 20_000;
        let mut busy = crate::stream::busy::Busy::new(false);
        let mut t = Instant::now();
        let mut stretch = |capture: &mut Capture, lanes: &mut Vec<Lane>, frames: u32, each_us: u64, busy_screen: bool| {
            let first = busy.review(capture, &mut lanes[0], t);
            assert_eq!(first, None);
            if busy_screen {
                std::thread::sleep(Duration::from_millis(1700)); // 90 frames of a 60 Hz screen
            }
            (0..frames).for_each(|_| busy.frame(each_us));
            t += Duration::from_secs(3);
            busy.review(capture, &mut lanes[0], t)
        };
        // Half the frames make it: once can be anything, twice is the encoder.
        assert_eq!(stretch(&mut capture, &mut lanes, 45, 60_000, true), None);
        assert_eq!(stretch(&mut capture, &mut lanes, 45, 60_000, true), Some(Give::Colour));
        no_colour = true;
        all_plain(&mut capture, &mut lanes);
        turn(&mut capture, &mut lanes, &mut no_colour, 20);
        assert_eq!(a.ready(), Some((false, Some("encoder".into()), 30)));
        // A minute with plenty of room, and a still screen.
        let back = (0..30).position(|_| stretch(&mut capture, &mut lanes, 12, 2_000, false) == Some(Give::ColourBack));
        assert!(back.is_some_and(|n| n >= 19), "{back:?}");
        colour_back(&mut capture, &mut lanes, &mut no_colour);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert!(!no_colour && lanes[0].packed);
        assert_eq!(a.ready(), Some((true, None, 30)));
        assert!(a.frames(&mut None).0 > 5);
    }

    #[test]
    fn each_viewer_gets_its_own_colour() {
        let (mut capture, mut lanes, mut a) = start(20_000, true);
        let (mut no_colour, mut last_a, mut last_b, mut last_c) = (false, None, None, None);
        turn(&mut capture, &mut lanes, &mut no_colour, 10);
        let (b_viewer, mut b) = viewer(8_000, false);
        seat(&mut capture, &mut lanes, b_viewer, &mut no_colour);
        let (c_viewer, mut c) = viewer(8_000, false);
        seat(&mut capture, &mut lanes, c_viewer, &mut no_colour);
        assert_eq!(lanes.iter().map(|l| l.packed).collect::<Vec<_>>(), [true, false, false]);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        let seen = [a.frames(&mut last_a), b.frames(&mut last_b), c.frames(&mut last_c)];
        assert!(seen.iter().all(|&(n, key)| n > 5 && key), "all three watch, from a key frame: {seen:?}");
        // The one with full colour leaves: the others go on without it, with ids that only go up.
        a.shared.stop.store(true, Ordering::Relaxed);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!((capture.packed(), lanes.len()), (false, 2), "no conversion nobody watches");
        assert!(b.frames(&mut last_b).0 > 5 && c.frames(&mut last_c).0 > 5);
        // One of them asks for full colour, which the other never sees.
        *b.rate.lock().unwrap() = Some(crate::stream::Rate { fps: 30, max_kbps: 20_000, chroma444: true, smooth: false });
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!(b.ready(), Some((true, None, 30)));
        assert_eq!(c.ready(), None);
        assert!(b.frames(&mut last_b).0 > 5 && c.frames(&mut last_c).0 > 5);
        // Too slow for both: 4:2:0 for all.
        all_plain(&mut capture, &mut lanes);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!(b.ready(), Some((false, Some("encoder".into()), 30)));
        assert!(b.frames(&mut last_b).0 > 5 && c.frames(&mut last_c).0 > 5);
        let _ = a.ready();
    }

    #[test]
    fn a_new_chain_starts_beside_the_one_people_watch() {
        let (mut capture, mut lanes, a) = start(20_000, true);
        let (mut no_colour, mut last) = (false, None);
        let (v, mut b) = viewer(8_000, false);
        seat(&mut capture, &mut lanes, v, &mut no_colour);
        turn(&mut capture, &mut lanes, &mut no_colour, 20);
        assert!(b.frames(&mut last).0 > 5);
        // Only the other colour is left: its viewer gets frames until the new chain is there.
        a.shared.stop.store(true, Ordering::Relaxed);
        let mut before = 0;
        for _ in 0..200 {
            turn(&mut capture, &mut lanes, &mut no_colour, 1);
            if !capture.packed() {
                break;
            }
            before += b.frames(&mut last).0;
        }
        assert!(!capture.packed() && lanes.len() == 1 && before > 0, "{before}");
        turn(&mut capture, &mut lanes, &mut no_colour, 10);
        assert!(b.frames(&mut last).0 > 3);
        // One that is asked for and then not wanted goes again.
        assert!(!capture.prepared(Change { colour: Some(true), ..Change::default() }, &[]));
        assert!(!capture.prepared(Change { fps: Some(15), colour: Some(true), ..Change::default() }, &[]), "one at a time");
        std::thread::sleep(Duration::from_millis(400));
        capture.forget_unwanted();
        assert!(!capture.prepared(Change { fps: Some(15), colour: Some(true), ..Change::default() }, &[(3000, Look { packed: false, ..Look::default() })]));
        let until = Instant::now() + Duration::from_secs(10);
        while !capture.prepared(Change { fps: Some(15), colour: Some(true), ..Change::default() }, &[(3000, Look { packed: false, ..Look::default() })]) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let t0 = Instant::now();
        assert_eq!(capture.set_rate(15, true, 5000), Some(15));
        assert!(t0.elapsed() < Duration::from_millis(500), "it was ready: {:?}", t0.elapsed());
        assert_eq!((capture.packed(), capture.kbps()), (true, 5000));
        assert!(capture.add_lane(3000, false).is_some());
    }

    #[test]
    fn each_viewer_has_its_own_size_and_frame_rate() {
        let (mut capture, mut lanes, mut a) = start(20_000, false);
        let (mut no_colour, mut last_a, mut last_b) = (false, None, None);
        turn(&mut capture, &mut lanes, &mut no_colour, 5);
        let (mut v, mut b) = viewer(20_000, false);
        v.wants = ((160, 90), 10);
        seat(&mut capture, &mut lanes, v, &mut no_colour);
        assert_eq!((shown(&capture, &lanes[0]), shown(&capture, &lanes[1])), (((320, 180), 30), ((160, 90), 10)));
        turn(&mut capture, &mut lanes, &mut no_colour, 60);
        (a.frames(&mut last_a), b.frames(&mut last_b));
        turn(&mut capture, &mut lanes, &mut no_colour, 60);
        let (fast, slow) = (a.frames(&mut last_a).0, b.frames(&mut last_b).0);
        assert!(fast >= 50 && (15..=25).contains(&slow), "{fast} at 30 fps, {slow} at 10");
        assert_eq!(b.ready(), Some((false, None, 10)));
        assert_eq!(a.ready(), None, "the first one's stays");
        // The second one asks for more frames, then the first one for a smaller picture.
        *b.rate.lock().unwrap() = Some(crate::stream::Rate { fps: 60, max_kbps: 20_000, chroma444: false, smooth: false });
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!(b.ready(), Some((false, None, 60)));
        (a.frames(&mut last_a), b.frames(&mut last_b));
        turn(&mut capture, &mut lanes, &mut no_colour, 60);
        let (slow, fast) = (a.frames(&mut last_a).0, b.frames(&mut last_b).0);
        assert!(fast > slow * 3 / 2, "{slow} at 30 fps, {fast} at 60");
        *lanes[0].viewers[0].resize.lock().unwrap() = Some((240, 136));
        for _ in 0..200 {
            turn(&mut capture, &mut lanes, &mut no_colour, 1);
            if capture.size() != (320, 180) {
                break;
            }
        }
        assert_eq!((shown(&capture, &lanes[0]).0, shown(&capture, &lanes[1])), (capture.picture(Look { packed: false, size: (240, 136), fps: 30 }), ((160, 90), 60)));
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert!(a.frames(&mut last_a).0 > 5 && b.frames(&mut last_b).0 > 5);
        // The first one leaves: the other keeps its picture, now from the chain's own encoder.
        a.shared.stop.store(true, Ordering::Relaxed);
        let mut before = 0;
        for _ in 0..200 {
            turn(&mut capture, &mut lanes, &mut no_colour, 1);
            before += b.frames(&mut last_b).0;
            if lanes.len() == 1 {
                break;
            }
        }
        assert_eq!((lanes.len(), capture.size(), capture.fps()), (1, (160, 90), 60));
        assert!(before > 0, "it watched on until then");
        turn(&mut capture, &mut lanes, &mut no_colour, 30);
        assert!(b.frames(&mut last_b).0 > 5);
    }

    #[test]
    fn viewers_who_share_get_their_own_picture_later() {
        let (mut capture, mut lanes, mut a) = start(20_000, false);
        let (mut no_colour, mut last) = (false, None);
        let (mut v, mut b) = viewer(20_000, false);
        v.wants = ((160, 90), 10);
        seat(&mut capture, &mut lanes, v, &mut no_colour);
        // Too much for the graphics card: the one that was there first keeps its picture.
        merge(&mut capture, &mut lanes).unwrap();
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!((lanes.len(), b.ready()), (1, None), "what it was told when it joined");
        assert!(a.frames(&mut None).0 > 5 && b.frames(&mut last).0 > 5);
        part(&mut capture, &mut lanes, &mut no_colour);
        assert_eq!(shown(&capture, &lanes[1]), ((160, 90), 10));
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!(b.ready(), Some((false, None, 10)));
        // Shared again, and the first one leaves.
        merge(&mut capture, &mut lanes).unwrap();
        a.shared.stop.store(true, Ordering::Relaxed);
        turn(&mut capture, &mut lanes, &mut no_colour, 60);
        assert_eq!(capture.fps(), 10, "alone now");
        let _ = a.ready();
    }

    #[test]
    fn full_colour_goes_while_the_link_is_thin() {
        let (mut capture, mut lanes, mut a) = start(20_000, true);
        let (mut no_colour, mut last_a, mut last_b) = (false, None, None);
        let (v, mut b) = viewer(20_000, true);
        seat(&mut capture, &mut lanes, v, &mut no_colour);
        turn(&mut capture, &mut lanes, &mut no_colour, 20);
        assert!(lanes.iter().all(|l| l.packed) && lanes.len() == 2);
        (a.ready(), b.ready());
        let mut t = Instant::now();
        let mut follow = |capture: &mut Capture, lanes: &mut Vec<Lane>, rates: [u32; 2], secs: u64| {
            for s in 0..=secs {
                for (l, kbps) in lanes.iter_mut().zip(rates) {
                    l.kbps = kbps;
                }
                follow_bitrate(capture, lanes, false, t + Duration::from_secs(s));
            }
            t += Duration::from_secs(secs);
            // The new chain is on its way.
            for _ in 0..300 {
                if follow_bitrate(capture, lanes, false, t) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // The second viewer's link: the first keeps full colour.
        follow(&mut capture, &mut lanes, [20_000, 100], 5);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!((a.ready(), b.ready()), (None, Some((false, Some("bitrate".into()), 30))));
        assert!(a.frames(&mut last_a).0 > 5 && b.frames(&mut last_b).0 > 5);
        // A new frame rate or bitrate doesn't bring it back, and then it does by itself.
        *b.rate.lock().unwrap() = Some(crate::stream::Rate { fps: 30, max_kbps: 15_000, chroma444: true, smooth: false });
        turn(&mut capture, &mut lanes, &mut no_colour, 5);
        assert_eq!(b.ready(), Some((false, Some("bitrate".into()), 30)));
        follow(&mut capture, &mut lanes, [20_000, 15_000], 60);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!(b.ready(), Some((true, None, 30)));
        assert!(b.frames(&mut last_b).0 > 5);
        // The first one's, whose encoder is the chain's own.
        follow(&mut capture, &mut lanes, [100, 20_000], 5);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert_eq!(a.ready(), Some((false, Some("bitrate".into()), 30)));
        assert_eq!(lanes.iter().map(|l| l.packed).collect::<Vec<_>>(), [false, true]);
        assert!(a.frames(&mut last_a).0 > 5 && b.frames(&mut last_b).0 > 5);
    }

    #[test]
    fn viewers_go_on_in_h264_when_hevc_is_slow_or_fails() {
        crate::fake_va::alone("stream::group::tests::hevc_to_h264");
    }

    #[test]
    #[ignore = "run by viewers_go_on_in_h264_when_hevc_is_slow_or_fails"]
    fn hevc_to_h264() {
        crate::fake_va::register(true);
        let options = || VideoOptions { width: 0, height: 0, fps: 30, kbps: 4000, codecs: vec!["hevc".into(), "h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false };
        let codec = |s: &mut Seen| std::iter::from_fn(|| s.out.msg()).filter_map(|m| match m { ServerMsg::StreamReady { codec, .. } => Some(codec), _ => None }).last();
        for fails in [false, true] {
            crate::fake_va::HEVC_MS.store(if fails { 0 } else { 60 }, Ordering::Relaxed);
            crate::fake_va::FAIL_AFTER[0].store(if fails { 8 } else { 0 }, Ordering::Relaxed);
            let mut capture = Capture::synthetic(options());
            assert_eq!(capture.encoder_name(), "vah265lpenc");
            let (mut a, mut a_seen) = viewer(20_000, false);
            let (mut b, mut b_seen) = viewer(20_000, false);
            (a.speak("hevc"), b.speak("hevc"));
            let mut lanes = vec![Lane::new(0, vec![a], 4000, Look::default(), None)];
            let mut no_colour = false;
            if fails {
                seat(&mut capture, &mut lanes, b, &mut no_colour);
                assert_eq!(lanes.len(), 2);
            }
            let (mut busy, begun) = (crate::stream::busy::Busy::new(false), Instant::now());
            let mut told = 0;
            while capture.codec() == "hevc" {
                assert!(begun.elapsed() < Duration::from_secs(20));
                match capture.lane_frame(0, Duration::from_millis(100)) {
                    Ok(Some(f)) if !fails => {
                        assert!(f.encode_us > f.capture_us);
                        busy.frame(f.encoded_us - f.encode_us);
                        if busy.review(&mut capture, &mut lanes[0], Instant::now()) == Some(Give::Codec) {
                            changed_encoder(&mut capture, &mut lanes);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        assert!(capture.go_on(&e), "{e}");
                        changed_encoder(&mut capture, &mut lanes);
                        told += 1;
                    }
                }
            }
            assert_eq!((capture.encoder_name(), told), ("vah264lpenc", if fails { 2 } else { 0 }));
            assert_eq!(codec(&mut a_seen).as_deref(), Some("h264"));
            let mut last = None;
            turn(&mut capture, &mut lanes, &mut no_colour, 30);
            let (n, key) = a_seen.frames(&mut last);
            assert!(n > 5 && key, "{n} frames, first a key frame: {key}");
            if fails {
                assert_eq!(codec(&mut b_seen).as_deref(), Some("h264"));
                let (n, key) = b_seen.frames(&mut None);
                assert!(n > 5 && key, "the other viewer: {n} {key}");
            }
            assert_eq!(secpar_host_core::broken::usable(&options().codecs), ["h264"]);
        }
    }

    #[test]
    fn a_slow_encoder_makes_way_for_the_low_power_one() {
        crate::fake_va::alone("stream::group::tests::to_low_power");
    }

    #[test]
    #[ignore = "run by a_slow_encoder_makes_way_for_the_low_power_one"]
    fn to_low_power() {
        crate::fake_va::register(false);
        crate::fake_va::register_plain();
        for slow in [false, true] {
            crate::fake_va::PLAIN_MS.store(if slow { 60 } else { 0 }, Ordering::Relaxed);
            let mut capture = Capture::synthetic(VideoOptions { width: 0, height: 0, fps: 30, kbps: 4000, codecs: vec!["h264".into()], encoder: "auto".into(), preset: "fast".into(), chroma444: false });
            assert_eq!((capture.encoder_name(), capture.low_power()), ("vah264enc", Some("vah264lpenc")));
            let (a, mut seen) = viewer(20_000, false);
            let mut lanes = vec![Lane::new(0, vec![a], 4000, Look::default(), None)];
            let (mut busy, begun) = (crate::stream::busy::Busy::new(false), Instant::now());
            let mut gave = None;
            while gave.is_none() && begun.elapsed() < Duration::from_secs(if slow { 20 } else { 8 }) {
                if let Some(f) = capture.lane_frame(0, Duration::from_millis(100)).unwrap() {
                    busy.frame(f.encoded_us - f.encode_us);
                    gave = busy.review(&mut capture, &mut lanes[0], Instant::now());
                }
            }
            assert_eq!(gave, slow.then_some(Give::LowPower));
            if slow {
                changed_encoder(&mut capture, &mut lanes);
                assert_eq!((capture.encoder_name(), capture.size(), capture.low_power()), ("vah264lpenc", (320, 180), None));
                turn(&mut capture, &mut lanes, &mut false, 30);
                let (n, key) = seen.frames(&mut None);
                assert!(n > 5 && key, "{n} frames, first a key frame: {key}");
            }
        }
    }

    #[test]
    fn small_rises_wait_when_each_costs_a_key_frame() {
        let s = |n| Some(Duration::from_secs(n));
        assert!(due(8000, 5000, s(0), true), "a cut is never late");
        assert!(!due(8000, 8600, s(3), true) && due(8000, 8600, s(10), true));
        assert!(!due(8000, 9600, s(1), true) && due(8000, 9600, s(2), true));
        assert!(due(8000, 8600, s(0), false), "others change in place");
        assert!(!due(8000, 0, None, true) && !due(8000, 8000, None, true));
        // A link opening up from 12 to 30 Mbps, a little more every second.
        let (mut now, mut since, mut changes) = (12_000, 0, 0);
        for t in 1..=30 {
            since += 1;
            if due(now, 12_000 + 600 * t, s(since), true) {
                (now, since, changes) = (12_000 + 600 * t, 0, changes + 1);
            }
        }
        assert!(changes <= 6 && now >= 25_000, "{changes} key frames, {now} kbps");
    }

    #[test]
    fn late_encoders_are_told_from_a_still_screen() {
        let (t0, mut load) = (Instant::now(), Load::default());
        let mut stretch = |n: u32, sent: [u32; 2], arrived: u32| {
            for (i, &count) in sent.iter().enumerate() {
                (0..count).for_each(|_| load.sent(i as u32, Duration::from_millis(5)));
            }
            load.late(vec![(0, 60), (1, 60)], t0 + Load::EVERY * n, || arrived)
        };
        assert!(!stretch(0, [0, 0], 0));
        assert!(!stretch(1, [180, 178], 190), "both keep up");
        assert!(!stretch(2, [12, 3], 12), "a still screen");
        assert!(!stretch(3, [180, 90], 180), "once can be a start");
        assert!(stretch(4, [180, 90], 360), "twice is too slow");
    }

    #[test]
    fn encoding_that_fills_the_frames_time_is_too_much() {
        let (t0, mut load) = (Instant::now(), Load::default());
        let mut stretch = |n: u32, frames: u32, ms: [u64; 2]| {
            for (i, &ms) in ms.iter().enumerate() {
                (0..frames).for_each(|_| load.sent(i as u32, Duration::from_millis(ms)));
            }
            load.late(vec![(0, 60), (1, 60)], t0 + Load::EVERY * n, || frames);
            load.heavy()
        };
        assert!(!stretch(0, 0, [0, 0]));
        assert!(!stretch(1, 180, [6, 14]), "once can be a start");
        assert!(!stretch(2, 90, [6, 14]), "a still screen");
        assert!(!stretch(3, 180, [6, 14]));
        assert!(stretch(4, 180, [6, 14]));
        assert!(!stretch(5, 180, [6, 8]));
    }

    #[test]
    fn a_failed_or_merged_encoder_leaves_everyone_watching() {
        let (mut capture, mut lanes, a) = start(20_000, false);
        let (mut no_colour, mut last_a, mut last_b, mut last_c) = (false, None, None, None);
        let (b_viewer, b) = viewer(8_000, false);
        seat(&mut capture, &mut lanes, b_viewer, &mut no_colour);
        let (c_viewer, c) = viewer(8_000, false);
        c.shared.kbps.store(4_000, Ordering::Relaxed);
        seat(&mut capture, &mut lanes, c_viewer, &mut no_colour);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert!(a.frames(&mut last_a).0 > 5 && b.frames(&mut last_b).0 > 5 && c.frames(&mut last_c).0 > 5);
        let id = lanes[1].id;
        drop_lane(&mut capture, &mut lanes, id, &mut no_colour);
        assert_eq!(lanes.iter().map(|l| l.viewers.len()).sum::<usize>(), 3);
        assert_eq!(lanes.len(), 2);
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert!(a.frames(&mut last_a).0 > 5 && c.frames(&mut last_c).0 > 5);
        let moved = b.frames(&mut last_b);
        assert!(moved.0 > 5 && moved.1, "goes on from a key frame: {moved:?}");
        assert!(merge(&mut capture, &mut lanes).is_some());
        assert_eq!((lanes.len(), lanes[0].viewers.len()), (1, 3));
        turn(&mut capture, &mut lanes, &mut no_colour, 40);
        assert!(a.frames(&mut last_a).0 > 5 && b.frames(&mut last_b).0 > 5 && c.frames(&mut last_c).0 > 5);
    }

    #[test]
    fn a_viewer_whose_sending_is_behind_waits_for_one_key_frame() {
        let (mut v, _seen) = viewer(8_000, false);
        let (send, packets) = std::sync::mpsc::sync_channel(3);
        v.send = send;
        let frame = |id, key| -> Packets { Arc::new(packetize(id, &FrameHeader { refresh: false, back: 0, len: 9, capture_us: 1, keyframe: key, codec: Codec::H264 }, &[0; 9], 5)) };
        for id in 0..6 {
            v.deliver(id, &frame(id, id == 0), (0, 0), id == 0, None);
        }
        assert!(v.behind && !v.catches_up(), "no room for a key frame yet");
        let sent = |n: usize| (0..n).map(|_| packets.try_recv().unwrap().0[0].0.frame_id).collect::<Vec<_>>();
        assert_eq!(sent(3), [0, 1, 2]);
        v.shared.waiting.fetch_sub(3, Ordering::Relaxed);
        v.deliver(6, &frame(6, false), (0, 0), false, None);
        assert!(packets.try_recv().is_err(), "nothing that builds on a missing frame");
        assert!(v.catches_up() && !v.catches_up(), "asked for once");
        v.deliver(7, &frame(7, true), (0, 0), true, None);
        v.deliver(8, &frame(8, false), (0, 0), false, None);
        assert_eq!(sent(2), [7, 8]);
        assert!(!v.behind);
        // Behind again from 12 on: a repair from a picture it has heals it too, one from a later picture doesn't.
        for id in 9..14 {
            v.deliver(id, &frame(id, false), (0, 0), false, None);
        }
        assert_eq!((sent(3), v.skipped), (vec![9, 10, 11], Some(12)));
        v.deliver(14, &frame(14, false), (0, 0), false, Some(12));
        assert!(v.behind && packets.try_recv().is_err());
        v.deliver(15, &frame(15, false), (0, 0), false, Some(11));
        assert_eq!((sent(1), v.behind, v.skipped), (vec![15], false, None));
    }

    #[tokio::test]
    async fn a_second_viewer_waits_while_the_first_opens_the_screen() {
        let first = opening("test-screen").await;
        let short = Duration::from_millis(50);
        assert!(tokio::time::timeout(short, opening("test-screen")).await.is_err());
        assert!(tokio::time::timeout(short, opening("another-screen")).await.is_ok());
        assert!(tokio::time::timeout(short, opening("test-screen")).await.is_err(), "still the first one's turn");
        drop(first);
        assert!(tokio::time::timeout(short, opening("test-screen")).await.is_ok());
    }

    #[test]
    fn a_viewer_that_ends_up_leading_says_what_its_own_capture_streams() {
        let (mut v, _seen) = viewer(20_000, true);
        (v.fps_asked, *v.resize.lock().unwrap()) = (Some(60), Some((1280, 720)));
        v.starts_over(&Info { codec: Codec::H264, codec_name: "h264".into(), size: (1280, 720), native: (1920, 1080), fps: 60, packed: false, no_colour: true, known_slow: false, software: false });
        assert!(matches!(&v.ready, ServerMsg::StreamReady { chroma: None, colour: Some(why), w: 1280, h: 720, fps: 60, session: 7, .. } if why == "encoder"));
        assert!(v.fps_asked.is_none() && v.resize.lock().unwrap().is_none(), "it runs at its own rates already");
        assert_eq!(v.announced, ((1280, 720), false, 60));
    }
}
