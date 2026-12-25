use super::*;
use crate::turn::Turn;
use std::sync::mpsc;

fn relay(f: impl FnOnce(&mut Config)) -> Relay {
    let mut cfg = Config::new(Ipv4Addr::LOCALHOST, b"s3cret".to_vec());
    cfg.listen = "127.0.0.1:0".parse().unwrap();
    cfg.ports = (0, 0);
    cfg.allow_private = true;
    f(&mut cfg);
    Relay::start(cfg).unwrap()
}

fn user(valid_for: i64) -> String {
    format!("{}:secpar", now_unix() as i64 + valid_for)
}

/// A client socket with the TURN client on it and a thread feeding it what arrives.
fn client(r: &Relay, user: String, pass: String) -> (Arc<UdpSocket>, Arc<Turn>, mpsc::Receiver<(SocketAddrV4, Vec<u8>)>) {
    let sock = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    sock.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let turn = Arc::new(Turn::new(r.addr, user, pass));
    let (tx, rx) = mpsc::channel();
    let (s, t) = (sock.clone(), turn.clone());
    std::thread::spawn(move || {
        let mut buf = [0u8; 2048];
        for _ in 0..100 {
            if let Ok((n, _)) = s.recv_from(&mut buf) {
                if let Some(d) = t.on_packet(&buf[..n]) {
                    if tx.send(d).is_err() {
                        return;
                    }
                }
            }
        }
    });
    (sock, turn, rx)
}

/// CreatePermission sent by hand: the TURN client leaves out private peers, and tests run on loopback.
fn permit(r: &Relay, sock: &UdpSocket, user: &str, peer: SocketAddrV4) {
    let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
    probe.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    probe.send_to(&Msg::new(ALLOCATE).add(A_TRANSPORT, vec![17, 0, 0, 0]).encode(None), r.addr).unwrap();
    let mut buf = [0u8; 512];
    let (n, _) = probe.recv_from(&mut buf).unwrap();
    let nonce = Msg::decode(&buf[..n]).unwrap().get(A_NONCE).unwrap().to_vec();
    let key = md5(format!("{user}:secpar:{}", password(b"s3cret", user)).as_bytes());
    let m = Msg::new(CREATE_PERMISSION).add(A_PEER, xor_addr(peer)).add(A_USERNAME, user.as_bytes().to_vec()).add(A_REALM, b"secpar".to_vec()).add(A_NONCE, nonce);
    sock.send_to(&m.encode(Some(&key)), r.addr).unwrap();
    std::thread::sleep(Duration::from_millis(150));
}

#[test]
fn passwords_match_the_usual_shared_secret_scheme() {
    // base64(HMAC-SHA1("s3cret", "1700000000:secpar")), as coturn's use-auth-secret computes it.
    let p = password(b"s3cret", "1700000000:secpar");
    assert_eq!(p.len(), 28);
    assert!(p.ends_with('='));
    assert_eq!(base64(b"any carnal pleas"), "YW55IGNhcm5hbCBwbGVhcw==");
    assert_eq!(base64(b"any carnal pleasu"), "YW55IGNhcm5hbCBwbGVhc3U=");
    assert_eq!(base64(b"any carnal pleasur"), "YW55IGNhcm5hbCBwbGVhc3Vy");
}

#[test]
fn binding_answers_without_credentials() {
    let r = relay(|_| {});
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let txid = [7u8; 12];
    sock.send_to(&crate::stun::request(&txid), r.addr).unwrap();
    let mut buf = [0u8; 512];
    let (n, _) = sock.recv_from(&mut buf).unwrap();
    assert_eq!(crate::stun::parse(&buf[..n], &txid), match sock.local_addr().unwrap() { SocketAddr::V4(a) => Some(a), _ => None });
}

#[test]
fn a_client_allocates_and_data_flows_both_ways() {
    let r = relay(|_| {});
    let u = user(600);
    let (sock, turn, rx) = client(&r, u.clone(), password(b"s3cret", &u));
    let relayed = turn.allocate(&sock).expect("allocation");
    assert_eq!(*relayed.ip(), Ipv4Addr::LOCALHOST);
    assert_eq!(r.allocations(), 1);

    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let SocketAddr::V4(peer_addr) = peer.local_addr().unwrap() else { unreachable!() };
    permit(&r, &sock, &u, peer_addr);

    // client -> peer, through the relayed address
    turn.send_raw(&sock, &turn.wrap(peer_addr, b"hello peer"));
    let mut buf = [0u8; 512];
    let (n, from) = peer.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"hello peer");
    assert_eq!(from, SocketAddr::V4(relayed));

    // peer -> client
    peer.send_to(b"hello client", SocketAddr::V4(relayed)).unwrap();
    let (from, data) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!((from, data.as_slice()), (peer_addr, &b"hello client"[..]));
    assert!(r.bytes_sent() >= 22);

    // a stranger without permission gets nothing through
    let stranger = UdpSocket::bind("127.0.0.2:0").or_else(|_| UdpSocket::bind("127.0.0.1:0")).unwrap();
    if stranger.local_addr().unwrap().ip() != peer.local_addr().unwrap().ip() {
        stranger.send_to(b"let me in", SocketAddr::V4(relayed)).unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    }
}

