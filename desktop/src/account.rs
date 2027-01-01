//! Account credentials remain on this worker; UI events never contain a bearer token.
use crate::{local_host, previews, vault};
use reqwest::{Client, Method, StatusCode};
use secpar_client::control::{Computer, Connected};
use secpar_client::pairing::Pairing;
use secpar_client::connlog;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const ORIGIN: &str = secpar_network::server::DEFAULT_ORIGIN;
/// Where to reach the account server this app uses: a self-hosted one from Settings, or Secpar's.
pub(crate) fn origin() -> String {
    secpar_home::base(&server())
}
fn server() -> String {
    secpar_network::server::normalize(&crate::client_settings::Settings::load().server).ok().flatten().unwrap_or_else(|| ORIGIN.into())
}
/// The account service's client. Plain http is allowed only for a self-hosted server on the local
/// network, which `secpar_network::server::normalize` checked when it was saved.
pub(crate) fn http(base: &str) -> reqwest::ClientBuilder {
    let client = Client::builder();
    // The port on this computer that leads to a server inside an app.
    let client = if base.starts_with("http://127.0.0.1:") { client.no_proxy() } else { client };
    client.https_only(base.starts_with("https://")).redirect(reqwest::redirect::Policy::none())
}
const CREDENTIAL: &str = "account-session";

