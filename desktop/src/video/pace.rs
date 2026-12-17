//! One new picture per display refresh where the window presents without waiting for vsync
//! (macOS, Wayland and Windows on Direct3D 12, see present.rs).
//!
//! Presenting a picture the moment it is decoded is right for one picture, but network jitter
//! delivers pairs: two pictures a few milliseconds apart. Both were drawn inside the same refresh,
//! the compositor showed only the second, and the next refresh had nothing new: one picture lost
//! and one repeated, many times a second. That is the Mac stutter (2026-12-16: a 2019 Intel
//! MacBook Pro and an M4 Max Mac Studio, while Windows clients, whose vsync swap waits, were
//! smooth). Now the second picture of a pair waits for the next refresh. A picture is never held
//! longer than that, and a standing backlog is trimmed so latency cannot creep up.
use eframe::egui::Context;
use std::time::{Duration, Instant};

/// A held picture this long (in refreshes) means the stream runs a frame behind: skip one.
const BEHIND_LIMIT: u32 = 30;

pub struct Pacer {
    #[cfg(target_os = "macos")]
    link: Option<mac::Link>,
    last_tick: u64,
    released_at: Option<Instant>,
    /// Refreshes in a row that ended with another picture still waiting.
    behind: u32,
}

pub enum Release {
    /// Show the front picture now.
    Now { skip_one: bool },
    /// Keep it: a picture was already shown this refresh. Ask again after this long (None: the
    /// display link wakes the window itself).
    Later(Option<Duration>),
}

impl Pacer {
    /// None where the swap already waits for vsync (X11, Windows on OpenGL): nothing to pace.
    pub fn new(ctx: &Context) -> Option<Self> {
        if !needed() { return None; }
        let _ = ctx;
        Some(Self {
            #[cfg(target_os = "macos")]
            link: mac::Link::start(ctx.clone()),
            last_tick: 0,
            released_at: None,
            behind: 0,
        })
    }

    pub fn paced_by_display(&self) -> bool {
        #[cfg(target_os = "macos")]
        { self.link.is_some() }
        #[cfg(not(target_os = "macos"))]
        { false }
    }

    fn tick(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        if let Some(link) = &self.link { return Some(link.ticks()); }
        None
    }

    /// The refresh period: measured by the display link, else one stream frame at `fps`.
    fn period(&self, fps: u32) -> Duration {
        #[cfg(target_os = "macos")]
        if let Some(period) = self.link.as_ref().and_then(mac::Link::period) { return period; }
        Duration::from_secs_f64(1.0 / fps.clamp(24, 240) as f64)
    }

    /// `waiting`: pictures decoded and not yet shown.
    pub fn release(&mut self, waiting: usize, fps: u32) -> Release {
        if waiting == 0 {
            self.behind = 0;
            #[cfg(target_os = "macos")]
            if let Some(link) = &self.link { link.wake(false); }
            return Release::Later(None);
        }
        let now = Instant::now();
        let fresh_refresh = match self.tick() {
            Some(tick) => tick != self.last_tick,
            // No display clock: a little under a refresh between two pictures.
            None => self.released_at.is_none_or(|at| now.duration_since(at) >= self.period(fps).mul_f32(0.9)),
        };
        if !fresh_refresh {
            #[cfg(target_os = "macos")]
            if let Some(link) = &self.link { link.wake(true); return Release::Later(None); }
            let wait = self.period(fps).mul_f32(0.9).saturating_sub(self.released_at.map_or(Duration::ZERO, |at| now.duration_since(at)));
            return Release::Later(Some(wait.max(Duration::from_millis(1))));
        }
        if let Some(tick) = self.tick() { self.last_tick = tick; }
        self.released_at = Some(now);
        // Still another picture waiting after this one: the stream is a frame behind the display.
        self.behind = if waiting > 1 { self.behind + 1 } else { 0 };
        let skip_one = self.behind >= BEHIND_LIMIT;
        if skip_one { self.behind = 0; }
        #[cfg(target_os = "macos")]
        if let Some(link) = &self.link { link.wake(waiting > 1 && !skip_one); }
        Release::Now { skip_one }
    }
}

fn needed() -> bool {
    if std::env::var("SECPAR_NO_PACING").is_ok_and(|v| v == "1") { return false; }
    #[cfg(target_os = "macos")]
    { true }
    #[cfg(target_os = "linux")]
    { std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty()) }
    // Direct3D 12 presents in mailbox mode (present.rs); the OpenGL fallback keeps its vsync swap.
    #[cfg(windows)]
    { crate::gpu::direct3d() }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    { false }
}

#[cfg(target_os = "macos")]
mod mac {
    //! CVDisplayLink: a callback at every refresh of the display, on its own thread.
    use eframe::egui::Context;
    use std::ffi::c_void;
    use std::sync::{atomic::{AtomicBool, AtomicU64, Ordering}, Arc};
    use std::time::Duration;

