//! Keeps Microsoft Defender from rescanning Secpar's folder on every install, update and start.
//!
//! Setup already runs as administrator, so it adds an exclusion for the install folder only, once,
//! through Defender's own management interface (WMI class MSFT_MpPreference, the one
//! Add-MpPreference calls). No PowerShell: an unsigned program starting a hidden PowerShell is
//! one of the patterns Defender's heuristics flag.
//!
//! When the exclusion is in place a flag is written, so later installs and updates skip this step,
//! and the uninstaller removes the exclusion only when Setup added it. Tamper Protection, a group
//! policy or another antivirus can refuse it; Setup then carries on without it.
use crate::install::reg;
use std::path::Path;
use std::time::Duration;

/// The flag in the installing user's registry.
const USER_KEY: &str = r"Software\Secpar";
const USER_FLAG: &str = "DefenderExcluded";
const USER_PATH: &str = "DefenderExclusionPath";
/// The same, machine-wide: the updater runs Setup as SYSTEM, whose HKCU is not the user's.
pub const MACHINE_KEY: &str = r"Software\modnite\Secpar";
const MACHINE_PATH: &str = "DefenderExclusion";

const NAMESPACE: &str = r"ROOT\Microsoft\Windows\Defender";
const CLASS: &str = "MSFT_MpPreference";
/// Defender's WMI provider can stall when the service is starting or switched off.
const WAIT: Duration = Duration::from_secs(30);

fn same(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('\\').eq_ignore_ascii_case(b.trim().trim_end_matches('\\'))
}

/// Whether Setup has already put the exclusion on `folder` (from the flags, no Defender call).
pub fn flagged(folder: &Path) -> bool {
    let folder = folder.to_string_lossy();
    let user = reg::read_dword(reg::USER, USER_KEY, USER_FLAG) == Some(1)
        && reg::read(reg::USER, USER_KEY, USER_PATH).is_some_and(|p| same(&p, &folder));
    let machine = reg::read(reg::MACHINE, MACHINE_KEY, MACHINE_PATH).is_some_and(|p| same(&p, &folder));
    user || machine
}

/// The folder Setup excluded, if the flags say it did.
pub fn flagged_folder() -> Option<String> {
    reg::read(reg::MACHINE, MACHINE_KEY, MACHINE_PATH).or_else(|| {
        (reg::read_dword(reg::USER, USER_KEY, USER_FLAG) == Some(1)).then(|| reg::read(reg::USER, USER_KEY, USER_PATH)).flatten()
    })
}

fn write_flags(folder: &str) {
    let _ = reg::write_dword(reg::USER, USER_KEY, USER_FLAG, 1);
    let _ = reg::write(reg::USER, USER_KEY, USER_PATH, folder);
    let _ = reg::write(reg::MACHINE, MACHINE_KEY, MACHINE_PATH, folder);
}

pub fn clear_flags() {
    reg::delete_value(reg::USER, USER_KEY, USER_FLAG);
    reg::delete_value(reg::USER, USER_KEY, USER_PATH);
    reg::delete_value(reg::MACHINE, MACHINE_KEY, MACHINE_PATH);
}

/// Adds the exclusion for `folder` and checks Defender now lists it. Ok(true): in place and
/// flagged. Ok(false) or Err: refused (Tamper Protection, policy, Defender off); carry on.
pub fn exclude(folder: &Path) -> Result<bool, String> {
    let folder = folder.to_string_lossy().trim_end_matches('\\').to_string();
    let path = folder.clone();
    let listed = on_thread(move || {
        call("Add", &path)?;
        Ok(wmi::exclusions()?.iter().any(|p| same(p, &path)))
    })?;
    if listed {
        write_flags(&folder);
    }
    Ok(listed)
}

/// Removes the exclusion Setup added, then its flags.
pub fn remove(folder: &str) -> Result<(), String> {
    let path = folder.trim_end_matches('\\').to_string();
    let result = on_thread(move || call("Remove", &path));
    clear_flags();
    result
}

fn call(method: &'static str, path: &str) -> Result<(), String> {
    wmi::call(method, path)
}

/// COM on a thread of its own (free-threaded, apart from the window's), with a time limit.
fn on_thread<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(wmi::with_com(work));
    });
    receive.recv_timeout(WAIT).unwrap_or_else(|_| Err("Defender didn't answer".into()))
}

mod wmi {
    use super::{CLASS, NAMESPACE};
    use windows::core::{BSTR, HSTRING, PCWSTR};
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Ole::*;
    use windows::Win32::System::Variant::*;
    use windows::Win32::System::Wmi::*;

