//! Live computer previews: one background connection per online computer that this device has
//! connected to before. Each asks for thumbnails (`thumb.sub`) and sends back decoded frames.
//! Nothing here runs on the render thread, and a computer being streamed is never watched.
use crate::vault;
use eframe::egui::{self, ColorImage};
use secpar_client::control::{self, Computer, Connected, Incoming};
use serde_json::json;
use secpar_client::connlog;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, watch, Notify};

/// Logical size of a preview in a computer card (16:9). It sits beside the text.
pub const WIDTH: f32 = 80.;
pub const HEIGHT: f32 = 45.;
/// Card corners are 7 with an 8 margin, so the picture steps in to 4.
const RADIUS: u8 = 4;
const RETRY: Duration = Duration::from_secs(10);
/// Pause before asking a host again that cannot give previews (no thumbnails, credential gone).
const UNSUPPORTED_RETRY: Duration = Duration::from_secs(300);
/// A preview that was just used for the Files page starts again soon, not after the usual pause.
const AFTER_HANDOFF: Duration = Duration::from_secs(1);
/// How long the Files page waits for a preview to hand over its connection before it connects itself.
pub const HANDOFF_WAIT: Duration = Duration::from_millis(1500);
/// Hosts send up to 1280 px wide frames (a portrait screen can be taller). Anything larger is not a thumbnail.
const MAX_SIDE: u32 = 2048;
/// Smaller copies made next to the full picture, so small spots never shrink a big texture on the
/// GPU (wgpu draws without mipmaps, which makes a shrunk picture grainy).
const LEVELS: [u32; 2] = [320, 640];

#[derive(Clone, PartialEq, Debug)]
pub struct Target {
    pub id: String,
    /// Vault entry that holds the credential saved by an earlier connection.
    pub key: String,
    /// Identity from the account. The saved credential must match it.
    pub fingerprint: [u8; 32],
}
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Wanted {
    pub targets: Vec<Target>,
}

type Pending = Arc<Mutex<HashMap<String, Option<Picture>>>>;

/// A decoded preview at the sizes it is drawn at, smallest first; the full picture is last.
pub struct Picture(pub Vec<ColorImage>);

impl Picture {
    /// Just one size, for pictures made in the app.
    pub fn single(image: ColorImage) -> Self {
        Picture(vec![image])
    }
}

/// A preview as textures, one per size in its [`Picture`].
#[derive(Clone)]
pub struct Pic(Vec<egui::TextureHandle>);

impl Pic {
    pub fn load(ctx: &egui::Context, name: &str, picture: Picture) -> Self {
        Pic(picture.0.into_iter().enumerate().map(|(i, image)| ctx.load_texture(format!("{name} {i}"), image, egui::TextureOptions::LINEAR)).collect())
    }
    /// The smallest size that covers `width` points on this screen, else the full picture.
    pub fn fit(&self, ctx: &egui::Context, width: f32) -> &egui::TextureHandle {
        let needed = (width * ctx.pixels_per_point()).ceil() as usize;
        self.0.iter().find(|t| t.size()[0] >= needed).unwrap_or_else(|| self.full())
    }
    pub fn full(&self) -> &egui::TextureHandle {
        self.0.last().expect("a preview has at least one size")
    }
}
/// Recent control round trips per computer, oldest first. `None` is a probe that got no answer.
pub type Pings = Arc<Mutex<HashMap<String, std::collections::VecDeque<Option<u16>>>>>;
/// How many round trips are kept: the bars on the Computers page.
pub const PING_HISTORY: usize = 16;
/// Time between probes.
const PING_EVERY: Duration = Duration::from_secs(2);
fn note_ping(pings: &Pings, id: &str, sample: Option<u16>) {
    if let Ok(mut all) = pings.lock() {
        let list = all.entry(id.to_string()).or_default();
        list.push_back(sample);
        while list.len() > PING_HISTORY { list.pop_front(); }
    }
}

