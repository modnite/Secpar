# Secpar 4: where it stands

Last updated 2026-11-21 (4.2.0-r1). Branch `secpar-4`, merged into `main` for each release.
Read this first, then `docs/user-requirements.md` for what the owner wants.
Update this file after each result the owner confirms.

## What Secpar 4 is

The Secpar 3 apps, updated: one desktop app for Windows and Linux that hosts and
connects, and a client-only Android app. Every device streams with Secpar's own
engines. The third-party engines embedded in 4.0.0 were removed in 4.0.9.

| Role | Path |
| --- | --- |
| Desktop window, tray, client | `desktop/` |
| Windows hosting service and installer | `host/src-tauri` |
| Linux hosting | `crates/secpar-host-linux` |
| Shared host protocol, accounts, friends | `crates/secpar-host-core` |
| Client connection | `crates/secpar-client` |
| Stream and network | `crates/secpar-stream`, `crates/secpar-network` |
| Android client | `app/` |
| Account service and site | `cloud/accounts`, `cloud/site` |

## Confirmed by the owner

- Android, Windows and Linux stream to each other (4.0.8 and later).
- Linux hosting on KDE Plasma (Wayland), with the one-time screen sharing prompt.
- Linux pointer lines up with the device's cursor (4.0.10); Show pointer in
  picture off removes the remaining lag.
- Smaller packages without the embedded engines (4.0.9).
- 4.2.0: one Secpar per Linux machine, usernames for who is connected, list padding,
  and the virtual display without a trailing pointer. The driver runs as LOCAL
  SERVICE and reads its settings from `%ProgramData%\Secpar Virtual Display`;
  Secpar's own data folder is closed to it.

## Open

- Friends' computers did not appear on other accounts: hosts reported their relay
  as `wss://…`, which the presence check refused, so no host ever counted as
  shared. Fixed in the next release; needs the owner and a friend on it.
- Friend permission switches only apply to connections made through the account,
  not to devices paired directly as owners.
- A game at 60 fps reached about 30 fps over a friend's stream on Windows: the
  send grid dropped frames whose timing drifted from it. Fixed in the next
  release; unconfirmed.
- Remote connections from work once needed a restart of Secpar on the hosts.
- Android TV (Chromecast with Google TV, 32-bit ARM) runs the same APK: it lists on the
  TV home screen, every focusable control shows a 2dp accent outline, computer cards
  outline as a whole, and the stream menu moves with the remote's arrows. The APK
  carries armeabi-v7a as well as arm64-v8a; the unused QR scanner was removed (2.0 MB).
- 4.2.0-r2, confirmed by the owner on 2026-11-22: KDE screen choice, the virtual display
  size, and lock screen keyboard and mouse.
- 4.2.0, not yet tried by the owner: 4:4:4 on real devices and the relay over TLS on a
  network that blocks UDP.
- Chromecast 4:4:4 (HEVC 1920×2160, GPU reads the decoder output directly, one pass): the
  GPU needed 12–21 ms of the 16.7 ms frame; half-precision colour maths brought it to
  12–15 ms. The too-slow fallback and the stats now count frames actually drawn.
- Laptop 4:4:4: drops with ping spikes after a few minutes. The Linux laptop is on Wi-Fi with
  power saving on; unconfirmed whether that is the cause.
- Chromecast audio trailed its picture: AudioTrack there goes through the mixer's 2048-frame
  blocks (about 130 ms). Stream audio now plays through AAudio (app/src/main/cpp), which reaches
  the MMAP output: 42–56 ms total on the Chromecast, measured. AudioTrack stays as the fallback;
  the AAudio queue is trimmed above 40 ms. AAudio is used only when it lands on MMAP (the
  phone gets the shared path, whose start threshold never filled: no sound). After a gap an MMAP
  stream reads past the write position; the player now reopens it (owner: sound stays on,
  2026-11-23). The owner still hears the TV's audio behind its picture: the remaining delay is
  after HDMI. Not released.
- Ready but not committed or released (owner said not yet, 2026-11-24): sign in with username or
  email (account service change needs deploying to OMV first; apps say "Username or email");
  dark look kept when Windows is in light mode (a friend saw white fields and buttons); the desktop
  loading screen named the link-paired computer when joining a friend's computer;
  friend connections now logged by computer id; KDE virtual keyboard typed only one character
  (egui drops input-method commits after the first; plain commits now count as typing; test build
  on the laptop, untried). "Busy" from a friend's PC means its owner is streaming to it.
- Relay for strict networks, 2026-11-24: relay.secpar.win (Worker secpar-rendezvous) had no TURN
  key, so no host could ever allocate a relay (answer 503). It now has the same key as the OMV
  rendezvous (selfhost-tunnel.yml, relay-turn-secrets.mjs); a host-signed request gets
  credentials. Friend streams also had no client-side relay; desktop and Android now take TURN
  from the account (/v1/devices/relay) when joining. Owner streaming no longer blocks or closes
  friends: the PC plus three streaming devices in total. These app changes are not released.
- Mute audio in the stream menu on Android and desktop: this device only, plays silence so
  unmuting stays in sync. Not released.
- Phone (SM-S911B) audio crackled once on the AudioTrack path (18 underruns at stream start, none
  after); gone in the owner's next test on 2026-11-23 without a change for it. Watch for a return.
