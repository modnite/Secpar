# Secpar on Linux

Secpar is one application for hosting and connecting. KDE Plasma on Wayland is the main tested desktop. Android, Windows, Mac and other Linux clients connect to the same host.

Download Secpar-Linux-x64.AppImage from the Linux release, mark it executable and run it. To install a launcher for your user, run:

```
chmod +x Secpar-Linux-x64.AppImage
./Secpar-Linux-x64.AppImage --install
```

Without FUSE, or to keep Secpar in one folder, use Secpar-Linux-x64-portable.tar.gz instead: unpack it anywhere and run `./secpar` inside the `Secpar` folder. It is the same app; the `secpar-portable` file in the folder tells it to update from the next portable archive. The new version is unpacked beside the old one and started once; then the files listed in `secpar-files.txt` are swapped, and your own files in the folder stay.

The installer uses your user data directory and does not need administrator access. It installs the transparent triangle icon. Updates are checked in Secpar; the verified download is installed when you click Install update, then Secpar restarts. The installer waits for the old process before replacing the application.

Sign in with the same account on the Linux computer and on the devices that connect to it. On the first stream, KDE asks you to choose a monitor and allow keyboard/pointer control. PipeWire and xdg-desktop-portal-kde must be running. Bundled GStreamer libraries provide hardware encoder candidates and an H264 software fallback; GPU drivers come from your distribution. System audio requires pipewire-pulse and pactl (libpulse on Arch-based systems). No microphone fallback is used. Your firewall must allow TCP 48999 and the negotiated UDP media port on your trusted LAN, and TCP 48997 from everywhere for direct connections from outside.

Linux hosting does not have the virtual display or capping games while streaming; those settings are hidden on Linux.

## Pointer

From 4.3.3 the host sends the pointer apart from the picture, the same way Windows hosts do: its real shape as `cursor.shape` and its position, read from the PipeWire cursor metadata. Each stream opens its own PipeWire connection to the portal's screen (sharing the portal's socket with `pipewiresrc` broke a second stream). The client's Cursor setting then works as it does with a Windows host. Draw cursor into the video in Settings › Host (`cursor_in_video`, off by default) puts the pointer back into the picture; the old `pointer_in_picture` key is no longer read. If the host's own PipeWire stream can't start, it falls back to `pipewiresrc` with positions tracked from input. Tested against PipeWire with a test screen and the Breeze and Adwaita cursor themes, not yet on a real KDE or GNOME session.

## Host log

The lines go to `~/.local/state/secpar/logs/host.log` (at most 512 KB, plus the one before it) and to the
terminal or the journal. Send logs includes the file.

While streaming, the host logs one line every 10 s:

```
secpar: video {fps} fps {Mbps} Mbps, capture to send {avg} ms avg {max} max, {keys} key frames, fec up to {n}%
```

Key frames come on request, plus one every ten seconds. If an encoder doesn't answer
a request within a second, the host logs it and rebuilds the chain with a key frame
every two seconds.

It shows whether capture, encoding or sending holds a slow host back. Since 4.3.2 the host runs on its own multi-threaded runtime, apart from the window, and keeps relay addresses that arrive while a stream is still starting; before that, one blocking step stopped its account check-ins and friends saw it as offline.

## Phone features on a Linux host

The Android app uses the same messages as for a Windows host (`docs/protocol.md`). The host tells the phone which of these it can do in `welcome.caps`.

| Feature | Cap | How it works on Linux |
|---|---|---|
| Preview | `thumb` | A 320 px wide JPEG of the monitor on the phone's computer list, every 5 s. |
| Media | `media` | Now playing and play, pause, next and previous through MPRIS on the session bus. Volume and mute through `wpctl` (PipeWire), or `pactl` when `wpctl` is missing. |
| Gamepad | `pad`, `pad.ds4`, `pad.dualsense` | One virtual controller per pad id 0 to 3, with rumble sent back: Xbox 360 through `/dev/uinput`, or DualShock 4 and DualSense through `/dev/uhid` (hid-playstation binds them). |
| Files | `files`, `fsbrowse` | Send files to this computer, and browse and download from it. |

### Preview

Wayland gives no screenshot without your consent, so the preview reuses the screen sharing permission that your first stream saved. Until you have streamed once, the host sends no preview and asks nothing. If the saved permission was revoked in the KDE settings, the next preview attempt can show the KDE dialog once. The host does not retry after a failure until the phone subscribes again.

While the phone shows the computer list, the host keeps one screen sharing session open, so the KDE sharing indicator shows. It closes when the last phone leaves the list. A stream closes it too, and the preview pauses while any stream runs.

The preview needs the GStreamer `jpegenc` element (gst-plugins-good) and the PipeWire plugin. Without them the host does not offer `thumb`. GStreamer comes from the system, so the AppImage does not change.

### Media

Install a player that supports MPRIS (most do). The phone shows the player that is playing, or else the first one with a track loaded. Play, pause, next and previous do nothing when no player is running. Volume steps are 5 percent. `wpctl` and `pactl` must be in the `PATH` of the Secpar process.

### Gamepad

The host offers `pad` when it can write to `/dev/uinput` (Xbox 360), and `pad.ds4` and `pad.dualsense` when it can also write to `/dev/uhid`. Both are checked on every connection, so no restart is needed after setup.

The Arch package installs `/usr/lib/udev/rules.d/60-secpar-controllers.rules`, which gives the person signed in at the seat `/dev/uinput` and `/dev/uhid`, and loads `uhid` at boot. Without that rule (an AppImage install), Hosting settings say what is missing and show **Set up controllers**. It runs the setup below as root through `pkexec`, so the desktop's own administrator password prompt is the only thing that appears:

