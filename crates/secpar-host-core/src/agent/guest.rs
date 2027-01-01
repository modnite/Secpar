//! Friend sessions: admission, the permission filter and the lease watcher.
//! A friend is never an owner device. This module never touches the pairing store.
use super::{Ctx, Event, Session};
use crate::account::{Account, Friends};
use crate::guest_grant::{verify_from, ReplayGuard, VerifiedGrant};
use crate::guest_policy::{admit, Gate, Lease};
use crate::proto::{ClientMsg, ServerMsg};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Friends who may be connected at once.
pub const MAX_FRIENDS: usize = 3;

/// How often the host asks the Worker whether the lease is still good.
const RECHECK: Duration = Duration::from_secs(3);
/// Consecutive failed rechecks before the session ends. Offline for this long stops output.
const MISSES: u32 = 3;
const LOCK_POLL: Duration = Duration::from_millis(500);

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Verifies a friend's grant against Secpar's signing keys and the owner's friend list.
pub struct GuestAdmission {
    account: Arc<Account>,
    replay: ReplayGuard,
    poll: Duration,
    recheck: Duration,
}

/// A grant that passed every online check but is not yet consumed.
pub struct Pass {
    pub request: String,
    pub guest: String,
    pub handle: String,
    pub gate: Gate,
    permissions: BTreeSet<String>,
    /// None: let in by a pass, while the account service can't be reached.
    grant: Option<VerifiedGrant>,
}

/// How long a friend's pass counts. Every connection brings a new one.
const PASS_FOR: u64 = 30 * 24 * 3600;
/// Says that this account was let in with these permissions, in words only this computer can write.
fn write_pass(key: &[u8; 32], guest: &str, permissions: &BTreeSet<String>, now: u64) -> String {
    let said = format!("{guest}.{now}.{}", permissions.iter().map(String::as_str).collect::<Vec<_>>().join(","));
    let tag = ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key), format!("pass:{said}").as_bytes());
    format!("{said}.{}", crate::rendezvous::b64url(tag.as_ref()))
}
fn read_pass(key: &[u8; 32], pass: &str, now: u64) -> Option<(String, BTreeSet<String>)> {
    let (said, tag) = pass.rsplit_once('.').filter(|_| pass.len() <= 1024)?;
    let tag = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, tag).ok()?;
    ring::hmac::verify(&ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key), format!("pass:{said}").as_bytes(), &tag).ok()?;
    let mut parts = said.splitn(3, '.');
    let (guest, at, permissions) = (parts.next()?, parts.next()?.parse::<u64>().ok()?, parts.next()?);
    (at <= now + 600 && at + PASS_FOR > now).then(|| (guest.into(), permissions.split(',').filter(|p| !p.is_empty()).map(String::from).collect()))
}
fn pass_key(ctx: &Ctx) -> [u8; 32] {
    ctx.store.lock().unwrap().ticket("friend-pass")
}
/// What a connected friend may come back with.
pub(crate) fn pass_for(ctx: &Ctx, pass: &Pass) -> String {
    write_pass(&pass_key(ctx), &pass.guest, &pass.permissions, now())
}

impl GuestAdmission {
    /// A friend without a grant, because the account service is down. What this computer last heard
    /// of its friends decides. The flag: the owner has to say yes first.
    pub(crate) async fn check_pass(&self, ctx: &Ctx, pass: &str) -> Result<(Pass, bool), String> {
        let gone = || "Your access was changed or removed.".to_string();
        let (guest, permissions) = read_pass(&pass_key(ctx), pass, now()).ok_or_else(gone)?;
        let friends = match self.account.friends_or_last().await {
            Friends::Last(friends) => friends,
            // It is not down. Then only a fresh grant shows that the friend's device is still theirs.
            Friends::Now(_) => return Err("Try again.".into()),
            Friends::Unknown => return Err("Could not reach Secpar accounts".into()),
        };
        let lease = Lease { guest: guest.clone(), approved: permissions.clone(), active: true };
        let admission = admit(&friends, &lease, &permissions, &guest).map_err(|d| d.message().to_string())?;
        let handle = friends.handle(&guest).unwrap_or_default().to_string();
        let ask = matches!(admission, crate::guest_policy::Admission::AskOwner(_));
        Ok((Pass { request: String::new(), guest, handle, gate: admission.gate().clone(), permissions, grant: None }, ask))
    }

