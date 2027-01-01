//! The real agent handlers: one `HostSession` per phone, composed from the feature modules.

use crate::agent::{BoxFut, Handlers, Outbox, Session};
use secpar_host_core::agent::{guest, GuestAdmission};
use secpar_host_core::guest_policy::Gate;
use crate::proto::{ClientMsg, PcInfo, ServerMsg};
use crate::store::Store;
use crate::files::{self, Incoming, Outgoing};
use secpar_host_core::fs_edit;
use crate::pad::{self, Pads};
use crate::engine::session::{Params, StreamSession};
use crate::{clip, commands, input, media, net, power, thumb, win};
use std::sync::{Arc, Mutex};

pub struct Host {
    pub store: Arc<Mutex<Store>>,
    pub outgoing: Outgoing,
    /// None until the controller driver has been found. Looked up again on every connection, so
    /// installing the driver later needs no restart.
    pads: Mutex<Option<Arc<dyn pad::Bus>>>,
    lingering: pad::Lingering,
    pub net: Arc<Mutex<net::NetStatus>>,
    /// None when the host is not linked to an account that could vouch for a friend.
    guests: Option<Arc<GuestAdmission>>,
    /// One count of virtual controllers for the whole PC, owner and friends together.
    pad_budget: Arc<pad::Budget>,
}

impl Host {
    pub fn new(store: Arc<Mutex<Store>>, guests: Option<Arc<GuestAdmission>>, net: Arc<Mutex<net::NetStatus>>) -> Self {
        let host = Host { store, outgoing: Outgoing::default(), pads: Mutex::new(None), lingering: Default::default(), net, guests, pad_budget: Arc::default() };
        host.bus();
        host
    }

    fn bus(&self) -> Option<Arc<dyn pad::Bus>> {
        let mut pads = self.pads.lock().unwrap();
        if pads.is_none() {
            *pads = pad::connect();
        }
        pads.clone()
    }

    fn build(&self, device: &str, out: Outbox, gate: Option<Gate>) -> Box<dyn Session> {
        let dir = self.store.lock().unwrap().files_dir();
        let pads = self.bus().map(|bus| {
            let out = out.clone();
            Pads::new(bus, Box::new(move |id, lo, hi| {
                out.send(ServerMsg::Rumble { id, lo, hi });
            }))
            .for_device(device, self.lingering.clone())
            .with_budget(
                self.pad_budget.clone(),
                if gate.is_some() { pad::Who::Friend } else { pad::Who::Owner },
                if gate.is_some() { pad::MAX_PER_FRIEND } else { pad::MAX_CONTROLLERS },
            )
        });
        // The same device back within a few seconds of its control connection dropping (a relay
        // or Wi-Fi blip) picks up the stream it left running, instead of starting a new one.
        let parked = Parked::take(device);
        let (rect, pads, stream, screen, notify, (mic, cam)) = match parked {
            Some(p) => {
                crate::log::line("stream: the device is back; its stream carries on");
                *p.notify.lock().unwrap() = out.clone();
                (p.rect, p.pads, Some(p.stream), p.screen, p.notify, (p.mic, p.cam))
            }
            None => (input::Rect::default(), Arc::new(Mutex::new(pads)), None, None, Arc::new(Mutex::new(out.clone())), Default::default()),
        };
        Box::new(HostSession {
            device: device.to_string(),
            notify,
            input: input::Input::with_rect(input::SendInputEmitter, rect.clone()),
            rect,
            out,
            media: None,
            store: self.store.clone(),
            incoming: files::incoming(dir.into()),
            outgoing: self.outgoing.clone(),
            sending: Default::default(),
            clip: None,
            sid: u64::from_le_bytes(crate::store::random::<8>()),
            pads,
            thumb: None,
            net: self.net.clone(),
            stream,
            screen,
            gate,
            checked: None,
            mic,
            cam,
            devices: Default::default(),
        })
    }
}

impl Handlers for Host {
    fn pc_info(&self) -> BoxFut<PcInfo> {
        let id = self.store.lock().unwrap().pc_id().to_string();
        Box::pin(async move {
            PcInfo { id, name: win::sys::pc_name(), user: win::session::user_name(), macs: win::sys::adapters().1, os: win::sys::os_name() }
        })
    }

