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
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = tauri_winres::WindowsResource::new();
    resource
        .set_icon("../host/src-tauri/icons/icon.ico")
        .set("ProductName", "Secpar")
        .set("FileDescription", "Secpar Setup");
    resource.compile().expect("Embed the Secpar Setup resources");
}
