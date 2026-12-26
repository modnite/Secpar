# Hardware encoding

The Windows host encodes natively on every GPU vendor: NVENC on NVIDIA, AMF on AMD
and Quick Sync (oneVPL) on Intel. Each bridge takes the converter's NV12 D3D11
texture; nothing goes through system memory. FFmpeg's AMF and Quick Sync encoders
stay in the build as a fallback when the native one does not open, and an older
saved choice (`ffmpeg-amf`, `ffmpeg-qsv`) now means the native encoder. Media
Foundation encoding is excluded from that build.

Host settings save the encoder and its preset. Changes apply to new connections.
NVENC and Quick Sync show all seven presets (P1 fastest to P7 best quality; Quick
Sync's target usage 7 to 1). AMF shows its four: speed, balanced, quality and high
quality. All keep low-delay rate control, no B frames, key frames only on request
and BT.709 limited-range output.

Bitrate changes apply to the running encoder on all three. FFmpeg's AMF encoder
only read the bitrate when it opened, so before the native bridge an AMD host
never lowered its bitrate on a bad connection.

NVENC heals a lost frame with one intra-refresh sweep, for H.264 and HEVC. The host
checks that the sweep carries a recovery point, which clients need to know when the
picture is whole; without one the encoder goes back to key frames. NVENC writes
the HEVC count as an unsigned number, so the host rewrites it as the signed one the
format has. NVENC keeps one reference frame while refreshing: with three, H.264 healed
and then copied old damage back from a partly healed frame. Quick Sync does
the same for H.264, started through a parameter reset. A loss during a sweep starts it over, and a
bitrate change waits for its end: both used to leave part of the picture unhealed. A driver that
refuses sweeps, or doesn't mark them, goes back to key frames. GPUs without the fixed-function
(low power) encoder open without it, with two frames in flight. AMF recovers with
key frames.

Quick Sync HEVC without low power can't sweep. After a second loss within a minute the bridge keeps one
picture a second and has the encoder predict the next frame from it, so a lost frame no longer costs a
key frame. It needs two reference frames, which costs the fastest preset a little picture, so it ends at the
next bitrate change after five minutes without loss. The frame header says how far back the picture is
that a frame was made from, and clients name the first frame they lost: a picture older than that is
whole on their side. A loss that began before the kept picture, a viewer that joins and an older client
still get a key frame.

Intel's runtime refuses a bitrate change that alters the encoder's buffer, and older ones refuse any
in HEVC with constant bitrate (read in Intel's published Media SDK 22.5.4 and oneVPL 23.2.3). The
bridge tries a change when it first opens. Where that works, it sizes the buffer for twice the opening
bitrate (H.264 below 5 Mbps at 1080p60: only at the first raise, as room costs it a little picture).
When every viewer is within 5 ms and not on a relay, H.264 at 12 to 40 Mbps (at 1080p60) gets a buffer of 8
frames instead of 4, for 4 to 7 dB more picture; its largest pictures are about four times as big, so
farther viewers keep the smaller one. The encoder starts over once for it, with a key frame.
Past that, below an eighth of the opening bitrate (a quarter with the bigger buffer), or when the driver refuses, the encoder starts over
with a key frame, with a wait between: 1 s for a deep cut, 5 s for a small one and 15 s for a raise.
The older runtime can wait without end when it is closed with a frame the GPU never finished, so the bridge
closes such an encoder on its own thread and the stream goes on with a new one.
`scripts/test-quick-sync-bridge.sh` runs the bridge on Linux against a simulated runtime with those rules.
`scripts/check-quick-sync-driver.ps1` compares the bridge with an earlier release's on a real Intel PC.

An encoder that fails twice in a row is replaced by FFmpeg's for the same GPU. When the graphics driver
restarts, the host opens the screen and every encoder again, for up to 15 seconds. A second restart
within two minutes means H.264 without sweeps, a third ends the stream. A saved encoder
that isn't the captured display's GPU gives way to that GPU's own.

Each viewer has an encoder, up to three. A picture goes to all of them first and the
results are collected afterwards, so they work side by side on the GPU instead of one
after another. Bitrate and, on NVENC, frame rate change on the running encoder; the
others reopen for a new frame rate. Going to or from full colour reopens that
viewer's encoder only.

When encoding takes longer than a frame, colour gives first (mixed streams, then full colour), then
gradual refresh, then the frame rate, which follows what the encoder reaches. With "Prefer smooth
motion" on for every viewer the picture shrinks a step before the rate drops. All of it comes back once
there is room, later after each relapse. What a picture took is kept per graphics chip, driver and format
in `encoders.json` for a week, so the next stream starts where the last one ended up and skips formats
that are too slow there. A format that failed in two runs of the host is skipped for a week too.

A viewer joining a slow encoder shares it from the start instead of getting one of its own.

Linux hosts do the same with two differences. The frame rate has no step of its own, because the queue
before the encoder already leaves out frames it has no time for. An encoder counts as slow only when
frames go missing, since VA encoders work on two pictures at once. A change of size or colour opens a
new encoder there, so automatic ones stop while enough are left for changes a person asks for.

Without any working graphics encoder the processor encodes H.264 with OpenH264, at most 1280x720 and
30 pictures a second. It is never tried before the graphics chips.

The implementation follows the pinned the reference host revision recorded in
`scripts/encoder-deps.lock.json`, including its Windows hardware-frame setup and
the matching build-deps patches. FFmpeg links into the host through avcodec and
avutil. The native Quick Sync bridge links Intel's static oneVPL dispatcher from the
same prefix, and the native AMF bridge uses the AMF headers there; the AMF runtime
itself comes with AMD's driver. No FFmpeg command-line program is launched. The Intel dispatcher loads
the installed GPU runtime. Hardware frames remain on the GPU; the bridge does
not download pixels to the CPU.

## Build

Windows requires Visual Studio C++ build tools, CMake, Ninja, and MSYS2 with make,
nasm and pkgconf. Run `scripts/build-windows-encoder-deps.ps1`, optionally passing
`-CacheRoot` to reuse a source cache. `-Offline` requires every pinned source to
be cached. The script applies the matching the reference host patches and builds static
libraries without programs, decoders, container formats, network support or debug
symbols. It writes source revisions and license notices beside the libraries.

Set `SECPAR_FFMPEG_DIR` to the printed prefix and use
`RUSTFLAGS=-C target-feature=+crt-static` with the `ffmpeg,gpu-isolation` Cargo
features. `scripts/build-windows-release.ps1` uses those features by default and
includes the dependency notices in the installer. Static library archives and
compiler tools are not packaged.

## Validation and platform limits

The NVIDIA tests exercise native NVENC and FFmpeg NVENC on an RTX 2060: H.264 and
HEVC headers, forced keyframes, bitrate changes and all three presets. These
checks do not establish presentation pacing on a remote device. `native_intel_and_amd_encoders` runs the
native Quick Sync and AMF bridges on any Intel or AMD GPU in the PC, display or not:
key frames, parameter sets, bitrate changes, every preset and the refresh sweep. Availability probes open
a small H.264 session on the capture adapter; successful probing does not guarantee
every resolution or concurrent-session count.

Linux desktop navigation and settings use the same UI code. Linux hosting and
decoding still use their existing platform paths; this Windows bridge is not a
Linux engine migration. Android currently uses Secpar's inherited PRS transport,
MediaCodec decoding and AudioTrack playback. It does not run the reference client or Artemis.
The full Android engine migration is deferred; preserve the accepted audio and
input behavior while changing the host.
