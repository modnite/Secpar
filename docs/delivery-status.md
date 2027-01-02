# Secpar delivery record

> Manual pairing (host QR codes, pairing codes and pasted links) was removed on 2026-12-18.
> Devices pair only through the account and friend system. Older entries below that mention
> QR or manual pairing are history, not current behaviour.

> Secpar 4 is a rebuild, not a 3.x patch. Its current state, decisions and checked
> work are in [the Secpar 4 plan](secpar-4-plan.md). This file remains the 3.x
> release record. The 3.x engine is no longer developed for the product.

## 3.20.6: desktop identity fixes

Published for Windows and Linux as 3.20.6. Android stays on 3.20.2. Not tested on the laptop.

- A credential store that cannot be read no longer counts as a missing credential. Automatic
  pairing waits instead of making another device entry on the host. This is the likely cause of
  the repeated Linux laptop entries on Windows; it has not been confirmed on the laptop.
- Credentials saved or read in a run are kept for that run, so a failed save does not lead to
  pairing again and previews can still use them.
- This computer stays out of its own list when the local host answers with an error.
- Scroll bars are solid, 10 px wide and sit beside the content. Checked in review captures at
  420x640 and 640x400.

Open: the second, offline Linux laptop on the account is a separate enrollment with another host key.
The account service can unlink a computer but cannot delete its record, so there is no clean way
to remove it yet. Linux sound and shortcut reports are not diagnosed: the audio, shortcut and
preview code is unchanged since 3.18.0 and needs the laptop's Audio details and the exact keys.


## 3.18.0 release preparation

Desktop follows Android's three main tabs and a narrow vertical window. Settings
opens separate client, host and file pages. Host forms are full-width, names and
controls share edges, and background refresh no longer disables the form.
Friends drops duplicate account controls and uses labelled permission/policy glyphs.
Android separates search, requests and friend rows.
Android uses one column in portrait and two in landscape. Both orientations were
reviewed in the owned emulator using the debug-only fixture.

Wayland clients use compositor shortcut inhibition and native key ordering while
a focused stream accepts input. Meta, Meta+E, Alt+Tab, two fullscreen escape chords
and returning shortcuts to the local menu pass in an isolated GPU-backed KDE
session. Physical laptop acceptance remains pending. Windows retains D3D11.

Desktop video now travels directly from authenticated frame assembly to the
decoder worker. Repaints consume the latest decoded image. Per-connection routes
keep old callbacks separate. UI-event delivery remains as a fallback. Real TLS,
WebSocket and authenticated UDP tests preserve video/audio delivery, keepalives
and route recovery through a6.3-second UI pause. Real H.264 route isolation and
negotiated-rate budget tests pass. Audio algorithms and host encoding settings
are unchanged. Physical frame pacing still needs comparison on the laptop.

Update discovery and OS notices run independently of painting, including tray use.
Each release is notified once per process. Installation still requires the user.
Friend discovery needs sharing/relay heartbeat data absent from3.16.8 hosts.

Windows desktop tests:190 passed,7 ignored. Linux desktop tests:173 passed,8 ignored.
Android release signing and manifest checks pass; debug review screens are excluded.
The Windows notifier now uses the installed shortcut identity. Windows reports
notifications disabled for this app on the test PC; its setting was left unchanged.
Release draft packages have matching local and uploaded SHA-256 checksums.
Windows installer:3,844,664 bytes. Linux AppImage:8,677,880 bytes.
Android APK:8,655,454 bytes, existing signing certificate, version code544.
Publication and the Windows installation await approval. The installed host is unchanged.


## WINDOWS HARDWARE DECODE (branch claude/hwdecode, based on 3.16.7, not released)

- The Windows client decoded with OpenH264 only: 17.4 ms median per 1080p frame and a
  full core at 60 fps. It now decodes on the GPU through the Media Foundation DXVA
  decoder (D3D11 device manager, low latency mode, NV12 surfaces, copied to the NV12
  shader path). Code in desktop/src/video/dxva.rs, chosen by the existing Decoder setting
  (Automatic, Hardware (D3D11), Software). The stream menu and stats strip show the
  active decoder. A failed frame flushes the decoder and asks for a keyframe, three in a
  row or a lost device switch to OpenH264 at the next keyframe.
- Measured here (RTX 2060, recorded host stream, 1080p60, release build): decode median
  4.0 ms and p95 7.8 ms against 17.4 and 22.4 ms in software. Hardware pictures are
  identical to OpenH264 pictures, frame for frame.
- The client only negotiates H.264. The decoder also takes HEVC and AV1 but this PC has
  no HEVC or AV1 decoder MFT installed, so those paths are not verified.
- desktop/tests/capture_stream.rs records real host output for the measurements.

## SLOW CONNECTION SETUP (branch claude/slow-connect, based on 3.16.6, not released)

Report: the Windows desktop took very long to connect to a Linux host (Files, previews, stream).
Android and the Linux desktop were fast.

Cause: `Connected::pair` and `reconnect` tried the addresses of a computer one after another, 6 s
each, and the relay only after all of them. Windows waits about 21 s for a SYN to a dead address
and the client cut that at 6 s, so every dead address cost 6 s. A Linux host listed its Docker,
Podman and libvirt bridges and VPN addresses after the real one, and a long list made the link
unusable (the client refuses more than 16 addresses). Android already raced its routes with a
200 ms stagger and a 2 s limit. A Linux client waits just as long on a dead address that has a
route (measured on OMV). The Linux desktop was probably fast against a Windows host because that host
lists two or three live addresses (not measured from the user's laptop).

Fix (client, crates/secpar-client/src/route.rs and control.rs):
- Routes start staggered (200 ms for the first four, 100 ms after) and run side by side. A failure
  starts the next at once. The first to finish wins and the rest are dropped.
- A TCP connect to a LAN address stops after 2.5 s, the whole open after 5 s. The relay opens at
  1 s, or at 0 when the last connection used it or the link asks for it. A working LAN never
  contacts it.
- Only one route at a time may speak after it opens, so a one-time pairing code is spent once.
- Names (the relay) are resolved and IPv6 and IPv4 race, so a dead IPv6 route cannot hold up IPv4.
- The route that worked is remembered per computer (in memory) and tried first next time.
  Files, previews and the stream all go through the same code.
- After `paired` on a LAN address the client waits 750 ms (was 2 s) for the remote-access
  credentials. A host with remote access sends them in the same breath.
- `Timing` holds every delay, so tests run in tens of milliseconds.

Fix (hosts): the Linux host leaves out Docker, Podman, libvirt and other bridge interfaces (unless
nothing else is left) and interfaces that are down. Both hosts cut the list to 16 and list each
address once. The link format is unchanged. `SECPAR_HOST_PORT` lets a test host use another port.

Measured, Windows client to a Linux host on OMV (isolated test host) with dead addresses ahead
of the real one, 3 runs each, ms. Before then after.
- 3 dead first: pair 20053, 20037, 20028 then 1373, 1378, 1370. Reconnect 18025, 18035, 18020
  then 618, 605, 612 (new process). Same process, route remembered: 2 to 4.
- 15 dead first (one run before): pair 92183 then 2558, 2570, 2571. Reconnect 90091 and 90156
  then 1807, 1814, 1816.
- Real address first, 15 bridges behind it: pair 2009 to 2021 then 759 to 769 (the rest is the
  remote-credentials wait). Reconnect 2 to 6, unchanged.
Installed Windows host on this PC with 3 dead addresses ahead: pair about 18030 then 617 to 621,
reconnect 18021 to 18038 then 3 to 5. A link as the Windows host really advertises it was already
fast and stays so (pair 8, reconnect 4).
Linux client on OMV, 3 blackholed addresses ahead: pair 20008 to 20010 then 1355 and 1356,
reconnect 18005 to 18008 then 1 to 2 (route remembered).

Tests: route.rs (7, paused clock), control.rs route_tests (9, real sockets with listeners that
never answer) and one name test. Not verified: the user's own laptop link (its address list is
unknown), the relay path over the real Worker, the desktop pages on screen, the remembered route
across app restarts (it is not stored).
Dev tool: crates/secpar-client/examples/connect_probe.rs times pair and reconnect against a host.

## DESKTOP FILES (branch claude/desktop-files, based on 3.16.4, not released)

The desktop app has a Files page. Pick a computer, browse it with breadcrumbs and Back,
download a file or folder to a save folder, upload files or folders (picker or drag and drop),
see progress and plain errors. Files a computer offers (Send to Secpar) are received too, on the
Files connection or on a quiet one opened while streaming. SHA-256 is checked both ways.
Protocol and state machine: crates/secpar-client/src/files.rs (Engine, no I/O, 27 tests).
Page: desktop/src/files.rs. Pickers: desktop/src/dialogs.rs (Windows common dialogs through
windows-sys, kdialog or zenity on Linux). No new crates.
The Computers page no longer lists the computer you host from.
Verified against real hosts with crates/secpar-client/examples/files_probe.rs (250 KB, 800 KB,
10 MB, both directions, SHA-256 compared) and through the real page with the ui-review
live hook: Windows host on this PC and a Linux host on OMV. See desktop/README.md.

## LINUX HOST PARITY (branch feat/linux-host-parity, not released)

The Linux host now offers `thumb`, `media`, `pad`, `files` and `fsbrowse` like the
Windows host. File transfer, the gamepad bus logic and the media types moved into
secpar-host-core; the Windows host re-exports them. Verified: Windows host 134 tests,
core 63, Linux host 73 (6 ignored by design), desktop 50 on Linux. A real uinput device,
a real private D-Bus session bus with a fake MPRIS player and a real JPEG pipeline ran on
the OMV box. Not verified: the portal preview and MPRIS with real KDE, wpctl or pactl
output from a real mixer, a game reading the virtual pad, the new Settings tab on screen.
Details and the udev rule: docs/linux.md.


## UPSTREAM MIGRATION FOUNDATION —2026-11-07

New worktree work/secpar-upstream-engine, branch feat/upstream-streaming-migration
at42db09b (pushed), draft PR https://github.com/modnite/Secpar/pull/1.
Foundation e5b7fec; fc6f614 merges Android3.12.1;42db09b adds actual interop.
Pinned the reference desktop client6.2.0, the reference Android client12.2, the reference host2026.914.233613; Artemis
20.2.6/Apollo0.4.6 retained as references. Prefer mature upstream media paths as
whole components. User says choose whichever is better, not a mandated fork.
Linux full upstream Qt release worker BUILT, no media alterations.511 tracked
source files audited against pinned/patched checkout. Stripped worker2.2MiB;
runtime libraries still need packaging. Small patches
only Secpar executable/settings identity and Alt+F. Actual isolated --version and
stream --help pass; settings under temporary .config/Secpar/SecparStream.conf.
No installed the reference client/Secpar state touched. This is NOT yet product integration.
Real upstream host/client interoperability PASS: pinned official the reference host AppImage
SHA6f80297a853bcf8cda114ff131b5c0a8c9a4d96a2a9c3dee1f04c39c54206846,
custom-named the reference desktop client worker, two private X displays, separate Pulse sinks.
Incorrect PIN rejected, correct separate client authenticated, actual frames
received/decoded/rendered, generated500Hz tone verified at client output monitor.
640x360/30 software fixture; NOT hardware/1080p/Linux laptop performance evidence.511 source
files audited after both integration patches; media/crypto implementations unchanged.
Managed pairing flag exits Qt CLI after success/failure; standard settings flush.
Same rejected client identity can hit pending-session409 on immediate retry; broker
must handle bounded cleanup/retry, never silently rotate identities. Next code is
host supervision/ownership authorization/product wiring, not more custom PRS tuning.
Android original native core/JNI and audio renderer build as a private optional
library for ARM64/x86-64; actual JNI initialization passes on owned5556. Complete
upstream decoder/input/activity integration and ownership/pairing bridge remain.
Next: supervised the reference host with separate state/ports, per-device authenticated
engine pairing broker, one-app packaging, UI integration and remote routing.
All-OS keep-awake while connected and stream-only Android PiP are required gates.
User adds: slowdown correlates with received bitrate falling below1Mbps. Compare
actual received rate, target bitrate, loss and received FPS; no custom PRS tuning.
Do not call comparison/compilation/JNI smoke a hardware performance acceptance.

## CURRENT — Android3.12.1, desktop3.12.0,2026-11-07

Android https://github.com/modnite/Secpar/releases/tag/v3.12.1, source/tag5babf27.
Footer below Disconnect now uses explicit11sp font,16sp line height, zero letter
spacing and no font padding. Actual debug menu mouse gate/render reviewed; final
R8/non-debuggable APK code529 cold-launches on owned5556 with unchanged certificate.
APK24,128,404 bytes SHA845ed484b2ca622fa373431d8748ce553e6e02e627c7c85b94c86863328981d8.
No streaming/audio/PiP code changed in this patch. Stream-only PiP and all-OS
keep-awake are pending integration gates, not claimed delivered in3.12.1.
Website deployment42406886847 PASS; live releases.json verified Android3.12.1,
Windows/Linux3.12.0 with correct digests. Debug/core harness artifacts stay LOCAL.
Windows installed host remains3.11.0; no service restart during this work.

## PREVIOUS — 3.12.0 DESKTOP PUBLISHED,2026-11-07

https://github.com/modnite/Secpar/releases/tag/v3.12.0, source/tag66a75c4.
Windows/Linux3.12.0; Android stays3.11.1 (unchanged engines). All four portable
CI42369602992 jobs PASS; website deployment42370081936 PASS. Live releases.json
advertises these per-platform versions. Windows remains installed3.11.0; no host
restart needed for this Linux client update. Preserve active remote connections.

Reproduced paused-UI transport blockage with pinned TLS/WebSocket/authenticated
UDP: original bounded event queue stalled keepalives. New bounded/coalesced state,
discardable telemetry/media and keyframe recovery keep network processing alive.
A6.3-second paused-UI test exceeds the host watchdog, retains probes/audio callback,
recovers on IDR and discovers a changed endpoint. Re-probes after2s packet silence.
This reproduces a real bug; protected host diagnostics do not prove that this was
the cause of the user's exact outage. Read was approved, filtered/address-redacted
locally; no settings, permissions or running host services changed.

Desktop audio now reaches the UNCHANGED Audio engine on a dedicated thread,
independent of UI repaint. Bounded16 compressed packets, stale200ms discard,
separate per-session routes and output retry.12 client tests pass on both systems;
32 Windows desktop/36 Linux desktop tests pass (platform gates separately).
Actual isolated Pulse output gate passes240 generated Opus packets across600ms
silence with zero UI polling and deliberately broken ALSA. Final AppImage passes
accepted audio/silence/fallback gates and native Wayland rendering. Windows worker
opens shared default output using silence only. No user audio recorded.

