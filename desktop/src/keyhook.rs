//! Windows low-level keyboard hook. It exists only while a stream is on screen, the window has
//! focus and the keys belong to the host. Then Win, Alt+Tab, Alt+F4 and the rest are swallowed
//! here and sent to the host as key events. The hook is removed on focus loss, disconnect,
//! window close, error or panic. A stuck hook would take the keyboard from the user, so the
//! callback also passes every key through when the window thread stops sending heartbeats.
//! The hook lives on its own thread with its own message loop: Windows calls a low-level hook on
//! the thread that set it, and gives up on it (passing the key on, and after repeated timeouts
//! removing the hook without a word) when that thread is busy. On the window thread, drawing the
//! stream starved it.
//!
//! Windows calls no low-level keyboard hook (Secpar's or any other program's) while the window in
//! front is registered for raw keyboard input, which winit does for Secpar's window. Then Win,
//! Alt+Tab and Ctrl+Esc stayed on the client on every PC. While the hook is up, the window's raw
//! keyboard registration is removed; it is put back when the hook comes down.
use crate::keys::{Escape, EscapeKeys, Filter};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Without a heartbeat for this long the hook lets every key through.
pub const STALL: Duration = Duration::from_secs(2);
/// How often the window thread must beat while the hook is up.
pub const BEAT_EVERY: Duration = Duration::from_millis(500);

/// Delivers one input message to the stream. False when the queue is full: it is retried.
pub type Sink = Box<dyn FnMut(Value) -> bool + Send>;

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Escape(Escape),
    /// The window thread stopped beating. The hook passed keys through and wants removing.
    Stalled,
    /// Another window had the keyboard. The hook passed keys through and wants removing.
    FocusLost,
}

struct Active {
    filter: Filter,
    sink: Sink,
    pending: VecDeque<Value>,
    outcomes: Vec<Outcome>,
    wake: mpsc::Sender<()>,
    hwnd: usize,
    foreground: fn(usize) -> bool,
    /// Stalled or unfocused: everything passes until the hook is removed.
    tripped: bool,
}
impl Active {
    fn push(&mut self, message: Value) {
        self.pending.push_back(message);
        self.flush();
    }
    fn flush(&mut self) {
        while let Some(front) = self.pending.front() {
            if (self.sink)(front.clone()) {
                self.pending.pop_front();
            } else {
                break;
            }
        }
    }
    fn trip(&mut self, outcome: Outcome) {
        self.tripped = true;
        for (vk, down) in self.filter.release_all() {
            self.push(key(vk, down));
        }
        self.outcomes.push(outcome);
        let _ = self.wake.send(());
    }
    /// One key event from the hook. True means swallow it.
    fn dispatch(&mut self, vk: u16, down: bool, now: u64, beat: u64) -> bool {
        if self.tripped {
            return false;
        }
        if now.saturating_sub(beat) > STALL.as_millis() as u64 {
            self.trip(Outcome::Stalled);
            return false;
        }
        if !(self.foreground)(self.hwnd) {
            self.trip(Outcome::FocusLost);
            return false;
        }
        let verdict = self.filter.key(vk, down);
        for (vk, down) in verdict.send {
            self.push(key(vk, down));
        }
        if let Some(action) = verdict.escape {
            self.outcomes.push(Outcome::Escape(action));
            let _ = self.wake.send(());
        }
        verdict.swallow
    }
}
fn key(vk: u16, down: bool) -> Value {
    json!({"t":"key","vk":vk,"down":down})
}
/// Whether the keyboard is still this app's. Any window of this process counts: comparing with the
/// one window handle tripped the hook on a Windows laptop at every key, which then reached the window path
/// without Shift or Ctrl.
fn is_foreground(hwnd: usize) -> bool {
    // SAFETY: plain queries.
    unsafe {
        let fg = GetForegroundWindow();
        if fg as usize == hwnd {
            return true;
        }
        let mut pid = 0u32;
        !fg.is_null() && GetWindowThreadProcessId(fg, &mut pid) != 0 && pid == std::process::id()
    }
}