/// Open connections that can change hands. A preview keeps an authenticated connection to a
/// computer; the Files page asks for it instead of connecting a second time. The connection comes
/// back with its welcome already done, so the page starts listing at once.
pub struct Handoffs<T> {
    slots: Mutex<HashMap<String, mpsc::Sender<oneshot::Sender<T>>>>,
}
/// A connection on offer. Dropping it takes the offer back.
pub struct Offer<'a, T> {
    pub requests: mpsc::Receiver<oneshot::Sender<T>>,
    owner: &'a Handoffs<T>,
    key: String,
}
impl<T> Drop for Offer<'_, T> {
    fn drop(&mut self) {
        if let Ok(mut slots) = self.owner.slots.lock() {
            slots.remove(&self.key);
        }
    }
}
impl<T> Default for Handoffs<T> {
    fn default() -> Self {
        Self { slots: Mutex::new(HashMap::new()) }
    }
}
impl<T> Handoffs<T> {
    pub fn offer(&self, key: &str) -> Offer<'_, T> {
        let (tx, requests) = mpsc::channel(1);
        if let Ok(mut slots) = self.slots.lock() {
            slots.insert(key.to_string(), tx);
        }
        Offer { requests, owner: self, key: key.to_string() }
    }
    /// The connection offered under `key`, or None at once when nothing is offered, or after
    /// `wait` when the owner does not answer.
    pub async fn take(&self, key: &str, wait: Duration) -> Option<T> {
        let tx = self.slots.lock().ok()?.get(key)?.clone();
        let (reply, answer) = oneshot::channel();
        tx.try_send(reply).ok()?;
        tokio::time::timeout(wait, answer).await.ok()?.ok()
    }
}
/// The connections the previews have open, offered to the Files page.
pub fn handoffs() -> &'static Handoffs<Connected> {
    static SHELF: std::sync::OnceLock<Handoffs<Connected>> = std::sync::OnceLock::new();
    SHELF.get_or_init(Handoffs::default)
}

/// Whether anyone can see the previews. Off, the connections stay and only the pictures stop.
fn pictures() -> &'static watch::Sender<bool> {
    static ON: std::sync::OnceLock<watch::Sender<bool>> = std::sync::OnceLock::new();
    ON.get_or_init(|| watch::channel(true).0)
}
fn want_pictures(on: bool) {
    pictures().send_if_modified(|now| std::mem::replace(now, on) != on);
}
/// For the connections: changes when the pictures should stop or start.
pub fn watch_pictures() -> watch::Receiver<bool> { pictures().subscribe() }
/// Asks a host for its pictures, or for no more of them. `hd`: this app decodes the sharp WebP
/// preview; older hosts ignore it and send the small JPEG.
pub fn picture_request(on: bool) -> serde_json::Value {
    if on { json!({"t":"thumb.sub","on":true,"hd":true}) } else { json!({"t":"thumb.sub","on":false}) }
}
/// A window that drew nothing for this long although it was asked to is hidden or minimized (KDE
/// on Wayland stops drawing those without telling the app).
const HIDDEN_AFTER: Duration = Duration::from_secs(6);
/// Asked for a frame when none was drawn for this long, to tell a hidden window from an idle one.
const ASK_AFTER: Duration = Duration::from_secs(3);

pub struct Previews {
    wanted: Option<watch::Sender<Wanted>>,
    /// When the window last drew.
    drawn: Arc<Mutex<Instant>>,
    pending: Pending,
    pings: Pings,
}
impl Previews {
    pub fn new(ctx: egui::Context) -> Self {
        let (wanted, rx) = watch::channel(Wanted::default());
        let pending = Pending::default();
        let pings = Pings::default();
        let drawn = Arc::new(Mutex::new(Instant::now()));
        let (shared, shared_pings, shared_drawn) = (pending.clone(), pings.clone(), drawn.clone());
        std::thread::spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                runtime.block_on(manage(rx, shared, shared_pings, shared_drawn, ctx));
            }
        });
        Self { wanted: Some(wanted), drawn, pending, pings }
    }
    /// No worker. Used by the screenshot review.
    #[cfg(feature = "ui-review")]
    pub fn inert() -> Self {
        Self { wanted: None, drawn: Arc::new(Mutex::new(Instant::now())), pending: Pending::default(), pings: Pings::default() }
    }
    /// Called for every frame of the window. `seen`: the previews are on the page it shows.
    pub fn drawn(&self, seen: bool) {
        if let Ok(mut at) = self.drawn.lock() { *at = Instant::now(); }
        want_pictures(seen);
    }
    pub fn set(&self, wanted: Wanted) {
        if let Some(tx) = &self.wanted {
            tx.send_if_modified(|current| {
                let changed = *current != wanted;
                if changed {
                    *current = wanted;
                }
                changed
            });
        }
    }
    /// Recent round trips to `id`, oldest first; empty when it is not being watched.
    pub fn pings(&self, id: &str) -> Vec<Option<u16>> {
        self.pings.lock().ok().and_then(|p| p.get(id).map(|l| l.iter().copied().collect())).unwrap_or_default()
    }
    #[cfg(feature = "ui-review")]
    pub fn set_pings(&self, id: &str, samples: &[Option<u16>]) {
        if let Ok(mut p) = self.pings.lock() { p.insert(id.into(), samples.iter().copied().collect()); }
    }
    /// Newest frame per computer since the last call. `None` means the preview is gone.
    pub fn take(&self) -> Vec<(String, Option<Picture>)> {
        self.pending.lock().map(|mut p| p.drain().collect()).unwrap_or_default()
    }
}