#[derive(Clone, Deserialize, Serialize)]
pub struct User {
    pub id: String,
    pub handle: String,
    #[serde(default)]
    pub visible: bool,
    /// The version of their profile photo, or None for the initial.
    #[serde(default)]
    pub avatar: Option<String>,
}
/// One registered user who chose to appear in search.
#[derive(Clone, Default, Deserialize)]
pub struct Person {
    pub handle: String,
    pub cursor: String,
    pub relation: String,
    #[serde(default)]
    pub avatar: Option<String>,
}
/// A connection request waiting for this account's answer.
#[derive(Clone, Deserialize)]
pub struct Incoming {
    pub id: String,
    pub owner: String,
    pub guest_handle: String,
    #[serde(default)]
    pub guest_avatar: Option<String>,
    #[serde(default)]
    pub computer_name: Option<String>,
    pub state: String,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer { AllowConnection, DenyConnection, AcceptFriend, DeclineFriend }
fn default_input() -> String { "view".into() }
fn default_connect() -> String { "ask".into() }
#[derive(Clone, Deserialize, Serialize)]
pub struct Friend {
    pub id: String,
    pub handle: String,
    pub state: String,
    pub requester: String,
    #[serde(default = "default_input")]
    pub input: String,
    #[serde(default = "default_connect")]
    pub connect: String,
    /// Set by a service that allows keyboard and mouse apart. Absent means `input` decides both.
    #[serde(default)]
    pub keyboard: Option<bool>,
    #[serde(default)]
    pub mouse: Option<bool>,
    /// Whether this friend may browse your files. An older service leaves it out.
    #[serde(default)]
    pub browse: Option<bool>,
    /// Whether this friend may send their microphone to your computers. An older service leaves it out,
    /// and then the setting is not shown.
    #[serde(default)]
    pub mic: Option<bool>,
    /// The same for their camera.
    #[serde(default)]
    pub cam: Option<bool>,
    #[serde(default)]
    pub avatar: Option<String>,
}
impl Friend {
    pub fn keyboard(&self) -> bool { self.keyboard.unwrap_or(self.input == "full") }
    pub fn mouse(&self) -> bool { self.mouse.unwrap_or(self.input == "full") }
    pub fn browse(&self) -> bool { self.browse.unwrap_or(false) }
    pub fn mic(&self) -> bool { self.mic.unwrap_or(false) }
    pub fn cam(&self) -> bool { self.cam.unwrap_or(false) }
}
/// What this friend may do on the computers you host. Shown beside the name.
pub fn friend_summary(friend: &Friend) -> String {
    let control = match (friend.keyboard(), friend.mouse()) {
        (true, true) => "Keyboard and mouse",
        (true, false) => "Keyboard only",
        (false, true) => "Mouse only",
        (false, false) => "View only",
    };
    format!("{} · {control}", if friend.connect == "always" { "Any time" } else { "Ask first" })
}
/// The account and its computers as last heard from the service. Kept beside the client settings so
/// that, when the service cannot be reached, the computers still show and connect with their saved
/// keys on this network. Holds no secrets: the keys stay in the system's credential store.
#[derive(Deserialize, Serialize)]
struct Known {
    user: User,
    computers: Vec<OwnedComputer>,
    #[serde(default)]
    friends: Vec<Friend>,
    #[serde(default)]
    friend_computers: Vec<FriendComputer>,
}
fn known_path() -> Option<std::path::PathBuf> {
    crate::client_settings::path().map(|p| p.with_file_name("account-known.json"))
}
fn load_known() -> Option<Known> {
    serde_json::from_slice(&std::fs::read(known_path()?).ok()?).ok()
}
/// Saves the list when it changed since the last save; `last` holds what was written.
fn save_known(user: &User, computers: &[OwnedComputer], friends: &[Friend], shared: &[FriendComputer], last: &mut String) {
    let Ok(text) = serde_json::to_string(&Known { user: user.clone(), computers: computers.to_vec(), friends: friends.to_vec(), friend_computers: shared.to_vec() }) else { return };
    if text == *last { return; }
    if let Some(path) = known_path() {
        if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
        if std::fs::write(&path, &text).is_ok() { *last = text; }
    }
}
fn forget_known() {
    secpar_client::met::forget_all();
    if let Some(path) = known_path() { let _ = std::fs::remove_file(path); }
}
pub(crate) const UNREACHABLE: &str = "Can't reach the account service";
/// What a call that got no answer says.
const NO_ANSWER: &str = "Can't reach Secpar";
/// How long after a failed look the saved sign-in is looked for again. The vault itself waits 60 s.
const VAULT_RETRY: Duration = Duration::from_secs(65);
/// The checks at startup get this long, so the computers last heard of show before the form would.
const RESTORE_LIMIT: Duration = Duration::from_secs(9);
/// A note about something still going on. It stays until that changes; the others clear themselves.
fn standing(note: &str) -> bool { note == UNREACHABLE || note == NO_ANSWER || note.starts_with("Pairing with ") }

#[derive(Clone, Deserialize, Serialize)]
pub struct OwnedComputer {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub certificate_fp: Option<String>,
    pub linked: u8,
    pub online: u8,
    /// Who is using it now, as its host reported. An older service leaves this out.
    #[serde(default)]
    pub viewers: Vec<String>,
}
/// A computer of an accepted friend that is online and lets friends connect.
#[derive(Clone, Deserialize, Serialize)]
pub struct FriendComputer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub platform: String,
    pub owner_handle: String,
    #[serde(default)]
    pub owner_avatar: Option<String>,
    /// What the owner lets this account do there. An older service leaves these out.
    #[serde(default = "default_connect")]
    pub connect: String,
    #[serde(default)]
    pub keyboard: bool,
    #[serde(default)]
    pub mouse: bool,
    /// Whether the owner lets you browse this computer's files.
    #[serde(default)]
    pub browse: bool,
    /// Whether the owner lets you send your microphone there.
    #[serde(default)]
    pub mic: bool,
    /// The same for your camera.
    #[serde(default)]
    pub cam: bool,
}
impl FriendComputer {
    /// The owner's settings for you, in the words of the friends list.
    pub fn access(&self) -> String {
        let control = match (self.keyboard, self.mouse) {
            (true, true) => "Keyboard and mouse",
            (true, false) => "Keyboard only",
            (false, true) => "Mouse only",
            (false, false) => "View only",
        };
        format!("{} · {control}", if self.connect == "always" { "Any time" } else { "Ask first" })
    }
}
/// What a friend session needs once the owner said yes. The grant works once for 60 seconds.
#[derive(Clone)]
pub struct Grant {
    /// The account's id for the computer.
    pub computer: String,
    pub relay: String,
    pub pc: String,
    /// The computer's certificate, so the relay can't read or change what passes through it.
    pub pin: Option<[u8; 32]>,
    pub grant: String,
    pub name: String,
    pub owner_handle: String,
    pub permissions: Vec<String>,
    /// Relay credentials from the account, for when the two networks cannot reach each other.
    pub turn: Option<secpar_client::session::GuestTurn>,
}
impl Grant {
    /// For a computer this device was on before, which decides by what it last heard of its friends.
    fn without_accounts(computer: &FriendComputer) -> Option<Self> {
        let (pin, met) = secpar_client::met::without_accounts(&computer.id)?;
        let friend = met.friend?;
        Some(Self { computer: computer.id.clone(), relay: friend.relay, pc: met.pc, pin: Some(pin), grant: String::new(), name: computer.name.clone(),
            owner_handle: computer.owner_handle.clone(), permissions: friend.permissions, turn: None })
    }
    pub fn allows(&self, permission: &str) -> bool { self.permissions.iter().any(|p| p == permission) }
}
/// How a request for a friend's computer is going.
pub enum Guest {
    Waiting(String),
    Refused(String),
    Grant(Grant),
}
/// What a click on a friend's computer asks for. Keyboard and mouse are always asked for: the
/// account service keeps only what the owner allows right now, and the host follows later changes
/// in the owner's Friends tab, so a settings list that is a few seconds old cannot leave them out.
pub fn connect_permissions(computer: &FriendComputer) -> Vec<String> {
    let mut list = ["view", "audio", "gamepad", "clipboard", "keyboard", "mouse"].map(String::from).to_vec();
    // Only when the owner allows it: a service that predates the microphone refuses the name.
    if computer.mic { list.push("mic".into()); }
    if computer.cam { list.push("cam".into()); }
    list
}
/// Every permission the account service knows. One missing here refuses the whole request.
const PERMISSIONS: [&str; 10] = ["view", "audio", "gamepad", "keyboard", "mouse", "clipboard", "files", "browse", "mic", "cam"];
/// A username, or `name@server` for someone on another Secpar server.
fn valid_handle(handle: &str) -> bool {
    let (user, server) = match handle.split_once('@') {
        Some((user, server)) => (user, Some(server)),
        None => (handle, None),
    };
    (1..=30).contains(&user.len()) && user.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && server.is_none_or(|s| server_name(&s.to_ascii_lowercase()))
}
/// The permission list from a request row. The service stores lists as JSON text.
fn permission_list(value: &Value) -> Option<Vec<String>> {
    let list: Vec<String> = match value {
        Value::String(text) => serde_json::from_str(text).ok()?,
        Value::Array(_) => serde_json::from_value(value.clone()).ok()?,
        _ => return None,
    };
    (list.len() <= PERMISSIONS.len() && list.iter().all(|p| PERMISSIONS.contains(&p.as_str()))).then_some(list)
}
/// Plain words for a request that ended without a session.
fn guest_refusal(state: &str, owner: &str, was_approved: bool) -> String {
    match (state, was_approved) {
        ("rejected" | "revoked", false) => format!("@{owner} said no."),
        ("rejected" | "revoked", true) => "Access was removed.".into(),
        _ => "Request already used".into(),
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Presence { Online, Offline, Streaming, Locked }
/// Status text and dot colour for a computer card. Online is OK, streaming is ACCENT, locked and
/// "Host update required" are WARN, offline is MUTED.
pub fn computer_status(linked: bool, presence: Presence) -> (&'static str, eframe::egui::Color32) {
    let p = crate::design::c();
    if !linked { return ("Host update required", p.warn); }
    match presence {
        Presence::Streaming => ("Streaming", p.accent),
        Presence::Locked => ("Locked", p.warn),
        Presence::Online => ("", p.ok),
        Presence::Offline => ("Offline", p.muted),
    }
}
pub const NO_COMPUTERS: &str = "No computers yet";
pub const NO_OTHER_COMPUTERS: &str = "No other computers yet";
pub const INSTALL_NEXT: &str = "Install Secpar on a PC and sign in there";
pub const DOWNLOAD_URL: &str = "https://secpar.win/#downloads";
/// The computers you can connect to. The one this app is hosting from is left out: you are already
/// on it and cannot connect to yourself.
/// This machine's name, lowercased, as hosts report it to the account.
fn this_computer_name() -> Option<String> {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(windows))]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok().or_else(|| std::env::var("HOSTNAME").ok());
    name.map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty())
}
pub fn remote_computers<'a>(computers: &'a [OwnedComputer], local: Option<&str>) -> Vec<&'a OwnedComputer> {
    // One tile per computer: an installation enrolled twice keeps its name, so the
    // record that is online and linked stands for it.
    let mut shown: Vec<&OwnedComputer> = Vec::new();
    // This computer is never one to connect to, whichever of its records the account has.
    let here = local.and_then(|id| computers.iter().find(|c| c.id == id)).map(|c| c.name.to_lowercase()).or_else(this_computer_name);
    // Two that are both on with a certificate each are two computers, whatever they are called.
    let apart = |a: &OwnedComputer, b: &OwnedComputer| a.online == 1 && b.online == 1 && a.certificate_fp.is_some() && b.certificate_fp.is_some() && a.certificate_fp != b.certificate_fp;
    let own = local.and_then(|id| computers.iter().find(|c| c.id == id));
    for computer in computers.iter().filter(|c| local != Some(c.id.as_str()) && (Some(c.name.to_lowercase()) != here || own.is_some_and(|own| apart(own, c)))) {
        let rank = |c: &OwnedComputer| (c.online, c.linked);
        match shown.iter_mut().find(|s| s.name.to_lowercase() == computer.name.to_lowercase() && !apart(s, computer)) {
            Some(slot) => if rank(computer) > rank(slot) { *slot = computer; },
            None => shown.push(computer),
        }
    }
    shown
}
pub fn pairing_with(name: &str) -> String { format!("Pairing with {name}…") }
/// Power actions in a computer card's menu, with the host's names for them.
const POWER_ACTIONS: [(&str, &str); 5] = [("lock", "Lock"), ("sleep", "Sleep"), ("signout", "Sign out"), ("restart", "Restart"), ("shutdown", "Shut down")];
/// The card menu's Remove, kept with the power actions so it asks first the same way.
const REMOVE: &str = "remove";
fn power_label(action: &str) -> &'static str { POWER_ACTIONS.iter().find(|(a, _)| *a == action).map_or("Power", |(_, l)| l) }
/// How a power action went, and a credential to keep if the computer had to be paired first.
pub struct PowerDone { note: String, paired: Option<(String, String, Computer)> }
/// Connects to an owned computer, asks it for one power action and reports the answer.
fn run_power(connection: OwnedConnection, action: &'static str, name: String, ctx: eframe::egui::Context) -> std::sync::mpsc::Receiver<PowerDone> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let label = power_label(action);
        let done = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Err(_) => PowerDone { note: format!("Could not send {} to {name}", label.to_lowercase()), paired: None },
            Ok(runtime) => runtime.block_on(async {
                let device = crate::device_name();
                let (connected, paired) = match connection {
                    OwnedConnection::Cached { computer, .. } => {
                        let connected = Connected::reconnect(computer, &device).await;
                        if let Ok(c) = &connected { save_learned(c); }
                        (connected, None)
                    }
                    OwnedConnection::Pair { owner, id, pairing } => {
                        let connected = Connected::pair_lan_first(pairing, &device).await;
                        let paired = connected.as_ref().ok().map(|c| (owner, id, c.computer.clone()));
                        (connected, paired)
                    }
                };
                let note = match connected {
                    Err(error) => crate::files::explain(&error, &name).0,
                    // A first pairing lists no capabilities; any other answer must offer power.
                    Ok(c) if !c.caps.is_empty() && !c.caps.iter().any(|cap| cap == "power") => format!("{name} can't take power actions. Update Secpar there."),
                    Ok(mut c) => power_answer(&mut c.socket, action, &name, label).await,
                };
                PowerDone { note, paired }
            }),
        };
        let _ = tx.send(done);
        ctx.request_repaint();
    });
    rx
}
async fn power_answer(socket: &mut secpar_client::control::Socket, action: &str, name: &str, label: &str) -> String {
    use secpar_client::control;
    if control::send(socket, json!({"t": "power", "a": action})).await.is_err() {
        return format!("Could not send {} to {name}", label.to_lowercase());
    }
    let answer = async {
        loop {
            match control::next(socket).await {
                Ok(v) if v["t"] == "ok" && v["of"] == "power" => return Ok(()),
                Ok(v) if v["t"] == "error" => return Err(v["msg"].as_str().unwrap_or("the action failed").to_string()),
                Ok(_) => continue,
                // Sleep, restart and shut down may close the connection before an answer.
                Err(_) => return Ok(()),
            }
        }
    };
    match tokio::time::timeout(Duration::from_secs(10), answer).await {
        Ok(Ok(())) | Err(_) => format!("{label} sent to {name}"),
        Ok(Err(error)) => format!("{name} could not {}: {error}", label.to_lowercase()),
    }
}
pub enum OwnedConnection {
    /// `id` is the account's id for the computer. The credential's own id is the host's, a different one.
    Cached { owner: String, id: String, computer: Computer },
    Pair { owner: String, id: String, pairing: Pairing },
}
/// After Block the person leaves every list at once.
pub const BLOCKED_NOTE: &str = "Blocked";
pub enum Action {
    Invite(String),
    Accept(String),
    Remove(String),
    Block(String),
    Unblock(String),
    /// Keyboard and mouse ("view" or "full") and connect policy ("ask" or "always") for one friend.
    Setting { id: String, input: Option<&'static str>, connect: Option<&'static str> },
    /// Keyboard and mouse, each on its own.
    Input { id: String, keyboard: Option<bool>, mouse: Option<bool>, browse: Option<bool> },
    /// Whether this friend may send their microphone to your computers.
    Mic { id: String, on: bool },
    /// Whether this friend may send their camera to your computers.
    Cam { id: String, on: bool },
}
pub enum Command {
    /// The account service says something changed: fetch the lists again, quietly.
    Changed,
    HostRefresh,
    LinkHost,
    UnlinkHost,
    /// One call of the in-app sign-in form.
    Auth(crate::signin::Request),
    Refresh,
    Action(Action),
    SignOut,
    ConnectOwned(String),
    RememberOwned { owner: String, id: String, computer: Computer },
    Search(String),
    SetVisible(bool),
    /// A new profile photo, already squared and shrunk (see avatars::prepare).
    SetPhoto(Vec<u8>),
    RemovePhoto,
    Answer(Answer, String),
    RequestGuest { computer: FriendComputer, permissions: Vec<String> },
    CancelGuest,
    ForgetOwned { owner: String, id: String },
    /// Takes a computer that is gone (uninstalled, wiped, sold) off the account for good.
    RemoveComputer(String),
    /// Two-step sign-in and Sign out everywhere, from Settings.
    Security(crate::security::Call),
}
pub enum Event {
    Host(Result<local_host::State, String>),
    SignedOut(String),
    /// The answer to a sign-in form call. `result` carries the words to show on failure.
    Auth { route: &'static str, result: Result<(), String> },
    SignedIn {
        user: User,
        friends: Vec<Friend>,
        blocked: Vec<User>,
        note: String,
    },
    Message(String),
    Busy(bool),
    /// No saved sign-in to check (sent once at startup).
    NothingToRestore,
    StorageNote(String),
    Owned(Vec<OwnedComputer>),
    OwnedConnection(OwnedConnection),
    Directory(Result<Vec<Person>, String>),
    Live { friends: Vec<Friend>, requests: Vec<Incoming> },
    FriendComputers(Vec<FriendComputer>),
    /// A new picture for a friend computer card, or `None` when the preview ended.
    FriendPreview { id: String, image: Option<previews::Picture> },
    Guest(Guest),
    Security(crate::security::Answer),
}

pub struct Panel {
    host: Option<Result<local_host::State, String>>,
    /// The account id of this computer from the last answer of the local host. A later failed
    /// answer does not clear it, so this computer stays out of its own list.
    local_computer: Option<String>,
    pub user: Option<User>,
    pub computers: Vec<OwnedComputer>,
    pub owned_connection: Option<OwnedConnection>,
    owned_unwanted: bool,
    /// The next owned connection is for the Files page, not for a stream.
    files_wanted: bool,
    pub files_connection: Option<OwnedConnection>,
    /// The next owned connection carries a power action: (action, computer name, where to repaint).
    power_wanted: Option<(&'static str, String, eframe::egui::Context)>,
    /// A power action picked from a card's menu, waiting for Confirm: (id, name, action).
    power_pick: Option<(String, String, &'static str)>,
    power_done: Option<std::sync::mpsc::Receiver<PowerDone>>,
    pub signed_out: bool,
    /// A saved sign-in is still being checked. The Computers page shows nothing clickable until
    /// it settles, so the list doesn't change under the pointer (a click meant for one computer
    /// landed on a friend's computer that appeared in its place).
    pub restoring: bool,
    /// An unreachable account service holds the page at most this long before the form shows.
    restore_until: Instant,
    previews: previews::Previews,
    textures: previews::Cache<previews::Pic>,
    friends: Vec<Friend>,
    blocked: Vec<User>,
    form: crate::signin::Form,
    /// Settings > General > Security: two-step sign-in and Sign out everywhere.
    security: crate::security::Panel,
    /// A photo being picked and shrunk on its own thread: the JPEG, None when cancelled, or why not.
    photo_pick: Option<std::sync::mpsc::Receiver<Result<Option<Vec<u8>>, String>>>,
    /// The last note came from a photo change, so Settings shows it under the account.
    photo_note: bool,
    /// Pictures from friends' previews waiting to become textures.
    friend_frames: Vec<(String, Option<previews::Picture>)>,
    note: String,
    query: String,
    asked: Option<String>,
    query_at: Option<Instant>,
    people: Vec<Person>,
    /// Searches the account service has not answered yet.
    searching: usize,
    requests: Vec<Incoming>,
    friend_computers: Vec<FriendComputer>,
    /// The computer shown large beside the list, by id.
    selected: Option<String>,
    /// Friends asked to show a friend's computers on Computers.
    show_computers: bool,
    /// The friend shown beside the list on Friends, by id.
    friend_selected: Option<String>,
    /// Filters the computer list.
    pub computer_filter: String,
    /// The computer streamed last, by id, from the client settings.
    pub last_computer: String,
    /// Computers sent a wake packet a moment ago.
    waking: crate::wake::Waking,
    guest_waiting: Option<String>,
    /// The friend's computer asked for, by id. An answer about any other one comes too late.
    guest_wanted: Option<String>,
    /// Why a friend's computer did not open, for a request made from a running stream.
    pub guest_refused: Option<String>,
    /// Set by the window: a session is open, so no second one starts.
    pub session_open: bool,
    /// Taken by the window, which opens the session.
    pub guest_grant: Option<Grant>,
    busy: bool,
    tx: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
}
const TIP_THIS_PC: &str = "Puts this PC in the Computers list of your other devices.";
impl Panel {
    pub fn new(ctx: eframe::egui::Context) -> Self {
        #[allow(unused_variables)]
        let preview_ctx = ctx.clone();
        let (tx, events) = {
            #[cfg(feature = "ui-review")]
            if std::env::var_os("SECPAR_REVIEW_SCREENSHOT_TO").is_some() || std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.starts_with("stream") && p.contains("owned")) {
                let (tx, _rx) = mpsc::channel(1);
                let (_events, rx) = mpsc::channel(1);
                let sample =
                    std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.ends_with("-sample"));
                let own = "00000000-0000-4000-8000-000000000001".to_string();
                let mut sample_panel = Self {
                    host: Some(Ok(
                        if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p=="host-sample" || p.contains("owned")) {
                            local_host::State {
                                computer: Some("00000000-0000-4000-8000-000000000010".into()),
                                owner: Some(own.clone()),
                                online: true,
                                note: String::new(),
                            }
                        } else {
                            local_host::State::default()
                        },
                    )),
                    computers: if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("owned")) {
                        let long=std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("long"));
                        let mut list=vec![("00000000-0000-4000-8000-000000000010","Studio PC","windows",1),("00000000-0000-4000-8000-000000000011","Linux laptop","linux",1),("00000000-0000-4000-8000-000000000012","Workshop","linux",0)];
                        if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p|p.contains("only")) { list.truncate(1); }
                        if long {
                            list[1].1="Brother's Gaming Laptop (Linux)";
                            list.extend([("00000000-0000-4000-8000-000000000013","Living room media center","windows",1),("00000000-0000-4000-8000-000000000014","Dad's old desktop","windows",0),("00000000-0000-4000-8000-000000000015","Office build server","linux",1),("00000000-0000-4000-8000-000000000016","Garage PC","windows",1)]);
                        }
                        list.into_iter().map(|(id,name,platform,online)|OwnedComputer{id:id.into(),name:name.into(),platform:platform.into(),certificate_fp:Some("ab".repeat(32)),linked:1,online,viewers:vec![]}).collect()
                    }else{vec![]},
                    owned_connection: None,
                    owned_unwanted: false,
                    files_wanted: false,
                    power_wanted: None,
                    // owned-remove-sample: Remove on the offline computer, asking first.
                    power_pick: std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("remove"))
                        .then(|| ("00000000-0000-4000-8000-000000000012".to_string(), "Workshop".to_string(), REMOVE)),
                    power_done: None,
                    files_connection: None,
                    signed_out: false,
                    restoring: false,
                    restore_until: Instant::now(),
                    previews: review_pings(),
                    textures: review_textures(&ctx),
                    local_computer: None,
                    user: sample.then(|| User {
                        id: own.clone(),
                        handle: "Player".into(),
                        visible: true,
                        avatar: crate::avatars::review_photos(),
                    }),
                    friends: if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("friends-mock")) {
                        // The Friends mock's people: three online, two offline, one asking.
                        let f = |n: u8, handle: &str, state: &str| Friend { id: format!("00000000-0000-4000-8000-0000000001{n:02}"), handle: handle.into(), state: state.into(),
                            requester: if state == "pending" { "someone".into() } else { own.clone() }, input: "full".into(), connect: "ask".into(), keyboard: None, mouse: None, browse: None, mic: Some(false), cam: Some(true), avatar: None };
                        vec![f(1, "Jamie", "accepted"), f(2, "Rook", "accepted"), f(3, "Sasha", "accepted"), f(4, "Dee", "accepted"), f(5, "Kofi", "accepted"), f(6, "Milo", "pending")]
                    } else if sample {
                        vec![
                            Friend {
                                id: "00000000-0000-4000-8000-000000000002".into(),
                                handle: "Jamie".into(),
                                state: "accepted".into(),
                                requester: own.clone(),
                                input: "view".into(),
                                connect: "ask".into(),
                                keyboard: None,
                                mouse: None,
                                browse: None,
                                mic: None, cam: None, avatar: None,
                            },
                            Friend {
                                id: "00000000-0000-4000-8000-000000000003".into(),
                                handle: "Morgan".into(),
                                state: "pending".into(),
                                requester: "00000000-0000-4000-8000-000000000003".into(),
                                input: "view".into(),
                                connect: "ask".into(),
                                keyboard: None,
                                mouse: None,
                                browse: None,
                                mic: None, cam: None, avatar: None,
                            },
                            Friend {
                                id: "00000000-0000-4000-8000-000000000004".into(),
                                handle: "Riley".into(),
                                state: "pending".into(),
                                requester: own.clone(),
                                input: "view".into(),
                                connect: "ask".into(),
                                keyboard: None,
                                mouse: None,
                                browse: None,
                                mic: None, cam: None, avatar: None,
                            },
                        ]
                    } else {
                        vec![]
                    },
                    blocked: vec![],
                    form: Default::default(), security: crate::security::Panel::review(), photo_pick: None, photo_note: false,
                    friend_frames: Vec::new(),
                    note: if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("blocked-note")) { BLOCKED_NOTE.into() } else { String::new() },
                    query: String::new(),
                    asked: None,
                    query_at: None,
                    people: vec![],
                    searching: 0,
                    requests: vec![],
                    busy: false,
                    friend_computers: if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("owned")) {
                        vec![
                            FriendComputer { id: "00000000-0000-4000-8000-000000000020".into(), name: "Jamie's desktop".into(), platform: "windows".into(), owner_handle: "Jamie".into(), owner_avatar: None, connect: "always".into(), keyboard: true, mouse: true, browse: false, mic: false, cam: false },
                            FriendComputer { id: "00000000-0000-4000-8000-000000000021".into(), name: "Riley's laptop".into(), platform: "linux".into(), owner_handle: "Riley".into(), owner_avatar: None, connect: "ask".into(), keyboard: false, mouse: false, browse: false, mic: false, cam: false },
                        ]
                    } else if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("friends-mock")) {
                        [("GAMER-PC", "Jamie", 40), ("Office", "Jamie", 41), ("Laptop", "Jamie", 42), ("ROOK-RIG", "Rook", 43), ("HTPC", "Rook", 44), ("STUDIO", "Sasha", 45)].iter()
                            .map(|(name, owner, n)| FriendComputer { id: format!("00000000-0000-4000-8000-0000000000{n}"), name: (*name).into(), platform: "windows".into(), owner_handle: (*owner).into(), owner_avatar: None, connect: "always".into(), keyboard: true, mouse: true, browse: false, mic: false, cam: false }).collect()
                    } else if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("friends-many")) {
                        // A friend with more computers than fit, to check the page scrolls.
                        (0..7).map(|i| FriendComputer { id: format!("00000000-0000-4000-8000-0000000000{:02}", 30 + i), name: format!("Jamie's PC {}", i + 1), platform: "windows".into(), owner_handle: "Jamie".into(), owner_avatar: None, connect: "always".into(), keyboard: true, mouse: true, browse: false, mic: false, cam: false }).collect()
                    } else {
                        Vec::new()
                    },
                                        selected: std::env::var("SECPAR_REVIEW_PAGE").ok().filter(|p| p.contains("offline-owned")).map(|_| "00000000-0000-4000-8000-000000000012".into()), show_computers: false, friend_selected: std::env::var("SECPAR_REVIEW_PAGE").ok().filter(|p| p.contains("friend-open")).map(|p| if p.contains("offline") { "00000000-0000-4000-8000-000000000104".into() } else { "00000000-0000-4000-8000-000000000101".into() }), computer_filter: String::new(), last_computer: String::new(),
                    waking: Default::default(),
                    guest_waiting: None,
                    guest_wanted: None,
                    guest_refused: None,
                    session_open: false,
                    guest_grant: None,
                    tx,
                    events: rx,
                };
                sample_panel.stress();
                return sample_panel;
            }
            start(ctx)
        };
        Self {
            host: None,
            local_computer: None,
            computers: vec![],
            owned_connection: None,
            owned_unwanted: false,
            files_wanted: false,
            power_wanted: None,
            power_pick: None,
            power_done: None,
            files_connection: None,
            signed_out: false,
            restoring: true,
            restore_until: Instant::now() + Duration::from_secs(10),
            previews: previews::Previews::new(preview_ctx),
            textures: Default::default(),
            user: None,
            friends: vec![],
            blocked: vec![],
            form: Default::default(), security: Default::default(), photo_pick: None, photo_note: false,
            friend_frames: Vec::new(),
            note: String::new(),
            query: String::new(),
            asked: None,
            query_at: None,
            people: vec![],
            searching: 0,
            requests: vec![],
            friend_computers: Vec::new(),
                        selected: None, show_computers: false, friend_selected: None, computer_filter: String::new(), last_computer: String::new(),
            waking: Default::default(),
            guest_waiting: None,
            guest_wanted: None,
            guest_refused: None,
            session_open: false,
            guest_grant: None,
            busy: false,
            tx,
            events,
        }
    }
    /// Layout review: SECPAR_REVIEW_STRESS=long,many,... pushes a sample page to its limits. The
    /// longest names the servers take (30 for a person, 80 for a computer, person@server for a
    /// friend elsewhere), long lists, and the states a sample never shows.
    #[cfg(feature = "ui-review")]
    fn stress(&mut self) {
        let Ok(kinds) = std::env::var("SECPAR_REVIEW_STRESS") else { return };
        let on = |kind: &str| kinds.split(',').any(|k| k == kind);
        let id = |n: usize| format!("00000000-0000-4000-8000-{n:012}");
        if on("many") {
            for i in 0..14 {
                self.computers.push(OwnedComputer { id: id(500 + i), name: format!("Rack node {}", i + 1), platform: if i % 2 == 0 { "linux" } else { "windows" }.into(),
                    certificate_fp: Some("ab".repeat(32)), linked: 1, online: u8::from(i % 3 != 0), viewers: vec![] });
            }
            let own = id(1);
            for i in 0..24 {
                self.friends.push(Friend { id: id(600 + i), handle: format!("player_{:02}", i + 1), state: if i % 8 == 7 { "pending" } else { "accepted" }.into(),
                    requester: if i % 16 == 7 { own.clone() } else { id(600 + i) }, input: "full".into(), connect: "ask".into(), keyboard: None, mouse: None, browse: None, mic: None, cam: None, avatar: None });
            }
        }
        if on("long") {
            const NAME: &str = "Upstairs spare bedroom gaming and video editing workstation with two screens 02";
            for (i, c) in self.computers.iter_mut().enumerate() { if i % 2 == 0 { c.name = NAME.into(); } }
            for (i, c) in self.friend_computers.iter_mut().enumerate() { c.name = NAME.into(); c.owner_handle = if i == 0 { "the_longest_handle_anyone_has_1@secpar.home-server.example.org" } else { "the_longest_handle_anyone_has_1" }.into(); }
            for (i, f) in self.friends.iter_mut().enumerate() { f.handle = if i % 2 == 0 { "the_longest_handle_anyone_has_1@secpar.home-server.example.org" } else { "the_longest_handle_anyone_has_1" }.into(); }
            if let Some(user) = &mut self.user { user.handle = "the_longest_handle_anyone_has_1".into(); }
        }
        if on("nobody") { self.friends.clear(); self.friend_computers.clear(); }
        if on("busy") { self.busy = true; }
        // The add field with something typed: people found, no one found, someone on another server.
        if let Some(query) = std::env::var("SECPAR_REVIEW_FRIEND_QUERY").ok().filter(|_| on("search")) {
            if on("found") {
                self.people = [("jamie", "friend"), ("jamie_2", "none"), ("the_longest_handle_anyone_has_1", "none"), ("jam_session", "requested"), ("jammer", "asked")].iter()
                    .map(|(handle, relation)| Person { handle: (*handle).into(), relation: (*relation).into(), ..Default::default() }).collect();
            }
            self.asked = Some(query.clone());
            self.query = query;
        }
        if on("asks") {
            for (i, name) in ["GAMER-PC", "Upstairs spare bedroom gaming and video editing workstation with two screens 02"].iter().enumerate() {
                self.requests.push(serde_json::from_value(serde_json::json!({"id": id(700 + i), "owner": id(1), "state": "pending", "guest_handle": "the_longest_handle_anyone_has_1", "computer_name": name})).expect("a request row"));
            }
        }
        if on("blocked") { for i in 0..3 { self.blocked.push(User { id: id(720 + i), handle: format!("blocked_{i}"), visible: true, avatar: None }); } }
        if on("watching") {
            let viewers = self.friends.iter().map(|f| f.handle.clone()).collect();
            self.computers.push(OwnedComputer { id: id(730), name: "Upstairs spare bedroom gaming workstation with two screens".into(), platform: "windows".into(), certificate_fp: None, linked: 1, online: 1, viewers });
        }
        if on("restoring") { self.user = None; self.restoring = true; self.restore_until = Instant::now() + Duration::from_secs(600); }
        if on("signedout") { self.user = None; self.computers.clear(); self.friends.clear(); self.friend_computers.clear(); }
        if on("note") { self.note = std::env::var("SECPAR_REVIEW_ACCOUNT_NOTE").unwrap_or_else(|_| "Secpar's account server isn't answering".into()); }
        if on("waiting") { self.guest_waiting = self.friend_computers.first().map(|c| c.owner_handle.clone()); }
        if on("longest") { if let Some(c) = self.computers.get_mut(1) { c.name = "Upstairs spare bedroom gaming and video editing workstation with two screens 02".into(); } }
        if on("confirm") { self.power_pick = self.computers.get(1).map(|c| (c.id.clone(), c.name.clone(), "shutdown")); }
        if on("filter") { self.computer_filter = "zzz".into(); }
        if on("reason") { self.user = None; self.form.reset(); self.form.info = "Signed out. Sign in again".into(); }
        for (kind, step) in [("signup", crate::signin::Step::SignUp), ("code", crate::signin::Step::Code { reset: false }), ("reset", crate::signin::Step::Code { reset: true }),
            ("forgot", crate::signin::Step::Forgot), ("twostep", crate::signin::Step::TwoStep), ("server", crate::signin::Step::Server), ("ownserver", crate::signin::Step::SignIn)] {
            if on(kind) { self.user = None; self.form.review(step); }
        }
        if on("storage") { self.note = ("Couldn't save your sign-in on this computer".into()); }
    }
    /// Settings, Account: who is signed in, whether others can find them, and Sign out.
    pub fn account_ui(&mut self, ui: &mut eframe::egui::Ui) {
        use crate::design;
        use eframe::egui;
        match self.user.clone() {
            Some(user) => {
                // Who you are on one card, as in the mock: avatar, name, what the account holds, Sign out.
                design::surface().inner_margin(egui::Margin { left: 16, right: 16, top: 14, bottom: 10 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(done) = self.photo_pick.as_ref().and_then(|rx| rx.try_recv().ok()) {
                        self.photo_pick = None;
                        match done {
                            Ok(Some(jpeg)) => { self.note.clear(); self.photo_note = true; self.send(Command::SetPhoto(jpeg)) }
                            Ok(None) => {}
                            Err(note) => { self.note = note; self.photo_note = true; }
                        }
                    }
                    let picking = self.photo_pick.is_some();
                    let has_photo = user.avatar.is_some();
                    let mut pick = false;
                    ui.horizontal(|ui| {
                        let face = design::avatar(ui, &user.handle, 44., if self.busy || picking { egui::Sense::hover() } else { egui::Sense::click() });
                        if face.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Change photo").clicked() { pick = true; }
                        ui.add_space(4.);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.;
                            // Room for Sign out: a username can be 30 letters.
                            ui.set_max_width((ui.available_width() - 104.).max(60.));
                            ui.add(egui::Label::new(egui::RichText::new(format!("@{}", user.handle)).font(design::display(20.))).truncate());
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.;
                                let enabled = !self.busy && !picking;
                                let label = if picking { "Opening…" } else if has_photo { "Change photo" } else { "Add photo" };
                                if ui.add_enabled(enabled, egui::Label::new(egui::RichText::new(label).size(12.5).color(design::c().accent)).sense(egui::Sense::click()))
                                    .on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { pick = true; }
                                if has_photo && ui.add_enabled(enabled, egui::Label::new(egui::RichText::new("Remove").size(12.5).color(design::c().muted)).sense(egui::Sense::click()))
                                    .on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { self.note.clear(); self.photo_note = true; self.send(Command::RemovePhoto); }
                            });
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add_enabled(!self.busy, design::pill("Sign out", false).min_size(egui::vec2(96., design::CONTROL))).clicked() { self.send(Command::SignOut); }
                        });
                    });
                    if pick && !self.busy && !picking { self.photo_note = false; self.pick_photo(ui.ctx().clone()); }
                    // Without the row below there is nowhere else to say it.
                    let here = self.photo_note || !cfg!(any(windows, target_os = "linux"));
                    if here && !self.note.is_empty() {
                        ui.label(egui::RichText::new(&self.note).size(12.5).color(design::c().muted));
                    }
                    ui.add_space(6.);
                    let mut visible = user.visible;
                    let changed = ui.add_enabled_ui(!self.busy, |ui| design::tip(ui, "People can find your username when they add a friend.", |ui| design::switch_row(ui, &mut visible, "Show me in search"))).inner;
                    if changed { self.photo_note = false; self.send(Command::SetVisible(visible)); }
                    // This PC's link to the account, where this app can host.
                    if cfg!(any(windows, target_os = "linux")) { self.host_rows(ui); }
                });
                ui.add_space(8.);
                if let Some(call) = self.security.ui(ui, self.busy) { self.send(Command::Security(call)); }
            }
            None => design::group(ui, "Account", |ui| {
                design::row(ui, "Not signed in", |ui| {
                    if ui.add(design::pill("Sign in", false)).clicked() { self.show_computers = true; }
                });
            }),
        }
    }
    /// The system picker on its own thread, then the picture squared and shrunk there too.
    fn pick_photo(&mut self, ctx: eframe::egui::Context) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.photo_pick = Some(rx);
        self.note.clear();
        std::thread::spawn(move || {
            let result = crate::dialogs::pick_image().and_then(|path| path.map(|p| crate::avatars::prepare(&p)).transpose());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    pub fn refresh(&mut self) { if self.user.is_some() { self.send(Command::Refresh); } }
    pub fn sign_out(&mut self) { self.send(Command::SignOut); }
    /// Hands a command to the worker. False when it has too much waiting already.
    fn offer(&mut self, command: Command) -> bool {
        let sent = self.tx.try_send(command).is_ok();
        if sent {
            self.busy = true;
        } else {
            self.note = "Still working…".into();
        }
        sent
    }
    fn send(&mut self, command: Command) { self.offer(command); }
    /// Asks the account worker for a connection to an owned computer, then sends it a power action.
    fn start_power(&mut self, ctx: &eframe::egui::Context, id: String, name: String, action: &'static str) {
        self.note.clear();
        self.files_wanted = false;
        self.power_wanted = Some((action, name, ctx.clone()));
        self.send(Command::ConnectOwned(id));
    }
    pub fn connect_owned(&mut self, id: String) { self.cancel_guest(); self.note.clear(); self.owned_unwanted = false; self.files_wanted = false; self.power_wanted = None; self.send(Command::ConnectOwned(id)); }
    /// The connection asked for is not wanted any more: its credential is dropped when it comes.
    pub fn drop_owned_connection(&mut self) { self.owned_unwanted = true; self.owned_connection = None; }
    /// Same as `connect_owned`, but the credential goes to the Files page instead of a stream.
    pub fn connect_owned_for_files(&mut self, id: String) {
        self.note.clear();
        self.files_wanted = true;
        self.power_wanted = None;
        self.send(Command::ConnectOwned(id));
    }
    /// What the account worker last said, such as pairing progress or why a request failed.
    pub fn note(&self) -> &str { &self.note }
    /// Computers the Files page can open: the other computers on the account.
    pub fn picks(&self) -> Vec<crate::files::Pick> {
        if self.user.is_some() {
            remote_computers(&self.computers, self.local_id()).into_iter()
                .map(|c| crate::files::Pick { id: c.id.clone(), name: c.name.clone(), ready: c.online == 1 && c.linked == 1, saved: None })
                .collect()
        } else { vec![] }
    }
    pub fn remember_owned(&mut self, owner: String, id: String, computer: Computer) {
        self.send(Command::RememberOwned { owner, id, computer });
    }
    /// Drops a saved credential the computer no longer accepts, so the next connection pairs again.
    pub fn forget_owned(&mut self, owner: String, id: String) {
        self.send(Command::ForgetOwned { owner, id });
    }
    /// Takes new preview frames and tells the preview worker which computers to watch. A computer
    /// being streamed, this computer and offline ones get no preview. `seen`: the pictures are on
    /// screen. Without that the hosts take none, and the last ones stay for when they are back.
    pub fn sync_previews(&mut self, ctx: &eframe::egui::Context, streaming: Option<&str>, seen: bool) {
        self.previews.drawn(seen);
        let local = match &self.host { Some(Ok(state)) => state.computer.as_deref(), _ => self.local_computer.as_deref() };
        let owner = self.user.as_ref().map(|user| user.id.as_str());
        let shown = |c: &OwnedComputer| c.online == 1 && c.linked == 1 && Some(c.id.as_str()) != local && Some(c.id.as_str()) != streaming;
        let targets = owner.map(|owner| {
            self.computers.iter().filter(|c| shown(c)).filter_map(|c| {
                let fingerprint = secpar_client::pairing::fingerprint(c.certificate_fp.as_deref()?).ok()?;
                Some(previews::Target { id: c.id.clone(), key: owned_key(owner, &c.id).ok()?, fingerprint })
            }).collect::<Vec<_>>()
        });
        let targets = targets.unwrap_or_default();
        self.previews.set(previews::Wanted { targets });
        let mut updates = self.previews.take();
        updates.extend(std::mem::take(&mut self.friend_frames));
        self.textures.apply(updates, |id, image| previews::Pic::load(ctx, &format!("preview {id}"), image));
        let computers = &self.computers;
        let friends = &self.friend_computers;
        self.textures.retain(|id| computers.iter().any(|c| c.id == id && shown(c)) || friends.iter().any(|c| c.id == id));
    }
    /// The newest preview picture of a computer, if it gave one.
    pub fn preview(&self, id: &str) -> Option<&previews::Pic> {
        self.textures.get(id)
    }
    /// The latest round trip to a computer that is being watched.
    pub fn ping(&self, id: &str) -> Option<u16> { self.previews.pings(id).into_iter().rev().flatten().next() }
    /// The computer this app hosts from, when the local host is linked to the account.
    pub fn local_id(&self) -> Option<&str> {
        match &self.host { Some(Ok(state)) => state.computer.as_deref(), _ => self.local_computer.as_deref() }
    }
    /// Asks the owner's account for access to a friend's computer and connects once it is given.
    pub fn connect_friend(&mut self, computer: FriendComputer) {
        let permissions = connect_permissions(&computer);
        self.request_guest(computer, permissions);
    }
    fn request_guest(&mut self, computer: FriendComputer, permissions: Vec<String>) {
        let (id, owner) = (computer.id.clone(), computer.owner_handle.clone());
        self.guest_refused = None;
        if self.tx.try_send(Command::RequestGuest { computer, permissions }).is_ok() {
            self.guest_waiting = Some(owner);
            self.guest_wanted = Some(id);
        } else {
            self.guest_ended("Still working…".into());
        }
    }
    /// Takes back a request for a friend's computer. An answer still on its way is ignored.
    pub fn cancel_guest(&mut self) {
        if self.guest_wanted.take().is_some() { let _ = self.tx.try_send(Command::CancelGuest); }
        self.guest_waiting = None;
        self.guest_grant = None;
        self.guest_refused = None;
    }
    /// The request ended without a session. During a stream the stream says so, not this page.
    fn guest_ended(&mut self, note: String) {
        self.guest_waiting = None;
        self.guest_wanted = None;
        if self.session_open { self.guest_refused = Some(note); } else { self.note = note; }
    }
    /// Friends' computers that can be opened now, in the order of the Computers page.
    pub fn friends_computers(&self) -> Vec<&FriendComputer> {
        let mut list: Vec<_> = self.friend_computers.iter().collect();
        list.sort_by_key(|c| c.owner_handle.to_lowercase());
        list
    }
    /// "Computers nearby" was pressed on the sign-in screen.
    pub fn take_nearby(&mut self) -> bool { std::mem::take(&mut self.form.nearby) }
    /// The sign in, sign up and recovery form.
    pub fn sign_in_ui(&mut self, ui: &mut eframe::egui::Ui) {
        // One narrow column in the middle of the page, like the other apps' sign in.
        let width = ui.available_width().min(340.);
        ui.add_space(((ui.available_height() - 330.) / 3.).clamp(8., 80.));
        ui.vertical_centered(|ui| {
            ui.allocate_ui_with_layout(eframe::egui::vec2(width, 0.), eframe::egui::Layout::top_down(eframe::egui::Align::Min), |ui| {
                ui.set_width(width);
                if let Some(request) = self.form.ui(ui, self.busy) {
                    self.send(Command::Auth(request));
                }
            });
        });
    }
    pub fn computers_ui(&mut self, ui: &mut eframe::egui::Ui, quality: &mut dyn FnMut(&mut eframe::egui::Ui)) -> Option<String> {
        let mut files = None;
        use crate::design;
        use eframe::egui;
        ui.add_space(4.);
        if self.restoring && Instant::now() >= self.restore_until {
            self.restoring = false;
        }
        if self.restoring {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
            ui.label(egui::RichText::new("Signing in…").color(design::c().muted));
            return None;
        }
        if self.user.is_none() {
            self.sign_in_ui(ui);
        }
        if self.user.is_some() {
            let mut connect = None;
            // What the last action did or why it failed, on the same banner as on Friends. It sat under
            // the computers before, out of sight.
            if !self.note.is_empty() {
                let note = self.note.clone();
                let expired = !standing(&note) && design::notice_expired(ui, &note);
                design::banner(ui, crate::icons::Icon::Display, egui::RichText::new(note).size(13.), |ui| {
                    self.note_button(ui, expired);
                });
                ui.add_space(8.);
            }
            let waiting = self.guest_flow_ui(ui);
            let shown = remote_computers(&self.computers,self.local_id());
            // Your computers first, then friends' computers you are paired with,
            // all as tiles with their screens.
            struct Tile { name: String, status: String, color: egui::Color32, platform: &'static str, preview: Option<previews::Pic>, connect: bool, files: bool, friend: Option<usize>, id: String, power: bool, removable: bool, wake: bool }
            let platform_name = |p: &str| match p { "windows" => "Windows", "linux" => "Linux", "macos" => "macOS", _ => "" };
            let mut tiles: Vec<Tile> = shown.iter().map(|computer| {
                let presence = if computer.online == 1 { Presence::Online } else { Presence::Offline };
                let (status, color) = computer_status(computer.linked == 1, presence);
                let status = if computer.online != 1 && self.waking.is(&computer.id) { "Waking…" } else { status };
                // Who is on it now, after its state.
                let status = if computer.online == 1 && !computer.viewers.is_empty() {
                    computer.viewers.join(", ")
                } else { status.to_string() };
                Tile {
                    name: computer.name.clone(), status, color, platform: platform_name(&computer.platform),
                    preview: self.textures.get(&computer.id).filter(|_| computer.online == 1).cloned(),
                    connect: !self.busy && computer.linked == 1 && computer.online == 1,
                    files: !self.busy && computer.linked == 1 && computer.online == 1,
                    friend: None, id: computer.id.clone(),
                    // Windows and Linux hosts take power actions from their owner's devices.
                    power: !self.busy && computer.linked == 1 && computer.online == 1 && matches!(computer.platform.as_str(), "windows" | "linux"),
                    // A computer that is gone (uninstalled, wiped, sold) can be taken off the account.
                    removable: !self.busy && computer.online != 1,
                    wake: computer.linked == 1 && computer.online != 1 && crate::wake::can(&computer.id),
                }
            }).collect();
            if !waiting {
                // Grouped by friend, so each friend's computers sit under their name.
                let mut order: Vec<usize> = (0..self.friend_computers.len()).collect();
                order.sort_by_key(|&i| self.friend_computers[i].owner_handle.to_lowercase());
                for index in order {
                    let computer = &self.friend_computers[index];
                    let enabled = !self.busy && !self.session_open;
                    tiles.push(Tile {
                        name: computer.name.clone(), status: computer.access(), color: design::c().ok,
                        platform: platform_name(&computer.platform), preview: self.textures.get(&computer.id).cloned(),
                        connect: enabled, files: enabled, friend: Some(index), id: computer.id.clone(), power: false, removable: false, wake: false,
                    });
                }
            }
            let mut actions = Vec::new();
            let mut power_pick = None;
            let mut menu_files = None;
            // Files has its own button on the large card; on a small tile Connect has that place.
            fn tile_menu(ui: &mut egui::Ui, tile: &Tile, files: bool, power: &mut Option<(String, String, &'static str)>, open: &mut Option<(Option<usize>, String)>) {
                ui.menu_button("…", |ui| {
                    if files && tile.files && ui.button("Files").clicked() { *open = Some((tile.friend, tile.id.clone())); ui.close(); }
                    if tile.power {
                        for (action, label) in POWER_ACTIONS {
                            if ui.button(label).clicked() { *power = Some((tile.id.clone(), tile.name.clone(), action)); ui.close(); }
                        }
                    }
                    if tile.removable && ui.button("Remove").clicked() { *power = Some((tile.id.clone(), tile.name.clone(), REMOVE)); ui.close(); }
                });
            }
            // Wide enough: the list on the left, the chosen computer large on the right.
            let split = ui.available_width() >= 540. && !tiles.is_empty();
            if split {
                // Opens on the computer streamed last, else the first one that can connect.
                let chosen = self.selected.as_ref().and_then(|id| tiles.iter().position(|t| &t.id == id))
                    .or_else(|| tiles.iter().position(|t| !self.last_computer.is_empty() && t.id == self.last_computer))
                    .or_else(|| tiles.iter().position(|t| t.connect)).unwrap_or(0);
                let list_w = (ui.available_width() * 0.34).clamp(200., 280.);
                let mut pick = None;
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(egui::vec2(list_w, 0.), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(list_w);
                        ui.spacing_mut().item_spacing.y = 2.;
                        // A long list gets a filter; a short one is read at a glance.
                        if tiles.len() >= 5 {
                            design::search(ui, &mut self.computer_filter, "Find a computer");
                            ui.add_space(2.);
                        }
                        let filter = self.computer_filter.trim().to_lowercase();
                        let both = tiles.iter().any(|t| t.friend.is_some());
                        if tiles.len() >= 5 && !tiles.iter().any(|t| t.name.to_lowercase().contains(&filter)) { ui.weak("None found"); }
                        let mut heading: Option<String> = None;
                        for (index, tile) in tiles.iter().enumerate() {
                            if tiles.len() >= 5 && !filter.is_empty() && !tile.name.to_lowercase().contains(&filter) { continue; }
                            // Yours first, then each friend's computers under their name.
                            let owner = tile.friend.and_then(|i| self.friend_computers.get(i)).map(|c| c.owner_handle.as_str());
                            let part = match owner { Some(handle) => format!("@{handle}"), None => "Yours".into() };
                            if both && heading.as_deref() != Some(part.as_str()) { design::list_heading_for(ui, &part, owner); heading = Some(part); }
                            let ping = self.previews.pings(&tile.id).iter().rev().flatten().next().copied();
                            let response = crate::card::row(ui, &tile.name, &tile.status, tile.color, tile.preview.as_ref(), index == chosen, tile.connect, ping);
                            if response.clicked() { pick = Some(tile.id.clone()); }
                            if response.double_clicked() && tile.connect {
                                actions.push((tile.friend, tile.id.clone(), crate::card::Action { connect: true, files: false }));
                            }
                        }
                    });
                    ui.add_space(4.);
                    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 0.), egui::Layout::top_down(egui::Align::Min), |ui| {
                        let tile = &tiles[chosen];
                        let mut menu = |ui: &mut egui::Ui| tile_menu(ui, tile, false, &mut power_pick, &mut menu_files);
                        let card = crate::card::Card {
                            name: &tile.name, status: Some((tile.status.as_str(), tile.color)), platform: tile.platform, preview: tile.preview.as_ref(),
                            connect: Some(tile.connect || tile.wake), wake: tile.wake, files: Some(tile.files),
                            menu: if tile.power || tile.removable { Some(&mut menu as &mut dyn FnMut(&mut egui::Ui)) } else { None },
                        };
                        let last = !self.last_computer.is_empty() && tile.id == self.last_computer;
                        let pings = self.previews.pings(&tile.id);
                        actions.push((tile.friend, tile.id.clone(), crate::card::pane(ui, card, last, &pings, quality)));
                    });
                });
                if let Some(id) = pick { self.selected = Some(id); }
                ui.add_space(crate::card::TILE_GAP);
            }
            let (count, width) = crate::card::columns(ui.available_width());
            for row in tiles.chunks(count).filter(|_| !split) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = crate::card::TILE_GAP;
                    for tile in row {
                        let mut menu = |ui: &mut egui::Ui| tile_menu(ui, tile, true, &mut power_pick, &mut menu_files);
                        let card = crate::card::Card {
                            name: &tile.name, status: Some((tile.status.as_str(), tile.color)), platform: tile.platform, preview: tile.preview.as_ref(),
                            connect: Some(tile.connect || tile.wake), wake: tile.wake, files: None,
                            menu: if tile.files || tile.power || tile.removable { Some(&mut menu as &mut dyn FnMut(&mut egui::Ui)) } else { None },
                        };
                        actions.push((tile.friend, tile.id.clone(), crate::card::tile(ui, card, width)));
                    }
                });
                ui.add_space(crate::card::TILE_GAP);
            }
            let none_of_ours = shown.is_empty();
            if let Some((friend, id)) = menu_files { actions.push((friend, id, crate::card::Action { connect: false, files: true })); }
            let asleep: Vec<String> = tiles.iter().filter(|t| t.wake).map(|t| t.id.clone()).collect();
            if let Some(left) = self.waking.next() { ui.ctx().request_repaint_after(left); }
            for (friend, id, action) in actions {
                match friend {
                    None => {
                        if action.connect && asleep.contains(&id) {
                            crate::wake::send(&id);
                            self.waking.start(&id);
                        } else if action.connect { connect = Some(id.clone()); }
                        if action.files { files = Some(id); }
                    }
                    Some(index) => {
                        let Some(computer) = self.friend_computers.get(index).cloned() else { continue };
                        if action.files {
                            // Browsing a friend's disks is never allowed. Sending files to them is, with the files permission.
                            let permissions = if computer.browse { vec!["files".to_string(), "browse".to_string()] } else { vec!["files".to_string()] };
                            self.request_guest(computer, permissions);
                        } else if action.connect {
                            self.connect_friend(computer);
                        }
                    }
                }
            }
            // Lock acts at once; the others end what is running there, so they ask first.
            match power_pick {
                Some((id, name, "lock")) => self.start_power(ui.ctx(), id, name, "lock"),
                Some(pick) => self.power_pick = Some(pick),
                None => {}
            }
            // The question goes when its computer did, or when what it asks no longer applies.
            if self.power_pick.as_ref().is_some_and(|(id, _, action)| !self.computers.iter().any(|c| c.id == *id && (c.online == 1) != (*action == REMOVE))) { self.power_pick = None; }
            if let Some((id, name, action)) = self.power_pick.clone() {
                let label = if action == REMOVE { "Remove" } else { power_label(action) };
                let modal = egui::Modal::new(egui::Id::new("power-confirm")).show(ui.ctx(), |ui| {
                    ui.set_max_width(320.);
                    ui.heading(format!("{label} {name}?"));
                    ui.add_space(8.);
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() { self.power_pick = None; }
                        if action == REMOVE {
                            if ui.add(crate::design::danger_pill(label)).clicked() {
                                self.power_pick = None;
                                if self.selected.as_deref() == Some(id.as_str()) { self.selected = None; }
                                crate::wake::forget(&id);
                                self.computers.retain(|c| c.id != id);
                                self.send(Command::RemoveComputer(id.clone()));
                            }
                        } else if ui.add(crate::design::primary(label)).clicked() {
                            self.power_pick = None;
                            self.start_power(ui.ctx(), id.clone(), name.clone(), action);
                        }
                    });
                });
                if modal.should_close() { self.power_pick = None; }
            }
            if let Some(done) = self.power_done.as_ref().and_then(|rx| rx.try_recv().ok()) {
                self.power_done = None;
                self.note = done.note;
                if let Some((owner, id, computer)) = done.paired { self.remember_owned(owner, id, computer); }
            }
            ui.spacing_mut().item_spacing.y=8.;
            if none_of_ours && self.friend_computers.is_empty() {
                ui.label(egui::RichText::new(if self.computers.is_empty() {NO_COMPUTERS} else {NO_OTHER_COMPUTERS}).font(design::display(17.)));
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(INSTALL_NEXT).color(design::c().muted));
                    if ui.add(design::pill("Download", false)).clicked() { ui.ctx().open_url(egui::OpenUrl::new_tab(DOWNLOAD_URL)); }
                });
            }
            if let Some(id)=connect { self.connect_owned(id); }
        }
        files
    }
    pub fn poll(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Host(state) => {
                    if let Ok(state) = &state { self.local_computer = state.computer.clone(); }
                    self.host = Some(state);
                }
                Event::NothingToRestore => self.restoring = false,
                Event::SignedOut(note) => {
                    self.restoring = false;
                    self.computers.clear();
                    self.owned_connection = None;
                    self.files_connection = None;
                    self.signed_out = true;
                    self.user = None;
                    self.friends.clear();
                    self.requests.clear();
                    self.friend_computers.clear();
                    self.guest_waiting = None;
                    self.guest_wanted = None;
                    self.guest_refused = None;
                    self.guest_grant = None;
                    self.people.clear();
                    self.searching = 0;
                    self.query.clear();
                    self.query_at = None;
                    self.friend_selected = None;
                    self.asked = None;
                    self.blocked.clear();
                    // Nothing typed, picked or half asked carries over to the next account.
                    self.power_pick = None;
                    self.power_wanted = None;
                    self.files_wanted = false;
                    self.computer_filter.clear();
                    self.query.clear();
                    self.query_at = None;
                    self.form.reset();
                    self.security.reset();
                    crate::avatars::clear();
                    // Why, on the form: the sign-in page shows nothing else.
                    self.form.info = note;
                    self.note.clear();
                }
                Event::Auth { route, result } => {
                    self.busy = false;
                    if let Some(next) = self.form.done(route, result) {
                        self.send(Command::Auth(next));
                    }
                }
                Event::SignedIn {
                    user,
                    friends,
                    blocked,
                    note,
                } => {
                    self.restoring = false;
                    self.user = Some(user);
                    self.signed_out = false;
                    self.friends = friends;
                    self.blocked = blocked;
                    self.form.reset();
                    self.security.reset();
                    self.note = note;
                    self.asked = None;
                }
                Event::Directory(Ok(people)) => { self.searching = self.searching.saturating_sub(1); self.people = people; }
                Event::Directory(Err(note)) => { self.searching = self.searching.saturating_sub(1); self.people.clear(); self.note = note; }
                Event::Live { friends, requests } => { self.friends = friends; self.requests = requests; }
                Event::FriendComputers(list) => self.friend_computers = list,
                Event::FriendPreview { id, image } => self.friend_frames.push((id, image)),
                Event::Guest(Guest::Waiting(owner)) => if self.guest_wanted.is_some() { self.guest_waiting = Some(owner); self.note.clear(); },
                Event::Guest(Guest::Refused(note)) => if self.guest_wanted.is_some() { self.guest_ended(note); },
                Event::Guest(Guest::Grant(grant)) => if self.guest_wanted.as_ref() == Some(&grant.computer) {
                    self.guest_wanted = None;
                    self.guest_waiting = None;
                    self.note.clear();
                    self.guest_grant = Some(grant);
                },
                Event::Message(note) => if self.user.is_some() { self.note = note; } else { self.form.info = note; },
                Event::Security(answer) => self.security.answer(answer),
                Event::Busy(busy) => self.busy = busy,
                Event::StorageNote(note) => self.note = note,
                Event::Owned(computers) => {
                    self.computers = computers;
                    // A list means the service answers again.
                    if self.note == UNREACHABLE || self.note == NO_ANSWER { self.note.clear(); }
                }
                Event::OwnedConnection(connection) => {
                    // The pairing it named is over.
                    if standing(&self.note) { self.note.clear(); }
                    if let Some((action, name, ctx)) = self.power_wanted.take() { self.power_done = Some(run_power(connection, action, name, ctx)); }
                    else if std::mem::take(&mut self.files_wanted) { self.files_connection = Some(connection); }
                    else if !std::mem::take(&mut self.owned_unwanted) { self.owned_connection = Some(connection); }
                }
            }
        }
    }
    pub fn host_ui(&mut self, ui: &mut eframe::egui::Ui) {
        crate::design::surface().show(ui, |ui| { ui.set_width(ui.available_width()); self.host_rows(ui); });
    }
    /// This PC's link to the account: one row, in General's Account group and the hosting card.
    pub fn host_rows(&mut self, ui: &mut eframe::egui::Ui) {
        use crate::design;
        use eframe::egui;
        let size = egui::vec2(96., design::CONTROL);
        let (state, action) = match self.host.clone() {
            Some(Ok(state)) if state.computer.is_some() => {
                let own = self.user.as_ref().is_some_and(|u| Some(&u.id) == state.owner.as_ref());
                (if !own { "On another account" } else if state.online { "Added" } else { "Added, offline" }, Some(("Remove", Command::UnlinkHost)))
            }
            // "Linked devices" are sign-ins; this row is whether this PC is one of your computers, so it says that.
            Some(Ok(_)) => ("Not added", self.user.is_some().then_some(("Add", Command::LinkHost))),
            Some(Err(_)) => ("Hosting unavailable", None),
            None => ("Checking…", None),
        };
        let name = "This PC in Computers";
        let download = action.is_none() && state == "Hosting unavailable" && cfg!(windows);
        let count = usize::from(action.is_some() || download) + usize::from(cfg!(windows));
        let text = |ui: &egui::Ui, t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.into(), egui::FontId::proportional(14.), design::c().text).size().x);
        let value = text(ui, state) + count as f32 * (size.x + 8.);
        // A narrow window has no room for all of it on one line: then the buttons go under it.
        let one_line = text(ui, name) + 16. + value <= ui.available_width();
        let mut buttons = |ui: &mut egui::Ui| {
            if let Some((label, command)) = action {
                if ui.add_enabled(!self.busy, design::pill(label, false).min_size(size)).clicked() { self.photo_note = false; self.send(command); }
            } else if download {
                if ui.add(design::pill("Download", false).min_size(size)).clicked() { let _ = open::that(DOWNLOAD_URL); }
            }
            if cfg!(windows) && ui.add_enabled(!self.busy, design::pill("Refresh", false).min_size(size)).clicked() { self.photo_note = false; self.send(Command::HostRefresh); }
        };
        let extra = if one_line { value } else { text(ui, state) } - design::value_width(ui);
        let state_label = |ui: &mut egui::Ui| ui.label(egui::RichText::new(state).color(design::c().muted));
        if one_line {
            design::tip(ui, TIP_THIS_PC, |ui| design::row_with(ui, name, extra, |ui| { buttons(ui); state_label(ui); }));
        } else {
            design::tip(ui, TIP_THIS_PC, |ui| design::row_with(ui, name, extra, |ui| { state_label(ui); }));
            if count > 0 { ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), size.y + 4.), egui::Layout::right_to_left(egui::Align::Center), |ui| buttons(ui)); }
        }
        if let Some(Ok(state)) = &self.host { if !state.note.is_empty() { ui.label(egui::RichText::new(&state.note).size(12.).color(design::c().muted)); } }
        // A photo's note is under the photo already.
        if !self.note.is_empty() && !self.photo_note { ui.label(egui::RichText::new(&self.note).size(12.).color(design::c().muted)); }
    }
    pub fn take_show_computers(&mut self) -> bool { std::mem::take(&mut self.show_computers) }
    /// Requests waiting for an answer: the Friends tab shows this count.
    pub fn waiting_requests(&self) -> usize {
        let Some(own) = self.user.as_ref().map(|u| u.id.as_str()) else { return 0 };
        self.requests.iter().filter(|r| r.owner == own && r.state == "pending").count()
            + self.friends.iter().filter(|f| f.state == "pending" && f.requester != own).count()
    }
    /// Friends: add people and answer requests on the left, the chosen friend on the right.
    pub fn friends_page_ui(&mut self, ui: &mut eframe::egui::Ui) {
        use crate::design;
        use eframe::egui;
        let Some(own) = self.user.as_ref().map(|u| u.id.clone()) else { return };
        let accepted: Vec<Friend> = self.friends.iter().filter(|f| f.state == "accepted").cloned().collect();
        let incoming: Vec<Friend> = self.friends.iter().filter(|f| f.state == "pending" && f.requester != own).cloned().collect();
        let sent: Vec<Friend> = self.friends.iter().filter(|f| f.state == "pending" && f.requester == own).cloned().collect();
        // The friend whose settings are open under their card, if any.
        let open = self.friend_selected.clone().filter(|id| accepted.iter().any(|f| &f.id == id));
        let mut pick: Option<Option<String>> = None;
        let side_pick: std::cell::Cell<Option<Option<String>>> = std::cell::Cell::new(None);
        // One column at every width (the owner, 2026-12-11): Add a friend and requests on top, the
        // friends' cards across the full width, then offline friends, sent requests and blocked people.
        let top = |this: &mut Self, ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.y = 10.;
            design::surface().inner_margin(14).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.;
                let mut edit = None;
                // The field takes a line of its own where the name beside it would leave it no room.
                let narrow = ui.available_width() < 440.;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.;
                    ui.label(egui::RichText::new("Add a friend").font(design::display(15.)));
                    let you = this.user.as_ref().map(|u| you_are(&u.handle)).unwrap_or_default();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(you).size(11.).color(design::c().muted)).truncate());
                        if narrow { return; }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            edit = Some(design::search_with(ui, &mut this.query, "Username", crate::icons::Icon::UserPlus));
                        });
                    });
                });
                let edit = edit.unwrap_or_else(|| design::search_with(ui, &mut this.query, "Username", crate::icons::Icon::UserPlus));
                if edit.changed() { this.query_at = Some(Instant::now()); }
                let wanted = this.query.trim().to_string();
                if this.asked.as_deref() != Some(&wanted) {
                    if wanted.is_empty() {
                        // Nothing to look for, and nothing of the last search under the next one.
                        this.asked = Some(String::new());
                        this.query_at = None;
                        this.people.clear();
                    } else if this.query_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(300)) && this.tx.try_send(Command::Search(wanted.clone())).is_ok() {
                        this.asked = Some(wanted.clone());
                        this.query_at = None;
                        this.searching += 1;
                    } else {
                        ui.ctx().request_repaint_after(Duration::from_millis(300));
                    }
                }
                if !wanted.is_empty() {
                    let mut people = this.people.clone();
                    // Someone on another server is in no directory here: name@server is added as typed.
                    let typed = wanted.trim_start_matches('@').to_ascii_lowercase();
                    // So is a whole username the directory does not list: people can hide from search.
                    let answered = this.searching == 0 && this.asked.as_deref() == Some(&wanted);
                    let hidden = answered && people.is_empty() && !this.user.as_ref().is_some_and(|u| u.handle.eq_ignore_ascii_case(&typed));
                    if typed.contains('@') || hidden {
                        let relation = match this.friends.iter().find(|f| f.handle.eq_ignore_ascii_case(&typed)) {
                            Some(f) if f.state == "accepted" => "friend",
                            Some(f) if f.requester == own => "requested",
                            Some(_) => "asked",
                            None => "none",
                        };
                        people = if clean_username(&typed).is_ok() { vec![Person { handle: typed, relation: relation.into(), ..Default::default() }] } else { vec![] };
                    }
                    if people.is_empty() { ui.weak(if answered || wanted.trim_start_matches('@').contains('@') { "No one found" } else { "Searching…" }); }
                    for person in people {
                        ui.horizontal(|ui| {
                            ui.set_min_height(34.);
                            design::avatar(ui, &person.handle, 28., egui::Sense::hover());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                match person.relation.as_str() {
                                    "none" => if ui.add_enabled(!this.busy, design::pill("Add", true).min_size(egui::vec2(52., 28.))).clicked() {
                                        this.send(Command::Action(Action::Invite(person.handle.clone())));
                                    },
                                    "friend" => { ui.label(egui::RichText::new("Friend").size(12.).color(design::c().muted)); }
                                    "requested" => { ui.label(egui::RichText::new("Sent").size(12.).color(design::c().muted)); }
                                    _ => { ui.label(egui::RichText::new("Asked you").size(12.).color(design::c().muted)); }
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(format!("@{}", person.handle)).truncate());
                                });
                            });
                        });
                    }
                }
            });
            // Requests live here only: to be friends, and to use one of your computers.
            let asks: Vec<(String, String, String, Answer, Answer)> = incoming.iter()
                .map(|f| (f.id.clone(), f.handle.clone(), "Friend request".to_string(), Answer::AcceptFriend, Answer::DeclineFriend))
                .chain(this.requests.iter().filter(|r| r.owner == own && r.state == "pending")
                    .map(|r| (r.id.clone(), r.guest_handle.clone(), format!("Wants to use {}", r.computer_name.as_deref().unwrap_or("your computer")), Answer::AllowConnection, Answer::DenyConnection)))
                .collect();
            if !asks.is_empty() {
                design::surface().inner_margin(14).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.;
                    ui.label(egui::RichText::new("Requests").font(design::display(15.)));
                    for (id, handle, what, yes, no) in &asks {
                        ui.horizontal(|ui| {
                            design::avatar(ui, handle, 30., egui::Sense::hover());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add_enabled(!this.busy, design::pill("Accept", true)).clicked() { this.answer(*yes, id.clone()); }
                                if ui.add_enabled(!this.busy, design::pill("Decline", false)).clicked() { this.answer(*no, id.clone()); }
                                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.;
                                    ui.add(egui::Label::new(egui::RichText::new(handle).font(design::display(14.))).truncate());
                                    ui.add(egui::Label::new(egui::RichText::new(what).size(12.).color(design::c().muted)).truncate());
                                });
                            });
                        });
                    }
                });
            }
        };
        let bottom = |this: &mut Self, ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.y = 10.;
            // Friends with nothing online: one row each, with the same "…" menu and settings gear as the
            // cards above. Their settings open under the row.
            let offline: Vec<Friend> = accepted.iter().filter(|f| !this.friend_computers.iter().any(|c| c.owner_handle == f.handle)).cloned().collect();
            if !offline.is_empty() {
                design::surface().inner_margin(egui::Margin { left: 16, right: 12, top: 12, bottom: 12 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.;
                    ui.label(egui::RichText::new("Offline").font(design::display(15.)));
                    for friend in &offline {
                        let is_open = open.as_deref() == Some(friend.id.as_str());
                        ui.horizontal(|ui| {
                            ui.set_min_height(30.);
                            ui.spacing_mut().item_spacing.x = 8.;
                            design::avatar(ui, &friend.handle, 26., egui::Sense::hover());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if this.friend_actions_ui(ui, friend, is_open) { side_pick.set(Some(if is_open { None } else { Some(friend.id.clone()) })); }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(egui::RichText::new(&friend.handle).size(13.5).color(design::c().muted)).truncate());
                                });
                            });
                        });
                        if is_open {
                            ui.separator();
                            this.friend_settings_ui(ui, friend);
                            ui.separator();
                        }
                    }
                });
            }
            if !sent.is_empty() {
                design::surface().inner_margin(14).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.;
                    ui.label(egui::RichText::new("Waiting on").font(design::display(15.)));
                    for friend in &sent {
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(egui::RichText::new(format!("@{}", friend.handle)).color(design::c().muted)).truncate());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add_enabled(!this.busy, design::pill("Cancel", false).min_size(egui::vec2(0., 26.))).clicked() { this.send(Command::Action(Action::Remove(friend.id.clone()))); }
                            });
                        });
                    }
                });
            }
            if !this.blocked.is_empty() {
                egui::CollapsingHeader::new(egui::RichText::new("Blocked").size(12.).color(design::c().muted)).show(ui, |ui| {
                    for person in this.blocked.clone() {
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(format!("@{}", person.handle)).truncate());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.add_enabled(!this.busy, design::pill("Unblock", false)).clicked() { this.send(Command::Action(Action::Unblock(person.id))); }
                            });
                        });
                    }
                });
            }
        };
        // One card per friend: who they are, where they are, and their computers as one-tap chips.
        let heading = |this: &mut Self, ui: &mut egui::Ui| {
            let online = accepted.iter().filter(|f| this.friend_computers.iter().any(|c| c.owner_handle == f.handle)).count();
            let joinable = this.friend_computers.len();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Friends").font(design::display(28.)));
                let line = match (accepted.len(), joinable) {
                    (0, _) => String::new(),
                    (_, 0) => format!("{online} online"),
                    (_, 1) => format!("{online} online · 1 computer"),
                    (_, n) => format!("{online} online · {n} computers"),
                };
                ui.label(egui::RichText::new(line).size(13.).color(design::c().muted));
            });
        };
        let mut main = |this: &mut Self, ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.y = 10.;
            if accepted.is_empty() {
                ui.label(egui::RichText::new("No friends yet").color(design::c().muted));
            }
            for friend in &accepted {
                let theirs: Vec<FriendComputer> = this.friend_computers.iter().filter(|c| c.owner_handle == friend.handle).cloned().collect();
                // Offline friends have their own rows further down, with the same buttons.
                if theirs.is_empty() { continue; }
                // A friend on one of your computers right now.
                let watching = this.computers.iter().find(|c| c.viewers.iter().any(|v| v.trim_start_matches('@').eq_ignore_ascii_case(&friend.handle))).map(|c| c.name.clone());
                let is_open = open.as_deref() == Some(friend.id.as_str());
                design::surface().inner_margin(egui::Margin { left: 16, right: 12, top: 12, bottom: 14 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 10.;
                    ui.horizontal(|ui| {
                        design::avatar(ui, &friend.handle, 40., egui::Sense::hover());
                        ui.add_space(4.);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if this.friend_actions_ui(ui, friend, is_open) { pick = Some(if is_open { None } else { Some(friend.id.clone()) }); }
                            if let Some(name) = &watching {
                                let text = format!("On your {name}");
                                // At most half of what is left, so a long computer name leaves the friend's in view.
                                let mut job = egui::text::LayoutJob::simple_singleline(text, egui::FontId::proportional(11.), design::c().accent);
                                job.wrap = egui::text::TextWrapping { max_width: (ui.available_width() / 2. - 26.).max(40.), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                                let g = ui.fonts_mut(|f| f.layout_job(job));
                                let (rect, _) = ui.allocate_exact_size(g.size() + egui::vec2(26., 10.), egui::Sense::hover());
                                ui.painter().rect_filled(rect, 12, design::c().surface.lerp_to_gamma(design::c().accent, 0.16));
                                ui.painter().circle_filled(egui::pos2(rect.left() + 11., rect.center().y), 3., design::c().accent);
                                ui.painter().galley(egui::pos2(rect.left() + 19., rect.center().y - g.size().y / 2.), g, design::c().accent);
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.;
                                ui.add(egui::Label::new(egui::RichText::new(&friend.handle).font(design::display(17.))).truncate());
                                let state = if theirs.len() == 1 { "1 computer ›".to_string() } else { format!("{} computers ›", theirs.len()) };
                                if ui.add(egui::Label::new(egui::RichText::new(state).size(12.).color(design::c().accent)).truncate().sense(egui::Sense::click()))
                                    .on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    this.selected = Some(theirs[0].id.clone());
                                    this.show_computers = true;
                                }
                            }));
                        });
                    });
                    if is_open {
                        ui.separator();
                        this.friend_settings_ui(ui, friend);
                    }
                });
            }
        };
        // The page's own width: without a scroll bar to take its gutter, the cards ran to the window's edge.
        let page = ui.available_width();
        design::to_window_edge(ui, |ui| design::scroll(ui, egui::ScrollArea::vertical().id_salt("friends-page").auto_shrink([false, false]), |ui| {
            ui.set_width(ui.available_width().min(page));
            ui.spacing_mut().item_spacing.y = 10.;
            heading(self, ui);
            // What the last action did ("Friend request sent", "Blocked", an error), on the same
            // banner as the other in-app news. It sat under the scrolling list before, out of sight.
            if !self.note.is_empty() {
                let note = self.note.clone();
                let expired = !standing(&note) && design::notice_expired(ui, &note);
                crate::design::banner(ui, crate::icons::Icon::Users, egui::RichText::new(note).size(13.), |ui| {
                    self.note_button(ui, expired);
                });
            }
            top(self, ui);
            main(self, ui);
            bottom(self, ui);
        }));
        if let Some(id) = pick.or(side_pick.take()) { self.friend_selected = id; }
    }
    /// What a friend can do on your computers. The same rows whether the friend is online or not.
    fn friend_settings_ui(&mut self, ui: &mut eframe::egui::Ui, friend: &Friend) {
        use crate::design;
        use eframe::egui;
        let this = self;
        ui.label(egui::RichText::new("What they can do on your computers").font(design::display(14.)).color(design::c().muted));
        design::row(ui, "Allow to connect", |ui| {
            let chosen = if friend.connect == "always" { 1 } else { 0 };
            ui.allocate_ui(egui::vec2(design::value_width(ui), design::CONTROL + 4.), |ui| {
                if let Some(picked) = design::segmented(ui, &["Ask first", "Any time"], chosen) {
                    let value = if picked == 1 { "always" } else { "ask" };
                    this.send(Command::Action(Action::Setting { id: friend.id.clone(), input: None, connect: Some(value) }));
                }
            });
        });
        let mut keyboard = friend.keyboard();
        if ui.add_enabled_ui(!this.busy, |ui| design::switch_row(ui, &mut keyboard, "Use the keyboard")).inner {
            this.send(Command::Action(Action::Input { id: friend.id.clone(), keyboard: Some(keyboard), mouse: None, browse: None }));
        }
        let mut mouse = friend.mouse();
        if ui.add_enabled_ui(!this.busy, |ui| design::switch_row(ui, &mut mouse, "Use the mouse")).inner {
            this.send(Command::Action(Action::Input { id: friend.id.clone(), keyboard: None, mouse: Some(mouse), browse: None }));
        }
        let mut browse = friend.browse();
        if ui.add_enabled_ui(!this.busy, |ui| design::switch_row(ui, &mut browse, "Browse your files")).inner {
            this.send(Command::Action(Action::Input { id: friend.id.clone(), keyboard: None, mouse: None, browse: Some(browse) }));
        }
        if friend.mic.is_some() {
            let mut mic = friend.mic();
            if ui.add_enabled_ui(!this.busy, |ui| design::switch_row(ui, &mut mic, "Use their microphone")).inner {
                this.send(Command::Action(Action::Mic { id: friend.id.clone(), on: mic }));
            }
        }
        if friend.cam.is_some() {
            let mut cam = friend.cam();
            if ui.add_enabled_ui(!this.busy, |ui| design::switch_row(ui, &mut cam, "Use their camera")).inner {
                this.send(Command::Action(Action::Cam { id: friend.id.clone(), on: cam }));
            }
        }
    }
    /// The banner's button: Retry while the service is out of reach, else OK.
    fn note_button(&mut self, ui: &mut eframe::egui::Ui, expired: bool) {
        if self.note == UNREACHABLE || self.note == NO_ANSWER {
            // The note goes when a list arrives.
            if ui.add_enabled(!self.busy, crate::design::pill("Retry", false)).clicked() { self.refresh(); }
        } else if ui.add(crate::design::pill("OK", false)).clicked() || expired { self.note.clear(); }
    }
    /// The "…" menu and the settings gear on a friend's row, right to left. True when the gear was clicked.
    fn friend_actions_ui(&mut self, ui: &mut eframe::egui::Ui, friend: &Friend, is_open: bool) -> bool {
        use crate::design;
        use eframe::egui;
        ui.menu_button("…", |ui| {
            if design::confirm_button(ui, egui::Id::new(("remove-friend", &friend.id)), "Remove friend", "Remove?") { self.send(Command::Action(Action::Remove(friend.id.clone()))); ui.close(); }
            if design::confirm_button(ui, egui::Id::new(("block-friend", &friend.id)), "Block", "Block?") { self.send(Command::Action(Action::Block(friend.id.clone()))); ui.close(); }
        });
        crate::icons::button(ui, crate::icons::Icon::Settings, if is_open { "Close settings" } else { "What they can do on your computers" }, true)
    }
    /// Answers a request at once: it leaves the lists now rather than at the next refresh.
    fn answer(&mut self, answer: Answer, id: String) {
        if !self.offer(Command::Answer(answer, id.clone())) { return; }
        self.requests.retain(|r| r.id != id);
        if matches!(answer, Answer::DeclineFriend) { self.friends.retain(|f| f.id != id); }
    }
    /// The waiting line and the permission choice for a friend's computer. True when one is showing,
    /// and the list of computers stays hidden meanwhile.
    fn guest_flow_ui(&mut self, ui: &mut eframe::egui::Ui) -> bool {
        use eframe::egui;
        {
            if let Some(owner) = self.guest_waiting.clone() {
                ui.horizontal(|ui| {
                    // Cancel first, from the right: a long name gives way to it.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            self.cancel_guest();
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let room = ui.available_width() - ui.spacing().interact_size.y - ui.spacing().item_spacing.x;
                            ui.scope(|ui| { ui.set_max_width(room); ui.add(egui::Label::new(format!("Waiting for @{owner}")).truncate()); });
                            ui.spinner();
                        });
                    });
                });
                return true;
            }
        }
        false
    }
}
#[derive(Clone)]
pub(crate) struct Api {
    client: Client,
    token: Option<String>,
    base: String,
}
impl Api {
    async fn call(
        &self,
        method: Method,
        path: &str,
        value: Option<Value>,
    ) -> Result<Value, (StatusCode, String)> {
        self.call_with(method, path, value, None).await
    }
    /// A profile photo: its bytes, at most the size the service keeps.
    async fn photo(&self, handle: &str, version: &str) -> Result<Vec<u8>, String> {
        let token = self.token.as_ref().ok_or("Signed out")?;
        let mut result = self.client.get(format!("{}/v1/avatars/{handle}/{version}", self.base)).bearer_auth(token)
            .header("x-secpar-device", crate::device_name_header()).header("x-secpar-platform", crate::security::PLATFORM)
            .send().await.map_err(|_| "Can't reach Secpar".to_string())?;
        if !result.status().is_success() { return Err(format!("photo {}", result.status())); }
        let mut bytes = Vec::new();
        while let Some(chunk) = result.chunk().await.map_err(|_| "Incomplete photo".to_string())? {
            if bytes.len() + chunk.len() > crate::avatars::MAX_UPLOAD { return Err("Photo too large".into()); }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
    async fn call_with(
        &self,
        method: Method,
        path: &str,
        value: Option<Value>,
        image: Option<Vec<u8>>,
    ) -> Result<Value, (StatusCode, String)> {
        let mut request = self.client.request(method, format!("{}{path}", self.base));
        if let Some(token) = &self.token {
            // Names this app in the account's Linked devices, kept current on every call.
            request = request.bearer_auth(token).header("x-secpar-device", crate::device_name_header()).header("x-secpar-platform", crate::security::PLATFORM);
        }
        if let Some(value) = value {
            request = request.json(&value);
        }
        if let Some(image) = image {
            request = request.header("content-type", "image/jpeg").body(image);
        }
        let result = request.send().await.map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                NO_ANSWER.into(),
            )
        })?;
        // Only the service's own words end a sign-in. A bare 401 from something in between, such as a
        // hotel's Wi-Fi page, counts as no answer and the saved sign-in stays.
        let status = match result.status() { StatusCode::UNAUTHORIZED => StatusCode::SERVICE_UNAVAILABLE, other => other };
        // Responses are bounded, including servers that omit Content-Length.
        let mut result = result;
        let mut bytes = Vec::new();
        while let Some(chunk) = result
            .chunk()
            .await
            .map_err(|_| (status, "Incomplete account response".into()))?
        {
            if bytes.len() + chunk.len() > 256 * 1024 {
                return Err((status, "Account response was too large".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let data: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .map_err(|_| (status, "Unexpected account response".into()))?
        };
        if !status.is_success() {
            let code = data["error"].as_str().unwrap_or("request_failed");
            // Map known error codes, never display raw HTTP bodies or credential-bearing URLs.
            let message = match code {
                "session_expired" | "sign_in_required" => "Signed out. Sign in again",
                "host_already_linked" => "Linked to another account",
                "host_challenge_expired_or_used" => "Linking expired",
                "invalid_host_proof" => {
                    "Couldn't verify this PC. Update Secpar"
                }
                "account_unavailable" => "No one with that username can be added.",
                // The password was right and the account asks for a second step: the form reads the ticket.
                "two_step_required" => {
                    let ticket = data["ticket"].as_str().filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).unwrap_or_default();
                    return Err((status, format!("{}{ticket}", crate::signin::TWO_STEP)));
                }
                "two_step_already_on" => "Two-step sign-in is already on.",
                "two_step_off" => "Two-step sign-in is off.",
                "two_step_not_set_up" => "Start again with Turn on.",
                "rate_limited" => "Too many attempts",
                // The service words these for people. Take its text when it is short and plain.
                "invalid_password" | "invalid_email" | "invalid_username" | "username_taken" | "bad_credentials" | "invalid_code" | "sign_in_expired"
                | "mail_unavailable" | "mail_failed"
                    if data["message"].as_str().is_some_and(|m| m.len() <= 200 && !m.chars().any(char::is_control)) =>
                {
                    data["message"].as_str().unwrap_or_default()
                }
                "incoming_request_not_found" => "This friend request is no longer available.",
                "input_not_allowed" => "This friend may not use the keyboard or mouse.",
                "request_not_pending" => "This request was already answered or has expired.",
                "request_not_found" => "This request is no longer available.",
                "friend_access_required" => "You are not friends with this person any more.",
                "access_expired_or_revoked" => "Access was removed or the request ran out.",
                "host_not_sharing" => "That computer is offline, or it needs the latest Secpar.",
                "grant_not_available" => "Request already used",
                "intended_guest_required" => "This request belongs to someone else.",
                "invalid_permissions" => "Choose what you want to do first.",
                "wrong_code" => "Wrong code",
                "unsupported_image" | "invalid_image_size" => "Can't use that picture",
                "request_too_large" => "That picture is too large",
                _ => "Account request failed",
            };
            let status = if matches!(code, "session_expired" | "sign_in_required") { StatusCode::UNAUTHORIZED } else { status };
            return Err((status, message.into()));
        }
        Ok(data)
    }
    async fn link_host(&self) -> Result<local_host::State, (StatusCode, String)> {
        self.link_host_via(local_host::call).await
    }
    async fn link_host_via<F, Fut>(
        &self,
        mut host: F,
    ) -> Result<local_host::State, (StatusCode, String)>
    where
        F: FnMut(&'static str, Value) -> Fut,
        Fut: std::future::Future<Output = Result<Value, String>>,
    {
        if self.token.is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                "Sign in on Computers first".into(),
            ));
        }
        let state = host("host_account_state", Value::Null)
            .await
            .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
        serde_json::from_value::<local_host::State>(state).map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "Update Secpar to use account linking".into(),
            )
        })?;
        let challenge = self
            .call(Method::POST, "/v1/host-enrollment/start", None)
            .await?;
        let origin = challenge["origin"].clone();
        let proof = host("host_enrollment_proof", json!({"challenge":challenge}))
            .await
            .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
        // No user session crosses the pipe. Only the one-use proof and resulting machine credential do.
        let mut registration = self
            .call(Method::POST, "/v1/host-enrollment/finish", Some(proof))
            .await?;
        // The service checks the credential at Secpar's own server unless it is told of another one.
        if origin.is_string() && origin != ORIGIN {
            registration["origin"] = origin;
        }
        match host("host_account_install", json!({"registration":registration})).await {
            Ok(state) => serde_json::from_value(state)
                .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid host link response".into())),
            Err(_) => {
                // Don't leave a usable cloud credential behind if the local service couldn't save it.
                if let Some(id) = registration["computer"]
                    .as_str()
                    .filter(|id| path_id(id).is_ok())
                {
                    let _ = self
                        .call(Method::DELETE, &format!("/v1/computers/{id}/link"), None)
                        .await;
                }
                Err((
                    StatusCode::BAD_GATEWAY,
                    "Couldn't save the link"
                        .into(),
                ))
            }
        }
    }
    async fn ensure_host_via<F, Fut>(&self, owner: &str, enroll: bool, mut host: F) -> Result<local_host::State, (StatusCode,String)>
    where F: FnMut(&'static str,Value) -> Fut, Fut: std::future::Future<Output=Result<Value,String>> {
        let state: local_host::State = serde_json::from_value(host("host_account_state",Value::Null).await.map_err(|note| (StatusCode::BAD_GATEWAY,note))?).map_err(|_| (StatusCode::BAD_GATEWAY,"Invalid local host state".into()))?;
        if state.owner.as_deref().is_some_and(|current| current != owner) {
            return Err((StatusCode::CONFLICT,"Linked to another account".into()));
        }
        if state.computer.is_some() || !enroll { return Ok(state); }
        self.link_host_via(host).await
    }
    async fn computers(&self) -> Result<Vec<OwnedComputer>, (StatusCode,String)> {
        let computers: Vec<OwnedComputer> = serde_json::from_value(self.call(Method::GET,"/v1/computers",None).await?).map_err(|_| (StatusCode::BAD_GATEWAY,"Invalid computer list".into()))?;
        if computers.len() > 256 || computers.iter().any(|c| path_id(&c.id).is_err() || c.name.len()>320 || c.platform.len()>16 || c.linked>1 || c.online>1 || c.certificate_fp.as_ref().is_some_and(|fp| secpar_client::pairing::fingerprint(fp).is_err())) {
            return Err((StatusCode::BAD_GATEWAY,"Invalid computer list".into()));
        }
        Ok(computers)
    }
    async fn friend_computers(&self) -> Result<Vec<FriendComputer>, (StatusCode, String)> {
        let bad = || (StatusCode::BAD_GATEWAY, "Invalid list of friends' computers".to_string());
        let rows: Vec<Value> = serde_json::from_value(self.call(Method::GET, "/v1/friend-computers", None).await?).map_err(|_| bad())?;
        if rows.len() > 256 {
            return Err(bad());
        }
        // A computer this app cannot read is left out; the others still show.
        let list: Vec<FriendComputer> = rows
            .into_iter()
            .filter_map(|row| serde_json::from_value::<FriendComputer>(row).ok())
            .filter(|c| path_id(&c.id).is_ok() && c.name.len() <= 320 && c.platform.len() <= 16 && valid_handle(&c.owner_handle))
            .collect();
        for c in &list { crate::avatars::note(&c.owner_handle, c.owner_avatar.as_deref()); }
        Ok(list)
    }
    /// Ask a friend for access. Answers the request id, its state and the permissions the service kept.
    pub(crate) async fn request_access(&self, computer: &str, permissions: &[String]) -> Result<(String, String, u64, Vec<String>), (StatusCode, String)> {
        self.request(computer, permissions, false).await
    }
    /// A view-only request for a computer's card thumbnail, which the owner's apps don't announce.
    pub(crate) async fn request_preview(&self, computer: &str) -> Result<(String, String, u64, Vec<String>), (StatusCode, String)> {
        self.request(computer, &["view".to_string()], true).await
    }
    async fn request(&self, computer: &str, permissions: &[String], preview: bool) -> Result<(String, String, u64, Vec<String>), (StatusCode, String)> {
        let computer = path_id(computer).map_err(|note| (StatusCode::BAD_REQUEST, note))?;
        if permissions.is_empty() || permissions.iter().any(|p| !PERMISSIONS.contains(&p.as_str())) {
            return Err((StatusCode::BAD_REQUEST, "Choose what you want to do first.".into()));
        }
        let value = self.call(Method::POST, "/v1/requests", Some(json!({"computer": computer, "permissions": permissions, "preview": preview}))).await?;
        let bad = || (StatusCode::BAD_GATEWAY, "Invalid request response".to_string());
        let id = value["id"].as_str().filter(|id| path_id(id).is_ok()).ok_or_else(bad)?.to_string();
        let state = value["state"].as_str().ok_or_else(bad)?.to_string();
        let kept = permission_list(&value["permissions"]).unwrap_or_else(|| permissions.to_vec());
        Ok((id, state, value["expires_in"].as_u64().unwrap_or(300), kept))
    }
    /// Takes back a request, so the owner is no longer asked.
    async fn revoke_request(&self, id: &str) -> Result<(), (StatusCode, String)> {
        let id = path_id(id).map_err(|note| (StatusCode::BAD_REQUEST, note))?;
        self.call(Method::POST, &format!("/v1/requests/{id}/revoke"), Some(json!({}))).await.map(|_| ())
    }
    /// The state of a request and the permissions the owner approved, once there are any.
    async fn request_state(&self, id: &str) -> Result<(String, Option<Vec<String>>), (StatusCode, String)> {
        let id = path_id(id).map_err(|note| (StatusCode::BAD_REQUEST, note))?;
        let row = self.call(Method::GET, &format!("/v1/requests/{id}"), None).await?;
        let state = row["state"].as_str().ok_or((StatusCode::BAD_GATEWAY, "Invalid request response".to_string()))?.to_string();
        Ok((state, permission_list(&row["approved"])))
    }
    pub(crate) async fn claim(&self, id: &str, computer: &FriendComputer, permissions: Vec<String>) -> Result<Grant, (StatusCode, String)> {
        let id = path_id(id).map_err(|note| (StatusCode::BAD_REQUEST, note))?;
        let value = self.call(Method::POST, &format!("/v1/requests/{id}/claim"), None).await?;
        let bad = || (StatusCode::BAD_GATEWAY, "Invalid connection grant".to_string());
        let grant = value["grant"].as_str().filter(|g| !g.is_empty() && g.len() <= 4096).ok_or_else(bad)?;
        let pc = value["host"]["pc"].as_str().ok_or_else(bad)?;
        let relay = value["host"]["relay"].as_str().ok_or_else(bad)?;
        // The relay and computer id are checked here, so a bad answer never reaches the session.
        secpar_client::control::guest_url(relay, pc).map_err(|note| (StatusCode::BAD_GATEWAY, note))?;
        // Without a relay a friend behind a strict NAT gets no video at all, so a failed call here is
        // tried again and logged rather than quietly joining without one.
        let turn = self.guest_turn().await;
        let pin = value["host"]["fingerprint"].as_str().map(secpar_client::pairing::fingerprint).transpose().map_err(|_| bad())?;
        if let Some(pin) = pin {
            // Not from a preview, which may do less than a connection.
            if permissions.iter().any(|p| p != "view") {
                secpar_client::met::led_to(&pin, pc, secpar_client::met::Friend { computer: computer.id.clone(), relay: relay.into(), permissions: permissions.clone() });
            }
        }
        Ok(Grant { computer: computer.id.clone(), relay: relay.into(), pc: pc.into(), pin, grant: grant.into(), name: computer.name.clone(), owner_handle: computer.owner_handle.clone(), permissions, turn })
    }
    /// Relay (TURN) credentials for joining a friend's computer: three tries, each failure logged.
    async fn guest_turn(&self) -> Option<secpar_client::session::GuestTurn> {
        let started = Instant::now();
        for attempt in 1..=3u64 {
            match self.call(Method::POST, "/v1/devices/relay", None).await {
                Ok(v) => {
                    let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty() && s.len() <= 512).map(str::to_string);
                    let turn = (|| Some(secpar_client::session::GuestTurn { server: text("server")?, user: text("username")?, pass: text("credential")?, fallback: None, near: vec![] }))();
                    if let Some(turn) = turn {
                        connlog::note("account", "guest_turn", &format!("relay credentials on try {attempt}"), ms(started));
                        let community = community_relays(&v);
                        if community.is_empty() {
                            return Some(turn);
                        }
                        let count = community.len();
                        let chosen = tokio::task::spawn_blocking(move || nearest_relay(turn, community)).await.ok()?;
                        connlog::note("account", "guest_turn", &format!("relay {} of {} community relays and Secpar's", if chosen.1 { "a community" } else { "Secpar's" }, count), ms(started));
                        return Some(chosen.0);
                    }
                    connlog::note("account", "guest_turn", &format!("try {attempt}: answer not understood"), ms(started));
                }
                Err((status, note)) => connlog::note("account", "guest_turn", &format!("try {attempt}: {status} {note}"), ms(started)),
            }
            if attempt < 3 { tokio::time::sleep(Duration::from_millis(700 * attempt)).await; }
        }
        connlog::note("account", "guest_turn", "no relay credentials, joining without the relay", ms(started));
        None
    }
    async fn live(&self) -> Result<(Vec<Friend>, Vec<Incoming>), (StatusCode, String)> {
        let friends: Vec<Friend> = serde_json::from_value(self.call(Method::GET, "/v1/friends", None).await?)
            .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid friend list".into()))?;
        let requests: Vec<Incoming> = serde_json::from_value(self.call(Method::GET, "/v1/requests", None).await?)
            .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid request list".into()))?;
        note_photos(None, &friends, &requests);
        Ok((friends, requests))
    }
    async fn search(&self, query: &str) -> Result<Vec<Person>, (StatusCode, String)> {
        let name = query.trim().trim_start_matches('@').to_ascii_lowercase();
        if !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') || name.len() > 30 {
            return Ok(vec![]);
        }
        let path = if name.is_empty() { "/v1/directory".to_string() } else { format!("/v1/directory?q={name}") };
        let people: Vec<Person> = serde_json::from_value(self.call(Method::GET, &path, None).await?)
            .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid search response".into()))?;
        for p in &people { crate::avatars::note(&p.handle, p.avatar.as_deref()); }
        Ok(people)
    }
    /// Answer a friend request or a connection request. Ids come from the account service or a signed link.
    async fn answer(&self, answer: Answer, id: &str) -> Result<(), (StatusCode, String)> {
        let id = path_id(id).map_err(|note| (StatusCode::BAD_REQUEST, note))?;
        match answer {
            Answer::AcceptFriend => { self.call(Method::POST, &format!("/v1/friends/{id}/accept"), None).await?; }
            Answer::DeclineFriend => { self.call(Method::DELETE, &format!("/v1/friends/{id}"), None).await?; }
            Answer::DenyConnection => { self.call(Method::POST, &format!("/v1/requests/{id}/revoke"), None).await?; }
            Answer::AllowConnection => {
                let row = self.call(Method::GET, &format!("/v1/requests/{id}"), None).await?;
                let permissions: Vec<String> = row["requested"].as_str().and_then(|r| serde_json::from_str(r).ok())
                    .ok_or((StatusCode::BAD_GATEWAY, "Invalid request response".to_string()))?;
                self.call(Method::POST, &format!("/v1/requests/{id}/approve"), Some(json!({"permissions": permissions}))).await?;
            }
        }
        Ok(())
    }
    async fn snapshot(&self) -> Result<(User, Vec<Friend>, Vec<User>), (StatusCode, String)> {
        let user: User = serde_json::from_value(self.call(Method::GET, "/v1/me", None).await?)
            .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid account profile".into()))?;
        let friends: Vec<Friend> = serde_json::from_value(self.call(Method::GET, "/v1/friends", None).await?)
            .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid friend list".into()))?;
        let blocked = serde_json::from_value(self.call(Method::GET, "/v1/blocks", None).await?)
            .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid blocked list".into()))?;
        note_photos(Some(&user), &friends, &[]);
        Ok((user, friends, blocked))
    }
}
/// Tells the photo cache which photo each person has now, so the worker fetches new ones.
fn note_photos(user: Option<&User>, friends: &[Friend], requests: &[Incoming]) {
    if let Some(user) = user { crate::avatars::note(&user.handle, user.avatar.as_deref()); }
    for f in friends { crate::avatars::note(&f.handle, f.avatar.as_deref()); }
    for r in requests { crate::avatars::note(&r.guest_handle, r.guest_avatar.as_deref()); }
}
fn path_id(value: &str) -> Result<&str, String> {
    let value = value.trim();
    if value.len() != 36
        || !value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return Err(USERNAME_ERROR.into());
    }
    Ok(value)
}
pub const USERNAME_ERROR: &str = "Enter a username, or username@server for someone on another server.";
/// The line that tells people which name to give their friends.
pub fn you_are(handle: &str) -> String { format!("You are @{handle}") }
/// Community relays the account server listed beside Secpar's: `ip:port` only, at most eight.
fn community_relays(v: &serde_json::Value) -> Vec<secpar_client::session::GuestTurn> {
    let Some(list) = v["relays"].as_array() else { return vec![] };
    list.iter()
        .take(8)
        .filter_map(|r| {
            let text = |k: &str| r[k].as_str().filter(|s| !s.is_empty() && s.len() <= 512).map(str::to_string);
            let server = text("server").filter(|s| s.parse::<std::net::SocketAddrV4>().is_ok())?;
            Some(secpar_client::session::GuestTurn { server, user: text("username")?, pass: text("credential")?, fallback: None, near: vec![] })
        })
        .collect()
}
/// Secpar's relay or a community one, by ping; true when it is a community relay, which keeps
/// Secpar's behind it. Blocking.
fn nearest_relay(secpar: secpar_client::session::GuestTurn, community: Vec<secpar_client::session::GuestTurn>) -> (secpar_client::session::GuestTurn, bool) {
    use std::net::ToSocketAddrs;
    let Some(addr) = secpar.server.to_socket_addrs().ok().and_then(|mut a| a.find(|a| a.is_ipv4())) else { return (secpar, false) };
    let mut all = vec![(addr, false)];
    all.extend(community.iter().filter_map(|t| t.server.parse().ok().map(|a| (a, true))));
    let community: Vec<_> = community.into_iter().filter(|t| t.server.parse::<std::net::SocketAddr>().is_ok()).collect();
    let (picked, times) = secpar_network::relay_pick::pick_timed(&all, std::time::Duration::from_millis(600));
    // The others stay at hand: one of them can be nearer to the computer.
    let near: Vec<_> = community.iter().zip(&times[1..]).filter_map(|(t, rtt)| Some((t.clone(), rtt.as_ref()?.as_millis().min(u16::MAX as u128) as u16))).collect();
    match picked.filter(|i| *i > 0).and_then(|i| community.into_iter().nth(i - 1)) {
        Some(t) => (secpar_client::session::GuestTurn { fallback: Some(Box::new(secpar)), near, ..t }, true),
        None => (secpar_client::session::GuestTurn { near, ..secpar }, false),
    }
}
/// A username as the server expects it: trimmed, one leading @ removed, lower case. Only letters,
/// digits and underscore survive, so the result is safe to place in a URL path.
/// Someone on another Secpar server is `name@server`; the `@` goes into the path as `%40`.
fn clean_username(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let name = name.strip_prefix('@').unwrap_or(name).to_ascii_lowercase();
    let (user, server) = match name.split_once('@') {
        Some((user, server)) => (user, Some(server)),
        None => (name.as_str(), None),
    };
    let user_ok = (3..=30).contains(&user.len()) && user.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    let server_ok = server.is_none_or(server_name);
    if user_ok && server_ok {
        Ok(match server { Some(server) => format!("{user}%40{server}"), None => user.to_string() })
    } else {
        Err(USERNAME_ERROR.into())
    }
}
/// A Secpar server as it follows the `@` in a name: `example.net`, `nas.local:8787`.
fn server_name(server: &str) -> bool {
    (3..=253).contains(&server.len())
        && server.contains('.') | server.starts_with("localhost")
        && server.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b':'))
        && !server.starts_with(['.', '-', ':'])
}
/// The verb and path for one friend or block change. Invite takes a username, the rest take account ids.
fn action_request(action: &Action) -> Result<(Method, String), String> {
    Ok(match action {
        Action::Invite(name) => (Method::PUT, format!("/v1/friends/by-username/{}", clean_username(name)?)),
        Action::Accept(id) => (Method::POST, format!("/v1/friends/{}/accept", path_id(id)?)),
        Action::Remove(id) => (Method::DELETE, format!("/v1/friends/{}", path_id(id)?)),
        Action::Block(id) => (Method::PUT, format!("/v1/blocks/{}", path_id(id)?)),
        Action::Unblock(id) => (Method::DELETE, format!("/v1/blocks/{}", path_id(id)?)),
        Action::Setting { id, .. } | Action::Input { id, .. } | Action::Mic { id, .. } | Action::Cam { id, .. } => (Method::PUT, format!("/v1/friends/{}/settings", path_id(id)?)),
    })
}
fn action_body(action: &Action) -> Option<Value> {
    match action {
        Action::Setting { input, connect, .. } => Some(json!({"input": input, "connect": connect})),
        Action::Input { keyboard, mouse, browse, .. } => Some(match browse {
            Some(browse) => json!({"keyboard": keyboard, "mouse": mouse, "browse": browse}),
            None => json!({"keyboard": keyboard, "mouse": mouse}),
        }),
        Action::Mic { on, .. } => Some(json!({"mic": on})),
        Action::Cam { on, .. } => Some(json!({"cam": on})),
        _ => None,
    }
}
pub(crate) fn owned_key(owner: &str, id: &str) -> Result<String,String> {
    path_id(owner)?; path_id(id)?;
    let key = format!("owned-pairing:{owner}:{id}");
    if let Ok(mut keys) = credential_keys().lock() { keys.insert(id.to_string(), key.clone()); }
    Ok(key)
}
/// True the first time in this run that `id` is re-paired for a missing relay.
fn relay_repair_once(id: &str) -> bool {
    static ASKED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    ASKED.get_or_init(Default::default).lock().map(|mut asked| asked.insert(id.to_string())).unwrap_or(false)
}
/// Where each account computer's credential is saved, by computer id, for `save_learned`.
fn credential_keys() -> &'static std::sync::Mutex<HashMap<String, String>> {
    static KEYS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, String>>> = std::sync::OnceLock::new();
    KEYS.get_or_init(Default::default)
}
/// A connection that found the relay ticket the saved credential lacked (it was paired while the
/// relay was out of reach) saves the credential again, so the computer is reachable from outside
/// the LAN from then on. Android does the same with every `remote` it gets.
pub(crate) fn save_learned(connected: &Connected) {
    crate::wake::learn(&connected.computer.id, &connected.macs);
    if !connected.relay_learned { return; }
    let key = credential_keys().lock().ok().and_then(|keys| keys.get(&connected.computer.id).cloned());
    let Some(key) = key else { return };
    let still_ours = vault::load(&key).ok().flatten().and_then(|v| serde_json::from_str::<Computer>(&v).ok())
        .is_some_and(|saved| saved.fingerprint == connected.computer.fingerprint && saved.token == connected.computer.token);
    if still_ours {
        if let Ok(value) = serde_json::to_string(&connected.computer) { let _ = vault::save(&key, &value); }
    }
}
struct PendingGuest {
    id: String,
    computer: FriendComputer,
    permissions: Vec<String>,
    expires: Instant,
    next: Instant,
    approved: bool,
}
/// The credential saved for an account computer by an earlier connection.
fn saved_owned(owner: &str, id: &str) -> Option<Computer> {
    read_owned(owner, id).ok().flatten()
}
/// Err when the credential store could not be read. That is not the same as having no credential:
/// pairing again would leave one more device entry on the computer every time it happens.
fn read_owned(owner: &str, id: &str) -> Result<Option<Computer>, ()> {
    let key = owned_key(owner, id).map_err(|_| ())?;
    match vault::load(&key) {
        Ok(Some(value)) => Ok(serde_json::from_str(&value).ok()),
        Ok(None) => Ok(None),
        Err(_) => Err(()),
    }
}
pub(crate) fn fingerprint_of(c: &OwnedComputer) -> Option<[u8; 32]> {
    c.certificate_fp.as_deref().and_then(|fp| secpar_client::pairing::fingerprint(fp).ok())
}
/// How an account computer is opened.
#[derive(Debug, PartialEq)]
pub(crate) enum Plan {
    /// The saved credential goes straight to the connection. Its pinned fingerprint is checked by
    /// the TLS handshake itself, so the account is not asked first.
    UseSaved,
    /// No usable credential: ask the account to have the computer make one.
    AskAccount,
}
/// Chooses between the saved credential and the account. `known` is the computer list from the
/// last sync (empty before the first one). Only what the account has already said can rule the
/// credential out: the computer is no longer linked, or has another identity now.
pub(crate) fn plan_open(known: &[OwnedComputer], id: &str, saved: Option<&[u8; 32]>) -> Plan {
    let Some(saved) = saved else { return Plan::AskAccount };
    match known.iter().find(|c| c.id == id) {
        Some(c) if c.linked != 1 => Plan::AskAccount,
        Some(c) if fingerprint_of(c).is_some_and(|fp| fp != *saved) => Plan::AskAccount,
        // A list that exists but lacks the computer: it was removed from the account.
        None if !known.is_empty() => Plan::AskAccount,
        _ => Plan::UseSaved,
    }
}
/// How long to wait before asking the account whether the computer has answered a pairing
/// request. Quick at first, because the computer usually answers within a few seconds.
pub(crate) fn pair_poll_delay(waited: Duration) -> Duration {
    if waited < Duration::from_secs(6) { Duration::from_millis(300) }
    else if waited < Duration::from_secs(20) { Duration::from_millis(800) }
    else { Duration::from_secs(2) }
}
const AUTO_PAIR_LIMIT: Duration = Duration::from_secs(45);
const AUTO_PAIR_BACKOFF: Duration = Duration::from_secs(300);
/// The next online computer of the account that has no credential on this device yet. Each one is
/// tried again only after the backoff, so a computer that cannot answer does not cause a request
/// every half minute.
pub(crate) fn plan_auto_pair<'a>(list: &'a [OwnedComputer], local: Option<&str>, saved: &dyn Fn(&str) -> Option<[u8; 32]>, tried: &HashMap<String, Instant>, now: Instant) -> Option<&'a OwnedComputer> {
    list.iter().find(|c| {
        c.online == 1
            && c.linked == 1
            && Some(c.id.as_str()) != local
            && fingerprint_of(c).is_some_and(|fp| saved(&c.id) != Some(fp))
            && tried.get(&c.id).map_or(true, |at| now.saturating_duration_since(*at) >= AUTO_PAIR_BACKOFF)
    })
}
fn ms(since: Instant) -> u64 { since.elapsed().as_millis() as u64 }
/// Opens an account computer: reuses a saved credential unless the account has said it is out of
/// date, or asks the computer for a new one through the account.
async fn connect_owned(api: &Api, owner: &str, id: &str, known: &[OwnedComputer], saved: &impl Fn(&str, &str) -> Option<Computer>, pending_pair: &mut Option<PendingPair>, events: &mpsc::Sender<Event>) -> Result<String, (StatusCode, String)> {
    let started = Instant::now();
    let mut credential = saved(owner, id);
    // A credential without the relay only works on the LAN. When the account says the computer is
    // online, ask it for a fresh credential once per run: away from home that is the only way in,
    // and at home the new one comes with the relay as well.
    if credential.as_ref().is_some_and(|c| c.relay.is_none())
        && known.iter().any(|c| c.id == id && c.online == 1 && c.linked == 1)
        && relay_repair_once(id)
    {
        connlog::note(id, "credential", "no relay, asking the account", ms(started));
        credential = None;
    }
    if plan_open(known, id, credential.as_ref().map(|c| &c.fingerprint)) == Plan::UseSaved {
        if let Some(credential) = credential {
            *pending_pair = None;
            connlog::note(id, "credential", &format!("saved host={}", connlog::short_label(&credential.id)), ms(started));
            let _ = events.send(Event::OwnedConnection(OwnedConnection::Cached { owner: owner.into(), id: id.into(), computer: credential })).await;
            return Ok(String::new());
        }
    }
    let fetched = Instant::now();
    let computers = api.computers().await?;
    connlog::note(id, "account_fetch", "computers", ms(fetched));
    let Some(computer) = computers.into_iter().find(|c| c.id == id && c.linked == 1) else {
        return Err((StatusCode::NOT_FOUND, "This computer is no longer linked to your account".into()));
    };
    let Some(fingerprint) = fingerprint_of(&computer) else {
        return Err((StatusCode::BAD_GATEWAY, "This computer has no verified host identity".into()));
    };
    if let Some(credential) = credential.filter(|saved| saved.fingerprint == fingerprint) {
        *pending_pair = None;
        let _ = events.send(Event::OwnedConnection(OwnedConnection::Cached { owner: owner.into(), id: id.into(), computer: credential })).await;
        return Ok(String::new());
    }
    let asked = Instant::now();
    let value = api.call(Method::POST, "/v1/owner-pairings", Some(json!({"computer": id, "device": crate::device_name()}))).await?;
    connlog::note(id, "pair_request", "posted", ms(asked));
    let Some(request) = value["id"].as_str().filter(|id| path_id(id).is_ok()) else {
        return Err((StatusCode::BAD_GATEWAY, "Invalid pairing response".into()));
    };
    *pending_pair = Some(PendingPair { id: request.into(), owner: owner.into(), computer: id.into(), fingerprint, expires: Instant::now() + Duration::from_secs(120), next: Instant::now() + pair_poll_delay(Duration::ZERO), since: Instant::now() });
    let _ = events.send(Event::Message(pairing_with(&computer.name))).await;
    Ok(String::new())
}
#[cfg(test)]
impl Api {
    /// A client for a scripted account worker on a local port.
    pub(crate) fn for_test(base: String) -> Self {
        Api { client: Client::new(), token: Some("d".repeat(64)), base }
    }
}
/// `connect_owned` with the saved credential given directly, for tests.
#[cfg(test)]
pub(crate) async fn connect_owned_for_test(api: &Api, owner: &str, id: &str, known: &[OwnedComputer], saved: Option<Computer>, pending_pair: &mut Option<PendingPair>, events: &mpsc::Sender<Event>) -> Result<String, (StatusCode, String)> {
    connect_owned(api, owner, id, known, &|_: &str, _: &str| saved.clone(), pending_pair, events).await
}
/// Pairs with one of the account's computers without anyone asking: the account passes a request to
/// the computer, the computer answers with a one-use link, and this connects once to spend it.
/// The device credential that comes out is returned to be saved. Nothing is shown.
async fn auto_pair(api: Api, id: String, fingerprint: [u8; 32], limit: Duration) -> AutoOut {
    let begun = Instant::now();
    let result: Result<Computer, String> = async {
        let asked = Instant::now();
        let device = crate::device_name();
        let value = api.call(Method::POST, "/v1/owner-pairings", Some(json!({"computer": id, "device": device}))).await.map_err(|(_, note)| note)?;
        connlog::note(&id, "pair_request", "auto", ms(asked));
        let request = value["id"].as_str().filter(|r| path_id(r).is_ok()).ok_or("Invalid pairing response")?.to_string();
        let waiting = Instant::now();
        let answer = loop {
            tokio::time::sleep(pair_poll_delay(waiting.elapsed())).await;
            if waiting.elapsed() > limit {
                let _ = api.call(Method::DELETE, &format!("/v1/owner-pairings/{request}"), None).await;
                return Err("The computer did not answer".to_string());
            }
            match api.call(Method::GET, &format!("/v1/owner-pairings/{request}"), None).await {
                Ok(value) if value["state"] == "pending" => {}
                Ok(value) => break value,
                Err((status, _)) if status.is_server_error() => {}
                Err((_, note)) => return Err(note),
            }
        };
        connlog::note(&id, "pair_wait", "answered", ms(waiting));
        let pairing = answer["link"].as_str().and_then(|link| Pairing::parse(link).ok())
            .filter(|pairing| pairing.fingerprint == fingerprint && answer["certificate_fp"].as_str().and_then(|fp| secpar_client::pairing::fingerprint(fp).ok()) == Some(fingerprint))
            .ok_or("Computer identity did not match its account registration")?;
        let mut connected = Connected::pair_lan_first(pairing, &device).await?;
        let computer = connected.computer.clone();
        let _ = connected.socket.close(None).await;
        Ok(computer)
    }.await;
    connlog::note(&id, "auto_pair", if result.is_ok() { "saved" } else { "failed" }, ms(begun));
    AutoOut { id, result }
}
pub(crate) struct AutoOut {
    id: String,
    result: Result<Computer, String>,
}
pub(crate) struct PendingPair {
    id: String, owner: String, computer: String, fingerprint: [u8;32],
    expires: Instant, next: Instant, since: Instant,
}
/// What one sync of the account's computers found.
struct SyncOut {
    host: Result<local_host::State, String>,
    computers: Result<Vec<OwnedComputer>, (StatusCode, String)>,
}
/// The local host check and the computer list run side by side, so a slow local service does not
/// hold up the list, and the list does not wait for the host.
async fn synchronize_owned(api: Api, owner: String, enroll: bool) -> SyncOut {
    let started = Instant::now();
    let out = gather(
        async { api.ensure_host_via(&owner, enroll, local_host::call).await.map_err(|(_, note)| note) },
        api.computers(),
    ).await;
    connlog::note("account", "account_fetch", "sync", ms(started));
    out
}
async fn gather(host: impl Future<Output = Result<local_host::State, String>>, computers: impl Future<Output = Result<Vec<OwnedComputer>, (StatusCode, String)>>) -> SyncOut {
    let (host, computers) = tokio::join!(host, computers);
    SyncOut { host, computers }
}
type Background<T> = Option<Pin<Box<dyn Future<Output = T>>>>;
enum Wake {
    Command(Command),
    Tick,
    Sync(SyncOut),
    Auto(AutoOut),
}
/// What the worker does next: a command, the end of a background job, or just the clock. A job in
/// the background (the sync, an automatic pairing) never holds up a command. None when the app is
/// closing.
async fn next_wake(rx: &mut mpsc::Receiver<Command>, tick: Duration, sync_fut: &mut Background<SyncOut>, auto_fut: &mut Background<AutoOut>) -> Option<Wake> {
    Some(tokio::select! {
        command = rx.recv() => Wake::Command(command?),
        _ = tokio::time::sleep(tick) => Wake::Tick,
        out = async { sync_fut.as_mut().expect("guarded").await }, if sync_fut.is_some() => Wake::Sync(out),
        out = async { auto_fut.as_mut().expect("guarded").await }, if auto_fut.is_some() => Wake::Auto(out),
    })
}
#[derive(Default)]
struct Seen { friends: std::collections::HashSet<String>, requests: std::collections::HashSet<String>, primed: bool,
    /// Requests with a notification on screen, so it goes once the request is answered anywhere.
    shown: std::collections::HashSet<String> }
