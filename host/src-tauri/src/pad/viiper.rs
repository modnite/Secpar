//! Virtual controllers through VIIPER (libVIIPER.dll, GPL-3.0) and the usbip-win2 UDE driver.
//! The DLL is loaded from the executable's folder at runtime, so a build without it still runs.

use super::{Bus, PadKind, PadState, Rumble, Target};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::{HSTRING, PCSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};

type Handle = usize;

#[repr(C)]
struct ServerConfig {
    addr: *const u8,
    connection_timeout_ms: u64,
    device_handler_connect_timeout_ms: u64,
    write_batch_flush_interval_ms: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct X360State {
    buttons: u32,
    lt: u8,
    rt: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    reserved: [u8; 6],
}

/// DS4DeviceState and DSDeviceState: the same fields; DualSense has 32-bit buttons.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SonyState<B: Copy + Default> {
    lx: i8,
    ly: i8,
    rx: i8,
    ry: i8,
    buttons: B,
    dpad: u8,
    l2: u8,
    r2: u8,
    touch1_x: u16,
    touch1_y: u16,
    touch1_active: u8,
    touch2_x: u16,
    touch2_y: u16,
    touch2_active: u8,
    motion: [i16; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Ns2State {
    buttons: u32,
    lx: u16,
    ly: u16,
    rx: u16,
    ry: u16,
    motion: [i16; 6],
}

/// The meta structs: every field zero or null means "use VIIPER's default".
#[repr(C)]
struct Ds4Meta(*const u8, *const u8, u8, f64, f64);
#[repr(C)]
struct DsMeta(*const u8, *const u8, *const u8, u8, f64, f64, *const u8);
#[repr(C)]
struct Ns2Meta(*const u8, u8, u8, u8, u16);

type X360Cb = extern "C" fn(Handle, u8, u8);
type Ds4Cb = extern "C" fn(Handle, u8, u8, u8, u8, u8, u8, u8, u8);
type DsCb = extern "C" fn(Handle, u8, u8, u8, u8, u8, u8);

struct Api {
    new_server: unsafe extern "C" fn(*mut ServerConfig, *mut Handle, *const c_void) -> u8,
    create_bus: unsafe extern "C" fn(Handle, *mut u32) -> u8,
    create_x360: unsafe extern "C" fn(Handle, *mut Handle, u32, u8, u16, u16, u8) -> u8,
    set_x360: unsafe extern "C" fn(Handle, X360State) -> u8,
    set_x360_rumble: unsafe extern "C" fn(Handle, X360Cb) -> u8,
    remove_x360: unsafe extern "C" fn(Handle) -> u8,
    create_ds4: unsafe extern "C" fn(Handle, *mut Handle, u32, u8, u16, u16, *mut Ds4Meta) -> u8,
    set_ds4: unsafe extern "C" fn(Handle, SonyState<u16>) -> u8,
    set_ds4_output: unsafe extern "C" fn(Handle, Ds4Cb) -> u8,
    remove_ds4: unsafe extern "C" fn(Handle) -> u8,
    create_ds: unsafe extern "C" fn(Handle, *mut Handle, u32, u8, u16, u16, *mut DsMeta) -> u8,
    set_ds: unsafe extern "C" fn(Handle, SonyState<u32>) -> u8,
    set_ds_output: unsafe extern "C" fn(Handle, DsCb) -> u8,
    remove_ds: unsafe extern "C" fn(Handle) -> u8,
    create_ns2: unsafe extern "C" fn(Handle, *mut Handle, u32, u8, u16, u16, *mut Ns2Meta) -> u8,
    set_ns2: unsafe extern "C" fn(Handle, Ns2State) -> u8,
    remove_ns2: unsafe extern "C" fn(Handle) -> u8,
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let path = std::env::current_exe().ok()?.with_file_name("libVIIPER.dll");
        let lib = LoadLibraryExW(&HSTRING::from(path.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH).ok()?;
        macro_rules! sym {
            ($name:literal) => {
                std::mem::transmute(GetProcAddress(lib, PCSTR(concat!($name, "\0").as_ptr()))?)
            };
        }
        Some(Api {
            new_server: sym!("NewUSBServer"),
            create_bus: sym!("CreateUSBBus"),
            create_x360: sym!("CreateXbox360Device"),
            set_x360: sym!("SetXbox360DeviceState"),
            set_x360_rumble: sym!("SetXbox360RumbleCallback"),
            remove_x360: sym!("RemoveXbox360Device"),
            create_ds4: sym!("CreateDS4Device"),
            set_ds4: sym!("SetDS4DeviceState"),
            set_ds4_output: sym!("SetDS4OutputCallback"),
            remove_ds4: sym!("RemoveDS4Device"),
            create_ds: sym!("CreateDualSenseDevice"),
            set_ds: sym!("SetDualSenseDeviceState"),
            set_ds_output: sym!("SetDualSenseOutputCallback"),
            remove_ds: sym!("RemoveDualSenseDevice"),
            create_ns2: sym!("CreateNS2ProDevice"),
            set_ns2: sym!("SetNS2ProDeviceState"),
            remove_ns2: sym!("RemoveNS2ProDevice"),
        })
    })
    .as_ref()
}

// XInput button bits, as in `pad` messages.
const UP: u16 = 0x0001;
const DOWN: u16 = 0x0002;
const LEFT: u16 = 0x0004;
const RIGHT: u16 = 0x0008;
const START: u16 = 0x0010;
const BACK: u16 = 0x0020;
const LTHUMB: u16 = 0x0040;
const RTHUMB: u16 = 0x0080;
const LB: u16 = 0x0100;
const RB: u16 = 0x0200;
const GUIDE: u16 = 0x0400;
const A: u16 = 0x1000;
const B: u16 = 0x2000;
const X: u16 = 0x4000;
const Y: u16 = 0x8000;

/// Sets `to` in the result for every XInput bit in `from` that is held; buttons map by position.
fn bits(btn: u16, map: &[(u16, u32)]) -> u32 {
    map.iter().filter(|(from, _)| btn & from != 0).fold(0, |acc, (_, to)| acc | to)
}

/// PlayStation and Switch sticks: Y grows downward on PlayStation, upward on XInput and Switch.
fn s8(v: i16) -> i8 {
    (v >> 8) as i8
}
fn s8_down(v: i16) -> i8 {
    ((-(v as i32)) >> 8).clamp(-128, 127) as i8
}
fn s12(v: i16) -> u16 {
    ((v as i32 + 32768) >> 4) as u16
}

const SONY: [(u16, u32); 10] = [(A, 0x20), (B, 0x40), (X, 0x10), (Y, 0x80), (LB, 0x100), (RB, 0x200), (BACK, 0x1000), (START, 0x2000), (LTHUMB, 0x4000), (RTHUMB, 0x8000)];

fn sony<Bt: Copy + Default>(s: &PadState, buttons: u32, dpad: u8, wide: impl Fn(u32) -> Bt) -> SonyState<Bt> {
    let triggers = if s.lt > 0 { 0x400 } else { 0 } | if s.rt > 0 { 0x800 } else { 0 };
    SonyState {
        lx: s8(s.lx),
        ly: s8_down(s.ly),
        rx: s8(s.rx),
        ry: s8_down(s.ry),
        buttons: wide(bits(s.btn, &SONY) | triggers | buttons),
        dpad,
        l2: s.lt,
        r2: s.rt,
        ..Default::default()
    }
}

fn ds4(s: &PadState) -> SonyState<u16> {
    // VIIPER takes the d-pad as a bit set (up, down, left, right as in XInput) and builds the hat.
    sony(s, if s.btn & GUIDE != 0 { 0x0001 } else { 0 }, (s.btn & 0x0f) as u8, |b| b as u16)
}

fn dualsense(s: &PadState) -> SonyState<u32> {
    // The d-pad is a bit set with XInput's order; PS is bit 16.
    sony(s, if s.btn & GUIDE != 0 { 0x1_0000 } else { 0 }, (s.btn & 0x0f) as u8, |b| b)
}

const NS2: [(u16, u32); 15] = [
    (A, 0x1), (B, 0x2), (X, 0x4), (Y, 0x8), (RB, 0x10), (START, 0x40), (RTHUMB, 0x80), (DOWN, 0x100),
    (RIGHT, 0x200), (LEFT, 0x400), (UP, 0x800), (LB, 0x1000), (BACK, 0x4000), (LTHUMB, 0x8000), (GUIDE, 0x1_0000),
];

fn ns2(s: &PadState) -> Ns2State {
    // Switch buttons are digital: ZL and ZR count as pressed past a quarter of the travel.
    let triggers = if s.lt > 64 { 0x2000 } else { 0 } | if s.rt > 64 { 0x20 } else { 0 };
    Ns2State { buttons: bits(s.btn, &NS2) | triggers, lx: s12(s.lx), ly: s12(s.ly), rx: s12(s.rx), ry: s12(s.ry), motion: [0; 6] }
}

fn x360(s: &PadState) -> X360State {
    X360State { buttons: s.btn as u32, lt: s.lt, rt: s.rt, lx: s.lx, ly: s.ly, rx: s.rx, ry: s.ry, reserved: [0; 6] }
}

/// Whether the usbip-win2 emulated host controller is installed and running.
pub fn driver_present() -> bool {
    use windows::Win32::System::Services::*;
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return false };
        let svc = OpenServiceW(scm, &HSTRING::from("usbip2_ude"), SERVICE_QUERY_STATUS);
        let mut running = false;
        if let Ok(svc) = svc {
            let mut status = SERVICE_STATUS::default();
            running = QueryServiceStatus(svc, &mut status).is_ok() && status.dwCurrentState == SERVICE_RUNNING;
            let _ = CloseServiceHandle(svc);
        }
        let _ = CloseServiceHandle(scm);
        running
    }
}

