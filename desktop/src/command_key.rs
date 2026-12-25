//! A Mac's Command key as Control on the host: Cmd+C goes out as Ctrl+C. Command alone, or with Tab,
//! Space, an arrow or a function key, stays the Windows key, and so does the right Command key.
//!
//! What Command means shows only with the next key, so it is held back until then. Letting go of it
//! without another key opens the Start menu, as before.
use crate::keys::{VK_LCONTROL, VK_LWIN, VK_RCONTROL};

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Held {
    #[default]
    No,
    /// Down, and the host doesn't know yet.
    Waiting,
    Control,
    Windows,
}
/// Turns the keys of a stream into what the host gets. Off, it changes nothing.
#[derive(Default)]
pub struct Command {
    pub on: bool,
    held: Held,
    /// The real Control key is down on the host.
    control: bool,
}
impl Command {
    /// Letters, digits and marks, as in Mac shortcuts.
    fn shortcut(vk: u16) -> bool { matches!(vk, 0x30..=0x39 | 0x41..=0x5A | 0xBA..=0xC0 | 0xDB..=0xDE | 0xE2) }
    fn modifier(vk: u16) -> bool { matches!(vk, 0x10..=0x12 | 0x14 | 0x5C | 0xA0..=0xA5) }

    pub fn key(&mut self, vk: u16, down: bool) -> Vec<(u16, bool)> {
        if !self.on { return vec![(vk, down)]; }
        if vk == VK_LWIN {
            let held = std::mem::replace(&mut self.held, if down { Held::Waiting } else { Held::No });
            return match (down, held) {
                (true, Held::No) => vec![],
                (true, held) => { self.held = held; vec![] }
                (false, Held::No) => vec![],
                (false, Held::Waiting) => vec![(VK_LWIN, true), (VK_LWIN, false)],
                (false, held) => self.up(held),
            };
        }
        if matches!(vk, 0x11 | VK_LCONTROL | VK_RCONTROL) { self.control = down; }
        let mut out = vec![];
        if down && !Self::modifier(vk) { out = self.becomes(if Self::shortcut(vk) { Held::Control } else { Held::Windows }); }
        out.push((vk, down));
        out
    }
    /// A mouse button or the wheel with Command held: Ctrl, which picks several files or zooms.
    pub fn mouse(&mut self) -> Vec<(u16, bool)> { if self.on { self.becomes(Held::Control) } else { vec![] } }
    fn becomes(&mut self, wanted: Held) -> Vec<(u16, bool)> {
        if self.held == Held::No || self.held == wanted { return vec![]; }
        let before = std::mem::replace(&mut self.held, wanted);
        let mut out = self.up(before);
        match wanted {
            Held::Control if !self.control => out.push((VK_LCONTROL, true)),
            Held::Windows => out.push((VK_LWIN, true)),
            _ => {}
        }
        out
    }
    fn up(&self, held: Held) -> Vec<(u16, bool)> {
        match held {
            Held::Control if !self.control => vec![(VK_LCONTROL, false)],
            Held::Windows => vec![(VK_LWIN, false)],
            _ => vec![],
        }
    }
    /// The stream lost the keyboard. `keys`: what the host holds, as the keyboard names it.
    pub fn lift(&mut self, keys: Vec<(u16, bool)>) -> Vec<(u16, bool)> {
        if !self.on { return keys; }
        let held = std::mem::take(&mut self.held);
        let mut out = self.up(held);
        out.extend(keys.into_iter().filter(|(vk, _)| *vk != VK_LWIN));
        self.control = false;
        out
    }
    /// The setting changed.
    pub fn set(&mut self, on: bool) -> Vec<(u16, bool)> {
        if self.on == on { return vec![]; }
        let out = self.lift(vec![]);
        *self = Self { on, ..Self::default() };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CTRL: u16 = VK_LCONTROL;
    const WIN: u16 = VK_LWIN;
    fn typed(keys: &[(u16, bool)]) -> Vec<(u16, bool)> {
        let mut command = Command { on: true, ..Default::default() };
        keys.iter().flat_map(|(vk, down)| command.key(*vk, *down)).collect()
    }
    #[test]
    fn copy_and_undo_go_out_with_control() {
        assert_eq!(typed(&[(WIN, true), (0x43, true), (0x43, false), (WIN, false)]), [(CTRL, true), (0x43, true), (0x43, false), (CTRL, false)]);
        // Cmd+Shift+Z, and a second letter while Command stays down.
        assert_eq!(typed(&[(WIN, true), (0xA0, true), (0x5A, true), (0x5A, false), (0x56, true), (WIN, false)]),
            [(0xA0, true), (CTRL, true), (0x5A, true), (0x5A, false), (0x56, true), (CTRL, false)]);
    }
    #[test]
    fn command_alone_and_with_tab_is_the_windows_key() {
        assert_eq!(typed(&[(WIN, true), (WIN, false)]), [(WIN, true), (WIN, false)]);
        assert_eq!(typed(&[(WIN, true), (0x09, true), (0x09, false), (WIN, false)]), [(WIN, true), (0x09, true), (0x09, false), (WIN, false)]);
        // Never both at once.
        assert_eq!(typed(&[(WIN, true), (0x43, true), (0x25, true), (WIN, false)]), [(CTRL, true), (0x43, true), (CTRL, false), (WIN, true), (0x25, true), (WIN, false)]);
    }
    #[test]
    fn the_right_command_key_and_real_control_stay_themselves() {
        assert_eq!(typed(&[(0x5C, true), (0x45, true), (0x5C, false)]), [(0x5C, true), (0x45, true), (0x5C, false)]);
        assert_eq!(typed(&[(CTRL, true), (WIN, true), (0x46, true), (WIN, false), (CTRL, false)]), [(CTRL, true), (0x46, true), (CTRL, false)]);
    }
    #[test]
    fn losing_the_keyboard_lifts_control_and_opens_nothing() {
        let mut command = Command { on: true, ..Default::default() };
        command.key(WIN, true);
        assert_eq!(command.lift(vec![(WIN, false)]), []);
        command.key(WIN, true);
        assert_eq!(command.mouse(), [(CTRL, true)]);
        assert_eq!(command.lift(vec![(WIN, false), (0xA0, false)]), [(CTRL, false), (0xA0, false)]);
        assert_eq!(command.key(0x43, true), [(0x43, true)]);
    }
    #[test]
    fn switched_off_nothing_changes() {
        let mut command = Command::default();
        for key in [(WIN, true), (0x43, true), (WIN, false)] { assert_eq!(command.key(key.0, key.1), [key]); }
        assert_eq!(command.mouse(), []);
        assert_eq!(command.lift(vec![(WIN, false)]), [(WIN, false)]);
    }
}