/// Ids of the requests still waiting for this account's answer.
fn waiting_ids(me: &str, friends: &[Friend], requests: &[Incoming]) -> std::collections::HashSet<String> {
    friends.iter().filter(|f| f.state == "pending" && f.requester != me).map(|f| f.id.clone())
        .chain(requests.iter().filter(|r| r.owner == me && r.state == "pending").map(|r| r.id.clone())).collect()
}
/// Alerts for requests this account has not been told about yet. Friend requests that were already
/// waiting when the app started are not announced again, because they carry no time.
fn new_alerts(me: &str, friends: &[Friend], requests: &[Incoming], seen: &mut Seen) -> Vec<crate::alerts::Alert> {
    let mut out = vec![];
    for f in friends.iter().filter(|f| f.state == "pending" && f.requester != me) {
        if seen.friends.insert(f.id.clone()) && seen.primed {
            seen.shown.insert(f.id.clone());
            out.push(crate::alerts::Alert {
                title: "Friend request".into(),
                body: format!("@{} wants to be your friend", f.handle),
                id: f.id.clone(),
                yes: Answer::AcceptFriend,
                no: Answer::DeclineFriend,
            });
        }
    }
    seen.primed = true;
    for r in requests.iter().filter(|r| r.owner == me && r.state == "pending") {
        if seen.requests.insert(r.id.clone()) {
            seen.shown.insert(r.id.clone());
            out.push(crate::alerts::Alert {
                title: "Connection request".into(),
                body: format!("@{} wants to use {}", r.guest_handle, r.computer_name.as_deref().unwrap_or("your computer")),
                id: r.id.clone(),
                yes: Answer::AllowConnection,
                no: Answer::DenyConnection,
            });
        }
    }
    out
}
/// Runs when a toast button starts this program with a signed link. It answers and exits.
pub fn answer_link(uri: &str) -> Result<String, String> {
    // This process skips the window's start-up, so TLS needs its provider here or the first request aborts.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let key = crate::alerts::key().ok_or("Secure storage is unavailable")?;
    // Disconnect on a Connected popup: this computer's own host ends the session. The tray's
    // Disconnected popup follows, so nothing else is said here.
    if let Some(id) = crate::alerts::verify_kick(&key, uri) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| "Could not start networking")?;
        runtime.block_on(crate::local_host::call("disconnect_friend", serde_json::json!({"id": id})))?;
        return Ok(String::new());
    }
    let (answer, id) = crate::alerts::verify(&key, uri).ok_or("This link is not valid")?;
    let token = vault::load(CREDENTIAL)?.ok_or("Sign in to Secpar first")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_| "Could not start networking")?;
    runtime.block_on(async {
        let base = origin();
        let client = http(&base).timeout(Duration::from_secs(15)).build()
            .map_err(|_| "Could not start secure account networking".to_string())?;
        let api = Api { client, token: Some(token), base };
        api.answer(answer, &id).await.map_err(|(_, note)| note)?;
        crate::alerts::signal_answered();
        Ok(match answer { Answer::AllowConnection => "Allowed", Answer::DenyConnection => "Denied", Answer::AcceptFriend => "Friend added", Answer::DeclineFriend => "Declined" }.into())
    })
}
pub fn start(ctx: eframe::egui::Context) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>) {
    let (tx, mut rx) = mpsc::channel(16);
    let tx_alerts = tx.clone();
    let tx_changes = tx.clone();
    let (events, output) = mpsc::channel(32);
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(_) => return,
        };
        runtime.block_on(async move {
            // Keyring I/O runs on this dedicated worker, never the render thread.
            // A computer saved by the old link pairing is dropped for good.
            let _ = vault::forget("paired-computer");
            // When the store can't be read (it may not be up yet right after a boot), the saved sign-in is
            // looked for again. Not on a Mac, where each look can ask for the Keychain password.
            let mut retry_vault=None;
            let token=match vault::load(CREDENTIAL) { Ok(t)=>t,Err(note)=>{
                if !cfg!(target_os="macos") { retry_vault=Some(Instant::now()+VAULT_RETRY); }
                let _=events.send(Event::Message(note)).await;None
            } };
            if token.is_none() { let _=events.send(Event::NothingToRestore).await; ctx.request_repaint(); }
            let base=origin();
            let client=match http(&base).timeout(Duration::from_secs(15)).connect_timeout(Duration::from_secs(8)).build() { Ok(c)=>c,Err(_)=>{let _=events.send(Event::SignedOut("Could not start secure account networking".into())).await;ctx.request_repaint();return} };
            // The local service may be slow to answer. Nothing else waits for it.
            { let host_events=events.clone(); let host_ctx=ctx.clone(); tokio::spawn(async move { let _=host_events.send(Event::Host(local_host::state().await)).await; host_ctx.request_repaint(); }); }
            ctx.request_repaint();
            let mut api=Api{client,token,base};
            let mut pending_pair: Option<PendingPair> = None;
            let mut pending_guest: Option<PendingGuest> = None;
            let mut friend_tasks = crate::friend_previews::Tasks::default();
            let mut next_friend_computers = Instant::now();
            let mut was_focused = true;
            let mut live: Option<(String, tokio::task::JoinHandle<()>)> = None;
            let mut signed_owner: Option<String> = None;
            let mut suppressed_owner = vault::load("host-auto-link-disabled").ok().flatten();
            let mut next_owned = Instant::now();
            let mut next_alerts = Instant::now();
            let mut pending_requests = false;
            let mut seen = Seen::default();
            let mut known: Vec<OwnedComputer> = vec![];
            let mut local_id: Option<String> = None;
            let storage_logged: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
            // The first sync says which computer is this one. Until then nothing is paired by itself.
            let mut synced = false;
            let mut sync_fut: Background<SyncOut> = None;
            let mut auto_fut: Background<AutoOut> = None;
            let mut auto_for: Option<String> = None;
            let mut want_after_auto: Option<String> = None;
            let mut auto_tried: HashMap<String, Instant> = HashMap::new();
            // When the saved sign-in could not be checked at startup, the next attempt.
            let mut retry_sign_in: Option<Instant> = None;
            // The signed-in account, and the last account and computer list written to disk.
            let mut me: Option<User> = None;
            let mut known_saved = String::new();
            let mut known_friends: Vec<Friend> = vec![];
            let mut known_shared: Vec<FriendComputer> = vec![];
            // Photo downloads started, by username and version, so a failing one waits before another try.
            let mut photo_tried: HashMap<String, Instant> = HashMap::new();
            if api.token.is_some() {
                // The profile and the computer list are independent: one round trip, not two.
                let started = Instant::now();
                // Friends' computers come in the same round trip, so they show with the owner's own.
                let checks = async { tokio::join!(api.snapshot(), api.computers(), api.friend_computers()) };
                let (snapshot, computers, shared) = tokio::time::timeout(RESTORE_LIMIT, checks).await.unwrap_or_else(|_| {
                    let late = || (StatusCode::SERVICE_UNAVAILABLE, NO_ANSWER.to_string());
                    (Err(late()), Err(late()), Err(late()))
                });
                connlog::note("account", "account_fetch", "startup", ms(started));
                match snapshot {
                    Ok((user,friends,blocked))=>{
                        signed_owner=Some(user.id.clone());next_owned=Instant::now();me=Some(user.clone());known_friends=friends.clone();
                        if let Ok(list)=computers { known=list.clone(); let _=events.send(Event::Owned(list)).await; }
                        let _=events.send(Event::SignedIn{user,friends,blocked,note:String::new()}).await;
                        if let Ok(list)=shared { known_shared=list.clone(); friend_tasks.sync(&api,&list,&events,&ctx); let _=events.send(Event::FriendComputers(list)).await; next_friend_computers=Instant::now()+Duration::from_secs(4); }
                    }
                    Err((status,note))=>{
                        if status==StatusCode::UNAUTHORIZED {api.token=None;let _=vault::forget(CREDENTIAL);forget_known();let _=events.send(Event::SignedOut(note)).await;}
                        else {
                            // Busy or unreachable (429, 5xx, offline): the saved sign-in stays and is tried again,
                            // and the computers last heard of stay in reach on this network meanwhile.
                            retry_sign_in=Some(Instant::now()+Duration::from_secs(30));
                            match load_known() {
                                Some(last)=>{
                                    signed_owner=Some(last.user.id.clone());me=Some(last.user.clone());next_owned=Instant::now()+Duration::from_secs(120);
                                    known=last.computers.clone();
                                    let _=events.send(Event::Owned(last.computers)).await;
                                    known_friends=last.friends.clone();known_shared=last.friend_computers.clone();
                                    let _=events.send(Event::SignedIn{user:last.user,friends:last.friends,blocked:Vec::new(),note:UNREACHABLE.into()}).await;
                                    let _=events.send(Event::FriendComputers(last.friend_computers)).await;
                                }
                                None=>{let _=events.send(Event::SignedOut(note)).await;}
                            }
                        }
                    }
                }
                ctx.request_repaint();
            }
            loop {
                if let Some(user)=&me { save_known(user,&known,&known_friends,&known_shared,&mut known_saved); }
                if retry_vault.is_some_and(|at|Instant::now()>=at) {
                    retry_vault=None;
                    if api.token.is_none() {
                        match vault::load(CREDENTIAL) {
                            Ok(Some(token))=>{api.token=Some(token);retry_sign_in=Some(Instant::now());}
                            Ok(None)=>{}
                            Err(_)=>retry_vault=Some(Instant::now()+VAULT_RETRY),
                        }
                    }
                }
                if retry_sign_in.is_some_and(|at|Instant::now()>=at) {
                    retry_sign_in=None;
                    if api.token.is_some() {
                        let (snapshot, computers, shared) = tokio::join!(api.snapshot(), api.computers(), api.friend_computers());
                        match snapshot {
                            Ok((user,friends,blocked))=>{
                                signed_owner=Some(user.id.clone());next_owned=Instant::now();me=Some(user.clone());known_friends=friends.clone();
                                if let Ok(list)=computers { known=list.clone(); let _=events.send(Event::Owned(list)).await; }
                                let _=events.send(Event::SignedIn{user,friends,blocked,note:String::new()}).await;
                                if let Ok(list)=shared { known_shared=list.clone(); friend_tasks.sync(&api,&list,&events,&ctx); let _=events.send(Event::FriendComputers(list)).await; next_friend_computers=Instant::now()+Duration::from_secs(4); }
                                ctx.request_repaint();
                            }
                            Err((StatusCode::UNAUTHORIZED,note))=>{api.token=None;signed_owner=None;me=None;let _=vault::forget(CREDENTIAL);forget_known();let _=events.send(Event::SignedOut(note)).await;}
                            Err(_)=>retry_sign_in=Some(Instant::now()+Duration::from_secs(60)),
                        }
                    }
                }
                // While a pairing is under way the loop looks at it often. Otherwise once a second is plenty.
                let tick = if pending_pair.is_some() || auto_fut.is_some() { Duration::from_millis(150) } else { Duration::from_secs(1) };
                let Some(wake) = next_wake(&mut rx, tick, &mut sync_fut, &mut auto_fut).await else { break };
                let mut command=None;
                match wake {
                    Wake::Command(c)=>command=Some(c),
                    Wake::Tick=>{}
                    Wake::Sync(out)=>{
                        sync_fut=None;
                        if api.token.is_some() {
                            synced=true;
                            if let Ok(state)=&out.host { local_id=state.computer.clone(); }
                            let _ = events.send(Event::Host(out.host)).await;
                            match out.computers {
                                Ok(list)=>{ known=list.clone(); let _ = events.send(Event::Owned(list)).await; }
                                Err((StatusCode::UNAUTHORIZED,note))=>{
                                    let _=events.send(Event::SignedOut(note)).await;
                                    api.token=None; signed_owner=None; pending_pair=None; let _=vault::forget(CREDENTIAL);
                                }
                                Err((_,note))=>{ let _ = events.send(Event::Message(note)).await; }
                            }
                            ctx.request_repaint();
                        }
                    }
                    Wake::Auto(out)=>{
                        auto_fut=None; auto_for=None;
                        let wanted=want_after_auto.take().filter(|id| *id==out.id);
                        match (out.result, signed_owner.clone()) {
                            (Ok(computer), Some(owner))=>{
                                if let Ok(key)=owned_key(&owner,&out.id) {
                                    match serde_json::to_string(&computer).map_err(|_|"Could not remember this computer".to_string()).and_then(|v| vault::save(&key,&v)) {
                                        Ok(())=>{}, Err(note)=>{ let _=events.send(Event::StorageNote(note)).await; }
                                    }
                                }
                                if wanted.is_some() { let _=events.send(Event::OwnedConnection(OwnedConnection::Cached{owner,id:out.id,computer})).await; }
                            }
                            (Err(note),_)=>{ if wanted.is_some() { let _=events.send(Event::Message(note)).await; } }
                            (Ok(_),None)=>{}
                        }
                        let _=events.send(Event::Busy(false)).await;
                        ctx.request_repaint();
                    }
                }
                if let Some(Command::Search(query))=&command {
                    if api.token.is_some() { let _=events.send(Event::Directory(api.search(query).await.map_err(|(_,note)|note))).await; ctx.request_repaint(); }
                    continue;
                }
                if matches!(command,Some(Command::RequestGuest{..})|Some(Command::CancelGuest)) {
                    if let Some(old)=pending_guest.take() {
                        // Nobody waits for the answer any more: the owner should not be asked either.
                        let api=api.clone();
                        tokio::spawn(async move { let _=api.revoke_request(&old.id).await; });
                    }
                    if let Some(Command::RequestGuest{computer,permissions})=command {
                        let refused=match api.request_access(&computer.id,&permissions).await {
                            // The service is down. A computer that knows this device lets it in without it.
                            Err((status,note)) if status.is_server_error()=>match Grant::without_accounts(&computer) {
                                Some(grant)=>{let _=events.send(Event::Guest(Guest::Grant(grant))).await;None}
                                None=>Some((status,note)),
                            },
                            Ok((id,state,expires_in,kept))=>{
                                let mut p=PendingGuest{id,computer,permissions:kept,expires:Instant::now()+Duration::from_secs(expires_in.clamp(1,600)),next:Instant::now()+Duration::from_secs(2),approved:false};
                                if state=="approved" {
                                    p.approved=true;
                                    match api.claim(&p.id,&p.computer,p.permissions.clone()).await {
                                        Ok(grant)=>{let _=events.send(Event::Guest(Guest::Grant(grant))).await;None},
                                        Err(e)=>Some(e),
                                    }
                                } else {
                                    let _=events.send(Event::Guest(Guest::Waiting(p.computer.owner_handle.clone()))).await;
                                    pending_guest=Some(p);
                                    None
                                }
                            }
                            Err(e)=>Some(e),
                        };
                        if let Some((status,note))=refused {
                            if status==StatusCode::UNAUTHORIZED {api.token=None;signed_owner=None;let _=vault::forget(CREDENTIAL);let _=events.send(Event::SignedOut(note)).await;}
                            else {let _=events.send(Event::Guest(Guest::Refused(note))).await;}
                        }
                    }
                    ctx.request_repaint();
                    continue;
                }
                if matches!(command,Some(Command::Changed)) { command=None; next_friend_computers=Instant::now(); next_alerts=Instant::now(); }
                // A notification button answered in its own process: show the result here at once.
                if crate::alerts::take_answered() { next_alerts=Instant::now(); }
                if let Some(command)=command {
                    let _=events.send(Event::Busy(true)).await;
                    let skip_refresh=matches!(&command,Command::HostRefresh|Command::LinkHost|Command::UnlinkHost|Command::ConnectOwned(_)|Command::RememberOwned{..}|Command::Security(_));
                    // An answer that failed leaves its request waiting: the lists were cleared of it at once.
                    let answering=matches!(&command,Command::Answer(..));
                    let result: Result<String,(StatusCode,String)>= match command {
                        Command::Changed=>Ok(String::new()),
                        Command::HostRefresh=>{let _=events.send(Event::Host(local_host::state().await)).await;let _=events.send(Event::Message(String::new())).await;Ok(String::new())},
                        Command::LinkHost=>match api.link_host().await {
                            Ok(state)=>{suppressed_owner=None;let _=vault::forget("host-auto-link-disabled");let _=events.send(Event::Host(Ok(state))).await;let _=events.send(Event::Message("Host linked. Friend access remains off.".into())).await;Ok(String::new())},
                            Err(e)=>Err(e)
                        },
                        Command::UnlinkHost=>{
                            match local_host::call("host_account_unlink",Value::Null).await {
                                Ok(value)=>{suppressed_owner=signed_owner.clone();if let Some(owner)=&suppressed_owner {let _=vault::save("host-auto-link-disabled",owner);}let state=serde_json::from_value(value).map_err(|_|"Invalid host response".to_string());let _=events.send(Event::Host(state)).await;let _=events.send(Event::Message("Host unlinked".into())).await;Ok(String::new())},
                                Err(e)=>Err((StatusCode::BAD_GATEWAY,e))
                            }
                        },
                        Command::Auth(crate::signin::Request::Server(origin))=>{
                            // A server is saved only once it answers like a Secpar account server.
                            let base=origin.clone().unwrap_or_else(||ORIGIN.into());
                            secpar_home::forget(&base);
                            let base=secpar_home::base(&base);
                            let answer=match http(&base).timeout(Duration::from_secs(12)).build() {
                                Ok(client)=>match client.get(format!("{base}/health")).send().await {
                                    Ok(r) if r.status().is_success()=>r.json::<Value>().await.ok().filter(|v|v["service"]=="secpar-accounts").map(|_|client),
                                    _=>None,
                                },
                                Err(_)=>None,
                            };
                            match answer {
                                Some(_) => {
                                    let mut settings=crate::client_settings::Settings::load();
                                    settings.server=origin.clone().unwrap_or_default();
                                    settings.save();
                                    match http(&base).timeout(Duration::from_secs(15)).connect_timeout(Duration::from_secs(8)).build() {
                                        Ok(client)=>{api.client=client;api.base=base;let _=events.send(Event::Auth{route:"server",result:Ok(())}).await;}
                                        Err(_)=>{let _=events.send(Event::Auth{route:"server",result:Err("Could not start secure account networking".into())}).await;}
                                    }
                                }
                                None=>{let _=events.send(Event::Auth{route:"server",result:Err("Can't reach that server.".into())}).await;}
                            }
                            Ok(String::new())
                        },
                        Command::Auth(request)=>{
                            let route=request.route();
                            match api.call(Method::POST,&format!("/v1/app/{route}"),Some(request.body())).await {
                                Ok(data) if route=="sign-in"||route=="two-step"=>{
                                    let token=data["token"].as_str().unwrap_or("");
                                    if token.len()!=64 || !token.bytes().all(|b|b.is_ascii_hexdigit()) {
                                        let _=events.send(Event::Auth{route,result:Err("The account service sent an invalid session.".into())}).await;
                                    } else {
                                        let note=vault::save(CREDENTIAL,token).err().unwrap_or_default();api.token=Some(token.into());
                                        match api.snapshot().await {
                                            Ok((user,friends,blocked))=>{signed_owner=Some(user.id.clone());next_owned=Instant::now();me=Some(user.clone());known_friends=friends.clone();let _=events.send(Event::SignedIn{user,friends,blocked,note}).await;},
                                            Err((status,note))=>{if status==StatusCode::UNAUTHORIZED{api.token=None;let _=vault::forget(CREDENTIAL);}let _=events.send(Event::Auth{route,result:Err(note)}).await;}
                                        }
                                    }
                                }
                                Ok(_)=>{let _=events.send(Event::Auth{route,result:Ok(())}).await;}
                                Err((_,note))=>{let _=events.send(Event::Auth{route,result:Err(note)}).await;}
                            }
                            Ok(String::new())
                        }
                        Command::Security(call)=>{
                            let (verb,_)=call.route();
                            let method=match verb{"GET"=>Method::GET,"DELETE"=>Method::DELETE,_=>Method::POST};
                            match api.call(method,&call.path(),call.body()).await {
                                Ok(_) if call==crate::security::Call::SignOutEverywhere=>{
                                    // Every session of the account is gone, this one too: sign out here as well.
                                    pending_pair=None;signed_owner=None;api.token=None;
                                    forget_known();me=None;known.clear();known_saved.clear();
                                    let note=vault::forget(CREDENTIAL).err().unwrap_or_else(||"Signed out everywhere".into());
                                    let _=events.send(Event::SignedOut(note)).await;
                                }
                                Ok(_) if matches!(call,crate::security::Call::RemoveDevice(_))=>{
                                    // Removed: read the list again, with the history line it made.
                                    let answer=match api.call(Method::GET,"/v1/me/devices",None).await {
                                        Ok(data)=>crate::security::Answer::read(&crate::security::Call::Devices,&data),
                                        Err((_,note))=>crate::security::Answer::Failed(note),
                                    };
                                    let _=events.send(Event::Security(answer)).await;
                                }
                                Ok(data)=>{let _=events.send(Event::Security(crate::security::Answer::read(&call,&data))).await;}
                                Err((StatusCode::UNAUTHORIZED,note))=>{api.token=None;signed_owner=None;let _=vault::forget(CREDENTIAL);let _=events.send(Event::SignedOut(note)).await;}
                                Err((_,note))=>{let _=events.send(Event::Security(crate::security::Answer::Failed(note))).await;}
                            }
                            Ok(String::new())
                        }
                        Command::SignOut=>{
                            pending_pair=None;
                            signed_owner=None;
                            // Revoke remotely first. Offline logout still forgets locally and reports the limit.
                            let revoked=if api.token.is_some(){api.call(Method::POST,"/auth/logout",None).await.is_ok()}else{true};
                            api.token=None;
                            forget_known();me=None;known.clear();known_saved.clear();let note=match vault::forget(CREDENTIAL){Err(note)=>note,Ok(()) if !revoked=>"Signed out here only".into(),_=>String::new()};
                            let _=events.send(Event::SignedOut(note)).await;Ok(String::new())
                        }
                        Command::RememberOwned{owner,id,computer}=>{
                            if signed_owner.as_deref()!=Some(&owner) {Ok(String::new())} else {
                                match owned_key(&owner,&id).and_then(|key| serde_json::to_string(&computer).map_err(|_|"Could not remember this computer".into()).and_then(|value| vault::save(&key,&value))) {
                                    Ok(())=>Ok(String::new()),Err(note)=>{let _=events.send(Event::StorageNote(note)).await;Ok(String::new())}
                                }
                            }
                        }
                        Command::ForgetOwned{owner,id}=>{
                            if signed_owner.as_deref()==Some(&owner) { if let Ok(key)=owned_key(&owner,&id) { let _=vault::forget(&key); } }
                            Ok(String::new())
                        }
                        Command::RemoveComputer(id)=>{
                            let removed=match path_id(&id) {
                                Err(note)=>Err((StatusCode::BAD_REQUEST,note)),
                                Ok(_)=>api.call(Method::DELETE,&format!("/v1/computers/{id}"),None).await.map(|_| {
                                    if let Some(owner)=signed_owner.as_deref() { if let Ok(key)=owned_key(owner,&id) { let _=vault::forget(&key); } }
                                    known.retain(|c| c.id!=id);
                                    next_friend_computers=Instant::now();
                                    String::new()
                                }),
                            };
                            // Still on the account: it goes back into the list it left at the click.
                            if removed.is_err() { let _=events.send(Event::Owned(known.clone())).await; }
                            removed
                        }
                        Command::ConnectOwned(id)=>{
                            // The last one asked for wins: an earlier one still being paired opens nothing.
                            want_after_auto=None;
                            // Withdrawing an old request is not on the way to the new connection.
                            if let Some(old)=pending_pair.take() { let api=api.clone(); tokio::spawn(async move { let _=api.call(Method::DELETE,&format!("/v1/owner-pairings/{}",old.id),None).await; }); }
                            match signed_owner.clone().filter(|_| api.token.is_some()) {
                                Some(_) if auto_for.as_deref()==Some(id.as_str())=>{
                                    // The computer is being paired in the background already: wait for that.
                                    want_after_auto=Some(id.clone());
                                    let name=known.iter().find(|c| c.id==id).map(|c| c.name.clone()).unwrap_or_default();
                                    let _=events.send(Event::Message(pairing_with(&name))).await;
                                    Ok(String::new())
                                }
                                Some(owner)=>connect_owned(&api,&owner,&id,&known,&saved_owned,&mut pending_pair,&events).await,
                                None=>Err((StatusCode::UNAUTHORIZED,"Sign in to connect to your computers".into())),
                            }
                        }
                        Command::Refresh=>{next_friend_computers=Instant::now();Ok(String::new())},
                        Command::RequestGuest{..}|Command::CancelGuest=>Ok(String::new()),
                        Command::Search(_)=>Ok(String::new()),
                        Command::SetVisible(visible)=>api.call(Method::PUT,"/v1/me/visibility",Some(json!({"visible":visible}))).await.map(|_| String::new()),
                        Command::SetPhoto(bytes)=>api.call_with(Method::PUT,"/v1/me/avatar",None,Some(bytes.clone())).await.map(|v| {
                            // Kept here at once, so it shows without a download.
                            if let (Some(user),Some(version))=(&me,v["avatar"].as_str()) {
                                if crate::avatars::store(&user.handle,version,&bytes).is_ok() { crate::avatars::note(&user.handle,Some(version)); }
                            }
                            String::new()
                        }),
                        Command::RemovePhoto=>api.call(Method::DELETE,"/v1/me/avatar",None).await.map(|_| {
                            if let Some(user)=&me { crate::avatars::note(&user.handle,None); }
                            String::new()
                        }),
                        Command::Answer(answer,id)=>api.answer(answer,&id).await.map(|_| {
                            // Its notification closes and every list catches up now, not at the next poll.
                            crate::alerts::clear(&id); seen.shown.remove(&id); next_alerts=Instant::now();
                            match answer {
                            Answer::AllowConnection=>"Request allowed".into(),Answer::DenyConnection=>"Request denied".into(),
                            Answer::AcceptFriend=>"Friend added".into(),Answer::DeclineFriend=>String::new(),
                        }}),
                        Command::Action(action)=>{
                            match action_request(&action) {
                                Err(note)=>Err((StatusCode::BAD_REQUEST,note)),
                                Ok((method,path))=>api.call(method,&path,action_body(&action)).await.map(|_| match action {Action::Invite(_)=>"Friend request sent".into(),Action::Block(_)=>BLOCKED_NOTE.into(),_=>String::new()})
                            }
                        }
                    };
                    match result {
                        Err((status,note))=>{
                            if status==StatusCode::UNAUTHORIZED {api.token=None;let _=vault::forget(CREDENTIAL);let _=events.send(Event::SignedOut(note)).await;}
                            else {let _=events.send(Event::Message(note)).await;if answering {next_alerts=Instant::now();}}
                        }
                        Ok(note) if api.token.is_some()&&!skip_refresh=>match api.snapshot().await {
                            Ok((user,friends,blocked))=>{signed_owner=Some(user.id.clone());next_owned=Instant::now();me=Some(user.clone());known_friends=friends.clone();let _=events.send(Event::SignedIn{user,friends,blocked,note}).await;}
                            Err((status,note))=>{if status==StatusCode::UNAUTHORIZED{api.token=None;let _=vault::forget(CREDENTIAL);let _=events.send(Event::SignedOut(note)).await;}else{let _=events.send(Event::Message(note)).await;}}
                        },_=>{}
                    }
                    let _=events.send(Event::Busy(false)).await;ctx.request_repaint();
                }
                if api.token.is_none() { friend_tasks.stop(); pending_pair=None; pending_guest=None; signed_owner=None; next_friend_computers=Instant::now(); sync_fut=None; auto_fut=None; auto_for=None; want_after_auto=None; known.clear(); local_id=None; synced=false; }
                // The live channel follows the signed-in session.
                match (api.token.clone().filter(|_| signed_owner.is_some()), &live) {
                    (Some(token), Some((current, _))) if *current == token => {}
                    (Some(token), _) => {
                        if let Some((_, task)) = live.take() { task.abort(); crate::account_events::LIVE.store(false, std::sync::atomic::Ordering::Relaxed); }
                        live = Some((token.clone(), tokio::spawn(crate::account_events::run(token, tx_changes.clone()))));
                    }
                    (None, Some(_)) => { if let Some((_, task)) = live.take() { task.abort(); crate::account_events::LIVE.store(false, std::sync::atomic::Ordering::Relaxed); } }
                    (None, None) => {}
                }
                // Changes arrive on the live channel. Polling is only the fallback: every ten minutes
                // while the channel is up; otherwise every minute in front, at once on looking at it
                // again, and every five minutes behind other windows.
                let channel=crate::account_events::is_live();
                let focused=ctx.input(|i| i.viewport().focused.unwrap_or(true) && !i.viewport().minimized.unwrap_or(false));
                if focused && !was_focused { next_friend_computers=Instant::now(); }
                was_focused=focused;
                if signed_owner.is_some() && api.token.is_some() && Instant::now()>=next_friend_computers {
                    next_friend_computers=Instant::now()+Duration::from_secs(if channel {600} else if focused {60} else {300});
                    let (shared,own)=tokio::join!(api.friend_computers(),api.computers());
                    if let Ok(list)=own { known=list.clone(); let _=events.send(Event::Owned(list)).await; }
                    match shared {
                        Ok(list)=>{known_shared=list.clone();friend_tasks.sync(&api,&list,&events,&ctx);let _=events.send(Event::FriendComputers(list)).await;}
                        Err((StatusCode::UNAUTHORIZED,note))=>{api.token=None;signed_owner=None;pending_pair=None;pending_guest=None;let _=vault::forget(CREDENTIAL);let _=events.send(Event::SignedOut(note)).await;}
                        Err(_)=>{}
                    }
                    ctx.request_repaint();
                }
                if pending_guest.as_ref().is_some_and(|p|Instant::now()>=p.next) {
                    let mut p=pending_guest.take().unwrap();
                    p.next=Instant::now()+Duration::from_secs(2);
                    let owner=p.computer.owner_handle.clone();
                    if Instant::now()>=p.expires {
                        let _=events.send(Event::Guest(Guest::Refused(format!("@{owner} did not answer.")))).await;
                    } else {
                        match api.request_state(&p.id).await {
                            Ok((state,_)) if state=="pending"=>{pending_guest=Some(p);},
                            Ok((state,approved)) if state=="approved"=>{
                                p.approved=true;
                                if let Some(list)=approved {p.permissions=list;}
                                match api.claim(&p.id,&p.computer,p.permissions.clone()).await {
                                    Ok(grant)=>{let _=events.send(Event::Guest(Guest::Grant(grant))).await;},
                                    Err((status,_)) if status.is_server_error() && status!=StatusCode::BAD_GATEWAY =>{pending_guest=Some(p);},
                                    Err((_,note))=>{let _=events.send(Event::Guest(Guest::Refused(note))).await;},
                                }
                            }
                            Ok((state,_))=>{let _=events.send(Event::Guest(Guest::Refused(guest_refusal(&state,&owner,p.approved)))).await;},
                            Err((status,_)) if status.is_server_error()=>{pending_guest=Some(p);},
                            Err((StatusCode::UNAUTHORIZED,note))=>{api.token=None;signed_owner=None;pending_pair=None;let _=vault::forget(CREDENTIAL);let _=events.send(Event::SignedOut(note)).await;},
                            Err((_,note))=>{let _=events.send(Event::Guest(Guest::Refused(note))).await;},
                        }
                    }
                    ctx.request_repaint();
                }
                if sync_fut.is_none() {
                    if let Some(owner)=signed_owner.clone().filter(|_| api.token.is_some() && Instant::now()>=next_owned) {
                        next_owned=Instant::now()+Duration::from_secs(if channel {600} else {120});
                        let enroll=suppressed_owner.as_deref()!=Some(owner.as_str());
                        sync_fut=Some(Box::pin(synchronize_owned(api.clone(),owner,enroll)));
                    }
                }
                // Computers of the account that this device has no credential for are paired in the
                // background, so opening one later needs no pairing.
                if synced && auto_fut.is_none() && pending_pair.is_none() {
                    if let Some(owner)=signed_owner.as_deref().filter(|_| api.token.is_some()) {
                        // A store that cannot be read counts as holding the credential: nothing is
                        // paired by itself until it can be read again.
                        let saved=|id:&str| match read_owned(owner,id) {
                            Ok(found)=>found.map(|c| c.fingerprint),
                            Err(())=>{
                                if storage_logged.borrow_mut().insert(id.to_string()) { connlog::note(id,"credential","storage unavailable, automatic pairing held",0); }
                                known.iter().find(|c| c.id==id).and_then(fingerprint_of)
                            }
                        };
                        if let Some(next)=plan_auto_pair(&known,local_id.as_deref(),&saved,&auto_tried,Instant::now()).cloned() {
                            if let Some(fingerprint)=fingerprint_of(&next) {
                                auto_tried.insert(next.id.clone(),Instant::now());
                                auto_for=Some(next.id.clone());
                                auto_fut=Some(Box::pin(auto_pair(api.clone(),next.id,fingerprint,AUTO_PAIR_LIMIT)));
                            }
                        }
                    }
                }
                if let Some(me)=signed_owner.clone().filter(|_| api.token.is_some() && Instant::now()>=next_alerts) {
                    // While someone is waiting for an answer, look again soon, so a request answered
                    // from the notification leaves this window quickly too.
                    next_alerts=Instant::now()+Duration::from_secs(if channel {600} else if pending_requests {5} else {60});
                    match api.live().await {
                        Ok((friends,requests))=>{
                            pending_requests=requests.iter().any(|r| r.owner==me && r.state=="pending");
                            for alert in new_alerts(&me,&friends,&requests,&mut seen) { crate::alerts::show(alert,tx_alerts.clone()); }
                            // Answered here, in a notification or on another device: its notification goes too.
                            let waiting=waiting_ids(&me,&friends,&requests);
                            seen.shown.retain(|id| { let keep=waiting.contains(id); if !keep { crate::alerts::clear(id); } keep });
                            let _=events.send(Event::Live{friends,requests}).await;
                        }
                        Err((StatusCode::UNAUTHORIZED,note))=>{api.token=None;signed_owner=None;pending_pair=None;let _=vault::forget(CREDENTIAL);let _=events.send(Event::SignedOut(note)).await;}
                        Err(_)=>{}
                    }
                    ctx.request_repaint();
                }
                if api.token.is_none() { seen=Seen::default(); }
                // Photos the lists named that are not on disk yet, a few at a time in the background.
                if signed_owner.is_some() && api.token.is_some() {
                    for (handle,version) in crate::avatars::missing() {
                        let key=format!("{handle}-{version}");
                        if photo_tried.get(&key).is_some_and(|at| at.elapsed()<Duration::from_secs(300)) || photo_tried.len()>512 { continue; }
                        photo_tried.insert(key,Instant::now());
                        let (api,ctx)=(api.clone(),ctx.clone());
                        tokio::spawn(async move {
                            match api.photo(&handle,&version).await.and_then(|bytes| crate::avatars::store(&handle,&version,&bytes)) {
                                Ok(())=>ctx.request_repaint(),
                                Err(note)=>connlog::note("account","photo",&format!("@{handle}: {note}"),0),
                            }
                        });
                    }
                }
                if pending_pair.as_ref().is_some_and(|p|Instant::now()>=p.next) {
                    let p=pending_pair.as_mut().unwrap();
                    if Instant::now()>=p.expires {
                        pending_pair=None;let _=events.send(Event::Message("Computer didn't respond".into())).await;
                    } else {
                        p.next=Instant::now()+pair_poll_delay(p.since.elapsed());
                        match api.call(Method::GET,&format!("/v1/owner-pairings/{}",p.id),None).await {
                            Ok(value) if value["state"]=="pending"=>{},
                            Ok(value)=>{
                                let result=value["link"].as_str().and_then(|link|Pairing::parse(link).ok()).filter(|pairing|pairing.fingerprint==p.fingerprint && value["certificate_fp"].as_str().and_then(|fp|secpar_client::pairing::fingerprint(fp).ok())==Some(p.fingerprint));
                                if let Some(pairing)=result {
                                    let _=events.send(Event::OwnedConnection(OwnedConnection::Pair{owner:p.owner.clone(),id:p.computer.clone(),pairing})).await;
                                }else{let _=events.send(Event::Message("Computer identity did not match its account registration".into())).await;}
                                pending_pair=None;
                            }
                            Err((status,_)) if status.is_server_error()=>{},
                            Err((_,note))=>{pending_pair=None;let _=events.send(Event::Message(note)).await;}
                        }
                    }
                    ctx.request_repaint();
                }
            }
        });
    });
    (tx, output)
}

