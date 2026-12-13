#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    if !pc_remote_host::service::control_from_args() {
        pc_remote_host::server::run();
    }
}
