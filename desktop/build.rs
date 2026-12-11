fn main() {
    println!("cargo:rerun-if-env-changed=SECPAR_RELEASE_TAG");
    println!(
        "cargo:rustc-env=SECPAR_RELEASE_TAG={}",
        std::env::var("SECPAR_RELEASE_TAG")
            .unwrap_or_else(|_| format!("v{}", env!("CARGO_PKG_VERSION")))
    );
    println!("cargo:rerun-if-changed=../host/src-tauri/icons/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        link_clang_runtime();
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

/// SDL's Objective-C code uses `@available`, which needs `__isPlatformVersionAtLeast` from clang's
/// runtime library. Clang links it by itself; a Rust link does not, so name it here.
fn link_clang_runtime() {
    let Ok(out) = std::process::Command::new("xcrun").args(["clang", "--print-resource-dir"]).output() else { return };
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let lib = std::path::Path::new(&dir).join("lib/darwin");
    if lib.join("libclang_rt.osx.a").exists() {
        println!("cargo:rustc-link-search=native={}", lib.display());
        println!("cargo:rustc-link-lib=static=clang_rt.osx");
    }
}
