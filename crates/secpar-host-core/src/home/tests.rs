use super::*;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("secpar-home-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
fn open(dir: &Path) -> Home {
    Home::open(dir.into(), |l| eprintln!("{l}"), |_| {})
}

#[test]
fn keys_survive_being_stored() {
    let dir = folder("keys");
    let saved = Saved::new("riverside").unwrap();
    assert!(saved.whole() && saved.store(&dir));
    let again = Saved::load(&dir).unwrap();
    assert_eq!((again.fingerprint(), again.meeting_key()), (saved.fingerprint(), saved.meeting_key()));
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join("server.json")).unwrap().permissions()) & 0o777, 0o600);
    std::fs::write(dir.join("server.json"), b"{}").unwrap();
    assert!(Saved::load(&dir).is_none());
}

#[test]
fn a_backup_goes_back_whole_and_nowhere_else() {
    let (from, to) = (folder("from"), folder("to"));
    std::fs::create_dir_all(from.join("data/one/two")).unwrap();
    std::fs::write(from.join("data/one/two/a.sqlite"), [0u8, 1, 2, 255]).unwrap();
    std::fs::create_dir_all(to.join("data")).unwrap();
    std::fs::write(to.join("data/old"), b"old").unwrap();
    let saved = Saved::new("riverside").unwrap();
    let packed = backup::pack(&from, &saved).unwrap();
    let (server, files) = backup::unpack(&packed).unwrap();
    backup::put(&to, &server, files).unwrap();
    assert_eq!(std::fs::read(to.join("data/one/two/a.sqlite")).unwrap(), [0u8, 1, 2, 255]);
    assert!(!to.join("data/old").exists() && to.join("data.before/old").exists());
    assert_eq!(Saved::load(&to).unwrap().fingerprint(), saved.fingerprint());
    assert!(backup::unpack(b"not a backup").is_err());
    for bad in ["../x", "/etc/x", "a/../../x", "C:\\x", "a\\b"] {
        let text = serde_json::json!({"secpar": "account server 1", "server": saved, "files": {bad: ""}}).to_string();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, text.as_bytes()).unwrap();
        assert!(backup::unpack(&gz.finish().unwrap()).is_err(), "{bad}");
    }
}

#[test]
fn reset_codes_go_to_the_owner_only() {
    let home = open(&folder("codes"));
    home.heard("Secpar code for alpha_1@home.invalid (reset): 111111");
    home.heard("Secpar code for alpha_1@home.invalid (reset): 222222");
    home.heard("Secpar code for bravo@home.invalid (verify): 333333");
    assert_eq!(home.view().codes, [Code { person: "alpha_1".into(), code: "222222".into() }]);
}

#[tokio::test]
async fn a_bad_name_is_refused_before_anything_happens() {
    let dir = folder("name");
    let home = open(&dir);
    for bad in ["", "ab", "a b c", "secpar", "-abc"] {
        assert!(home.start(Some(bad.into())).await.is_err());
    }
    assert_eq!((home.view().phase, home.view().name), ("off", None));
}

async fn meeting_point(program: &str) -> tokio::process::Child {
    let meeting = folder("meeting");
    std::fs::create_dir_all(meeting.join("data")).unwrap();
    std::fs::copy(std::env::var("SECPAR_RENDEZVOUS").unwrap(), meeting.join("r.js")).unwrap();
    std::fs::write(meeting.join("config.capnp"), r#"using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (services = [(name = "r", worker = (modules = [(name = "r.js", esModule = embed "r.js")], compatibilityDate = "2026-10-01",
  bindings = [(name = "ROOM", durableObjectNamespace = "Room")],
  durableObjectNamespaces = [(className = "Room", uniqueKey = "room", enableSql = true)], durableObjectStorage = (localDisk = "data"))),
  (name = "data", disk = (path = "data", writable = true))],
  sockets = [(name = "http", address = "127.0.0.1:8897", http = (), service = "r")]);"#).unwrap();
    let point = tokio::process::Command::new(program).args(["serve", "config.capnp", "--experimental"]).current_dir(&meeting).kill_on_drop(true).spawn().unwrap();
    while tokio::net::TcpStream::connect("127.0.0.1:8897").await.is_err() { tokio::time::sleep(Duration::from_millis(50)).await; }
    secpar_home::meet_at("ws://127.0.0.1:8897");
    point
}

/// A server for the phone's tests to talk to: HomeServerTest.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_server_to_try() {
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let program = std::env::var("SECPAR_WORKERD").unwrap();
    let _point = meeting_point(&program).await;
    let dir = folder("try");
    std::fs::copy(&program, dir.join("workerd")).unwrap();
    let home = open(&dir);
    tokio::spawn(home.clone().run());
    home.start(Some("riverside".into())).await.unwrap();
    straight::door(&home).await;
    tokio::time::sleep(Duration::from_secs(std::env::var("SECPAR_STAY").unwrap().parse().unwrap())).await;
}

