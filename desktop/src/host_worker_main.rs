#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    // Setup starts each new program once with --warmup so Defender's first-run scan happens
    // during the install. Nothing else runs.
    if std::env::args().nth(1).as_deref() == Some("--warmup") {
        return;
    }
    #[cfg(windows)]
    if !pc_remote_host::service::control_from_args() {
        pc_remote_host::server::run();
    }
}
