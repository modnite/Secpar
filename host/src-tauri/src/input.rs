//! Mouse and keyboard injection with stuck-key protection.

use crate::proto::ClientMsg;
use secpar_host_core::pen::{AsMouse, Pen};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Btn {
    Left,
    Right,
    Middle,
    X1,
    X2,
}

impl Btn {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "left" => Btn::Left,
            "right" => Btn::Right,
            "middle" => Btn::Middle,
            "x1" => Btn::X1,
            "x2" => Btn::X2,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ev {
    Move { dx: i32, dy: i32 },
    /// Absolute position on `rect` (the session's streamed display; the primary one when none), 0..=65535 on each axis.
    Abs { x: i32, y: i32, rect: Option<[i32; 4]> },
    Button { b: Btn, down: bool },
    Wheel(i32),
    HWheel(i32),
    /// `pos`: pressed by position; the active layout decides what it types.
    Key { vk: u16, down: bool, pos: Option<u8> },
    Unicode { unit: u16, down: bool },
    /// Ctrl+Alt+Del. Windows ignores it from SendInput, so it goes through SendSAS instead.
    Sas,
}

pub trait Emitter {
    fn emit(&mut self, evs: &[Ev]);
    /// A stylus on the display `rect`. False where only a mouse works.
    fn pen(&mut self, _: &Pen, _: Option<[i32; 4]>) -> bool {
        false
    }
}

#[derive(Default)]
pub struct HeldSet {
    /// Keys down by name, and the position each was pressed with: it comes up with the same one.
    keys: BTreeMap<u16, Option<u8>>,
    buttons: BTreeSet<Btn>,
}

impl HeldSet {
    pub fn press_key(&mut self, vk: u16, pos: Option<u8>) -> bool {
        if self.keys.contains_key(&vk) {
            return false;
        }
        self.keys.insert(vk, pos);
        true
    }
    pub fn release_key(&mut self, vk: u16) -> Option<Option<u8>> {
        self.keys.remove(&vk)
    }
    pub fn press_button(&mut self, b: Btn) -> bool {
        self.buttons.insert(b)
    }
    pub fn release_button(&mut self, b: Btn) -> bool {
        self.buttons.remove(&b)
    }
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }
    /// Ctrl and Alt both held, either side.
    pub fn ctrl_alt(&self) -> bool {
        let any = |vks: [u16; 3]| vks.iter().any(|v| self.keys.contains_key(v));
        any([0x11, 0xA2, 0xA3]) && any([0x12, 0xA4, 0xA5])
    }
}

/// Keys a keyboard does not repeat: modifiers and locks.
fn repeats(vk: u16) -> bool {
    !matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0x90 | 0x91 | 0xA0..=0xA5)
}

/// The positions whose key depends on the layout: digits, letters and the marks around them. The rest
/// of the keyboard goes by name, where nothing can differ.
fn types(pos: u8) -> bool {
    matches!(pos, 0x02..=0x0D | 0x10..=0x1B | 0x1E..=0x29 | 0x2B..=0x35 | 0x56)
}

