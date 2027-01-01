use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::rand::{SecureRandom, SystemRandom};
use secpar_host_core::PairingStore;
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    time::Instant,
};

#[cfg(test)]
use std::time::Duration;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    SystemRandom::new().fill(&mut b).expect("OS random source");
    b
}
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn hash(token: &str) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, token.as_bytes()).as_ref())
}

/// A new PC id, in the form the Windows host uses. Existing stores keep the id they have.
fn uuid4() -> String {
    let mut b = random::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

pub fn private_directory(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let meta = std::fs::symlink_metadata(dir)?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(io::Error::other("Unsafe Secpar data directory"));
        }
        #[cfg(target_os = "linux")]
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::other("Secpar directory belongs to another user"));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(dir)?;
    Ok(())
}
pub(crate) fn read_private(path: &Path) -> io::Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 1024 * 1024 {
        return Err(io::Error::other("Invalid Secpar state file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "Secpar state file permissions must be 0600",
            ));
        }
    }
    std::fs::read(path)
}
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("No parent directory"))?;
    private_directory(directory)?;
    let temporary = directory.join(format!(".secpar-{}.tmp", hex(&random::<12>())));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(windows)]
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        std::fs::rename(&temporary, path)?;
        #[cfg(unix)]
        std::fs::File::open(directory)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