/// Whether usbip-win2 is installed at all (by Secpar or separately), running or not.
fn driver_installed() -> bool {
    use windows::Win32::System::Services::*;
    unsafe {
        let Ok(scm) = OpenSCManagerW(None, None, SC_MANAGER_CONNECT) else { return false };
        let svc = OpenServiceW(scm, &HSTRING::from("usbip2_ude"), SERVICE_QUERY_STATUS);
        let found = svc.is_ok();
        if let Ok(svc) = svc {
            let _ = CloseServiceHandle(svc);
        }
        let _ = CloseServiceHandle(scm);
        found
    }
}

/// Installs the bundled usbip-win2 UDE driver (Microsoft-signed) as one root USB host controller,
/// the way usbip-win2's own installer does. Skipped when usbip-win2 is already installed, so a
/// separate installation is never replaced. Runs in the host service (SYSTEM), once per process.
fn install_driver() {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Devices::DeviceAndDriverInstallation::*;
    const HARDWARE_ID: &str = "ROOT\\USBIP_WIN2\\UDE";
    static TRIED: OnceLock<()> = OnceLock::new();
    if TRIED.set(()).is_err() || driver_installed() {
        return;
    }
    let Some(inf) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("viiper").join("usbip2_ude.inf"))) else { return };
    if !inf.exists() {
        return;
    }
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: a fresh one-device list; every pointer below is to live local data.
    unsafe {
        let Ok(set) = SetupDiCreateDeviceInfoList(Some(&GUID_DEVCLASS_USB), None) else { return };
        let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        let made = SetupDiCreateDeviceInfoW(set, w!("USB"), &GUID_DEVCLASS_USB, PCWSTR::null(), None, DICD_GENERATE_ID, Some(&mut info))
            .and_then(|_| {
                let ids: Vec<u8> = HARDWARE_ID.encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes).collect();
                SetupDiSetDeviceRegistryPropertyW(set, &mut info, SPDRP_HARDWAREID, Some(&ids))
            })
            .and_then(|_| SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, Some(&info)));
        let _ = SetupDiDestroyDeviceInfoList(set);
        if made.is_err() {
            return;
        }
        // Marks the driver as Secpar's, so the uninstaller removes it and nothing else.
        crate::win::sys::set_machine_dword(r"SOFTWARE\Secpar", "ControllerDriver", 1);
        let (id, path) = (wide(HARDWARE_ID), wide(&inf.to_string_lossy()));
        let _ = UpdateDriverForPlugAndPlayDevicesW(None, PCWSTR(id.as_ptr()), PCWSTR(path.as_ptr()), UPDATEDRIVERFORPLUGANDPLAYDEVICES_FLAGS(0), None);
    }
    for _ in 0..50 {
        if driver_present() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub fn available() -> bool {
    api().is_some() && (driver_present() || std::env::current_exe().is_ok_and(|e| e.with_file_name("viiper").join("usbip2_ude.inf").exists()))
}

/// Rumble callbacks arrive on VIIPER's threads with only the device handle.
fn rumbles() -> &'static Mutex<HashMap<Handle, Rumble>> {
    static R: OnceLock<Mutex<HashMap<Handle, Rumble>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn rumble(handle: Handle, large: u8, small: u8) {
    if let Some(r) = rumbles().lock().unwrap().get(&handle) {
        r(large, small);
    }
}

extern "C" fn on_x360(handle: Handle, left: u8, right: u8) {
    rumble(handle, left, right);
}

extern "C" fn on_ds4(handle: Handle, flags: u8, small: u8, large: u8, _r: u8, _g: u8, _b: u8, _on: u8, _off: u8) {
    if flags & 0x01 != 0 {
        rumble(handle, large, small);
    }
}

extern "C" fn on_ds(handle: Handle, small: u8, large: u8, _r: u8, _g: u8, _b: u8, _leds: u8) {
    rumble(handle, large, small);
}

/// One local USB/IP server and bus for the process; devices attach to Windows through it.
pub struct Viiper {
    api: &'static Api,
    server: Handle,
    /// VIIPER removes a bus 5 s after its last device goes, so the bus is made again when needed.
    bus: Arc<Mutex<u32>>,
}

impl Viiper {
    pub fn connect() -> Option<Self> {
        api()?;
        install_driver();
        if !driver_present() {
            return None;
        }
        let api = api()?;
        unsafe {
            let mut config = ServerConfig {
                addr: b"127.0.0.1:0\0".as_ptr(),
                connection_timeout_ms: 0,
                device_handler_connect_timeout_ms: 0,
                write_batch_flush_interval_ms: 0,
            };
            let mut server = 0;
            if (api.new_server)(&mut config, &mut server, std::ptr::null()) == 0 {
                return None;
            }
            let mut bus = 0;
            if (api.create_bus)(server, &mut bus) == 0 {
                return None;
            }
            let bus = Arc::new(Mutex::new(bus));
            let _ = SHARED.set(Server(server, bus.clone()));
            Some(Viiper { api, server, bus })
        }
    }
}

/// The process's server and bus, once [Viiper::connect] made them: virtual microphones join it.
static SHARED: OnceLock<Server> = OnceLock::new();

/// Secpar's own additions to libVIIPER (host/viiper): an older DLL has none of them.
struct MicApi {
    create: unsafe extern "C" fn(Handle, *mut Handle, u32, u8, *const u8) -> u8,
    write: unsafe extern "C" fn(Handle, *const i16, u32) -> u8,
    remove: unsafe extern "C" fn(Handle) -> u8,
}

fn mic_api() -> Option<&'static MicApi> {
    static API: OnceLock<Option<MicApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        api()?;
        let path = std::env::current_exe().ok()?.with_file_name("libVIIPER.dll");
        let lib = LoadLibraryExW(&HSTRING::from(path.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH).ok()?;
        macro_rules! sym {
            ($name:literal) => {
                std::mem::transmute(GetProcAddress(lib, PCSTR(concat!($name, "\0").as_ptr()))?)
            };
        }
        Some(MicApi { create: sym!("CreateSecparMic"), write: sym!("SecparMicWrite"), remove: sym!("RemoveSecparMic") })
    })
    .as_ref()
}

