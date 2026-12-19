use eframe::egui::{Context, ViewportCommand};
use crate::native_window::Opener;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Ends the running stream from the tray's own thread. The window may be hidden or behind
/// others and draw its next frame late, so the tray must not wait for it.
pub type Stop = Arc<std::sync::Mutex<Option<Box<dyn Fn() + Send>>>>;
pub struct Tray {
    icon: TrayIcon,
    idle_icon: tray_icon::Icon,
    hosting_icon: tray_icon::Icon,
    stop: Stop,
    quitting: Arc<AtomicBool>,
    opener: Option<Opener>,
    disconnect: MenuItem,
    disconnect_asked: Arc<AtomicBool>,
    enabled: std::cell::Cell<bool>,
    menu: Menu,
    /// Who is connected to this computer, as shown: a heading and one Disconnect item each.
    viewers: std::cell::RefCell<(Vec<(String, String)>, Vec<MenuItem>)>,
    /// Menu item ids of the Disconnect items, to the session each ends.
    kick_ids: Arc<std::sync::Mutex<std::collections::HashMap<MenuId, String>>>,
    kicks: Arc<std::sync::Mutex<Vec<String>>>,
}
impl Tray {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        Self::in_window(crate::native_window::NativeWindow::from_context(cc)?, cc.egui_ctx.clone())
    }

    pub fn in_window(window: crate::native_window::NativeWindow, ctx: Context) -> Option<Self> {
        let opener = Opener::new(window, ctx.clone());
        let open_window = opener.clone();
        let close_window = opener.clone();
        let close_ctx = ctx.clone();
        Self::with_actions(Some(opener), ctx, Arc::new(move || open_window.open()), Arc::new(move || {
            close_window.open();
            close_ctx.send_viewport_cmd(ViewportCommand::Close);
        }))
    }

    fn with_actions(
        opener: Option<Opener>,
        ctx: Context,
        open_window: Arc<dyn Fn() + Send + Sync>,
        exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Self> {
        if cfg!(feature = "ui-review") && opener.is_some() {
            return None;
        }
        let image = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png")).ok()?;
        let make_icon = |hosting| {
            let pixels = crate::tray_status::icon(&image, 32, hosting);
            let (w, h) = pixels.dimensions();
            tray_icon::Icon::from_rgba(pixels.into_raw(), w, h).ok()
        };
        let idle_icon = make_icon(false)?;
        let hosting_icon = make_icon(true)?;
        let menu = Menu::new();
        let open = MenuItem::new("Open Secpar", true, None);
        let disconnect = MenuItem::new("Disconnect", false, None);
        let restart = MenuItem::new("Restart Secpar", true, None);
        let quit = MenuItem::new("Quit Secpar", true, None);
        menu.append_items(&[&open, &disconnect, &restart, &PredefinedMenuItem::separator(), &quit])
            .ok()?;
        // An update or restart ends the old process without removing its icon, which then stays
        // until the pointer passes over it. A fixed id lets this one remove it first.
        let guid = icon_guid();
        remove_left_icon(guid);
        let tray = TrayIconBuilder::new()
            .with_guid(guid)
            .with_tooltip(crate::tray_status::tooltip(0))
            .with_icon(idle_icon.clone())
            .with_menu(Box::new(menu.clone()))
            .build()
            .ok()?;
        let quitting = Arc::new(AtomicBool::new(false));
        let should_quit = quitting.clone();
        let open_id = open.id().clone();
        let menu_opener = open_window.clone();
        let quit_id = quit.id().clone();
        let restart_id = restart.id().clone();
        let disconnect_id = disconnect.id().clone();
        let disconnect_asked = Arc::new(AtomicBool::new(false));
        let asked = disconnect_asked.clone();
        let ctx_disconnect = ctx.clone();
        let stop: Stop = Default::default();
        let stop_now = stop.clone();
        let kick_ids: Arc<std::sync::Mutex<std::collections::HashMap<MenuId, String>>> = Default::default();
        let kicks: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let (kick_ids_menu, kicks_menu, ctx_kick) = (kick_ids.clone(), kicks.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(id) = kick_ids_menu.lock().unwrap().get(&event.id).cloned() {
                kicks_menu.lock().unwrap().push(id);
                ctx_kick.request_repaint();
            } else if event.id == quit_id || event.id == restart_id {
                let restart = event.id == restart_id;
                let should_quit = should_quit.clone();
                let exit = exit.clone();
                std::thread::spawn(move || {
                    end_hosting(restart);
                    should_quit.store(true, Ordering::Relaxed);
                    exit();
                });
            } else if event.id == disconnect_id {
                if let Some(stop) = stop_now.lock().unwrap().as_ref() { stop(); }
                asked.store(true, Ordering::Relaxed);
                ctx_disconnect.request_repaint();
            } else if event.id == open_id {
                menu_opener();
            }
        }));
        let tray_opener = open_window;
        TrayIconEvent::set_event_handler(Some(move |event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                tray_opener();
            }
        }));
        Some(Self {
            icon: tray,
            idle_icon,
            hosting_icon,
            quitting,
            opener,
            disconnect,
            disconnect_asked,
            stop,
            enabled: std::cell::Cell::new(false),
            menu,
            viewers: Default::default(),
            kick_ids,
            kicks,
        })
    }
    #[cfg(feature="tray-review")]
    pub fn opener(&self) -> Opener {self.opener.as_ref().unwrap().clone()}
    /// Greys out Disconnect while no stream is connected; `stop` ends the stream at once.
    pub fn set_connected(&self, connected: bool, stop: Option<Box<dyn Fn() + Send>>) {
        *self.stop.lock().unwrap() = stop;
        if self.enabled.replace(connected) != connected {
            self.disconnect.set_enabled(connected);
        }
    }
    /// Shows who is connected to this computer, each with Disconnect, under Open Secpar.
    pub fn set_viewers(&self, viewers: Vec<(String, String)>) {
        let mut shown = self.viewers.borrow_mut();
        if shown.0 == viewers {
            return;
        }
        if shown.0.is_empty() != viewers.is_empty() {
            let icon = if viewers.is_empty() { &self.idle_icon } else { &self.hosting_icon };
            let _ = self.icon.set_icon(Some(icon.clone()));
        }
        if shown.0.len() != viewers.len() {
            let _ = self.icon.set_tooltip(Some(crate::tray_status::tooltip(viewers.len())));
        }
        for item in shown.1.drain(..) {
            let _ = self.menu.remove(&item);
        }
        let mut ids = self.kick_ids.lock().unwrap();
        ids.clear();
        if !viewers.is_empty() {
            let heading = MenuItem::new("Connected to this computer", false, None);
            let mut items = vec![heading];
            for (id, label) in &viewers {
                let item = MenuItem::new(format!("Disconnect {label}"), true, None);
                ids.insert(item.id().clone(), id.clone());
                items.push(item);
            }
            for (i, item) in items.iter().enumerate() {
                let _ = self.menu.insert(item, 1 + i);
            }
            shown.1 = items;
        }
        shown.0 = viewers;
    }
    /// The sessions picked for Disconnect in the tray since the last call.
    pub fn take_kicks(&self) -> Vec<String> {
        std::mem::take(&mut *self.kicks.lock().unwrap())
    }
    /// True once after Disconnect was picked in the tray menu.
    pub fn take_disconnect(&self) -> bool {
        self.disconnect_asked.swap(false, Ordering::Relaxed)
    }
    pub fn close_to_idle(&self, ctx: &Context) -> bool {
        ctx.input(|i| i.viewport().close_requested()) && !self.quitting.load(Ordering::Relaxed)
    }
    /// The window's close button (not Quit): keeps the window and reports it, without hiding.
    pub fn cancel_close(&self, ctx: &Context) -> bool {
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            true
        } else {
            false
        }
    }
    pub fn hide_on_close(&self, ctx: &Context) -> bool {
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if let Some(opener) = &self.opener { opener.hide(); }
            true
        } else {
            false
        }
    }
}

