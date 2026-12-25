//! System keys on macOS: while a focused stream accepts keys, a session event tap takes every key
//! before macOS acts on it, so Cmd+Tab, Cmd+Space, Mission Control and the other system shortcuts
//! reach the host, as through the Windows hook and the Linux inhibitor and keyboard grab.
//!
//! macOS creates the tap only for an app the user allowed under Privacy & Security > Accessibility.
//! Without that, keys keep reaching the host through the window as before, minus the shortcuts
//! macOS keeps for itself, and the stream says once how to allow it. The window path also takes over
//! while another app holds secure keyboard entry, which hides every key from taps.
//!
//! The tap runs on a thread of its own with its own run loop, so a busy window cannot stall typing
//! on the whole Mac: keys pass through whenever the window has not checked in for two seconds.
use crate::command_key::Command;
use crate::keys::{EscapeKeys, Filter, Output};
use crate::mac_rules::{Boards, modifier_down, position, vk, Access};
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
    fn CGEventTapIsEnabled(tap: Ref) -> bool;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: *const c_void;
}
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
    fn KBGetLayoutType(keyboard: i16) -> u32;
    fn LMGetKbdType() -> u8;
}
#[repr(C)]
struct CFDictionaryKeyCallBacks { _private: [usize; 6] }
#[repr(C)]
struct CFDictionaryValueCallBacks { _private: [usize; 5] }
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFMachPortCreateRunLoopSource(allocator: *const c_void, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: *const c_void);
    fn CFRunLoopRun();
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;
    fn CFDictionaryCreate(allocator: *const c_void, keys: *const *const c_void, values: *const *const c_void, count: isize,
        key_calls: *const CFDictionaryKeyCallBacks, value_calls: *const CFDictionaryValueCallBacks) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

const SESSION_TAP: u32 = 1;
const HEAD: u32 = 0;
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const DISABLED_BY_USER: u32 = 0xFFFF_FFFF;
const FIELD_KEYCODE: u32 = 9;
const FIELD_KEYBOARD: u32 = 10;
/// 'ISO ' as KBGetLayoutType answers it.
const ISO: u32 = 0x4953_4F20;
/// Keys pass through when the window has not checked in for this long.
const STALL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Shared {
    active: bool,
    beat: Option<Instant>,
    escape: EscapeKeys,
    filter: Option<Filter>,
    /// Command as Control.
    command: Command,
    out: Vec<Output>,
    boards: Boards,
    wake: Option<Box<dyn Fn() + Send>>,
}
impl Shared {
    /// Lifts everything the host holds: the tap may miss the releases from here on.
    fn let_go(&mut self) {
        if let Some(mut filter) = self.filter.take() {
            let keys = self.command.lift(filter.release_all());
            self.out.extend(keys.into_iter().map(|(vk, down)| Output::Key(vk, down)));
        }
    }
}

static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

extern "C" fn callback(_: Ref, kind: u32, event: Ref, info: *mut c_void) -> Ref {
    // SAFETY: info is the leaked Arc<Mutex<Shared>> given to CGEventTapCreate.
    let shared = unsafe { &*(info as *const Mutex<Shared>) };
    if kind == DISABLED_BY_TIMEOUT || kind == DISABLED_BY_USER {
        if let Ok(mut s) = shared.lock() { s.let_go(); }
        revive();
        return event;
    }
    let Ok(mut s) = shared.lock() else { return event };
    if !s.active || s.beat.is_none_or(|beat| beat.elapsed() > STALL) {
        s.let_go();
        return event;
    }
    // SAFETY: a live keyboard event for the length of this call.
    let (code, keyboard) = unsafe {
        (CGEventGetIntegerValueField(event, FIELD_KEYCODE) as u16, CGEventGetIntegerValueField(event, FIELD_KEYBOARD) as i16)
    };
    let iso = s.boards.iso(keyboard);
    let Some(vk) = vk(position(code, iso)) else { return event };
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
        let keys = if verdict.escape.is_some() { s.command.lift(verdict.send) } else {
            verdict.send.into_iter().flat_map(|(vk, down)| s.command.key(vk, down)).collect()
        };
        let mut out: Vec<Output> = keys.into_iter().map(|(vk, down)| Output::Key(vk, down)).collect();
        if let Some(action) = verdict.escape { out.push(Output::Escape(action)); }
        s.out.extend(out);
    }
    if let Some(wake) = &s.wake { wake(); }
    if swallow { std::ptr::null_mut() } else { event }
}