Assets in D:/Secpar-CI/publish-3.12.0:
- Windows6,659,571 bytes SHA a7e2f32952469a400237fdc7c92a56b4cddb38c4b472d0c1edfc0d92a83712d2
- Linux22,657,528 bytes SHA d3f1f8bd16a0080ce7fe415a21ba1c877b2d1acbc35ff369010000109bc6e426
Optimized releases, no debug/test fixtures. User CONFIRMS Linux audio continues
and connection survives covering/minimizing20s. Glyphs approved. New correction:
1080p video poor with EITHER decoder,720p usable but Windows text has colour fringe.
Keep1080p performance open across decoder paths. Android footer metrics in progress.
No local Windows release builds remain running during the user's retest.

## PRIORITY — upstream streaming engine migration,2026-11-07

Latest user:720p also hitches with either decoder, so it is not smooth60fps.
Explicit instruction to use Artemis/Apollo/reference client/host code directly.
Stop extending custom PRS/VA renderer; retain prototype branch as parked work.
Investigate/pin upstream client+host sources, replace mature media/input paths as
whole components rather than reimplementing their scheduling. Preserve accounts,
owned pairing, LAN-first/remote access, compact UI, three remote viewers and one
installed app per desktop OS. Android stays client-only. Do not change installed
services or publish migration as complete based only on compilation.
Android footer explicit11sp/16sp/zero letter-spacing fix published in3.12.1; real
emulator mouse open/close/disconnect gate PASS. Software BT.601 conversion
mismatch with Windows BT.709 identified; no rushed converter patch added.

## PARKED — native Linux GPU presentation (isolated, NOT ACTIVE)

User stats before3.12:1080p60 Direct, RTT3ms,0.8Mbps,21.9 received FPS,
software(VA-API too slow), later no authenticated packets. Hardware performance
remains OPEN. Legacy VA path reads back/converts RGB then uploads a UI texture.
Branch feat/linux-native-renderer at19d7d59, separate work/secpar-native-renderer.
Modules are TEST-ONLY: production has not switched renderers. Implemented retained
VA NV12 DMA-BUF export, EGL plane importer with fence retirement, GPU YUV shader.
Six FD/layout tests and five importer tests pass;16 software GL/GLES render cases
verify colors, crop, padding and orientation. No GPU on OMV; actual VA/EGL import,
full integration, GPU lifetime and sustained Linux laptop throughput remain UNVERIFIED.
Asynchronous NV12 decoder stage also tested: eight dependent H.264 frames decode
without output draining, retaining only the latest sample with correct capture PTS
and frame duration. Test uses CPU decoder; VA output remains unverified. No
per-input100ms output wait in this stage. GL sync support checked before import.
See docs/linux-native-renderer-prototype.md in that branch. Do not advertise
software fallback or shader fixtures as hardware acceleration/performance proof.

## PREVIOUS — 3.11.1 PUBLISHED, 2026-11-07

https://github.com/modnite/Secpar/releases/tag/v3.11.1, source/tag669baef.
Original Lucide0.468.0 icons now replace hand-drawn menu symbols on desktop and
Material menu symbols on Android. Desktop PNGs use DPI-aware Lanczos filtering;
Android uses generated vectors preserving SVG geometry. Pin and ISC license in
assets/icons/lucide; notices included in APK, Windows/Linux packages and desktop
README for internal Mac archives. Corner button stays above Android backdrop;
real injected-mouse open/close/disconnect test PASS. Native640x400 screenshot and
Android vector menu screenshot reviewed. Linux optimized AppImage renders via
Wayland. Android R8/non-debuggable code528, unchanged certificate. Streaming/audio
engines unchanged in this release. All4 CI42367431921 jobs PASS. Live website
releases.json points to3.11.1 for all platforms; download digests match staging.
Windows still installed3.11.0 with active streams; do not interrupt for glyph patch.

Assets:
- Windows6,643,672 bytes SHA f5504167952528bd81633768ef02627d6aec35285b04d364e02c9eda58b0fc3d
- Linux22,645,240 bytes SHA0c62972ec17aa5b07693391e8e7d20299572e8bda56f01753615d11e29af4f4a
- Android24,128,404 bytes SHA6c413f314cc0d0e80c3b968c7407ffa62774e1ae7024b4d254cba67763ff6a2e
Windows installer UI payload matches host/src-tauri/unified/secpar-desktop.exe;
CI shares D:/Secpar-CI/target and overwrites that cache, so do not compare later
cached binaries against staged payloads. Use isolated release targets next time.

## CURRENT — 3.11.0 PUBLISHED, 2026-11-07

Public https://github.com/modnite/Secpar/releases/tag/v3.11.0. Runtime836c4c0;
tag/release branch c8c46ce adds TEST-ONLY scheduling fixes. One Windows unified
installer6,631,410 bytes, one Linux unified AppImage22,608,376 bytes, Android
APK24,112,203 bytes (code527), checksums published. Optimized/stripped packages;
no review fixtures/PDBs. Installer UI payload matches build; host matches except
expected Tauri UNK→NSS bundle marker. Android keeps the same signing certificate.

SHA256:
- Windows46f51281e50aa68fd503f0d9204550bf6d3e4bc0392cf75e7b4c569dc932879b
- Linux1221cc689d8ecd3c4ec7daf4f8298b4c3e7daf77ca271b70f027819469c07bde
- Android ebfd8cc39e5858c50ada06d5b3382048902b9c8a022b430921d500814f082e70

Website release deployment42352132073 PASS; live releases.json advertises3.11.0
for all three platforms with matching digests. Help live at secpar.win/help/;
desktop and390px mobile layouts visually checked. Actual menu screenshots at
outputs/ui-review/stream-menu-640x400.png and android-stream-menu-3.11.png.

Final Linux package passes native Wayland rendering, three real generated-audio
output/silence/ALSA-fallback gates, monitor discovery with external tools excluded,
Wayland clipboard exchange, and real delayed native decode→software recovery.
Android release cold-launch passes on owned5556. Latest13 Android instrumentation
checks PASS. User S23 and Linux laptop acceptance of NEW changes remains pending.

CI42351875638: Windows/Linux PASS; Mac tests/builds PASS but packaging FAIL (below).
Earlier run exposed test-order assumptions: TCP clipboard/control may arrive after
UDP video; account fixtures must initialize their own TLS provider. Corrected in
c8c46ce; no production changes/rebuild needed. Windows core26/client10 also pass.

Windows3.11.0 installed after user approved administrator prompt. Installed UI
and host hashes exactly match verified installer payloads. Secpar service RUNNING,
IPC responds, all4 paired devices preserved,1 device now connected. Desktop app
is running. Do not restart/replace it for further verification.
Mac CI tests and optimized x64/arm64 compilation passed; packaging failed because
portable workflow omitted SECPAR_RELEASE_TAG after build.rs became version-driven.
Workflow now reads Cargo version into GITHUB_ENV for BOTH compile and packaging.
No Mac package published; fixed workflow still needs a CI run.
Next acceptance: Automatic decoder on Linux laptop (Software confirmed smooth workaround),
Windows↔Linux text clipboard/Ctrl+V, Windows→KDE host, local corner menu interaction.
Do not repeat accepted3.10.1 audio/alignment checks. Android engines untouched.


## IN PROGRESS — 3.11.0 candidates, 2026-11-07

User wants ONE top-left translucent stream menu in WINDOWED AND FULLSCREEN on
all clients. Desktop streaming toolbar and Android right-edge handle removed;
Android More keys contains shortcut/media submenus; Disconnect is the final red row.
Flat icon rows and submenus follow the reviewed Parsec reference. Optional stats
float separately: negotiated resolution/FPS, actual decoder, route and measured
RTT/receive bitrate/FPS. Display/fullscreen, clipboard and Audio live in the menu.
Ctrl+C/X/V were intercepted by egui as Copy/Cut/Paste; new input handling forwards
remote chords. Text clipboard now uses a separate secpar-clipboard worker on both
desktop clients and Linux host; OS operations never run on video/UI thread. First
clipboard is seeded, not exported; remote writes suppress echoes;1MB limit. Existing
Linux profiles migrate clipboard support once, later explicit opt-out preserved.
Windows/Linux real control+UDP integration proves bidirectional clipboard and
optional host audio errors do not kill video. Persistent connection errors with
Copy error replace silent list return. Linux host capture errors retain encoder/
plugin details; async audio errors no longer spin forever. Native monitor discovery
replaces pactl dependency and never falls back to microphone; isolated native
monitor gate passes with PATH excluding all external tools.

IMPORTANT new Linux3.10.1 regression feedback: ~2fps video remains choppy with
audio OFF. User confirms SOFTWARE decoding RESTORES smooth playback. Hardware
sample probe proved only compatibility. Added sustained actual-frame-budget native
decode fallback using negotiated FPS; real delayed GStreamer native pipeline test
recovers at fresh software keyframe. Physical Automatic fallback still unverified.
Do not undo accepted desktop-service audio or Android alignment baseline.

Gates: latest flat-list Android menu passes13 instrumentation checks, including
injected dock mouse clicks, PiP, return alignment and video surface pacing;
252 JVM checks passed before the UI-only revision. Windows32 pass/1 keychain
ignored. Native Linux desktop36 pass/4 environment checks ignored by default;
host17 pass/1 native-monitor check explicitly passes separately. Transport10 pass.
Actual isolated Sway/Wayland clipboard Unicode/multiline/echo check passes.
Desktop640x400 and Android1024x700 screenshots reviewed; no clipped main-menu
controls. All packages versioned3.11.0, Android code527. Production packages and
final bundled-runtime gates are next. No public3.11 release/install yet.
Original Secpar3.9 Windows service remains running; preserve connected sessions.

Research completed: Parsec overlay/stats, immersive mode, hotkeys, connectivity,
feature matrix; original Secpar help in cloud/site/public/help, linked from menus
and site. docs/writing-style.md + AGENTS persist anti-fluff writing requirements.
No copied articles/screenshots or fake metrics. Claude remains macOS owner.
Linux remote relay connector/media, friends/controllers remain later scope.

## UNRELEASED — shared relay control, after accepted3.10.1

Added secpar_host_core::agent::relay::serve: Worker envelopes to real authenticated
agent sessions,16 pending/authenticated control peers, per-peer bounded queues,
16MiB global inbound/outbound queued-byte budgets,5s socket write timeout,
heartbeat/disconnect handling and cancellation cleanup. Session close shares the
reply queue so it cannot overtake an auth error. Revocation remains per device.
Shared session registry now unregisters via RAII even when its future is aborted.
Five new in-memory transport tests exercise actual core auth/session lifecycle,
revocation isolation, stalled-writer cancellation, socket EOF, framing/budget and
pending-peer limits. Core26 tests PASS on Windows AND native Linux. No real Worker
connection/TLS/NAT tested here; no platform activation and no release/install.
NEXT: Linux relay registration/reconnect connector, owner/manual relay bootstrap
links and media STUN/TURN routing, preserving existing device auth and3.10.1 engines.
Claude may reuse the shared mux for macOS; coordinate shared-file integration.

## ACCEPTED BASELINE — 3.10.1, 2026-11-07

User physically confirms BOTH fixes: Linux stream audio plays; Android Home stays
aligned after returning from YouTube with PiP. These are USER-ACCEPTED, not pending.
Preserve3.10.1 Android engines/window restoration and Linux desktop-service output.
No repeat acceptance questions. Next: Linux remote HOST relay/STUN/TURN, followed
by physical controller forwarding and remaining friends/guest/multiplayer scope.
Windows3.9 host remains installed; do not restart it while connected. Claude owns
macOS native host in its separate checkout. New prompts accumulate.

## CURRENT — 3.10.1 PUBLISHED, 2026-11-07

- Website release refresh42343540816 passed. User asked for3.10.1 Linux audio
  and Android return-layout acceptance; await replies without repeating questions.
- Public https://github.com/modnite/Secpar/releases/tag/v3.10.1, source3505eee;
  tag/branch release/3.10.1 pushed. Android APK + one Linux host/client AppImage,
  stripped optimized builds only. Public GitHub asset digests matched staging.
- Android code526, unchanged signing identity, R8/non-debuggable; final APK embeds
  source3505eee metadata.12 instrumentation +252 JVM tests pass; release cold-launch
  checked on owned5556. Physical S23/YouTube asymmetric-return acceptance pending.
- Linux now uses desktop PulseAudio/PipeWire service FIRST, ALSA fallback. User's
  exact3.10 error was "no usable audio output format found" and Retry stayed silent.
  Linux32 unit checks pass/4 environment cases ignored by default; all3 output
  gates explicitly pass with final AppImage libraries. Monitor proves generated
  audio before/after600ms silence with broken ALSA, plus ALSA compatibility path.
  Unavailable desktop service -> synthetic ALSA null fallback also verified.
  Final optimized AppImage launches/renders via native Wayland/EGL. Physical CachyOS
  audio remains pending. Windows30 unit checks pass/1 keychain ignored.
- No new Windows installer this release. Existing Windows3.9 host left running;
  Android/Linux clients remain compatible. Android audio/video, desktop video,
  network and Windows host streaming engines unchanged. Latest remote-host auth
  groundwork remains in source but Linux relay/anywhere hosting is not enabled.
- Stage D:/Secpar-CI/publish-3.10.1. Exact SHA256:
  Secpar.apk: 8a051ce99e6d45badbadb99f90fda0ae3dee757894fc2055ecb4ebc3c3829060
  Secpar-Linux-x64.AppImage: f1869ca708439ab93a15cb41a6075171275d4d727e7f239be56e5e95b583579c

## CURRENT — 3.10.1 candidates, 2026-11-07

- User rejects3.10 Linux audio: exact error "no usable audio output format found";
  Retry remains silent. Default CPAL Linux backend is ALSA, not KDE's selected
  desktop service. New Linux output uses GStreamer pulsesink via PulseAudio or
  PipeWire's Pulse-compatible service FIRST; ALSA compatibility is fallback.
  Existing video, network, Android audio and Windows host engines unchanged.
- Real isolated tests: broken ALSA default + live desktop service renders generated
  Opus before/after600ms silence (96000 frames,0 decode errors); unavailable Pulse
  service falls back to synthetic ALSA null PCM. Separate real ALSA/Pulse monitor
  gate still passes. New script verifies requested tests exist (version changes
  change executable hash; NEVER accept an exact filter running0 tests).
- Linux32 unit checks pass/4 environment gates ignored by default; all3 relevant
  output gates explicitly passed separately. No physical laptop acceptance yet.
- Android user reports Home shifted right and header under status bar on return
  with YouTube PiP; force-stop fixes. Refresh actual insets on resume/focus/config/
  PiP exit and restore system bars only outside immersive stream. Explicit stream
  window ownership prevents normal-home repair from showing bars during streaming.
- Baseline3.10 fails lingering-immersive-bars resume check; candidate passes.
  Synthetic stale inset injection recovers on BOTH baseline and candidate, so it
  is not proof of exact Samsung side-offset root cause.12 layout/nav/PiP/input/video
  instrumentation cases +252 JVM tests pass; portrait checking/online render saved
  outputs/ui-review/home-insets-{checking,connected}-1080x2340.png. Samsung acceptance
  remains pending. Lean Android3.10.1/code526 built/signed/cold-launch verified on
  owned5556 only; phone untouched. Keep debug local. Release not published yet.

## CURRENT — 3.10.0 published; physical acceptance pending

