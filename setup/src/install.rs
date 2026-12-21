//! What installing, updating and removing Secpar does to Windows. Setup does it all itself, from
//! its own exe, in the folder it installs to; nothing is unpacked anywhere else first.
//!
//! Mirrors what the earlier NSIS installer and its hooks did (host/src-tauri/installer/hooks.nsh):
//! same folder, registry keys, shortcuts, service, firewall rules and cleanup.
use crate::payload::{self, Payload};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Secpar";
const PRODUCT_KEY: &str = r"Software\modnite\Secpar";
const LEGACY_PRODUCT_KEY: &str = r"Software\modnite\Secpar Host";
const LEGACY_UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Secpar Host";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const SERVICE: &str = "Secpar";
const FIREWALL_RULE: &str = "Secpar Host";
const MAIN: &str = "secpar-desktop.exe";
const WORKER: &str = "secpar-host-worker.exe";
const ICON: &str = "secpar-icon-d55a811c41e4.ico";
/// The app's id for notifications and taskbar grouping (Tauri's bundle identifier before).
const APP_ID: &str = "com.secpar.host";
pub const UNINSTALLER: &str = "uninstall.exe";
const NO_WINDOW: u32 = 0x0800_0000;

pub struct Options {
    /// The folder from the window or `/D=`; None keeps the current one (or the default).
    pub folder: Option<String>,
    pub desktop_shortcut: bool,
    /// An update keeps shortcuts as the user left them.
    pub update: bool,
}

// ---------------------------------------------------------------------------------------------
// Small Windows helpers

fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() }

/// Runs a system tool without a console window and returns its exit code (-1 if it didn't run).
fn tool(program: &str, args: &[&str]) -> i32 {
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let path = Path::new(&system).join("System32").join(program);
    std::process::Command::new(path)
        .args(args)
        .creation_flags(NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(-1)
}

/// Like `tool`, but `raw` is passed as the command line as written (sc.exe and netsh want their
/// own `name= value` quoting, which Rust's argument quoting would change).
fn tool_raw(program: &str, raw: &str) -> i32 {
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let path = Path::new(&system).join("System32").join(program);
    std::process::Command::new(path)
        .raw_arg(raw)
        .creation_flags(NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(-1)
}

fn tool_output(program: &str, args: &[&str]) -> String {
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    std::process::Command::new(Path::new(&system).join("System32").join(program))
        .args(args)
        .creation_flags(NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

pub mod reg {
    use super::wide;
    use windows_sys::Win32::System::Registry::*;

    pub const MACHINE: HKEY = HKEY_LOCAL_MACHINE;
    pub const USER: HKEY = HKEY_CURRENT_USER;

    pub fn read(root: HKEY, key: &str, name: &str) -> Option<String> {
        let (key, name) = (wide(key), wide(name));
        let mut buffer = vec![0u16; 2048];
        let mut size = (buffer.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size)
        };
        if status != 0 {
            return None;
        }
        let text = String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]);
        let text = text.trim().trim_matches('"').to_string();
        (!text.is_empty()).then_some(text)
    }

    pub fn read_dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
        let (key, name) = (wide(key), wide(name));
        let mut value = 0u32;
        let mut size = 4u32;
        let status = unsafe {
            RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut size)
        };
        (status == 0).then_some(value)
    }

    fn open(root: HKEY, key: &str) -> Result<HKEY, String> {
        let key_w = wide(key);
        let mut handle: HKEY = std::ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(root, key_w.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, std::ptr::null(), &mut handle, std::ptr::null_mut())
        };
        if status != 0 {
            return Err(format!("Windows didn't let Setup write its settings ({status})."));
        }
        Ok(handle)
    }

    pub fn write(root: HKEY, key: &str, name: &str, value: &str) -> Result<(), String> {
        let handle = open(root, key)?;
        let (name, value) = (wide(name), wide(value));
        let status = unsafe { RegSetValueExW(handle, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) };
        unsafe { RegCloseKey(handle) };
        if status != 0 {
            return Err(format!("Windows didn't let Setup write its settings ({status})."));
        }
        Ok(())
    }

    pub fn write_dword(root: HKEY, key: &str, name: &str, value: u32) -> Result<(), String> {
        let handle = open(root, key)?;
        let name = wide(name);
        let status = unsafe { RegSetValueExW(handle, name.as_ptr(), 0, REG_DWORD, (&value as *const u32).cast(), 4) };
        unsafe { RegCloseKey(handle) };
        if status != 0 {
            return Err(format!("Windows didn't let Setup write its settings ({status})."));
        }
        Ok(())
    }

    pub fn delete_value(root: HKEY, key: &str, name: &str) {
        let (key, name) = (wide(key), wide(name));
        unsafe { RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr()) };
    }

    pub fn delete_tree(root: HKEY, key: &str) {
        let key = wide(key);
        unsafe { RegDeleteTreeW(root, key.as_ptr()) };
        unsafe { RegDeleteKeyW(root, key.as_ptr()) };
    }
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    let mut path = std::ptr::null_mut();
    let status = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut path) };
    if status != 0 || path.is_null() {
        return None;
    }
    let len = (0..).take_while(|&i| unsafe { *path.add(i) } != 0).count();
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(path, len) });
    unsafe { CoTaskMemFree(path.cast()) };
    Some(PathBuf::from(text))
}

