//! Silent updates, run by the service: the latest GitHub release's installer, verified against the
//! minisign key built into this exe (`updater.pub`, made with `tauri signer generate`), then run with
//! `/S /UPDATE`. The installer stops the service, replaces the files and starts it again.

use secpar_update::{fetch, patch, release::{self, Asset}};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const LATEST: &str = "https://api.github.com/repos/modnite/Secpar/releases/latest";
/// base64 of the minisign public key file.
const PUBKEY: &str = include_str!("../updater.pub");

pub async fn latest_release() -> Result<Option<Value>, String> {
    stable_release_from(LATEST).await
}

async fn stable_release_from(url: &str) -> Result<Option<Value>, String> {
    let mut result = reqwest::Client::builder().timeout(std::time::Duration::from_secs(12))
        .build().map_err(|_| "Could not start update check")?
        .get(url).header("User-Agent", "secpar-host")
        .header("Accept", "application/vnd.github+json").send().await
        .map_err(|_| "Could not reach GitHub")?;
    // GitHub's stable endpoint deliberately excludes development prereleases.
    // No stable release is a valid state, not a connectivity failure.
    if result.status() == reqwest::StatusCode::NOT_FOUND { return Ok(None); }
    if !result.status().is_success() { return Err("GitHub update check failed".into()); }
    let mut bytes = Vec::new();
    while let Some(chunk) = result.chunk().await.map_err(|_| "Incomplete update response")? {
        if bytes.len() + chunk.len() > 256 * 1024 { return Err("Invalid update response".into()); }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map(Some).map_err(|_| "Invalid update response".into())
}

/// The release's version and the download URLs of its `…-setup.exe` and `…-setup.exe.sig`.
pub fn pick_assets(release: &Value) -> Option<(String, String, String)> {
    let version = release["tag_name"].as_str()?.trim_start_matches('v').to_string();
    let assets = release["assets"].as_array()?;
    let url = |suffix: &str| {
        assets.iter().find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(suffix)))?["browser_download_url"].as_str().map(String::from)
    };
    Some((version, url("-setup.exe")?, url("-setup.exe.sig")?))
}

/// `sig` is the `.sig` file Tauri writes (base64 of a minisign signature).
pub fn verify(data: &[u8], sig: &str, pubkey_b64: &str) -> bool {
    use base64::Engine;
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s.trim()).ok().and_then(|b| String::from_utf8(b).ok());
    let (Some(pk), Some(sig)) = (b64(pubkey_b64), b64(sig)) else { return false };
    let (Ok(pk), Ok(sig)) = (minisign_verify::PublicKey::decode(&pk), minisign_verify::Signature::decode(&sig)) else { return false };
    pk.verify(data, &sig, false).is_ok()
}

async fn download(url: &str) -> Result<Vec<u8>, String> {
    let r = reqwest::Client::new().get(url).header("User-Agent", "secpar-host").send().await.and_then(|r| r.error_for_status());
    Ok(r.map_err(|e| e.to_string())?.bytes().await.map_err(|e| e.to_string())?.to_vec())
}