#[test]
fn wrong_or_expired_credentials_get_no_allocation() {
    let r = relay(|_| {});
    let u = user(600);
    let (sock, turn, _rx) = client(&r, u.clone(), "not the password".into());
    assert!(turn.allocate(&sock).is_none());
    let old = user(-10);
    let (sock, turn, _rx) = client(&r, old.clone(), password(b"s3cret", &old));
    assert!(turn.allocate(&sock).is_none());
    assert_eq!(r.allocations(), 0);
}

#[test]
fn paused_or_full_relays_take_no_new_allocations() {
    let r = relay(|c| c.max_allocations = 1);
    let u = user(600);
    r.set_paused(true);
    let (sock, turn, _rx) = client(&r, u.clone(), password(b"s3cret", &u));
    assert!(turn.allocate(&sock).is_none());
    r.set_paused(false);
    assert!(turn.allocate(&sock).is_some());
    let (sock2, turn2, _rx2) = client(&r, u.clone(), password(b"s3cret", &u));
    assert!(turn2.allocate(&sock2).is_none(), "one allocation is the cap");
}

#[test]
fn a_relay_that_takes_no_one_new_leaves_pings_unanswered() {
    let answers = |r: &Relay| crate::relay_pick::ping(&[r.addr], Duration::from_millis(150))[0].is_some();
    let r = relay(|c| c.max_allocations = 1);
    assert!(answers(&r));
    r.set_paused(true);
    assert!(!answers(&r), "paused");
    r.set_paused(false);
    r.set_budget(0);
    assert!(!answers(&r), "over the monthly budget");
    r.set_budget(u64::MAX);
    assert!(answers(&r));
    let u = user(600);
    let (sock, turn, _rx) = client(&r, u.clone(), password(b"s3cret", &u));
    assert!(turn.allocate(&sock).is_some());
    assert!(!answers(&r), "full");
    turn.refresh(&sock, 0).unwrap();
    assert!(answers(&r), "free again");
}

#[test]
fn an_allocation_outlives_its_credentials_while_it_is_refreshed() {
    let r = relay(|_| {});
    let u = user(1);
    let (sock, turn, _rx) = client(&r, u.clone(), password(b"s3cret", &u));
    assert!(turn.allocate(&sock).is_some());
    std::thread::sleep(Duration::from_millis(2_300));
    assert_eq!(turn.refresh(&sock, 600), Ok(()));
    assert!(turn.permit(&sock, &["203.0.113.9:4000".parse().unwrap()]));

    let (other, turn2, _rx2) = client(&r, u.clone(), password(b"s3cret", &u));
    assert!(turn2.allocate(&other).is_none(), "but they make no new one");
    // Someone else's signature on that address changes nothing.
    let forged = Msg::new(REFRESH).add(A_LIFETIME, 0u32.to_be_bytes()).add(A_USERNAME, u.as_bytes()).encode(Some(b"wrong"));
    sock.send_to(&forged, r.addr).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.allocations(), 1);

    turn.refresh(&sock, 0).unwrap();
    assert!(matches!(turn.refresh(&sock, 600), Err(crate::turn::Failed::Refused(_))), "gone is gone");
}

#[test]
fn two_clients_of_one_relay_reach_each_other_inside_it() {
    // The public address is no address of this computer: a packet sent out to it is lost.
    let r = relay(|c| c.public_ip = Ipv4Addr::new(203, 0, 113, 50));
    let u = user(600);
    let (sa, ta, ra) = client(&r, u.clone(), password(b"s3cret", &u));
    let (sb, tb, rb) = client(&r, u.clone(), password(b"s3cret", &u));
    let (a, b) = (ta.allocate(&sa).unwrap(), tb.allocate(&sb).unwrap());
    assert!(ta.permit(&sa, &[b]));
    ta.send_raw(&sa, &ta.wrap(b, b"too early"));
    assert!(rb.recv_timeout(Duration::from_millis(200)).is_err(), "the other end hasn't permitted it");
    assert!(tb.permit(&sb, &[a]));
    ta.send_raw(&sa, &ta.wrap(b, b"from a"));
    assert_eq!(rb.recv_timeout(Duration::from_secs(2)).unwrap(), (a, b"from a".to_vec()));
    tb.send_raw(&sb, &tb.wrap(a, b"from b"));
    assert_eq!(ra.recv_timeout(Duration::from_secs(2)).unwrap(), (b, b"from b".to_vec()));
    assert_eq!(r.bytes_sent(), 2 * (4 + 8), "each packet leaves this computer once");
}