/// This computer's own key repeat: delay before the first repeat, then the time between repeats.
fn repeat_timing() -> (Duration, Duration) {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETKEYBOARDDELAY, SPI_GETKEYBOARDSPEED, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let (mut delay, mut speed) = (1u32, 31u32);
    // SAFETY: both queries write one u32.
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETKEYBOARDDELAY, 0, Some(&mut delay as *mut u32 as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let _ = SystemParametersInfoW(SPI_GETKEYBOARDSPEED, 0, Some(&mut speed as *mut u32 as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    // Delay 0..=3 is 250 ms to 1 s; speed 0..=31 is about 2.5 to 30 repeats a second.
    let per_second = 2.5 + speed.min(31) as f64 * 27.5 / 31.0;
    (Duration::from_millis(250 * (u64::from(delay.min(3)) + 1)), Duration::from_secs_f64(1.0 / per_second))
}

/// A held key repeats on this computer as it would from its own keyboard. Windows never repeats
/// injected keys, and whether a client sends repeats depends on its platform (Wayland sends none,
/// for one), so the host repeats the last key held down itself and ignores the client's repeats.
/// A Linux host does the same through its compositor.
struct Typematic {
    state: Arc<(Mutex<TypematicState>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}
#[derive(Default)]
struct TypematicState {
    /// The key repeating, when its next repeat is due, and when it started.
    key: Option<((u16, Option<u8>), Instant, Instant)>,
    /// When the client last said the key is still down. None: nobody says, so it just repeats.
    heard: Option<Instant>,
    stop: bool,
}
/// Without word from the client for this long, a key stops repeating until there is some: its release
/// may be lost or held up on the way (see `secpar_host_core::word`).
const HEARD: Duration = Duration::from_millis(150);
/// A lost key-up must not type forever.
const REPEAT_AT_MOST: Duration = Duration::from_secs(30);

impl Typematic {
    fn start<E: Emitter + Send + 'static>(e: Arc<Mutex<E>>, every: Duration) -> Self {
        let state = Arc::new((Mutex::new(TypematicState::default()), Condvar::new()));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("input-repeat".into())
            .spawn(move || {
                let (lock, wake) = &*shared;
                let mut s = lock.lock().unwrap();
                let mut paused = None;
                loop {
                    if s.stop {
                        return;
                    }
                    let Some(((vk, pos), next, since)) = s.key else {
                        s = wake.wait(s).unwrap();
                        continue;
                    };
                    let now = Instant::now();
                    if now.duration_since(since) > REPEAT_AT_MOST {
                        s.key = None;
                        continue;
                    }
                    if now < next {
                        s = wake.wait_timeout(s, next - now).unwrap().0;
                        continue;
                    }
                    if s.heard.is_some_and(|at| now.duration_since(at) > HEARD) {
                        if paused != Some(since) {
                            paused = Some(since);
                            crate::log::line("input: no word from the device about the key it holds, it stops repeating");
                        }
                        s = wake.wait(s).unwrap();
                        continue;
                    }
                    // Behind by more than a beat (a busy computer): carry on from now rather than catch up.
                    let after = if next + every <= now { now + every } else { next + every };
                    s.key = Some(((vk, pos), after, since));
                    // Emit under the state lock: a key-up that stops the repeat waits for it, so no
                    // repeat can follow the key's release.
                    e.lock().unwrap().emit(&[Ev::Key { vk, down: true, pos }]);
                }
            })
            .ok();
        Typematic { state, thread }
    }
    fn set(&self, key: Option<(u16, Option<u8>)>, delay: Duration) {
        let (lock, wake) = &*self.state;
        let now = Instant::now();
        let mut s = lock.lock().unwrap();
        s.key = key.map(|key| (key, now + delay, now));
        s.heard = s.heard.map(|_| now);
        wake.notify_one();
    }
    /// The client says the key is still down.
    fn heard(&self) {
        let (lock, wake) = &*self.state;
        let mut s = lock.lock().unwrap();
        s.heard = s.heard.map(|_| Instant::now());
        wake.notify_one();
    }
    /// How long nobody has said that the key is down, once that is too long, ms.
    fn silent(&self) -> Option<u128> {
        let silent = self.state.0.lock().unwrap().heard?.elapsed();
        (silent > HEARD).then_some(silent.as_millis())
    }
    fn current(&self) -> Option<u16> {
        self.state.0.lock().unwrap().key.map(|((vk, _), ..)| vk)
    }
}
impl Drop for Typematic {
    fn drop(&mut self) {
        let (lock, wake) = &*self.state;
        lock.lock().unwrap().stop = true;
        wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A shared emitter, so the repeat thread injects through the same one.
pub struct Shared<E>(Arc<Mutex<E>>);
impl<E: Emitter> Emitter for Shared<E> {
    fn emit(&mut self, evs: &[Ev]) {
        self.0.lock().unwrap().emit(evs)
    }
    fn pen(&mut self, pen: &Pen, rect: Option<[i32; 4]>) -> bool {
        self.0.lock().unwrap().pen(pen, rect)
    }
}

/// One session's input. Dropping it releases every key and button still held.
pub struct Input<E: Emitter + Send + 'static> {
    e: Shared<E>,
    held: HeldSet,
    rect: Rect,
    typematic: Typematic,
    delay: Duration,
    /// Ctrl+Alt+Del went out and its Delete is still down.
    sas: bool,
    /// The stylus is near the picture, and what stands in for it where Windows takes no pen.
    pen_on: bool,
    pen_mouse: AsMouse,
}

impl<E: Emitter + Send + 'static> Input<E> {
    pub fn new(e: E) -> Self {
        Self::with_rect(e, Rect::default())
    }

    /// Input for one session: absolute positions land on the display that session streams.
    pub fn with_rect(e: E, rect: Rect) -> Self {
        let (delay, every) = repeat_timing();
        Self::with_timing(e, rect, delay, every)
    }

    fn with_timing(e: E, rect: Rect, delay: Duration, every: Duration) -> Self {
        let e = Arc::new(Mutex::new(e));
        let typematic = Typematic::start(e.clone(), every);
        Input { e: Shared(e), held: HeldSet::default(), rect, typematic, delay, sas: false, pen_on: false, pen_mouse: AsMouse::default() }
    }

    /// Keys repeat only while the client keeps saying they are down, with their press again.
    pub fn while_heard(self) -> Self {
        self.typematic.state.0.lock().unwrap().heard = Some(Instant::now());
        self
    }

    pub fn handle(&mut self, m: &ClientMsg) -> Result<(), &'static str> {
        match m {
            ClientMsg::MouseMove { dx, dy } => self.e.emit(&[Ev::Move { dx: *dx, dy: *dy }]),
            ClientMsg::MousePos { x, y } => {
                let rect = *self.rect.lock().unwrap();
                self.e.emit(&[Ev::Abs { x: (x * 65535.0).round() as i32, y: (y * 65535.0).round() as i32, rect }])
            }
            ClientMsg::Pen(pen) => {
                let rect = *self.rect.lock().unwrap();
                let events = if self.e.pen(pen, rect) {
                    self.pen_mouse.release().into_iter().collect()
                } else {
                    self.pen_mouse.events(pen)
                };
                self.pen_on = pen.on;
                for m in &events {
                    self.handle(m)?;
                }
            }
            ClientMsg::MouseScroll { dy, dx } => {
                let evs: Vec<Ev> = [(*dy != 0).then_some(Ev::Wheel(*dy)), (*dx != 0).then_some(Ev::HWheel(*dx))]
                    .into_iter()
                    .flatten()
                    .collect();
                self.e.emit(&evs)
            }
            ClientMsg::MouseButton { b, down } => {
                let b = Btn::parse(b).ok_or("bad_request")?;
                if *down { self.held.press_button(b) } else { self.held.release_button(b) };
                self.e.emit(&[Ev::Button { b, down: *down }])
            }
            ClientMsg::Key { vk, down, pos } => {
                let pos = pos.filter(|pos| types(*pos));
                let vk = u16::try_from(*vk).ok().filter(|v| (1..=254).contains(v)).ok_or("bad_request")?;
                if *down {
                    // Delete with Ctrl and Alt held: the secure attention sequence, not a key.
                    if vk == 0x2E && (self.sas || self.held.ctrl_alt()) {
                        if !std::mem::replace(&mut self.sas, true) {
                            self.e.emit(&[Ev::Sas]);
                        }
                        return Ok(());
                    }
                    // The client's own repeat of a held key: this computer repeats it already.
                    if !self.held.press_key(vk, pos) {
                        if self.typematic.current() == Some(vk) {
                            self.typematic.heard();
                        }
                        return Ok(());
                    }
                    self.e.emit(&[Ev::Key { vk, down: true, pos }]);
                    // Only the last key pressed repeats, as on a real keyboard.
                    self.typematic.set(repeats(vk).then_some((vk, pos)), self.delay);
                } else {
                    // A Delete that went out as Ctrl+Alt+Del was never pressed here.
                    if vk == 0x2E {
                        self.sas = false;
                    }
                    let held = self.held.release_key(vk);
                    if held.is_none() && vk == 0x2E {
                        return Ok(());
                    }
                    if self.typematic.current() == Some(vk) {
                        if let Some(ms) = self.typematic.silent() {
                            crate::log::line(&format!("input: a held key came up after {ms} ms without word from the device"));
                        }
                        self.typematic.set(None, self.delay);
                    }
                    self.e.emit(&[Ev::Key { vk, down: false, pos: held.unwrap_or(pos) }]);
                }
            }
            ClientMsg::Text { s } => {
                let mut evs = Vec::new();
                for ch in s.chars().filter(|c| *c != '\r') {
                    if ch == '\n' {
                        evs.extend([Ev::Key { vk: 0x0D, down: true, pos: None }, Ev::Key { vk: 0x0D, down: false, pos: None }]);
                    } else {
                        for unit in ch.encode_utf16(&mut [0; 2]) {
                            evs.extend([Ev::Unicode { unit: *unit, down: true }, Ev::Unicode { unit: *unit, down: false }]);
                        }
                    }
                }
                self.e.emit(&evs)
            }
            _ => return Err("unsupported"),
        }
        Ok(())
    }

    pub fn release_all(&mut self) {
        self.typematic.set(None, self.delay);
        self.sas = false;
        if self.pen_on {
            let _ = self.handle(&ClientMsg::Pen(Pen::default()));
        }
        let held = std::mem::take(&mut self.held);
        let evs: Vec<Ev> = held
            .keys
            .into_iter()
            .map(|(vk, pos)| Ev::Key { vk, down: false, pos })
            .chain(held.buttons.into_iter().map(|b| Ev::Button { b, down: false }))
            .collect();
        if !evs.is_empty() {
            self.e.emit(&evs);
        }
    }
}

impl<E: Emitter + Send + 'static> Drop for Input<E> {
    fn drop(&mut self) {
        self.release_all();
    }
}

/// Keys that need KEYEVENTF_EXTENDEDKEY to be told apart from their numpad/left twins.
pub fn is_extended(vk: u16) -> bool {
    matches!(vk, 0x03 | 0x21..=0x28 | 0x2C..=0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5 | 0xA6..=0xB7)
}

/// The display one session streams, in desktop coordinates (left, top, right, bottom), while it
/// streams. Each session has its own, so two windows on two displays each point at their own.
pub type Rect = std::sync::Arc<std::sync::Mutex<Option<[i32; 4]>>>;

fn abs(x: i32, y: i32, rect: Option<[i32; 4]>) -> INPUT {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN};
    let Some([l, t, r, b]) = rect else { return mouse(x, y, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE) };
    // SAFETY: plain metric queries.
    let (vx, vy, vw, vh) = unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
    };
    let (nx, ny) = to_virtual(x, y, [l, t, r, b], [vx, vy, vw, vh]);
    mouse(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)
}