    pub fn new(account: Arc<Account>) -> Arc<Self> {
        Arc::new(Self { account, replay: ReplayGuard::default(), poll: LOCK_POLL, recheck: RECHECK })
    }

    #[cfg(test)]
    pub(crate) fn with_timing(account: Arc<Account>, poll: Duration, recheck: Duration) -> Arc<Self> {
        Arc::new(Self { account, replay: ReplayGuard::default(), poll, recheck })
    }

    /// Signature, audience, friendship, lease and permissions. Reads the Worker every time.
    pub async fn check(&self, token: &str) -> Result<Pass, String> {
        let computer = self.account.computer().await.ok_or("This PC is not linked to an account.")?;
        let keys = self.account.signing_keys().await?;
        let grant = verify_from(token, &computer, &keys, now(), &self.account.issuer().await).map_err(String::from)?;
        let (admission, handle) = self
            .account
            .admit_guest(grant.request(), grant.guest(), grant.permissions())
            .await?;
        Ok(Pass {
            request: grant.request().into(),
            guest: grant.guest().into(),
            handle,
            gate: admission.gate().clone(),
            permissions: grant.permissions().clone(),
            grant: Some(grant),
        })
    }

    #[cfg(test)]
    pub(crate) fn a_week_passes(&self) {
        self.account.a_week_passes();
    }

    /// Whether this account is a friend, as far as this computer last heard.
    pub async fn is_friend(&self, guest: &str) -> bool {
        self.account.last_friends().await.is_some_and(|f| f.policy(guest).is_some())
    }

    /// One token admits one session. Call after the busy checks, right before registering.
    pub fn consume(&self, pass: &Pass) -> Result<(), &'static str> {
        pass.grant.as_ref().map_or(Ok(()), |grant| self.replay.claim(grant, now()))
    }

    /// The host owner's username, for telling a friend who changed what they may do.
    pub async fn owner_handle(&self) -> String {
        self.account.state().await.owner_handle.unwrap_or_default()
    }

    /// Reads the lease and friend list again.
    pub async fn recheck(&self, pass: &Pass) -> Recheck {
        let friendly = || Lease { guest: pass.guest.clone(), approved: pass.permissions.clone(), active: true };
        let lease = async {
            if pass.grant.is_none() { Ok(friendly()) } else { self.account.lease(&pass.request).await }
        };
        let (roster, lease) = match tokio::join!(self.account.friends_or_last(), lease) {
            (Friends::Now(roster), Ok(lease)) => (roster, lease),
            // The account service is down. The friends it told of last still count for some days.
            (Friends::Last(roster), _) => (roster, friendly()),
            _ => return Recheck::Unreachable,
        };
        match admit(&roster, &lease, &pass.permissions, &pass.guest) {
            Ok(_) => {
                // Keyboard and mouse follow the owner's Friends tab live, both ways.
                if let Some(policy) = roster.policy(&pass.guest) {
                    pass.gate.set_keyboard(policy.allows_keyboard());
                    pass.gate.set_mouse(policy.allows_mouse());
                    pass.gate.set_mic(policy.mic);
                    pass.gate.set_cam(policy.cam);
                }
                pass.gate.mark_checked();
                Recheck::Good
            }
            Err(_) => Recheck::Revoked,
        }
    }
}

pub enum Recheck {
    Good,
    /// Unlinked, blocked, revoked, or the owner changed what this friend may do.
    Revoked,
    /// The Worker could not be reached or answered with an error.
    Unreachable,
}

