//! Product-specific update discovery and user-approved installation.
use eframe::egui;
use serde_json::Value;
#[cfg(windows)]
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::PathBuf,
    time::Duration,
    sync::{Arc,Mutex,Condvar},
};
use tokio::sync::mpsc;
const FEED: &str = "https://api.github.com/repos/modnite/Secpar/releases?per_page=100";
pub const CURRENT: &str = env!("SECPAR_RELEASE_TAG");
#[derive(Clone, Debug)]
struct Release {
    tag: String,
    url: String,
    hash: String,
    size: u64,
}
#[derive(Eq, PartialEq, Ord, PartialOrd, Debug)]
struct Version([u32; 3], bool, u32, u32);
fn version(tag: &str) -> Option<Version> {
    let text = tag.strip_prefix('v')?;
    // A revision of a release: v4.2.0-r1 follows v4.2.0 and comes before v4.2.1.
    let (text, revision) = match text.split_once("-r") {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (base, n.parse::<u32>().ok()?),
        _ => (text, 0),
    };
    let (base, preview) = if let Some((base, n)) = text.split_once("-secpar-desktop-dev.") {
        (base, Some(n.parse::<u32>().ok()?))
    } else {
        (text, None)
    };
    let base: Vec<u32> = base
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    Some(Version(
        base.try_into().ok()?,
        preview.is_none(),
        preview.unwrap_or(0),
        revision,
    ))
}
/// Installed from the Arch package (under /usr, not an AppImage): updates come as that package and
/// pacman installs them.
fn packaged() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("APPIMAGE").is_none() && !portable() && std::env::current_exe().is_ok_and(|p| p.starts_with("/usr/"))
}
/// The file at the top of a portable copy's folder (the Windows zip, the Linux tar.gz).
const PORTABLE_MARK: &str = "secpar-portable";
/// A portable copy runs from wherever it was unpacked, with nothing installed. Its folder holds
/// [PORTABLE_MARK] beside the app (Windows) or two levels up from it (Linux, usr/bin). Updates
/// come as the same archive and are unpacked over that folder.
fn portable_root_of(exe: &std::path::Path) -> Option<PathBuf> {
    exe.ancestors().skip(1).take(3).find(|d| d.join(PORTABLE_MARK).is_file()).map(std::path::Path::to_path_buf)
}
fn portable_root() -> Option<PathBuf> {
    // The AppImage's own files are never a portable copy, even if one was unpacked beside it.
    if std::env::var_os("APPIMAGE").is_some() { return None; }
    portable_root_of(&std::env::current_exe().ok()?)
}
pub(crate) fn portable() -> bool {
    portable_root().is_some()
}
fn asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") if portable() => Some("Secpar-Windows-x64-portable.zip"),
        ("windows", "x86_64") => Some("Secpar-Windows-x64-setup.exe"),
        ("linux", "x86_64") if portable() => Some("Secpar-Linux-x64-portable.tar.gz"),
        ("linux", "x86_64") if packaged() => Some("Secpar-Linux-x64.pkg.tar.zst"),
        // Reserved for unified packages, never select the old client-only archives.
        ("linux", "x86_64") => Some("Secpar-Linux-x64.AppImage"),
        // The same archives the site offers; the update replaces the Secpar.app it runs from.
        ("macos", "x86_64") => Some("Secpar-macOS-Intel.tar.gz"),
        ("macos", "aarch64") => Some("Secpar-macOS-AppleSilicon.tar.gz"),
        _ => None,
    }
}
fn select(body: &Value, name: &str, current: &str) -> Option<Release> {
    let current = version(current)?;
    body.as_array()?
        .iter()
        .filter_map(|r| {
            if r["draft"].as_bool().unwrap_or(false) {
                return None;
            }
            let tag = r["tag_name"].as_str()?;
            let v = version(tag)?;
            if v <= current || (current.1 && !v.1) {
                return None;
            }
            let a = r["assets"]
                .as_array()?
                .iter()
                .find(|a| a["name"].as_str() == Some(name))?;
            let url = a["browser_download_url"].as_str()?;
            if url != format!("https://github.com/modnite/Secpar/releases/download/{tag}/{name}") {
                return None;
            }
            let hash = a["digest"].as_str()?.strip_prefix("sha256:")?;
            if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let size = a["size"].as_u64()?;
            if size == 0 || size > 500_000_000 {
                return None;
            }
            Some((
                v,
                Release {
                    tag: tag.into(),
                    url: url.into(),
                    hash: hash.to_ascii_lowercase(),
                    size,
                },
            ))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r)
}
fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .user_agent("Secpar-updater")
        .build()
        .map_err(|_| "Could not start updater".into())
}
/// GitHub answers a share of anonymous requests with 429 or 5xx during bad spells. Retrying
/// a few times with a growing pause rides those out instead of failing the whole check.
async fn get(url: &str, timeout: Option<Duration>, pause: Duration) -> Result<reqwest::Response, String> {
    let client = client()?;
    let mut attempt = 0u32;
    loop {
        let mut request = client.get(url);
        if let Some(t) = timeout {
            request = request.timeout(t);
        }
        let outcome = request.send().await;
        let retry = match &outcome {
            Ok(r) => r.status().is_server_error() || r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS,
            Err(_) => true,
        };
        attempt += 1;
        if !retry || attempt >= 4 {
            return outcome.and_then(|r| r.error_for_status()).map_err(|e| e.to_string());
        }
        tokio::time::sleep(pause * attempt).await;
    }
}
async fn check() -> Result<Option<Release>, String> {
    let Some(name) = asset_name() else {
        return Ok(None);
    };
    let mut response = get(FEED, Some(Duration::from_secs(20)), Duration::from_secs(2))
        .await
        .map_err(|e| if e.contains("403") || e.contains("429") { "Too many checks, try later" } else { "Couldn't check for updates" })?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Incomplete update response")?
    {
        if bytes.len() + chunk.len() > 4_000_000 {
            return Err("Update response too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let releases = serde_json::from_slice(&bytes).map_err(|_| "Invalid update response")?;
    Ok(select(&releases, name, CURRENT))
}
async fn download(r: Release) -> Result<PathBuf, String> {
    #[cfg(target_os = "linux")]
    let directory = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
        .ok_or("No user update directory is available")?.join("secpar/updates");
    #[cfg(not(target_os = "linux"))]
    let directory = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Secpar/updates");
    std::fs::create_dir_all(&directory).map_err(|_| "Could not create update folder")?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::symlink_metadata(&directory).map_err(|_| "Invalid update folder")?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() { return Err("Invalid update folder".into()); }
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).map_err(|_| "Could not protect update folder")?;
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let suffix = if portable() {
        if cfg!(windows) { "zip" } else { "tar.gz" }
    } else if cfg!(windows) {
        "exe"
    } else if cfg!(target_os = "macos") {
        "tar.gz"
    } else if packaged() {
        "pkg.tar.zst"
    } else {
        "AppImage"
    };
    let path = directory.join(format!("Secpar-{}-{nonce}.{suffix}", r.tag));
    let result = async {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| "Could not save update")?;
        let mut response = get(&r.url, None, Duration::from_secs(2))
            .await
            .map_err(|_| "Download failed")?;
        let mut hash = Sha256::new();
        let mut count = 0u64;
        while let Some(chunk) = response.chunk().await.map_err(|_| "Download interrupted")? {
            count += chunk.len() as u64;
            if count > r.size {
                return Err("Unexpected download size".into());
            }
            hash.update(&chunk);
            file.write_all(&chunk)
                .map_err(|_| "Could not save update")?;
        }
        file.sync_all().map_err(|_| "Could not save update")?;
        if count != r.size || format!("{:x}", hash.finalize()) != r.hash {
            return Err("Download failed its check".into());
        }
        Ok(path.clone())
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    result
}
/// A portable copy: once this process has ended, the new archive is unpacked over the copy's
/// folder (its own folder "Secpar" inside it is stripped) and the app opens again. Settings live
/// in the user's profile, as for an installed copy, so nothing else changes.
fn launch_portable_update(path: &std::path::Path, root: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        const SCRIPT: &str = "n=0; while kill -0 \"$1\" 2>/dev/null; do n=$((n+1)); [ \"$n\" -lt 200 ] || exit 1; sleep 0.1; done
tar -xzf \"$2\" -C \"$3\" --strip-components=1 || exit 1
rm -f \"$2\"
exec setsid -f \"$3/secpar\" --restarted </dev/null >/dev/null 2>&1";
        std::process::Command::new("/bin/sh")
            .args(["-c", SCRIPT, "secpar-update", &std::process::id().to_string()])
            .arg(path).arg(root)
            .spawn()
            .map_err(|_| "Could not start the update")?;
        Ok(())
    }
    #[cfg(windows)]
    {
        apply_portable_update(path, root)?;
        let _ = std::fs::remove_file(path);
        // The new copy waits for this one to close (it is started with --restarted).
        std::process::Command::new(root.join("secpar-desktop.exe"))
            .arg("--restarted")
            .spawn()
            .map_err(|_| "Could not start the update")?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (path, root);
        Err("Portable copies are made for Windows and Linux".into())
    }
}
/// Unpacks the portable zip over `root` from this process. Windows lets a running program's file
/// be renamed but not replaced, so each file that is there already is first moved aside to
/// `*.old`; the new copy removes those when it starts ([remove_old_portable_files]).
#[cfg(windows)]
fn apply_portable_update(archive: &std::path::Path, root: &std::path::Path) -> Result<(), String> {
    let zip = std::fs::read(archive).map_err(|_| "Could not read the update")?;
    let files = crate::unzip::files(&zip).ok_or("Update file damaged")?;
    let mut placed = Vec::new();
    for entry in &files {
        let target = crate::unzip::target(root, &entry.name).ok_or("Update file damaged")?;
        placed.push((target, &entry.data));
    }
    if !placed.iter().any(|(t, _)| t.file_name().is_some_and(|n| n == "secpar-desktop.exe")) {
        return Err("Update file damaged".into());
    }
    for (target, data) in placed {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| "Could not write the update")?;
        }
        if target.exists() {
            // A name of its own: an older aside may still be held by a program that is closing.
            let mut aside = target.clone().into_os_string();
            aside.push(format!(".{}.old", std::process::id()));
            std::fs::rename(&target, &aside).map_err(|_| "Could not replace Secpar's files")?;
        }
        std::fs::write(&target, data).map_err(|_| "Could not write the update")?;
    }
    Ok(())
}
/// Removes the `*.old` files a portable update left beside the running copy.
#[cfg(windows)]
pub fn remove_old_portable_files() {
    fn sweep(dir: &std::path::Path, depth: u32) {
        let Ok(items) = std::fs::read_dir(dir) else { return };
        for item in items.flatten() {
            let path = item.path();
            if path.is_dir() && depth < 3 {
                sweep(&path, depth + 1);
            } else if path.extension().is_some_and(|e| e == "old") {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    if let Some(root) = portable_root() {
        sweep(&root, 0);
    }
}
fn launch_installer(path: &std::path::Path) -> Result<(), String> {
    if let Some(root) = portable_root() {
        return launch_portable_update(path, &root);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(|_| "Could not prepare the update")?;
        if packaged() {
            // Once this process has ended: pacman installs the package after the system password
            // prompt, and Secpar opens again, the old version if the prompt was cancelled.
            const SCRIPT: &str = "n=0; while kill -0 \"$1\" 2>/dev/null; do n=$((n+1)); [ \"$n\" -lt 200 ] || exit 1; sleep 0.1; done
pkexec /usr/bin/pacman -U --noconfirm \"$2\"
exec /usr/bin/secpar-desktop --restarted";
            std::process::Command::new("/bin/sh")
                .args(["-c", SCRIPT, "secpar-update", &std::process::id().to_string()])
                .arg(path)
                .spawn()
                .map_err(|_| "Could not start the update")?;
            return Ok(());
        }
        std::process::Command::new(path).args(["--install", "--replace", &std::process::id().to_string()])
            .spawn().map_err(|_| "Could not start the update")?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        launch_mac_update(path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    open::that(path).map_err(|_| "Could not start the installer".into())
}
/// The Secpar.app this process runs from (…/Secpar.app/Contents/MacOS/SecparDesktop).
#[cfg(target_os = "macos")]
fn mac_bundle_of(exe: &std::path::Path) -> Option<PathBuf> {
    let bundle = exe.parent()?.parent()?.parent()?;
    (bundle.extension().is_some_and(|e| e == "app") && exe.parent()?.ends_with("Contents/MacOS")).then(|| bundle.to_path_buf())
}
/// macOS: once this process has ended, the new archive's Secpar.app takes the place of the one
/// running now (under the same name, wherever it was put), and Secpar opens again. The archive
/// was downloaded by Secpar itself, so it carries no quarantine flag and opens without Gatekeeper
/// asking again. A folder the user may not write to (a standard account and /Applications) gets
/// the archive opened in Finder instead.
#[cfg(target_os = "macos")]
fn launch_mac_update(path: &std::path::Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|_| "Could not find Secpar's app")?;
    let bundle = mac_bundle_of(&exe).ok_or("Secpar is not running from Secpar.app. Download the update from secpar.win.")?;
    let folder = bundle.parent().ok_or("Could not find Secpar's folder")?;
    let probe = folder.join(format!(".secpar-update-check-{}", std::process::id()));
    if std::fs::create_dir(&probe).is_err() {
        open::that(path).map_err(|_| "Could not open the update")?;
        return Err(format!("Secpar can't replace itself in {}. The update opened in Finder: move its Secpar to that folder.", folder.display()));
    }
    let _ = std::fs::remove_dir(&probe);
    const SCRIPT: &str = "n=0; while kill -0 \"$1\" 2>/dev/null; do n=$((n+1)); [ \"$n\" -lt 200 ] || exit 1; sleep 0.1; done
app=\"$3\"; tmp=$(mktemp -d \"$(dirname \"$app\")/.secpar-update.XXXXXX\") || exit 1
if tar -xzf \"$2\" -C \"$tmp\" && [ -d \"$tmp/Secpar/Secpar.app\" ]; then
  rm -rf \"$app.old\"
  if mv \"$app\" \"$app.old\"; then
    mv \"$tmp/Secpar/Secpar.app\" \"$app\" || mv \"$app.old\" \"$app\"
  fi
  rm -rf \"$app.old\"
fi
rm -rf \"$tmp\" \"$2\"
exec /usr/bin/open \"$app\" --args --restarted";
    std::process::Command::new("/bin/sh")
        .args(["-c", SCRIPT, "secpar-update", &std::process::id().to_string()])
        .arg(path).arg(&bundle)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "Could not start the update")?;
    Ok(())
}
enum ResultEvent {
    Checked(Result<Option<Release>, String>),
    BackgroundChecked(Result<Option<Release>,String>),
    Downloaded(Result<PathBuf, String>),
    Installed(Result<String, String>),
}
pub struct Panel {
    tx: mpsc::UnboundedSender<ResultEvent>,
    rx: mpsc::UnboundedReceiver<ResultEvent>,
    release: Option<Release>,
    stop:Arc<(Mutex<bool>,Condvar)>,
    ready: Option<PathBuf>,
    busy: bool,
    /// The silent install failed, so the downloaded installer is offered instead.
    fallback: bool,
    message: String,
    /// Install and restart was pressed before the package finished downloading.
    install_when_ready: bool,
    /// The last check failed: its message is shown in place of "Up to date".
    failed: bool,
    /// When a check last answered, so "Up to date" is only said after one did.
    checked: Option<std::time::Instant>,
    /// When a check last started, background ones included. Opening the window checks again
    /// once this is old, so an update shows without waiting for the hourly check or a restart.
    attempted: std::time::Instant,
    focused: bool,
    /// The app icon for About, drawn at the screen's pixel density.
    icon: Option<(f32, egui::TextureHandle)>,
    pub open: bool,
}
impl Drop for Panel {
    fn drop(&mut self) {*self.stop.0.lock().unwrap()=true;self.stop.1.notify_all();}
}
impl Panel {
    pub fn new(ctx:egui::Context) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut panel = Self {
            tx,
            rx,
            release: None,
            stop:Arc::default(),
            ready: None,
            busy: false,
            fallback: false,
            message: String::new(),
            install_when_ready: false,
            failed: false,
            checked: None,
            attempted: std::time::Instant::now(),
            focused: true,
            icon: None,
            open: false,
        };
        // Review captures: an updates-<state>-sample page opens the dialog in that state;
        // SECPAR_REVIEW_UPDATES=<state> sets it behind any other page (header pill, General).
        if cfg!(feature = "ui-review") {
            let page = std::env::var("SECPAR_REVIEW_PAGE").unwrap_or_default();
            panel.open = page.starts_with("updates-");
            let state = std::env::var("SECPAR_REVIEW_UPDATES").ok()
                .or_else(|| page.strip_prefix("updates-").map(|p| p.trim_end_matches("-sample").to_string()))
                .unwrap_or_else(|| "none".into());
            match state.as_str() {
                "none" => panel.checked = Some(std::time::Instant::now() - Duration::from_secs(240)),
                "unchecked" => {}
                "checking" => { panel.busy = true; panel.message = "Checking…".into(); }
                "failed" => { panel.failed = true; panel.message = "Couldn't check for updates".into(); }
                "limit" => { panel.failed = true; panel.message = "Too many checks, try later".into(); }
                _ => panel.release = Some(Release { tag: "v4.2.18".into(), url: String::new(), hash: String::new(), size: 100 }),
            }
        }
        if !cfg!(feature="ui-review") {
            let tx=panel.tx.clone();let stop=panel.stop.clone();
            std::thread::spawn(move|| {
                let Ok(runtime)=tokio::runtime::Builder::new_current_thread().enable_all().build() else {return};
                loop {
                    if *stop.0.lock().unwrap(){break;}
                    let result=runtime.block_on(check());
                    if *stop.0.lock().unwrap(){break;}
                    if tx.send(ResultEvent::BackgroundChecked(result)).is_err(){break;}
                    ctx.request_repaint();
                    let (stopped,_)=stop.1.wait_timeout_while(stop.0.lock().unwrap(),Duration::from_secs(3600),|stopped|!*stopped).unwrap();
                    if *stopped {break;}
                }
            });
        }
        panel
    }
    fn start_check(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.failed = false;
        self.attempted = std::time::Instant::now();
        self.message = "Checking…".into();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let stop=self.stop.clone();
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| "Could not start updater".into())
                .and_then(|rt| rt.block_on(check()));
            if *stop.0.lock().unwrap() {return;}
            let _ = tx.send(ResultEvent::Checked(result));
            ctx.request_repaint();
        });
    }
    /// Windows: the hosting service runs as SYSTEM, so it downloads, checks and installs the
    /// release itself without a prompt, and the new server opens this window again afterwards.
    #[cfg(windows)]
    fn start_silent_install(&mut self, ctx: &egui::Context) {
        let Some(release) = self.release.clone() else { return };
        self.busy = true;
        self.message = "Installing…".into();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|_| "Could not start updater".to_string())
                .and_then(|rt| rt.block_on(crate::local_host::call_for("install_update", json!({"tag": release.tag, "reopen": true}), 240)))
                .map(|v| v.as_str().unwrap_or_default().to_string());
            let _ = tx.send(ResultEvent::Installed(result));
            ctx.request_repaint();
        });
    }
    pub fn tick(&mut self, ctx: &egui::Context) {
        // Coming back to the window checks again when the last check is a quarter hour old.
        let focused = ctx.input(|i| i.focused);
        if focused && !self.focused && !self.busy && self.release.is_none() && !cfg!(feature = "ui-review")
            && self.attempted.elapsed() > Duration::from_secs(900) {
            self.attempted = std::time::Instant::now();
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            let stop = self.stop.clone();
            std::thread::spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                let result = rt.block_on(check());
                if *stop.0.lock().unwrap() { return; }
                let _ = tx.send(ResultEvent::BackgroundChecked(result));
                ctx.request_repaint();
            });
        }
        self.focused = focused;
        while let Ok(event) = self.rx.try_recv() {
            let background=matches!(&event,ResultEvent::BackgroundChecked(_));
            if background && self.busy {continue;}
            if !background {self.busy=false;}
            if matches!(&event, ResultEvent::Checked(_) | ResultEvent::BackgroundChecked(_)) { self.attempted = self.attempted.max(std::time::Instant::now() - Duration::from_secs(60)); }
            match event {
                // A background check that fails says nothing; a check that was asked for does.
                ResultEvent::BackgroundChecked(Err(_)) => {}
                ResultEvent::Checked(Ok(release)) | ResultEvent::BackgroundChecked(Ok(release)) => {
                    self.failed = false;
                    self.checked = Some(std::time::Instant::now());
                    self.message = String::new();
                    if self.release.as_ref().map(|r| &r.tag) != release.as_ref().map(|r| &r.tag) {
                        self.ready = None;
                    }
                    self.release = release;
                }
                ResultEvent::Downloaded(Ok(path)) => {
                    self.ready = Some(path);
                    self.message = "Downloaded".into();
                }
                ResultEvent::Installed(Ok(version)) => {
                    // The installer closes this window. Stay busy until it does.
                    self.busy = true;
                    self.message = format!("Installing {}…", shown(&version));
                }
                ResultEvent::Installed(Err(e)) => {
                    // The full installer asks for approval on a screen a stream cannot show, and
                    // removes the old version first: only offer it to someone at this PC.
                    self.fallback = true;
                    self.message = e;
                }
                ResultEvent::Checked(Err(e)) | ResultEvent::Downloaded(Err(e)) => { self.failed = true; self.message = e; }
            }
        }
        ctx.request_repaint_after(Duration::from_secs(60));
    }
    /// One line for where updates stand, said the same way in the header, General and the dialog.
    /// The bool asks for a spinner beside it.
    fn state(&self) -> (String, egui::Color32, bool) {
        use crate::design;
        if self.busy { return (self.message.clone(), design::MUTED, true); }
        if self.failed { return (self.message.clone(), design::WARN, false); }
        if self.release.is_some() { return ("Update ready".into(), design::ACCENT, false); }
        if self.checked.is_some() { ("Up to date".into(), design::MUTED, false) } else { ("Not checked yet".into(), design::MUTED, false) }
    }
    fn icon(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let scale = ctx.pixels_per_point();
        if self.icon.as_ref().is_none_or(|(s, _)| *s != scale) {
            let px = (52. * scale).round().max(1.) as u32;
            let image = image::load_from_memory(include_bytes!("../../assets/branding/secpar-icon.png"))
                .expect("Secpar icon").resize_exact(px, px, image::imageops::FilterType::Lanczos3).to_rgba8();
            let texture = ctx.load_texture("Secpar icon", egui::ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize], image.as_raw()), egui::TextureOptions::LINEAR);
            self.icon = Some((scale, texture));
        }
        self.icon.as_ref().map(|(_, t)| t.id()).unwrap()
    }
    /// Settings, General, About: the icon and logo, the version, the update check and help.
    pub fn about_ui(&mut self, ui: &mut egui::Ui, wordmark: egui::TextureId) {
        use crate::design;
        let (state, colour, spinning) = self.state();
        let icon = self.icon(ui.ctx());
        design::group(ui, "About", |ui| {
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 64.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.image((icon, egui::vec2(52., 52.)));
                ui.add_space(6.);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.;
                    ui.horizontal(|ui| {
                        ui.image((wordmark, egui::vec2(112., 27.)));
                        ui.label(egui::RichText::new(shown(CURRENT)).font(design::display(18.)).color(design::TEXT));
                    });
                    ui.horizontal(|ui| {
                        if spinning { ui.add(egui::Spinner::new().size(11.)); }
                        ui.label(egui::RichText::new(state).size(12.).color(colour));
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // The one mint button on this page, and only while an update waits.
                    let size = egui::vec2(104., design::CONTROL);
                    if let Some(r) = &self.release {
                        if ui.add(design::pill(&format!("Install {}", shown(&r.tag)), true).min_size(size)).clicked() { self.open = true; }
                    } else if ui.add_enabled(!self.busy, design::pill("Check now", false).min_size(size)).clicked() {
                        self.start_check(ui.ctx());
                    }
                });
            });
            design::row(ui, "Help", |ui| {
                if ui.add(design::pill("Open help", false).min_size(egui::vec2(104., design::CONTROL))).clicked() { let _ = open::that("https://secpar.win/help/"); }
            });
        });
    }
    /// The header's Updates pill, beside Hosting. Pressing it opens the dialog and checks at once.
    pub fn button(&mut self, ui: &mut egui::Ui) {
        use crate::design;
        let (text, tint, outlined) = self.button_text();
        if design::status_pill(ui, crate::icons::Icon::Download, self.busy, &text, tint, outlined).clicked() {
            self.open = true;
            if self.release.is_none() { self.start_check(ui.ctx()); }
        }
    }
    fn button_text(&self) -> (String, egui::Color32, bool) {
        use crate::design;
        // One width in every state, so the tabs beside it never shift: a spinner stands in for the
        // glyph while checking, and the dialog names the version.
        if self.release.is_some() { ("Update".into(), design::ACCENT, true) }
        else if self.failed { ("Updates".into(), design::WARN, false) }
        else { ("Updates".into(), design::MUTED, false) }
    }
    /// The pill's width now, for the room the header keeps at its right.
    pub fn button_width(&self, ui: &egui::Ui) -> f32 {
        let text = self.button_text().0;
        ui.fonts_mut(|f| f.layout_no_wrap(text, egui::FontId::proportional(13.), egui::Color32::WHITE)).size().x + 34.
    }
    /// The downloaded installer runs; this copy ends where it has to for the files to be replaced.
    fn install_ready(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        self.message = match launch_installer(path) {
            Ok(()) => {
                #[cfg(target_os = "linux")]
                crate::tray::quit(ctx);
                #[cfg(windows)]
                if portable() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    std::thread::spawn(|| { std::thread::sleep(Duration::from_millis(1500)); std::process::exit(0); });
                }
                #[cfg(target_os = "macos")]
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    std::thread::spawn(|| { std::thread::sleep(Duration::from_millis(1500)); std::process::exit(0); });
                }
                let _ = ctx;
                if packaged() && cfg!(target_os = "linux") { "Enter your password".into() }
                else if cfg!(windows) && !portable() { "Approve the installer".into() }
                else { "Restarting…".into() }
            }
            Err(e) => e,
        };
    }
    fn start_download(&mut self, ctx: &egui::Context) {
        let Some(r) = self.release.clone() else { return };
        self.busy = true;
        self.install_when_ready = true;
        self.message = "Downloading…".into();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|_| "Could not start updater".into()).and_then(|rt| rt.block_on(download(r)));
            let _ = tx.send(ResultEvent::Downloaded(result));
            ctx.request_repaint();
        });
    }
    /// `watching`: who is connected to this computer now. Installing restarts the host too, so
    /// they are named before anyone presses Install.
    pub fn window(&mut self, ctx: &egui::Context, streaming: bool, watching: &[String]) {
        if !self.open {
            return;
        }
        use crate::design;
        if self.install_when_ready && !self.busy {
            if let Some(path) = self.ready.clone() { self.install_when_ready = false; self.install_ready(ctx, &path); }
        }
        let mut close = false;
        let mut install = false;
        let mut check = false;
        let modal = egui::Modal::new(egui::Id::new("updates")).frame(design::surface().inner_margin(20).corner_radius(12)).show(ctx, |ui| {
            ui.set_width(340_f32.min(ctx.content_rect().width() - 64.));
            ui.spacing_mut().item_spacing.y = 8.;
            let title = match &self.release {
                Some(r) => format!("Secpar {} is ready", shown(&r.tag)),
                None => format!("Secpar {}", shown(CURRENT)),
            };
            ui.label(egui::RichText::new(title).font(design::display(20.)).color(design::TEXT));
            // One state line: progress, a result or an error. The title already names a waiting update.
            let (state, colour, spinning) = self.state();
            if self.release.is_none() || self.busy || self.failed {
                ui.horizontal(|ui| {
                    if spinning { ui.add(egui::Spinner::new().size(12.)); }
                    ui.label(egui::RichText::new(state).size(13.).color(colour));
                });
            }
            if self.release.is_some() {
                if streaming { ui.label(egui::RichText::new("In a stream").size(13.).color(design::WARN)); }
                if !watching.is_empty() {
                    ui.label(egui::RichText::new(format!("Connected now: {}", watching.join(", "))).size(13.).color(design::WARN));
                }
            }
            ui.add_space(4.);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), design::CONTROL), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.release.is_some() {
                    install = ui.add_enabled(!self.busy && !streaming, design::pill("Install and restart", true).min_size(egui::vec2(150., design::CONTROL))).clicked();
                    close = ui.add(design::pill("Later", false).min_size(egui::vec2(88., design::CONTROL))).clicked();
                } else {
                    close = ui.add(design::pill("Close", false).min_size(egui::vec2(88., design::CONTROL))).clicked();
                    if ui.add_enabled(!self.busy, design::pill(if self.checked.is_none() && !self.failed { "Check now" } else { "Check again" }, false).min_size(egui::vec2(110., design::CONTROL))).clicked() { check = true; }
                }
            });
        });
        if install {
            if let Some(path) = self.ready.clone() {
                self.install_ready(ctx, &path);
            } else {
                // Windows: the hosting service installs it without a prompt. A portable copy and the
                // other systems download the package and run it themselves.
                #[cfg(windows)]
                if !self.fallback && !portable() { self.start_silent_install(ctx); } else { self.start_download(ctx); }
                #[cfg(not(windows))]
                self.start_download(ctx);
            }
        }
        if check { self.start_check(ctx); }
        if close || (modal.should_close() && !self.busy) { self.open = false; }
    }
}
/// A release tag as people read it: "v4.2.8" is "4.2.8", "v4.2.0-r69" is "4.2.0 r69".
fn shown(tag: &str) -> String {
    let t = tag.trim_start_matches('v');
    let t = t.split_once("-secpar-desktop-dev.").map(|(b, n)| format!("{b} dev {n}")).unwrap_or_else(|| t.to_string());
    t.replace('-', " ")
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_update_replaces_the_app_it_runs_from() {
        let exe = std::path::Path::new("/Applications/Secpar.app/Contents/MacOS/SecparDesktop");
        assert_eq!(mac_bundle_of(exe).as_deref(), Some(std::path::Path::new("/Applications/Secpar.app")));
        assert!(mac_bundle_of(std::path::Path::new("/tmp/target/release/secpar-desktop")).is_none());
        assert_eq!(asset_name().map(|n| n.starts_with("Secpar-macOS-") && n.ends_with(".tar.gz")), Some(true));
    }
    #[test]
    fn a_respin_tag_reads_as_a_newer_revision() {
        assert!(version("v4.2.0-r70") > version("v4.2.0-r69"));
        // Mac builds before r69's respins carried a development tag; r69 itself is newer.
        assert!(version("v4.2.0-r69") > version("v4.2.0-secpar-desktop-dev.69"));
    }
    #[test]
    fn a_portable_copy_is_found_by_its_mark() {
        let dir = std::env::temp_dir().join(format!("secpar-portable-test-{}", std::process::id()));
        let bin = dir.join("Secpar/usr/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let root = dir.join("Secpar");
        assert_eq!(portable_root_of(&bin.join("secpar-desktop")), None);
        std::fs::write(root.join(PORTABLE_MARK), "").unwrap();
        assert_eq!(portable_root_of(&bin.join("secpar-desktop")), Some(root.clone()));
        assert_eq!(portable_root_of(&root.join("secpar-desktop.exe")), Some(root.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn messages_use_one_ellipsis_character() {
        assert!(!include_str!("updates.rs").contains(concat!("update", "...")));
    }
    fn release(tag: &str, name: &str) -> Value {
        json!({"tag_name":tag,"assets":[{"name":name,"browser_download_url":format!("https://github.com/modnite/Secpar/releases/download/{tag}/{name}"),"digest":format!("sha256:{}","a".repeat(64)),"size":100}]})
    }
    #[test]
    fn filters_product_platform_and_channel() {
        let name = "Secpar-Windows-x64-setup.exe";
        let releases = json!([
            release("v0.1.0-secpar-desktop-dev.15", name),
            release("v0.1.0-secpar-desktop-dev.7", name),
            release("v3.0.3-secpar-host-preview.99", name),
            release("v0.1.0-secpar-desktop-dev.99", "client.exe")
        ]);
        assert_eq!(
            select(&releases, name, "v0.1.0-secpar-desktop-dev.6")
                .unwrap()
                .tag,
            "v0.1.0-secpar-desktop-dev.15"
        );
        assert!(select(&releases, name, "v0.1.0").is_none());
    }
    #[test]
    fn rejects_untrusted_or_unverified_assets() {
        let name = "Secpar-Windows-x64-setup.exe";
        let mut r = release("v0.1.0-secpar-desktop-dev.7", name);
        r["assets"][0]["browser_download_url"] = json!("https://evil.example/installer.exe");
        assert!(select(&json!([r]), name, "v0.1.0-secpar-desktop-dev.6").is_none());
        let mut r = release("v0.1.0-secpar-desktop-dev.7", name);
        r["assets"][0]["digest"] = Value::Null;
        assert!(select(&json!([r]), name, "v0.1.0-secpar-desktop-dev.6").is_none());
    }
    #[test]
    fn release_versions_upgrade_legacy_previews_and_follow_user_scheme() {
        assert!(version("v3.1.0") > version("v0.1.0-secpar-desktop-dev.99"));
        assert!(version("v3.1.1") > version("v3.1.0"));
        assert!(version("v3.2.0") > version("v3.1.99"));
        assert!(version("v4.0.0") > version("v3.99.99"));
        assert!(version("v4.2.0-r1") > version("v4.2.0"));
        assert!(version("v4.2.0-r2") > version("v4.2.0-r1"));
        assert!(version("v4.2.1") > version("v4.2.0-r9"));
        assert!(version("v4.2.0-rx").is_none());
    }
    #[test]
    fn stable_beats_same_version_preview() {
        assert!(version("v0.1.0") > version("v0.1.0-secpar-desktop-dev.999"));
    }
    #[tokio::test]
    async fn downloaded_bytes_must_match_length_and_hash() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _ = rustls::crypto::ring::default_provider().install_default();
        for valid in [true, false] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/test", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 4096];
                let _ = socket.read(&mut request).await;
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                    )
                    .await
                    .unwrap();
            });
            let release = Release {
                tag: "test".into(),
                url,
                hash: if valid {
                    format!("{:x}", Sha256::digest(b"hello"))
                } else {
                    "0".repeat(64)
                },
                size: 5,
            };
            let result = download(release).await;
            server.await.unwrap();
            if valid {
                let path = result.unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), b"hello");
                std::fs::remove_file(path).unwrap();
            } else {
                assert!(result.is_err());
            }
        }
    }
    #[tokio::test]
    async fn rides_out_server_errors_then_gives_up() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _ = rustls::crypto::ring::default_provider().install_default();
        for (failures, ok) in [(2usize, true), (9, false)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/feed", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let mut served = 0usize;
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut request = [0u8; 4096];
                    let _ = socket.read(&mut request).await;
                    let reply: &[u8] = if served < failures {
                        b"HTTP/1.1 503 Service Unavailable
Content-Length: 0
Connection: close

"
                    } else {
                        b"HTTP/1.1 200 OK
Content-Length: 2
Connection: close

[]"
                    };
                    served += 1;
                    let _ = socket.write_all(reply).await;
                }
                served
            });
            let result = get(&url, None, Duration::ZERO).await;
            assert_eq!(result.is_ok(), ok);
            server.abort();
        }
    }
}
