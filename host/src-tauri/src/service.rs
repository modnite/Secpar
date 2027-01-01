//! `--service`: the "Secpar" Windows service (SYSTEM, session 0, starts at boot).
//! It keeps one `--server` running as SYSTEM in the console session — at the sign-in screen too —
//! and installs signed updates.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::{w, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};

const NAME: windows::core::PCWSTR = w!("Secpar");
static STOP: AtomicBool = AtomicBool::new(false);
/// Set when Windows asks the service to stop or the console session changes: [supervise] sleeps on it.
static WAKE: std::sync::OnceLock<Wake> = std::sync::OnceLock::new();
static mut STATUS: SERVICE_STATUS_HANDLE = SERVICE_STATUS_HANDLE(std::ptr::null_mut());

/// How long the loop sleeps when all is well. Events wake it; this is only for one that got lost.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// The wait before trying again when there is no server yet, and the least time between two starts.
const RETRY_AFTER: Duration = Duration::from_secs(2);

/// An auto-reset event.
struct Wake(HANDLE);
// SAFETY: an event handle may be used from any thread, and this one is never closed.
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}

fn wake() -> Option<HANDLE> {
    if let Some(w) = WAKE.get() {
        return Some(w.0);
    }
    // SAFETY: an unnamed event with default security.
    let event = unsafe { CreateEventW(None, false, false, None) }.ok()?;
    Some(WAKE.get_or_init(|| Wake(event)).0)
}

fn wake_up() {
    if let Some(event) = wake() {
        // SAFETY: a live event handle.
        let _ = unsafe { SetEvent(event) };
    }
}

/// Sleeps until [wake_up], until `server` ends, or for `limit`.
fn sleep(server: Option<HANDLE>, limit: Duration) {
    let handles: Vec<HANDLE> = wake().into_iter().chain(server).collect();
    if handles.is_empty() {
        return std::thread::sleep(limit.min(RETRY_AFTER));
    }
    let ms = u32::try_from(limit.as_millis()).unwrap_or(INFINITE - 1);
    // SAFETY: live handles; the server's outlives this call.
    if unsafe { WaitForMultipleObjects(&handles, false, ms) }.0 == u32::MAX {
        std::thread::sleep(limit.min(RETRY_AFTER));
    }
}

const UPDATE_EVERY: Duration = Duration::from_secs(6 * 3600);
const FIRST_UPDATE_AFTER: Duration = Duration::from_secs(120);

fn set(state: SERVICE_STATUS_CURRENT_STATE) {
    let s = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE } else { 0 },
        dwWaitHint: 5000,
        ..Default::default()
    };
    // SAFETY: STATUS is written once in `main` before any call here.
    unsafe {
        let _ = SetServiceStatus(*std::ptr::addr_of!(STATUS), &s);
    }
}

unsafe extern "system" fn handler(ctl: u32, _: u32, _: *mut core::ffi::c_void, _: *mut core::ffi::c_void) -> u32 {
    if ctl == SERVICE_CONTROL_STOP || ctl == SERVICE_CONTROL_SHUTDOWN {
        STOP.store(true, Ordering::SeqCst);
        set(SERVICE_STOP_PENDING);
        wake_up();
    } else if ctl == SERVICE_CONTROL_SESSIONCHANGE {
        wake_up();
    }
    0
}

unsafe extern "system" fn main(_: u32, _: *mut PWSTR) {
    // SAFETY: registration with a 'static handler; STATUS is only written here.
    unsafe {
        match RegisterServiceCtrlHandlerExW(NAME, Some(handler), None) {
            Ok(h) => STATUS = h,
            Err(_) => return,
        }
    }
    // Made before Windows may send a stop, so that one can't be missed.
    let _ = wake();
    set(SERVICE_RUNNING);
    supervise();
    set(SERVICE_STOPPED);
}

/// Runs as a service; when started by hand (not by the SCM) it supervises in the foreground.
pub fn run() {
    let mut name: Vec<u16> = "Secpar".encode_utf16().chain([0]).collect();
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(main) },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: the table and its name outlive the dispatcher, which returns when the service stops.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }.is_err() {
        supervise();
    }
}

