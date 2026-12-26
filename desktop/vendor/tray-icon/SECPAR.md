# tray-icon 0.25.1, patched for Secpar

The crates.io release of tray-icon 0.25.1 (MIT OR Apache-2.0), with two fixes in
`src/platform_impl/windows/`.

`set_tooltip` now passes the icon's GUID like
`set_icon` does. Without it, Windows can't find an icon that was added with a GUID, so every
tooltip change fails and the tooltip keeps its first text. `desktop/Cargo.toml` uses it through
`[patch.crates-io]`. Drop that part once a tray-icon release sets the GUID in `set_tooltip`
(0.28.0 still doesn't).

The menu opens beside the taskbar instead of over it (`menu_place.rs`), because Windows 11 can keep
the taskbar in front and hide the bottom items. Run its tests with
`rustc --test --edition 2021 src/platform_impl/windows/menu_place.rs`.