/// The real thing: `SECPAR_WORKERD=<workerd of the pinned version> SECPAR_RENDEZVOUS=<bundled
/// cloud/rendezvous/src/index.ts> cargo test -- --ignored the_whole_way`
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_whole_way() {
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let program = std::env::var("SECPAR_WORKERD").unwrap();
    let _point = meeting_point(&program).await;
    let until = |home: Home, phase: &'static str| async move {
        for _ in 0..300 {
            let v = home.view();
            if v.phase == phase && (phase != "on" || v.met) { return; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("not {phase}: {:?}", home.view());
    };
    let dir = folder("live");
    std::fs::copy(&program, dir.join("workerd")).unwrap();
    let home = open(&dir);
    tokio::spawn(home.clone().run());
    home.start(Some("Riverside".into())).await.unwrap();
    until(home.clone(), "on").await;
    // Somebody else can't have the name.
    let other = open(&folder("other"));
    assert_eq!(other.start(Some("riverside".into())).await.unwrap_err(), "That name is taken.");

    // As another computer would: it knows nothing about this server.
    let origin = secpar_home::origin("riverside");
    secpar_home::forget(&origin);
    let base = secpar_home::base(&origin);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path: &str, body: serde_json::Value| client.post(format!("{base}{path}")).json(&body).send();
    let health: serde_json::Value = client.get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["service"], "secpar-accounts");
    let known = secpar_home::known("riverside").unwrap();
    assert_eq!(known.certificate, home.0.saved.lock().unwrap().as_ref().unwrap().fingerprint());
    let me = serde_json::json!({"handle": "alpha_1", "email": "alpha_1", "password": "correct horse battery", "device": "T"});
    assert_eq!(post("/v1/app/register", me.clone()).await.unwrap().status(), 201);
    let signed: serde_json::Value = post("/v1/app/sign-in", me.clone()).await.unwrap().json().await.unwrap();
    let token = signed["token"].as_str().unwrap().to_string();
    home.set_signups(false);
    let mut more = me.clone();
    more["handle"] = "bravo_1".into();
    assert_eq!(post("/v1/app/register", more).await.unwrap().status(), 403);
    assert_eq!(post("/v1/app/forgot", me.clone()).await.unwrap().status(), 202);
    for _ in 0..30 { if !home.view().codes.is_empty() { break; } tokio::time::sleep(Duration::from_millis(50)).await; }
    assert_eq!(home.view().codes[0].person, "alpha_1");
    // Nobody from outside gets the inner door.
    let inner = client.get(format!("{base}/summary")).header("x-secpar-inside", "1").header("x-secpar-key", "x").send().await.unwrap();
    assert_ne!(inner.status(), 200);

    // The live channel.
    let mut request = tokio_tungstenite::tungstenite::client::IntoClientRequest::into_client_request(format!("{}/v1/events", base.replacen("http", "ws", 1))).unwrap();
    request.headers_mut().insert("authorization", format!("Bearer {token}").parse().unwrap());
    let tcp = tokio::net::TcpStream::connect(base.strip_prefix("http://").unwrap()).await.unwrap();
    let (mut live, _) = tokio_tungstenite::client_async(request, tcp).await.unwrap();
    futures_util::SinkExt::send(&mut live, tokio_tungstenite::tungstenite::Message::text("ping")).await.unwrap();
    assert_eq!(futures_util::StreamExt::next(&mut live).await.unwrap().unwrap().to_text().unwrap(), "pong");
    tokio::time::timeout(Duration::from_secs(15), async { while home.view().online != 1 { tokio::time::sleep(Duration::from_millis(100)).await; } }).await.expect("one online");
    drop(live);

    // How long a question takes through the meeting point on this machine.
    let started = Instant::now();
    for _ in 0..20 { client.get(format!("{base}/v1/me")).bearer_auth(&token).send().await.unwrap(); }
    eprintln!("{:?} each through the meeting point", started.elapsed() / 20);

    // Moved to another computer from a backup: same name, same people, still signed in.
    let packed = home.backup().await.unwrap();
    eprintln!("backup of {} bytes", packed.len());
    until(home.clone(), "on").await;
    let dir2 = folder("moved");
    std::fs::copy(&program, dir2.join("workerd")).unwrap();
    let moved = open(&dir2);
    tokio::spawn(moved.clone().run());
    moved.restore(packed).await.unwrap();
    until(moved.clone(), "on").await;
    until(home.clone(), "off").await;
    assert!(home.view().note.contains("another computer"));
    let back = client.get(format!("{base}/v1/me")).bearer_auth(&token).send().await.unwrap();
    assert_eq!(back.status(), 200);
    // With an account on it, switching off keeps everything.
    moved.stop().await.unwrap();
    assert_eq!(moved.view().name.as_deref(), Some("riverside"));
    assert!(client.get(format!("{base}/v1/me")).send().await.is_err());
}

mod straight {
    use super::*;
    use crate::{agent::{Agent, BoxFut, Handlers, Outbox, Session}, IdentitySource, PairingStore};
    struct Identity(Vec<u8>, Vec<u8>);
    impl IdentitySource for Identity {
        fn certificate(&self) -> &[u8] { &self.0 }
        fn private_key(&self) -> &[u8] { &self.1 }
    }