/// Whether this installation can add a virtual microphone (Secpar's libVIIPER and the driver).
pub fn mic_available() -> bool {
    mic_api().is_some() && available()
}

/// A USB microphone on this PC that Windows' own audio driver picks up as "Secpar Microphone".
pub struct VirtualMic {
    api: &'static MicApi,
    handle: Handle,
}

impl VirtualMic {
    /// Adds and attaches the microphone (about two seconds). `name` goes after "Secpar Microphone".
    pub fn create(name: &str) -> Result<VirtualMic, String> {
        let api = mic_api().ok_or("This Secpar installation has no virtual microphone. Update Secpar.")?;
        if SHARED.get().is_none() {
            // Normally made with the controllers; the first microphone makes it otherwise.
            Viiper::connect().ok_or("The virtual device driver is not ready. Reinstall Secpar.")?;
        }
        let server = SHARED.get().ok_or("The virtual device driver is not ready. Reinstall Secpar.")?;
        let name: Vec<u8> = name.bytes().filter(|b| *b != 0).chain([0]).collect();
        let mut bus = server.1.lock().unwrap();
        let mut handle = 0;
        // SAFETY: the server handle lives for the process; `name` is NUL-terminated and outlives the call.
        if unsafe { (api.create)(server.0, &mut handle, *bus, 1, name.as_ptr()) } == 0 {
            // VIIPER drops a bus 5 s after its last device: make a new one and try once more.
            let mut fresh = 0;
            if unsafe { (api_or_none().create_bus)(server.0, &mut fresh) } == 0
                || unsafe { (api.create)(server.0, &mut handle, fresh, 1, name.as_ptr()) } == 0
            {
                return Err("Windows did not accept the virtual microphone".into());
            }
            *bus = fresh;
        }
        Ok(VirtualMic { api, handle })
    }