    fn caps(&self) -> Vec<String> {
        let mut c: Vec<String> = ["input", "power", "media", "files", "clip", "thumb", "net", "stream", "unlock", "fsbrowse", "fsbatch", "pathprobe", "relaypaths", "ipv6", "liverate", "latecand", "seal", "intro", "camspare", "roam"].map(String::from).to_vec();
        if crate::pen::available() {
            c.push("pen".into());
        }
        let edits = { let st = self.store.lock().unwrap(); st.config().allow_files && st.config().allow_file_edits };
        if edits {
            c.push("fsedit".into());
        }
        if let Some(bus) = self.bus() {
            c.push("pad".into());
            c.extend(bus.kinds().iter().map(|k| format!("pad.{}", k.name())));
        }
        // Checked on every connection, so turning it on needs no restart.
        let (mic, cam) = { let st = self.store.lock().unwrap(); (st.config().allow_mic, st.config().allow_cam) };
        if mic && crate::pad::mic_available() {
            c.push("mic".into());
        }
        if cam && crate::pad::cam_available() {
            c.push("cam".into());
            c.push("cam264".into());
            if crate::pad::cam_hd_available() {
                c.push("cam1080".into());
            }
        }
        c
    }

    fn locked(&self) -> bool {
        win::desk::is_locked()
    }

    fn session(&self, device: &str, out: Outbox) -> Box<dyn Session> {
        self.build(device, out, None)
    }

    fn guests(&self) -> Option<Arc<GuestAdmission>> {
        self.guests.clone()
    }

    /// Friends are always welcome; each friend's own settings decide what they may do.
    fn guest_refusal(&self) -> Option<&'static str> {
        None
    }

    fn guest_session(&self, gate: &Gate, guest: &str, out: Outbox) -> Option<Box<dyn Session>> {
        Some(self.build(&friend_device(guest), out, Some(gate.clone())))
    }

    fn guest_kept(&self, guest: &str) -> bool {
        PARKED.has(&friend_device(guest))
    }

    fn guest_gone(&self, guest: &str) {
        if let Some(p) = Parked::take(&friend_device(guest)) {
            crate::log::line("stream: the friend did not come back; stream ended");
            std::thread::spawn(move || p.end());
        }
    }

    fn log(&self, line: &str) {
        crate::log::line(line);
    }
}

/// The name a friend's streams and controllers go by.
fn friend_device(guest: &str) -> String {
    format!("guest:{guest}")
}

pub struct HostSession {
    /// The paired device (or `guest:<id>`) this session belongs to.
    device: String,
    /// Where the stream's own messages (a new `stream.ready`, cursor shapes) go: this session's
    /// outbox, or the next one's when the stream outlives a dropped control connection.
    notify: Arc<Mutex<Outbox>>,
    input: input::Input<input::SendInputEmitter>,
    /// The display this session streams, shared by its agent input, stream input and stream.
    rect: input::Rect,
    out: Outbox,
    media: Option<tokio::task::JoinHandle<()>>,
    store: Arc<Mutex<Store>>,
    incoming: Incoming,
    outgoing: Outgoing,
    sending: secpar_host_core::files::Sending,
    clip: Option<tokio::task::JoinHandle<()>>,
    /// Tags this phone's clipboard writes so they are not echoed back to it.
    sid: u64,
    /// Shared with the stream's input thread (PRS INPUT carries `pad` too).
    pads: Arc<Mutex<Option<Pads>>>,
    thumb: Option<tokio::task::JoinHandle<()>>,
    net: Arc<Mutex<net::NetStatus>>,
    stream: Option<StreamSession>,
    /// This session's hold on the virtual display while it streams (setting on, driver installed).
    screen: Option<crate::win::vdd::Lease>,
    /// Set for a friend's session. Everything that reaches the PC asks it first.
    gate: Option<Gate>,
    checked: Option<std::time::Instant>,
    /// The device's microphone and camera on this PC, once `dev.start` made them; the stream feeds them.
    mic: crate::mic::Slot,
    cam: crate::cam::Slot,
    /// What the device last asked for, per kind (`[mic, cam]`), and whether one is being made.
    devices: Arc<Mutex<[DevWant; 2]>>,
}

/// One kind of device's requests. Making a device takes a moment; a `dev.start` meanwhile waits
/// for the one under way, and a `dev.stop` meanwhile removes it as soon as it exists.
#[derive(Default, Clone, Copy)]
struct DevWant {
    wanted: bool,
    starting: bool,
}

