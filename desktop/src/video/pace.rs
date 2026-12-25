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
/// One waiting picture is the cushion that absorbs the next late one, so it gets a few refreshes
/// to drain on its own, but never more than about 100 ms at 60 Hz: the stream is meant to have no
/// standing delay. (It was 30; with no display clock on Windows, jitter kept a picture waiting
/// so often that one was thrown away every second or two on a laptop on Wi-Fi, 2026-12-19.)
pub const BEHIND_LIMIT: u32 = 6;

pub struct Pacer {
    #[cfg(target_os = "macos")]
    link: Option<mac::Link>,
    #[cfg(windows)]
    clock: Option<win::Clock>,
    last_tick: u64,
    released_at: Option<Instant>,
    /// Refreshes in a row that ended with another picture still waiting.
    behind: u32,
    /// Pictures come faster than the display refreshes, by `came` since `counted`.
    faster: bool,
    came: u32,
    counted: Option<Instant>,
    /// Pictures waiting after the last call.
    left: usize,
}

pub enum Release {
    /// Show the front picture now, after dropping `skip` older ones. `again`: another one waits, ask after this long (None: nothing
    /// waits, or the display link wakes the window itself).
    Now { skip: usize, again: Option<Duration> },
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
            #[cfg(windows)]
            clock: win::Clock::start(),
            last_tick: 0,
            released_at: None,
            behind: 0,
            faster: false, came: 0, counted: None, left: 0,
        })
    }

    pub fn paced_by_display(&self) -> bool {
        #[cfg(target_os = "macos")]
        { self.link.is_some() }
        #[cfg(windows)]
        { self.clock.is_some() }
        #[cfg(not(any(target_os = "macos", windows)))]
        { false }
    }

    fn tick(&mut self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        if let Some(link) = &self.link { return Some(link.ticks()); }
        #[cfg(windows)]
        if let Some(clock) = &mut self.clock { return Some(clock.ticks()); }
        None
    }

    /// The refresh period: measured by the display link, else one stream frame at `fps`.
    fn period(&self, fps: u32) -> Duration {
        #[cfg(target_os = "macos")]
        if let Some(period) = self.link.as_ref().and_then(mac::Link::period) { return period; }
        #[cfg(windows)]
        if let Some(clock) = &self.clock { return clock.period(); }
        Duration::from_secs_f64(1.0 / fps.clamp(24, 240) as f64)
    }

    /// `waiting`: pictures decoded and not yet shown.
    pub fn release(&mut self, waiting: usize, fps: u32) -> Release {
        let now = Instant::now();
        self.count(now, waiting, self.period(fps));
        if waiting == 0 {
            self.behind = 0;
            #[cfg(target_os = "macos")]
            if let Some(link) = &self.link { link.wake(false); }
            return Release::Later(None);
        }
        let fresh_refresh = match self.tick() {
            Some(tick) => tick != self.last_tick,
            // No display clock: a little under a refresh between two pictures.
            None => self.released_at.is_none_or(|at| now.duration_since(at) >= self.period(fps).mul_f32(0.9)),
        };
        if !fresh_refresh {
            #[cfg(target_os = "macos")]
            if let Some(link) = &self.link { link.wake(true); return Release::Later(None); }
            return Release::Later(Some(self.next_refresh(fps, now)));
        }
        if let Some(tick) = self.tick() { self.last_tick = tick; }
        self.released_at = Some(now);
        let skip = self.skip(waiting);
        let left = waiting - 1 - skip;
        #[cfg(target_os = "macos")]
        if let Some(link) = &self.link {
            link.wake(left > 0);
            return Release::Now { skip, again: None };
        }
        Release::Now { skip, again: (left > 0).then(|| self.next_refresh(fps, now)) }
    }

    /// How many older pictures to drop before showing one of `waiting`.
    fn skip(&mut self, waiting: usize) -> usize {
        // Still another picture waiting after this one: the stream is a frame behind the display.
        self.behind = if waiting > 1 { self.behind + 1 } else { 0 };
        let skip = if self.faster { waiting - 1 } else { usize::from(self.behind >= BEHIND_LIMIT) };
        if skip > 0 { self.behind = 0; }
        self.left = waiting - 1 - skip;
        skip
    }

    /// Counts the pictures that come, over a second or so. A display that refreshes less often (90 or
    /// 120 fps on 60 Hz) can't show them all, and going through them in order showed each two or three
    /// pictures late: the newest is shown then. The rate asked for says little: a 120 fps stream of a
    /// 60 fps game has none to spare.
    fn count(&mut self, now: Instant, waiting: usize, refresh: Duration) {
        self.came += waiting.saturating_sub(self.left) as u32;
        self.left = waiting;
        let since = *self.counted.get_or_insert(now);
        let span = now.duration_since(since);
        if span >= Duration::from_secs(1) {
            // Pairs from network jitter shift a few pictures from one second to the next.
            self.faster = self.came as f64 * refresh.as_secs_f64() > span.as_secs_f64() * 1.1;
            (self.came, self.counted) = (0, Some(now));
        }
    }

    /// Time until another picture may be shown, without a display link.
    fn next_refresh(&self, fps: u32, now: Instant) -> Duration {
        // Windows: just after the next refresh starts.
        #[cfg(windows)]
        if let Some(clock) = &self.clock { return clock.until_next() + Duration::from_micros(500); }
        let wait = self.period(fps).mul_f32(0.9).saturating_sub(self.released_at.map_or(Duration::ZERO, |at| now.duration_since(at)));
        wait.max(Duration::from_millis(1))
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

#[cfg(windows)]
mod win {
    //! The display's refresh clock on Windows, from the desktop compositor's timing: the time of the
    //! last vertical blank and the refresh period. The window presents in mailbox mode (present.rs),
    //! so the compositor shows only the newest picture at each refresh. Pacing by a timer of 0.9
    //! refresh, as before, could still put two pictures into one refresh when they arrived near its
    //! edge: one was never shown and the next refresh repeated the other, a doubled frame (a laptop
    //! client, 2026-12-19). Counting real refreshes, as the Mac display link does, keeps one per
    //! refresh.
    use std::time::{Duration, Instant};

    /// DWM_TIMING_INFO (dwmapi.h, packed): only the leading fields are read.
    #[repr(C, packed)]
    struct TimingInfo {
        size: u32,
        rate_refresh: [u32; 2],
        refresh_period: u64,
        rate_compose: [u32; 2],
        vblank: u64,
        refresh: u64,
        rest: [u8; 248],
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmGetCompositionTimingInfo(hwnd: isize, info: *mut TimingInfo) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn QueryPerformanceCounter(count: *mut i64) -> i32;
        fn QueryPerformanceFrequency(freq: *mut i64) -> i32;
    }

    fn qpc() -> u64 {
        let mut now = 0i64;
        // SAFETY: plain out-parameter call.
        unsafe { QueryPerformanceCounter(&mut now) };
        now as u64
    }

    pub struct Clock { freq: u64, period: u64, vblank: u64, refresh: u64, fetched: Instant }

    impl Clock {
        pub fn start() -> Option<Self> {
            let mut freq = 0i64;
            // SAFETY: plain out-parameter call.
            if unsafe { QueryPerformanceFrequency(&mut freq) } == 0 || freq <= 0 { return None; }
            let mut clock = Self { freq: freq as u64, period: 0, vblank: 0, refresh: 0, fetched: Instant::now() };
            if !clock.fetch() {
                eprintln!("video_pacing compositor timing unavailable, pacing by time");
                return None;
            }
            eprintln!("video_pacing display clock from the compositor, {:.2} Hz", clock.freq as f64 / clock.period as f64);
            Some(clock)
        }

        fn fetch(&mut self) -> bool {
            // SAFETY: the struct is zeroed plain data with its size set, as the call requires.
            let mut info: TimingInfo = unsafe { std::mem::zeroed() };
            info.size = std::mem::size_of::<TimingInfo>() as u32;
            if unsafe { DwmGetCompositionTimingInfo(0, &mut info) } != 0 { return false; }
            let (period, vblank, refresh) = (info.refresh_period, info.vblank, info.refresh);
            // A refresh between 24 and 500 Hz, or the reading is no use.
            if period < self.freq / 500 || period > self.freq / 24 { return false; }
            self.period = period;
            self.vblank = vblank;
            self.refresh = refresh;
            self.fetched = Instant::now();
            true
        }

        /// Refreshes counted on the display; read afresh every second (the period and phase drift
        /// slowly, and the window may move to a screen with another refresh rate).
        pub fn ticks(&mut self) -> u64 {
            if self.fetched.elapsed() >= Duration::from_secs(1) { self.fetch(); }
            let now = qpc();
            self.refresh + now.saturating_sub(self.vblank) / self.period
        }

        pub fn period(&self) -> Duration {
            Duration::from_secs_f64(self.period as f64 / self.freq as f64)
        }

        /// Time until the next refresh starts.
        pub fn until_next(&self) -> Duration {
            let into = qpc().saturating_sub(self.vblank) % self.period;
            Duration::from_secs_f64((self.period - into) as f64 / self.freq as f64)
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn timing_info_has_the_size_dwmapi_expects() {
            assert_eq!(std::mem::size_of::<super::TimingInfo>(), 292);
        }
    }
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
        if shared.wake.swap(false, Ordering::AcqRel) { crate::present::draw_once(&shared.ctx); }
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
            #[cfg(windows)]
            clock: None,
            last_tick: 0, released_at: None, behind: 0,
            faster: false, came: 0, counted: None, left: 0,
        }
    }
    #[test]
    fn a_pair_of_pictures_is_shown_on_two_refreshes() {
        let mut pace = pacer();
        // The first asks for a frame for the second itself: nothing else draws one.
        assert!(matches!(pace.release(2, 60), Release::Now { skip: 0, again: Some(_) }));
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
            if let Release::Now { skip: 1, again: None } = pace.release(2, 60) { skipped += 1; }
        }
        assert_eq!(skipped, 2);
        pace.released_at = None;
        assert!(matches!(pace.release(1, 60), Release::Now { skip: 0, again: None }));
    }
    /// What a 60 Hz display shows of pictures that come at `at` (ms): how many are skipped after the
    /// first two seconds, and how many wait at most behind the one shown.
    fn on_60hz(at: &[f64], keep: usize) -> (usize, usize) {
        let (mut pace, start, refresh) = (pacer(), Instant::now(), 1000.0 / 60.0);
        let (mut waiting, mut next, mut skipped, mut most) = (0, 0, 0, 0);
        for n in 1..(at.last().unwrap() / refresh) as usize {
            let now = n as f64 * refresh;
            let settled = now > 2000.0;
            while next < at.len() && at[next] <= now {
                waiting += 1; next += 1;
                if waiting > keep { waiting = keep; if settled { skipped += 1; } }
                pace.count(start + Duration::from_secs_f64(at[next - 1] / 1000.0), waiting, Duration::from_secs_f64(refresh / 1000.0));
            }
            if waiting == 0 { pace.behind = 0; continue; }
            let skip = pace.skip(waiting);
            waiting -= 1 + skip;
            if settled { skipped += skip; most = most.max(waiting); }
        }
        (skipped, most)
    }
    #[test]
    fn a_60_fps_game_in_a_120_fps_stream_loses_nothing_to_jitter() {
        // Every fifth picture misses its refresh and arrives together with the next.
        let at: Vec<f64> = (0..600).map(|n| n as f64 * 1000.0 / 60.0 + if n % 5 == 0 { 20.0 } else { 4.0 }).collect();
        assert_eq!(on_60hz(&at, 3).0, 0);
    }
    #[test]
    fn a_true_120_fps_stream_shows_the_newest_on_60_hz() {
        let at: Vec<f64> = (0..1200).map(|n| n as f64 * 1000.0 / 120.0 + 1.0).collect();
        let (skipped, waiting) = on_60hz(&at, 3);
        assert_eq!(waiting, 0, "nothing older is left for the next refresh");
        assert!(skipped > 400);
    }
}