/// 0..=65535 on `display` → 0..=65535 on the virtual desktop `virt` (x, y, width, height).
fn to_virtual(x: i32, y: i32, [l, t, r, b]: [i32; 4], [vx, vy, vw, vh]: [i32; 4]) -> (i32, i32) {
    let px = l as f64 + x as f64 / 65535.0 * (r - l - 1) as f64;
    let py = t as f64 + y as f64 / 65535.0 * (b - t - 1) as f64;
    (((px - vx as f64) * 65535.0 / (vw - 1).max(1) as f64).round() as i32, ((py - vy as f64) * 65535.0 / (vh - 1).max(1) as f64).round() as i32)
}

/// The real emitter: `SendInput`.
pub struct SendInputEmitter;

impl Emitter for SendInputEmitter {
    fn pen(&mut self, pen: &Pen, rect: Option<[i32; 4]>) -> bool {
        crate::win::desk::follow();
        crate::win::desk::keep_awake();
        crate::pen::inject(pen, rect)
    }
    fn emit(&mut self, evs: &[Ev]) {
        // the lock screen and UAC prompts live on another desktop: inject where the user sees
        crate::win::desk::follow();
        crate::win::desk::keep_awake();
        if evs.contains(&Ev::Sas) {
            send_sas();
        }
        let inputs: Vec<INPUT> = evs.iter().filter(|e| **e != Ev::Sas).map(to_input).collect();
        if inputs.is_empty() {
            return;
        }
        // SAFETY: `inputs` is a valid slice of initialised INPUT structs.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                crate::log::line(&format!("input: SendInput injected {sent}/{} ({:?})", inputs.len(), std::io::Error::last_os_error()));
            }
        }
    }
}