/// Asks the hosting service to stop (and start again for a restart, with a fresh window).
fn end_hosting(restart: bool) {
    #[cfg(windows)]
    {
        let cmd = if restart { "service_restart" } else { "service_stop" };
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            let _ = rt.block_on(crate::local_host::call(cmd, serde_json::Value::Null));
        }
        if restart {
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).arg("--restarted").spawn();
            }
        }
    }
    #[cfg(not(windows))]
    let _ = restart;
}

/// Owns only the notification-area icon and a Win32 message queue. Returns true to open the UI.
pub fn run_cold(activation: usize) -> bool {
    use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};
    use std::sync::mpsc;
    let open = Arc::new(AtomicBool::new(false));
    let exit = Arc::new(AtomicBool::new(false));
    let open_action = open.clone();
    let exit_action = exit.clone();
    let Some(tray) = Tray::with_actions(None, Context::default(),
        Arc::new(move || open_action.store(true, Ordering::Release)),
        Arc::new(move || exit_action.store(true, Ordering::Release))) else { return false };

    let (state_tx, state_rx) = mpsc::sync_channel(1);
    let (kick_tx, kick_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        rt.block_on(async move {
            loop {
                while let Ok(id) = kick_rx.try_recv() {
                    let _ = crate::local_host::call_for("disconnect_friend", serde_json::json!({"id": id}), 2).await;
                }
                let viewers = crate::local_host::call_for("get_state", serde_json::Value::Null, 2).await
                    .ok().map(|state| cold_viewers(&state));
                if matches!(state_tx.try_send(viewers), Err(mpsc::TrySendError::Disconnected(_))) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
    });
    let mut watch = crate::tray_status::ViewerWatch::default();
    let handle = activation as HANDLE;
    // SAFETY: the instance owns the event handle. Tray windows and menus belong to this thread.
    unsafe {
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT { return false; }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if exit.load(Ordering::Acquire) { return false; }
            if open.load(Ordering::Acquire) { return true; }
            while let Ok(viewers) = state_rx.try_recv() {
                crate::tray_status::announce(&mut watch, viewers.as_deref());
                tray.set_viewers(viewers.unwrap_or_default());
            }
            for id in tray.take_kicks() { let _ = kick_tx.send(id); }
            if MsgWaitForMultipleObjectsEx(1, &handle, 200, QS_ALLINPUT, MWMO_INPUTAVAILABLE) == WAIT_OBJECT_0 {
                return true;
            }
        }
    }
}

