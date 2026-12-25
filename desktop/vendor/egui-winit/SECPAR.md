# egui-winit 0.33.3, patched for Secpar

The crates.io release of egui-winit 0.33.3 (MIT OR Apache-2.0), with one addition:
`src/host_cursor.rs` and the `apply_cursor` hook in `State::handle_platform_output`, which
let the desktop client show a streamed computer's pointer image as the window's own OS cursor.
eframe keeps winit's window and event loop private, and winit only makes custom cursors from
the event loop, so this is the smallest place to do it. `desktop/Cargo.toml` uses it through
`[patch.crates-io]`. On macOS `set_density` lets the app give an
image more pixels than points (desktop/src/mac_cursor.rs). Drop the patch when egui supports custom cursor images itself.