/// What the host tracks about running friend sessions.
#[derive(Default)]
pub(crate) struct GuestState {
    pub owner_streams: AtomicUsize,
    sessions: Mutex<Vec<(String, Gate)>>,
    /// Friends whose control connection dropped while they were streaming.
    kept: Mutex<Vec<Kept>>,
}

/// A friend's session between two control connections. The lease watcher in `link` goes on.
pub(crate) struct Kept {
    pub admission: Arc<GuestAdmission>,
    pub pass: Pass,
    pub link: Link,
}

impl GuestState {
    pub fn count(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }
    pub fn any(&self) -> bool {
        self.count() > 0
    }
    pub fn has(&self, guest: &str) -> bool {
        self.sessions.lock().unwrap().iter().any(|(g, _)| g == guest)
    }
    /// Friends using this computer, once each. A card thumbnail is not using it, so it doesn't count
    /// (it lit the tray's dot and would announce a join every time a friend's app drew the card).
    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for (g, gate) in self.sessions.lock().unwrap().iter() {
            if !gate.is_preview() && !ids.contains(g) {
                ids.push(g.clone());
            }
        }
        ids
    }
    pub fn close_all(&self, reason: &'static str) {
        for (_, gate) in self.sessions.lock().unwrap().iter() {
            gate.close_because(reason);
        }
    }
    /// Ends what this friend's device left behind when it connects again (`Gate::replaces`).
    pub fn replace(&self, guest: &str, new: &Gate) -> bool {
        let mut any = false;
        for (_, gate) in self.sessions.lock().unwrap().iter().filter(|(g, old)| g == guest && new.replaces(old)) {
            gate.close_because("replaced");
            any = true;
        }
        any
    }
    /// Ends previews and streams kept for a friend who is away to make room: all of this friend's own, or one of anybody's when `guest` is None.
    /// Only a real connection takes the place of a kept stream (`kept_too`). True when one was ended.
    pub fn evict_idle(&self, guest: Option<&str>, kept_too: bool) -> bool {
        let mut any = false;
        for (g, gate) in self.sessions.lock().unwrap().iter() {
            if (gate.is_preview() || kept_too && gate.away()) && gate.is_open() && guest.is_none_or(|w| w == g) {
                gate.close_because("replaced");
                any = true;
                if guest.is_none() {
                    break; // One seat is enough.
                }
            }
        }
        any
    }
    pub fn close_one(&self, guest: &str, reason: &'static str) {
        for (g, gate) in self.sessions.lock().unwrap().iter() {
            if g == guest {
                gate.close_because(reason);
            }
        }
    }
}

/// How the host log names a friend: the start of the account id, never the username.
pub(crate) fn log(ctx: &Ctx, guest: &str, what: &str) {
    ctx.handlers.log(&format!("friend {}: {what}", guest.get(..8).unwrap_or(guest)));
}

/// Keeps a friend's stream for a while after its control connection dropped.
pub(crate) fn keep(ctx: &Arc<Ctx>, kept: Kept) {
    let (gate, guest) = (kept.pass.gate.clone(), kept.pass.guest.clone());
    ctx.guest.kept.lock().unwrap().push(kept);
    let ctx = ctx.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = gate.closed() => {}
            _ = tokio::time::sleep(crate::parking::PARK_FRIEND) => {}
        }
        // Not there any more: the friend is back.
        if let Some(kept) = take(&ctx, &gate) {
            ctx.handlers.guest_gone(&guest);
            drop(kept);
        }
    });
}

fn take(ctx: &Ctx, gate: &Gate) -> Option<Kept> {
    let mut kept = ctx.guest.kept.lock().unwrap();
    let at = kept.iter().position(|k| k.pass.gate.same(gate))?;
    Some(kept.remove(at))
}

