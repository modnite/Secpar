//! The Host setting (on by default) "Leave graphics headroom for the stream" (`cap_games`). While a device
//! streams, NVIDIA's global "Max Frame Rate" is set to the stream's frame rate, so a game can't
//! keep the card so busy that every stream frame waits behind it. On 2026-12-17 a game took the
//! host's RTX 2060 to the point where each encode waited 17-44 ms on the GPU instead of about 3,
//! and the stream on a LAN laptop stuttered every minute or two. Raising Secpar's GPU scheduling
//! class to realtime instead is not safe on NVIDIA: it can hang the encoder (win::gpu_priority).
//!
//! The owner's own global value (none, or their own limit) is put back when the last stream ends.
//! If the host stops while capped, a file in the data folder keeps that value and the next start
//! puts it back ([`restore_leftover`]). A game whose own NVIDIA profile sets a limit keeps that one.
//! Off by default: while someone watches, local play runs at the cap too.

use std::sync::Mutex;
use windows::core::s;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

/// FRL_FPS_ID in NvApiDriverSettings.h: "Frame Rate Limiter" (Max Frame Rate), 0 = off.
const FRL_FPS: u32 = 0x1083_5002;
const OK: i32 = 0;
const SETTING_NOT_FOUND: i32 = -160;
const UNICODE_MAX: usize = 2048;
type Handle = *mut core::ffi::c_void;

#[repr(C)]
struct Setting {
    version: u32,
    name: [u16; UNICODE_MAX],
    id: u32,
    kind: u32,
    location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined: [u32; 1025],
    current: [u32; 1025],
}

/// Streams holding the cap: (hold id, the stream's frame rate).
struct State {
    next: u64,
    holds: Vec<(u64, u32)>,
    /// The global value before the first hold (None: not set), and the cap now applied.
    saved: Option<Option<u32>>,
    applied: Option<u32>,
}

static STATE: Mutex<State> = Mutex::new(State { next: 0, holds: Vec::new(), saved: None, applied: None });

/// Keeps the cap on while it lives (one per stream).
pub struct Hold(u64);

/// Caps games at `fps` until the returned hold drops. Several streams: the highest of their rates.
pub fn hold(fps: u32) -> Hold {
    let mut st = STATE.lock().unwrap();
    st.next += 1;
    let id = st.next;
    st.holds.push((id, fps.clamp(1, 1023)));
    update(&mut st);
    Hold(id)
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut st = STATE.lock().unwrap();
        st.holds.retain(|(id, _)| *id != self.0);
        update(&mut st);
    }
}

/// What the global limit should be: the highest held rate, or the saved value with no holds.
fn wanted(st: &State) -> Option<Option<u32>> {
    match st.holds.iter().map(|(_, fps)| *fps).max() {
        Some(fps) => Some(Some(fps)),
        None => st.saved.map(|_| None),
    }
}

fn update(st: &mut State) {
    match wanted(st) {
        Some(Some(fps)) if st.applied != Some(fps) => {
            if st.saved.is_none() {
                match drs(|d| d.get()) {
                    Ok(previous) => {
                        st.saved = Some(previous);
                        remember(previous);
                    }
                    Err(e) => {
                        crate::log::line(&format!("stream: games not capped: {e}"));
                        return;
                    }
                }
            }
            match drs(|d| d.set(Some(fps))) {
                Ok(()) => {
                    st.applied = Some(fps);
                    crate::log::line(&format!("stream: games capped at {fps} fps while devices watch"));
                }
                Err(e) => crate::log::line(&format!("stream: games not capped: {e}")),
            }
        }
        Some(None) => {
            let previous = st.saved.take().flatten();
            st.applied = None;
            match drs(|d| d.set(previous)) {
                Ok(()) => {
                    forget();
                    crate::log::line("stream: games' frame rate limit put back");
                }
                Err(e) => crate::log::line(&format!("stream: games' frame rate limit not put back: {e}")),
            }
        }
        _ => {}
    }
}

/// The file that keeps the owner's own value while games are capped.
fn leftover_path() -> std::path::PathBuf {
    crate::data_dir().join("framecap-restore.json")
}

fn remember(previous: Option<u32>) {
    let _ = std::fs::write(leftover_path(), serde_json::json!({ "previous": previous }).to_string());
}

fn forget() {
    let _ = std::fs::remove_file(leftover_path());
}

/// At start: a cap left on by a host that stopped mid-stream goes back to the owner's value.
pub fn restore_leftover() {
    let Ok(text) = std::fs::read_to_string(leftover_path()) else { return };
    let previous = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["previous"].as_u64()).map(|v| v as u32);
    match drs(|d| d.set(previous)) {
        Ok(()) => {
            forget();
            crate::log::line("stream: a games frame rate cap left from before was put back");
        }
        Err(e) => crate::log::line(&format!("stream: leftover games cap not put back: {e}")),
    }
}

struct Drs {
    session: Handle,
    profile: Handle,
    get_setting: unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32,
    set_setting: unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32,
    delete_setting: unsafe extern "C" fn(Handle, Handle, u32) -> i32,
    save: unsafe extern "C" fn(Handle) -> i32,
}

