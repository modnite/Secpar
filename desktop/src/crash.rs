//! Crash reports. When the app goes down (a Rust panic, or a native fault such as an access
//! violation, a divide by zero or SIGSEGV, in our code or a library's), a few lines saying where go
//! to `crash.log` beside `connect.log`. On the next launch that file is sent with the logs, the way
//! Send logs sends them, and the person sees the usual banner and system notice.
//!
//! The native handlers run inside a broken process: they only format into a fixed buffer and
//! write it with one system call, with no allocation and no locks.
use std::path::PathBuf;
use std::sync::Mutex;

/// Written by the handlers while the app runs.
const CURRENT: &str = "crash.log";
/// A crash from an earlier run, waiting to be sent.
const PENDING: &str = "crash.last.log";

/// What the banner says once a crash from the last run has been reported.
static NOTE: Mutex<Option<String>> = Mutex::new(None);

fn dir() -> Option<PathBuf> {
    secpar_client::connlog::state_dir().map(|d| d.join("logs"))
}

/// The crash report waiting to be sent, if there is one.
pub(crate) fn pending() -> Option<(PathBuf, String)> {
    let path = dir()?.join(PENDING);
    let text = std::fs::read_to_string(&path).ok().filter(|t| !t.trim().is_empty())?;
    Some((path, text))
}

/// The banner line, once: taken by the window that shows it.
pub(crate) fn take_note() -> Option<String> {
    NOTE.lock().ok()?.take()
}

/// Call once, early, in the app's own process (not the hosting service or server). Moves the last
/// run's crash aside to be sent, then catches this run's.
pub fn install() {
    let Some(dir) = dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let current = dir.join(CURRENT);
    if let Ok(text) = std::fs::read_to_string(&current) {
        if !text.trim().is_empty() {
            use std::io::Write;
            if let Ok(mut pending) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(PENDING)) {
                let _ = pending.write_all(text.as_bytes());
            }
        }
        let _ = std::fs::remove_file(&current);
    }
    panic_hook(current.clone());
    native::install(&current);
}

/// Sends the last run's crash in the background, with the logs, and tells the person.
pub fn report_previous(ctx: eframe::egui::Context) {
    if pending().is_none() {
        return;
    }
    std::thread::Builder::new()
        .name("secpar-crash-report".into())
        .spawn(move || {
            // Let the app start and its log settle before reading it.
            std::thread::sleep(std::time::Duration::from_secs(3));
            if crate::logs::send().is_ok() {
                let text = "Secpar closed unexpectedly last time. A crash report was sent to the developer.";
                crate::notice("Secpar", text);
                if let Ok(mut note) = NOTE.lock() {
                    *note = Some(text.into());
                }
                ctx.request_repaint();
            }
            // Not signed in or offline: the report stays and goes with the next launch or Send logs.
        })
        .ok();
}

/// After the logs went out with the pending crash in them.
pub(crate) fn sent() {
    if let Some((path, _)) = pending() {
        let _ = std::fs::remove_file(path);
    }
}

fn header() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!(
        "Secpar {} ({} {}) crashed at {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        secpar_client::connlog::timestamp(now)
    )
}

/// Release builds abort on a panic, so the hook writes the report before the abort.
fn panic_hook(path: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let report = format!(
            "{}panic in thread '{}': {info}\nbacktrace:\n{}\n\n",
            header(),
            thread.name().unwrap_or("unnamed"),
            std::backtrace::Backtrace::force_capture()
        );
        {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                let _ = file.write_all(report.as_bytes());
            }
        }
        secpar_client::connlog::note("crash", "client", &format!("panic: {info}"), 0);
        secpar_client::connlog::flush();
        previous(info);
    }));
}

/// A fixed buffer that `write!` formats into without allocating.
struct Buf {
    bytes: [u8; 4096],
    len: usize,
}

impl Buf {
    const fn new() -> Self {
        Buf { bytes: [0; 4096], len: 0 }
    }
}

impl std::fmt::Write for Buf {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = self.bytes.len() - self.len;
        let n = s.len().min(room);
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// The start of every native report, filled in at install (with the version) so the handler
/// only copies it.
fn native_header() -> String {
    format!("Secpar {} ({} {}) crashed (native fault)\n", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(windows)]
mod native {
    use super::Buf;
    use std::fmt::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, HMODULE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, OPEN_ALWAYS};
    use windows_sys::Win32::System::Diagnostics::Debug::{RtlCaptureStackBackTrace, SetUnhandledExceptionFilter, EXCEPTION_POINTERS, LPTOP_LEVEL_EXCEPTION_FILTER};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId};

    static PATH: OnceLock<Vec<u16>> = OnceLock::new();
    static HEADER: OnceLock<String> = OnceLock::new();
    static PREVIOUS: OnceLock<LPTOP_LEVEL_EXCEPTION_FILTER> = OnceLock::new();
    static BUSY: AtomicBool = AtomicBool::new(false);
    static mut BUF: Buf = Buf::new();

