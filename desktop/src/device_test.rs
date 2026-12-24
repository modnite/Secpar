//! Settings, Client: the chosen microphone's level and the chosen camera's picture, on this
//! computer only. Nothing opens before Test is clicked, and it closes by itself once the page is
//! no longer drawn.
use crate::{cam, design, mic};
use eframe::egui;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The page was not drawn for this long: it was left, or the window is hidden.
const LEFT: Duration = Duration::from_millis(1500);
/// A microphone that gives nothing for this long is told as silent.
const QUIET: Duration = Duration::from_secs(4);
const PICTURE: [usize; 2] = [480, 270];

struct Running {
    /// What is tested; another choice starts over.
    what: String,
    seen: Instant,
    stop: bool,
    problem: Option<String>,
    /// Counted up with each picture.
    picture: Option<(u64, egui::ColorImage)>,
    shown: Option<(u64, egui::TextureHandle)>,
    level: f32,
    heard: Instant,
}
impl Running {
    fn new(what: String) -> Arc<Mutex<Running>> {
        let now = Instant::now();
        Arc::new(Mutex::new(Running { what, seen: now, stop: false, problem: None, picture: None, shown: None, level: 0., heard: now }))
    }
}
type Slot = Mutex<Option<Arc<Mutex<Running>>>>;
static MIC: Slot = Mutex::new(None);
static CAM: Slot = Mutex::new(None);

enum Device {
    Mic(mic::Capture),
    Cam(cam::Capture),
}
impl Device {
    fn problem(&self) -> Option<String> {
        match self {
            Device::Mic(d) => d.problem(),
            Device::Cam(d) => d.problem(),
        }
    }
}

/// Holds the device open until the test ends.
fn watch(running: Arc<Mutex<Running>>, device: Device, mut packets: mpsc::Receiver<(u32, Vec<u8>)>) {
    let _ = std::thread::Builder::new().name("secpar-device-test".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_millis(20));
        let mut newest = None;
        while let Ok((_, packet)) = packets.try_recv() {
            newest = Some(packet);
        }
        let picture = newest.filter(|_| matches!(device, Device::Cam(_))).and_then(|p| small(p.get(8..)?));
        let mut running = running.lock().unwrap();
        if let Some(picture) = picture {
            running.picture = Some((running.picture.as_ref().map_or(1, |(n, _)| n + 1), picture));
        }
        running.problem = device.problem();
        if running.stop || running.problem.is_some() || running.seen.elapsed() > LEFT {
            running.stop = true;
            return;
        }
    });
}

/// The picture that is sent, small enough to look at.
fn small(jpeg: &[u8]) -> Option<egui::ColorImage> {
    let picture = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?;
    let picture = picture.thumbnail_exact(PICTURE[0] as u32, PICTURE[1] as u32).to_rgb8();
    Some(egui::ColorImage::from_rgb(PICTURE, picture.as_raw()))
}

/// The Test button beside a device's name.
pub fn button(ui: &mut egui::Ui, camera: bool, source: &str, cleaning: mic::Cleaning) {
    let mut slot = if camera { &CAM } else { &MIC }.lock().unwrap();
    let what = if camera { source.to_string() } else { format!("{source}\n{cleaning:?}") };
    // Closed because the page was left: starting with it again would open the camera unasked.
    if slot.as_ref().is_some_and(|r| { let r = r.lock().unwrap(); r.stop && r.problem.is_none() }) {
        *slot = None;
    }
    // After a problem the button tries again.
    let on = slot.as_ref().is_some_and(|r| r.lock().unwrap().problem.is_none());
    let clicked = ui.button(if on { "Stop" } else { "Test" }).clicked();
    let changed = slot.as_ref().is_some_and(|r| r.lock().unwrap().what != what);
    if clicked || changed {
        if let Some(old) = slot.take() {
            old.lock().unwrap().stop = true;
        }
    }
    if (clicked && !on) || changed {
        let running = Running::new(what);
        *slot = Some(running.clone());
        #[cfg(feature = "ui-review")]
        if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() {
            return;
        }
        if camera {
            let (feed, packets) = mpsc::channel(2);
            watch(running, Device::Cam(cam::Capture::start(feed, source.into())), packets);
        } else {
            let (feed, packets) = mpsc::channel(8);
            watch(running, Device::Mic(mic::Capture::start(feed, source.into(), cleaning)), packets);
        }
    }
}

