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
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod gate;
#[cfg(target_os = "macos")]
mod mac;
mod meter;
mod trial;
#[cfg(test)]
mod order;
pub use gate::nanos;
pub use gate::Gate;
use gate::Turn;
pub use meter::swapped;

/// A held picture this long (in refreshes) means the stream runs a frame behind: skip one.
/// One waiting picture is the cushion that absorbs the next late one, so it gets a few refreshes
/// to drain on its own, but never more than about 100 ms at 60 Hz: the stream is meant to have no
/// standing delay. (It was 30; with no display clock on Windows, jitter kept a picture waiting
/// so often that one was thrown away every second or two on a laptop on Wi-Fi, 2026-12-19.)
pub const BEHIND_LIMIT: u32 = 6;

/// Drawing the window at half size (mac_half.rs): whether the stream allows it, and whether it pays.
static MAY_SHRINK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SMALLER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "macos")]
pub fn smaller(possible: bool) -> bool {
    MAY_SHRINK.store(possible, std::sync::atomic::Ordering::Relaxed);
    possible && SMALLER.load(std::sync::atomic::Ordering::Relaxed)
}
#[cfg(target_os = "macos")]
pub use mac::translated;

/// Each picture stays up equally long where the display refreshes twice as often as pictures come.
static EVEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn even_motion(on: bool) { EVEN.store(on, std::sync::atomic::Ordering::Relaxed); }
/// How many refreshes each picture gets then. Only where that comes out even.
fn share(fps: u32, refresh: Duration) -> u64 {
    let refreshes = 1.0 / (fps.max(1) as f64 * refresh.as_secs_f64());
    let whole = refreshes.round();
    if (2.0..=8.0).contains(&whole) && (refreshes - whole).abs() <= 0.02 * whole { whole as u64 } else { 1 }
}

pub struct Pacer {
    /// Counts the display's refreshes (macOS).
    gate: Option<Arc<Gate>>,
    #[cfg(target_os = "macos")]
    _link: mac::Clock,
    #[cfg(windows)]
    clock: Option<win::Clock>,
    last_tick: u64,
    released_at: Option<Instant>,
    /// Refreshes in a row that ended with another picture still waiting.
    behind: u32,
    /// Pictures come faster than the display refreshes, by `came` since `counted`.
    faster: bool,
    even: bool,
    came: u32,
    counted: Option<Instant>,
    /// Pictures waiting after the last call.
    left: usize,
}

#[derive(Debug, PartialEq)]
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
        #[cfg(target_os = "macos")]
        let gate = Arc::new(Gate::default());
        Some(Self {
            #[cfg(target_os = "macos")]
            _link: mac::Clock::start(gate.clone(), ctx.clone()),
            #[cfg(target_os = "macos")]
            gate: Some(gate),
            #[cfg(not(target_os = "macos"))]
            gate: None,
            #[cfg(windows)]
            clock: win::Clock::start(),
            last_tick: 0,
            released_at: None,
            behind: 0,
            faster: false, came: 0, counted: None, left: 0, even: false,
        })
    }

    pub fn paced_by_display(&self) -> bool {
        #[cfg(windows)]
        { self.clock.is_some() }
        #[cfg(not(windows))]
        { self.gate.is_some() }
    }

    /// For the decoder, which asks it whether a new picture needs a frame at once.
    pub fn gate(&self) -> Option<Arc<Gate>> { self.gate.clone() }

    /// What the pacing did since the last call, for the log.
    pub fn report(&self) -> Option<String> {
        let text = meter::report(self.gate.as_ref()?);
        #[cfg(target_os = "macos")]
        let text = format!("{text}, {}, Rosetta {}, at latch {}", crate::gpu::metal::report(), if mac::translated() { "yes" } else { "no" }, if mac::at_latch(self.gate.as_ref()?) { "yes" } else { "no" });
        Some(text)
    }

    fn tick(&mut self) -> Option<u64> {
        #[cfg(windows)]
        if let Some(clock) = &mut self.clock { return Some(clock.ticks()); }
        None
    }

    /// The refresh period: from the display's clock while it runs, else one stream frame at `fps`.
    fn period(&self, fps: u32) -> Duration {
        #[cfg(windows)]
        if let Some(clock) = &self.clock { return clock.period(); }
        if let Some(period) = self.gate.as_ref().and_then(|gate| gate.refresh(nanos(Instant::now()))) { return Duration::from_nanos(period); }
        Duration::from_secs_f64(1.0 / fps.clamp(24, 240) as f64)
    }

    /// `waiting`: pictures decoded and not yet shown. Called with their queue locked.
    pub fn release(&mut self, waiting: usize, fps: u32) -> Release {
        self.even = EVEN.load(std::sync::atomic::Ordering::Relaxed);
        self.release_at(waiting, fps, Instant::now())
    }

    fn release_at(&mut self, waiting: usize, fps: u32, now: Instant) -> Release {
        self.count(now, waiting, self.period(fps));
        if waiting == 0 {
            self.behind = 0;
            if let Some(gate) = &self.gate { gate.idle(); }
            return Release::Later(None);
        }
        if let Some(gate) = &self.gate {
            gate.every(if self.even && !self.faster { share(fps, self.period(fps)) } else { 1 });
        }
        let turn = self.gate.as_ref().map(|gate| gate.turn(nanos(now)));
        let fresh_refresh = match turn {
            Some(Turn::Open) => true,
            Some(Turn::Held) => return Release::Later(None),
            _ => match self.tick() {
                Some(tick) => std::mem::replace(&mut self.last_tick, tick) != tick,
                // No display clock: a little under a refresh between two pictures.
                None => self.released_at.is_none_or(|at| now.saturating_duration_since(at) >= self.period(fps).mul_f32(0.9)),
            },
        };
        if !fresh_refresh { return Release::Later(Some(self.next_refresh(fps, now))); }
        self.released_at = Some(now);
        let skip = self.skip(waiting);
        let left = waiting - 1 - skip;
        if let Some(gate) = &self.gate {
            let timed = turn != Some(Turn::Open);
            meter::taken(gate, fps, timed, gate.released(left > 0));
            if !timed { return Release::Now { skip, again: None }; }
        }
        Release::Now { skip, again: (left > 0).then(|| self.next_refresh(fps, now)) }
    }

    /// How many of the `waiting` pictures to drop before the one shown now. The one place that
    /// decides it, for every kind of clock.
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

#[cfg(test)]
mod tests;
