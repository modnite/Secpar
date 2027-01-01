//! Platform-independent STUN discovery and TURN relay, shared by hosts and clients.
pub mod public;
pub mod iface;
#[cfg(feature = "mdns")]
pub mod lan;
pub mod server;
pub mod six;
pub mod lan_access;
pub mod link;
pub mod mac_wifi;
pub mod marks;
pub mod natpmp;
pub mod reach;
pub mod stun;
pub mod turn;
#[cfg(feature = "tls")]
pub mod turn_tls;
pub mod upnp;
pub mod wlan;
pub mod yielding;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(feature = "tls")]
pub mod seal;
pub mod relay_auth;
pub mod relay_pick;
pub mod relay_server;
/// Room for 4 MB of arriving packets, or as much as the system allows. The usual 64 to 200 KB
/// overflow when a key frame arrives while the reading thread waits for its turn.
pub fn big_receive_buffer(sock: &std::net::UdpSocket) {
    let _ = socket2::SockRef::from(sock).set_recv_buffer_size(4 << 20);
}
fn random<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut out = [0; N];
    ring::rand::SystemRandom::new()
        .fill(&mut out)
        .expect("OS random source");
    out
}
#[cfg(test)]
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