/// Part of the picture that fills a 16:9 box without stretching it. Wider or taller pictures
/// lose the same amount from both edges.
pub fn cover_uv(width: usize, height: usize) -> egui::Rect {
    cover_uv_for(width, height, WIDTH / HEIGHT)
}

/// The same for a box of any shape, given as width over height.
pub fn cover_uv_for(width: usize, height: usize, frame: f32) -> egui::Rect {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let picture = w / h;
    let (kx, ky) = if picture > frame { (frame / picture, 1.) } else { (1., picture / frame) };
    egui::Rect::from_min_max(egui::pos2((1. - kx) / 2., (1. - ky) / 2.), egui::pos2((1. + kx) / 2., (1. + ky) / 2.))
}

/// The preview in a computer card: 80 x 45, rounded one step inside the card, thin border.
pub fn show(ui: &mut egui::Ui, pic: &Pic) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(WIDTH, HEIGHT), egui::Sense::hover());
    let texture = pic.fit(ui.ctx(), WIDTH);
    let [w, h] = texture.size();
    egui::Image::new(texture).uv(cover_uv(w, h)).corner_radius(RADIUS).paint_at(ui, rect);
    ui.painter().rect_stroke(rect, RADIUS, egui::Stroke::new(1_f32, crate::design::c().line), egui::StrokeKind::Inside);
}

/// Decodes a thumbnail (WebP from current hosts, JPEG from older ones) into its sizes.
/// Rejects empty or oversized pictures before decoding them.
pub fn decode(bytes: &[u8]) -> Option<Picture> {
    let format = if bytes.starts_with(&[0xFF, 0xD8]) {
        image::ImageFormat::Jpeg
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        image::ImageFormat::WebP
    } else {
        return None;
    };
    let reader = || image::ImageReader::with_format(Cursor::new(bytes), format);
    let (w, h) = reader().into_dimensions().ok()?;
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let rgba = reader().decode().ok()?.to_rgba8();
    let mut levels: Vec<ColorImage> = LEVELS
        .iter()
        .filter(|&&lw| lw < w)
        .map(|&lw| {
            let lh = ((h as u64 * lw as u64 + w as u64 / 2) / w as u64).max(1) as u32;
            let small = image::imageops::resize(&rgba, lw, lh, image::imageops::FilterType::Triangle);
            ColorImage::from_rgba_unmultiplied([lw as usize, lh as usize], small.as_raw())
        })
        .collect();
    levels.push(ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw()));
    Some(Picture(levels))
}

/// Which previews to start and which to stop. `running` pairs a key with "already stopping".
/// A stopping one is left alone until it ends, then it can start again.
pub fn plan(wanted: &[String], running: &[(String, bool)]) -> (Vec<String>, Vec<String>) {
    let start = wanted
        .iter()
        .filter(|key| !running.iter().any(|(k, _)| k == *key))
        .cloned()
        .collect();
    let stop = running
        .iter()
        .filter(|(key, stopping)| !stopping && !wanted.contains(key))
        .map(|(key, _)| key.clone())
        .collect();
    (start, stop)
}