/// The argument that starts this program as [stop_later]'s helper.
pub const CONTROL_ARG: &str = "--service-control";

/// Stops the service (and with it the server) a second from now, then starts it again if `restart`.
/// The helper is this program again ([control_from_args]): the server's job lets it break away,
/// so it outlives the service it is stopping. It used to be cmd.exe with `ping` and `net`, a
/// pattern antivirus heuristics expect from malware.
pub fn stop_later(restart: bool) {
    use std::os::windows::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else { return };
    let action = if restart { "restart" } else { "stop" };
    let _ = std::process::Command::new(exe).args([CONTROL_ARG, action]).creation_flags(0x0800_0000).spawn(); // no console window
}

/// `--service-control stop|restart`, from [stop_later]: does it and returns true. False (nothing
/// done) when this program was started for something else.
pub fn control_from_args() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(CONTROL_ARG) {
        return false;
    }
    let restart = args.next().as_deref() == Some("restart");
    // A second for the window's reply to get out first.
    std::thread::sleep(Duration::from_secs(1));
    use windows::core::PCWSTR;
    // SAFETY: handles are opened, used and closed in this block.
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else { return true };
        if let Ok(svc) = OpenServiceW(scm, NAME, SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS) {
            let mut st = SERVICE_STATUS::default();
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
            if restart {
                let until = Instant::now() + Duration::from_secs(60);
                while Instant::now() < until && QueryServiceStatus(svc, &mut st).is_ok() && st.dwCurrentState != SERVICE_STOPPED {
                    std::thread::sleep(Duration::from_millis(250));
                }
                let _ = StartServiceW(svc, None);
            }
            let _ = CloseServiceHandle(svc);
        }
        let _ = CloseServiceHandle(scm);
    }
    true
}

/// Starts the service when it is stopped (the installer lets signed-in users start and stop it).
pub fn ensure_running() -> bool {
    use windows::core::PCWSTR;
    // SAFETY: handles are opened, used and closed in this call.
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else { return false };
        let svc = OpenServiceW(scm, NAME, SERVICE_START | SERVICE_QUERY_STATUS);
        let ok = match &svc {
            Ok(s) => {
                let mut st = SERVICE_STATUS::default();
                (QueryServiceStatus(*s, &mut st).is_ok() && st.dwCurrentState != SERVICE_STOPPED) || StartServiceW(*s, None).is_ok()
            }
            Err(_) => false,
        };
        if let Ok(s) = svc {
            let _ = CloseServiceHandle(s);
        }
        let _ = CloseServiceHandle(scm);
        ok
    }
}

fn supervise() {
    use crate::win::session;
    // reqwest is built without a rustls provider: without this the update check panics (and aborts)
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    lock_down(&crate::data_dir());
    crate::log::line("service: started");
    // Before the worker starts: the NVIDIA driver reads profiles when it loads into a process.
    crate::log::line(&crate::win::nvprefs::apply());
    let job = kill_on_close_job();
    let mut server: Option<(session::Child, u32)> = None;
    let mut next_update = Instant::now() + FIRST_UPDATE_AFTER;
    let mut tried: Option<Instant> = None;
    while !STOP.load(Ordering::SeqCst) {
        let mut settled = false;
        if let Some(s) = session::console() {
            let stale = server.as_ref().is_none_or(|(c, sess)| !c.alive() || *sess != s);
            let due = tried.is_none_or(|t| t.elapsed() >= RETRY_AFTER);
            if stale && due {
                tried = Some(Instant::now());
                if let Some((c, _)) = server.take() {
                    c.kill();
                }
                server = session::system_token_for(s).and_then(|t| session::spawn(*t, "secpar-host-worker.exe", "--server", false)).map(|c| (c, s));
                if let (Some(j), Some((c, _))) = (&job, &server) {
                    c.join(j);
                }
                crate::log::line(&format!("service: server in session {s}: {}", if server.is_some() { "started" } else { "FAILED" }));
            }
            settled = server.as_ref().is_some_and(|(c, sess)| c.alive() && *sess == s);
        }
        let unified = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.join("secpar-desktop.exe"))).is_some_and(|p| p.is_file());
        if !unified && Instant::now() >= next_update {
            next_update = Instant::now() + UPDATE_EVERY;
            std::thread::spawn(|| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
                match rt.block_on(crate::update::check_and_install(&crate::data_dir())) {
                    Ok(Some(v)) => crate::log::line(&format!("update: installing {v}")),
                    Ok(None) => {}
                    Err(e) => crate::log::line(&format!("update: {e}")),
                }
            });
        }
        // A dead server's handle would end the wait at once, so it is left out until the next try.
        if settled {
            sleep(server.as_ref().map(|(c, _)| c.handle()), CHECK_EVERY);
        } else {
            sleep(None, RETRY_AFTER);
        }
    }
    if let Some((c, _)) = server {
        c.kill();
    }
    // Quit, an update or uninstalling stops the service: no virtual display stays behind.
    crate::win::vdd::clear();
    crate::log::line("service: stopped");
}