/// Ctrl+Alt+Del on this computer: SendSAS from sas.dll. The host runs as SYSTEM; the
/// SoftwareSASGeneration policy must allow services (1 or 3), so it is set once when unset.
fn send_sas() {
    use windows::core::{s, w};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static POLICY: std::sync::Once = std::sync::Once::new();
    POLICY.call_once(|| {
        let key = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
        let set = std::process::Command::new("reg")
            .args(["query", key, "/v", "SoftwareSASGeneration"])
            .output()
            .is_ok_and(|o| o.status.success());
        if !set {
            let _ = std::process::Command::new("reg")
                .args(["add", key, "/v", "SoftwareSASGeneration", "/t", "REG_DWORD", "/d", "3", "/f"])
                .output();
        }
    });
    // SAFETY: sas.dll's SendSAS takes one BOOL (FALSE: called by a service, not an app).
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("sas.dll")) else {
            crate::log::line("input: Ctrl+Alt+Del: sas.dll not found");
            return;
        };
        let Some(f) = GetProcAddress(lib, s!("SendSAS")) else {
            crate::log::line("input: Ctrl+Alt+Del: no SendSAS");
            return;
        };
        let send: unsafe extern "system" fn(i32) = std::mem::transmute(f);
        send(0);
    }
    crate::log::line("input: Ctrl+Alt+Del sent");
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