/// The session a friend's app comes back to. The account is asked again whether they still may.
pub(crate) async fn returning(ctx: &Arc<Ctx>, word: &str) -> Option<Kept> {
    let gate = ctx.guest.sessions.lock().unwrap().iter().map(|(_, g)| g).find(|g| g.return_word() == Some(word)).cloned()?;
    let mut kept = None;
    for _ in 0..80 {
        kept = take(ctx, &gate);
        if kept.is_some() || !gate.is_open() {
            break;
        }
        // The old connection may look alive from here: it ends now, and the stream waits.
        gate.leave();
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let kept = kept?;
    let refused = if ctx.handlers.guest_locked() {
        Some("locked")
    } else {
        matches!(kept.admission.recheck(&kept.pass).await, Recheck::Revoked).then_some("revoked")
    };
    if let Some(why) = refused {
        gate.close_because(why);
    }
    if !gate.is_open() {
        ctx.handlers.guest_gone(&kept.pass.guest);
        return None;
    }
    gate.set_away(false);
    Some(kept)
}

/// Registration of one running friend session. Dropping it ends everything it started.
pub(crate) struct Link {
    ctx: Arc<Ctx>,
    guest: String,
    gate: Gate,
    watcher: tokio::task::JoinHandle<()>,
}

impl Link {
    pub fn start(ctx: Arc<Ctx>, admission: Arc<GuestAdmission>, pass: &Pass) -> Self {
        ctx.guest.sessions.lock().unwrap().push((pass.guest.clone(), pass.gate.clone()));
        pass.gate.set_handle(&pass.handle);
        if !pass.gate.is_preview() && pass.gate.announce_once() {
            log(&ctx, &pass.guest, "connected");
            let _ = ctx.events.send(Event::GuestConnected { guest: pass.guest.clone(), handle: pass.handle.clone(), device: pass.gate.device() });
        }
        let gate = pass.gate.clone();
        let watcher = tokio::spawn(watch(ctx.clone(), admission, Pass {
            request: pass.request.clone(),
            guest: pass.guest.clone(),
            handle: pass.handle.clone(),
            gate: pass.gate.clone(),
            permissions: pass.permissions.clone(),
            grant: pass.grant.clone(),
        }));
        Self { ctx, guest: pass.guest.clone(), gate, watcher }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.gate.close_because("ended");
        self.gate.set_away(false);
        self.watcher.abort();
        self.ctx.guest.sessions.lock().unwrap().retain(|(_, g)| !g.same(&self.gate));
        if self.gate.was_announced() {
            log(&self.ctx, &self.guest, &format!("session over ({})", self.gate.reason()));
            let _ = self.ctx.events.send(Event::GuestDisconnected { guest: self.guest.clone() });
        }
    }
}

/// Ends the session on a lock, a failed lease or lost contact with the Worker.
async fn watch(ctx: Arc<Ctx>, admission: Arc<GuestAdmission>, pass: Pass) {
    let (mut since_check, mut misses) = (Duration::ZERO, 0u32);
    loop {
        tokio::time::sleep(admission.poll).await;
        if !pass.gate.is_open() {
            return;
        }
        if ctx.handlers.guest_locked() {
            pass.gate.close_because("locked");
            return;
        }
        since_check += admission.poll;
        if since_check < admission.recheck {
            continue;
        }
        since_check = Duration::ZERO;
        match admission.recheck(&pass).await {
            Recheck::Good => misses = 0,
            Recheck::Unreachable => {
                misses += 1;
                if misses >= MISSES {
                    pass.gate.close_because("offline");
                    return;
                }
            }
            Recheck::Revoked => {
                pass.gate.close_because("revoked");
                return;
            }
        }
    }
}

pub enum Verdict {
    Allow,
    /// Ignored without a reply, for high rate input.
    Drop,
    Deny,
}

/// Whether a message from a friend may reach the host session.
pub fn verdict(m: &ClientMsg, gate: &Gate) -> Verdict {
    use ClientMsg::*;
    use Verdict::*;
    let need = |p: &str| if gate.has(p) { Allow } else { Deny };
    let quiet = |ok: bool| if ok { Allow } else { Drop };
    match m {
        Ping => Allow,
        // Releases always pass, so lowering input never leaves a key or button held.
        Key { down: false, .. } | MouseButton { down: false, .. } => Allow,
        Pen(pen) if !pen.on => Allow,
        MouseMove { .. } | MouseButton { .. } | MouseScroll { .. } | MousePos { .. } | Pen(_) => quiet(gate.mouse()),
        Key { .. } | Text { .. } => quiet(gate.keyboard()),
        Pad { .. } | PadOff { .. } | PadKind { .. } => quiet(gate.has("gamepad")),
        ClipSub { .. } | Clip { .. } => need("clipboard"),
        FileBegin { .. } | FileEnd { .. } | FileAccept { .. } | FileReject { .. } | FileCancel { .. } => need("files"),
        StreamStart { .. } | StreamDisplay { .. } | StreamSize { .. } | StreamRate { .. } | StreamCand { .. } => need("view"),
        StreamStop => Allow,
        // The small picture on a card. It needs the view permission, like the stream.
        ThumbSub { .. } => need("view"),
        // Browsing this computer's files: only when the owner lets this friend.
        FsList { .. } | FsGet { .. } => if gate.has("browse") && gate.has("files") { Allow } else { Deny },
        // Sending a microphone to this computer: only when the owner lets this friend.
        DevStart { kind, .. } => need(device_permission(kind)),
        // Stopping always passes, so taking the permission away never leaves a device running.
        DevStop { .. } => Allow,
        // Changing files on the host: owner devices only. No friend grant carries it yet.
        FsMkdir { .. } | FsRename { .. } | FsMove { .. } | FsDelete { .. } => Deny,
        // Answered before the session (agent/session.rs).
        WaysSub | IntroRoom { .. } | IntroWait { .. } => Deny,
        // Owner only, whatever the grant says.
        Pair { .. } | Hello { .. } | Guest { .. } | Nearby { .. } | NearbyAnswer { .. } | MediaSub { .. }
        | MediaCmd { .. } | Power { .. } | Net | Unlock { .. } => Deny,
    }
}

/// The grant permission a `dev.start` kind needs. No friend grant carries `cam` yet, so a
/// friend's camera is refused until the account service offers it.
fn device_permission(kind: &str) -> &'static str {
    if kind == "cam" { "cam" } else { "mic" }
}

