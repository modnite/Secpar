//! System keys on X11: while a focused stream accepts keys, Secpar grabs the keyboard for its own
//! window, so Alt+Tab, Super and the desktop's other shortcuts reach the host as they do through the
//! Windows hook and Wayland's shortcut inhibitor. The grab is made on a connection of our own, so its
//! key events come here and never through winit, in the order they were typed.
use crate::keys::{EscapeKeys, Filter};
use crate::keys::Output;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, GrabStatus};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

/// X keycodes are evdev codes plus 8.
fn vk(keycode: u8) -> Option<u16> {
    secpar_host_linux::input::virtual_key(u32::from(keycode).checked_sub(8)?)
}

pub struct Keyboard {
    connection: RustConnection,
    window: u32,
    grabbed: bool,
    filter: Option<Filter>,
    escape: EscapeKeys,
    /// When a refused grab (another program holds the keyboard) may be tried again.
    retry: Instant,
    watcher: Option<Watcher>,
}

/// Wakes the window when a grabbed key arrives: winit never sees those. It only watches the
/// socket; the window's own thread still reads the keys, in order.
struct Watcher {
    stop: Arc<AtomicBool>,
    read: Arc<AtomicBool>,
    thread: std::thread::Thread,
}
impl Watcher {
    fn start(connection: &RustConnection, ctx: eframe::egui::Context) -> Option<Self> {
        let socket = connection.stream().as_fd().try_clone_to_owned().ok()?;
        let (stop, read) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
        let (stopped, was_read) = (stop.clone(), read.clone());
        let handle = std::thread::Builder::new().name("x11-keys".into()).spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                if !readable(&socket, Duration::from_millis(500)) { continue; }
                was_read.store(false, Ordering::Release);
                crate::present::draw_once(&ctx);
                // The keys stay in the socket until the next frame reads them.
                let asked = Instant::now();
                while !was_read.load(Ordering::Acquire) && !stopped.load(Ordering::Acquire) && asked.elapsed() < Duration::from_millis(100) {
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            }
        }).ok()?;
        Some(Self { stop, read, thread: handle.thread().clone() })
    }
    fn keys_read(&self) {
        self.read.store(true, Ordering::Release);
        self.thread.unpark();
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.unpark();
    }
}
/// Whether `socket` has something to read within `wait`.
fn readable(socket: &impl AsFd, wait: Duration) -> bool {
    use std::os::fd::AsRawFd;
    let mut poll = libc::pollfd { fd: socket.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd for the length of the call.
    let ready = unsafe { libc::poll(&mut poll, 1, wait.as_millis() as i32) };
    if ready < 0 || poll.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        // The display is gone; do not spin until the window closes.
        std::thread::sleep(wait);
        return false;
    }
    ready > 0
}

impl Keyboard {
    /// Only for a window on an X11 display (XWayland windows included).
    pub fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        let window = match cc.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(w) => u32::try_from(w.window).ok()?,
            RawWindowHandle::Xcb(w) => w.window.get(),
            _ => return None,
        };
        let (connection, _) = RustConnection::connect(None).ok()?;
        // Held keys repeat as presses alone, without the release X sends between them by default:
        // the filter then sends repeats on to the host (Windows hosts do not repeat injected keys).
        if connection.xkb_use_extension(1, 0).ok().and_then(|c| c.reply().ok()).is_some_and(|r| r.supported) {
            let flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
            let none = xkb::BoolCtrl::from(0u32);
            let _ = connection
                .xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), flag, flag, none, none, none)
                .map(|c| c.reply());
        }
        Some(Self { connection, window, grabbed: false, filter: None, escape: EscapeKeys::default(), retry: Instant::now(), watcher: None })
    }

    fn ungrab(&mut self, out: &mut Vec<Output>) {
        if let Some(mut filter) = self.filter.take() {
            out.extend(filter.release_all().into_iter().map(|(vk, down)| Output::Key(vk, down)));
        }
        self.watcher = None;
        if std::mem::take(&mut self.grabbed) {
            let _ = self.connection.ungrab_keyboard(x11rb::CURRENT_TIME);
            let _ = self.connection.flush();
        }
    }

    fn grab(&mut self) {
        if Instant::now() < self.retry {
            return;
        }
        let status = self
            .connection
            .grab_keyboard(false, self.window, x11rb::CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.status);
        if status != Some(GrabStatus::SUCCESS) {
            self.retry = Instant::now() + Duration::from_millis(250);
            return;
        }
        // Keys already down stay with this computer until they come up, as with the hook.
        let down: Vec<u16> = self
            .connection
            .query_keymap()
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                (0..256usize)
                    .filter(|code| r.keys[code / 8] & (1 << (code % 8)) != 0)
                    .filter_map(|code| vk(code as u8))
                    .collect()
            })
            .unwrap_or_default();
        self.filter = Some(Filter::new(self.escape, true, down));
        self.grabbed = true;
        self.learn_layout();
    }

    /// What the keys type in the layout in use, for hosts that go by position.
    fn learn_layout(&self) {
        let group = self.connection.xkb_get_state(xkb::ID::USE_CORE_KBD.into()).ok().and_then(|c| c.reply().ok()).map_or(0, |r| usize::from(u8::from(r.group)));
        // Keycodes 10 to 61: the digits to the slash.
        let Some(map) = self.connection.get_keyboard_mapping(10, 52).ok().and_then(|c| c.reply().ok()) else { return };
        let per = usize::from(map.keysyms_per_keycode);
        crate::layout::learn(|pos| {
            let at = usize::from(pos.checked_sub(2)?) * per;
            // Two symbols a group: plain and with Shift. A missing group is the first one.
            let symbol = |group: usize| if group * 2 < per { map.keysyms.get(at + group * 2).copied().filter(|k| *k != 0) } else { None };
            crate::layout::of_keysym(symbol(group).or_else(|| symbol(0))?)
        });
    }

    pub fn update(&mut self, wanted: bool, escape: EscapeKeys, ctx: &eframe::egui::Context) -> (bool, Vec<Output>) {
        let mut out = Vec::new();
        if escape != self.escape {
            self.ungrab(&mut out);
            self.escape = escape;
        }
        if !wanted {
            self.ungrab(&mut out);
        } else if !self.grabbed {
            self.grab();
            if self.grabbed { self.watcher = Watcher::start(&self.connection, ctx.clone()); }
        }
        loop {
            let event = match self.connection.poll_for_event() {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(_) => {
                    self.grabbed = false;
                    self.filter = None;
                    break;
                }
            };
            let (keycode, down) = match event {
                Event::KeyPress(e) => (e.detail, true),
                Event::KeyRelease(e) => (e.detail, false),
                _ => continue,
            };
            let (Some(vk), Some(filter)) = (vk(keycode), self.filter.as_mut()) else { continue };
            let verdict = filter.key(vk, down);
            out.extend(verdict.send.into_iter().map(|(vk, down)| Output::Key(vk, down)));
            if let Some(action) = verdict.escape {
                out.push(Output::Escape(action));
            }
        }
        let _ = self.connection.flush();
        if !self.grabbed { self.watcher = None; }
        if let Some(watcher) = &self.watcher { watcher.keys_read(); }
        (self.grabbed, out)
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        let mut out = Vec::new();
        self.ungrab(&mut out);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn x_keycodes_are_evdev_codes_plus_eight() {
        assert_eq!(super::vk(38), Some(0x41)); // A
        assert_eq!(super::vk(133), Some(0x5B)); // left Super
        assert_eq!(super::vk(64), Some(0xA4)); // left Alt
        assert_eq!(super::vk(5), None);
    }
}
