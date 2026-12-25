//! CVDisplayLink: a callback at every refresh of the window's display, on its own thread.
//!
//! One helper thread owns the link: it makes it, follows the window to another display, makes a new
//! one when it stops, and stops it at the end. CVDisplayLinkStop can hang while displays change, so
//! the window's thread never calls it.
use super::gate::{display_of, latch_in, latch_wait, nanos, Act, Area, Gate, Watch};
use eframe::egui::Context;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

type CVDisplayLinkRef = *mut c_void;
type Callback = extern "C" fn(CVDisplayLinkRef, *const TimeStamp, *const TimeStamp, u64, *mut u64, *mut c_void) -> i32;

/// CVTimeStamp up to the fields used here.
#[repr(C)]
struct TimeStamp {
    version: u32,
    video_time_scale: i32,
    video_time: i64,
    host_time: u64,
    rate_scalar: f64,
    video_refresh_period: i64,
    smpte_time: [u32; 6],
    flags: u64,
    reserved: u64,
}
const HOST_TIME_VALID: u64 = 1 << 1;
const REFRESH_PERIOD_VALID: u64 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGRect { x: f64, y: f64, width: f64, height: f64 }

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVDisplayLinkCreateWithCGDisplay(display: u32, out: *mut CVDisplayLinkRef) -> i32;
    fn CVDisplayLinkGetCurrentCGDisplay(link: CVDisplayLinkRef) -> u32;
    fn CVDisplayLinkSetOutputCallback(link: CVDisplayLinkRef, callback: Callback, user: *mut c_void) -> i32;
    fn CVDisplayLinkStart(link: CVDisplayLinkRef) -> i32;
    fn CVDisplayLinkStop(link: CVDisplayLinkRef) -> i32;
    fn CVDisplayLinkRelease(link: CVDisplayLinkRef);
    fn CVDisplayLinkGetActualOutputVideoRefreshPeriod(link: CVDisplayLinkRef) -> f64;
    fn CVGetCurrentHostTime() -> u64;
    fn CVGetHostClockFrequency() -> f64;
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}
extern "C" {
    fn sysctlbyname(name: *const c_char, old: *mut c_void, old_len: *mut usize, new: *mut c_void, new_len: usize) -> i32;
}

/// Whether this is the Intel build running on Apple Silicon.
pub fn translated() -> bool {
    let (mut on, mut len) = (0i32, std::mem::size_of::<i32>());
    // SAFETY: the name is a C string and the value an int; it is absent on Intel Macs.
    unsafe { sysctlbyname(c"sysctl.proc_translated".as_ptr(), (&mut on as *mut i32).cast(), &mut len, std::ptr::null_mut(), 0) == 0 && on == 1 }
}

/// SECPAR_PACE_AT_LATCH: 1 always and 0 never releases at the latch. Otherwise the pacing finds out.
fn forced() -> Option<bool> {
    static FORCED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *FORCED.get_or_init(|| match std::env::var("SECPAR_PACE_AT_LATCH").as_deref() { Ok("1") => Some(true), Ok("0") => Some(false), _ => None })
}
pub fn at_latch(gate: &Gate) -> bool { forced().unwrap_or_else(|| gate.at_latch.load(Ordering::Relaxed)) }

/// What one link's callback works with. A link that was replaced may still call once more.
struct Beat { gate: Arc<Gate>, ctx: Context, alive: AtomicBool, host_hz: f64 }

extern "C" fn on_refresh(_: CVDisplayLinkRef, _: *const TimeStamp, output: *const TimeStamp, _: u64, _: *mut u64, user: *mut c_void) -> i32 {
    // SAFETY: `user` is the Arc<Beat> leaked in `Link::start`, given back only after the link stops.
    // Core Video's time stamps are valid during the callback.
    let (beat, output) = unsafe { (&*(user as *const Beat), output.as_ref()) };
    if !beat.alive.load(Ordering::SeqCst) { return 0; }
    if let Some(o) = output.filter(|o| o.flags & HOST_TIME_VALID != 0 && o.flags & REFRESH_PERIOD_VALID != 0 && o.video_time_scale > 0 && o.video_refresh_period > 0) {
        let period = (o.video_refresh_period as f64 / o.video_time_scale as f64 * 1e9) as i64;
        // SAFETY: a plain clock read.
        let until_output = ((o.host_time as i64).wrapping_sub(unsafe { CVGetCurrentHostTime() } as i64) as f64 / beat.host_hz * 1e9) as i64;
        let latch = latch_in(until_output, period);
        beat.gate.timing((nanos(Instant::now()) as i64 + latch).max(0) as u64, period as u64);
        if at_latch(&beat.gate) {
            std::thread::sleep(Duration::from_nanos(latch_wait(latch, period)));
            if !beat.alive.load(Ordering::SeqCst) { return 0; }
        }
    }
    if beat.gate.tick(nanos(Instant::now())) { crate::present::draw_once(&beat.ctx); }
    0
}

struct Link { link: CVDisplayLinkRef, beat: *const Beat, display: u32 }
// SAFETY: CVDisplayLink may be used from any thread, and Beat is Sync.
unsafe impl Send for Link {}