/// True once a friend's gate is closed. Reads the lock state at most every 20 ms, and an
/// unreadable state counts as locked, so a friend never types into the lock screen.
fn gate_blocked(gate: &Gate, last: &mut Option<std::time::Instant>) -> bool {
    if last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(20)) {
        *last = Some(std::time::Instant::now());
        if win::desk::locked_or_unknown() {
            gate.close_because("locked");
        }
    }
    !gate.is_open()
}

impl HostSession {
    /// `dev.start` for the microphone or the camera: checks this PC's setting and the friend's
    /// permission, then adds the device on a thread of its own (Windows takes a moment to set it up).
    /// `h`: the camera's height, 1080 or None for 720.
    fn dev_start(&mut self, kind: &str, h: Option<u32>) -> Option<ServerMsg> {
        let h = h.filter(|h| kind == "cam" && *h == 1080 && crate::pad::cam_hd_available());
        let stop = |code: &str, msg: &str| Some(ServerMsg::DevStop { kind: kind.into(), code: code.into(), msg: msg.into() });
        let (allowed, what) = {
            let st = self.store.lock().unwrap();
            match kind {
                "mic" => (st.config().allow_mic, "Microphones"),
                "cam" => (st.config().allow_cam, "Cameras"),
                _ => return stop("no_device", "This computer cannot use that device."),
            }
        };
        if !allowed {
            let _ = what;
            return stop("off_on_host", "Off in the host's settings");
        }
        if self.gate.as_ref().is_some_and(|g| !g.has(kind)) {
            return stop("not_allowed", if kind == "cam" { "The owner has not allowed your camera on this computer." } else { "The owner has not allowed your microphone on this computer." });
        }
        let (ok, why) = if kind == "cam" { crate::cam::status() } else { crate::mic::status() };
        let index = usize::from(kind == "cam");
        {
            let mut devices = self.devices.lock().unwrap();
            let ready = if kind == "cam" { self.cam.lock().unwrap().as_ref().is_some_and(|c| c.height == h) } else { self.mic.lock().unwrap().is_some() };
            if ready {
                devices[index].wanted = true;
                return Some(ServerMsg::DevReady { kind: kind.into(), h });
            }
            if !ok {
                return stop("no_device", why);
            }
            devices[index].wanted = true;
            if devices[index].starting {
                return None; // the one under way answers
            }
            devices[index].starting = true;
        }
        let name = match &self.gate {
            Some(gate) => gate.handle(),
            None => self.store.lock().unwrap().device_name(&self.device).unwrap_or_default(),
        };
        let (mic, cam, out, kind, devices) = (self.mic.clone(), self.cam.clone(), self.notify.clone(), kind.to_string(), self.devices.clone());
        // One of the other size leaves Windows first.
        let old = if kind == "cam" { self.cam.lock().unwrap().take() } else { None };
        std::thread::spawn(move || {
            drop(old);
            let made: Result<Option<Box<dyn Send>>, String> = if kind == "cam" {
                let to = out.clone();
                let ask = move || {
                    let to = to.lock().unwrap().clone();
                    to.send(ServerMsg::DevKey { kind: "cam".into() });
                };
                crate::cam::Cam::start(&name, h, ask).map(|c| {
                    let mut devices = devices.lock().unwrap();
                    devices[index].starting = false;
                    // Turned off while it was being made: it goes again at once.
                    if devices[index].wanted { *cam.lock().unwrap() = Some(c); None } else { Some(Box::new(c) as Box<dyn Send>) }
                })
            } else {
                crate::mic::Mic::start(&name).map(|m| {
                    let mut devices = devices.lock().unwrap();
                    devices[index].starting = false;
                    if devices[index].wanted { *mic.lock().unwrap() = Some(m); None } else { Some(Box::new(m) as Box<dyn Send>) }
                })
            };
            let out = out.lock().unwrap().clone();
            match made {
                Ok(None) => {
                    out.send(ServerMsg::DevReady { kind, h });
                }
                Ok(Some(unwanted)) => drop(unwanted),
                Err(error) => {
                    devices.lock().unwrap()[index] = DevWant::default();
                    crate::log::line(&format!("{kind}: {error}"));
                    out.send(ServerMsg::DevStop { kind, code: "no_device".into(), msg: error });
                }
            }
        });
        None
    }