/// A job that ends the server when this process ends, crash included: an orphaned server keeps the
/// port, and every server started after it fails. Its own children (the tray) are left out of it.
fn kill_on_close_job() -> Option<windows::core::Owned<windows::Win32::Foundation::HANDLE>> {
    use windows::Win32::System::JobObjects::*;
    // SAFETY: a fresh job handle and a correctly sized limits struct.
    unsafe {
        let job = windows::core::Owned::new(CreateJobObjectW(None, None).ok()?);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        SetInformationJobObject(*job, JobObjectExtendedLimitInformation, (&raw const info).cast(), size).ok()?;
        Some(job)
    }
}

/// Ends a program this one started together with it, crash included.
pub fn hold(child: &tokio::process::Child) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::AssignProcessToJobObject;
    struct Job(windows::core::Owned<HANDLE>);
    // SAFETY: a job handle may be used from any thread; this one is never closed.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}
    static JOB: std::sync::OnceLock<Option<Job>> = std::sync::OnceLock::new();
    if let (Some(job), Some(process)) = (JOB.get_or_init(|| kill_on_close_job().map(Job)), child.raw_handle()) {
        // SAFETY: both handles are open.
        let _ = unsafe { AssignProcessToJobObject(*job.0, HANDLE(process)) };
    }
}

/// The data folder holds device tokens and keys: SYSTEM and Administrators only, nothing inherited.
fn lock_down(dir: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::fs::create_dir_all(dir);
    let icacls = |args: &[&std::ffi::OsStr]| {
        let _ = std::process::Command::new("icacls.exe").args(args).creation_flags(0x0800_0000).status(); // no console window
    };
    // the folder: only these two, inherited by everything inside…
    icacls(&[dir.as_os_str(), "/inheritance:r".as_ref(), "/grant:r".as_ref(), "*S-1-5-18:(OI)(CI)F".as_ref(), "*S-1-5-32-544:(OI)(CI)F".as_ref(), "/Q".as_ref()]);
    // …and the files take exactly that (older ones may carry the user's permissions)
    icacls(&[dir.join("*").as_os_str(), "/reset".as_ref(), "/T".as_ref(), "/C".as_ref(), "/Q".as_ref()]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The only test that touches the shared event, so the order is fixed.
    #[test]
    fn the_loop_wakes_for_an_event_and_for_a_server_that_ends() {
        let timed = |server, ms| {
            let began = Instant::now();
            sleep(server, Duration::from_millis(ms));
            began.elapsed()
        };
        assert!(timed(None, 200) >= Duration::from_millis(150), "nothing happened, so it waits");
        // A stop that arrives before the loop sleeps isn't lost, and counts once.
        wake_up();
        assert!(timed(None, 5_000) < Duration::from_secs(1));
        assert!(timed(None, 200) >= Duration::from_millis(150));
        use std::os::windows::io::AsRawHandle;
        let mut child = std::process::Command::new("cmd.exe").args(["/c", "exit"]).spawn().unwrap();
        assert!(timed(Some(HANDLE(child.as_raw_handle())), 10_000) < Duration::from_secs(5));
        child.wait().unwrap();
    }
}