/// Tags keys this host injects for a remote user, so a Secpar client's keyboard hook on the same
/// computer leaves them alone.
pub const INJECTED_BY_SECPAR: usize = 0x5EC0_4A11;

fn key(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INJECTED_BY_SECPAR } },
    }
}

fn to_input(ev: &Ev) -> INPUT {
    match *ev {
        Ev::Move { dx, dy } => mouse(dx, dy, 0, MOUSEEVENTF_MOVE),
        Ev::Abs { x, y, rect } => abs(x, y, rect),
        Ev::Wheel(v) => mouse(0, 0, v, MOUSEEVENTF_WHEEL),
        Ev::HWheel(v) => mouse(0, 0, v, MOUSEEVENTF_HWHEEL),
        Ev::Button { b, down } => {
            let (flags, data) = match (b, down) {
                (Btn::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                (Btn::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
                (Btn::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                (Btn::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (Btn::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                (Btn::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (Btn::X1, true) => (MOUSEEVENTF_XDOWN, 1),
                (Btn::X1, false) => (MOUSEEVENTF_XUP, 1),
                (Btn::X2, true) => (MOUSEEVENTF_XDOWN, 2),
                (Btn::X2, false) => (MOUSEEVENTF_XUP, 2),
            };
            mouse(0, 0, data, flags)
        }
        Ev::Key { pos: Some(pos), down, .. } => {
            key(0, u16::from(pos), if down { KEYEVENTF_SCANCODE } else { KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP })
        }
        Ev::Key { vk, down, pos: None } => {
            // SAFETY: pure lookup in the active keyboard layout.
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
            let mut f = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
            if is_extended(vk) {
                f |= KEYEVENTF_EXTENDEDKEY;
            }
            key(vk, scan, f)
        }
        Ev::Unicode { unit, down } => key(0, unit, if down { KEYEVENTF_UNICODE } else { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP }),
        Ev::Sas => unreachable!("Ctrl+Alt+Del goes through SendSAS"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::ClientMsg;

    #[test]
    fn abs_maps_onto_the_streamed_display() {
        // two 1920x1080 displays side by side, the second one streamed
        let (d, v) = ([1920, 0, 3840, 1080], [0, 0, 3840, 1080]);
        assert_eq!(to_virtual(0, 0, d, v), (32776, 0));
        assert_eq!(to_virtual(65535, 65535, d, v), (65535, 65535));
        // a display left of the primary: negative desktop coordinates
        assert_eq!(to_virtual(0, 0, [-1920, 0, 0, 1080], [-1920, 0, 3840, 1080]), (0, 0));
    }
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Rec(Arc<Mutex<Vec<Ev>>>);
    impl Emitter for Rec {
        fn emit(&mut self, evs: &[Ev]) {
            self.0.lock().unwrap().extend_from_slice(evs);
        }
    }

    fn keys(rec: &Rec) -> Vec<(u16, bool)> {
        rec.0.lock().unwrap().iter().filter_map(|e| match *e { Ev::Key { vk, down, .. } => Some((vk, down)), _ => None }).collect()
    }

    #[test]
    fn a_held_key_repeats_here_and_client_repeats_are_dropped() {
        let rec = Rec::default();
        let mut i = Input::with_timing(rec.clone(), Rect::default(), Duration::from_millis(60), Duration::from_millis(20));
        i.handle(&ClientMsg::Key { vk: 0x08, down: true, pos: None }).unwrap();
        // A client that does send repeats: none of them reach the computer twice.
        i.handle(&ClientMsg::Key { vk: 0x08, down: true, pos: None }).unwrap();
        assert_eq!(keys(&rec), vec![(0x08, true)]);
        std::thread::sleep(Duration::from_millis(150));
        i.handle(&ClientMsg::Key { vk: 0x08, down: false, pos: None }).unwrap();
        let got = keys(&rec);
        let repeats = got.iter().filter(|k| **k == (0x08, true)).count();
        assert!(repeats >= 3, "repeated after the delay: {got:?}");
        assert_eq!(got.last(), Some(&(0x08, false)));
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(keys(&rec).len(), got.len(), "nothing after the release");
    }

    #[test]
    fn a_key_whose_release_is_held_up_stops_repeating() {
        let rec = Rec::default();
        let mut i = Input::with_timing(rec.clone(), Rect::default(), Duration::from_millis(250), Duration::from_millis(20)).while_heard();
        let key = |down| ClientMsg::Key { vk: 0x49, down, pos: None };
        // A tap whose release takes a second to arrive: one letter.
        i.handle(&key(true)).unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        i.handle(&key(false)).unwrap();
        assert_eq!(keys(&rec), vec![(0x49, true), (0x49, false)]);
        // Really held, and said so: it repeats, stops with the word, and goes on with it.
        rec.0.lock().unwrap().clear();
        let hold = |i: &mut Input<Rec>, times| {
            for _ in 0..times {
                i.handle(&key(true)).unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        hold(&mut i, 10);
        let first = keys(&rec).len();
        assert!(first >= 5, "{first}");
        std::thread::sleep(Duration::from_millis(400));
        let silent = keys(&rec).len();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(keys(&rec).len(), silent, "nothing typed without word");
        hold(&mut i, 6);
        assert!(keys(&rec).len() >= silent + 5);
    }

    #[test]
    fn quick_presses_of_one_key_all_count() {
        // A phone's keyboard app deletes with a press and release for each letter.
        let rec = Rec::default();
        let mut i = Input::with_timing(rec.clone(), Rect::default(), Duration::from_millis(250), Duration::from_millis(20)).while_heard();
        for _ in 0..20 {
            i.handle(&ClientMsg::Key { vk: 0x08, down: true, pos: None }).unwrap();
            i.handle(&ClientMsg::Key { vk: 0x08, down: false, pos: None }).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(keys(&rec), [(0x08, true), (0x08, false)].repeat(20));
    }

    #[test]
    fn a_key_pressed_by_position_repeats_and_comes_up_by_it() {
        let rec = Rec::default();
        let mut i = Input::with_timing(rec.clone(), Rect::default(), Duration::from_millis(30), Duration::from_millis(10));
        let all = |pos| rec.0.lock().unwrap().iter().all(|e| matches!(e, Ev::Key { pos: p, .. } if *p == pos));
        i.handle(&ClientMsg::Key { vk: 0x51, down: true, pos: Some(0x10) }).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        // Let go without a position, as when nothing is heard from the client.
        i.handle(&ClientMsg::Key { vk: 0x51, down: false, pos: None }).unwrap();
        assert!(all(Some(0x10)) && keys(&rec).last() == Some(&(0x51, false)));
        // Only keys that a layout moves: Enter goes by name.
        rec.0.lock().unwrap().clear();
        i.handle(&ClientMsg::Key { vk: 0x0D, down: true, pos: Some(0x1C) }).unwrap();
        assert!(all(None));
    }

    #[test]
    fn modifiers_do_not_repeat_and_a_new_key_takes_over() {
        let rec = Rec::default();
        let mut i = Input::with_timing(rec.clone(), Rect::default(), Duration::from_millis(30), Duration::from_millis(10));
        i.handle(&ClientMsg::Key { vk: 0xA0, down: true, pos: None }).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(keys(&rec), vec![(0xA0, true)]);
        i.handle(&ClientMsg::Key { vk: 0x41, down: true, pos: None }).unwrap();
        i.handle(&ClientMsg::Key { vk: 0x42, down: true, pos: None }).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        i.handle(&ClientMsg::Key { vk: 0x41, down: false, pos: None }).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        drop(i);
        let got = keys(&rec);
        assert!(!got[3..].contains(&(0x41, true)), "only the last key pressed repeats: {got:?}");
        assert!(got.iter().filter(|k| **k == (0x42, true)).count() >= 3);
    }

    #[test]
    fn ctrl_alt_del_goes_out_as_the_secure_attention_sequence() {
        let rec = Rec::default();
        let mut i = Input::with_timing(rec.clone(), Rect::default(), Duration::from_secs(5), Duration::from_secs(5));
        for (vk, down) in [(0xA2, true), (0xA4, true), (0x2E, true), (0x2E, true), (0x2E, false), (0xA4, false), (0xA2, false)] {
            i.handle(&ClientMsg::Key { vk, down, pos: None }).unwrap();
        }
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got.iter().filter(|e| **e == Ev::Sas).count(), 1, "{got:?}");
        assert!(!keys(&rec).iter().any(|k| k.0 == 0x2E), "Delete itself never reaches this computer");
        // Delete alone is still Delete.
        let rec = Rec::default();
        let mut i = Input::with_timing(rec.clone(), Rect::default(), Duration::from_secs(5), Duration::from_secs(5));
        i.handle(&ClientMsg::Key { vk: 0x2E, down: true, pos: None }).unwrap();
        i.handle(&ClientMsg::Key { vk: 0x2E, down: false, pos: None }).unwrap();
        assert_eq!(keys(&rec), vec![(0x2E, true), (0x2E, false)]);
    }

    #[test]
    fn held_set_bookkeeping() {
        let mut h = HeldSet::default();
        assert!(h.press_key(16, None));
        assert!(!h.press_key(16, None), "repeat is not a new press");
        assert!(h.release_key(16).is_some());
        assert!(h.release_key(16).is_none());
        assert!(h.press_button(Btn::Left));
        assert!(h.release_button(Btn::Left));
        assert!(h.is_empty());
    }

    #[test]
    fn releases_held_on_drop() {
        let rec = Rec::default();
        {
            let mut i = Input::new(rec.clone());
            i.handle(&ClientMsg::Key { vk: 16, down: true, pos: None }).unwrap();
            i.handle(&ClientMsg::MouseButton { b: "left".into(), down: true }).unwrap();
            i.handle(&ClientMsg::Key { vk: 65, down: true, pos: None }).unwrap();
            i.handle(&ClientMsg::Key { vk: 65, down: false, pos: None }).unwrap();
            rec.0.lock().unwrap().clear();
        }
        assert_eq!(
            *rec.0.lock().unwrap(),
            vec![Ev::Key { vk: 16, down: false, pos: None }, Ev::Button { b: Btn::Left, down: false }]
        );
    }

    #[test]
    fn maps_messages_to_events() {
        let rec = Rec::default();
        let mut i = Input::new(rec.clone());
        i.handle(&ClientMsg::MouseMove { dx: -3, dy: 12 }).unwrap();
        i.handle(&ClientMsg::MousePos { x: 0.5, y: 1.0 }).unwrap();
        i.handle(&ClientMsg::MouseScroll { dy: 120, dx: -120 }).unwrap();
        i.handle(&ClientMsg::MouseButton { b: "x2".into(), down: true }).unwrap();
        i.handle(&ClientMsg::MouseButton { b: "x2".into(), down: false }).unwrap();
        i.handle(&ClientMsg::Text { s: "a\n😀".into() }).unwrap();
        assert_eq!(
            *rec.0.lock().unwrap(),
            vec![
                Ev::Move { dx: -3, dy: 12 },
                Ev::Abs { x: 32768, y: 65535, rect: None },
                Ev::Wheel(120),
                Ev::HWheel(-120),
                Ev::Button { b: Btn::X2, down: true },
                Ev::Button { b: Btn::X2, down: false },
                Ev::Unicode { unit: 'a' as u16, down: true },
                Ev::Unicode { unit: 'a' as u16, down: false },
                Ev::Key { vk: 0x0D, down: true, pos: None },
                Ev::Key { vk: 0x0D, down: false, pos: None },
                Ev::Unicode { unit: 0xD83D, down: true },
                Ev::Unicode { unit: 0xD83D, down: false },
                Ev::Unicode { unit: 0xDE00, down: true },
                Ev::Unicode { unit: 0xDE00, down: false },
            ]
        );
    }

    #[test]
    fn rejects_bad_button_and_key() {
        let mut i = Input::new(Rec::default());
        assert_eq!(i.handle(&ClientMsg::MouseButton { b: "fourth".into(), down: true }), Err("bad_request"));
        assert_eq!(i.handle(&ClientMsg::Key { vk: 0, down: true, pos: None }), Err("bad_request"));
        assert_eq!(i.handle(&ClientMsg::Key { vk: 256, down: true, pos: None }), Err("bad_request"));
    }

    #[test]
    fn extended_keys() {
        assert!(is_extended(0x25)); // left arrow
        assert!(is_extended(0x5B)); // left win
        assert!(is_extended(0xA3)); // right ctrl
        assert!(!is_extended(0x41));
        assert!(!is_extended(0xA2)); // left ctrl
    }
}