impl Link {
    fn start(display: u32, gate: &Arc<Gate>, ctx: &Context) -> Option<Self> {
        let beat = Beat { gate: gate.clone(), ctx: ctx.clone(), alive: AtomicBool::new(true), host_hz: unsafe { CVGetHostClockFrequency() } };
        // SAFETY: plain Core Video calls; `beat` outlives the link (see `stop`).
        unsafe {
            let mut link = std::ptr::null_mut();
            if CVDisplayLinkCreateWithCGDisplay(display, &mut link) != 0 || link.is_null() { return None; }
            // A half-made link says it has no display and would crash later (Chromium, Firefox).
            if CVDisplayLinkGetCurrentCGDisplay(link) == 0 { CVDisplayLinkRelease(link); return None; }
            let beat = Arc::into_raw(Arc::new(beat));
            if CVDisplayLinkSetOutputCallback(link, on_refresh, beat as *mut c_void) != 0 || CVDisplayLinkStart(link) != 0 {
                CVDisplayLinkRelease(link);
                drop(Arc::from_raw(beat));
                return None;
            }
            Some(Self { link, beat, display })
        }
    }
    fn period(&self) -> u64 {
        // SAFETY: the link is alive.
        let seconds = unsafe { CVDisplayLinkGetActualOutputVideoRefreshPeriod(self.link) };
        if seconds > 0.001 && seconds < 0.1 { (seconds * 1e9) as u64 } else { 0 }
    }
    /// The link counts no more from here on.
    fn retire(&self) {
        // SAFETY: `beat` is given back only in `stop`.
        unsafe { &*self.beat }.alive.store(false, Ordering::SeqCst);
    }
    /// May hang, so never on the window's thread.
    fn stop(self) {
        self.retire();
        // SAFETY: stop waits for a callback in progress, so `beat` is free to go afterwards.
        unsafe {
            CVDisplayLinkStop(self.link);
            CVDisplayLinkRelease(self.link);
            drop(Arc::from_raw(self.beat));
        }
    }
}

fn displays() -> Vec<(u32, Area)> {
    let (mut ids, mut count) = ([0u32; 16], 0u32);
    // SAFETY: room for 16 displays is passed as such.
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) } != 0 { return Vec::new(); }
    ids[..(count as usize).min(ids.len())].iter().map(|&id| {
        // SAFETY: a plain query.
        let b = unsafe { CGDisplayBounds(id) };
        (id, [b.x, b.y, b.width, b.height])
    }).collect()
}

/// The display the window is on, else the one it was on, else the main one.
fn wanted(ctx: &Context, bound: Option<u32>) -> u32 {
    let displays = displays();
    // Points of the whole desktop with the origin at the top left, as CGDisplayBounds has them.
    let zoom = ctx.zoom_factor() as f64;
    let window = ctx.input(|i| i.viewport().outer_rect).map(|r| [r.left(), r.top(), r.width(), r.height()].map(|n| n as f64 * zoom));
    window.and_then(|w| display_of(w, &displays))
        .or(bound.filter(|b| displays.iter().any(|(id, _)| id == b)))
        // SAFETY: a plain query.
        .unwrap_or_else(|| unsafe { CGMainDisplayID() })
}

/// Keeps a display link running for as long as this is held.
pub struct Clock { _stop: mpsc::Sender<()> }

impl Clock {
    #[cfg(test)]
    pub fn none() -> Self { Self { _stop: mpsc::channel().0 } }
    pub fn start(gate: Arc<Gate>, ctx: Context) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let run = move || {
            let mut link: Option<Link> = None;
            let mut watch = Watch::default();
            loop {
                let bound = link.as_ref().map(|l| l.display);
                let now = nanos(Instant::now());
                let act = watch.check(bound, wanted(&ctx, bound), gate.stopped(now), now);
                if let Act::Rebind(display) | Act::Recreate(display) = act {
                    let first = link.is_none() && gate.display.load(Ordering::Relaxed) == 0;
                    if let Some(old) = link.take() {
                        old.retire();
                        // On a thread of its own: if the stop hangs, the new link still starts.
                        let _ = std::thread::Builder::new().name("display-link-stop".into()).spawn(move || old.stop());
                    }
                    link = Link::start(display, &gate, &ctx);
                    if gate.display.load(Ordering::Relaxed) != display { gate.meter.lock().unwrap().other_display(); }
                    if link.is_some() { gate.display.store(display, Ordering::Relaxed); }
                    if !first { if matches!(act, Act::Rebind(_)) { &gate.rebinds } else { &gate.recreations }.fetch_add(1, Ordering::Relaxed); }
                }
                if let Some(link) = &link { gate.measured.store(link.period(), Ordering::Relaxed); }
                if stopped.recv_timeout(Duration::from_millis(500)) != Err(mpsc::RecvTimeoutError::Timeout) { break; }
            }
            if let Some(link) = link { link.stop(); }
        };
        if let Err(error) = std::thread::Builder::new().name("display-link".into()).spawn(run) {
            eprintln!("video_pacing no display link, pacing by time: {error}");
        }
        Self { _stop: stop }
    }
}
