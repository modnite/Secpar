//! After the graphics card was reset (a driver crash or update) the window can never draw again: its
//! Direct3D 12 device is gone, and eframe keeps the dead one. So the app starts itself again, puts the
//! window where it was and opens the same computer.
use crate::keys::Geometry;
use std::time::{Duration, Instant};

/// A driver that fails again this soon after a restart won't get better by another one.
const AGAIN: Duration = Duration::from_secs(180);

/// What the next start needs to look like this one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Back {
    pub window: Option<Geometry>,
    /// The computer that was streaming, by its account or saved id.
    pub open: Option<String>,
    pub full: bool,
    pub hidden: bool,
}

impl Back {
    fn args(&self) -> Vec<String> {
        let mut args = vec!["--restarted".to_string(), "--after-reset".into()];
        if let Some(Geometry { pos: [x, y], size: [w, h] }) = self.window { args.push(format!("--at={x},{y},{w},{h}")); }
        if let Some(id) = &self.open { args.push(format!("--open={id}")); }
        if self.full { args.push("--full".into()); }
        if self.hidden { args.push("--hidden".into()); }
        args
    }

    /// From this process's arguments; None when it wasn't started after a reset.
    fn parse(args: impl IntoIterator<Item = String>) -> Option<Self> {
        let (mut back, mut after) = (Self::default(), false);
        for arg in args {
            match arg.as_str() {
                "--after-reset" => after = true,
                "--full" => back.full = true,
                "--hidden" => back.hidden = true,
                _ => {
                    if let Some(id) = arg.strip_prefix("--open=") { back.open = Some(id.into()); }
                    if let Some(at) = arg.strip_prefix("--at=") {
                        let n: Vec<f32> = at.split(',').filter_map(|n| n.parse().ok()).filter(|n: &f32| n.is_finite()).collect();
                        if let [x, y, w, h] = n[..] { back.window = Some(Geometry { pos: [x, y], size: [w, h] }); }
                    }
                }
            }
        }
        after.then_some(back)
    }

    pub fn from_args() -> Option<Self> { Self::parse(std::env::args().skip(1)) }
}

/// Whether to start again: not when the last start was already for this, moments ago.
fn worth(restarted: bool, up: Duration) -> bool { !restarted || up >= AGAIN }

#[cfg(windows)]
mod watch {
    use super::*;
    use crate::native_window::NativeWindow;
    use std::sync::{atomic::{AtomicBool, Ordering}, Mutex, OnceLock};

    static LOST: AtomicBool = AtomicBool::new(false);
    static LAST: Mutex<Option<(Back, Option<NativeWindow>)>> = Mutex::new(None);
    static STARTED: OnceLock<Instant> = OnceLock::new();
    static ONCE: AtomicBool = AtomicBool::new(false);

    /// The main window tells now and then how it looks. Only that window starts again.
    pub fn remember(back: Back, window: Option<NativeWindow>) {
        STARTED.get_or_init(Instant::now);
        *LAST.lock().unwrap() = Some((back, window));
    }
    pub fn up() -> Duration { STARTED.get().map_or(Duration::ZERO, Instant::elapsed) }
    pub fn lost() -> bool { LOST.load(Ordering::Relaxed) }

    /// The device is gone. The window gets a moment to say goodbye to the other computer.
    pub fn device_lost(ctx: eframe::egui::Context) {
        if LAST.lock().unwrap().is_none() || LOST.swap(true, Ordering::Relaxed) { return; }
        std::thread::spawn(move || {
            if !worth(Back::from_args().is_some(), up()) {
                crate::notice("Secpar", "The graphics driver keeps stopping. Restart the computer.");
                return;
            }
            ctx.request_repaint();
            std::thread::sleep(Duration::from_secs(2));
            start_again();
        });
    }

    /// Starts the next copy and ends this one.
    pub fn start_again() {
        if !worth(Back::from_args().is_some(), up()) || ONCE.swap(true, Ordering::Relaxed) { return; }
        let (mut back, window) = LAST.lock().unwrap().clone().unwrap_or_default();
        // In the tray or minimized it stays out of the way.
        back.hidden = window.is_some_and(|w| w.away());
        secpar_client::connlog::note("video", "renderer", "graphics card was reset, starting again", 0);
        // The driver needs a moment before a new device works.
        std::thread::sleep(Duration::from_secs(1));
        if std::env::current_exe().is_ok_and(|exe| std::process::Command::new(exe).args(back.args()).spawn().is_ok()) {
            std::process::exit(0);
        }
    }
}
#[cfg(windows)]
pub use watch::{device_lost, lost, remember, start_again, up};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_start_gets_the_same_window_and_computer() {
        let back = Back { window: Some(Geometry { pos: [-1200., 40.5], size: [900., 600.] }), open: Some("ab-12".into()), full: true, hidden: false };
        assert_eq!(Back::parse(back.args()), Some(back));
        assert_eq!(Back::parse(["--restarted".to_string(), "--open=x".into()]), None);
        assert_eq!(Back::parse(["--after-reset".to_string(), "--at=1,2,NaN".into()]), Some(Back::default()));
    }

    #[test]
    fn one_start_every_few_minutes() {
        assert!(worth(false, Duration::ZERO));
        assert!(!worth(true, Duration::from_secs(20)));
        assert!(worth(true, AGAIN));
    }
}
