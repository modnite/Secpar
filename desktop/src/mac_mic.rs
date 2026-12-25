//! Bluetooth headphones drop to telephone sound while their microphone is open. With the microphone
//! left on the system's default, the Mac's built-in one is used instead, so they keep their sound.

/// How a sound device is connected, as Core Audio's four letters.
const BLUETOOTH: [u32; 2] = [u32::from_be_bytes(*b"blue"), u32::from_be_bytes(*b"blea")];
const BUILT_IN: u32 = u32::from_be_bytes(*b"bltn");
/// The source of a built-in microphone. A line-in socket is built in too.
const MICROPHONE: u32 = u32::from_be_bytes(*b"imic");

#[derive(Clone)]
struct Input { uid: String, transport: u32, source: u32 }

/// The microphone to use in place of the default `input`, when that one is in the headphones that
/// play the sound. Not with the lid closed, which cuts the built-in microphone off.
fn choose(input: u32, output: u32, lid_closed: bool, all: &[Input]) -> Option<String> {
    if !BLUETOOTH.contains(&input) || !BLUETOOTH.contains(&output) || lid_closed { return None; }
    all.iter().find(|d| d.transport == BUILT_IN && d.source == MICROPHONE).map(|d| d.uid.clone())
}

/// The id cpal knows that microphone by.
#[cfg(target_os = "macos")]
pub fn instead_of_headphones() -> Option<String> {
    let (input, output) = (system::default(*b"dIn "), system::default(*b"dOut"));
    let (input, output) = (system::transport(input), system::transport(output));
    if !BLUETOOTH.contains(&input) { return None; }
    choose(input, output, system::lid_closed(), &system::inputs())
}

#[cfg(target_os = "macos")]
mod system {
    use super::Input;
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use std::ffi::{c_char, c_void};

    #[repr(C)]
    struct Address { selector: u32, scope: u32, element: u32 }
    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
        fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32) -> i32;
    }
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(port: u32, matching: *mut c_void) -> u32;
        fn IORegistryEntryCreateCFProperty(entry: u32, key: *const c_void, allocator: *const c_void, options: u32) -> *mut AnyObject;
        fn IOObjectRelease(object: u32) -> i32;
    }
    const SYSTEM: u32 = 1;
    const GLOBAL: [u8; 4] = *b"glob";
    const INPUT: [u8; 4] = *b"inpt";

    fn address(selector: [u8; 4], scope: [u8; 4]) -> Address {
        Address { selector: u32::from_be_bytes(selector), scope: u32::from_be_bytes(scope), element: 0 }
    }
    fn number(object: u32, selector: [u8; 4], scope: [u8; 4]) -> u32 {
        let (mut value, mut size) = (0u32, 4u32);
        // SAFETY: a property of four bytes, and `size` says so.
        let status = unsafe { AudioObjectGetPropertyData(object, &address(selector, scope), 0, std::ptr::null(), &mut size, (&raw mut value).cast()) };
        if status == 0 { value } else { 0 }
    }
    pub fn default(which: [u8; 4]) -> u32 { number(SYSTEM, which, GLOBAL) }
    pub fn transport(device: u32) -> u32 { if device == 0 { 0 } else { number(device, *b"tran", GLOBAL) } }

    fn uid(device: u32) -> Option<String> {
        let (mut value, mut size) = (std::ptr::null_mut::<AnyObject>(), std::mem::size_of::<*mut AnyObject>() as u32);
        // SAFETY: the property is a CFString that the caller owns, which is an NSString too.
        unsafe {
            if AudioObjectGetPropertyData(device, &address(*b"uid ", GLOBAL), 0, std::ptr::null(), &mut size, (&raw mut value).cast()) != 0 { return None; }
            let value = Retained::from_raw(value)?;
            let bytes: *const c_char = msg_send![&value, UTF8String];
            (!bytes.is_null()).then(|| std::ffi::CStr::from_ptr(bytes).to_string_lossy().into_owned())
        }
    }
    pub fn inputs() -> Vec<Input> {
        let all = address(*b"dev#", GLOBAL);
        let mut size = 0u32;
        // SAFETY: the list is an array of device numbers, and the second call writes at most `size` bytes.
        let devices = unsafe {
            if AudioObjectGetPropertyDataSize(SYSTEM, &all, 0, std::ptr::null(), &mut size) != 0 { return Vec::new(); }
            let mut devices = vec![0u32; size as usize / 4];
            size = devices.len() as u32 * 4;
            if AudioObjectGetPropertyData(SYSTEM, &all, 0, std::ptr::null(), &mut size, devices.as_mut_ptr().cast()) != 0 { return Vec::new(); }
            devices.truncate(size as usize / 4);
            devices
        };
        devices.into_iter().filter_map(|d| Some(Input { transport: transport(d), source: number(d, *b"ssrc", INPUT), uid: uid(d)? })).collect()
    }

    pub fn lid_closed() -> bool {
        // SAFETY: IOKit calls as documented: the matching dictionary is used up by the lookup, the
        // property is a CFBoolean (an NSNumber) that the caller owns, and the entry is given back.
        unsafe {
            let entry = IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()));
            if entry == 0 { return false; }
            let key: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"AppleClamshellState".as_ptr()];
            let value = Retained::from_raw(IORegistryEntryCreateCFProperty(entry, key.cast(), std::ptr::null(), 0));
            IOObjectRelease(entry);
            value.is_some_and(|v| msg_send![&v, boolValue])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_microphone_stands_in_for_bluetooth_headphones_only() {
        let device = |uid: &str, transport, source| Input { uid: uid.into(), transport, source };
        let usb = u32::from_be_bytes(*b"usb ");
        let laptop = [device("headset", BLUETOOTH[0], 0), device("line", BUILT_IN, u32::from_be_bytes(*b"line")), device("mic", BUILT_IN, MICROPHONE)];
        assert_eq!(choose(BLUETOOTH[0], BLUETOOTH[0], false, &laptop).as_deref(), Some("mic"));
        assert_eq!(choose(BLUETOOTH[1], BLUETOOTH[0], false, &laptop).as_deref(), Some("mic"));
        assert_eq!(choose(usb, BLUETOOTH[0], false, &laptop), None);
        assert_eq!(choose(BLUETOOTH[0], BUILT_IN, false, &laptop), None, "the sound isn't in the headphones");
        assert_eq!(choose(BLUETOOTH[0], BLUETOOTH[0], true, &laptop), None, "lid closed");
        assert_eq!(choose(BLUETOOTH[0], BLUETOOTH[0], false, &laptop[..2]), None, "a Mac mini has only a line in");
    }
}
