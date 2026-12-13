//! The app's files are not compiled in: `secpar-pack` appends them to the built exe afterwards
//! (see scripts/build-windows-release.ps1), so this exe alone is the uninstaller's body too.
fn main() {
    println!("cargo:rerun-if-env-changed=SECPAR_SETUP_VERSION");
    // The release script passes the app's version, so this crate never needs its own bump.
    println!(
        "cargo:rustc-env=SECPAR_SETUP_VERSION={}",
        std::env::var("SECPAR_SETUP_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
    );
    println!("cargo:rerun-if-changed=../host/src-tauri/icons/icon.ico");
    println!("cargo:rerun-if-changed=../host/src-tauri/secpar.exe.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("SECPAR_SETUP_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
    // A full version block and a manifest: an unsigned installer without them looks hand-packed
    // to Microsoft Defender's machine-learning verdicts (Wacatac.B!ml on Windows 11, Dec 2026).
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../host/src-tauri/secpar.exe.manifest");
    let mut resource = tauri_winres::WindowsResource::new();
    resource
        .set_icon("../host/src-tauri/icons/icon.ico")
        .set("ProductName", "Secpar")
        .set("FileDescription", "Secpar Setup")
        .set_language(0x0409)
        .set("CompanyName", "Secpar")
        .set("LegalCopyright", "Copyright (C) Secpar contributors. GPL-3.0.")
        .set("InternalName", "secpar-setup")
        .set("OriginalFilename", "Secpar-Windows-x64-setup.exe")
        .set("Comments", "Installs, updates and removes Secpar. https://secpar.win")
        .set("FileVersion", &version)
        .set("ProductVersion", &version)
        .set_version_info(tauri_winres::VersionInfo::FILEVERSION, numeric_version(&version))
        .set_version_info(tauri_winres::VersionInfo::PRODUCTVERSION, numeric_version(&version))
        .set_manifest_file(&manifest.to_string_lossy().replace('\\', "/"));
    resource.compile().expect("Embed the Secpar Setup resources");
}

/// "4.2.0-r69" -> 4.2.0.69, the four numbers Windows shows in the file's Details tab.
fn numeric_version(version: &str) -> u64 {
    let (main, pre) = version.split_once('-').unwrap_or((version, ""));
    let mut parts = main.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    let revision: u64 = pre.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0);
    let [a, b, c] = [parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0)];
    (a & 0xffff) << 48 | (b & 0xffff) << 32 | (c & 0xffff) << 16 | (revision & 0xffff)
}
