//! Local application façade plus authenticated owner sessions.
use crate::{
    identity::Identity,
    media::Media,
    portal::Portal,
    store::{Config, Store},
    stream::{self, Options, SharedPads, Stream},
    thumb::{self, Thumbs},
    uinput,
};
use secpar_host_core::{
    agent::{Agent, AgentHandle, BoxFut, Event, GuestAdmission, Handlers, Outbox, Session},
    guest_policy::Gate,
    files::{self, Incoming, Outgoing},
    fs_edit,
    media::Cmd,
    pad::{self, PadState, Pads},
    proto::{ClientMsg, PcInfo, ServerMsg},
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{watch, OnceCell};
static HOST: OnceCell<Arc<Backend>> = OnceCell::const_new();
fn config_directory() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
        if PathBuf::from(&path).is_absolute() {
            return Ok(PathBuf::from(path).join("secpar"));
        }
    }
    std::env::var_os("HOME")
        .map(|p| PathBuf::from(p).join(".config/secpar"))
        .ok_or_else(|| "No user configuration directory is available".into())
}
fn machine_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .unwrap_or_else(|_| "Linux PC".into())
        .trim()
        .chars()
        .take(64)
        .collect()
}
/// The computer's account when it is not linked to a Secpar account.
fn desktop_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "secpar".into())
}
/// MAC addresses of the network cards (wired and Wi-Fi), for Wake on LAN from clients. Virtual
/// interfaces (bridges, Docker, VPN) have no `device` link in sysfs and are left out.
fn macs(net: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(net).into_iter().flatten().flatten()
        .filter(|e| e.path().join("device").exists())
        .filter_map(|e| std::fs::read_to_string(e.path().join("address")).ok())
        .map(|a| a.trim().to_ascii_uppercase())
        .filter(|a| a.len() == 17 && a != "00:00:00:00:00:00")
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Runs one power action for the signed-in user's session.
fn power(action: &str) -> Result<(), &'static str> {
    let session = std::env::var("XDG_SESSION_ID").unwrap_or_default();
    let session_ok = !session.is_empty() && session.chars().all(|c| c.is_ascii_alphanumeric());
    let (program, args): (&str, Vec<&str>) = match action {
        "lock" if session_ok => ("loginctl", vec!["lock-session", session.as_str()]),
        "lock" => ("loginctl", vec!["lock-sessions"]),
        "sleep" => ("systemctl", vec!["suspend"]),
        "restart" => ("systemctl", vec!["reboot"]),
        "shutdown" => ("systemctl", vec!["poweroff"]),
        "signout" if session_ok => ("loginctl", vec!["terminate-session", session.as_str()]),
        "signout" => return Err("unsupported"),
        _ => return Err("bad_request"),
    };
    let ok = std::process::Command::new(program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok { Ok(()) } else { Err("failed") }
}
/// The Picture setting's limits, the same as the Windows host's: a size and frame rate a device
/// may ask for at most. `auto` leaves the request as it is.
fn quality_limit(profile: &str, w: u32, h: u32, fps: u32) -> (u32, u32, u32) {
    let (mw, mh, mfps) = match profile {
        "battery" => (1280, 720, 60),
        "smooth" => (1920, 1080, 120),
        "sharp" => (2560, 1440, 120),
        "2160p60" => (3840, 2160, 120),
        _ => return (w, h, fps),
    };
    (if w == 0 { mw } else { w.min(mw) }, if h == 0 { mh } else { h.min(mh) }, fps.min(mfps))
}
/// Opens Secpar in the tray at sign-in, through the desktop's autostart folder. The entry runs
/// the AppImage itself (or this executable outside one).
fn login_entry(on: bool) -> std::io::Result<()> {
    let file = login_file()?;
    if !on {
        return match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let program = this_copy()?;
    let program = program.to_str().ok_or_else(|| std::io::Error::other("path is not text"))?;
    // Characters the desktop entry would need escaped are refused rather than escaped.
    if program.chars().any(|c| c.is_control() || matches!(c, '"' | '\\' | '`' | '$' | '%')) {
        return Err(std::io::Error::other("path needs quoting"));
    }
    if let Some(folder) = file.parent() { std::fs::create_dir_all(folder)?; }
    std::fs::write(file, login_text(program))
}
fn login_file() -> std::io::Result<std::path::PathBuf> {
    Ok(std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .ok_or_else(|| std::io::Error::other("no home folder"))?
        .join("autostart/com.secpar.desktop.desktop"))
}
fn login_text(program: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName=Secpar\nExec=\"{program}\" --hidden\nIcon=com.secpar.desktop\nTerminal=false\nX-GNOME-Autostart-enabled=true\n")
}
/// What starts this copy: the AppImage, a portable folder's `secpar` (which finds its libraries), or
/// the program itself.
fn this_copy() -> std::io::Result<std::path::PathBuf> {
    if let Some(image) = std::env::var_os("APPIMAGE") { return Ok(image.into()); }
    let program = std::env::current_exe()?;
    Ok(portable_start(&program).unwrap_or(program))
}
fn portable_start(program: &std::path::Path) -> Option<std::path::PathBuf> {
    let root = program.ancestors().nth(3)?;
    let start = root.join("secpar");
    (root.join("secpar-portable").is_file() && start.is_file()).then_some(start)
}
/// The program of an entry [login_entry] wrote. One somebody edited is theirs, and gives None.
fn opens(text: &str) -> Option<&str> {
    let program = text.lines().find_map(|l| l.strip_prefix("Exec=\"")?.strip_suffix("\" --hidden"))?;
    (text == login_text(program)).then_some(program)
}
/// Whether the sign-in entry should name `this` copy instead: it names one that is gone, or `first`
/// says this copy goes before any other.
fn replace_entry(text: &str, this: &str, first: bool) -> bool {
    opens(text).is_some_and(|other| other != this && (first || !std::path::Path::new(other).is_file()))
}
/// The sign-in entry names the copy that was running when it was turned on. Called at every start,
/// so that the setting goes on working when that copy was moved, deleted or replaced by another.
pub fn settle_login_entry(first: bool) {
    let (Ok(file), Ok(this)) = (login_file(), this_copy()) else { return };
    let Ok(text) = std::fs::read_to_string(file) else { return };
    if this.to_str().is_some_and(|p| replace_entry(&text, p, first)) {
        if let Err(e) = login_entry(true) { eprintln!("secpar: sign-in entry: {e}"); }
    }
}
/// Puts the sign-in entry back when the setting is on and the file is missing.
fn restore_login_entry(on: bool) {
    if on && login_file().is_ok_and(|f| !f.exists()) {
        if let Err(e) = login_entry(true) { eprintln!("secpar: sign-in entry: {e}"); }
    }
}
#[cfg(test)]
mod login_tests {
    use super::*;
    #[test]
    fn the_sign_in_entry_follows_the_copy_in_use() {
        let folder = std::env::temp_dir().join(format!("secpar-login-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("usr/bin")).unwrap();
        let image = folder.join("Secpar.AppImage");
        std::fs::write(&image, "").unwrap();
        let old = login_text(image.to_str().unwrap());
        assert!(replace_entry(&old, "/usr/bin/secpar-desktop", true));
        assert!(!replace_entry(&old, "/usr/bin/secpar-desktop", false));
        assert!(!replace_entry(&old, image.to_str().unwrap(), true));
        assert!(!replace_entry(&old.replace("Name=Secpar", "Name=Mine"), "/usr/bin/secpar-desktop", true));
        std::fs::remove_file(&image).unwrap();
        assert!(replace_entry(&old, "/usr/bin/secpar-desktop", false));
        // A portable copy starts through the script at its top.
        let program = folder.join("usr/bin/secpar-desktop");
        assert_eq!(portable_start(&program), None);
        for name in ["secpar", "secpar-portable"] { std::fs::write(folder.join(name), "").unwrap(); }
        assert_eq!(portable_start(&program), Some(folder.join("secpar")));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
/// The control port. Tests that must not touch a real host on this machine set `SECPAR_HOST_PORT`.
fn host_port() -> u16 {
    std::env::var("SECPAR_HOST_PORT").ok().and_then(|p| p.parse().ok()).filter(|p| *p != 0).unwrap_or(48999)
}
/// The host's own runtime. The desktop app calls in from single-threaded UI runtimes; run there,
/// one blocking step anywhere (a screen-sharing pipeline stopping, a router that is slow to answer)
/// held up rendezvous, check-ins and every friend's session with it, and the computer went offline
/// for friends until Secpar restarted.
static RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("secpar-host")
        .enable_all()
        .build()
        .expect("host runtime")
});
pub async fn call(command: &str, args: Value) -> Result<Value, String> {
    let command = command.to_string();
    RUNTIME
        .spawn(async move {
            let backend = HOST
                .get_or_try_init(|| async { Backend::start(config_directory()?).await })
                .await?;
            backend.command(&command, args).await
        })
        .await
        .map_err(|_| "The hosting service stopped".to_string())?
}
struct Backend {
    store: Arc<Mutex<Store>>,
    identity: Identity,
    name: String,
    /// The host data directory.
    directory: PathBuf,
    /// An account server of the owner's own, if they started one.
    home: secpar_host_core::home::Home,
    agent: Mutex<Option<AgentHandle>>,
    /// The account that vouches for this computer, or the desktop user when unlinked.
    owner: Mutex<String>,
    active: Arc<secpar_host_core::limits::StreamSlots>,
    account: Result<Arc<secpar_host_core::account::Account>, String>,
    /// None when this host is not linked to an account that could vouch for a friend.
    guests: Option<Arc<GuestAdmission>>,
    /// One count of virtual controllers for the whole PC, owner and friends together.
    pad_budget: Arc<pad::Budget>,
    /// Names of friends with a running session and the device each came from, by account id.
    friends: Mutex<std::collections::HashMap<String, (String, String)>>,
    /// Files this PC offered to phones, by transfer id, until accepted or rejected.
    outgoing: Outgoing,
    /// Controllers kept for a few seconds after a phone drops, so a game does not lose them.
    lingering: pad::Lingering,
    media: Arc<Media>,
    thumbs: Arc<Thumbs<Outbox>>,
}
impl Backend {
    async fn start(directory: PathBuf) -> Result<Arc<Self>, String> {
        let store =
            Store::open(&directory).map_err(|_| "Could not open private Secpar host settings")?;
        restore_login_entry(store.config().autostart);
        let identity =
            Identity::open(&directory).map_err(|_| "Could not open Secpar host identity")?;
        secpar_host_core::known::load(directory.join("encoders.json"));
        secpar_host_core::start_rate::load(directory.join("rates.json"));
        secpar_network::marks::load(directory.join("marks"));
        // An account failure must not interrupt existing manually paired devices.
        let account = crate::account::open(&directory, &identity.fingerprint());
        if let Ok(account) = &account { tokio::spawn(account.clone().run()); }
        let host = Self::new(directory.clone(), store, identity, account);
        if let Ok(account) = &host.account {
            let (s, active) = (host.store.clone(), host.active.clone());
            tokio::spawn(secpar_host_core::community_relay::run(
                account.clone(),
                directory,
                move || {
                    let c = s.lock().unwrap().config();
                    secpar_host_core::community_relay::Limits { on: c.relay_for_others, upload_mbps: c.relay_upload_mbps, monthly_gb: c.relay_monthly_gb }
                },
                move || active.count() > 0,
            ));
        }
        // The first look at the GStreamer plugin registry takes a while. Every `welcome` lists the
        // host's capabilities, so without this the first device to connect waits for it.
        tokio::task::spawn_blocking(|| { let _ = thumb::available(); });
        let handle=Agent::start(&host.identity,host.store.clone(),host.clone(),std::net::SocketAddr::from(([0, 0, 0, 0], host_port())),Duration::from_secs(60),crate::rendezvous::url().map(str::to_owned)).await.map_err(|_|"Could not start Secpar hosting on its port. Check whether another Secpar instance is open.")?;
        handle.wait_at_saved(host.directory.join("introductions.json"));
        handle.set_home(host.home.clone());
        tokio::spawn(host.home.clone().run());
        {
            let (s, pc) = (host.store.clone(), host.store.lock().unwrap().id().to_string());
            tokio::spawn(secpar_host_core::outside::run(handle.clone(), pc, move || s.lock().unwrap().config().direct_connections, |line| eprintln!("{line}")));
        }
        if let Ok(account) = &host.account {
            account.keep_friends(host.directory.join("friends.json"));
        }
        // Devices on the same network find this computer without an account.
        let id = host.store.lock().unwrap().id().to_string();
        match secpar_network::lan::advertise(&id, &host.name, &host.identity.fingerprint(), host_port()) {
            Ok(advert) => std::mem::forget(advert),
            Err(error) => eprintln!("nearby: {error}"),
        }
        crate::portal::POINTER_IN_PICTURE.store(host.store.lock().unwrap().config().cursor_in_video, std::sync::atomic::Ordering::Relaxed);
        // The engine copy older versions made in the data folder is no longer used.
        let _ = std::fs::remove_dir_all(host.directory.join("engine"));
        if let Some(base) = crate::rendezvous::url() {
            let registered = secpar_host_core::rendezvous::RelaySource::relay_registered(&*host.store.lock().unwrap());
            if let Some(old) = secpar_host_core::rendezvous::old_relay(&host.directory, registered) {
                crate::rendezvous::start(handle.clone(), host.store.clone(), old.into());
            }
            crate::rendezvous::start(handle.clone(), host.store.clone(), base.into());
            // Friends connect through the account server's relay: Secpar's own, or a self-hosted one.
            match &host.account {
                Ok(account) => {
                    let (agent, store) = (handle.clone(), host.store.clone());
                    tokio::spawn(secpar_host_core::rendezvous::follow_account(account.clone(), Some(base.to_string()), move |url| {
                        crate::rendezvous::start(agent.clone(), store.clone(), url)
                    }));
                }
                Err(_) if base != secpar_host_core::rendezvous::FRIENDS_URL => {
                    crate::rendezvous::start(handle.clone(), host.store.clone(), secpar_host_core::rendezvous::FRIENDS_URL.into());
                }
                Err(_) => {}
            }
        }
        let mut events = handle.events();
        *host.agent.lock().unwrap() = Some(handle);
        let names = Arc::downgrade(&host);
        tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                let Some(host) = names.upgrade() else { break };
                match event {
                    Event::GuestConnected { guest, handle, device } => {
                        let who = if handle.is_empty() { "A friend".to_string() } else { format!("@{handle}") };
                        host.friends.lock().unwrap().insert(guest, (who, device));
                    }
                    Event::GuestDisconnected { guest } => {
                        host.friends.lock().unwrap().remove(&guest);
                    }
                    Event::Paired { device } => {
                        let name = host.store.lock().unwrap().devices().into_iter().find(|d| d.id == device).map(|d| d.name).unwrap_or_default();
                        let (title, body) = secpar_host_core::account::paired_notice(&name);
                        crate::files::notice(&title, &body);
                    }
                    Event::NearbyAsk { device, .. } => crate::files::notice(&format!("{device} wants to connect"), "Allow or deny it in Secpar."),
                    _ => {}
                }
            }
        });
        let weak = Arc::downgrade(&host);
        if let Ok(account) = &host.account {
            let weak = weak.clone();
            tokio::spawn(account.clone().serve_pairings(move |owner, id| {
                let host = weak.upgrade();
                async move { match host { Some(host) => host.owner_pair_link(&id, &owner), None => Err("Secpar is stopping".to_string()) } }
            }));
        }
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(3));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let Some(host) = weak.upgrade() else { break };
                let Ok(account) = &host.account else { continue };
                let account_state = account.state().await;
                let owner = account_state.owner;
                let relay = secpar_host_core::rendezvous::relay_for(&account.origin().await);
                let presence = {
                    let (connected, guests) = host.agent.lock().unwrap().as_ref()
                        .map(|a| (a.connected(), a.guests())).unwrap_or_default();
                    let names = host.friends.lock().unwrap().clone();
                    let store = host.store.lock().unwrap();
                    // The owner's own devices go out under the owner's username, friends under theirs.
                    let mine = account_state.owner_handle.clone();
                    let mut viewers: Vec<String> = store.devices().into_iter().filter(|d| connected.contains(&d.id)).map(|d| mine.clone().unwrap_or(d.name))
                        .chain(guests.iter().map(|id| names.get(id).map(|f| f.0.clone()).unwrap_or_else(|| "A friend".into()))).collect();
                    viewers.dedup();
                    secpar_host_core::account::Presence::new(true, store.id(), Some(&relay))
                        .with_viewers(viewers)
                };
                account.set_presence(presence).await;
                host.sync_account_owner(owner.clone());
                let mut revoked = Vec::new();
                if let Some(epoch) = account_state.trust_epoch {
                    revoked.extend(host.store.lock().unwrap().set_trust_epoch(epoch));
                }
                // Devices the owner removed in Settings, or that signed out, are forgotten here too.
                revoked.extend(host.store.lock().unwrap().forget_removed(&account_state.removed_pairings, &account_state.removed_devices));
                if let Some(agent) = host.agent.lock().unwrap().as_ref() {
                    for device in &revoked { agent.revoke(device); }
                };
            }
        });
        Ok(host)
    }
    fn new(directory: PathBuf, store: Store, identity: Identity, account: Result<Arc<secpar_host_core::account::Account>, String>) -> Arc<Self> {
        let store = Arc::new(Mutex::new(store));
        let active: Arc<secpar_host_core::limits::StreamSlots> = Arc::default();
        let busy = active.clone();
        let guests = account.as_ref().ok().map(|a| GuestAdmission::new(a.clone()));
        Arc::new(Self {
            guests,
            pad_budget: Arc::default(),
            friends: Default::default(),
            thumbs: Arc::new(Thumbs::new(Arc::new(thumb::PortalSource { store: store.clone() }), move || busy.count() > 0)),
            store,
            identity,
            name: machine_name(),
            home: secpar_host_core::home::Home::open(directory.join("accounts"), |line| eprintln!("secpar: {line}"), |_| {}),
            directory,
            agent: Mutex::new(None),
            owner: Mutex::new(desktop_user()),
            active,
            account,
            outgoing: Outgoing::default(),
            lingering: Default::default(),
            media: Arc::new(Media::system()),
        })
    }
    fn sync_account_owner(&self, owner: Option<String>) {
        *self.owner.lock().unwrap() = owner.clone().unwrap_or_else(desktop_user);
        let revoked = self.store.lock().unwrap().set_account_owner(owner);
        if let Some(agent) = self.agent.lock().unwrap().as_ref() {
            for device in &revoked { agent.revoke(device); }
        }
    }
    /// `pc` and a signed Worker address, so a phone outside the LAN can pair (once registered).
    fn add_relay_bootstrap(&self, link: &mut url::Url) {
        let params = crate::rendezvous::pairing_params(&self.store.lock().unwrap(), crate::rendezvous::url());
        if let Some((pc, r)) = params { link.query_pairs_mut().append_pair("pc",&pc).append_pair("r",&r); }
    }
    fn owner_pair_link(&self, id: &str, owner: &str) -> Result<String,String> {
        let addresses = stream::local_addresses();
        if addresses.is_empty() { return Err("Connect this computer to a network before pairing".into()); }
        let otp = self.store.lock().unwrap().owner_otp(id,owner)?;
        let mut link = url::Url::parse("secpar://pair").unwrap();
        link.query_pairs_mut().append_pair("n",&self.name).append_pair("h",&addresses.join(",")).append_pair("p",&host_port().to_string()).append_pair("fp",&self.identity.fingerprint()).append_pair("t",&otp);
        self.add_relay_bootstrap(&mut link);
        Ok(link.to_string())
    }
    async fn command(&self, command: &str, args: Value) -> Result<Value, String> {
        if let Some(answer) = secpar_host_core::home::commands::command(&self.home, command, &args).await {
            return Ok(answer);
        }
        match command {
            "get_state" => {
                let connected = self
                    .agent
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map(|a| a.connected())
                    .unwrap_or_default();
                let guests = self.agent.lock().unwrap().as_ref().map(|a| a.guests()).unwrap_or_default();
                let names = self.friends.lock().unwrap();
                let friends: Vec<Value> = guests
                    .iter()
                    .map(|id| {
                        let (name, device) = names.get(id).cloned().unwrap_or_else(|| ("A friend".into(), String::new()));
                        json!({"id":id,"name":name,"device":device,"connected":true})
                    })
                    .collect();
                let store = self.store.lock().unwrap();
                Ok(
                    json!({"name":self.name,"devices":store.devices().iter().map(|d|json!({"id":d.id,"name":d.name,"connected":connected.contains(&d.id)})).collect::<Vec<_>>(),"friends":friends,"locked":false,"streaming":(self.active.count() > 0),"nearby":self.agent.lock().unwrap().as_ref().map(|a| a.nearby_waiting()).unwrap_or_default().into_iter().map(|(id, name)| json!({"id":id,"name":name})).collect::<Vec<_>>()}),
                )
            }
            // `displays` stays empty: the portal picks the monitor, so there is nothing to switch here.
            "get_config" => {
                let pad = uinput::status();
                // The encoders this computer can use: VA-API needs a render node, NVENC the NVIDIA driver.
                let vaapi = std::path::Path::new("/dev/dri/renderD128").exists();
                let nvenc = std::path::Path::new("/dev/nvidia0").exists();
                let mut encoders = json!([
                    {"id":"vaapi","name":"VA-API (Intel, AMD)","available":vaapi,"reason":"No GPU render device found"},
                    {"id":"nvenc","name":"NVIDIA NVENC","available":nvenc,"reason":"No NVIDIA driver found"},
                    {"id":"software","name":"Software (x264)","available":true},
                ]);
                // Two graphics chips with an encoder: one entry each, instead of one for both.
                if std::path::Path::new("/dev/dri/renderD129").exists() && crate::gpus::list().len() > 1 {
                    let gpus = crate::gpus::list().iter().enumerate().map(|(i, g)| {
                        let twin = crate::gpus::list().iter().filter(|o| o.name == g.name).count() > 1;
                        json!({"id":g.id,"name":if twin { format!("{} {} (VA-API)", g.name, i + 1) } else { format!("{} (VA-API)", g.name) },"available":true})
                    });
                    encoders.as_array_mut().unwrap().splice(0..1, gpus);
                }
                // Without the udev rule (AppImage installs) the window offers to set controllers up.
                let pad = match (pad.ok, crate::uhid::available()) {
                    (true, true) => json!({"ok":true,"text":pad.text}),
                    (true, false) => json!({"ok":false,"setup":true,"text":"Xbox 360 controllers work. DualShock 4 and DualSense need controller setup."}),
                    (false, _) => json!({"ok":false,"setup":true,"text":"Controllers need setup on this computer."}),
                };
                let mic = if crate::mic::available() { json!({"ok":true}) } else { json!({"ok":false,"text":crate::mic::missing()}) };
                let cam = if crate::cam::available() { json!({"ok":true}) } else { json!({"ok":false,"text":crate::cam::missing(),"setup":crate::cam::installed()}) };
                Ok(json!({"config":self.store.lock().unwrap().config(),"displays":[],"encoders":encoders,"pad":pad,"mic":mic,"cam":cam,"relay":secpar_host_core::community_relay::status()}))
            }
            "set_config" => {
                let config: Config = serde_json::from_value(args["config"].clone())
                    .map_err(|_| "Invalid hosting settings")?;
                let autostart = self.store.lock().unwrap().config().autostart;
                if autostart != config.autostart {
                    login_entry(config.autostart).map_err(|_| "Could not change the sign-in setting")?;
                }
                crate::portal::POINTER_IN_PICTURE.store(config.cursor_in_video, std::sync::atomic::Ordering::Relaxed);
                self.store.lock().unwrap().set_config(config).map_err(|_|"Could not save the hosting settings")?;
                Ok(Value::Null)
            }
            // The owner's Allow or Deny for a device nearby that asked to connect.
            "nearby_answer" => {
                let id = args["id"].as_str().ok_or("Missing request")?;
                let allow = args["allow"].as_bool().ok_or("Missing answer")?;
                let answered = self.agent.lock().unwrap().as_ref().is_some_and(|a| a.answer_nearby(id, allow));
                Ok(json!({"answered": answered}))
            }
            "revoke" => {
                let id = args["id"].as_str().ok_or("Missing device")?;
                // One of the owner's own devices: sign it out of the account too, or it pairs again.
                let owned = self.store.lock().unwrap().account_device(id);
                {
                    let agent = self.agent.lock().unwrap();
                    agent.as_ref().ok_or("Host is not running")?.revoke(id);
                }
                // The window says so when the account could not sign it out, as it may pair again.
                let mut answer = json!({"owned": owned.is_some()});
                if let (Some((pairing, name)), Ok(account)) = (owned, &self.account) {
                    match account.remove_device(pairing, name).await {
                        Ok(Some(n)) => { answer["signed_out"] = n.into(); }
                        Ok(None) => {}
                        Err(e) => { eprintln!("secpar: remove device: account: {e}"); answer["account_error"] = e.into(); }
                    }
                }
                Ok(answer)
            }
            "host_friends" => Ok(json!(self.account.as_ref().map_err(Clone::clone)?.friend_rows().await?)),
            "host_friend_set" => {
                let id = args["id"].as_str().ok_or("Missing friend")?;
                let flag = |key: &str| args[key].as_bool();
                let rows = self.account.as_ref().map_err(Clone::clone)?.set_friend(id, flag("keyboard"), flag("mouse"), args["connect"].as_str()).await?;
                Ok(json!(rows))
            }
            "disconnect_friend" => {
                let id = args["id"].as_str().ok_or("Missing friend")?;
                let agent = self.agent.lock().unwrap();
                let agent = agent.as_ref().ok_or("Host is not running")?;
                // A friend's account id or one of the owner's devices.
                agent.disconnect_guest(id);
                agent.disconnect(id);
                Ok(Value::Null)
            }
            "host_account_state" => Ok(json!(self.account.as_ref().map_err(Clone::clone)?.state().await)),
            "host_enrollment_proof" => {
                let challenge = serde_json::from_value::<secpar_host_core::account_link::Challenge>(args["challenge"].clone()).map_err(|_| "Invalid account enrollment challenge")?;
                self.account.as_ref().map_err(Clone::clone)?.allow_owner(&challenge.owner).await?;
                Ok(json!(secpar_host_core::account_link::prove(&self.identity, challenge, &self.name)?))
            }
            "host_account_install" => {
                let registration = serde_json::from_value(args["registration"].clone()).map_err(|_| "Invalid host registration")?;
                let state = self.account.as_ref().map_err(Clone::clone)?.install(registration).await?;
                self.sync_account_owner(state.owner.clone());
                Ok(json!(state))
            }
            "host_account_unlink" => {
                let state = self.account.as_ref().map_err(Clone::clone)?.unlink().await?;
                self.sync_account_owner(None);
                Ok(json!(state))
            }
            _ => Err("This host action is not available on Linux yet".into()),
        }
    }
}
impl Handlers for Backend {
    fn pc_info(&self) -> BoxFut<PcInfo> {
        let pc = PcInfo {
            id: self.store.lock().unwrap().id().into(),
            name: self.name.clone(),
            user: std::env::var("USER").unwrap_or_default(),
            macs: macs(std::path::Path::new("/sys/class/net")),
            os: "linux".into(),
        };
        Box::pin(async move { pc })
    }
    fn caps(&self) -> Vec<String> {
        let mut caps: Vec<String> = ["stream", "input", "clip", "media", "files", "fsbrowse", "fsbatch", "power", "pathprobe", "relaypaths", "ipv6", "liverate", "latecand", "seal", "intro", "camspare", "roam"].map(String::from).to_vec();
        if crate::uinput::pen_fits() {
            caps.push("pen".into());
        }
        if { let st = self.store.lock().unwrap(); st.config().allow_files && st.config().allow_file_edits } {
            caps.push("fsedit".into());
        }
        if thumb::available() {
            caps.push("thumb".into());
        }
        // Checked on every connection, so fixing the permission needs no restart.
        if uinput::available() {
            caps.push("pad".into());
            // DualShock 4 and DualSense through /dev/uhid (see uhid.rs).
            if crate::uhid::available() {
                caps.extend(["pad.ds4".to_string(), "pad.dualsense".to_string()]);
            }
        }
        if self.store.lock().unwrap().config().allow_mic && crate::mic::available() {
            caps.push("mic".into());
        }
        if self.store.lock().unwrap().config().allow_cam && crate::cam::available() {
            caps.push("cam".into());
            caps.extend(["cam264".into(), "cam1080".into()]);
        }
        caps
    }
    fn session(&self, device: &str, out: Outbox) -> Box<dyn Session> {
        self.build(device, out, None)
    }
    fn guests(&self) -> Option<Arc<GuestAdmission>> {
        self.guests.clone()
    }
    /// Friends are always welcome; each friend's own settings decide what they may do.
    fn guest_refusal(&self) -> Option<&'static str> {
        None
    }
    fn guest_locked(&self) -> bool {
        crate::lock::locked_or_unknown()
    }
    fn guest_session(&self, gate: &Gate, guest: &str, out: Outbox) -> Option<Box<dyn Session>> {
        Some(self.build(&friend_device(guest), out, Some(gate.clone())))
    }

    fn guest_kept(&self, guest: &str) -> bool {
        PARKED.has(&friend_device(guest))
    }

    fn guest_gone(&self, guest: &str) {
        if let Some(p) = PARKED.take(&friend_device(guest)) {
            eprintln!("secpar: stream: the friend did not come back; stream ended");
            std::thread::spawn(move || p.end());
        }
    }
    fn log(&self, line: &str) {
        eprintln!("secpar: {line}");
    }
}
impl Backend {
    fn build(&self, device: &str, out: Outbox, gate: Option<Gate>) -> Box<dyn Session> {
        let (cancel, _) = watch::channel(false);
        let pads = if uinput::available() {
            let rumble = out.clone();
            Some(
                Pads::new(
                    Arc::new(uinput::UinputBus),
                    Box::new(move |id, lo, hi| {
                        rumble.send(ServerMsg::Rumble { id, lo, hi });
                    }),
                )
                .for_device(device, self.lingering.clone())
                .with_budget(
                    self.pad_budget.clone(),
                    if gate.is_some() { pad::Who::Friend } else { pad::Who::Owner },
                    if gate.is_some() { pad::MAX_PER_FRIEND } else { pad::MAX_CONTROLLERS },
                ),
            )
        } else {
            None
        };
        let incoming = crate::files::incoming(crate::files::files_dir(&self.store.lock().unwrap().config().files_dir));
        // The same device back within a few seconds of its control connection dropping picks up
        // the stream it left running (secpar_host_core::parking).
        let parked = PARKED.take(device);
        let (pads, state, mic, cam, notify, cancel) = match parked {
            Some(p) => {
                eprintln!("secpar: stream: the device is back; its stream carries on");
                *p.notify.lock().unwrap() = out.clone();
                (p.pads, p.state, p.mic, p.cam, p.notify, p.cancel)
            }
            None => (Arc::new(Mutex::new(pads)), Arc::new(Mutex::new(State::default())), Default::default(), Default::default(), Arc::new(Mutex::new(out.clone())), cancel),
        };
        Box::new(OwnerSession {
            notify,
            pads,
            incoming,
            outgoing: self.outgoing.clone(),
            sending: Default::default(),
            media: self.media.clone(),
            media_task: None,
            thumbs: self.thumbs.clone(),
            thumb: None,
            store: self.store.clone(),
            active: self.active.clone(),
            state,
            out,
            cancel,
            clipboard: None,
            relay: crate::rendezvous::url().map(|base| {
                let store = self.store.clone();
                Arc::new(move || crate::rendezvous::turn_server(&store, base)) as stream::RelayProvider
            }),
            gate,
            last_start: None,
            mic,
            cam,
            devices: Default::default(),
            device: device.to_string(),
        })
    }
}
/// The name a friend's streams and controllers go by.
fn friend_device(guest: &str) -> String {
    format!("guest:{guest}")
}
#[derive(Default)]
struct State {
    stream: Option<Stream>,
    starting: bool,
    generation: u64,
    /// Candidates the device sent while the stream was still starting (portal, encoder, STUN can
    /// take longer than the 3 s after which a client asks for a relay); given to the stream once it runs.
    early: Vec<(std::net::SocketAddr, bool)>,
}
impl State {
    /// Keeps a candidate that came before the stream was running, for [Stream::add_candidate] once it
    /// is (at most 32, each once). Ignored when no stream is starting.
    fn hold_early(&mut self, peer: std::net::SocketAddr, public: bool) {
        if self.starting && self.early.len() < 32 && !self.early.contains(&(peer, public)) {
            self.early.push((peer, public));
        }
    }
}
/// A running stream whose control connection dropped, kept by device.
struct Parked {
    pads: SharedPads,
    state: Arc<Mutex<State>>,
    mic: stream::SharedMic,
    cam: stream::SharedCam,
    notify: Arc<Mutex<Outbox>>,
    cancel: watch::Sender<bool>,
}
static PARKED: std::sync::LazyLock<secpar_host_core::parking::Parking<Parked>> = std::sync::LazyLock::new(Default::default);
static RUNNING: std::sync::LazyLock<secpar_host_core::parking::Running> = std::sync::LazyLock::new(Default::default);
impl Parked {
    /// Ends the stream (it says goodbye to the device), the microphone and, after a while, the controllers.
    fn end(self) {
        if let Some(mic) = self.mic.lock().unwrap().take() {
            std::thread::spawn(move || drop(mic));
        }
        if let Some(cam) = self.cam.lock().unwrap().take() {
            std::thread::spawn(move || drop(cam));
        }
        if let Some(p) = self.pads.lock().unwrap().as_mut() {
            p.linger(Duration::from_secs(5));
        }
        let _ = self.cancel.send(true);
        let mut state = self.state.lock().unwrap();
        state.generation += 1;
        state.starting = false;
        state.stream = None;
    }
}
struct OwnerSession {
    /// Where the stream's own messages go: this session's outbox, or the next one's when the
    /// stream outlives a dropped control connection.
    notify: Arc<Mutex<Outbox>>,
    /// None inside when /dev/uinput is not writable.
    pads: SharedPads,
    incoming: Incoming,
    outgoing: Outgoing,
    sending: secpar_host_core::files::Sending,
    media: Arc<Media>,
    media_task: Option<tokio::task::JoinHandle<()>>,
    thumbs: Arc<Thumbs<Outbox>>,
    thumb: Option<thumb::Subscription<Outbox>>,
    clipboard: Option<crate::clipboard::Sharing>,
    store: Arc<Mutex<Store>>,
    active: Arc<secpar_host_core::limits::StreamSlots>,
    state: Arc<Mutex<State>>,
    out: Outbox,
    cancel: watch::Sender<bool>,
    /// TURN credentials from the rendezvous Worker, when remote access is built in.
    relay: Option<stream::RelayProvider>,
    /// Set for a friend's session. The agent filters first; this is the second check.
    gate: Option<Gate>,
    /// The last `stream.start`, so `stream.display` can restart the stream on another screen.
    last_start: Option<ClientMsg>,
    /// The client's microphone on this computer, while it sends one.
    mic: stream::SharedMic,
    /// The client's camera on this computer, while it sends one.
    cam: stream::SharedCam,
    /// Per kind (`[mic, cam]`): (the device last asked for it, one is being made). A `dev.start`
    /// while one is made waits for it; a `dev.stop` meanwhile removes it as soon as it exists.
    devices: Arc<Mutex<[(bool, bool); 2]>>,
    /// The paired device's name (`guest:<id>` for a friend), for the microphone's name.
    device: String,
}