/// Installs a newer release if there is one; returns its version once the installer started.
pub async fn check_and_install(dir: &Path) -> Result<Option<String>, String> {
    let Some(release) = latest_release().await? else { return Ok(None) };
    let Some((version, exe_url, sig_url)) = pick_assets(&release) else { return Ok(None) };
    if !crate::commands::is_newer(&version, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let (exe, sig) = (download(&exe_url).await?, download(&sig_url).await?);
    if !verify(&exe, &String::from_utf8_lossy(&sig), PUBKEY) {
        return Err(format!("{version}: bad signature, not installing"));
    }
    let dir = dir.join("update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("PC-Remote-Host-{version}-setup.exe"));
    std::fs::write(&path, &exe).map_err(|e| e.to_string())?;
    use std::os::windows::process::CommandExt;
    const DETACHED: u32 = 0x0000_0008 | 0x0000_0200 | 0x0100_0000; // detached, new group, break away from job
    // silent; /UPDATE keeps shortcuts as the user left them
    std::process::Command::new(&path).args(["/S", "/UPDATE"]).creation_flags(DETACHED).spawn().map_err(|e| e.to_string())?;
    Ok(Some(version))
}

const INSTALLER: &str = "Secpar-Windows-x64-setup.exe";
const MAX_INSTALLER: u64 = 100_000_000;

/// The app asks for a release by tag. The tag is only a name: GitHub is asked for it here, and the
/// release must be a published, stable, newer one with an installer at the exact download address
/// and a SHA-256 digest from GitHub. With `respin`, the same version is accepted too, so a rebuild
/// published under an existing number (the owner replaces a release's files) installs without an
/// admin prompt. Older versions are still refused.
pub fn vet(release: &Value, tag: &str, current: &str, respin: bool) -> Result<Asset, String> {
    if release["tag_name"].as_str() != Some(tag) {
        return Err("That is not the release that was asked for".into());
    }
    if release["draft"].as_bool().unwrap_or(false) || release["prerelease"].as_bool().unwrap_or(false) {
        return Err("That release is not a stable one".into());
    }
    let same = respin && !crate::commands::is_newer(tag, current) && !crate::commands::is_newer(current, tag)
        && tag.trim_start_matches('v') == current.trim_start_matches('v');
    if !crate::commands::is_newer(tag, current) && !same {
        return Err("That release is not newer than this one".into());
    }
    release::asset(release, INSTALLER, MAX_INSTALLER).ok_or_else(|| "That release has no Windows installer that can be checked".into())
}

static DONE: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicBool = AtomicBool::new(false);

/// The running download: bytes there, bytes in all (0 when nothing is downloading), and whether the
/// last Setup that was started ended with an error.
pub fn progress() -> (u64, u64, bool) {
    let total = TOTAL.load(Ordering::Relaxed);
    (DONE.load(Ordering::Relaxed).min(total), total, FAILED.load(Ordering::Relaxed))
}

async fn get(asset: &Asset, path: &Path) -> Result<(), String> {
    DONE.store(0, Ordering::Relaxed);
    TOTAL.store(asset.size, Ordering::Relaxed);
    let got = fetch::download(asset, path, |done| DONE.store(done, Ordering::Relaxed)).await;
    TOTAL.store(0, Ordering::Relaxed);
    got
}

static INSTALLING: AtomicBool = AtomicBool::new(false);

/// Downloads release `tag`, checks it against the feed's digest and starts its installer silently.
/// The installer stops this service and the app, replaces the files and starts the service again.
/// Returns once the installer is running.
/// A window that asked for the update ([mark_reopen]) is opened again once the new server runs.
const REOPEN_MARK: &str = "reopen-window";
/// Older marks are left over from an update that never finished, so they open nothing.
const REOPEN_WITHIN: std::time::Duration = std::time::Duration::from_secs(15 * 60);

pub fn mark_reopen(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(REOPEN_MARK), b"1");
}

/// Whether a window asked to be reopened lately; the mark is removed either way.
pub fn take_reopen(dir: &Path) -> bool {
    let path = dir.join(REOPEN_MARK);
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < REOPEN_WITHIN);
    let _ = std::fs::remove_file(&path);
    fresh
}

pub async fn install_tag(dir: &Path, tag: &str, respin: bool) -> Result<String, String> {
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return Err("An update is already being installed".into());
    }
    FAILED.store(false, Ordering::Relaxed);
    let result = install_inner(dir, tag, respin).await;
    if result.is_err() {
        INSTALLING.store(false, Ordering::SeqCst);
    }
    result
}

