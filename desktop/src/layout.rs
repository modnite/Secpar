//! Key positions, for hosts that read keys through their own keyboard layout.
//!
//! The Mac and Linux apps name each key as a US keyboard does. A Windows host then looks that name up
//! in its own layout, so with French keyboards on both sides A typed Q. When this computer's layout is
//! not the US one, keys go out with their position too, and the host's layout decides, as if its own
//! keyboard had been used. With the US layout the name already says it all, so nothing changes.
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

/// The keys a layout moves: position (set 1 scan code, which is also the evdev code), US name, and what
/// it types on a US keyboard.
const KEYS: [(u8, u16, char); 47] = [
    (0x29, 0xC0, '`'), (0x02, 0x31, '1'), (0x03, 0x32, '2'), (0x04, 0x33, '3'), (0x05, 0x34, '4'), (0x06, 0x35, '5'),
    (0x07, 0x36, '6'), (0x08, 0x37, '7'), (0x09, 0x38, '8'), (0x0A, 0x39, '9'), (0x0B, 0x30, '0'), (0x0C, 0xBD, '-'),
    (0x0D, 0xBB, '='), (0x10, 0x51, 'q'), (0x11, 0x57, 'w'), (0x12, 0x45, 'e'), (0x13, 0x52, 'r'), (0x14, 0x54, 't'),
    (0x15, 0x59, 'y'), (0x16, 0x55, 'u'), (0x17, 0x49, 'i'), (0x18, 0x4F, 'o'), (0x19, 0x50, 'p'), (0x1A, 0xDB, '['),
    (0x1B, 0xDD, ']'), (0x2B, 0xDC, '\\'), (0x1E, 0x41, 'a'), (0x1F, 0x53, 's'), (0x20, 0x44, 'd'), (0x21, 0x46, 'f'),
    (0x22, 0x47, 'g'), (0x23, 0x48, 'h'), (0x24, 0x4A, 'j'), (0x25, 0x4B, 'k'), (0x26, 0x4C, 'l'), (0x27, 0xBA, ';'),
    (0x28, 0xDE, '\''), (0x2C, 0x5A, 'z'), (0x2D, 0x58, 'x'), (0x2E, 0x43, 'c'), (0x2F, 0x56, 'v'), (0x30, 0x42, 'b'),
    (0x31, 0x4E, 'n'), (0x32, 0x4D, 'm'), (0x33, 0xBC, ','), (0x34, 0xBE, '.'), (0x35, 0xBF, '/'),
];
/// The extra key beside the left Shift of European keyboards.
const ISO: (u8, u16) = (0x56, 0xE2);

fn position(vk: u16) -> Option<u8> {
    if vk == ISO.1 { return Some(ISO.0); }
    KEYS.iter().find(|(_, name, _)| *name == vk).map(|(pos, ..)| *pos)
}

/// This computer's layout is not the US one.
static OTHER: AtomicBool = AtomicBool::new(false);
/// `types`: what the key at a position types without Shift. None where that isn't known.
pub fn learn(types: impl Fn(u8) -> Option<char>) { OTHER.store(!is_us(types), Ordering::Relaxed); }
/// A layout that can't be read counts as US: its keys go out as they always have.
fn is_us(types: impl Fn(u8) -> Option<char>) -> bool {
    KEYS.iter().all(|(pos, _, us)| types(*pos).is_none_or(|c| c == *us))
}

/// One key for the host. `vk` is the key's US name.
pub fn key(vk: u16, down: bool) -> Value { message(vk, down, OTHER.load(Ordering::Relaxed)) }
fn message(vk: u16, down: bool, other: bool) -> Value {
    match position(vk).filter(|_| other) {
        Some(pos) => json!({"t":"key","vk":vk,"down":down,"pos":pos}),
        None => json!({"t":"key","vk":vk,"down":down}),
    }
}

/// What a compiled XKB keymap, the text a Wayland compositor hands out, puts on the key at `pos`.
#[cfg(any(target_os = "linux", test))]
pub fn in_keymap(keymap: &str, group: usize, pos: u8) -> Option<char> {
    let name = match pos {
        0x29 => "TLDE".into(),
        0x2B => "BKSL".into(),
        0x02..=0x0D => format!("AE{:02}", pos - 1),
        0x10..=0x1B => format!("AD{:02}", pos - 0x0F),
        0x1E..=0x28 => format!("AC{:02}", pos - 0x1D),
        0x2C..=0x35 => format!("AB{:02}", pos - 0x2B),
        _ => return None,
    };
    // xkb_symbols: `key <AD01> { [ q, Q ] };`, more groups in more brackets or as symbols[Group1]= [ q ].
    let symbols = &keymap[keymap.find("xkb_symbols")?..];
    let entry = &symbols[symbols.find(&format!("key <{name}>"))?..];
    let entry = &entry[..entry.find('}')?];
    let mut groups = entry.split('[').skip(1).filter_map(|part| part.split(']').next()).map(str::trim)
        .filter(|part| !part.to_ascii_lowercase().starts_with("group"));
    let first = groups.next()?;
    let symbol = groups.nth(group.checked_sub(1).unwrap_or(usize::MAX)).unwrap_or(first).split(',').next()?.trim();
    named(symbol)
}
/// The character of an XKB symbol name. One that is no US key gives a character that is none either.
#[cfg(any(target_os = "linux", test))]
fn named(symbol: &str) -> Option<char> {
    let mut chars = symbol.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) { return Some(c); }
    Some(match symbol {
        "" => return None,
        "grave" => '`', "minus" => '-', "equal" => '=', "bracketleft" => '[', "bracketright" => ']', "backslash" => '\\',
        "semicolon" => ';', "apostrophe" => '\'', "comma" => ',', "period" => '.', "slash" => '/',
        _ => '\u{FFFD}',
    })
}
/// The character of an X11 keysym.
#[cfg(target_os = "linux")]
pub fn of_keysym(keysym: u32) -> Option<char> {
    match keysym {
        0 => None,
        0x20..=0x7E => char::from_u32(keysym),
        _ => Some('\u{FFFD}'),
    }
}