    pub fn install(path: &std::path::Path) {
        let _ = PATH.set(path.as_os_str().encode_wide().chain(Some(0)).collect());
        let _ = HEADER.set(super::native_header());
        // SAFETY: the filter is a plain function that lives as long as the process.
        let previous = unsafe { SetUnhandledExceptionFilter(Some(filter)) };
        let _ = PREVIOUS.set(previous);
    }

    /// `module+0xoffset` for a code address, with the module's file name only.
    unsafe fn place(buf: &mut Buf, address: usize) {
        let mut module: HMODULE = std::ptr::null_mut();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        if GetModuleHandleExW(flags, address as *const u16, &mut module) == 0 || module.is_null() {
            let _ = write!(buf, "0x{address:x}");
            return;
        }
        let mut name = [0u16; 260];
        let len = GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) as usize;
        let name = &name[..len.min(name.len())];
        let start = name.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).map_or(0, |i| i + 1);
        for c in char::decode_utf16(name[start..].iter().copied()) {
            let _ = buf.write_char(c.unwrap_or('?'));
        }
        let _ = write!(buf, "+0x{:x}", address - module as usize);
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // One report: a fault inside the report itself must not loop.
        if !BUSY.swap(true, Ordering::SeqCst) {
            let buf = &mut *std::ptr::addr_of_mut!(BUF);
            buf.len = 0;
            let _ = buf.write_str(HEADER.get().map_or("Secpar crashed (native fault)\n", |h| h.as_str()));
            let _ = write!(buf, "thread id {}", GetCurrentThreadId());
            thread_name(buf);
            let _ = buf.write_str("\n");
            if let Some(record) = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
                let _ = write!(buf, "exception 0x{:08X} at ", record.ExceptionCode as u32);
                place(buf, record.ExceptionAddress as usize);
                if record.NumberParameters >= 2 && record.ExceptionCode as u32 == 0xC000_0005 {
                    let what = match record.ExceptionInformation[0] { 0 => "reading", 1 => "writing", _ => "executing" };
                    let _ = write!(buf, " ({what} 0x{:x})", record.ExceptionInformation[1]);
                }
                let _ = buf.write_str("\n");
            }
            let _ = buf.write_str("stack:\n");
            let mut frames = [std::ptr::null_mut(); 48];
            let n = RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) as usize;
            for &frame in &frames[..n] {
                let _ = buf.write_str("  ");
                place(buf, frame as usize);
                let _ = buf.write_str("\n");
            }
            let _ = buf.write_str("\n");
            if let Some(path) = PATH.get() {
                let file = CreateFileW(path.as_ptr(), FILE_APPEND_DATA, FILE_SHARE_READ, std::ptr::null(), OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut());
                if file != INVALID_HANDLE_VALUE {
                    let mut written = 0;
                    // Appends: FILE_APPEND_DATA without FILE_WRITE_DATA writes at the end.
                    WriteFile(file, buf.bytes.as_ptr(), buf.len as u32, &mut written, std::ptr::null_mut());
                    CloseHandle(file);
                }
            }
        }
        match PREVIOUS.get().copied().flatten() {
            Some(previous) => previous(info),
            // Windows' own crash handling (Windows Error Reporting, the event log) still runs.
            None => 0,
        }
    }

    /// The thread's name (Rust names its threads through SetThreadDescription).
    unsafe fn thread_name(buf: &mut Buf) {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::System::Threading::GetThreadDescription;
        let mut name: windows_sys::core::PWSTR = std::ptr::null_mut();
        if GetThreadDescription(GetCurrentThread(), &mut name) >= 0 && !name.is_null() {
            let mut len = 0;
            while len < 64 && *name.add(len) != 0 {
                len += 1;
            }
            if len > 0 {
                let _ = buf.write_str(" '");
                for c in char::decode_utf16(std::slice::from_raw_parts(name, len).iter().copied()) {
                    let _ = buf.write_char(c.unwrap_or('?'));
                }
                let _ = buf.write_str("'");
            }
            LocalFree(name.cast());
        }
    }
}

#[cfg(unix)]
mod native {
    use super::Buf;
    use std::ffi::CString;
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;

    const SIGNALS: [libc::c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGFPE, libc::SIGILL, libc::SIGABRT];
    static PATH: OnceLock<CString> = OnceLock::new();
    static HEADER: OnceLock<String> = OnceLock::new();
    /// Where the app's own code starts in memory, so a report's addresses can be read later.
    static BASE: OnceLock<usize> = OnceLock::new();
    static mut PREVIOUS: [std::mem::MaybeUninit<libc::sigaction>; 5] = [std::mem::MaybeUninit::uninit(); 5];
    static BUSY: AtomicBool = AtomicBool::new(false);
    static mut BUF: Buf = Buf::new();