- FOLLOW-UP after3.10 (not released): shared secpar-network::relay_auth now matches
  Worker/Windows HMAC vectors. Linux ticket uses ticket:<pc>:<device> with existing
  master and device auth retained. Windows subset5 and actual Linux13 host tests
  pass; network9 pass/1 live-STUN ignored. No relay enabled or engine changed yet.
  Linux backend wiring, registration, bounded transport and NAT/media remain next.
- Public release: https://github.com/modnite/Secpar/releases/tag/v3.10.0,
  tag/source929ec17, branch release/3.10.0. Website refresh42319008952 passed.
- Desktop: windowed free native pointer, capture only in fullscreen, Alt+F toggle;
  local controls and popup layers excluded from remote input. Video engine unchanged.
- Linux audio: AppImage uses host ALSA/Pulse/PipeWire libraries; all native PCM
  formats supported, visible output failure and Retry audio without reconnect.
  Isolated Arch test reproduces old package's missing ALSA plugin; candidate sends
  actual decoded Opus through native output to a synthetic Pulse sink/monitor.
  96000 input frames,0 dropped,85306 audible; monitor confirms nonzero audio.
  Virtual fixture uses norewinds=1 to avoid null sink's artificial2-second blocks;
  production output buffering was NOT retuned. Physical CachyOS audio not accepted yet.
- Android: reproduced double navigation pop from retained outgoing stream callback,
  leaving empty NavHost. Guard exact entry identity and provide Home fallback.
  252 JVM tests and10 navigation/PiP/input/video instrumentation tests pass; optimized
  APK cold-launch/background-return smoke passes. Exact S23/YouTube trigger and
  long-duration recovery still require user acceptance. Streaming engines unchanged.
- Windows29 desktop checks pass/1 keychain ignored; final extra real egui video-layer
  versus foreground-popup hit-test passed separately. Linux32 desktop checks pass/
  2 ignored, plus real native audio output and Wayland launch checks.
- Optimized packages verified against public asset digests. APK code525, signing
  unchanged, non-debuggable/R8, no review fixtures. Windows stripped/no debug sections.
  Stage D:/Secpar-CI/publish-3.10.0. SHA256:
  APK17b9375c12871360380e115e023a178fadd7b53f931748c342a388246b4d525b;
  Linux3f6c2938bc8954b6f34921b8588a2024756770b8df55632e66cb30df35fbb82d;
  Windows1631e72bc810d09f312c69ec280542b0a0f5269135fe3b2fad3d023798dd8e81.
- Windows STILL INSTALLED3.9.0, account flow physically accepted. One active session
  observed; do NOT install/restart3.10 while connected. Android/Linux3.10 work with
  host3.9. User was asked for Linux audio/free-pointer/Alt+F and Android YouTube/PiP
  return acceptance; last async tool output truncated, avoid immediately repeating.
- Screenshot: outputs/ui-review/client-settings-640x400.png, actual native Linux
  renderer in isolated synthetic environment, visually reviewed and shown to user.
- Claude owns separate macOS checkout; shared fixes now committed, coordinate before
  integration. Linux remote HOST relay/STUN/TURN remains unimplemented and next.
- Controller support: Windows virtual Xbox/per-device isolation and Android touch
  gamepad exist. Physical USB/Bluetooth forwarding on both clients, Linux/macOS
  virtual pads and real4-player/rumble tests remain unfinished. Three stream slots
  do not establish complete controller multiplayer.

## Verified: Windows installed and account flow accepted

Windows3.9 installer exit0; installed host/UI versions and hashes match staged
release payloads, Secpar service running. Desktop launched and automatically
linked the host: account state linked/owner-present/online with no error. User
physically confirms Android3.9 sign-in shows the Windows PC and connects without
QR. Account milestone is accepted end to end. Next is Linux outside-LAN hosting;
preserve working Windows/Android engines and Claude's separate macOS scope.

## Latest: 3.9.0 published, Windows approval pending

Source99b8762 and branch release/3.9.0 published with optimized Android/Windows/Linux
packages and verified checksums. Website refresh42308784762 passed. Account-owned
desktop enrollment/access and Android integration included.252 Android units,
five final audio gates, actual final Android/native-host owner TLS/reconnect/logout,
optimized APK live approval-start/cancel and native Linux Wayland launch pass.
Bridge account HTTP is scripted; live account-holder approval remains pending.
Linux remote hosting and Mac hosting remain incomplete. Working engine source is
unchanged from the approved Android3.8/Windows3.7 baseline.

Windows3.9 installer is awaiting actual OS UAC approval (session41501); user asked
asynchronously after consent.exe confirmed. Do not claim installed yet. Before
launch0 active Secpar devices checked twice; original PC Remote/the reference host stopped
state preserved. Phone and5554 untouched.5556 remains running after automatic
review blocked a combined notes-save/shutdown command ('blocked by policy').
Use docs/next-milestone.md NEWEST entry for exact artifact checksums and next steps.

## User preferences

- Deliver completed results and keep working through the agreed app-family scope.
- Give regular check-ins and actual interface screenshots.
- Compact, plain, beautiful interfaces like Parsec; minimal scrolling on small
  desktop displays. Review at 800×600 and 640×400 logical pixels, including scaling.
- Email/password accounts; no required passkeys or biometrics. Minimum password
  length is eight characters at the user's request.
- Android is client-only. Desktop should eventually combine hosting/connecting.
- Preserve existing remote access and side-by-side installation identities.

## Verified

- Android Preview 10: dock keyboard/mouse, capture escape, trackpad fallback,
  resolution changes and triangle branding. Physical dock input was user-confirmed.
- Side-by-side Windows Secpar Host, separate from PC Remote.
- Desktop development client released for Windows, Linux and both Mac architectures:
  encrypted transport, software video, audio and input. Hardware end-to-end validation
  is incomplete; builds are not proof of supported host/client combinations.
- Dedicated Windows/OMV runners and GitHub macOS build/test jobs.
- Account/friend API deployed at accounts.secpar.win, with D1 and persistent signing key.
- Email/password registration, verification email and sign-in **confirmed working by
  the user on 2026-11-05**. Resend sender uses accounts@mail.secpar.win.
- Browser form origin bug fixed with same-origin referrer policy; verified with a
  real browser. Account-service tests include owner-isolated block lists.

- Desktop Development 2 published: native account/friend management and secure
  last-pair storage, plus the compact Windows host installer. All four CI build/package
  targets passed (run 41985220035). Public download sizes/SHA-256 match the local
  verified artifacts; six direct asset links returned 200. Both Windows executables'
  embedded icon frames match the approved triangle. Native HTTPS reached the live
  account service with normal certificate validation.
- Compact host frontend Home/Settings measured zero main-panel overflow at 640×400
  with sample state. The QR enlargement dialog opens and closes with Escape. No
  installed host or active connection was replaced/restarted during the work.

- Host Home and Devices lists now scroll within their own area. Twelve-device sample
  review at 640×400 and 800×600 measured zero main-panel/horizontal overflow;
  keyboard navigation reached device 12 with main scroll remaining zero. Settings
  still has zero overflow at 640×400.
- Host-enrollment backend deployed successfully (run 42079405866); account CI passed
  (42079362570). Development 3 is published (see delivery links below).

- Update checks now recognize GitHub's expected “no stable release” response and
  offer development downloads, rather than reporting a connection failure. Silent
  updates still require a signed stable release; prereleases are not auto-installed.

- Real workerd/D1 enrollment regression test added to account CI and deployment
  checks. Test tools upgraded after an audit; all 22 tests/type checks/runtime
  smoke passed locally and npm audit reports zero vulnerabilities.

- Development 3 published with six verified public assets: Windows/Linux/Mac Intel
  clients built from 15903ea, ARM client cross-built from b4cb939 (same app/library
  source), and Windows host installer from a9fa7f9. All download HEADs returned 200;
  sizes/GitHub SHA-256 digests match local files. Windows CRT/icon checks and Linux/
  Mac archive, architecture, bundle-version/signature-resource checks passed.
- ARM fallback cross-build 42082328506 passed. Native ARM run 42079362595 failed
  before starting because GitHub could not acquire a runner (capacity annotations).
  Native Apple Silicon execution is still unverified. Normal CI now uses native
  Intel protocol tests plus an ARM cross build; dedicated native ARM checks remain
  available manually. All four normal CI targets passed in run 42082490182. Account CI including
  the workerd/D1 smoke passed again in run 42084030014.
- The published host is an unsigned debug installer and was not installed. Native
  host enrollment needs a real-user check with backup access available; do not
  interrupt the user's sole remote connection to perform that check.

- Visual polish pass completed and user-approved on 2026-11-05: desktop uses a shared control height, deliberate
  page insets, flat navigation underline, tonal/bordered sections and compact friend
  rows. Rendered at 640×400 and 800×600; 14 desktop tests passed. Android now has a
  two-column home layout for wide docked windows, denser mode controls, matching
  48dp Material buttons and consistent mint/orange accents. Android debug/release
  builds and 177 unit tests passed; portrait and wide emulator layout review passed after reducing the preview height to keep
  the primary action visible. Preview 11 retains the Preview 10 signing certificate;
  the debug-only sample activity is excluded from the release APK.

- Desktop Development 4 and Android Preview 11 are published. Desktop CI run
  42087534176 passed all four build/package targets. All seven public downloads
  returned 200; asset sizes/GitHub hashes match local files. Windows icon/static
  CRT, Linux/Mac archive/architecture, Mac bundle version 4 and signature-resource
  checks passed. Android 177 unit tests, release/debug builds and vital lint passed;
  the release certificate matches Preview 10 and the debug fixture is excluded.
- Android portrait, paired wide landscape and unpaired wide landscape samples were
  visually checked. Open screen, Scan code and normal mode controls remain visible.
  A separate Secpar-UI-Review emulator was created on D: (port 5556) after another
  app took over the shared emulator. The isolated emulator is stopped after review.
  No connected physical phone or installed PC host was updated/restarted.
- This UI release requires no PC host update. Android account/friend integration
  and broader physical DeX/window-layout validation remain pending; Preview 13 QR pairing was subsequently user-confirmed on the S23.

- Tray exit discoverability fix: the misleading "Hide from tray" action is now
  "Quit Secpar", separated from Open Secpar. Explicit app.exit(0) bypasses the
  close-window exit guard; the separate Windows hosting service keeps running.
  Host Preview 12 installer built successfully and published with matching
  asset hashes. No installed process/service was stopped to test this change.

- Android scanner startup fix (Preview 12): recovered the Galaxy S23 crash log
  and reproduced the identical exception in the signed Preview 11 APK on the
  isolated emulator. R8 removed the manifest-discovered ML Kit registrars' public
  constructors. Added a targeted constructor keep rule and a ZXing fallback for
  native detector initialization failures. The minified release now opens and
  analyzes camera frames, survives two reopen cycles, handles permission denial,
  and recovers after permission is granted. No native-init fallback or crash was
  logged during those checks; all 177 unit tests passed. Physical Galaxy S23
  scanning was not yet checked in Preview 12; Preview 13 pairing was subsequently user-confirmed. No physical phone or installed host updated.
  A release instrumentation attempt could not run because AndroidX Test calls a
  tracing method optimized out of the app; release verification used the actual
  UI/camera instead. No instrumentation-only keep rules are shipped.
  Preview 12 is published; both Android assets and both Host Preview 12 assets
  returned HTTP 200 with matching local/GitHub sizes and SHA-256 digests. The
  Android certificate matches Preview 11. The isolated emulator is stopped.

- Desktop unification milestone: Windows now has a Hosting tab
  controlling the same installed Secpar engine for Android and desktop clients.
  Pairing QR/link, paired-device removal, display/quality, autostart, file/clipboard
  toggles and direct-access settings are in the desktop UI. Account linking moves
  under Hosting → Settings. A combined installer embeds the desktop binary; the
  existing service/server modes, data directory and TLS identity are retained.
  Windows close-to-tray, Open/Quit and single-instance reopening are implemented.
  The native file/folder pickers and network diagnostics still need migration.
- Android Preview 13 scanner changes: use native potential-code bounds for cropped
  fallback decoding (including camera rotation), remove frame-count-driven zoom
  jumps, and request a focused full-resolution still when preview detection cannot
  decode text. Cameras unable to bind three streams retain preview scanning.
  On the isolated emulator, a real CameraX camera-image fixture was decoded and
  its exact 437-byte link returned to the caller (camera handoff test passed).
  The test intercepts the result and never connects to the fixture host. Earlier
  attempts failed because the emulator image was clipped at the right edge;
  correcting the fixture framing made the camera handoff pass. Native still
  capture callbacks were exercised; the user subsequently confirmed Preview 13
  built-in scanning and pairing on the physical S23.
  179 Android unit tests and 15 desktop tests passed (credential-store test ignored).
  Read-only get_state/get_config calls against the installed host succeeded; no
  OTP was generated, configuration changed, or service restarted by these checks.

- Desktop Development 5 now publishes ONLY Secpar-Windows-x64-setup.exe plus its
  checksum. The separate standalone Windows download and client-only Linux/Mac
  downloads were removed from this release after the user's clarification.
  There must be ONE application/package per desktop OS with both roles; Android
  stays client-only and connects to those same desktop hosts. Background service
  binaries are internal implementation details, not separate user-facing apps.
  All four platform CI jobs passed in run 42105758113, including the ARM cross-build. Those role-limited Linux/Mac artifacts stay internal
  until their hosting implementations are available. The Windows installer was
  unpacked and checked, never installed; no active service was restarted. Static
  CRT/x64 PE checks and seven host command tests passed.
- Android Preview 13 is public; both assets return HTTP 200 with matching digests.
  Release certificate matches Preview 12; debug layout activity is excluded. The
  camera handoff and original/rotated host-QR instrumented tests both passed on the
  isolated emulator. On 2026-11-05, the user confirmed that Preview 13 reads
  a fresh QR code and completes pairing on the Galaxy S23. The built-in scanner
  path is now physically verified; no external Camera app is required for this check.

- Android video pacing work (Preview 14): the user reports periodic video slowdown
  and catch-up while audio stays synchronized, with the reference client on the laptop smooth.
  Read-only S23 logs show c2.qti.hevc.decoder.low_latency at 1920×1080/120fps.
  Identified that every decoded picture was immediately sent to the surface and
  overflow discarded compressed frames without gating dependent P frames until
  a new keyframe. Added a two-picture vsync-paced output queue, a time-bounded input
  queue with keyframe recovery, display frame-rate hints and a realistic codec
  operating-rate hint. Audio and the host engine are unchanged. Eight new queue
  tests pass (187 total), and a real MediaCodec/SurfaceView instrumented test feeds
  120fps synthetic input and verifies the decoded blue picture via PixelCopy.
  This validates the path, not real S23 smoothness; physical comparison is pending.
- Test topology clarified: one Windows PC; CachyOS laptop is the Linux test target.
  OMV is not a streaming target. Linux hosting is the next desktop priority, and
  macOS also needs both roles in its single application. Do not publish separate
  client-only desktop products to meet this request.

