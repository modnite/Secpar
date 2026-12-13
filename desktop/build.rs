fn main() {
    println!("cargo:rerun-if-env-changed=SECPAR_RELEASE_TAG");
    println!(
        "cargo:rustc-env=SECPAR_RELEASE_TAG={}",
        std::env::var("SECPAR_RELEASE_TAG")
            .unwrap_or_else(|_| format!("v{}", env!("CARGO_PKG_VERSION")))
    );
    println!("cargo:rerun-if-changed=../host/src-tauri/icons/icon.ico");
    println!("cargo:rerun-if-changed=../host/src-tauri/secpar.exe.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        link_clang_runtime();
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        // A full version block and a manifest in every exe: unsigned programs without them look
        // hand-packed to Microsoft Defender's machine-learning verdicts.
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../host/src-tauri/secpar.exe.manifest");
        let manifest = manifest.to_string_lossy().replace('\\', "/");
        let version = env!("CARGO_PKG_VERSION");
        let resources = |description: &str, binary: &str| {
            let mut resource = tauri_winres::WindowsResource::new();
            resource
                .set_icon("../host/src-tauri/icons/icon.ico")
                .set("ProductName", "Secpar")
                .set("FileDescription", description)
                .set_language(0x0409)
                .set("CompanyName", "Secpar")
                .set("LegalCopyright", "Copyright (C) Secpar contributors. GPL-3.0.")
                .set("InternalName", binary)
                .set("OriginalFilename", &format!("{binary}.exe"))
                .set("Comments", "https://secpar.win")
                .set_version_info(tauri_winres::VersionInfo::FILEVERSION, numeric_version(version))
                .set_version_info(tauri_winres::VersionInfo::PRODUCTVERSION, numeric_version(version))
                .set_manifest_file(&manifest);
            resource
        };
        resources("Secpar", "secpar-desktop").compile_for(&["secpar-desktop", "secpar-desktop-review", "secpar-tray-review"])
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
                resources(description, binary).compile_for(&[binary]).expect("Embed the Windows host resources");
            }
            std::env::set_var("OUT_DIR", &output);
        }
    }
}

/// "4.2.0-r69" -> 4.2.0.69, the four numbers Windows shows in the file's Details tab.
fn numeric_version(version: &str) -> u64 {
    let (main, pre) = version.split_once('-').unwrap_or((version, ""));
    let mut parts = main.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
    let revision: u64 = pre.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0);
    let [a, b, c] = [parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0)];
    (a & 0xffff) << 48 | (b & 0xffff) << 32 | (c & 0xffff) << 16 | (revision & 0xffff)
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
