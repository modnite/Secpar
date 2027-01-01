# PRS: PC Remote Stream Protocol v1

The real-time media and input channel between PC Remote Host (`host/`) and the Android app (`app/`). Control (pairing, session setup) stays on the TLS WebSocket agent (`docs/protocol.md`). **Both sides must match this file byte for byte.** Change the doc first, then both sides; `docs/prs-vectors.json` holds the shared test vectors.

All integers are big-endian.

## Session setup (over the TLS agent)

```json
→ {"t":"stream.start","w":1920,"h":1080,"fps":60,"codecs":["hevc","h264"],"maxKbps":40000,"audio":true}
← {"t":"stream.ready","codec":"hevc","w":1920,"h":1080,"fps":60,"port":51234,"session":3735928559,"key":"<base64, 32 bytes>"}
→ {"t":"stream.stop"}
← {"t":"stream.error","code":"no_encoder|capture_failed|busy","msg":"…"}
← {"t":"cursor.shape","png":"<base64>","hx":0,"hy":0,"name":"text"}
```

- `stream.start` field rules:
  - `codecs` lists what the phone can decode, best first, from `"av1"`, `"hevc"` and `"h264"`. The host picks the first one it can encode.
  - `w`/`h` is the size the phone wants. The host scales on the GPU, keeps the aspect ratio of the captured display, and reports the final size.
  - Requesting `w`/`h` as 0 means "the display's native size".
  - `"chroma":"444"` asks for full colour (see below). Absent or empty means normal 4:2:0 colour.
  - `"smooth":true` asks for a smaller picture rather than fewer frames when the host's encoder is too slow for both. Absent means the size asked for stays and the frame rate gives way.
- `stream.ready` field rules:
  - `session` is a random u32.
  - `key` is a fresh random AES-256 key for this session only. It travels over TLS, and inside the sealed connection when something passes it along ("Sealed connections" in `docs/remote-protocol.md`).
  - `port` is the host's UDP port for this session: 47998 when free (the port UPnP maps for access from anywhere), otherwise any. The agent advertises `stream` in `caps`.
  - `"chroma":"444"` is present when the frames carry full colour; `w`/`h` stay the picture's size.
  - `encoder` is present when the host's encoder holds the picture back: `"slow"` (it can't keep the frame rate asked for) or `"software"` (no graphics chip encodes, the processor does). It comes and goes with later `stream.ready`s of the same session.
  - `colour` (from 4.3.3 hosts) says why full colour is off for a client that asked for it: `bitrate`, `encoder` or `size`. Hosts set it at open and on every switch during the stream. Clients show a short line when it changes; older clients ignore it.
- Full colour (4:4:4) travels as an ordinary 4:2:0 frame twice the picture's height, so any H.264 or HEVC encoder and decoder carries it:
  - luma rows 0 to h−1 hold Y, and rows h to 2h−1 hold Cb at full resolution;
  - the chroma plane (w/2 by h) holds Cr: its first channel is pixel 2x, its second pixel 2x+1.
  - All three use limited-range BT.709 values. A host packs only when its encoder accepts the taller frame (at most 4096 pixels tall); otherwise it sends normal colour and leaves `chroma` out. A Linux host packs by relabelling a Y444 frame, whose planes lie exactly this way when the width is a multiple of 4.
