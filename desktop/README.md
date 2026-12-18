# Secpar desktop application

One Secpar app for Windows, Linux and macOS that hosts this computer and connects to others. Windows and Linux host; hosting a Mac is experimental and runs only when Secpar is started with `SECPAR_MACOS_HOST=1`. Android is client only. Devices get access through the account and friend system.

The client draws the stream in a GPU window with hardware decoding where the system has it (VA-API on Linux, with OpenH264 as the software fallback). It handles encrypted UDP video with FEC and resends, Opus sound, direct, STUN and TURN routes, resolution and display switching, full screen, and the host's pointer as this computer's own cursor. Held keys and buttons are released on focus loss and disconnect.

## Run

Requires a Rust toolchain, C/C++ build tools and CMake. Linux additionally needs ALSA, GStreamer and window-system development libraries (for example `libasound2-dev`, `libgstreamer1.0-dev`, `libgstreamer-plugins-base1.0-dev`, `libxkbcommon-dev`, `libwayland-dev` and `libdbus-1-dev` on Debian/Ubuntu).

```sh
cargo run --manifest-path desktop/Cargo.toml
```

Sign in, then pick a computer under Computers and select Connect. Ctrl+Alt+W switches full screen, Ctrl+Alt+S shows or hides the Secpar button that opens the stream bar, and Ctrl+Alt+Q disconnects. The release keys can be changed in Settings › Client. The account session is kept in Windows Credential Manager, macOS Keychain or the Linux Secret Service, with no plaintext fallback.

## Tests

The client has loopback TLS, WebSocket and UDP tests for reconnects, certificate mismatch, encrypted input, sound and video recovery with lost and repeated packets. Decoder tests use real H.264 and Opus streams. The suite runs on the self-hosted Windows and Linux runners and on GitHub's macOS runners. Tests are development checks; real streams still need trying on each system.

## Development packages

Windows provides a standalone x64 executable. Linux provides an x64 archive with a user-level launcher installer and the triangle icon; extract it and run `install-user.sh` if you want a desktop entry. The Linux binary is built on the self-hosted Linux runner, so older distributions may need a source build. macOS provides separate app bundles: Intel for macOS 10.15 or later and Apple Silicon for macOS 11 or later, with the triangle Dock icon. ScreenCaptureKit is weak-linked so the Intel build still opens on Catalina. Mac builds are ad hoc signed, not notarized; Windows builds are unsigned.

## Account sign-in

Choose Friends → Sign in. Secpar opens accounts.secpar.win in your default browser and shows an eight-character approval code. Sign in using your existing email/password account, confirm the matching code, then return to the desktop app. No password is collected or stored by the desktop UI. Approval polling honors the server interval and expires after ten minutes. Cancel stops local polling. Account API errors and sign-in expiry are shown without raw HTTP bodies or credentials.

The native worker pins its account origin, permits HTTPS only, refuses redirects, bounds response bodies and times out requests. Per-user secure storage and network operations run off the UI thread. Windows credential write/read/delete was verified with a disposable test entry; equivalent Linux/macOS runtime checks are still required. Linux needs an unlocked Secret Service in the desktop session (for example GNOME Keyring or KWallet).

## Reproduce layout screenshots

Build the separate `secpar-desktop-review` binary with `--features ui-review`. Set `EFRAME_SCREENSHOT_TO` to an absolute PNG path and `SECPAR_REVIEW_SIZE` to `640x400` or `800x600`. Set `SECPAR_REVIEW_PAGE` to `computers`, `friends` or `friends-sample`. The sample page uses fictional names and says Layout sample. Screenshot mode disables account networking and credential-store access and exits after the native renderer exports the frame. Review code is excluded from ordinary builds.


## Files

The Files page browses another computer and moves files both ways. Pick a computer, press Open,
click folders or the path above the list, and press Download on a file or folder. Upload files
with the button or by dropping files or folders on the window. Downloads go to the Save to
folder (default Downloads/Secpar, Change picks another). Uploads land in the computer's
received-files folder and the row says where. Each file is checked with SHA-256 and only gets its
final name when it matches. Cancel downloads stops every active or waiting download, including
folder contents that arrive later. Uploads continue. Older hosts require reconnecting before a
new download after cancellation; update the host to continue without reconnecting. A computer with file transfer turned off shows that in plain words.
Your own computer is not listed anywhere you can connect, because you cannot connect to yourself.

Files the other computer offers (Send to Secpar) are saved in the same folder. While you stream to
a computer, a quiet second connection to it receives them.

Layout pages for the screenshot review: `files-sample`, `files-empty`, `files-off`, `files-closed`,
`files-downloads` (an active folder download and queued children), `owned-sample` (other computers only), `owned-only-sample` (no other computers).

## Linking the local Windows host

In Settings › General, select Link beside This PC after signing in. The Secpar
hosting service must be running in the same Windows session. The host proves
possession of its existing TLS key using an account-bound one-use challenge. The
account session stays in the desktop worker. Only a separate, machine-scoped
credential is sent to the host service and protected with Windows DPAPI in the
restricted Secpar data directory.

Unlinking revokes that credential and guest leases. Signing out of the desktop
account is separate from unlinking the host.

The native screenshot fixture `SECPAR_REVIEW_PAGE=host-sample` shows fictional
linked state without accessing the account service or local host.


## Single Windows application package

Build the desktop Windows binary with `-C target-feature=+crt-static`, copy it to
`host/src-tauri/unified/secpar-desktop.exe`, then run `scripts/build-windows-release.ps1` from the repository root. The one Secpar
installer contains the desktop UI and background service. Normal shortcuts and
sign-in autostart launch the desktop UI. `--service` and `--server` retain the
existing engine; Explorer file offers go through that same service.

Upgrading the host package restarts the service. Do not install through the only
active remote connection. Closing the desktop window hides it in the Windows
tray; Quit Secpar exits the UI while hosting continues in the background.

The desktop executable is an internal component of the single Secpar installation;
it is not published as a separate client application.
Hosting settings currently expose display/quality, autostart, clipboard/files and
UPnP; native file/folder picker controls and network diagnostics still need migration
from the legacy frontend. The legacy frontend remains a fallback if the desktop
binary is absent. It is not a separate host for Android.


## Lucide menu icon license

Menu artwork: Lucide0.468.0 (original SVGs in assets/icons/lucide).

ISC License

Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2022 as part of Feather (MIT). All other copyright (c) for Lucide are held by Lucide Contributors 2022.

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
