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
