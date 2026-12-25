//! A stylus as Windows sees one: a synthetic pen with pressure, tilt, button and eraser (Windows 10
//! 1809 and later). The functions are looked up at run time, so older versions still start.
use secpar_host_core::pen::{Pen, FULL};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows::core::{s, w};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Controls::{POINTER_TYPE_INFO, POINTER_TYPE_INFO_0};
use windows::Win32::UI::Input::Pointer::*;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN, SM_CXSCREEN, SM_CYSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN};

type Create = unsafe extern "system" fn(i32, u32, i32) -> *mut core::ffi::c_void;
type Inject = unsafe extern "system" fn(*mut core::ffi::c_void, *const POINTER_TYPE_INFO, u32) -> i32;

/// Windows lets go of a pen it hasn't heard from for a moment, however still the hand is.
const REPEAT: Duration = Duration::from_millis(50);

fn functions() -> Option<(Create, Inject)> {
    static FOUND: OnceLock<Option<(Create, Inject)>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        // SAFETY: user32.dll is loaded in every process with windows; the types match its header.
        unsafe {
            let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
            let create = GetProcAddress(user32, s!("CreateSyntheticPointerDevice"))?;
            let inject = GetProcAddress(user32, s!("InjectSyntheticPointerInput"))?;
            Some((std::mem::transmute::<_, Create>(create), std::mem::transmute::<_, Inject>(inject)))
        }
    })
}

/// Whether this Windows takes a pen from a program.
pub fn available() -> bool {
    functions().is_some()
}

/// What Windows is told, apart from the place: the flags of the pointer and of the pen.
fn flags(was: &Pen, now: &Pen) -> (u32, u32) {
    let pointer = match (was.down, now.down) {
        // Lifting comes first; leaving is an update of its own.
        _ if !now.on => if was.down { POINTER_FLAG_UP.0 } else { POINTER_FLAG_UPDATE.0 },
        (false, true) => POINTER_FLAG_INRANGE.0 | POINTER_FLAG_INCONTACT.0 | POINTER_FLAG_DOWN.0,
        (true, true) => POINTER_FLAG_INRANGE.0 | POINTER_FLAG_INCONTACT.0 | POINTER_FLAG_UPDATE.0,
        (true, false) => POINTER_FLAG_INRANGE.0 | POINTER_FLAG_UP.0,
        (false, false) => POINTER_FLAG_INRANGE.0 | POINTER_FLAG_UPDATE.0,
    };
    let pen = if now.b { PEN_FLAG_BARREL } else { 0 } | if now.e { PEN_FLAG_ERASER } else { 0 };
    (pointer, pen)
}

struct Device {
    handle: *mut core::ffi::c_void,
    last: Pen,
    at: POINT,
    /// Counts the messages, so a repeat of an older one stops.
    told: u64,
}
// SAFETY: the handle is a user object that any thread of the process may use.
unsafe impl Send for Device {}

static DEVICE: Mutex<Option<Device>> = Mutex::new(None);

impl Device {
    fn send(&self, inject: Inject, pointer: u32, pen_flags: u32, pen: &Pen) -> bool {
        let info = POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 {
                penInfo: POINTER_PEN_INFO {
                    pointerInfo: POINTER_INFO {
                        pointerType: PT_PEN,
                        pointerFlags: POINTER_FLAGS(pointer),
                        ptPixelLocation: self.at,
                        ..Default::default()
                    },
                    penFlags: pen_flags,
                    penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
                    pressure: if pen.down { pen.p.clamp(1, FULL) as u32 } else { 0 },
                    rotation: 0,
                    tiltX: pen.tx,
                    tiltY: pen.ty,
                },
            },
        };
        // SAFETY: one initialised POINTER_TYPE_INFO and a live device.
        unsafe { inject(self.handle, &info, 1) != 0 }
    }
}