    /// Mono 48 kHz samples.
    pub fn write(&self, pcm: &[i16]) {
        // SAFETY: the handle is live until drop; the slice is valid for the call.
        unsafe { (self.api.write)(self.handle, pcm.as_ptr(), pcm.len() as u32) };
    }
}

impl Drop for VirtualMic {
    fn drop(&mut self) {
        // SAFETY: removed once, here.
        unsafe { (self.api.remove)(self.handle) };
    }
}

type CreateCam = unsafe extern "C" fn(Handle, *mut Handle, u32, u8, *const u8) -> u8;
struct CamApi {
    create: CreateCam,
    /// 1920x1080; older libraries have only 1280x720.
    create_hd: Option<CreateCam>,
    frame: unsafe extern "C" fn(Handle, *const u8, u32) -> u8,
    remove: unsafe extern "C" fn(Handle) -> u8,
}

fn cam_api() -> Option<&'static CamApi> {
    static API: OnceLock<Option<CamApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        api()?;
        let path = std::env::current_exe().ok()?.with_file_name("libVIIPER.dll");
        let lib = LoadLibraryExW(&HSTRING::from(path.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH).ok()?;
        macro_rules! sym {
            ($name:literal) => {
                std::mem::transmute(GetProcAddress(lib, PCSTR(concat!($name, "\0").as_ptr()))?)
            };
        }
        let create_hd = GetProcAddress(lib, PCSTR(c"CreateSecparCamHd".as_ptr().cast())).map(|f| std::mem::transmute::<_, CreateCam>(f));
        Some(CamApi { create_hd, create: sym!("CreateSecparCam"), frame: sym!("SecparCamFrame"), remove: sym!("RemoveSecparCam") })
    })
    .as_ref()
}