- `cursor.shape` is sent by Windows hosts and, from 4.3.3, Linux hosts (from the PipeWire cursor metadata of the stream's own PipeWire connection) whenever the pointer shape changes: a straight-alpha RGBA PNG, already scaled to picture pixels (a desktop streamed smaller sends a smaller shape). `hx`/`hy` is the hotspot in the PNG's pixels. Pixels that invert the screen (a text cursor) arrive black with a 1 px white edge. Clients show it as their own OS cursor while a mouse is over the picture (scaled by the picture's on-screen scale), and paint it at the CURSOR position otherwise. A host that paints its pointer into the video sends neither. `name` (optional) is the CSS name of a standard cursor (`default`, `text`, `wait`, `progress`, `crosshair`, `pointer`, `help`, `not-allowed`, `move`, `ns-resize`, `ew-resize`, `nwse-resize`, `nesw-resize`); with the client setting Cursor look › This device's, clients show their own system's cursor of that kind instead of the PNG. Absent for an app's own cursor.
- CURSOR `visible` = 0 after the host has shown its pointer means an app hid it (a game): clients with a mouse lock it and send `mouse.move` deltas until it is visible again.
- Displays:
  ```json
  ← {"t":"stream.displays","list":[{"id":"\\\\.\\DISPLAY1","name":"Display 1 (1920×1080)","primary":true}],"current":"\\\\.\\DISPLAY1"}
  → {"t":"stream.display","id":"\\\\.\\DISPLAY2"}
  ```
  - `stream.start` may carry `display` (an `id`; absent or empty = the display set on the PC). A client can show several displays at once by opening one connection and stream per display; each stream's `mouse.pos` lands on its own display.
  - A Linux host lists `portal` (the first screen shared), each screen picked since (`screen-2`, …), and `new`. `new` opens the sharing dialog on that computer; the screen picked there is kept under a new id. Switching restarts the stream there, with a new `stream.ready`.
  - The host sends `stream.displays` once streaming starts and after every switch.
  - `stream.display` switches the running stream: same `session`, `port`, `key` and codec, a new `stream.ready` with the new size, then a keyframe. The PC's pointer moves to the centre of the new display. `mouse.pos` maps onto the streamed display.
  - `stream.size` (`{"t":"stream.size","w":1280,"h":720}`) resizes the running stream the same way: a new `stream.ready`, then a keyframe. `w`=`h`=0 is the display's native size. A host that predates it ignores it.
- `stream.rate` (`{"t":"stream.rate","fps":120,"maxKbps":40000,"chroma":"444"}`) changes the frame rate, bitrate limit and full colour of the running stream. `chroma` is left out for normal colour. `smooth` is as in `stream.start`.
  - Only a host that lists `liverate` in `welcome.caps` takes it. For any other, stop the stream and start it again with the new values.
  - The host answers with a `stream.ready` of the same `session`, `port` and `key` that says what the stream is now. A new frame rate needs the viewer to have the picture to itself; a viewer who shares it keeps the shared rate.
  - Switching full colour doubles or halves the coded height from one keyframe to the next. Tell the two apart by the decoded frame's shape, not by when `stream.ready` arrived.
- A client that offers `hevc` keeps `h264` in the list, because a host that encodes HEVC too slowly picks H.264. If HEVC stops decoding, ask for the stream again with `["h264"]` only.
- `stream.stop`, or closing the agent connection, ends the session. The host also ends it after 5 s without any packet from the phone.

## UDP packets

```
 0      1      2      4              8              12      14      16
 +------+------+------+--------------+--------------+-------+-------+----------------------+
 |VT    |flags |  rsv |     seq      |   frameId    | frag  | count |  ciphertext + 16B tag |
 +------+------+------+--------------+--------------+-------+-------+----------------------+
```

| Bytes | Field |
|---|---|
| 0 | `VT`: version (high 4 bits, = 1) and type (low 4 bits) |
| 1 | `flags`: for VIDEO/FEC packets, the frame's FEC percentage `p` (5–50); 0 otherwise |
| 2–3 | `k`: for VIDEO/FEC packets, the number of data shards in the whole frame; 0 otherwise |
| 4–7 | `seq`: per-direction packet counter starting at 0, incremented for every packet sent |
| 8–11 | `frameId`: video frame number (VIDEO/FEC), audio packet number (AUDIO), otherwise 0 |
| 12–13 | `frag`: shard index within the frame, in layout order (VIDEO/FEC), otherwise 0 |
| 14–15 | `count`: total shards in the frame, data plus parity (VIDEO/FEC), otherwise 0 |

- **Encryption:** AES-256-GCM. The nonce (12 B) is `session` (4 B) ‖ `dir` (1 B: 0 = host→phone, 1 = phone→host) ‖ `00 00 00` ‖ `seq` (4 B). The AAD is the 16-byte header. Packets that fail authentication are dropped silently.
- **Size:** a whole UDP payload is ≤ 1200 bytes, so plaintext is ≤ **1168** bytes.

### Types
| Type | Name | Direction | Plaintext |
|---|---|---|---|
| 1 | VIDEO | host→phone | one data shard (exactly `SHARD` = 1152 bytes, see below) |
| 2 | FEC | host→phone | one parity shard (1152 bytes) |
| 3 | AUDIO | host→phone | `captureUs` u64 ‖ one Opus packet (48 kHz stereo, 10 ms); with header flag bit 0, the packet before it too (see Audio) |
| 4 | INPUT | phone→host | UTF-8 JSON array of input events (see below) |
| 5 | REPORT | phone→host | 17 bytes, see below |
| 6 | IDR | phone→host | empty: "send a keyframe" |
| 7 | CURSOR | host→phone | `x` i16 ‖ `y` i16 (stream pixel coordinates) ‖ `visible` u8 |
| 8 | PROBE | both | `t` u64 (sender's monotonic µs) ‖ `echo` u64 (last `t` received from the peer, or 0); host answers from 4.3.3 add `received` u32 ‖ `high` u32: client packets that reached the host (path tests left out) and the highest packet number among them, for the client's loss on the way up; hosts after 4.3.5 add `input` u64: the newest input event they have seen (0: none), then `capture`, `encode` and `send`, u16 each: how long frames took through the host since its last answer, on average, in tenths of a millisecond (all 0: no frames). `capture` runs until the encoder gets the picture, `send` until the frame's last packet is out |
| 9 | BYE | both | empty |
| 10 | NACK | phone→host | lost video packets to send again (`secpar-stream/src/nack.rs`) |
| 11 | MIC | phone→host | `captureUs` u64 ‖ one Opus packet (48 kHz mono, 20 ms); `frameId` = the client's mic packet number. Only after `dev.ready` for `mic`, see Microphone below |
| 12 | CAM | phone→host | One piece (at most 1152 bytes) of `captureUs` u64 ‖ one JPEG or H.264 picture; `frameId` = the client's camera frame number, `frag`/`count` = this piece and how many. Only after `dev.ready` for `cam`, see Camera below |

### Video frames and FEC
- **Frame payload:** a 16-byte frame header followed by the encoded frame (Annex B, with parameter sets prepended on keyframes):

  | Field | Size | Notes |
  |---|---|---|
  | `len` | u32 | bitstream length |
  | `captureUs` | u64 | host capture time (host clock) |
  | `flags` | u8 | bit 0 = keyframe |
  | `codec` | u8 | 1 = H.264, 2 = HEVC, 3 = AV1 |
  | reserved | u16 | 0 |

- **Shards:** the payload is split into `k = max(1, ceil((16 + len) / 1152))` shards of 1152 bytes, with the last zero-padded.
- **Blocks:** the data shards are grouped into FEC blocks of at most **64** data shards each, in order; only the last block can be smaller. Each block `b` with `k_b` data shards gets `m_b = max(1, ceil(k_b × p / 100))` parity shards.
- **Layout:** block 0 data, block 0 parity, block 1 data, block 1 parity, and so on. `frag` numbers shards in this order, `count` is the grand total, and the header's `k` and `p` let the receiver derive the same layout.
- **Parity:** computed per block with **Reed-Solomon over GF(2⁸)**, identical to Backblaze JavaReedSolomon and the Rust `reed-solomon-erasure` crate's `galois_8::ReedSolomon`:
  - polynomial `0x11D`, generator 2;
  - systematic encoding matrix = Vandermonde(n×k) × inverse(top k×k).
- **FEC percentage:** `p` defaults to 15, and the host adapts it between 5 and 50. On a path with a smallest round trip of 20 ms or more, three or more frames asking for resends (NACK) within 2 s raise `p` by 5 each second, up to 35; it holds for 15 s after the last such burst, then steps back down every 5 s. From 20% up, the host raises a frame's own `p` so it carries at least `p / 5` parity shards (loss comes in bursts that 1-2 parity shards of a small frame can't cover); clients need nothing new, since `p` travels in every header.
- **Recovery:** any `k_b` of a block's `k_b + m_b` shards rebuild that block. If a frame can't be rebuilt within 50 ms of its first shard (or a later frame completes first), the phone drops it and keeps decoding.
- **Keyframe on loss:** after a dropped frame the phone sends IDR, at most once per 250 ms, and the host answers with a keyframe. There are no periodic keyframes.

### Audio
- One Opus packet per datagram. While the client's REPORT asks for its sound twice (flags bit 2), a packet also carries the one sent before it: header `flags` bit 0 is set and the plaintext is `captureUs` u64 ‖ how much older the spare is, in µs, u32 ‖ the spare's length u16 ‖ the spare ‖ this packet's Opus. The host leaves the spare out when it is more than 100 ms older or the two don't fit in one datagram.
- Clients ask for that from the first lost packet until 60 s after the last one, so a clean link carries each packet once.
- A lost packet with no spare is filled with a guess (the codec's own on desktop, the last pitch period on Android) for up to 40 ms, then fades out. The same goes when nothing arrives and the output is about to run dry.
- The host captures and encodes its sound once for all viewers. After 2 s of silence it stops encoding and sending; when sound returns it first sends 20 ms of silence, then the sound from its first sample.
- `frameId` counts only packets sent. A `captureUs` that jumps while `frameId` goes on by one means the host was silent (or the client muted), not that packets were lost, so clients don't count the buffer running dry there as jitter.
- The phone plays packets as they arrive, with a 20–60 ms adaptive buffer.
- Desktop clients play 1% faster while their queue never runs below 10 ms (30 ms for a minute after it ran dry, more after repeated ones), so sound that piled up during a pause gets back in step with the picture. Silent packets are left out first.

### Microphone (phone→host)
A client can send its microphone to the host, which shows it to apps as a microphone of its own. The host lists `mic` in `welcome.caps` only when its owner allows it (Hosting settings) and, for a friend, when the friend's grant carries `mic`.

```json
→ {"t":"dev.start","kind":"mic"}
← {"t":"dev.ready","kind":"mic"}
→ {"t":"dev.stop","kind":"mic"}
← {"t":"dev.stop","kind":"mic","code":"off_on_host|not_allowed|no_device|ended","msg":"…"}
```

- `dev.start` asks for the device; the host answers `dev.ready` once its virtual microphone exists, or `dev.stop` with a code. A host may also send `dev.stop` at any time (the owner turned it off, a friend's permission was taken away, the stream ended). The client then stops capturing.
- `dev.stop` from the client removes the virtual microphone. Ending the stream or the connection does too.
- MIC packets carry Opus at 48 kHz, one channel, 20 ms per packet, with in-band FEC. The host keeps a short jitter buffer (40 ms, growing up to 200 ms while packets come late and shrinking again when they don't), recovers a single lost packet from the next one's FEC and conceals longer gaps. The host drops MIC packets for a device it has not made ready, and for a friend whose gate no longer allows `mic`.
- `kind` is `mic` or `cam` (Camera below). Other kinds are refused with `dev.stop` code `no_device`.
- Which microphone or camera feeds the stream is the client's own choice (Settings or the stream bar). Switching mid-stream changes only the client's capture; the host's device and the exchange above stay as they are. The packet and frame numbers go on where the capture before it stopped, because the host ignores what is older than the last one it used. (Clients up to 4.4.1 started again from 0; the host takes numbers 60 behind, or older ones after half a second of nothing, as a new start.) A chosen camera that is not there is never replaced by another one. When `access` takes `mic` or `cam` away, the client stops its capture too.
- The virtual microphone: on Linux a PipeWire source made with `pw-loopback`; on Windows a USB Audio Class microphone made with VIIPER over the usbip-win2 driver (host/viiper), which Windows' own `usbaudio.sys` drives. Both are named "Secpar Microphone (device name)".

### Camera (phone→host)
The same `dev.start`/`dev.ready`/`dev.stop` exchange with `"kind":"cam"`. The host lists `cam` in `welcome.caps` only when its owner allows it (Hosting, "Cameras from devices"), and only for the owner's own devices: friends' grants have no camera permission yet, so a friend's `dev.start` gets `not_allowed`.

- Each camera frame is a JPEG (clients crop to 16:9 and scale), at most 30 a second, 1280x720 unless both sides agree on 1920x1080: a host listing `cam1080` takes `"h":1080` in `dev.start` and says in `dev.ready` which height its camera has. Without `h` it is 720. How good and how many follows the way up: from quality 70 at 30 a second down to quality 30 at 10, by the loss and queue the PROBE answers show; a client that is not on the host's network starts in the middle. A picture's packets are spread over about 15 ms. The client sends `captureUs` u64 ‖ the JPEG in CAM packets of at most 1152 bytes each, all with the frame's number in `frameId` and `frag`/`count` set. There is no resend: a frame missing a piece after 250 ms is dropped, and a frame older than the last one shown is ignored. A frame of more than 2048 pieces is refused.
- To a host listing `cam264` the frames may be H.264 instead: Annex B with a four-byte start code, no B-frames, full-range BT.601, one packetized picture a frame, a full picture starting with its SPS. Clients send H.264 when the host is not on their network, and on it once JPEG no longer fits; bitrates go from 5 Mbps down to 0.6 at 720p, 1.8 times that at 1080p. An H.264 picture needs every one since the last full picture, so the host holds back what follows a missing one and sends `dev.key` (`"kind":"cam"`) once it is given up; the client answers with a full picture. JPEG and H.264 frames share the numbering, and each frame says by its first bytes which it is.
- Spare packets: to a host listing `camspare` a client adds parity to each frame for a minute after any packet got lost on the way up, 10% or, from 2% loss, 25%. They are CAM packets with `frag` from `count` on: percentage u8 ‖ length of the frame's last piece u16 ‖ one 1152-byte Reed-Solomon shard, in blocks laid out as for VIDEO with that percentage. Any of them stands in for a missing piece. Hosts that don't list it ignore them.
- The virtual camera: on Windows a USB Video Class camera made with VIIPER (host/viiper, device `secparcam`) that offers MJPEG 1280x720 or, when asked for, 1920x1080 at 30 fps, driven by Windows' own `usbvideo.sys` and named "Secpar Camera (device name)". Its USB serial number is derived from the device name, so Windows keeps a separate device, with its own name, for each client; it shows the last frame again until a new one comes. On Linux the host writes the decoded frames to a v4l2loopback device: one it adds for the client, "Secpar Camera (device name)", or a free one the owner made (docs/linux.md, Cameras from devices).

### Input (phone→host)
```json
[{"i":1041,"t":"mouse.move","dx":3,"dy":-1},{"i":1042,"t":"mouse.button","b":"left","down":true}]
```
- Events use the same shapes as the agent input messages in `docs/protocol.md` (`mouse.*`, `key`, `text`, `pad`), plus `"i"`: a per-session increasing event id. Hosts apply `pad` and `pad.off` to the same virtual controllers as the agent connection (Windows and Linux).
- Every packet carries the newest event plus the previous two (so each event is sent 3×), and the host applies each `i` only once. `mouse.move` is relative, so duplicates must never be re-applied.
- Presses and releases (`key`, `mouse.button`, `text`, `pad.off`) stay in every INPUT packet for 300 ms, and with hosts that send `input` until it has reached them (at most 10 s), at most eight of them.
- When nothing newer is sent, the newest events go again 20, 60, 140 and 300 ms after a press, release or `pad`. After that the client compares each PROBE answer's `input` with its newest `i`, and sends again while the host is behind, for up to 10 s.
- While any key is down the client sends its last INPUT packet again every 50 ms, and marks its `key` events with `"beat":1`. A host types a held key only while such packets (or newer ones) keep coming: Windows hosts stop repeating it 150 ms after the last, Linux hosts let go of it after 400 ms and press it again with the next packet. Without `beat`, any packet from the client counts. After the four timed repeats, a client whose host lacks its newest `i` also sends it every 100 ms.

### REPORT (phone→host, every 100 ms)
| Field | Size | Meaning |
|---|---|---|
| `lastFrame` | u32 | newest frame decoded |
| `lossPermille` | u16 | packets lost over the last report period, ×1000 |
| `jitterMs` | u16 | inter-arrival jitter |
| `decodeMs` | u16 | average decode time |
| `rttMs` | u16 | from PROBE echo |
| `queueMs` | u16 | frame queueing delay above the recent minimum (0: not measured) |
| `packets` | u16 | packets the report period covers (0: not counted; older clients) |
| `flags` | u8 | bit 0: the client isn't playing the sound (muted or volume 0), so the host sends no AUDIO packets. Bit 1: the client is on a cable. Bit 2: the client lost packets in the last minute and wants every AUDIO packet to carry the one before it. Absent from older clients |

The host also reads the newest frame the client has. A client notices a missing frame when the next one
arrives, and before a still screen there is no next one: the picture stayed old for up to half a second.
When the newest frame sent is another, went out longer ago than a round trip plus 30 ms plus its own time
on the link, and nothing newer was sent, the host sends it again, once, within the limit for resends.

A host spreads a frame's packets over 3 ms. When the client says it is on a cable, the host is too, and the path is direct on the local network, it goes to 2 ms after 10 s without a lost packet or a late frame, and to 1 ms after 10 s more. The first loss, resend or report with 5 ms or more of network queueing puts it back to 3 ms for the rest of the stream.

### PROBE and connection setup
- The phone sends PROBE every 200 ms from the socket it will receive on, until it gets the first VIDEO packet, then once a second as keepalive.
- The host learns the phone's address (and NAT mapping) from the first authenticated PROBE, and only sends media to that address. A PROBE from a different address moves the session to that address (network change), but only one with a higher sequence number than the last: the client sends the same PROBE to every address, and the first copy to arrive came the fastest way.
- A client that moves to its own relay tells the host with `stream.cand` first, so the host paces that path as a relay.
- RTT is measured from the `echo` field.

### Adaptive bitrate (host)
- Clients that send `packets` are judged by packets over the last second (10 reports), and only once that holds 200 packets: a still screen sends a few packets per report, and one lost packet there used to read as 10-50% loss and cut the rate (a visible pulse). A packet that was sent again counts as lost. With counts: loss below 2.5% climbs, up to 12% holds the rate and sets FEC to about twice the loss (5-50%), above 12% without queueing steps down ×0.85 (not below 6 Mbps), and loss with queueing cuts ×0.75. The rules below apply to clients that don't send counts.
- Loss above 2% over 300 ms → FEC up to 25% (50% above 10% loss), and bitrate × 0.75 when above 6 Mbps or when RTT shows queueing. Below 6 Mbps without queueing, loss is treated as random (radio) loss and answered with FEC only. Above 25% for 1.5 s, or 10% where packets queued in the last 20 s, it is tested with one cut: if as many packets arrive as before, the link is full and the bitrate goes on down until loss is under 5%; if not, the bitrate comes back and isn't tested again for 30 s.
- Streams start at 12 Mbps (or `maxKbps` if lower). A device that streamed on this network before (same /24 or /64, same path: direct or relayed) starts at 80% of the rate it settled at then. A start above 12 Mbps is on trial for 2 s: a congestion cut or a report with over 2% loss puts it back to 12 Mbps, and the host forgets the rate.
- What a stream settled at is learned from 10 s on: the rate averaged over about 10 s after a congestion cut, otherwise at most 1.5x what was really sent in the busiest second. The host keeps up to 64 rates in `rates.json` beside its settings, for a week.
- Through a relay (the host's or the device's) the video stays at or below 22.8 Mbps at 5% FEC, less with more FEC. The relay gate passes 3,000 packets a second, and 400 of those are kept for sound, the pointer, resends and key frames.
- After a cut for queueing, FEC above 5% counts inside the bitrate, so video and FEC together stay at the rate the cut chose. This ends 10 s after the last such cut, and the video climbs on from where it was.
- Loss below 0.5% and stable RTT for 1 s → bitrate × 1.10, up to `maxKbps`.
- Smoothed RTT (EWMA, 1/8 per report) above the smallest of the last 30-60 s by more than max(30 ms, half the minimum), for 3 reports in a row → treated as congestion (× 0.85). Single jitter spikes don't count.
- A cut is followed by the next one after the smallest round trip plus 100 ms at the soonest (300 ms to 1 s), once the reports can show what it did.
- Queueing that four cuts in a row leave level (within 10 ms, at most 150 ms, no loss) is the path's own, such as a longer route to the same address or steady jitter. It becomes the baseline and the bitrate goes back to where it was.
- A new address, or a change between relay and direct, starts the round trip and loss figures afresh. The bitrate stays. More than 8 reports in a row without a packet stop the climb.
- Clean for 4 s with at least 3× the floor → one resolution notch back up.
- Floor 2 Mbps. Still queueing at the floor for 3 s, the stream steps down one resolution notch (1080 → 900 → 720 → 540) and tells the phone with a new `stream.ready`, keeping the same `session`, `port` and `key`.

### Several viewers
- Each viewer has its own encoder, up to three. When the host can't encode them all in time, the two with the closest bitrates share one, and a viewer gets its own again when somebody leaves. It also gets its own again when the encoders have had half of each frame's time free for 30 seconds with one more counted in. If that lasts under a minute, the next try waits twice as long, at most 10 minutes.
- Viewers outside the local network take turns: their frames start one after another within a frame's time instead of together, so they don't fill the upload's queue in one burst. A viewer whose frames shrink below eight packets keeps its place for a second. Larger frames to these viewers leave up to 1.5 ms earlier. Viewers on the local network don't wait.
- A client asks for a refresh sweep as soon as a request for lost packets has gone unanswered for a round trip and a quarter (at least 60 ms, at most 200 ms), not only when it gives the frame up. When three or more frames already wait behind a lost one, it asks for a key frame instead, which is quicker. Above 100 ms of round trip, and for two minutes after a request went unanswered, the second request follows the first after 40 ms, unless packets queue on the way.
- Resends through a relay leave on their own thread. Live video, input and reports don't wait for them.
- A NACK for packets the host no longer has is answered with a refresh or a key frame at once. So is one that would take resends past half the bitrate, or a fifth while the link may be full (saved up over half a second): there they only add to the queue.
- With its own encoder, a viewer has the size and frame rate it asked for, also when it changes them while others watch. The host still captures the screen once. Two viewers who share an encoder both get the picture of whoever joined first; the other gets its own picture once it has an encoder alone, with a new `stream.ready`. On a Linux host whose driver gives no picture for a second size, everyone gets the first one's.

## Packet priority

Packets carry a DSCP mark, which Wi-Fi turns into its faster queues: EF (46) for sound, input and control, AF41 (34) for video, parity and the camera. Windows ignores marks set on a socket, so the apps and hosts there add the stream to a qWAVE flow: voice for a client, video for a host.

- A path is marked only after it answered, and starts with a trial of 5 s. At 5 % loss, or 1.5 s without an answer, the marks pause for 5 s and are tried once more. If the loss is as bad without them, they stay on.
- After a second bad trial they are off for that stream, and that network goes without for a week (`marks` in the settings folder).
- `SECPAR_NO_MARKS=1` turns them off, to compare a stream with and without.

## File transfers beside a stream

Every sender holds its own file transfers back while a stream shares the link: the same device, or any stream that leaves the local network when the transfer does too. The limit halves when two reports in a row show a full link (delay 10 ms above the least on hosts, 20 ms on clients, or 2 % loss) and grows while they don't. A transfer that leaves the local network starts at a quarter of the stream's rate. On the local network nothing holds it until the link is full.
