//! What installing, updating and removing Secpar does to Windows. Setup does it all itself, from
//! its own exe, in the folder it installs to; nothing is unpacked anywhere else first.
//!
//! Mirrors what the earlier NSIS installer and its hooks did (host/src-tauri/installer/hooks.nsh):
//! same folder, registry keys, shortcuts, service, firewall rules and cleanup.
use crate::payload::{self, Payload};
use crate::report::Stage;
use crate::swap::Staged;
use crate::{firewall, service};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Secpar";
const PRODUCT_KEY: &str = r"Software\modnite\Secpar";
const LEGACY_PRODUCT_KEY: &str = r"Software\modnite\Secpar Host";
const LEGACY_UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Secpar Host";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const SERVICE: &str = "Secpar";
const FIREWALL_RULE: &str = "Secpar Host";
const MAIN: &str = "secpar-desktop.exe";
const WORKER: &str = "secpar-host-worker.exe";
const HOST: &str = "secpar-host-service.exe";
/// Every program an install may have running; secpar-host.exe is from 2.x and 3.x.
const PROGRAMS: [&str; 4] = [MAIN, WORKER, HOST, "secpar-host.exe"];
/// Where the host answers paired devices.
const PORT: u16 = 48999;
/// The version that was put back, for the updater to skip (in PRODUCT_KEY; no value when none was).
const FAILED_VERSION: &str = "FailedVersion";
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

pub fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() }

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

    /// The text exactly as stored, quotes included.
    pub fn read_exact(root: HKEY, key: &str, name: &str) -> Option<String> {
        let (key, name) = (wide(key), wide(name));
        let mut buffer = vec![0u16; 2048];
        let mut size = (buffer.len() * 2) as u32;
        let status = unsafe {
            RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size)
        };
        (status == 0).then(|| String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]))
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

/// Stops the service (it ends its server) and every Secpar program, so their files can be replaced.
fn stop_everything() {
    if !service::stop(SERVICE, Duration::from_secs(10)) {
        crate::log("the service didn't stop in time; ending it");
    }
    service::end_programs(&PROGRAMS);
}

/// 2.x: the elevated start task and the per-user autostart are replaced by the service.
fn remove_old_autostart() {
    let tasks = std::env::var("SystemRoot").map(|r| Path::new(&r).join(r"System32\Tasks\Secpar"));
    if tasks.is_ok_and(|t| t.exists()) {
        tool("schtasks.exe", &["/Delete", "/TN", "Secpar", "/F"]);
    }
    reg::delete_value(reg::USER, RUN_KEY, "Secpar");
}

/// The firewall rules, left alone when they are right already.
fn allow_through_firewall(worker: &str) -> &'static str {
    match firewall::allow(FIREWALL_RULE, worker) {
        Ok(false) => "firewall rules (already in place)",
        Ok(true) => "firewall rules",
        Err(err) => {
            crate::log(&format!("firewall interface refused ({err}); using netsh"));
            tool_raw("netsh.exe", &format!("advfirewall firewall delete rule name=\"{FIREWALL_RULE}\""));
            tool_raw("netsh.exe", &format!("advfirewall firewall add rule name=\"{FIREWALL_RULE}\" dir=in action=allow protocol=TCP localport=48997,{PORT} program=\"{worker}\" profile=any"));
            tool_raw("netsh.exe", &format!("advfirewall firewall add rule name=\"{FIREWALL_RULE}\" dir=in action=allow protocol=UDP program=\"{worker}\" profile=any"));
            "firewall rules (netsh)"
        }
    }
}

/// Whether the host takes connections on this PC.
fn answering() -> bool {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], PORT));
    std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok()
}

