use eframe::egui::{Event, Key, Modifiers, MouseWheelUnit, PointerButton};
use crate::command_key::Command;
use crate::layout;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Client hotkeys, all behind the escape modifiers (Ctrl+Alt by default): W fullscreen for
/// the stream, Q disconnect, S hide or show the Secpar button. Nothing else is taken from the host.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shortcut {
    Fullscreen,
    Disconnect,
    MenuButton,
    Release,
}

/// The letter of a client hotkey that is still held. Its release can carry another letter: Option
/// changes what a Mac key types, and the modifiers may be let go first.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Chord {
    key: Key,
    physical: Option<Key>,
}
impl Chord {
    /// A key that acts by itself, without a shortcut's other keys.
    pub fn one(key: Key) -> Self {
        Self { key, physical: None }
    }
    pub fn is(&self, key: Key, physical: Option<Key>) -> bool {
        if self.physical.is_some() && physical.is_some() { self.physical == physical } else { self.key == key }
    }
}
/// A client hotkey pressed in this frame. egui marks repeats only later, so a held one looks pressed
/// again each time: `held` is the one that already acted.
pub fn pressed(events: &[Event], escape: crate::keys::EscapeKeys, held: Option<Chord>) -> Option<(Shortcut, Chord)> {
    events.iter().filter_map(|e| shortcut(e, escape)).find(|(_, chord)| held != Some(*chord))
}
fn shortcut(event: &Event, escape: crate::keys::EscapeKeys) -> Option<(Shortcut, Chord)> {
    let Event::Key { key, physical_key, pressed: true, repeat: false, modifiers: m, .. } = event else { return None };
    if m.mac_cmd || !escape.matches(m.ctrl, m.alt, m.shift) {
        return None;
    }
    let found = match key {
        Key::W => Shortcut::Fullscreen,
        Key::Q => Shortcut::Disconnect,
        Key::S => Shortcut::MenuButton,
        Key::E => Shortcut::Release,
        _ => return None,
    };
    Some((found, Chord { key: *key, physical: *physical_key }))
}

