use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tokio_rustls::rustls::{self, pki_types::{CertificateDer, PrivateKeyDer}};

/// What makes this server this server. Whoever has it can be it, so it stays in the closed folder
/// and in backups.
#[derive(Clone, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub on: bool,
    pub signups: bool,
    /// When the owner last saved a backup, in Unix seconds.
    #[serde(default)]
    pub backed_up: u64,
    /// Proves to the meeting point that the name is ours.
    meeting: String,
    certificate: String,
    key: String,
    /// Signs friends' permissions.
    pub signing: serde_json::Value,
}

const FILE: &str = "server.json";

impl Saved {
    pub fn new(name: &str) -> Result<Self, String> {
        let no = |_| "Could not make a key.".to_string();
        let pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(|_| no(()))?;
        let certificate = rcgen::CertificateParams::new(vec![format!("{name}{}", secpar_network::server::HOME)])
            .and_then(|p| p.self_signed(&pair)).map_err(|_| no(()))?;
        let mut meeting = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut meeting).map_err(|_| no(()))?;
        Ok(Self {
            name: name.into(), on: true, signups: true, backed_up: 0,
            meeting: B64.encode(meeting), certificate: B64.encode(certificate.der()), key: B64.encode(pair.serialize_der()),
            signing: signing_key().ok_or_else(|| no(()))?,
        })
    }
    pub fn load(dir: &Path) -> Option<Self> {
        let saved: Self = serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).ok()?;
        saved.whole().then_some(saved)
    }
    /// Everything in it can be used.
    pub fn whole(&self) -> bool {
        secpar_network::server::home_name_ok(&self.name) && self.meeting_key().len() == 32 && self.tls().is_some() && self.signing["d"].is_string()
    }
    pub fn store(&self, dir: &Path) -> bool {
        closed_folder(dir);
        let temp = dir.join("server.tmp");
        let Ok(bytes) = serde_json::to_vec(self) else { return false };
        write_closed(&temp, &bytes) && std::fs::rename(&temp, dir.join(FILE)).is_ok()
    }
    pub fn remove(dir: &Path) {
        let _ = std::fs::remove_file(dir.join(FILE));
    }
    pub fn meeting_key(&self) -> Vec<u8> {
        B64.decode(&self.meeting).unwrap_or_default()
    }
    pub fn register(&self) -> &str {
        &self.meeting
    }
    fn der(&self) -> Vec<u8> {
        B64.decode(&self.certificate).unwrap_or_default()
    }
    pub fn fingerprint(&self) -> String {
        secpar_home::hex(ring::digest::digest(&ring::digest::SHA256, &self.der()).as_ref())
    }
    pub fn tls(&self) -> Option<Arc<rustls::ServerConfig>> {
        let key = PrivateKeyDer::try_from(B64.decode(&self.key).ok()?).ok()?;
        rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions().ok()?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(self.der())], key)
            .ok()
            .map(Arc::new)
    }
}

pub fn closed_folder(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(unix)]
    let _ = std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
}

/// Only this account may read it. On Windows the folder sees to that.
fn write_closed(path: &Path, bytes: &[u8]) -> bool {
    use std::io::Write;
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    open.open(path).and_then(|mut f| f.write_all(bytes).and_then(|_| f.sync_all())).is_ok()
}

/// A P-256 key as the account service takes it.
fn signing_key() -> Option<serde_json::Value> {
    use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
    let rng = ring::rand::SystemRandom::new();
    let whole = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).ok()?;
    let whole = whole.as_ref();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, whole, &rng).ok()?;
    let public = pair.public_key().as_ref();
    // ring writes every key the same way: the number itself is an octet string of 32 bytes.
    let at = whole.windows(2).position(|w| w == [0x04, 0x20])? + 2;
    let d = whole.get(at..at + 32)?;
    // The public half made from it must be the same one.
    EcdsaKeyPair::from_private_key_and_public_key(&ECDSA_P256_SHA256_FIXED_SIGNING, d, public, &rng).ok()?;
    Some(serde_json::json!({"kty": "EC", "crv": "P-256", "alg": "ES256", "d": B64.encode(d), "x": B64.encode(&public[1..33]), "y": B64.encode(&public[33..65])}))
}
