//! An NVIDIA driver profile that keeps the GPU at full clocks while Secpar runs. Without it the
//! driver kept the host's GPU in its idle power state (P8) through whole streams: 615 MHz with the
//! screen in use and 300 MHz on a still one. Encodes then averaged about 10 ms with spikes past
//! 20 ms in one of six 10 s windows, which doubled frames on the client, worst right after a still
//! screen started moving again. Parsec's own guide tells users to set "Prefer maximum performance"
//! by hand and Sunshine writes the same profile through NVAPI; this does it for Secpar's own
//! executables only, never the global profile. Saving needs admin rights, which the service has.
//! The driver reads profiles when it loads into a process, so this runs before the worker starts.
use windows::core::s;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const PROFILE: &str = "Secpar Host";
const APPS: [&str; 3] = ["secpar-host-worker.exe", "secpar-host-service.exe", "secpar-desktop.exe"];
/// PREFERRED_PSTATE_ID ("Power management mode") and PREFERRED_PSTATE_PREFER_MAX.
const PREFERRED_PSTATE: u32 = 0x1057_EB71;
const PREFER_MAX: u32 = 1;

const OK: i32 = 0;
const PROFILE_NOT_FOUND: i32 = -163;
const EXECUTABLE_NOT_FOUND: i32 = -166;

const UNICODE_MAX: usize = 2048;
type Text = [u16; UNICODE_MAX];
type Handle = *mut core::ffi::c_void;

#[repr(C)]
struct Profile {
    version: u32,
    name: Text,
    gpu_support: u32,
    is_predefined: u32,
    apps: u32,
    settings: u32,
}

#[repr(C)]
struct Application {
    version: u32,
    is_predefined: u32,
    name: Text,
    friendly_name: Text,
    launcher: Text,
    file_in_folder: Text,
    flags: u32,
    command_line: Text,
}

#[repr(C)]
struct Setting {
    version: u32,
    name: Text,
    id: u32,
    kind: u32,
    location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined: [u32; 1025],
    current: [u32; 1025],
}

const fn version<T>(v: u32) -> u32 {
    std::mem::size_of::<T>() as u32 | (v << 16)
}

fn text(s: &str) -> Text {
    let mut t = [0u16; UNICODE_MAX];
    for (d, c) in t.iter_mut().zip(s.encode_utf16()) {
        *d = c;
    }
    t
}

fn zeroed<T>() -> Box<T> {
    // SAFETY: the NVAPI structs are plain integers and arrays, valid when all zero.
    unsafe { Box::new(std::mem::zeroed()) }
}

/// Creates or refreshes the profile. Returns a line for the log; does nothing without an NVIDIA
/// driver.
pub fn apply() -> String {
    // SAFETY: NVAPI entry points come from nvapi64.dll's own QueryInterface and are called with
    // structs laid out and versioned as nvapi.h declares them; the session is destroyed below.
    unsafe {
        let Ok(dll) = LoadLibraryW(windows::core::w!("nvapi64.dll")) else { return "gpu: no NVIDIA driver".into() };
        let Some(query) = GetProcAddress(dll, s!("nvapi_QueryInterface")) else { return "gpu: NVAPI has no QueryInterface".into() };
        let query: unsafe extern "C" fn(u32) -> *const core::ffi::c_void = std::mem::transmute(query);
        macro_rules! nv {
            ($id:expr, $t:ty) => {{
                let id: u32 = $id;
                let p = query(id);
                if p.is_null() {
                    return format!("gpu: NVAPI call {id:#x} missing");
                }
                std::mem::transmute::<*const core::ffi::c_void, $t>(p)
            }};
        }
        let initialize = nv!(0x0150_E828, unsafe extern "C" fn() -> i32);
        let create_session = nv!(0x0694_D52E, unsafe extern "C" fn(*mut Handle) -> i32);
        let destroy_session = nv!(0xDAD9_CFF8, unsafe extern "C" fn(Handle) -> i32);
        let load = nv!(0x375D_BD6B, unsafe extern "C" fn(Handle) -> i32);
        let save = nv!(0xFCBC_7E14, unsafe extern "C" fn(Handle) -> i32);
        let find_profile = nv!(0x7E4A_9A0B, unsafe extern "C" fn(Handle, *const u16, *mut Handle) -> i32);
        let create_profile = nv!(0xCC17_6068, unsafe extern "C" fn(Handle, *mut Profile, *mut Handle) -> i32);
        let find_app = nv!(0xEEE5_66B2, unsafe extern "C" fn(Handle, *const u16, *mut Handle, *mut Application) -> i32);
        let create_app = nv!(0x4347_A9DE, unsafe extern "C" fn(Handle, Handle, *mut Application) -> i32);
        let set_setting = nv!(0x577D_D202, unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32);

        let status = initialize();
        if status != OK {
            return format!("gpu: NVAPI did not start ({status})");
        }
        let mut session: Handle = std::ptr::null_mut();
        let status = create_session(&mut session);
        if status != OK {
            return format!("gpu: no NVIDIA settings session ({status})");
        }
        let line = (|| {
            let status = load(session);
            if status != OK {
                return format!("gpu: NVIDIA settings did not load ({status})");
            }
            let name = text(PROFILE);
            let mut profile: Handle = std::ptr::null_mut();
            let status = find_profile(session, name.as_ptr(), &mut profile);
            if status == PROFILE_NOT_FOUND {
                let mut p = zeroed::<Profile>();
                p.version = version::<Profile>(1);
                p.name = name;
                let status = create_profile(session, &mut *p, &mut profile);
                if status != OK {
                    return format!("gpu: NVIDIA profile not created ({status})");
                }
            } else if status != OK {
                return format!("gpu: NVIDIA profile lookup failed ({status})");
            }
            let mut added = 0;
            for exe in APPS {
                let exe_name = text(exe);
                let mut owner: Handle = std::ptr::null_mut();
                let mut app = zeroed::<Application>();
                app.version = version::<Application>(4);
                let status = find_app(session, exe_name.as_ptr(), &mut owner, &mut *app);
                if status == EXECUTABLE_NOT_FOUND {
                    let mut app = zeroed::<Application>();
                    app.version = version::<Application>(4);
                    app.name = exe_name;
                    app.friendly_name = exe_name;
                    let status = create_app(session, profile, &mut *app);
                    if status != OK {
                        return format!("gpu: {exe} not added to the NVIDIA profile ({status})");
                    }
                    added += 1;
                }
            }
            let mut setting = zeroed::<Setting>();
            setting.version = version::<Setting>(1);
            setting.id = PREFERRED_PSTATE;
            setting.current[0] = PREFER_MAX;
            let status = set_setting(session, profile, &mut *setting);
            if status != OK {
                return format!("gpu: maximum performance not set ({status})");
            }
            let status = save(session);
            if status != OK {
                return format!("gpu: NVIDIA settings not saved ({status})");
            }
            format!("gpu: NVIDIA profile \"{PROFILE}\" set to prefer maximum performance ({added} programs added)")
        })();
        destroy_session(session);
        line
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn struct_sizes_match_nvapi() {
        assert_eq!(std::mem::size_of::<super::Profile>(), 4116);
        assert_eq!(std::mem::size_of::<super::Application>(), 20492);
        assert_eq!(std::mem::size_of::<super::Setting>(), 12320);
    }
}