#[derive(Default)]
pub struct Input {
    pub captured: bool,
    pub enabled: bool,
    /// The Windows keyboard hook owns every key, so window key events must not be sent twice.
    pub hooked: bool,
    held: BTreeSet<u32>,
    buttons: BTreeSet<&'static str>,
    ignore_ctrl: bool,
    ignore_alt: bool,
    ignore_shift: bool,
    ignore_cmd: bool,
    /// Command as Control, for the keys that come through the window.
    command: Command,
    fractional: [f32; 2],
    scrolled: [f32; 2],
}
/// Wheel units (120 a notch, right and up positive) for one scroll, whole ones out and the rest kept
/// in `rest`. egui's sideways scroll counts the content's movement, so right is negative there.
/// `notched`: macOS reports a slow notch of a wheel mouse as a tenth of a line; each is at least one.
fn wheel(unit: MouseWheelUnit, delta: eframe::egui::Vec2, notched: bool, rest: &mut [f32; 2]) -> (i32, i32) {
    let scale = match unit {
        MouseWheelUnit::Line => 120.,
        MouseWheelUnit::Point => 3.,
        MouseWheelUnit::Page => 1200.,
    };
    let mut axis = |i: usize, d: f32| {
        let d = if notched && unit == MouseWheelUnit::Line && d != 0. { d.signum() * d.abs().ceil() } else { d };
        rest[i] += d * scale;
        let whole = rest[i].trunc();
        rest[i] -= whole;
        whole as i32
    };
    (axis(0, -delta.x), axis(1, delta.y))
}
impl Input {
    pub fn capture(&mut self) {
        self.captured = true;
        self.enabled = true;
        self.ignore_ctrl = true;
        self.ignore_alt = true;
        self.ignore_shift = true;
        self.ignore_cmd = true;
        self.fractional = [0.; 2];
        self.scrolled = [0.; 2];
    }
    pub fn free(&mut self) {
        self.capture();
        self.captured = false;
    }
    pub fn release_buttons(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.buttons).into_iter()
            .map(|b| json!({"t":"mouse.button","b":b,"down":false})).collect()
    }
    /// A mouse button pressed on the picture is still down.
    pub fn buttons_held(&self) -> bool { !self.buttons.is_empty() }
    /// Where the pointer is on the picture, pinned to its edge when it is outside: a drag that
    /// strays past the picture or over the stream bar keeps hold, as a native window's does.
    pub fn absolute_clamped(pos: eframe::egui::Pos2, picture: eframe::egui::Rect) -> Option<Value> {
        if !picture.is_positive() { return None; }
        Self::absolute(pos.clamp(picture.min, picture.max - eframe::egui::vec2(0.01, 0.01)), picture)
    }
    pub fn absolute(pos: eframe::egui::Pos2, picture: eframe::egui::Rect) -> Option<Value> {
        if !picture.is_positive() || !picture.contains(pos) { return None; }
        Some(json!({"t":"mouse.pos","x":((pos.x-picture.min.x)/picture.width()).clamp(0.,1.),
            "y":((pos.y-picture.min.y)/picture.height()).clamp(0.,1.)}))
    }
    pub fn release(&mut self) -> Vec<Value> {
        self.captured = false;
        self.enabled = false;
        self.fractional = [0.; 2];
        let mut out = self.lift();
        out.extend(self.release_buttons());
        out
    }
    /// Lets go of every key the host holds through the window.
    fn lift(&mut self) -> Vec<Value> {
        let held = std::mem::take(&mut self.held).into_iter().map(|vk| (vk as u16, false)).collect();
        messages(self.command.lift(held))
    }
    /// Command works as Control on the host.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn command_as_control(&mut self, on: bool) -> Vec<Value> { messages(self.command.set(on)) }
    fn key(&mut self, vk: u32, down: bool) -> Vec<Value> { messages(self.command.key(vk as u16, down)) }
    /// Hands the keyboard to the hook (true) or back to the window (false). Keys the window
    /// path holds are lifted first. Keys already down when the window path resumes stay
    /// unsent until released, so nothing sticks on the host.
    pub fn keys_to_hook(&mut self, hook: bool) -> Vec<Value> {
        self.hooked = hook;
        if hook {
            self.lift()
        } else {
            self.ignore_ctrl = true;
            self.ignore_alt = true;
            self.ignore_shift = true;
            self.ignore_cmd = true;
            vec![]
        }
    }
    /// Also while the hook is up: a modifier the hook took never reaches the window, so this only
    /// sends what the hook let through, and lifts only what it sent itself.
    pub fn modifiers(&mut self, m: Modifiers) -> Vec<Value> {
        if !self.enabled {
            return vec![];
        }
        if !m.ctrl {
            self.ignore_ctrl = false;
        }
        if !m.alt {self.ignore_alt=false;}
        if !m.shift {self.ignore_shift=false;}
        if !m.mac_cmd {self.ignore_cmd=false;}
        let mut out = vec![];
        for (vk, down) in [
            (0x10, m.shift && !self.ignore_shift),
            (0x11, m.ctrl && !self.ignore_ctrl),
            (0x12, m.alt && !self.ignore_alt),
            (0x5B, m.mac_cmd && !self.ignore_cmd),
        ] {
            if down && self.held.insert(vk) || !down && self.held.remove(&vk) {
                out.extend(self.key(vk, down));
            }
        }
        out
    }
    pub fn event(&mut self, event: &Event) -> Vec<Value> {
        if !self.enabled {
            return vec![];
        }
        match event {
            Event::Copy => self.clipboard_chord(0x43),
            Event::Cut => self.clipboard_chord(0x58),
            Event::Paste(_) => self.clipboard_chord(0x56),
            Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                ..
            } => {
                let Some(vk) = vk(physical_key.unwrap_or(*key)) else {
                    return vec![];
                };
                // Keys the hook takes never reach the window. One that does while the hook is up was let
                // through by it (it was tripping), and still belongs to the host unless it is a local one.
                if self.hooked && u16::try_from(vk).is_ok_and(|vk| crate::keys::route(vk) == crate::keys::Route::Local) {
                    return vec![];
                }
                // A held key repeats on the host as it does here (Windows hosts do not repeat injected keys).
                if *repeat {
                    return if *pressed && self.held.contains(&vk) { self.key(vk, true) } else { vec![] };
                }
                if *pressed {
                    self.held.insert(vk);
                } else {
                    self.held.remove(&vk);
                }
                self.key(vk, *pressed)
            }
            Event::MouseMoved(d) => {
                if !self.captured { return vec![]; }
                self.fractional[0] += d.x;
                self.fractional[1] += d.y;
                let (dx, dy) = (
                    self.fractional[0].trunc() as i32,
                    self.fractional[1].trunc() as i32,
                );
                self.fractional[0] -= dx as f32;
                self.fractional[1] -= dy as f32;
                if dx == 0 && dy == 0 {
                    vec![]
                } else {
                    vec![
                        json!({"t":"mouse.move","dx":dx.clamp(-2000,2000),"dy":dy.clamp(-2000,2000)}),
                    ]
                }
            }
            Event::PointerButton {
                button, pressed, ..
            } => {
                let b = match button {
                    PointerButton::Primary => "left",
                    PointerButton::Secondary => "right",
                    PointerButton::Middle => "middle",
                    PointerButton::Extra1 => "x1",
                    PointerButton::Extra2 => "x2",
                };
                if *pressed {
                    self.buttons.insert(b);
                } else {
                    self.buttons.remove(b);
                }
                let mut out = if *pressed { messages(self.command.mouse()) } else { vec![] };
                out.push(json!({"t":"mouse.button","b":b,"down":pressed}));
                out
            }
            Event::MouseWheel { unit, delta, .. } => {
                let (dx, dy) = wheel(*unit, *delta, cfg!(target_os = "macos"), &mut self.scrolled);
                if dx == 0 && dy == 0 { return vec![]; }
                let mut out = messages(self.command.mouse());
                out.push(json!({"t":"mouse.scroll","dx":dx,"dy":dy}));
                out
            }
            _ => vec![],
        }
    }
    /// Copy, cut or paste on the host. A Mac's Cmd is held as the Windows key there and would make it
    /// another shortcut: it is lifted for good. Ctrl goes down first, or Windows would open Start.
    fn clipboard_chord(&mut self,vk:u32)->Vec<Value> {
        if self.command.on && self.held.contains(&0x5B) {
            let mut out=self.key(vk,true);
            out.extend(self.key(vk,false));
            return out;
        }
        let held=self.held.contains(&0x11);
        let mut out=vec![];
        if !held {out.push(layout::key(0x11 as u16,true));}
        if self.held.remove(&0x5B) {
            self.ignore_cmd=true;
            out.push(layout::key(0x5B as u16,false));
        }
        out.push(layout::key(vk as u16,true));
        out.push(layout::key(vk as u16,false));
        if !held {out.push(layout::key(0x11 as u16,false));}
        out
    }
}
fn messages(keys: Vec<(u16, bool)>) -> Vec<Value> { keys.into_iter().map(|(vk, down)| layout::key(vk, down)).collect() }
fn vk(key: Key) -> Option<u32> {
    let name = format!("{key:?}");
    if name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase() {
        return Some(name.as_bytes()[0] as u32);
    }
    if let Some(n) = name
        .strip_prefix("Num")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| *n < 10)
    {
        return Some(0x30 + n);
    }
    if let Some(n) = name
        .strip_prefix('F')
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| (1..=24).contains(n))
    {
        return Some(0x6F + n);
    }
    Some(match key {
        Key::ArrowLeft => 0x25,
        Key::ArrowUp => 0x26,
        Key::ArrowRight => 0x27,
        Key::ArrowDown => 0x28,
        Key::Escape => 0x1B,
        Key::Tab => 0x09,
        Key::Backspace => 0x08,
        Key::Enter => 0x0D,
        Key::Space => 0x20,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::Minus => 0xBD,
        Key::Plus | Key::Equals => 0xBB,
        Key::OpenBracket => 0xDB,
        Key::CloseBracket => 0xDD,
        Key::Backslash => 0xDC,
        Key::Semicolon => 0xBA,
        Key::Quote => 0xDE,
        Key::Comma => 0xBC,
        Key::Period => 0xBE,
        Key::Slash => 0xBF,
        Key::Backtick => 0xC0,
        _ => return None,
    })
}
#[cfg(test)]
mod tests {
    #[test]
    fn command_is_control_for_keys_that_come_through_the_window() {
        use super::{messages, Event, Modifiers};
        let mut input = super::Input { enabled: true, ..Default::default() };
        input.command_as_control(true);
        let cmd = Modifiers { mac_cmd: true, command: true, ..Default::default() };
        assert!(input.modifiers(cmd).is_empty());
        assert_eq!(input.event(&Event::Copy), messages(vec![(0xA2, true), (0x43, true), (0x43, false)]));
        assert_eq!(input.modifiers(Modifiers::NONE), messages(vec![(0xA2, false)]));
        input.modifiers(cmd);
        assert!(input.release().is_empty(), "nothing opens when the window loses the keyboard");
    }
    #[test]
    fn toolkit_clipboard_events_forward_remote_shortcuts_without_releasing_held_control() {
        let mut input=super::Input::default();input.free();
        let copy=input.event(&eframe::egui::Event::Copy);
        assert_eq!(copy.iter().map(|v|(v["vk"].as_u64().unwrap(),v["down"].as_bool().unwrap())).collect::<Vec<_>>(),
            vec![(0x11,true),(0x43,true),(0x43,false),(0x11,false)]);
        input.modifiers(eframe::egui::Modifiers::default());
        input.modifiers(eframe::egui::Modifiers{ctrl:true,..Default::default()});
        let paste=input.event(&eframe::egui::Event::Paste("Synthetic text".into()));
        assert_eq!(paste.len(),2);assert_eq!(paste[0]["vk"],0x56);assert_eq!(paste[1]["down"],false);
        assert!(input.release().iter().any(|v|v["vk"]==0x11 && v["down"]==false));
    }
    use super::*;
    fn sent(out: &[Value]) -> Vec<(u64, bool)> {
        out.iter().map(|v| (v["vk"].as_u64().unwrap(), v["down"].as_bool().unwrap())).collect()
    }
    #[test]
    fn cmd_c_and_cmd_v_copy_and_paste_on_the_host() {
        let cmd = Modifiers { mac_cmd: true, command: true, ..Default::default() };
        let mut i = Input::default();
        i.free();
        i.modifiers(Modifiers::default());
        assert_eq!(sent(&i.modifiers(cmd)), [(0x5B, true)]);
        assert_eq!(sent(&i.event(&Event::Copy)), [(0x11, true), (0x5B, false), (0x43, true), (0x43, false), (0x11, false)]);
        assert!(i.modifiers(cmd).is_empty(), "Cmd is still down but stays lifted there");
        assert_eq!(sent(&i.event(&Event::Paste("text".into()))), [(0x11, true), (0x56, true), (0x56, false), (0x11, false)]);
        assert!(i.modifiers(Modifiers::default()).is_empty());
        assert_eq!(sent(&i.modifiers(cmd)), [(0x5B, true)], "the next press counts again");
    }
    #[test]
    fn keys_change_hands_with_cmd_down_and_nothing_sticks() {
        let cmd = Modifiers { mac_cmd: true, command: true, ..Default::default() };
        let mut i = Input::default();
        i.free();
        i.modifiers(Modifiers::default());
        i.modifiers(cmd);
        assert_eq!(sent(&i.keys_to_hook(true)), [(0x5B, false)]);
        assert!(i.modifiers(Modifiers::default()).is_empty());
        assert!(i.keys_to_hook(false).is_empty());
        assert!(i.modifiers(cmd).is_empty(), "still held from before: not pressed again");
        assert!(i.modifiers(Modifiers::default()).is_empty());
        assert!(i.release().is_empty());
    }
    #[test]
    fn scrolling_right_goes_right() {
        let mut rest = [0.; 2];
        assert_eq!(wheel(MouseWheelUnit::Line, eframe::egui::vec2(1., 1.), false, &mut rest), (-120, 120));
        assert_eq!(wheel(MouseWheelUnit::Point, eframe::egui::vec2(-10., 0.), false, &mut rest), (30, 0));
    }
    #[test]
    fn a_slow_wheel_notch_on_a_mac_is_a_whole_one() {
        let up = |y| eframe::egui::vec2(0., y);
        let mut rest = [0.; 2];
        assert_eq!(wheel(MouseWheelUnit::Line, up(0.1), true, &mut rest), (0, 120));
        assert_eq!(wheel(MouseWheelUnit::Line, up(-0.1), true, &mut rest), (0, -120));
        assert_eq!(wheel(MouseWheelUnit::Line, up(3.), true, &mut rest), (0, 360));
        assert_eq!(wheel(MouseWheelUnit::Line, up(0.), true, &mut rest), (0, 0));
        assert_eq!(wheel(MouseWheelUnit::Line, up(0.5), false, &mut rest), (0, 60));
    }
    #[test]
    fn small_scrolls_add_up() {
        let mut i = Input::default();
        i.free();
        let event = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: eframe::egui::vec2(0., 0.25), modifiers: Modifiers::default() };
        assert!(i.event(&event).is_empty());
        assert_eq!(i.event(&event)[0]["dy"], 1);
    }
    #[test]
    fn a_held_hotkey_acts_once() {
        let chord = Modifiers { ctrl: true, alt: true, ..Default::default() };
        let escape = crate::keys::EscapeKeys::CtrlAlt;
        let down = |key| Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: chord };
        let (action, held) = pressed(&[down(Key::W)], escape, None).unwrap();
        assert_eq!(action, Shortcut::Fullscreen);
        assert!(pressed(&[down(Key::W)], escape, Some(held)).is_none(), "a repeat is not a second press");
        assert_eq!(pressed(&[down(Key::W), down(Key::S)], escape, Some(held)).unwrap().0, Shortcut::MenuButton);
        // The same key by position, whatever letter its release carries.
        assert!(held.is(Key::Z, Some(Key::W)) && !held.is(Key::W, Some(Key::Z)));
        assert!(held.is(Key::W, None));
    }
    #[test]
    fn release_lifts_held_keys_and_buttons() {
        let mut i = Input::default();
        i.capture();
        i.held.insert(65);
        i.buttons.insert("left");
        let events = i.release();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e["down"] == false));
        assert!(i.release().is_empty());
        assert!(i
            .event(&Event::MouseMoved(eframe::egui::vec2(5., 6.)))
            .is_empty());
    }
    #[test]
    fn recapture_does_not_forward_the_shortcut_control_key() {
        let mut i = Input::default();
        i.capture();
        assert!(i
            .modifiers(Modifiers {
                ctrl: true,
                ..Default::default()
            })
            .is_empty());
        i.modifiers(Modifiers::default());
        assert_eq!(
            i.modifiers(Modifiers {
                ctrl: true,
                ..Default::default()
            })
            .len(),
            1
        );
        assert_eq!(i.release().len(), 1);
    }
    #[test]
    fn one_hand_recapture_suppresses_both_modifiers_until_released() {
        let mut input=Input::default();input.capture();
        let chord=Modifiers{ctrl:true,alt:true,..Default::default()};
        assert!(input.modifiers(chord).is_empty());
        assert!(input.modifiers(Modifiers::default()).is_empty());
        let pressed=input.modifiers(chord);
        assert_eq!(pressed.len(),2);
        assert!(pressed.iter().all(|event|event["down"]==true));
        let released=input.release();
        assert_eq!(released.len(),2);
        assert!(released.iter().all(|event|event["down"]==false));
    }
    #[test]
    fn preserves_subpixel_mouse_motion() {
        let mut i = Input::default();
        i.capture();
        for _ in 0..3 {
            assert!(i
                .event(&Event::MouseMoved(eframe::egui::vec2(0.25, 0.)))
                .is_empty());
        }
        assert_eq!(
            i.event(&Event::MouseMoved(eframe::egui::vec2(0.25, 0.)))[0]["dx"],
            1
        );
    }

    #[test]
    fn free_pointer_forwards_keyboard_and_buttons_without_relative_mouse_motion() {
        let mut input=Input::default();input.free();
        assert!(input.enabled && !input.captured);
        assert!(input.event(&Event::MouseMoved(eframe::egui::vec2(30.,10.))).is_empty());
        let event=Event::Key {key:Key::A,physical_key:Some(Key::A),pressed:true,repeat:false,modifiers:Modifiers::default()};
        assert_eq!(input.event(&event)[0]["vk"],65);
        assert_eq!(input.release()[0]["down"],false);
        assert!(!input.enabled && !input.captured);
    }

    #[test]
    fn absolute_pointer_maps_only_the_displayed_picture_and_excludes_letterbox() {
        use eframe::egui::{pos2,Rect};
        let picture=Rect::from_min_max(pos2(20.,40.),pos2(620.,340.));
        let middle=Input::absolute(pos2(320.,190.),picture).unwrap();
        assert_eq!(middle["x"],0.5);assert_eq!(middle["y"],0.5);
        assert!(Input::absolute(pos2(10.,190.),picture).is_none());
        assert!(Input::absolute(pos2(320.,20.),picture).is_none());
        assert!(Input::absolute(pos2(0.,0.),Rect::NOTHING).is_none());
    }

    #[test]
    fn a_drag_past_the_picture_is_pinned_to_its_edge() {
        let picture=eframe::egui::Rect::from_min_size(eframe::egui::pos2(10.,20.),eframe::egui::vec2(100.,50.));
        let m=Input::absolute_clamped(eframe::egui::pos2(500.,0.),picture).unwrap();
        assert!(m["x"].as_f64().unwrap()>0.99 && m["y"]==0.0);
        let mut input=Input::default();assert!(!input.buttons_held());
        input.buttons.insert("left");assert!(input.buttons_held());
    }
    #[test]
    fn leaving_picture_releases_buttons_without_releasing_remote_keyboard() {
        let mut input=Input::default();input.free();input.held.insert(65);input.buttons.insert("left");
        let events=input.release_buttons();assert_eq!(events.len(),1);assert_eq!(events[0]["b"],"left");
        assert!(input.held.contains(&65));assert!(input.enabled);assert!(input.release_buttons().is_empty());
    }

    #[test]
    fn client_hotkeys_need_the_exact_escape_modifiers() {
        use crate::keys::EscapeKeys;
        let key=|key,modifiers,repeat| Event::Key{key,physical_key:Some(key),pressed:true,repeat,modifiers};
        let mods=|ctrl,alt,shift| Modifiers{ctrl,alt,shift,..Default::default()};
        assert_eq!(shortcut(&key(Key::W,mods(true,true,false),false),EscapeKeys::default()).map(|s|s.0),Some(Shortcut::Fullscreen),"Ctrl+Alt+W stays the default");
        let default=EscapeKeys::CtrlAltShift;
        assert_eq!(shortcut(&key(Key::W,mods(true,true,true),false),default).map(|s|s.0),Some(Shortcut::Fullscreen));
        assert_eq!(shortcut(&key(Key::Q,mods(true,true,true),false),default).map(|s|s.0),Some(Shortcut::Disconnect));
        assert_eq!(shortcut(&key(Key::S,mods(true,true,true),false),default).map(|s|s.0),Some(Shortcut::MenuButton));
        assert_eq!(shortcut(&key(Key::E,mods(true,true,true),false),default).map(|s|s.0),Some(Shortcut::Release));
        for letter in [Key::W,Key::Q,Key::S] {
            assert!(shortcut(&key(letter,mods(true,true,false),false),default).is_none(),"plain Ctrl+Alt belongs to host programs with the Ctrl+Alt+Shift chord");
        }
        assert!(shortcut(&key(Key::W,mods(true,true,true),true),default).is_none(),"no key repeat");
        assert!(shortcut(&key(Key::W,mods(true,false,true),false),default).is_none());
        assert!(shortcut(&key(Key::W,mods(false,true,true),false),default).is_none());
        assert!(shortcut(&key(Key::F,mods(true,true,true),false),default).is_none());
        assert!(shortcut(&key(Key::W,Modifiers{mac_cmd:true,ctrl:true,alt:true,shift:true,..Default::default()},false),default).is_none());
        assert_eq!(shortcut(&key(Key::Q,mods(true,true,false),false),EscapeKeys::CtrlAlt).map(|s|s.0),Some(Shortcut::Disconnect));
        assert!(shortcut(&key(Key::Q,mods(true,true,true),false),EscapeKeys::CtrlAlt).is_none());
        assert_eq!(shortcut(&key(Key::W,mods(true,false,true),false),EscapeKeys::CtrlShift).map(|s|s.0),Some(Shortcut::Fullscreen));
    }

    #[test]
    fn hook_owns_the_keyboard_without_double_sending() {
        let mut input=Input::default();input.free();
        input.modifiers(Modifiers::default());
        input.modifiers(Modifiers{shift:true,..Default::default()});
        let handed=input.keys_to_hook(true);
        assert_eq!(handed.len(),1);
        assert_eq!(handed[0]["down"],false,"window-path keys are lifted when the hook takes over");
        let key=Event::Key{key:Key::A,physical_key:Some(Key::A),pressed:true,repeat:false,modifiers:Modifiers::default()};
        // The hook swallows what it takes, so a key that still reaches the window was let through by it.
        assert_eq!(input.event(&key).len(),1,"a key the hook let through still goes to the host");
        assert!(!input.event(&Event::Copy).is_empty(),"a Ctrl+C the hook let through still copies on the host");
        assert_eq!(input.modifiers(Modifiers{ctrl:true,..Default::default()}).len(),1,"a Ctrl the hook let through goes too");
        input.modifiers(Modifiers::default());
        let click=Event::PointerButton{pos:eframe::egui::pos2(1.,1.),button:PointerButton::Primary,pressed:true,modifiers:Modifiers::default()};
        assert_eq!(input.event(&click).len(),1,"the mouse still works");
        assert!(input.keys_to_hook(false).is_empty());
        assert!(input.modifiers(Modifiers{ctrl:true,..Default::default()}).is_empty(),"a modifier still down is not sent");
        input.modifiers(Modifiers::default());
        assert_eq!(input.modifiers(Modifiers{ctrl:true,..Default::default()}).len(),1);
    }

    #[test]
    fn painted_video_layer_is_hittable_but_local_popups_take_precedence() {
        use eframe::egui::{self,Context,RawInput,Rect,pos2,vec2};
        let ctx=Context::default();
        let mut video=None;
        for _ in 0..2 {
            let _=ctx.run(RawInput{screen_rect:Some(Rect::from_min_size(pos2(0.,0.),vec2(640.,400.))),..Default::default()},|ctx| {
                egui::CentralPanel::default().show(ctx,|ui| {
                    let (_,rect)=ui.allocate_space(ui.available_size());
                    ui.painter().rect_filled(rect,0.,egui::Color32::BLACK);
                    video=Some((rect,ui.layer_id()));
                });
            });
        }
        let (rect,layer)=video.unwrap();
        assert_eq!(ctx.layer_id_at(rect.center()),Some(layer),"A painted video surface must accept free-pointer input");
        for _ in 0..2 {
            let _=ctx.run(RawInput{screen_rect:Some(Rect::from_min_size(pos2(0.,0.),vec2(640.,400.))),..Default::default()},|ctx| {
                egui::CentralPanel::default().show(ctx,|ui|{ui.allocate_space(ui.available_size());});
                egui::Area::new(egui::Id::new("local-stream-menu")).order(egui::Order::Foreground)
                    .fixed_pos(rect.center()-vec2(40.,20.)).show(ctx,|ui|{ui.allocate_space(vec2(80.,40.));});
            });
        }
        assert_ne!(ctx.layer_id_at(rect.center()),Some(layer),"A local popup must not forward input into the remote desktop");
    }
}
