//! Input is confined to the exact consented portal session used for capture. The one exception is
//! the owner's own session while the desktop is locked: the lock screen ignores portal input, so
//! the owner's keys and pointer then go through a virtual keyboard and pointer (uinput) instead.
use crate::portal::Portal;
use crate::uinput::{Desk, DESK_RANGE};
use ashpd::desktop::remote_desktop::{Axis, KeyState};
use crate::pointer::{absolute, to_stream, CursorMode, Space, Tracker};
use secpar_host_core::pen::{AsMouse, Pen};
use secpar_host_core::proto::ClientMsg;
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

pub struct Input {
    portal: Arc<Portal>,
    keys: BTreeSet<i32>,
    buttons: BTreeSet<i32>,
    /// Where the remote pointer is. Only reported to the client when the frames do not carry it.
    tracker: Tracker,
    /// The encoded picture size, which follows live resizes.
    stream: Arc<AtomicU64>,
    /// The newest pointer position for the sender task. Only the latest is delivered, so a burst
    /// of moves never queues up behind the desktop's answers.
    moves: Option<tokio::sync::watch::Sender<(f64, f64)>>,
    /// The owner's session (not a friend's): only it may type into the lock screen.
    owner: bool,
    /// Whether the last input went to the lock screen.
    was_locked: bool,
    /// The virtual keyboard and pointer, made the first time the owner meets the lock screen.
    desk: Option<(Desk, Desk)>,
    desk_failed: bool,
    desk_keys: BTreeSet<u16>,
    desk_buttons: BTreeSet<u16>,
    /// The newest key held that the desktop repeats, and whether it was let go for want of word from
    /// the device.
    last: Option<(u16, Instant)>,
    paused: bool,
    /// The stylus, once one came: the tablet it draws on, and the mouse until the desktop has seen that.
    tablet: Option<(Desk, std::time::Instant)>,
    tablet_failed: bool,
    pen_mouse: AsMouse,
}
/// Keys a desktop repeats while they are held: not modifiers and locks.
fn repeats(code: u16) -> bool {
    !matches!(code, 29 | 42 | 54 | 56 | 58 | 69 | 70 | 97 | 100 | 125 | 126)
}
/// A picture size shared between the video thread and the input task.
pub fn pack_size(w: u32, h: u32) -> u64 {
    (w as u64) << 32 | h as u64
}
impl Input {
    pub fn new(portal: Arc<Portal>, stream: Arc<AtomicU64>, owner: bool) -> Self {
        Self {
            tracker: Tracker::new((portal.width, portal.height)),
            portal,
            keys: BTreeSet::new(),
            buttons: BTreeSet::new(),
            stream,
            moves: None,
            owner,
            was_locked: false,
            desk: None,
            desk_failed: false,
            desk_keys: BTreeSet::new(),
            desk_buttons: BTreeSet::new(),
            last: None,
            paused: false,
            tablet: None,
            tablet_failed: false,
            pen_mouse: AsMouse::default(),
        }
    }
    /// The virtual devices, made on first use. None when /dev/uinput cannot be used: input then
    /// goes to the portal as before.
    fn desk(&mut self) -> Option<&mut (Desk, Desk)> {
        if self.desk.is_none() && !self.desk_failed {
            match Desk::keyboard().and_then(|k| Ok((k, Desk::pointer()?))) {
                Ok(devices) => self.desk = Some(devices),
                Err(_) => self.desk_failed = true,
            }
        }
        self.desk.as_mut()
    }
    /// Whether the tablet took the pen. It covers the whole desktop, so only with one screen, the
    /// streamed one.
    fn pen(&mut self, pen: &Pen) -> bool {
        if self.tablet.is_none() && !self.tablet_failed {
            let size = (self.portal.width, self.portal.height);
            match crate::uinput::one_screen(size).then(|| Desk::tablet(size)) {
                Some(Ok(tablet)) => self.tablet = Some((tablet, std::time::Instant::now())),
                _ => self.tablet_failed = true,
            }
        }
        // The desktop takes a moment to find a new device, and doesn't see what came before.
        match &self.tablet {
            Some((tablet, made)) if made.elapsed() >= std::time::Duration::from_millis(700) => tablet.pen(pen).is_ok(),
            _ => false,
        }
    }
    /// Releases what is held on the virtual devices.
    fn release_desk(&mut self) {
        if let Some((keyboard, pointer)) = &self.desk {
            for code in std::mem::take(&mut self.desk_keys) {
                let _ = keyboard.key(code, false);
            }
            for button in std::mem::take(&mut self.desk_buttons) {
                let _ = pointer.key(button, false);
            }
        }
    }
    /// The owner's input while the desktop is locked, through the virtual devices.
    fn apply_locked(&mut self, message: ClientMsg) {
        let (w, h) = (self.portal.width, self.portal.height);
        match message.sanitize() {
            ClientMsg::MouseMove { dx, dy } => {
                if !self.tracker.known() {
                    self.tracker.set(self.tracker.center());
                }
                self.tracker.relative(dx, dy);
                let (x, y) = desk_pos(self.tracker.pos(), (w, h));
                if let Some((_, pointer)) = self.desk() {
                    let _ = pointer.to(x, y);
                }
            }
            ClientMsg::MousePos { x, y } => {
                let pos = absolute(x, y, (w, h));
                self.tracker.set(pos);
                let (x, y) = desk_pos(pos, (w, h));
                if let Some((_, pointer)) = self.desk() {
                    let _ = pointer.to(x, y);
                }
            }
            ClientMsg::MouseButton { b, down } => {
                let Some(button) = button_code(&b) else { return };
                let button = button as u16;
                if down {
                    self.desk_buttons.insert(button);
                } else {
                    self.desk_buttons.remove(&button);
                }
                if let Some((_, pointer)) = self.desk() {
                    let _ = pointer.key(button, down);
                }
            }
            ClientMsg::MouseScroll { dx, dy } => {
                if let Some((_, pointer)) = self.desk() {
                    let _ = pointer.wheel(dx, dy);
                }
            }
            ClientMsg::Key { vk, down, .. } => {
                let Some(code) = evdev_key(vk) else { return };
                let code = code as u16;
                if down {
                    // A repeat from the device: the compositor already repeats held keys.
                    if !self.desk_keys.insert(code) {
                        return;
                    }
                } else {
                    self.desk_keys.remove(&code);
                }
                if self.newest(code, down) {
                    return;
                }
                if let Some((keyboard, _)) = self.desk() {
                    let _ = keyboard.key(code, down);
                }
            }
            ClientMsg::Text { s: text } => {
                let Some((keyboard, _)) = self.desk() else { return };
                for (code, shift) in text.chars().take(1000).filter_map(char_key) {
                    if shift {
                        let _ = keyboard.key(SHIFT, true);
                    }
                    let _ = keyboard.key(code, true);
                    let _ = keyboard.key(code, false);
                    if shift {
                        let _ = keyboard.key(SHIFT, false);
                    }
                }
            }
            _ => {}
        }
    }
    /// Moves the pointer to `pos` without waiting for the desktop.
    fn move_to(&mut self, pos: (f64, f64)) {
        if let Some(moves) = &self.moves {
            moves.send_replace(pos);
            return;
        }
        let (tx, mut rx) = tokio::sync::watch::channel(pos);
        rx.mark_changed();
        let portal = self.portal.clone();
        tokio::spawn(async move {
            while rx.changed().await.is_ok() {
                let (x, y) = *rx.borrow_and_update();
                if portal.is_closed() {
                    break;
                }
                let _ = portal
                    .remote
                    .notify_pointer_motion_absolute(&portal.session, portal.node_id, x, y, Default::default())
                    .await;
            }
        });
        self.moves = Some(tx);
    }
    /// The pointer position in stream pixels once after it moved. None when the compositor paints the
    /// pointer into the video itself: the client must then draw nothing of its own.
    pub fn take_pos(&mut self) -> Option<(i32, i32)> {
        let pos = self.tracker.take()?;
        // The compositor's own report wins once it comes: it also follows the host's own mouse.
        if self.portal.cursor == CursorMode::Embedded || self.portal.cursor == CursorMode::Metadata && self.portal.pointer.live() {
            return None;
        }
        let packed = self.stream.load(Ordering::Relaxed);
        let stream = ((packed >> 32) as u32, packed as u32);
        let space = Space { logical: (self.portal.width, self.portal.height), stream };
        Some(to_stream(pos, &space))
    }
    pub async fn apply(&mut self, message: ClientMsg) -> Result<(), String> {
        let ClientMsg::Pen(pen) = message else { return self.apply_one(message).await };
        let pen = pen.sanitize();
        let locked = self.owner && crate::lock::locked();
        let events = if !locked && self.pen(&pen) {
            self.pen_mouse.release().into_iter().collect()
        } else {
            self.pen_mouse.events(&pen)
        };
        for message in events {
            self.apply_one(message).await?;
        }
        Ok(())
    }
    async fn apply_one(&mut self, message: ClientMsg) -> Result<(), String> {
        if self.portal.is_closed() {
            return Err("Desktop sharing was closed.".into());
        }
        let locked = self.owner && crate::lock::locked() && self.desk().is_some();
        if locked != self.was_locked {
            // Nothing stays held on the side the input is leaving.
            if locked {
                self.release_portal().await
            } else {
                self.release_desk()
            }
            self.was_locked = locked;
            (self.last, self.paused) = (None, false);
        }
        if locked {
            self.apply_locked(message);
            return Ok(());
        }
        let p = self.portal.clone();
        let s = &p.session;
        let state = |down| {
            if down {
                KeyState::Pressed
            } else {
                KeyState::Released
            }
        };
        let result = match message.sanitize() {
            ClientMsg::MouseMove { dx, dy } => {
                // The compositor will not say where its pointer is, so a relative move is only
                // followed from a place we put it: the middle of the monitor, once per session.
                if !self.tracker.known() {
                    self.tracker.set(self.tracker.center());
                }
                // Each move is sent as the absolute place it leads to. A relative move would get the
                // desktop's pointer acceleration, and the real pointer would drift away from the
                // cursor the device draws from this position.
                self.tracker.relative(dx, dy);
                let pos = self.tracker.pos();
                self.move_to(pos);
                Ok(())
            }
            ClientMsg::MousePos { x, y } => {
                let (ax, ay) = absolute(x, y, (p.width, p.height));
                self.tracker.set((ax, ay));
                self.move_to((ax, ay));
                Ok(())
            }
            ClientMsg::MouseButton { b, down } => {
                let Some(button) = button_code(&b) else {
                    return Ok(());
                };
                if down {
                    self.buttons.insert(button);
                } else {
                    self.buttons.remove(&button);
                }
                // The click lands where the cursor is: the newest position goes first.
                if self.moves.is_some() {
                    let (x, y) = self.tracker.pos();
                    let _ = p.remote.notify_pointer_motion_absolute(s, p.node_id, x, y, Default::default()).await;
                }
                p.remote
                    .notify_pointer_button(s, button, state(down), Default::default())
                    .await
            }
            ClientMsg::MouseScroll { dx, dy } => {
                match portal_scroll(steps_are_pixels(), dx, dy) {
                    Scroll::Steps(x, y) => {
                        if y != 0 {
                            p.remote
                                .notify_pointer_axis_discrete(s, Axis::Vertical, y, Default::default())
                                .await
                                .map_err(|_| "Could not send scroll input.")?;
                        }
                        if x != 0 {
                            p.remote.notify_pointer_axis_discrete(s, Axis::Horizontal, x, Default::default()).await
                        } else {
                            Ok(())
                        }
                    }
                    Scroll::Smooth(x, y) => p.remote.notify_pointer_axis(s, x, y, Default::default()).await,
                }
            }
            ClientMsg::Key { vk, down, .. } => {
                let Some(code) = evdev_key(vk) else {
                    return Ok(());
                };
                if down {
                    // A repeat from the device: the compositor already repeats held keys.
                    if !self.keys.insert(code) {
                        return Ok(());
                    }
                } else {
                    self.keys.remove(&code);
                }
                if self.newest(code as u16, down) {
                    return Ok(());
                }
                p.remote
                    .notify_keyboard_keycode(s, code, state(down), Default::default())
                    .await
            }
            ClientMsg::Text { s: text } => {
                for c in text.chars().take(1000) {
                    let symbol = keysym(c);
                    p.remote
                        .notify_keyboard_keysym(s, symbol, KeyState::Pressed, Default::default())
                        .await
                        .map_err(|_| "Could not send text input.")?;
                    p.remote
                        .notify_keyboard_keysym(s, symbol, KeyState::Released, Default::default())
                        .await
                        .map_err(|_| "Could not release text input.")?;
                }
                Ok(())
            }
            _ => Ok(()),
        };
        result.map_err(|_| "The desktop portal rejected remote input.".into())
    }
    /// Keeps track of the newest key. True for the release of one that is up already.
    fn newest(&mut self, code: u16, down: bool) -> bool {
        if down {
            if repeats(code) {
                (self.last, self.paused) = (Some((code, Instant::now())), false);
            }
            return false;
        }
        if self.last.is_none_or(|(last, _)| last != code) {
            return false;
        }
        self.last = None;
        std::mem::take(&mut self.paused)
    }
    /// The desktop repeats a held key until it comes up, and its release may be lost or held up on
    /// the way. Without word from the device the key is let go, and pressed again when there is some.
    pub async fn hold(&mut self, heard: bool, wait: Duration) {
        let Some((code, pressed)) = self.last else { return };
        if heard != self.paused || !heard && pressed.elapsed() < wait {
            return;
        }
        self.paused = !heard;
        if self.paused {
            eprintln!("secpar: input: no word from the device about the key it holds, letting go of it");
        }
        if self.was_locked {
            if let Some((keyboard, _)) = &self.desk {
                let _ = keyboard.key(code, heard);
            }
        } else {
            let state = if heard { KeyState::Pressed } else { KeyState::Released };
            let _ = self.portal.remote.notify_keyboard_keycode(&self.portal.session, code.into(), state, Default::default()).await;
        }
    }
    /// Release only this session's held input before disconnect/revocation.
    pub async fn release_all(&mut self) {
        if let Some((tablet, _)) = &self.tablet {
            let _ = tablet.pen(&Pen::default());
        }
        self.pen_mouse = AsMouse::default();
        (self.last, self.paused) = (None, false);
        self.release_desk();
        self.release_portal().await;
    }
    async fn release_portal(&mut self) {
        for code in std::mem::take(&mut self.keys) {
            let _ = self
                .portal
                .remote
                .notify_keyboard_keycode(
                    &self.portal.session,
                    code,
                    KeyState::Released,
                    Default::default(),
                )
                .await;
        }
        for button in std::mem::take(&mut self.buttons) {
            let _ = self
                .portal
                .remote
                .notify_pointer_button(
                    &self.portal.session,
                    button,
                    KeyState::Released,
                    Default::default(),
                )
                .await;
        }
    }
}
/// One scroll as the portal takes it: right and down are positive.
#[derive(Debug, PartialEq)]
enum Scroll {
    /// Wheel notches.
    Steps(i32, i32),
    /// Pixels, as from a touchpad.
    Smooth(f64, f64),
}
/// A scroll message (120 a notch, up positive) for the portal. The portal counts whole notches as
/// steps; anything finer goes as smooth scrolling, 10 pixels a notch as GNOME counts them.
/// KDE Plasma up to 6.8 scrolls one pixel a step and turns vertical smooth scrolling round, so there
/// the message's units go as steps: 120 pixels a notch.
fn portal_scroll(steps_are_pixels: bool, dx: i32, dy: i32) -> Scroll {
    if steps_are_pixels {
        Scroll::Steps(dx, -dy)
    } else if dx % 120 == 0 && dy % 120 == 0 {
        Scroll::Steps(dx / 120, -dy / 120)
    } else {
        Scroll::Smooth(dx as f64 / 12., -dy as f64 / 12.)
    }
}
/// Whether this desktop's portal treats a wheel step as a pixel (KDE Plasma).
fn steps_are_pixels() -> bool {
    static KDE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *KDE.get_or_init(|| is_kde(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()))
}
fn is_kde(desktop: &str) -> bool {
    desktop.split(':').any(|name| name.eq_ignore_ascii_case("kde"))
}
/// A compositor position on the virtual pointer's range.
fn desk_pos(pos: (f64, f64), logical: (u32, u32)) -> (i32, i32) {
    let axis = |v: f64, n: u32| ((v / (n.max(2) - 1) as f64).clamp(0.0, 1.0) * DESK_RANGE as f64).round() as i32;
    (axis(pos.0, logical.0), axis(pos.1, logical.1))
}
const SHIFT: u16 = 42;
/// A typed character as a key on a US keyboard, and whether it needs Shift. The lock screen gets
/// keys, not characters; characters with no key are left out.
fn char_key(c: char) -> Option<(u16, bool)> {
    const ROWS: [(&str, &str, u16); 4] = [
        ("1234567890-=", "!@#$%^&*()_+", 2),
        ("qwertyuiop[]", "QWERTYUIOP{}", 16),
        ("asdfghjkl;'`", "ASDFGHJKL:\"~", 30),
        ("\\zxcvbnm,./", "|ZXCVBNM<>?", 43),
    ];
    match c {
        ' ' => return Some((57, false)),
        '\n' | '\r' => return Some((28, false)),
        '\t' => return Some((15, false)),
        '\u{8}' => return Some((14, false)),
        _ => {}
    }
    for (plain, shifted, first) in ROWS {
        if let Some(i) = plain.chars().position(|p| p == c) {
            return Some((first + i as u16, false));
        }
        if let Some(i) = shifted.chars().position(|p| p == c) {
            return Some((first + i as u16, true));
        }
    }
    None
}
fn button_code(name: &str) -> Option<i32> {
    Some(match name {
        "left" => 0x110,
        "right" => 0x111,
        "middle" => 0x112,
        "back" | "x1" => 0x113,
        "forward" | "x2" => 0x114,
        _ => return None,
    })
}
fn keysym(c: char) -> i32 {
    match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        c if c as u32 <= 0xff => c as i32,
        c => (0x0100_0000 | c as u32) as i32,
    }
}
/// PRS uses Windows virtual keys; the portal expects Linux evdev key codes.
pub(crate) fn evdev_key(vk: u32) -> Option<i32> {
    Some(match vk {
        0x08 => 14,
        0x09 => 15,
        0x0d => 28,
        0x10 | 0xa0 => 42,
        0xa1 => 54,
        0x11 | 0xa2 => 29,
        0xa3 => 97,
        0x12 | 0xa4 => 56,
        0xa5 => 100,
        0x13 => 119,
        0x14 => 58,
        0x1b => 1,
        0x20 => 57,
        0x21 => 104,
        0x22 => 109,
        0x23 => 107,
        0x24 => 102,
        0x25 => 105,
        0x26 => 103,
        0x27 => 106,
        0x28 => 108,
        0x2c => 99,
        0x2d => 110,
        0x2e => 111,
        0x30 => 11,
        0x31..=0x39 => (vk - 0x31 + 2) as i32,
        0x41 => 30,
        0x42 => 48,
        0x43 => 46,
        0x44 => 32,
        0x45 => 18,
        0x46 => 33,
        0x47 => 34,
        0x48 => 35,
        0x49 => 23,
        0x4a => 36,
        0x4b => 37,
        0x4c => 38,
        0x4d => 50,
        0x4e => 49,
        0x4f => 24,
        0x50 => 25,
        0x51 => 16,
        0x52 => 19,
        0x53 => 31,
        0x54 => 20,
        0x55 => 22,
        0x56 => 47,
        0x57 => 17,
        0x58 => 45,
        0x59 => 21,
        0x5a => 44,
        0x5b => 125,
        0x5c => 126,
        0x5d => 127,
        0x60 => 82,
        0x61 => 79,
        0x62 => 80,
        0x63 => 81,
        0x64 => 75,
        0x65 => 76,
        0x66 => 77,
        0x67 => 71,
        0x68 => 72,
        0x69 => 73,
        0x6a => 55,
        0x6b => 78,
        0x6d => 74,
        0x6e => 83,
        0x6f => 98,
        0x70..=0x79 => (vk - 0x70 + 59) as i32,
        0x7a => 87,
        0x7b => 88,
        0x90 => 69,
        0x91 => 70,
        0xba => 39,
        0xbb => 13,
        0xbc => 51,
        0xbd => 12,
        0xbe => 52,
        0xbf => 53,
        0xc0 => 41,
        0xdb => 26,
        0xdc => 43,
        0xdd => 27,
        0xde => 40,
        0xe2 => 86,
        _ => return None,
    })
}
/// Inverse of the host's physical-key mapping, shared with the Wayland client.
/// Prefer left/right modifier identities over their generic Windows aliases.
pub fn virtual_key(code:u32)->Option<u16> {
    [0xA0u32,0xA1,0xA2,0xA3,0xA4,0xA5].into_iter().chain(1..=255)
        .find(|vk|evdev_key(*vk)==Some(code as i32)).map(|vk|vk as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_wheel_notch_is_one_portal_step() {
        assert_eq!(portal_scroll(false, 0, 120), Scroll::Steps(0, -1));
        assert_eq!(portal_scroll(false, -240, 0), Scroll::Steps(-2, 0));
        assert_eq!(portal_scroll(false, 6, 60), Scroll::Smooth(0.5, -5.));
        assert_eq!(portal_scroll(true, 3, 120), Scroll::Steps(3, -120), "Plasma scrolls a pixel a step");
    }
    #[test]
    fn kde_is_known_by_name() {
        assert!(is_kde("KDE") && is_kde("cachyos:KDE"));
        assert!(!is_kde("GNOME") && !is_kde("ubuntu:GNOME") && !is_kde(""));
    }
    #[test]
    fn typed_characters_become_us_keys_for_the_lock_screen() {
        assert_eq!(char_key('a'), Some((30, false)));
        assert_eq!(char_key('Q'), Some((16, true)));
        assert_eq!(char_key('1'), Some((2, false)));
        assert_eq!(char_key('!'), Some((2, true)));
        assert_eq!(char_key('0'), Some((11, false)));
        assert_eq!(char_key('`'), Some((41, false)));
        assert_eq!(char_key('~'), Some((41, true)));
        assert_eq!(char_key('\\'), Some((43, false)));
        assert_eq!(char_key('|'), Some((43, true)));
        assert_eq!(char_key('z'), Some((44, false)));
        assert_eq!(char_key('/'), Some((53, false)));
        assert_eq!(char_key('?'), Some((53, true)));
        assert_eq!(char_key('"'), Some((40, true)));
        assert_eq!(char_key('\n'), Some((28, false)));
        assert_eq!(char_key('é'), None);
        // Every mapped character is the key the physical-key mapping gives for the same Windows key.
        let windows = "1234567890qwertyuiopasdfghjklzxcvbnm";
        for c in windows.chars() {
            let vk = c.to_ascii_uppercase() as u32;
            assert_eq!(char_key(c).unwrap().0 as i32, evdev_key(vk).unwrap(), "{c}");
        }
        for (c, vk) in [(';', 0xBA), ('=', 0xBB), (',', 0xBC), ('-', 0xBD), ('.', 0xBE), ('/', 0xBF), ('`', 0xC0), ('[', 0xDB), ('\\', 0xDC), (']', 0xDD), ('\'', 0xDE)] {
            assert_eq!(char_key(c).unwrap().0 as i32, evdev_key(vk).unwrap(), "{c}");
        }
    }
    #[test]
    fn lock_screen_pointer_spans_the_virtual_range() {
        assert_eq!(desk_pos((0.0, 0.0), (1920, 1080)), (0, 0));
        assert_eq!(desk_pos((1919.0, 1079.0), (1920, 1080)), (DESK_RANGE, DESK_RANGE));
        assert_eq!(desk_pos((959.5, 539.5), (1920, 1080)), (32768, 32768));
        assert_eq!(desk_pos((5000.0, -3.0), (1920, 1080)), (DESK_RANGE, 0));
    }
    #[test]
    fn inverse_key_mapping_preserves_physical_keys_and_modifier_sides() {
        for (code,vk) in [(125,0x5B),(126,0x5C),(29,0xA2),(97,0xA3),(56,0xA4),(100,0xA5),(42,0xA0),(54,0xA1),(18,0x45),(15,0x09)] {
            assert_eq!(virtual_key(code),Some(vk));
        }
        for vk in 1..=255 {if let Some(code)=evdev_key(vk) {let inverse=virtual_key(code as u32).unwrap();assert_eq!(evdev_key(inverse as u32),Some(code));}}
        assert_eq!(virtual_key(u32::MAX),None);
    }

    #[test]
    fn physical_modifiers_arrows_and_oem_keys_translate() {
        assert_eq!(evdev_key(0xa3), Some(97));
        assert_eq!(evdev_key(0xa5), Some(100));
        assert_eq!(evdev_key(0x25), Some(105));
        assert_eq!(evdev_key(0x41), Some(30));
        assert_eq!(evdev_key(0x5a), Some(44));
        assert_eq!(evdev_key(0xe2), Some(86));
        assert_eq!(evdev_key(0xffff), None);
    }
    #[test]
    fn unicode_text_and_auxiliary_buttons_are_preserved() {
        assert_eq!(keysym('é'), 0xe9);
        assert_eq!(keysym('界'), 0x0100_754c);
        assert_eq!(keysym('\n'), 0xff0d);
        assert_eq!(button_code("back"), Some(0x113));
    }
}
