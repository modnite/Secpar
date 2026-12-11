//! System keys on macOS: while a focused stream accepts keys, a session event tap takes every key
//! before macOS acts on it, so Cmd+Tab, Cmd+Space, Mission Control and the other system shortcuts
//! reach the host, as through the Windows hook and the Linux inhibitor and keyboard grab.
//!
//! macOS creates the tap only for an app the user allowed under Privacy & Security > Accessibility.
//! Without that, keys keep reaching the host through the window as before, minus the shortcuts
//! macOS keeps for itself, and the stream says once how to allow it.
//!
//! The tap runs on a thread of its own with its own run loop, so a busy window cannot stall typing
//! on the whole Mac: keys pass through whenever the window has not checked in for two seconds.
use crate::keys::{EscapeKeys, Filter};
use crate::keys::Output;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Ref = *mut c_void;
type Callback = extern "C" fn(proxy: Ref, kind: u32, event: Ref, info: *mut c_void) -> Ref;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, callback: Callback, info: *mut c_void) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    fn CGEventGetFlags(event: Ref) -> u64;
    fn AXIsProcessTrusted() -> bool;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFMachPortCreateRunLoopSource(allocator: *const c_void, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: *const c_void);
    fn CFRunLoopRun();
}

const SESSION_TAP: u32 = 1;
const HEAD: u32 = 0;
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const DISABLED_BY_USER: u32 = 0xFFFF_FFFF;
const FIELD_KEYCODE: u32 = 9;
/// Keys pass through when the window has not checked in for this long.
const STALL: Duration = Duration::from_secs(2);

/// The Windows virtual key for a macOS key code. Cmd is Win, Option is Alt.
fn vk(code: u16) -> Option<u16> {
    Some(match code {
        0x00 => 0x41, 0x0B => 0x42, 0x08 => 0x43, 0x02 => 0x44, 0x0E => 0x45, 0x03 => 0x46, 0x05 => 0x47,
        0x04 => 0x48, 0x22 => 0x49, 0x26 => 0x4A, 0x28 => 0x4B, 0x25 => 0x4C, 0x2E => 0x4D, 0x2D => 0x4E,
        0x1F => 0x4F, 0x23 => 0x50, 0x0C => 0x51, 0x0F => 0x52, 0x01 => 0x53, 0x11 => 0x54, 0x20 => 0x55,
        0x09 => 0x56, 0x0D => 0x57, 0x07 => 0x58, 0x10 => 0x59, 0x06 => 0x5A,
        0x1D => 0x30, 0x12 => 0x31, 0x13 => 0x32, 0x14 => 0x33, 0x15 => 0x34, 0x17 => 0x35, 0x16 => 0x36,
        0x1A => 0x37, 0x1C => 0x38, 0x19 => 0x39,
        0x24 => 0x0D, 0x30 => 0x09, 0x31 => 0x20, 0x33 => 0x08, 0x35 => 0x1B,
        0x18 => 0xBB, 0x1B => 0xBD, 0x1E => 0xDD, 0x21 => 0xDB, 0x27 => 0xDE, 0x29 => 0xBA, 0x2A => 0xDC,
        0x2B => 0xBC, 0x2C => 0xBF, 0x2F => 0xBE, 0x32 => 0xC0, 0x0A => 0xE2,
        0x38 => 0xA0, 0x3C => 0xA1, 0x3B => 0xA2, 0x3E => 0xA3, 0x3A => 0xA4, 0x3D => 0xA5, 0x37 => 0x5B,
        0x36 => 0x5C, 0x39 => 0x14,
        0x52 => 0x60, 0x53 => 0x61, 0x54 => 0x62, 0x55 => 0x63, 0x56 => 0x64, 0x57 => 0x65, 0x58 => 0x66,
        0x59 => 0x67, 0x5B => 0x68, 0x5C => 0x69, 0x41 => 0x6E, 0x43 => 0x6A, 0x45 => 0x6B, 0x4E => 0x6D,
        0x4B => 0x6F, 0x4C => 0x0D, 0x47 => 0x90,
        0x7A => 0x70, 0x78 => 0x71, 0x63 => 0x72, 0x76 => 0x73, 0x60 => 0x74, 0x61 => 0x75, 0x62 => 0x76,
        0x64 => 0x77, 0x65 => 0x78, 0x6D => 0x79, 0x67 => 0x7A, 0x6F => 0x7B, 0x69 => 0x7C, 0x6B => 0x7D,
        0x71 => 0x7E, 0x6A => 0x7F, 0x40 => 0x80, 0x4F => 0x81, 0x50 => 0x82, 0x5A => 0x83,
        0x72 => 0x2D, 0x73 => 0x24, 0x74 => 0x21, 0x75 => 0x2E, 0x77 => 0x23, 0x79 => 0x22,
        0x7B => 0x25, 0x7C => 0x27, 0x7D => 0x28, 0x7E => 0x26,
        0x48 => 0xAF, 0x49 => 0xAE, 0x4A => 0xAD,
        _ => return None,
    })
}