- Android Preview 14 published from dd091f6. Both public assets return HTTP 200
  with matching local/GitHub SHA-256 digests and sizes. Certificate matches Preview
  13; both debug review activities and the synthetic video fixture are excluded
  from the release APK. Final builds/vital lint and all 187 unit tests passed; the
  real decoder/SurfaceView/PixelCopy test passed again after diagnostics were added.
  No physical phone installation or installed PC service change was performed.

- Preview 14 physical result: user reports unchanged or worse video slowdowns.
  S23 logs show 8–59 presented fps, stable 11–14ms local decode/submission time,
  almost no output drops and only one startup input resync. This does not support
  decoder queue buildup as the main reported failure. Direct UDP was confirmed.
- Preview 15 work: found that Receiver shares a Crypt instance between its receive
  thread and synchronized sender, but both cipher directions reused ONE nonce
  scratch array. A full-duplex regression reproduced 29 authentication failures
  in 40,000 packet checks before the fix; independent send/receive buffers give
  zero failures. All 188 unit tests pass. A device-provider instrumented test on
  the isolated emulator also passed all 12,000 video/input packet checks. This is
  a proven transport defect; its contribution to the S23 slowdown still needs a
  real-stream comparison. Added receive diagnostics for frame rate, throughput,
  loss, frame-assembly drops, invalid packets, processing wall-time peak and socket
  backlog/drop counts. Audio code and the PC host engine remain unchanged.
- Android Preview 15 published from e489fc6: APK 24,008,327 bytes, SHA-256
  95f92d9cc1c8b92b25c008e2e1170724f2b75f3c34a9f3c58b216b4b621652bf,
  matching GitHub asset digest. The isolated Secpar emulator was stopped after
  verification; the unrelated emulator and physical phone were left untouched.
  Physical S23 result: unchanged or worse. Both video and cursor problems go away
  when playback is PAUSED; the cursor itself does NOT disappear. User corrected
  that misinterpretation explicitly. P15 logs confirm direct LAN UDP to
  192.168.100.130, 4–11 received fps under playback, zero assembly/invalid/socket
  drops, zero measured loss. Capture/encoding/packetization/send path now under
  investigation. Do not ship another decoder-pacing guess.
- Desktop Development 6 / Android Preview 16 implementation: automatic checks of
  product-specific preview releases, explicit download/install UI, SHA-256/size
  verification and Android package/version/certificate checks. Unified Windows
  packages disable the legacy service's unattended timer. No live installation was
  modified. Android has 190 passing unit tests and an emulator activity smoke;
  desktop has 19 passing tests, including corrupted-download rejection. Native
  install/relaunch and physical S23 performance remain user checks.
- Confirmed host packetization bottleneck: fresh ReedSolomon matrices were built
  synchronously per block/frame on the same video/cursor-polling thread. The exact
  host debug profile reproduced 71.466 ms/64 KiB and 237.353 ms/192 KiB. A bounded
  matrix cache plus optimized secpar-stream lowers those to 1.631 and 5.391 ms.
  Nine shared-stream tests pass, including byte compatibility and concurrent loss
  recovery. Fourteen agent tests pass; seven session tests passed and one tight
  timeout test failed during concurrent builds, then passed alone. No capture or
  real service restart was used. Details: docs/video-pacing.md and docs/updates.md.
- Windows packaging first hit low C: disk space. No cache was deleted: automatic
  review rejected that cleanup. Builds continue with a copied compiler cache and
  temporary output on D:/Secpar-CI/secpar-host-updates-target. Originals retained.
- Published Windows Development 6 from f30d1dd: one installer, 9,825,691 bytes,
  SHA-256 60316dd65ee435292bcbdab3bc596d8c7e096e94a68fb3285f50332081da0528.
  Packaged desktop bytes match the built x64 UI; host bytes match after Tauri's
  expected UNK→NSS installer marker patch. Executable code sections match.
- Published Android Preview 16 from ddbf61d: APK 24,008,155 bytes, SHA-256
  96d53836ecba5c9b4c7eb26e9d416b4a8f4b97aba0ded141b71e03720cb3c7aa.
  Version code 516, same signing certificate as prior previews, no test video
  fixture included. All 190 tests pass; release/vital lint pass. Final update UI
  smoke passes on phone and 800×600 isolated emulator layouts, with screenshots
  under outputs/ui-review. Four public asset links return 200; GitHub digests
  match local checksums. All four CI jobs pass in run 42135559751, including native Intel macOS and ARM cross-build.
  Physical S23 host-fix test requested asynchronously. Do not install/restart the
  live Windows service or physical phone to force that result.
- User confirms Desktop Development 6: video and cursor are perfect on the S23.
  Rare slight audio crackle/slowdown remains and is absent in the reference client. This is
  treated as a Secpar audio defect, not a general device/network limitation.
- Android Preview 17 work corrects ignored/partial AudioTrack writes, false frame
  accounting and dropped MediaCodec input when busy. It primes 30 ms, preserves
  waveform samples under backpressure, drains delayed decoder output, and adds
  underrun/queue/sequence-gap diagnostics. No video behavior or PC audio code changes.
  The real Android Opus/AudioTrack fixture test preserves all 144,000 sample frames.
- Desktop Development 7 work places Check for updates / Download update on one row.
  Download remains visible and greyed out without an available update, while busy,
  or once downloaded. Both states reviewed at 640×400 with native screenshots.
- Published Android Preview 17 and Desktop Development 7 from 22f9fff. APK:
  24,024,539 bytes, SHA-256
  49938d047f2760672a5134b46d18bbdbf4fd510528d7b40390faef4749cac485.
  Windows single installer: 9,829,835 bytes, SHA-256
  00be8f68b5baff14e8a61619a5b2d501fe85fdf11ee5f31801eb606201a7f9e4.
  Both GitHub digests match local files; direct APK/installer links return 200.
  APK retains the signing certificate; synthetic audio/video test assets excluded.
  Packaged desktop matches the built UI, and the host matches with the expected
  Tauri installer marker. All 195 unit tests and vital release lint pass. Final
  Android Opus/AudioTrack smoke again preserves all 144,000 sample frames. Desktop
  tests: 19 passed. Windows/Linux CI pass in run 42142493406; Mac jobs pending.
  User asked to test Preview 17 via the new in-app updater. The physical phone and
  installed Windows service have not been modified by tools.
- Preview 17 physical result: occasional hiccups produce permanent music lag;
  video stays synchronized and the reference client does not hiccup on the same desktop.
  Read-only S23 logs show 60–70 ms queued PCM, up to eight pending packets, 15
  underruns, six overflow packets and six observed audio gaps. No short writes or
  decoder input waits in that session. Do not claim Preview 17 fixed audio.
- Preview 18 work uses host capture timestamps and PRS clock conversion, rejects
  audio older than 40 ms, flushes projected latency over 80 ms, and resets/reprimes
  on real underruns. Five-ms restart fades and gap crossfades soften transitions;
  full Opus PLC is not implemented. Android tests cover a real 180 ms starvation,
  ten delayed packets and return to live audio. Both device tests pass; physical
  S23 comparison is pending. No video or PC engine changes.
- Published Preview 18 from f0d6dde, version code 518. APK 24,024,539 bytes,
  SHA-256 834a38bd267bf4e55f7308c5c073e9a0918b1795d77f1a2a8dc55ac561f7e37d,
  matching the GitHub digest; both release assets return HTTP 200. Same signing
  certificate and no synthetic test assets in release. Release/vital lint and all
  202 unit tests pass. Both Android audio tests pass, including actual starvation,
  ten stale packets and live recovery. Published P17 regression notice pointing to
  P18. Physical audio comparison requested asynchronously. The Secpar emulator was
  stopped after tests; physical phone and installed host left untouched.
- Physical S23 confirmation: Preview 18 audio is "In sync and clean" after the
  hiccup comparison. Windows Development 6 video/cursor and Android Preview 18
  audio are now user-verified. Preserve these working paths while continuing
  Linux/macOS hosting. This does not validate all devices or network conditions.
- CachyOS laptop is confirmed KDE Plasma on Wayland. Linux branch has merged
  main through a7233eb, merge checkpoint 93ed978, and all eight portable core tests
  pass. Branch is pushed; native capture/input and Linux runtime validation remain.
  Work temporarily switches to the requested icon polish.
- Icon update: transparent triangle for desktop PNG/ICO/window/tray/installer;
  Android adaptive background white, foreground scale 0.56 instead of 0.72;
  legacy Android icons use a white tile with matching visual padding. Approved
  triangle paths and colours are unchanged. Reproducible SVG renderer is under
  assets/branding/generate-icons.py. PNG/ICO transparency and foreground safe
  bounds verified, plus circle/rounded-square comparison generated for review.
- Linux portable core was also built/tested natively on the OMV runner as
  ghrunner: eight tests pass. Isolated checkout /tmp/secpar-core.JBPqA6/repo.
  No capture/input or system package installation was attempted on the headless
  server. This verifies protocol portability, not a working Linux host yet.
- Published icon releases from bd3377e: Android Preview 19 (24,080,295 bytes,
  SHA-256 797cf47b5f2c21d87408ad52b594c6e8bde9eae231d8d07c60265931a7dc812a),
  Windows Development 8 single installer (9,807,317 bytes, SHA-256
  ed2c9218a89ab15024d8e176aa717228f2dfad61b6e1614295384a69257fde0a).
  GitHub digests match; public APK/installer links return 200. Same APK signer,
  release/vital lint pass. All ten Android PNG density assets verified in the
  release APK. All seven transparent ICO frames verified in packaged desktop and
  host executables. Android native launcher review shows the new white padded icon
  next to the older black release icon in the isolated emulator. Audio/video code
  unchanged from user-confirmed Preview 18. Phone and installed host untouched.
- Linux port checkpoint is on branch linux-host, commit 7135571, in the adjacent
  worktree work/secpar-linux-host. Shared host protocol/control code passes eight
  portable wire-model tests and 14 Windows TLS/pairing/relay tests. Native Linux
  capture/input and Linux runtime checks are still pending. Merge main's subsequent
  Android hotfixes before integrating this branch. No Linux/Mac client-only package
  was published. Main’s later video, updater and audio fixes must be merged before
  integration; work was set aside for Android streaming/audio fixes.

## Active implementation

1. Native Windows desktop sign-in **confirmed by the user on 2026-11-05**: the account appears after browser approval in Desktop Development 2. Friend actions with another real account and restart reconnect are still unverified.
2. Cryptographic host enrollment, restricted machine credentials, local Windows host linking/unlinking and heartbeat are implemented. Verification includes 22 API tests, Rust/Jose signature interoperability, a local Cloudflare/D1 runtime smoke, 14 desktop tests and four host credential tests. Not yet validated against an installed host; friend streaming remains disabled pending host permission enforcement.
3. Compact desktop layouts reviewed with native-rendered screenshots at 800×600 and 640×400. Host pairing/settings reviewed in the actual frontend with sample state; settings now has zero scrolling at 640×400.
4. Last paired-computer persistence is implemented; the Windows credential-store roundtrip passed using a disposable entry. Native Windows sign-in is confirmed; cross-process reconnect and Linux/macOS native sign-in still need real-user checks.

Guest-grant signature verification and an atomic replay guard are implemented as
an isolated host module, with a public Jose interoperability vector. Four tests
pass, including simultaneous replay, wrong host/expiry, token-supplied keys,
algorithm confusion, altered signatures and forbidden permission claims. They do not
yet admit guests. The remaining security boundary is recorded in
`docs/guest-access.md`; video and both TCP/UDP input must enforce the same policy.

## Still required

- Full saved-computer list, real host/client validation and packaged updates.
- Android account/friend integration. Windows host enrollment/presence are implemented but still need an installed-host user check.
- Broader Android/DeX layout and lifecycle checks; built-in Galaxy S23 QR pairing is user-confirmed in Preview 13.
- Physical high-DPI reviews on Windows, Linux and macOS; current compact layout checks use controlled logical viewport sizes.
- Guest admission enforced by host (separate from owner tokens), permissions and live revocation.
- Complete desktop unification on all platforms; Windows UI/service package is built and published; native installation remains unverified.
- Linux capture/input/encoding host; macOS capture/input/encoding host.
- Hardware decoding, audio/video timing, IME/full keyboard handling and routing benchmarks.
- Concurrent streams, encode fan-out, independent keys/permissions, controller seats.
- Test all nine desktop host/client combinations plus Android-to-each-host, LAN and remote.
- Signed distribution and stable releases only after the corresponding validation.

Own relay at relay.secpar.win is reserved, not deployed or migrated into current apps.
Current remote profiles may still use the original relay; changing one side alone can
strand existing connections. LiveKit was discussed, not selected as a replacement.

## Delivery links

- Repository: https://github.com/modnite/Secpar
- Desktop development 8: https://github.com/modnite/Secpar/releases/tag/v0.1.0-secpar-desktop-dev.8
- Previous desktop development 7: https://github.com/modnite/Secpar/releases/tag/v0.1.0-secpar-desktop-dev.7
- Previous desktop development 6: https://github.com/modnite/Secpar/releases/tag/v0.1.0-secpar-desktop-dev.6
- Previous desktop development 5: https://github.com/modnite/Secpar/releases/tag/v0.1.0-secpar-desktop-dev.5
- Android Preview 19: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.19
- Previous Android Preview 18: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.18
- Previous Android Preview 17: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.17
- Previous Android Preview 16: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.16
- Previous Android Preview 15: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.15
- Previous Android Preview 14: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.14
- Previous Android Preview 13: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.13
- Previous desktop development 4: https://github.com/modnite/Secpar/releases/tag/v0.1.0-secpar-desktop-dev.4
- Android Preview 12: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.12
- Host Preview 12 (tray Quit): https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-host-preview.12
- Previous desktop development 3: https://github.com/modnite/Secpar/releases/tag/v0.1.0-secpar-desktop-dev.3
- Previous desktop development 2: https://github.com/modnite/Secpar/releases/tag/v0.1.0-secpar-desktop-dev.2
- Android/host Preview 10: https://github.com/modnite/Secpar/releases/tag/v3.0.3-secpar-preview.10
- Account sign-in: https://accounts.secpar.win/auth/sign-in

This list is a work record, not a claim that the app family is complete.

- 2026-11-06: 3.1.0 Windows release built from optimized release profiles for both UI and host (6,501,246-byte installer). Isolated native tray check passed hidden→Open and minimized→Open. Desktop tests: 20 passed, one OS-vault integration check ignored. Installer payloads matched release binaries (expected NSIS marker patch only), transparent content-addressed ICO included, no debug/review binaries or PDBs. Shortcut icon repair covers upgrades and the finish-page desktop shortcut. Linux launcher identity/cache and Mac versioned-icon packaging corrected; native Mac runtime remains unverified. Installation/publication pending. User release/version rules are in docs/versioning.md.

