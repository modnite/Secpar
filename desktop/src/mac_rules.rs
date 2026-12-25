//! What the macOS keyboard needs to decide, apart from the system calls in mac_keys.rs, so it can
//! be tested on any computer.
use std::time::{Duration, Instant};

/// The Windows virtual key for a macOS key code. Cmd is Win, Option is Alt.
pub fn vk(code: u16) -> Option<u16> {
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
        0x4B => 0x6F, 0x4C => 0x0D, 0x47 => 0x90, 0x51 => 0xBB, 0x6E => 0x5D,
        0x7A => 0x70, 0x78 => 0x71, 0x63 => 0x72, 0x76 => 0x73, 0x60 => 0x74, 0x61 => 0x75, 0x62 => 0x76,
        0x64 => 0x77, 0x65 => 0x78, 0x6D => 0x79, 0x67 => 0x7A, 0x6F => 0x7B, 0x69 => 0x7C, 0x6B => 0x7D,
        0x71 => 0x7E, 0x6A => 0x7F, 0x40 => 0x80, 0x4F => 0x81, 0x50 => 0x82, 0x5A => 0x83,
        0x72 => 0x2D, 0x73 => 0x24, 0x74 => 0x21, 0x75 => 0x2E, 0x77 => 0x23, 0x79 => 0x22,
        0x7B => 0x25, 0x7C => 0x27, 0x7D => 0x28, 0x7E => 0x26,
        0x48 => 0xAF, 0x49 => 0xAE, 0x4A => 0xAD,
        _ => return None,
    })
}

/// The key code of a Windows virtual key, the main keyboard's before the number pad's.
pub fn code(name: u16) -> Option<u16> { (0..0x80).find(|code| vk(*code) == Some(name)) }

/// The key codes of the key left of 1 and the one beside left Shift are the other way round on ISO
/// keyboards (UK, German, French, Nordic).
pub fn position(code: u16, iso: bool) -> u16 {
    match code {
        0x0A if iso => 0x32,
        0x32 if iso => 0x0A,
        _ => code,
    }
}

/// Whether a modifier is down after its flags-changed event, from the device-dependent flag bits
/// that tell left and right apart. Caps Lock reports its lock state: it is sent as a press.
pub fn modifier_down(code: u16, flags: u64) -> Option<bool> {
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

/// How long until macOS is asked again whether Secpar may see every key.
const ASK_AGAIN: Duration = Duration::from_secs(2);

/// What to do about the key tap in this frame.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Step {
    pub start: bool,
    /// Show macOS's own question. At most once per run.
    pub prompt: bool,
    pub notice: Option<&'static str>,
}

/// Waits for the person to allow Secpar under Accessibility, which can happen mid-stream.
#[derive(Default)]
pub struct Access {
    asked: Option<Instant>,
    told: bool,
    /// macOS refused the tap although Secpar is allowed: not tried again in this run.
    failed: bool,
}
impl Access {
    /// Whether to check with macOS now.
    pub fn due(&self, now: Instant) -> bool {
        !self.failed && self.asked.is_none_or(|at| now.duration_since(at) >= ASK_AGAIN)
    }
    /// `before`: Secpar was allowed at some time. An update changes its signature, and the switch in
    /// the list then stays on without counting.
    pub fn checked(&mut self, allowed: bool, before: bool, now: Instant) -> Step {
        self.asked = Some(now);
        if allowed {
            return Step { start: true, ..Default::default() };
        }
        if std::mem::replace(&mut self.told, true) {
            return Step::default();
        }
        Step { start: false, prompt: true, notice: Some(if before { AGAIN } else { ALLOW }) }
    }
    pub fn failed(&mut self) {
        self.failed = true;
    }
}
pub const ALLOW: &str = "To send Cmd+Tab and the like, allow Secpar under Accessibility in the Mac's privacy settings.";
pub const AGAIN: &str = "The Mac no longer lets Secpar send Cmd+Tab and the like. Under Accessibility in its privacy settings, remove Secpar with \u{2212} and add it again.";

/// Takes from the window what the tap already sent. The key events are the tap's duplicates, and a
/// mouse event still carries the modifiers the tap took, which would go to the host a second time.
pub fn strip(raw: &mut eframe::egui::RawInput) {
    use eframe::egui::Event;
    raw.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Copy | Event::Cut | Event::Paste(_) | Event::Text(_)));
    raw.modifiers = Default::default();
    for event in &mut raw.events {
        if let Event::PointerButton { modifiers, .. } | Event::MouseWheel { modifiers, .. } = event {
            *modifiers = Default::default();
        }
    }
}