/// The screens a client may pick: the first one shared, those picked since, and a new one (the
/// sharing dialog then opens on this computer).
fn screen_list(store: &Store) -> Vec<secpar_host_core::Display> {
    let screen = |id: &str, name: &str, primary| secpar_host_core::Display { id: id.into(), name: name.into(), primary, rect: [0; 4] };
    let mut list = vec![screen("portal", "Screen 1", true)];
    list.extend(store.screens().iter().map(|(id, name)| screen(id, name, false)));
    list.push(screen("new", "Another screen (choose it on this computer)", false));
    list
}
/// A streaming slot. The stream this device just ended gives its slot back once its video thread
/// has noticed, so a full house is looked at again for up to `most`.
async fn free_slot(slots: &Arc<secpar_host_core::limits::StreamSlots>, most: Duration) -> Option<secpar_host_core::limits::StreamPermit> {
    let until = tokio::time::Instant::now() + most;
    let mut asked = false;
    loop {
        if let Some(permit) = slots.try_acquire() {
            return Some(permit);
        }
        if !asked {
            asked = secpar_host_core::guest_policy::give_up_a_kept_stream();
        }
        if tokio::time::Instant::now() >= until {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
impl OwnerSession {
    fn stop(&self) {
        self.cancel.send_replace(true);
        let mut state = self.state.lock().unwrap();
        state.generation += 1;
        state.starting = false;
        state.stream = None;
    }
    fn start(&self, options: Options) {
        {
            let state = self.state.lock().unwrap();
            if state.starting || state.stream.as_ref().is_some_and(Stream::alive) {
                self.out.send(ServerMsg::StreamError {
                    code: "busy".into(),
                    msg: "This device is already streaming".into(),
                });
                return;
            }
        }
        // One stream per device: one it left running elsewhere ends first (see `Running`).
        if RUNNING.end(&self.device) {
            eprintln!("secpar: stream: this device started a new stream; its earlier one ended");
        }
        let active = self.active.clone();
        let state = self.state.clone();
        let out = Outbox::forwarding(self.notify.clone());
        let store = self.store.clone();
        let mut cancel = self.cancel.subscribe();
        let thumbs = self.thumbs.clone();
        let device = self.device.clone();
        let generation = {
            let mut s = state.lock().unwrap();
            s.generation += 1;
            s.starting = true;
            s.early.clear();
            s.generation
        };
        tokio::spawn(async move {
            let Some(guard) = free_slot(&active, Duration::from_secs(1)).await else {
                let mut s = state.lock().unwrap();
                if s.generation == generation {
                    s.starting = false;
                    out.send(ServerMsg::StreamError {
                        code: "connection_limit".into(),
                        msg: secpar_host_core::limits::LIMIT_MESSAGE.into(),
                    });
                }
                return;
            };
            // The preview holds its own screen-sharing session. Close it so the stream has the screen.
            thumbs.release().await;
            let display = if options.display.is_empty() { "portal".to_string() } else { options.display.clone() };
            let token = match display.as_str() {
                "portal" => store.lock().unwrap().portal_token(),
                "new" => None,
                id => store.lock().unwrap().screen_token(id),
            };
            let portal =
                tokio::select! {r=Portal::open(token.as_deref())=>r,_=cancel.changed()=>return};
            let result = match portal {
                Ok(portal) => {
                    let mut options = options;
                    options.display = {
                        let mut store = store.lock().unwrap();
                        if display == "portal" {
                            let _ = store.set_portal_token(portal.restore_token.clone());
                            display
                        } else {
                            let id = (display != "new").then_some(display.as_str());
                            store.save_screen(id, portal.restore_token.clone(), (portal.width, portal.height)).unwrap_or(display.clone())
                        }
                    };
                    options.displays = screen_list(&store.lock().unwrap());
                    Stream::start(portal, options, out.clone(), guard).await
                }
                Err(e) => Err(e),
            };
            let mut s = state.lock().unwrap();
            if s.generation != generation {
                return;
            }
            s.starting = false;
            match result {
                Ok((stream, ready)) => {
                    RUNNING.started(&device, stream.ender());
                    out.send(ready);
                    for (peer, public) in std::mem::take(&mut s.early) {
                        eprintln!("secpar: stream: candidate {peer} from while starting");
                        stream.add_candidate(peer, public);
                    }
                    s.stream = Some(stream);
                }
                Err(e) => {
                    eprintln!("secpar: the stream could not start: {e}");
                    out.send(ServerMsg::StreamError {
                        code: "capture_failed".into(),
                        msg: e,
                    });
                }
            }
        });
    }
}
impl Session for OwnerSession {
    fn on_binary(&mut self, b: &[u8]) -> Option<ServerMsg> {
        self.incoming.chunk(b)
    }
    fn on_msg(&mut self, msg: ClientMsg) -> Option<ServerMsg> {
        if self.gate.is_some()
            && matches!(msg, ClientMsg::Power { .. } | ClientMsg::Unlock { .. } | ClientMsg::FsList { .. } | ClientMsg::FsGet { .. }
                | ClientMsg::FsMkdir { .. } | ClientMsg::FsRename { .. } | ClientMsg::FsMove { .. } | ClientMsg::FsDelete { .. }
                | ClientMsg::Net | ClientMsg::MediaSub { .. } | ClientMsg::MediaCmd { .. } | ClientMsg::ThumbSub { .. })
        {
            return Some(ServerMsg::error("forbidden", "This is not allowed for a friend.", Some(msg.t())));
        }
        // The old connection may only have been noticed dead after this one opened: its stream
        // is parked by now, and this session takes it on its first message.
        if self.state.lock().unwrap().stream.is_none() {
            if let Some(p) = PARKED.take(&self.device) {
                eprintln!("secpar: stream: the device is back; its stream carries on");
                *p.notify.lock().unwrap() = self.out.clone();
                let old = std::mem::replace(&mut self.cancel, p.cancel);
                let _ = old.send(true);
                (self.pads, self.state, self.mic, self.cam, self.notify) = (p.pads, p.state, p.mic, p.cam, p.notify);
            }
        }
        if matches!(msg, ClientMsg::StreamStart { .. }) {
            self.last_start = Some(msg.clone());
        }
        match msg {
            // Another screen: the same stream settings, started again on that screen.
            ClientMsg::StreamDisplay { id } => {
                let Some(ClientMsg::StreamStart { w, h, fps, codecs, max_kbps, audio, cands, chroma, late_cands, .. }) = self.last_start.clone() else {
                    return Some(ServerMsg::error("bad_request", "No stream to move", Some("stream.display")));
                };
                self.stop();
                self.on_msg(ClientMsg::StreamStart { w, h, fps, codecs, max_kbps, audio, cands, chroma, display: id, late_cands, smooth: false })
            }
            ClientMsg::MediaSub { on } => {
                if let Some(task) = self.media_task.take() {
                    task.abort();
                }
                if on {
                    self.media_task = Some(crate::media::subscribe(self.media.clone(), self.out.clone()));
                }
                None
            }
            // The same power actions as the Windows host, through systemd-logind, which lets the
            // signed-in user lock, sleep, sign out, restart and shut down without root.
            ClientMsg::Power { a } => match power(&a) {
                Ok(()) => Some(ServerMsg::Ok { of: "power".into() }),
                Err(code) => Some(ServerMsg::error(code, "power action failed", Some("power"))),
            },
            ClientMsg::MediaCmd { c, v } => match Cmd::parse(&c, v) {
                Ok(cmd) => {
                    let media = self.media.clone();
                    tokio::spawn(async move { media.run(cmd).await });
                    None
                }
                Err(code) => Some(ServerMsg::error(code, "unknown media command", Some("media.cmd"))),
            },
            ClientMsg::ThumbSub { on, hd } => {
                // The owner can keep this screen private: then no device or friend gets a still.
                let on = on && self.store.lock().unwrap().config().previews;
                self.thumb = on.then(|| self.thumbs.subscribe(self.out.clone(), secpar_thumb::Format::from_hd(hd)));
                None
            }
            ClientMsg::Pad { id, btn, lt, rt, lx, ly, rx, ry } => {
                let mut pads = self.pads.lock().unwrap();
                let Some(p) = pads.as_mut() else {
                    return Some(ServerMsg::error("unsupported", &uinput::status().text, Some("pad")));
                };
                p.pad(id, &PadState { btn, lt, rt, lx, ly, rx, ry }).err().map(|code| ServerMsg::error(code, "gamepad error", Some("pad")))
            }
            ClientMsg::PadOff { id } => {
                if let Some(p) = self.pads.lock().unwrap().as_mut() {
                    p.off(id);
                }
                None
            }
            ClientMsg::PadKind { kind } => {
                if let Some(p) = self.pads.lock().unwrap().as_mut() {
                    p.set_kind(kind);
                }
                None
            }
            ClientMsg::FileBegin { id, name, size, dir } => {
                let (files_on, edits_on) = { let st = self.store.lock().unwrap(); (st.config().allow_files, st.config().allow_file_edits) };
                Some(match dir {
                    _ if !files_on => ServerMsg::FileError { id, code: "denied".into() },
                    None => self.incoming.begin(&id, &name, size),
                    // Uploading into the folder being browsed is a file edit: same switch, never for friends.
                    Some(_) if !edits_on || self.gate.is_some() => ServerMsg::FileError { id, code: "denied".into() },
                    Some(d) => match fs_edit::target_dir(&d, &fs_edit::system_folders()) {
                        Ok(base) => self.incoming.begin_in(&base, &id, &name, size),
                        Err(_) => ServerMsg::FileError { id, code: "denied".into() },
                    },
                })
            }
            ClientMsg::FileEnd { id, sha256 } => Some(self.incoming.end(&id, &sha256)),
            ClientMsg::FileAccept { id, offset } => {
                let Some(path) = self.outgoing.lock().unwrap().remove(&id) else {
                    return Some(ServerMsg::FileError { id, code: "denied".into() });
                };
                let out = self.out.clone();
                let alive = self.sending.start(&id);
                let pace = secpar_network::yielding::Transfer::new(&self.device, !out.local());
                tokio::task::spawn_blocking(move || {
                    let Some(key) = files::parse_uuid(&id) else { return };
                    match files::stream(&path, &key, offset, &pace, &mut |f| alive.load(std::sync::atomic::Ordering::Acquire) && out.send_bin_blocking(f)) {
                        Ok(sha256) => out.send_after_bin_blocking(ServerMsg::FileEnd { id, sha256 }),
                        Err(_) => out.send(ServerMsg::FileError { id, code: "denied".into() }),
                    };
                });
                None
            }
            ClientMsg::FileReject { id } => {
                self.outgoing.lock().unwrap().remove(&id);
                None
            }
            ClientMsg::FileCancel { id } => {
                self.sending.cancel(&id);
                self.incoming.cancel(&id);
                self.outgoing.lock().unwrap().remove(&id);
                None
            }
            ClientMsg::FsList { path } => {
                if !self.store.lock().unwrap().config().allow_files {
                    return Some(ServerMsg::error("unsupported", "File transfer is off in Host settings", Some("fs.list")));
                }
                match crate::files::list(&path) {
                    Ok(entries) => Some(ServerMsg::FsList { path, entries }),
                    Err(e) => Some(ServerMsg::error("denied", &e.to_string(), Some("fs.list"))),
                }
            }
            ClientMsg::FsGet { path, batch } => {
                if !self.store.lock().unwrap().config().allow_files {
                    return Some(ServerMsg::error("unsupported", "File transfer is off in Host settings", Some("fs.get")));
                }
                let (outgoing, out) = (self.outgoing.clone(), self.out.clone());
                tokio::task::spawn_blocking(move || match files::offer_tree(&outgoing, std::path::Path::new(&path)) {
                    Ok(offers) => offers.into_iter().for_each(|mut m| {
                        if let ServerMsg::FileOffer { batch: tag, .. } = &mut m { *tag = batch; }
                        out.send(m);
                    }),
                    Err(e) => {
                        out.send(ServerMsg::error("denied", &e.to_string(), Some("fs.get")));
                    }
                });
                None
            }
            m @ (ClientMsg::FsMkdir { .. } | ClientMsg::FsRename { .. } | ClientMsg::FsMove { .. } | ClientMsg::FsDelete { .. }) => {
                let (files_on, edits_on) = { let st = self.store.lock().unwrap(); (st.config().allow_files, st.config().allow_file_edits) };
                if !files_on || !edits_on {
                    return Some(ServerMsg::error("unsupported", "Changing files is off in Host settings", Some(m.t())));
                }
                let out = self.out.clone();
                tokio::task::spawn_blocking(move || out.send(fs_edit::run(m, &fs_edit::system_folders())));
                None
            }
            ClientMsg::ClipSub{on}=>{
                if !on {self.clipboard=None;return None;}
                if !self.store.lock().unwrap().config().allow_clip {
                    return Some(ServerMsg::error("unsupported","Clipboard sharing is off in Host settings",Some("clip.sub")));
                }
                if self.clipboard.is_none(){self.clipboard=Some(crate::clipboard::Sharing::start(self.store.clone(),self.out.clone()));}
                None
            }
            ClientMsg::Clip{mime,data}=>{
                if mime!="text/plain" || !secpar_clipboard::valid(&data) {
                    return Some(ServerMsg::error("bad_request","Clipboard supports text up to 1 MB",Some("clip")));
                }
                if !self.store.lock().unwrap().config().allow_clip {
                    return Some(ServerMsg::error("unsupported","Clipboard sharing is off in Host settings",Some("clip")));
                }
                if self.clipboard.as_ref().is_some_and(|sharing|sharing.set(data)) {None}
                else {Some(ServerMsg::error("clipboard_unavailable","Clipboard sharing is unavailable",Some("clip")))}
            }
            ClientMsg::StreamStart {
                w,
                h,
                fps,
                codecs,
                max_kbps,
                audio,
                cands,
                chroma,
                display,
                late_cands,
                smooth,
            } => {
                // Settings › Picture on this computer: a quality limit caps what the device asks
                // for, and the encoder choice is tried first.
                let config = self.store.lock().unwrap().config().clone();
                let fps = if fps == 0 { 60 } else { fps.clamp(1, 120) };
                let (w, h, fps) = quality_limit(&config.max_quality, w, h, fps);
                self.start(Options {
                    width: w,
                    height: h,
                    fps,
                    kbps: if max_kbps == 0 {
                        12000
                    } else {
                        max_kbps.clamp(1000, 50000)
                    },
                    codecs,
                    encoder: config.encoder.backend.clone(),
                    preset: config.encoder.preset.clone(),
                    candidates: cands
                        .iter()
                        .take(16)
                        .filter_map(|c| c.parse().ok())
                        .collect(),
                    audio,
                    relay: self.relay.clone(),
                    pads: self.pads.clone(),
                    gate: self.gate.clone(),
                    chroma444: chroma == "444",
                    smooth,
                    late_cands,
                    display,
                    displays: Vec::new(),
                    mic: self.mic.clone(),
                    cam: self.cam.clone(),
                    device: self.device.clone(),
                });
                None
            }
            ClientMsg::DevStart { kind, h } if kind == "cam" => self.cam_start(h.filter(|h| *h == 1080)),
            ClientMsg::DevStart { kind, .. } => self.mic_start(&kind),
            ClientMsg::DevStop { kind } => {
                if kind == "mic" {
                    self.mic_stop();
                } else if kind == "cam" {
                    self.cam_stop();
                }
                None
            }
            ClientMsg::StreamStop => {
                self.mic_stop();
                self.cam_stop();
                self.stop();
                Some(ServerMsg::Ok {
                    of: "stream.stop".into(),
                })
            }
            ClientMsg::StreamSize { w, h } => {
                if let Some(stream) = self.state.lock().unwrap().stream.as_ref() {
                    stream.resize(w, h);
                }
                None
            }
            ClientMsg::StreamRate { fps, max_kbps, chroma, smooth } => {
                let profile = self.store.lock().unwrap().config().max_quality.clone();
                let (_, _, fps) = quality_limit(&profile, 0, 0, if fps == 0 { 60 } else { fps.clamp(1, 120) });
                if let Some(stream) = self.state.lock().unwrap().stream.as_ref() {
                    stream.set_rate(crate::stream::Rate { fps, max_kbps: if max_kbps == 0 { 12000 } else { max_kbps.clamp(1000, 50000) }, chroma444: chroma == "444", smooth });
                }
                None
            }
            ClientMsg::StreamCand { c, public } => {
                // A stream started again on another screen is told of it from the beginning.
                if let Some(ClientMsg::StreamStart { cands, .. }) = self.last_start.as_mut().filter(|_| public) {
                    if cands.len() < 16 && !cands.contains(&c) && !c.starts_with('[') {
                        cands.push(c.clone());
                    }
                }
                if let Ok(peer) = c.parse() {
                    let mut state = self.state.lock().unwrap();
                    if let Some(stream) = state.stream.as_ref() {
                        stream.add_candidate(peer, public)
                    } else {
                        state.hold_early(peer, public);
                    }
                }
                None
            }
            m @ (ClientMsg::MouseMove { .. }
            | ClientMsg::MousePos { .. }
            | ClientMsg::Pen(_)
            | ClientMsg::MouseButton { .. }
            | ClientMsg::MouseScroll { .. }
            | ClientMsg::Key { .. }
            | ClientMsg::Text { .. }) => {
                if let Some(stream) = self.state.lock().unwrap().stream.as_ref() {
                    stream.input(m.sanitize());
                }
                None
            }
            other => Some(ServerMsg::error(
                "unsupported",
                "This action is not available on this Linux host",
                Some(other.t()),
            )),
        }
    }
}
impl OwnerSession {
    /// `dev.start` for the microphone: checks this computer's setting and the friend's gate,
    /// then makes the PipeWire source on a thread of its own (it takes a moment).
    fn mic_start(&mut self, kind: &str) -> Option<ServerMsg> {
        let stop = |code: &str, msg: &str| Some(ServerMsg::DevStop { kind: kind.into(), code: code.into(), msg: msg.into() });
        if kind != "mic" {
            return stop("no_device", "This computer cannot use that device.");
        }
        if !self.store.lock().unwrap().config().allow_mic {
            return stop("off_on_host", "Off in the host's settings");
        }
        if self.gate.as_ref().is_some_and(|g| !g.has("mic")) {
            return stop("not_allowed", "The owner has not allowed your microphone on this computer.");
        }
        let available = crate::mic::available();
        {
            let mut devices = self.devices.lock().unwrap();
            if self.mic.lock().unwrap().is_some() {
                devices[0].0 = true;
                return Some(ServerMsg::DevReady { kind: kind.into(), h: None });
            }
            if !available {
                return stop("no_device", crate::mic::missing());
            }
            devices[0].0 = true;
            if std::mem::replace(&mut devices[0].1, true) {
                return None; // the one under way answers
            }
        }
        let name = match &self.gate {
            Some(gate) => gate.handle(),
            None => self.device.clone(),
        };
        let (slot, out, devices) = (self.mic.clone(), self.out.clone(), self.devices.clone());
        std::thread::spawn(move || match crate::mic::Mic::start(&name) {
            Ok(mic) => {
                let mut d = devices.lock().unwrap();
                d[0].1 = false;
                if !d[0].0 {
                    drop(d);
                    drop(mic); // turned off while it was being made
                    return;
                }
                *slot.lock().unwrap() = Some(mic);
                drop(d);
                out.send(ServerMsg::DevReady { kind: "mic".into(), h: None });
            }
            Err(error) => {
                devices.lock().unwrap()[0] = (false, false);
                eprintln!("secpar: mic: {error}");
                out.send(ServerMsg::DevStop { kind: "mic".into(), code: "no_device".into(), msg: error });
            }
        });
        None
    }
    /// `dev.start` for the camera: checks this computer's setting and the friend's gate. `h`:
    /// 1080, or None for 720.
    fn cam_start(&mut self, h: Option<u32>) -> Option<ServerMsg> {
        let stop = |code: &str, msg: &str| Some(ServerMsg::DevStop { kind: "cam".into(), code: code.into(), msg: msg.into() });
        if !self.store.lock().unwrap().config().allow_cam {
            return stop("off_on_host", "Off in the host's settings");
        }
        if self.gate.as_ref().is_some_and(|g| !g.has("cam")) {
            return stop("not_allowed", "The owner has not allowed your camera on this computer.");
        }
        let available = crate::cam::available();
        {
            let mut devices = self.devices.lock().unwrap();
            if self.cam.lock().unwrap().as_ref().is_some_and(|c| c.height == h) {
                devices[1].0 = true;
                return Some(ServerMsg::DevReady { kind: "cam".into(), h });
            }
            if !available {
                return stop("no_device", crate::cam::missing());
            }
            devices[1].0 = true;
            if std::mem::replace(&mut devices[1].1, true) {
                return None; // the one under way answers
            }
        }
        let name = match &self.gate {
            Some(gate) => gate.handle(),
            None => self.device.clone(),
        };
        let (slot, out, devices, notify) = (self.cam.clone(), self.out.clone(), self.devices.clone(), self.notify.clone());
        // One of the other size gives its device back first.
        let old = self.cam.lock().unwrap().take();
        let ask = move || {
            let to = notify.lock().unwrap().clone();
            to.send(ServerMsg::DevKey { kind: "cam".into() });
        };
        std::thread::spawn(move || match { drop(old); crate::cam::Cam::start(&name, h, ask) } {
            Ok(cam) => {
                let mut d = devices.lock().unwrap();
                d[1].1 = false;
                if !d[1].0 {
                    drop(d);
                    drop(cam); // turned off while it was being made
                    return;
                }
                *slot.lock().unwrap() = Some(cam);
                drop(d);
                out.send(ServerMsg::DevReady { kind: "cam".into(), h });
            }
            Err(error) => {
                devices.lock().unwrap()[1] = (false, false);
                eprintln!("secpar: cam: {error}");
                out.send(ServerMsg::DevStop { kind: "cam".into(), code: "no_device".into(), msg: error });
            }
        });
        None
    }
    /// Stops writing the camera, off the control connection's thread.
    fn cam_stop(&self) {
        self.devices.lock().unwrap()[1].0 = false;
        if let Some(cam) = self.cam.lock().unwrap().take() {
            std::thread::spawn(move || drop(cam));
        }
    }
    /// Removes the microphone, off the control connection's thread.
    fn mic_stop(&self) {
        self.devices.lock().unwrap()[0].0 = false;
        if let Some(mic) = self.mic.lock().unwrap().take() {
            std::thread::spawn(move || drop(mic));
        }
    }
}
impl Drop for OwnerSession {
    fn drop(&mut self) {
        if let Some(task) = self.media_task.take() {
            task.abort();
        }
        // A running stream outlives its control connection for a while (a relay or Wi-Fi blip).
        // A friend's is kept too when their app can come back, for a shorter time and without input.
        let wait = match &self.gate {
            None => Some(secpar_host_core::parking::PARK),
            Some(g) => g.away().then_some(secpar_host_core::parking::PARK_FRIEND),
        };
        if let Some(wait) = wait.filter(|_| self.state.lock().unwrap().stream.as_ref().is_some_and(Stream::alive)) {
            eprintln!("secpar: stream: control connection dropped; keeping the stream for {} s", wait.as_secs());
            if let Some(p) = self.pads.lock().unwrap().as_mut().filter(|_| self.gate.is_some()) {
                p.rest();
            }
            let (cancel, _) = watch::channel(false);
            let parked = Parked {
                pads: self.pads.clone(),
                state: self.state.clone(),
                mic: self.mic.clone(),
                cam: self.cam.clone(),
                notify: self.notify.clone(),
                cancel: std::mem::replace(&mut self.cancel, cancel),
            };
            PARKED.park(&self.device, parked, wait, |p: Parked| {
                eprintln!("secpar: stream: the device did not come back; stream ended");
                p.end();
            });
            return;
        }
        self.mic_stop();
        self.cam_stop();
        if let Some(p) = self.pads.lock().unwrap().as_mut() {
            p.linger(Duration::from_secs(5));
        }
        let _ = self.cancel.send(true);
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::State;
    #[test]
    fn candidates_from_while_starting_are_kept_for_the_stream() {
        let a: std::net::SocketAddr = "203.0.113.7:3478".parse().unwrap();
        let mut s = State::default();
        s.hold_early(a, false);
        assert!(s.early.is_empty(), "no stream starting: nothing to keep it for");
        s.starting = true;
        s.hold_early(a, false);
        s.hold_early(a, false);
        assert_eq!(s.early, [(a, false)], "kept once");
        for port in 0..100 {
            s.hold_early(std::net::SocketAddr::from(([10, 0, 0, 1], port)), true);
        }
        assert_eq!(s.early.len(), 32, "bounded");
    }
    #[test]
    fn macs_lists_network_cards_only() {
        let dir = std::env::temp_dir().join(format!("secpar-macs-{}", std::process::id()));
        let card = |name: &str, mac: &str, device: bool| {
            let d = dir.join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("address"), format!("{mac}
")).unwrap();
            if device { std::fs::create_dir_all(d.join("device")).unwrap(); }
        };
        card("wlan0", "5c:51:4f:c3:d9:f8", true);
        card("enp0s25", "68:f7:28:f0:ec:71", true);
        card("docker0", "6e:f6:9f:a0:1b:85", false);
        card("lo", "00:00:00:00:00:00", false);
        assert_eq!(super::macs(&dir), vec!["5C:51:4F:C3:D9:F8".to_string(), "68:F7:28:F0:EC:71".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
    use super::*;
    use secpar_host_core::agent::OutboxRx;
    use secpar_host_core::proto::parse_binary;

    const ID: &str = "0123abcd-0000-4000-8000-00000000beef";

    struct Rig {
        host: Arc<Backend>,
        dir: PathBuf,
        session: Box<dyn Session>,
        rx: OutboxRx,
    }

    fn rig(name: &str, allow_files: bool) -> Rig {
        let dir = std::env::temp_dir().join(format!("secpar-backend-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = dir.join("config");
        let mut store = Store::open(&config).unwrap();
        let mut c = store.config();
        c.allow_files = allow_files;
        c.files_dir = dir.join("inbox").to_string_lossy().into_owned();
        store.set_config(c).unwrap();
        let identity = Identity::open(&config).unwrap();
        let host = Backend::new(dir.clone(), store, identity, Err("offline".into()));
        let (out, rx) = Outbox::pair();
        let session = host.session("phone", out);
        Rig { host, dir, session, rx }
    }

    fn sha(b: &[u8]) -> String {
        crate::store::hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
    }

    #[tokio::test]
    async fn welcome_caps_follow_what_this_machine_can_do() {
        let r = rig("caps", false);
        let caps = r.host.caps();
        for c in ["stream", "input", "clip", "media", "files", "fsbrowse"] {
            assert!(caps.iter().any(|x| x == c), "{c} in {caps:?}");
        }
        assert_eq!(caps.iter().any(|c| c == "pad"), uinput::available(), "pad only with /dev/uinput access");
        assert_eq!(caps.iter().any(|c| c == "thumb"), thumb::available());
        let config = r.host.command("get_config", Value::Null).await.unwrap();
        let ready = uinput::available() && crate::uhid::available();
        assert_eq!(config["pad"]["ok"], json!(ready));
        assert_eq!(config["pad"]["setup"].as_bool().unwrap_or(false), !ready, "setup is offered exactly when something is missing");
        assert!(!config["pad"]["text"].as_str().unwrap().is_empty());
        assert_eq!(config["config"]["allow_files"], json!(false), "this rig turned it off");
        assert!(crate::store::Config::default().allow_files, "on by default, like the Windows host");
    }

    #[tokio::test]
    async fn microphones_are_refused_until_the_owner_turns_them_on() {
        let mut r = rig("mic", true);
        assert!(!crate::store::Config::default().allow_mic, "off by default");
        assert!(!r.host.caps().iter().any(|c| c == "mic"));
        let Some(ServerMsg::DevStop { code, .. }) = r.session.on_msg(ClientMsg::DevStart { kind: "mic".into(), h: None }) else { panic!("dev.stop") };
        assert_eq!(code, "off_on_host");
        let mut c = r.host.store.lock().unwrap().config();
        c.allow_mic = true;
        r.host.store.lock().unwrap().set_config(c).unwrap();
        assert_eq!(r.host.caps().iter().any(|c| c == "mic"), crate::mic::available());
        let Some(ServerMsg::DevStop { code, .. }) = r.session.on_msg(ClientMsg::DevStart { kind: "speaker".into(), h: None }) else { panic!("dev.stop") };
        assert_eq!(code, "no_device", "only the microphone and the camera");
        assert_eq!(r.session.on_msg(ClientMsg::DevStop { kind: "mic".into() }), None, "stopping what never started is fine");
        let config = r.host.command("get_config", Value::Null).await.unwrap();
        assert_eq!(config["mic"]["ok"], json!(crate::mic::available()));
    }

    #[tokio::test]
    async fn cameras_are_refused_until_the_owner_turns_them_on() {
        let mut r = rig("cam", true);
        assert!(!crate::store::Config::default().allow_cam, "off by default");
        assert!(!r.host.caps().iter().any(|c| c == "cam"));
        let Some(ServerMsg::DevStop { code, kind, .. }) = r.session.on_msg(ClientMsg::DevStart { kind: "cam".into(), h: None }) else { panic!("dev.stop") };
        assert_eq!((code.as_str(), kind.as_str()), ("off_on_host", "cam"));
        let mut c = r.host.store.lock().unwrap().config();
        c.allow_cam = true;
        r.host.store.lock().unwrap().set_config(c).unwrap();
        assert_eq!(r.host.caps().iter().any(|c| c == "cam"), crate::cam::available());
        if !crate::cam::available() {
            let Some(ServerMsg::DevStop { code, msg, .. }) = r.session.on_msg(ClientMsg::DevStart { kind: "cam".into(), h: None }) else { panic!("dev.stop") };
            assert_eq!(code, "no_device");
            assert!(msg.contains("v4l2loopback"), "{msg}");
        }
        assert_eq!(r.session.on_msg(ClientMsg::DevStop { kind: "cam".into() }), None, "stopping what never started is fine");
        let config = r.host.command("get_config", Value::Null).await.unwrap();
        assert_eq!(config["cam"]["ok"], json!(crate::cam::available()));
        assert_eq!(config["config"]["allow_cam"], json!(true));
    }

    #[tokio::test]
    async fn files_are_refused_until_the_setting_is_on() {
        let mut r = rig("off", false);
        let denied = ServerMsg::FileError { id: ID.into(), code: "denied".into() };
        assert_eq!(r.session.on_msg(ClientMsg::FileBegin { id: ID.into(), name: "a.txt".into(), size: 1, dir: None }), Some(denied));
        for m in [ClientMsg::FsList { path: String::new() }, ClientMsg::FsGet { path: "/".into(), batch: None }] {
            let of = m.t();
            assert_eq!(r.session.on_msg(m), Some(ServerMsg::error("unsupported", "File transfer is off in Host settings", Some(of))));
        }
    }

    #[tokio::test]
    async fn phone_to_pc_transfer_lands_in_the_configured_folder_with_the_wire_messages() {
        let mut r = rig("upload", true);
        let data = b"hello from the phone".to_vec();
        assert_eq!(
            r.session.on_msg(ClientMsg::FileBegin { id: ID.into(), name: "Trip/a.txt".into(), size: data.len() as u64, dir: None }),
            Some(ServerMsg::FileReady { id: ID.into(), offset: 0 })
        );
        let key = files::parse_uuid(ID).unwrap();
        assert_eq!(r.session.on_binary(&secpar_host_core::proto::chunk_frame(&key, 0, &data)), None);
        let Some(ServerMsg::FileDone { path, .. }) = r.session.on_msg(ClientMsg::FileEnd { id: ID.into(), sha256: sha(&data) }) else { panic!("file.done") };
        assert_eq!(PathBuf::from(&path), r.dir.join("inbox").join("Trip").join("a.txt"));
        assert_eq!(std::fs::read(path).unwrap(), data);
        // a wrong hash is rejected and leaves nothing behind
        r.session.on_msg(ClientMsg::FileBegin { id: ID.into(), name: "b.txt".into(), size: 1, dir: None });
        r.session.on_binary(&secpar_host_core::proto::chunk_frame(&key, 0, b"x"));
        assert_eq!(
            r.session.on_msg(ClientMsg::FileEnd { id: ID.into(), sha256: sha(b"y") }),
            Some(ServerMsg::FileError { id: ID.into(), code: "bad_hash".into() })
        );
        assert!(!r.dir.join("inbox").join("b.txt").exists());
    }

    async fn next(rx: &mut OutboxRx) -> ServerMsg {
        loop {
            if let Some(m) = rx.msg() {
                break m;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn own_devices_change_files_and_upload_into_the_open_folder() {
        let mut r = rig("edits", true);
        assert!(r.host.caps().iter().any(|c| c == "fsedit"));
        let shared = r.dir.join("share");
        std::fs::create_dir_all(&shared).unwrap();
        let here = shared.to_string_lossy().into_owned();
        assert_eq!(r.session.on_msg(ClientMsg::FsMkdir { path: here.clone(), name: "Photos".into() }), None);
        assert_eq!(next(&mut r.rx).await, ServerMsg::FsDone { of: "fs.mkdir".into(), path: here.clone() });
        assert!(shared.join("Photos").is_dir());
        // an upload with a folder lands there, not in the received-files folder
        let into = shared.join("Photos").to_string_lossy().into_owned();
        let data = b"into Photos".to_vec();
        assert_eq!(
            r.session.on_msg(ClientMsg::FileBegin { id: ID.into(), name: "a.jpg".into(), size: data.len() as u64, dir: Some(into.clone()) }),
            Some(ServerMsg::FileReady { id: ID.into(), offset: 0 })
        );
        let key = files::parse_uuid(ID).unwrap();
        r.session.on_binary(&secpar_host_core::proto::chunk_frame(&key, 0, &data));
        let Some(ServerMsg::FileDone { path, .. }) = r.session.on_msg(ClientMsg::FileEnd { id: ID.into(), sha256: sha(&data) }) else { panic!("file.done") };
        assert_eq!(PathBuf::from(path), shared.join("Photos").join("a.jpg"));
        // system folders stay off limits, for uploads and edits alike
        assert_eq!(
            r.session.on_msg(ClientMsg::FileBegin { id: ID.into(), name: "x".into(), size: 1, dir: Some("/etc".into()) }),
            Some(ServerMsg::FileError { id: ID.into(), code: "denied".into() })
        );
        r.session.on_msg(ClientMsg::FsDelete { paths: vec!["/etc/hostname".into()] });
        assert!(matches!(next(&mut r.rx).await, ServerMsg::Error { .. }));
        r.session.on_msg(ClientMsg::FsDelete { paths: vec![into] });
        assert_eq!(next(&mut r.rx).await, ServerMsg::FsDone { of: "fs.delete".into(), path: here });
        assert!(!shared.join("Photos").exists());
        // the Hosting switch turns all of it off
        let mut c = r.host.store.lock().unwrap().config();
        c.allow_file_edits = false;
        r.host.store.lock().unwrap().set_config(c).unwrap();
        assert!(!r.host.caps().iter().any(|c| c == "fsedit"));
        let off = r.session.on_msg(ClientMsg::FsMkdir { path: shared.to_string_lossy().into(), name: "No".into() });
        assert_eq!(off, Some(ServerMsg::error("unsupported", "Changing files is off in Host settings", Some("fs.mkdir"))));
    }

    #[tokio::test]
    async fn pc_to_phone_browse_offer_accept_and_stream() {
        let mut r = rig("download", true);
        let shared = r.dir.join("share");
        std::fs::create_dir_all(shared.join("sub")).unwrap();
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
        std::fs::write(shared.join("sub").join("big.bin"), &data).unwrap();
        std::fs::write(shared.join(".hidden"), b"x").unwrap();
        let Some(ServerMsg::FsList { entries, .. }) = r.session.on_msg(ClientMsg::FsList { path: shared.to_string_lossy().into() }) else { panic!("fs.list") };
        assert_eq!(entries.iter().map(|e| (e.name.as_str(), e.dir)).collect::<Vec<_>>(), vec![("sub", true)], "dot-files are hidden");
        let Some(ServerMsg::FsList { entries: roots, .. }) = r.session.on_msg(ClientMsg::FsList { path: String::new() }) else { panic!("roots") };
        assert!(roots.iter().any(|e| e.name == "/") && roots.iter().any(|e| e.name == "Home"));
        assert_eq!(r.session.on_msg(ClientMsg::FsGet { path: shared.to_string_lossy().into(), batch: None }), None);
        // a folder download offers every file inside, dot-files too, in directory order
        let mut offers = vec![];
        while offers.len() < 2 {
            match r.rx.msg() {
                Some(ServerMsg::FileOffer { id, name, size, .. }) => offers.push((id, name, size)),
                Some(other) => panic!("{other:?}"),
                None => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
        offers.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(offers.iter().map(|o| (o.1.as_str(), o.2)).collect::<Vec<_>>(), vec![("share/.hidden", 1), ("share/sub/big.bin", data.len() as u64)]);
        let id = offers[1].0.clone();
        // accept from offset 1000: chunks continue there and file.end carries the whole-file hash
        assert_eq!(r.session.on_msg(ClientMsg::FileAccept { id: id.clone(), offset: 1000 }), None);
        let end = loop {
            if let Some(m) = r.rx.msg() {
                break m;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(end, ServerMsg::FileEnd { id: id.clone(), sha256: sha(&data) });
        let mut got = vec![];
        while let Some(frame) = r.rx.bin() {
            let Some(secpar_host_core::proto::Binary::FileChunk { offset, data: chunk, .. }) = parse_binary(&frame) else { panic!() };
            assert_eq!(offset, 1000 + got.len() as u64);
            got.extend(chunk);
        }
        assert_eq!(got, &data[1000..]);
        // an unknown or already used offer is refused
        assert_eq!(r.session.on_msg(ClientMsg::FileAccept { id: id.clone(), offset: 0 }), Some(ServerMsg::FileError { id, code: "denied".into() }));
    }

    #[tokio::test]
    async fn media_subscription_and_commands() {
        let mut r = rig("media", false);
        assert_eq!(r.session.on_msg(ClientMsg::MediaSub { on: true }), None);
        let first = loop {
            if let Some(m) = r.rx.msg() {
                break m;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert!(matches!(first, ServerMsg::Media { .. }), "{first:?}");
        for c in ["play_pause", "next", "prev", "vol_up", "vol_down", "mute"] {
            assert_eq!(r.session.on_msg(ClientMsg::MediaCmd { c: c.into(), v: None }), None, "{c}");
        }
        assert_eq!(r.session.on_msg(ClientMsg::MediaCmd { c: "vol_set".into(), v: None }), Some(ServerMsg::error("bad_request", "unknown media command", Some("media.cmd"))));
        assert_eq!(r.session.on_msg(ClientMsg::MediaCmd { c: "rewind".into(), v: None }), Some(ServerMsg::error("bad_request", "unknown media command", Some("media.cmd"))));
        assert_eq!(r.session.on_msg(ClientMsg::MediaSub { on: false }), None);
    }

    #[tokio::test]
    async fn preview_without_a_saved_screen_permission_stays_silent() {
        let mut r = rig("thumb", false);
        assert_eq!(r.session.on_msg(ClientMsg::ThumbSub { on: true, hd: false }), None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(r.rx.bin().is_none(), "no stored portal token: nothing sent, nothing asked");
        assert_eq!(r.session.on_msg(ClientMsg::ThumbSub { on: false, hd: false }), None);
    }

    #[tokio::test]
    async fn gamepad_messages_are_answered_by_what_the_machine_allows() {
        let mut r = rig("pad", false);
        let reply = r.session.on_msg(ClientMsg::Pad { id: 0, btn: 0x1000, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 });
        if uinput::available() {
            assert_eq!(reply, None);
            assert!(matches!(r.session.on_msg(ClientMsg::Pad { id: 4, btn: 0, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 }), Some(ServerMsg::Error { code, .. }) if code == "bad_request"));
        } else {
            assert!(matches!(reply, Some(ServerMsg::Error { code, msg, of: Some(of) }) if code == "unsupported" && msg.starts_with("Gamepad unavailable") && of == "pad"));
        }
        assert_eq!(r.session.on_msg(ClientMsg::PadOff { id: 0 }), None);
        // Power actions run for real, so only an unknown one is sent here: it is refused.
        assert!(matches!(r.session.on_msg(ClientMsg::Power { a: "launch".into() }), Some(ServerMsg::Error { code, .. }) if code == "bad_request"), "an unknown power action is refused");
    }
}
#[cfg(test)]
#[tokio::test]
async fn a_stream_starting_again_waits_for_its_old_slot() {
    let slots = Arc::new(secpar_host_core::limits::StreamSlots::default());
    let mut held: Vec<_> = (0..3).map(|_| slots.try_acquire().unwrap()).collect();
    assert!(free_slot(&slots, Duration::from_millis(50)).await.is_none(), "three others are streaming");
    let old = held.pop();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(old);
    });
    assert!(free_slot(&slots, Duration::from_secs(2)).await.is_some());
}