    pub fn with_com<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_MULTITHREADED);
            // Fails harmlessly when this process set it already.
            let _ = CoInitializeSecurity(None, -1, None, None, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE, None);
            let result = work();
            if init.is_ok() {
                CoUninitialize();
            }
            result
        }
    }

    fn connect() -> windows::core::Result<IWbemServices> {
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let services = locator.ConnectServer(&BSTR::from(NAMESPACE), &BSTR::new(), &BSTR::new(), &BSTR::new(), 0, &BSTR::new(), None)?;
            CoSetProxyBlanket(&services, 10 /* RPC_C_AUTHN_WINNT */, 0 /* RPC_C_AUTHZ_NONE */, PCWSTR::null(), RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)?;
            Ok(services)
        }
    }

    /// MSFT_MpPreference.Add or .Remove with ExclusionPath = [path].
    pub fn call(method: &str, path: &str) -> Result<(), String> {
        let describe = |e: windows::core::Error| format!("{method}: {:#010x}", e.code().0);
        unsafe {
            let services = connect().map_err(describe)?;
            let mut class = None;
            services.GetObject(&BSTR::from(CLASS), WBEM_FLAG_RETURN_WBEM_COMPLETE, None, Some(&mut class), None).map_err(describe)?;
            let class = class.ok_or("no class")?;
            let mut signature = None;
            class.GetMethod(&HSTRING::from(method), 0, &mut signature, std::ptr::null_mut()).map_err(describe)?;
            let params = signature.ok_or("no method")?.SpawnInstance(0).map_err(describe)?;
            let mut value = string_array(path)?;
            let put = params.Put(&HSTRING::from("ExclusionPath"), 0, &value, 0);
            let _ = VariantClear(&mut value);
            put.map_err(describe)?;
            let mut out = None;
            services
                .ExecMethod(&BSTR::from(CLASS), &BSTR::from(method), WBEM_FLAG_RETURN_WBEM_COMPLETE, None, &params, Some(&mut out), None)
                .map_err(describe)?;
            // ReturnValue is 0 on success; Defender reports refusals as a failed call above.
            if let Some(out) = out {
                let mut code = VARIANT::default();
                if out.Get(&HSTRING::from("ReturnValue"), 0, &mut code, None, None).is_ok() {
                    let inner = &code.Anonymous.Anonymous;
                    let value = if inner.vt == VT_I4 || inner.vt == VT_UI4 { inner.Anonymous.lVal } else { 0 };
                    let _ = VariantClear(&mut code);
                    if value != 0 {
                        return Err(format!("{method}: returned {value:#x}"));
                    }
                }
            }
            Ok(())
        }
    }

    /// Defender's ExclusionPath list as it stands (administrators can read it).
    pub fn exclusions() -> Result<Vec<String>, String> {
        let describe = |e: windows::core::Error| format!("read: {:#010x}", e.code().0);
        let mut paths = Vec::new();
        unsafe {
            let services = connect().map_err(describe)?;
            let rows = services
                .ExecQuery(&BSTR::from("WQL"), &BSTR::from(format!("SELECT ExclusionPath FROM {CLASS}")), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)
                .map_err(describe)?;
            loop {
                let mut row = [None];
                let mut returned = 0;
                let _ = rows.Next(WBEM_INFINITE, &mut row, &mut returned);
                let Some(row) = row[0].take().filter(|_| returned == 1) else { break };
                let mut value = VARIANT::default();
                if row.Get(&HSTRING::from("ExclusionPath"), 0, &mut value, None, None).is_err() {
                    continue;
                }
                let inner = &value.Anonymous.Anonymous;
                if inner.vt == VARENUM(VT_ARRAY.0 | VT_BSTR.0) && !inner.Anonymous.parray.is_null() {
                    let array = inner.Anonymous.parray;
                    let low = SafeArrayGetLBound(array, 1).unwrap_or(0);
                    let high = SafeArrayGetUBound(array, 1).unwrap_or(-1);
                    for index in low..=high {
                        let mut item = BSTR::new();
                        if SafeArrayGetElement(array, &index, (&mut item as *mut BSTR).cast()).is_ok() {
                            paths.push(item.to_string());
                        }
                    }
                }
                let _ = VariantClear(&mut value);
            }
        }
        Ok(paths)
    }

    /// A VARIANT holding a one-item array of strings, as ExclusionPath wants.
    unsafe fn string_array(text: &str) -> Result<VARIANT, String> {
        unsafe {
            let array = SafeArrayCreateVector(VT_BSTR, 0, 1);
            if array.is_null() {
                return Err("out of memory".into());
            }
            let item = BSTR::from(text);
            // The array keeps its own copy of the string.
            SafeArrayPutElement(array, &0, std::mem::transmute_copy::<BSTR, *const core::ffi::c_void>(&item)).map_err(|e| e.to_string())?;
            let mut value = VARIANT::default();
            (*value.Anonymous.Anonymous).vt = VARENUM(VT_ARRAY.0 | VT_BSTR.0);
            (*value.Anonymous.Anonymous).Anonymous.parray = array;
            Ok(value)
        }
    }
}