/// Whether a message from the host may go to a friend.
pub fn out_allowed(m: &ServerMsg, gate: &Gate) -> bool {
    use ServerMsg::*;
    match m {
        Welcome { .. } | Pong | Error { .. } | Ok { .. } | Lock { .. } | Status { .. } | Access { .. } => true,
        Clip { .. } => gate.has("clipboard"),
        FileReady { .. } | FileDone { .. } | FileError { .. } | FileOffer { .. } | FileEnd { .. } => gate.has("files"),
        Rumble { .. } => gate.has("gamepad"),
        DevReady { kind, .. } | DevKey { kind } => gate.has(device_permission(kind)),
        ServerMsg::DevStop { .. } | Ways { .. } | IntroRoom { .. } => true,
        StreamReady { .. } | StreamError { .. } | StreamDisplays { .. } | CursorShape { .. } | StreamCand { .. } => {
            gate.view()
        }
        Paired { .. } | NearbyWaiting | NearbyAsk { .. } | NearbyDone { .. } | Media { .. }
        | Net { .. } | Remote { .. } | UnlockResult { .. } => false,
        FsList { .. } => gate.has("browse") && gate.has("files"),
        FsDone { .. } => false,
    }
}

/// `welcome.caps` for a friend: only what the grant allows.
pub(crate) fn caps(all: &[String], gate: &Gate) -> Vec<String> {
    all.iter()
        .filter(|c| match c.as_str() {
            "stream" => gate.view(),
            "input" => gate.keyboard() || gate.mouse(),
            "clip" => gate.has("clipboard"),
            "files" => gate.has("files"),
            "fsbrowse" => gate.has("browse") && gate.has("files"),
            "pad" => gate.has("gamepad"),
            "mic" => gate.has("mic"),
            "cam" => gate.has("cam"),
            c if c.starts_with("pad.") => gate.has("gamepad"),
            "thumb" => gate.view(),
            // Path-test probes: part of streaming, so with view.
            // How the connection is carried, whatever the grant says.
            "seal" => true,
            // A card preview is over in a moment and changes nothing.
            "intro" => !gate.is_preview(),
            "pathprobe" | "relaypaths" | "ipv6" | "liverate" | "latecand" => gate.view(),
            // A change of networks needs a control connection that can come back.
            "roam" => gate.view() && gate.return_word().is_some(),
            "pen" => gate.mouse(),
            _ => false,
        })
        .cloned()
        .collect()
}

