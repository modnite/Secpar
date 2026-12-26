//! A stream's own IPv6 socket, for two ends that have no direct path over IPv4 (carriers that put
//! many customers behind one address). It opens beside the IPv4 one and only once it is needed, so
//! nothing changes for a stream that connects without it.

use crate::marks::{Class, Marks};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, UdpSocket};

/// Any address out there: the system shows which of its own it would send from. Nothing is sent.
const TOWARD: Ipv6Addr = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);

/// An address the other end can reach and may be told: a public one, not of a tunnel, and not made
/// from the network card's number, which stays the same everywhere.
pub fn may_tell(ip: &Ipv6Addr) -> bool {
    let s = ip.segments();
    let tunnel = s[0] == 0x2002 || (s[0] == 0x2001 && s[1] == 0);
    let from_card = s[5] & 0xff == 0xff && s[6] >> 8 == 0xfe;
    s[0] & 0xe000 == 0x2000 && !tunnel && !from_card
}

/// The system's daily address where it has one: Linux only prefers it when asked.
fn prefer_temporary(sock: &UdpSocket) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn setsockopt(fd: i32, level: i32, name: i32, value: *const std::ffi::c_void, len: u32) -> i32;
        }
        let tmp: i32 = 1; // IPV6_PREFER_SRC_TMP
        // SAFETY: the value outlives the call and its size is given. A refusal changes nothing.
        unsafe { setsockopt(sock.as_raw_fd(), 41, 72, &tmp as *const i32 as *const _, 4) };
    }
    let _ = sock;
}

/// The IPv6 address this computer uses toward the internet. None: it has none that may be told.
pub fn own_address() -> Option<Ipv6Addr> {
    let sock = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).ok()?;
    prefer_temporary(&sock);
    sock.connect((TOWARD, 53)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V6(ip) if may_tell(&ip) => Some(ip),
        _ => None,
    }
}

pub struct Six {
    pub sock: UdpSocket,
    /// What to tell the other end.
    pub at: SocketAddr,
    pub marks: Marks,
}

impl Six {
    /// A socket on [`own_address`]. On the address itself: the system changes to a new one every
    /// day, and a stream must not change with it.
    pub fn open(highest: Class) -> Option<Six> {
        Six::on(own_address()?, highest)
    }

    pub fn on(ip: Ipv6Addr, highest: Class) -> Option<Six> {
        let sock = UdpSocket::bind((ip, 0)).ok()?;
        crate::big_receive_buffer(&sock);
        let at = sock.local_addr().ok()?;
        Some(Six { sock, at, marks: Marks::new(highest) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_public_address_that_says_nothing_about_the_machine_is_told() {
        let ok = |s: &str| may_tell(&s.parse().unwrap());
        assert!(ok("2a02:1234:5678:1:89ab:cdef:123:4567"));
        assert!(!ok("2a02:1234:5678:1:211:22ff:fe33:4455"), "made from the card's number");
        assert!(!ok("fe80::1"));
        assert!(!ok("fd00::1"));
        assert!(!ok("::1"));
        assert!(!ok("2002:c000:204::1"), "6to4");
        assert!(!ok("2001:0:53aa:64c:0:7fff:5caa:1"), "Teredo");
    }
}