- Windows window garbled until moved: after an update (the service starts it hidden; reproduced by
  restarting the service) and, as the owner saw on 2026-11-23, when restored after hours minimized
  (not reproduced). r4 nudged only on the first open. Next release: the window moves a pixel and
  back every time it comes back from minimized or hidden, waiting until Windows reports a real
  position (it reports -32000 during the restore). Checked with a temporary log and the service
  restart test. The owner saw it again after under an hour minimized; moving the window by a pixel by hand cured it, so the nudge now also repeats at 0.5 s and 2 s and starts on focus gain (not in fullscreen). A 10-minute minimize restored clean; unconfirmed by the owner.
- Android stats now match the desktop (decoded and drawn fps, 4:4:4) and both refresh
  every half second, with "Ping (RTT)" as the label. Not released yet.

- 4.2.0-r8 (2026-11-27): held keys repeat on the host (Windows does not repeat injected keys;
  Linux hosts drop the extra downs because the compositor repeats). Windows builds carry FFmpeg
  (`-Features 'ffmpeg,gpu-isolation'`, `SECPAR_FFMPEG_DIR`), so hosts offer Quick Sync and AMF and
  no longer Media Foundation. Unconfirmed by the owner.
- Open from the owner's Windows laptop (Windows 11 client) report, 2026-11-26: no keyboard reaches the host
  and Win opens the local Start menu; choppy picture and sound with macroblock pulses to the main PC
  (NVENC host, so client or network side); about one second of delay to a friend's PC. The friend's second PC is
  unreachable on the LAN since r7; its ufw allows only KDE Connect and 22 (needs 48999/tcp).
- 4.2.0-r9 (2026-11-27), untried: the Windows client's hook now takes keys injected by other
  software (only keys a Secpar host marks with dwExtraInfo 0x5EC9A400 pass), and the window path
  forwards keys the hook let through; hook trips log a `keys` line. Linux hosts follow the client's
  REPORTs with the Windows host's controller (now `secpar-host-core::bitrate`). The owner clarified:
  the one-second delay was to the friend's Windows desktop, its ufw is off, and the friend's second PC has not
  connected at all since r7 (control connects, no stream packets, no `turn:` lines). Next: the Windows laptop's
  stream stats (decoder, decoded/drawn fps, ping, loss, bitrate) to the main PC.
- r9 on the Windows laptop (owner, 2026-11-27): letters type, Shift and combinations did not, and Fn functions
  went to the host. So the hook was tripping, not meeting injected keys. 4.2.0-r10: the hook's focus
  check accepts any window of this process; the window path sends modifiers and copy/paste too;
  injected keys stay local again. The service read `-rN` versions as unparsable and refused every
  revision, so the app opened the interactive installer; fixed (hosts on r9 or older still get it
  once). Hardware decode falls back only after two slow seconds (Windows laptop 4:4:4 1080p60 fell to software
  at 6-14 fps). Android's input is the standard for all clients (owner).
- 4.2.0-r11: the Windows client draws D3D11-decoded frames from the GPU (video/dxgl.rs splits NV12
  into R8/RG8 textures; gpu.rs samples them through WGL_NV_DX_interop2; copy-back stays as fallback).
  Seen working on the main PC (NVIDIA) streaming the Windows laptop at 1080p 4:4:4: stats read "drawn from the
  GPU". Not yet tried on the Windows laptop's Intel graphics. Found: the main PC streaming the Windows laptop at work drops
  after about 2 s of direct video; the client allocates a relay and sends stream.cand, but the
  Windows laptop's host never answers with its relayed address, so the stream ends after 15 s. r11's Windows
  host logs each relay step; read the Windows laptop's host log next. The Windows host has no TURN-over-TLS
  fallback (the client and Linux host only try UDP to the relay too on the host side).
- 4.2.0-r12/r13: Settings has one General tab (Account, About, Logs). Save logs copies connect.log and
  the hosting log (Windows: service command `host_log`, newest 360 KB; Linux: Secpar lines from the
  user journal) into "Secpar logs <time> UTC" in Downloads. Owner used it on the main PC. Next: the same
  from the Windows laptop after a stream from the main PC dies.
- Windows laptop host log (owner, 2026-11-27): every relay attempt "turn: allocation failed" from 141.101.90.1:3478;
  the office blocks UDP to the relay. 4.2.0-r14: Windows and Linux hosts fall back to the same relay
  over TLS (turns: entry, port 443); the TLS link moved to secpar-network (feature "tls"), frames reach
  the stream socket through loopback. Checked against Cloudflare over TLS; not yet tried at the office.
- r14 on the Windows laptop at the office: "trying TLS" then "turn: allocation failed" within a second, no
  request error, so no answer reached the request through the loopback hand-off (works on the main PC).
  4.2.0-r15: the relay's answers go straight to the waiting request (client's way); only relayed
  stream packets use loopback. Logs "TLS connected to", and "N frames came back over TLS" on failure.
- r15 on the Windows laptop: "TLS connected", then 0 frames. A PowerShell probe on the Windows laptop at the office got
  answers from the relay over UDP 3478, TCP 3478 and TLS 443/5349: the office blocks nothing. Real
  cause: the device's first PROBE arrived directly, then its direct path died; the host ends a stream
  after 5 s of silence once the peer is known, and the device's relay candidate arrives about 3 s in,
  so the host's relay setup ran into the shutdown (and the stopped stream dropped the TLS link).
  4.2.0-r16: `Link::searching()` (a candidate inside the punch window, or a relay setup running) keeps
  the Windows and Linux receive loops open. Not yet tried at the office.