/// Whether this installation can add a virtual camera (Secpar's libVIIPER and the driver).
pub fn cam_available() -> bool {
    cam_api().is_some() && available()
}

/// Whether it can also be a 1920x1080 one.
pub fn cam_hd_available() -> bool {
    cam_available() && cam_api().is_some_and(|a| a.create_hd.is_some())
}

/// A USB webcam on this PC that Windows' own video driver picks up as "Secpar Camera".
pub struct VirtualCam {
    api: &'static CamApi,
    handle: Handle,
}

impl VirtualCam {
    /// Adds and attaches the camera (about two seconds). `name` goes after "Secpar Camera".
    /// `hd`: 1920x1080 instead of 1280x720.
    pub fn create(name: &str, hd: bool) -> Result<VirtualCam, String> {
        let api = cam_api().ok_or("This Secpar installation has no virtual camera. Update Secpar.")?;
        let create = if hd { api.create_hd.ok_or("This Secpar installation has no 1080p camera. Update Secpar.")? } else { api.create };
        if SHARED.get().is_none() {
            Viiper::connect().ok_or("The virtual device driver is not ready. Reinstall Secpar.")?;
        }
        let server = SHARED.get().ok_or("The virtual device driver is not ready. Reinstall Secpar.")?;
        let name: Vec<u8> = name.bytes().filter(|b| *b != 0).chain([0]).collect();
        let mut bus = server.1.lock().unwrap();
        let mut handle = 0;
        // SAFETY: as for VirtualMic::create.
        if unsafe { create(server.0, &mut handle, *bus, 1, name.as_ptr()) } == 0 {
            let mut fresh = 0;
            if unsafe { (api_or_none().create_bus)(server.0, &mut fresh) } == 0
                || unsafe { create(server.0, &mut handle, fresh, 1, name.as_ptr()) } == 0
            {
                return Err("Windows did not accept the virtual camera".into());
            }
            *bus = fresh;
        }
        Ok(VirtualCam { api, handle })
    }