/// The platform session behind the permission filter.
pub(crate) struct Filtered {
    pub inner: Box<dyn Session>,
    pub gate: Gate,
    pub ctx: Arc<Ctx>,
    /// The friend's account id, for the notice when a preview turns into a real session.
    pub guest_id: String,
}

impl Session for Filtered {
    fn on_binary(&mut self, b: &[u8]) -> Option<ServerMsg> {
        if self.gate.has("files") {
            self.inner.on_binary(b)
        } else {
            None
        }
    }
    fn on_msg(&mut self, mut m: ClientMsg) -> Option<ServerMsg> {
        let of = m.t();
        match verdict(&m, &self.gate) {
            Verdict::Allow => {}
            Verdict::Drop => return None,
            Verdict::Deny => return Some(ServerMsg::error("forbidden", "This is not allowed for a friend.", Some(of))),
        }
        if let ClientMsg::StreamStart { audio, .. } = &mut m {
            *audio = *audio && self.gate.has("audio");
            self.gate.mark_streaming();
            if self.gate.announce_once() {
                log(&self.ctx, &self.guest_id, "connected");
                let _ = self.ctx.events.send(Event::GuestConnected { guest: self.guest_id.clone(), handle: self.gate.handle(), device: self.gate.device() });
            }
        }
        self.inner.on_msg(m)
    }
}

/// Sits in front of every owner session. When the owner starts a stream, friends are closed.
pub(crate) struct OwnerWatch {
    pub inner: Box<dyn Session>,
    pub ctx: Arc<Ctx>,
    pub streaming: bool,
}