    /// The meeting point plays no part: the app finds the server at the address it had, on the
    /// port the computer's own devices use, and those still get the computer.
    #[tokio::test]
    async fn the_server_is_found_where_it_was() {
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        let dir = folder("straight");
        Saved::new("lakeside").unwrap().store(&dir);
        let home = open(&dir);
        // Stands in for the account service.
        let service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = service.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut tcp, _) = service.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut got = vec![0; 4096];
                    let n = tokio::io::AsyncReadExt::read(&mut tcp, &mut got).await.unwrap();
                    let said = String::from_utf8_lossy(&got[..n]).to_lowercase();
                    let ok = said.contains("x-secpar-key: k\r\n") && said.contains("cf-connecting-ip: 127.0.0.1\r\n") && !said.contains("6.6.6.6") && said.starts_with("get /v1/me?a=1 ");
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut tcp, format!("HTTP/1.1 {}\r\ncontent-length: 2\r\n\r\nhi", if ok { "200 OK" } else { "400 No" }).as_bytes()).await;
                });
            }
        });
        let saved = home.0.saved.lock().unwrap().clone().unwrap();
        *home.0.inside.lock().unwrap() = Some(Inside { port, key: "k".into() });
        *home.0.tls.lock().unwrap() = saved.tls();

        let made = rcgen::generate_simple_self_signed(vec!["host".into()]).unwrap();
        let identity = Identity(made.cert.der().to_vec(), made.signing_key.serialize_der());
        let store: Arc<Mutex<dyn PairingStore>> = Arc::new(Mutex::new(Store));
        let agent = Agent::start(&identity, store, Arc::new(Nobody), "127.0.0.1:0".parse().unwrap(), Duration::from_secs(5), None).await.unwrap();
        agent.set_home(home.clone());
        let outside = agent.listen_outside("127.0.0.1:0".parse().unwrap()).await.unwrap();
        agent.set_ways(vec!["127.0.0.1:1".into(), outside.addr.to_string()]);
        for _ in 0..50 {
            if secpar_home::known("lakeside").is_some_and(|k| k.ways.len() == 2) { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let there = secpar_home::dial("lakeside").await.unwrap();
        assert!(there.direct);
        let base = secpar_home::base(&secpar_home::origin("lakeside"));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let answer = client.get(format!("{base}/v1/me?a=1")).header("cf-connecting-ip", "6.6.6.6").header("x-secpar-key", "guess").send().await.unwrap();
        assert_eq!(answer.status(), 200);

        // Asked for by any other name, the port is the computer's own.
        let pin = ring::digest::digest(&ring::digest::SHA256, &identity.0).as_ref().try_into().unwrap();
        let tcp = tokio::net::TcpStream::connect(outside.addr).await.unwrap();
        let tls = tokio_rustls::TlsConnector::from(secpar_network::seal::client(pin));
        tls.connect("host".try_into().unwrap(), tcp).await.unwrap();

        // Another server under this name is not the one they know.
        let fake = Saved::new("lakeside").unwrap();
        *home.0.tls.lock().unwrap() = fake.tls();
        let refused = tokio::time::timeout(Duration::from_millis(900), secpar_home::dial("lakeside")).await;
        assert!(!matches!(refused, Ok(Ok(_))));
    }

    /// The computer's own port, with the server behind it.
    pub(super) async fn door(home: &Home) {
        let made = rcgen::generate_simple_self_signed(vec!["host".into()]).unwrap();
        let identity = Identity(made.cert.der().to_vec(), made.signing_key.serialize_der());
        let agent = Agent::start(&identity, Arc::new(Mutex::new(Store)), Arc::new(Nobody), "127.0.0.1:0".parse().unwrap(), Duration::from_secs(5), None).await.unwrap();
        agent.set_home(home.clone());
        let outside = agent.listen_outside("127.0.0.1:0".parse().unwrap()).await.unwrap();
        agent.set_ways(vec![outside.addr.to_string()]);
        std::mem::forget((outside, agent));
    }

    struct Store;
    impl PairingStore for Store {
        fn take_otp(&mut self, _: &str) -> bool { false }
        fn add_device(&mut self, _: &str) -> std::io::Result<(String, String)> { Err(std::io::Error::other("no")) }
        fn auth(&self, _: &str) -> Result<String, &'static str> { Err("unauthorized") }
        fn revoke(&mut self, _: &str) -> std::io::Result<()> { Ok(()) }
        fn has(&self, _: &str) -> bool { false }
        fn ticket(&self, _: &str) -> [u8; 32] { [0; 32] }
    }
    struct Nobody;
    impl Handlers for Nobody {
        fn pc_info(&self) -> BoxFut<crate::proto::PcInfo> { Box::pin(async { crate::proto::PcInfo { id: "pc".into(), name: String::new(), user: String::new(), macs: vec![], os: String::new() } }) }
        fn caps(&self) -> Vec<String> { vec![] }
        fn session(&self, _: &str, _: Outbox) -> Box<dyn Session> { Box::new(Quiet) }
    }
    struct Quiet;
    impl Session for Quiet {
        fn on_msg(&mut self, _: crate::proto::ClientMsg) -> Option<crate::proto::ServerMsg> { None }
    }
}
