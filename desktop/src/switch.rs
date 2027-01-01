//! Switching to another of your computers, or a friend's, from the stream bar. The stream on screen keeps running
//! while the next one connects unseen and unheard; it is replaced once the next one has a picture.
//! If the next one fails, nothing on screen changed.
use super::*;

/// How long the account and the computer get to hand over a credential.
const CREDENTIAL_WAIT: Duration = Duration::from_secs(30);
/// How long the next stream gets to show a picture.
const PICTURE_WAIT: Duration = Duration::from_secs(20);
/// How long the line about a failed switch stays, fading.
pub(crate) const NOTE_SHOW: Duration = Duration::from_secs(3);
/// Seconds a line about the microphone, the camera or what the host allows stays, the last one fading.
pub(crate) const NOTE_SECS: f32 = 6.;

/// Where a session starts from.
pub(super) enum Start {
    Guest(account::Grant),
    Pair { pairing: Pairing, lan_first: bool },
    Saved(Computer),
    Nothing,
}
/// A switch on its way.
pub(super) struct Switching {
    /// The account's id for the computer.
    pub id: String,
    pub name: String,
    /// A friend's computer: their username.
    friend: Option<String>,
    /// The friend is asked first.
    asking: bool,
    since: Instant,
    standby: Option<Standby>,
}
impl Switching {
    /// The line under the bar.
    pub fn line(&self) -> String {
        match &self.friend {
            Some(friend) if self.asking && self.standby.is_none() => format!("Waiting for @{friend}"),
            _ => connecting_text(Some(&self.name)),
        }
    }
}
/// What a friend's computer allows the stream that takes over.
struct Guest { computer: String, name: String, clipboard: bool }
/// The next stream, running behind the one on screen.
struct Standby {
    guest: Option<Guest>,
    owner: String,
    /// Paired just now: the credential is kept once the computer answers.
    pairing: bool,
    computer: Option<Computer>,
    command: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    /// What the host said so far, for the window to catch up on at the switch.
    held: Vec<Event>,
    decoder: video::Worker,
    video_route: video::Route,
    audio_route: audio_worker::Route,
    fps: u32,
    asked: Asked,
}
/// The quality a session was started with. It starts with the same again when its host restarts.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Asked { size: (u32, u32), rate: (u32, u32), colour: bool }
impl Asked {
    pub fn of(options: &Options, colour: bool) -> Self {
        Self { size: (options.width, options.height), rate: (options.fps, options.max_kbps), colour }
    }
}
/// A computer the stream bar offers: the account's id, its name and its latest round trip.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice { pub id: String, pub name: String, pub ping: Option<u16>,
    /// The friend whose computer it is, by username.
    pub friend: Option<String> }

pub(crate) fn failed_text(name: &str) -> String {
    if name.is_empty() { "Could not connect".into() } else { format!("Could not connect to {name}") }
}

/// Keeps what the window needs at the switch. The host repeats some of it many times while the
/// next stream waits, so only the newest of those stays.
fn hold(held: &mut Vec<Event>, event: Event) {
    match &event {
        // Old sound and old numbers mean nothing by then.
        Event::Audio { .. } | Event::Stats { .. } | Event::Rumble(_) | Event::Video(_) => return,
        Event::Cursor { .. } | Event::CursorShape { .. } | Event::StreamInfo { .. } | Event::Displays(_)
        | Event::Status(_) | Event::FullColour(_) | Event::HostEncoder(_) | Event::Clipboard(_) | Event::Caps(_) | Event::PadSupport(_)
        | Event::Managed(_) => {
            let kind = std::mem::discriminant(&event);
            held.retain(|e| std::mem::discriminant(e) != kind);
        }
        _ => {}
    }
    held.push(event);
}

/// Asks a session to stop and reads what it still says, so it can say goodbye to its host.
fn retire(command: Option<mpsc::Sender<Command>>, events: Option<mpsc::Receiver<Event>>) {
    std::thread::spawn(move || {
        if let Some(command) = command { let _ = command.blocking_send(Command::Stop); }
        if let Some(mut events) = events { while events.blocking_recv().is_some() {} }
    });
}

