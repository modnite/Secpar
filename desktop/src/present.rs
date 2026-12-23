//! How a decoded stream picture reaches the screen.
//!
//! With vsync, a picture decoded just after a refresh waited for the next one before it could be
//! drawn, and the compositor then held it for another: on average a refresh or more on top of the
//! network (8-16 ms at 60 Hz), and a doubled frame whenever the stream and the display drifted.
//! Every desktop now hands a picture over as soon as it is decoded and lets the compositor show the
//! newest one at each refresh, which never tears in a composited window:
//! - Windows draws with Direct3D 12 in mailbox mode (gpu/d3d.rs), not FIFO.
//! - macOS and Wayland draw with OpenGL without a blocking swap.
//! - X11 (perhaps without a compositor) keeps vsync, since it could tear there.
//!
//! Without vsync nothing holds the window to the display's rate, so [`pace`] keeps frames that
//! carry no new picture (menu animations, a busy UI) to at most [`UI_FPS`] a second.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

/// The most frames a second drawn without a new stream picture.
const UI_FPS: u64 = 240;

static NEW_PICTURE: AtomicBool = AtomicBool::new(false);
static LAST_FRAME: Mutex<Option<Instant>> = Mutex::new(None);

/// Applies the presentation above to a window's options (after `gpu::choose_renderer` on Windows).
pub fn low_latency(options: &mut eframe::NativeOptions) {
    #[cfg(target_os = "macos")]
    {
        options.vsync = false;
    }
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty()) {
        options.vsync = false;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = options;
}

/// Asks for one frame. `Context::request_repaint` always draws two ("to give things time to
/// settle"), and during a stream that second one repeated every picture. SECPAR_REDRAW_TWICE=1
/// brings the second frame back, should a driver turn out to need it.
pub fn draw_once(ctx: &eframe::egui::Context) {
    static TWICE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TWICE.get_or_init(|| std::env::var("SECPAR_REDRAW_TWICE").is_ok_and(|v| v == "1")) {
        ctx.request_repaint();
    } else {
        ctx.request_repaint_after(Duration::from_nanos(1));
    }
}

/// Asks for one frame after `wait`. egui takes a predicted frame time (1/60 s) off every delay, so
/// a shorter one meant "now": the stream window redrew without a pause, not every 8 ms.
pub fn draw_in(ctx: &eframe::egui::Context, wait: Duration) {
    let lead = Duration::try_from_secs_f32(ctx.input(|i| i.predicted_dt)).unwrap_or_default();
    ctx.request_repaint_after(wait + lead + Duration::from_nanos(1));
}

/// Pictures, input, the host's messages and controllers wake the stream window themselves. This
/// slow beat is for what has no event: the clipboard, a stopped device, numbers in the bar.
pub const STREAM_BEAT: Duration = Duration::from_millis(100);

/// This frame draws a new stream picture: it is never held back.
pub fn picture_drawn() {
    NEW_PICTURE.store(true, Ordering::Relaxed);
}

/// Called at the end of each update, before the frame is drawn.
pub fn pace() {
    let now = Instant::now();
    let mut last = LAST_FRAME.lock().unwrap();
    if !NEW_PICTURE.swap(false, Ordering::Relaxed) {
        if let Some(wait) = last.and_then(|at| (at + ui_gap()).checked_duration_since(now)) {
            std::thread::sleep(wait);
        }
    }
    *last = Some(Instant::now());
}

fn ui_gap() -> Duration {
    Duration::from_micros(1_000_000 / UI_FPS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Context;

    /// Frames egui draws because of `ask`, run until it goes quiet.
    fn frames(ask: impl Fn(&Context)) -> usize {
        let ctx = Context::default();
        for _ in 0..5 { let _ = ctx.run(Default::default(), |_| {}); }
        assert!(!ctx.has_requested_repaint());
        ask(&ctx);
        let mut n = 0;
        while ctx.has_requested_repaint() && n < 10 { let _ = ctx.run(Default::default(), |_| {}); n += 1; }
        n
    }
    #[test]
    fn a_picture_draws_one_frame_not_two() {
        assert_eq!(frames(|ctx| ctx.request_repaint()), 2);
        assert_eq!(frames(draw_once), 1);
    }
    #[test]
    fn a_short_wait_is_a_wait() {
        let ctx = Context::default();
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        ctx.set_request_repaint_callback(move |info| seen.lock().unwrap().push(info.delay));
        for _ in 0..5 { let _ = ctx.run(Default::default(), |_| {}); }
        asked.lock().unwrap().clear();
        draw_in(&ctx, Duration::from_millis(5));
        let delay = asked.lock().unwrap()[0];
        assert!(delay >= Duration::from_micros(4900) && delay <= Duration::from_micros(5100), "{delay:?}");
    }

    #[test]
    fn ui_frames_are_capped_but_pictures_never_wait() {
        pace();
        let t = Instant::now();
        for _ in 0..5 {
            pace();
        }
        assert!(t.elapsed() >= ui_gap() * 4, "UI-only frames are spaced");
        let t = Instant::now();
        for _ in 0..5 {
            picture_drawn();
            pace();
        }
        assert!(t.elapsed() < ui_gap(), "frames with a new picture are not held");
    }
}