impl OwnerWatch {
    fn stopped(&mut self) {
        if std::mem::take(&mut self.streaming) {
            self.ctx.guest.owner_streams.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Session for OwnerWatch {
    fn on_binary(&mut self, b: &[u8]) -> Option<ServerMsg> {
        self.inner.on_binary(b)
    }
    fn on_msg(&mut self, m: ClientMsg) -> Option<ServerMsg> {
        match &m {
            ClientMsg::StreamStart { .. } if !self.streaming => {
                self.streaming = true;
                // The owner and friends play together: the PC plus three streaming devices,
                // counted by the stream slots, whoever they belong to.
                self.ctx.guest.owner_streams.fetch_add(1, Ordering::SeqCst);
            }
            ClientMsg::StreamStop => self.stopped(),
            _ => {}
        }
        self.inner.on_msg(m)
    }
}

impl Drop for OwnerWatch {
    fn drop(&mut self) {
        self.stopped();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guest_policy::{admit, Admission, Lease, Roster};
    use std::collections::BTreeSet;

    fn gate(perms: &[&str], input: &str) -> Gate {
        let set: BTreeSet<String> = perms.iter().map(|s| s.to_string()).collect();
        let roster = Roster::parse(&serde_json::json!([{"id":"g","handle":"g","input":input,"connect":"always"}])).unwrap();
        let lease = Lease { guest: "g".into(), approved: set.clone(), active: true };
        match admit(&roster, &lease, &set, "g").unwrap() {
            Admission::Allow(g) | Admission::AskOwner(g) => g,
        }
    }
    fn allowed(m: ClientMsg, g: &Gate) -> bool {
        matches!(verdict(&m, g), Verdict::Allow)
    }
    fn key() -> ClientMsg {
        ClientMsg::Key { vk: 65, down: true, pos: None }
    }
    fn power() -> ClientMsg {
        ClientMsg::Power { a: "sleep".into() }
    }

    #[test]
    fn owner_only_messages_are_denied_even_with_every_permission() {
        let g = gate(&["view", "audio", "gamepad", "keyboard", "mouse", "clipboard", "files"], "full");
        for m in [
            power(),
            ClientMsg::Unlock { secret: "x".into() },
            ClientMsg::FsList { path: "C:/".into() },
            ClientMsg::FsGet { path: "C:/x".into(), batch: None },
            ClientMsg::Net,
            ClientMsg::MediaSub { on: true },
        ] {
            assert!(matches!(verdict(&m, &g), Verdict::Deny), "{}", m.t());
        }
    }

    #[test]
    fn a_device_replaces_its_own_stream_but_not_with_a_files_window() {
        let named = |perms: &[&str], device: &str| { let g = gate(perms, "full"); g.set_device(device); g };
        let old = named(&["view", "keyboard"], "Laptop");
        assert!(named(&["view"], "Laptop").replaces(&old));
        assert!(!named(&["files"], "Laptop").replaces(&old));
        assert!(!named(&["view"], "Desktop").replaces(&old));
        assert!(!named(&["view"], "").replaces(&named(&["view"], "")), "an older app doesn't say its name");
    }

    #[test]
    fn card_previews_are_not_listed_as_friends_using_the_computer() {
        let state = GuestState::default();
        let (preview, stream, other) = (gate(&["view"], "view"), gate(&["view"], "view"), gate(&["view", "audio"], "view"));
        stream.mark_streaming();
        state.sessions.lock().unwrap().extend([("a".to_string(), preview), ("b".to_string(), stream.clone()), ("b".to_string(), stream), ("c".to_string(), other)]);
        assert_eq!(state.ids(), vec!["b".to_string(), "c".to_string()]);
    }

    #[test]
    fn a_card_preview_needs_view_and_is_marked_until_a_stream_starts() {
        let viewer = gate(&["view"], "view");
        assert!(allowed(ClientMsg::ThumbSub { on: true, hd: true }, &viewer));
        assert!(viewer.is_preview());
        assert_eq!(caps(&["thumb".to_string(), "stream".to_string()], &viewer), vec!["thumb", "stream"]);
        viewer.mark_streaming();
        assert!(!viewer.is_preview());
        let files_only = gate(&["files"], "view");
        assert!(matches!(verdict(&ClientMsg::ThumbSub { on: true, hd: true }, &files_only), Verdict::Deny));
        assert!(!caps(&["thumb".to_string()], &files_only).contains(&"thumb".to_string()));
        assert!(!gate(&["view", "audio"], "view").is_preview());
    }

    #[test]
    fn view_only_friends_get_no_keyboard_or_mouse_and_no_reply_storm() {
        let g = gate(&["view", "keyboard", "mouse"], "view");
        assert!(matches!(verdict(&key(), &g), Verdict::Drop));
        assert!(matches!(verdict(&ClientMsg::MouseMove { dx: 1, dy: 1 }, &g), Verdict::Drop));
        assert!(allowed(ClientMsg::StreamStop, &g));
        let full = gate(&["view", "keyboard", "mouse"], "full");
        assert!(allowed(key(), &full));
    }

    #[test]
    fn lowering_input_still_lets_held_keys_be_released() {
        let g = gate(&["view", "keyboard", "mouse"], "full");
        g.strip_input();
        assert!(matches!(verdict(&key(), &g), Verdict::Drop));
        assert!(allowed(ClientMsg::Key { vk: 65, down: false, pos: None }, &g));
        assert!(allowed(ClientMsg::MouseButton { b: "left".into(), down: false }, &g));
        assert!(matches!(verdict(&ClientMsg::MouseButton { b: "left".into(), down: true }, &g), Verdict::Drop));
    }

    #[test]
    fn a_gamepad_only_grant_gets_no_desktop_view_or_keyboard() {
        let g = gate(&["gamepad"], "view");
        assert!(allowed(ClientMsg::Pad { id: 0, btn: 0, lt: 0, rt: 0, lx: 0, ly: 0, rx: 0, ry: 0 }, &g));
        assert!(matches!(verdict(&ClientMsg::StreamStart { w: 0, h: 0, fps: 0, codecs: vec![], max_kbps: 0, audio: false, cands: vec![], display: String::new(), chroma: String::new(), late_cands: false, smooth: false }, &g), Verdict::Deny));
        assert!(matches!(verdict(&key(), &g), Verdict::Drop));
        assert!(!out_allowed(&ServerMsg::StreamError { code: "x".into(), msg: "x".into() }, &g));
    }

    #[test]
    fn closing_the_gate_stops_everything_including_releases_staying_harmless() {
        let g = gate(&["view", "clipboard", "files"], "view");
        g.close();
        assert!(!allowed(ClientMsg::Clip { mime: "text/plain".into(), data: "x".into() }, &g));
        assert!(!out_allowed(&ServerMsg::Clip { mime: "text/plain".into(), data: "x".into() }, &g));
    }

    #[test]
    fn outgoing_owner_data_never_reaches_a_friend() {
        let g = gate(&["view", "audio", "gamepad", "keyboard", "mouse", "clipboard", "files"], "full");
        assert!(!out_allowed(&ServerMsg::Remote { url: "u".into(), dev: "d".into(), ticket: "t".into() }, &g));
        assert!(!out_allowed(&ServerMsg::Paired { token: "t".into(), pc: crate::proto::PcInfo { id: "i".into(), name: "n".into(), user: "u".into(), macs: vec![], os: "o".into() } }, &g));
        assert!(!out_allowed(&ServerMsg::FsList { path: "C:/".into(), entries: vec![] }, &g));
        assert!(out_allowed(&ServerMsg::Lock { locked: true }, &g));
    }

    #[test]
    fn welcome_lists_only_what_the_grant_allows() {
        let all: Vec<String> = ["input", "power", "media", "files", "clip", "thumb", "net", "stream", "unlock", "fsbrowse", "pad"].map(String::from).to_vec();
        assert_eq!(caps(&all, &gate(&["view"], "view")), vec!["thumb", "stream"]);
        assert_eq!(caps(&all, &gate(&["view", "keyboard"], "view")), vec!["thumb", "stream"]);
        assert_eq!(caps(&all, &gate(&["view", "keyboard"], "full")), vec!["input", "thumb", "stream"]);
        assert_eq!(caps(&all, &gate(&["gamepad"], "view")), vec!["pad"]);
    }

    #[test]
    fn microphone_needs_the_mic_permission_but_stopping_never_does() {
        let start = || ClientMsg::DevStart { kind: "mic".into(), h: None };
        let stop = || ClientMsg::DevStop { kind: "mic".into() };
        let viewer = gate(&["view"], "view");
        assert!(matches!(verdict(&start(), &viewer), Verdict::Deny));
        assert!(allowed(stop(), &viewer));
        assert!(!out_allowed(&ServerMsg::DevReady { kind: "mic".into(), h: None }, &viewer));
        assert!(caps(&["stream".to_string(), "mic".to_string()], &viewer) == vec!["stream"]);
    }
}