- r16 on the Windows laptop, even on the home LAN: same pattern, and the main PC's own host allocates its relay
  every time. Since r8, Intel hosts encode with FFmpeg Quick Sync (never confirmed working). QSV
  keeps each input surface until the next frame is sent, but the frame pool had one surface, so the
  next frame's buffer failed, and `encode(..) else { break }` ended the stream silently (which also
  stopped the receive loop: no relay answers, 0 TLS frames). 4.2.0-r17: QSV pool of 4; encode
  errors are logged and the encoder reopened (stream ends after 4 in a row, logged); the chosen
  encoder is logged at each open. Not yet tried on the Windows laptop.
- r17 on the Windows laptop: "FFmpeg: Unknown error occurred (-1313558101)" at connect: QSV refuses a pool of 4.
  4.2.0-r18: pool of 1 again, and the one hardware frame is taken once and sent for every picture
  (Sunshine's way), so QSV's held reference no longer blocks the next frame. Loopback test passed on
  the main PC with ffmpeg-nvenc (same bridge code). Owner rejects Media Foundation as an encoder, even as
  a fallback. Owner confirmed r18 streams from the Windows laptop (the main PC client, LAN).
- r18 Windows laptop stream: occasional black flicker; host log shows no encode failures, but the client
  reports 12-29% loss on the LAN (rtt 2-16 ms). Cause of the flicker not found yet.
- 4.2.0-r19: stream menu on desktop and Android: Mute audio at the top (desktop: under the window
  toggle), Share clipboard only in Settings, Stream stats opens a page with Show stats bar and the
  audio details (the old Audio page). Desktop: closing the window during a stream disconnects it.
- Windows laptop is on Wi-Fi; the main PC and Android both receive about 30 fps from it, with 12-29% loss. The main PC
  shows a black flicker, Android does not (so the the main PC client's GPU draw path is the suspect).
- 4.2.0-r20: Windows host and client hold Wi-Fi media streaming mode during a stream (no background
  scans; `secpar_network::wlan`), Android holds a low-latency Wi-Fi lock on the stream screen. Linux
  needs root to change Wi-Fi power save, so nothing there. Not yet measured on the Windows laptop.
- Next, owner asked (2026-11-27), from the Pulsar comparison: (1) NACK retransmission and recovery
  from an earlier frame instead of a full keyframe; (2) delay-based bitrate cuts before loss;
  (3) pick the faster of direct and relay, NAT-PMP port mapping; (4) Direct3D drawing on Windows.
- NACK (item 1), 4.2.0-r21; unit-tested on both clients, not yet measured on a lossy link. Design: today `Assembler` (secpar-client/receiver.rs, Android
  prs/FrameAssembler.kt) drops a frame FEC can't rebuild after 60 ms or when a newer frame
  completes, sets need_key, and then discards every frame until a keyframe. New `Type::Nack = 10`
  (client to host): frame_id u32, then u16 frag indices. Hosts keep the sealed packets of the last
  ~300 ms of frames and resend the asked ones unchanged (no replay check in Crypt::open; the
  assembler ignores duplicates). Clients NACK the missing frags of short FEC blocks once a newer
  frame's packet shows the gap (re-NACK once after ~RTT), hold later complete frames behind the
  incomplete one, and give up after a repair window (then need_key as before). Old hosts drop the
  unknown type, so old and new mix safely.
- 4.2.0-r22 (item 2): clients measure frame queueing delay (capture to first packet, minus the
  smallest gap of the last 5-10 s; `QueueDelay` in secpar-client/receiver.rs and Android
  prs/QueueDelay.kt) and send it in REPORT bytes 12-13. `Bitrate::on_report_queue`: two reports
  at or above 25 ms count as congestion (cut x0.85, as for queueing RTT) and a report above the line
  holds off raises. Hosts log it in the bitrate line. Stream menu labels elide and its scroll bar
  sits beside the rows (the Displays page overflowed in a 375x400 window on the Linux laptop host).
- 4.2.0-r23 (item 3, first half): NAT-PMP (`secpar_network::natpmp`, RFC 6886) when no UPnP
  router answers: Windows host maps its agent and stream ports through it (renewed hourly, 2 h
  lifetime), per-stream hosts (Linux, `reach::gather`) map the stream port (4 h, removed at the
  end). Gateway from GetBestRoute / /proc/net/route. The main PC's router (192.168.100.1) does not speak
  NAT-PMP, so only the fake-router test covers the mapping. Still to do: time direct vs relay and
  keep the faster path (item 3b), Direct3D drawing (item 4), the main PC black flicker.
- Windows laptop log, r23, Android client (Hevc 4:4:4 packed, encoder 1280x1440 QSV): resent 37 packets in
  10 s, media streaming mode on, no bitrate cuts; still 20-40 fps received and drawn, so the Windows laptop
  produces too few frames. 4.2.0-r24 logs every 10 s per stream: captured/sent/repeats per second
  and convert/encode avg and max ms (`Pace` in host session.rs). Next: read that line from the Windows laptop.
- 4.2.0-r24 (item 3b): `PATH_TEST` PROBE flag (header.rs) and `pathprobe` cap on both hosts (guest
  filter passes it with view): hosts answer a test probe to its sender without moving the stream.
  The desktop client, against such hosts, starts its relay 8 s into a direct stream without
  announcing it, sends a test probe on the other path every second, and switches when five
  samples each show the other path 30 % and 20 ms faster (`PathTimes`); after a switch it ignores
  the old path for 2 s and tests again after 10 s. Android has no path tests yet. Not tried live.
- r24 Pace lines: Windows laptop (UHD 620, QSV Hevc 4:4:4 packed 1280x1440): encode 30 ms avg, so ~30 fps;
  at notch 1 (960x1080) 18 ms and ~48 fps. Convert <0.5 ms. The main PC (NVENC): encode ~6 ms, but
  DXGI delivers only 0-35 new frames/s (repeats fill to 60) with 25-37 ms convert/encode spikes:
  the main PC itself is loaded (OpenCode desktop since 2026-11-14, ~30 processes, ~56% CPU; old
  esbuild watchers), outside Secpar. 4.2.0-r25: QSV reports whether it opened in low-power
  (VDENC) mode; a host skips a client codec the GPU can only run in its slow mode when a later
  one opens fast (HEVC on pre-Ice-Lake Intel), and logs "(no low-power mode on this GPU)".
- r25 confirmed by the owner (2026-11-28): the Windows laptop picks H.264 in low-power mode, ~10 ms per
  720p 4:4:4 frame, 60 fps to one or two viewers. With three viewers each had its own encoder:
  15-16 ms per frame and 40-50 fps. 4.2.0-r26 (Windows hosts): viewers of the same display share
  one capture and one encoder when they decode its codec (and 4:4:4 if packed). The encoder runs
  at the lowest bitrate and the largest step-down any viewer needs; a joining viewer gets frames
  from the next key frame; each viewer's packets are paced out on its own thread. A viewer that
  switches display leaves for that display's pipeline; size requests wait until a viewer has the
  pipeline alone.
- Next release (r27), written and unit-tested, not yet on devices:
  - Linux hosts share one capture and encoder per screen too (stream/group.rs). The first
    viewer's screen-sharing session stays open until the pipeline ends; "new" never shares.
  - Android audio (dropouts of 1-2 s): keeps packets up to 400 ms old instead of 160 ms, waits
    40 ms for the output instead of resetting it, drops one packet on a decoder stall and restarts
    only after three in a row, back-off capped at 250 ms.
  - Android times the direct path against the relay like the desktop client (PathTimes, with
    hosts listing `pathprobe`) and moves to the quicker one. Needs a live check away from home.
  - Help left both stream menus (desktop: Settings > General > About; Android: Settings > About).
  - The secpar-network relay test waits on the fake server's log instead of fixed sleeps.
- Windows client draws with Direct3D 12 (wgpu) from r27; Linux keeps OpenGL. Decoded frames are
  shared from the D3D11 decoder through NT handles and a shared fence, and the last three shown
  frames are held. Verified on the main PC with a release build (2026-11-28): Windows laptop at 1920x1080,
  60 decoded and 60 drawn fps, "drawn from the GPU". `SECPAR_RENDERER=opengl` brings back
  OpenGL; a PC with no hardware Direct3D 12 adapter uses OpenGL. Whether the main PC's black flicker
  is gone is for the owner to judge.
- Friend card thumbnails made a new access request on every reconnect, and owners' apps
  announced each as "Friend connected" (a friend's CachyOS PC was flooded). Since 2026-11-28 the
  account service (migration 0014, deployed to OMV) marks requests sent with `preview: true`
  (view only); r27 apps send it for thumbnails and don't announce marked rows. Older apps still
  send unmarked thumbnail requests until updated.
- A friend's CachyOS PC (KDE): Chromium never loaded http(s) pages while it could reach
  the session bus. Likely cause: Chromium waiting on KWallet for its cookie key, behind an unlock
  prompt. Secpar read the keyring once a second per owned computer, and each locked read asks
  KWallet to unlock. Next release, not yet on devices: secrets are read once per run (Windows
  Credential Manager), and Linux keeps them in `~/.local/share/secpar/secrets.json` (0600, folder
  0700) and never uses KWallet or GNOME Keyring. Linux devices sign in again once after updating.
- Arch Linux package (owner's request, 2026-11-28): `desktop/packaging/archpkg.py` runs after the
  AppImage in `build-linux-release.sh` and makes `Secpar-Linux-x64.pkg.tar.zst` (makepkg as
  nobody, same binary, system libraries; depends taken from ldd plus the GStreamer plugin sets).
  Installed in a clean archlinux container: dependencies resolve, all libraries load, pipewiresrc,
  pulsesrc, x264enc and openh264enc present (va and nvcodec register only with matching GPUs).
  An install under /usr updates from that package: it quits, `pkexec pacman -U`, and reopens.
  Not yet installed on a real Arch desktop. Released in r29 with an Arch Linux row on the site;
  the site's downloads come from `cloud/site/generate-downloads.mjs`, which now lists it.
- Smearing that builds up and clears after a while (owner, 2026-11-28, Windows laptop streaming the main PC, on
  every client): the clients only waited for frames they had seen a packet of. A frame that sent
  nothing (lost whole, or skipped by the shared encoder when a viewer's send queue was full) went
  unnoticed and the next frame decoded against it until a key frame. Next release: desktop and
  Android wait 30 ms for such a frame, then count it lost, hold later frames back and ask for a
  key frame. Unit-tested; not yet seen on devices.
- Owner to a friend's Windows host through the relay (r30, 2026-11-28): blocky picture, 6-12 fps.
  Host log: within seconds 2000 kbps (the floor) and two notches down with loss 0 and the client's
  queueing 8-49 ms, at rtt 150-220 ms. The smoothed-RTT rule (min + 30..50%) read the relay's
  swing as congestion. Next release: once a client reports any queueing, congestion is judged by
  queueing (and loss) only; older clients keep the RTT rule. Also in that log: QSV encodes of the
  packed 4:4:4 frame (1920x1608) took 100-150 ms for stretches while capture fell to 9-12 fps,
  which looks like that PC's GPU being busy.
- Brief blocky pulses on every host (owner, 2026-11-28): each loss ended in a key frame, which
  CBR squeezes into one frame's budget. Next release: gradual refresh (intra-refresh sweep every
  half second, period fps/2) so losses heal without key frames; key frames stay for a joining
  viewer. Byte 12 bit 1 of the frame header says a frame's encoder refreshes; desktop and
  Android then keep decoding through loss and ask for no key frame (older clients ignore the
  bit). Direct NVENC: on when NV_ENC_CAPS_SUPPORT_INTRA_REFRESH says so; verified on the main PC
  (RTX 2060): a decode started 40 frames in, with no key frame, ends identical to the full
  stream. FFmpeg Quick Sync: vertical refresh band plus recovery point SEI, flagged only once
  those marks appear (an encoder that ignores the setting keeps key frames); not yet run on an
  Intel host. FFmpeg NVENC/AMF and Linux hosts: unchanged.
- r31 on a friend's Windows host (owner, 2026-11-29): QSV logged "encoder refreshes gradually", but
  the stream still fell to 2000 kbps and two notches down with loss 0: the client's queueing
  (33-39 ms) includes the host's own encode time (20-30 ms, spikes to 300 ms, packed 4:4:4 at
  1920x1608). Next release: hosts measure their own capture-to-send delay above its recent
  minimum (HostDelay) and take it off the client's queueing before judging congestion.
- Pulsing still on a LAN (Windows laptop to the main PC, r31, 2026-11-29). The main PC's log: packed 4:4:4
  (1920x2160) at the Windows laptop's 10 Mbps cap, and one Wi-Fi hiccup (queue 187 ms at rtt 7 ms) cost six
  encoder restarts in 76 s (notch down 3, up 3), each a key frame. r33: full colour only when
  `full_colour_fits` (about 0.07 bits per packed pixel: 17 Mbps at 1080p60), at stream start
  (Windows and Linux) and, on Windows, a one-way switch to 4:2:0 after 5 s below it; notch down
  after 6 s at the floor (was 3), up after 30 s clean (was 4); the Windows client keeps one frame
  in flight in its Direct3D 12 window (was two). Owner skipped publishing r32; its host-delay fix
  ships in r33.
- r33 on the friend's host (2026-11-29): 4:2:0 at 1920x804 as intended, but QSV with gradual refresh
  took 27-29 ms a frame (30-33 fps sent); r30 without refresh did 1920x1608 in 12-18 ms. r34: a
  host whose encoder averages over 60% of the frame interval with refresh on reopens it without
  refresh for the rest of the stream (Settings.no_refresh, logged); the main PC's NVENC keeps it.
- r34 on the friend's host (2026-11-29): refresh dropped within 2 s, yet QSV still took 22-33 ms a
  frame and "captured" stayed at 33-45/s: capture waits for encoding in the same loop, so encode
  time caps the frame rate (its GPU looked busy; one 10 s window did 63 captured at 15 ms).
  the main PC hosting the Windows laptop at the same time: 60/60 at 3-4 ms. r35: the Windows host steps one size
  down when encoding averages over 80% of the frame interval for 3 s, and back up after 30 s
  under 40% (logged).
- r35 on the friend's host (2026-11-29): stepping down made encoding slower, not faster (36 ms at
  1920x804, 57-65 ms at 1288x540): the time is waiting behind other GPU work. His Intel iGPU
  drives a 3440x1440 screen and a second display (owner). r36: the server raises its GPU
  scheduling class at start like Sunshine (SeIncreaseBasePriority, D3DKMTSetProcessScheduling-
  PriorityClass: realtime, high with an NVIDIA GPU) and always sets the D3D device's GPU thread
  priority to 7; the host log says whether the raise took.
- Send logs (r37, owner's request 2026-11-29): desktop Settings > Logs and Android Settings > About
  upload logs with the account session to POST /v1/diagnostics (migration 0015, deployed to OMV;
  2 MB cap, kept 30 days, `read` flag). Desktop: connect.log, connect.old.log, host.log; the
  client writes a "stats" line every 10 s (fps received, Mbps, rtt, frames lost, key frame and
  resend requests). Android: its own logcat. The developer's fetch tool is local (see
  HANDOVER.local.md).
- First Send logs (2026-11-29): Windows laptop from the main PC over the LAN had 0 frames lost, 0 key frame and
  resend requests, yet pulsed: the periodic refresh band (every half second) shows as a soft
  strip passing over a still desktop at 4-5 Mbps. r38: refresh on request. Direct NVENC (H.264)
  keeps refresh enabled with a huge period and starts one sweep via
  forceIntraRefreshWithFrameCnt when a client lost a frame. Clients ask with an IDR packet whose
  body is [1] (empty body = a real key frame, still sent for joins and decoder errors; older hosts
  ignore the body and send a key frame). FFmpeg encoders (QSV, AMF, FFmpeg NVENC) and HEVC no
  longer refresh at all and recover with key frames. Verified on the main PC: a decode started mid
  stream heals to the identical picture after the requested sweep.
- r38 confirmed by the owner (2026-11-29): no pulsing on the LAN (Windows laptop from the main PC). Send logs from
  both: 0 frames lost, 0 key frame and resend requests; NVENC 3-6 ms a frame.
- The main PC's machine PATH holds `C:\Program Files\WSL"` (a stray quote): Gradle's unit-test JVM
  fails to start ("Could not find or load main class Files\MPV"). Run the tests with that entry
  removed from the process PATH.

## Account service: self-hosted since 2026-11-21

On 2026-11-21 the Cloudflare account ran out of the free plan's 100,000 Worker requests a day
(error 1027), and sign-in stopped for everyone. The account service now runs on the OMV build box:

- `/opt/secpar-accounts` on its system disk (never the data disk): the service under `wrangler dev`
  in the `secpar-accounts` Docker container, data in `state/accounts` (SQLite, from the D1 export),
  grant signing key in `accounts/.dev.vars` (new, root only), hourly job from root's crontab.
- `accounts.secpar.win` reaches it through the `secpar-home` Cloudflare Tunnel (`secpar-tunnel`
  container); tunnel traffic is not counted against Worker requests. `/__scheduled` is blocked there.
- The relay stays on its Worker (`relay.secpar.win`): hosts' relay keys live in its storage and
  cannot be exported, and its traffic is light.
- The deploy workflow refuses to deploy the account Worker, which would take the name back with
  stale data. `selfhost-tunnel.yml` and `accounts-export.yml` are the one-off jobs used.
- Email works again since 2026-11-22: a sending-only Resend key for mail.secpar.win, in
  `accounts/.dev.vars`. Since 2026-11-22 the rendezvous also holds a Cloudflare TURN key
  (`secpar-self-hosted`) in `rendezvous/.dev.vars`, so friends get relay credentials again.
  `selfhost-tunnel.yml` with `turn-key.mjs` replaces it (API token needs Cloudflare Realtime: Edit).
- Apps poll less (desktop alerts 60 s, owned list 120 s; Android alerts 60 s) and keep the last
  known computers when the service is unreachable, connecting with their saved keys.
- Next release, not yet deployed: hosts stop asking for owner pairings every 3 s (about 28,800
  requests a day each); the service holds `GET /v1/host/owner-pairings?wait=25` until a device asks.
  Apps whose live channel is connected poll only every 10 minutes. Old hosts and an old service
  still work with either side.

## The main PC CPU idle window confirmation (2026-12-03)

The owner confirmed zero idle GPU activity with the staged Windows
build and reported about 14% GPU activity while hosting 1080p.
Dedicated VRAM and per-engine utilization are separate measurements.
See delivery-status.md for the system GPU sample and installer checks.
- r39 (2026-12-03): owner confirms the in-app updater reopened Secpar after updating, and latency
  stays low on the desktop (a game not yet tested).
- 4.2.0-r47 (2026-12-04): Win, Alt+Tab, Ctrl+Esc and Win+letter reach the host from Windows clients
  again. Cause, measured on the main PC and in the Windows laptop's log: while the window in front is registered
  for raw keyboard input (winit registers Secpar's), Windows calls no low-level keyboard hook at all,
  Secpar's or any other program's, so the hook saw 0 events during streams. The hook now lifts the
  window's raw keyboard registration while it is up and restores it after. Test:
  `cargo test --lib secpar_is_in_front -- --ignored` with SECPAR_TEST_RAW=notify (with
  SECPAR_TEST_NO_CAPTURE it reproduces the bug). r42-r46 were steps toward this (window click
  focus, hook thread, logging); the r46 key trace is removed.
- 4.2.0-r48 (2026-12-04), all platforms: Linux hosts create DualShock 4 and DualSense through
  /dev/uhid (hid-playstation binds them; the Arch package grants /dev/uhid and /dev/uinput to the
  seat user). Switch 2 Pro removed: on Windows it sends no input without a USB setup handshake.
  The DualShock 4 d-pad mapping is fixed (it read "right" at rest); every kind reads back through
  SDL as sent. The Windows hosting worker restarts the tray when it is not running. OMV drops the
  Wrangler trace store daily at 04:30 (/etc/cron.d/secpar-trace-cleanup).
  r48 also stops the Windows host stepping the stream down to smaller sizes (the owner saw 1080p
  fall to 540p on Android): bitrate and FEC still adapt, and a slow encoder costs frame rate, not
  resolution. Linux hosts never stepped down.
- 4.2.0-r49 (2026-12-04): controllers on Windows hosts stopped working for good once every pad
  had gone (focus loss on Android, or the last client leaving): VIIPER removes a bus 5 s after its
  last device, and the host kept using the removed bus, so each new pad failed ("gamepad 0:
  internal" in a loop). The host now makes a new bus when that happens; test viiper_bus_recovers.
- 4.2.0-r50 (2026-12-05): Android went back to the computers list when the host ended a stream
  after its control connection dropped (the goodbye arrives before the phone notices the drop); it
  now asks for the stream again. Checked live: The main PC's service restarted for the update while the
  S23 streamed, and the stream came back on its own after 8 s. The Windows host turned gradual
  refresh off after the first frames of a new encoder ran 11-14 ms on NVENC, so every loss became a
  key frame (the pulsing); it now judges only a busy stream against the whole frame time. Samsung
  phones get the Meta key through SemWindowManager.requestMetaKeyEvent (as Moonlight does); the
  window manager lists Secpar as META_KEY while streaming. Measured with testufo on the main PC: 60
  captured and sent a second for two viewers, encode up to 14 ms, the S23 presenting 59.5-59.9 fps.
- 4.2.0-r51 (2026-12-05): Linux hosting settings offer Set up controllers when /dev/uinput or
  /dev/uhid can't be written; it installs the package's udev rule and module list through pkexec.
  The Linux laptop got the rule by hand first and uhid_pads_bind passed there as the normal user. The button
  itself is untested on a real system: the Linux laptop's uhid is held by Bluetooth, so it couldn't be
  returned to the unset state.
- 2026-12-05: the owner confirmed the Windows key reaches the host from the Windows laptop and the main PC (r51).
- 4.2.0-r52 (2026-12-05): a device or friend counts as connected only after its first message
  other than previews, network, controller kind or clipboard subscription (test
  previews_and_settings_never_count_as_connected); checked on the main PC with the S23 on its list, then
  streaming, then back. The desktop computer list waits up to 10 s for the saved sign-in.
- 4.2.0-r53 (2026-12-05): desktop Computers has Requests at the top (connection and friend
  requests, Allow/Deny) and three folded lines at the bottom: Connected to this computer, Friends
  and Paired devices. The Friends tab is gone on desktop; Android keeps its own. One row per
  connected person: the Linux laptop hosting the main PC and the S23 showed "modnite  the main PC, SM-S911B" with one
  Disconnect. Answered requests close their notification (Windows toast by tag, Linux by id).
- 4.2.0-r54 (2026-12-05, Windows and Linux; Android stays r53): a toast's Allow/Deny never
  registered because answer mode skipped the rustls provider and aborted (0xC0000409) on its first
  request. A signed deny link for a made-up id now exits 0 after the account call. The Windows tray
  icon has a fixed id from the install path and removes a dead process's icon on start; after
  taskkill /F and a restart the main PC showed one icon. Not yet seen: a real request answered from a
  toast, and a toast closing when the request is answered in the window.
- 4.2.0-r55 (2026-12-05, Windows and Linux): 12 px between the scrolling computer list and the
  Computers footer, so cut-off cards no longer run into the footer's edge (owner's report). Seen
  with the footer closed; the open-and-scrolled case is not yet checked on screen.
- 4.2.0-r56 (2026-12-05, all): the desktop "…" menu on owned Windows/Linux computers has Lock,
  Sleep, Sign out, Restart and Shut down (all but Lock confirm first). Lock and Sleep were seen
  working on the Linux laptop from the main PC. Stream shortcuts in client settings are listed one per row.
  Android's card menu sits on the name row.
- 4.2.0-r57 (2026-12-05, all): Linux hosts report their network card MACs, Android refreshes
  saved MACs on connect, and the offline Linux laptop card offered Wake. Linux Hosting settings gained
  Wake on LAN: Set up (pkexec), with the same files in the Arch package.
- 2026-12-05: with Wi-Fi wake on (WoWLAN magic packet, Intel 7260), the Linux laptop froze in deep sleep
  and needed a hard reset; magic packets did not wake it. The owner removed the r57 wake files.
- 4.2.0-r58 (2026-12-05, all): wake is for wired cards only; Set up turns Wi-Fi wake off and an
  older Wi-Fi rule counts as not set up. Android account cards offer Wake when this phone's paired
  copy of the computer is offline. Wired wake has not been tested (no cable on the Linux laptop).
- 4.2.0-r59 (2026-12-05, Android; desktop stays r58): account cards of your own online Windows and
  Linux computers have Power in their "…" menu. It pairs through the account when this phone has no
  credential yet, then sends the action. Seen: after forgetting the Linux laptop on the phone, Power › Lock
  on its account card paired, the Linux laptop reported locked, and the card came back as a paired card.
- 4.2.0-r60 (2026-12-05, Linux; Windows stays r58, Android r59): hosts without an NVIDIA encoder take
  copied frames first and convert and scale them on up to four CPU threads, instead of converting
  DMA-BUF frames with OpenGL on the integrated GPU that also draws and encodes. Linux laptop with a WebGL
  globe page in Firefox: 5 to 9 fps before, 15 fps after (the GPU stays at its top clock). Static
  page with a constant redraw: 60 fps at 24 Mbps, Secpar about one CPU core, CPU half idle.
- 4.2.0-r61 (2026-12-05, all): clients judge frame queueing against the smallest delay of the
  last 30-60 s instead of 5-10 s, and start over when the route moves between relay and direct.
  Trinidad to a friend's PC in Canada: a full-motion picture let the round trip creep from 78 to
  250 ms over two minutes while the bitrate kept rising, because each step became the new normal.
  Android's trackpad moves its pointer at once and sends positions while the PC shows its
  pointer (relative moves stay for games that hide it), so the pointer no longer trails a round trip.
- 4.2.0-r62 (2026-12-05, Windows; Linux and Android stay r61): Quick Sync without a low-power
  mode (a friend's PC: 20-28 ms a frame at 1920x804, about 35-50 fps) keeps two frames in flight so
  the GPU starts the next while it finishes the last, for one frame more delay (owner's choice).
  A still screen pushes the held picture out at the next slot. Other encoders are unchanged.
- 4.2.0-r63 (2026-12-10, Windows; Linux and Android stay r61): stream pulsing on a clean 6 GHz
  Wi-Fi link (Windows laptop to the main PC). The main PC's host log showed the client's loss figure swinging
  0-500‰ at 2-10 ms RTT and no queue, and the rate cut by a quarter (FEC to 50%) every few
  seconds: a still screen sends a few packets per 100 ms report, so one lost packet read as
  10-50% loss. Clients now send each report's packet count and the host judges loss over a
  second of packets (at least 200): below 2% it climbs, 2-10% holds with FEC about twice the loss,
  above 10% without queueing steps down x0.85 (not below 6 Mbps); queueing still cuts. NVENC key
  frames get twice a P-frame's bits (ULL gave them the same, so each came out blurred) and a
  two-frame VBV. After the screen stops changing the host keeps encoding at the full rate for
  half a second, so the last picture sharpens at once instead of in half-second steps; a loss on a
  still screen heals with a refresh sweep instead of a key frame. Sweep and key frame requests are
  rate-limited separately. Client: 4 MB receive buffer, 1 ms timer while streaming, up to four
  NACKs per frame, and the decode queue is given up for a key frame at 8 frames, not 3 (a repaired
  frame releases the ones behind it at once).
- 4.2.0-r64 (2026-12-10, Windows; Linux and Android stay r61): video inside a window (a camera
  feed on the main PC watched from the Windows laptop on 6 GHz Wi-Fi) broke into blocky smears now and then
  while the rest of the desktop stayed clean. The link lost 2-4% of packets at 8-20 Mbps and a few
  frames every 10 s for good. On a refreshing stream the client kept decoding after a lost frame,
  so moving areas stayed broken until the host's refresh sweep (30 frames, half a second) passed.
  Now the client decodes those frames but keeps the last good picture up until a sweep that began
  after the loss has run its course (the count comes from the recovery point mark), or 700 ms
  at most; and NVENC's heal sweeps run fps/10 frames (6 at 60 fps). The client's 10 s stats line
  counts hidden frames. Not tested on the Wi-Fi link before release.
- 4.2.0-r65 (2026-12-10, Windows; Linux and Android stay r61): released with r64's change (r64 was
  not released on its own). Owner's bar: the stream rides through Wi-Fi hiccups without visible
  artifacts. A frame that sent no packet at all (a small frame is one or two packets; the Windows laptop
  lost 31 frames in 10 s during one burst) is now asked for whole: a NACK with no fragment list,
  and the host resends every packet it kept for that frame (older hosts ignore it). The real
  RTX 2060 test confirms a heal sweep's recovery mark says 6 frames at 60 fps.
- 4.2.0-r66 (2026-12-10, Windows; Linux and Android stay r61): after a Wi-Fi hiccup a broken
  patch stayed on the Windows laptop's picture (under a still text box) until another window was opened.
  The sweep request, or the sweep itself, was lost in the same hiccup, or the host's 250 ms gate
  dropped a retry that jitter brought in early, and nothing asked again. The client now asks
  every 300 ms until a sweep that began after the loss has completed (or a key frame arrives);
  the host accepts sweep requests 125 ms apart. Stream menu: "Stream stats" itself toggles the
  stats bar (owner's ask); audio details moved to an "Audio" row.
- 4.2.0-r66 Android and Linux (parity, owner's ask): Android gets the Wi-Fi hiccup work the
  desktop has. It hides frames a loss broke until the sweep heals them (MediaCodec output released
  unrendered), keeps asking for the sweep every 300 ms until it has run, asks for whole missing
  frames, and allows 4 resend asks per frame instead of 2. Linux is rebuilt from the same tree, so
  its client has the r63-r66 receiver changes too. The Android report test now checks the
  packet-count field added in r63.
- 4.2.0-r67 (2026-12-10, Windows): The main PC is also the build PC. While builds ran on all cores the
  host's conversion stalled for up to 430 ms and the Windows laptop saw resends jump to about 15%, which was
  most of the day's Wi-Fi hiccups. The host's packet sender and control thread (NACKs, reports,
  key requests) now get the video thread's MMCSS "Games" scheduling and the 1 ms timer.
- 4.2.0-r68 (2026-12-10, Windows and Linux clients): when the host goes away mid-stream (restarted
  for an update, its network blinked), the client connects again by itself for up to a minute and
  carries on, with a system banner while it does and when it is back. A refusal (device removed)
  ends it at once. Android already resumed by itself (its control connection reconnects with backoff).
- 4.2.0-r69 (2026-12-10, every platform: Windows, Linux, Android, macOS Intel and Apple Silicon), the
  "Dankest release": the option H look on desktop and Android, the host process at high CPU priority
  (two software-rendered emulators had starved the main PC's capture for up to 425 ms), automatic reconnect
  after a host restart, and every Wi-Fi hiccup fix since r63. The Mac client is built from main by
  .github/workflows/macos.yml (bundle version 69); hosting on a Mac is still PR 4. Next is 4.2.1.
- After r69 (2026-12-11, owner's report from an M4 Pro Mac Studio: stutter, no sound, stream bar not
  fitting a window): Macs decoded H.264 in software (OpenH264) because only Windows and Linux had a
  hardware path. video/mac.rs adds VideoToolbox (media engine on Apple Silicon, Quick Sync or GPU on
  Intel) returning NV12 to the same shader as VA-API; software stays the fallback. Every desktop
  client now writes the decoder, decoded and drawn fps, window size and scale, and the audio output
  and its packet/audible counters into connect.log every 10 s, so Send logs can tell a missing host
  sound from a silent speaker (Android already logged these to logcat). The Mac's Send logs no longer
  runs journalctl. The stream bar fits any window: numbers go below 480 points, ping bars below 360
  (Android: bars below 360 dp too), the name shrinks to its chevron. The Mac bundle declares macOS
  10.15 as its minimum (was 13.0) and a microphone usage string for mic passthrough.