/// Whether a modifier is down after its flags-changed event, from the device-dependent flag bits
/// that tell left and right apart. Caps Lock reports its lock state: it is sent as a press.
fn modifier_down(code: u16, flags: u64) -> Option<bool> {
    let bit = match code {
        0x3B => 0x0000_0001, // left Control
        0x38 => 0x0000_0002, // left Shift
        0x3C => 0x0000_0004, // right Shift
        0x37 => 0x0000_0008, // left Command
        0x36 => 0x0000_0010, // right Command
        0x3A => 0x0000_0020, // left Option
        0x3D => 0x0000_0040, // right Option
        0x3E => 0x0000_2000, // right Control
        _ => return None,
    };
    Some(flags & bit != 0)
}

#[derive(Default)]
struct Shared {
    active: bool,
    beat: Option<Instant>,
    escape: EscapeKeys,
    filter: Option<Filter>,
    out: Vec<Output>,
    wake: Option<Box<dyn Fn() + Send>>,
}

static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

extern "C" fn callback(_: Ref, kind: u32, event: Ref, info: *mut c_void) -> Ref {
    if kind == DISABLED_BY_TIMEOUT || kind == DISABLED_BY_USER {
        let tap = TAP.load(Ordering::Acquire);
        // SAFETY: the tap lives as long as the process once created.
        if !tap.is_null() { unsafe { CGEventTapEnable(tap, true) }; }
        return event;
    }
    // SAFETY: info is the leaked Arc<Mutex<Shared>> given to CGEventTapCreate.
    let shared = unsafe { &*(info as *const Mutex<Shared>) };
    let Ok(mut s) = shared.lock() else { return event };
    if !s.active || s.beat.is_none_or(|beat| beat.elapsed() > STALL) {
        return event;
    }
    // SAFETY: a live keyboard event for the length of this call.
    let code = unsafe { CGEventGetIntegerValueField(event, FIELD_KEYCODE) } as u16;
    let Some(vk) = vk(code) else { return event };
    let presses: Vec<bool> = match kind {
        KEY_DOWN => vec![true],
        KEY_UP => vec![false],
        FLAGS_CHANGED if code == 0x39 => vec![true, false],
        FLAGS_CHANGED => match modifier_down(code, unsafe { CGEventGetFlags(event) }) {
            Some(down) => vec![down],
            None => return event,
        },
        _ => return event,
    };
    let escape = s.escape;
    let mut swallow = false;
    for down in presses {
        let filter = s.filter.get_or_insert_with(|| Filter::new(escape, true, []));
        let verdict = filter.key(vk, down);
        swallow |= verdict.swallow;
        let mut out: Vec<Output> = verdict.send.into_iter().map(|(vk, down)| Output::Key(vk, down)).collect();
        if let Some(action) = verdict.escape { out.push(Output::Escape(action)); }
        s.out.extend(out);
    }
    if let Some(wake) = &s.wake { wake(); }
    if swallow { std::ptr::null_mut() } else { event }
}

