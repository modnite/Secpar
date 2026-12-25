//! Choosing a relay: Secpar's own, or a community relay near both ends.
//!
//! Every candidate gets a STUN Binding request (relays answer them without credentials) and the
//! round trip decides. A community relay is used when it answers and is about as close as
//! Secpar's own; Secpar's relay is the fallback, so a slow volunteer never makes a stream worse.
//! That is only this end's half of the way: a running stream compares whole round trips and moves.

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// How much slower than Secpar's relay a community relay may be and still be picked.
pub const SLACK: Duration = Duration::from_millis(5);

/// The index to use, from each candidate's kind and round trip (None: no answer).
/// The nearest community relay within [`SLACK`] of Secpar's, else Secpar's, else any that answered.
pub fn choose(candidates: &[(bool, Option<Duration>)]) -> Option<usize> {
    let best = |community: bool| {
        candidates
            .iter()
            .enumerate()
            .filter(|(_, (c, rtt))| *c == community && rtt.is_some())
            .min_by_key(|(_, (_, rtt))| *rtt)
            .map(|(i, (_, rtt))| (i, rtt.unwrap()))
    };
    match (best(true), best(false)) {
        (Some((c, crtt)), Some((_, srtt))) if crtt <= srtt + SLACK => Some(c),
        (_, Some((s, _))) => Some(s),
        (Some((c, _)), None) => Some(c),
        (None, None) => {
            // Nothing answered (UDP may be blocked): Secpar's, which also speaks TLS.
            candidates.iter().position(|(c, _)| !c)
        }
    }
}

/// Round trips to each address, measured with STUN Binding requests over `wait` at most.
/// Blocking; call off async worker threads.
pub fn ping(addrs: &[SocketAddr], wait: Duration) -> Vec<Option<Duration>> {
    let mut out = vec![None; addrs.len()];
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return out };
    let mut sent: Vec<([u8; 12], usize, Instant)> = Vec::new();
    let start = Instant::now();
    let mut next_round = Duration::ZERO;
    let mut buf = [0u8; 512];
    while start.elapsed() < wait {
        if start.elapsed() >= next_round {
            // Up to three rounds, for lost packets.
            for (i, a) in addrs.iter().enumerate() {
                if out[i].is_none() && a.is_ipv4() {
                    let txid: [u8; 12] = crate::random();
                    if sock.send_to(&crate::stun::request(&txid), a).is_ok() {
                        sent.push((txid, i, Instant::now()));
                    }
                }
            }
            next_round += wait / 3;
        }
        if out.iter().all(Option::is_some) {
            break;
        }
        let left = (start + next_round.min(wait)).saturating_duration_since(Instant::now()).max(Duration::from_millis(5));
        let _ = sock.set_read_timeout(Some(left));
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        for (txid, i, at) in &sent {
            if addrs[*i] == from && out[*i].is_none() && crate::stun::parse(&buf[..n], txid).is_some() {
                out[*i] = Some(at.elapsed());
            }
        }
    }
    out
}

/// [`ping`] then [`choose`]: `candidates` are (address, community?).
pub fn pick(candidates: &[(SocketAddr, bool)], wait: Duration) -> Option<usize> {
    if candidates.len() <= 1 {
        return (!candidates.is_empty()).then_some(0);
    }
    pick_timed(candidates, wait).0
}

/// [`pick`], with each candidate's round trip.
pub fn pick_timed(candidates: &[(SocketAddr, bool)], wait: Duration) -> (Option<usize>, Vec<Option<Duration>>) {
    let addrs: Vec<SocketAddr> = candidates.iter().map(|c| c.0).collect();
    let rtts = ping(&addrs, wait);
    (choose(&candidates.iter().zip(&rtts).map(|((_, c), r)| (*c, *r)).collect::<Vec<_>>()), rtts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Option<Duration> {
        Some(Duration::from_millis(n))
    }

    #[test]
    fn a_close_community_relay_wins_and_a_far_one_loses() {
        assert_eq!(choose(&[(false, ms(30)), (true, ms(12)), (true, ms(40))]), Some(1));
        assert_eq!(choose(&[(false, ms(30)), (true, ms(35))]), Some(1), "within the slack");
        assert_eq!(choose(&[(false, ms(30)), (true, ms(36))]), Some(0));
        assert_eq!(choose(&[(false, ms(30)), (true, ms(80))]), Some(0));
        assert_eq!(choose(&[(false, None), (true, ms(120))]), Some(1));
        assert_eq!(choose(&[(true, None), (false, None)]), Some(1));
        assert_eq!(choose(&[(true, None)]), None);
        assert_eq!(choose(&[]), None);
    }

    #[test]
    fn ping_measures_relays_that_answer() {
        let mut cfg = crate::relay_server::Config::new(std::net::Ipv4Addr::LOCALHOST, b"k".to_vec());
        cfg.listen = "127.0.0.1:0".parse().unwrap();
        cfg.ports = (0, 0);
        let relay = crate::relay_server::Relay::start(cfg).unwrap();
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let r = ping(&[relay.addr, silent.local_addr().unwrap()], Duration::from_millis(300));
        assert!(r[0].is_some_and(|d| d < Duration::from_millis(300)));
        assert!(r[1].is_none());
        assert_eq!(pick(&[(silent.local_addr().unwrap(), false), (relay.addr, true)], Duration::from_millis(300)), Some(1));
    }
}
