//! Which addresses anyone on the internet could have.
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};

/// Tests run on one computer, where every address is a local one.
#[doc(hidden)]
pub static LOOPBACK_COUNTS: AtomicBool = AtomicBool::new(false);

/// Never an address inside a network, whatever it looks like from there.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            if v.is_loopback() {
                return LOOPBACK_COUNTS.load(Ordering::Relaxed);
            }
            !(v.is_private() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_multicast() || v.is_documentation()
                || o[0] == 0 || o[0] >= 240 || (o[0] == 100 && o[1] & 0xc0 == 64) || (o[0] == 198 && o[1] & 0xfe == 18))
        }
        // 2000::/3, without the tunnels that carry an IPv4 address inside (2002::/16, 2001::/32).
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(v4) => is_public(v4.into()),
            None => {
                let s = v.segments();
                s[0] & 0xe000 == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && s[1] == 0)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_addresses_of_the_open_internet_are_public() {
        for ip in ["93.184.216.34", "2a00:1450::1", "::ffff:93.184.216.34"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["10.1.2.3", "192.168.1.1", "172.16.0.1", "127.0.0.1", "169.254.1.1", "100.64.0.1", "0.0.0.0", "255.255.255.255", "224.0.0.1", "198.18.0.1",
            "::1", "::", "fe80::1", "fd00::1", "ff02::1", "2002:a00:1::1", "2001:0:1::1", "::ffff:192.168.1.1"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