static HOOK: Mutex<Option<Active>> = Mutex::new(None);
static HANDLE: AtomicIsize = AtomicIsize::new(0);
static BEAT: AtomicU64 = AtomicU64::new(0);
static START: OnceLock<Instant> = OnceLock::new();
fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}
/// Called by the window thread on every frame while the hook is up.
pub fn heartbeat() {
    BEAT.store(now_ms(), Ordering::Relaxed);
}

/// The callback body without the call into the next hook. False means let the key through.
fn handle(message: u32, info: &KBDLLHOOKSTRUCT) -> bool {
    let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    if !down && !matches!(message, WM_KEYUP | WM_SYSKEYUP) {
        return false;
    }
    if info.vkCode > 0xFF {
        return false;
    }
    // Input injected by other software stays here: a laptop's Fn functions (brightness, airplane mode,
    // settings) arrive as injected keys, as do on-screen keyboards and remote tools. The window path
    // still sends injected typing to the host. The Windows key is the exception: some laptops' drivers
    // (the Windows laptop's) re-inject every physical key, and Windows opens Start before any window sees an
    // injected Win, so it goes to the host here. Keys a Secpar host on this computer injected for its
    // own remote user are never taken.
    if info.flags & LLKHF_INJECTED != 0 {
        let win = matches!(info.vkCode as u16, crate::keys::VK_LWIN | crate::keys::VK_RWIN);
        if !win || info.dwExtraInfo == pc_remote_host::input::INJECTED_BY_SECPAR {
            return false;
        }
    }
    // The window thread holds the lock only briefly; never wait long for it.
    let deadline = Instant::now() + Duration::from_millis(20);
    let mut guard = loop {
        match HOOK.try_lock() {
            Ok(guard) => break guard,
            Err(_) if Instant::now() < deadline => std::thread::yield_now(),
            Err(_) => return false,
        }
    };
    let Some(active) = guard.as_mut() else { return false };
    active.dispatch(info.vkCode as u16, down, now_ms(), BEAT.load(Ordering::Relaxed))
}

unsafe extern "system" fn proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: for HC_ACTION the system passes a valid KBDLLHOOKSTRUCT.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let swallow = std::panic::catch_unwind(|| handle(wparam as u32, info)).unwrap_or(false);
        if swallow {
            return 1;
        }
    }
    // SAFETY: forwards the untouched arguments.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// The window whose raw keyboard registration is lifted while a hook is up.
static CAPTURED: AtomicIsize = AtomicIsize::new(0);

/// Raw keyboard input for `hwnd`. While the window in front is registered for raw keyboard input
/// (winit registers Secpar's window), Windows calls no low-level keyboard hook at all, so Win,
/// Alt+Tab and Ctrl+Esc stay on this computer. The registration is removed while the keys go to
/// the host and put back the way winit made it afterwards; Secpar reads no raw keyboard events.
fn register_keyboard(hwnd: HWND, on: bool) -> bool {
    use windows_sys::Win32::UI::Input::{RegisterRawInputDevices, RAWINPUTDEVICE, RIDEV_DEVNOTIFY, RIDEV_REMOVE};
    let device = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x06,
        dwFlags: if on { RIDEV_DEVNOTIFY } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd } else { std::ptr::null_mut() },
    };
    // SAFETY: one initialised device of the size passed.
    unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0 }
}

fn capture_window(hwnd: usize) {
    if hwnd != 0 && register_keyboard(std::ptr::null_mut(), false) {
        CAPTURED.store(hwnd as isize, Ordering::SeqCst);
    }
}

fn release_window() {
    let hwnd = CAPTURED.swap(0, Ordering::SeqCst);
    if hwnd != 0 {
        register_keyboard(hwnd as HWND, true);
    }
}