    /// Removes the device, off the control connection's thread.
    fn dev_stop(&self, kind: &str) {
        if kind != "mic" && kind != "cam" {
            return;
        }
        let mut devices = self.devices.lock().unwrap();
        devices[usize::from(kind == "cam")].wanted = false;
        if kind == "mic" {
            if let Some(mic) = self.mic.lock().unwrap().take() {
                std::thread::spawn(move || drop(mic));
            }
        } else if let Some(cam) = self.cam.lock().unwrap().take() {
            std::thread::spawn(move || drop(cam));
        }
    }

    fn allow_clip(&self) -> bool {
        self.store.lock().unwrap().config().allow_clip
    }

    /// Input arriving over PRS: the same handling as the agent's, on the stream's thread.
    fn stream_input(&self) -> crate::engine::session::InputSink {
        let pads = self.pads.clone();
        let mut inp = input::Input::with_rect(input::SendInputEmitter, self.rect.clone()).while_heard();
        let gate = self.gate.clone();
        let mut checked = None;
        let mut pad_results = [None; pad::MAX_CONTROLLERS];
        Box::new(move |m| {
            if let Some(g) = &gate {
                if gate_blocked(g, &mut checked) || !matches!(guest::verdict(&m, g), guest::Verdict::Allow) {
                    return;
                }
            }
            match m {
            ClientMsg::Pad { id, btn, lt, rt, lx, ly, rx, ry } => {
                let result = pads.lock().unwrap().as_mut().ok_or("bus_unavailable")
                    .and_then(|p| p.pad(id, &pad::PadState { btn, lt, rt, lx, ly, rx, ry }));
                if let Some(last) = pad_results.get_mut(id as usize) {
                    if *last != Some(result) {
                        *last = Some(result);
                        crate::log::line(&format!("stream: gamepad {id}: {}", result.err().unwrap_or("accepted")));
                    }
                }
            }
            ClientMsg::PadOff { id } => {
                if let Some(p) = pads.lock().unwrap().as_mut() {
                    p.off(id);
                }
                if let Some(last) = pad_results.get_mut(id as usize) {
                    *last = None;
                }
            }
            m => {
                let _ = inp.handle(&m);
            }
            }
        })
    }
}

/// Starts or stops a per-session subscription task.
fn toggle(slot: &mut Option<tokio::task::JoinHandle<()>>, on: bool, start: impl FnOnce() -> tokio::task::JoinHandle<()>) {
    if let Some(t) = slot.take() {
        t.abort();
    }
    if on {
        *slot = Some(start());
    }
}

impl Drop for HostSession {
    fn drop(&mut self) {
        toggle(&mut self.media, false, || unreachable!());
        toggle(&mut self.clip, false, || unreachable!());
        toggle(&mut self.thumb, false, || unreachable!());
        // A stream outlives its control connection for a few seconds: the video and input travel on
        // their own UDP path, and a relay blip ended the phone's stream while it was still flowing
        // (owner, 2026-12-11). An explicit stream.stop has already cleared it. A friend's is kept
        // too when their app can come back, for a shorter time and without input meanwhile.
        let wait = match &self.gate {
            None => Some(secpar_host_core::parking::PARK),
            Some(g) => g.away().then_some(secpar_host_core::parking::PARK_FRIEND),
        };
        if let Some(wait) = wait {
            if let Some(stream) = self.stream.take() {
                if let Some(p) = self.pads.lock().unwrap().as_mut().filter(|_| self.gate.is_some()) {
                    p.rest();
                }
                Parked::park(&self.device, Parked { stream, screen: self.screen.take(), pads: self.pads.clone(), rect: self.rect.clone(), notify: self.notify.clone(), mic: self.mic.clone(), cam: self.cam.clone() }, wait);
                return;
            }
        }
        self.dev_stop("mic");
        self.dev_stop("cam");
        if let Some(p) = self.pads.lock().unwrap().as_mut() {
            p.linger(std::time::Duration::from_secs(5));
        }
    }
}

/// A running stream whose control connection dropped, kept by device (`secpar_host_core::parking`).
struct Parked {
    stream: StreamSession,
    screen: Option<crate::win::vdd::Lease>,
    pads: Arc<Mutex<Option<Pads>>>,
    rect: input::Rect,
    notify: Arc<Mutex<Outbox>>,
    mic: crate::mic::Slot,
    cam: crate::cam::Slot,
}

