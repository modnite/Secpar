//! `--server`: everything phones talk to, running as SYSTEM in the console session (started by the
//! service). It serves the window over the pipe (crate::ipc) and starts the tray at sign-in.

use crate::agent::{AgentHandle, Event};
use crate::{files, ipc, mdns, net, remote, store::Store, tls, win};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// Shared state for the window's commands (crate::commands).
pub struct App {
    pub store: Arc<Mutex<Store>>,
    pub agent: AgentHandle,
    pub fp: String,
    pub identity: tls::Identity,
    pub account: Result<Arc<crate::host_account::Account>, String>,
    pub outgoing: files::Outgoing,
    /// An account server of the owner's own, if they started one.
    pub home: secpar_host_core::home::Home,
    pub net: Arc<Mutex<net::NetStatus>>,
    /// Display names of friends with a running session and the device each came from, by account id.
    pub friends: Arc<Mutex<std::collections::HashMap<String, (String, String)>>>,
}

impl App {
    /// Removes a device: its control sessions end here.
    pub fn revoke(&self, device: &str) {
        self.agent.revoke(device);
    }
}

pub fn run() {
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    if let Err(e) = rt.block_on(serve()) {
        crate::log::line(&format!("server: stopped: {e}"));
    }
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let dir = crate::data_dir();
    std::fs::create_dir_all(&dir)?;
    secpar_host_core::start_rate::load(dir.join("rates.json"));
    secpar_host_core::known::load(dir.join("encoders.json"));
    secpar_network::marks::load(dir.join("marks"));
    let identity = tls::Identity::load_or_create(&dir)?;
    let store = Arc::new(Mutex::new(Store::open(&dir)?));
    // A games frame rate cap left on when the host last stopped mid-stream goes back first.
    crate::win::framecap::restore_leftover();
    // Account-link failure must never interrupt existing owner connections.
    let account = crate::host_account::open(&dir, &identity.fingerprint_hex);
    let guests = account.as_ref().ok().map(|a| secpar_host_core::agent::GuestAdmission::new(a.clone()));
    let net = Arc::new(Mutex::new(net::NetStatus::default()));
    let host = Arc::new(crate::host::Host::new(store.clone(), guests, net.clone()));
    let (outgoing, net) = (host.outgoing.clone(), host.net.clone());
    if store.lock().unwrap().config().anywhere {
        let net = net.clone();
        tokio::spawn(async move { *net.lock().unwrap() = net::apply_now(true).await });
    }
    let agent = crate::agent::Agent::start(&identity, store.clone(), host, "0.0.0.0:48999".parse()?, Duration::from_secs(30)).await?;
    agent.wait_at_saved(dir.join("introductions.json"));
    secpar_home::keep_in(dir.join("servers.json"));
    let home = secpar_host_core::home::Home::open(dir.join("accounts"), crate::log::line, crate::service::hold);
    agent.set_home(home.clone());
    tokio::spawn(home.clone().run());
    {
        let (s, pc) = (store.clone(), store.lock().unwrap().pc_id().to_string());
        tokio::spawn(secpar_host_core::outside::run(agent.clone(), pc, move || s.lock().unwrap().config().direct_connections, crate::log::line));
    }
    if let Ok(account) = &account {
        account.keep_friends(dir.join("friends.json"));
    }
    if let Some(url) = remote::url() {
        let registered = secpar_host_core::rendezvous::RelaySource::relay_registered(&*store.lock().unwrap());
        if let Some(old) = secpar_host_core::rendezvous::old_relay(&dir, registered) {
            tokio::spawn(remote::rendezvous::run(agent.clone(), store.clone(), old.into()));
        }
        tokio::spawn(remote::rendezvous::run(agent.clone(), store.clone(), url.into()));
        // Friends connect through the account server's relay: Secpar's own, or a self-hosted one.
        match &account {
            Ok(account) => {
                let (agent, store) = (agent.clone(), store.clone());
                tokio::spawn(secpar_host_core::rendezvous::follow_account(account.clone(), Some(url.to_string()), move |base| {
                    tokio::spawn(remote::rendezvous::run(agent.clone(), store.clone(), base))
                }));
            }
            Err(_) if url != secpar_host_core::rendezvous::FRIENDS_URL => {
                tokio::spawn(remote::rendezvous::run(agent.clone(), store.clone(), secpar_host_core::rendezvous::FRIENDS_URL.into()));
            }
            Err(_) => {}
        }
    }
    let _mdns = mdns::Advert::start(store.lock().unwrap().pc_id(), &win::sys::pc_name(), &identity.fingerprint_hex);
    crate::log::line(&format!("server: up in session {}", win::session::current()));

    let ui = broadcast::channel::<Value>(32).0;
    let tx = ui.clone();
    crate::notify::set_hook(Box::new(move |title, body| {
        let _ = tx.send(json!({"ev": "toast", "title": title, "body": body}));
    }));
    let friends: Arc<Mutex<std::collections::HashMap<String, (String, String)>>> = Arc::default();
    let (mut events, tx, names, devices) = (agent.events(), ui.clone(), friends.clone(), store.clone());
    tokio::spawn(async move {
        while let Ok(e) = events.recv().await {
            match &e {
                Event::Paired { device } => {
                    let name = devices.lock().unwrap().devices().into_iter().find(|d| &d.id == device).map(|d| d.name).unwrap_or_default();
                    let (title, body) = secpar_host_core::account::paired_notice(&name);
                    crate::notify::show(&title, &body);
                }
                Event::GuestConnected { guest, handle, device } => {
                    let who = if handle.is_empty() { "A friend".to_string() } else { format!("@{handle}") };
                    // The app's tray shows the Connected and Disconnected popups from get_state.
                    names.lock().unwrap().insert(guest.clone(), (who, device.clone()));
                }
                Event::GuestDisconnected { guest } => {
                    names.lock().unwrap().remove(guest);
                }
                Event::NearbyAsk { device, .. } => crate::notify::show(&format!("{device} wants to connect"), "Allow or deny it in Secpar."),
                _ => {}
            }
            let _ = tx.send(json!({"ev": if matches!(e, Event::Paired { .. }) { "paired" } else { "devices" }}));
        }
    });
    tokio::spawn(watch_lock(agent.clone(), ui.clone()));
    tokio::spawn(start_tray(store.clone()));
    // The virtual display exists only while a device streams: remove one left behind.
    tokio::task::spawn_blocking(crate::win::vdd::clear);

    if let Ok(account) = &account {
        tokio::spawn(account.clone().run());
        let (s, a) = (store.clone(), agent.clone());
        tokio::spawn(secpar_host_core::community_relay::run(
            account.clone(),
            dir.clone(),
            move || {
                let c = s.lock().unwrap().config().clone();
                secpar_host_core::community_relay::Limits { on: c.relay_for_others, upload_mbps: c.relay_upload_mbps, monthly_gb: c.relay_monthly_gb }
            },
            move || !a.connected().is_empty(),
        ));
    }
    let app = Arc::new(App { store, agent, fp: identity.fingerprint_hex.clone(), identity, account, outgoing, home, net, friends });
    let weak = Arc::downgrade(&app);
    if let Ok(account) = &app.account {
        let weak = weak.clone();
        tokio::spawn(account.clone().serve_pairings(move |owner, id| {
            let app = weak.upgrade();
            async move { match app { Some(app) => crate::commands::owner_pair_url(&app, &id, &owner), None => Err("Secpar is stopping".to_string()) } }
        }));
    }
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(3));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            let Some(app) = weak.upgrade() else { break };
            let Ok(account) = &app.account else { continue };
            let account_state = account.state().await;
            let owner = account_state.owner;
            let presence = {
                let viewers = {
                    let state = crate::commands::state(&app);
                    let mine = account_state.owner_handle.clone();
                    let mut names: Vec<String> = state.devices.into_iter().filter(|d| d.connected).map(|d| mine.clone().unwrap_or(d.name))
                        .chain(state.friends.into_iter().map(|f| f.name)).collect();
                    names.dedup();
                    names
                };
                let relay = secpar_host_core::rendezvous::relay_for(&account.origin().await);
                let store = app.store.lock().unwrap();
                secpar_host_core::account::Presence::new(true, store.pc_id(), Some(&relay))
                    .with_viewers(viewers)
            };
            account.set_presence(presence).await;
            let mut revoked = app.store.lock().unwrap().set_account_owner(owner.clone());
            if let Some(epoch) = account_state.trust_epoch {
                revoked.extend(app.store.lock().unwrap().set_trust_epoch(epoch));
            }
            // Devices the owner removed in Settings, or that signed out, are forgotten here too.
            revoked.extend(app.store.lock().unwrap().forget_removed(&account_state.removed_pairings, &account_state.removed_devices));
            for device in revoked { app.revoke(&device); }
        }
    });
    let handler: ipc::Handler = Arc::new(move |cmd, args| Box::pin(crate::commands::dispatch(app.clone(), cmd, args)));
    ipc::serve(ipc::PIPE, handler, ui).await?;
    Ok(())
}

