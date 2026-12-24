//! How far Setup is, passed from the half that runs as administrator to the window, which doesn't.
//! It goes one way, through a small block of named memory the window makes: the administrator half
//! only writes to it and never reads anything back.
use crate::install::wide;
use std::sync::atomic::{AtomicU32, Ordering::*};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Memory::*;

const PREFIX: &str = r"Local\SecparSetup-";
const TEXT: usize = 1000;
/// The window's user, administrators and SYSTEM (another account may approve the prompt).
const ACCESS: &str = "D:(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)";

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u32)]
pub enum Stage {
    Ready = 1,
    Files,
    Defender,
    Restart,
    Restore,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Ready => "Getting ready",
            Stage::Files => "Writing files",
            Stage::Defender => "Checking with Defender",
            Stage::Restart => "Restarting Secpar",
            Stage::Restore => "Restoring the previous version",
        }
    }

    fn from(value: u32) -> Option<Self> {
        [Stage::Ready, Stage::Files, Stage::Defender, Stage::Restart, Stage::Restore].into_iter().find(|s| *s as u32 == value)
    }
}

#[repr(C)]
struct Block {
    stage: AtomicU32,
    /// f32 bits, 0 to 1.
    done: AtomicU32,
    /// Bytes of `text` in use; set after the text itself.
    len: AtomicU32,
    text: [u8; TEXT],
}

pub struct Report {
    name: String,
    handle: HANDLE,
    block: *mut Block,
}
// The block is plain memory; the counters are atomic and the text is written once, before `len`.
unsafe impl Send for Report {}
unsafe impl Sync for Report {}

impl Report {
    /// The window's side.
    pub fn create() -> Option<Self> {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let name = format!("{PREFIX}{}-{nonce:x}", std::process::id());
        unsafe {
            let mut descriptor = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(ACCESS).as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) == 0 {
                return None;
            }
            let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
            let handle = CreateFileMappingW(INVALID_HANDLE_VALUE, &attributes, PAGE_READWRITE, 0, size_of::<Block>() as u32, wide(&name).as_ptr());
            LocalFree(descriptor);
            Self::map(name, handle, FILE_MAP_READ)
        }
    }

    /// The administrator half's side.
    pub fn open(name: &str) -> Option<Self> {
        if !name.starts_with(PREFIX) {
            return None;
        }
        unsafe { Self::map(name.into(), OpenFileMappingW(FILE_MAP_WRITE, 0, wide(name).as_ptr()), FILE_MAP_WRITE) }
    }

    unsafe fn map(name: String, handle: HANDLE, access: u32) -> Option<Self> {
        if handle.is_null() {
            return None;
        }
        let block = unsafe { MapViewOfFile(handle, access, 0, 0, size_of::<Block>()) }.Value.cast::<Block>();
        if block.is_null() {
            unsafe { CloseHandle(handle) };
            return None;
        }
        Some(Self { name, handle, block })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn progress(&self, stage: Stage, done: f32) {
        let block = unsafe { &*self.block };
        block.done.store(done.clamp(0., 1.).to_bits(), Relaxed);
        block.stage.store(stage as u32, Release);
    }

    /// Why it stopped. Said once, at the end.
    pub fn failed(&self, message: &str) {
        let mut len = message.len().min(TEXT);
        while !message.is_char_boundary(len) {
            len -= 1;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(message.as_ptr(), (&raw mut (*self.block).text).cast::<u8>(), len);
            (*self.block).len.store(len as u32, Release);
        }
    }

    /// The stage and how far it is; None until the administrator half has started.
    pub fn read(&self) -> Option<(Stage, f32)> {
        let block = unsafe { &*self.block };
        let stage = Stage::from(block.stage.load(Acquire))?;
        let done = f32::from_bits(block.done.load(Relaxed));
        done.is_finite().then_some((stage, done.clamp(0., 1.)))
    }

    pub fn message(&self) -> Option<String> {
        unsafe {
            let len = ((*self.block).len.load(Acquire) as usize).min(TEXT);
            let mut text = vec![0u8; len];
            std::ptr::copy_nonoverlapping((&raw const (*self.block).text).cast::<u8>(), text.as_mut_ptr(), len);
            (len > 0).then(|| String::from_utf8_lossy(&text).into_owned())
        }
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.block.cast() });
            CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_sees_what_the_other_half_writes() {
        let window = Report::create().unwrap();
        assert_eq!(window.read(), None);
        assert_eq!(window.message(), None);
        let worker = Report::open(window.name()).unwrap();
        worker.progress(Stage::Files, 0.5);
        assert_eq!(window.read(), Some((Stage::Files, 0.5)));
        worker.progress(Stage::Restart, 7.);
        assert_eq!(window.read(), Some((Stage::Restart, 1.)));
        let long = "é".repeat(TEXT);
        worker.failed(&long);
        assert_eq!(window.message().unwrap(), "é".repeat(TEXT / 2));
        assert!(Report::open("Local\\SomethingElse").is_none());
    }
}