/// Which keyboards have the ISO layout. The key tap asks, the window's thread finds out.
#[derive(Default)]
pub struct Boards {
    known: Vec<(i16, bool)>,
    asked: Option<i16>,
}
impl Boards {
    /// A keyboard not looked up yet counts as the first one.
    pub fn iso(&mut self, board: i16) -> bool {
        if let Some((_, iso)) = self.known.iter().find(|(known, _)| *known == board) { return *iso; }
        self.asked = Some(board);
        self.known.first().is_some_and(|(_, iso)| *iso)
    }
    pub fn learn(&mut self, attached: impl Fn() -> i16, iso: impl Fn(i16) -> bool) {
        if self.known.is_empty() {
            let board = attached();
            self.known.push((board, iso(board)));
        }
        if let Some(board) = self.asked.take() {
            if !self.known.iter().any(|(known, _)| *known == board) { self.known.push((board, iso(board))); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, Event, Key, Modifiers, PointerButton, RawInput};

    #[test]
    fn mac_keys_map_to_windows_keys() {
        assert_eq!(vk(0x00), Some(0x41)); // A
        assert_eq!(vk(0x37), Some(0x5B)); // Command is Win
        assert_eq!(vk(0x3A), Some(0xA4)); // Option is Alt
        assert_eq!(vk(0x7E), Some(0x26)); // Up
        assert_eq!(vk(0x6E), Some(0x5D)); // Menu key of a PC keyboard
        assert_eq!(vk(0x51), Some(0xBB)); // keypad =
        assert_eq!(vk(0x3F), None); // Fn stays here
    }
    #[test]
    fn left_and_right_modifiers_read_their_own_flag() {
        assert_eq!(modifier_down(0x38, 0x2), Some(true));
        assert_eq!(modifier_down(0x3C, 0x2), Some(false));
        assert_eq!(modifier_down(0x37, 0x8), Some(true));
        assert_eq!(modifier_down(0x00, 0x8), None);
    }
    #[test]
    fn iso_keyboards_have_two_keys_the_other_way_round() {
        assert_eq!(vk(position(0x0A, true)), Some(0xC0), "left of 1");
        assert_eq!(vk(position(0x32, true)), Some(0xE2), "beside left Shift");
        assert_eq!(vk(position(0x32, false)), Some(0xC0));
        assert_eq!(position(0x00, true), 0x00);
    }
    #[test]
    fn allowing_secpar_mid_stream_starts_the_tap() {
        let (mut access, t) = (Access::default(), Instant::now());
        assert!(access.due(t));
        assert_eq!(access.checked(false, false, t), Step { start: false, prompt: true, notice: Some(ALLOW) });
        assert!(!access.due(t + Duration::from_secs(1)));
        let later = t + Duration::from_secs(2);
        assert!(access.due(later));
        assert_eq!(access.checked(false, false, later), Step::default(), "asked and told once per run");
        assert!(access.checked(true, false, later + ASK_AGAIN).start);
        access.failed();
        assert!(!access.due(later + Duration::from_secs(60)));
    }
    #[test]
    fn a_permission_lost_to_an_update_says_how_to_get_it_back() {
        let step = Access::default().checked(false, true, Instant::now());
        assert_eq!(step.notice, Some(AGAIN));
        assert!(Access::default().checked(true, true, Instant::now()).notice.is_none());
    }
    #[test]
    fn the_window_repeats_nothing_the_tap_sent() {
        let held = Modifiers { shift: true, mac_cmd: true, command: true, ..Default::default() };
        let mut raw = RawInput { modifiers: held, ..Default::default() };
        raw.events = vec![
            Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: held },
            Event::Copy,
            Event::Text("a".into()),
            Event::PointerButton { pos: pos2(1., 1.), button: PointerButton::Primary, pressed: true, modifiers: held },
        ];
        strip(&mut raw);
        assert_eq!(raw.modifiers, Modifiers::default());
        assert!(matches!(raw.events[..], [Event::PointerButton { modifiers, .. }] if modifiers == Modifiers::default()));
    }
    #[test]
    fn a_new_keyboard_is_looked_up_once_and_counts_as_the_first_until_then() {
        let looked = std::cell::Cell::new(0);
        let is_iso = |board| { looked.set(looked.get() + 1); board == 41 };
        let mut boards = Boards::default();
        boards.learn(|| 41, is_iso);
        assert!(boards.iso(41));
        assert!(boards.iso(40), "not looked up yet");
        boards.learn(|| 41, is_iso);
        assert!(!boards.iso(40) && boards.iso(41));
        boards.learn(|| 41, is_iso);
        assert_eq!(looked.get(), 2);
    }
}