impl Drs {
    fn get(&self) -> Result<Option<u32>, String> {
        let mut setting = zeroed::<Setting>();
        setting.version = std::mem::size_of::<Setting>() as u32 | (1 << 16);
        // SAFETY: a versioned NVDRS_SETTING and live handles, as nvapi.h declares the call.
        let status = unsafe { (self.get_setting)(self.session, self.profile, FRL_FPS, &mut *setting) };
        match status {
            OK => Ok(Some(setting.current[0]).filter(|v| *v != 0)),
            SETTING_NOT_FOUND => Ok(None),
            s => Err(format!("reading the limit failed ({s})")),
        }
    }

    fn set(&self, fps: Option<u32>) -> Result<(), String> {
        // SAFETY: as in `get`; the setting is a plain DWORD.
        let status = unsafe {
            match fps {
                Some(fps) => {
                    let mut setting = zeroed::<Setting>();
                    setting.version = std::mem::size_of::<Setting>() as u32 | (1 << 16);
                    setting.id = FRL_FPS;
                    setting.current[0] = fps;
                    (self.set_setting)(self.session, self.profile, &mut *setting)
                }
                None => match (self.delete_setting)(self.session, self.profile, FRL_FPS) {
                    SETTING_NOT_FOUND => OK,
                    s => s,
                },
            }
        };
        if status != OK {
            return Err(format!("changing the limit failed ({status})"));
        }
        // SAFETY: live session handle.
        match unsafe { (self.save)(self.session) } {
            OK => Ok(()),
            s => Err(format!("NVIDIA settings not saved ({s})")),
        }
    }
}

fn zeroed<T>() -> Box<T> {
    // SAFETY: the NVAPI struct is plain integers and arrays, valid when all zero.
    unsafe { Box::new(std::mem::zeroed()) }
}

/// Runs `f` on the global NVIDIA profile in a fresh settings session.
fn drs<T>(f: impl FnOnce(&Drs) -> Result<T, String>) -> Result<T, String> {
    // SAFETY: NVAPI entry points from nvapi64.dll's own QueryInterface (ids from nvapi_interface.h),
    // called as nvapi.h declares them; the session is destroyed below.
    unsafe {
        let dll = LoadLibraryW(windows::core::w!("nvapi64.dll")).map_err(|_| "no NVIDIA driver".to_string())?;
        let query = GetProcAddress(dll, s!("nvapi_QueryInterface")).ok_or("NVAPI has no QueryInterface")?;
        let query: unsafe extern "C" fn(u32) -> *const core::ffi::c_void = std::mem::transmute(query);
        macro_rules! nv {
            ($id:expr, $t:ty) => {{
                let id: u32 = $id;
                let p = query(id);
                if p.is_null() {
                    return Err(format!("NVAPI call {id:#x} missing"));
                }
                std::mem::transmute::<*const core::ffi::c_void, $t>(p)
            }};
        }
        let initialize = nv!(0x0150_E828, unsafe extern "C" fn() -> i32);
        let create_session = nv!(0x0694_D52E, unsafe extern "C" fn(*mut Handle) -> i32);
        let destroy_session = nv!(0xDAD9_CFF8, unsafe extern "C" fn(Handle) -> i32);
        let load = nv!(0x375D_BD6B, unsafe extern "C" fn(Handle) -> i32);
        let global = nv!(0x617B_FF9F, unsafe extern "C" fn(Handle, *mut Handle) -> i32);
        let get_setting = nv!(0x73BF_8338, unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32);
        let set_setting = nv!(0x577D_D202, unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32);
        let delete_setting = nv!(0xE4A2_6362, unsafe extern "C" fn(Handle, Handle, u32) -> i32);
        let save = nv!(0xFCBC_7E14, unsafe extern "C" fn(Handle) -> i32);
        let status = initialize();
        if status != OK {
            return Err(format!("NVAPI did not start ({status})"));
        }
        let mut session: Handle = std::ptr::null_mut();
        let status = create_session(&mut session);
        if status != OK {
            return Err(format!("no NVIDIA settings session ({status})"));
        }
        let result = (|| {
            let status = load(session);
            if status != OK {
                return Err(format!("NVIDIA settings did not load ({status})"));
            }
            let mut profile: Handle = std::ptr::null_mut();
            let status = global(session, &mut profile);
            if status != OK {
                return Err(format!("no global NVIDIA profile ({status})"));
            }
            f(&Drs { session, profile, get_setting, set_setting, delete_setting, save })
        })();
        destroy_session(session);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(holds: &[u32], saved: Option<Option<u32>>) -> State {
        State { next: 0, holds: holds.iter().enumerate().map(|(i, f)| (i as u64, *f)).collect(), saved, applied: None }
    }

    #[test]
    fn the_cap_is_the_fastest_stream_and_goes_back_after_the_last() {
        assert_eq!(wanted(&state(&[], None)), None, "never capped: nothing to do");
        assert_eq!(wanted(&state(&[60], None)), Some(Some(60)));
        assert_eq!(wanted(&state(&[60, 120], Some(None))), Some(Some(120)), "a phone at 60 and a PC at 120");
        assert_eq!(wanted(&state(&[], Some(Some(144)))), Some(None), "the last stream ended: put the owner's 144 back");
        assert_eq!(std::mem::size_of::<Setting>(), 12320);
    }
}
