//! The microphones and cameras this computer has, by name, for Settings and the stream bar.
//! Asking the system takes a moment, so the lists are kept and refreshed in the background at
//! most every few seconds; a list shows what was found last.
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Found {
    names: Vec<String>,
    asked: Option<Instant>,
    busy: bool,
}

static MICS: Mutex<Found> = Mutex::new(Found { names: Vec::new(), asked: None, busy: false });
static CAMERAS: Mutex<Found> = Mutex::new(Found { names: Vec::new(), asked: None, busy: false });
const FRESH: Duration = Duration::from_secs(5);

fn list(found: &'static Mutex<Found>, ask: fn() -> Vec<String>, ctx: Option<&eframe::egui::Context>) -> Vec<String> {
    let mut f = found.lock().unwrap();
    if !f.busy && f.asked.is_none_or(|t| t.elapsed() > FRESH) {
        f.busy = true;
        let ctx = ctx.cloned();
        std::thread::Builder::new()
            .name("secpar-sources".into())
            .spawn(move || {
                let names = ask();
                let mut f = found.lock().unwrap();
                f.names = names;
                f.asked = Some(Instant::now());
                f.busy = false;
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            })
            .ok();
    }
    f.names.clone()
}

/// Whether the system has answered yet, so an empty list means there are none.
pub fn looked(camera: bool) -> bool {
    (if camera { &CAMERAS } else { &MICS }).lock().unwrap().asked.is_some()
}

/// Microphones by name, as last found.
pub fn microphones(ctx: Option<&eframe::egui::Context>) -> Vec<String> {
    #[cfg(feature = "ui-review")]
    if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() {
        return ["Microphone Array (Realtek(R) Audio)", "Microphone (NVIDIA Broadcast)", "Headset Microphone (Arctis Nova 7 Wireless)", "Microphone (Steam Streaming Microphone)", "CABLE Output (VB-Audio Virtual Cable)"]
            .map(String::from)
            .to_vec();
    }
    list(&MICS, crate::mic::inputs, ctx)
}

/// Cameras by name, as last found.
pub fn cameras(ctx: Option<&eframe::egui::Context>) -> Vec<String> {
    #[cfg(feature = "ui-review")]
    if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() {
        return ["Integrated Camera", "Logi C920 HD Pro Webcam", "OBS Virtual Camera", "Camera (NVIDIA Broadcast)"].map(String::from).to_vec();
    }
    list(&CAMERAS, crate::cam::cameras, ctx)
}

pub const DEFAULT_MIC: &str = "System default";
pub const FIRST_CAMERA: &str = "First camera found";

/// What a choice is called: the device's name, or the system's own pick when none is chosen.
pub fn label(chosen: &str, default: &'static str) -> String {
    if chosen.is_empty() { default.into() } else { chosen.into() }
}