/// Tells phones (and the window) when the PC locks or unlocks.
async fn watch_lock(agent: AgentHandle, ui: broadcast::Sender<Value>) {
    let mut last = None;
    loop {
        let locked = tokio::task::spawn_blocking(win::desk::is_locked).await.unwrap_or(false);
        if last != Some(locked) {
            if last.is_some() {
                agent.broadcast(crate::proto::ServerMsg::Lock { locked });
                let _ = ui.send(json!({"ev": "devices"}));
            }
            last = Some(locked);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Keeps the tray running as the signed-in user while hosting runs and autostart is on. The tray
/// holds `Local\SecparDesktop` while it runs (see desktop/src/instance.rs); when it is gone (closed by
/// a crash, a killed process or an update) the tray starts again. Quitting from the tray stops the
/// service too, so this never undoes a quit.
async fn start_tray(store: Arc<Mutex<Store>>) {
    let mut last_try: Option<std::time::Instant> = None;
    // The window that installed this version asked to be opened again (see update::mark_reopen).
    let mut reopen = crate::update::take_reopen(&crate::data_dir());
    let reopen_until = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(token) = win::session::user_token() {
            if reopen {
                // Opened as from its shortcut: a new window, or the tray's window when one runs.
                reopen = false;
                last_try = Some(std::time::Instant::now());
                let _ = win::session::spawn(*token, "secpar-desktop.exe", "", true);
            }
            let due = last_try.is_none_or(|t| t.elapsed() >= Duration::from_secs(15));
            if due && store.lock().unwrap().config().autostart && !tray_running() {
                last_try = Some(std::time::Instant::now());
                let _ = win::session::spawn(*token, "secpar-desktop.exe", "--hidden", true);
            }
        }
        if reopen && std::time::Instant::now() > reopen_until {
            reopen = false; // nobody signed in to open it for
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// Whether the tray of the active session is running (its single-instance mutex exists).
fn tray_running() -> bool {
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    // SAFETY: opens a named mutex by name only; the handle is closed at once.
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, windows::core::w!("Local\\SecparDesktop")) {
            Ok(h) => {
                let _ = windows::Win32::Foundation::CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// Copies the store and TLS identity from `old` (2.x) into `dir`; `key` is the decrypted TLS key.
/// Without the key the identity is left behind (a new one means re-pairing, but nothing breaks).
pub fn copy_data(old: &Path, dir: &Path, key: Option<&[u8]>) -> std::io::Result<bool> {
    if !old.join("store.json").exists() {
        return Ok(false);
    }
    std::fs::create_dir_all(dir)?;
    if let (Some(k), Ok(cert)) = (key, std::fs::read(old.join("tls.cer"))) {
        std::fs::write(dir.join("tls.key"), win::dpapi::protect(k).map_err(std::io::Error::other)?)?;
        std::fs::write(dir.join("tls.cer"), cert)?;
    }
    std::fs::copy(old.join("store.json"), dir.join("store.json"))?; // last: its presence marks "migrated"
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_keeps_identity_and_store() {
        let base = std::env::temp_dir().join(format!("pcr-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (old, new) = (base.join("old"), base.join("new"));
        let id = tls::Identity::load_or_create(&old).unwrap();
        Store::open(&old).unwrap();
        assert!(!copy_data(&base.join("none"), &new, None).unwrap());
        assert!(copy_data(&old, &new, Some(&id.key_der)).unwrap());
        let moved = tls::Identity::load_or_create(&new).unwrap();
        assert_eq!(moved.fingerprint_hex, id.fingerprint_hex, "phones pin this fingerprint");
        assert_eq!(Store::open(&new).unwrap().pc_id(), Store::open(&old).unwrap().pc_id());
    }
}