/// The tap, created the first time a stream wants it and kept for the life of the app.
#[derive(Default)]
pub struct Keyboard {
    shared: Option<Arc<Mutex<Shared>>>,
    /// macOS refused the tap (Secpar is not allowed under Accessibility).
    refused: bool,
    told: bool,
}

impl Keyboard {
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> bool {
        if self.shared.is_some() { return true; }
        // SAFETY: plain query.
        if self.refused || !unsafe { AXIsProcessTrusted() } { self.refused = true; return false; }
        let shared = Arc::new(Mutex::new(Shared { wake: Some(wake), ..Default::default() }));
        // Owned by the tap from here on; passed as an address because raw pointers are not Send.
        let info = Arc::into_raw(shared.clone()) as usize;
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name("secpar-keytap".into()).spawn(move || {
            let mask = (1u64 << KEY_DOWN) | (1u64 << KEY_UP) | (1u64 << FLAGS_CHANGED);
            // SAFETY: the callback and info stay valid for the life of the process.
            unsafe {
                let tap = CGEventTapCreate(SESSION_TAP, HEAD, 0, mask, callback, info as *mut c_void);
                if tap.is_null() { let _ = tx.send(false); return; }
                TAP.store(tap, Ordering::Release);
                let source = CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0);
                CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
                CGEventTapEnable(tap, true);
                let _ = tx.send(true);
                CFRunLoopRun();
            }
        });
        let ok = spawned.is_ok() && rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
        if ok { self.shared = Some(shared); } else { self.refused = true; }
        secpar_client::connlog::note("keys", "keys", if ok { "mac key tap on" } else { "mac key tap refused" }, 0);
        ok
    }

    /// (keys go through the tap now, what to send, a notice to show once).
    pub fn update(&mut self, wanted: bool, escape: EscapeKeys, ctx: &eframe::egui::Context) -> (bool, Vec<Output>, Option<&'static str>) {
        let mut notice = None;
        if wanted && self.shared.is_none() {
            let wake = ctx.clone();
            if !self.start(Box::new(move || wake.request_repaint())) && !std::mem::replace(&mut self.told, true) {
                notice = Some("To send Cmd+Tab and other system shortcuts to the host, allow Secpar in System Settings > Privacy & Security > Accessibility, then reconnect.");
            }
        }
        let Some(shared) = &self.shared else { return (false, vec![], notice) };
        let mut s = shared.lock().unwrap();
        let mut out = std::mem::take(&mut s.out);
        if s.escape != escape || (!wanted && s.active) {
            if let Some(mut filter) = s.filter.take() {
                out.extend(filter.release_all().into_iter().map(|(vk, down)| Output::Key(vk, down)));
            }
            s.escape = escape;
        }
        if wanted && !s.active {
            s.filter = Some(Filter::new(escape, true, []));
        }
        s.active = wanted;
        s.beat = Some(Instant::now());
        (wanted, out, notice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mac_keys_map_to_windows_keys() {
        assert_eq!(vk(0x00), Some(0x41)); // A
        assert_eq!(vk(0x37), Some(0x5B)); // Command is Win
        assert_eq!(vk(0x3A), Some(0xA4)); // Option is Alt
        assert_eq!(vk(0x7E), Some(0x26)); // Up
        assert_eq!(vk(0x3F), None); // Fn stays here
    }
    #[test]
    fn left_and_right_modifiers_read_their_own_flag() {
        assert_eq!(modifier_down(0x38, 0x2), Some(true));
        assert_eq!(modifier_down(0x3C, 0x2), Some(false));
        assert_eq!(modifier_down(0x37, 0x8), Some(true));
        assert_eq!(modifier_down(0x00, 0x8), None);
    }
}