/// Plays `secs` of traffic against an upload cap: each stream is (its number, bytes per second).
/// Returns the bytes per second each got through after the first two seconds.
fn play(rate: f64, streams: &[(u16, f64)], secs: u64) -> Vec<f64> {
    let t0 = Instant::now();
    let mut up = Upload::new(rate, t0);
    let (mut due, mut got) = (vec![0.0; streams.len()], vec![0.0; streams.len()]);
    for ms in 0..secs * 1000 {
        for (i, (port, bps)) in streams.iter().enumerate() {
            due[i] += bps / 1000.0;
            while due[i] >= 1_200.0 {
                due[i] -= 1_200.0;
                if up.take(SocketAddr::from(([127, 0, 0, 1], *port)), 1_200.0, rate, t0 + Duration::from_millis(ms)) && ms >= 2_000 {
                    got[i] += 1_200.0;
                }
            }
        }
    }
    got.iter().map(|g| g / (secs - 2) as f64).collect()
}

#[test]
fn a_heavy_stream_leaves_the_others_their_share_of_the_upload() {
    let near = |got: f64, want: f64| (got - want).abs() < want * 0.05;
    let rate = 1_250_000.0; // 10 Mbps
    let got = play(rate, &[(1, 5_000_000.0), (2, 400_000.0)], 12);
    assert!(near(got[1], 400_000.0), "under its share: loses nothing: {got:?}");
    assert!(near(got[0], 850_000.0), "the rest isn't wasted: {got:?}");
    let got = play(rate, &[(1, 5_000_000.0), (2, 1_500_000.0)], 12);
    assert!(near(got[0], 625_000.0) && near(got[1], 625_000.0), "{got:?}");
    let got = play(rate, &[(1, 5_000_000.0)], 12);
    assert!(near(got[0], rate), "alone it gets everything: {got:?}");
}

#[test]
fn a_key_frame_passes_in_one_burst() {
    let (rate, now) = (625_000.0, Instant::now()); // 5 Mbps
    let mut up = Upload::new(rate, now);
    let (a, b) = (SocketAddr::from(([127, 0, 0, 1], 1)), SocketAddr::from(([127, 0, 0, 1], 2)));
    assert!((0..333).all(|_| up.take(a, 1_200.0, rate, now)), "400 KB at once");
    assert!((0..80).all(|_| up.take(b, 1_200.0, rate, now)), "and the other viewer still gets through");
    assert!(!(0..333).all(|_| up.take(a, 1_200.0, rate, now)), "the cap holds");
}

#[test]
fn private_peers_are_refused() {
    let r = relay(|c| c.allow_private = false);
    let u = user(600);
    let (sock, turn, _rx) = client(&r, u.clone(), password(b"s3cret", &u));
    assert!(turn.allocate(&sock).is_some());
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(400))).unwrap();
    let SocketAddr::V4(peer_addr) = peer.local_addr().unwrap() else { unreachable!() };
    permit(&r, &sock, &u, peer_addr);
    turn.send_raw(&sock, &turn.wrap(peer_addr, b"to the LAN"));
    assert!(peer.recv_from(&mut [0u8; 64]).is_err());
}

#[test]
fn the_monthly_budget_stops_forwarding() {
    let r = relay(|_| {});
    r.set_budget(5);
    let u = user(600);
    let (sock, turn, _rx) = client(&r, u.clone(), password(b"s3cret", &u));
    assert!(turn.allocate(&sock).is_some());
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(400))).unwrap();
    let SocketAddr::V4(peer_addr) = peer.local_addr().unwrap() else { unreachable!() };
    permit(&r, &sock, &u, peer_addr);
    turn.send_raw(&sock, &turn.wrap(peer_addr, b"more than five bytes"));
    assert!(peer.recv_from(&mut [0u8; 64]).is_err());
    assert_eq!((r.packets_dropped(), r.bytes_sent()), (1, 0));
}