/// Runs a session on its own thread. Every message from it wakes the window.
/// `codecs` lists the formats to ask for. The first check of the HEVC decoder takes a moment, so it
/// runs while the connection is made.
pub(super) fn open_session(ctx: &egui::Context, mut options: Options, start: Start, codecs: impl FnOnce() -> Vec<String> + Send + 'static)
    -> (mpsc::Sender<Command>, mpsc::Receiver<Event>) {
    let ctx = ctx.clone();
    let (tx, mut rx) = mpsc::channel(256);
    let (ui_tx, ev_rx) = mpsc::channel(8);
    std::thread::spawn(move || {
        let runtime = match secpar_client::priority::runtime()
        {
            Ok(r) => r,
            Err(_) => {
                let _ = ui_tx.blocking_send(Event::Ended(
                    "Could not start the connection worker".into(),
                ));
                ctx.request_repaint();
                return;
            }
        };
        runtime.block_on(async move {
            let codecs = tokio::task::spawn_blocking(codecs);
            // The session's messages, passed on with a wake-up for the window.
            let (ev_tx, mut from_session) = mpsc::channel(8);
            let wake = ctx.clone();
            let passing = tokio::spawn(async move {
                while let Some(event) = from_session.recv().await {
                    if ui_tx.send(event).await.is_err() { break; }
                    present::draw_once(&wake);
                }
            });
            let connection = match start {
                Start::Guest(g) => {
                    // Which friend computer this was, by its id, so the log shows where a stream went.
                    let started = std::time::Instant::now();
                    let joined = Connected::guest(&g.relay, &g.pc, g.pin, &g.grant, &g.name, &crate::device_name()).await;
                    secpar_client::connlog::note(&secpar_client::connlog::short_label(&g.pc), "guest",
                        if joined.is_ok() { "joined" } else { "refused" }, started.elapsed().as_millis() as u64);
                    joined
                }
                Start::Pair { pairing, lan_first: true } => Connected::pair_lan_first(pairing, &device_name()).await,
                Start::Pair { pairing, lan_first: false } => Connected::pair(pairing, &device_name()).await,
                Start::Saved(c) => {
                    let connected = Connected::reconnect(c, &device_name()).await;
                    if let Ok(c) = &connected { account::save_learned(c); }
                    connected
                }
                Start::Nothing => Err("Computer unavailable".into()),
            };
            // A list of its own: two sessions run at once during a switch.
            options.codecs = std::sync::Arc::new(std::sync::Mutex::new(codecs.await.unwrap_or_else(|_| vec!["h264".into()])));
            let result = match connection {
                Ok(c) => stay_connected(c, options, &mut rx, ev_tx.clone()).await,
                Err(e) => Err(e),
            };
            let _ = ev_tx
                .send(Event::Ended(result.err().unwrap_or("Disconnected".into())))
                .await;
            drop(ev_tx);
            let _ = passing.await;
            ctx.request_repaint();
        });
    });
    (tx, ev_rx)
}

/// The account's other computers that can be opened now, without the one on screen.
fn choices(computers: &[account::OwnedComputer], local: Option<&str>, streaming: Option<&str>, streamed: Option<&[u8; 32]>,
    ping: impl Fn(&str) -> Option<u16>) -> Vec<Choice> {
    account::remote_computers(computers, local).into_iter()
        .filter(|c| c.online == 1 && c.linked == 1 && Some(c.id.as_str()) != streaming)
        .filter(|c| match (streamed, account::fingerprint_of(c)) { (Some(on_screen), Some(this)) => *on_screen != this, _ => true })
        .map(|c| Choice { id: c.id.clone(), name: c.name.clone(), ping: ping(&c.id), friend: None })
        .collect()
}
/// Friends' computers that can be opened now, without the one on screen.
fn friends_choices(computers: &[&account::FriendComputer], streaming: Option<&str>) -> Vec<Choice> {
    computers.iter().filter(|c| Some(c.id.as_str()) != streaming)
        .map(|c| Choice { id: c.id.clone(), name: c.name.clone(), ping: None, friend: Some(c.owner_handle.clone()) })
        .collect()
}

impl App {
    /// The computers the Display menu lists under the displays: yours, then your friends'.
    pub(super) fn other_computers(&self) -> Vec<Choice> {
        if self.account.user.is_none() { return vec![]; }
        let streamed = self.computer.as_ref().filter(|_| !self.guest_session).map(|c| &c.fingerprint);
        let mut list = choices(&self.account.computers, self.account.local_id(), self.streamed_id.as_deref(), streamed,
            |id| self.account.ping(id));
        list.extend(friends_choices(&self.account.friends_computers(), self.guest_computer.as_deref()));
        // The one being connected to stays until it answers, so it can always be called off.
        if let Some(next) = self.switching.as_ref().filter(|s| list.iter().all(|c| c.id != s.id)) {
            let at = if next.friend.is_some() { list.len() } else { list.iter().take_while(|c| c.friend.is_none()).count() };
            list.insert(at, Choice { id: next.id.clone(), name: next.name.clone(), ping: None, friend: next.friend.clone() });
        }
        list
    }
    /// Opens another computer behind the stream on screen. Picking the same one again gives up on it.
    pub(super) fn switch_computer(&mut self, #[allow(unused_variables)] ctx: &egui::Context, choice: Choice) {
        let same = self.switching.as_ref().is_some_and(|s| s.id == choice.id);
        self.cancel_switch();
        if same { return; }
        secpar_client::connlog::note(&choice.id, "switch", "asked", 0);
        self.switch_failed = None;
        let mut asking = false;
        if choice.friend.is_some() {
            let Some(computer) = self.account.friends_computers().into_iter().find(|c| c.id == choice.id).cloned() else { return };
            asking = computer.connect != "always";
            self.account.connect_friend(computer);
        } else { self.account.connect_owned(choice.id.clone()); }
        self.switching = Some(Switching { id: choice.id, name: choice.name, friend: choice.friend, asking, since: Instant::now(), standby: None });
        #[cfg(feature = "ui-review")]
        self.review_standby(ctx);
    }
    /// SECPAR_REVIEW_SWITCH: "fail", "ask" or "no" (a friend's answer), or a recorded stream (as SECPAR_REVIEW_STREAM) that plays as the
    /// next computer after two seconds.
    #[cfg(feature = "ui-review")]
    fn review_standby(&mut self, ctx: &egui::Context) {
        // A friend who has not answered yet, or said no.
        match std::env::var("SECPAR_REVIEW_SWITCH").as_deref() {
            Ok("ask") => { self.account.guest_refused = None; return; }
            Ok("no") => { self.account.guest_refused = Some("@Riley said no.".into()); return; }
            _ => {}
        }
        let (Ok(path), Some(switching)) = (std::env::var("SECPAR_REVIEW_SWITCH"), &mut self.switching) else { return };
        let (command, mut commands) = mpsc::channel(256);
        let (tx, events) = mpsc::channel(8);
        let (audio_route, video_route) = (audio_worker::Route::default(), video::Route::default());
        let decoder = video::Worker::with_frame_rate(ctx.clone(), self.client.decoder, 60, || video::expected(&[]));
        let wake = ctx.clone();
        std::thread::spawn(move || {
            std::thread::spawn(move || while let Some(c) = commands.blocking_recv() { if matches!(c, Command::Stop) { eprintln!("review_switch standby stopped"); } });
            std::thread::sleep(Duration::from_secs(2));
            let send = |event| { let sent = tx.blocking_send(event).is_ok(); present::draw_once(&wake); sent };
            if path == "fail" { send(Event::Ended("Computer unreachable".into())); return; }
            let bytes = std::fs::read(path).unwrap_or_default();
            send(Event::StreamInfo { width: 800, height: 450, fps: 60 });
            send(Event::Displays(serde_json::json!({"current": "1", "list": [{"id": "1", "name": "Display 1"}]})));
            let mut id = 0;
            while !bytes.is_empty() {
                let mut at = 0;
                while at + 5 <= bytes.len() {
                    let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
                    let Some(data) = bytes.get(at + 5..at + 5 + len) else { break };
                    let header = secpar_stream::frame::FrameHeader { refresh: false, back: 0, len: len as u32, capture_us: 0, keyframe: bytes[at + 4] == 1, codec: secpar_stream::frame::Codec::H264 };
                    if !send(Event::Video(secpar_client::receiver::VideoFrame { id, header, data: data.to_vec(), conceal: false })) { return; }
                    id += 1; at += 5 + len;
                    std::thread::sleep(Duration::from_micros(16_600));
                }
            }
        });
        switching.standby = Some(Standby { guest: None, owner: "review".into(), pairing: false, computer: None, command, events, held: vec![], decoder, video_route, audio_route, fps: 60, asked: Asked::of(&self.options, self.client.full_colour) });
    }
    /// Gives up on the next stream; the one on screen stays.
    pub(super) fn cancel_switch(&mut self) {
        let Some(switching) = self.switching.take() else { return };
        match switching.standby {
            Some(standby) => {
                standby.video_route.output(None);
                retire(Some(standby.command), Some(standby.events));
            }
            // Its credential may still be on the way: it must not open a stream later.
            None if switching.friend.is_some() => self.account.cancel_guest(),
            None => self.account.drop_owned_connection(),
        }
    }
    fn switch_did_fail(&mut self, why: &str) {
        let Some(text) = self.switching.as_ref().map(|s| failed_text(&s.name)) else { return };
        self.switch_failed_as(why, text);
    }
    fn switch_failed_as(&mut self, why: &str, text: String) {
        let Some(switching) = &self.switching else { return };
        secpar_client::connlog::note(&switching.id, "switch", &format!("failed: {why}"), switching.since.elapsed().as_millis() as u64);
        self.switch_failed = Some((text, Instant::now()));
        self.cancel_switch();
    }
    /// The credential for the next computer: its stream starts behind the one on screen, with the
    /// same quality. Its sound stays off until the switch.
    pub(super) fn standby_connection(&mut self, ctx: &egui::Context, connection: account::OwnedConnection) {
        let signed_in = self.account.user.as_ref().map(|user| user.id.clone());
        let (owner, id, computer, start) = match connection {
            account::OwnedConnection::Cached { owner, id, computer } => (owner, id, Some(computer.clone()), Start::Saved(computer)),
            account::OwnedConnection::Pair { owner, id, pairing } => (owner, id, None, Start::Pair { pairing, lan_first: true }),
        };
        if signed_in.as_deref() != Some(owner.as_str()) { return; }
        if !self.switching.as_ref().is_some_and(|s| s.id == id && s.standby.is_none()) { return; }
        self.start_standby(ctx, owner, computer, None, start);
    }
    /// The friend said yes: their computer's stream starts behind the one on screen.
    pub(super) fn standby_guest(&mut self, ctx: &egui::Context, grant: account::Grant) {
        let Some(owner) = self.account.user.as_ref().map(|user| user.id.clone()) else { return };
        if !self.switching.as_ref().is_some_and(|s| s.id == grant.computer && s.friend.is_some() && s.standby.is_none()) { return; }
        self.start_standby(ctx, owner, None, Some(grant.clone()), Start::Guest(grant));
    }
    fn start_standby(&mut self, ctx: &egui::Context, owner: String, computer: Option<Computer>, grant: Option<account::Grant>, start: Start) {
        let allows = |what: &str| grant.as_ref().is_none_or(|g| g.allows(what));
        let clipboard = self.client.clipboard && allows("clipboard");
        let (audio_route, video_route) = (audio_worker::Route::default(), video::Route::default());
        let options = Options {
            audio: self.client.audio && allows("audio"),
            chroma444: self.client.full_colour,
            smooth: self.client.smooth,
            turn: grant.as_ref().and_then(|g| g.turn.clone()),
            audio_sink: Some(audio_route.sink()),
            sound_on: Some(audio::audible),
            video_sink: Some(video_route.sink()),
            clipboard,
            ..self.options.clone()
        };
        let fps = options.fps;
        let asked = Asked::of(&options, options.chroma444);
        let check = self.client.codec_check();
        let decoder = video::Worker::with_frame_rate(ctx.clone(), self.client.decoder, fps, move || video::expected(&check()));
        video_route.output(Some(&decoder));
        let pairing = matches!(start, Start::Pair { .. });
        let guest = grant.map(|g| Guest { computer: g.computer, name: g.name, clipboard });
        let (command, events) = open_session(ctx, options, start, self.client.codec_check());
        if let Some(switching) = &mut self.switching {
            switching.since = Instant::now();
            switching.standby = Some(Standby { guest, owner, pairing, computer, command, events, held: vec![], decoder, video_route, audio_route, fps, asked });
        }
    }
    /// Follows the next stream: takes over once it has a picture, gives up when it ends or stalls.
    pub(super) fn follow_switch(&mut self, ctx: &egui::Context) {
        let Some(switching) = &mut self.switching else { return };
        let waited = switching.since.elapsed();
        let Some(standby) = &mut switching.standby else {
            // A friend may take minutes to answer; the account ends that wait itself.
            if switching.friend.is_some() {
                if let Some(why) = self.account.guest_refused.take() { self.switch_failed_as("refused", why); }
            } else if waited > CREDENTIAL_WAIT { self.switch_did_fail("no credential"); }
            return;
        };
        let mut paired = None;
        let mut ended = None;
        while let Ok(event) = standby.events.try_recv() {
            match event {
                // What a friend's computer says of itself is not kept as one of yours.
                Event::Paired(_) if standby.guest.is_some() => {}
                Event::Paired(c) => {
                    if std::mem::take(&mut standby.pairing) { paired = Some((standby.owner.clone(), switching.id.clone(), c.clone())); }
                    standby.computer = Some(c);
                }
                Event::Ended(why) => { ended = Some(why); break; }
                Event::Video(frame) => standby.decoder.submit(frame),
                event => {
                    if let Event::StreamInfo { fps, .. } = &event { standby.fps = *fps; standby.decoder.set_frame_rate(*fps); }
                    if let Event::FullColour(on) = &event { standby.decoder.set_full_colour(*on); }
                    hold(&mut standby.held, event);
                }
            }
        }
        let progress = standby.decoder.progress();
        if progress.request_key { let _ = standby.command.try_send(Command::Keyframe); }
        if progress.hevc_failed.is_some() { let _ = standby.command.try_send(Command::Codecs(vec!["h264".into()])); }
        if progress.colour_failed { let _ = standby.command.try_send(Command::FullColour(false)); }
        if let Some((owner, id, computer)) = paired { self.account.remember_owned(owner, id, computer); }
        if let Some(fault) = progress.hevc_failed { self.note_hevc_fault(fault); }
        if let Some(why) = ended.or(progress.error) { self.switch_did_fail(&why); }
        else if progress.decoded > 0 { self.finish_switch(ctx); }
        else if waited > PICTURE_WAIT { self.switch_did_fail("no picture"); }
    }
    /// Asks a session that starts from its first quality for what was picked since.
    pub(super) fn ask_quality_again(&mut self) {
        let now = Asked::of(&self.options, self.client.full_colour);
        if now.size != self.asked.size { self.send(Command::Size(now.size.0, now.size.1)); }
        if now.rate != self.asked.rate { self.send(Command::Rate(now.rate.0, now.rate.1)); }
        if now.colour != self.asked.colour { self.send(Command::FullColour(now.colour)); }
    }
    /// Closes the stream on screen and puts the next one in its place. The window keeps its size
    /// and stays full screen, and the last picture stays up until the new one is drawn.
    pub(super) fn finish_switch(&mut self, ctx: &egui::Context) {
        let Some(Switching { id, since, standby, .. }) = self.switching.take() else { return };
        let Some(next) = standby else { return };
        secpar_client::connlog::note(&id, "switch", "done", since.elapsed().as_millis() as u64);
        if self.command.is_some() {
            self.capture(ctx, false);
            secpar_client::connlog::note("stream", "ended", "switched to another computer", 0);
            logs::after_session("This computer's stream from a host ended: switched to another computer".into());
        }
        self.video_route.output(None);
        self.audio_route.output(None);
        retire(self.command.take(), self.events.take());
        self.reset_stream();
        self.computer_account = next.guest.is_none().then(|| next.owner.clone());
        self.session_account = Some(next.owner.clone());
        self.owned_connecting = next.pairing.then(|| (next.owner.clone(), id.clone()));
        let clipboard = next.guest.as_ref().map_or(self.client.clipboard, |g| g.clipboard);
        self.streamed_id = next.guest.is_none().then_some(id);
        self.guest_session = next.guest.is_some();
        (self.guest_computer, self.guest_name) = next.guest.map(|g| (g.computer, g.name)).unzip();
        self.guest_error = false;
        self.nearby_session = None;
        self.session_keyboard = true;
        self.remote_keyboard = true;
        self.auto_capture_pending = true;
        self.connection_error = None;
        self.stream_fault = None;
        self.kick_note = None;
        self.status = "Connecting".into();
        self.pads.reset_session(next.command.clone());
        self.command = Some(next.command);
        self.events = Some(next.events);
        self.stream_fps = next.fps;
        self.decoder = Some(next.decoder);
        self.video_route = next.video_route;
        self.audio_route = next.audio_route;
        if self.audio.is_some() { self.audio_route.output(self.audio.as_ref()); } else { self.open_audio(); }
        if clipboard { if self.clipboard.is_none() { self.clipboard = Some(secpar_clipboard::Bridge::start()); } } else { self.clipboard = None; }
        self.held_events = next.held;
        // The quality may have been changed while it connected.
        self.asked = next.asked;
        self.ask_quality_again();
        if let Some(computer) = next.computer {
            self.computer = Some(computer.clone());
            self.held_events.insert(0, Event::Paired(computer));
        }
        ctx.request_repaint();
    }
    /// What belongs to one stream and not to the next: its displays, pointer, numbers and devices.
    pub(super) fn reset_stream(&mut self) {
        self.nearby_asks.clear();
        self.mic = None; self.mic_asked = false; self.cam = None; self.cam_asked = false; self.host_caps.clear();
        self.managed_stream = false;
        self.files.end_background();
        self.files_panel_open = false;
        self.stream_menu_open = false;
        self.pads.set_stream(false, false, || {});
        self.notice = None; self.stream_note = None; self.pad_unsupported = false; self.colour_note = None; self.codec_recheck = None; self.resize_wait = None;
        self.stream_stats = None; self.stream_loss = None; self.rtt_history.clear();
        self.delay.clear(); delay::reset();
        self.frame_rates = (Instant::now(), 0, 0, 0., 0.);
        self.video_log = (Instant::now(), 0, 0);
        self.client.active_decoder = None;
        self.full_colour = false;
        self.host_encoder.clear();
        self.stream_size = [0, 0];
        self.displays.clear();
        self.display.clear();
        self.cursor = (0, 0, false);
        self.cursor_shape = None;
        (self.cursor_known, self.cursor_ever_shown, self.cursor_hidden_since) = (false, false, None);
        self.host_released = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pc(id: &str, name: &str, online: u8, linked: u8, fp: u8) -> account::OwnedComputer {
        account::OwnedComputer { id: id.into(), name: name.into(), platform: "windows".into(),
            certificate_fp: Some(hex(fp)), linked, online, viewers: vec![] }
    }
    fn hex(byte: u8) -> String { format!("{byte:02x}").repeat(32) }
    fn ids(list: Vec<Choice>) -> Vec<String> { list.into_iter().map(|c| c.id).collect() }
    #[test]
    fn lists_only_other_computers_that_can_open() {
        let all = [pc("a", "Desk", 1, 1, 1), pc("b", "Den", 1, 1, 2), pc("c", "Off", 0, 1, 3), pc("d", "Unlinked", 1, 0, 4), pc("e", "Here", 1, 1, 5)];
        let ping = |id: &str| (id == "b").then_some(9);
        assert_eq!(choices(&all, Some("e"), Some("a"), None, ping), vec![Choice { id: "b".into(), name: "Den".into(), ping: Some(9), friend: None }]);
        // Known only by its certificate: a stream opened from the local network.
        assert_eq!(ids(choices(&all, Some("e"), None, Some(&[1; 32]), ping)), ["b"]);
        // A friend's stream leaves every one of your own.
        assert_eq!(ids(choices(&all, Some("e"), None, None, ping)), ["a", "b"]);
        assert!(choices(&[], None, None, None, ping).is_empty());
    }
    #[test]
    fn holds_only_what_the_window_needs() {
        let mut held = vec![];
        for x in 0..500 { hold(&mut held, Event::Cursor { x, y: 1, visible: true }); }
        hold(&mut held, Event::StreamInfo { width: 1920, height: 1080, fps: 60 });
        hold(&mut held, Event::StreamInfo { width: 1280, height: 720, fps: 60 });
        hold(&mut held, Event::Stats { rtt_ms: Some(5), mbps: 1., received_fps: 60., down_loss: 0, up_loss: None, arrival: None });
        hold(&mut held, Event::NearbyAsk("1".into(), "Phone".into()));
        hold(&mut held, Event::NearbyAsk("2".into(), "Tablet".into()));
        assert_eq!(held.len(), 4);
        assert!(matches!(held[0], Event::Cursor { x: 499, .. }));
        assert!(matches!(held[1], Event::StreamInfo { width: 1280, .. }));
    }
    fn friends_pc(id: &str, owner: &str) -> account::FriendComputer {
        serde_json::from_value(serde_json::json!({"id": id, "name": format!("{owner}'s PC"), "owner_handle": owner})).unwrap()
    }
    #[test]
    fn lists_friends_computers_without_the_one_on_screen() {
        let (a, b) = (friends_pc("a", "bob"), friends_pc("b", "zoe"));
        assert_eq!(ids(friends_choices(&[&a, &b], None)), ["a", "b"]);
        let left = friends_choices(&[&a, &b], Some("a"));
        assert_eq!(left, vec![Choice { id: "b".into(), name: "zoe's PC".into(), ping: None, friend: Some("zoe".into()) }]);
    }
    #[test]
    fn asks_again_only_for_what_changed() {
        let mut options = Options { width: 1920, height: 1080, fps: 60, max_kbps: 20000, ..Default::default() };
        let asked = Asked::of(&options, false);
        assert!(asked == Asked::of(&options, false));
        options.fps = 120;
        let now = Asked::of(&options, true);
        assert!(now.size == asked.size && now.rate != asked.rate && now.colour != asked.colour);
    }
    #[test]
    fn says_who_it_waits_for() {
        let mut next = Switching { id: "a".into(), name: "Den".into(), friend: Some("bob".into()), asking: true, since: Instant::now(), standby: None };
        assert_eq!(next.line(), "Waiting for @bob");
        next.asking = false;
        assert_eq!(next.line(), "Connecting to Den…");
        next.friend = None;
        assert_eq!(next.line(), "Connecting to Den…");
    }
    #[test]
    fn a_failed_switch_names_the_computer() {
        assert_eq!(failed_text("Den"), "Could not connect to Den");
        assert_eq!(failed_text(""), "Could not connect");
    }
}