    /// One JPEG picture of the camera's size.
    pub fn frame(&self, jpeg: &[u8]) {
        // SAFETY: the handle is live until drop; the slice is valid for the call (the DLL copies it).
        unsafe { (self.api.frame)(self.handle, jpeg.as_ptr(), jpeg.len() as u32) };
    }
}

impl Drop for VirtualCam {
    fn drop(&mut self) {
        // SAFETY: removed once, here.
        unsafe { (self.api.remove)(self.handle) };
    }
}

/// [api] once [mic_api] has checked it loads.
fn api_or_none() -> &'static Api {
    api().expect("libVIIPER loaded")
}

impl Api {
    /// Creates and attaches one controller (about two seconds) and routes its rumble.
    unsafe fn create(&self, kind: PadKind, server: Handle, bus: u32) -> Option<Handle> {
        let null = std::ptr::null();
        let mut h = 0;
        let ok = match kind {
            PadKind::X360 => (self.create_x360)(server, &mut h, bus, 1, 0, 0, 0),
            PadKind::Ds4 => (self.create_ds4)(server, &mut h, bus, 1, 0, 0, &mut Ds4Meta(null, null, 0, 0.0, 0.0)),
            PadKind::DualSense => (self.create_ds)(server, &mut h, bus, 1, 0, 0, &mut DsMeta(null, null, null, 0, 0.0, 0.0, null)),
            PadKind::Ns2Pro => (self.create_ns2)(server, &mut h, bus, 1, 0, 0, &mut Ns2Meta(null, 0, 0, 0, 0)),
        };
        if ok == 0 {
            return None;
        }
        match kind {
            PadKind::X360 => (self.set_x360_rumble)(h, on_x360),
            PadKind::Ds4 => (self.set_ds4_output)(h, on_ds4),
            PadKind::DualSense => (self.set_ds_output)(h, on_ds),
            // Switch 2 rumble is HD waveform data, not motor levels: not routed yet.
            PadKind::Ns2Pro => 1,
        };
        Some(h)
    }

    unsafe fn set(&self, kind: PadKind, h: Handle, s: &PadState) -> bool {
        0 != match kind {
            PadKind::X360 => (self.set_x360)(h, x360(s)),
            PadKind::Ds4 => (self.set_ds4)(h, ds4(s)),
            PadKind::DualSense => (self.set_ds)(h, dualsense(s)),
            PadKind::Ns2Pro => (self.set_ns2)(h, ns2(s)),
        }
    }