- 2026-11-06: Windows 3.1.0 published, then installed successfully on this PC (installer exit 0). Installed UI/host both report 3.1.0; UI launched and Secpar service is running. Both public Desktop and all-users Start-menu shortcuts explicitly reference the installed transparent, content-addressed Secpar ICO. Independent PC Remote/the reference host not modified.
- Android 3.2.0 / code 520: floating capture bubble removed; capture and PiP actions are full-width, single-line controls inside the panel. PiP keeps the video SurfaceView, releases remote input and hides local controls; hiding/dismissing the stream ends control. Native emulator entry/return/input tests passed (three earlier checks; two final PiP lifecycle checks). All 205 unit tests passed, including encrypted wake-link storage, request validation and migration of existing HA preferences. Optional HTTPS wake POST supports router/NAS/helper endpoints without requiring HA; local wake also sends directed subnet broadcasts. Release R8/vital lint passed; same signing certificate and package identity retained; APK is non-debuggable and review activities absent. Physical S23 PiP/remote wake still need user testing. Publication pending final UI review.
- Linux native hosting work is preserved on linux-host: owner pairing over pinned TLS, portal-consented monitor capture and keyboard/mouse through KDE Wayland, GStreamer hardware candidates with software fallback, system-output audio, authenticated PRS transport in the same desktop executable. Ten native host tests and 20 desktop tests passed on OMV; optimized combined executable built. Synthetic capture test uses videotestsrc, never the server's screen or input. Real KDE consent/streaming is unverified. Remote relay/account hosting, guest sessions, distribution/update integration and macOS hosting remain unfinished. Do not publish client-only archives as completed desktop apps.

- Android 3.2.0 published at https://github.com/modnite/Secpar/releases/tag/v3.2.0 with a 24,080,455-byte Secpar.apk; GitHub SHA-256 matches 2da22cb19b40999623c2033ef84b94b4ef26cbf81e9684c7a93401315ab2623d. Final full-width single-line controls screenshot checked at outputs/ui-review/android-controls-3.2.0.png. Final native PiP entry/return and dismissal tests both passed. S23 validation requested; no physical phone was modified. Windows shared-host extraction regression run: 132 passed, six intentionally ignored. Platform CI run 42174275218 in progress.

- Linux 3.3.0 packaging implemented: one AppImage with optimized host/client, bundled capture/encoder/audio plugins and dependency closure, transparent icon and license notices. Pinned/verified appimagetool 1.9.1 and runtime 20251108. Extracted package audit passed matching ELF/icon/version, no debug/review payloads, no missing dependencies and bundled plugin loading. Size 23,120,376 bytes; SHA-256 1032dd06530e80c6f35c599dd372e056b70748a292e818e83ac16b912d5a9b24. Installer fixture passed process-exit waiting, atomic replacement, automatic launch and quoted launcher/icon creation with spaces/percent in the user directory. Linux updater now launches the verified AppImage installer and closes the old app so replacement can proceed. Native KDE/Wayland screen sharing remains unverified. Linux public release pending final UI review/source commit.

- Linux 3.3.0 test release published: https://github.com/modnite/Secpar/releases/tag/v3.3.0. Final readable Hosting layout at 640×400 checked in outputs/ui-review/linux-hosting-640.png. Public AppImage is 23,120,376 bytes, SHA-256 588cd4bb346409d0ee08bfe8f713355a6aaad09fd7bedff7962da9fe11942be6, matching GitHub. One optimized host/client product, no separate client download. Marked prerelease because native KDE Wayland streaming still needs laptop validation; LAN owner-hosting limitations are explicit. Final Windows desktop checks also passed (20; one vault test skipped). Redundant platform CI runs cancelled; concurrency now avoids duplicates. Latest CI run 42176134216 is in progress for 18bb9ea. User's installed Windows Secpar service remains running. Closed only our tray-review process and emulator-5556; physical S23 and unrelated emulator-5554 untouched.

- 2026-11-06 user confirmed Android 3.2 PiP entry/return works. New reproducible issue: desktop video pause/resume permanently silences Android audio until reconnect. S23 PcrAudio log showed continuous packet decode but monotonically increasing staleFrames with queuedMs=0. Host regression reproduced exactly: a 25 ms capture leaves a 5 ms tail, then resumed PCM incorrectly inherits old timestamps indefinitely. Regression failed before fix and passed after shared capture-time AudioFrames reanchors at discontinuities, drops only incomplete old PCM and preserves contiguous batches. Windows WASAPI also respects in-batch discontinuities/timestamp-error fallback; Linux uses shared framing. Host full tests: 133 passed, six skipped; shared core 11 passed; Linux host ten passed. Building 3.4.0 optimized Windows/Linux fixes.
- User's CachyOS AppImage failed before window creation with NoGlutinConfigs/NotSupported(provided display handle is not supported). Reproduced identical failure using the public AppImage in an isolated current Arch/Weston Wayland environment. Loader trace: bundled Wayland 1.23 hides system Wayland, causing Mesa EGL's wl_fixes_interface to be unresolved. Excluding bundled libwayland-* fixes startup. Actual rebuilt AppImage passed native Wayland window title plus rendered wl_surface buffer checks (test-wayland-startup.sh), not just an X11/review-binary test. Build runner has no Docker access for ghrunner; tests were run by root in isolated containers. No Docker privileges granted to the runner; no server screen/input was captured.
- New required feature: same-account Windows/Linux automatic host enrollment/discovery and LAN authorization without app prompts, account-synchronized computer list/access usable from Android after account sign-in, with LAN-first then anywhere connectivity. Existing account computer records currently only hold name/platform; desktop remembers one local computer; Android lacks account UI; Linux host lacks account enrollment and relay. These gaps must be implemented, not represented as already available. Finish/install 3.4 audio/startup fixes first, then continue this ownership flow. Never upload reusable pairing secrets in plaintext or accept LAN presence as identity.

- 3.4.0 published for Windows/Linux. Windows updated successfully (installer exit 0, UI and host both 3.4.0; service running). User confirmed Linux app launches, signs in and connects to Windows. This validates Linux as a client on CachyOS KDE Wayland; it does not yet validate native Linux hosting.
- Public website deployed and verified at https://secpar.win/ (workflow 42184485853 passed). www redirects to root; accounts remain on accounts.secpar.win. Rubik sourced under OFL, approved Secpar wordmark, current per-platform verified downloads, accurate Linux/macOS status, no trackers. Browser checks passed at desktop and 375px phone size with no horizontal overflow and full download labels. Screenshots outputs/ui-review/secpar-site-live.jpg, secpar-site-desktop.jpg and secpar-site-mobile.jpg. Website uses existing Secpar Cloudflare account/repo and refreshes downloads on releases.
- 3.5.0 three-device streaming limit implemented for Windows/Linux via shared race-safe RAII reservations, held until streaming workers finish. Three slots accepted; fourth refused with connection_limit and device wording; failed starts/disconnect release capacity. Three capacity tests, 14 shared core and ten Linux host tests passed, along with Windows 133-regression run and a separate three-device controller-isolation test. Native Windows controller allocation remains per authenticated device; physical multiplayer and desktop hardware-controller forwarding are not yet validated/complete. Android 205 tests and minified release build passed, certificate/package retained, version 3.5.0 code 521. Linux production AppImage again passed native Arch Wayland window/render checks. Optimized Windows installer payloads verified. Publishing/installing 3.5 next; account-discovery and professional desktop UI work still required.

- 3.5.0 is published for Windows/Linux/Android. GitHub asset digests match staged
  release checksums. Site download refresh 42204063388 passed. Windows installation
  is waiting at the OS administrator prompt; installed app still reports 3.4.0.
  Do not report the update installed until version/service readback confirms it.
- Hosting settings polish: aligned two-column display/quality controls, grouped
  device access and connection/startup switches, Account action moved out of the
  settings scroll area. Native-rendered 640×400 review caught bottom clipping;
  section spacing was corrected so all six settings fit. Review screenshot
  outputs/ui-review/hosting-settings-640.png; larger-window review also checked.
  Desktop regression suite: 20 passed, one OS-keychain integration test skipped.
  This UI change is not yet in a published binary.
- Account-owned access API implemented with private owned-computer presence,
  enrolled-host polling, bounded two-minute bootstrap requests, requesting-session
  isolation, encrypted-at-rest one-use results and enrollment/revocation checks.
  New cases exercise isolation, invalid links, racing claims, expiry, cancellation,
  relinking, ciphertext swapping and sign-out. Local workerd/D1 runtime verifies
  the actual AES-GCM/database roundtrip. Native applications still need integration;
  no claim that automatic pairing is available in current releases.

- Windows 3.5.0 installation completed (exit 0); installed host/UI both 3.5.0,
  Secpar service running. Installed host hash matches the verified installer
  payload. User then confirmed a second device fails with capture/locked-screen
  error in either connection order. New strict hardware regression reproduced it:
  first HEVC stream starts, second capture fails. DXGI permits one duplication per
  output/process, irrespective of the new three-slot capacity counter.
- Shared Windows capture now uses one producer per monitor, latest-frame delivery,
  bounded immutable GPU texture leases and independent client encoders/transports.
  Actual hardware regression passes three concurrent streams (HEVC + H.264 + H.264),
  fourth rejected at the connection limit, disconnect/replacement succeeds, and
  capture closes after the last viewer. Received 89/285/263 video packets plus 46
  replacement packets in the checked run. This fix is not yet in a public binary.
- UNRELEASED account integration is in the main working tree: shared machine
  enrollment/proof/heartbeat/pair-request polling; Windows DPAPI adapter preserves
  existing file format; Linux private machine credential storage and enrollment;
  independent owner pairing codes beside the manual QR; atomic code/context/device
  creation; account-tagged device credentials and account unlink revocation;
  desktop automatic enrollment, owned-computer list and account-namespaced saved
  access. Native GUI sample fits 640×400. Shared tests 21 passed, desktop 22 passed
  (one vault test ignored), Windows agent 15 passed (one live relay test ignored),
  including concurrent actual TLS pairing and manual-access preservation on unlink.
  Linux earlier baseline passed 11 host and 20 desktop tests before the latest
  account test additions; refresh those checks. Android accounts and Linux remote
  relay/media integration remain unfinished. Do not ship this tree as completed 4.0.
- Latest user steering: source requirements are recorded in AGENTS.md. Narrow the
  app, version beside logo, separate host/client settings, presets labeled by real
  resolution/FPS, configurable one-hand shortcut replacing Ctrl+F12, less website
  prose and real client hardware decode options. Linux laptop/Linux playback/cursor is poor;
  current desktop OpenH264 decoding is CPU-only. Restore Android icon background
  to BLACK, keeping the existing padding/geometry. These additions remain required.

- 2026-11-06: Windows 3.7.0 published and installed (host/UI readback3.7.0, exit0, service running). User confirms Android video smooth again after zero-wait shared DXGI capture. Controlled same-binary latency A/B and three concurrent hardware streams passed.
- Android/Linux3.8.0 published: https://github.com/modnite/Secpar/releases/tag/v3.8.0 (ecfc96c). Android APK24079999bytes SHA256e989b09d869825fec2d79625a1d6d403de80d0f5ba9c574536674d3906599542; same signing identity/package, non-debuggable/minified, review/test payloads absent, black icons retained. Linux23386616bytes SHA256aa935ab2421b0582f333cc995b9773184201a59ed9351be46cbc566f5f428f01. GitHub digests verified; site refresh42262590998 passed.
- Android fixes: capture-time PCM timeline + bounded recent clock probes; initialize audio before firstPROBE; bounded audio-only restart after codec/output failure (permanent dead-state bug fixed); free native dock pointer without capture/release shortcuts; absolute input only on video hit target; focus/input safety, clickable Android overlays; streaming text clipboard/refocus; compact stable checking/online home layout and600x420dp freeform default.
- Validation:217 unit tests; all five real audio gates pass including exact144000 frames, repeated silence/switches, deliberately stopped decoder recovering in sameplayer and180s continuous acceptance/sync. Virtual no-audio sink has artificial underruns, so no physical audible-continuity claim. Four input, two PiP and one video-pacing check pass; PiP final task cleanup made one-shot. Wide/small synthetic layouts visually reviewed; debug/review builds kept local. Release APK cold-launch succeeded on5556, then ONLY our emulator shut down. User's5554 and physical phone untouched.
- Linux3.8 adds off-UI bounded decoding, real VA-API decoded-frame probe and software fallback;26 desktop tests plus native Arch Wayland AppImage rendering pass. Linux laptop driver/performance and actual KDE hosting remain physically unverified; user cannot test Linux currently.
- User requirements saved in docs/user-requirements.md, linked from AGENTS.md: new prompts accumulate; audio/video regression gates; Android-dock free pointer/cursor responsiveness; clipboard; compact loading state; responsible narrow subagents. Two fork-none subagents used, no fanout. Main account-owned foundation remains unreleased; Android accounts, Linux anywhere integration and macOS hosting still required. Awaiting S23 audio validation on3.8; do not claim project family complete.

- User physically confirms Android3.8 audio stays live and recovers after pauses/video switches; free dock pointer and Android/PC text clipboard both work. Latest assessment: "This version is simply perfect so far". Record Android3.8 + Windows3.7 as approved baseline. Keep unfinished account/platform work separate and preserve regression gates. Linux testing remains pending; do not assume physical Linux laptop validation.

- Preserved the user's approved Android3.8.0 +Windows3.7.0 baseline. Continued
  Android account work separately on main: fixed-origin typed API and encrypted
  owner/session-bound credential store,19 focused tests passed (zero failures or
  errors). Tests cover request/link validation, credential redaction, expiry,
  sign-out/manual-pair preservation, cross-account isolation, late response writes,
  corrupt storage and encrypted-grant relocation. No existing streaming/input/audio
  sources changed. Not integrated into the UI or released; controller/home/session
  integration and an actual account-to-host test remain required.

- Android account UI/controller/store integration implemented locally.252 JVM tests
  pass, eight layout/input/PiP/video instrumented cases pass, and an actual pinned
  TLS owner pairing/reconnect/sign-out between Android5556 and an isolated native
  Windows test host passes. Backend responses in that bridge are scripted; no live
  user account/auth claim. Two storage/lifecycle bugs from one bounded read-only
  agent review fixed, plus explicit account credential routing beside manual pairs.
  No audio/video engine changes, no installed-app updates or published artifacts.
  Compact600x420 and360x640 screenshots saved with synthetic names. Additional
  cancellation-generation/expiry fixes unit-tested after the instrumented gate;
  final production APK still needs rebuilding and matching native account release.

- Linux host latency and resize (branch claude/linux-perf, not released). The 3.16.5
  lag came from the VA encoders, not from the embedded pointer. They ask upstream if
  the source is live when the caps arrive, pipewiresrc says no at that moment, and the
  encoder then holds every frame back by four. The chain now answers that query itself.
  Loopback pointer jump to decoded frame on the headless KDE session (Intel iHD,
  1366x768): 223 ms before, 76 ms after (about 35 ms of that is the test decoder).
  3.16.4 has the same delay on all content, the client drawn pointer only hid it.
  A client size change used to reach pipewiresrc, which reconnected its stream. On a
  virtual KWin output that resized the screen and the video stalled (3.16.4 too). The
  source is pinned to the display size, reconfigure events stop at the queue, a VA
  encoder gets a new chain on a size change instead of renegotiating (destroying its
  context aborts the process on the iHD driver), and a panic in the video thread ends
  the stream with an error. The abort itself was not reproduced here: this iHD does not
  abort. Real Android app on emulator-5556, HEVC, nine live size changes: host stays up
  and every size is right. Tools and numbers: test/linux-perf/README.md.

