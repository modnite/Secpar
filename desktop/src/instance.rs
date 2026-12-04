//! Reopening the Windows shortcut shows the existing window, including from the tray.
use windows_sys::Win32::{
    Foundation::*, System::Threading::{CreateEventW, CreateMutexW, OpenEventW, SetEvent, EVENT_MODIFY_STATE}, UI::WindowsAndMessaging::*,
};
const OPEN_EVENT: &str = "Local\\SecparTrayOpen";
pub struct Instance { mutex: HANDLE, activation: HANDLE }
fn open_event_name() -> Vec<u16> { OPEN_EVENT.encode_utf16().chain([0]).collect() }
impl Instance {
    /// A restarted copy waits for the old window to finish closing.
    pub fn acquire() -> Option<Self> {
        let patient = std::env::args().any(|a| a == "--restarted");
        for _ in 0..if patient { 50 } else { 1 } {
            if let Some(i) = Self::try_acquire() {
                return Some(i);
            }
            if !patient {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        None
    }
    pub fn activation(&self) -> usize { self.activation as usize }
    fn try_acquire() -> Option<Self> {
        let name: Vec<u16> = "Local\\SecparDesktop".encode_utf16().chain([0]).collect();
        // SAFETY: valid null-terminated name, default security, no initial ownership.
        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if mutex.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(mutex);
                if !std::env::args().any(|a| a == "--hidden" || a == "--restarted") {
                    let title: Vec<u16> = "Secpar"
                        .encode_utf16()
                        .chain([0])
                        .collect();
                    let window = FindWindowW(std::ptr::null(), title.as_ptr());
                    if !window.is_null() {
                        ShowWindowAsync(window, SW_RESTORE);
                        ShowWindowAsync(window, SW_SHOW);
                        SetForegroundWindow(window);
                    } else {
                        let event = OpenEventW(EVENT_MODIFY_STATE, 0, open_event_name().as_ptr());
                        if !event.is_null() {
                            SetEvent(event);
                            CloseHandle(event);
                        }
                    }
                }
                None
            } else {
                let activation = CreateEventW(std::ptr::null(), 0, 0, open_event_name().as_ptr());
                if activation.is_null() {
                    CloseHandle(mutex);
                    return None;
                }
                Some(Self { mutex, activation })
            }
        }
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.activation);
            CloseHandle(self.mutex);
        }
    }
}