    unsafe fn remove(&self, kind: PadKind, h: Handle) {
        match kind {
            PadKind::X360 => (self.remove_x360)(h),
            PadKind::Ds4 => (self.remove_ds4)(h),
            PadKind::DualSense => (self.remove_ds)(h),
            PadKind::Ns2Pro => (self.remove_ns2)(h),
        };
    }
}

/// Attaching takes about two seconds, so it happens off the input path: until the device is
/// ready the newest state is held and sent once it attaches.
#[derive(Default)]
struct Slot {
    handle: Option<Handle>,
    pending: Option<PadState>,
    failed: bool,
    dropped: bool,
}

struct Device {
    api: &'static Api,
    kind: PadKind,
    slot: Arc<Mutex<Slot>>,
}

/// The server and its current bus, shared with attach threads.
#[derive(Clone)]
struct Server(Handle, Arc<Mutex<u32>>);

impl Server {
    /// Creates a device on the current bus; when VIIPER has removed that bus (it does once the last
    /// device is gone for 5 s), makes a new bus and tries once more.
    fn create(&self, api: &Api, kind: PadKind) -> Option<Handle> {
        let mut bus = self.1.lock().unwrap();
        // SAFETY: the server handle lives for the process; the bus id is VIIPER's.
        if let Some(h) = unsafe { api.create(kind, self.0, *bus) } {
            return Some(h);
        }
        let mut fresh = 0;
        // SAFETY: as above; a failed call leaves `fresh` unused.
        if unsafe { (api.create_bus)(self.0, &mut fresh) } == 0 {
            return None;
        }
        *bus = fresh;
        // SAFETY: as above.
        unsafe { api.create(kind, self.0, fresh) }
    }
}

impl Bus for Viiper {
    fn plug(&self, id: u8, rumble: Rumble) -> Option<Box<dyn Target>> {
        self.plug_kind(id, PadKind::X360, rumble)
    }

    fn kinds(&self) -> &[PadKind] {
        // Switch 2 Pro is left out: it sends no input until a USB setup handshake that only SDL
        // with libusb performs, so Windows games never saw it move (checked 2026-12-04).
        &[PadKind::Ds4, PadKind::DualSense]
    }

    fn plug_kind(&self, _id: u8, kind: PadKind, rumble: Rumble) -> Option<Box<dyn Target>> {
        let slot = Arc::new(Mutex::new(Slot::default()));
        let (api, server, shared) = (self.api, Server(self.server, self.bus.clone()), slot.clone());
        std::thread::Builder::new()
            .name("viiper-attach".into())
            .spawn(move || {
                let server = server;
                let made = server.create(api, kind);
                let mut s = shared.lock().unwrap();
                let Some(handle) = made else {
                    s.failed = true;
                    return;
                };
                if s.dropped {
                    unsafe { api.remove(kind, handle) };
                    return;
                }
                rumbles().lock().unwrap().insert(handle, rumble);
                if let Some(state) = s.pending.take() {
                    unsafe { api.set(kind, handle, &state) };
                }
                s.handle = Some(handle);
            })
            .ok()?;
        Some(Box::new(Device { api: self.api, kind, slot }))
    }
}