static PARKED: std::sync::LazyLock<secpar_host_core::parking::Parking<Parked>> = std::sync::LazyLock::new(Default::default);
static RUNNING: std::sync::LazyLock<secpar_host_core::parking::Running> = std::sync::LazyLock::new(Default::default);

impl Parked {
    fn park(device: &str, p: Parked, wait: std::time::Duration) {
        crate::log::line(&format!("stream: control connection dropped; keeping the stream for {} s", wait.as_secs()));
        PARKED.park(device, p, wait, |p: Parked| {
            crate::log::line("stream: the device did not come back; stream ended");
            p.end();
        });
    }

    fn take(device: &str) -> Option<Parked> {
        PARKED.take(device)
    }

    /// Ends the stream (it says goodbye to the device) and lets its controllers go after a while.
    fn end(self) {
        if let Some(p) = self.pads.lock().unwrap().as_mut() {
            p.linger(std::time::Duration::from_secs(5));
        }
        drop(self.stream);
        drop(self.screen);
        if let Some(mic) = self.mic.lock().unwrap().take() {
            std::thread::spawn(move || drop(mic));
        }
        if let Some(cam) = self.cam.lock().unwrap().take() {
            std::thread::spawn(move || drop(cam));
        }
    }
}

impl Session for HostSession {
    fn on_binary(&mut self, b: &[u8]) -> Option<ServerMsg> {
        self.incoming.chunk(b)
    }

