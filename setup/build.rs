//! The NSIS installer that does the work rides inside this exe. The release script points
//! SECPAR_SETUP_PAYLOAD at it; without it (layout review), the payload is empty.
fn main() {
    println!("cargo:rerun-if-env-changed=SECPAR_SETUP_PAYLOAD");
    println!("cargo:rerun-if-env-changed=SECPAR_SETUP_VERSION");
    // The release script passes the app's version, so this crate never needs its own bump.
    println!(
        "cargo:rustc-env=SECPAR_SETUP_VERSION={}",
        std::env::var("SECPAR_SETUP_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
    );
    println!("cargo:rerun-if-changed=../host/src-tauri/icons/icon.ico");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("payload.bin");
    match std::env::var_os("SECPAR_SETUP_PAYLOAD") {
        Some(path) => {
            println!("cargo:rerun-if-changed={}", std::path::Path::new(&path).display());
            std::fs::copy(&path, &out).expect("Copy the NSIS installer payload");
        }
        None => std::fs::write(&out, b"").expect("Write an empty payload"),
    }
    let mut resource = tauri_winres::WindowsResource::new();
    resource
        .set_icon("../host/src-tauri/icons/icon.ico")
        .set("ProductName", "Secpar")
        .set("FileDescription", "Secpar Setup");
    resource.compile().expect("Embed the Secpar Setup resources");
}