async fn install_inner(dir: &Path, tag: &str, respin: bool) -> Result<String, String> {
    let url = release::tag_url(tag).ok_or("That is not a release")?;
    let found = fetch::json(&url, 1_000_000, 4).await.map_err(|_| "Could not download the update")?;
    let wanted = vet(&found, tag, env!("CARGO_PKG_VERSION"), respin)?;
    let data = dir;
    let dir = data.join("update");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("Secpar-{tag}-setup.exe"));
    let patch_path = dir.join(format!("Secpar-{tag}.patch"));
    // This version's files stay, so a download goes on where it stopped. Everything else goes.
    let keep = [path.clone(), fetch::part(&path), patch_path.clone(), fetch::part(&patch_path)];
    for item in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|i| i.path()).filter(|p| !keep.contains(p)) {
        let _ = std::fs::remove_file(&item).or_else(|_| std::fs::remove_dir_all(&item));
    }
    let mut ready = false;
    if let Some(small) = release::patch(&found, INSTALLER, env!("CARGO_PKG_VERSION")).filter(|_| !fetch::part(&path).exists() && !fetch::matches(&path, &wanted)) {
        match get(&small, &patch_path).await {
            Ok(()) => match rebuild(&patch_path, &path) {
                Ok(()) => ready = true,
                Err(why) => crate::log::line(&format!("update: {why}; downloading the whole installer")),
            },
            // The whole installer would meet the same trouble. The next press goes on from here.
            Err(e) if e == "Download interrupted" || e == "Not enough space" => return Err(e),
            Err(e) => crate::log::line(&format!("update: patch: {e}; downloading the whole installer")),
        }
        let _ = std::fs::remove_file(&patch_path);
    }
    if !ready {
        get(&wanted, &path).await?;
    }
    crate::log::line(&format!("update: starting Setup for {tag} ({})", if ready { "patched" } else { "whole" }));
    // The mark's time counts from here, however long the download took.
    if data.join(REOPEN_MARK).exists() { mark_reopen(data); }
    use std::os::windows::process::CommandExt;
    const DETACHED: u32 = 0x0000_0008 | 0x0000_0200 | 0x0100_0000; // detached, new group, break away from job
    // silent; /UPDATE keeps shortcuts as the user left them
    let mut setup = std::process::Command::new(&path).args(["/S", "/UPDATE"]).creation_flags(DETACHED).spawn().map_err(|e| e.to_string())?;
    // Setup that works ends this process on the way. One that gives up before that says so here.
    std::thread::spawn(move || {
        let failed = !setup.wait().is_ok_and(|s| s.success());
        if failed { crate::log::line("update: Setup gave up"); }
        FAILED.store(failed, Ordering::Relaxed);
        INSTALLING.store(false, Ordering::SeqCst);
    });
    Ok(tag.trim_start_matches('v').to_string())
}