/// The all-users Start menu and desktop, as a per-machine install uses.
fn start_menu() -> Option<PathBuf> { known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_CommonPrograms) }
fn public_desktop() -> Option<PathBuf> { known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_PublicDesktop) }

/// Deletes `path` when Windows next starts (for files in use now).
fn delete_at_restart(path: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
    let path = wide(&path.to_string_lossy());
    unsafe { MoveFileExW(path.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

// ---------------------------------------------------------------------------------------------
// Where Secpar goes

pub fn default_folder() -> String {
    let base = std::env::var("ProgramW6432").or_else(|_| std::env::var("ProgramFiles")).unwrap_or_else(|_| r"C:\Program Files".into());
    format!(r"{base}\Secpar")
}

/// The installed version and folder, when Secpar is on this PC.
pub fn existing() -> Option<(String, String)> {
    let version = reg::read(reg::MACHINE, UNINSTALL_KEY, "DisplayVersion")?;
    Some((version, current_folder()?))
}

fn current_folder() -> Option<String> {
    reg::read(reg::MACHINE, PRODUCT_KEY, "").or_else(|| reg::read(reg::MACHINE, UNINSTALL_KEY, "InstallLocation"))
}

fn choose_folder(requested: Option<&str>) -> PathBuf {
    if let Some(folder) = requested.map(str::trim).filter(|f| !f.is_empty()) {
        return PathBuf::from(folder.trim_end_matches('\\'));
    }
    if let Some(folder) = current_folder() {
        return PathBuf::from(folder);
    }
    // Secpar Host (2.x/3.x) installs keep their folder, and with it their data and service.
    if let Some(folder) = reg::read(reg::MACHINE, LEGACY_PRODUCT_KEY, "") {
        let folder = PathBuf::from(folder);
        if folder.join(MAIN).exists() || folder.join("secpar-host.exe").exists() {
            return folder;
        }
    }
    PathBuf::from(default_folder())
}

// ---------------------------------------------------------------------------------------------
// Stopping and starting what runs

fn service_running() -> bool {
    let state = tool_output("sc.exe", &["query", SERVICE]);
    state.contains("RUNNING") || state.contains("PENDING")
}

/// Stops the service (it ends its server) and every Secpar program, so their files can be replaced.
fn stop_everything() {
    tool("sc.exe", &["stop", SERVICE]);
    for _ in 0..20 {
        if !service_running() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    for program in [MAIN, WORKER, "secpar-host-service.exe", "secpar-host.exe"] {
        tool("taskkill.exe", &["/F", "/IM", program]);
    }
    // 2.x: the elevated start task and the per-user autostart are replaced by the service.
    tool("schtasks.exe", &["/Delete", "/TN", "Secpar", "/F"]);
    reg::delete_value(reg::USER, RUN_KEY, "Secpar");
}

/// Writes one file, waiting out a program that is still closing. A file Windows still holds is
/// moved aside (that is allowed for a running program) and removed at the next restart.
fn place(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut last = None;
    for attempt in 0..20 {
        match std::fs::write(target, bytes) {
            Ok(()) => return Ok(()),
            Err(err) => last = Some(err),
        }
        if attempt == 10 {
            let aside = target.with_extension(format!("old-{}", std::process::id()));
            if std::fs::rename(target, &aside).is_ok() {
                delete_at_restart(&aside);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let err = last.unwrap();
    Err(std::io::Error::new(err.kind(), format!("Setup couldn't write {}: {err}", target.display())))
}

// ---------------------------------------------------------------------------------------------
// Shortcuts

/// Creates or updates a shortcut to Secpar with its icon and app id (so notifications and the
/// taskbar group under Secpar).
fn shortcut(link: &Path, folder: &Path) -> Result<(), String> {
    use windows::core::{Interface, HSTRING, PCWSTR};
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> windows::core::Result<()> {
            let link_object: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link_object.SetPath(&HSTRING::from(folder.join(MAIN).as_os_str()))?;
            link_object.SetWorkingDirectory(&HSTRING::from(folder.as_os_str()))?;
            link_object.SetIconLocation(&HSTRING::from(folder.join(ICON).as_os_str()), 0)?;
            let store: IPropertyStore = link_object.cast()?;
            let id = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(APP_ID);
            store.SetValue(&PKEY_AppUserModel_ID, &id)?;
            store.Commit()?;
            let file: IPersistFile = link_object.cast()?;
            file.Save(PCWSTR(HSTRING::from(link.as_os_str()).as_ptr()), true)?;
            Ok(())
        })();
        CoUninitialize();
        result.map_err(|e| format!("Setup couldn't make the shortcut {}: {e}", link.display()))
    }
}

fn notify_shell() {
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
}

// ---------------------------------------------------------------------------------------------
// Install

/// Installs or updates Secpar from the files appended to `exe`. Needs administrator rights.
pub fn install(exe: &Path, payload: &Payload, options: &Options, mut progress: impl FnMut(f32)) -> Result<(), String> {
    let mut clock = Clock::new(if options.update { "update" } else { "install" });
    let folder = choose_folder(options.folder.as_deref());
    stop_everything();
    clock.step("stop running Secpar");
    std::fs::create_dir_all(&folder).map_err(|e| format!("Setup couldn't create {}: {e}", folder.display()))?;
    // Before the files land, so Defender doesn't scan each one as it is written.
    let excluded = if crate::defender::flagged(&folder) {
        clock.step("defender exclusion (already in place)");
        true
    } else {
        let result = crate::defender::exclude(&folder);
        match &result {
            Ok(true) => clock.step("defender exclusion added"),
            Ok(false) => clock.step("defender exclusion not applied (policy or Tamper Protection)"),
            Err(err) => clock.step(&format!("defender exclusion refused ({err})")),
        }
        result == Ok(true)
    };
    let total = payload.total().max(1) as f32;
    payload::extract(exe, payload, &folder, place, |done| progress(done as f32 / total * 0.85))
        .map_err(|e| e.to_string())?;
    clock.step(&format!("write files ({} MB)", payload.total() / 1_048_576));

    // The uninstaller: this program again, with the list of files but not the files.
    let program = {
        use std::io::Read;
        let mut bytes = Vec::with_capacity(payload.program_len as usize);
        std::fs::File::open(exe).and_then(|f| f.take(payload.program_len).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
        bytes
    };
    let mut uninstaller = Vec::new();
    payload::write_list_only(&mut uninstaller, &program, &payload.entries).map_err(|e| e.to_string())?;
    place(&folder.join(UNINSTALLER), &uninstaller).map_err(|e| e.to_string())?;
    clock.step("write uninstaller");

    // Settings > Apps, and where the next update finds Secpar.
    let dir = folder.to_string_lossy().to_string();
    let main = folder.join(MAIN).to_string_lossy().to_string();
    let uninstall = folder.join(UNINSTALLER).to_string_lossy().to_string();
    let m = reg::MACHINE;
    reg::write(m, PRODUCT_KEY, "", &dir)?;
    reg::write(m, UNINSTALL_KEY, "MainBinaryName", MAIN)?;
    reg::write(m, UNINSTALL_KEY, "DisplayName", "Secpar")?;
    reg::write(m, UNINSTALL_KEY, "DisplayVersion", crate::VERSION)?;
    reg::write(m, UNINSTALL_KEY, "DisplayIcon", &format!("\"{main}\""))?;
    reg::write(m, UNINSTALL_KEY, "Publisher", "modnite")?;
    reg::write(m, UNINSTALL_KEY, "InstallLocation", &format!("\"{dir}\""))?;
    reg::write(m, UNINSTALL_KEY, "UninstallString", &format!("\"{uninstall}\""))?;
    reg::write(m, UNINSTALL_KEY, "QuietUninstallString", &format!("\"{uninstall}\" /S"))?;
    reg::write_dword(m, UNINSTALL_KEY, "NoModify", 1)?;
    reg::write_dword(m, UNINSTALL_KEY, "NoRepair", 1)?;
    let size_kb = ((payload.total() + uninstaller.len() as u64) / 1024) as u32;
    reg::write_dword(m, UNINSTALL_KEY, "EstimatedSize", size_kb)?;
    clock.step("registry");

    // The Secpar Host listing it replaces, once the replacement is in.
    reg::delete_tree(m, LEGACY_UNINSTALL_KEY);
    reg::delete_tree(m, LEGACY_PRODUCT_KEY);
    for place in [public_desktop(), start_menu()].into_iter().flatten() {
        let _ = std::fs::remove_file(place.join("Secpar Host.lnk"));
    }

    // Paired devices reach the host on TCP 48999 (TLS, token-authenticated) and stream over UDP.
    let worker = folder.join(WORKER).to_string_lossy().to_string();
    tool_raw("netsh.exe", &format!("advfirewall firewall delete rule name=\"{FIREWALL_RULE}\""));
    tool_raw("netsh.exe", &format!("advfirewall firewall add rule name=\"{FIREWALL_RULE}\" dir=in action=allow protocol=TCP localport=48999 program=\"{worker}\" profile=any"));
    tool_raw("netsh.exe", &format!("advfirewall firewall add rule name=\"{FIREWALL_RULE}\" dir=in action=allow protocol=UDP program=\"{worker}\" profile=any"));
    clock.step("firewall rules");

    // The service: starts at boot (before sign-in), restarts after a crash.
    let service = folder.join("secpar-host-service.exe").to_string_lossy().to_string();
    let exists = tool("sc.exe", &["query", SERVICE]) == 0;
    let verb = if exists { "config" } else { "create" };
    let name = if exists { "" } else { " DisplayName= \"Secpar\"" };
    let code = tool_raw("sc.exe", &format!("{verb} \"{SERVICE}\" binPath= \"\\\"{service}\\\"\" start= auto obj= LocalSystem{name}"));
    if code != 0 {
        return Err(format!("Windows didn't register the Secpar service (code {code})."));
    }
    tool_raw("sc.exe", &format!("description \"{SERVICE}\" \"Lets your paired devices see and control this computer, including the sign-in screen.\""));
    // Signed-in users may start and stop it, so the tray can Quit and Restart Secpar as one program.
    tool_raw("sc.exe", &format!("sdset \"{SERVICE}\" \"D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;LCRPWP;;;IU)(A;;CCLCSWLOCRRC;;;SU)\""));
    tool_raw("sc.exe", &format!("failure \"{SERVICE}\" reset= 86400 actions= restart/5000/restart/5000/restart/30000"));
    clock.step("register service");

    // What older versions left that nothing uses now.
    let _ = std::fs::remove_file(folder.join("secpar-host.exe"));
    let _ = std::fs::remove_dir_all(folder.join("stream"));
    let _ = std::fs::remove_dir_all(folder.join("engine"));
    if let Ok(data) = std::env::var("PROGRAMDATA") {
        let _ = std::fs::remove_dir_all(Path::new(&data).join("Secpar").join("engine"));
    }

    // Shortcuts: an update only refreshes the ones that are there.
    if let Some(menu) = start_menu() {
        let link = menu.join("Secpar.lnk");
        if !options.update || link.exists() {
            let _ = shortcut(&link, &folder);
        }
    }
    if let Some(desktop) = public_desktop() {
        let link = desktop.join("Secpar.lnk");
        if link.exists() || (!options.update && options.desktop_shortcut) {
            let _ = shortcut(&link, &folder);
        }
    }
    notify_shell();
    clock.step("shortcuts");
    progress(0.9);
    if !excluded {
        // Defender scans a new program the first time it runs. Do that here, under the progress
        // bar, rather than when Secpar is first opened.
        warm_up(&folder, |f| progress(0.9 + f * 0.09));
        clock.step("first-run scan (warm-up)");
    }
    tool("sc.exe", &["start", SERVICE]);
    clock.step("start service");
    progress(1.);
    clock.done();
    Ok(())
}

/// Starts each new program once with `--warmup` (it exits at once) and waits for all of them.
/// `progress` creeps from 0 toward 1 meanwhile, so the bar keeps moving.
fn warm_up(folder: &Path, mut progress: impl FnMut(f32)) {
    let limit = std::time::Duration::from_secs(90);
    let started = std::time::Instant::now();
    let mut running: Vec<std::process::Child> = [MAIN, WORKER, "secpar-host-service.exe"]
        .iter()
        .map(|name| folder.join(name))
        .filter(|path| path.exists())
        .filter_map(|path| {
            std::process::Command::new(path)
                .arg("--warmup")
                .creation_flags(NO_WINDOW)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .ok()
        })
        .collect();
    while !running.is_empty() {
        running.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        let waited = started.elapsed();
        if waited > limit {
            for child in &mut running {
                let _ = child.kill();
            }
            crate::log("warm-up: a program didn't exit in time");
            break;
        }
        // Eases toward the end: half the remaining way every five seconds.
        progress(1. - 0.5f32.powf(waited.as_secs_f32() / 5.));
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    progress(1.);
}

/// Times each step into secpar-setup.log, so slow installs and updates show where time went.
struct Clock {
    what: &'static str,
    started: std::time::Instant,
    last: std::time::Instant,
}

impl Clock {
    fn new(what: &'static str) -> Self {
        let now = std::time::Instant::now();
        Self { what, started: now, last: now }
    }

    fn step(&mut self, name: &str) {
        let now = std::time::Instant::now();
        crate::log(&format!("{}: {name}: {} ms", self.what, (now - self.last).as_millis()));
        self.last = now;
    }

    fn done(&self) {
        crate::log(&format!("{}: total: {} ms", self.what, self.started.elapsed().as_millis()));
    }
}

// ---------------------------------------------------------------------------------------------
// Uninstall

/// Removes Secpar: the service, firewall rules, shortcuts, the listing and every installed file.
/// Settings, pairings and friends (in ProgramData and the user's profile) stay.
pub fn uninstall(uninstaller: &Path, payload: &Payload) -> Result<(), String> {
    let mut clock = Clock::new("uninstall");
    let folder = uninstaller.parent().map(Path::to_path_buf).ok_or("Setup couldn't find the Secpar folder.")?;
    // Only an exclusion Setup added itself, and only while Setup still has administrator rights.
    if let Some(excluded) = crate::defender::flagged_folder() {
        match crate::defender::remove(&excluded) {
            Ok(()) => clock.step("defender exclusion removed"),
            Err(err) => clock.step(&format!("defender exclusion not removed ({err})")),
        }
    }
    tool("sc.exe", &["stop", SERVICE]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    tool("taskkill.exe", &["/F", "/IM", MAIN]);
    tool("sc.exe", &["delete", SERVICE]);
    for program in [WORKER, "secpar-host-service.exe", "secpar-host.exe"] {
        tool("taskkill.exe", &["/F", "/IM", program]);
    }
    tool_raw("netsh.exe", &format!("advfirewall firewall delete rule name=\"{FIREWALL_RULE}\""));
    tool("schtasks.exe", &["/Delete", "/TN", "Secpar", "/F"]);
    reg::delete_value(reg::USER, RUN_KEY, "Secpar");
    reg::delete_tree(reg::USER, r"Software\Classes\*\shell\Secpar.Send");
    // The virtual controller driver, only when Secpar installed it (not a separate usbip-win2).
    if reg::read_dword(reg::MACHINE, r"SOFTWARE\Secpar", "ControllerDriver") == Some(1) {
        tool_raw("pnputil.exe", "/remove-device /deviceid \"ROOT\\USBIP_WIN2\\UDE\"");
        reg::delete_value(reg::MACHINE, r"SOFTWARE\Secpar", "ControllerDriver");
    }

    std::thread::sleep(std::time::Duration::from_millis(500));
    let mut folders = std::collections::BTreeSet::new();
    for entry in &payload.entries {
        let Ok(relative) = payload::safe_relative(&entry.path) else { continue };
        let path = folder.join(&relative);
        if std::fs::remove_file(&path).is_err() && path.exists() {
            delete_at_restart(&path);
        }
        let mut parent = relative.parent();
        while let Some(dir) = parent.filter(|d| !d.as_os_str().is_empty()) {
            folders.insert(dir.to_path_buf());
            parent = dir.parent();
        }
    }
    // Deepest first; only folders Setup made, and only when empty.
    for dir in folders.iter().rev() {
        let _ = std::fs::remove_dir(folder.join(dir));
    }
    for link in [start_menu(), public_desktop()].into_iter().flatten().map(|d| d.join("Secpar.lnk")) {
        let _ = std::fs::remove_file(link);
    }
    notify_shell();
    reg::delete_tree(reg::MACHINE, UNINSTALL_KEY);
    reg::delete_tree(reg::MACHINE, PRODUCT_KEY);
    // This program is running from the folder, so it and the folder go at the next restart.
    delete_at_restart(uninstaller);
    if std::fs::remove_dir(&folder).is_err() {
        delete_at_restart(&folder);
    }
    clock.done();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Administrator rights

pub fn elevated() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = 0;
        let ok = GetTokenInformation(token, TokenElevation, (&mut elevation as *mut TOKEN_ELEVATION).cast(), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut size);
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

/// Runs this same program as administrator (Windows asks first) with `params`, and waits for it.
pub fn run_elevated(params: &str) -> Result<u32, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let exe = std::env::current_exe().map_err(|_| "Windows could not start Setup again.".to_string())?;
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    let params = wide(params);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = 0;
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(if GetLastError() == 1223 {
                "Windows didn't get permission. Select Try again to ask again.".into()
            } else {
                "Windows could not start Setup as administrator.".into()
            });
        }
        if info.hProcess.is_null() {
            return Err("Windows could not start Setup as administrator.".into());
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Ok(code)
    }
}
