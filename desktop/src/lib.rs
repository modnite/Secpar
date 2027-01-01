mod account;
mod account_events;
mod signin;
mod security;
mod friend_previews;
mod alerts;
mod avatars;
#[cfg(windows)]
mod win_native;
#[cfg(any(windows, test))]
mod unzip;
pub use account::answer_link;
/// A plain system notification, for the answer process that has no window.
pub fn notice(title: &str, body: &str) { alerts::notice_now(title, body); }
/// Finishes a portable copy's last update, or takes it back if it was cut off.
pub fn settle_portable_files() { updates::settle_portable_files(); }
#[cfg(target_os = "linux")]
pub fn settle_copies() { updates::settle_copies(); }
mod card;
mod awake;
mod window_life;
use std::time::Instant;
mod client_settings;
mod video;
mod picture;
mod present;
mod delay;
mod previews;
mod gpu;
#[cfg(any(windows, test))]
mod reset;
mod audio;
mod audio_worker;
#[cfg(any(target_os = "macos", test))]
mod allowed;
mod cam;
mod device_test;
mod mic;
mod design;
mod scripts;
mod wake;
mod dialogs;
mod home_server;
mod files;
pub mod gamepad;
mod hosting;
mod nearby;
mod input;
mod host_cursor;
mod letterbox;
mod keys;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod command_key;
mod layout;
#[cfg(target_os="linux")]
mod wayland_keys;
#[cfg(target_os = "linux")]
mod x11_keys;
#[cfg(target_os = "macos")]
mod mac_keys;
#[cfg(any(target_os = "macos", test))]
mod mac_rules;
#[cfg(windows)]
mod keyhook;
mod stream_menu;
mod switch;
mod icons;
mod local_host;
mod met_store;
#[cfg(windows)]
mod native_window;
#[cfg(all(windows, feature = "windows-software-ui"))]
mod software_window;
#[cfg(all(windows, feature="tray-review"))]
mod tray_review;
#[cfg(any(windows, target_os = "linux"))]
mod tray_status;
#[cfg(all(windows, feature="tray-review"))]
pub use tray_review::run as run_tray_review;
#[cfg(windows)]
mod tray;
#[cfg(target_os = "linux")]
#[path = "tray_linux.rs"]
mod tray;
#[cfg(any(target_os = "macos", test))]
mod mac_update;
#[cfg(any(target_os = "macos", test))]
mod mac_mouse;
#[cfg(any(target_os = "macos", test))]
mod mac_airdrop;
#[cfg(any(target_os = "macos", test))]
mod mac_notify;
#[cfg(any(target_os = "macos", test))]
mod mac_mic;
#[cfg(target_os = "macos")]
mod mac_cursor;
#[cfg(any(target_os = "macos", test))]
mod mac_half;
#[cfg(target_os = "macos")]
mod mac_menu;
mod updates;
mod logs;
mod sources;
pub mod crash;
mod viewer;
#[cfg(target_os = "linux")]
pub mod instance_linux;
mod vault;
use eframe::egui::{
    self, Color32, CursorGrab, Event as UiEvent, Key, TextureHandle, TextureOptions,
    ViewportCommand,
};
#[cfg(test)]
use openh264::{decoder::Decoder, formats::YUVSource};
use secpar_client::{
    control::{Computer, Connected},
    pairing::Pairing,
    session::{self, Command, Event, Options},
};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;

pub(crate) fn device_name() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let clean = |n: String| -> Option<String> {
            let n: String = n.trim().trim_end_matches(".local").chars().filter(|c| !c.is_control()).take(40).collect();
            (!n.is_empty() && n != "localhost").then_some(n)
        };
        // A Mac's own name ("Sam's Mac mini"); apps opened from Finder have no HOSTNAME.
        #[cfg(target_os = "macos")]
        let name = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output().ok()
            .filter(|o| o.status.success()).and_then(|o| clean(String::from_utf8_lossy(&o.stdout).into_owned()));
        #[cfg(not(target_os = "macos"))]
        let name: Option<String> = None;
        let name = name.or_else(|| std::env::var("COMPUTERNAME").ok().and_then(clean))
            .or_else(|| std::env::var("HOSTNAME").ok().and_then(clean));
        #[cfg(unix)]
        let name = name.or_else(|| std::fs::read_to_string("/etc/hostname").ok().and_then(clean)).or_else(|| {
            let mut buf = [0u8; 256];
            // SAFETY: the buffer is valid for its length and the result is NUL-terminated or full.
            (unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0).then(|| {
                let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
                String::from_utf8_lossy(&buf[..end]).into_owned()
            }).and_then(clean)
        });
        name.unwrap_or_else(|| "Secpar Desktop".into())
    }).clone()
}
/// `device_name()` for an HTTP header: percent-encoded, since headers carry ASCII only.
pub(crate) fn device_name_header() -> String {
    device_name().bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub(crate) const START_FAILED_TITLE: &str = "Could not start the screen";

/// Plain-language text for the host's stream errors. The desktop only receives the host's message text,
/// so this matches on it. Unknown messages stay as they are.
pub(crate) fn friendly_error(raw: &str) -> Option<&'static str> {
    let text = raw.to_ascii_lowercase();
    if text.contains("connection limit") {
        Some("Three devices are already streaming")
    } else if text.contains("encoder") {
        Some("No video encoder on that computer")
    } else if text.contains("capture") {
        Some("Screen capture failed")
    } else if text.contains("busy") || text.contains("already streaming") {
        Some("Computer busy")
    } else if text.contains("decoder") {
        Some("Video decode failed")
    } else {
        None
    }
}

/// What a device sees when the host ended its stream on purpose.
fn kick_text(name: Option<&str>) -> String {
    format!("Disconnected by {}", name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or("the host"))
}

const LAN_REFUSED: &str = "Allow Secpar under Local Network in System Settings";

fn connecting_text(name: Option<&str>) -> String {
    format!("Connecting to {}…", name.filter(|n| !n.is_empty()).unwrap_or("the computer"))
}

/// Why the microphone or camera stopped, named once: "Camera: Another app is using it", but not
/// "Camera: The camera stopped".
fn device_text(device: &str, why: String) -> String {
    if why.to_lowercase().contains(&device.to_lowercase()) { why } else { format!("{device}: {why}") }
}

/// The first of these troubles that was not told yet.
fn new_trouble(now: [&Option<String>; 2], told: &[String]) -> Option<String> {
    now.into_iter().flatten().find(|why| !told.contains(why)).cloned()
}

#[cfg(test)]
mod text_tests {
    use super::*;
    #[test]
    fn each_sound_trouble_is_told_once() {
        let (host, own) = (Some("Host audio: no output".to_string()), Some("Audio output stopped".to_string()));
        assert_eq!(new_trouble([&None, &None], &[]), None);
        let mut told = vec![new_trouble([&host, &own], &[]).unwrap()];
        assert_eq!(told, ["Host audio: no output"]);
        told.extend(new_trouble([&host, &own], &told));
        assert_eq!(told.len(), 2);
        assert_eq!(new_trouble([&host, &own], &told), None);
    }
    #[test]
    fn a_kick_names_the_computer() {
        assert_eq!(kick_text(Some("Studio")), "Disconnected by Studio");
        assert_eq!(kick_text(Some("  ")), "Disconnected by the host");
        assert_eq!(kick_text(None), "Disconnected by the host");
    }
    #[test]
    fn maps_host_errors_to_plain_text() {
        assert!(friendly_error("Connection limit reached: 3 devices are already streaming. Disconnect a device and try again.").unwrap().contains("already streaming"));
        assert!(friendly_error("No hardware encoder").unwrap().contains("video encoder"));
        assert!(friendly_error("Screen capture failed").unwrap().contains("capture failed"));
        assert!(friendly_error("This device is busy").unwrap().contains("busy"));
        assert!(friendly_error("no decoder").unwrap().contains("decode"));
        assert_eq!(friendly_error("Host ended the stream"), None);
        for t in ["Connection limit","encoder","capture","busy","decoder"] {
            let m = friendly_error(t).unwrap();
            assert!(!m.contains("PC") && !m.contains("Couldn't"));
        }
    }
    #[test]
    fn connecting_names_the_computer() {
        assert_eq!(connecting_text(Some("Office")), "Connecting to Office…");
        assert_eq!(connecting_text(None), "Connecting to the computer…");
        assert_eq!(connecting_text(Some("")), "Connecting to the computer…");
    }
}

/// Explorer file offers use the same hosting service without opening a second UI.
pub fn offer_file(path: String) -> Result<(), String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Could not start the file request")?
        .block_on(local_host::call("offer", serde_json::json!({"path":path})))?;
    Ok(())
}

/// What this app knows about account servers inside other people's apps, kept beside the settings.
fn known_servers() {
    if let Some(path) = client_settings::path() {
        secpar_home::keep_in(path.with_file_name("servers.json"));
    }
}

/// A second display in its own window (`--view`, started by the main window).
pub fn run_viewer() -> eframe::Result {
    met_store::start(false);
    known_servers();
    viewer::run()
}

#[cfg(windows)]
pub use tray::run_cold as run_cold_tray;
#[cfg(windows)]
static RETURN_TO_COLD_TRAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn run() -> eframe::Result {
    let _ = rustls::crypto::ring::default_provider().install_default();
    met_store::start(true);
    known_servers();
    let rgba = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png"))
        .expect("Secpar icon")
        .to_rgba8();
    let icon = egui::IconData {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    };
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Secpar")
            .with_visible(!std::env::args().any(|arg| arg == "--hidden"))
            .with_app_id("com.secpar.desktop")
            .with_inner_size(review_size())
            .with_min_inner_size([360., 400.])
            .with_clamp_size_to_monitor_size(true)
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };
    // Stream pictures go to the screen as soon as they are decoded (present.rs).
    present::low_latency(&mut options);
    #[cfg(all(windows, feature = "windows-software-ui"))]
    let viewport = options.viewport.clone();
    let run_eframe = move || {
        #[cfg(windows)]
        gpu::choose_renderer(&mut options);
        host_cursor::run("Secpar", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
    };
    #[cfg(all(windows, feature = "windows-software-ui"))]
    let result = if software_window::enabled() {
        software_window::run(viewport)
    } else {
        run_eframe()
    };
    #[cfg(not(all(windows, feature = "windows-software-ui")))]
    let result = run_eframe();
    #[cfg(windows)]
    if RETURN_TO_COLD_TRAY.swap(false, std::sync::atomic::Ordering::Relaxed) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).args(["--restarted", "--hidden"]).spawn();
        }
    }
    result
}
fn new_files(ctx: egui::Context, dir: &str) -> files::Panel {
    #[cfg(feature = "ui-review")]
    if let Ok(page) = std::env::var("SECPAR_REVIEW_PAGE") {
        if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() && page.starts_with("files") {
            return files::Panel::sample(ctx, &page);
        }
        // The Files panel over a stream shows the Files page's sample folder.
        if page.starts_with("stream") && page.contains("files") { return files::Panel::sample(ctx, "files-sample"); }
    }
    files::Panel::new(ctx, Some(dir))
}
fn review_size() -> [f32; 2] {
    #[cfg(feature = "ui-review")]
    if let Ok(size) = std::env::var("SECPAR_REVIEW_SIZE") {
        if let Some((w, h)) = size.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.parse::<f32>(), h.parse::<f32>()) {
                if (360.0..=1920.0).contains(&w) && (360.0..=3600.0).contains(&h) {
                    return [w, h];
                }
            }
        }
    }
    [DEFAULT_SIZE.0, DEFAULT_SIZE.1]
}
/// The desktop window opens wide enough for tiles side by side and full settings rows.
const DEFAULT_SIZE: (f32, f32) = (800., 600.);
fn initial_status() -> String {
    #[cfg(feature = "ui-review")]
    if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.ends_with("-sample")) {
        return "Layout sample".into();
    }
    "Ready".into()
}
fn initial_page() -> Page {
    #[cfg(feature = "ui-review")]
    if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|page| page.starts_with("hosting")) {
        return Page::Hosting;
    }
    #[cfg(feature="ui-review")]
    if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.starts_with("client-settings")) {return Page::ClientSettings;}
    #[cfg(feature="ui-review")]
    if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.starts_with("files")) {return Page::Files;}
    #[cfg(feature = "ui-review")]
    if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.starts_with("friends")) {return Page::Friends;}
    #[cfg(feature="ui-review")]
    if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.starts_with("settings")) {return Page::Settings;}
    Page::Computers
}
/// Settings sections, in order. Hosting only where this app can host.
fn settings_sections() -> &'static [(icons::Icon, &'static str)] {
    if cfg!(any(windows, target_os = "linux")) {
        &[(icons::Icon::Display, "Client"), (icons::Icon::Host, "Host"), (icons::Icon::Users, "General")]
    } else {
        &[(icons::Icon::Display, "Client"), (icons::Icon::Users, "General")]
    }
}
const SECTION_HOST: usize = 1;
fn section_index(name: &str) -> usize { settings_sections().iter().position(|(_, n)| *n == name).unwrap_or(0) }
/// The Computers footer's lists.
#[derive(Clone, Copy, PartialEq)]
enum Footer { Connected, Paired }
#[derive(PartialEq, Clone, Copy)]
enum Page {
    Computers,
    Friends,
    Files,
    Hosting,
    Settings,
    ClientSettings,
}
struct App {
    #[cfg(feature = "ui-review")]
    review_frames: u32,
    #[cfg(feature = "ui-review")]
    review_shot: bool,
    #[cfg(feature="ui-review")]
    review_commands: Option<mpsc::Receiver<Command>>,
    #[cfg(any(windows, target_os = "linux"))]
    tray: Option<tray::Tray>,
    updates: updates::Panel,
    logs: logs::Panel,
    /// When the last viewer leaves this computer, for Auto-send logs.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    host_session: logs::HostSession,
    client: client_settings::Settings,
    shortcut_key: Option<input::Chord>,
    hosting: hosting::Panel,
    /// Computers on the same network, reached from the sign-in screen.
    nearby: nearby::Page,
    /// The nearby computer being connected to: its id, and whether a saved credential was used.
    nearby_session: Option<(String, bool)>,
    /// Devices on the streamed computer's network asking to connect: (request id, name).
    nearby_asks: Vec<(String, String)>,
    account: account::Panel,
    files: files::Panel,
    page: Page,
    status: String,
    command: Option<mpsc::Sender<Command>>,
    /// What the host offers this connection (`welcome.caps`).
    host_caps: Vec<String>,
    /// The person turned this device's microphone on for this stream (the host may still refuse).
    mic_asked: bool,
    /// The microphone being captured and sent, once the host made its own ready.
    mic: Option<mic::Capture>,
    /// The person turned this device's camera on for this stream (the host may still refuse).
    cam_asked: bool,
    /// The height the host made its camera with.
    cam_made: u32,
    /// The camera being captured and sent, once the host made its virtual camera ready.
    cam: Option<cam::Capture>,
    /// The stream's frames carry 4:4:4 packed.
    full_colour: bool,
    /// What holds the picture back on the host: "slow", "software" or nothing.
    host_encoder: String,
    events: Option<mpsc::Receiver<Event>>,
    /// What a stream said before it was switched to, handled before anything newer.
    held_events: Vec<Event>,
    /// Another computer being opened behind this stream (switch.rs).
    switching: Option<switch::Switching>,
    /// The line about a switch that failed, which fades.
    switch_failed: Option<(String, Instant)>,
    /// What went wrong with the microphone or camera, shown under the bar for a moment.
    stream_note: Option<(icons::Icon, String, Instant)>,
    /// The account's id for the streamed computer; its credential carries the host's own id.
    streamed_id: Option<String>,
    computer: Option<Computer>,
    computer_account: Option<String>,
    session_account: Option<String>,
    owned_connecting: Option<(String,String)>,
    /// A friend's computer is open. Nothing about it is remembered.
    guest_session: bool,
    /// The friend's computer being joined, for the loading screen. The computer paired on this
    /// device is a different one and must not be named there.
    guest_name: Option<String>,
    /// The friend's computer being streamed, by the account's id.
    guest_computer: Option<String>,
    session_keyboard:bool,
    guest_error: bool,
    decoder: Option<video::Worker>,
    audio: Option<audio_worker::Worker>,
    audio_route:audio_worker::Route,
    video_route:video::Route,
    audio_error: Option<String>,
    clipboard: Option<secpar_clipboard::Bridge>,
    notice: Option<String>,
    /// "Secpar closed unexpectedly last time…", once its crash report has gone out.
    crash_note: Option<String>,
    /// Joins and leaves on this computer, for the popups and the banner paired with them.
    #[cfg(any(windows, target_os = "linux"))]
    viewer_watch: Option<tray_status::Watcher>,
    #[cfg(any(windows, target_os = "linux"))]
    viewer_note: Option<tray_status::Notice>,
    connection_error: Option<String>,
    /// A fault on this side that is ending the stream, for the banner after it.
    stream_fault: Option<String>,
    /// The host ended the stream on purpose (its owner disconnected this device or a friend's
    /// session): a notice that clears itself, with no Retry.
    kick_note: Option<String>,
    texture: Option<TextureHandle>,
    gpu: Option<gpu::Handle>,
    gpu_live: bool,
    brand: TextureHandle,
    mark: TextureHandle,
    stream_menu_open: bool,
    /// The Files panel over the running stream (owner, 2026-12-15).
    files_panel_open: bool,
    /// Where it is on screen, so the pointer over it stays here.
    files_panel_bounds: Option<egui::Rect>,
    /// The stream runs in the bundled component: this window keeps its page.
    managed_stream: bool,
    menu_page: u8,
    show_stream_stats: bool,
    /// The quality the running session was started with.
    asked: switch::Asked,
    /// The host went away and the session is connecting to it again.
    /// Since when the host is gone and being connected to again.
    host_restarted: Option<std::time::Instant>,
    /// Why the host sends no sound, and the sound troubles already told during this stream.
    host_sound_error: Option<String>,
    sound_told: Vec<String>,
    /// Send logs: sending now, then the answer, when it came and whether they were sent.
    strip_logs: std::sync::Arc<std::sync::Mutex<(bool, Option<(String, std::time::Instant, bool)>)>>,
    /// Full colour turned off or back on by the host: a short line that fades, like "Logs sent".
    colour_note: Option<(String, std::time::Instant)>,
    /// The formats asked for, while the HEVC check runs again.
    codec_recheck: Option<(Vec<String>, std::thread::JoinHandle<()>)>,
    /// Held while a stream is connected: the screen must not dim or sleep.
    awake: Option<awake::KeepAwake>,
    awake_tried: bool,
    menu_button_hidden: bool,
    /// A live resize was asked for and the host has not answered with a new size yet.
    resize_wait: Option<(Instant, (u32, u32))>,
    stream_menu_bounds: Option<egui::Rect>,
    stream_menu_button_bounds: Option<egui::Rect>,
    /// The Send logs button beside the stats strip; the pointer there stays local, like the menu button.
    strip_send_bounds: Option<egui::Rect>,
    /// The pin of the pinned stats: the only part of them that takes a click.
    stats_pin_bounds: Option<egui::Rect>,
    brand_scale: f32,
    input: input::Input,
    dimensions: [usize; 2],
    /// The picture's size as the computer last announced it.
    stream_size: [usize; 2],
    stream_fps: u32,
    /// Frames decoded and frames taken to draw in the current second, for the stats strip:
    /// (window start, decoded count at its start, drawn so far, last decoded fps, last drawn fps).
    frame_rates: (Instant, u64, u32, f32, f32),
    /// Every 10 s the connection log gets frames decoded and drawn, the window and its scale: the
    /// numbers Send logs needs to tell a slow decoder from slow drawing (started, decoded at, drawn).
    video_log: (Instant, u64, u32),

