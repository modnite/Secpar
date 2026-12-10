fn main() {
    println!("cargo:rerun-if-env-changed=SECPAR_RELEASE_TAG");
    println!(
        "cargo:rustc-env=SECPAR_RELEASE_TAG={}",
        std::env::var("SECPAR_RELEASE_TAG")
            .unwrap_or_else(|_| format!("v{}", env!("CARGO_PKG_VERSION")))
    );
    println!("cargo:rerun-if-changed=../host/src-tauri/icons/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // ScreenCaptureKit exists from macOS 12.3; the app runs from 10.15 and checks the
        // version before touching it, so the framework must not be required at launch.
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        let resources = |description: &str| {
            let mut resource = tauri_winres::WindowsResource::new();
            resource
                .set_icon("../host/src-tauri/icons/icon.ico")
                .set("ProductName", "Secpar")
                .set("FileDescription", description);
            resource
        };
        resources("Secpar").compile_for(&["secpar-desktop", "secpar-desktop-review", "secpar-tray-review"])
            .expect("Embed the Secpar UI resources");
        if std::env::var_os("CARGO_FEATURE_WINDOWS_HELPERS").is_some() {
            for (binary, description) in [
                ("secpar-host-service", "Secpar Service Supervisor"),
                ("secpar-host-worker", "Secpar Streaming Host"),
            ] {
                // The resource compiler writes the same filenames for every invocation.
                let role_output = output.join(binary);
                std::fs::create_dir_all(&role_output).expect("Create role resource directory");
                std::env::set_var("OUT_DIR", &role_output);
                resources(description).compile_for(&[binary]).expect("Embed the Windows host resources");
            }
            std::env::set_var("OUT_DIR", &output);
        }
    }
}