/// The engine's encoder and how it trades speed for quality.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderChoice {
    pub backend: String,
    pub preset: String,
}
impl Default for EncoderChoice {
    fn default() -> Self {
        Self { backend: "auto".into(), preset: "fast".into() }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub autostart: bool,
    pub encoder: EncoderChoice,
    pub display: String,
    pub max_quality: String,
    pub allow_files: bool,
    /// Your own devices may make folders, rename, move and delete here (never friends).
    pub allow_file_edits: bool,
    pub allow_clip: bool,
    /// Friends may connect (they still need approval unless set to connect at any time).
    pub friends: bool,
    pub anywhere: bool,
    /// Devices may connect straight to this computer from outside its network, and it introduces
    /// them to each other (secpar_host_core::outside).
    pub direct_connections: bool,
    pub files_dir: String,
    /// Other devices and friends see a still of this screen. Off keeps the screen private.
    pub previews: bool,
    /// The desktop paints its pointer into the picture. Off (the default) sends it apart and the
    /// connecting device draws it, the host's shape or its own arrow. A new name: before 4.3.3 the
    /// setting was `pointer_in_picture` and on by default, so every saved config had it on.
    pub cursor_in_video: bool,
    /// Connected devices may send their microphone here, where apps see it as "Secpar Microphone".
    /// Off until the owner turns it on; friends also need the owner's per-friend permission.
    pub allow_mic: bool,
    /// Your own devices may send their camera here, through a v4l2loopback device. Off until the
    /// owner turns it on. Friends never can (the account service has no camera permission yet).
    pub allow_cam: bool,
    /// "Relay for others": lend spare upload to the community relay network. Off by default.
    pub relay_for_others: bool,
    /// Its upload limit in Mbps and monthly limit in GB (0: none).
    pub relay_upload_mbps: u32,
    pub relay_monthly_gb: u32,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            autostart: false,
            encoder: EncoderChoice::default(),
            display: String::new(),
            max_quality: "auto".into(),
            allow_files: true,
            allow_file_edits: true,
            allow_clip: true,
            friends: true,
            anywhere: false,
            direct_connections: true,
            files_dir: String::new(),
            previews: true,
            cursor_in_video: false,
            allow_mic: false,
            allow_cam: false,
            relay_for_others: false,
            relay_upload_mbps: 10,
            relay_monthly_gb: 100,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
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
#[derive(Clone, Serialize, Deserialize)]
struct Data {
    id: String,
    devices: Vec<Device>,
    config: Config,
    master: String,
    #[serde(default)]
    clipboard_ready: bool,
    #[serde(default)]
    portal_restore: Option<String>,
    /// Further screens picked in the sharing dialog, each with its own restore token.
    #[serde(default)]
    portal_screens: Vec<SavedScreen>,
    /// The rendezvous Worker accepted `master` as this PC's relay key (trust on first use);
    /// later connections leave out `register`.
    #[serde(default)]
    relay_registered: bool,
    /// Until when (Unix seconds) the first device on the same network is trusted without
    /// asking. Set once, when this computer is set up; 0 once a device is trusted.
    #[serde(default)]
    nearby_until: u64,
}
#[derive(Clone, Serialize, Deserialize)]
struct SavedScreen {
    id: String,
    name: String,
    token: Option<String>,
}
pub struct Store {
    path: PathBuf,
    data: Data,
    codes: secpar_host_core::pairing_codes::PairingCodes,
    account_owner: Option<String>,
    trust_epoch: Option<u64>,
}
impl Store {
    pub fn open(dir: &Path) -> io::Result<Self> {
        private_directory(dir)?;
        let path = dir.join("owner-devices.json");
        let mut data: Data = match read_private(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Data {
                id: uuid4(),
                devices: vec![],
                config: Config::default(),
                master: URL_SAFE_NO_PAD.encode(random::<32>()),
                clipboard_ready: true,
                portal_restore: None,
                portal_screens: Vec::new(),
                relay_registered: false,
                nearby_until: unix_now() + secpar_host_core::NEARBY_WINDOW.as_secs(),
            },
            Err(e) => return Err(e),
        };
        // Older Linux builds rejected clipboard sharing altogether. Enable the
        // newly supported feature once; subsequent explicit choices persist.
        if !data.clipboard_ready { data.config.allow_clip=true;data.clipboard_ready=true; }
        let mut s = Self {
            path,
            data,
            codes: Default::default(), account_owner: None, trust_epoch: None,
        };
        // Repeated pairings from before this version fold into one record.
        s.fold_duplicates();
        s.save()?;
        Ok(s)
    }
    fn save(&self) -> io::Result<()> {
        write_private(&self.path, &serde_json::to_vec(&self.data)?)
    }
    pub fn id(&self) -> &str {
        &self.data.id
    }
    pub fn devices(&self) -> Vec<Device> {
        self.data
            .devices
            .iter()
            .filter(|d| !d.revoked)
            .cloned()
            .collect()
    }
    pub fn config(&self) -> Config {
        self.data.config.clone()
    }
    pub fn set_config(&mut self, config: Config) -> io::Result<()> {
        if config.anywhere {
            return Err(io::Error::other(
                "This Linux host does not open router ports yet",
            ));
        }
        let old = self.data.config.clone();
        self.data.config = config;
        if let Err(e) = self.save() {
            self.data.config = old;
            return Err(e);
        }
        Ok(())
    }
    pub fn portal_token(&self) -> Option<String> {
        self.data.portal_restore.clone()
    }
    pub fn set_portal_token(&mut self, token: Option<String>) -> io::Result<()> {
        self.data.portal_restore = token;
        self.save()
    }
    /// The extra screens: (id, name).
    pub fn screens(&self) -> Vec<(String, String)> {
        self.data.portal_screens.iter().map(|s| (s.id.clone(), s.name.clone())).collect()
    }
    pub fn screen_token(&self, id: &str) -> Option<String> {
        self.data.portal_screens.iter().find(|s| s.id == id).and_then(|s| s.token.clone())
    }
    /// Keeps the dialog's answer for screen `id`, or as a new screen when `id` is None. Returns its id.
    pub fn save_screen(&mut self, id: Option<&str>, token: Option<String>, (w, h): (u32, u32)) -> io::Result<String> {
        let id = match id.and_then(|id| self.data.portal_screens.iter_mut().find(|s| s.id == id)) {
            Some(screen) => {
                screen.token = token;
                screen.id.clone()
            }
            None => {
                let n = (2..).find(|n| !self.data.portal_screens.iter().any(|s| s.id == format!("screen-{n}"))).unwrap_or(2);
                let screen = SavedScreen { id: format!("screen-{n}"), name: format!("Screen {n} ({w}×{h})"), token };
                self.data.portal_screens.push(screen);
                format!("screen-{n}")
            }
        };
        self.save()?;
        Ok(id)
    }
    fn take_at(&mut self, otp: &str, now: Instant) -> bool { self.codes.take(otp,now) }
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
    /// One record per device: a device that pairs again under the same name
    /// and owner replaces its older records, as on the Windows host.
    fn fold_duplicates(&mut self) {
        let devices = &mut self.data.devices;
        for newest in (0..devices.len()).rev() {
            if devices[newest].revoked { continue; }
            let (name, owner) = (devices[newest].name.to_lowercase(), devices[newest].account_owner.clone());
            for older in 0..newest {
                if !devices[older].revoked && devices[older].account_owner == owner && devices[older].name.to_lowercase() == name {
                    devices[older].revoked = true;
                }
            }
        }
    }
    fn add_device_owned(&mut self, name: &str, owner: Option<(String,String)>) -> io::Result<(String,String)> {
        let (owner, pairing) = match owner { Some((o, p)) => (Some(o), Some(p)), None => (None, None) };
        if self.data.devices.len() >= 128 { return Err(io::Error::other("Device limit reached")); }
        let id = hex(&random::<8>());
        let token = URL_SAFE_NO_PAD.encode(random::<32>());
        self.data.devices.push(Device { id:id.clone(), name:name.chars().take(40).collect(), token_sha256:hash(&token), revoked:false, trust_epoch: if owner.is_some() { self.trust_epoch } else { None }, account_owner:owner, pairing });
        self.fold_duplicates();
        if let Err(e) = self.save() { self.data.devices.pop(); return Err(e); }
        Ok((id,token))
    }

}
impl PairingStore for Store {
    fn take_otp(&mut self, otp: &str) -> bool {
        self.take_at(otp, Instant::now())
    }
    fn add_device(&mut self, name: &str) -> io::Result<(String,String)> { self.add_device_owned(name,None) }
    fn nearby_open(&self) -> bool {
        unix_now() < self.data.nearby_until && self.devices().is_empty()
    }
    fn close_nearby(&mut self) {
        self.data.nearby_until = 0;
        let _ = self.save();
    }
    fn pair_device(&mut self, otp: &str, name: &str) -> Result<(String,String), &'static str> {
        let origin = self.codes.consume(otp, Instant::now()).ok_or("bad_otp")?;
        let (owner, request) = origin;
        if self.account_owner.as_deref() != Some(&owner) { return Err("bad_otp"); }
        let owner = Some((owner, request));
        self.add_device_owned(name,owner).map_err(|_| "internal")
    }
    fn has(&self, device: &str) -> bool {
        self.data.devices.iter().any(|d| d.id == device && !d.revoked && (d.account_owner.is_none() || d.account_owner == self.account_owner))
    }
    fn auth(&self, token: &str) -> Result<String, &'static str> {
        let h = hash(token);
        match self.data.devices.iter().find(|d| d.token_sha256 == h) {
            Some(d) if d.revoked || (d.account_owner.is_some() && d.account_owner != self.account_owner) => Err("revoked"),
            Some(d) => Ok(d.id.clone()),
            None => Err("unauthorized"),
        }
    }
    fn revoke(&mut self, id: &str) -> io::Result<()> {
        let old = self.data.clone();
        self.data
            .devices
            .iter_mut()
            .filter(|d| d.id == id)
            .for_each(|d| d.revoked = true);
        if let Err(e) = self.save() {
            self.data = old;
            return Err(e);
        }
        Ok(())
    }
    fn ticket(&self, id: &str) -> [u8; 32] {
        let key = URL_SAFE_NO_PAD
            .decode(&self.data.master)
            .expect("valid master key");
        // `master` is the docs/remote-protocol.md relayKey.
        secpar_network::relay_auth::device_ticket(&key, self.id(), id)
    }
    fn adopt_name(&mut self, device: &str, name: &str) { Store::adopt_name(self, device, name) }
}
impl secpar_host_core::rendezvous::RelaySource for Store {
    fn pc_id(&self) -> String {
        self.data.id.clone()
    }
    fn relay_key(&self) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(&self.data.master).expect("valid master key")
    }
    fn relay_registered(&self) -> bool {
        self.data.relay_registered
    }
    fn set_relay_registered(&mut self) -> io::Result<()> {
        if self.data.relay_registered {
            return Ok(());
        }
        self.data.relay_registered = true;
        if let Err(e) = self.save() {
            self.data.relay_registered = false;
            return Err(e);
        }
        Ok(())
    }
    fn revoked(&self) -> Vec<String> {
        self.data.devices.iter().filter(|d| d.revoked).map(|d| d.id.clone()).collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use secpar_host_core::rendezvous::RelaySource;
    #[test]
    fn relay_key_is_the_private_master_key_and_registration_persists() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let (pc, key) = (RelaySource::pc_id(&s), s.relay_key());
        assert_eq!((pc.len(), pc.matches('-').count(), key.len()), (36, 4, 32));
        assert!(!RelaySource::relay_registered(&s));
        let (id, _) = s.add_device("Phone").unwrap();
        assert!(RelaySource::revoked(&s).is_empty());
        s.revoke(&id).unwrap();
        s.set_relay_registered().unwrap();
        drop(s);
        let s = Store::open(dir.path()).unwrap();
        assert_eq!((RelaySource::pc_id(&s), s.relay_key()), (pc, key), "created once");
        assert!(RelaySource::relay_registered(&s));
        assert_eq!(RelaySource::revoked(&s), vec![id]);
    }
    #[test]
    fn a_new_computer_trusts_one_nearby_device_and_an_old_one_none() {
        use secpar_host_core::PairingStore;
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        assert!(s.nearby_open(), "just set up");
        s.add_device("Phone").unwrap();
        assert!(!s.nearby_open(), "someone is already trusted");
        s.close_nearby();
        drop(s);
        assert!(!Store::open(dir.path()).unwrap().nearby_open());
        // A store from before this version has no window at all.
        let old = tempfile::tempdir().unwrap();
        drop(Store::open(old.path()).unwrap());
        let file = old.path().join("owner-devices.json");
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("nearby_until");
        write_private(&file, &serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(!Store::open(old.path()).unwrap().nearby_open());
    }
    #[test]
    fn clipboard_support_migration_runs_once_and_preserves_later_opt_out() {
        let directory=tempfile::tempdir().unwrap();
        let mut store=Store::open(directory.path()).unwrap();
        let (id,token)=store.add_device("Existing device").unwrap();
        store.data.clipboard_ready=false;store.data.config.allow_clip=false;store.save().unwrap();drop(store);
        let mut store=Store::open(directory.path()).unwrap();
        assert!(store.config().allow_clip);assert_eq!(store.auth(&token),Ok(id.clone()));
        let mut config=store.config();config.allow_clip=false;store.set_config(config).unwrap();drop(store);
        let store=Store::open(directory.path()).unwrap();assert!(!store.config().allow_clip);assert_eq!(store.auth(&token),Ok(id));
    }
    #[test]
    fn worker_ticket_upgrade_preserves_existing_device_authentication() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let (id, token) = store.add_device("Existing device").unwrap();
        // Existing schema has no migration/version field. Reopen its unchanged
        // private state using a deterministic key/PC so the Worker vector applies.
        store.data.id = "pc1".into();
        store.data.master = URL_SAFE_NO_PAD.encode([7; 32]);
        store.save().unwrap();
        drop(store);
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.auth(&token), Ok(id.clone()));
        assert_eq!(URL_SAFE_NO_PAD.encode(store.ticket("dev1")),
            "Apu-dBssItiqztSY2R7lwB90YggnWttqG85Fei6VQzs");
        assert_eq!(store.ticket(&id), secpar_network::relay_auth::device_ticket(&[7; 32], "pc1", &id));
    }
    #[test]
    fn account_pairing_is_private_per_device_and_revoked_when_unlinked() {
        let dir=tempfile::tempdir().unwrap(); let mut store=Store::open(dir.path()).unwrap();
        store.set_account_owner(Some("alice".into()));
        let code=store.owner_otp("00000000-0000-4000-8000-000000000001","alice").unwrap();
        assert!(store.owner_otp("00000000-0000-4000-8000-000000000002","bob").is_err());
        let (id,token)=store.pair_device(&code,"Laptop").unwrap();
        assert!(store.pair_device(&code,"Replay").is_err());
        let (_,unowned_token)=store.add_device("Unowned").unwrap();
        assert!(store.auth(&token).is_ok());
        assert_eq!(store.set_account_owner(None),vec![id.clone()]);
        assert_eq!(store.auth(&token),Err("revoked")); assert!(store.auth(&unowned_token).is_ok());
        store.revoke(&id).unwrap(); drop(store);
        let mut restored=Store::open(dir.path()).unwrap(); restored.set_account_owner(Some("alice".into()));
        assert_eq!(restored.auth(&token),Err("revoked")); assert!(restored.auth(&unowned_token).is_ok());
    }
    #[test]
    fn the_generic_desktop_name_gives_way_to_the_real_one_but_an_owner_rename_stays() {
        let dir=tempfile::tempdir().unwrap(); let mut store=Store::open(dir.path()).unwrap();
        let (mac,_)=store.add_device("Secpar Desktop").unwrap();
        let (pc,_)=store.add_device("Desk").unwrap();
        PairingStore::adopt_name(&mut store,&mac,"Mac mini"); PairingStore::adopt_name(&mut store,&pc,"Other");
        let names: Vec<String>=store.devices().into_iter().map(|d| d.name).collect();
        assert_eq!(names,vec!["Mac mini".to_string(),"Desk".to_string()]);
        assert_eq!(store.account_device(&mac),None);
    }
    #[test]
    fn a_device_removed_from_the_account_is_forgotten_by_pairing_or_old_name() {
        let dir=tempfile::tempdir().unwrap(); let mut store=Store::open(dir.path()).unwrap();
        store.set_account_owner(Some("alice".into()));
        let first="00000000-0000-4000-8000-00000000000a".to_string();
        let code=store.owner_otp(&first,"alice").unwrap();
        let (sold,sold_token)=store.pair_device(&code,"Sold laptop").unwrap();
        let code=store.owner_otp("00000000-0000-4000-8000-00000000000b","alice").unwrap();
        let (_,phone_token)=store.pair_device(&code,"Phone").unwrap();
        let (_,unowned_token)=store.add_device("Sold laptop").unwrap();
        assert!(store.forget_removed(&[],&[]).is_empty());
        assert_eq!(store.forget_removed(&[first.clone()],&[]),vec![sold.clone()]);
        assert_eq!(store.auth(&sold_token),Err("revoked"));
        assert!(store.auth(&phone_token).is_ok()); assert!(store.auth(&unowned_token).is_ok());
        assert!(store.forget_removed(&[first],&[]).is_empty());
        // A name only reaches account devices paired before pairing ids were kept.
        assert!(store.forget_removed(&[],&["phone".into()]).is_empty());
        store.data.devices.iter_mut().filter(|d| d.name=="Phone").for_each(|d| d.pairing=None);
        assert_eq!(store.forget_removed(&[],&["phone".into()]).len(),1);
        assert_eq!(store.auth(&phone_token),Err("revoked")); assert!(store.auth(&unowned_token).is_ok());
    }
    #[test]
    fn a_raised_trust_epoch_revokes_account_devices_paired_before_it() {
        let dir=tempfile::tempdir().unwrap(); let mut store=Store::open(dir.path()).unwrap();
        store.set_account_owner(Some("alice".into()));
        // Paired before this host heard any epoch: it takes the first one it hears.
        let code=store.owner_otp("00000000-0000-4000-8000-000000000001","alice").unwrap();
        let (old,old_token)=store.pair_device(&code,"Old laptop").unwrap();
        let (_,unowned_token)=store.add_device("Unowned").unwrap();
        assert!(store.set_trust_epoch(3).is_empty());
        let code=store.owner_otp("00000000-0000-4000-8000-000000000002","alice").unwrap();
        let (_,same_token)=store.pair_device(&code,"Phone").unwrap();
        assert!(store.set_trust_epoch(3).is_empty());
        // A password reset raised it: every device paired through the account before now goes.
        let gone=store.set_trust_epoch(4);
        assert_eq!(gone.len(),2); assert!(gone.contains(&old));
        assert_eq!(store.auth(&old_token),Err("revoked")); assert_eq!(store.auth(&same_token),Err("revoked"));
        assert!(store.auth(&unowned_token).is_ok());
        let code=store.owner_otp("00000000-0000-4000-8000-000000000003","alice").unwrap();
        let (_,fresh)=store.pair_device(&code,"Phone").unwrap();
        assert!(store.set_trust_epoch(4).is_empty()); assert!(store.auth(&fresh).is_ok());
        drop(store);
        let mut restored=Store::open(dir.path()).unwrap(); restored.set_account_owner(Some("alice".into()));
        assert_eq!(restored.auth(&old_token),Err("revoked")); assert!(restored.auth(&fresh).is_ok());
    }
    #[test]
    fn owner_credentials_survive_restart_without_plaintext_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let (id, token) = s.add_device("Test").unwrap();
        let pc = s.id().to_string();
        let ticket = s.ticket(&id);
        drop(s);
        let mut s = Store::open(dir.path()).unwrap();
        assert_eq!(s.id(), pc);
        assert_eq!(s.auth(&token), Ok(id.clone()));
        assert_eq!(s.ticket(&id), ticket);
        assert!(
            !String::from_utf8(std::fs::read(dir.path().join("owner-devices.json")).unwrap())
                .unwrap()
                .contains(&token)
        );
        s.revoke(&id).unwrap();
        assert_eq!(s.auth(&token), Err("revoked"));
    }
    #[test]
    fn otp_is_single_use_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        let now = Instant::now();
        s.set_account_owner(Some("alice".into()));
        let otp = s.codes.owner("00000000-0000-4000-8000-000000000001", "alice", now).unwrap();
        assert!(!s.take_at("wrong", now));
        assert!(s.take_at(&otp, now));
        assert!(!s.take_at(&otp, now));
        let otp = s.codes.owner("00000000-0000-4000-8000-000000000002", "alice", now).unwrap();
        assert!(!s.take_at(&otp, now + Duration::from_secs(121)));
    }
    #[cfg(unix)]
    #[test]
    fn secrets_are_private_and_symlinks_rejected() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::open(dir.path()).unwrap();
        s.add_device("Test").unwrap();
        assert_eq!(
            std::fs::metadata(dir.path().join("owner-devices.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let target = dir.path().join("other");
        symlink(dir.path().join("owner-devices.json"), &target).unwrap();
        assert!(read_private(&target).is_err());
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
