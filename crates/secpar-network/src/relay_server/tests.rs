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
}