/// One texture per computer on the render thread, keyed by computer id.
pub struct Cache<T> {
    items: HashMap<String, T>,
}
impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self { items: HashMap::new() }
    }
}
impl<T> Cache<T> {
    pub fn apply<I>(&mut self, updates: Vec<(String, Option<I>)>, mut make: impl FnMut(&str, I) -> T) {
        for (id, image) in updates {
            match image {
                Some(image) => {
                    let item = make(&id, image);
                    self.items.insert(id, item);
                }
                None => {
                    self.items.remove(&id);
                }
            }
        }
    }
    /// Drops what is no longer shown, such as a computer that went offline or is being streamed.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.items.retain(|id, _| keep(id));
    }
    pub fn get(&self, id: &str) -> Option<&T> {
        self.items.get(id)
    }
    #[cfg(feature = "ui-review")]
    pub fn insert(&mut self, id: &str, item: T) {
        self.items.insert(id.into(), item);
    }
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

struct Task {
    id: String,
    handle: tokio::task::JoinHandle<()>,
    stop: Arc<Notify>,
    live: Arc<AtomicBool>,
    /// Set when the host cannot give previews, so it is not asked again every few seconds.
    unsupported: Arc<AtomicBool>,
    /// The connection went to the Files page.
    handed: Arc<AtomicBool>,
    stopping: bool,
}

fn publish(pending: &Pending, ctx: &egui::Context, id: &str, image: Option<Picture>) {
    if let Ok(mut p) = pending.lock() {
        p.insert(id.into(), image);
    }
    ctx.request_repaint();
}

