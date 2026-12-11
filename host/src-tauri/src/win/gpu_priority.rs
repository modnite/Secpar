//! GPU scheduling priority for the server process, as Sunshine raises it. On a busy integrated GPU
//! (a friend's Intel driving a 3440x1440 screen and a second display) capture and encoding queued
//! behind the desktop's own GPU work: 36 ms a frame at 1920x804 and 60 ms at 1288x540, so a smaller
//! picture didn't help. With the process's GPU work scheduled first they take their few ms again.
use windows::core::{s, w};
use windows::Win32::Foundation::{HANDLE, LUID};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken, SetPriorityClass, HIGH_PRIORITY_CLASS};

/// D3DKMT_SCHEDULINGPRIORITYCLASS values.
const HIGH: i32 = 4;
const REALTIME: i32 = 5;

/// Raises this process's GPU scheduling class: realtime, or high with an NVIDIA GPU (realtime has
/// made NVIDIA drivers that schedule the GPU themselves unstable, per Sunshine). Needs the
/// SeIncreaseBasePriority privilege, which the SYSTEM token the server runs with holds. Returns a
/// line for the log.
pub fn raise() -> String {
    // SAFETY: plain Win32 calls with valid arguments; the token handle is closed below.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_ok() {
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(None, w!("SeIncreaseBasePriorityPrivilege"), &mut luid).is_ok() {
                let privileges = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
                let _ = AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None);
            }
            let _ = windows::Win32::Foundation::CloseHandle(token);
        }
        let nvidia = CreateDXGIFactory1::<IDXGIFactory1>().ok().is_some_and(|f| {
            (0..).map_while(|i| f.EnumAdapters1(i).ok()).any(|a| a.GetDesc1().is_ok_and(|d| d.VendorId == 0x10de))
        });
        let class = if nvidia { HIGH } else { REALTIME };
        let Ok(gdi) = LoadLibraryW(w!("gdi32.dll")) else { return "stream: GPU priority not raised (no gdi32)".into() };
        let Some(set) = GetProcAddress(gdi, s!("D3DKMTSetProcessSchedulingPriorityClass")) else {
            return "stream: GPU priority not raised (not available on this Windows)".into();
        };
        let set: unsafe extern "system" fn(HANDLE, i32) -> i32 = std::mem::transmute(set);
        let status = set(GetCurrentProcess(), class);
        // The CPU side too: on 2026-12-10 two software-rendered Android emulators took about 70% of
        // the main PC's CPU, and capture, conversion and encoding stalled for up to 195 ms at normal
        // priority (frames sent fell to 24-48 a second). Sunshine runs its process high as well.
        let cpu = if SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS).is_ok() { ", CPU priority high" } else { ", CPU priority not raised" };
        let name = if nvidia { "high" } else { "realtime" };
        if status == 0 {
            format!("stream: GPU priority raised to {name}{cpu}")
        } else {
            format!("stream: GPU priority not raised to {name} (status {status:#x}){cpu}")
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn raising_reports_what_happened() {
        let line = super::raise();
        eprintln!("{line}");
        assert!(line.starts_with("stream: GPU priority"));
    }
}