## Controllers from physical pads (branch claude/gamepad, not released)

Before this the Android app only had the on-screen pad, and neither desktop client read any
physical controller. Now the Windows client reads XInput, the Linux client reads evdev and
Android forwards Bluetooth and USB controllers in Screen, Remote and Gamepad modes. Details:
docs/gamepad.md. The Windows host looks for ViGEmBus on every connection and Hosting says when
it is missing. (Since 4.2.0-r40 the Windows host uses VIIPER and the usbip-win2 driver, both
installed with Secpar; ViGEmBus is no longer used.) The desktop client shows a notice when a controller is plugged in and the host
cannot create virtual pads. New `session::Event::Rumble` and `Event::PadSupport` carry the
host's rumble and ability to the UI. The wire protocol is unchanged.
Verified on real hosts: Windows XInput capture and rumble through ViGEmBus on this PC
(desktop/tests/gamepad_windows.rs). Linux capture to the host's real uinput virtual pad and
rumble back, with fake uinput pads on the OMV box (as root, test only).
Android: unit tests, plus the debug app on emulator-5556 against this PC's Windows host. An injected
gamepad key in Gamepad mode created a virtual pad on the host and leaving the screen removed it.
Not verified: a physical controller of any kind, macOS, DualShock without a wrapper on Windows.

- Files page slow through the account path (branch claude/files-slow, not released). The
  LAN connection itself takes 40 to 60 ms from a Windows PC to a Linux host (TLS, upgrade
  and hello are each a few ms). The time went into the account path around it: every
  Open asked the account for the computer list first, the account worker held commands
  behind a 30 s sync, pairing was polled every 2 to 3 s, and a second connection was made
  next to the preview's. Now a saved credential connects at once, the sync and pairing
  run beside commands, pairing is automatic in the background (300 ms polls), the Files
  page takes the preview's connection, LAN addresses on this network start first and the
  last working route is kept on disk. A timing log (docs/account-owned-access.md) shows
  every step. Numbers and what was not measured are in the commit message.

- Stream keyboard and fullscreen (branch claude/stream-keys, not released). Fullscreen is now
  a property of the stream: the app window never goes fullscreen, and leaving a stream by any
  route restores the window's size and position. On Windows a low-level keyboard hook, up only
  while a stream is on screen with focus and the keys going to the host, sends Win, Alt+Tab,
  Alt+F4 and the other system shortcuts to the host first, with a heartbeat watchdog and
  release of held keys on removal. The client's own hotkeys moved behind the escape keys
  (Ctrl+Alt by default, changeable in Settings, Keyboard). Details and what cannot be
  intercepted (Ctrl+Alt+Del, Linux grabs): docs/stream-keyboard.md. Verified with unit tests
  on Windows and the OMV box, a real window driven through the fullscreen rules, and the real
  hook fed synthetic events. Not verified: real Alt+Tab or Win swallowing on a live desktop
  against a real host.

## Header layout follow-up (not released)
Refresh, account sign-in/sign-out and updates use labelled Lucide glyph buttons in
the common header. Removed repeated Android tab titles and the duplicate friend
permission list from desktop host settings. Friend permissions remain in Friends.
Android debug build and desktop checks pass; running Android/Windows fixture
screenshots reviewed. Published3.18.0 assets and installed apps are unchanged.

User playback acceptance: controller input latency improved, but frame pacing is
still uneven on Linux AND Android when playing games from the Windows host.
Direct decoder delivery is not a complete pacing fix. Compare shared Windows
capture/encoding cadence and packet arrival before assuming a Linux-only cause.

## Android audio recovery follow-up (private candidate)
Android playback no longer flushes solely because AudioTrack's cumulative underrun
counter increases. Fresh PCM resumes through the existing track; capture-age and
queue deadlines still bound latency, and stale audio and codec failures retain
recovery paths. The shared deadline replaces the earlier 40 ms age-only discard.
All five real Android decoder/output tests passed, including three-minute playback,
silence, video switching, decoder failure and exact decoded-sample preservation.
Physical Galaxy S23 validation: steady speaker volume and no cutouts, confirmed
again by the user. Preserve this audio baseline while addressing frame pacing.
The private candidate is not a public release. Frame pacing remains unresolved;
keep the next public release on hold pending its validation.


## Desktop Files follow-up (not released)
The Files page uses compact Lucide file/folder/download controls, a bounded folder
navigation menu, aligned transfer rows and a persistent Cancel downloads action.
The action rejects queued and late children of cancelled folder requests, removes
partial files and cancels the active host file worker. Uploads and later explicit
downloads remain independent. Optional request batch tags and the `fsbatch` capability
preserve older clients; older hosts require reconnecting before another download
after cancel-all because they cannot identify late folder children.

Verified: 31 client file tests, 15 shared host file tests, eight protocol tests and
30 desktop file tests passed (one existing real-host test remains ignored). Native
isolated Windows fixtures reviewed at 420×640 and 640×400 with an active folder
and queued children; a layout regression also checks cancellation/upload controls
against their clipping rectangles. Linux handler changes are present but have not
been compiled or physically tested in this pass. No installed app or service was
restarted. The public release remains blocked on Android and Linux frame pacing.


Desktop navigation follow-up (not released): Files is a visible action on owned,
manually paired and shared computer cards, and returns to Computers. Shared files
retain the existing guest permission request. Settings keeps Client and Host groups
expanded in one vertical scroll, including paired-device management. Four card
tests pass, including independent Files/Connect click targets at narrow and wide
widths. Native sample layouts reviewed at 420x640 and 640x400 for cards and both
settings groups. No installed app, engine or version changes in this follow-up.


## Windows hardware encoder integration (3.20.0 draft)
The FFmpeg-enabled host excludes Media Foundation encoding. It saves backend and
preset choices, uses native NVENC on NVIDIA by default, and includes FFmpeg NVENC,
AMF and Quick Sync. Codec selection and encoder recreation use the saved settings.
The dependency build pins the reference host, its matching FFmpeg/SDK patches, and Intel's
static dispatcher. See encoding-backends.md for build instructions and limits.

On an RTX2060, native NVENC and FFmpeg NVENC each passed five functional checks:
H264/HEVC headers and forced keyframes, bitrate changes, preset output and settings
compatibility. Both also passed actual two-viewer decoding and shrink/grow tests,
with no detected corruption or decode errors. AMD/Intel hardware validation remains
open. These results do not establish remote presentation pacing.

The normal optimized 3.20.0 release artifacts are in a GitHub draft: Windows
installer 4,179,440 bytes, Linux AppImage 8,681,976 bytes, Android APK 8,656,466 bytes.
The installed Windows footprint is 10,087,854 bytes including its uninstaller and
notices; its executable is 9,884,160 bytes. Debug binaries and static archives are
excluded. The Windows and Android artifacts are installed for validation. There
is no separate private build cycle. Android and Linux gameplay pacing acceptance
is still required before publication; packet-arrival measurements are insufficient.

Linux's decoding/presentation implementation and Android's transport are unchanged.
The Linux package includes the shared desktop UI changes. Android retains the
accepted audio fixes. Neither package constitutes a full the reference client engine migration.
Client and Host settings remain expanded; Files is available on computer cards.
The encoder form was reviewed at 420x640 and 640x400 logical pixels.

CI test corrections preserve the relay's minimum rate interval without imposing
an upper scheduling deadline, verify direct packets leave its gate unchanged, and
wait for ViGEm's first updated XInput report instead of its neutral startup report.
The relay and controller checks pass locally. Full cross-platform CI is in progress.

## 3.20.1 public release preparation

The user now requests public optimized releases after package checks, with manual
client updates and physical testing by the user. This supersedes the publication
hold recorded above. Non-UI changes no longer get additional local self-test
cycles; UI changes retain local visual/layout checks.

Windows audio capture uses the same Pro Audio MMCSS task as the reference host. Registration
is scoped to its capture thread, reverts when it exits, and falls back to normal
scheduling if unavailable. Four existing host audio tests passed before the latest
workflow instruction. The observed audio dips have not been declared fixed.
Android adds timing-only reset reasons without changing its playback algorithm.
Linux includes the shared UI and version update; its host encoder, client decoder
and presentation path are unchanged. Test Linux against the updated Windows host.
The cross-platform CI run with the macOS loopback setup passed on Windows, Linux,
macOS x64 and the macOS ARM cross-build. Actual Mac hosting remains unverified.

3.20.1 is now public with Windows installer, Linux AppImage and Android APK;
uploaded asset SHA-256 digests match local packages. Client installation/testing
is left to the user. No audio/pacing acceptance is claimed. Linux and macOS media
engine improvements remain active work, not completed by the Windows changes.

## Android 3.20.2 audio recovery

Separate the80ms output-queue limit from a160ms maximum incoming packet age.
Startup expiration measures time spent buffering locally, rather than including
network transit. This prevents a delayed packet from immediately expiring the
small reserve being rebuilt after a hiccup. Video and all desktop media paths are
unchanged. Windows and Linux remain3.20.1. Audio packet loss itself is not repaired
by this change; physical confirmation is left to the user. No local functional
self-test cycle was run, following the latest workflow instruction.

## Linux3.20.3 decoder input/output separation

VA-API frame submission no longer waits up to100ms for each packet's output.
Decoded pictures arrive through the GStreamer appsink callback, including the last
picture before input goes idle. Host capture timestamps and negotiated frame
intervals replace synthetic100fps timestamps. Output pictures carry their input
generation so callbacks from discarded work cannot overwrite a newer stream.
Both pending GPU work and compressed input are bounded; a stalled decoder still
falls back to software. The synchronous wait remains only in the capability probe.

GPU-to-CPU NV12 readback remains. This is not a full the reference client decoder/renderer
migration or a verified1080p performance fix. Publish after compilation/package
checks and let the user test the Linux laptop, following the non-UI workflow.
Android3.20.2 feedback: volume dips gone, audio much improved, occasional hitches
remain. Preserve this recovery behavior; do not call all audio problems resolved.

Linux3.20.3 is published after optimized compilation and matching package checksums.
The site serves Linux3.20.3, Android3.20.2 and Windows3.20.1 independently. Physical
Linux acceptance is pending. Android logs also show encoded-audio queue overflow;
retain that as a lead for the occasional remaining hitches, not a proven diagnosis.

## Linux3.20.4 controller feedback cleanup

User reports1080p VA-API works until a Bluetooth controller connects, even idle,
while using5GHz Wi-Fi;720p remains stable. This is not a proven decode ceiling or
2.4GHz interference. A focus-loss comparison is pending to isolate active input.
Avoid uploading or stopping an already-stopped Linux force-feedback effect for
repeated zero-rumble requests. A failed stop write remains retryable; nonzero
refresh behavior is unchanged. This removes redundant kernel/Bluetooth output
work, but its effect on this reported video slowdown is unverified. No decoder,
video pacing or audio changes; user tests the public non-UI update.

## Linux3.20.5 decoder backlog recovery

User confirms decoder changes in the supplied timing log were manual; do not
mislabel them as automatic fallback. Maximized and subsequently smaller windows
can also become choppy, so fullscreen alone is not an established cause.

Separate transient hardware-queue pressure from a device failure. On pressure,
flush the pipeline safely and request a fresh keyframe while retaining VA-API.
Actual decoded output resets consecutive failures. Three recoveries within five
seconds, repeated recovery without output, a failed reset, or device errors still
select software. Existing queue
bounds remain. Recovery and fallback reasons are logged without media content.
This corrects permanent fallback on a temporary backlog; it is not confirmation
that every reported hitch has the same cause. Non-UI build/package checks only;
physical testing remains with the user. Android audio is unchanged.

## 2026-12-01 — Coral, Windows controllers and GPU allocation

The main PC, `D:\secpar-coral-win-review`, base `20b18cf204ca104ed51af6d450545a34ab620e18`.
The Windows client builds SDL 3.4.20 for gamepad input. The Windows host still
used ViGEmBus then (replaced by VIIPER in 4.2.0-r40). The Direct3D renderer releases stream resources on disconnect
and requests smaller allocator blocks. Cached host encoder choices bypass
D3D11 device creation.
`scripts/build-windows-release.ps1` built the x64 test installer with FFmpeg and
GPU isolation. `cargo test --release --locked --manifest-path desktop/Cargo.toml --features ffmpeg,gpu-isolation --lib gamepad:: -- --test-threads=1`
passed 21 tests, including SDL virtual input and disconnect. Physical pad
support, VRAM savings and the source of frame doubling still need verification.

## 2026-12-02 — Coral, Windows host idle GPU load

The main PC, `D:\secpar-coral-win-review`, base `20b18cf204ca104ed51af6d450545a34ab620e18`.
The installed build logged 2–4 new captures and 58–59 sends per second with a
viewer connected. Of the sends, 55–56 were repeats. Windows measured a 44.9%
peak on the host's video-encode engine in a separate three-second sample.

The revised host sends ordinary repeats at most twice per second and lets
joins and recovery requests bypass the limit. A still picture can recover
with one keyframe. Additional capture subscribers reuse the existing device.
The native GDI thumbnail test produced a 320×180, 230,400-byte bitmap on
The main PC. The full-resolution DXGI thumbnail path remains a fallback.

Windows x64 installer built with `scripts/build-windows-release.ps1`. Host
tests with `--no-default-features --features ffmpeg,gpu-isolation` passed 6
thumbnail tests and 17 session tests, with 2 session tests ignored. The RTX
2060 hardware loopbacks passed in 4:2:0 and 4:4:4 under simulated packet loss.
Game stability, installed VRAM savings, and other GPU vendors remain unverified.

Owner confirmation, 2026-12-02: Windows-to-Windows controller forwarding works
with the controller connected by USB and Bluetooth. The owner also reports
lower RAM usage. That observation has no matched before-and-after measurement.

## 2026-12-02 Controller reconnects and tray indicator

Coral, the main PC, D:/secpar-coral-win-review, base
20b18cf204ca104ed51af6d450545a34ab620e18.

Desktop and Android clear held controller input when Secpar loses focus.
The host keeps the same virtual controller when that client reconnects
while other remote controllers are active, or during the five-second
grace period. Windows and the game assign the initial player numbers.
The Windows and Linux tray implementations display a mint dot while
viewers are connected. Hovering shows the incoming viewer count.

The 21 Windows desktop gamepad tests and seven Windows host pad tests
passed. The three-client test retained the disconnected controller
beyond five seconds and reused it on reconnect. All 394 Android unit
tests passed. The tray artwork and tooltip test passed for icon sizes
of 16, 22, 32, and 44 pixels. A four-player game, physical focus changes,
Linux runtime behavior, and live tray transitions still need verification.

## 2026-12-02 Linux and Android test builds, the main PC update

Coral, the main PC, base 20b18cf204ca104ed51af6d450545a34ab620e18.