    stream_stats: Option<(Option<u16>,f32,f32)>,
    /// Where the delay comes from, part by part.
    delay: delay::Parts,
    /// Packet loss in tenths of a percent: down (host to here), up (here to host, None from older hosts).
    stream_loss: Option<(u16,Option<u16>)>,
    /// The stream's recent round trips, oldest first: the ping bars in the stats strip.
    rtt_history: std::collections::VecDeque<Option<u16>>,
    options: Options,
    displays: Vec<(String, String)>,
    display: String,
    cursor: (i16, i16, bool),
    cursor_shape: Option<host_cursor::Shape>,
    /// The host has said where its pointer is this stream, and has shown it at least once: only
    /// then does a hidden host pointer mean a game wants the mouse (host_cursor.rs).
    cursor_known: bool,
    cursor_ever_shown: bool,
    /// Since when the host's pointer has been hidden, while it is.
    cursor_hidden_since: Option<Instant>,
    /// The mouse is locked to the window and sends movements, not positions: the host hid its
    /// pointer (a game) while the pointer was over the picture.
    relative: bool,
    /// Pushing a locked mouse past the picture's edge into a black bar (letterbox.rs).
    escape: letterbox::Escape,
    /// The lock let go into a bar: it stays off until the pointer is seen off the picture.
    escaped: bool,
    /// The release shortcut let go of the lock: it stays off until the host shows its pointer.
    host_released: bool,
    /// The whole area the picture is fitted into, black bars included.
    video_area: Option<egui::Rect>,
    /// This computer's pointer is over the picture, showing the host's shape (or none).
    over_picture: bool,
    fs: keys::Fullscreen,
    /// Started again after the graphics card was reset: what to put back.
    #[cfg(windows)]
    after_reset: Option<reset::Back>,
    #[cfg(windows)]
    remembered: Option<std::time::Instant>,
    focused: bool,
    #[cfg(target_os="linux")]
    wayland: Option<wayland_keys::SystemKeys>,
    #[cfg(target_os="linux")]
    wayland_hooked: bool,
    #[cfg(target_os="macos")]
    mac_keys: mac_keys::Keyboard,
    #[cfg(target_os="macos")]
    mac_menu: mac_menu::Menu,
    #[cfg(target_os="macos")]
    half: mac_half::Half,
    #[cfg(target_os="macos")]
    airdrop: mac_airdrop::AirDrop,
    /// This stream runs over Wi-Fi with AirDrop's radio up.
    #[cfg(target_os="macos")]
    shared_radio: bool,
    #[cfg(target_os="macos")]
    mac_hooked: bool,
    pads: gamepad::Runner,
    pad_unsupported: bool,
    auto_capture_pending: bool,
    /// The pointer is known to be free (no grab, visible): releasing again sends nothing. Each
    /// viewport command asks for another frame, so releasing every frame while the window is in the
    /// background kept the app drawing nonstop.
    cursor_free: bool,
    video_rect: Option<egui::Rect>,
    video_layer: Option<egui::LayerId>,
    remote_keyboard: bool,
    pointer_in_video: bool,
    observed_fullscreen: Option<bool>,
    /// The window's size, and its place where the system tells it (Wayland does not), before a
    /// stream shaped it, to go back to afterwards.
    before_stream: Option<(Option<egui::Pos2>, egui::Vec2)>,
    life: window_life::Life,
    /// macOS keeps the app off the local network, and the person has not closed the banner yet.
    lan_refused: bool,
    #[cfg(windows)]
    hook: Option<keyhook::KeyHook>,
    #[cfg(windows)]
    native: Option<native_window::NativeWindow>,
    /// The window was minimized or hidden at the last frame; it is nudged when it comes back.
    #[cfg(windows)]
    away: bool,
    /// When the window came back, and how many of the follow-up nudges are still due.
    #[cfg(windows)]
    back: Option<(std::time::Instant, usize)>,
    /// Focus at the last frame: gaining it (a restore always does) also starts the nudges.
    #[cfg(windows)]
    was_focused: bool,
    /// An input method shows text it has not committed yet (Chinese, Japanese and the like).
    ime_composing: bool,
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crash::report_previous(cc.egui_ctx.clone());
        Self::with_window(
            &cc.egui_ctx,
            #[cfg(any(windows, target_os = "linux"))]
            tray::Tray::new(cc),
            gpu::new(cc),
            #[cfg(windows)]
            native_window::NativeWindow::from_context(cc),
            #[cfg(target_os = "linux")]
            wayland_keys::SystemKeys::new(cc),
        )
    }

    fn with_window(
        ctx: &egui::Context,
        #[cfg(any(windows, target_os = "linux"))] tray: Option<tray::Tray>,
        gpu: Option<gpu::Handle>,
        #[cfg(windows)] native: Option<native_window::NativeWindow>,
        #[cfg(target_os = "linux")] wayland: Option<wayland_keys::SystemKeys>,
    ) -> Self {
        design::configure(ctx);
        #[cfg(target_os = "linux")]
        instance_linux::serve(ctx.clone());
        let brand_scale = ctx.pixels_per_point();
        let image = image::load_from_memory(include_bytes!(
            "../../assets/branding/secpar-wordmark-light.png"
        ))
        .expect("Secpar brand")
        .resize_exact(
            (112. * brand_scale).round().max(1.) as u32,
            (27. * brand_scale).round().max(1.) as u32,
            image::imageops::FilterType::Lanczos3,
        ).to_rgba8();
        let brand = ctx.load_texture(
            "Secpar brand",
            egui::ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize],
                image.as_raw(),
            ),
            TextureOptions::LINEAR,
        );
        let client=client_settings::Settings::load();
        logs::set_after_session(client.send_session_logs);
        let client_files_dir=client.files_dir.clone();
        let options=client.options();
        let icon=image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).expect("Secpar icon")
            .resize_exact((24.*brand_scale).round().max(1.) as u32,(24.*brand_scale).round().max(1.) as u32,image::imageops::FilterType::Lanczos3).to_rgba8();
        let mark=ctx.load_texture("Secpar menu",egui::ColorImage::from_rgba_unmultiplied(
            [icon.width() as usize,icon.height() as usize],icon.as_raw()),TextureOptions::LINEAR);
        #[allow(unused_mut)]
        // Watches on its own thread, so popups don't wait for the hidden window's next frame.
        #[cfg(any(windows, target_os = "linux"))]
        let viewer_watch = tray.is_some().then(|| { let ctx = ctx.clone(); tray_status::Watcher::start(move || ctx.request_repaint()) });
        let mut app=Self {
            client,
            shortcut_key: None,
            #[cfg(feature = "ui-review")]
            review_frames: 0,
            #[cfg(feature = "ui-review")]
            review_shot: false,
            #[cfg(feature="ui-review")]
            review_commands: None,
            #[cfg(any(windows, target_os = "linux"))]
            tray,
            updates: updates::Panel::new(ctx.clone()),
            logs: logs::Panel::default(),
            host_session: logs::HostSession::default(),
            hosting: hosting::Panel::new(ctx.clone()),
            nearby: nearby::Page::new(),
            nearby_session: None,
            nearby_asks: Vec::new(),
            account: account::Panel::new(ctx.clone()),
            files: new_files(ctx.clone(), &client_files_dir),
            page: initial_page(),
            status: initial_status(),
            command: None,
            host_caps: Vec::new(),
            mic_asked: false,
            mic: None,
            cam_asked: false,
            cam_made: 720,
            cam: None,
            events: None,
            computer: None,
            computer_account: std::env::var("SECPAR_REVIEW_ERROR").ok().filter(|_| cfg!(feature = "ui-review")),
            session_account: None,
            owned_connecting: None,
            guest_session: false,
            guest_name: None,
            guest_computer: None,
            session_keyboard:true,
            guest_error: false,
            decoder: None,
            audio: None,
            audio_route:audio_worker::Route::default(),
            video_route:video::Route::default(),
            audio_error: None,
            clipboard: None,
            notice: None,
            crash_note: None,
            #[cfg(any(windows, target_os = "linux"))]
            // Watches on its own thread, so popups don't wait for the hidden window's next frame.
            viewer_watch,
            // A review run shows the banner with a sample friend.
            #[cfg(any(windows, target_os = "linux"))]
            viewer_note: (cfg!(feature = "ui-review") && std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("viewer-note")))
                .then(|| tray_status::Notice { key: "on:review".into(), id: "review".into(), title: "Connected",
                    body: std::env::var("SECPAR_REVIEW_VIEWER").unwrap_or_else(|_| "@sam (friend)".into()) }),
            // A review run can show the connection notice with a sample message.
            stream_fault: None,
            connection_error: if cfg!(feature = "ui-review") { std::env::var("SECPAR_REVIEW_ERROR").ok() } else { None },
            kick_note: if cfg!(feature = "ui-review") { std::env::var("SECPAR_REVIEW_KICK").ok().map(|name| kick_text(Some(&name))) } else { None },
            texture: None,
            gpu,
            gpu_live: false,
            brand,
            mark,
            stream_menu_open: false,
            files_panel_open: false,
            files_panel_bounds: None,
            managed_stream: false,
            menu_page: 0,
            show_stream_stats: false,
            strip_logs: Default::default(),
            asked: Default::default(),
            host_restarted: None,
            host_sound_error: None,
            sound_told: Vec::new(),
            colour_note: None,
            codec_recheck: None,
            held_events: vec![],
            switching: None,
            switch_failed: None,
            stream_note: if cfg!(feature = "ui-review") { std::env::var("SECPAR_REVIEW_NOTE").ok().map(|t| (if t.starts_with('M') { icons::Icon::Mic } else { icons::Icon::Video }, t, Instant::now())) } else { None },
            streamed_id: None,
            awake: None,
            awake_tried: false,
            menu_button_hidden: false,
            resize_wait: None,
            stream_menu_bounds: None,
            stream_menu_button_bounds: None,
            strip_send_bounds: None,
            stats_pin_bounds: None,
            brand_scale,
            input: Default::default(),
            dimensions: [0, 0],
            stream_size: [0, 0],
            stream_fps: 60,
            frame_rates: (Instant::now(), 0, 0, 0., 0.),
            video_log: (Instant::now(), 0, 0),

            stream_stats: None,
            delay: Vec::new(),
            stream_loss: None,
            rtt_history: Default::default(),
            options,
            displays: vec![],
            full_colour: false,
            host_encoder: String::new(),
            display: String::new(),
            cursor: (0, 0, false),
            cursor_shape: None,
            cursor_known: false,
            cursor_ever_shown: false,
            cursor_hidden_since: None,
            relative: false,
            escape: letterbox::Escape::default(),
            escaped: false,
            host_released: false,
            video_area: None,
            over_picture: false,
            fs: Default::default(),
            #[cfg(windows)]
            after_reset: reset::Back::from_args(),
            #[cfg(windows)]
            remembered: None,
            focused: true,
            #[cfg(target_os="linux")]
            wayland,
            #[cfg(target_os="linux")]
            wayland_hooked: false,
            #[cfg(target_os="macos")]
            mac_keys: Default::default(),
            #[cfg(target_os="macos")]
            mac_menu: Default::default(),
            #[cfg(target_os="macos")]
            half: Default::default(),
            #[cfg(target_os="macos")]
            airdrop: Default::default(),
            #[cfg(target_os="macos")]
            shared_radio: false,
            #[cfg(target_os="macos")]
            mac_hooked: false,
            pads: Default::default(),
            pad_unsupported: false,
            auto_capture_pending: false,
            cursor_free: false,
            video_rect: None, video_layer: None, remote_keyboard: false, pointer_in_video: false,
            observed_fullscreen: None,
            before_stream: None,
            life: Default::default(),
            lan_refused: false,
            #[cfg(windows)]
            hook: None,
            #[cfg(windows)]
            native,
            #[cfg(windows)]
            away: false,
            #[cfg(windows)]
            back: None,
            #[cfg(windows)]
            was_focused: false,
            ime_composing: false,
        };
        #[cfg(feature="ui-review")]
        if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.starts_with("stream")) {
            let (tx,rx)=mpsc::channel(256);app.command=Some(tx);app.review_commands=Some(rx);
            // The mocks' dusk skyline, so the bar is judged over a picture like theirs.
            let mut pixels=Vec::with_capacity(640*360);
            for y in 0..360usize {for x in 0..640usize {
                let t=y as f32/360.;let mix=|a:u8,b:u8|(a as f32+(b as f32-a as f32)*t) as u8;
                let building=(140..236).contains(&x)&&y>130 || (300..356).contains(&x)&&y>178 || (496..672).contains(&x)&&y>84;
                pixels.push(if y>=242 {Color32::from_rgb(36,58,40)} else if building {Color32::from_rgb(44,60,82)} else {Color32::from_rgb(mix(22,34),mix(32,48),mix(46,66))});
            }}
            let image=egui::ColorImage{size:[640,360],source_size:egui::vec2(640.,360.),pixels};
            app.texture=Some(ctx.load_texture("Stream sample",image,TextureOptions::LINEAR));
            app.client.device_cursors=std::env::var_os("SECPAR_REVIEW_DEVICE_CURSORS").is_some();
            app.dimensions=[1280,720];app.stream_fps=60;app.status="Direct".into();
            app.client.active_decoder=Some("H.264 · software".into());app.stream_stats=Some((Some(6),18.4,60.));app.stream_loss=Some((4,Some(0)));
            app.delay=if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("old-host")) {vec![("Host and network",14.2),("Decode",4.1)]} else {vec![("Capture",2.1),("Encode",4.),("Send",5.2),("Network",3.),("Decode",4.1),("Display",7.8)]};
            app.rtt_history=[6,7,6,8,7,6,31,7,8,7,6,7,8,7,6,6].map(Some).into_iter().collect();
            app.displays=vec![("1".into(),"Display 1".into()),("2".into(),"Display 2".into())];app.display="1".into();
            // A host that offers microphones and cameras, so the bar shows those buttons.
            app.host_caps=vec!["mic".into(),"cam".into()];
            app.computer=Some(secpar_client::control::Computer{id:"review".into(),name:"Studio PC".into(),hosts:vec![],port:0,fingerprint:[0;32],token:String::new(),relay:None});
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("colour")) {app.colour_note=Some((if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("colour-on")) {"Full colour on"} else {"Full colour off · bitrate too low"}.into(),std::time::Instant::now()));}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("logs")) {*app.strip_logs.lock().unwrap()=(false,Some(if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("logs-failed")) {("Could not send the logs: the server did not answer in time, check the connection of this computer and try again".into(),std::time::Instant::now(),false)} else {("Logs sent".into(),std::time::Instant::now(),true)}));}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("bars")) {
                if let Some(handle)=&app.gpu {gpu::submit(handle,picture::Picture::bars(1280,720));app.gpu_live=true;}
            }
            app.stream_menu_open=std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("menu"));
            app.files_panel_open=std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("files"));
            // The microphone's source list open under its chevron.
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("mic-sources")) {app.stream_menu_open=true;app.menu_page=5;app.mic_asked=true;}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("cam-sources")) {app.stream_menu_open=true;app.menu_page=6;}
            app.show_stream_stats=std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("stats"));
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("nerds")) {app.stream_menu_open=true;app.menu_page=3;if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("slow")) {app.host_encoder="slow".into();}}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("pinned")) {app.client.stats_pinned=true;}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("bar-closed")) {app.show_stream_stats=false;}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("resolution")) {app.menu_page=4;}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("audio")) {app.menu_page=3;}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("audio-menu")) {app.stream_menu_open=true;app.menu_page=7;}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("more-menu")) {app.stream_menu_open=true;app.menu_page=8;if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("slow")) {app.host_encoder="slow".into();app.client.smooth=true;}}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("one-display")) {app.displays.truncate(1);}
            // The Display menu as most people see it; with "owned", the sample account's computers under it.
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("display-menu")) {app.stream_menu_open=true;app.menu_page=2;}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("owned")) {app.streamed_id=Some("00000000-0000-4000-8000-000000000010".into());}
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("displays")) {
                app.menu_page=2;
                app.displays=(1..=4).map(|i|(i.to_string(),format!("Screen {i} (1366×768)"))).chain([("portal".into(),"Another screen (choose it on this computer)".into())]).collect();
                app.computer=Some(secpar_client::control::Computer{id:"review".into(),name:"Review".into(),hosts:vec![],port:0,fingerprint:[0;32],token:String::new(),relay:None});
            }
            // SECPAR_REVIEW_GAME=WxH: a host of that size running a game that hides its pointer and
            // moves it with the mouse (review loop below), for the locked mouse and the black bars.
            if let Some((w,h))=std::env::var("SECPAR_REVIEW_GAME").ok().and_then(|g|{let (w,h)=g.split_once('x')?;Some((w.parse().ok()?,h.parse().ok()?))}) {
                app.dimensions=[w,h];
                app.cursor=((w/2) as i16,(h/2) as i16,false);
                (app.cursor_known,app.cursor_ever_shown)=(true,true);
                app.cursor_hidden_since=Some(Instant::now()-Duration::from_secs(1));
            }
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("waiting")) {app.stream_stats=None;}
            // Before the first picture: what someone sees while it connects.
            if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("connecting")) {app.texture=None;app.stream_stats=None;}
            let page=std::env::var("SECPAR_REVIEW_PAGE").unwrap_or_default();
            if page.contains("eight") {
                app.displays=(1..=8).map(|i|(i.to_string(),format!("Display {i}{}",if i==3 {" (LG ULTRAGEAR 27GP850-B on the left of the desk, 2560×1440)"} else {""}))).collect();
            }
            if page.contains("away") {app.host_restarted=Some(Instant::now()-Duration::from_secs(2));}
            // A host too old to say what it offers.
            if page.contains("no-caps") {app.host_caps.clear();app.displays.truncate(1);}
            if page.contains("ask-nearby") {app.nearby_asks=vec![("1".into(),if page.contains("long") {"A tablet with a name that goes on for as long as the system lets it be, eighty".into()} else {"Tablet".into()})];}
            if page.contains("long-name") {if let Some(c)=&mut app.computer {c.name="The old workstation under the stairs that nobody turns off, since 2019 at least".into();}}
            if let Some(path)=std::env::var_os("SECPAR_REVIEW_STREAM") {
                // Recorded host frames through the real decode worker, GL shader and stats strip.
                let (tx,rx)=mpsc::channel(256);app.events=Some(rx);
                let ctx=ctx.clone();
                std::thread::spawn(move||{
                    let bytes=std::fs::read(path).unwrap_or_default();
                    let mut id=0u32;
                    // Loops: a keyframe only comes again at the start of the file.
                    if bytes.is_empty() {return}
                    // SECPAR_REVIEW_CURSOR=text|hidden: a host text cursor (16x24 I-beam, black with a
                    // white edge as hosts send it) at the picture's middle, or a hidden host pointer.
                    if let Ok(mode)=std::env::var("SECPAR_REVIEW_CURSOR") {
                        let mut beam=image::RgbaImage::new(16,24);
                        for y in 2..22 { for x in 6..10 { beam.put_pixel(x,y,image::Rgba(if x==7||x==8 {[0,0,0,255]} else {[255,255,255,255]})); } }
                        let mut png=Vec::new();
                        let _=beam.write_to(&mut std::io::Cursor::new(&mut png),image::ImageFormat::Png);
                        let _=tx.blocking_send(Event::CursorShape{png,hotspot:[8,12],name:Some("text".into())});
                        let _=tx.blocking_send(Event::Cursor{x:640,y:360,visible:true});
                        if mode!="text" { let _=tx.blocking_send(Event::Cursor{x:640,y:360,visible:false}); }
                        if mode=="blink" {
                            let (tx,ctx)=(tx.clone(),ctx.clone());
                            std::thread::spawn(move||{std::thread::sleep(Duration::from_secs(9));let _=tx.blocking_send(Event::Cursor{x:320,y:180,visible:true});ctx.request_repaint();});
                        }
                    }
                    // Exact 60 Hz grid: a sleeping feeder's overshoot looks like client judder.
                    // SECPAR_REVIEW_JITTER replays the measured capture spread instead.
                    let jitter=std::env::var_os("SECPAR_REVIEW_JITTER").is_some();
                    let pattern=[14u64,16,18,16,19,17];
                    let mut step=0usize;
                    let mut next=Instant::now();
                    loop {let mut at=0;
                    while at+5<=bytes.len() {
                        let len=u32::from_be_bytes(bytes[at..at+4].try_into().unwrap()) as usize;
                        let key=bytes[at+4]==1;
                        let Some(data)=bytes.get(at+5..at+5+len) else {break};
                        at+=5+len;
                        let header=secpar_stream::frame::FrameHeader{refresh: false, back: 0, len:len as u32,capture_us:0,keyframe:key,codec:secpar_stream::frame::Codec::H264};
                        if tx.blocking_send(Event::Video(secpar_client::receiver::VideoFrame{id,header,data:data.to_vec(),conceal:false})).is_err() {break}
                        id+=1;ctx.request_repaint();
                        if jitter {
                            next+=Duration::from_millis(pattern[step%pattern.len()]);step+=1;
                        } else {
                            next+=Duration::from_nanos(16_666_667);
                        }
                        while Instant::now()<next {std::hint::spin_loop();}
                    }
                    }
                });
            }
        }
        #[cfg(all(feature="ui-review",target_os="linux"))]
        if std::env::var_os("SECPAR_REVIEW_KEYS").is_some() {
            eprintln!("review_wayland available={}",app.wayland.is_some());
            if std::env::var_os("SECPAR_REVIEW_START_FULLSCREEN").is_some(){app.remote_keyboard=true;app.set_fullscreen(ctx,true);}
        }
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_LOGS").is_some() { app.logs.open_for_review(); }
        app
    }
    /// Computers' footer: who is on this computer now and the devices with access, each a line
    /// with its count. One opens at a time, above the lines, so the computers keep the page.
    fn footer_ui(&mut self, ui: &mut egui::Ui, max_list_height: f32) {
        let key = egui::Id::new("computers-footer");
        let owner = self.account.user.as_ref().map(|u| u.handle.clone());
        let review = std::env::var("SECPAR_REVIEW_FOOTER").ok().filter(|_| cfg!(feature = "ui-review"));
        let mut open: Option<Footer> = ui.ctx().data(|d| d.get_temp(key)).or(match review.as_deref() {
            Some("connected") => Some(Footer::Connected),
            Some("paired") => Some(Footer::Paired),
            _ => None,
        });
        let connected = self.hosting.connected_count(ui.ctx(), owner.as_deref());
        let sections = [(Footer::Connected, "Connected now", connected), (Footer::Paired, "Devices with access", self.hosting.paired_count())];
        // Closed, it is a plain status line; open, a surface holds the list above it.
        let frame = if open.is_some() { design::surface().inner_margin(egui::Margin::symmetric(12, 8)) }
            else { egui::Frame::NONE.inner_margin(egui::Margin { left: 2, right: 2, top: 8, bottom: 0 }) };
        if open.is_none() {
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(r.x_range(), r.top(), egui::Stroke::new(1_f32, design::c().line));
        }
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(section) = open {
                design::scroll(ui, egui::ScrollArea::vertical().id_salt(("computers-footer-list", section as u8)).max_height(max_list_height), |ui| {
                    match section {
                        Footer::Connected => self.hosting.connected_list_ui(ui, owner.as_deref()),
                        Footer::Paired => self.hosting.paired_list_ui(ui),
                    }
                });
                ui.add_space(6.);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 18.;
                for (section, title, count) in sections {
                    let text = format!("{title} ({count})");
                    let galley = ui.painter().layout_no_wrap(text.clone(), egui::FontId::proportional(13.), design::c().muted);
                    let (rect, header) = ui.allocate_exact_size(egui::vec2(20. + galley.size().x, 22.), egui::Sense::click());
                    let shown = open == Some(section);
                    let colour = if shown || header.hovered() { design::c().text } else { design::c().muted };
                    icons::paint(ui, if shown { icons::Icon::ChevronDown } else { icons::Icon::Chevron },
                        egui::Rect::from_min_size(egui::pos2(rect.min.x, rect.center().y - 8.), egui::vec2(16., 16.)), colour);
                    ui.painter().text(egui::pos2(rect.min.x + 20., rect.center().y), egui::Align2::LEFT_CENTER, &text, egui::FontId::proportional(13.), colour);
                    header.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::CollapsingHeader, true, &text));
                    if header.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        open = if shown { None } else { Some(section) };
                    }
                }
            });
        });
        ui.ctx().data_mut(|d| match open { Some(section) => d.insert_temp(key, section), None => d.remove::<Footer>(key) });
    }
    fn start(&mut self, ctx: &egui::Context) {
        if self.command.is_some() {
            return;
        }
        self.connect(ctx,None);
    }
    /// The account computer this stream is for. Saved now, not at the next frame: a connection that
    /// fails at once still has Retry open this one.
    fn opened(&mut self, id: String) {
        self.client.last_computer = id.clone();
        self.client.save();
        self.streamed_id = Some(id);
    }
    fn connect(&mut self, ctx: &egui::Context, pairing: Option<Pairing>) {
        self.connect_with(ctx, pairing, None);
    }
    fn connect_with(&mut self, ctx: &egui::Context, pairing: Option<Pairing>, guest: Option<account::Grant>) {
        if self.command.is_some() { return; }
        self.cancel_switch();
        self.streamed_id=None;
        self.session_account=self.computer_account.clone();
        self.guest_session=guest.is_some();
        self.guest_name=guest.as_ref().map(|g|g.name.clone());
        self.guest_computer=guest.as_ref().map(|g|g.computer.clone());
        // A friend's keyboard and mouse follow the owner's settings live; the host drops what is not
        // allowed at the moment, so this side always sends.
        self.session_keyboard=true;
        self.guest_error=false;
        if guest.is_some() { self.session_account=self.account.user.as_ref().map(|u|u.id.clone()); }
        let lan_first = self.computer_account.is_some();
        let computer = self.computer.clone();
        self.audio_route.output(None);
        self.audio_route=audio_worker::Route::default();
        self.video_route.output(None);
        self.video_route=video::Route::default();
        self.open_audio();
        let clipboard=self.client.clipboard && guest.as_ref().is_none_or(|g|g.allows("clipboard"));
        self.clipboard=clipboard.then(secpar_clipboard::Bridge::start);
        self.notice=None;self.connection_error=None;self.stream_fault=None;self.pad_unsupported=false;
        self.stream_stats=None;self.stream_loss=None;self.rtt_history.clear();
        self.delay.clear();delay::reset();
        let options = Options {
            audio: self.client.audio && guest.as_ref().is_none_or(|g|g.allows("audio")),
            chroma444: self.client.full_colour,
            smooth: self.client.smooth,
            turn: guest.as_ref().and_then(|g| g.turn.clone()),
            audio_sink:Some(self.audio_route.sink()),
            sound_on:Some(audio::audible),
            video_sink:Some(self.video_route.sink()),
            clipboard,
            ..self.options.clone()
        };
        self.asked=switch::Asked::of(&options,options.chroma444);self.host_restarted=None;
        self.host_sound_error=None;self.sound_told.clear();self.menu_button_hidden=false;
        self.stream_note=None;self.switch_failed=None;self.colour_note=None;self.resize_wait=None;self.full_colour=false;
        self.held_events.clear();
        self.status = match &guest { Some(g) => format!("Connecting to @{}", g.owner_handle), None => "Connecting".into() };
        self.auto_capture_pending = true;
        self.remote_keyboard = true;
        self.video_rect = None;self.video_area = None;
        self.decoder = None;
        self.stream_fps=options.fps;
        self.ensure_video_decoder(ctx);
        secpar_client::connlog::note("video","decoder",&format!("setting {}",self.client.decoder.label()),0);
        self.client.active_decoder = None;
        self.texture = None;
        self.displays.clear();
        self.cursor_shape = None;
        (self.cursor_known, self.cursor_ever_shown, self.cursor_hidden_since) = (false, false, None);
        let start = match (guest, pairing, computer) {
            (Some(g), _, _) => switch::Start::Guest(g),
            (None, Some(pairing), _) => switch::Start::Pair { pairing, lan_first },
            (None, None, Some(c)) => switch::Start::Saved(c),
            (None, None, None) => switch::Start::Nothing,
        };
        let (tx, events) = switch::open_session(ctx, options, start, self.client.codec_check());
        self.pads.reset_session(tx.clone());
        self.command = Some(tx);
        self.events = Some(events);
    }
    /// The stream menu's Microphone row: asks the host first; capture starts once it is ready.
    fn toggle_mic(&mut self) {
        if std::mem::take(&mut self.mic_asked) {
            self.mic=None;
            self.send(Command::Mic(false));
        } else {
            self.mic_asked=true;
            self.send(Command::Mic(true));
        }
    }
    /// Sound that fails says so under the bar, once per stream for each reason: the output is tried
    /// again every few seconds.
    fn tell_sound_trouble(&mut self) {
        if self.texture.is_none() || audio::MUTED.load(std::sync::atomic::Ordering::Relaxed) { return; }
        let Some(why) = new_trouble([&self.host_sound_error, &self.audio_error], &self.sound_told) else { return };
        self.sound_told.push(why.clone());
        self.stream_note = Some((icons::Icon::Audio, why, Instant::now()));
    }
    /// Something about the stream to tell: a line under the bar for a moment, and in the menu.
    fn say(&mut self, icon: icons::Icon, text: String) {
        self.stream_note = Some((icon, text.clone(), Instant::now()));
        self.notice = Some(text);
    }
    /// A source picked in the stream bar: saved as the setting, and a running capture moves to it
    /// at once (the host's device stays; only what feeds it changes).
    fn pick_source(&mut self, camera: bool, name: String) {
        if camera {
            if self.client.cam_source == name { return; }
            self.client.cam_source = name;
            self.client.save();
            if self.cam.take().is_some() {
                let (feed,frames)=mpsc::channel(2);
                self.send(Command::CamFeed(frames));
                self.cam=Some(cam::Capture::start(feed,self.client.cam_source.clone(),self.cam_made));
            }
        } else {
            if self.client.mic_source == name { return; }
            self.client.mic_source = name;
            self.client.save();
            if self.mic.take().is_some() {
                let (feed,packets)=mpsc::channel(8);
                self.send(Command::MicFeed(packets));
                self.mic=Some(mic::Capture::start(feed,self.client.mic_source.clone(),self.client.mic_cleaning));
            }
        }
    }
    /// The stream bar's Camera glyph: asks the host first; capture starts once it is ready.
    fn toggle_cam(&mut self) {
        if std::mem::take(&mut self.cam_asked) {
            self.cam=None;
            self.send(Command::Cam(None));
        } else {
            self.cam_asked=true;
            self.send(Command::Cam(Some(self.client.cam_height)));
        }
    }
    fn send(&mut self, command: Command) {
        if self
            .command
            .as_ref()
            .is_some_and(|tx| tx.try_send(command).is_err())
        {
            // Never silently drop a key-up: close the session so the host releases its held inputs.
            self.command = None;
            self.stream_fault = Some("Input queue stopped".into());
        }
    }
    fn open_audio(&mut self) {
        self.audio_error=None;
        self.audio_route.output(None);
        self.audio=if self.client.audio {Some(audio_worker::Worker::start())} else {secpar_client::connlog::note("audio","client","off in settings",0);None};
        self.audio_route.output(self.audio.as_ref());
    }
    fn capture(&mut self, ctx: &egui::Context, on: bool) {
        self.auto_capture_pending = false;
        if on && self.fs.on && self.texture.is_some() && self.command.is_some() {
            self.input.capture();
            host_cursor::set_grabbed(true);
            self.cursor_free = false;
            ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::Confined));
            ctx.send_viewport_cmd(ViewportCommand::CursorVisible(false));
        } else {
            self.relative = false;
            host_cursor::set_grabbed(false);
            for event in self.input.release() {
                self.send(Command::Input(event));
            }
            if !self.cursor_free {
                self.cursor_free = true;
                ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::None));
                ctx.send_viewport_cmd(ViewportCommand::CursorVisible(true));
            }
        }
    }
    /// Locks the mouse and sends its movements while the host hides its pointer over the picture
    /// (a game), and gives it back, at the host pointer's place, once the host shows it again.
    fn set_relative(&mut self, ctx: &egui::Context, on: bool) {
        if on == self.relative { return; }
        self.relative = on;
        self.escape.reset();
        host_cursor::set_grabbed(on);
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_KEYS").is_some() {eprintln!("review_relative {on}");}
        if on {
            for m in self.input.release_buttons() { self.send(Command::Input(m)); }
            self.input.capture();
            self.cursor_free = false;
            ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::Locked));
            ctx.send_viewport_cmd(ViewportCommand::CursorVisible(false));
        } else {
            self.input.free();
            self.cursor_free = true;
            ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::None));
            ctx.send_viewport_cmd(ViewportCommand::CursorVisible(true));
            if let (Some(picture), true) = (self.video_rect, self.dimensions[0] > 0 && self.dimensions[1] > 0) {
                let at = picture.min + egui::vec2(
                    self.cursor.0 as f32 / self.dimensions[0] as f32 * picture.width(),
                    self.cursor.1 as f32 / self.dimensions[1] as f32 * picture.height());
                if picture.contains(at) { ctx.send_viewport_cmd(ViewportCommand::CursorPosition(at)); }
            }
        }
    }
    /// The locked mouse pushed past the picture into a black bar: let it go there, so the stream
    /// bar in the bar can be reached. It locks again once it comes back over the picture.
    fn escape_lock(&mut self, ctx: &egui::Context, at: egui::Pos2) {
        if !self.relative { return; }
        // Moved first, while still locked: Wayland only places a locked pointer.
        ctx.send_viewport_cmd(ViewportCommand::CursorPosition(at));
        self.relative = false;
        self.escape.reset();
        host_cursor::set_grabbed(false);
        self.input.free();
        self.cursor_free = true;
        self.escaped = true;
        self.pointer_in_video = false;
        ctx.send_viewport_cmd(ViewportCommand::CursorGrab(CursorGrab::None));
        ctx.send_viewport_cmd(ViewportCommand::CursorVisible(true));
        ctx.send_viewport_cmd(ViewportCommand::CursorPosition(at));
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_KEYS").is_some() {eprintln!("review_escape {:.0},{:.0}", at.x, at.y);}
    }
    /// The window's cursor and mouse mode for this frame (host_cursor.rs).
    fn host_pointer(&mut self, ctx: &egui::Context) {
        let ready = self.stream_active() && self.focused;
        let over = ready && !self.stream_menu_open && self.video_rect.is_some_and(|picture| {
            ctx.pointer_latest_pos().is_some_and(|p| picture.contains(p) && ctx.layer_id_at(p) == self.video_layer)
        });
        // A game hides the pointer: lock the mouse after a moment, so a pointer that only blinks
        // out (hidden while typing) does not grab it.
        // A pointer on another of the host's screens is hidden here, but no game asked for the mouse.
        let elsewhere = letterbox::off_screen((self.cursor.0 as i32, self.cursor.1 as i32), self.dimensions);
        let hidden_for = self.cursor_hidden_since.filter(|_| self.cursor_known && !self.cursor.2 && !elsewhere).map(|t| t.elapsed());
        // After letting go into a bar, no lock until the pointer has really left the picture.
        if self.escaped && (hidden_for.is_none() || !ready || ctx.pointer_latest_pos().is_some_and(|p|
            !self.video_rect.is_some_and(|picture| picture.contains(p)))) {
            self.escaped = false;
        }
        // Never in the middle of a drag: switching lifts the held button, and Windows hides (or
        // capture reports hidden) the pointer while some things are dragged, so the drag let go.
        // Never locked while the Files panel is open: the pointer has to reach it.
        if hidden_for.is_none() { self.host_released = false; }
        let relative = ready && !self.stream_menu_open && !self.files_panel_open && self.cursor_ever_shown && !self.escaped && !self.host_released
            && hidden_for.is_some_and(|d| d >= Duration::from_millis(250))
            && (self.relative || (over && !self.input.buttons_held()));
        if !relative && hidden_for.is_some_and(|d| d < Duration::from_millis(250)) {
            ctx.request_repaint_after(Duration::from_millis(260));
        }
        self.set_relative(ctx, relative);
        self.over_picture = over || self.relative;
        let want = if self.relative || self.input.captured {
            host_cursor::Want::Local // the grab hides it
        } else if over && self.cursor_known {
            match (&self.cursor_shape, self.cursor.2, self.video_rect) {
                // A host that never showed a pointer (none plugged in) keeps the local arrow.
                (_, false, _) if self.cursor_ever_shown && !elsewhere => host_cursor::Want::Hidden,
                // "This device's look": the system's own cursor of the same kind.
                (Some(shape), true, _) if self.client.device_cursors && shape.icon().is_some() => {
                    ctx.set_cursor_icon(shape.icon().unwrap_or_default());
                    host_cursor::Want::Local
                }
                (Some(shape), true, Some(picture)) if self.dimensions[0] > 0 => {
                    let points_per_pixel = picture.width() / self.dimensions[0] as f32;
                    host_cursor::Want::Host(shape, host_cursor::scale(points_per_pixel, ctx.pixels_per_point()))
                }
                _ => host_cursor::Want::Local,
            }
        } else {
            host_cursor::Want::Local
        };
        host_cursor::apply(ctx, want);
    }
    /// The computer of this session. One paired just now is only known to the account so far.
    fn streamed_name(&self) -> Option<String> {
        if self.guest_session { return self.guest_name.clone(); }
        self.computer.as_ref().map(|c| c.name.clone())
            .or_else(|| self.account.computers.iter().find(|c| Some(&c.id) == self.streamed_id.as_ref()).map(|c| c.name.clone()))
    }
    /// A stream is on screen: connected and showing a picture.
    fn stream_active(&self) -> bool {
        self.command.is_some() && self.texture.is_some()
    }
    /// Owner sessions allow input; guest sessions follow the claimed keyboard permission.
    fn keyboard_allowed(&self) -> bool {self.session_keyboard}
    fn window_geometry(ctx: &egui::Context) -> Option<keys::Geometry> {
        ctx.input(|i| {
            let v = i.viewport();
            if v.maximized == Some(true) || v.fullscreen == Some(true) {
                return None;
            }
            let (outer, inner) = (v.outer_rect?, v.inner_rect?);
            Some(keys::Geometry { pos: [outer.min.x, outer.min.y], size: [inner.width(), inner.height()] })
        })
    }
    /// Fullscreen belongs to the stream. The app window never goes fullscreen.
    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        let step = self.fs.request(on, self.stream_active(), Self::window_geometry(ctx));
        self.apply_fullscreen(ctx, step);
    }
    fn apply_fullscreen(&mut self, ctx: &egui::Context, step: keys::Step) {
        match step {
            keys::Step::Nothing => return,
            keys::Step::Enter => ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true)),
            keys::Step::Leave(saved) => {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                // macOS puts the window back itself.
                if let Some(g) = saved.filter(|_| !cfg!(target_os = "macos")) {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(g.pos[0], g.pos[1])));
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(g.size[0], g.size[1])));
                }
            }
        }
        self.fullscreen_changed(ctx);
    }
    fn fullscreen_changed(&mut self, ctx: &egui::Context) {
        self.stream_menu_open = false;
        self.capture(ctx, false);
        self.remote_keyboard = true;
        self.video_rect = None;self.video_area = None;
        if self.fs.on && self.focused {
            self.capture(ctx, true);
        } else if self.focused && self.stream_active() {
            self.input.free();
        }
    }
    /// Back to the window the person had before the stream.
    fn window_before_stream(&mut self, ctx: &egui::Context) {
        let Some((place, size)) = self.before_stream.take() else { return };
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(egui::vec2(360., 400.)));
        if let Some(place) = place { ctx.send_viewport_cmd(ViewportCommand::OuterPosition(place)); }
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
    }
    /// The stream is gone: the window returns to normal size and position.
    fn leave_fullscreen_if_idle(&mut self, ctx: &egui::Context) {
        if self.fs.on && !self.stream_active() {
            self.set_fullscreen(ctx, false);
        }
    }
    /// What the escape chord does. It is the same from the window path and from the hook.
    fn escape(&mut self, ctx: &egui::Context, action: keys::Escape) {
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_KEYS").is_some() {eprintln!("review_escape {action:?}");}
        match action {
            keys::Escape::Fullscreen => self.set_fullscreen(ctx, !self.fs.on),
            keys::Escape::Disconnect => {
                if self.command.is_some() {
                    secpar_client::connlog::note("stream","ended","escape keys + Q",0);
                    self.capture(ctx, false);
                    self.send(Command::Stop);
                    self.stream_menu_open = false;
                }
            }
            keys::Escape::Release => {
                if self.relative {
                    self.host_released = true;
                    self.set_relative(ctx, false);
                }
            }
            keys::Escape::MenuButton => {
                if self.stream_active() {
                    self.menu_button_hidden = !self.menu_button_hidden;
                    self.stream_menu_open = false;
                }
            }
        }
    }
    #[cfg(target_os="linux")]
    fn manage_wayland_keys(&mut self,ctx:&egui::Context) {
        let wanted=keys::HookWanted {setting:self.client.system_keys,stream_on_screen:self.stream_active(),
            window_focused:self.focused,keys_go_to_host:self.remote_keyboard && !self.stream_menu_open,
            keyboard_allowed:self.keyboard_allowed()}.yes();
        #[cfg(feature="ui-review")]
        let wanted=wanted && std::env::var_os("SECPAR_REVIEW_HOOK").is_some();
        let Some(keyboard)=&mut self.wayland else {return};
        let (active,events)=keyboard.update(wanted,self.client.escape,ctx);
        if active!=self.wayland_hooked {
            #[cfg(feature="ui-review")]
            if std::env::var_os("SECPAR_REVIEW_KEYS").is_some() {eprintln!("review_shortcuts active={active}");}
            self.wayland_hooked=active;
            for message in self.input.keys_to_hook(active){self.send(Command::Input(message));}
        }
        for event in events {
            match event {
                wayland_keys::Output::Key(vk,down)=>self.send(Command::Input(layout::key(vk,down))),
                wayland_keys::Output::Escape(action)=>self.escape(ctx,action),
            }
        }
    }
    /// Movement may skip the window until its next frame (mac_mouse.rs), except where the window has
    /// a use for it: at the picture's edge beside a black bar, and over its own controls.
    #[cfg(target_os="macos")]
    fn direct_mouse(&mut self,ctx:&egui::Context) {
        let (Some(picture),Some(area))=(self.video_rect,self.video_area) else {return};
        if !self.stream_active() || self.stream_menu_open || self.escaped {return;}
        let way=if self.relative {
            let host=(self.cursor.0 as i32,self.cursor.1 as i32);
            if !self.input.captured || letterbox::beside_a_bar(host,self.dimensions,picture,area) {return;}
            mac_mouse::Way::Locked
        } else {
            if !self.pointer_in_video {return;}
            let button=self.stream_menu_button_bounds.unwrap_or_else(||egui::Rect::from_min_size(egui::pos2(12.,12.),egui::vec2(40.,40.)));
            let not=[Some(button),self.strip_send_bounds,self.stats_pin_bounds,self.files_panel_bounds].into_iter().flatten().collect();
            mac_mouse::Way::Over{picture,not}
        };
        mac_mouse::install(ctx);
        mac_mouse::set(way,self.command.as_ref(),self.video_layer);
    }
    /// The macOS event tap: system shortcuts go to the host while the stream has the keyboard.
    #[cfg(target_os="macos")]
    fn manage_mac_keys(&mut self,ctx:&egui::Context) {
        let wanted=keys::HookWanted {setting:self.client.system_keys,stream_on_screen:self.stream_active(),
            window_focused:self.focused,keys_go_to_host:self.remote_keyboard && !self.stream_menu_open,
            keyboard_allowed:self.keyboard_allowed()}.yes();
        #[cfg(feature="ui-review")]
        let wanted=wanted && std::env::var_os("SECPAR_REVIEW_HOOK").is_some();
        if self.stream_active() && self.focused {layout::look_now_and_then();}
        self.mac_menu.update(wanted);
        if !self.stream_active() {self.shared_radio=false;}
        self.airdrop.update(self.shared_radio && self.client.pause_airdrop,secpar_client::connlog::state_dir,mac_airdrop::ask);
        video::even_motion(self.client.even_motion);
        gpu::metal::want(self.client.metal);
        self.half.update(self.stream_active().then_some(self.dimensions));
        for message in self.input.command_as_control(self.client.command_as_control) {self.send(Command::Input(message));}
        let before=self.client.mac_keys_allowed;
        let (active,events,notice)=self.mac_keys.update(wanted,self.client.escape,self.client.command_as_control,&mut self.client.mac_keys_allowed,ctx);
        if self.client.mac_keys_allowed!=before {self.client.save();}
        if let Some(notice)=notice {self.notice=Some(notice.into());}
        if active!=self.mac_hooked {
            self.mac_hooked=active;
            for message in self.input.keys_to_hook(active){self.send(Command::Input(message));}
        }
        self.mac_keys_out(ctx,events);
        // The tap passes keys through when the window stops checking in.
        if wanted {ctx.request_repaint_after(Duration::from_millis(250));}
    }
    /// What the tap took, in order.
    #[cfg(target_os="macos")]
    fn mac_keys_out(&mut self,ctx:&egui::Context,events:Vec<keys::Output>) {
        for event in events {
            match event {
                keys::Output::Key(vk,down)=>self.send(Command::Input(layout::key(vk,down))),
                keys::Output::Escape(action)=>self.escape(ctx,action),
            }
        }
    }
    /// Keeps the Windows keyboard hook up exactly while the host should get every key.
    #[cfg(windows)]
    fn manage_key_hook(&mut self, ctx: &egui::Context) {
        let wanted = keys::HookWanted {
            setting: self.client.system_keys,
            stream_on_screen: self.stream_active(),
            window_focused: self.focused,
            keys_go_to_host: self.remote_keyboard && !self.stream_menu_open,
            keyboard_allowed: self.keyboard_allowed(),
        }
        .yes();
        // Review captures run on the user's desktop: never take their keyboard for a fixture.
        #[cfg(feature = "ui-review")]
        let wanted = wanted && std::env::var_os("SECPAR_REVIEW_HOOK").is_some();
        if let Some(hook) = &self.hook {
            keyhook::heartbeat();
            hook.flush();
            let mut remove = !wanted;
            for outcome in hook.take_outcomes() {
                match outcome {
                    keyhook::Outcome::Escape(action) => self.escape(ctx, action),
                    keyhook::Outcome::Stalled | keyhook::Outcome::FocusLost => {
                        secpar_client::connlog::note("keys", "keys", &format!("hook {outcome:?}"), 0);
                        remove = true
                    }
                }
            }
            if remove || !self.stream_active() {
                self.hook = None;
                secpar_client::connlog::note("keys", "keys", "hook off", 0);
                for m in self.input.keys_to_hook(false) {
                    self.send(Command::Input(m));
                }
            } else {
                ctx.request_repaint_after(keyhook::BEAT_EVERY);
            }
        } else if wanted {
            let (Some(native), Some(tx)) = (self.native, self.command.clone()) else { return };
            let wake = ctx.clone();
            let sink = Box::new(move |v| !matches!(tx.try_send(Command::Input(v)), Err(mpsc::error::TrySendError::Full(_))));
            self.hook = keyhook::KeyHook::install(native.raw(), self.client.escape, true, sink, move || wake.request_repaint());
            secpar_client::connlog::note("keys", "keys", if self.hook.is_some() { "hook on" } else { "hook failed" }, 0);
            if self.hook.is_some() {
                for m in self.input.keys_to_hook(true) {
                    self.send(Command::Input(m));
                }
                ctx.request_repaint_after(keyhook::BEAT_EVERY);
            }
        }
    }
    /// The codec or decoder was picked during a stream: the formats that follow from it.
    fn ask_codecs(&mut self) {
        let asked=self.client.codecs_known();
        self.send(Command::Codecs(asked.clone()));
        // The HEVC check takes a while: it runs in the background, and what it changes is asked for then.
        let check=self.client.codec_check();
        self.codec_recheck=Some((asked,std::thread::spawn(move||{check();})));
    }
    fn follow_codec_check(&mut self) {
        if !self.codec_recheck.as_ref().is_some_and(|(_,check)|check.is_finished()) {return;}
        let Some((asked,_))=self.codec_recheck.take() else {return};
        let now=self.client.codecs_known();
        if now!=asked {self.send(Command::Codecs(now));}
    }
    /// The HEVC decoder gave up. A broken one is not tried again with this version of the app.
    fn note_hevc_fault(&mut self,fault:video::HevcFault) {
        secpar_client::connlog::note("video","codec",match fault {
            video::HevcFault::Slow=>"HEVC too slow here, asking for H.264",
            video::HevcFault::Lost=>"HEVC stopped for now, asking for H.264",
            video::HevcFault::Broken=>"HEVC failed here, asking for H.264",
        },0);
        if fault==video::HevcFault::Broken {self.client.hevc_failed=env!("CARGO_PKG_VERSION").into();self.client.save();}
    }
    fn ensure_video_decoder(&mut self,ctx:&egui::Context) {
        let preference=self.client.decoder;let fps=self.stream_fps;
        let check=self.client.codec_check();
        let worker=self.decoder.get_or_insert_with(||video::Worker::with_frame_rate(ctx.clone(),preference,fps,move||video::expected(&check())));
        worker.set_frame_rate(fps);
        self.video_route.output(Some(worker));
    }
    fn poll(&mut self, ctx: &egui::Context) {
        if self.command.is_some(){self.ensure_video_decoder(ctx);}
        self.follow_codec_check();
        if let Some(bridge)=&self.clipboard {
            bridge.share_secrets(self.client.copied_passwords);
            match bridge.poll() {
                Some(secpar_clipboard::Event::Text(text))=>self.send(Command::Clipboard(text)),
                Some(secpar_clipboard::Event::Unavailable)=>self.notice=Some("Local clipboard is unavailable".into()),
                None=>{},
            }
        }
        self.audio_error=self.audio.as_ref().and_then(|audio|audio.problem());
        self.tell_sound_trouble();
        if let Some(problem)=self.mic.as_ref().and_then(|m|m.problem()) {
            self.mic=None;self.mic_asked=false;self.send(Command::Mic(false));self.say(icons::Icon::Mic,device_text("Microphone",problem));
        }
        if let Some(name)=self.mic.as_ref().and_then(|m|m.moved()) {self.say(icons::Icon::Mic,format!("Microphone: {name}"));}
        if let Some(problem)=self.cam.as_ref().and_then(|c|c.problem()) {
            self.cam=None;self.cam_asked=false;self.send(Command::Cam(None));self.say(icons::Icon::Video,device_text("Camera",problem));
        }
        self.follow_switch(ctx);
        let mut messages = std::mem::take(&mut self.held_events);
        if let Some(rx) = self.events.as_mut() {
            for _ in 0..8 {
                let Ok(event) = rx.try_recv() else {
                    break;
                };
                messages.push(event);
            }
            if messages.len() >= 8 { present::draw_once(ctx); }
        }
        for event in messages {
            match event {
                Event::Paired(c) => {
                    // A response may arrive after logout while the worker drains.
                    // Never keep that account credential for another account.
                    if self.session_account.as_ref().is_some_and(|owner|self.account.user.as_ref().is_none_or(|user|user.id!=*owner)) {
                        self.send(Command::Stop); continue;
                    }
                    if let Some((owner,id))=self.owned_connecting.take() {
                        self.account.remember_owned(owner,id,c.clone());
                    }
                    // Trusted on a computer nearby: kept so the next time needs no asking.
                    if let Some((id,saved))=self.nearby_session.as_mut() {
                        if *id==c.id { nearby::remember(&c); *saved=true; }
                    }
                    if !self.guest_session {
                        // Files the computer offers while we stream arrive through a second, quiet connection.
                        self.files.background(&c.id, &c.name, self.session_account.clone(), files::Source::Saved(c.clone()));
                        self.computer = Some(c);
                    }
                }
                Event::Status(s) => {
                    if s==RESTARTED {self.host_restarted.get_or_insert_with(std::time::Instant::now);}
                    self.status=s;
                }
                Event::Caps(caps) => self.host_caps=caps,
                Event::Mic{on:true,..} => if self.mic_asked && self.mic.is_none() {
                    let (feed,packets)=mpsc::channel(8);
                    self.send(Command::MicFeed(packets));
                    self.mic=Some(mic::Capture::start(feed,self.client.mic_source.clone(),self.client.mic_cleaning));
                },
                Event::Mic{on:false,reason} => {
                    self.mic=None;
                    if std::mem::take(&mut self.mic_asked) {if let Some(reason)=reason {self.say(icons::Icon::Mic,device_text("Microphone",reason));}}
                },
                Event::Cam{on:true,height,..} => {self.cam_made=height; if self.cam_asked && self.cam.is_none() {
                    let (feed,frames)=mpsc::channel(2);
                    self.send(Command::CamFeed(frames));
                    self.cam=Some(cam::Capture::start(feed,self.client.cam_source.clone(),height));
                }},
                Event::Cam{on:false,reason,..} => {
                    self.cam=None;
                    if std::mem::take(&mut self.cam_asked) {if let Some(reason)=reason {self.say(icons::Icon::Video,device_text("Camera",reason));}}
                },
                Event::Managed(on) => { self.managed_stream=on; }
                Event::Notice(text) => self.say(icons::Icon::Display,text),
                #[cfg(target_os="macos")]
                Event::AirDrop{gaps} => {
                    self.shared_radio=true;
                    if gaps && !self.client.pause_airdrop && !std::mem::replace(&mut self.client.airdrop_told,true) {
                        self.client.save();
                        self.say(icons::Icon::Display,"AirDrop is interrupting the Wi-Fi. A cable helps, or \u{201c}Pause AirDrop\u{201d} in Settings.".into());
                    }
                }
                #[cfg(not(target_os="macos"))]
                Event::AirDrop{..} => {}
                Event::Audio{sound,received_at} => {
                    // A covered window may resume with a few old events queued.
                    // Skip stale compressed audio instead of replaying it late.
                    if received_at.elapsed()<=Duration::from_millis(200) {
                        if let Some(audio)=self.audio.as_mut(){audio.packet(&sound);}
                    }
                }
                Event::AudioUnavailable(error)=>{let line=format!("Host audio: {error}");self.notice=Some(line.clone());self.host_sound_error=Some(line);},
                Event::ClipboardUnavailable(error)=>{self.clipboard=None;self.notice=Some(error);},
                Event::Clipboard(text)=>{if let Some(bridge)=&self.clipboard {bridge.set(text);}},
                Event::FullColour(on)=>self.full_colour=on,
                Event::HostEncoder(limit)=>self.host_encoder=limit,
                Event::ColourNotice(line)=>self.colour_note=Some((line,std::time::Instant::now())),
                Event::StreamInfo{width,height,fps}=>{
                    let first = self.before_stream.is_none();
                    self.dimensions=[width as usize,height as usize];self.stream_size=self.dimensions;self.stream_fps=fps;self.resize_wait=None;
                    // Back on a restarted host, which knows nothing of what was picked since the start.
                    if self.host_restarted.take().is_some() {
                        self.ask_quality_again();
                        self.mic=None;if self.mic_asked {self.send(Command::Mic(true));}
                        self.cam=None;if self.cam_asked {self.send(Command::Cam(Some(self.client.cam_height)));}
                    }
                    // A windowed stream takes the stream's shape at half its size; the window's own
                    // size comes back when the stream ends.
                    // A maximised or full-screen window is left as it is.
                    // Wayland often leaves the window's rectangles unreported; egui's own area is the
                    // window's inner size there.
                    #[allow(deprecated)]
                    let area = ctx.screen_rect().size();
                    let now = ctx.input(|i| {
                        let v = i.viewport();
                        if v.maximized == Some(true) || v.fullscreen == Some(true) { return None; }
                        Some((v.outer_rect.map(|r| r.min), v.inner_rect.map_or(area, |r| r.size())))
                    });
                    if let (true, true, Some(now)) = (first, width > 0 && height > 0, now) {
                        self.before_stream = Some(now);
                        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(egui::vec2(240., 135.)));
                        // Half the stream in screen pixels, whatever the display's scaling.
                        let scale = ctx.pixels_per_point().max(0.5);
                        ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(width as f32 / 2. / scale, height as f32 / 2. / scale)));
                    }
                },
                Event::Stats{rtt_ms,mbps,received_fps,down_loss,up_loss,arrival}=>{
                    self.delay=delay::parts(arrival);
                    self.stream_stats=Some((rtt_ms,mbps,received_fps));
                    self.stream_loss=Some((down_loss,up_loss));
                    if rtt_ms.is_some() {
                        self.rtt_history.push_back(rtt_ms);
                        while self.rtt_history.len()>previews::PING_HISTORY {self.rtt_history.pop_front();}
                    }
                }
                Event::Displays(v) => {
                    self.display = v["current"].as_str().unwrap_or("").into();
                    self.displays = v["list"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|d| {
                                    Some((d["id"].as_str()?.into(), d["name"].as_str()?.into()))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                }
                Event::CursorShape { png, hotspot, name } => {
                    if let Some(shape) = host_cursor::decode(ctx, &png, hotspot, name) {
                        self.cursor_shape = Some(shape);
                    }
                }
                Event::Cursor { x, y, visible } => {
                    self.cursor = (x, y, visible);
                    self.cursor_known = true;
                    self.cursor_ever_shown |= visible;
                    if visible { self.cursor_hidden_since = None; }
                    else if self.cursor_hidden_since.is_none() { self.cursor_hidden_since = Some(Instant::now()); }
                }
                Event::PadSupport(ok) => {
                    self.pad_unsupported = !ok;
                    #[cfg(windows)]
                    secpar_client::connlog::note("gamepad", "client", &format!("host offers gamepad={ok}"), 0);
                }
                Event::Rumble(levels) => for (id, (lo, hi)) in levels.into_iter().enumerate() { self.pads.rumble(id as u8, lo, hi); },
                Event::NearbyAsk(id, device) => {
                    if !self.nearby_asks.iter().any(|(known, _)| *known == id) {
                        let title = format!("{} wants to connect", if device.is_empty() { "A device" } else { device.as_str() });
                        let on = self.computer.as_ref().map(|c| c.name.clone()).unwrap_or_default();
                        std::thread::spawn(move || notice(&title, &on));
                        self.nearby_asks.push((id, device));
                    }
                }
                Event::NearbyDone(id) => self.nearby_asks.retain(|(known, _)| *known != id),
                Event::Ended(s) => {
                    // This side stopped it over a fault of its own: that is the reason to show.
                    let s = match self.stream_fault.take() { Some(fault) if s=="Disconnected" => fault, _ => s };
                    self.nearby_asks.clear();
                    // The computer stopped taking this device: the next Connect asks again.
                    if let Some((id, true)) = self.nearby_session.take() {
                        if s.contains("refused or revoked") { nearby::forget(&id); self.computer = None; }
                    }
                    // Why it ended, for Send logs: "Disconnected" is this side's own Disconnect.
                    secpar_client::connlog::note("stream","ended",&s,0);
                    logs::after_session(format!("This computer's stream from a host ended: {s}"));
                    self.mic=None;self.mic_asked=false;self.cam=None;self.cam_asked=false;self.host_caps.clear();
                    // Ended on purpose on the host: a notice that goes by itself, not an error to retry.
                    let kicked=session::kicked(&s);
                    self.kick_note=kicked.then(|| kick_text(self.streamed_name().as_deref()));
                    self.guest_error=self.guest_session && s!="Disconnected" && !kicked;
                    self.guest_session=false;
                    self.managed_stream=false;
                    self.files.end_background();
                    self.files_panel_open=false;
                    self.connection_error=if s=="Disconnected" || kicked {None}else{Some(s.clone())};
                    self.clipboard=None;
                    self.session_account=None;
                    self.capture(ctx, false);
                    self.command = None;
                    self.pads.set_stream(false, false, || {});
                    self.stream_menu_open = false;
                    self.events = None;
                    // The person's own Disconnect also gives up on the computer being switched to.
                    // Any other end leaves that one to take over.
                    let own_end = s == "Disconnected";
                    self.streamed_id = None;
                    self.guest_computer = None;
                    self.status = s;
                    self.video_route.output(None);
                    self.decoder = None;
                    self.audio_route.output(None);
                    self.audio = None;
                    self.texture = None;
                    self.gpu_live = false;
                    if let Some(handle) = &self.gpu {
                        gpu::clear_stream(handle);
                    }
                    let full = self.fs.on;
                    self.leave_fullscreen_if_idle(ctx);
                    if self.life.ended(full, cfg!(target_os = "macos"), Instant::now()) { self.window_before_stream(ctx); }
                    self.video_rect = None;self.video_area = None;self.pointer_in_video=false;self.remote_keyboard=false;
                    self.cursor = (0, 0, false);
                    self.cursor_shape = None;
                    self.cursor_known = false;
                    self.cursor_ever_shown = false;
                    self.cursor_hidden_since = None;
                    host_cursor::apply(ctx, host_cursor::Want::Local);
                    if own_end { self.cancel_switch(); } else { self.finish_switch(ctx); }
                }
                Event::Video(frame) => {
                    self.ensure_video_decoder(ctx);
                    if let Some(decoder)=&self.decoder {decoder.submit(frame);}
                }
            }
        }
        if let Some(decoder) = &self.decoder {
            decoder.set_frame_rate(self.stream_fps);
            decoder.set_full_colour(self.full_colour);
            let output = decoder.output();
            if let Some(backend)=output.backend {
                if self.client.active_decoder.as_deref()!=Some(backend) {
                    secpar_client::connlog::note("video","decoder",backend,0);
                    self.client.active_decoder=Some(backend.into());
                }
            }
            if let Some(fault) = output.hevc_failed {
                self.note_hevc_fault(fault);
                self.codec_recheck=None;
                self.send(Command::Codecs(vec!["h264".into()]));
            }
            // The setting stays: the next stream tries again.
            if output.colour_failed {
                self.send(Command::FullColour(false));
                self.colour_note=Some(("Full colour off".into(),Instant::now()));
            }
            if let Some(error) = output.error {
                secpar_client::connlog::note("video","stopped",&format!("decoder error: {error}"),0);
                self.stream_fault = Some(error);
                self.send(Command::Stop);
            }
            if output.request_key { self.send(Command::Keyframe); }
            if let Some(wait) = output.again { present::draw_in(ctx, wait); }
            // Decoded against drawn: frames lost between them were decoded but never reached the window.
            let (start, decoded_at, drawn, _, _) = self.frame_rates;
            if output.image.is_some() { self.frame_rates.2 = drawn + 1; self.video_log.2 += 1; present::picture_drawn(); }
            let (logged, logged_decoded, logged_drawn) = self.video_log;
            if logged.elapsed() >= Duration::from_secs(10) {
                let secs = logged.elapsed().as_secs_f32();
                let window = ctx.content_rect().size();
                secpar_client::connlog::note("video", "drawn", &format!("decoded {:.0} fps, drawn {:.0} fps, paced skips {}, picture {}x{}, window {:.0}x{:.0} scale {:.2}",
                    output.decoded.saturating_sub(logged_decoded) as f32 / secs, logged_drawn as f32 / secs, output.skipped,
                    self.dimensions[0], self.dimensions[1], window.x, window.y, ctx.pixels_per_point()), 0);
                if let Some(text) = self.decoder.as_ref().and_then(video::Worker::pacing) { secpar_client::connlog::note("video", "pacing", &text, 0); }
                self.video_log = (Instant::now(), output.decoded, 0);
            }
            let span = start.elapsed().as_secs_f32();
            if span >= 0.5 {
                let decoded = output.decoded.saturating_sub(decoded_at) as f32 / span;
                let drawn = self.frame_rates.2 as f32 / span;
                self.frame_rates = (Instant::now(), output.decoded, 0, decoded, drawn);
            }
            if let Some(mut picture) = output.image {
                picture.packed = secpar_client::session::packed(picture.size, self.stream_size);
                self.dimensions = picture.shown_size();
                let gpu = self.gpu.clone().filter(|handle| !gpu::failed(handle));
                self.gpu_live = gpu.is_some();
                let image = match gpu {
                    Some(handle) => {
                        gpu::submit(&handle, picture);
                        // The texture only marks a live stream; the shader draws the picture.
                        egui::ColorImage::new([1, 1], vec![Color32::BLACK])
                    }
                    None => {
                        if let Some(at)=picture.decoded {delay::drawn(at.elapsed());}
                        picture.to_color_image(picture::Matrix::Bt709)
                    }
                };
                if let Some(texture) = self.texture.as_mut() {
                    texture.set(image, TextureOptions::LINEAR);
                } else {
                    self.texture = Some(ctx.load_texture("Remote desktop", image, TextureOptions::LINEAR));
                }
            }
        }
        if self.auto_capture_pending && self.focused && self.texture.is_some() {
            self.auto_capture_pending=false;
            if self.fs.on {self.capture(ctx,true);} else {self.input.free();}
        }
    }
}
impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        #[cfg(target_os="macos")]
        mac_mouse::set(mac_mouse::Way::Window,None,None);
        // A commit with nothing being composed is plain typing (KDE's virtual keyboard sends every key
        // this way). egui inserts a commit only where the last composition started, so after the
        // first character it dropped the rest; as typed text it goes in at the cursor.
        for event in raw.events.iter_mut() {
            if let UiEvent::Ime(ime) = event {
                match ime {
                    egui::ImeEvent::Preedit(text) => self.ime_composing = !text.is_empty(),
                    egui::ImeEvent::Commit(text) => {
                        if !std::mem::take(&mut self.ime_composing) && text != "\n" && text != "\r" {
                            *event = UiEvent::Text(std::mem::take(text));
                        }
                    }
                    egui::ImeEvent::Enabled | egui::ImeEvent::Disabled => self.ime_composing = false,
                }
            }
        }
        #[cfg(target_os="linux")]
        {
            self.focused=raw.focused;
            self.manage_wayland_keys(ctx);
            // The native stream has the exact key order, including Meta. Do not send
            // egui's duplicate keyboard events or trigger the escape chord twice.
            if self.wayland_hooked {
                raw.events.retain(|event|!matches!(event,UiEvent::Key{..}|UiEvent::Copy|UiEvent::Cut|UiEvent::Paste(_)|UiEvent::Text(_)));
                self.shortcut_key=None;
            }
        }
        #[cfg(target_os="macos")]
        {
            self.focused=raw.focused;
            self.manage_mac_keys(ctx);
            // The tap has the exact key order, including Cmd.
            if self.mac_hooked {mac_rules::strip(raw);self.shortcut_key=None;}
        }
        self.focused = raw.focused;
        #[cfg(windows)]
        {
            keyhook::heartbeat();
            self.input.hooked = self.hook.is_some();
        }
        if let Some(actual) = raw.viewport().fullscreen {
            let changed = self.observed_fullscreen.is_some_and(|old| old != actual);
            self.observed_fullscreen = Some(actual);
            // The app window never stays fullscreen. Only a stream adopts an OS change.
            if changed || (actual && !self.fs.on) {
                let before = self.fs.on;
                let step = self.fs.observed(actual, self.stream_active());
                if let keys::Step::Leave(_) = step {
                    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                }
                if before != self.fs.on {
                    self.fullscreen_changed(ctx);
                }
            }
        }
        if !raw.focused {
            self.capture(ctx, false);
            self.pointer_in_video = false;
            self.shortcut_key = None;
            return;
        }
        if let Some((shortcut, key)) = input::pressed(&raw.events, self.client.escape, self.shortcut_key) {
            self.shortcut_key = Some(key);
            self.escape(ctx, match shortcut {
                input::Shortcut::Fullscreen => keys::Escape::Fullscreen,
                input::Shortcut::Disconnect => keys::Escape::Disconnect,
                input::Shortcut::MenuButton => keys::Escape::MenuButton,
                input::Shortcut::Release => keys::Escape::Release,
            });
        }
        if let Some(key) = self.shortcut_key {
            let released = raw.events.iter().any(|e| matches!(e,UiEvent::Key{key:k,physical_key:p,pressed:false,..} if key.is(*k,*p)));
            raw.events.retain(|e| !matches!(e,UiEvent::Key{key:k,physical_key:p,..} if key.is(*k,*p)));
            if released { self.shortcut_key=None; }
        }
        let ready = self.texture.is_some() && self.command.is_some();
        // Escape closes the open menu and stays here; without one it goes to the computer.
        if ready && self.stream_menu_open && raw.events.iter().any(|e|matches!(e,UiEvent::Key{key:egui::Key::Escape,pressed:true,..})) {
            self.stream_menu_open=false;
            self.remote_keyboard=true;
            self.shortcut_key=Some(input::Chord::one(egui::Key::Escape));
            raw.events.retain(|e|!matches!(e,UiEvent::Key{key:egui::Key::Escape,..}));
        }
        if ready && self.stream_menu_open && !self.fs.on {
            if self.input.enabled {self.capture(ctx,false);}
            self.remote_keyboard=false;
            let button=self.stream_menu_button_bounds.unwrap_or_else(||egui::Rect::from_min_size(egui::pos2(12.,12.),egui::vec2(40.,40.)));
            let outside=raw.events.iter().find_map(|e|match e {UiEvent::PointerButton{pos,pressed:true,..}
                if !button.contains(*pos) && !self.stream_menu_bounds.is_some_and(|r|r.contains(*pos))=>Some(*pos),_=>None});
            if let Some(pos)=outside {
                self.stream_menu_open=false;
                // A click on the picture gives the computer the keyboard, with a menu open too.
                self.remote_keyboard=self.video_rect.is_some_and(|r|r.contains(pos));
            }
            return;
        }
        if ready && self.fs.on {
            let button=self.stream_menu_button_bounds.unwrap_or_else(||egui::Rect::from_min_size(egui::pos2(12.,12.),egui::vec2(40.,40.)));
            let pointer=raw.events.iter().rev().find_map(|e|match e {
                UiEvent::PointerMoved(p)|UiEvent::PointerButton{pos:p,..}=>Some(*p),_=>None
            }).or_else(||ctx.pointer_latest_pos());
            // The Files panel keeps the pointer over it, and the keyboard while one of its fields is typed in.
            let panel=self.files_panel_open && (ctx.wants_keyboard_input() || pointer.is_some_and(|p|self.files_panel_bounds.is_some_and(|r|r.contains(p))));
            let local=self.stream_menu_open || panel || pointer.is_some_and(|p|button.contains(p) || self.strip_send_bounds.is_some_and(|r|r.contains(p)) || self.stats_pin_bounds.is_some_and(|r|r.contains(p)));
            if local {
                if self.input.enabled {self.capture(ctx,false);}
                self.remote_keyboard=false;
                if self.stream_menu_open && raw.events.iter().any(|e|matches!(e,UiEvent::PointerButton{pos,pressed:true,..}
                    if !button.contains(*pos) && !self.stream_menu_bounds.is_some_and(|r|r.contains(*pos)))) {
                    self.stream_menu_open=false;
                }
                return;
            }
            // Fullscreen maps the pointer exactly as the window does: absolute positions on the
            // picture, so it lands where the host cursor is. Relative deltas drift from the host's
            // own pointer acceleration. The keyboard goes to the host at once.
            self.remote_keyboard = true;
            if !self.input.enabled { self.input.free(); }
        }
        if !ready { return; }
        if self.input.captured && !self.relative { self.capture(ctx, false); }
        if self.remote_keyboard && !self.input.enabled { self.input.free(); }
        let mut local = Vec::new();
        for event in std::mem::take(&mut raw.events) {
            #[cfg(target_os="macos")]
            if self.mac_hooked && matches!(event,UiEvent::PointerButton{pressed:true,..}|UiEvent::MouseWheel{..}) {
                let keys=self.mac_keys.mouse();
                self.mac_keys_out(ctx,keys);
            }
            let hit = |pos:egui::Pos2| self.video_rect.is_some_and(|r| r.contains(pos)) &&
                ctx.layer_id_at(pos)==self.video_layer;
            match &event {
                // Locked to the window: movements, buttons and the wheel all go to the host.
                UiEvent::PointerMoved(_)|UiEvent::PointerGone if self.relative => {}
                UiEvent::MouseMoved(delta) if self.relative => {
                    if let (Some(picture), Some(area), false) = (self.video_rect, self.video_area, self.input.buttons_held()) {
                        if let Some(at) = self.escape.moved(*delta, (self.cursor.0 as i32, self.cursor.1 as i32), self.dimensions, picture, area) {
                            self.escape_lock(ctx, at);
                            continue;
                        }
                    }
                    for m in self.input.event(&event){self.send(Command::Input(m));}
                }
                UiEvent::PointerButton{pressed,modifiers,..} if self.relative => {
                    if *pressed {self.remote_keyboard=true;}
                    for m in self.input.modifiers(*modifiers){self.send(Command::Input(m));}
                    for m in self.input.event(&event){self.send(Command::Input(m));}
                }
                UiEvent::MouseWheel{..} if self.relative => {
                    for m in self.input.event(&event){self.send(Command::Input(m));}
                }
                UiEvent::PointerMoved(pos) => {
                    self.pointer_in_video=hit(*pos);
                    if self.pointer_in_video {
                        if let Some(message)=input::Input::absolute(*pos,self.video_rect.unwrap()) {self.send(Command::Input(message));}
                    } else if self.input.buttons_held() {
                        // A drag that crosses the stream bar or leaves the picture keeps hold until the button is let go.
                        if let Some(message)=self.video_rect.and_then(|r|input::Input::absolute_clamped(*pos,r)) {self.send(Command::Input(message));}
                    }
                    local.push(event);
                }
                UiEvent::PointerGone => {
                    self.pointer_in_video=false;
                    for m in self.input.release_buttons() {self.send(Command::Input(m));}
                    local.push(event);
                }
                UiEvent::PointerButton{pos,pressed,modifiers,..} => {
                    self.pointer_in_video=hit(*pos);
                    if self.pointer_in_video {
                        // A click on the picture after the release shortcut gives the game the mouse back.
                        if *pressed {self.remote_keyboard=true;self.host_released=false;if !self.input.enabled {self.input.free();}}
                        if let Some(m)=input::Input::absolute(*pos,self.video_rect.unwrap()){self.send(Command::Input(m));}
                        for m in self.input.modifiers(*modifiers){self.send(Command::Input(m));}
                        for m in self.input.event(&event){self.send(Command::Input(m));}
                    } else {
                        if *pressed { self.remote_keyboard=false;for m in self.input.release(){self.send(Command::Input(m));} }
                        else {for m in self.input.release_buttons(){self.send(Command::Input(m));}}
                        local.push(event);
                    }
                }
                UiEvent::MouseWheel{..} if self.pointer_in_video => {
                    if !self.input.enabled {self.input.free();}
                    for m in self.input.event(&event){self.send(Command::Input(m));}
                }
                // The modifiers as they were at the key, not at the end of the frame: a quick Shift+A
                // can be over by then.
                UiEvent::Key{modifiers,..} if self.remote_keyboard => {
                    for m in self.input.modifiers(*modifiers){self.send(Command::Input(m));}
                    for m in self.input.event(&event){self.send(Command::Input(m));}
                }
                UiEvent::Copy|UiEvent::Cut|UiEvent::Paste(_) if self.remote_keyboard=>{
                    for m in self.input.modifiers(raw.modifiers){self.send(Command::Input(m));}
                    for m in self.input.event(&event){self.send(Command::Input(m));}
                }
                UiEvent::MouseMoved(_) => {}, // free mode uses absolute positions, never raw deltas
                _ => local.push(event),
            }
        }
        if self.remote_keyboard {for m in self.input.modifiers(raw.modifiers){self.send(Command::Input(m));}}
        raw.events=local;
        #[cfg(target_os="macos")]
        self.direct_mouse(ctx);
    }
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.update_inner(ctx);
        present::pace();
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.exit_inner();
    }
}
impl App {
    /// The way back after the graphics card was reset (reset.rs).
    #[cfg(windows)]
    fn graphics_reset(&mut self, ctx: &egui::Context) {
        if reset::lost() {
            if self.command.is_some() { self.exit_inner(); }
            reset::start_again();
            return;
        }
        if let Some(back) = &mut self.after_reset {
            if let Some(g) = back.window.take() {
                // A screen that is gone since would leave the window where nobody can reach it.
                if !win_native::on_a_screen(g.pos, ctx.pixels_per_point()) { back.full = false; }
                else { ctx.send_viewport_cmd(ViewportCommand::OuterPosition(g.pos.into())); }
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(g.size.into()));
            }
        }
        if !self.account.restoring && self.command.is_none() {
            if let Some(id) = self.after_reset.as_mut().and_then(|b| b.open.take()) { self.open_again(ctx, id); }
        }
        // Long after the start, full screen would only surprise.
        if reset::up() > Duration::from_secs(60) { self.after_reset = None; }
        if self.after_reset.as_ref().is_some_and(|b| b.open.is_none() && b.full) && self.stream_active() {
            self.set_fullscreen(ctx, true);
            self.after_reset = None;
        }
        if self.remembered.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            self.remembered = Some(std::time::Instant::now());
            reset::remember(reset::Back {
                window: if self.fs.on { self.fs.saved() } else { Self::window_geometry(ctx) },
                open: self.command.as_ref().and_then(|_| {
                    self.streamed_id.clone().or_else(|| self.guest_computer.clone()).or_else(|| self.computer.as_ref().map(|c| c.id.clone()))
                }),
                full: self.fs.on,
                hidden: false,
            }, self.native);
        }
    }
    /// The computer that streamed before the graphics card was reset. A friend who has to be asked
    /// first isn't asked again.
    #[cfg(windows)]
    fn open_again(&mut self, ctx: &egui::Context, id: String) {
        if self.account.user.is_some() {
            if self.account.computers.iter().any(|c| c.id == id) { self.account.connect_owned(id); }
            else if let Some(friend) = self.account.friends_computers().into_iter().find(|c| c.id == id && c.connect == "always").cloned() {
                self.account.connect_friend(friend);
            }
        } else if let Some(computer) = nearby::saved().into_iter().find(|c| c.id == id) {
            self.nearby_session = Some((computer.id.clone(), true));
            self.computer = Some(computer);
            self.connect(ctx, None);
        }
    }
    fn update_inner(&mut self, ctx: &egui::Context) {
        #[cfg(windows)]
        self.graphics_reset(ctx);
        // Back from minimized or hidden: move a pixel and back so the surface matches the window again.
        #[cfg(windows)]
        if let Some(window) = self.native {
            // Windows can still be rebuilding the window's screen copy after the first frame back (seen
            // after an hour minimized), so the nudge repeats at 0.5 s and 2 s.
            const LATER: [std::time::Duration; 2] = [std::time::Duration::from_millis(500), std::time::Duration::from_secs(2)];
            let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
            if focused && !std::mem::replace(&mut self.was_focused, focused) && !self.away && self.back.is_none() && !self.fs.on { self.away = true; }
            if !focused { self.was_focused = false; }
            if window.away() { self.away = true; self.back = None; }
            else if self.away { if window.nudge() { self.away = false; self.back = Some((std::time::Instant::now(), 0)); } else { ctx.request_repaint(); } }
            else if let Some((at, next)) = self.back {
                let due = LATER[next];
                if at.elapsed() < due { ctx.request_repaint_after(due - at.elapsed()); }
                else if window.nudge() { self.back = (next + 1 < LATER.len()).then_some((at, next + 1)); }
            }
        }
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_KEYS").is_some() && self.review_frames<6 {
            eprintln!("review_tick focused={} stream={} keyboard={}",self.focused,self.stream_active(),self.remote_keyboard);
            self.review_frames+=1;
        }
        #[cfg(feature="ui-review")]
        if std::env::var_os("SECPAR_REVIEW_KEYS").is_some() {
            if let Some(rx)=&mut self.review_commands {
                while let Ok(command)=rx.try_recv() {
                    if let Command::Input(message)=command {
                        if message["t"]=="key" {eprintln!("review_key vk={} down={}",message["vk"],message["down"]);}
                        if message["t"]=="mouse.move"||message["t"]=="mouse.pos" {eprintln!("review_mouse {message}");}
                        if std::env::var_os("SECPAR_REVIEW_GAME").is_some() {
                            let [w,h]=self.dimensions.map(|d|d as f64);
                            let (x,y)=match message["t"].as_str() {
                                Some("mouse.move")=>(self.cursor.0 as f64+message["dx"].as_f64().unwrap_or(0.),self.cursor.1 as f64+message["dy"].as_f64().unwrap_or(0.)),
                                Some("mouse.pos")=>(message["x"].as_f64().unwrap_or(0.)*w,message["y"].as_f64().unwrap_or(0.)*h),
                                _=>continue,
                            };
                            self.cursor=(x.clamp(0.,w-1.) as i16,y.clamp(0.,h-1.) as i16,false);
                            eprintln!("review_host_pointer {} {}",self.cursor.0,self.cursor.1);
                        }
                    }
                }
            }
        }
        self.leave_fullscreen_if_idle(ctx);
        match self.life.restore_in(self.command.is_some(), Instant::now()) {
            Some(Duration::ZERO) => self.window_before_stream(ctx),
            Some(left) => ctx.request_repaint_after(left),
            None => {}
        }
        if secpar_network::lan_access::take_refused() {
            secpar_client::connlog::note("network", "local", "macOS keeps this app off the local network", 0);
            self.lan_refused = true;
        }
        #[cfg(windows)]
        self.manage_key_hook(ctx);
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(tray) = &self.tray {
            let stop = self.command.clone().map(|tx| Box::new(move || { let _ = tx.try_send(Command::Stop); }) as Box<dyn Fn() + Send>);
            tray.set_connected(self.command.is_some(), stop);
            // Who is connected to this computer, kept current while the window is hidden.
            self.hosting.tick(ctx);
            let owner = self.account.user.as_ref().map(|u| u.handle.as_str());
            let viewers = match &self.viewer_watch {
                Some(watch) => {
                    watch.set_owner(owner);
                    // One banner, the latest; the popups it replaces stay in the notification list.
                    if let Some(note) = watch.take_notes().pop() { self.viewer_note = Some(note); }
                    watch.viewers().unwrap_or_default()
                }
                None => self.hosting.viewers(owner),
            };
            self.host_session.watch(viewers.len());
            tray.set_viewers(viewers);
            for id in tray.take_kicks() { self.hosting.disconnect(id); }
            if tray.take_disconnect() && self.command.is_some() {
                self.capture(ctx, false);
                self.send(Command::Stop);
                self.stream_menu_open = false;
            }
        }
        let pads_on = self.command.is_some() && self.texture.is_some();
        self.pads.set_stream(pads_on, self.focused, { let ctx = ctx.clone(); move || present::draw_once(&ctx) });
        if self.pad_unsupported && self.notice.is_none() && self.pads.connected() > 0 {
            self.notice = Some("No controller support on that computer".into());
        }
        if self.command.is_some() {
            if self.awake.is_none() && !self.awake_tried {
                self.awake_tried = true;
                self.awake = awake::KeepAwake::new();
            }
        } else {
            self.awake = None;
            self.awake_tried = false;
        }
        design::apply(ctx, self.client.look());
        let scale = ctx.pixels_per_point();
        // The wordmark's light letters on a dark page, its dark ones on a light page.
        let scale = if design::c().dark { scale } else { -scale };
        if self.brand_scale != scale {
            // Filter to physical pixels before upload. GPU bilinear minification
            // of the full wordmark aliases its fine edges, particularly at 1x.
            let bytes: &[u8] = if scale > 0. { include_bytes!("../../assets/branding/secpar-wordmark-light.png") } else { include_bytes!("../../assets/branding/secpar-wordmark-dark.png") };
            let image = image::load_from_memory(bytes)
                .expect("Secpar brand").resize_exact(
                    (112. * scale.abs()).round().max(1.) as u32,
                    (27. * scale.abs()).round().max(1.) as u32,
                    image::imageops::FilterType::Lanczos3,
                ).to_rgba8();
            self.brand.set(egui::ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize], image.as_raw()), TextureOptions::LINEAR);
            self.brand_scale = scale;
        }
        self.updates.tick(ctx);
        let watching: Vec<String> = self.hosting.viewers(self.account.user.as_ref().map(|u| u.handle.as_str())).into_iter().map(|(_, label)| label).collect();
        self.updates.window(ctx, self.command.is_some(), &watching);
        #[cfg(windows)]
        if self.command.is_none() && !self.files.has_pending_work()
            && self.tray.as_ref().is_some_and(|tray| tray.close_to_idle(ctx))
        {
            RETURN_TO_COLD_TRAY.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        // The same on a Mac, where Quit (Cmd+Q) still quits at once.
        #[cfg(target_os = "macos")]
        if self.life.close_ends_stream(ctx.input(|i| i.viewport().close_requested()), self.command.is_some()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.capture(ctx, false);
            self.send(Command::Stop);
            self.stream_menu_open = false;
        }
        // Closing the window during a stream ends the stream; the window stays. Otherwise it goes to the tray.
        #[cfg(any(windows, target_os = "linux"))]
        if self.command.is_some() && self.tray.as_ref().is_some_and(|tray| tray.cancel_close(ctx)) {
            self.capture(ctx, false);
            self.send(Command::Stop);
            self.stream_menu_open = false;
        } else if self
            .tray
            .as_ref()
            .is_some_and(|tray| tray.hide_on_close(ctx))
        {
            self.capture(ctx, false);
        }
        self.poll(ctx);
        self.account.poll();
        self.files.poll();
        if let Some(connection) = self.account.files_connection.take() {
            let signed_in = self.account.user.as_ref().map(|user| user.id.clone());
            let computers = &self.account.computers;
            self.files.receive(connection, signed_in.as_deref(), |id| computers.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_default());
        }
        if let Some((owner, id)) = self.files.take_stale() {
            self.account.forget_owned(owner, id.clone());
            self.account.connect_owned_for_files(id);
        }
        if let Some((owner, id, computer)) = self.files.take_paired() {
            self.account.remember_owned(owner, id, computer);
        }
        if self.account.user.is_none() {
            self.files.account_gone();
        }
        let streaming = if self.command.is_some() { self.streamed_id.clone().or_else(|| self.computer.as_ref().map(|c| c.id.clone())) } else { None };
        #[cfg(windows)]
        let away = self.native.is_some_and(|window| window.away());
        #[cfg(not(windows))]
        let away = false;
        let seen = !away && self.command.is_none() && self.page == Page::Computers && !ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        self.account.sync_previews(ctx, streaming.as_deref(), seen);
        // Remember the computer being streamed: Computers opens on it next time.
        if let Some(id) = streaming.as_ref().filter(|id| **id != self.client.last_computer) {
            self.client.last_computer = id.clone();
            self.client.save();
        }
        self.account.last_computer.clone_from(&self.client.last_computer);
        let signed_out = std::mem::take(&mut self.account.signed_out);
        if signed_out && self.computer_account.is_some() {
            self.clipboard=None;self.audio_route.output(None);self.audio=None;self.capture(ctx,false); self.send(Command::Stop);
            self.computer=None; self.computer_account=None; self.owned_connecting=None;
        }
        // What went wrong with the last account's computers is not the next person's.
        if signed_out { self.connection_error=None; self.kick_note=None; }
        self.account.session_open = self.command.is_some();
        if signed_out { self.cancel_switch(); }
        if signed_out && self.guest_session {
            self.clipboard=None;self.capture(ctx,false);self.send(Command::Stop);
        }
        if self.command.is_none() {
            if let Some(grant)=self.account.guest_grant.take() {
                if grant.allows("files") && !grant.allows("view") {
                    // A request made from the card's Files entry: open the Files page, not a stream.
                    let (id, name) = (grant.pc.clone(), grant.name.clone());
                    self.files.open(&id, &name, None, files::Source::Guest(grant));
                    self.page = Page::Files;
                } else {
                    self.computer_account=None;self.owned_connecting=None;
                    self.connect_with(ctx,None,Some(grant));
                }
            }
        } else if let Some(grant)=self.account.guest_grant.take() { self.standby_guest(ctx,grant); }
        if self.command.is_none() {
            if let Some(connection)=self.account.owned_connection.take() {
                match connection {
                    account::OwnedConnection::Cached{owner,id,computer} if self.account.user.as_ref().is_some_and(|user|user.id==owner) => {
                        self.computer_account=Some(owner);self.owned_connecting=None;self.computer=Some(computer);self.connect(ctx,None);self.opened(id);
                    }
                    account::OwnedConnection::Pair{owner,id,pairing} if self.account.user.as_ref().is_some_and(|user|user.id==owner) => {
                        self.computer=None;self.computer_account=Some(owner.clone());self.owned_connecting=Some((owner,id.clone()));self.connect(ctx,Some(pairing));self.opened(id);
                    }
                    _=>{}
                }
            }
        } else if let Some(connection)=self.account.owned_connection.take() { self.standby_connection(ctx,connection); }
        if (self.options.width,self.options.height)!=(self.client.width,self.client.height) {
            self.client.width=self.options.width;self.client.height=self.options.height;self.client.save();
        }
        if self.command.is_none() && self.input.enabled {
            self.capture(ctx, false);
        }
        if self.command.is_none() || self.managed_stream {
            let mut tight = false;
            egui::TopBottomPanel::top("toolbar")
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(design::c().bg)
                        .inner_margin(egui::Margin::symmetric(20, 8)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        // The logo lives in Settings, General, About: the bar keeps the room for the tabs.
                        if self.command.is_none() {
                            // Friends and Files only mean something with an account.
                            let pages: &[(Page, icons::Icon, &str)] = if self.account.user.is_some() {
                                &[(Page::Computers, icons::Icon::Display, "Computers"), (Page::Friends, icons::Icon::Users, "Friends"), (Page::Files, icons::Icon::Folder, "Files"), (Page::Settings, icons::Icon::Settings, "Settings")]
                            } else { &[(Page::Computers, icons::Icon::Display, "Computers"), (Page::Settings, icons::Icon::Settings, "Settings")] };
                            if matches!(self.page, Page::Friends | Page::Files) && self.account.user.is_none() { self.page = Page::Computers; }
                            if self.account.take_show_computers() { self.page = Page::Computers; }
                            let chosen = pages.iter().position(|(page, _, _)| *page == self.page
                                || *page == Page::Settings && matches!(self.page, Page::Hosting | Page::ClientSettings)).unwrap_or(0);
                            let items: Vec<(icons::Icon, &str)> = pages.iter().map(|(_, icon, label)| (*icon, *label)).collect();
                            let reserve = if self.account.user.is_some() { 48. } else { 12. } + self.updates.button_width(ui);
                            let counts: Vec<usize> = pages.iter().map(|(page, _, _)| if *page == Page::Friends { self.account.waiting_requests() } else { 0 }).collect();
                            // The smallest window: Updates gives up its words so every tab stays in reach.
                            tight = design::tabs_tight(ui, &items, &counts, chosen, reserve);
                            let reserve = if tight { reserve - self.updates.button_width(ui) + 30. } else { reserve };
                            if let Some(picked) = design::tabs_counted(ui, &items, &counts, chosen, reserve) {
                                self.page = pages[picked].0;
                            }
                        }
                        if self.command.is_none() {
                            // Updates and the account, as on Android.
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                // The account as one round initial; it opens General, where the account is.
                                if let Some(handle) = self.account.user.as_ref().map(|u| u.handle.clone()) {
                                    let avatar = design::avatar(ui, &handle, 30., egui::Sense::click()).on_hover_text(format!("@{handle}"));
                                    if avatar.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                        self.page = Page::Settings;
                                        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("settings-section"), section_index("General")));
                                        self.account.refresh();
                                    }
                                    if !tight { ui.add_space(4.); }
                                }
                                self.updates.button(ui, tight);
                            });
                        } else {
                            ui.label(&self.status);
                            if let Some(error)=self.audio_error.clone() {
                                if ui.button("Retry audio").on_hover_text(error).clicked(){self.open_audio();}
                            }
                            if self.client.audio {
                                ui.menu_button("Audio", |ui| {
                                    if let Some(error) = &self.audio_error { ui.label(error); }
                                    let details = self.audio.as_ref().map(|a| a.details()).filter(|d| !d.is_empty());
                                    if let Some(details) = details {
                                        ui.label(&details);
                                        if ui.button(design::copy_label(ui, "audio-details", "Copy details")).clicked() { design::copy(ui.ctx(), "audio-details", details); }
                                    }
                                    if ui.button("Reopen system output").clicked() { self.open_audio(); ui.close(); }
                                });
                            }
                        }
                        if self.command.is_some() {
                            if ui.button("Disconnect").clicked() {
                                self.capture(ctx, false);
                                self.send(Command::Stop);
                            }
                            if self.displays.len() > 1 {
                                let mut selected = self.display.clone();
                                egui::ComboBox::from_id_salt("display")
                                    .selected_text("Display")
                                    .show_ui(ui, |ui| {
                                        for (id, name) in &self.displays {
                                            ui.selectable_value(&mut selected, id.clone(), name);
                                        }
                                    });
                                if selected != self.display {
                                    self.send(Command::Display(selected.clone()));
                                    self.display = selected;
                                }
                            }
                        }
                    });
                });
        }
        if self.command.is_none() {
            egui::TopBottomPanel::top("brand-line")
                .show_separator_line(false)
                .exact_height(3.)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| design::brand_line(ui));
        }
        if self.command.is_some() && self.managed_stream {
            egui::TopBottomPanel::top("navigation")
                .frame(
                    egui::Frame::new()
                        .fill(design::c().bg)
                        .inner_margin(egui::Margin::symmetric(20, 0)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        // Match Android: Files belongs to Computers; both settings groups stay expanded.
                        let tab = ((ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.).clamp(60., 100.);
                        for (page, label) in [
                            (Page::Computers, "Computers"),
                            (Page::Settings, "Settings"),
                        ] {
                            if page == Page::Hosting && !cfg!(any(windows, target_os = "linux")) {
                                continue;
                            }
                            let selected = self.page == page || page==Page::Settings && matches!(self.page,Page::Hosting|Page::ClientSettings) || page==Page::Computers && self.page==Page::Files;
                            let response = ui.add_sized(
                                [tab, 36.],
                                egui::Button::new(egui::RichText::new(label).size(14.).color(if selected {
                                    design::c().text
                                } else {
                                    design::c().muted
                                }))
                                .frame(false),
                            );
                            if selected {
                                let r = response.rect;
                                ui.painter().line_segment(
                                    [egui::pos2(r.left(), r.bottom()), r.right_bottom()],
                                    egui::Stroke::new(2_f32, design::c().accent),
                                );
                            }
                            if selected {ui.painter().hline(response.rect.x_range(),response.rect.bottom()-1.,egui::Stroke::new(2.,design::c().accent));}
                            if response.clicked() {
                                self.page = page;
                            }
                        }
                    });
                });
        }
        if self.command.is_none() {
            if let Some(note)=self.kick_note.clone() {
                // The same banner as the other notices, fading out as it clears itself.
                egui::TopBottomPanel::top("kick-note")
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(design::c().bg).inner_margin(egui::Margin { left: 20, right: 20, top: 8, bottom: 4 }))
                    .show(ctx,|ui|{
                        let left=if cfg!(feature = "ui-review") {design::NOTICE_SECS} else {design::notice_left(ui,&note)};
                        ui.multiply_opacity((left/design::NOTICE_FADE_SECS).clamp(0.,1.) as f32);
                        design::banner(ui, icons::Icon::Exit, egui::RichText::new(note).size(13.), |ui| {
                            if ui.add(design::pill("OK", false)).clicked() || left<=0. { self.kick_note=None; }
                        });
                    });
            }
            if self.lan_refused {
                egui::TopBottomPanel::top("lan-refused")
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(design::c().bg).inner_margin(egui::Margin { left: 16, right: 16, top: 8, bottom: 4 }))
                    .show(ctx,|ui| design::banner(ui, icons::Icon::Display, egui::RichText::new(LAN_REFUSED).size(13.), |ui| {
                        if ui.add(design::pill("OK", false)).clicked() { self.lan_refused=false; }
                    }));
            }
            if let Some(error)=self.connection_error.clone() {
                // A flat notice under the tabs: the message on the left, its actions on the right.
                egui::TopBottomPanel::top("connection-error")
                    .show_separator_line(false)
                    .frame(egui::Frame::new().fill(design::c().bg).inner_margin(egui::Margin { left: 20, right: 20, top: 8, bottom: 4 }))
                    .show(ctx,|ui|{
                    let frame=egui::Frame::new().fill(design::c().danger_fill).stroke(egui::Stroke::new(1_f32,design::c().danger.gamma_multiply(0.5)))
                        .corner_radius(7).inner_margin(egui::Margin { left: 14, right: 8, top: 8, bottom: 8 });
                    let shown=frame.show(ui,|ui|{
                        ui.set_width(ui.available_width());
                        let friendly=if self.guest_error {None} else {friendly_error(&error)};
                        // Nothing to try again after a pairing that failed with no account to ask.
                        let retry=!self.guest_error && (self.computer.is_some() || self.computer_account.is_some());
                        let actions=if retry {80.+2.*design::CONTROL+28.} else {2.*design::CONTROL+20.};
                        // One block, measured first, so it sits level with the buttons however many lines it takes.
                        let mut job=egui::text::LayoutJob::default();
                        let font=egui::TextStyle::Body.resolve(ui.style());
                        if friendly.is_some() {job.append(&format!("{START_FAILED_TITLE}\n"),0.,egui::TextFormat::simple(font.clone(),design::c().text));}
                        job.append(friendly.unwrap_or(&error),0.,egui::TextFormat::simple(font,design::c().bad));
                        job.wrap.max_width=(ui.available_width()-actions).max(80.);
                        let galley=ui.fonts_mut(|f|f.layout_job(job));
                        ui.horizontal(|ui|{
                            ui.set_min_height(galley.size().y.max(design::CONTROL));
                            ui.add(egui::Label::new(galley));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{
                                if design::icon_button(ui,icons::Icon::Close,"Dismiss").clicked(){self.connection_error=None;}
                                let done=design::copied(ui.ctx(),"error");
                                if design::icon_button(ui,if done {icons::Icon::Check} else {icons::Icon::Clipboard},if done {"Copied"} else {"Copy the error"}).clicked(){design::copy(ui.ctx(),"error",error.clone());}
                                if retry && ui.add(egui::Button::new("Retry").min_size(egui::vec2(80.,design::CONTROL))).clicked() {
                                    self.connection_error=None;
                                    // Pairing never finished: the account asks that computer again.
                                    if self.computer.is_some() {self.start(ctx);} else if self.computer_account.is_some() {self.account.connect_owned(self.client.last_computer.clone());}
                                }
                            });
                        });
                    });
                    // The red edge marks it as a problem without colouring the whole notice.
                    let r=shown.response.rect;
                    ui.painter().rect_filled(egui::Rect::from_min_max(r.min+egui::vec2(1.,6.),egui::pos2(r.left()+4.,r.bottom()-6.)),1.,design::c().bad);
                });
            }
        }

        // SECPAR_REVIEW_SWITCH with a page naming "switching": picks a computer as a click would.
        #[cfg(feature = "ui-review")]
        if self.review_frames == 3 && self.switching.is_none() && std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("switching")) {
            if let Some(next) = self.other_computers().into_iter().next_back() { self.switch_computer(ctx, next); }
        }
        self.host_pointer(ctx);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    // The stream covers the panel, so its colour would only be painted over.
                    .fill(if self.command.is_some() && self.texture.is_some() { Color32::TRANSPARENT } else { design::c().bg })
                    .inner_margin(if self.command.is_none() {
                        egui::Margin::symmetric(20, 16)
                    } else {
                        egui::Margin::same(0)
                    }),
            )
            .show(ctx, |ui| {
                if let Some(texture) = &self.texture {
                    let available = ui.available_size();
                    let size = egui::vec2(self.dimensions[0] as f32, self.dimensions[1] as f32);
                    let scale = (available.x / size.x).min(available.y / size.y);
                    let display = size * scale;
                    let (_, rect) = ui.allocate_space(available);
                    let picture = egui::Rect::from_center_size(rect.center(), display);
                    self.video_rect=Some(picture);self.video_area=Some(rect);self.video_layer=Some(ui.layer_id());
                    let gpu = self.gpu.clone().filter(|_| self.gpu_live);
                    if gpu.as_ref().is_some_and(gpu::covers) {
                        for bar in letterbox::bars(rect, picture) { ui.painter().rect_filled(bar, 0., Color32::BLACK); }
                    } else {
                        ui.painter().rect_filled(rect, 0., Color32::BLACK);
                    }
                    match gpu {
                        Some(handle) => { ui.painter().add(gpu::callback(handle, picture)); }
                        None => {
                            ui.painter().image(
                                texture.id(),
                                picture,
                                egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                                Color32::WHITE,
                            );
                        }
                    }
                    // The host's pointer, painted where it is while this computer's own cursor is
                    // somewhere else (another viewer moving it); over the picture the OS cursor
                    // takes its shape instead (host_pointer).
                    if self.cursor.2 && self.cursor_known && !self.over_picture {
                        let p = picture.min
                            + egui::vec2(self.cursor.0 as f32, self.cursor.1 as f32) * scale;
                        if picture.contains(p) {
                            if let Some(shape) = &self.cursor_shape {
                                let rect = egui::Rect::from_min_size(p - shape.hotspot() * scale, shape.size() * scale);
                                ui.painter().with_clip_rect(picture).image(
                                    shape.texture.id(),
                                    rect,
                                    egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                                    Color32::WHITE,
                                );
                            } else {
                                ui.painter().circle_filled(p, 4., Color32::WHITE);
                                ui.painter().circle_stroke(p, 4., egui::Stroke::new(1_f32, Color32::BLACK));
                            }
                        }
                    }
                } else if self.command.is_none() || self.managed_stream {
                    if self.page == Page::Files {
                        let picks = self.account.picks();
                        let note = self.account.note().to_string();
                        if let Some(files::Action::Owned(id)) = self.files.ui(ui, &picks, &note) {
                            self.account.connect_owned_for_files(id);
                        }
                        if let Some(dir) = self.files.take_save_dir() {
                            self.client.files_dir = dir;
                            self.client.save();
                        }
                    } else if self.page == Page::Friends {
                        self.account.friends_page_ui(ui);
                    } else if matches!(self.page, Page::Settings | Page::ClientSettings | Page::Hosting) {
                        // Sections down the left on a wide window, a segmented strip on a narrow one.
                        let sections = settings_sections();
                        let key = egui::Id::new("settings-section");
                        let first = if self.page == Page::Hosting || std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("host")) { SECTION_HOST }
                            else if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("general")) { section_index("General") } else { 0 };
                        let mut section: usize = ctx.data(|d| d.get_temp(key)).unwrap_or(first).min(sections.len() - 1);
                        let wide = ui.available_width() >= 600.;
                        let mut body = |this: &mut Self, ui: &mut egui::Ui, section: usize| {
                            // Each section keeps its own place: one shared by all opened Host halfway down.
                            let settings_scroll = egui::ScrollArea::vertical().id_salt(("settings-page", section)).auto_shrink([false, false]);
                            // View logs fills the General page with its own scrolling text.
                            if sections[section].1 == "General" && this.logs.viewing() { this.logs.viewer_ui(ui); return; }
                            design::to_window_edge(ui, |ui| design::scroll(ui, settings_scroll, |ui| {
                                ui.set_width(ui.available_width());
                                match sections[section].1 {
                                    "Client" => { design::section_title(ui, "Client", ""); if this.client.ui(ui) { this.options=this.client.options(); this.client.save(); } }
                                    "Host" => { design::section_title(ui, "Host", ""); this.hosting.inline_ui(ui, ctx, &mut this.account) }
                                    // Account, About and Logs on one page (owner's choice, 2026-12-10).
                                    _ => {
                                        design::section_title(ui, "General", "");
                                        this.account.account_ui(ui);
                                        ui.add_space(8.);
                                        if this.client.appearance_ui(ui) { this.client.save(); design::apply(ctx, this.client.look()); }
                                        ui.add_space(8.);
                                        this.updates.about_ui(ui, this.brand.id());
                                        ui.add_space(8.);
                                        if this.logs.ui(ui, &mut this.client.send_session_logs) { this.client.save(); }
                                    }
                                }
                            }));
                        };
                        if wide {
                            ui.horizontal_top(|ui| {
                                ui.allocate_ui_with_layout(egui::vec2(180., ui.available_height()), egui::Layout::top_down(egui::Align::Min), |ui| {
                                    ui.set_width(180.);
                                    if let Some(picked) = design::side_nav(ui, sections, section) { section = picked; }
                                });
                                ui.add_space(14.);
                                let size = ui.available_size();
                                ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| body(self, ui, section));
                            });
                        } else {
                            let labels: Vec<&str> = sections.iter().map(|(_, label)| *label).collect();
                            if let Some(picked) = design::segmented(ui, &labels, section) { section = picked; }
                            ui.add_space(10.);
                            let size = ui.available_size();
                            ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Min), |ui| body(self, ui, section));
                        }
                        ctx.data_mut(|d| d.insert_temp(key, section));
                    } else {
                        // Who is on this computer and who may connect, at a glance under the
                        // computers (owner, 2026-12-18: not buried in Settings). Signed out, the
                        // sign-in form stands alone (owner, 2026-12-19).
                        if self.hosting.available() && self.account.user.is_some() {
                            let max_list_height = (ui.available_height() * 0.45).max(44.);
                            egui::TopBottomPanel::bottom("this-computer-footer")
                                .resizable(false)
                                .show_separator_line(false)
                                .frame(egui::Frame::NONE.inner_margin(egui::Margin { top: 12, ..Default::default() }))
                                .show_inside(ui, |ui| self.footer_ui(ui, max_list_height));
                        }
                        ui.add_space(8.);
                        // Narrow windows keep the Android-style card order and scroll as one list.
                        let page_width = ui.available_width();
                        let shown = design::to_window_edge(ui, |ui| design::scroll(ui, egui::ScrollArea::vertical().id_salt("computers-page").auto_shrink([false, false]), |ui| {
                            // With nothing to scroll the bar leaves its gutter: the page keeps its margin.
                            ui.set_max_width(page_width.min(ui.available_width()));
                            // Someone waiting for an answer comes first.
                            if let Some(note) = crash::take_note() { self.crash_note = Some(note); }
                            if let Some(note) = self.crash_note.clone() {
                                // The same banner and system notice pair as "Logs sent".
                                let expired = design::notice_expired(ui, &note);
                                design::banner(ui, icons::Icon::Check, egui::RichText::new(note).size(13.), |ui| {
                                    if ui.add(design::pill("OK", false)).clicked() || expired { self.crash_note = None; }
                                });
                                ui.add_space(8.);
                            }
                            #[cfg(any(windows, target_os = "linux"))]
                            if let Some(note) = self.viewer_note.clone() {
                                // Paired with the system popup: OK takes both away.
                                // The state first, so a long name cut short still says what happened.
                                let text = format!("{}: {}", note.title, note.body);
                                let expired = !cfg!(feature = "ui-review") && design::notice_expired(ui, &text);
                                design::banner(ui, icons::Icon::Users, egui::RichText::new(text).size(13.), |ui| {
                                    if ui.add(design::pill("OK", false)).clicked() || expired {
                                        alerts::clear(&note.key);
                                        self.viewer_note = None;
                                    }
                                });
                                ui.add_space(8.);
                            }
                            // A device on this network asking to connect, paired with the system popup.
                            for (id, name) in self.hosting.nearby_asks() {
                                let text = format!("{} wants to connect", if name.is_empty() { "A device" } else { name.as_str() });
                                design::banner(ui, icons::Icon::Users, egui::RichText::new(text).size(13.), |ui| {
                                    if ui.add(design::pill("Allow", true)).clicked() { self.hosting.answer_nearby(id.clone(), true); }
                                    if ui.add(design::pill("Deny", false)).clicked() { self.hosting.answer_nearby(id.clone(), false); }
                                });
                                ui.add_space(8.);
                            }
                            let client = &mut self.client;
                            let options = &mut self.options;
                            let mut quality = |ui: &mut egui::Ui| {
                                // One chip with the size and frame rate; it opens the same list as Settings › Client.
                                let label = if ui.available_width() < 170. { client_settings::resolution_label(client.width, client.height).into() } else { client_settings::quality_label(client.width, client.height, client.fps) };
                                // Room on the right for a chevron, so the chip reads as a list and not a label.
                                let chip = ui.add(design::pill(&format!("{label}     "), false).min_size(egui::vec2(0., 30.))).on_hover_text("Stream quality");
                                icons::paint(ui, icons::Icon::ChevronDown, egui::Rect::from_center_size(egui::pos2(chip.rect.right() - 16., chip.rect.center().y), egui::vec2(12., 12.)), design::c().muted);
                                egui::Popup::menu(&chip).show(|ui| {
                                    ui.set_min_width(300.);
                                    let before = (client.width, client.height, client.fps);
                                    client.quality_rows(ui);
                                    if before != (client.width, client.height, client.fps) {
                                        options.width = client.width; options.height = client.height; options.fps = client.fps;
                                        options.max_kbps = client.max_kbps();
                                        client.save();
                                    }
                                });
                            };
                            if self.account.take_nearby() { self.nearby.open = true; }
                            if self.account.user.is_some() { self.nearby.open = false; }
                            if self.nearby.open {
                                self.nearby.own = self.hosting.host_name().map(str::to_owned);
                                match self.nearby.ui(ui, self.command.is_some()) {
                                    Some(nearby::Pick::Saved(computer)) => {
                                        self.computer_account=None;self.owned_connecting=None;
                                        self.nearby_session=Some((computer.id.clone(), true));
                                        self.computer=Some(computer);self.connect(ctx,None);
                                    }
                                    Some(nearby::Pick::Pair(pairing)) => {
                                        self.computer_account=None;self.owned_connecting=None;
                                        self.nearby_session=pairing.pc_id.clone().map(|id| (id, false));
                                        self.computer=None;self.connect(ctx,Some(pairing));
                                    }
                                    None => {}
                                }
                            } else if let Some(id) = self.account.computers_ui(ui, &mut quality) {
                                let name=self.account.computers.iter().find(|c|c.id==id).map(|c|c.name.clone()).unwrap_or_default();
                                self.files.wait_for(&id, &name);
                                self.account.connect_owned_for_files(id);
                                self.page=Page::Files;
                            }
                            // Nothing below may move under the pointer while the sign-in settles.
                            if self.account.restoring { return; }
                        }));
                        #[cfg(feature = "ui-review")]
                        if self.review_frames == 11 {
                            eprintln!("FIT content={:.1} viewport={:.1}", shown.content_size.y, shown.inner_rect.height());
                        }
                        let _ = shown;
                    }
                } else {
                    // As on Android: a spinner, the computer's name and Cancel, so a slow or stuck
                    // connection can be given up without closing the window.
                    let text = connecting_text(self.streamed_name().as_deref());
                    let mut cancel = false;
                    ui.vertical_centered(|ui| {
                        ui.add_space((ui.available_height() / 2. - 70.).max(0.));
                        ui.add(egui::Spinner::new().size(40.).color(design::c().accent));
                        ui.add_space(20.);
                        ui.label(egui::RichText::new(text).size(18.).color(design::c().text));
                        ui.add_space(24.);
                        cancel = ui.add(design::pill("Cancel", false).min_size(egui::vec2(96., design::CONTROL))).clicked();
                    });
                    if cancel {
                        secpar_client::connlog::note("stream","ended","Cancel while connecting",0);
                        self.capture(ctx,false);
                        self.send(Command::Stop);
                    }
                }
            });
        if self.command.is_some() {
            self.stream_menu(ctx);
            self.nearby_asks_overlay(ctx);
            self.files_panel(ctx);
            present::draw_in(ctx, present::STREAM_BEAT);
        }
        // Drives the real window through the fullscreen rules and prints what the OS reports.
        #[cfg(feature = "ui-review")]
        if std::env::var_os("SECPAR_REVIEW_FS").is_some() {
            self.review_frames += 1;
            let report = |label: &str, ctx: &egui::Context, this: &Self| {
                let (outer, inner, full, max) = ctx.input(|i| {
                    let v = i.viewport();
                    (v.outer_rect, v.inner_rect, v.fullscreen, v.maximized)
                });
                eprintln!("FS {label} state_on={} os_fullscreen={full:?} maximized={max:?} stream={} outer={outer:?} inner={inner:?}", this.fs.on, this.stream_active());
            };
            match self.review_frames {
                10 => report("start", ctx, self),
                20 => {
                    if std::env::var_os("SECPAR_REVIEW_FS_OS").is_some() {
                        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
                    } else {
                        self.escape(ctx, keys::Escape::Fullscreen);
                    }
                }
                60 => {
                    report("after fullscreen request", ctx, self);
                    if self.stream_active() {
                        self.escape(ctx, keys::Escape::Fullscreen);
                    }
                }
                100 => report("after leaving", ctx, self),
                110 if self.stream_active() => {
                    // The stream ends while fullscreen.
                    self.escape(ctx, keys::Escape::Fullscreen);
                }
                150 if self.stream_active() => {
                    report("fullscreen again", ctx, self);
                    self.command = None;
                    self.texture = None;
                }
                200 => {
                    report("after stream ended", ctx, self);
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        #[cfg(feature = "ui-review")]
        if let Some(path) = std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO") {
            self.review_frames += 1;
            if self.review_frames >= if std::env::var_os("SECPAR_REVIEW_STREAM").is_some() {150} else {12} && !self.review_shot {
                self.review_shot = true;
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
            }
            for event in ctx.input(|i| i.events.clone()) {
                if let UiEvent::Screenshot { image, .. } = event {
                    let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                    image::save_buffer(
                        &path,
                        &bytes,
                        image.size[0] as u32,
                        image.size[1] as u32,
                        image::ColorType::Rgba8,
                    )
                    .expect("Review screenshot");
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
    fn exit_inner(&mut self) {
        #[cfg(windows)]
        {
            self.hook = None;
        }
        self.files.close();
        for m in self.input.release() {
            self.send(Command::Input(m));
        }
        self.send(Command::Stop);
        // The process ends right after this and would take an unsent goodbye with it.
        if let (true, Some(events)) = (self.command.is_some(), &mut self.events) { window_life::goodbye(events, window_life::GOODBYE); }
        self.command = None;
        self.cancel_switch();
    }
}

#[cfg(test)]
mod video_tests {
    use super::*;
    #[test]
    fn decodes_real_h264_to_the_rgb_texture_format() {
        use openh264::{
            encoder::Encoder,
            formats::{RgbSliceU8, YUVBuffer},
        };
        let rgb: Vec<u8> = (0..128 * 128).flat_map(|_| [40, 200, 20]).collect();
        let source = YUVBuffer::from_rgb_source(RgbSliceU8::new(&rgb, (128, 128)));
        let mut encoder = Encoder::new().unwrap();
        let packet = encoder.encode(&source).unwrap().to_vec();
        let mut decoder = Decoder::new().unwrap();
        let yuv = decoder.decode(&packet).unwrap().unwrap();
        assert_eq!(yuv.dimensions(), (128, 128));
        let mut decoded = vec![0; 128 * 128 * 3];
        yuv.write_rgb8(&mut decoded);
        for (expected, actual) in [40i16, 200, 20].into_iter().zip(decoded[..3].iter()) {
            assert!((expected - *actual as i16).abs() < 16);
        }
    }
}

/// What a stream says while its restarted host is connected to again.
const RESTARTED: &str = "Connection lost. Reconnecting…";
/// Drops commands until the person stops the stream.
async fn stopped(commands: &mut tokio::sync::mpsc::Receiver<session::Command>) {
    while !matches!(commands.recv().await, None | Some(session::Command::Stop)) {}
}

/// Runs a stream and, when the host goes away (restarted for an update, its network blinked),
/// connects again by itself and carries on, so the viewer does not have to press Retry.
/// Gives up after a minute without the host, or at once when the host refused or ended it.
pub(crate) async fn stay_connected(
    first: secpar_client::control::Connected,
    options: session::Options,
    commands: &mut tokio::sync::mpsc::Receiver<session::Command>,
    events: tokio::sync::mpsc::Sender<Event>,
) -> Result<(), String> {
    let mut conn = first;
    // Lets the stream bring its control connection back by itself under a running picture.
    let mut options = options;
    if options.device.is_empty() { options.device = device_name(); }
    loop {
        let computer = conn.computer.clone();
        let started = std::time::Instant::now();
        let ended = session::run_with(conn, options.clone(), commands, events.clone()).await;
        let error = match ended {
            Err(e) if session::host_went_away(&e) && started.elapsed() > std::time::Duration::from_secs(5) => e,
            other => return other,
        };
        secpar_client::connlog::note("reconnect", "client", &format!("host went away: {error}"), 0);
        let gave_up = std::time::Instant::now() + std::time::Duration::from_secs(60);
        // The same system banner as alerts and "Logs sent" (the owner's choice, 2026-12-10).
        tokio::task::spawn_blocking(|| notice("Secpar", "Connection lost. Reconnecting…"));
        conn = loop {
            let _ = events.send(Event::Status(RESTARTED.into())).await;
            if commands.is_closed() { return Ok(()); }
            // What is pressed meanwhile has nowhere to go. Left waiting it filled the queue, and a full
            // queue ends the session.
            let name = device_name();
            let back = tokio::select! {
                back = secpar_client::control::Connected::reconnect(computer.clone(), &name) => back,
                _ = stopped(commands) => return Ok(()),
            };
            match back {
                Ok(c) => { account::save_learned(&c); break c }
                // A host that says this device is no longer paired has ended it on purpose.
                Err(e) if std::time::Instant::now() >= gave_up || session::refused(&e) => return Err(e),
                Err(_) => {
                    // A Stop pressed while waiting ends it here.
                    tokio::select! {
                        _ = stopped(commands) => return Ok(()),
                        _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                    }
                }
            }
        };
        secpar_client::connlog::note("reconnect", "client", "back", 0);
        tokio::task::spawn_blocking(|| notice("Secpar", "Reconnected"));
    }
}

#[cfg(test)]
mod reconnect_tests {
    use super::*;
    #[test]
    fn input_while_reconnecting_never_fills_the_queue() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (tx, mut rx) = tokio::sync::mpsc::channel(4);
            let send = async {
                for _ in 0..100 { tx.send(session::Command::Keyframe).await.unwrap(); }
                tx.send(session::Command::Stop).await.unwrap();
            };
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(send, stopped(&mut rx)) }).await.expect("Stop ends the wait");
        });
    }
}