```
# /etc/udev/rules.d/60-secpar-controllers.rules
KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"
KERNEL=="uhid", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uhid"
# /etc/modules-load.d/secpar-controllers.conf
uinput
uhid
```

followed by `modprobe uinput uhid`, `udevadm control --reload` and `udevadm trigger` for both devices. On a system without polkit, do the same by hand as root.

### Cameras from devices

The host offers `cam` when it can write to a v4l2loopback device. Install the module first (`v4l2loopback-dkms` and `v4l2loopback-utils` on Arch, Debian and Ubuntu), then press **Set up cameras** in Hosting settings. It loads the module now and at boot, and lets the person signed in at the seat add devices, so every client's camera gets its own device named after it. Without v4l2loopback-utils the clients share the devices that are there, one each. As root by hand:

```
# /etc/udev/rules.d/60-secpar-camera.rules
KERNEL=="v4l2loopback", TAG+="uaccess"
# /etc/modules-load.d/secpar-camera.conf
v4l2loopback
# /etc/modprobe.d/secpar-camera.conf
options v4l2loopback card_label="Secpar Camera" exclusive_caps=1
```

### Wake on LAN

The host lists the MAC addresses of its network cards (those with a `device` link in `/sys/class/net`, so not bridges, Docker or VPN interfaces) in `welcome`, and Android keeps them for **Wake**. For a wired card to answer a magic packet while asleep, the Arch package installs `/usr/lib/udev/rules.d/60-secpar-wake.rules` (`ethtool -s <card> wol g`) and `/usr/lib/NetworkManager/conf.d/60-secpar-wake.conf` (`ethernet.wake-on-lan=magic`). Without them (an AppImage install), or with the older rule that also woke Wi-Fi, Hosting settings show **Wake on LAN: Set up**. It writes the same files under `/etc` through `pkexec` and turns wake on for wired cards straight away. Secpar does not turn on Wi-Fi wake and turns it off when it sets up wake: with Wi-Fi wake on, a Linux laptop (Intel 7260) froze in deep sleep and needed a hard reset.

Each controller appears as "Microsoft X-Box 360 pad" (045e:028e), so SDL, Steam and Proton map it without setup. The d-pad is a hat, the triggers are `ABS_Z` and `ABS_RZ`, and the sticks follow the kernel Xbox driver (up is negative). The phone's pad stays plugged in for 5 s after it disconnects and is removed at once when the same phone reconnects.

### Files

"Receive and browse files" in Hosting, Settings is on by default. Turn it off to refuse files. Received files go to `Secpar` inside your Downloads folder (`XDG_DOWNLOAD_DIR`, from `~/.config/user-dirs.dirs`, else `~/Downloads`). A name clash adds ` (1)`. Interrupted uploads resume from a `.part` file. The host shows a notice through `notify-send` when it is installed.

On the phone, the browse root lists Home, your Desktop, Documents, Downloads, Pictures, Videos and Music folders, and `/`. Dot-files are hidden in listings. Downloading a folder offers every file in it, hidden ones included. The host checks free disk space with `statvfs` before it accepts an upload.

File names from the phone are cleaned the same way as on Windows (characters Windows forbids become `_`), so a file keeps one name on every host. Accounts/friends in the connecting client remain available. macOS hosting is still unfinished; internal Mac client builds are not the finished combined product.

Build an optimized package with `scripts/build-linux-release.sh vX.Y.Z`. It pins and verifies appimagetool 1.9.1 and the 20251108 runtime, strips debug symbols, checks the embedded release tag, bundles media libraries/plugins and includes license notices. Build prerequisites include Rust, Python, pkg-config, binutils, GStreamer development libraries and the app/core/audio/PulseAudio/PipeWire/video/parser/x264 plugins. CI also runs the Linux host tests (synthetic video, a private D-Bus session bus for MPRIS, fake mixer tools and a fake uinput sink) and the shared protocol/client tests.

Building needs clang/libclang and the PipeWire headers as well as GStreamer, because `pipewire-rs` runs `bindgen`: `clang` and `pipewire` on Arch, `libclang-dev` and `libpipewire-0.3-dev` on Debian and Ubuntu. The app links `libpipewire-0.3`, and the Arch package takes its dependencies from the linked libraries.

## Slow computers

- Full colour goes back to 4:2:0 after 9 seconds in which converting and encoding were too slow for the
  frames the screen gave, or in which full colour kept the processor full. The next streams can start in 4:2:0
  for a week if converting and encoding were the reason.
- On mains power the host asks power-profiles-daemon for the performance profile while somebody watches, and
  gives it back afterwards. Picking another profile by hand ends that for the stream.

## Intel encoder

On Intel graphics with the iHD driver the host uses its own VA-API encoder for H.264 (`native/va`), normal and
low power. GStreamer's can only answer a lost picture with a key frame, and makes one for every bitrate change.
Ours keeps one picture a second and repairs a loss from it, and changes the bitrate without a key frame. It can
do HEVC too, but streams start sharper with GStreamer's, so that one stays.

- When a chip first uses a mode, 12 known pictures are encoded and decoded. If they don't come back right, or it
  fails later, GStreamer's encoder takes over until Secpar restarts.
- `SECPAR_VA=gstreamer` turns ours off, `SECPAR_VA=own` uses it for HEVC as well.
- `native/va/test/driver_check.cpp` checks a driver. `cargo test --lib key_frame_cost -- --ignored --nocapture`
  compares both encoders.
  With `SECPAR_VA_SCENES=1` it does so on ten scenes without a loss.