The optimized Linux executable built in Ubuntu 24.04 WSL using
cargo build --release --locked --manifest-path desktop/Cargo.toml --bin secpar-desktop.
Linux laptop resolved its shared libraries with ldd. The Linux desktop suite had
177 passes, eight ignored tests and two known native decoder recovery failures.
The gamepad and tray tests passed. A private Linux test archive is on Samba.

The Android debug APK built with :app:assembleNonRootDebug. All 394 unit tests
passed, and the APK launched and responded in the existing Android emulator.
Physical streaming and release signing still need verification.

The main PC installed the authorized Windows test build. Its executable matched
the built hash, the app window responded, and the Secpar service listened on
TCP 48999. The Linux laptop stream performance issue remains open.

## 2026-12-02 GPU allocation lifetime and Linux decoder recovery

Coral, the main PC and Ubuntu 24.04 WSL, base
20b18cf204ca104ed51af6d450545a34ab620e18.

Windows drops unused DXGI capture textures after 500 ms without a new
picture, retaining active leases and one spare. Encoder imports no longer
keep retired capture slots alive. Four Windows capture tests passed,
including the independent-device conversion and keyed-mutex checks.

Linux bounds the VA driver workaround to eight started or parked chains
per host process. After the limit, new sessions try the available
non-VA encoders and an existing VA stream keeps its size. The Linux client
now receives pipeline errors when idle and measures completed-frame
latency. The 179 desktop tests passed, including both decoder recovery
regressions. Eight tests were ignored.

Android creates full-colour upload buffers and textures for the path
actually used, and creates the intermediate RGB texture only for scaling.
394 unit tests passed. The Android review emulator verified individual
full-colour pixels after encoding, decoding and rendering a frame via
the CPU-upload path. Android release packaging now errors without
release signing, and version.txt matches the r38 manifests.

The optimized Windows and Linux test builds were staged privately on
Samba. The Android debug build stayed local. Physical before-and-after
GPU memory, gaming stability and Linux laptop streaming performance remain open.

Linux laptop also produced a private Arch secpar 4.2.0.r38-1 package via
SECPAR_RELEASE_TAG=v4.2.0-r38 python3 desktop/packaging/archpkg.py.
pacman read its metadata and the packaged ELF matched the Linux test
binary's SHA256. The package is on Samba. It was not installed.

## 2026-12-02 Windows process roles and idle GPU initialization

Coral, the main PC (Windows 10 19045), D:/secpar-coral-win-review,
base 20b18cf204ca104ed51af6d450545a34ab620e18.

With the GPU-memory test build installed and one viewer connected,
the RTX 2060 reported 2217 to 2250 MiB dedicated usage of 6144 MiB.
Windows attributed 145 MiB to the host worker and 64.4 MiB to the UI
in the initial sample. A later sample put the host near 158 MiB. These
are observations under the installed build, without a matched comparison.

Windows host settings now use DXGI adapter metadata. They do not open
a D3D device or start an encoder probe. The streaming host applies GPU
scheduling priority when the first video pipeline starts.
Both encoder settings tests passed.

The NSIS installer includes three executables with distinct PE descriptions
for the UI, boot service and streaming host. Extraction confirmed the
names and matching binaries. The sign-in hosting model and the service's
worker job remain in use. The service no longer polls tasklist for its own
name. The live build and connection were left intact. Task Manager
grouping and before-and-after VRAM remain to be checked after installation.

## 2026-12-02 Windows connected VRAM measurements

Coral, the main PC, D:/secpar-coral-win-review, base
20b18cf204ca104ed51af6d450545a34ab620e18.

The owner reported that older whole-card readings ranged from 10 to
22 percent while games still crashed. The new target is 3 to 5 percent
of dedicated VRAM for Secpar with a viewer connected.

The lower-memory installer uses one D3D11 device for capture and
encoding. Native NVENC and the FFmpeg bridge reuse a single
conversion target. The Media Foundation backend retains its ring.
Static capture retires its final unused texture after two seconds.

Measured peaks for the isolated loopback host process on the RTX
2060 were 109.2/128.5 MiB for the previous two-device path and
46.7/53.7 MiB for the new shared-device path at 720p (4:2:0/4:4:4).
The new host peaked at 56.4/125.9 MiB at 1920x1080. Three concurrent
hardware sessions and a replacement viewer received video. The
FFmpeg NVENC full-colour loopback also passed. These are mostly
static loopbacks with simulated packet loss. Installed end-to-end
VRAM with the UI and a viewer, high-motion streaming and game
stability still need a matched run. The installed host's viewer
was left connected.

## 2026-12-02 Renderer-free Windows tray and installer ordering

Coral, the main PC Windows 10 19045, Ubuntu WSL and Linux laptop, base
20b18cf204ca104ed51af6d450545a34ab620e18.

Windows autostart uses the Win32 notification area without constructing
an eframe window or graphics device. Closing an inactive window returns
to that tray. Active streams and pending file operations retain the
existing behavior. The native tray still lists incoming viewers and
polls host status on a separate thread. Seven Windows GPU counter
samples showed no GPU memory or engine rows for the standalone tray
fixture, which answered its open signal. The visible desktop UI still
uses its existing graphics renderer. Windows laptop runtime testing is pending.

Decoder capability checks on Windows and Linux now wait until streaming.
Windows thumbnails use GDI without a DXGI fallback. All six thumbnail
tests, including real capture on the main PC, passed. Linux desktop tests had
179 passes and eight ignores. Linux laptop packaged the optimized binary for
Arch and verified its dependency relocations and installed-file hash.

Android interrupts delayed relay startup when a stream closes and clears
the renderer and decoder callback references. The updated debug APK
passes 394 unit tests and the full-colour pixel test on the review
emulator. Real device lifecycle profiling is pending.

Interactive setup defers the service startup until its Finish action
or window closure. A silent install starts hosting after the file
operations. The current installer rebuilt with that change. A separate
unprivileged NSIS fixture passed install, upgrade, a forced rollback
and uninstall in a scratch folder. Its interactive auto-close emitted
one completion signal. The fixture did not change the installed Secpar
service, registry or updater. The new package has not been installed.

## 2026-12-02 Windows CPU-rendered idle window

Coral measured the visible Secpar settings window on the main PC. Dedicated
GPU memory was 64.4 MiB with hardware Direct3D 12 and 16.1 MiB with WARP.
The CPU/GDI review window used zero dedicated and shared GPU memory at
idle. It kept the same window handle when it switched to Direct3D 12
for a synthetic stream, reached 72.1 MiB of dedicated GPU memory during
that test and returned to zero on disconnect. The review build captured
the running settings window. The standard Windows desktop test suite
passed 196 tests, with eight ignored.

The `windows-software-ui` Cargo feature enables this path in a Windows
test build. The separate `windows-software-review` feature adds the
synthetic stream and screenshot controls. Real streaming, the tray
transition and the active fallback on Windows 10 hardware still need
validation. The installed application and host service were kept in place.
The optimized x64 test installer was staged in the Samba release share
under `Secpar-r38-Coral-CPU-Idle-Test-2026-12-02`. Its copied hash matched
the local build, and its payload contains the desktop, service and
host worker without the review executable.

## 2026-12-03 Main PC hosting and relaunch follow-up

The owner confirmed zero GPU activity while Secpar was idle and reported
about 14% GPU activity while hosting 1080p. A later the main PC sample put
whole-card dedicated use around 2.4–2.6 GiB on its 6 GiB RTX 2060.
Windows attributed 3D activity of up to 33% to Client Server Runtime
Process and Video Encode activity of up to 3% to the Secpar host worker
over ten reads. One process-memory sample reported about 58 MiB for the
host worker and 95 MiB for Client Server Runtime Process. Some Windows
10 process-memory readings exceeded card capacity, so they cannot
account for the card total. Four NVIDIA driver recoveries were logged
December 1–2. The retained Secpar log starts after those events.

The staged package uses the existing Tauri NSIS installer with modified
hooks. The owner wants Secpar to auto-launch after installation and
reopen after an in-app update. The Finish page still owns interactive
launch. The service updater uses `/S /UPDATE`, which starts the service
in the silent hook, and the existing user-session helper handles
reopening. The scratch NSIS fixture confirmed the silent callback
sequence and the separate explicit relaunch switch. A real in-app
version-to-version update still needs validation.

## 2026-12-03 Windows reconnect redraw, device layout and controller input

The owner reported that the last stream frame stayed on screen on
disconnect and confirmed that GPU utilization and VRAM were acceptable.
The DXGI swap chain now presents on a separate child window. On the main PC,
a synthetic stream displayed colour bars, accepted a real mouse click
on its menu and restored the Settings screen after disconnect. Windows
kept the same parent handle. Dedicated GPU memory measured 0 MiB before
the stream, 72.1 MiB during it and 0 MiB after it.

Desktop Settings uses Client and Host. Paired devices is collapsed on
entering Computers and expands upwards from the bottom of the page.
Both states were captured at 640 × 400. Desktop controller reports now
go from the capture thread to the session without a UI repaint. The
worker polls focused controllers every 4 ms and preserves button
edges when reports back up. Windows passed 197 desktop tests and Linux
passed 180 under WSL, with eight ignored on each. Physical USB and
Bluetooth latency remains unmeasured.

The dark and mint setup uses a custom NSIS presentation. An isolated
fixture launched exactly once via Finish. A silent upgrade retained
its data and left launch to the updater. The installed Secpar service
and driver were kept in place. The Windows controller backend comparison
verified signed VIIPER and usbip-win2 packages and exercised four targets
through the VIIPER C API with attachment disabled. Game enumeration,
player slots, rumble and latency still need an attached test.

The themed x64 test package is staged under
`Secpar-r38-Coral-Redraw-Theme-Test-2026-12-03` in the Samba release share.
The copied file and all three packaged executables matched their build
outputs. The themed package has not been installed on the main PC.

## 2026-12-12: Setup installs directly; smaller installer and fonts

Secpar Setup (setup/) no longer carries a second NSIS installer that it unpacked to %TEMP% and
ran elevated. `secpar-pack` appends the staged install folder (xz, x86 filter) to the Setup exe,
and Setup installs, updates and removes Secpar itself: same folder, Apps listing, shortcuts (with
the com.secpar.host app id), service, firewall rules and legacy cleanup as hooks.nsh did. The
installed `uninstall.exe` is Setup with only the file list, so removal gets the same window.
`/S`, `/UPDATE`, `/NS`, `/D=` keep working for the updater and scripts; silent runs log to
%TEMP%\secpar-setup.log. The window is drawn on the CPU (egui software renderer + GDI) with only
the app's fonts. The Windows release workflow installs, updates and removes the build on the
runner and screenshots each Setup page.

Inter and Space Grotesk are subset (scripts/fonts/subset.py) on every platform: 954 KB to 346 KB.
Measured on r69's files: payload 9.3 MB (NSIS) to 7.7 MB, Setup window 6.5 MB to about 2.1 MB.

## 2026-12-19 to 2026-12-21: 4.3.0 to 4.3.5

4.3.0 (self-hosted servers, federation, community relays, no-account streaming nearby, native
Quick Sync and AMF) shipped on every platform. Since then:

- 4.3.1: Connected/Disconnected popups come from their own thread, so they show while the
  window is closed to the tray; a host's deliberate disconnect shows "Disconnected by <computer>"
  instead of an error; full colour starts at the bitrate it needs, comes back after a dip on
  Windows hosts and says when it changes; FEC rises for far viewers who keep waiting for resends;
  Android dropdown lists fixed; Android logo back in the upright phone header.
- 4.3.2: Linux host keeps relay candidates that arrive while a stream starts and runs on its own
  runtime, which fixed failed friend streams and the host dropping off friends' lists; a
  friend's device name shows in the host's Connected list.
- 4.3.3: Stats for nerds (renamed on every client) with packet loss both ways; Linux host logs
  fps, bitrate and capture-to-send time; Linux host sends its pointer shape apart from the
  picture through its own PipeWire stream.
- 4.3.4: Light and OLED themes and five accents on desktop and Android, stream bar stays dark
  and takes the accent; Windows Setup adds a Defender exclusion for the install folder, with a
  warm-up fallback and timed steps.
- 4.3.5: four more accents (Cyan, Lime, Gold, Red) and a custom colour picker with a hex field;
  a custom colour is lightened or darkened to 4.5:1 contrast on the theme's page.

Not yet verified on real hardware: the Linux pointer on a real KDE/GNOME session and the native
Intel/AMD encoders from 4.3.0. The Defender step was verified on Windows (2026-12-21).

## 2026-12-23: 4.4.0

The 21 items of the optimization review, on Windows, Linux and Android first. The Mac files,
built from the same commit, were added to the release later the same evening.

- Streams: relayed video stays inside the relay's packet limit; a stream starts near the last good
  bitrate for that network; FEC comes out of the video's share after a queueing cut; lost key and
  button releases are sent again; error correction uses vector instructions; packets are spread
  over a shorter time when both ends are on a cable.
- Codecs: HEVC on desktop clients, HEVC on NVIDIA hosts heals without a key frame, a Codec choice
  on desktop and Android, frame rate, bitrate and full colour change without a restart.
- Switching computers from the stream bar on desktop and Android.
- Delay part by part in Stats for nerds.
- Lighter: Mac and Linux clients draw the decoder's picture on the graphics card, Linux hosts
  convert there, the desktop stream window redraws only when something changed, hidden previews
  pause, Android polls less and gives the system performance hints.

Not yet verified on real hardware: the relay changes on a real relay, the shorter spread on a wired
network, a switch between two real computers, performance hints on a phone, the new codec work on
AMD, Intel and Mac, and Linux hosts on AMD or NVIDIA graphics or KDE.

## 2026-12-24: HEVC on Windows without Microsoft's extension (in 4.4.1)

PR #153, merged after 4.4.0. The Windows app asks the graphics driver for HEVC directly, then tries
Media Foundation, then stays on H.264.

Checked on an NVIDIA RTX 2060 without the extension: every picture matched the reference decoder
for plain 1080p, full colour, a refresh sweep and size changes. A lost picture damaged 5 pictures.
At 60 fps a 1080p picture is ready in 1.7 ms on average, full colour in 3.3 ms (one took 16 ms).

Not tested on AMD or Intel graphics.

## 2026-12-24: Stats for nerds pin (PR #158, in 4.4.1)

- Stats for nerds has a pin on desktop and Android. Pinned, the delay and video numbers stay over the
  stream with the bar open or closed, clicks go through them, and the choice is remembered.

## 2026-12-24: faster start, Wi-Fi priority, transfers beside a stream (in 4.4.1)

All apps and hosts:

- A stream starts without waiting for either side's public address; it follows when it is known
  (`latecand`, docs/remote-protocol.md). Older versions on either end wait as before.
- Packets are marked for Wi-Fi priority after a short trial per network (docs/stream-protocol.md).
- File transfers make way for a stream on the same link. On a 20 Mbps test link with a 10 Mbps
  stream, the stream's median delay stayed at 0 ms instead of 30 ms, and the copy ran at 8.4 Mbps
  instead of 9.3.

