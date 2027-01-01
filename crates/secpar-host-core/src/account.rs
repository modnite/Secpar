//! Machine-only account credential. User sessions and passwords never enter this service.
use crate::account_link::ORIGIN;
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::sync::Mutex;

/// Platform-owned storage: machine DPAPI on Windows, private user storage on Linux.
/// Replace atomically and never log credentials.
pub trait CredentialStorage: Send + Sync {
    fn load(&self) -> Result<Option<Vec<u8>>, String>;
    fn save(&self, plain: &[u8]) -> Result<(), String>;
    fn remove(&self) -> Result<(), String>;
}
#[derive(Deserialize)]
struct PairRequest { id: String }
fn valid_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().enumerate().all(|(i,b)| if [8,13,18,23].contains(&i) {b == b'-'} else {b.is_ascii_hexdigit()})
}
/// One friend of the owner as the host's settings show them.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct FriendRow {
    pub id: String,
    pub handle: String,
    pub connect: String,
    pub keyboard: bool,
    pub mouse: bool,
}
#[derive(Deserialize)]
struct RawFriend {
    id: String,
    #[serde(default)]
    handle: String,
    #[serde(default)]
    input: String,
    #[serde(default)]
    connect: String,
    keyboard: Option<bool>,
    mouse: Option<bool>,
}
impl From<RawFriend> for FriendRow {
    /// A Worker from before keyboard and mouse were separate sends only `input`.
    fn from(r: RawFriend) -> Self {
        let full = r.input == "full";
        FriendRow { id: r.id, handle: r.handle, connect: if r.connect == "always" { "always".into() } else { "ask".into() }, keyboard: r.keyboard.unwrap_or(full), mouse: r.mouse.unwrap_or(full) }
    }
}
#[derive(Clone, Deserialize, Serialize)]
pub struct Registration {
    pub computer: String,
    pub owner: String,
    pub certificate_fp: String,
    pub credential: String,
    /// The account server this host is linked to, when it isn't Secpar's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}
#[derive(Default, Clone, Serialize)]
pub struct State {
    pub computer: Option<String>,
    pub owner: Option<String>,
    /// The owner's username, from the last heartbeat: who the owner's own devices are.
    pub owner_handle: Option<String>,
    /// The account's trust epoch from the last heartbeat. Devices paired through the account under
    /// an older value are revoked (a password reset or "Sign out everywhere" raised it).
    pub trust_epoch: Option<u64>,
    /// Pairing requests of devices the owner removed or that signed out (last 30 days): the host
    /// forgets the devices paired through them.
    pub removed_pairings: Vec<String>,
    /// Names of devices the owner removed, for devices paired before pairing ids were kept.
    pub removed_devices: Vec<String>,
    pub online: bool,
    pub note: String,
}
#[derive(Deserialize)]
struct RemoteState {
    computer: String,
    owner: String,
    certificate_fp: String,
}
/// What the heartbeat tells the service so friends can find this host. Off until a platform
/// turns it on, and off again whenever the owner switches friends off.
#[derive(Clone, Default, PartialEq, Serialize)]
pub struct Presence {
    pub sharing: bool,
    /// The host's rendezvous id and the relay Worker's origin.
    pub pc: String,
    pub relay: String,
    /// Who is using this computer now: the owner's device names and friends' handles. The owner's
    /// Computers tab shows them. Left out when nobody is.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub viewers: Vec<String>,
}
impl Presence {
    /// Sharing needs a relay the service will accept: a plain https origin. Anything else means off,
    /// so a misconfigured address can never make the heartbeat fail.
    pub fn new(friends_on: bool, pc: &str, relay: Option<&str>) -> Self {
        // Hosts reach the relay over a WebSocket (`wss://`); the service and the devices that
        // connect take its https origin and make their own WebSocket address from it.
        let relay = relay.map(|r| match r.split_once("://") {
            Some(("wss", rest)) => format!("https://{rest}"),
            Some(("ws", rest)) => format!("http://{rest}"),
            _ => r.to_string(),
        });
        // Plain http only for a self-hosted server on the local network.
        let origin = relay.as_deref().map(|r| r.trim_end_matches('/')).filter(|r| crate::account_link::valid_origin(r));
        match origin {
            Some(origin) if friends_on && valid_id(pc) => Self { sharing: true, pc: pc.into(), relay: origin.into(), viewers: vec![] },
            _ => Self::default(),
        }
    }
    /// Adds who is connected, at most eight short plain names.
    pub fn with_viewers(mut self, names: impl IntoIterator<Item = String>) -> Self {
        if self.sharing {
            self.viewers = names
                .into_iter()
                .map(|n| n.chars().filter(|c| !c.is_control()).take(64).collect::<String>())
                .filter(|n| !n.trim().is_empty())
                .take(8)
                .collect();
        }
        self
    }
}
struct Inner {
    registration: Option<Registration>,
    state: State,
    presence: Presence,
}
pub struct Account {
    inner: Mutex<Inner>,
    storage: Arc<dyn CredentialStorage>,
    fingerprint: String,
    client: Client,
    origin: String,
    /// Wakes the heartbeat when presence changes, so friends and the owner see it in seconds.
    changed: tokio::sync::Notify,
    /// The owner's friends as the service last told them, for while it can't be reached.
    friends: std::sync::Mutex<SeenFriends>,
}
pub enum Friends {
    Now(crate::guest_policy::Roster),
    Last(crate::guest_policy::Roster),
    Unknown,
}
/// How long the last known list of friends counts while the service can't be reached.
const FRIENDS_COUNT_FOR: u64 = 7 * 24 * 3600;
#[derive(Default)]
struct SeenFriends {
    file: Option<std::path::PathBuf>,
    list: Option<FriendList>,
}
#[derive(Clone, Deserialize, Serialize)]
struct FriendList {
    /// The link it belongs to: another owner's friends never count.
    computer: String,
    at: u64,
    rows: serde_json::Value,
}
fn seconds() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
impl Account {
    pub fn open(storage: Arc<dyn CredentialStorage>, fingerprint: &str) -> Result<Arc<Self>, String> {
        let registration = match storage.load()? {
            Some(bytes) => {
                if bytes.len() > 8192 { return Err("Saved host link is invalid".into()); }
                let value: Registration = serde_json::from_slice(&bytes).map_err(|_| "Saved host link is invalid")?;
                validate(&value, fingerprint)?;
                Some(value)
            }
            None => None,
        };
        let state = view(registration.as_ref(), false, "");
        // Plain http is allowed only for a self-hosted server on the local network
        // (`account_link::valid_origin`), checked before any request.
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(12))
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "Could not start secure host networking")?;
        Ok(Arc::new(Self {
            inner: Mutex::new(Inner {
                registration,
                state,
                presence: Presence::default(),
            }),
            storage,
            fingerprint: fingerprint.into(),
            client,
            origin: ORIGIN.into(), changed: Default::default(), friends: Default::default(),
        }))
    }
    /// Call whenever the owner's friends setting or the relay address changes. Takes effect on
    /// the next heartbeat.
    pub async fn set_presence(&self, presence: Presence) {
        let mut inner = self.inner.lock().await;
        if inner.presence != presence {
            inner.presence = presence;
            self.changed.notify_one();
        }
    }
    pub async fn state(&self) -> State {
        self.inner.lock().await.state.clone()
    }
    pub async fn allow_owner(&self, owner: &str) -> Result<(), String> {
        let inner = self.inner.lock().await;
        if inner
            .registration
            .as_ref()
            .is_some_and(|r| r.owner != owner)
        {
            return Err("Unlink the current host account first".into());
        }
        Ok(())
    }
    pub async fn install(&self, registration: Registration) -> Result<State, String> {
        validate(&registration, &self.fingerprint)?;
        let mut inner = self.inner.lock().await;
        if inner
            .registration
            .as_ref()
            .is_some_and(|r| r.owner != registration.owner)
        {
            return Err("Unlink the current host account first".into());
        }
        let remote = self
            .request(&registration, Method::GET, "/v1/host/status")
            .await
            .map_err(|(_, e)| e)?;
        let remote: RemoteState =
            serde_json::from_value(remote).map_err(|_| "Invalid host account response")?;
        if remote.computer != registration.computer
            || remote.owner != registration.owner
            || remote.certificate_fp != self.fingerprint
        {
            return Err("Host credential belongs to a different computer".into());
        }
        let plain = serde_json::to_vec(&registration).map_err(|_| "Could not save host link")?;
        self.storage.save(&plain)?;
        inner.state = view(Some(&registration), true, "");
        inner.registration = Some(registration);
        Ok(inner.state.clone())
    }
    pub async fn unlink(&self) -> Result<State, String> {
        let mut inner = self.inner.lock().await;
        if let Some(registration) = &inner.registration {
            match self
                .request(registration, Method::DELETE, "/v1/host/link")
                .await
            {
                Ok(_) | Err((StatusCode::UNAUTHORIZED, _)) => {}
                Err((_, note)) => return Err(note),
            }
        }
        self.storage.remove()?;
        inner.registration = None;
        inner.state = State::default();
        Ok(inner.state.clone())
    }
    /// Where this registration's account server is.
    fn base<'a>(&'a self, registration: &'a Registration) -> &'a str {
        registration.origin.as_deref().unwrap_or(&self.origin)
    }
    /// Who signs friends' grants for this host: the self-hosted server it is linked to, or Secpar.
    pub async fn issuer(&self) -> String {
        let inner = self.inner.lock().await;
        inner.registration.as_ref().and_then(|r| r.origin.clone()).unwrap_or_else(|| crate::account_link::ORIGIN.into())
    }
    /// The account server this host is linked to (Secpar's own when it isn't linked).
    pub async fn origin(&self) -> String {
        let inner = self.inner.lock().await;
        inner.registration.as_ref().map_or(self.origin.clone(), |r| self.base(r).to_string())
    }
    /// For an account server inside an app, which is behind a port on this computer: no proxy.
    fn near(&self) -> &Client {
        static NEAR: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
        NEAR.get_or_init(|| {
            Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(20)).build().unwrap_or_else(|_| self.client.clone())
        })
    }
    async fn request(&self, registration: &Registration, method: Method, path: &str) -> Result<serde_json::Value, (StatusCode, String)> {
        self.request_json(registration, method, path, None).await
    }
    async fn request_json(
        &self,
        registration: &Registration,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, (StatusCode, String)> {
        self.send(&self.client, registration, method, path, body).await
    }
    /// A call for this computer's community relay. It goes over IPv4, because the service takes the
    /// relay's address from where the call comes from and relays are IPv4 only.
    pub async fn relay_call(&self, method: Method, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, (StatusCode, String)> {
        static V4: std::sync::OnceLock<Option<Client>> = std::sync::OnceLock::new();
        let client = V4
            .get_or_init(|| {
                Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(12))
                    .connect_timeout(Duration::from_secs(5))
                    .local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
                    .build()
                    .ok()
            })
            .clone()
            .ok_or((StatusCode::SERVICE_UNAVAILABLE, "Could not start host networking".to_string()))?;
        let registration = self.inner.lock().await.registration.clone().ok_or((StatusCode::UNAUTHORIZED, "Not linked".to_string()))?;
        self.send(&client, &registration, method, path, body).await
    }
    async fn send(
        &self,
        client: &Client,
        registration: &Registration,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, (StatusCode, String)> {
        let origin = self.base(registration);
        let client = if secpar_home::is_home(origin) { self.near() } else { client };
        let request = client
            .request(method, format!("{}{path}", secpar_home::base(origin)))
            .bearer_auth(&registration.credential);
        let request = if let Some(body) = body { request.json(&body) } else { request };
        // A waiting request is held by the service for up to 25 seconds.
        let request = if path.contains("?wait=") { request.timeout(Duration::from_secs(40)) } else { request };
        let mut response = request.send()
            .await
            .map_err(|_| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Could not reach Secpar accounts".into(),
                )
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err((status, "Host link could not be verified".into()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| (status, "Incomplete host response".into()))?
        {
            if bytes.len() + chunk.len() > 32768 {
                return Err((status, "Invalid host response".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| (status, "Invalid host response".into()))
    }
    async fn heartbeat(&self) {
        let mut inner = self.inner.lock().await;
        if let Some(registration) = inner.registration.clone() {
            let registration = &registration;
            let presence = inner.presence.clone();
            let body = presence.sharing.then(|| serde_json::to_value(&presence).unwrap_or_default());
            match self
                .request_json(registration, Method::POST, "/v1/host/heartbeat", body)
                .await
            {
                Ok(answer) => {
                    let handle = answer.get("owner_handle").and_then(|h| h.as_str()).filter(|h| !h.is_empty() && h.len() <= 64).map(str::to_owned);
                    let epoch = answer.get("trust_epoch").and_then(|e| e.as_u64());
                    let (pairings, names) = removed(&answer);
                    inner.state = view(Some(registration), true, "");
                    inner.state.owner_handle = handle;
                    inner.state.trust_epoch = epoch;
                    inner.state.removed_pairings = pairings;
                    inner.state.removed_devices = names;
                }
                Err((StatusCode::UNAUTHORIZED, _)) => {
                    let note = self.storage.remove()
                        .err()
                        .unwrap_or_else(|| "Host account was unlinked".into());
                    inner.registration = None;
                    inner.state = State {
                        note,
                        ..State::default()
                    };
                }
                Err((_, note)) => {
                    let handle = inner.state.owner_handle.take();
                    let epoch = inner.state.trust_epoch.take();
                    let pairings = std::mem::take(&mut inner.state.removed_pairings);
                    let names = std::mem::take(&mut inner.state.removed_devices);
                    inner.state = view(Some(registration), false, &note);
                    inner.state.owner_handle = handle;
                    inner.state.trust_epoch = epoch;
                    inner.state.removed_pairings = pairings;
                    inner.state.removed_devices = names;
                }
            }
        }
    }
    /// The installed machine registration's computer id, or None when the host is not linked.
    /// A linked account talking to a fake service, for tests of guest admission.
    #[cfg(test)]
    pub(crate) fn linked_for_test(origin: &str) -> Arc<Self> {
        // Like the fixtures below: TLS set up here, not by whichever test happened to run first.
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        struct Nothing;
        impl CredentialStorage for Nothing {
            fn load(&self) -> Result<Option<Vec<u8>>, String> { Ok(None) }
            fn save(&self, _: &[u8]) -> Result<(), String> { Ok(()) }
            fn remove(&self) -> Result<(), String> { Ok(()) }
        }
        let registration = Registration {
            computer: crate::guest_grant::tests::COMPUTER.into(),
            owner: "fixture".into(),
            certificate_fp: "ab".repeat(32),
            credential: format!("h1_{}", "a".repeat(64)),
            origin: None,
        };
        Arc::new(Self {
            inner: Mutex::new(Inner { state: view(Some(&registration), true, ""), registration: Some(registration), presence: Presence::default() }),
            storage: Arc::new(Nothing),
            fingerprint: "ab".repeat(32),
            client: Client::new(),
            origin: origin.into(), changed: Default::default(), friends: Default::default(),
        })
    }
    pub async fn computer(&self) -> Option<String> {
        self.inner.lock().await.registration.as_ref().map(|r| r.computer.clone())
    }
    /// Secpar's grant signing keys, from the fixed HTTPS origin only. Bounded and never cached.
    pub async fn signing_keys(&self) -> Result<Vec<crate::guest_grant::PublicKey>, String> {
        #[derive(Deserialize)]
        struct Keys { keys: Vec<crate::guest_grant::PublicKey> }
        let origin = self.origin().await;
        let client = if secpar_home::is_home(&origin) { self.near() } else { &self.client };
        let mut response = client.get(format!("{}/.well-known/jwks.json", secpar_home::base(&origin))).send().await
            .map_err(|_| "Could not reach Secpar accounts")?;
        if !response.status().is_success() { return Err("Could not read signing keys".into()); }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "Incomplete signing keys")? {
            if bytes.len() + chunk.len() > 8192 { return Err("Invalid signing keys".into()); }
            bytes.extend_from_slice(&chunk);
        }
        let keys: Keys = serde_json::from_slice(&bytes).map_err(|_| "Invalid signing keys")?;
        if keys.keys.is_empty() || keys.keys.len() > 5 { return Err("Invalid signing keys".into()); }
        Ok(keys.keys)
    }
    /// Friends of the owner and what each may do. Read fresh on every admission.
    pub async fn roster(&self) -> Result<crate::guest_policy::Roster, String> {
        self.ask_roster().await.map_err(|(_, note)| note)
    }
    async fn ask_roster(&self) -> Result<crate::guest_policy::Roster, (StatusCode, String)> {
        let registration = self.inner.lock().await.registration.clone().ok_or((StatusCode::UNAUTHORIZED, "Host is not linked".to_string()))?;
        let rows = self.request(&registration, Method::GET, "/v1/host/friends").await?;
        let roster = crate::guest_policy::Roster::parse(&rows).map_err(|e| (StatusCode::OK, e.to_string()))?;
        self.saw_friends(FriendList { computer: registration.computer, at: seconds(), rows });
        Ok(roster)
    }
    /// The friends now, or as last seen while the service is down. A service that answers no is
    /// not down.
    pub async fn friends_or_last(&self) -> Friends {
        match self.ask_roster().await {
            Ok(roster) => Friends::Now(roster),
            Err((status, _)) if status.is_server_error() => self.last_friends().await.map_or(Friends::Unknown, Friends::Last),
            Err(_) => Friends::Unknown,
        }
    }
    /// Keeps the list of friends in `file` too, so it outlives a restart of this computer.
    pub fn keep_friends(&self, file: std::path::PathBuf) {
        let list = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok());
        *self.friends.lock().unwrap() = SeenFriends { file: Some(file), list };
    }
    fn saw_friends(&self, list: FriendList) {
        let mut seen = self.friends.lock().unwrap();
        // Read every few seconds while a friend is connected, so an unchanged list is written hourly.
        let fresh = seen.list.as_ref().is_some_and(|o| o.computer == list.computer && o.rows == list.rows && o.at + 3600 > list.at);
        if let (false, Some(file)) = (fresh, &seen.file) {
            let temp = file.with_extension("tmp");
            if serde_json::to_vec(&list).is_ok_and(|b| std::fs::write(&temp, b).is_ok()) {
                let _ = std::fs::rename(&temp, file);
            }
        }
        // `at` of an unchanged list stays what the file says, or the hour would never be over.
        if !fresh {
            seen.list = Some(list);
        }
    }
    #[cfg(test)]
    pub(crate) fn a_week_passes(&self) {
        self.friends.lock().unwrap().list.as_mut().unwrap().at -= FRIENDS_COUNT_FOR;
    }
    /// The friends as last seen, unless that was too long ago or under another link.
    pub async fn last_friends(&self) -> Option<crate::guest_policy::Roster> {
        let computer = self.computer().await?;
        let list = self.friends.lock().unwrap().list.clone()?;
        (list.computer == computer && list.at <= seconds() + 600 && list.at + FRIENDS_COUNT_FOR > seconds())
            .then(|| crate::guest_policy::Roster::parse(&list.rows).ok())?
    }
    /// Every friend of the owner and what each may do on this PC, for the host's own settings.
    pub async fn friend_rows(&self) -> Result<Vec<FriendRow>, String> {
        let registration = self.inner.lock().await.registration.clone().ok_or("Host is not linked")?;
        let rows = self.request(&registration, Method::GET, "/v1/host/friends").await.map_err(|(_, note)| note)?;
        let raw: Vec<RawFriend> = serde_json::from_value(rows).map_err(|_| "Invalid friends response")?;
        if raw.len() > 500 {
            return Err("Invalid friends response".into());
        }
        let mut rows: Vec<FriendRow> = raw.into_iter().map(Into::into).collect();
        rows.sort_by_key(|r| r.handle.to_lowercase());
        Ok(rows)
    }
    /// Changes one friend. Anything left as `None` stays as it is.
    pub async fn set_friend(&self, friend: &str, keyboard: Option<bool>, mouse: Option<bool>, connect: Option<&str>) -> Result<Vec<FriendRow>, String> {
        if friend.is_empty() || friend.len() > 64 || !friend.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err("Invalid friend".into());
        }
        if connect.is_some_and(|c| c != "ask" && c != "always") {
            return Err("Invalid setting".into());
        }
        let body = serde_json::json!({"keyboard": keyboard, "mouse": mouse, "connect": connect});
        let registration = self.inner.lock().await.registration.clone().ok_or("Host is not linked")?;
        self.request_json(&registration, Method::PUT, &format!("/v1/host/friends/{friend}/settings"), Some(body)).await.map_err(|(_, note)| note)?;
        self.friend_rows().await
    }
    /// The online lease of one claimed guest request.
    pub async fn lease(&self, request: &str) -> Result<crate::guest_policy::Lease, String> {
        if !valid_id(request) { return Err("Invalid request".into()); }
        let registration = self.inner.lock().await.registration.clone().ok_or("Host is not linked")?;
        let row = self.request(&registration, Method::GET, &format!("/v1/host/requests/{request}")).await.map_err(|(_, note)| note)?;
        serde_json::from_value(row).map_err(|_| "Invalid request response".into())
    }
    /// Ask the Worker and the owner's friend list, then decide. Nothing is cached.
    pub async fn admit_guest(
        &self,
        request: &str,
        guest: &str,
        signed: &std::collections::BTreeSet<String>,
    ) -> Result<(crate::guest_policy::Admission, String), String> {
        let (roster, lease) = tokio::try_join!(self.roster(), self.lease(request))?;
        let handle = roster.handle(guest).unwrap_or_default().to_owned();
        crate::guest_policy::admit(&roster, &lease, signed, guest).map(|a| (a, handle)).map_err(|d| d.message().into())
    }
    /// The owner removed one of their own devices in this computer's list. Signs it out of the account
    /// too, so it can't pair itself again, and the owner's other computers forget it. `pairing` is
    /// the account pairing it came through; older pairings are found by `name`. Returns how many
    /// signed-in apps the account signed out (0: it could not tell which one this was), or None when
    /// this computer is not linked to an account.
    pub async fn remove_device(&self, pairing: Option<String>, name: String) -> Result<Option<u64>, String> {
        let registration = self.inner.lock().await.registration.clone();
        let Some(registration) = registration else { return Ok(None); };
        let body = serde_json::json!({"pairing": pairing.filter(|p| valid_id(p)), "name": name.chars().take(80).collect::<String>()});
        self.request_json(&registration, Method::POST, "/v1/host/devices/remove", Some(body)).await
            .map(|v| Some(v["signed_out"].as_u64().unwrap_or(0))).map_err(|(_, note)| note)
    }
    pub async fn poll_pairings<F, Fut>(&self, make_link: F) -> Result<usize, String>
    where F: FnMut(String) -> Fut, Fut: std::future::Future<Output = Result<String, String>> {
        self.poll_pairings_waiting(0, make_link).await
    }
    /// Waits for the owner's devices asking to pair and answers each with a pairing link. The
    /// service holds each request until a device asks or 25 seconds pass; an older service answers
    /// at once, so a round never starts sooner than 3 seconds after the last.
    pub async fn serve_pairings<F, Fut>(self: Arc<Self>, make_link: F)
    where F: Fn(String, String) -> Fut, Fut: std::future::Future<Output = Result<String, String>> {
        loop {
            let started = std::time::Instant::now();
            let failed = match self.state().await.owner {
                Some(owner) => self.poll_pairings_waiting(25, |id| make_link(owner.clone(), id)).await.is_err(),
                None => false,
            };
            let floor = Duration::from_secs(if failed { 10 } else { 3 });
            tokio::time::sleep(floor.saturating_sub(started.elapsed())).await;
        }
    }
    async fn poll_pairings_waiting<F, Fut>(&self, wait: u64, mut make_link: F) -> Result<usize, String>
    where F: FnMut(String) -> Fut, Fut: std::future::Future<Output = Result<String, String>> {
        let registration = self.inner.lock().await.registration.clone();
        let Some(registration) = registration else { return Ok(0); };
        let path = if wait > 0 { format!("/v1/host/owner-pairings?wait={wait}") } else { "/v1/host/owner-pairings".into() };
        let jobs = self.request(&registration, Method::GET, &path).await.map_err(|(_, note)| note)?;
        let jobs: Vec<PairRequest> = serde_json::from_value(jobs).map_err(|_| "Invalid owner pairing response")?;
        if jobs.len() > 8 || jobs.iter().any(|job| !valid_id(&job.id)) { return Err("Invalid owner pairing response".into()); }
        let mut delivered = 0;
        for job in jobs {
            let link = make_link(job.id.clone()).await?;
            if link.len() > 8192 { return Err("Invalid host pairing link".into()); }
            self.request_json(&registration, Method::POST, &format!("/v1/host/owner-pairings/{}", job.id), Some(serde_json::json!({"link":link}))).await.map_err(|(_, note)| note)?;
            delivered += 1;
        }
        Ok(delivered)
    }
    pub async fn run(self: Arc<Self>) {
        let mut timer = tokio::time::interval(Duration::from_secs(30));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut beats = 0u32;
        loop {
            tokio::select! {
                _ = timer.tick() => {}
                _ = self.changed.notified() => {}
            }
            self.heartbeat().await;
            // Community relays near this computer, every five minutes.
            if beats % 10 == 0 {
                self.refresh_relays().await;
            }
            beats = beats.wrapping_add(1);
        }
    }
    async fn refresh_relays(&self) {
        let registration = self.inner.lock().await.registration.clone();
        let relays = match registration {
            Some(r) => self.request(&r, Method::GET, "/v1/host/relays").await.map(|v| crate::relay::parse_community(&v)).unwrap_or_default(),
            None => vec![],
        };
        crate::relay::set_community(relays);
    }
}
/// The notice a host shows when a device pairs with it: the owner hears about every new device,
/// so a device paired with a stolen password does not go unseen.
pub fn paired_notice(device: &str) -> (String, String) {
    let name = if device.trim().is_empty() { "A device" } else { device.trim() };
    (
        "New device paired".into(),
        format!("{name} can now use this computer. If you don't know it, remove it under Devices with access in Secpar and reset your Secpar password."),
    )
}
/// The heartbeat's removed pairing ids (UUIDs) and removed device names, bounded and checked.
fn removed(answer: &serde_json::Value) -> (Vec<String>, Vec<String>) {
    let list = |key: &str, keep: &dyn Fn(&str) -> bool| -> Vec<String> {
        answer.get(key).and_then(|v| v.as_array()).map(|items| items.iter().take(200)
            .filter_map(|v| v.as_str()).filter(|v| keep(v)).map(str::to_owned).collect()).unwrap_or_default()
    };
    (list("removed_pairings", &|v| valid_id(v)), list("removed_devices", &|v| !v.is_empty() && v.len() <= 80))
}
fn view(registration: Option<&Registration>, online: bool, note: &str) -> State {
    State {
        computer: registration.map(|r| r.computer.clone()),
        owner: registration.map(|r| r.owner.clone()),
        owner_handle: None,
        trust_epoch: None,
        removed_pairings: Vec::new(),
        removed_devices: Vec::new(),
        online,
        note: note.into(),
    }
}
fn validate(value: &Registration, fingerprint: &str) -> Result<(), String> {
    if value.certificate_fp != fingerprint
        || !valid_id(&value.computer)
        || value.owner.is_empty()
        || value.owner.len() > 80
        || value.credential.len() != 67
        || !value.credential.starts_with("h1_")
        || !value.credential[3..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || value.origin.as_deref().is_some_and(|o| !crate::account_link::valid_origin(o))
    {
        return Err("Invalid credential for this host".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{matchers::{body_bytes, body_json, header, method, path}, Mock, MockServer, ResponseTemplate};
    #[derive(Default)]
    struct Memory(std::sync::Mutex<Option<Vec<u8>>>);
    impl CredentialStorage for Memory {
        fn load(&self) -> Result<Option<Vec<u8>>, String> { Ok(self.0.lock().unwrap().clone()) }
        fn save(&self, bytes: &[u8]) -> Result<(), String> { *self.0.lock().unwrap() = Some(bytes.to_vec()); Ok(()) }
        fn remove(&self) -> Result<(), String> { *self.0.lock().unwrap() = None; Ok(()) }
    }
    fn registration() -> Registration {
        Registration { computer: "00000000-0000-4000-8000-000000000001".into(), owner: "fixture".into(), certificate_fp: "ab".repeat(32), credential: format!("h1_{}", "a".repeat(64)), origin: None }
    }
    fn account(server: &MockServer, storage: Arc<Memory>) -> Account {
        // Each fixture must initialize TLS without depending on another test.
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        Account { inner: Mutex::new(Inner { registration: None, state: State::default(), presence: Presence::default() }), storage, fingerprint: registration().certificate_fp, client: Client::new(), origin: server.uri(), changed: Default::default(), friends: Default::default() }
    }
    #[tokio::test]
    async fn the_host_lists_friends_and_changes_one() {
        let server = MockServer::start().await;
        let account = Account::linked_for_test(&server.uri());
        let bob = "00000000-0000-4000-8000-0000000000b0";
        Mock::given(method("GET")).and(path("/v1/host/friends"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": bob, "handle": "Bob", "input": "view", "connect": "ask", "keyboard": true, "mouse": false},
                {"id": "00000000-0000-4000-8000-0000000000a0", "handle": "amy", "input": "full", "connect": "always"}
            ]))).mount(&server).await;
        Mock::given(method("PUT")).and(path(format!("/v1/host/friends/{bob}/settings")))
            .and(body_json(serde_json::json!({"keyboard": null, "mouse": true, "connect": null})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({}))).expect(1).mount(&server).await;
        let rows = account.friend_rows().await.unwrap();
        // Sorted by name without regard to case. An older Worker's `input` fills in keyboard and mouse.
        assert_eq!(rows[0].handle, "amy");
        assert!(rows[0].keyboard && rows[0].mouse && rows[0].connect == "always");
        assert!(rows[1].keyboard && !rows[1].mouse && rows[1].connect == "ask");
        account.set_friend(bob, None, Some(true), None).await.unwrap();
        assert!(account.set_friend("../x", None, None, None).await.is_err());
        assert!(account.set_friend(bob, None, None, Some("never")).await.is_err());
    }
    #[test]
    fn accepts_only_machine_credentials_bound_to_this_identity() {
        let mut value = registration();
        assert!(validate(&value, &value.certificate_fp).is_ok());
        assert!(validate(&value, &"cd".repeat(32)).is_err());
        value.credential = "a".repeat(64);
        assert!(validate(&value, &value.certificate_fp).is_err());
        value = registration(); value.computer = "0".repeat(36);
        assert!(validate(&value, &value.certificate_fp).is_err());
        assert!(!serde_json::to_string(&view(Some(&registration()), true, "")).unwrap().contains("credential"));
    }
    #[tokio::test]
    async fn verified_install_restores_then_revocation_removes_saved_credential() {
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        let server = MockServer::start().await;
        let value = registration(); let storage = Arc::new(Memory::default());
        Mock::given(method("GET")).and(path("/v1/host/status")).and(header("authorization", format!("Bearer {}", value.credential)))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"computer":value.computer,"owner":value.owner,"certificate_fp":value.certificate_fp}))).expect(1).mount(&server).await;
        let account = account(&server, storage.clone());
        assert!(account.install(value).await.unwrap().online);
        let restored = Account::open(storage.clone(), &registration().certificate_fp).unwrap();
        assert_eq!(restored.state().await.owner.as_deref(), Some("fixture"));
        assert!(!restored.state().await.online);
        assert!(restored.allow_owner("someone-else").await.is_err());
        Mock::given(method("POST")).and(path("/v1/host/heartbeat")).respond_with(ResponseTemplate::new(401)).expect(1).mount(&server).await;
        account.heartbeat().await;
        assert!(account.state().await.owner.is_none()); assert!(storage.load().unwrap().is_none());
        server.verify().await;
    }
    #[tokio::test]
    async fn a_wrong_remote_identity_cannot_be_saved() {
        let server = MockServer::start().await; let storage = Arc::new(Memory::default());
        Mock::given(path("/v1/host/status")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"computer":registration().computer,"owner":"fixture","certificate_fp":"wrong"}))).mount(&server).await;
        let account = account(&server, storage.clone());
        assert!(account.install(registration()).await.is_err());
        assert!(account.state().await.owner.is_none()); assert!(storage.load().unwrap().is_none());
    }
    #[tokio::test]
    async fn polling_uses_only_machine_scope_and_delivers_a_fresh_link_for_each_job() {
        let server = MockServer::start().await; let account = account(&server, Arc::default());
        account.inner.lock().await.registration = Some(registration());
        let id = "00000000-0000-4000-8000-000000000002";
        Mock::given(method("GET")).and(path("/v1/host/owner-pairings")).and(header("authorization",format!("Bearer {}",registration().credential)))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([{"id":id,"device_name":"Laptop"}]))).expect(1).mount(&server).await;
        Mock::given(method("POST")).and(path(format!("/v1/host/owner-pairings/{id}"))).and(wiremock::matchers::body_json(serde_json::json!({"link":"secpar://pair?fixture-only"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"ready":true}))).expect(1).mount(&server).await;
        assert_eq!(account.poll_pairings(|request| async move { assert_eq!(request,id); Ok("secpar://pair?fixture-only".into()) }).await.unwrap(),1);
        server.verify().await;
    }
    #[tokio::test]
    async fn remove_here_signs_the_device_out_of_the_account_with_the_machine_credential() {
        let server = MockServer::start().await; let account = account(&server, Arc::default());
        assert_eq!(account.remove_device(None, "Laptop".into()).await.unwrap(), None);
        account.inner.lock().await.registration = Some(registration());
        let id = "00000000-0000-4000-8000-000000000003";
        Mock::given(method("POST")).and(path("/v1/host/devices/remove")).and(header("authorization",format!("Bearer {}",registration().credential)))
            .and(wiremock::matchers::body_json(serde_json::json!({"pairing":id,"name":"Laptop"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"signed_out":1}))).expect(1).mount(&server).await;
        Mock::given(method("POST")).and(path("/v1/host/devices/remove")).and(wiremock::matchers::body_json(serde_json::json!({"pairing":null,"name":"Old"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"signed_out":0}))).expect(1).mount(&server).await;
        assert_eq!(account.remove_device(Some(id.into()), "Laptop".into()).await.unwrap(), Some(1));
        assert_eq!(account.remove_device(Some("../x".into()), "Old".into()).await.unwrap(), Some(0));
        server.verify().await;
    }
    #[tokio::test]
    async fn guest_admission_reads_the_friend_list_and_lease_with_the_machine_credential_only() {
        use crate::guest_policy::{Admission, Denied};
        use std::collections::BTreeSet;
        let server = MockServer::start().await; let account = account(&server, Arc::default());
        account.inner.lock().await.registration = Some(registration());
        let id = "00000000-0000-4000-8000-000000000009";
        let bearer = format!("Bearer {}", registration().credential);
        Mock::given(method("GET")).and(path("/v1/host/friends")).and(header("authorization", bearer.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id":"bob","handle":"bob","input":"view","connect":"ask"},
                {"id":"cat","handle":"cat","input":"full","connect":"always"}]))).mount(&server).await;
        let lease = |guest: &str, approved: &[&str], active: bool| ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"id":id,"guest":guest,"approved":approved,"state":"claimed","expires":1,"active":active,"input":"full","connect":"always"}));
        Mock::given(method("GET")).and(path(format!("/v1/host/requests/{id}"))).and(header("authorization", bearer))
            .respond_with(lease("cat", &["view","keyboard"], true)).up_to_n_times(1).mount(&server).await;
        let signed: BTreeSet<String> = ["view","keyboard"].map(String::from).into();
        let (got, name) = account.admit_guest(id, "cat", &signed).await.unwrap();
        assert_eq!(name, "cat");
        assert!(matches!(&got, Admission::Allow(g) if g.keyboard() && g.view()));
        // Same signed grant, but the Worker now reports a view only friend: the host drops input.
        server.reset().await;
        Mock::given(method("GET")).and(path("/v1/host/friends")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([{"id":"cat","handle":"cat","input":"view","connect":"ask"}]))).mount(&server).await;
        Mock::given(method("GET")).and(path(format!("/v1/host/requests/{id}"))).respond_with(lease("cat", &["view","keyboard"], true)).mount(&server).await;
        let (got, _) = account.admit_guest(id, "cat", &signed).await.unwrap();
        assert!(matches!(&got, Admission::AskOwner(g) if !g.keyboard() && g.view()));
        // A lease that is no longer active is refused with a plain message.
        server.reset().await;
        Mock::given(method("GET")).and(path("/v1/host/friends")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([{"id":"cat","handle":"cat"}]))).mount(&server).await;
        Mock::given(method("GET")).and(path(format!("/v1/host/requests/{id}"))).respond_with(lease("cat", &["view","keyboard"], false)).mount(&server).await;
        assert_eq!(account.admit_guest(id, "cat", &signed).await.unwrap_err(), Denied::LeaseInactive.message());
        // A request id that is not a UUID never becomes a path.
        assert!(account.lease("../../host/link").await.is_err());
    }
    #[test]
    fn presence_is_on_only_for_a_plain_https_relay_and_a_real_id() {
        let pc = "00000000-0000-4000-8000-0000000000c1";
        let ws = Presence::new(true, pc, Some("wss://relay.example"));
        assert!(ws.sharing && ws.relay == "https://relay.example", "the hosts' own wss address shares too");
        let on = Presence::new(true, pc, Some("https://relay.example/"));
        assert!(on.sharing && on.relay == "https://relay.example" && on.pc == pc);
        for relay in [None, Some("http://relay.example"), Some("https://relay.example/v1"), Some("https://u@relay.example"), Some("https://")] {
            assert!(!Presence::new(true, pc, relay).sharing, "{relay:?}");
        }
        assert!(!Presence::new(false, pc, Some("https://relay.example")).sharing);
        assert!(!Presence::new(true, "nope", Some("https://relay.example")).sharing);
    }
    #[tokio::test]
    async fn the_heartbeat_says_whether_friends_are_on_and_nothing_else_secret() {
        let server = MockServer::start().await; let account = account(&server, Arc::default());
        account.inner.lock().await.registration = Some(registration());
        Mock::given(method("POST")).and(path("/v1/host/heartbeat")).and(body_json(serde_json::json!({"sharing":true,"pc":"00000000-0000-4000-8000-0000000000c1","relay":"https://relay.example"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"computer":registration().computer,"owner":"fixture","certificate_fp":registration().certificate_fp,"name":"x","platform":"windows","last_seen":1,"sharing":true})))
            .expect(1).mount(&server).await;
        account.set_presence(Presence::new(true, "00000000-0000-4000-8000-0000000000c1", Some("https://relay.example"))).await;
        account.heartbeat().await;
        assert!(account.state().await.online);
        server.verify().await;
        server.reset().await;
        Mock::given(method("POST")).and(path("/v1/host/heartbeat")).and(body_bytes(Vec::<u8>::new()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"computer":registration().computer,"owner":"fixture","certificate_fp":registration().certificate_fp,"name":"x","platform":"windows","last_seen":1,"sharing":false})))
            .expect(1).mount(&server).await;
        account.set_presence(Presence::default()).await;
        account.heartbeat().await;
        server.verify().await;
    }
    #[tokio::test]
    async fn hostile_job_identifiers_never_reach_the_pairing_callback() {
        let server = MockServer::start().await; let account = account(&server, Arc::default());
        account.inner.lock().await.registration = Some(registration());
        Mock::given(path("/v1/host/owner-pairings")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([{"id":"../../host/link"}]))).mount(&server).await;
        assert!(account.poll_pairings(|_| async { panic!("Invalid job reached host pairing") }).await.is_err());
    }
}