/// Reads the layout in use on a Mac, once a second at most: it can change during a stream.
/// Only on the window's thread, as Apple asks.
#[cfg(target_os = "macos")]
pub fn look_now_and_then() {
    use std::time::{Duration, Instant};
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    if last.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) { return; }
    *last = Some(Instant::now());
    look();
}
#[cfg(target_os = "macos")]
fn look() {
    use std::ffi::c_void;
    #[link(name = "Carbon", kind = "framework")]
    extern "C" {
        static kTISPropertyUnicodeKeyLayoutData: *const c_void;
        fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut c_void;
        fn TISGetInputSourceProperty(source: *mut c_void, key: *const c_void) -> *const c_void;
        fn LMGetKbdType() -> u8;
        fn UCKeyTranslate(layout: *const c_void, code: u16, action: u16, modifiers: u32, keyboard: u32, options: u32,
            dead: *mut u32, room: usize, length: *mut usize, text: *mut u16) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDataGetBytePtr(data: *const c_void) -> *const c_void;
        fn CFRelease(object: *const c_void);
    }
    // SAFETY: the layout data belongs to the source, which is released after the last use.
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() { return; }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let layout = if data.is_null() { std::ptr::null() } else { CFDataGetBytePtr(data) };
        if !layout.is_null() {
            let keyboard = u32::from(LMGetKbdType());
            learn(|pos| {
                let code = crate::mac_rules::code(position_name(pos)?)?;
                let (mut dead, mut length, mut text) = (0u32, 0usize, [0u16; 4]);
                // kUCKeyActionDown, no modifiers, no dead keys.
                if UCKeyTranslate(layout, code, 0, 0, keyboard, 1, &mut dead, text.len(), &mut length, text.as_mut_ptr()) != 0 || length == 0 { return None; }
                char::decode_utf16(text[..length.min(4)].iter().copied()).next()?.ok()
            });
        }
        CFRelease(source);
    }
}
#[cfg(any(target_os = "macos", test))]
fn position_name(pos: u8) -> Option<u16> { KEYS.iter().find(|(p, ..)| *p == pos).map(|(_, vk, _)| *vk) }

#[cfg(test)]
mod tests {
    use super::*;
    /// The same table as the one Linux hosts type from.
    #[test]
    #[cfg(target_os = "linux")]
    fn positions_match_the_linux_host() {
        for vk in KEYS.iter().map(|(_, vk, _)| *vk).chain([ISO.1]) {
            assert_eq!(secpar_host_linux::input::virtual_key(u32::from(position(vk).unwrap())), Some(vk));
        }
    }
    #[test]
    fn a_mac_has_a_key_at_every_position() {
        for (pos, vk, _) in KEYS {
            let code = crate::mac_rules::code(position_name(pos).unwrap()).unwrap();
            assert_eq!(crate::mac_rules::vk(code), Some(vk));
        }
    }
    #[test]
    fn a_us_layout_changes_nothing() {
        let us = |pos| KEYS.iter().find(|(p, ..)| *p == pos).map(|(.., c)| *c);
        assert!(is_us(us));
        assert!(is_us(|_| None));
        assert!(!is_us(|pos| if pos == 0x15 { Some('z') } else { us(pos) }));
        assert_eq!(message(0x59, true, false), json!({"t":"key","vk":0x59,"down":true}));
        assert_eq!(message(0x59, true, true), json!({"t":"key","vk":0x59,"down":true,"pos":0x15}));
        // Enter is the same key on every layout.
        assert_eq!(message(0x0D, false, true), json!({"t":"key","vk":0x0D,"down":false}));
    }
    #[test]
    fn layouts_are_read_from_a_keymap() {
        let keymap = r#"xkb_keycodes { <AD01> = 24; }; xkb_symbols "pc_us_fr" {
            key <AE01> { [ 1, exclam ], [ ampersand, 1 ] };
            key <AD01> { [ q, Q ], [ a, A ] };
            key <AD06> { type= "ALPHABETIC", symbols[Group1]= [ z, Z ] };
            key <AC10> { symbols[Group1]= [ semicolon, colon ], symbols[Group2]= [ m, M ] };
        };"#;
        assert_eq!(in_keymap(keymap, 0, 0x10), Some('q'));
        assert_eq!(in_keymap(keymap, 1, 0x10), Some('a'));
        assert_eq!(in_keymap(keymap, 0, 0x15), Some('z'));
        assert_eq!(in_keymap(keymap, 1, 0x15), Some('z'));
        assert_eq!(in_keymap(keymap, 1, 0x27), Some('m'));
        assert_eq!(in_keymap(keymap, 1, 0x02), Some('\u{FFFD}'));
        assert_eq!(in_keymap(keymap, 0, 0x2C), None);
    }
}