async fn manage(mut wanted: watch::Receiver<Wanted>, pending: Pending, pings: Pings, drawn: Arc<Mutex<Instant>>, ctx: egui::Context) {
    let mut tasks: HashMap<String, Task> = HashMap::new();
    let mut retry: HashMap<String, Instant> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            changed = wanted.changed() => if changed.is_err() { break },
        }
        let want = wanted.borrow().clone();
        let idle = drawn.lock().map(|at| at.elapsed()).unwrap_or_default();
        if *pictures().borrow() {
            if idle >= HIDDEN_AFTER { want_pictures(false); }
            else if idle >= ASK_AFTER { crate::present::draw_once(&ctx); }
        }
        tasks.retain(|key, task| {
            if !task.handle.is_finished() {
                return true;
            }
            let wait = if task.unsupported.load(Ordering::Acquire) {
                UNSUPPORTED_RETRY
            } else if task.handed.load(Ordering::Acquire) {
                AFTER_HANDOFF
            } else {
                RETRY
            };
            retry.insert(key.clone(), Instant::now() + wait);
            publish(&pending, &ctx, &task.id, None);
            if let Ok(mut p) = pings.lock() { p.remove(&task.id); }
            false
        });
        retry.retain(|key, _| want.targets.iter().any(|t| t.key == *key));
        let keys: Vec<String> = want.targets.iter().map(|t| t.key.clone()).collect();
        let running: Vec<(String, bool)> = tasks.iter().map(|(k, t)| (k.clone(), t.stopping)).collect();
        let (start, stop) = plan(&keys, &running);
        for key in stop {
            if let Some(task) = tasks.get_mut(&key) {
                task.live.store(false, Ordering::Release);
                task.stop.notify_one();
                task.stopping = true;
                publish(&pending, &ctx, &task.id, None);
            }
        }
        for key in start {
            if retry.get(&key).is_some_and(|at| *at > Instant::now()) {
                continue;
            }
            let Some(target) = want.targets.iter().find(|t| t.key == key).cloned() else { continue };
            let (stop, live, unsupported, handed) = (Arc::new(Notify::new()), Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            let id = target.id.clone();
            let handle = tokio::spawn(watch_one(target, stop.clone(), live.clone(), unsupported.clone(), handed.clone(), pending.clone(), pings.clone(), ctx.clone()));
            tasks.insert(key, Task { id, handle, stop, live, unsupported, handed, stopping: false });
        }
    }
    for task in tasks.values() {
        task.stop.notify_one();
    }
    // Let each task say thumb.sub off before the runtime goes away.
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[allow(clippy::too_many_arguments)]
async fn watch_one(target: Target, stop: Arc<Notify>, live: Arc<AtomicBool>, unsupported: Arc<AtomicBool>, handed: Arc<AtomicBool>, pending: Pending, pings: Pings, ctx: egui::Context) {
    let Some(saved) = vault::load(&target.key)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_str::<Computer>(&value).ok())
        .filter(|saved| saved.fingerprint == target.fingerprint)
    else {
        // No credential yet. The account worker pairs in the background, so look again soon.
        return;
    };
    let device = crate::device_name();
    let started = Instant::now();
    let connected = tokio::select! {
        _ = stop.notified() => return,
        connected = Connected::reconnect(saved, &device) => connected,
    };
    let Ok(mut conn) = connected else { return };
    crate::account::save_learned(&conn);
    connlog::note(&connlog::short_label(&conn.computer.id), "preview", "connected", started.elapsed().as_millis() as u64);
    if !conn.caps.iter().any(|cap| cap == "thumb") {
        unsupported.store(true, Ordering::Release);
        return;
    }
    let mut seen = watch_pictures();
    let mut on = *seen.borrow_and_update();
    if on && control::send(&mut conn.socket, picture_request(true)).await.is_err() {
        return;
    }
    // One that another computer passes along is too slow for files: they get their own.
    let mut offer = handoffs().offer(&if conn.introduced { format!("introduced {}", target.key) } else { target.key.clone() });
    // A control ping every two seconds: the host answers pong, and the round trip feeds the bars.
    let mut probe = tokio::time::interval(PING_EVERY);
    probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sent: Option<Instant> = None;
    let request = loop {
        tokio::select! {
            _ = probe.tick() => {
                if sent.take().is_some() { note_ping(&pings, &target.id, None); if on { ctx.request_repaint(); } }
                if control::send(&mut conn.socket, json!({"t":"ping"})).await.is_err() { return; }
                sent = Some(Instant::now());
            }
            _ = seen.changed() => {
                let now = *seen.borrow_and_update();
                if now != on && control::send(&mut conn.socket, picture_request(now)).await.is_err() { return; }
                on = now;
            }
            request = offer.requests.recv() => break request,
            _ = stop.notified() => {
                let off = control::send(&mut conn.socket, json!({"t":"thumb.sub","on":false}));
                let _ = tokio::time::timeout(Duration::from_secs(1), off).await;
                let _ = tokio::time::timeout(Duration::from_secs(1), conn.socket.close(None)).await;
                return;
            }
            message = control::next_incoming(&mut conn.socket) => match message {
                Ok(Incoming::Binary(frame)) => {
                    if let Some(image) = control::thumb_image(&frame).and_then(decode) {
                        if live.load(Ordering::Acquire) {
                            publish(&pending, &ctx, &target.id, Some(image));
                        }
                    }
                }
                Ok(Incoming::Text(message)) => {
                    if message.get("t").and_then(|t| t.as_str()) == Some("pong") {
                        if let Some(at) = sent.take() {
                            note_ping(&pings, &target.id, Some(at.elapsed().as_millis().min(u16::MAX as u128) as u16));
                            if on { ctx.request_repaint(); }
                        }
                    }
                }
                Err(_) => return,
            },
        }
    };
    // The Files page wants this connection: stop the thumbnails, then give it over.
    drop(offer);
    // A pong still on its way would land in the Files page's reader; wait it out briefly.
    if sent.is_some() {
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            while let Ok(message) = control::next_incoming(&mut conn.socket).await {
                if matches!(&message, Incoming::Text(m) if m.get("t").and_then(|t| t.as_str()) == Some("pong")) { break; }
            }
        }).await;
    }
    if let Some(reply) = request {
        if control::send(&mut conn.socket, json!({"t":"thumb.sub","on":false})).await.is_ok() {
            handed.store(true, Ordering::Release);
            let _ = reply.send(conn);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let rgb = vec![90u8; (w * h * 3) as usize];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 60)
            .encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }
    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn unseen_previews_stop_the_pictures_and_come_back() {
        let mut seen = watch_pictures();
        assert!(*seen.borrow_and_update());
        want_pictures(true);
        assert!(!seen.has_changed().unwrap(), "every frame says the same thing; nobody is woken for it");
        want_pictures(false);
        assert!(seen.has_changed().unwrap() && !*seen.borrow_and_update());
        want_pictures(true);
        assert!(seen.has_changed().unwrap() && *seen.borrow_and_update());
        assert_eq!(picture_request(false), json!({"t":"thumb.sub","on":false}));
        assert_eq!(picture_request(true), json!({"t":"thumb.sub","on":true,"hd":true}));
    }
    #[test]
    fn crops_to_sixteen_by_nine_without_stretching() {
        assert_eq!(cover_uv(320, 180), egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)));
        let wide = cover_uv(640, 180);
        assert!((wide.width() - 0.5).abs() < 1e-6 && wide.height() == 1. && wide.min.x == 0.25);
        let tall = cover_uv(320, 360);
        assert!(tall.width() == 1. && (tall.height() - 320. / 360. * 9. / 16.).abs() < 1e-6 && (tall.min.y - (1. - tall.height()) / 2.).abs() < 1e-6);
    }
    #[test]
    fn decodes_a_host_sized_thumbnail() {
        let picture = decode(&jpeg(320, 180)).unwrap();
        assert_eq!(picture.0.len(), 1, "an old host's 320 px JPEG needs no smaller copies");
        assert_eq!(picture.0[0].size, [320, 180]);
        assert_eq!(picture.0[0].pixels.len(), 320 * 180);
    }
    #[test]
    fn decodes_a_sharp_webp_preview_with_smaller_copies() {
        let rgb = image::RgbImage::from_fn(1280, 720, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 90]));
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp).encode(rgb.as_raw(), 1280, 720, image::ExtendedColorType::Rgb8).unwrap();
        let picture = decode(&webp).unwrap();
        let sizes: Vec<[usize; 2]> = picture.0.iter().map(|i| i.size).collect();
        assert_eq!(sizes, vec![[320, 180], [640, 360], [1280, 720]]);
    }
    #[test]
    fn a_portrait_screen_is_not_mistaken_for_garbage() {
        assert_eq!(decode(&jpeg(1080, 1920)).unwrap().0.last().unwrap().size, [1080, 1920]);
    }
    #[test]
    fn rejects_garbage_and_oversized_pictures() {
        assert!(decode(&[]).is_none());
        assert!(decode(&[0xFF, 0xD8, 0xFF]).is_none());
        assert!(decode(b"not a picture").is_none());
        assert!(decode(&jpeg(2100, 16)).is_none());
    }
    #[test]
    fn starts_missing_and_stops_unwanted_previews() {
        let (start, stop) = plan(&names(&["a", "b"]), &[("b".into(), false), ("c".into(), false)]);
        assert_eq!((start, stop), (names(&["a"]), names(&["c"])));
    }
    #[test]
    fn a_stopping_preview_is_not_stopped_twice_or_restarted_early() {
        let (start, stop) = plan(&names(&["a"]), &[("a".into(), true), ("c".into(), true)]);
        assert!(start.is_empty() && stop.is_empty());
    }
    #[test]
    fn nothing_is_wanted_when_signed_out() {
        let (start, stop) = plan(&[], &[("a".into(), false)]);
        assert!(start.is_empty());
        assert_eq!(stop, names(&["a"]));
    }
    #[test]
    fn cache_replaces_frames_and_drops_gone_ones() {
        let mut cache = Cache::<u32>::default();
        cache.apply(vec![("a".into(), Some(1)), ("b".into(), Some(2))], |_, n| n);
        cache.apply(vec![("a".into(), Some(3)), ("b".into(), None::<u32>)], |_, n| n * 10);
        assert_eq!(cache.get("a"), Some(&30));
        assert_eq!(cache.get("b"), None);
        assert_eq!(cache.len(), 1);
    }
    #[test]
    fn cache_keeps_only_what_is_still_shown() {
        let mut cache = Cache::<u32>::default();
        cache.apply(vec![("a".into(), Some(1)), ("b".into(), Some(2))], |_, n| n);
        cache.retain(|id| id == "b");
        assert_eq!((cache.get("a"), cache.get("b")), (None, Some(&2)));
    }
    #[test]
    fn newest_frame_wins_in_the_pending_slot() {
        let previews = Previews { wanted: None, drawn: Arc::new(Mutex::new(Instant::now())), pending: Pending::default(), pings: Pings::default() };
        let ctx = egui::Context::default();
        publish(&previews.pending, &ctx, "a", Some(Picture::single(ColorImage::example())));
        publish(&previews.pending, &ctx, "a", None);
        let taken = previews.take();
        assert_eq!(taken.len(), 1);
        assert!(taken[0].1.is_none());
        assert!(previews.take().is_empty());
    }
}