/// Owns the hook. Dropping it removes the hook and lifts every key the host still holds.
pub struct KeyHook {
    /// The hook thread: its id for WM_QUIT, and its handle to wait for.
    thread: Option<(u32, std::thread::JoinHandle<()>)>,
    _not_send: PhantomData<*const ()>,
}
impl KeyHook {
    /// `wake` runs on a helper thread when the window should look at `take_outcomes` soon.
    pub fn install(hwnd: usize, escape: EscapeKeys, keyboard: bool, sink: Sink, wake: impl Fn() + Send + 'static) -> Option<Self> {
        Self::install_with(hwnd, escape, keyboard, sink, wake, is_foreground)
    }
    fn install_with(hwnd: usize, escape: EscapeKeys, keyboard: bool, sink: Sink, wake: impl Fn() + Send + 'static, foreground: fn(usize) -> bool) -> Option<Self> {
        if HANDLE.load(Ordering::SeqCst) != 0 {
            return None;
        }
        let already_down: Vec<u16> = (8u16..=254)
            // SAFETY: plain query of the asynchronous key state.
            .filter(|vk| unsafe { GetAsyncKeyState(*vk as i32) } as u16 & 0x8000 != 0)
            .collect();
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            while wake_rx.recv().is_ok() {
                wake();
            }
        });
        heartbeat();
        *HOOK.lock().ok()? = Some(Active {
            filter: Filter::new(escape, keyboard, already_down),
            sink,
            pending: VecDeque::new(),
            outcomes: Vec::new(),
            wake: wake_tx,
            hwnd,
            foreground,
            tripped: false,
        });
        let (ready_tx, ready_rx) = mpsc::channel::<Option<u32>>();
        let thread = std::thread::Builder::new().name("secpar-keyhook".into()).spawn(move || {
            // SAFETY: a global low-level hook needs no DLL; the callback runs on this thread.
            let handle = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), GetModuleHandleW(std::ptr::null()), 0) };
            if handle.is_null() {
                let _ = ready_tx.send(None);
                return;
            }
            HANDLE.store(handle as isize, Ordering::SeqCst);
            // SAFETY: plain query of this thread's id.
            let _ = ready_tx.send(Some(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }));
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: this thread's own queue; WM_QUIT from Drop ends the loop.
            while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            // SAFETY: the handle came from SetWindowsHookExW on this thread and is removed once.
            unsafe { UnhookWindowsHookEx(handle) };
        });
        let installed = thread.ok().and_then(|thread| match ready_rx.recv() {
            Ok(Some(id)) => Some((id, thread)),
            _ => {
                let _ = thread.join();
                None
            }
        });
        let Some(thread) = installed else {
            if let Ok(mut g) = HOOK.lock() {
                *g = None;
            }
            return None;
        };
        #[cfg(test)]
        let capture = std::env::var_os("SECPAR_TEST_NO_CAPTURE").is_none();
        #[cfg(not(test))]
        let capture = true;
        if capture {
            capture_window(hwnd);
        }
        Some(Self { thread: Some(thread), _not_send: PhantomData })
    }
    pub fn take_outcomes(&self) -> Vec<Outcome> {
        HOOK.lock().ok().and_then(|mut g| g.as_mut().map(|a| std::mem::take(&mut a.outcomes))).unwrap_or_default()
    }
    /// Retries events the stream queue refused earlier.
    pub fn flush(&self) {
        if let Ok(mut g) = HOOK.lock() {
            if let Some(a) = g.as_mut() {
                a.flush();
            }
        }
    }
}
impl Drop for KeyHook {
    fn drop(&mut self) {
        HANDLE.store(0, Ordering::SeqCst);
        release_window();
        if let Some((id, thread)) = self.thread.take() {
            // SAFETY: posts WM_QUIT to the hook thread, which then removes the hook and ends.
            unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) };
            let _ = thread.join();
        }
        let active = HOOK.lock().ok().and_then(|mut g| g.take());
        if let Some(mut active) = active {
            for (vk, down) in active.filter.release_all() {
                active.push(key(vk, down));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    type Log = Arc<Mutex<Vec<Value>>>;
    fn active(foreground: fn(usize) -> bool) -> (Active, Log, mpsc::Receiver<()>) {
        let log: Log = Arc::default();
        let sink_log = log.clone();
        let (wake, rx) = mpsc::channel();
        let active = Active {
            filter: Filter::new(EscapeKeys::CtrlAltShift, true, []),
            sink: Box::new(move |v| {
                sink_log.lock().unwrap().push(v);
                true
            }),
            pending: VecDeque::new(),
            outcomes: vec![],
            wake,
            hwnd: 1,
            foreground,
            tripped: false,
        };
        (active, log, rx)
    }
    fn pairs(log: &Log) -> Vec<(u64, bool)> {
        log.lock().unwrap().iter().map(|v| (v["vk"].as_u64().unwrap(), v["down"].as_bool().unwrap())).collect()
    }
    fn yes(_: usize) -> bool {
        true
    }
    fn no(_: usize) -> bool {
        false
    }

    #[test]
    fn swallowed_keys_are_sent_in_order() {
        let (mut a, log, _rx) = active(yes);
        assert!(a.dispatch(0xA4, true, 10, 10));
        assert!(a.dispatch(0x09, true, 11, 10));
        assert!(a.dispatch(0x09, false, 12, 10));
        assert!(a.dispatch(0xA4, false, 13, 10));
        assert_eq!(pairs(&log), vec![(0xA4, true), (0x09, true), (0x09, false), (0xA4, false)]);
    }

    #[test]
    fn a_stalled_window_thread_passes_keys_and_lifts_the_host() {
        let (mut a, log, rx) = active(yes);
        assert!(a.dispatch(0x5B, true, 100, 100));
        assert!(!a.dispatch(0x41, true, 100 + 2001, 100), "no heartbeat for over two seconds");
        assert_eq!(pairs(&log), vec![(0x5B, true), (0x5B, false)]);
        assert_eq!(a.outcomes, vec![Outcome::Stalled]);
        assert!(rx.try_recv().is_ok());
        assert!(!a.dispatch(0x42, true, 100, 100), "stays passing once tripped");
    }

    #[test]
    fn just_inside_the_stall_limit_still_swallows() {
        let (mut a, _log, _rx) = active(yes);
        assert!(a.dispatch(0x41, true, 2100, 100));
    }

    #[test]
    fn losing_the_foreground_passes_keys_and_lifts_the_host() {
        let (mut a, log, _rx) = active(yes);
        assert!(a.dispatch(0xA4, true, 5, 5));
        a.foreground = no;
        assert!(!a.dispatch(0x09, true, 6, 5));
        assert_eq!(pairs(&log), vec![(0xA4, true), (0xA4, false)]);
        assert_eq!(a.outcomes, vec![Outcome::FocusLost]);
    }

    #[test]
    fn escape_chord_reports_once_and_never_reaches_the_host() {
        let (mut a, log, rx) = active(yes);
        for vk in [0xA2, 0xA4, 0xA0] {
            assert!(a.dispatch(vk, true, 1, 1));
        }
        assert!(a.dispatch(0x51, true, 1, 1));
        assert_eq!(a.outcomes, vec![Outcome::Escape(Escape::Disconnect)]);
        assert!(rx.try_recv().is_ok());
        let sent = pairs(&log);
        assert!(!sent.iter().any(|(vk, _)| *vk == 0x51), "Q never reaches the host");
        for vk in [0xA2, 0xA4, 0xA0] {
            assert!(sent.contains(&(vk, true)) && sent.contains(&(vk, false)));
        }
    }

    #[test]
    fn a_full_queue_keeps_events_until_it_drains() {
        let log: Log = Arc::default();
        let (sink_log, open) = (log.clone(), Arc::new(Mutex::new(false)));
        let gate = open.clone();
        let (wake, _rx) = mpsc::channel();
        let mut a = Active {
            filter: Filter::new(EscapeKeys::CtrlAltShift, true, []),
            sink: Box::new(move |v| {
                if !*gate.lock().unwrap() {
                    return false;
                }
                sink_log.lock().unwrap().push(v);
                true
            }),
            pending: VecDeque::new(),
            outcomes: vec![],
            wake,
            hwnd: 1,
            foreground: yes,
            tripped: false,
        };
        a.dispatch(0x41, true, 1, 1);
        a.dispatch(0x41, false, 1, 1);
        assert!(log.lock().unwrap().is_empty());
        *open.lock().unwrap() = true;
        a.flush();
        assert_eq!(pairs(&log), vec![(0x41, true), (0x41, false)]);
    }

    fn info(vk: u32, flags: u32) -> KBDLLHOOKSTRUCT {
        KBDLLHOOKSTRUCT { vkCode: vk, scanCode: 0, flags, time: 0, dwExtraInfo: 0 }
    }

    /// Installs the real hook, then drives the callback body with synthetic events. The
    /// system callback is never called with them, so no other hook in the chain and no
    /// application sees a key, and nothing is injected into the desktop.
    #[test]
    fn real_hook_installs_swallows_synthetic_events_and_uninstalls() {
        let log: Log = Arc::default();
        let sink_log = log.clone();
        let hook = KeyHook::install_with(
            7,
            EscapeKeys::CtrlAltShift,
            true,
            Box::new(move |v| {
                sink_log.lock().unwrap().push(v);
                true
            }),
            || {},
            |_| true,
        )
        .expect("hook installs");
        assert_ne!(HANDLE.load(Ordering::SeqCst), 0);
        assert!(KeyHook::install_with(7, EscapeKeys::default(), true, Box::new(|_| true), || {}, |_| true).is_none(), "only one hook at a time");

        assert!(handle(WM_SYSKEYDOWN, &info(0xA4, 0x20)), "Alt swallowed");
        assert!(handle(WM_SYSKEYDOWN, &info(0x09, 0x20)), "Alt+Tab swallowed");
        assert!(handle(WM_SYSKEYUP, &info(0x09, 0xA0)));
        assert!(handle(WM_KEYDOWN, &info(0x5B, 1)), "Win swallowed");
        assert!(!handle(WM_KEYDOWN, &info(0x41, 0x10)), "injected input (a laptop's Fn functions) stays here");
        let mut host_win = info(0x5B, 0x10);
        host_win.dwExtraInfo = pc_remote_host::input::INJECTED_BY_SECPAR;
        assert!(!handle(WM_KEYDOWN, &host_win), "a Win key this computer's Secpar host injected stays here");
        assert!(handle(WM_KEYDOWN, &info(0x5C, 0x10)), "a Win key a laptop driver re-injected goes to the host");
        assert!(handle(WM_KEYUP, &info(0x5C, 0x90)));
        assert!(!handle(WM_KEYDOWN, &info(0xAF, 0)), "volume stays local");
        assert!(!handle(WM_KEYDOWN, &info(0x100, 0)));
        assert!(!handle(WM_CHAR, &info(0x41, 0)));
        assert_eq!(pairs(&log), vec![(0xA4, true), (0x09, true), (0x09, false), (0x5B, true), (0x5C, true), (0x5C, false)]);

        heartbeat();
        drop(hook);
        assert_eq!(HANDLE.load(Ordering::SeqCst), 0);
        assert!(HOOK.lock().unwrap().is_none());
        // The host got Alt and Win lifted on removal.
        let sent = pairs(&log);
        assert!(sent.contains(&(0xA4, false)) && sent.contains(&(0x5B, false)));
        assert!(!handle(WM_KEYDOWN, &info(0x41, 0)), "no hook, no swallowing");
    }

    /// End to end through Windows: a Win key injected like a laptop driver's re-injected key goes
    /// through the real low-level hook to the host and never reaches this computer's shell, while
    /// the thread that installed the hook is too busy to pump messages.
    /// Touches the real desktop (if it fails, the local Start menu opens): run it on its own with
    /// `cargo test --lib injected_win -- --ignored`.
    #[test]
    #[ignore]
    fn injected_win_reaches_the_host_through_the_real_hook() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        // The app opens SDL's gamepad subsystem first (see gamepad::sdl), so the test does too.
        let sdl_first = std::env::var_os("SECPAR_TEST_WITH_SDL").is_some_and(|v| v != "after");
        let start_sdl = || {
            // Like the app's controller thread: open SDL, then keep polling it.
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                use crate::gamepad::Source as _;
                let mut sdl = crate::gamepad::sdl::Sdl::open();
                let _ = tx.send(sdl.is_some());
                let end = Instant::now() + Duration::from_secs(3);
                while Instant::now() < end {
                    if let Some(sdl) = sdl.as_mut() { sdl.poll(); }
                    std::thread::sleep(Duration::from_millis(8));
                }
            });
            eprintln!("SDL gamepad subsystem open: {}", rx.recv().unwrap());
        };
        if sdl_first { start_sdl(); }
        let log: Log = Arc::default();
        let sink_log = log.clone();
        let hook = KeyHook::install_with(7, EscapeKeys::default(), true, Box::new(move |v| {
            sink_log.lock().unwrap().push(v);
            true
        }), || {}, |_| true)
        .expect("hook installs");
        if std::env::var_os("SECPAR_TEST_WITH_SDL").is_some_and(|v| v == "after") {
            start_sdl();
            std::thread::sleep(Duration::from_millis(500));
        }
        let key = |vk: u16, flags: u32| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0x5B, dwFlags: flags | KEYEVENTF_EXTENDEDKEY, time: 0, dwExtraInfo: 0 } },
        };
        let inputs = [key(0x5B, 0), key(0x5B, KEYEVENTF_KEYUP)];
        // Sent from another thread, like a real keyboard: Windows must reach the hook on its own.
        // SAFETY: two initialised keyboard inputs of the size passed.
        let sent = std::thread::spawn(move || unsafe { SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32) });
        let sent = { std::thread::sleep(Duration::from_millis(1)); sent };
        // This thread stays busy and never pumps messages, like a window thread drawing the stream.
        // The hook has its own thread, so Windows still calls it.
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            heartbeat();
            if let Some(active) = HOOK.lock().unwrap().as_mut() { active.flush(); }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sent.join().unwrap(), 2);
        drop(hook);
        let pairs = pairs(&log);
        assert!(pairs.starts_with(&[(0x5B, true), (0x5B, false)]), "the host got Win down and up: {pairs:?}");
    }

    /// The case that failed on every PC: Secpar's window is in front and registered for raw keyboard
    /// input as winit does it (SECPAR_TEST_RAW=notify). Win alone and Win+R sent from another thread
    /// must reach the host and open nothing locally. With SECPAR_TEST_NO_CAPTURE the registration
    /// stays and the local Start menu opens: the bug.
    /// Touches the real desktop: `cargo test --lib own_window -- --ignored`.
    #[test]
    #[ignore]
    fn system_keys_reach_the_host_when_secpar_is_in_front() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
        let class: Vec<u16> = "SecparKeyTest\0".encode_utf16().collect();
        // SAFETY: a plain window class and window owned by this test thread.
        let hwnd = unsafe {
            let wc = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), lpszClassName: class.as_ptr(), hInstance: GetModuleHandleW(std::ptr::null()), ..std::mem::zeroed() };
            RegisterClassW(&wc);
            CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 400, 300, std::ptr::null_mut(), std::ptr::null_mut(), wc.hInstance, std::ptr::null())
        };
        assert!(!hwnd.is_null());
        if let Some(flags) = std::env::var_os("SECPAR_TEST_RAW") {
            // Raw keyboard input for the window, as winit registers it.
            use windows_sys::Win32::UI::Input::*;
            let flags = match flags.to_str() { Some("sink") => RIDEV_DEVNOTIFY | RIDEV_INPUTSINK, _ => RIDEV_DEVNOTIFY };
            let devices = [
                RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: flags, hwndTarget: hwnd },
                RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: flags, hwndTarget: hwnd },
            ];
            assert_ne!(unsafe { RegisterRawInputDevices(devices.as_ptr(), 2, size_of::<RAWINPUTDEVICE>() as u32) }, 0);
        }
        if std::env::var_os("SECPAR_TEST_WITH_SDL").is_some() {
            // The app's controller thread: SDL opened and polled while the window is in front.
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                use crate::gamepad::Source as _;
                let mut sdl = crate::gamepad::sdl::Sdl::open();
                let _ = tx.send(sdl.is_some());
                let end = Instant::now() + Duration::from_secs(6);
                while Instant::now() < end {
                    if let Some(sdl) = sdl.as_mut() { sdl.poll(); }
                    std::thread::sleep(Duration::from_millis(8));
                }
            });
            eprintln!("SDL open: {}", rx.recv().unwrap());
        }
        let key = |vk: u16, up: bool| {
            let ext = matches!(vk, 0x5B | 0x5C);
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16, dwFlags: if up { KEYEVENTF_KEYUP } else { 0 } | if ext { KEYEVENTF_EXTENDEDKEY } else { 0 }, time: 0, dwExtraInfo: 0 } } }
        };
        let pump = |ms: u64| {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                heartbeat();
                let mut msg: MSG = unsafe { std::mem::zeroed() };
                // SAFETY: this thread's queue, so the test window handles its messages.
                while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    unsafe { TranslateMessage(&msg); DispatchMessageW(&msg); }
                }
                if let Some(active) = HOOK.lock().unwrap().as_mut() { active.flush(); }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // A key press lets this process take the foreground, as a click on the stream does.
        let shift = [key(0x10, false), key(0x10, true)];
        unsafe { SendInput(2, shift.as_ptr(), size_of::<INPUT>() as i32) };
        unsafe { SetForegroundWindow(hwnd) };
        pump(300);
        assert_eq!(unsafe { GetForegroundWindow() }, hwnd, "the test window is in front");
        let log: Log = Arc::default();
        let sink_log = log.clone();
        let hook = KeyHook::install_with(hwnd as usize, EscapeKeys::default(), true, Box::new(move |v| { sink_log.lock().unwrap().push(v); true }), || {}, is_foreground).expect("hook installs");
        // Injected keys other than Win stay on this computer by design (laptop Fn functions), so
        // only Win and Win+letter can be checked with SendInput.
        let chords: [&[u16]; 2] = [&[0x5B], &[0x5B, 0x52]];
        for chord in chords {
            let mut inputs: Vec<INPUT> = chord.iter().map(|vk| key(*vk, false)).collect();
            inputs.extend(chord.iter().rev().map(|vk| key(*vk, true)));
            let sent = std::thread::spawn(move || unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) });
            pump(600);
            assert_eq!(sent.join().unwrap() as usize, chord.len() * 2);
            assert_eq!(unsafe { GetForegroundWindow() }, hwnd, "nothing opened locally for {chord:x?}; host got {:x?}", pairs(&log));
        }
        drop(hook);
        let pairs = pairs(&log);
        // An injected R stays with the window (the app's window path sends it on); only Win is the hook's.
        for vk in [0x5B] {
            assert!(pairs.contains(&(vk, true)) && pairs.contains(&(vk, false)), "{vk:#x} reached the host: {pairs:x?}");
        }
        unsafe { DestroyWindow(hwnd) };
    }
}