/// Free space on the drive that holds `folder` (or will).
fn free_space(folder: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let there = folder.ancestors().find(|p| p.is_dir())?;
    let mut free = 0;
    (unsafe { GetDiskFreeSpaceExW(wide(&there.to_string_lossy()).as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free)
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

/// How an install ended without the new version.
pub enum Failure {
    /// Nothing changed, or everything is as it was.
    Stopped(String),
    /// The new version was in place but the host didn't come up, so the old one is back.
    PutBack(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self { Failure::Stopped(message) }
}

/// What an update has to put back if it fails.
struct Before {
    version: Option<String>,
    /// The service's command line, when it was registered.
    command: Option<String>,
    running: bool,
    /// The host took connections, so the new one has to as well.
    answered: bool,
    registry: Vec<(&'static str, &'static str, Option<String>)>,
    /// The host's settings and pairings. The old version may not read what the new one saved.
    settings: Option<(PathBuf, Vec<u8>)>,
}

impl Before {
    fn read() -> Self {
        let running = service::running(SERVICE);
        let values = [(PRODUCT_KEY, "")].into_iter().chain(["MainBinaryName", "DisplayVersion", "DisplayIcon", "InstallLocation", "UninstallString", "QuietUninstallString"].map(|n| (UNINSTALL_KEY, n)));
        Self {
            version: existing().map(|e| e.0),
            command: service::command(SERVICE),
            running,
            answered: running && answering(),
            registry: values.map(|(key, name)| (key, name, reg::read_exact(reg::MACHINE, key, name))).collect(),
            settings: None,
        }
    }

    /// Called once the host has stopped, so the file is whole.
    fn keep_settings(&mut self) {
        let Ok(data) = std::env::var("PROGRAMDATA") else { return };
        let path = Path::new(&data).join(r"Secpar\store.json");
        self.settings = std::fs::read(&path).ok().map(|bytes| (path, bytes));
    }

    fn put_back(&self) -> Result<(), String> {
        for (key, name, value) in &self.registry {
            match value {
                Some(value) => reg::write(reg::MACHINE, key, name, value)?,
                None => reg::delete_value(reg::MACHINE, key, name),
            }
        }
        if let Some((path, bytes)) = &self.settings {
            if std::fs::read(path).ok().as_ref() != Some(bytes) {
                std::fs::write(path, bytes).map_err(|e| format!("Setup couldn't put {} back: {e}", path.display()))?;
            }
        }
        match &self.command {
            Some(command) => service::register(SERVICE, command),
            None => {
                service::delete(SERVICE);
                Ok(())
            }
        }
    }
}

/// Installs or updates Secpar from the files appended to `exe`. Needs administrator rights.
///
/// Everything slow happens while the old version still runs. Then the host stops, the files that
/// changed are swapped and the new version starts. If any of that fails, the old version is put
/// back and started again.
pub fn install(exe: &Path, payload: &Payload, options: &Options, mut progress: impl FnMut(Stage, f32)) -> Result<(), Failure> {
    let mut clock = Clock::new(if options.update { "update" } else { "install" });
    progress(Stage::Ready, 0.);
    let folder = choose_folder(options.folder.as_deref());
    let mut before = Before::read();
    // The new files beside the old ones, and some room to spare.
    let needed = payload.total() + payload.program_len + 20 * 1_048_576;
    if let Some(free) = free_space(&folder).filter(|free| *free < needed) {
        return Err(format!("Setup needs {} MB free on this drive and there are {}.", needed.div_ceil(1_048_576), free / 1_048_576).into());
    }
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

    let mut staged = Staged::begin(&folder).map_err(|e| format!("Setup couldn't write to {}: {e}", folder.display()))?;
    let prepared = prepare(exe, payload, &mut staged, &mut clock, &mut progress);
    if let Err(err) = prepared {
        clean_up(staged);
        return Err(err.into());
    }
    if !excluded {
        // Defender scans a new program the first time it runs. Do that here, under the progress
        // bar and with the old version still running.
        let programs = [MAIN, WORKER, HOST].map(Path::new).into_iter().filter(|p| staged.changed().iter().any(|c| c == p)).map(|p| staged.staged(p)).collect();
        warm_up(programs, |f| progress(Stage::Defender, 0.55 + f * 0.2));
        clock.step("first-run scan (warm-up)");
    }
    clock.step(allow_through_firewall(&folder.join(WORKER).to_string_lossy()));

    // From here until the new version starts, the host is off.
    progress(Stage::Restart, 0.75);
    let off = Instant::now();
    stop_everything();
    before.keep_settings();
    clock.step("stop running Secpar");
    let command = format!("\"{}\"", folder.join(HOST).display());
    let result = staged
        .swap()
        .map_err(|e| e.to_string())
        .and_then(|()| {
            clock.step("swap files");
            list_in_apps(&folder, payload)?;
            service::register(SERVICE, &command)?;
            clock.step("registry and service");
            progress(Stage::Restart, 0.8);
            service::start(SERVICE)
        })
        .and_then(|()| {
            clock.step(&format!("start service (host was off for {} ms)", off.elapsed().as_millis()));
            // Only an update can go back to something that worked.
            if before.running { wait_until_up(before.answered, |f| progress(Stage::Restart, 0.8 + f * 0.18)) } else { Ok(()) }
        });
    if let Err(err) = result {
        crate::log(&format!("{err} Putting the previous version back."));
        progress(Stage::Restore, 0.8);
        stop_everything();
        let undone = staged.undo().map_err(|e| e.to_string()).and(before.put_back());
        clean_up(staged);
        // Started again even if something above failed: a host that works in part beats none.
        let started = if before.running { service::start(SERVICE) } else { Ok(()) };
        clock.step("put the previous version back");
        let (Some(version), Ok(())) = (&before.version, undone.clone().and(started)) else {
            let more = undone.err().map(|e| format!(" {e}")).unwrap_or_default();
            return Err(format!("{err}{more}").into());
        };
        let _ = reg::write(reg::MACHINE, PRODUCT_KEY, FAILED_VERSION, crate::VERSION);
        return Err(Failure::PutBack(format!("Secpar {} didn't start, so {version} is back.", crate::VERSION)));
    }
    if before.running {
        clock.step("new version answers");
    }
    clean_up(staged);
    reg::delete_value(reg::MACHINE, PRODUCT_KEY, FAILED_VERSION);
    remove_leftovers(&folder);
    shortcuts(&folder, options);
    clock.step("shortcuts and old files");
    progress(Stage::Restart, 1.);
    clock.done();
    Ok(())
}

/// Unpacks and checks every file, and stages the ones that differ from what is installed.
fn prepare(exe: &Path, payload: &Payload, staged: &mut Staged, clock: &mut Clock, progress: &mut impl FnMut(Stage, f32)) -> Result<(), String> {
    let total = payload.total().max(1) as f32;
    payload::extract(exe, payload, Path::new(""), |relative, bytes| staged.add(relative, bytes), |done| progress(Stage::Files, 0.05 + done as f32 / total * 0.5))
        .map_err(|e| match e.kind() {
            // extract's own message, for a damaged download.
            std::io::ErrorKind::InvalidData => e.to_string(),
            _ => format!("Setup couldn't write the new files: {e}"),
        })?;
    // The uninstaller: this program again, with the list of files but not the files.
    staged.add(Path::new(UNINSTALLER), &uninstaller(exe, payload)?).map_err(|e| format!("Setup couldn't write the new files: {e}"))?;
    clock.step(&format!("unpack {} MB, {} files changed", payload.total() / 1_048_576, staged.changed().len()));
    Ok(())
}

fn uninstaller(exe: &Path, payload: &Payload) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut program = Vec::with_capacity(payload.program_len as usize);
    std::fs::File::open(exe).and_then(|f| f.take(payload.program_len).read_to_end(&mut program)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    payload::write_list_only(&mut out, &program, &payload.entries).map_err(|e| e.to_string())?;
    Ok(out)
}

fn clean_up(staged: Staged) {
    for path in staged.finish() {
        delete_at_restart(&path);
    }
}

/// Waits for the new host: the service runs and, if the old one took connections, so does this
/// one, twice a few seconds apart. A program that crashes right after it starts doesn't pass.
fn wait_until_up(answers: bool, mut progress: impl FnMut(f32)) -> Result<(), String> {
    // Generous, for a slow PC where a scan holds each program up the first time.
    const LIMIT: Duration = Duration::from_secs(90);
    const STEADY: Duration = Duration::from_secs(3);
    /// Windows starts a crashed service again after five seconds, twice. Longer than that is lost.
    const GONE: Duration = Duration::from_secs(20);
    let began = Instant::now();
    let mut up_since: Option<Instant> = None;
    let mut last_ran = Instant::now();
    while began.elapsed() < LIMIT {
        if service::running(SERVICE) {
            last_ran = Instant::now();
        } else if last_ran.elapsed() >= GONE {
            break;
        }
        let up = service::started(SERVICE) && (!answers || answering());
        match (up, up_since) {
            (false, _) => up_since = None,
            (true, None) => up_since = Some(Instant::now()),
            (true, Some(since)) if since.elapsed() >= STEADY => return Ok(()),
            _ => {}
        }
        progress(1. - 0.5f32.powf(began.elapsed().as_secs_f32() / 3.));
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(if service::started(SERVICE) { "The new version's host didn't answer." } else { "The new version's service didn't start." }.into())
}

/// Settings > Apps, and where the next update finds Secpar.
fn list_in_apps(folder: &Path, payload: &Payload) -> Result<(), String> {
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
    reg::write_dword(m, UNINSTALL_KEY, "EstimatedSize", ((payload.total() + payload.program_len) / 1024) as u32)
}

/// What older versions left that nothing uses now. Only once the new version works.
fn remove_leftovers(folder: &Path) {
    remove_old_autostart();
    let m = reg::MACHINE;
    reg::delete_tree(m, LEGACY_UNINSTALL_KEY);
    reg::delete_tree(m, LEGACY_PRODUCT_KEY);
    for place in [public_desktop(), start_menu()].into_iter().flatten() {
        let _ = std::fs::remove_file(place.join("Secpar Host.lnk"));
    }
    let _ = std::fs::remove_file(folder.join("secpar-host.exe"));
    let _ = std::fs::remove_dir_all(folder.join("stream"));
    let _ = std::fs::remove_dir_all(folder.join("engine"));
    if let Ok(data) = std::env::var("PROGRAMDATA") {
        let _ = std::fs::remove_dir_all(Path::new(&data).join("Secpar").join("engine"));
    }
}

/// An update only refreshes the shortcuts that are there.
fn shortcuts(folder: &Path, options: &Options) {
    if let Some(menu) = start_menu() {
        let link = menu.join("Secpar.lnk");
        if !options.update || link.exists() {
            let _ = shortcut(&link, folder);
        }
    }
    if let Some(desktop) = public_desktop() {
        let link = desktop.join("Secpar.lnk");
        if link.exists() || (!options.update && options.desktop_shortcut) {
            let _ = shortcut(&link, folder);
        }
    }
    notify_shell();
}

/// Starts each new program once with `--warmup` (it exits at once) and waits for all of them.
/// `progress` creeps from 0 toward 1 meanwhile, so the bar keeps moving.
fn warm_up(programs: Vec<PathBuf>, mut progress: impl FnMut(f32)) {
    let limit = std::time::Duration::from_secs(90);
    let started = std::time::Instant::now();
    let mut running: Vec<std::process::Child> = programs
        .into_iter()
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
    stop_everything();
    service::delete(SERVICE);
    if firewall::remove(FIREWALL_RULE).is_err() {
        tool_raw("netsh.exe", &format!("advfirewall firewall delete rule name=\"{FIREWALL_RULE}\""));
    }
    remove_old_autostart();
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