    type CVDisplayLinkRef = *mut c_void;
    type Callback = extern "C" fn(CVDisplayLinkRef, *const c_void, *const c_void, u64, *mut u64, *mut c_void) -> i32;
    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        fn CVDisplayLinkCreateWithActiveCGDisplays(out: *mut CVDisplayLinkRef) -> i32;
        fn CVDisplayLinkSetOutputCallback(link: CVDisplayLinkRef, callback: Callback, user: *mut c_void) -> i32;
        fn CVDisplayLinkStart(link: CVDisplayLinkRef) -> i32;
        fn CVDisplayLinkStop(link: CVDisplayLinkRef) -> i32;
        fn CVDisplayLinkRelease(link: CVDisplayLinkRef);
        fn CVDisplayLinkGetActualOutputVideoRefreshPeriod(link: CVDisplayLinkRef) -> f64;
    }

    struct Shared { ticks: AtomicU64, wake: AtomicBool, ctx: Context }

    extern "C" fn on_refresh(_: CVDisplayLinkRef, _: *const c_void, _: *const c_void, _: u64, _: *mut u64, user: *mut c_void) -> i32 {
        // SAFETY: `user` is the Arc<Shared> leaked in `start`, reclaimed only after the link stops.
        let shared = unsafe { &*(user as *const Shared) };
        shared.ticks.fetch_add(1, Ordering::Release);
        if shared.wake.swap(false, Ordering::AcqRel) { shared.ctx.request_repaint(); }
        0
    }

    pub struct Link { link: CVDisplayLinkRef, shared: *const Shared }
    // SAFETY: CVDisplayLink is thread safe; Shared is Sync.
    unsafe impl Send for Link {}
    unsafe impl Sync for Link {}

    impl Link {
        pub fn start(ctx: Context) -> Option<Self> {
            let shared = Arc::into_raw(Arc::new(Shared { ticks: AtomicU64::new(1), wake: AtomicBool::new(false), ctx }));
            unsafe {
                let mut link = std::ptr::null_mut();
                if CVDisplayLinkCreateWithActiveCGDisplays(&mut link) != 0 || link.is_null() {
                    drop(Arc::from_raw(shared));
                    eprintln!("video_pacing display link unavailable, pacing by time");
                    return None;
                }
                if CVDisplayLinkSetOutputCallback(link, on_refresh, shared as *mut c_void) != 0 || CVDisplayLinkStart(link) != 0 {
                    CVDisplayLinkRelease(link);
                    drop(Arc::from_raw(shared));
                    eprintln!("video_pacing display link would not start, pacing by time");
                    return None;
                }
                Some(Self { link, shared })
            }
        }
        fn shared(&self) -> &Shared { unsafe { &*self.shared } }
        pub fn ticks(&self) -> u64 { self.shared().ticks.load(Ordering::Acquire) }
        /// Ask the next refresh to draw the window (a picture is waiting for it).
        pub fn wake(&self, on: bool) { self.shared().wake.store(on, Ordering::Release); }
        pub fn period(&self) -> Option<Duration> {
            let seconds = unsafe { CVDisplayLinkGetActualOutputVideoRefreshPeriod(self.link) };
            (seconds > 0.001 && seconds < 0.1).then(|| Duration::from_secs_f64(seconds))
        }
    }
    impl Drop for Link {
        fn drop(&mut self) {
            unsafe {
                // Stop waits for a callback in progress, so `shared` is free to go afterwards.
                CVDisplayLinkStop(self.link);
                CVDisplayLinkRelease(self.link);
                drop(Arc::from_raw(self.shared));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pacer() -> Pacer {
        Pacer {
            #[cfg(target_os = "macos")]
            link: None,
            last_tick: 0, released_at: None, behind: 0,
        }
    }
    #[test]
    fn a_pair_of_pictures_is_shown_on_two_refreshes() {
        let mut pace = pacer();
        assert!(matches!(pace.release(2, 60), Release::Now { skip_one: false }));
        // The second of the pair, a moment later: held for the next refresh.
        match pace.release(1, 60) { Release::Later(Some(wait)) => assert!(wait <= Duration::from_millis(15)), _ => panic!("shown twice in one refresh") }
        std::thread::sleep(Duration::from_millis(16));
        assert!(matches!(pace.release(1, 60), Release::Now { .. }));
    }
    #[test]
    fn a_standing_backlog_is_trimmed() {
        let mut pace = pacer();
        let mut skipped = 0;
        for _ in 0..(BEHIND_LIMIT * 2) {
            pace.released_at = None;
            if let Release::Now { skip_one: true } = pace.release(2, 60) { skipped += 1; }
        }
        assert_eq!(skipped, 2);
        pace.released_at = None;
        assert!(matches!(pace.release(1, 60), Release::Now { skip_one: false }));
    }
}
