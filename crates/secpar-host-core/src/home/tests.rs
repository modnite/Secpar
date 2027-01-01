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

/// The real thing: `SECPAR_WORKERD=<workerd of the pinned version> SECPAR_RENDEZVOUS=<bundled
/// cloud/rendezvous/src/index.ts> cargo test -- --ignored the_whole_way`
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn the_whole_way() {
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let (program, bundle) = (std::env::var("SECPAR_WORKERD").unwrap(), std::env::var("SECPAR_RENDEZVOUS").unwrap());
    // The meeting point.
    let meeting = folder("meeting");
    std::fs::create_dir_all(meeting.join("data")).unwrap();
    std::fs::copy(bundle, meeting.join("r.js")).unwrap();
    std::fs::write(meeting.join("config.capnp"), r#"using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (services = [(name = "r", worker = (modules = [(name = "r.js", esModule = embed "r.js")], compatibilityDate = "2026-10-01",
  bindings = [(name = "ROOM", durableObjectNamespace = "Room")],
  durableObjectNamespaces = [(className = "Room", uniqueKey = "room", enableSql = true)], durableObjectStorage = (localDisk = "data"))),
  (name = "data", disk = (path = "data", writable = true))],
  sockets = [(name = "http", address = "127.0.0.1:8897", http = (), service = "r")]);"#).unwrap();
    let _point = tokio::process::Command::new(&program).args(["serve", "config.capnp", "--experimental"]).current_dir(&meeting).kill_on_drop(true).spawn().unwrap();
    while tokio::net::TcpStream::connect("127.0.0.1:8897").await.is_err() { tokio::time::sleep(Duration::from_millis(50)).await; }
    secpar_home::meet_at("ws://127.0.0.1:8897");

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