/// Under the device's row while it is tested: the level or the picture, or why there is none.
pub fn result(ui: &mut egui::Ui, camera: bool) {
    #[cfg(feature = "ui-review")]
    review(ui.ctx(), camera);
    let slot = if camera { &CAM } else { &MIC }.lock().unwrap();
    let Some(running) = slot.as_ref() else { return };
    let mut running = running.lock().unwrap();
    let running = &mut *running;
    running.seen = Instant::now();
    if let Some(problem) = &running.problem {
        ui.add(egui::Label::new(egui::RichText::new(problem).size(12.).color(design::c().muted)).wrap());
        ui.add_space(4.);
        return;
    }
    ui.ctx().request_repaint_after(Duration::from_millis(33));
    if camera {
        if let Some((number, picture)) = running.picture.as_mut().filter(|(n, _)| running.shown.as_ref().is_none_or(|(s, _)| s != n)) {
            let picture = std::mem::take(picture);
            match &mut running.shown {
                Some((shown, texture)) => {
                    texture.set(picture, egui::TextureOptions::LINEAR);
                    *shown = *number;
                }
                None => running.shown = Some((*number, ui.ctx().load_texture("camera test", picture, egui::TextureOptions::LINEAR))),
            }
        }
        let width = ui.available_width().min(320.);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, width * 9. / 16.), egui::Sense::hover());
            ui.painter().rect_filled(rect, 8, design::c().bg);
            match &running.shown {
                Some((_, texture)) => egui::Image::new((texture.id(), rect.size())).corner_radius(8).paint_at(ui, rect),
                None => egui::Spinner::new().size(20.).color(design::c().muted).paint_at(ui, egui::Rect::from_center_size(rect.center(), egui::vec2(20., 20.))),
            }
        });
        ui.add_space(6.);
    } else {
        let now = mic::level();
        #[cfg(feature = "ui-review")]
        let now = review_level().unwrap_or(now);
        // -60 dB to full.
        let bar = ((20. * now.max(1e-6).log10() + 60.) / 60.).clamp(0., 1.);
        if bar > 0. {
            running.heard = Instant::now();
        }
        running.level = bar.max(running.level - ui.input(|i| i.stable_dt).min(0.1) * 1.5);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.), egui::Sense::hover());
        ui.painter().rect_filled(rect, 3, design::c().bg);
        if running.level > 0.01 {
            let filled = egui::Rect::from_min_size(rect.min, egui::vec2((rect.width() * running.level).max(6.), 6.));
            ui.painter().rect_filled(filled, 3, design::c().accent);
        }
        ui.add_space(4.);
        if running.heard.elapsed() > QUIET {
            ui.label(egui::RichText::new("No sound from this microphone").size(12.).color(design::c().muted));
            ui.add_space(4.);
        }
    }
}

/// Layout review: SECPAR_REVIEW_DEVICE_TEST=on|wait|quiet|error shows both tests without a device.
#[cfg(feature = "ui-review")]
fn review_state() -> Option<String> {
    std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO")?;
    std::env::var("SECPAR_REVIEW_DEVICE_TEST").ok()
}
#[cfg(feature = "ui-review")]
fn review_level() -> Option<f32> {
    Some(if review_state()? == "on" { 0.12 } else { 0. })
}
#[cfg(feature = "ui-review")]
fn review(_: &egui::Context, camera: bool) {
    let Some(state) = review_state() else { return };
    let mut slot = if camera { &CAM } else { &MIC }.lock().unwrap();
    if slot.is_some() {
        return;
    }
    let running = Running::new(if camera { String::new() } else { format!("\n{:?}", mic::Cleaning::default()) });
    {
        let mut r = running.lock().unwrap();
        match state.as_str() {
            "on" => {
                let pixels = (0..PICTURE[0] * PICTURE[1]).map(|i| egui::Color32::from_rgb((i % PICTURE[0] / 3) as u8, (i / PICTURE[0] / 2 + 60) as u8, 120)).collect();
                r.picture = Some((1, egui::ColorImage::new(PICTURE, pixels)));
            }
            "quiet" => r.heard = Instant::now().checked_sub(QUIET * 2).unwrap_or(r.heard),
            "error" => r.problem = Some(if camera { "OBS Virtual Camera is not started" } else { "No microphone found on this device" }.into()),
            _ => {}
        }
    }
    *slot = Some(running);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_ends_when_the_page_is_left() {
        let running = Running::new(String::new());
        // Nothing is there to open; the problem ends it too, so look at the reason.
        let (feed, packets) = mpsc::channel(2);
        watch(running.clone(), Device::Cam(cam::Capture::start(feed, "no such camera".into())), packets);
        let start = Instant::now();
        while !running.lock().unwrap().stop {
            assert!(start.elapsed() < Duration::from_secs(20), "still open");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(running.lock().unwrap().problem.as_ref().is_none_or(|p| !p.is_empty()));
    }

    #[test]
    fn the_sent_picture_is_shown_small() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&image::RgbImage::from_pixel(1280, 720, image::Rgb([200, 40, 40]))).unwrap();
        let picture = small(&jpeg).unwrap();
        assert_eq!(picture.size, PICTURE);
        assert!(picture.pixels[1000].r() > 180);
        assert!(small(b"nothing").is_none());
    }
}
