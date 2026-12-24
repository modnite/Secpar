//! The Secpar service and the programs it runs, through Windows' own calls: stopping, starting
//! and registering it take a few milliseconds each, where sc.exe and taskkill.exe took one process
//! per step.
use crate::install::wide;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, LocalFree, ERROR_SERVICE_ALREADY_RUNNING, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};

const DESCRIPTION: &str = "Lets your paired devices see and control this computer, including the sign-in screen.";
/// Signed-in users may start and stop it, so the tray can Quit and Restart Secpar as one program.
const ACCESS: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;LCRPWP;;;IU)(A;;CCLCSWLOCRRC;;;SU)";

struct Handle(SC_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> Option<Handle> {
    let handle = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), access) };
    (!handle.is_null()).then_some(Handle(handle))
}

fn open(name: &str, access: u32) -> Option<Handle> {
    let manager = manager(SC_MANAGER_CONNECT)?;
    let handle = unsafe { OpenServiceW(manager.0, wide(name).as_ptr(), access) };
    (!handle.is_null()).then_some(Handle(handle))
}

fn state_of(service: &Handle) -> Option<u32> {
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    (unsafe { QueryServiceStatus(service.0, &mut status) } != 0).then_some(status.dwCurrentState)
}

/// Whether the service is there and running (or on its way).
pub fn running(name: &str) -> bool {
    open(name, SERVICE_QUERY_STATUS).and_then(|s| state_of(&s)).is_some_and(|s| s != SERVICE_STOPPED)
}

/// Whether the service has finished starting.
pub fn started(name: &str) -> bool {
    open(name, SERVICE_QUERY_STATUS).and_then(|s| state_of(&s)) == Some(SERVICE_RUNNING)
}

/// Asks the service to stop and waits up to `limit`. True when it is stopped (or not there).
pub fn stop(name: &str, limit: Duration) -> bool {
    let Some(service) = open(name, SERVICE_STOP | SERVICE_QUERY_STATUS) else { return !running(name) };
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) };
    let until = Instant::now() + limit;
    loop {
        match state_of(&service) {
            Some(SERVICE_STOPPED) | None => return true,
            _ if Instant::now() >= until => return false,
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

pub fn start(name: &str) -> Result<(), String> {
    let service = open(name, SERVICE_START).ok_or("Windows didn't find the Secpar service.")?;
    if unsafe { StartServiceW(service.0, 0, std::ptr::null()) } == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(format!("Windows didn't start the Secpar service (code {code})."));
        }
    }
    Ok(())
}

/// The command line the service runs, when it is registered.
pub fn command(name: &str) -> Option<String> {
    let service = open(name, SERVICE_QUERY_CONFIG)?;
    let mut size = 0;
    unsafe { QueryServiceConfigW(service.0, std::ptr::null_mut(), 0, &mut size) };
    // u64s, so the structure at the start is aligned.
    let mut buffer = vec![0u64; size as usize / 8 + 1];
    let config = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    if size == 0 || unsafe { QueryServiceConfigW(service.0, config, size, &mut size) } == 0 {
        return None;
    }
    let path = unsafe { (*config).lpBinaryPathName };
    let len = (0..).take_while(|&i| unsafe { *path.add(i) } != 0).count();
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(path, len) }))
}

/// Registers the service or updates it: starts at boot (before sign-in), restarts after a crash.
pub fn register(name: &str, command: &str) -> Result<(), String> {
    let failed = |code: u32| format!("Windows didn't register the Secpar service (code {code}).");
    let last = || unsafe { GetLastError() };
    let (name_w, command, account) = (wide(name), wide(command), wide("LocalSystem"));
    let access = SERVICE_ALL_ACCESS;
    let service = match open(name, access) {
        Some(service) => {
            let ok = unsafe {
                ChangeServiceConfigW(
                    service.0, SERVICE_NO_CHANGE, SERVICE_AUTO_START, SERVICE_NO_CHANGE, command.as_ptr(), std::ptr::null(),
                    std::ptr::null_mut(), std::ptr::null(), account.as_ptr(), std::ptr::null(), std::ptr::null(),
                )
            };
            if ok == 0 {
                return Err(failed(last()));
            }
            service
        }
        None => {
            let manager = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE).ok_or_else(|| failed(last()))?;
            let handle = unsafe {
                CreateServiceW(
                    manager.0, name_w.as_ptr(), name_w.as_ptr(), access, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL,
                    command.as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null(), account.as_ptr(), std::ptr::null(),
                )
            };
            if handle.is_null() {
                return Err(failed(last()));
            }
            Handle(handle)
        }
    };
    let mut text = wide(DESCRIPTION);
    let description = SERVICE_DESCRIPTIONW { lpDescription: text.as_mut_ptr() };
    if unsafe { ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DESCRIPTION, (&raw const description).cast()) } == 0 {
        crate::log(&format!("service description refused ({})", last()));
    }
    let mut actions = [5_000, 5_000, 30_000].map(|delay| SC_ACTION { Type: SC_ACTION_RESTART, Delay: delay });
    let failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: std::ptr::null_mut(),
        lpCommand: std::ptr::null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    if unsafe { ChangeServiceConfig2W(service.0, SERVICE_CONFIG_FAILURE_ACTIONS, (&raw const failure).cast()) } == 0 {
        crate::log(&format!("service restart actions refused ({})", last()));
    }
    let mut descriptor = std::ptr::null_mut();
    let access = wide(ACCESS);
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(access.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) } != 0 {
        if unsafe { SetServiceObjectSecurity(service.0, DACL_SECURITY_INFORMATION, descriptor) } == 0 {
            crate::log(&format!("service access refused ({})", last()));
        }
        unsafe { LocalFree(descriptor) };
    }
    Ok(())
}

/// Unregisters the service (Windows forgets it once nothing has it open).
pub fn delete(name: &str) {
    if let Some(service) = open(name, 0x0001_0000 /* DELETE */) {
        unsafe { DeleteService(service.0) };
    }
}

/// Ends every program with one of these file names, in all sessions, and waits for them to go.
pub fn end_programs(names: &[&str]) {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return;
    }
    let mut ending = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) };
    while more != 0 {
        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        if names.iter().any(|n| n.eq_ignore_ascii_case(&name)) && entry.th32ProcessID != std::process::id() {
            let process = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, entry.th32ProcessID) };
            if process.is_null() {
                crate::log(&format!("couldn't end {name} ({})", unsafe { GetLastError() }));
            } else {
                unsafe { TerminateProcess(process, 1) };
                ending.push(process);
            }
        }
        more = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    unsafe { CloseHandle(snapshot) };
    let until = Instant::now() + Duration::from_secs(5);
    for process in ending {
        let left = until.saturating_duration_since(Instant::now()).as_millis() as u32;
        unsafe {
            WaitForSingleObject(process, left);
            CloseHandle(process);
        }
    }
}