/// Turns a stopped tap back on. Not once the permission is gone: macOS stops it at once again.
fn revive() -> bool {
    let tap = TAP.load(Ordering::Acquire);
    // SAFETY: the tap lives as long as the process once created. The rest are plain calls.
    unsafe {
        if tap.is_null() { return false; }
        if !CGEventTapIsEnabled(tap) && AXIsProcessTrusted() { CGEventTapEnable(tap, true); }
        CGEventTapIsEnabled(tap)
    }
}
/// macOS's own question, with a button to the right settings page.
fn prompt() {
    // SAFETY: one key and one value, both constants of the system; the dictionary is released.
    unsafe {
        let options = CFDictionaryCreate(std::ptr::null(), &kAXTrustedCheckOptionPrompt, &kCFBooleanTrue, 1,
            &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
        if options.is_null() { return; }
        AXIsProcessTrustedWithOptions(options);
        CFRelease(options);
    }
}

/// The tap, created the first time a stream wants it and kept for the life of the app.
#[derive(Default)]
pub struct Keyboard {
    shared: Option<Arc<Mutex<Shared>>>,
    access: Access,
}

impl Keyboard {
    fn start(&mut self, wake: Box<dyn Fn() + Send>) -> bool {
        if self.shared.is_some() { return true; }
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
        if ok { self.shared = Some(shared); } else { self.access.failed(); }
        secpar_client::connlog::note("keys", "keys", if ok { "mac key tap on" } else { "mac key tap refused" }, 0);
        ok
    }

    /// A mouse button or the wheel is about to go out: what the keyboard sends before it.
    pub fn mouse(&mut self) -> Vec<Output> {
        let Some(shared) = &self.shared else { return vec![] };
        let mut s = shared.lock().unwrap();
        let mut out = std::mem::take(&mut s.out);
        out.extend(s.command.mouse().into_iter().map(|(vk, down)| Output::Key(vk, down)));
        out
    }

    /// (keys go through the tap now, what to send, a notice to show once). `allowed` remembers in the
    /// settings that Secpar once had the permission.
    pub fn update(&mut self, wanted: bool, escape: EscapeKeys, command: bool, allowed: &mut bool, ctx: &eframe::egui::Context) -> (bool, Vec<Output>, Option<&'static str>) {
        let mut notice = None;
        if wanted && self.shared.is_none() && self.access.due(Instant::now()) {
            // SAFETY: plain query.
            let step = self.access.checked(unsafe { AXIsProcessTrusted() }, *allowed, Instant::now());
            notice = step.notice;
            if step.prompt { prompt(); }
            if step.start {
                *allowed = true;
                let wake = ctx.clone();
                self.start(Box::new(move || crate::present::draw_once(&wake)));
            }
        }
        let Some(shared) = &self.shared else { return (false, vec![], notice) };
        // SAFETY: plain query.
        let wanted = wanted && unsafe { IsSecureEventInputEnabled() } == 0 && revive();
        let mut s = shared.lock().unwrap();
        // Looked up here and not in the tap: these calls belong on the window's thread.
        // SAFETY: plain lookups.
        s.boards.learn(|| unsafe { LMGetKbdType() } as i16, |board| unsafe { KBGetLayoutType(board) } == ISO);
        if s.escape != escape || s.command.on != command || (!wanted && s.active) {
            s.let_go();
            s.escape = escape;
            s.command.set(command);
        }
        let out = std::mem::take(&mut s.out);
        if wanted && !s.active {
            s.filter = Some(Filter::new(escape, true, []));
        }
        s.active = wanted;
        s.beat = Some(Instant::now());
        (wanted, out, notice)
    }
}
