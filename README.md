# Secpar

Remote desktop for Windows, macOS, Linux and Android. Sign in with the same account on each device and your computers appear in the app, ready to connect. Secpar started as a fork of [PC Remote](https://github.com/SadikTD/pc-remote).

![Secpar Computers page: your computers and friends' computers down the left, and the picked one on the right with a still of its screen, its ping and Connect](cloud/site/public/assets/desktop-preview.png)

## Download

[secpar.win](https://secpar.win/#downloads) or the [latest release](https://github.com/modnite/Secpar/releases/latest), which also lists checksums.

| | Package | Role |
|---|---|---|
| Windows 10 and 11 | `Secpar-Windows-x64-setup.exe` | Host and client |
| Linux x86-64 | `Secpar-Linux-x64.AppImage` | Host and client |
| macOS 10.15+ on Intel | `Secpar-macOS-Intel.tar.gz` | Client, experimental host |
| macOS 11+ on Apple Silicon | `Secpar-macOS-AppleSilicon.tar.gz` | Client, experimental host |
| Android and Android TV | `Secpar.apk` | Client |

Each package is one app. On Windows and Linux the same app hosts this computer and connects to others. The apps check for updates and install them when you choose to. The Mac app is not signed or notarized yet, so macOS blocks it the first time. See [how to open it](https://secpar.win/help/#mac).

## What it does

- Computers: every computer signed in to your account, with a still of its screen and its ping. Your computers come first, then each friend's computers under their username. Connect directly on your network or across the internet, or through a relay when a direct route is blocked: a nearby community relay if there is one, otherwise Secpar's. Streams are encrypted on every route. Up to three devices can stream from one computer at once.
- Friends: add people by username, or as name@server on another Secpar server. Add a profile photo in Settings › General. For each friend, choose Ask first or Any time, and allow keyboard, mouse, files, microphone and camera separately. Changes reach a connected friend within seconds, and their stream says what changed. Friends are kept on your account, so they follow you to every device.
- Files and clipboard: browse a computer's files and copy them either way, from its card or beside the stream. Drop files on the stream to send them. Copied text is shared while you are connected.
- Screens: switch between a computer's screens from the stream bar, go straight to another of your computers or a friend's from the same list, or open a screen in its own window. On Windows, a virtual display adds a screen for a computer with no monitor, at the size you pick in Settings › Host.
- Microphone and camera: send this device's microphone or camera to the computer you stream from. Apps there see Secpar Microphone and Secpar Camera. The camera is sent in 720p or 1080p, and computers can take echo and noise out of the microphone. USB webcams work on Android.
- Games: on a Windows host with NVIDIA graphics, Cap games while streaming in Settings › Host holds games to the stream's frame rate. It is on unless you turn it off. When a game locks the mouse, Ctrl+Alt+E frees it.
- Stream bar: Quality changes resolution, frame rate, bitrate, codec (HEVC or H.264) and decoder during a stream. More has Ctrl+Alt+Del, the Windows key, Full colour (4:4:4), Stats for nerds (with packet loss both ways and the delay part by part; its pin keeps it over the stream) and Send logs. Full colour keeps coloured text sharp, for about twice the video; when the host has to turn it off, a short line under the bar says why.
- Appearance: Settings › General › Appearance picks the theme (System, Dark, OLED or Light) and the accent colour (Mint, Blue, Violet, Pink, Orange, Cyan, Lime, Gold, Red or a custom colour), on computers and Android. The stream bar stays dark over the picture and takes the accent.
- Relay: when a network blocks the relay's usual UDP traffic, Secpar reaches it over TLS on port 443.
- Relay for others: Windows and Linux computers can lend upload to other people's streams, with upload and monthly limits, from Settings › Host. Relays only forward encrypted packets. See [docs/community-relays.md](docs/community-relays.md).
- Your own server: turn on Account server in Settings › Host on Windows or Linux and give it a name that people type on the sign-in screen. See [docs/account-server.md](docs/account-server.md). Or run the account server and relays yourself with Docker, and pick it on the sign-in screen. Friends on other servers are name@server. See [docs/self-hosting.md](docs/self-hosting.md) and [docs/federation.md](docs/federation.md).
- No account: on the same network, Computers nearby on the sign-in screen connects without signing in.
- Lock screen: you can sign in at a locked Windows or Linux computer from your own devices. Friends cannot.
- Sound and controllers: the computer's sound plays on the connecting device, and controllers attached to that device work on the computer.
- Power: lock, sleep, sign out, restart or shut down your computers from Android or another computer.
- Privacy: turn off previews and no device or friend gets a still of your screen.
- Account: two-step sign-in, Linked devices to remove a lost device, and Sign out everywhere, all in Settings › General.
- Logs: Send and View in Settings › General, and Auto-send logs, which sends them after each session.
- Updates: the Updates button at the top of the app shows when an update is ready and checks when you select it. A download continues after a dropped connection, and the old version comes back if an update fails. See [docs/updates.md](docs/updates.md).
- Tray: hosting runs while Secpar is open or in the tray. Quitting Secpar from the tray ends hosting.

The [help page](https://secpar.win/help/) covers setup, the stream menu, settings and common problems.

## Limits

- Linux hosting needs a signed-in desktop session. It is tested on KDE Plasma (Wayland). The desktop asks once for permission to share the screen. Typing at the Linux lock screen needs write access to `/dev/uinput`.
- The virtual display is available on Windows only.
- UPnP is available on Windows only.
- Android connects to computers; it does not host. The same APK runs on phones, tablets, Android TV and Chromecast with Google TV.
- Hosting a Mac is experimental and off unless Secpar is started with `SECPAR_MACOS_HOST=1`; it captures with ScreenCaptureKit on macOS 12.3 and later and the older display stream on 10.15 to 12.2. Sound is sent only from macOS 13. See the [help page](https://secpar.win/help/#mac-preview).
- iOS is not supported.

## Build

- **Android:** Android SDK and JDK 21, then `./gradlew :app:assembleRelease`.
- **Windows:** Rust with MSVC and Node, then `scripts/build-windows-release.ps1`. See [host/README.md](host/README.md).
- **Linux:** Rust, clang/libclang, GStreamer and PipeWire development packages (`clang` and `pipewire` on Arch; `libclang-dev` and `libpipewire-0.3-dev` on Debian and Ubuntu), then `scripts/build-linux-release.sh vX.Y.Z`. See [desktop/README.md](desktop/README.md).
- **Account service:** Cloudflare Workers and D1. See [cloud/accounts/README.md](cloud/accounts/README.md).

Protocol notes: [control](docs/protocol.md), [stream](docs/stream-protocol.md), [remote access](docs/remote-protocol.md). Versions follow [docs/versioning.md](docs/versioning.md).

## License

GPL-3.0. Original project: [SadikTD/pc-remote](https://github.com/SadikTD/pc-remote). Secpar is an independent project.

The Windows installer includes the [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) 25.7.23 (MIT licence, signed by the SignPath Foundation) for the virtual display setting. Its licence is installed beside it in `vdd\LICENSE.txt`.
