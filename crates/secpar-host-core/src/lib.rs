//! Platform-neutral control/pairing engine shared by every Secpar desktop host.
pub mod agent;
pub mod account;
pub mod account_link;
pub mod audio;
pub mod bitrate;
pub mod broken;
pub mod files;
pub mod fs_edit;
pub mod guest_grant;
pub mod guest_policy;
pub mod home;
pub mod known;
pub mod lanes;
pub mod limits;
pub mod media;
pub mod cam;
pub mod care;
pub mod community_relay;
pub mod mic;
pub mod outside;
pub mod pad;
pub mod pairing_codes;
pub mod parking;
pub mod pen;
pub mod uplink;
pub mod proto;
pub mod relay;
pub mod rendezvous;
pub use secpar_cam264::ScreenEncoder;
pub mod speed;
pub mod start_rate;
pub mod sound;
pub mod spread;
pub mod turns;
pub mod two_pass;
pub mod word;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Display {
    pub id: String,
    pub name: String,
    pub primary: bool,
    #[serde(skip)]
    pub rect: [i32; 4],
}

/// The platform owns persistence/encryption of its host TLS identity.
pub trait IdentitySource: Send + Sync {
    fn certificate(&self) -> &[u8];
    fn private_key(&self) -> &[u8];
}

/// Owner-device credentials only. Guest admission never calls add_device.
pub trait PairingStore: Send {
    fn take_otp(&mut self, otp: &str) -> bool;
    fn add_device(&mut self, name: &str) -> std::io::Result<(String, String)>;
    /// Authorization and device creation run under one store lock, so concurrent
    /// pairings cannot exchange the account context of their one-use codes.
    fn pair_device(&mut self, otp: &str, name: &str) -> Result<(String, String), &'static str> {
        if !self.take_otp(otp) { return Err("bad_otp"); }
        self.add_device(name).map_err(|_| "internal")
    }
    fn auth(&self, token: &str) -> Result<String, &'static str>;
    fn revoke(&mut self, device: &str) -> std::io::Result<()>;
    fn ticket(&self, device: &str) -> [u8; 32];
    /// Whether this device is paired now.
    fn has(&self, device: &str) -> bool;
    /// A paired device says its name when it connects. Stores replace only the generic name older
    /// Mac and Linux apps sent ("Secpar Desktop"), never a name the owner chose.
    fn adopt_name(&mut self, _device: &str, _name: &str) {}
    /// The first device on the same network is trusted without asking while this is true: the
    /// minutes after the host was set up, until a device is trusted. Stores that predate it say no.
    fn nearby_open(&self) -> bool {
        false
    }
    /// A device was trusted: the window closes for good.
    fn close_nearby(&mut self) {}
}
/// How long after a host is set up the first device on its network is trusted without asking.
pub const NEARBY_WINDOW: std::time::Duration = std::time::Duration::from_secs(600);
/// The name older desktop apps sent when they could not read the computer's own name.
pub const GENERIC_DEVICE_NAME: &str = "Secpar Desktop";
