//! Setup messages nobody in between can read (docs/remote-protocol.md, "Sealed connections").
//! A connection that reaches the host through somebody else (the meeting point, or another
//! computer that makes the introduction) carries TLS to the host's own certificate, which the
//! device already knows. Whoever passes it along sees the sizes and nothing else.
//!
//! The device's first message carries the first TLS bytes and the host's first answer carries its
//! own, as JSON the meeting point already lets through. Everything after that is binary.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio_rustls::rustls::{
    self,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    DigitallySignedStruct, SignatureScheme,
};

/// The capability a host lists when it understands sealed connections.
pub const CAP: &str = "seal";
/// Most bytes in one message. The meeting point forwards each message whole.
pub const CHUNK: usize = 64 << 10;
/// Room between TLS and the messages, each way.
const ROOM: usize = 256 << 10;
/// The first TLS bytes of either side: a hello, well under what the meeting point allows.
const FIRST: usize = 3600;

/// The bytes end for TLS, and the end that turns them into messages.
pub fn pipe() -> (DuplexStream, ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) {
    let (tls, messages) = tokio::io::duplex(ROOM);
    let (read, write) = tokio::io::split(messages);
    (tls, read, write)
}

/// The next bytes TLS wants sent, at most `most`. None when it is finished.
pub async fn take(from: &mut ReadHalf<DuplexStream>, most: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; most];
    match from.read(&mut bytes).await {
        Ok(n) if n > 0 => {
            bytes.truncate(n);
            Some(bytes)
        }
        _ => None,
    }
}

/// Hands arrived bytes to TLS. False when it is finished.
pub async fn give(to: &mut WriteHalf<DuplexStream>, bytes: &[u8]) -> bool {
    to.write_all(bytes).await.is_ok()
}

/// The device's first message. It is a friend's `guest` message with no grant, which older meeting
/// points accept as a first message and older hosts refuse.
pub async fn ask(from: &mut ReadHalf<DuplexStream>) -> Option<String> {
    let first = take(from, FIRST).await?;
    Some(format!(r#"{{"t":"guest","grant":"","seal":"{}"}}"#, URL_SAFE_NO_PAD.encode(first)))
}

/// The host's first message, which older meeting points take for its `welcome`.
pub async fn answer(from: &mut ReadHalf<DuplexStream>) -> Option<String> {
    let first = take(from, FIRST).await?;
    Some(format!(r#"{{"t":"welcome","seal":"{}"}}"#, URL_SAFE_NO_PAD.encode(first)))
}

/// The TLS bytes in the `seal` field of a first message.
pub fn first_bytes(seal: &str) -> Option<Vec<u8>> {
    if seal.is_empty() || seal.len() > 5000 {
        return None;
    }
    URL_SAFE_NO_PAD.decode(seal).ok()
}

/// Accepts one certificate only, by its SHA-256.
#[derive(Debug)]
pub struct Pinned {
    fingerprint: Option<[u8; 32]>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

/// What a wrong certificate is called in the TLS error.
pub const CHANGED: &str = "Host certificate changed";

/// A TLS client that accepts only the certificate with this SHA-256.
pub fn client(fingerprint: [u8; 32]) -> Arc<rustls::ClientConfig> {
    client_for(Some(fingerprint))
}

/// The same for a first meeting, when there is no certificate to compare with yet: the caller
/// keeps the one it was given and asks for it from then on.
pub fn client_for(fingerprint: Option<[u8; 32]>) -> Arc<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .expect("TLS versions")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned { fingerprint, provider }))
            .with_no_client_auth(),
    )
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, end: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        if self.fingerprint.is_some_and(|f| ring::digest::digest(&ring::digest::SHA256, end.as_ref()).as_ref() != f) {
            return Err(rustls::Error::General(CHANGED.into()));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, s: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, s, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, s: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, s, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}