    pub fn install(path: &std::path::Path) {
        let Ok(c) = CString::new(path.as_os_str().as_bytes()) else { return };
        let _ = PATH.set(c);
        let _ = HEADER.set(super::native_header());
        // SAFETY: dladdr reads loader tables for an address in this binary.
        unsafe {
            let mut info: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(install as *const libc::c_void, &mut info) != 0 {
                let _ = BASE.set(info.dli_fbase as usize);
            }
        }
        for (i, &signal) in SIGNALS.iter().enumerate() {
            // SAFETY: the handler only formats into a static buffer and calls async-signal-safe
            // functions; the previous action is kept and restored before returning.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = handler as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                let previous = &mut *std::ptr::addr_of_mut!(PREVIOUS[i]);
                libc::sigaction(signal, &action, previous.as_mut_ptr());
            }
        }
    }

    unsafe extern "C" fn handler(signal: libc::c_int, info: *mut libc::siginfo_t, _context: *mut libc::c_void) {
        if !BUSY.swap(true, Ordering::SeqCst) {
            let buf = &mut *std::ptr::addr_of_mut!(BUF);
            buf.len = 0;
            let _ = buf.write_str(HEADER.get().map_or("Secpar crashed (native fault)\n", |h| h.as_str()));
            let name = match signal {
                libc::SIGSEGV => "SIGSEGV",
                libc::SIGBUS => "SIGBUS",
                libc::SIGFPE => "SIGFPE",
                libc::SIGILL => "SIGILL",
                libc::SIGABRT => "SIGABRT",
                _ => "signal",
            };
            let _ = write!(buf, "{name} ({signal})");
            if !info.is_null() && signal != libc::SIGABRT {
                #[cfg(target_os = "linux")]
                let address = (*info).si_addr() as usize;
                #[cfg(not(target_os = "linux"))]
                let address = (*info).si_addr as usize;
                let _ = write!(buf, " at address 0x{address:x}");
            }
            let mut thread = [0 as libc::c_char; 32];
            if libc::pthread_getname_np(libc::pthread_self(), thread.as_mut_ptr(), thread.len()) == 0 {
                let bytes = std::ffi::CStr::from_ptr(thread.as_ptr()).to_bytes();
                let _ = buf.write_str(" in thread '");
                let _ = buf.write_str(std::str::from_utf8(bytes).unwrap_or("?"));
                let _ = buf.write_str("'");
            }
            if let Some(base) = BASE.get() {
                let _ = write!(buf, "\napp loaded at 0x{base:x}");
            }
            let _ = buf.write_str("\n\n");
            if let Some(path) = PATH.get() {
                let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND | libc::O_CLOEXEC, 0o600);
                if fd >= 0 {
                    libc::write(fd, buf.bytes.as_ptr().cast(), buf.len);
                    libc::close(fd);
                }
            }
        }
        // Hand the signal back to whoever had it (Rust's stack overflow check, or the default,
        // which ends the process): the faulting instruction runs again and gets there.
        if let Some(i) = SIGNALS.iter().position(|&s| s == signal) {
            let previous = &*std::ptr::addr_of!(PREVIOUS[i]);
            libc::sigaction(signal, previous.as_ptr(), std::ptr::null_mut());
        }
        if signal == libc::SIGABRT {
            libc::raise(signal);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    #[test]
    fn the_fixed_buffer_cuts_long_text_instead_of_growing() {
        let mut buf = super::Buf::new();
        for _ in 0..1000 {
            let _ = write!(buf, "frame 0x{:x}\n", 0xdead_beef_u64);
        }
        assert_eq!(buf.len, buf.bytes.len());
    }

    /// A native fault in a child process leaves a report naming the fault and the thread.
    #[test]
    fn a_native_fault_is_written_down() {
        if let Ok(path) = std::env::var("SECPAR_CRASH_TEST_FILE") {
            super::native::install(std::path::Path::new(&path));
            std::thread::Builder::new()
                .name("secpar-cam".into())
                .spawn(|| unsafe {
                    // A null write: the same kind of fault as a bad pointer in a C library.
                    std::ptr::write_volatile(std::ptr::null_mut::<u32>(), 1);
                })
                .unwrap()
                .join()
                .ok();
            return;
        }
        let dir = std::env::temp_dir().join(format!("secpar-crash-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("crash.log");
        let _ = std::fs::remove_file(&file);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash::tests::a_native_fault_is_written_down", "--nocapture", "--test-threads=1"])
            .env("SECPAR_CRASH_TEST_FILE", &file)
            .status()
            .unwrap();
        assert!(!status.success(), "the child should have crashed");
        let report = std::fs::read_to_string(&file).expect("a crash report");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(report.contains("crashed (native fault)"), "{report}");
        assert!(report.contains("secpar-cam"), "{report}");
        #[cfg(windows)]
        assert!(report.contains("exception 0xC0000005"), "{report}");
        #[cfg(unix)]
        assert!(report.contains("SIGSEGV") || report.contains("SIGBUS"), "{report}");
    }
}