impl Target for Device {
    fn update(&mut self, s: &PadState) -> bool {
        let mut slot = self.slot.lock().unwrap();
        match slot.handle {
            Some(h) => unsafe { self.api.set(self.kind, h, s) },
            None if slot.failed => false,
            None => {
                slot.pending = Some(*s);
                true
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let handle = {
            let mut slot = self.slot.lock().unwrap();
            slot.dropped = true;
            slot.handle.take()
        };
        if let Some(h) = handle {
            unsafe { self.api.remove(self.kind, h) };
            rumbles().lock().unwrap().remove(&h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_match_the_c_layout() {
        // Sizes from libVIIPER.h compiled for x64.
        assert_eq!(std::mem::size_of::<X360State>(), 20);
        assert_eq!(std::mem::size_of::<SonyState<u16>>(), 34);
        assert_eq!(std::mem::size_of::<SonyState<u32>>(), 36);
        assert_eq!(std::mem::size_of::<Ns2State>(), 24);
        assert_eq!(std::mem::size_of::<Ds4Meta>(), 40);
        assert_eq!(std::mem::size_of::<DsMeta>(), 56);
        assert_eq!(std::mem::size_of::<Ns2Meta>(), 16);
    }

    #[test]
    fn buttons_and_sticks_map_by_position() {
        let s = PadState { btn: A | Y | UP | RIGHT | GUIDE, lt: 200, rt: 0, lx: -32768, ly: 32767, rx: 0, ry: -32768 };
        let d = ds4(&s);
        assert_eq!(d.buttons, 0x20 | 0x80 | 0x400 | 0x0001);
        assert_eq!((d.dpad, d.l2, d.lx, d.ly, d.ry), (0x09, 200, -128, -128, 127));
        let d = dualsense(&s);
        assert_eq!(d.buttons, 0x20 | 0x80 | 0x400 | 0x1_0000);
        assert_eq!(d.dpad, 0x09);
        let n = ns2(&s);
        assert_eq!(n.buttons, 0x1 | 0x8 | 0x800 | 0x200 | 0x2000 | 0x1_0000);
        assert_eq!((n.lx, n.ly, n.ry), (0, 4095, 0));
    }

    /// Two pads of one kind at once, then one dropped and made again at once, as a reconnecting
    /// client does: every update must keep succeeding. `cargo test --lib viiper_churn -- --ignored`.
    #[test]
    #[ignore]
    fn viiper_churn() {
        let bus = Viiper::connect().expect("VIIPER");
        for kind in [PadKind::X360, PadKind::Ds4, PadKind::DualSense] {
            let mut a = bus.plug_kind(0, kind, Box::new(|_, _| {})).expect("plug a");
            let mut b = bus.plug_kind(1, kind, Box::new(|_, _| {})).expect("plug b");
            let mut fails = 0;
            for round in 0..3 {
                for _ in 0..60 {
                    if !a.update(&PadState { btn: A, ..Default::default() }) { fails += 1; }
                    if !b.update(&PadState::default()) { fails += 1; }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                drop(a);
                a = bus.plug_kind(0, kind, Box::new(|_, _| {})).expect("replug");
                eprintln!("{kind:?} round {round}: {fails} failed updates");
            }
            assert_eq!(fails, 0, "{kind:?}");
        }
    }

    /// Every pad gone for longer than VIIPER keeps an empty bus (5 s), then a new pad: it must
    /// attach and take updates. `cargo test --lib viiper_bus_recovers -- --ignored`.
    #[test]
    #[ignore]
    fn viiper_bus_recovers() {
        let bus = Viiper::connect().expect("VIIPER");
        for kind in [PadKind::X360, PadKind::DualSense] {
            let mut t = bus.plug_kind(0, kind, Box::new(|_, _| {})).expect("plug");
            for _ in 0..60 {
                assert!(t.update(&PadState::default()), "{kind:?} first pad");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            drop(t);
            std::thread::sleep(std::time::Duration::from_secs(7));
            let mut t = bus.plug_kind(0, kind, Box::new(|_, _| {})).expect("plug again");
            for _ in 0..60 {
                assert!(t.update(&PadState { btn: A, ..Default::default() }), "{kind:?} after the bus was removed");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }

    /// Needs libVIIPER.dll beside the test binary and the usbip-win2 driver; skipped otherwise.
    #[test]
    fn real_viiper_kinds_plug_update_unplug() {
        let Some(bus) = Viiper::connect() else {
            eprintln!("VIIPER unavailable: skipped");
            return;
        };
        for kind in PadKind::ALL {
            let t0 = std::time::Instant::now();
            let mut t = bus.plug_kind(0, kind, Box::new(|_, _| {})).expect("plug");
            assert!(t0.elapsed() < std::time::Duration::from_millis(50), "plug must not block input");
            for i in 0..60 {
                assert!(t.update(&PadState { btn: i, ..Default::default() }), "{kind:?}");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            drop(t);
        }
    }
}