    fn on_msg(&mut self, m: ClientMsg) -> Option<ServerMsg> {
        // The old connection may only have been noticed dead after this one opened: its stream is
        // parked by now, and this session takes it on its first message.
        if self.stream.is_none() {
            if let Some(p) = Parked::take(&self.device) {
                crate::log::line("stream: the device is back; its stream carries on");
                *p.notify.lock().unwrap() = self.out.clone();
                self.notify = p.notify;
                self.rect = p.rect;
                self.input = input::Input::with_rect(input::SendInputEmitter, self.rect.clone());
                self.pads = p.pads;
                self.stream = Some(p.stream);
                self.screen = p.screen;
                self.mic = p.mic;
                self.cam = p.cam;
            }
        }
        let of = m.t();
        let err = |code: &str, msg: &str| Some(ServerMsg::error(code, msg, Some(of)));
        if let Some(g) = &self.gate {
            // The agent already filtered this. These never run for a friend, whatever the grant says.
            if matches!(m, ClientMsg::Power { .. } | ClientMsg::Unlock { .. } | ClientMsg::FsList { .. } | ClientMsg::FsGet { .. }
                | ClientMsg::FsMkdir { .. } | ClientMsg::FsRename { .. } | ClientMsg::FsMove { .. } | ClientMsg::FsDelete { .. }
                | ClientMsg::Net | ClientMsg::MediaSub { .. } | ClientMsg::MediaCmd { .. } | ClientMsg::ThumbSub { .. }) {
                return err("forbidden", "This is not allowed for a friend.");
            }
            if gate_blocked(g, &mut self.checked) {
                return None;
            }
        }
        match m {
            ClientMsg::MouseMove { .. }
            | ClientMsg::MouseButton { .. }
            | ClientMsg::MouseScroll { .. }
            | ClientMsg::Key { .. }
            | ClientMsg::MousePos { .. }
            | ClientMsg::Pen(_)
            | ClientMsg::Text { .. } => self.input.handle(&m).err().and_then(|c| err(c, "invalid input")),
            ClientMsg::Power { a } => match power::power(&a) {
                Ok(()) => Some(ServerMsg::Ok { of: of.into() }),
                Err(c) => err(c, "power action failed"),
            },
            ClientMsg::MediaSub { on } => {
                let out = self.out.clone();
                toggle(&mut self.media, on, || media::subscribe(out));
                None
            }
            ClientMsg::MediaCmd { c, v } => match media::Cmd::parse(&c, v) {
                Ok(cmd) => {
                    tokio::task::spawn_blocking(move || media::run(cmd));
                    None
                }
                Err(code) => err(code, "unknown media command"),
            },
            ClientMsg::Net => {
                let st = self.net.lock().unwrap().clone();
                Some(ServerMsg::Net {
                    lan: commands::rank_ips(win::sys::adapters().0),
                    public: st.public,
                    anywhere: self.store.lock().unwrap().config().anywhere,
                    upnp: st.upnp,
                })
            }
            ClientMsg::ThumbSub { on, hd } => {
                // The owner can keep this screen private: then no device or friend gets a still.
                let on = on && self.store.lock().unwrap().config().previews;
                let out = self.out.clone();
                toggle(&mut self.thumb, on, || thumb::subscribe(out, secpar_thumb::Format::from_hd(hd)));
                None
            }
            ClientMsg::Pad { id, btn, lt, rt, lx, ly, rx, ry } => {
                let mut pads = self.pads.lock().unwrap();
                let Some(p) = pads.as_mut() else { return err("unsupported", "controller driver is not installed") };
                p.pad(id, &pad::PadState { btn, lt, rt, lx, ly, rx, ry }).err().and_then(|c| err(c, "gamepad error"))
            }
            ClientMsg::PadOff { id } => {
                if let Some(p) = self.pads.lock().unwrap().as_mut() {
                    p.off(id);
                }
                None
            }
            ClientMsg::PadKind { kind } => {
                if let Some(p) = self.pads.lock().unwrap().as_mut() {
                    p.set_kind(kind);
                }
                None
            }
            ClientMsg::StreamStart { w, h, fps, codecs, max_kbps, audio, cands, display, chroma, late_cands, smooth } => {
                self.stream = None; // a restart from this phone replaces its stream
                // The virtual display exists only while someone streams: added before capture starts.
                let (virtual_on, size) = {
                    let store = self.store.lock().unwrap();
                    (store.config().virtual_display, crate::win::vdd::parse_size(&store.config().virtual_size))
                };
                if !virtual_on {
                    self.screen = None;
                } else if self.screen.is_none() && crate::win::vdd::available() {
                    match crate::win::vdd::lease(size) {
                        Ok(lease) => self.screen = Some(lease),
                        Err(e) => crate::log::line(&format!("virtual display: {e}")),
                    }
                }
                let cands = cands.iter().filter_map(|c| c.parse().ok()).collect();
                let st = self.net.lock().unwrap().clone();
                let public = st.public.filter(|_| st.upnp).and_then(|ip| ip.parse().ok());
                let (fps, max_kbps) = (if fps == 0 { 60 } else { fps }, if max_kbps == 0 { 20000 } else { max_kbps });
                let (w,h,fps)=crate::engine::session::quality_limit(&self.store.lock().unwrap().config().max_quality,w,h,fps);
                let display = if display.is_empty() { self.store.lock().unwrap().config().display.clone() } else { display };
                let encoder=self.store.lock().unwrap().config().encoder.clone();
                let p = Params { w, h, fps, codecs, max_kbps, encoder, audio, cands, public, display, gate: self.gate.clone(), rect: self.rect.clone(), chroma444: chroma == "444", smooth, mic: self.mic.clone(), cam: self.cam.clone(), device: self.device.clone(), late_cands };
                let to = self.notify.clone();
                let notify: crate::engine::session::Notify = Arc::new(move |m| {
                    let out = to.lock().unwrap().clone();
                    out.send(m);
                });
                let bind = std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
                // One stream per device: one it left running elsewhere ends first (see `Running`).
                if RUNNING.end(&self.device) {
                    crate::log::line("stream: this device started a new stream; its earlier one ended");
                }
                let cap_games = self.store.lock().unwrap().config().cap_games;
                match StreamSession::start(p, bind, notify, self.stream_input()) {
                    Ok((ready, mut s)) => {
                        if cap_games {
                            s.cap_games(fps);
                        }
                        RUNNING.started(&self.device, s.ender());
                        self.stream = Some(s);
                        Some(ready)
                    }
                    Err(e) => Some(e),
                }
            }
            ClientMsg::StreamStop => {
                self.stream = None;
                self.screen = None;
                None
            }
            ClientMsg::StreamDisplay { id } => {
                if let Some(s) = &self.stream {
                    s.switch_display(id);
                }
                None
            }
            ClientMsg::StreamSize { w, h } => {
                if let Some(s) = &self.stream {
                    s.resize(w, h);
                }
                None
            }
            ClientMsg::StreamRate { fps, max_kbps, chroma, smooth } => {
                let (fps, max_kbps) = (if fps == 0 { 60 } else { fps }, if max_kbps == 0 { 20000 } else { max_kbps });
                let (profile, cap_games) = {
                    let store = self.store.lock().unwrap();
                    (store.config().max_quality.clone(), store.config().cap_games)
                };
                let (_, _, fps) = crate::engine::session::quality_limit(&profile, 0, 0, fps);
                if let Some(s) = &mut self.stream {
                    if cap_games {
                        s.cap_games(fps);
                    }
                    s.set_rate(crate::engine::session::Rate { fps, max_kbps, chroma444: chroma == "444", smooth });
                }
                None
            }
            ClientMsg::StreamCand { c, public } => {
                if let (Some(s), Ok(a)) = (&self.stream, c.parse::<std::net::SocketAddr>()) {
                    crate::log::line(&format!("stream: phone {} {a}", if public { "public address" } else { "candidate" }));
                    if a.is_ipv6() {
                        let out = self.out.clone();
                        s.meet_over_six(a, move |c| { out.send(ServerMsg::StreamCand { c: c.to_string(), public: true, session: None, relays: vec![] }); });
                        return None;
                    }
                    if public {
                        s.add_public(a);
                        return None;
                    }
                    s.add_cand(a);
                    // the phone relays: relay too, so both ends talk relay-to-relay (carrier NATs)
                    let (sh, store, out) = (s.shared(), self.store.clone(), self.out.clone());
                    std::thread::spawn(move || {
                        let (stopped, told) = (Arc::downgrade(&sh), Arc::downgrade(&sh));
                        sh.open_relay(secpar_host_core::relay::Needs {
                            stopped: Arc::new(move || stopped.upgrade().is_none_or(|sh| sh.stopped())),
                            server: Arc::new(move || crate::remote::turn_server(&store)),
                            tell: Arc::new(move |relayed| {
                                if let Some(sh) = told.upgrade() {
                                    sh.punch(std::iter::empty());
                                    out.send(ServerMsg::StreamCand { c: relayed.to_string(), public: false, session: None, relays: secpar_host_core::relay::times() });
                                }
                            }),
                            note: crate::log::line,
                        });
                    });
                }
                None
            }
            ClientMsg::ClipSub { on } => {
                if on && !self.allow_clip() {
                    return err("unsupported", "clipboard sharing is off on this PC");
                }
                let (out, store, sid) = (self.out.clone(), self.store.clone(), self.sid);
                toggle(&mut self.clip, on, || {
                    let mut rx = clip::hub().tx.subscribe();
                    tokio::spawn(async move {
                        loop {
                            match rx.recv().await {
                                Ok((origin, m)) if origin != Some(sid) && store.lock().unwrap().config().allow_clip => {
                                    if !out.send(m) {
                                        break;
                                    }
                                }
                                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                                Err(_) => break,
                            }
                        }
                    })
                });
                None
            }
            ClientMsg::Clip { mime, data } => {
                if !self.allow_clip() {
                    return err("unsupported", "clipboard sharing is off on this PC");
                }
                match clip::Content::from_msg(&mime, &data).filter(|c| clip::within_limit(c.mime(), c.bytes().len())) {
                    Some(c) => {
                        let sid = self.sid;
                        tokio::task::spawn_blocking(move || clip::hub().write(&c, sid));
                        None
                    }
                    None => err("bad_request", "unsupported or oversized clipboard data"),
                }
            }
            ClientMsg::FileBegin { id, name, size, dir } => {
                let (files_on, edits_on) = { let st = self.store.lock().unwrap(); (st.config().allow_files, st.config().allow_file_edits) };
                Some(match dir {
                    _ if !files_on => ServerMsg::FileError { id, code: "denied".into() },
                    None => self.incoming.begin(&id, &name, size),
                    // Uploading into the folder being browsed is a file edit: same switch, never for friends.
                    Some(_) if !edits_on || self.gate.is_some() => ServerMsg::FileError { id, code: "denied".into() },
                    Some(d) => match fs_edit::target_dir(&d, &fs_edit::system_folders()) {
                        Ok(base) => self.incoming.begin_in(&base, &id, &name, size),
                        Err(_) => ServerMsg::FileError { id, code: "denied".into() },
                    },
                })
            }
            ClientMsg::FileEnd { id, sha256 } => Some(self.incoming.end(&id, &sha256)),
            ClientMsg::FileAccept { id, offset } => {
                let Some(path) = self.outgoing.lock().unwrap().remove(&id) else {
                    return Some(ServerMsg::FileError { id, code: "denied".into() });
                };
                let out = self.out.clone();
                let alive = self.sending.start(&id);
                let pace = secpar_network::yielding::Transfer::new(&self.device, !out.local());
                tokio::task::spawn_blocking(move || {
                    let Some(key) = files::parse_uuid(&id) else { return };
                    match files::stream(&path, &key, offset, &pace, &mut |f| alive.load(std::sync::atomic::Ordering::Acquire) && out.send_bin_blocking(f)) {
                        Ok(sha256) => out.send_after_bin_blocking(ServerMsg::FileEnd { id, sha256 }),
                        Err(_) => out.send(ServerMsg::FileError { id, code: "denied".into() }),
                    };
                });
                None
            }
            ClientMsg::FileReject { id } => {
                self.outgoing.lock().unwrap().remove(&id);
                None
            }
            ClientMsg::FileCancel { id } => {
                self.sending.cancel(&id);
                self.incoming.cancel(&id);
                self.outgoing.lock().unwrap().remove(&id);
                None
            }
            ClientMsg::FsList { path } => {
                if !self.store.lock().unwrap().config().allow_files {
                    return err("unsupported", "file transfer is off on this PC");
                }
                match files::list(&path, &win::session::user_profile()) {
                    Ok(entries) => Some(ServerMsg::FsList { path, entries }),
                    Err(e) => err("denied", &e.to_string()),
                }
            }
            ClientMsg::FsGet { path, batch } => {
                if !self.store.lock().unwrap().config().allow_files {
                    return err("unsupported", "file transfer is off on this PC");
                }
                let (outgoing, out) = (self.outgoing.clone(), self.out.clone());
                tokio::task::spawn_blocking(move || match files::offer_tree(&outgoing, std::path::Path::new(&path)) {
                    Ok(offers) => offers.into_iter().for_each(|mut m| {
                        if let ServerMsg::FileOffer { batch: tag, .. } = &mut m { *tag = batch; }
                        out.send(m);
                    }),
                    Err(e) => {
                        out.send(ServerMsg::error("denied", &e.to_string(), Some("fs.get")));
                    }
                });
                None
            }
            m @ (ClientMsg::FsMkdir { .. } | ClientMsg::FsRename { .. } | ClientMsg::FsMove { .. } | ClientMsg::FsDelete { .. }) => {
                let edits_on = { let st = self.store.lock().unwrap(); st.config().allow_files && st.config().allow_file_edits };
                if !edits_on {
                    return err("unsupported", "changing files is off on this PC");
                }
                let out = self.out.clone();
                tokio::task::spawn_blocking(move || out.send(fs_edit::run(m, &fs_edit::system_folders())));
                None
            }
            ClientMsg::Unlock { secret } => {
                let out = self.out.clone();
                tokio::task::spawn_blocking(move || {
                    let ok = crate::unlock::unlock(&secret);
                    crate::log::line(&format!("unlock: {}", if ok { "unlocked" } else { "still locked" }));
                    out.send(ServerMsg::UnlockResult { ok });
                });
                None
            }
            ClientMsg::DevStart { kind, h } => self.dev_start(&kind, h),
            ClientMsg::DevStop { kind } => {
                self.dev_stop(&kind);
                None
            }
            _ => err("unsupported", "not supported by this PC yet"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::toggle;
    use std::time::Duration;

    #[tokio::test]
    async fn subscription_starts_restarts_and_stops() {
        let mut slot = None;
        toggle(&mut slot, true, || tokio::spawn(tokio::time::sleep(Duration::from_secs(60))));
        let first = slot.as_ref().unwrap().id();
        toggle(&mut slot, true, || tokio::spawn(tokio::time::sleep(Duration::from_secs(60))));
        assert_ne!(slot.as_ref().unwrap().id(), first, "re-subscribing replaces the timer, never doubles it");
        let h = slot.take().unwrap();
        let abort = h.abort_handle();
        slot = Some(h);
        toggle(&mut slot, false, || unreachable!());
        assert!(slot.is_none());
        tokio::task::yield_now().await;
        assert!(abort.is_finished(), "unsubscribing stops the timer");
    }
}
