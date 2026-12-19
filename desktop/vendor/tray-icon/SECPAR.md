# tray-icon 0.25.1, patched for Secpar

The crates.io release of tray-icon 0.25.1 (MIT OR Apache-2.0), with one fix in
`src/platform_impl/windows/mod.rs`: `set_tooltip` now passes the icon's GUID like
`set_icon` does. Without it, Windows can't find an icon that was added with a GUID, so every
tooltip change fails and the tooltip keeps its first text. `desktop/Cargo.toml` uses it through
`[patch.crates-io]`. Drop the patch once a tray-icon release sets the GUID in `set_tooltip`
(0.28.0 still doesn't).