#[cfg(test)]
#[path = "connect_speed_tests.rs"]
mod speed_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn automatic_enrollment_reuses_a_current_link_and_cannot_transfer_other_accounts() {
        let api=Api{base:ORIGIN.into(),client:Client::new(),token:Some("d".repeat(64))};
        let state=json!({"computer":"00000000-0000-4000-8000-000000000010","owner":"alice","online":true});
        let result=api.ensure_host_via("alice",true,|command,_| {
            assert_eq!(command,"host_account_state"); std::future::ready(Ok(state.clone()))
        }).await.unwrap();
        assert!(result.online);
        assert!(api.ensure_host_via("bob",true,|command,_| {
            assert_eq!(command,"host_account_state"); std::future::ready(Ok(state.clone()))
        }).await.is_err());
        let unlinked=api.ensure_host_via("alice",false,|command,_| {
            assert_eq!(command,"host_account_state"); std::future::ready(Ok(json!({"online":false})))
        }).await.unwrap();
        assert!(unlinked.owner.is_none());
    }
    #[test]
    fn saved_owner_access_is_namespaced_by_both_account_and_computer() {
        let alice="00000000-0000-4000-8000-000000000001";
        let bob="00000000-0000-4000-8000-000000000002";
        let pc="00000000-0000-4000-8000-000000000010";
        assert_ne!(owned_key(alice,pc).unwrap(),owned_key(bob,pc).unwrap());
        assert_ne!(owned_key(alice,pc).unwrap(),owned_key(alice,bob).unwrap());
        assert!(owned_key("../account",pc).is_err());
        assert!(owned_key(alice,"../../paired-computer").is_err());
    }
    #[test]
    fn account_ids_cannot_inject_account_paths() {
        assert!(path_id("d0d12c4d-13f1-4fbc-b113-a89d901ac34b").is_ok());
        for code in ["../me", "abcd/../../blocks", "", "a".repeat(36).as_str()] {
            assert!(path_id(code).is_err());
        }
    }
    #[test]
    fn community_relays_are_plain_addresses_with_credentials() {
        let v = serde_json::json!({"server": "turn.example.com:3478", "relays": [
            {"server": "203.0.113.9:3478", "username": "1:secpar", "credential": "c"},
            {"server": "evil.example.com:3478", "username": "1:secpar", "credential": "c"},
            {"server": "198.51.100.2:3478", "username": "1:secpar"}
        ]});
        let r = community_relays(&v);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].server, "203.0.113.9:3478");
        assert!(community_relays(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn usernames_are_cleaned_before_they_reach_a_path() {
        assert_eq!(clean_username("  @River_2\n").unwrap(), "river_2");
        assert_eq!(clean_username("RIVER").unwrap(), "river");
        assert_eq!(clean_username(&"A".repeat(30)).unwrap(), "a".repeat(30));
        for bad in ["", "  ", "@", "@@river", "ab", "ri ver", "ri-ver", "../me", "river/accept", "river?x=1",
            "river#x", "%2e%2e", "river%2f", "r\u{131}ver", "\u{ff52}iver", "river\u{0}", &"a".repeat(31),
            "d0d12c4d-13f1-4fbc-b113-a89d901ac34b"] {
            assert!(clean_username(bad).is_err(), "{bad:?}");
        }
    }
    #[test]
    fn friend_actions_build_fixed_paths() {
        let id = "d0d12c4d-13f1-4fbc-b113-a89d901ac34b";
        let line = |a: Action| action_request(&a).map(|(m, p)| format!("{m} {p}"));
        assert_eq!(line(Action::Invite(" @Bob_Smith ".into())).unwrap(), "PUT /v1/friends/by-username/bob_smith");
        assert_eq!(line(Action::Invite("Sam@Secpar.Example.net".into())).unwrap(), "PUT /v1/friends/by-username/sam%40secpar.example.net");
        assert!(line(Action::Invite("sam@evil/path".into())).is_err());
        assert_eq!(line(Action::Accept(id.into())).unwrap(), format!("POST /v1/friends/{id}/accept"));
        assert_eq!(line(Action::Remove(id.into())).unwrap(), format!("DELETE /v1/friends/{id}"));
        assert_eq!(line(Action::Block(id.into())).unwrap(), format!("PUT /v1/blocks/{id}"));
        assert_eq!(line(Action::Unblock(id.into())).unwrap(), format!("DELETE /v1/blocks/{id}"));
        // A username is not an account id and an id is not a username.
        assert!(line(Action::Accept("river".into())).is_err());
        assert!(line(Action::Block("river".into())).is_err());
        assert!(line(Action::Invite(id.into())).is_err());
        assert!(line(Action::Invite("../me".into())).is_err());
        assert!(line(Action::Remove("../me".into())).is_err());
    }
    #[test]
    fn friend_settings_use_a_fixed_path_and_body() {
        let id = "d0d12c4d-13f1-4fbc-b113-a89d901ac34b";
        let action = Action::Setting { id: id.into(), input: Some("full"), connect: None };
        let (method, path) = action_request(&action).unwrap();
        assert_eq!((method, path.as_str()), (Method::PUT, format!("/v1/friends/{id}/settings").as_str()));
        assert_eq!(action_body(&action), Some(json!({"input": "full", "connect": null})));
        assert!(action_request(&Action::Setting { id: "../me".into(), input: None, connect: Some("ask") }).is_err());
        assert_eq!(action_body(&Action::Block(id.into())), None);
    }
    #[test]
    fn what_a_friend_may_do_is_shown_in_short_words() {
        let mut f = friend("a", "accepted", "a");
        assert_eq!(friend_summary(&f), "Ask first · View only");
        f.input = "full".into();
        f.connect = "always".into();
        assert_eq!(friend_summary(&f), "Any time · Keyboard and mouse");
        f.keyboard = Some(true);
        f.mouse = Some(false);
        assert_eq!(friend_summary(&f), "Any time · Keyboard only");
        assert_eq!(action_body(&Action::Input { id: "a".into(), keyboard: None, mouse: Some(true), browse: None }), Some(json!({"keyboard": null, "mouse": true})));
    }
    #[test]
    fn old_servers_without_settings_read_as_view_only_and_ask() {
        let f: Friend = serde_json::from_str(r#"{"id":"a","handle":"b","state":"accepted","requester":"a"}"#).unwrap();
        assert_eq!((f.input.as_str(), f.connect.as_str()), ("view", "ask"));
        let u: User = serde_json::from_str(r#"{"id":"a","handle":"b"}"#).unwrap();
        assert!(!u.visible);
    }
    fn friend(id: &str, state: &str, requester: &str) -> Friend {
        Friend { id: id.into(), handle: id.into(), state: state.into(), requester: requester.into(), input: "view".into(), connect: "ask".into(), keyboard: None, mouse: None, browse: None, mic: None, cam: None, avatar: None }
    }
    fn incoming(id: &str, owner: &str, state: &str) -> Incoming {
        Incoming { id: id.into(), owner: owner.into(), guest_handle: "bob".into(), computer_name: Some("Studio".into()), state: state.into(), guest_avatar: None }
    }
    #[test]
    fn alerts_fire_once_and_skip_requests_that_were_waiting_at_start() {
        let mut seen = Seen::default();
        let waiting = [friend("old", "pending", "old")];
        assert!(new_alerts("me", &waiting, &[], &mut seen).is_empty());
        let both = [friend("old", "pending", "old"), friend("new", "pending", "new"), friend("mine", "pending", "me"), friend("pal", "accepted", "pal")];
        let got = new_alerts("me", &both, &[incoming("r1", "me", "pending"), incoming("r2", "me", "approved"), incoming("r3", "other", "pending")], &mut seen);
        let titles: Vec<_> = got.iter().map(|a| (a.title.as_str(), a.id.as_str(), a.yes)).collect();
        assert_eq!(titles, vec![("Friend request", "new", Answer::AcceptFriend), ("Connection request", "r1", Answer::AllowConnection)]);
        assert_eq!(got[1].body, "@bob wants to use Studio");
        assert!(new_alerts("me", &both, &[incoming("r1", "me", "pending")], &mut seen).is_empty());
    }
    #[test]
    fn a_connection_request_waiting_at_start_is_announced() {
        let mut seen = Seen::default();
        let got = new_alerts("me", &[], &[incoming("r1", "me", "pending")], &mut seen);
        assert_eq!(got.len(), 1);
    }
    fn api_for(base: String) -> Api {
        Api { base, client: Client::builder().timeout(Duration::from_secs(5)).build().unwrap(), token: Some("d".repeat(64)) }
    }
    #[test]
    fn search_asks_the_directory_with_a_clean_lower_case_name() {
        let (base, server) = server(vec![
            ("GET /v1/directory?q=bob_1 ", r#"[{"handle":"Bob_1","name":"x","cursor":"bob_1","relation":"none"}]"#.into()),
            ("GET /v1/directory ", "[]".into()),
        ]);
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let api = api_for(base);
            let found = api.search(" @Bob_1 ").await.unwrap();
            assert_eq!((found[0].handle.as_str(), found[0].relation.as_str()), ("Bob_1", "none"));
            // Text that is not a username never reaches the URL.
            assert!(api.search("a/../b").await.unwrap().is_empty());
            assert!(api.search("a b").await.unwrap().is_empty());
            assert!(api.search(&"x".repeat(31)).await.unwrap().is_empty());
            assert!(api.search("").await.unwrap().is_empty());
        });
        server.join().unwrap();
    }
    #[test]
    fn answers_call_the_request_routes_in_order() {
        let id = "d0d12c4d-13f1-4fbc-b113-a89d901ac34b";
        let (base, server) = server(vec![
            (&*Box::leak(format!("GET /v1/requests/{id} ").into_boxed_str()), format!(r#"{{"id":"{id}","requested":"[\"view\",\"audio\"]"}}"#)),
            (&*Box::leak(format!("POST /v1/requests/{id}/approve ").into_boxed_str()), r#"{"state":"approved"}"#.into()),
            (&*Box::leak(format!("POST /v1/requests/{id}/revoke ").into_boxed_str()), r#"{"state":"revoked"}"#.into()),
            (&*Box::leak(format!("POST /v1/friends/{id}/accept ").into_boxed_str()), r#"{"state":"accepted"}"#.into()),
            (&*Box::leak(format!("DELETE /v1/friends/{id} ").into_boxed_str()), r#"{"removed":true}"#.into()),
        ]);
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let api = api_for(base);
            for a in [Answer::AllowConnection, Answer::DenyConnection, Answer::AcceptFriend, Answer::DeclineFriend] {
                api.answer(a, id).await.unwrap();
            }
            assert!(api.answer(Answer::AllowConnection, "../../me").await.is_err());
        });
        server.join().unwrap();
    }
    #[test]
    fn a_request_asks_for_what_the_friend_allows() {
        // A friend who allows the microphone, the camera and browsing: the request must still go out.
        let friend: FriendComputer = serde_json::from_value(json!({"id": "x", "name": "Den", "owner_handle": "mia", "mic": true, "cam": true, "browse": true})).unwrap();
        let asked = connect_permissions(&friend);
        assert!(asked.contains(&"mic".to_string()) && asked.contains(&"cam".to_string()));
        assert!(asked.iter().chain(&["files".to_string(), "browse".to_string()]).all(|p| PERMISSIONS.contains(&p.as_str())));
        assert_eq!(permission_list(&json!(asked)).unwrap(), asked);
    }
    #[test]
    fn host_refusals_have_plain_words() {
        assert_eq!(guest_refusal("revoked", "sam", false), "@sam said no.");
        assert_eq!(guest_refusal("rejected", "sam", false), "@sam said no.");
        assert_eq!(guest_refusal("revoked", "sam", true), "Access was removed.");
        assert!(guest_refusal("claimed", "sam", true).contains("already used"));
    }
    #[test]
    fn permission_lists_come_as_text_or_arrays_and_unknown_names_are_dropped() {
        assert_eq!(permission_list(&json!("[\"audio\",\"view\"]")).unwrap(), ["audio", "view"]);
        assert_eq!(permission_list(&json!(["view"])).unwrap(), ["view"]);
        assert!(permission_list(&json!("[\"root\"]")).is_none());
        assert!(permission_list(&Value::Null).is_none());
        assert!(valid_handle("river_2") && !valid_handle("a/b") && !valid_handle("") && !valid_handle(&"x".repeat(31)));
        assert!(valid_handle("sam@secpar.example.net") && valid_handle("sam@nas.local:8787") && !valid_handle("sam@a/b") && !valid_handle("sam@") && !valid_handle("sam@x"));
    }
    #[test]
    fn the_friend_flow_calls_the_request_routes_in_order() {
        let id = "d0d12c4d-13f1-4fbc-b113-a89d901ac34b";
        let pc = "0f0e0d0c-1111-2222-3333-444455556666";
        let (base, server) = server(vec![
            ("GET /v1/friend-computers ", format!(r#"[{{"id":"{pc}","name":"Den PC","platform":"windows","owner":"{id}","owner_handle":"sam"}}]"#)),
            ("POST /v1/requests ", format!(r#"{{"id":"{id}","state":"pending","expires_in":300,"permissions":["view","audio"]}}"#)),
            (&*Box::leak(format!("GET /v1/requests/{id} ").into_boxed_str()), r#"{"state":"approved","approved":"[\"view\"]"}"#.into()),
            (&*Box::leak(format!("POST /v1/requests/{id}/claim ").into_boxed_str()), r#"{"grant":"g.r.a","expires_at":1,"host":{"pc":"pc-1","relay":"https://relay.example.com","fingerprint":"aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11"}}"#.into()),
            ("POST /v1/devices/relay ", r#"{"server":"turn:turn.example.com:3478","username":"u","credential":"c"}"#.into()),
            (&*Box::leak(format!("POST /v1/requests/{id}/claim ").into_boxed_str()), r#"{"grant":"g.r.a","expires_at":1,"host":{"pc":"pc-1","relay":"http://evil.example.com","fingerprint":"aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11aa11"}}"#.into()),
        ]);
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let api = api_for(base);
            let list = api.friend_computers().await.unwrap();
            assert_eq!((list[0].name.as_str(), list[0].owner_handle.as_str()), ("Den PC", "sam"));
            let (request, state, expires_in, kept) = api.request_access(pc, &["view".to_string(), "audio".to_string()]).await.unwrap();
            assert_eq!((request.as_str(), state.as_str(), expires_in, kept.len()), (id, "pending", 300, 2));
            let (state, approved) = api.request_state(&request).await.unwrap();
            assert_eq!((state.as_str(), approved.unwrap()), ("approved", vec!["view".to_string()]));
            let grant = api.claim(&request, &list[0], vec!["view".into()]).await.unwrap();
            assert_eq!((grant.pc.as_str(), grant.relay.as_str(), grant.grant.as_str()), ("pc-1", "https://relay.example.com", "g.r.a"));
            assert!(grant.allows("view") && !grant.allows("audio"));
            // A relay that is not https never becomes a grant.
            assert!(api.claim(&request, &list[0], vec![]).await.is_err());
            // Ids and permissions are checked before anything is sent.
            assert!(api.request_access("../x", &["view".into()]).await.is_err());
            assert!(api.request_access(pc, &[]).await.is_err());
            assert!(api.request_access(pc, &["root".into()]).await.is_err());
            assert!(api.request_state("a/b").await.is_err());
            assert!(api.claim("a/b", &list[0], vec![]).await.is_err());
        });
        server.join().unwrap();
    }
    #[test]
    fn odd_rows_in_a_friend_computer_list_are_left_out_and_the_rest_shown() {
        let pc = "0f0e0d0c-1111-2222-3333-444455556666";
        let good = "0f0e0d0c-1111-2222-3333-444455556667";
        let (base, server) = server(vec![("GET /v1/friend-computers ", format!(r#"[{{"id":"{pc}","name":"x","platform":"windows","owner":"o","owner_handle":"a/b"}},{{"id":"{good}","name":"y","platform":"linux","owner":"o","owner_handle":"bob"}}]"#))]);
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let list = api_for(base).friend_computers().await.unwrap();
            assert_eq!(list.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec![good]);
        });
        server.join().unwrap();
    }
    #[test]
    fn your_own_name_is_shown_with_an_at_sign() {
        assert_eq!(you_are("river"), "You are @river");
    }
    fn server(replies: Vec<(&'static str, String)>) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = std::thread::spawn(move || {
            for (expected, body) in replies {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = Vec::new();
                loop {
                    let mut buf = [0; 1024];
                    let n = socket.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    if bytes.windows(4).any(|b| b == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&bytes);
                assert!(request.starts_with(expected));
                assert!(request
                    .to_lowercase()
                    .contains(&format!("authorization: bearer {}", "d".repeat(64))));
                let status = if body.contains("session_expired") || body.contains("401") {
                    "401 Unauthorized"
                } else {
                    "200 OK"
                };
                write!(socket,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            }
        });
        (base, task)
    }
    #[test]
    fn real_http_profile_and_friend_refresh_use_the_account_session() {
        let (base, server) = server(vec![
            ("GET /v1/me ", r#"{"id":"me","handle":"player"}"#.into()),
            (
                "GET /v1/friends ",
                r#"[{"id":"friend","handle":"guest","state":"pending","requester":"friend"}]"#
                    .into(),
            ),
            ("GET /v1/blocks ", "[]".into()),
        ]);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let api = Api {
                base,
                client: Client::builder()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap(),
                token: Some("d".repeat(64)),
            };
            let (user, friends, blocked) = api.snapshot().await.unwrap();
            assert!(blocked.is_empty());
            assert_eq!(user.handle, "player");
            assert_eq!(friends[0].state, "pending");
            assert_eq!(friends[0].requester, "friend");
        });
        server.join().unwrap();
    }
    #[test]
    fn a_401_that_is_not_the_services_own_keeps_the_sign_in() {
        for body in ["<html>401 Sign in to the Wi-Fi</html>", r#"{"error":"proxy 401"}"#] {
            let (base, server) = server(vec![("GET /v1/me ", body.into())]);
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                let api = Api { base, client: Client::builder().timeout(Duration::from_secs(5)).build().unwrap(), token: Some("d".repeat(64)) };
                let (status, _) = api.call(Method::GET, "/v1/me", None).await.unwrap_err();
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            });
            server.join().unwrap();
        }
    }
    #[test]
    fn real_http_expiry_maps_to_sign_in_without_exposing_response_data() {
        let (base, server) = server(vec![(
            "GET /v1/me ",
            r#"{"error":"session_expired","private":"do-not-display"}"#.into(),
        )]);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let api = Api {
                base,
                client: Client::builder()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap(),
                token: Some("d".repeat(64)),
            };
            let (status, note) = api.call(Method::GET, "/v1/me", None).await.unwrap_err();
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert!(note.contains("Sign in again"));
            assert!(!note.contains("do-not-display"));
        });
        server.join().unwrap();
    }
    #[test]
    fn host_link_keeps_the_user_session_out_of_the_service() {
        let registration = json!({"computer":"00000000-0000-4000-8000-000000000001","owner":"me","certificate_fp":"ab".repeat(32),"credential":format!("h1_{}","a".repeat(64))});
        let (base, server) = server(vec![
            (
                "POST /v1/host-enrollment/start ",
                json!({"challenge":"1".repeat(64),"owner":"me","origin":"https://den.home.secpar.win"})
                    .to_string(),
            ),
            ("POST /v1/host-enrollment/finish ", registration.to_string()),
        ]);
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let api = Api {
                base,
                client: Client::new(),
                token: Some("d".repeat(64)),
            };
            let mut calls = Vec::new();
            let state = api
                .link_host_via(|command, args| {
                    assert!(!args.to_string().contains(&"d".repeat(64)));
                    calls.push(command);
                    std::future::ready(Ok(match command {
                        "host_account_state" => {
                            json!({"computer":null,"owner":null,"online":false})
                        }
                        "host_enrollment_proof" => {
                            assert_eq!(args["challenge"]["owner"], "me");
                            json!({"certificate":"public-fixture","proof":"one-use-proof"})
                        }
                        "host_account_install" => {
                            let mut expected = registration.clone();
                            expected["origin"] = json!("https://den.home.secpar.win");
                            assert_eq!(args["registration"], expected);
                            json!({"computer":registration["computer"],"owner":"me","online":true})
                        }
                        _ => panic!("unexpected local command"),
                    }))
                })
                .await
                .unwrap();
            assert!(state.online);
            assert_eq!(
                calls,
                vec![
                    "host_account_state",
                    "host_enrollment_proof",
                    "host_account_install"
                ]
            );
        });
        server.join().unwrap();
    }
    #[test]
    fn failed_local_install_revokes_the_new_machine_link() {
        let computer = "00000000-0000-4000-8000-000000000001";
        let (base, server) = server(vec![
            (
                "POST /v1/host-enrollment/start ",
                json!({"challenge":"fixture","owner":"me"}).to_string(),
            ),
            (
                "POST /v1/host-enrollment/finish ",
                json!({"computer":computer,"credential":"machine-only"}).to_string(),
            ),
            (
                "DELETE /v1/computers/00000000-0000-4000-8000-000000000001/link ",
                "{}".into(),
            ),
        ]);
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let api = Api {
                base,
                client: Client::new(),
                token: Some("d".repeat(64)),
            };
            let error = api
                .link_host_via(|command, _| {
                    std::future::ready(match command {
                        "host_account_state" => Ok(json!({"online":false})),
                        "host_enrollment_proof" => {
                            Ok(json!({"certificate":"fixture","proof":"fixture"}))
                        }
                        "host_account_install" => Err("local-disk-error".into()),
                        _ => panic!("unexpected command"),
                    })
                })
                .await
                .err()
                .unwrap();
            assert!(error.1.contains("save the link"));
        });
        server.join().unwrap();
    }
}

/// Sample round trips for the screenshot review: steady with one Wi-Fi blip.
#[cfg(feature = "ui-review")]
fn review_pings() -> previews::Previews {
    let previews = previews::Previews::inert();
    let steady = [6, 7, 6, 8, 7, 6, 31, 7, 8, 7, 6, 7, 8, 7, 6, 6].map(Some);
    for (i, id) in ["00000000-0000-4000-8000-000000000010", "00000000-0000-4000-8000-000000000011", "00000000-0000-4000-8000-000000000013", "00000000-0000-4000-8000-000000000015", "00000000-0000-4000-8000-000000000016"].iter().enumerate() {
        let samples: Vec<Option<u16>> = steady.iter().map(|s| s.map(|v| v + i as u16 * 9)).collect();
        previews.set_pings(id, &samples);
    }
    for (n, ms) in [(40, 9), (41, 22), (42, 31), (43, 12), (44, 18), (45, 40)] {
        previews.set_pings(&format!("00000000-0000-4000-8000-0000000000{n}"), &[Some(ms)]);
    }
    previews
}
#[cfg(feature = "ui-review")]
fn review_textures(ctx: &eframe::egui::Context) -> previews::Cache<previews::Pic> {
    use eframe::egui::{Color32, ColorImage};
    let mut cache = previews::Cache::default();
    if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("preview")) {
        // A dusk skyline standing in for a desktop, the same scene as the mocks.
        let (w, h) = (320usize, 180usize);
        let mut pixels = Vec::with_capacity(w * h);
        for y in 0..h {
            let t = y as f32 / h as f32;
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
            for _ in 0..w { pixels.push(Color32::from_rgb(mix(22, 38), mix(30, 52), mix(42, 70))); }
        }
        for (x0, y0, x1, y1, color) in [(60, 78, 112, 150, Color32::from_rgb(52, 68, 92)), (124, 104, 156, 150, Color32::from_rgb(58, 76, 102)),
            (210, 40, 286, 150, Color32::from_rgb(46, 62, 86)), (0, 150, 320, 180, Color32::from_rgb(34, 48, 36))] {
            for y in y0..y1 { for x in x0..x1 { pixels[y * w + x] = color; } }
        }
        let image = ColorImage { size: [w, h], source_size: eframe::egui::vec2(w as f32, h as f32), pixels };
        let ids: &[&str] = if std::env::var("SECPAR_REVIEW_PAGE").is_ok_and(|p| p.contains("long")) {
            &["00000000-0000-4000-8000-000000000011", "00000000-0000-4000-8000-000000000013", "00000000-0000-4000-8000-000000000015", "00000000-0000-4000-8000-000000000016"]
        } else {
            &["00000000-0000-4000-8000-000000000010", "00000000-0000-4000-8000-000000000011"]
        };
        for id in ids {
            cache.insert(id, previews::Pic::load(ctx, &format!("preview {id}"), previews::Picture::single(image.clone())));
        }
    }
    cache
}

#[cfg(test)]
mod status_tests {
    use super::*;
    #[test]
    #[allow(non_snake_case)]
    fn status_text_and_colour() {
        let p = crate::design::c();
        let (ACCENT, MUTED, OK, WARN) = (p.accent, p.muted, p.ok, p.warn);
        assert_eq!(computer_status(true, Presence::Online), ("", OK));
        assert_eq!(computer_status(true, Presence::Offline), ("Offline", MUTED));
        assert_eq!(computer_status(true, Presence::Streaming), ("Streaming", ACCENT));
        assert_eq!(computer_status(true, Presence::Locked), ("Locked", WARN));
        assert_eq!(computer_status(false, Presence::Online), ("Host update required", WARN));
    }
    fn computer(id: &str) -> OwnedComputer {
        OwnedComputer { id: id.into(), name: id.into(), platform: "linux".into(), certificate_fp: None, linked: 1, online: 1, viewers: vec![] }
    }
    #[test]
    fn this_computer_is_never_a_connect_target() {
        let all = vec![computer("a"), computer("b"), computer("c")];
        let ids = |local| remote_computers(&all, local).iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(Some("b")), ["a", "c"]);
        assert_eq!(ids(None), ["a", "b", "c"]);
        assert_eq!(ids(Some("elsewhere")), ["a", "b", "c"]);
        assert!(remote_computers(&all[1..2], Some("b")).is_empty());
        assert!(remote_computers(&[], Some("b")).is_empty());
    }
    #[test]
    fn two_running_computers_with_one_name_both_show() {
        let named = |id: &str, online: u8, fp: Option<&str>| OwnedComputer { name: "Desktop".into(), online: online.into(), certificate_fp: fp.map(Into::into), ..computer(id) };
        let ids = |all: &[OwnedComputer], local| remote_computers(all, local).iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&[named("a", 1, Some("1")), named("b", 1, Some("2"))], None), ["a", "b"]);
        // An old record of the same installation still gives way to the running one.
        assert_eq!(ids(&[named("a", 0, Some("1")), named("b", 1, Some("2"))], None), ["b"]);
        assert_eq!(ids(&[named("a", 1, None), named("b", 1, Some("2"))], None), ["a"]);
        // Nor does this computer's name hide another one that runs beside it.
        assert_eq!(ids(&[named("a", 1, Some("1")), named("b", 1, Some("2"))], Some("a")), ["b"]);
        assert!(ids(&[named("a", 1, Some("1")), named("b", 0, Some("2"))], Some("a")).is_empty());
    }
    #[test]
    fn strings() {
        assert_eq!(pairing_with("Office"), "Pairing with Office…");
        assert_eq!(NO_COMPUTERS, "No computers yet");
    }
}

#[cfg(test)]
mod mic_tests {
    use super::*;

    #[test]
    fn the_microphone_is_asked_for_only_where_the_owner_allows_it() {
        let mut computer = FriendComputer { id: "c".into(), name: "PC".into(), platform: "linux".into(), owner_handle: "o".into(), owner_avatar: None, connect: "ask".into(), keyboard: false, mouse: false, browse: false, mic: false, cam: false };
        assert!(!connect_permissions(&computer).contains(&"mic".to_string()));
        computer.mic = true;
        assert!(connect_permissions(&computer).contains(&"mic".to_string()));
        assert_eq!(action_body(&Action::Mic { id: "a".into(), on: true }), Some(serde_json::json!({"mic": true})));
        let old: Friend = serde_json::from_value(serde_json::json!({"id":"a","handle":"a","state":"accepted","requester":"a","input":"view","connect":"ask"})).unwrap();
        assert_eq!(old.mic, None, "an older service: the switch stays hidden");
        assert!(!old.mic());
    }

    #[test]
    fn the_camera_is_asked_for_only_where_the_owner_allows_it() {
        let mut computer = FriendComputer { id: "c".into(), name: "PC".into(), platform: "linux".into(), owner_handle: "o".into(), owner_avatar: None, connect: "ask".into(), keyboard: false, mouse: false, browse: false, mic: true, cam: false };
        assert!(!connect_permissions(&computer).contains(&"cam".to_string()), "the microphone doesn't carry the camera");
        computer.cam = true;
        assert!(connect_permissions(&computer).contains(&"cam".to_string()));
        assert_eq!(action_body(&Action::Cam { id: "a".into(), on: true }), Some(serde_json::json!({"cam": true})));
        let old: Friend = serde_json::from_value(serde_json::json!({"id":"a","handle":"a","state":"accepted","requester":"a","input":"view","connect":"ask","mic":true})).unwrap();
        assert_eq!(old.cam, None, "an older service: the switch stays hidden");
    }
}