/// The installer at `path` from the patch and the files beside this program. Its SHA-256 is in the
/// patch, whose own was checked against GitHub's, so it is as sure as one downloaded whole.
fn rebuild(patch_path: &Path, path: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let folder = exe.parent().ok_or("no install folder")?;
    let bytes = std::fs::read(patch_path).map_err(|e| e.to_string())?;
    let installer = patch::apply(&bytes, |name| Some(folder.join(name)))?;
    std::fs::write(path, installer).map_err(|e| {
        let _ = std::fs::remove_file(path);
        e.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_reopen_mark_is_taken_once() {
        let dir = std::env::temp_dir().join(format!("secpar-reopen-{}", std::process::id()));
        assert!(!take_reopen(&dir));
        mark_reopen(&dir);
        assert!(take_reopen(&dir));
        assert!(!take_reopen(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn no_stable_release_is_not_a_network_failure() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
        let server = MockServer::start().await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(404).set_body_json(serde_json::json!({"message":"Not Found"}))).mount(&server).await;
        assert!(stable_release_from(&server.uri()).await.unwrap().is_none());
    }


    fn feed(tag: &str) -> Value {
        json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": [
            {"name": INSTALLER, "browser_download_url": format!("https://github.com/modnite/Secpar/releases/download/{tag}/{INSTALLER}"),
             "digest": format!("sha256:{}", "ab".repeat(32)), "size": 3_500_000}
        ]})
    }

    #[test]
    fn vets_a_newer_stable_release() {
        assert!(vet(&feed("v4.2.0-r10"), "v4.2.0-r10", "4.2.0-r9", false).is_ok(), "a revision installs silently");
        let got = vet(&feed("v3.16.1"), "v3.16.1", "3.16.0", false).unwrap();
        assert_eq!(got.sha256, "ab".repeat(32));
        assert_eq!(got.url, "https://github.com/modnite/Secpar/releases/download/v3.16.1/Secpar-Windows-x64-setup.exe");
    }

    #[test]
    fn a_respin_reinstalls_the_same_version_but_never_an_older_one() {
        assert!(vet(&feed("v4.2.0-r69"), "v4.2.0-r69", "4.2.0-r69", true).is_ok());
        assert!(vet(&feed("v4.2.0-r69"), "v4.2.0-r69", "4.2.0-r69", false).is_err());
        assert!(vet(&feed("v4.2.0-r68"), "v4.2.0-r68", "4.2.0-r69", true).is_err(), "downgrade");
        assert!(vet(&feed("v4.2.1"), "v4.2.1", "4.2.0-r69", true).is_ok(), "newer still fine");
    }

    #[test]
    fn refuses_what_it_should_not_run_as_system() {
        assert!(vet(&feed("v3.16.0"), "v3.16.0", "3.16.0", false).is_err(), "same version");
        assert!(vet(&feed("v3.15.0"), "v3.15.0", "3.16.0", false).is_err(), "downgrade");
        assert!(vet(&feed("v3.16.1"), "v3.17.0", "3.16.0", false).is_err(), "another release");
        let mut draft = feed("v3.16.1");
        draft["draft"] = json!(true);
        assert!(vet(&draft, "v3.16.1", "3.16.0", false).is_err());
        let mut pre = feed("v3.16.1");
        pre["prerelease"] = json!(true);
        assert!(vet(&pre, "v3.16.1", "3.16.0", false).is_err());
        let mut elsewhere = feed("v3.16.1");
        elsewhere["assets"][0]["browser_download_url"] = json!("https://example.com/Secpar-Windows-x64-setup.exe");
        assert!(vet(&elsewhere, "v3.16.1", "3.16.0", false).is_err());
        let mut nosum = feed("v3.16.1");
        nosum["assets"][0]["digest"] = json!(null);
        assert!(vet(&nosum, "v3.16.1", "3.16.0", false).is_err());
        let mut huge = feed("v3.16.1");
        huge["assets"][0]["size"] = json!(900_000_000u64);
        assert!(vet(&huge, "v3.16.1", "3.16.0", false).is_err());
    }

    #[test]
    fn picks_installer_and_signature() {
        let r = json!({"tag_name": "v3.1.0", "assets": [
            {"name": "PC-Remote-3.1.0.apk", "browser_download_url": "https://x/apk"},
            {"name": "PC-Remote-Host-3.1.0-setup.exe.sig", "browser_download_url": "https://x/sig"},
            {"name": "PC-Remote-Host-3.1.0-setup.exe", "browser_download_url": "https://x/exe"},
        ]});
        assert_eq!(pick_assets(&r), Some(("3.1.0".into(), "https://x/exe".into(), "https://x/sig".into())));
        assert_eq!(pick_assets(&json!({"tag_name": "v1", "assets": []})), None);
    }

    #[test]
    fn signature_must_match_the_built_in_key() {
        // A real signature over b"hello" made with a throwaway key (tauri signer sign)
        const PK: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDYzRkZDMTQ1Q0I5QjY2NTcKUldSWFpwdkxSY0gvWTREOHhpUjN3aWFKS1R6VDZpUUNZakJ6WXV2OTJqNTBYK3FkTTJ0dWV2T1oK";
        const SIG: &str = include_str!("../tests/hello.sig");
        assert!(verify(b"hello", SIG, PK));
        assert!(!verify(b"hellO", SIG, PK));
        assert!(!verify(b"hello", SIG, PUBKEY), "a different key must not verify");
        assert!(!verify(b"hello", "garbage", PK));
    }
}

#[cfg(test)]
mod release_check {
    /// `PCR_CHECK_EXE=… cargo test release_signature -- --ignored`: the built installer verifies with the built-in key.
    #[test]
    #[ignore]
    fn release_signature() {
        let exe = std::env::var("PCR_CHECK_EXE").unwrap();
        let data = std::fs::read(&exe).unwrap();
        let sig = std::fs::read_to_string(format!("{exe}.sig")).unwrap();
        assert!(super::verify(&data, &sig, super::PUBKEY));
    }
}
