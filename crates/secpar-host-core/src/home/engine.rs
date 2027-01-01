//! Getting and running workerd, which runs the account service.
use super::{keys::Saved, Home, Inner, Inside};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

const VERSION: &str = "1.20261217.1";
/// The download for this kind of computer: its name, its SHA-256, and the program's own.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const PINNED: Option<(&str, &str, &str)> = Some(("workerd-windows-64", "b8a180f45b0a859156182ae23bd1c8547f304ab65d85a9dea5260570d48a836c", "1d35944ff4eea1432f0d733b854235ad3549bd32ab62647e0d060c543abe8623"));
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const PINNED: Option<(&str, &str, &str)> = Some(("workerd-linux-64", "12fac0041fb75f73db5e0d31860ae27c328d6d9f39ae7be6894f64cad8c78ea8", "2fd184b4c58d85c1379668be2e3bd8531ef4ea37a455cc1c56e293974618169e"));
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const PINNED: Option<(&str, &str, &str)> = Some(("workerd-linux-arm64", "c216e78da8d7bcd61785d83ab0ba6e878e96f9d996d4639a10a1158c64d500a8", "a5147adf689685dc6ca12ad455610989727cf9d57841059e0de6ccd6aeb21cf6"));
#[cfg(not(any(all(target_os = "windows", target_arch = "x86_64"), all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))))]
const PINNED: Option<(&str, &str, &str)> = None;
/// More than any version is.
const MOST: u64 = 120 << 20;

const PARTS: [(&str, &str); 4] = [
    ("config.capnp", include_str!("../../../../cloud/app-server/config.capnp")),
    ("front.js", include_str!("../../../../cloud/app-server/dist/front.js")),
    ("accounts.js", include_str!("../../../../cloud/app-server/dist/accounts.js")),
    ("migrations.json", include_str!("../../../../cloud/app-server/dist/migrations.json")),
];

fn program(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) { "workerd.exe" } else { "workerd" })
}
fn sha256(bytes: &[u8]) -> String {
    secpar_home::hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

/// The program, downloaded if this version isn't here yet.
pub async fn ready(inner: &Arc<Inner>, _: &Saved) -> Result<PathBuf, String> {
    let (name, packed, plain) = PINNED.ok_or("This computer can't run one.")?;
    let path = program(&inner.dir);
    let check = path.clone();
    let here = tokio::task::spawn_blocking(move || std::fs::read(check).is_ok_and(|b| sha256(&b) == plain)).await.unwrap_or(false);
    if here {
        return Ok(path);
    }
    let url = format!("https://github.com/cloudflare/workerd/releases/download/v{VERSION}/{name}.gz");
    let gz = download(inner, &url).await?;
    let (dir, to) = (inner.dir.clone(), path.clone());
    tokio::task::spawn_blocking(move || {
        if sha256(&gz) != packed {
            return Err("The download was damaged. Try again.".to_string());
        }
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&gz[..]), &mut out).map_err(|_| "The download was damaged. Try again.")?;
        if sha256(&out) != plain {
            return Err("The download was damaged. Try again.".into());
        }
        let temp = dir.join("workerd.new");
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&temp, &out)?;
            #[cfg(unix)]
            std::fs::set_permissions(&temp, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
            std::fs::rename(&temp, &to)
        };
        write().map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            if e.kind() == std::io::ErrorKind::StorageFull { "This computer has no room for it.".to_string() } else { "Could not save the download.".to_string() }
        })
    }).await.map_err(|_| "Could not save the download.")??;
    Ok(path)
}

async fn download(inner: &Arc<Inner>, url: &str) -> Result<Vec<u8>, String> {
    let no = |_| "Could not download it. Check the internet connection.".to_string();
    let client = reqwest::Client::builder().https_only(true).connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(30)).build().map_err(no)?;
    let mut answer = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(no)?;
    let total = answer.content_length().unwrap_or(0);
    if total > MOST {
        return Err("The download was damaged. Try again.".into());
    }
    let mut bytes = Vec::with_capacity(total as usize);
    while let Some(chunk) = answer.chunk().await.map_err(no)? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > MOST {
            return Err("The download was damaged. Try again.".into());
        }
        let mut view = inner.view.lock().unwrap();
        (view.phase, view.done, view.total) = ("downloading", bytes.len() as u64, total);
    }
    Ok(bytes)
}

pub struct Running {
    pub child: tokio::process::Child,
    pub inside: Inside,
}

pub async fn start(inner: &Arc<Inner>, saved: &Saved, program: &Path) -> Result<Running, String> {
    let no = || "Could not start it.".to_string();
    let dir = &inner.dir;
    std::fs::create_dir_all(dir.join("data")).map_err(|_| no())?;
    for (name, text) in PARTS {
        std::fs::write(dir.join(name), text).map_err(|_| no())?;
    }
    let mut key = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut key).map_err(|_| no())?;
    let key = secpar_home::hex(&key);
    // Free a moment ago; if something took it since, the start fails and is tried again.
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_err(|_| no())?.port();
    let mut command = tokio::process::Command::new(program);
    command.args(["serve", "config.capnp", "--experimental", "--socket-addr", &format!("http=127.0.0.1:{port}")])
        .current_dir(dir)
        .env_clear()
        .env("SECPAR_KEY", &key)
        .env("PUBLIC_ORIGIN", secpar_network::server::home_origin(&saved.name))
        .env("GRANT_PRIVATE_JWK", saved.signing.to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // Windows programs can't open a socket without these.
    for name in ["SystemRoot", "TEMP", "TMP", "TMPDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | 0x0000_4000); // no window, below normal priority
    #[cfg(target_os = "linux")]
    // SAFETY: one plain system call between fork and exec.
    unsafe {
        let parent = libc::getpid();
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            libc::setpriority(libc::PRIO_PROCESS, 0, 5);
            // Gone already: the signal would never come.
            if libc::getppid() != parent { return Err(std::io::Error::other("parent gone")); }
            Ok(())
        });
    }
    let mut child = spawn(command).await.map_err(|_| no())?;
    (inner.hold)(&child);
    let home = Home(inner.clone());
    if let Some(out) = child.stdout.take() { tokio::spawn(listen(home.clone(), out)); }
    if let Some(err) = child.stderr.take() { tokio::spawn(listen(home, err)); }
    let inside = Inside { port, key };
    for _ in 0..150 {
        if super::door::ask(&inside, "/summary", None).await.is_some() {
            return Ok(Running { child, inside });
        }
        if let Ok(Some(_)) = child.try_wait() {
            return Err(no());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err(no())
}

/// Linux sends the signal when the thread that started it ends, so that thread must stay.
async fn spawn(mut command: tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    let handle = tokio::runtime::Handle::current();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new().name("secpar-accounts".into()).spawn(move || {
        let _in = handle.enter();
        let child = command.spawn();
        let pid = child.as_ref().ok().and_then(|c| c.id());
        let _ = tx.send(child);
        #[cfg(target_os = "linux")]
        if let Some(pid) = pid {
            // SAFETY: waits for our own child to end and leaves collecting it to tokio.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                while libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT) == -1 && *libc::__errno_location() == libc::EINTR {}
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = pid;
    })?;
    rx.await.map_err(std::io::Error::other)?
}

async fn listen(home: Home, from: impl tokio::io::AsyncRead + Unpin) {
    let mut lines = BufReader::new(from).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        home.heard(&line);
    }
}
