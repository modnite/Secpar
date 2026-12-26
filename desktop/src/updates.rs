//! Product-specific update discovery and user-approved installation.
use eframe::egui;
use secpar_update::{fetch, patch, release::{self, Asset}};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    time::Duration,
    sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex, Condvar},
};
use tokio::sync::mpsc;
pub const CURRENT: &str = env!("SECPAR_RELEASE_TAG");
/// A copy started again after an update that didn't work gets this, and the version if it's known.
const FAILED: &str = "--update-failed";
#[derive(Clone, Debug)]
struct Release {
    tag: String,
    file: Asset,
    /// From this version to that one, when the release has it.
    patch: Option<Asset>,
}
const INSTALLING: &str = "Installing…";
/// How far a download is: bytes there, and bytes in all (0 when nothing is downloading).
#[derive(Default)]
struct Progress { done: AtomicU64, total: AtomicU64 }
impl Progress {
    fn set(&self, done: u64, total: u64) {
        self.done.store(done, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }
    fn get(&self) -> Option<(u64, u64)> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed).min(total), total))
    }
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
/// Updates come as the Arch package and pacman installs them: for the package itself (under /usr),
/// and for an AppImage on a computer that has the package too. Updated each on its own, the two
/// drift apart, and whichever one the menu or sign-in opens looks like an old version come back.
fn packaged() -> bool {
    if !cfg!(target_os = "linux") || portable() { return false; }
    if std::env::var_os("APPIMAGE").is_some() { return Path::new(PACKAGE).is_file() && Path::new("/usr/bin/pacman").is_file(); }
    std::env::current_exe().is_ok_and(|p| p.starts_with("/usr/"))
}
/// The program of the Arch package.
const PACKAGE: &str = "/usr/bin/secpar-desktop";
/// The version of the installed Arch package.
#[cfg(target_os = "linux")]
fn package_version() -> Option<Version> {
    if !Path::new(PACKAGE).is_file() { return None; }
    let out = std::process::Command::new("/usr/bin/pacman").args(["-Q", "secpar"]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    package_line(std::str::from_utf8(&out.stdout).ok()?)
}
/// "secpar 4.4.3-1", or "secpar 4.2.0.r28-1" (see archpkg.py).
#[cfg(target_os = "linux")]
fn package_line(line: &str) -> Option<Version> {
    let (number, _) = line.trim().strip_prefix("secpar ")?.rsplit_once('-')?;
    version(&format!("v{}", number.replace(".r", "-r")))
}
/// Before anything else on Linux: one copy is in charge, whichever was opened. An AppImage makes way
/// for an Arch package that is as new or newer, and so does a portable copy opened at sign-in. The
/// package, or else the installed AppImage, is what sign-in opens. This comes before the check for a
/// running copy, so that opening the package puts things right even while an old copy runs.
#[cfg(target_os = "linux")]
pub fn settle_copies() {
    let image = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let at_sign_in = std::env::args().any(|a| a == "--hidden");
    if (image.is_some() || (at_sign_in && portable())) && version(CURRENT).is_some_and(|this| package_version().is_some_and(|p| p >= this)) {
        use std::os::unix::process::CommandExt;
        let mut package = std::process::Command::new(PACKAGE);
        for name in ["LD_LIBRARY_PATH", "APPDIR", "APPIMAGE", "ARGV0", "OWD"] { package.env_remove(name); }
        // Only comes back if the package can't be started; this copy opens then.
        eprintln!("secpar: package: {}", package.args(std::env::args_os().skip(1)).exec());
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return };
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".local/share"));
    let package = image.is_none() && packaged();
    secpar_host_linux::backend::settle_login_entry(package || image.is_some_and(|i| i == data.join("secpar/Secpar.AppImage")));
    if package { show_package_entry(&data, &home); }
}
/// A menu entry left by an AppImage or an old per-user install has the package's name and hides it.
/// The old copy's own file stays.
#[cfg(target_os = "linux")]
fn show_package_entry(data: &Path, home: &Path) {
    let applications = data.join("applications");
    let entry = applications.join("com.secpar.desktop.desktop");
    let Ok(text) = std::fs::read_to_string(&entry) else { return };
    if !hides_package(&text, data, home) || std::fs::remove_file(&entry).is_err() { return; }
    eprintln!("secpar: removed the menu entry of another copy");
    let quiet = |program: &str, args: &[&std::ffi::OsStr]| {
        let _ = std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    };
    quiet("update-desktop-database", &[applications.as_os_str()]);
    quiet("kbuildsycoca6", &["--noincremental".as_ref()]);
}
/// Whether a menu entry is one that appimage-install.sh or install-user.sh wrote.
#[cfg(target_os = "linux")]
fn hides_package(text: &str, data: &Path, home: &Path) -> bool {
    text.lines().filter_map(|l| l.strip_prefix("Exec=")).any(|exec| {
        let program = Path::new(exec.trim().trim_matches('"'));
        program == data.join("secpar/Secpar.AppImage") || program == home.join(".local/bin/secpar-desktop")
    })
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
/// The release file for this copy.
fn asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") if portable() => Some("Secpar-Windows-x64-portable.zip"),
        ("windows", "x86_64") => Some("Secpar-Windows-x64-setup.exe"),
        ("linux", "x86_64") if portable() => Some("Secpar-Linux-x64-portable.tar.gz"),
        ("linux", "x86_64") if packaged() => Some("Secpar-Linux-x64.pkg.tar.zst"),
        // Reserved for unified packages, never select the old client-only archives.
        ("linux", "x86_64") => Some("Secpar-Linux-x64.AppImage"),
        // The same archives the site offers; the update replaces the Secpar.app it runs from.
        #[cfg(target_os = "macos")]
        ("macos", arch) => crate::mac_update::asset(arch, crate::mac_update::rosetta()),
        _ => None,
    }
}
/// This copy's entry in the website's releases.json (cloud/site/generate-downloads.mjs).
fn site_key(name: &str) -> &'static str {
    match name {
        "Secpar-Windows-x64-setup.exe" => "windows",
        "Secpar-Windows-x64-portable.zip" => "windows-portable",
        "Secpar-Linux-x64.AppImage" => "linux",
        "Secpar-Linux-x64-portable.tar.gz" => "linux-portable",
        "Secpar-Linux-x64.pkg.tar.zst" => "arch",
        "Secpar-macOS-Intel.tar.gz" => "mac-x64",
        _ => "mac-arm64",
    }
}
/// Whether someone on `current` is offered `tag`: newer, and never a preview after a release.
fn newer(tag: &str, current: &str) -> bool {
    match (version(tag), version(current)) {
        (Some(v), Some(current)) => v > current && (v.1 || !current.1),
        _ => false,
    }
}
fn select(body: &Value, name: &str, current: &str) -> Option<Release> {
    body.as_array()?
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str().filter(|t| newer(t, current))?;
            let file = release::asset(r, name, 500_000_000)?;
            Some((version(tag)?, Release { tag: tag.into(), file, patch: release::patch(r, name, current) }))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r)
}
/// The website says in 2 KB whether there is anything newer. If there is, GitHub gives that one
/// release. GitHub's list of every release is only asked when one of them doesn't answer.
async fn check() -> Result<Option<Release>, String> {
    let Some(name) = asset_name() else {
        return Ok(None);
    };
    let site = fetch::json(release::SITE, 100_000, 2).await.unwrap_or_default();
    if let Some(tag) = release::site_tag(&site, site_key(name)) {
        if !newer(&tag, CURRENT) {
            return Ok(None);
        }
        // A version this macOS can't run isn't offered.
        #[cfg(target_os = "macos")]
        if let (Some(need), Some(have)) = (release::site_minimum(&site, site_key(name)), crate::mac_update::system()) {
            if crate::mac_update::too_old(&have, need) { return Ok(None); }
        }
        if let Some(url) = release::tag_url(&tag) {
            if let Ok(one) = fetch::json(&url, 1_000_000, 4).await {
                if let Some(found) = select(&json!([one]), name, CURRENT) {
                    return Ok(Some(found));
                }
            }
        }
    }
    let feed = fetch::json(release::FEED, 4_000_000, 4)
        .await
        .map_err(|e| if e == "403" || e == "429" { "Too many checks, try later" } else { "Couldn't check for updates" })?;
    Ok(select(&feed, name, CURRENT))
}
/// Where downloaded updates wait.
fn updates_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    return Some(std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))?
        .join("secpar/updates"));
    #[cfg(not(target_os = "linux"))]
    Some(std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Secpar/updates"))
}
/// The version a downloaded file is for: `Secpar-v4.4.1.exe`, `Secpar-v4.4.1.patch.part`, or with
/// a long number after the version, as files were named up to 4.4.0.
fn version_of_download(name: &str) -> Option<Version> {
    let mut rest = name.strip_prefix("Secpar-")?;
    for end in [".part", ".patch", ".exe", ".zip", ".tar.gz", ".pkg.tar.zst", ".pkg.tar", ".AppImage", ".tar"] {
        rest = rest.strip_suffix(end).unwrap_or(rest);
    }
    version(rest).or_else(|| rest.rsplit_once('-').filter(|(_, n)| n.len() > 12 && n.bytes().all(|b| b.is_ascii_digit())).and_then(|(tag, _)| version(tag)))
}
/// Deletes the downloads `unwanted` picks by version. Files that aren't Secpar's downloads stay.
fn remove_downloads(directory: &Path, unwanted: impl Fn(&Version) -> bool) {
    for item in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        if item.file_name().to_str().and_then(version_of_download).is_some_and(|v| unwanted(&v)) {
            let _ = std::fs::remove_file(item.path());
        }
    }
}
/// Where an installed file named in a patch is on this computer.
fn installed_file(path: &str) -> Option<PathBuf> {
    if let Some(root) = portable_root() { return Some(root.join(path)); }
    if packaged() { return Some(Path::new("/").join(path)); }
    #[cfg(target_os = "macos")]
    return Some(crate::mac_update::bundle_of(&std::env::current_exe().ok()?)?.join(path.strip_prefix("Secpar.app/")?));
    // The AppImage is one file, and the patch is made from it.
    #[cfg(not(target_os = "macos"))]
    std::env::var_os("APPIMAGE").map(PathBuf::from)
}
/// Gets the update ready to install and returns its file: rebuilt from a patch when the release has
/// one for this version and every installed file is as it came, downloaded whole otherwise.
async fn download(r: &Release, directory: &Path, locate: impl Fn(&str) -> Option<PathBuf>, progress: &Progress) -> Result<PathBuf, String> {
    std::fs::create_dir_all(directory).map_err(|_| "Could not create update folder")?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::symlink_metadata(directory).map_err(|_| "Invalid update folder")?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() { return Err("Invalid update folder".into()); }
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).map_err(|_| "Could not protect update folder")?;
    }
    // Only this version's download is kept, finished or not.
    if let Some(wanted) = version(&r.tag) { remove_downloads(directory, |v| *v != wanted); }
    let name = r.file.url.rsplit('/').next().unwrap_or_default();
    let kinds = [".pkg.tar.zst", ".tar.gz", ".zip", ".exe", ".AppImage"];
    let kind = kinds.iter().find(|k| name.ends_with(**k)).copied().unwrap_or_default();
    let whole = directory.join(format!("Secpar-{}{kind}", r.tag));
    // A download of the whole file that was already under way is finished rather than replaced.
    if let Some(small) = r.patch.as_ref().filter(|_| !fetch::matches(&whole, &r.file) && !fetch::part(&whole).exists()) {
        let path = directory.join(format!("Secpar-{}.patch", r.tag));
        progress.set(0, small.size);
        let got = fetch::download(small, &path, |done| progress.set(done, small.size)).await;
        progress.set(0, 0);
        match got {
            Ok(()) => {
                let rebuilt = directory.join(format!("Secpar-{}{}", r.tag, kind.trim_end_matches(".gz").trim_end_matches(".zst")));
                let made = std::fs::read(&path).map_err(|_| "Could not read the update".to_string())
                    .and_then(|bytes| patch::apply(&bytes, locate));
                let _ = std::fs::remove_file(&path);
                match made {
                    Ok(bytes) => {
                        if let Err(e) = std::fs::write(&rebuilt, bytes) {
                            let _ = std::fs::remove_file(&rebuilt);
                            return Err(if e.kind() == std::io::ErrorKind::StorageFull { "Not enough space" } else { "Could not save update" }.into());
                        }
                        return Ok(rebuilt);
                    }
                    Err(why) => eprintln!("update: {why}; downloading the whole file"),
                }
            }
            // The whole file would meet the same trouble. The next press goes on with the patch.
            Err(e) if e == "Download interrupted" || e == "Not enough space" => return Err(e),
            Err(e) => eprintln!("update: patch: {e}; downloading the whole file"),
        }
    }
    progress.set(0, r.file.size);
    let got = fetch::download(&r.file, &whole, |done| progress.set(done, r.file.size)).await;
    progress.set(0, 0);
    got.map(|()| whole)
}
/// A portable copy: the new version is unpacked beside the running one and started once to see that
/// it runs, then the files trade places (secpar_update::swap). Anything that fails before the end
/// leaves the copy as it was. Settings live in the user's profile, as for an installed copy.
fn place_portable_update(archive: &Path, root: &Path) -> Result<(), String> {
    use secpar_update::swap;
    let staged = swap::staging(root)?;
    let result = unpack_portable(archive, &staged).and_then(|()| {
        let program = staged.join(if cfg!(windows) { "secpar-desktop.exe" } else { "secpar" });
        if !starts(&program) { return Err("The new version doesn't start here".into()); }
        swap::swap(root)
    });
    if result.is_err() { swap::settle(root); }
    result
}
/// Runs a new version once with --warmup, which exits at once: whether it can start here at all.
fn starts(program: &Path) -> bool {
    let mut command = std::process::Command::new(program);
    command.arg("--warmup").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // no console window
    }
    let Ok(mut child) = command.spawn() else { return false };
    // Defender may scan a new program for a while the first time it runs.
    let until = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => { let _ = child.kill(); return false; }
        }
    }
}
/// The portable archive's files into `folder`, without the archive's own top folder.
#[cfg(unix)]
fn unpack_portable(archive: &Path, folder: &Path) -> Result<(), String> {
    let out = std::process::Command::new("tar").env("LC_ALL", "C").arg("-xf").arg(archive).arg("-C").arg(folder)
        .args(["--strip-components=1", "--no-same-owner"]).output().map_err(|_| "Could not unpack the update")?;
    if out.status.success() { return Ok(()); }
    Err(if String::from_utf8_lossy(&out.stderr).contains("No space left") { "Not enough space" } else { "Could not unpack the update" }.into())
}
#[cfg(windows)]
fn unpack_portable(archive: &Path, folder: &Path) -> Result<(), String> {
    let zip = std::fs::read(archive).map_err(|_| "Could not read the update")?;
    for entry in crate::unzip::files(&zip).ok_or("Update file damaged")? {
        let target = crate::unzip::target(folder, &entry.name).ok_or("Update file damaged")?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| secpar_update::swap::place_error(&e))?;
        }
        std::fs::write(&target, &entry.data).map_err(|e| secpar_update::swap::place_error(&e))?;
    }
    Ok(())
}
/// Opens the version that was just put in place; it waits for this one to close.
fn start_portable(root: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let started = std::process::Command::new(root.join("secpar-desktop.exe")).arg("--restarted").spawn();
    #[cfg(not(windows))]
    let started = std::process::Command::new("/bin/sh")
        .args(["-c", "n=0; while kill -0 \"$1\" 2>/dev/null; do n=$((n+1)); [ \"$n\" -lt 200 ] || exit 1; sleep 0.1; done
exec setsid -f \"$2/secpar\" --restarted </dev/null >/dev/null 2>&1", "secpar-update", &std::process::id().to_string()])
        .arg(root).spawn();
    if started.is_err() {
        secpar_update::swap::undo(root)?;
        return Err("Could not start the update".into());
    }
    Ok(())
}
static PUT_BACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When a portable copy starts: throws away what the last update replaced, or puts it back if that
/// update was cut off halfway. Only the one running copy may call this.
pub fn settle_portable_files() {
    let Some(root) = portable_root() else { return };
    if secpar_update::swap::settle(&root) { PUT_BACK.store(true, Ordering::Relaxed); }
    // Up to 4.4.0 the replaced files were left beside the new ones.
    #[cfg(windows)]
    {
        fn sweep(dir: &Path, depth: u32) {
            let Ok(items) = std::fs::read_dir(dir) else { return };
            for item in items.flatten() {
                let path = item.path();
                if path.is_dir() && depth < 3 {
                    sweep(&path, depth + 1);
                } else if path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".old")).and_then(|n| n.rsplit_once('.'))
                    .is_some_and(|(_, pid)| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit())) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        sweep(&root, 0);
    }
}
/// The update that didn't work, for the update row: one that put the old version back before this
/// start, or one Windows Setup rolled back.
fn failed_update() -> Option<String> {
    if let Some(text) = failed_text(std::env::args()) { return Some(text); }
    #[cfg(windows)]
    if let Some(v) = rolled_back_version() {
        let tag = format!("v{v}");
        if newer(&tag, CURRENT) { return Some(format!("{} didn't install", shown(&tag))); }
    }
    PUT_BACK.load(Ordering::Relaxed).then(|| "Update didn't install".into())
}
/// What FAILED and the words after it say: the version, and on a Mac the macOS it needs.
fn failed_text(args: impl Iterator<Item = String>) -> Option<String> {
    let mut args = args.skip_while(|a| a != FAILED);
    args.next()?;
    let Some(tag) = args.next().filter(|v| version(v).is_some()) else { return Some("Update didn't install".into()) };
    Some(match args.next().filter(|n| n.starts_with(|c: char| c.is_ascii_digit())) {
        Some(needs) => format!("{} needs macOS {needs}", shown(&tag)),
        None => format!("{} didn't install", shown(&tag)),
    })
}
/// Windows Setup notes the version it had to take back out, without the v.
#[cfg(windows)]
fn rolled_back_version() -> Option<String> {
    use windows::{core::w, Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ}};
    let mut text = [0u16; 64];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: the buffer and its size in bytes belong together and outlive the call.
    let read = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("Software\\modnite\\Secpar"), w!("FailedVersion"), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
    read.is_ok().then(|| String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1).min(text.len())]))
}
/// Installs `tag` from its downloaded file. A portable copy's files are already in place by now.
fn launch_installer(path: &Path, tag: &str) -> Result<(), String> {
    if let Some(root) = portable_root() {
        return start_portable(&root);
    }
    let _ = tag;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(|_| "Could not prepare the update")?;
        if packaged() {
            // Once this process has ended: pacman installs the package after the system password
            // prompt, and Secpar opens again, the old version if the prompt was cancelled.
            const SCRIPT: &str = "n=0; while kill -0 \"$1\" 2>/dev/null; do n=$((n+1)); [ \"$n\" -lt 200 ] || exit 1; sleep 0.1; done
pkexec /usr/bin/pacman -U --noconfirm \"$2\" && exec /usr/bin/secpar-desktop --restarted
exec \"$4\" --restarted --update-failed \"$3\"";
            std::process::Command::new("/bin/sh")
                .args(["-c", SCRIPT, "secpar-update", &std::process::id().to_string()])
                .arg(path).arg(tag).arg(std::env::var_os("APPIMAGE").unwrap_or_else(|| PACKAGE.into()))
                // From an AppImage the package must not take itself for one.
                .env_remove("LD_LIBRARY_PATH").env_remove("APPDIR").env_remove("APPIMAGE").env_remove("ARGV0").env_remove("OWD")
                .spawn()
                .map_err(|_| "Could not start the update")?;
            return Ok(());
        }
        // The new AppImage installs itself and opens. If it can't, this one opens again.
        const SCRIPT: &str = "\"$2\" --install --replace \"$1\" && exit 0
[ -n \"$4\" ] || exit 1
exec env -u LD_LIBRARY_PATH -u APPDIR -u APPIMAGE -u ARGV0 -u OWD setsid -f \"$4\" --restarted --update-failed \"$3\" </dev/null >/dev/null 2>&1";
        std::process::Command::new("/bin/sh")
            .args(["-c", SCRIPT, "secpar-update", &std::process::id().to_string()])
            .arg(path).arg(tag).arg(std::env::var_os("APPIMAGE").unwrap_or_default())
            .spawn().map_err(|_| "Could not start the update")?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        crate::mac_update::launch(path, tag)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    open::that(path).map_err(|_| "Could not start the installer".into())
}
enum ResultEvent {
    Checked(Result<Option<Release>, String>),
    BackgroundChecked(Result<Option<Release>,String>),
    /// Ready to install: the update's file, and for a portable copy its files are in place too.
    Downloaded(Result<PathBuf, String>),
    /// The hosting service could not install it. When it can, the installer closes this window.
    #[cfg(windows)]
    InstallFailed(String),
}
pub struct Panel {
    tx: mpsc::UnboundedSender<ResultEvent>,
    rx: mpsc::UnboundedReceiver<ResultEvent>,
    release: Option<Release>,
    stop:Arc<(Mutex<bool>,Condvar)>,
    ready: Option<PathBuf>,
    busy: bool,
    /// The silent install failed, so the downloaded installer is offered instead.
    #[cfg(windows)]
    fallback: bool,
    message: String,
    progress: Arc<Progress>,
    /// What the last update that didn't work left to say, until the next try.
    notice: Option<String>,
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
            #[cfg(windows)]
            fallback: false,
            message: String::new(),
            progress: Arc::default(),
            notice: failed_update(),
            install_when_ready: false,
            failed: false,
            checked: None,
            attempted: std::time::Instant::now(),
            focused: true,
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
                "long" => { panel.failed = true; panel.message = "Secpar can't replace itself in /Applications. The update opened in Finder: move its Secpar to that folder.".into(); }
                "limit" => { panel.failed = true; panel.message = "Too many checks, try later".into(); }
                _ => {
                    panel.release = Some(Release { tag: "v4.2.18".into(), file: Asset { url: String::new(), sha256: String::new(), size: 100 }, patch: None });
                    if state == "downloading" { panel.busy = true; panel.progress.set(6_600_000, 10_628_543); }
                    if state == "installing" { panel.busy = true; panel.message = INSTALLING.into(); }
                    if state == "undone" { panel.notice = Some("4.2.18 didn't install".into()); }
                }
            }
        }
        if !cfg!(feature="ui-review") {
            let tx=panel.tx.clone();let stop=panel.stop.clone();
            std::thread::spawn(move|| {
                // What this version and older ones were installed from isn't needed any more.
                if let (Some(directory), Some(current)) = (updates_dir(), version(CURRENT)) { remove_downloads(&directory, |v| *v <= current); }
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
        self.failed = false;
        self.notice = None;
        self.message = INSTALLING.into();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let progress = self.progress.clone();
        std::thread::spawn(move || {
            let why = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt.block_on(silent_install(&release.tag, &progress, &ctx)),
                Err(_) => "Could not start updater".into(),
            };
            progress.set(0, 0);
            let _ = tx.send(ResultEvent::InstallFailed(why));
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
                    self.message.clear();
                }
                #[cfg(windows)]
                ResultEvent::InstallFailed(e) => {
                    // The full installer asks for approval on a screen a stream cannot show, and
                    // removes the old version first: only offer it to someone at this PC.
                    self.fallback = true;
                    self.failed = true;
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
        if let (true, Some(_), Some(r)) = (self.busy, self.progress.get(), &self.release) { return (format!("Downloading {}", shown(&r.tag)), design::c().muted, false); }
        if self.busy { return (self.message.clone(), design::c().muted, true); }
        if self.failed { return (self.message.clone(), design::c().warn, false); }
        if let Some(notice) = &self.notice { return (notice.clone(), design::c().warn, false); }
        if self.release.is_some() { return ("Update ready".into(), design::c().accent, false); }
        if self.checked.is_some() { ("Up to date".into(), design::c().muted, false) } else { ("Not checked yet".into(), design::c().muted, false) }
    }
    /// The bar of a running download, with how much of it is there.
    fn progress_ui(&self, ui: &mut egui::Ui) {
        use crate::design;
        let Some((done, total)) = self.progress.get().filter(|_| self.busy) else { return };
        design::progress(ui, done as f32 / total as f32);
        ui.horizontal(|ui| {
            let small = |text: String| egui::RichText::new(text).size(12.).color(design::c().muted);
            ui.label(small(format!("{}%", done * 100 / total)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(small(amount(done, total))));
        });
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    /// Settings, General, About: the logo, the version, the update check and help.
    pub fn about_ui(&mut self, ui: &mut egui::Ui, wordmark: egui::TextureId) {
        use crate::design;
        let (state, colour, spinning) = self.state();
        design::group(ui, "About", |ui| {
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 64.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.;
                    ui.horizontal(|ui| {
                        ui.image((wordmark, egui::vec2(112., 27.)));
                        ui.label(egui::RichText::new(shown(CURRENT)).font(design::display(18.)).color(design::c().text));
                    });
                    ui.horizontal(|ui| {
                        ui.set_max_width((ui.available_width() - 120.).max(80.));
                        if spinning { ui.add(egui::Spinner::new().size(11.)); }
                        ui.add(egui::Label::new(egui::RichText::new(state).size(12.).color(colour)).wrap());
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // The one mint button on this page, and only while an update waits.
                    let size = egui::vec2(104., design::CONTROL);
                    if let Some(r) = &self.release {
                        if ui.add_enabled(!self.busy, design::pill(&format!("Install {}", shown(&r.tag)), true).min_size(size)).clicked() { self.open = true; }
                    } else if ui.add_enabled(!self.busy, design::pill("Check now", false).min_size(size)).clicked() {
                        self.start_check(ui.ctx());
                    }
                });
            });
            self.progress_ui(ui);
            design::row(ui, "Help", |ui| {
                if ui.add(design::pill("Open help", false).min_size(egui::vec2(104., design::CONTROL))).clicked() { let _ = open::that("https://secpar.win/help/"); }
            });
        });
    }
    /// The header's Updates pill, beside Hosting. Pressing it opens the dialog and checks at once.
    pub fn button(&mut self, ui: &mut egui::Ui, glyph_only: bool) {
        use crate::design;
        let (text, tint, outlined) = self.button_text();
        if design::status_pill(ui, crate::icons::Icon::Download, self.busy, &text, tint, outlined, glyph_only).clicked() {
            self.open = true;
            if self.release.is_none() { self.start_check(ui.ctx()); }
        }
    }
    fn button_text(&self) -> (String, egui::Color32, bool) {
        use crate::design;
        // One width in every state, so the tabs beside it never shift: a spinner stands in for the
        // glyph while checking, and the dialog names the version.
        if self.release.is_some() { ("Update".into(), design::c().accent, true) }
        else if self.failed { ("Updates".into(), design::c().warn, false) }
        else { ("Updates".into(), design::c().muted, false) }
    }
    /// The pill's width now, for the room the header keeps at its right.
    pub fn button_width(&self, ui: &egui::Ui) -> f32 {
        let text = self.button_text().0;
        ui.fonts_mut(|f| f.layout_no_wrap(text, egui::FontId::proportional(13.), egui::Color32::WHITE)).size().x + 34.
    }
    /// The downloaded installer runs; this copy ends where it has to for the files to be replaced.
    fn install_ready(&mut self, ctx: &egui::Context, path: &Path) {
        let tag = self.release.as_ref().map(|r| r.tag.clone()).unwrap_or_default();
        self.failed = false;
        self.notice = None;
        // What to do next stands in the state line, which shows a notice or a failure.
        let (failed, text) = match launch_installer(path, &tag) {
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
                (false, if packaged() && cfg!(target_os = "linux") { "Enter your password".into() }
                else if cfg!(windows) && !portable() { "Approve the installer".into() }
                else { "Restarting…".into() })
            }
            Err(e) => (true, e),
        };
        if failed { self.failed = true; self.message = text; } else { self.notice = Some(text); }
    }
    fn start_download(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.release.clone() else { return };
        // On an installed Windows copy patches are the hosting service's job. This is the way round it.
        if cfg!(windows) && !portable() { r.patch = None; }
        #[cfg(target_os = "macos")]
        {
            // Before the download: from here it could not be put in place.
            if let Some(why) = std::env::current_exe().ok().and_then(|exe| crate::mac_update::blocked(&exe)) {
                self.failed = true;
                self.message = why.into();
                return;
            }
            // Patches are made from the same chip's app.
            if crate::mac_update::rosetta() { r.patch = None; }
        }
        self.busy = true;
        self.install_when_ready = true;
        self.failed = false;
        self.notice = None;
        self.message = INSTALLING.into();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let progress = self.progress.clone();
        std::thread::spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread().enable_all().build()
                .map_err(|_| "Could not start updater".to_string())
                .and_then(|rt| {
                    let directory = updates_dir().ok_or("No user update directory is available")?;
                    rt.block_on(download(&r, &directory, installed_file, &progress))
                })
                .and_then(|path| match portable_root() {
                    Some(root) => place_portable_update(&path, &root).map(|()| { let _ = std::fs::remove_file(&path); path }),
                    None => Ok(path),
                });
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
        // Never under a stream, nor after Later: opening this again must not restart at once.
        if self.install_when_ready && !self.busy && !streaming {
            if let Some(path) = self.ready.clone() { self.install_when_ready = false; self.install_ready(ctx, &path); }
        }
        let mut close = false;
        let mut install = false;
        let mut check = false;
        let modal = egui::Modal::new(egui::Id::new("updates")).frame(design::surface().inner_margin(20).corner_radius(12)).show(ctx, |ui| {
            ui.set_width(340_f32.min(ctx.content_rect().width() - 64.));
            ui.spacing_mut().item_spacing.y = 8.;
            // While it downloads the title says so, and the bar stands in for the state line.
            let downloading = self.busy && self.progress.get().is_some();
            let title = match &self.release {
                Some(r) if downloading => format!("Downloading {}", shown(&r.tag)),
                Some(r) => format!("Secpar {} is ready", shown(&r.tag)),
                None => format!("Secpar {}", shown(CURRENT)),
            };
            ui.label(egui::RichText::new(title).font(design::display(20.)).color(design::c().text));
            // One state line: progress, a result or an error. The title already names a waiting update.
            let (state, colour, spinning) = self.state();
            if !downloading && (self.release.is_none() || self.busy || self.failed || self.notice.is_some()) {
                ui.horizontal(|ui| {
                    if spinning { ui.add(egui::Spinner::new().size(12.)); }
                    ui.add(egui::Label::new(egui::RichText::new(state).size(13.).color(colour)).wrap());
                });
            }
            self.progress_ui(ui);
            if self.release.is_some() {
                if streaming { ui.label(egui::RichText::new("In a stream").size(13.).color(design::c().warn)); }
                if !watching.is_empty() {
                    ui.label(egui::RichText::new(format!("Connected now: {}", watching.join(", "))).size(13.).color(design::c().warn));
                }
            }
            ui.add_space(4.);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), design::CONTROL), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.release.is_some() {
                    install = ui.add_enabled(!self.busy && !streaming, design::pill("Install and restart", true).min_size(egui::vec2(150., design::CONTROL))).clicked();
                    // An install on its way restarts Secpar whether this window is open or not.
                    let installing = self.busy && self.message == INSTALLING;
                    close = ui.add_enabled(!installing, design::pill("Later", false).min_size(egui::vec2(88., design::CONTROL))).clicked();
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
        if close || (modal.should_close() && !self.busy) { self.open = false; self.install_when_ready = false; }
    }
}
/// "6.6 of 10.6 MB".
fn amount(done: u64, total: u64) -> String { format!("{:.1} of {:.1} MB", done as f64 / 1e6, total as f64 / 1e6) }
/// Has the hosting service download and install `tag`, showing its progress. It ends only when that
/// failed, with the reason: an install that works closes this window first.
#[cfg(windows)]
async fn silent_install(tag: &str, progress: &Progress, ctx: &egui::Context) -> String {
    use crate::local_host::call_for;
    // The service gives up on a download that stands still, so this only has to be long enough.
    let install = call_for("install_update", json!({"tag": tag, "reopen": true}), 6 * 3600);
    tokio::pin!(install);
    let mut every = tokio::time::interval(Duration::from_millis(250));
    let mut started = false;
    loop {
        tokio::select! {
            answer = &mut install, if !started => match answer {
                Ok(_) => { started = true; progress.set(0, 0); ctx.request_repaint(); }
                Err(e) => return e,
            },
            _ = every.tick() => {
                // Setup stops the service while it works, so no answer here is no failure.
                let Ok(now) = call_for("update_progress", json!({}), 5).await else { tokio::time::sleep(Duration::from_secs(1)).await; continue };
                if started && now["failed"].as_bool() == Some(true) { return format!("{} didn't install", shown(tag)); }
                if !started { progress.set(now["done"].as_u64().unwrap_or(0), now["total"].as_u64().unwrap_or(0)); }
                ctx.request_repaint();
            }
        }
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
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_takes_the_mac_archive() {
        assert_eq!(asset_name().map(|n| n.starts_with("Secpar-macOS-") && n.ends_with(".tar.gz")), Some(true));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn the_package_version_reads_from_pacman() {
        assert_eq!(package_line("secpar 4.4.3-1\n"), version("v4.4.3"));
        assert_eq!(package_line("secpar 4.2.0.r28-1\n"), version("v4.2.0-r28"));
        assert_eq!(package_line(""), None);
        assert!(package_line("secpar 4.4.10-1") > version("v4.4.9"));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_secpar_menu_entry_gives_way_to_the_package() {
        let (data, home) = (Path::new("/home/a b/.local/share"), Path::new("/home/a b"));
        let hides = |exec: &str| hides_package(&format!("[Desktop Entry]\nName=Secpar\nExec={exec}\nIcon=com.secpar.desktop\n"), data, home);
        assert!(hides("\"/home/a b/.local/share/secpar/Secpar.AppImage\""));
        assert!(hides("\"/home/a b/.local/bin/secpar-desktop\""));
        assert!(!hides("/usr/bin/secpar-desktop"));
        assert!(!hides("env WAYLAND_DISPLAY= /usr/bin/secpar-desktop"));
        assert!(!hides("\"/home/a b/Apps/Secpar.AppImage\""));
    }
    #[test]
    fn a_failed_update_says_what_failed() {
        let text = |line: &str| failed_text(line.split(' ').map(String::from));
        assert_eq!(text("secpar --restarted"), None);
        assert_eq!(text("secpar --restarted --update-failed").as_deref(), Some("Update didn't install"));
        assert_eq!(text("secpar --restarted --update-failed v4.5.0").as_deref(), Some("4.5.0 didn't install"));
        assert_eq!(text("secpar --restarted --update-failed v4.5.0 11.0").as_deref(), Some("4.5.0 needs macOS 11.0"));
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
    /// A folder of its own with an installed file in it.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("secpar-updates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    /// Serves each path its bytes, once per connection.
    async fn serve(files: Vec<(&'static str, Vec<u8>)>) -> (String, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0u8; 4096];
                let n = socket.read(&mut request).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&request[..n]).into_owned();
                let path = text.split(' ').nth(1).unwrap_or_default().trim_start_matches('/').to_string();
                let body = files.iter().find(|(name, _)| *name == path).map(|(_, b)| b.clone());
                log.lock().unwrap().push(path);
                let head = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.unwrap_or_default();
                let _ = socket.write_all(format!("HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        (base, asked)
    }
    fn asset(base: &str, name: &str, data: &[u8]) -> Asset {
        Asset { url: format!("{base}/{name}"), sha256: patch::sha256(data), size: data.len() as u64 }
    }
    #[tokio::test]
    async fn a_patch_that_does_not_fit_gives_way_to_the_whole_file() {
        const WHOLE: &str = "Secpar-Windows-x64-portable.zip";
        let dir = folder("patch");
        let (updates, installed) = (dir.join("updates"), dir.join("app.exe"));
        std::fs::write(&installed, b"the version from before").unwrap();
        // Not a patch at all, so it can't be applied.
        let (base, asked) = serve(vec![(WHOLE, b"the whole file".to_vec()), ("p", b"no patch".to_vec())]).await;
        let release = Release { tag: "v9.9.9".into(), file: asset(&base, WHOLE, b"the whole file"), patch: Some(asset(&base, "p", b"no patch")) };
        let progress = Progress::default();
        let path = download(&release, &updates, |_| Some(installed.clone()), &progress).await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"the whole file");
        assert_eq!(*asked.lock().unwrap(), ["p", WHOLE]);
        assert_eq!(progress.get(), None, "the bar goes away once it is there");
        // Pressing again finds the file complete and asks for nothing.
        download(&release, &updates, |_| None, &progress).await.unwrap();
        assert_eq!(asked.lock().unwrap().len(), 2);
        // A patch missing from the server is no reason to stop either.
        std::fs::remove_file(&path).unwrap();
        let gone = Release { patch: Some(asset(&base, "missing", b"x")), ..release };
        assert!(download(&gone, &updates, |_| None, &progress).await.is_ok());
        assert_eq!(std::fs::read_dir(&updates).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn old_downloads_go_and_other_files_stay() {
        let dir = folder("clean");
        let all = ["Secpar-v4.4.0-1766500000000000000.exe", "Secpar-v4.2.0-r69-1766500000000000000.pkg.tar.zst", "Secpar-v4.4.1.exe.part", "Secpar-v4.4.2.patch.part", "Secpar-v4.4.2.AppImage", "notes.txt", "Secpar-mine.exe"];
        for f in all { std::fs::write(dir.join(f), "x").unwrap(); }
        let current = version("v4.4.1").unwrap();
        remove_downloads(&dir, |v| *v <= current);
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["Secpar-mine.exe", "Secpar-v4.4.2.AppImage", "Secpar-v4.4.2.patch.part", "notes.txt"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_patch_is_offered_only_from_this_version() {
        let name = "Secpar-Linux-x64.AppImage";
        let mut r = release("v4.4.2", name);
        let small = release("v4.4.2", "Secpar-Linux-x64.AppImage-from-4.4.1.patch")["assets"][0].clone();
        r["assets"].as_array_mut().unwrap().push(small);
        assert!(select(&json!([r]), name, "v4.4.1").unwrap().patch.is_none(), "not smaller, not worth it");
        r["assets"][1]["size"] = json!(20);
        assert_eq!(select(&json!([r]), name, "v4.4.1").unwrap().patch.unwrap().size, 20);
        assert!(select(&json!([r]), name, "v4.4.0").unwrap().patch.is_none());
    }
    #[test]
    fn progress_reads_as_people_say_it() {
        assert_eq!(amount(6_600_000, 10_628_543), "6.6 of 10.6 MB");
    }
    /// A whole portable update, on real files: a version that starts replaces the old one, and one
    /// that doesn't leaves it alone.
    #[cfg(unix)]
    #[test]
    fn a_portable_update_only_replaces_a_working_copy_with_a_working_one() {
        use std::os::unix::fs::PermissionsExt;
        for (exit, works) in [(0, true), (1, false)] {
            let dir = folder(if works { "portable-good" } else { "portable-bad" });
            let (root, made) = (dir.join("copy"), dir.join("made/Secpar"));
            for (folder, text) in [(&root, "#!/bin/sh\nexit 0 # old\n".to_string()), (&made, format!("#!/bin/sh\nexit {exit} # new\n"))] {
                std::fs::create_dir_all(folder.join("usr/bin")).unwrap();
                std::fs::write(folder.join("secpar"), &text).unwrap();
                std::fs::set_permissions(folder.join("secpar"), std::fs::Permissions::from_mode(0o755)).unwrap();
                std::fs::write(folder.join("usr/bin/secpar-desktop"), &text).unwrap();
            }
            std::fs::write(root.join("mine.txt"), "mine").unwrap();
            let archive = dir.join("Secpar.tar.gz");
            assert!(std::process::Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(dir.join("made")).arg("Secpar").status().unwrap().success());
            assert_eq!(place_portable_update(&archive, &root).is_ok(), works);
            secpar_update::swap::settle(&root);
            for file in ["secpar", "usr/bin/secpar-desktop"] {
                assert_eq!(std::fs::read_to_string(root.join(file)).unwrap().contains("# new"), works);
            }
            assert_eq!(std::fs::read_to_string(root.join("mine.txt")).unwrap(), "mine");
            assert!(!root.join(".secpar-update").exists());
            // A damaged archive changes nothing.
            std::fs::write(&archive, "not an archive").unwrap();
            assert!(place_portable_update(&archive, &root).is_err());
            assert!(root.join("secpar").exists() && !root.join(".secpar-update").exists());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
