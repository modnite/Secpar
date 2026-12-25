//! Windows notifications and registry values through Windows' own APIs. Secpar used to start
//! hidden PowerShell and reg.exe for these; an unsigned program that does that looks like a
//! dropper to Microsoft Defender's machine-learning verdicts (Wacatac.B!ml, Dec 2026).
use windows::core::{Interface, HSTRING, PCWSTR};

/// The app id the toasts are shown under (registered with a display name in [register_app_id]).
pub const APP_ID: &str = "com.secpar.host";
const GROUP: &str = "requests";

/// Shows a toast from its XML. `tag` names it, so [clear_toast] can take it away again.
pub fn show_toast(xml: &str, tag: Option<&str>) -> windows::core::Result<()> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::{DateTime, IReference, PropertyValue};
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    let _com = com();
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    // Five minutes from now, in 100 ns ticks since 1601.
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let ticks = (unix.as_secs() as i64 + 11_644_473_600 + 300) * 10_000_000;
    let expires: IReference<DateTime> = PropertyValue::CreateDateTime(DateTime { UniversalTime: ticks })?.cast()?;
    toast.SetExpirationTime(&expires)?;
    if let Some(tag) = tag {
        toast.SetTag(&HSTRING::from(tag))?;
        toast.SetGroup(&HSTRING::from(GROUP))?;
    }
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)
}

/// Removes the toast [show_toast] showed with `tag`, from the screen and the notification centre.
pub fn clear_toast(tag: &str) -> windows::core::Result<()> {
    use windows::UI::Notifications::ToastNotificationManager;
    let _com = com();
    ToastNotificationManager::History()?.RemoveGroupedTagWithId(&HSTRING::from(tag), &HSTRING::from(GROUP), &HSTRING::from(APP_ID))
}

/// Whether a window's corner, in points, lies on a screen that is still there.
pub fn on_a_screen(pos: [f32; 2], scale: f32) -> bool {
    use windows_sys::Win32::{Foundation::POINT, Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL}};
    // A little inside: a maximized window starts a few pixels off its screen.
    let at = POINT { x: (pos[0] * scale) as i32 + 40, y: (pos[1] * scale) as i32 + 20 };
    // SAFETY: only looks the point up.
    !unsafe { MonitorFromPoint(at, MONITOR_DEFAULTTONULL) }.is_null()
}

/// The name Windows shows above Secpar's toasts.
pub fn register_app_id() {
    let key = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    set_user_string(&key, Some("DisplayName"), "Secpar");
    // The Secpar triangle beside the name, instead of a blank square.
    if let Some(icon) = icon_file() {
        set_user_string(&key, Some("IconUri"), &icon.to_string_lossy());
    }
}

/// The Secpar triangle as a file, for toasts. Rewritten only when it differs.
pub fn icon_file() -> Option<std::path::PathBuf> {
    static ICON: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let bytes: &[u8] = include_bytes!("../../assets/branding/secpar-icon.png");
        let folder = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Secpar");
        let path = folder.join("notification-icon.png");
        if std::fs::read(&path).ok().as_deref() != Some(bytes) {
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::write(&path, bytes).ok()?;
        }
        Some(path)
    }).clone()
}

/// Sets a text value under HKEY_CURRENT_USER, creating the key; `None` is the key's default value.
pub fn set_user_string(key: &str, name: Option<&str>, value: &str) -> bool {
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let key = wide(key);
    let name = name.map(wide);
    let value = wide(value);
    let name_ptr = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    // SAFETY: every pointer is to a live NUL-terminated wide string; the size counts the NUL.
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), name_ptr, REG_SZ.0, Some(value.as_ptr().cast()), (value.len() * 2) as u32).is_ok()
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Joins this thread to the multithreaded COM apartment for the WinRT calls, and leaves it after.
struct Com(bool);
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: paired with the successful CoInitializeEx in `com`.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}
fn com() -> Com {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    // SAFETY: plain apartment set-up; S_FALSE (already joined) still needs its CoUninitialize.
    Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
}