fn cold_viewers(state: &serde_json::Value) -> Vec<(String, String)> {
    ["friends", "devices"].into_iter().flat_map(|kind| {
        state[kind].as_array().into_iter().flatten().filter_map(move |entry| {
            if kind == "devices" && entry["connected"].as_bool() != Some(true) { return None; }
            let name = entry["name"].as_str()?;
            // The same labels as the window's (hosting.rs), less the owner's name it has no copy of.
            let label = if kind == "friends" { format!("{name} (friend)") } else { name.to_owned() };
            Some((entry["id"].as_str()?.to_owned(), label))
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Uses the Windows notification area and samples an idle process"]
    fn cold_tray_opens_on_activation_without_an_eframe_window() {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{CreateEventW, SetEvent},
        };
        // SAFETY: unnamed local event, closed after the tray and signaling thread are finished.
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) } as usize;
        assert_ne!(handle, 0);
        let signal = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(8));
            unsafe { SetEvent(handle as _) };
        });
        assert!(run_cold(handle), "the notification area should honor the open signal");
        signal.join().unwrap();
        unsafe { CloseHandle(handle as _) };
    }
}
/// The tray icon's id. Windows ties an icon id to one program file, so it comes from this
/// installation's path: two copies in different places never claim each other's icon.
fn icon_guid() -> u128 {
    let path = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let digest = ring::digest::digest(&ring::digest::SHA256, format!("secpar-tray:{path}").as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest.as_ref()[..16]);
    // A version 4 layout, as Windows expects of an id it did not make.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    u128::from_be_bytes(bytes)
}
/// Removes the icon an earlier Secpar left behind when it was stopped from outside.
fn remove_left_icon(guid: u128) {
    use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_GUID, NIM_DELETE, NOTIFYICONDATAW};
    // SAFETY: a zeroed NOTIFYICONDATAW with its size and id set is a valid delete request.
    unsafe {
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.uFlags = NIF_GUID;
        data.guidItem = windows_sys::core::GUID::from_u128(guid);
        Shell_NotifyIconW(NIM_DELETE, &data);
    }
}