/// Moves the pen on `rect` (left, top, right, bottom; the primary display when none). False when
/// Windows wouldn't take it, as on the lock screen.
pub fn inject(pen: &Pen, rect: Option<[i32; 4]>) -> bool {
    let Some((create, inject)) = functions() else { return false };
    let mut slot = DEVICE.lock().unwrap();
    if slot.is_none() {
        if !pen.on {
            return true;
        }
        // SAFETY: one pen (PT_PEN), with Windows' usual feedback.
        let handle = unsafe { create(PT_PEN.0, 1, 1) };
        if handle.is_null() {
            crate::log::line(&format!("input: no pen ({:?})", std::io::Error::last_os_error()));
            return false;
        }
        crate::log::line("input: pen ready");
        *slot = Some(Device { handle, last: Pen::default(), at: POINT::default(), told: 0 });
    }
    let device = slot.as_mut().expect("made above");
    if !pen.on && !device.last.on {
        return true;
    }
    if pen.on {
        // SAFETY: plain metric queries.
        let (vx, vy, w, h) = unsafe {
            (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
        };
        device.at = place(pen, rect.unwrap_or([0, 0, w, h]), (vx, vy));
    }
    let (pointer, pen_flags) = flags(&device.last, pen);
    let lifting = !pen.on && device.last.down;
    let taken = device.send(inject, pointer, pen_flags, pen);
    if lifting {
        device.send(inject, POINTER_FLAG_UPDATE.0, 0, pen);
    }
    device.told += 1;
    if !taken {
        device.last = Pen::default();
        return false;
    }
    let (told, was_on) = (device.told, device.last.on);
    device.last = *pen;
    drop(slot);
    if pen.on && !was_on {
        std::thread::spawn(move || repeat(inject, told));
    }
    true
}

/// Says the same again while the pen is near and nothing newer came.
fn repeat(inject: Inject, mut told: u64) {
    loop {
        std::thread::sleep(REPEAT);
        crate::win::desk::follow();
        let slot = DEVICE.lock().unwrap();
        let Some(device) = slot.as_ref().filter(|d| d.last.on) else { return };
        if device.told == told {
            let (pointer, pen_flags) = flags(&device.last, &device.last);
            device.send(inject, pointer, pen_flags, &device.last);
        }
        told = device.told;
    }
}

/// Pixels from the corner of the whole desktop, which is what the injection counts from.
fn place(pen: &Pen, [l, t, r, b]: [i32; 4], (vx, vy): (i32, i32)) -> POINT {
    let along = |f: f64, from: i32, to: i32| from + (f * (to - from - 1).max(0) as f64).round() as i32;
    POINT { x: along(pen.x, l, r) - vx, y: along(pen.y, t, b) - vy }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stroke_comes_down_moves_and_lifts() {
        let near = Pen { on: true, ..Default::default() };
        let down = Pen { down: true, b: true, ..near };
        let (range, contact) = (POINTER_FLAG_INRANGE.0, POINTER_FLAG_INCONTACT.0);
        assert_eq!(flags(&Pen::default(), &near), (range | POINTER_FLAG_UPDATE.0, 0));
        assert_eq!(flags(&near, &down), (range | contact | POINTER_FLAG_DOWN.0, PEN_FLAG_BARREL));
        assert_eq!(flags(&down, &down).0, range | contact | POINTER_FLAG_UPDATE.0);
        assert_eq!(flags(&down, &near).0, range | POINTER_FLAG_UP.0);
        assert_eq!(flags(&near, &Pen::default()).0, POINTER_FLAG_UPDATE.0);
        assert_eq!(flags(&down, &Pen::default()).0, POINTER_FLAG_UP.0);
    }

    #[test]
    fn places_count_from_the_corner_of_the_desktop() {
        let at = |x, y, rect, origin| { let p = place(&Pen { x, y, ..Default::default() }, rect, origin); (p.x, p.y) };
        assert_eq!(at(1., 1., [0, 0, 1920, 1080], (0, 0)), (1919, 1079));
        assert_eq!(at(0., 0.5, [-1280, 0, 0, 1025], (-1280, -200)), (0, 712));
        assert_eq!(at(0., 0., [0, 0, 1920, 1080], (-1280, 0)), (1280, 0));
    }
}