Desktop app: `connect.log` gets a `queue` line every 10 s with packets dropped on this device, and
the thread that reads packets runs ahead of ordinary work.

Windows host: NVIDIA's two-pass mode can be switched on with `SECPAR_NVENC_TWO_PASS=1`. It is off
until the card test (`two_pass_on_this_card`) shows a better picture without cost to games.

Checked with unit and local network tests. Not yet tried between real devices or on real Wi-Fi.

## 2026-12-24: 4.4.1

Windows, Linux and Android first. The Mac files were added later the same
day. It has the three entries above, all 17 items of the second optimization review, and friends'
computers in the stream bar.

- Switching: friends' computers are in the Display list, with the request sent and withdrawn there.
- Sound: a client that loses packets gets every sound packet twice, gaps up to 40 ms are filled, and
  desktop clients play 1% faster after a pause until the queue is short again.
- Windows Setup: unpacks and checks while the old host runs, swaps only changed files, waits for the
  new host to answer and puts everything back if it doesn't.
- Updaters: small check file, progress, resume, rollback on every desktop, no second question on
  Android 12 and later. Patches start with 4.4.2 (docs/updates.md).

Not yet verified on real hardware: a switch to a real friend's computer, the pin in a live stream,
sound on a lossy link, Wi-Fi priority, transfers beside a stream between real devices, a whole
update on macOS, and the first silent Android update (4.4.1 to 4.4.2).

## 2026-12-24: frozen picture on Android from an Intel host

Found in the logs of a phone streaming from an Intel laptop: the picture stopped twice while the
pointer kept moving and the host kept taking input.

- Slow links, every client: frames held behind a lost one stay long enough for the resend to arrive
  (up to 0.9 s at a long round trip), and Android decodes them when they are released together
  instead of throwing them away for their age. Hosts send repeated key frames no closer than one
  round trip.
- Intel HEVC on Windows: the encoder may keep up to four frames before it gives the first one back.
  That was taken for a failure.
- A Windows host whose encoder keeps failing in HEVC or AV1 goes on in H.264. A Linux host ends the
  stream with an error and uses another format for the next one. Both skip the failed format until
  they restart. When no encoder works the client is told, instead of keeping the last picture.
- Android full colour: waits for the view the old decoder still holds. If full colour can't be drawn
  the stream goes on in normal colour, and the format is no longer blamed.
- Android sound: an output that is briefly full loses one packet instead of being emptied, and
  playback starts when a small output is full.

Checked with unit tests and a simulated oneVPL runtime that keeps 0 to 3 frames. Not yet run on a
real Intel GPU or phone.

## 2026-12-24: 4.4.2

Windows, Linux and Android first, Mac files the same evening. It has the entry
above and the camera and microphone work (PRs 169, 171 and 173).

- Cameras: switching cameras in a stream shows the new one at once, virtual cameras are read in
  their own format, quality follows the connection, and a camera that stops is opened again for 15
  seconds. 720p or 1080p, H.264 over the internet, USB webcams on Android, libcamera cameras on Linux.
- Linux hosts: a camera for each connected device, set up under Settings, Host.
- Microphones: echo and noise removal on computers, no quiet voice from silent channels, and the
  system's default is followed unless one is picked.
- Settings: Test beside a microphone or camera shows its level or picture.
- First release with patches for the updaters (docs/updates.md).

Not yet verified on real hardware: the frozen picture fix on a real Intel host and phone, 1080p on a
Windows host, a phone's H.264 camera, a USB webcam on a phone, echo removal in a room, two cameras on
a Linux host and a laptop camera behind libcamera.

## 2026-12-24: Intel hosts, second round

Windows
- Bitrate changes reach a running Quick Sync encoder. The driver refused nearly all of them by the
  rules in Intel's published source, and the host recorded them as done.
- A second loss or a bitrate change during a refresh sweep no longer leaves part of the picture broken.
- A graphics driver restart reopens the screen and the encoders instead of leaving the last picture up.
- Encoders slower than 30 pictures a second are noticed, so full colour goes back to normal colour.
- An encoder that fails after every frame no longer restarts forever. FFmpeg's is tried first.
- A saved encoder that belongs to the laptop's other GPU no longer stops a stream.

Linux
- Intel GPUs with only the low-power encoder (Arc, Core Ultra) use it instead of the processor.
- Key frame requests work before GStreamer 1.26. The encoder's buffer stays two seconds and follows the
  bitrate; bitrate rises are grouped because each one costs a key frame.
- The Balanced and Quality presets reach Intel's encoder. The default stays the encoder's own setting.
- A failing encoder is opened again once, then replaced. HEVC that leaves frames out becomes H.264.
- Full colour that the GPU refuses goes to normal colour instead of the processor.

Checked with unit tests, a simulated Intel runtime and pretend VA encoders. CI compiles
the Windows host but does not run its own tests. Nothing here has run on a real Intel GPU.

## 2026-12-25: Slow, missing and second encoders

- The frame rate follows what the encoder manages, instead of frames that come late and uneven.
- "Prefer smooth motion" in the stream menu trades picture size for frame rate. It shows only when
  the host says its encoder can't keep up, and is off by default. Desktop and Android.
- Full colour turned off by a slow encoder comes back when there is room.
- Encoder timings and failures are remembered per graphics chip and driver for a week.
- Viewers share an encoder from the start when there is no time for a second one.
- The processor encodes at 720p and 30 frames a second when no graphics chip can.
- Stats for nerds says when the host's encoder is the limit.
- Linux hosts with two graphics chips list both under Encoder.

Checked with unit tests and a type check of the Windows host. Not run on a real slow or missing encoder,
or on a computer with two graphics chips.

## 2026-12-25: several viewers and far links

All clients and hosts
- Packets lost on a far path are sent again for longer, and a gap is asked for whole, so a loss no longer
  starts over with a key frame. Resends take at most a fifth of the bitrate.
- A link that was full from the start is found by its loss, so thin links get a picture.
- Viewers outside the local network take turns sending. One on a thin line doesn't hold back the others.
- When a path gets longer or shorter mid-stream, the bitrate recovers in about a second.
- A relay that goes away is noticed and replaced. A community relay that doesn't answer leaves Secpar's own.
- Windows, Linux and Mac clients keep the stream when the computer changes networks, like Android: they send
  the new public address, open a new relay and call the host again.

Linux host
- A failing encoder ends only its own viewer's stream, and a slow viewer holds nobody up.

Relay server
- With an upload limit, streams get equal shares. A paused, full or used-up relay doesn't answer pings.

Checked with unit tests and a simulated network with one to three viewers at 20 to 300 ms. Not tried on
a real far link or with real viewers side by side. A 3 Mbps link still gets no picture.

## 2026-12-25: Android streaming list (PR 186)

- Heat lowers the quality in steps before the device throttles; 90 and 120 Hz are held where the
  screen stays slower; Frame pacing has a Fastest choice.
- A change of networks keeps the stream. Hosts that list `roam` wait 12 s for a silent device, send no
  picture after 5 s and let go of held keys. The device sends its new public address and relay.
- A stream that a lock or a call ended comes back within 5 minutes.
- Sound: mute when headphones go, match Bluetooth sound (off by default), pause other sound (off by default).
- Input: taps in dp, smooth and sideways scrolling, both rumble motors, and a stylus that hovers, clicks
  right with its button and, on hosts that list `pen`, draws with pressure and tilt. Windows needs 10 1809
  or later. Linux needs write access to /dev/uinput and a single screen; elsewhere the pen is the mouse.
- Desktop: a graphics decoder that worked and then failed is tried again after 1, 2 and 4 minutes. On
  Windows the app starts itself again after a graphics reset and opens the same computer.

Checked with unit tests on Android, desktop and both host crates, and a Windows type check. Not run on a
phone, with Bluetooth, a stylus, or through a real graphics reset.

## 2026-12-25: 4.4.3

PRs 175, 177, 178 and 183 to 186, with the full lists there, and the fixes for the small dips found by
comparing with 4.4.1 and 4.4.2.

- Long distances and several viewers: resends for far clients, turns on the upload, a control queue per
  viewer, and fresh bitrate figures when the path changes.
- Android: stuck decoders, networks that change, sound, stylus, two-finger scrolling, heat, frame pacing.
- Intel hosts: bitrate changes without a key frame, driver restarts, low-power encoders on Linux.
- Mac: decoding on older Intel Macs, sound outputs, Cmd shortcuts, sleep, updating.
- Every screen: long names, long lists, errors, offline and signed-out states.

First checked with unit tests, renders and simulations only. Long distances are still only simulated, and
Linux hosts and AMD graphics weren't measured. Mac stays on 4.4.2 until both versions are compared on one.

Measured on a phone afterwards, 1080p at 60 fps: 99 to 122 pictures skipped in 90 seconds, against 19 to 27
with 4.4.2, for 10 ms less delay. The cause that fits is the rule that skipped a picture whenever one kept
waiting behind the shown one; a simulation with uneven arrival on a 60 Hz display gives the same figures. The
rule is gone from the Android app (version code 675). Measured again on the same phone, five runs: 11 to 29
pictures skipped, and the delay is back to 4.4.2's. Good home Wi-Fi only, a 60 Hz screen while streaming.

Measured on an Intel laptop as the host, against 4.4.2: HEVC first came out below the bitrate it was asked for
and about 1 dB lower, so it opens with 4.4.2's settings again and gives the same bytes at all eight settings. A
new bitrate costs it one key frame. H.264 is 0.3 to 2.4 dB better; at 3000 kbps on p1 it was 0.06 dB lower, so
below 5 Mbps at 1080p60 it opens with 4.4.2's buffer. The build that puts both together has not run on the
laptop, only its parts. An encoder that never finishes a picture is now closed on its own thread, also not tried.

## 2026-12-25: Slow encoders on Linux hosts

- Full colour goes when the encoder leaves frames out, and comes back when there is room.
- "Prefer smooth motion" works with Linux hosts, and stats say when the encoder is the limit or the
  processor encodes.
- Formats that were too slow or failed are remembered for a week, as on Windows.

Linux hosts keep VA encoders that stopped, as closing one ends the app on Intel's driver. A later stream
with the same source, size and encoder now takes one over instead of opening another, so the limit of
eight a session is no longer used up by reconnecting or by going back to an earlier size. One that does
not start again within a second is left alone, and new ones are opened from then on.

A Linux host whose VA encoder can't keep up goes on with the chip's low power encoder first, where there is
one beside it (Intel, Skylake to Tiger Lake). Format, colour and size stay. The normal encoder still
comes first, as it draws better for the same bitrate. Tested with pretend encoders, not on a real chip.

Checked with unit tests and the software encoder. Not run on a real slow graphics chip.

## Several viewers and long distances (December 25)

Twelve of the 13 improvements are built. These are new since the first three went in:

- A short drop keeps a friend's stream, a lossy direct path gives way to a cleaner relay, the relay is
  picked by the whole trip, and IPv6 is tried when IPv4 finds no direct path.
- A quiet viewer leaves unused upload to the busy one. A lost last frame before a still screen is sent again.
- Each viewer has their own size and frame rate on Windows and Linux hosts.
- Linux hosts build a new encoder beside the running one and drop full colour on a thin link.

Not built: strip refresh on Linux hosts. GStreamer's NVIDIA encoder has no option for it, so it needs an
encoder of our own and a Linux PC with an NVIDIA card.

Checked with unit and integration tests, the software encoder on Linux, and the network simulator. Not
tried on real networks or real graphics cards.

## Slow Linux hosts (December 26)

A stream from a dual core laptop ran at 15 to 33 fps in full colour and at 50 to 54 fps in 4:2:0. Full
colour stayed on because only the encoder's time counted, and only while the screen gave 45 frames a second.
Converting counts too now, at any frame rate. The host also holds the performance profile while somebody
watches on mains power, and keeps its log in a file.

Checked with unit tests and a stand-in for power-profiles-daemon. Not run on the laptop yet.

## Repairs without a key frame on Intel Linux hosts (December 26)

Secpar's own VA-API encoder replaces GStreamer's for H.264 on Intel. Measured on a UHD 730 and an HD 5500 with
generated pictures, at 4, 8 and 16 Mbps, on a link 1.5 times as fast as the stream:

- The slowest picture after a loss came 23 to 95 ms late, against 84 to 362 ms, and the second after it was
  sharper in every case.
- Without a loss it was sharper on average over ten scenes at every bitrate, by 0.7 to 3.8 dB, and its slowest
  picture came earlier on average.
- Worse: about 1 dB in normal H.264 at 4 and 8 Mbps when the whole screen changes once a second, some later dips
  at 4 Mbps on the UHD 730, and in low power H.264 one picture up to 20 ms later in 4 of 30 cases.

HEVC stays with GStreamer's encoder. Not tried in a stream on a real desktop yet.

## Friends who dropped without a close (December 28)

A friend whose connection went silent stayed connected on the host, and was refused with "You are already
connected to this PC." The 30 second limit started over every second. It holds now, the same device takes
its old seat over at once, and the host log says when a friend connects, drops or is refused.

Checked with unit tests on the shared host code. Not tried with a real dropped connection yet.

## Keys that repeated by themselves (December 30)

Hosts repeat a held key from its press until its release arrives. With the shortest repeat delay in Windows
(250 ms), a release held up that long on a far or lossy link typed a row of letters. Clients now say every
50 ms that a key is still down, and hosts stop repeating it soon after they hear nothing. Lost releases also
go out again ten times a second until the host has them. Ctrl+Alt+Del held down goes out once.

In a simulation with 136 ms each way, a tap whose release got stuck typed 5 letters with 300 ms of nothing
getting through, 18 with 700 ms and 42 with 1.5 s before, and one now. A key really held for 3 s types as
many letters as before, also with one packet in ten lost. The host log says when a key stopped repeating and
how late its release was. Not tried over a real bad link yet.

## 2026-12-30: 4.4.4

PRs 187 to 210, built from 26017819 for Windows, Linux and Android (version code 676). Mac stays on 4.4.2.

The owner chose to publish without comparing it with 4.4.3, without a whole stream from the Intel Linux
laptop, and without running the finished Quick Sync code of PR 198 on the 8th gen Intel laptop. Also not
tried on real devices: the Android keyboard on a phone (PR 209), the stuck key fix on a bad link (PR 210),
the path changes of PR 192, the tray menu on Windows 11 (PR 201). Known and accepted: H.264 on Intel Linux
hosts is softer at 4 and 8 Mbps in the scenes listed in PR 200.

## 2027-01-02: 4.5.0

PRs 214 to 217, built from 344ab1a2 (the same files as main at 4d0f6af8) for Windows, Linux and Android
(version code 677). Mac stays on 4.4.2.

Compared with 4.4.4 on a Linux client and a Windows host, 18 connections each: no slower to connect, the
same CPU, encoding time and memory. A phone on another network reached a Windows PC directly. The two
versions connect to each other both ways. Not tried: updating an installed 4.4.4 on Windows, fast motion,
bad connections, a 4.5.0 phone with a 4.4.4 PC outside an emulator. Known and accepted: one more round trip
when connecting through the meeting point.
