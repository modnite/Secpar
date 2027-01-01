//! Paired devices, the one-time pairing token and settings, in `store.json`.
//! Device tokens are kept only as SHA-256 hashes.

use crate::tls::{hex, sha256};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub type DeviceId = String;


pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    SystemRandom::new().fill(&mut b).expect("system RNG");
    b
}

pub fn b64url(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub autostart: bool,
    pub display: String,
    pub max_quality: String,
    pub encoder: crate::engine::encode::Settings,
    pub allow_files: bool,
    /// Your own devices may make folders, rename, move and delete here (never friends).
    pub allow_file_edits: bool,
    pub allow_clip: bool,
    /// Connected devices may send their microphone here (a virtual "Secpar Microphone").
    /// Friends also need the owner's per-friend permission.
    pub allow_mic: bool,
    /// Connected devices may send their camera here (a virtual "Secpar Camera"). Your own devices only for now.
    pub allow_cam: bool,
    /// Friends may connect (they still need your approval or an "any time" setting).
    pub friends: bool,
    pub anywhere: bool,
    /// Devices may connect straight to this computer from outside its network, and it introduces
    /// them to each other (secpar_host_core::outside).
    pub direct_connections: bool,
    pub files_dir: String,
    /// Other devices and friends see a still of this screen. Off keeps the screen private.
    pub previews: bool,
    /// A screen that exists only for streaming (win::vdd).
    pub virtual_display: bool,
    /// Its size, `WIDTHxHEIGHT`, one of win::vdd::SIZES.
    pub virtual_size: String,
    /// While a device streams, NVIDIA's global Max Frame Rate is the stream's rate, so a game
    /// leaves the GPU room to encode (win::framecap). On unless the owner turned it off
    /// (owner, 2026-12-18: opt-out, not opt-in).
    pub cap_games: bool,
    /// The owner switched `cap_games` themselves. Until then it is on, also in a store saved when
    /// it was opt-in and off by default.
    pub cap_games_chosen: bool,
    /// "Relay for others": lend spare upload to the community relay network. Off by default.
    pub relay_for_others: bool,
    /// Its upload limit in Mbps and monthly limit in GB (0: none).
    pub relay_upload_mbps: u32,
    pub relay_monthly_gb: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            autostart: true,
            display: String::new(),
            max_quality: "auto".into(),
            encoder: Default::default(),
            allow_files: true,
            allow_file_edits: true,
            allow_clip: true,
            allow_mic: false,
            allow_cam: false,
            friends: true,
            anywhere: false,
            direct_connections: true,
            // empty: the signed-in user's Downloads\Secpar (see Store::files_dir)
            files_dir: String::new(),
            previews: true,
            virtual_display: false,
            virtual_size: "1920x1080".into(),
            cap_games: true,
            cap_games_chosen: false,
            relay_for_others: false,
            relay_upload_mbps: 10,
            relay_monthly_gb: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub name: String,
    token_sha256: String,
    #[serde(default)]
    revoked: bool,
    #[serde(default)]
    account_owner: Option<String>,
    /// The account trust epoch this device was paired under; see `set_trust_epoch`.
    #[serde(default)]
    trust_epoch: Option<u64>,
    /// The account pairing request this device paired through, so the account can name it again
    /// when the owner removes the device. None for older pairings.
    #[serde(default)]
    pairing: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Data {
    pc_id: String,
    #[serde(default)]
    devices: Vec<Device>,
    #[serde(default)]
    config: Config,
    /// docs/remote-protocol.md `relayKey`, base64url; created once.
    #[serde(default)]
    relay_key: String,
    /// The Worker accepted the key (later connections leave out `register`).
    #[serde(default)]
    relay_registered: bool,
    /// Until this Unix time the first device on the same network is trusted without asking.
    /// Older stores leave it out, so an upgraded computer never opens the window.
    #[serde(default)]
    nearby_until: u64,
}

pub struct Store {
    path: PathBuf,
    data: Data,
    codes: secpar_host_core::pairing_codes::PairingCodes,
    account_owner: Option<String>,
    trust_epoch: Option<u64>,
}

fn uuid4() -> String {
    let mut b = random::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

pub fn hmac(key: &[u8], msg: &str) -> [u8; 32] {
    let tag = ring::hmac::sign(&ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key), msg.as_bytes());
    tag.as_ref().try_into().expect("32-byte tag")
}

fn token_hash(token: &str) -> String {
    hex(&sha256(token.as_bytes()))
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Self> {
        let path = dir.join("store.json");
        let data = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(std::io::Error::other)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Data { pc_id: uuid4(), devices: vec![], config: Config::default(), relay_key: String::new(), relay_registered: false, nearby_until: unix_now() + secpar_host_core::NEARBY_WINDOW.as_secs() }
            }
            Err(e) => return Err(e),
        };
        let mut s = Store { path, data, codes: Default::default(), account_owner: None, trust_epoch: None };
        if !s.data.config.cap_games_chosen {
            s.data.config.cap_games = true;
        }
        if s.data.relay_key.is_empty() {
            s.data.relay_key = b64url(&random::<32>());
        }
        s.fold_duplicates();
        s.save()?;
        Ok(s)
    }

    fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(self.path.parent().expect("dir"))?;
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.data)?)?;
        std::fs::rename(tmp, &self.path)
    }

    pub fn pc_id(&self) -> &str {
        &self.data.pc_id
    }

    /// The signed-in account that owns this computer, while the host is linked.
    pub fn account_owner(&self) -> Option<&str> {
        self.account_owner.as_deref()
    }

    /// The stable owner string engine grants are scoped to: the account owner when
    /// there is one, otherwise this computer's id.
    pub fn engine_owner(&self) -> String {
        self.account_owner().unwrap_or(&self.data.pc_id).to_string()
    }

    /// The account a device was paired under, if the device is still known.
    pub fn device_owner(&self, id: &str) -> Option<Option<String>> {
        self.data
            .devices
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.account_owner.clone())
    }

    pub fn take_otp(&mut self, otp: &str) -> bool { self.take_otp_at(otp, Instant::now()) }
    pub fn take_otp_at(&mut self, otp: &str, now: Instant) -> bool { self.codes.take(otp, now) }
    pub fn owner_otp(&mut self, request: &str, owner: &str) -> Result<String, String> {
        if self.account_owner.as_deref() != Some(owner) { return Err("Host account changed".into()); }
        self.codes.owner(request, owner, Instant::now()).map_err(str::to_owned)
    }
    /// The account's trust epoch, from each heartbeat. A password reset or "Sign out everywhere"
    /// raises it: devices paired through the account before then are revoked for good. Devices
    /// that predate this check take the current value. Returns the devices it revoked.
    pub fn set_trust_epoch(&mut self, epoch: u64) -> Vec<String> {
        self.trust_epoch = Some(epoch);
        let (mut gone, mut changed) = (Vec::new(), false);
        for d in self.data.devices.iter_mut().filter(|d| !d.revoked && d.account_owner.is_some()) {
            match d.trust_epoch {
                None => { d.trust_epoch = Some(epoch); changed = true; }
                Some(e) if e < epoch => { d.revoked = true; gone.push(d.id.clone()); changed = true; }
                _ => {}
            }
        }
        if changed { let _ = self.save(); }
        gone
    }
    /// Devices the owner removed from the account, or that signed out: those paired through one of
    /// `pairings`, and older account devices with no pairing id whose name the owner removed. A
    /// device still signed in that was caught by name alone simply pairs again. Returns the devices
    /// it revoked.
    pub fn forget_removed(&mut self, pairings: &[String], names: &[String]) -> Vec<String> {
        let names: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
        let mut gone = Vec::new();
        for d in self.data.devices.iter_mut().filter(|d| !d.revoked && d.account_owner.is_some()) {
            let hit = match &d.pairing {
                Some(p) => pairings.contains(p),
                None => names.iter().any(|n| d.name.to_lowercase() == *n || n.chars().take(40).collect::<String>() == d.name.to_lowercase()),
            };
            if hit { d.revoked = true; gone.push(d.id.clone()); }
        }
        if !gone.is_empty() { let _ = self.save(); }
        gone
    }
    /// For a device paired through the account: the pairing it came through (None for older
    /// pairings) and its name, so Remove here can sign it out of the account as well.
    pub fn account_device(&self, id: &str) -> Option<(Option<String>, String)> {
        self.data.devices.iter().find(|d| d.id == id && d.account_owner.is_some()).map(|d| (d.pairing.clone(), d.name.clone()))
    }
    /// Replaces the generic "Secpar Desktop" name with the one the device now sends.
    pub fn adopt_name(&mut self, id: &str, name: &str) {
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        if name.is_empty() || name == secpar_host_core::GENERIC_DEVICE_NAME { return; }
        let mut changed = false;
        for d in self.data.devices.iter_mut().filter(|d| d.id == id && d.name == secpar_host_core::GENERIC_DEVICE_NAME) { d.name = name.clone(); changed = true; }
        if changed { let _ = self.save(); }
    }
    pub fn set_account_owner(&mut self, owner: Option<String>) -> Vec<String> {
        if self.account_owner != owner { self.codes.clear_owner(); }
        self.account_owner = owner;
        self.data.devices.iter().filter(|d| !d.revoked && d.account_owner.is_some() && d.account_owner != self.account_owner).map(|d| d.id.clone()).collect()
    }
    pub fn pair_device(&mut self, otp: &str, name: &str) -> Result<(String,String), &'static str> {
        let origin = self.codes.consume(otp, Instant::now()).ok_or("bad_otp")?;
        let (owner, request) = origin;
        if self.account_owner.as_deref() != Some(&owner) { return Err("bad_otp"); }
        let owner = Some((owner, request));
        self.add_device_owned(name, owner).map_err(|_| "internal")
    }
    pub fn add_device(&mut self, name: &str) -> std::io::Result<(DeviceId, String)> {
        self.add_device_owned(name, None)
    }
    fn add_device_owned(&mut self, name: &str, owner: Option<(String, String)>) -> std::io::Result<(DeviceId, String)> {
        let (owner, pairing) = match owner { Some((o, p)) => (Some(o), Some(p)), None => (None, None) };
        let token = b64url(&random::<32>());
        let id = hex(&random::<8>());
        self.data.devices.push(Device { id: id.clone(), name: name.into(), token_sha256: token_hash(&token), revoked: false, trust_epoch: if owner.is_some() { self.trust_epoch } else { None }, account_owner: owner, pairing });
        self.fold_duplicates();
        self.save()?;
        Ok((id, token))
    }

    /// One record per device: a device that pairs again under the same name
    /// and owner replaces its older records, so repeated pairings do not pile
    /// up in the list.
    fn fold_duplicates(&mut self) {
        let devices = &mut self.data.devices;
        for newest in (0..devices.len()).rev() {
            if devices[newest].revoked {
                continue;
            }
            let (name, owner) = (devices[newest].name.to_lowercase(), devices[newest].account_owner.clone());
            for older in 0..newest {
                if !devices[older].revoked && devices[older].account_owner == owner && devices[older].name.to_lowercase() == name {
                    devices[older].revoked = true;
                }
            }
        }
    }

    /// Ok(device) for a live token, else the protocol error code.
    pub fn has(&self, device: &str) -> bool {
        self.data.devices.iter().any(|d| d.id == device && !d.revoked && (d.account_owner.is_none() || d.account_owner == self.account_owner))
    }

    pub fn auth(&self, token: &str) -> Result<DeviceId, &'static str> {
        let h = token_hash(token);
        match self.data.devices.iter().find(|d| d.token_sha256 == h) {
            Some(d) if d.revoked || (d.account_owner.is_some() && d.account_owner != self.account_owner) => Err("revoked"),
            Some(d) => Ok(d.id.clone()),
            None => Err("unauthorized"),
        }
    }

    pub fn revoke(&mut self, id: &str) -> std::io::Result<()> {
        self.data.devices.iter_mut().filter(|d| d.id == id).for_each(|d| d.revoked = true);
        self.save()
    }

    pub fn rename(&mut self, id: &str, name: &str) -> std::io::Result<()> {
        self.data.devices.iter_mut().filter(|d| d.id == id).for_each(|d| d.name = name.into());
        self.save()
    }

    pub fn nearby_open(&self) -> bool {
        unix_now() < self.data.nearby_until && self.devices().is_empty()
    }
    pub fn close_nearby(&mut self) {
        self.data.nearby_until = 0;
        let _ = self.save();
    }
    pub fn devices(&self) -> Vec<Device> {
        self.data.devices.iter().filter(|d| !d.revoked).cloned().collect()
    }

    pub fn device_name(&self, id: &str) -> Option<String> {
        self.data.devices.iter().find(|d| d.id == id).map(|d| d.name.clone())
    }

    pub fn relay_key(&self) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(&self.data.relay_key).unwrap_or_default()
    }

    pub fn relay_registered(&self) -> bool {
        self.data.relay_registered
    }

    pub fn set_relay_registered(&mut self) -> std::io::Result<()> {
        self.data.relay_registered = true;
        self.save()
    }

    /// `ticket(dev) = HMAC-SHA256(relayKey, "ticket:" + pcId + ":" + deviceId)`.
    pub fn ticket(&self, dev: &str) -> [u8; 32] {
        hmac(&self.relay_key(), &format!("ticket:{}:{dev}", self.data.pc_id))
    }

    /// Ids of removed devices (the Worker is told again on every connection).
    pub fn revoked(&self) -> Vec<DeviceId> {
        self.data.devices.iter().filter(|d| d.revoked).map(|d| d.id.clone()).collect()
    }

    /// Where received files go: the configured folder, else the signed-in user's Downloads\Secpar.
    pub fn files_dir(&self) -> PathBuf {
        match self.data.config.files_dir.as_str() {
            "" => crate::win::session::user_profile().join("Downloads").join("Secpar"),
            d => PathBuf::from(d),
        }
    }

    pub fn config(&self) -> &Config {
        &self.data.config
    }

    pub fn set_config(&mut self, mut c: Config) -> std::io::Result<()> {
        if c.cap_games != self.data.config.cap_games {
            c.cap_games_chosen = true;
        }
        self.data.config = c;
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_games_is_on_until_the_owner_turns_it_off() {
        let d = tmp("capgames");
        std::fs::create_dir_all(&d).unwrap();
        // A store saved while the setting was opt-in and off.
        let mut old = serde_json::to_value(Config::default()).unwrap();
        old["cap_games"] = false.into();
        old.as_object_mut().unwrap().remove("cap_games_chosen");
        std::fs::write(d.join("store.json"), serde_json::json!({"pc_id":"x","config":old}).to_string()).unwrap();
        let mut s = Store::open(&d).unwrap();
        assert!(s.config().cap_games);
        let mut c = s.config().clone();
        c.cap_games = false;
        s.set_config(c).unwrap();
        assert!(!Store::open(&d).unwrap().config().cap_games);
        let _ = std::fs::remove_dir_all(&d);
    }
    use std::time::{Duration, Instant};

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pcr-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn otp_single_use_and_expiry() {
        let mut s = Store::open(&tmp("otp")).unwrap();
        s.set_account_owner(Some("alice".into()));
        let t0 = Instant::now();
        let otp = s.codes.owner("00000000-0000-4000-8000-000000000001", "alice", t0).unwrap();
        assert_eq!(otp.len(), 22);
        assert!(otp.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        assert!(!s.take_otp_at("wrong", t0));
        assert!(s.take_otp_at(&otp, t0 + Duration::from_secs(119)));
        assert!(!s.take_otp_at(&otp, t0 + Duration::from_secs(119)), "single use");

        let otp2 = s.codes.owner("00000000-0000-4000-8000-000000000002", "alice", t0).unwrap();
        assert_ne!(otp, otp2);
        assert!(!s.take_otp_at(&otp2, t0 + Duration::from_secs(121)), "expired");
    }

    #[test]
    fn auth_after_add_and_fails_after_revoke() {
        let mut s = Store::open(&tmp("auth")).unwrap();
        let (id, token) = s.add_device("Pixel 8").unwrap();
        assert_eq!(token.len(), 43);
        assert_eq!(s.auth(&token), Ok(id.clone()));
        assert_eq!(s.auth("nope"), Err("unauthorized"));
        assert_eq!(s.devices().len(), 1);
        assert_eq!(s.devices()[0].name, "Pixel 8");
        s.revoke(&id).unwrap();
        assert_eq!(s.auth(&token), Err("revoked"));
        assert!(s.devices().is_empty());
    }

    #[test]
    fn rename_device() {
        let mut s = Store::open(&tmp("rename")).unwrap();
        let (id, _) = s.add_device("a").unwrap();
        s.rename(&id, "Living room").unwrap();
        assert_eq!(s.devices()[0].name, "Living room");
    }

    #[test]
    fn persists_across_reopen_without_raw_token() {
        let d = tmp("persist");
        let (id, token, pc_id) = {
            let mut s = Store::open(&d).unwrap();
            let (id, token) = s.add_device("Pixel 8").unwrap();
            let mut cfg = s.config().clone();
            cfg.allow_clip = false;
            cfg.display = "\\\\.\\DISPLAY2".into();
            s.set_config(cfg).unwrap();
            (id, token, s.pc_id().to_string())
        };
        let s = Store::open(&d).unwrap();
        assert_eq!(s.auth(&token), Ok(id));
        assert!(!s.config().allow_clip);
        assert_eq!(s.config().display, "\\\\.\\DISPLAY2");
        assert_eq!(s.pc_id(), pc_id);
        assert_eq!(pc_id.len(), 36);
        let bytes = std::fs::read(d.join("store.json")).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(&token));
    }

    #[test]
    fn relay_key_persists_and_ticket_matches_hmac() {
        let d = tmp("relay");
        let (key, pc) = {
            let mut s = Store::open(&d).unwrap();
            assert!(!s.relay_registered());
            s.set_relay_registered().unwrap();
            (s.relay_key(), s.pc_id().to_string())
        };
        let s = Store::open(&d).unwrap();
        assert_eq!(key.len(), 32);
        assert_eq!(s.relay_key(), key, "created once");
        assert!(s.relay_registered());
        assert_eq!(s.ticket("dev1"), hmac(&key, &format!("ticket:{pc}:dev1")));
        // RFC 4231 test case 2
        assert_eq!(
            hex(&hmac(b"Jefe", "what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn default_config() {
        let s = Store::open(&tmp("defaults")).unwrap();
        let c = s.config();
        assert!(c.autostart && c.allow_files && c.allow_clip && !c.anywhere);
        assert!(c.files_dir.is_empty());
        assert!(s.files_dir().ends_with(std::path::Path::new("Downloads").join("Secpar")));
    }
}

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
