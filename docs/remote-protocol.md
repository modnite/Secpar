# Remote access: rendezvous, hole punching and relay

> Manual pairing (host QR codes, pairing codes and pasted links) was removed on 2026-12-18.
> Devices pair only through the account and friend system. Older entries below that mention
> QR or manual pairing are history, not current behaviour.

How the phone reaches the PC from outside the home network. The pieces:
- **Rendezvous:** a Cloudflare Worker (`cloud/rendezvous`) that carries the agent's control messages when the PC's TLS port isn't reachable.
- **Hole punching:** STUN-discovered UDP candidates for the PRS stream (`docs/stream-protocol.md`).
- **Relay:** Cloudflare Realtime TURN, used only when punching fails.

**Both sides must match this file.**

## Order of attempts
1. **At once, together:** the addresses on the local network, the last public addresses the PC gave ("Ways"), and up to three computers that can introduce the device to it ("Introductions"). The first to open wins.
2. **Rendezvous:** after 1 s, or sooner when all of those failed. When it was the last way that worked it gets its turn at once (desktop) or after 300 ms for the local network (Android).

The file connection of the desktop app waits 3 s before it asks an introducer, which passes along at most 1.5 MB/s.

The PRS stream always tries direct UDP first: candidates plus punching. It falls back to TURN without an authenticated packet: 0.7 s after the first `stream.ready` when the control connection came through the Worker, else after 3 s (Android 2.5 s).

## Keys and tickets
- **`relayKey`:** 32 random bytes that the host creates once and keeps in its store.
  - The host registers it with the Worker on its first connection (trust on first use).
  - After registration, every host connection must prove it holds the key.
- **Ticket:** `HMAC-SHA256(relayKey, "ticket:" + pcId + ":" + deviceId)`, 32 bytes.
  - The host gives it to each paired phone over the agent.
  - The Worker recomputes it from `relayKey`, so it stores nothing per phone.
- **Revocation:** the host removing a device sends `{"o":"revoke","dev":"<deviceId>"}` on its socket. The Worker keeps revoked ids per PC.
- All signatures cover a Unix-seconds timestamp `ts`, which must be within ±600 s of the Worker's clock.
- Hex encodes HMACs; base64url without padding encodes keys and tickets.

Secpar's relay is `relay.secpar.win`. Up to 4.4.4 the owner's devices met their computers on the original
PC Remote relay instead. Hosts were connected to both with the same key, so newer apps use a ticket saved for
the old one on Secpar's. Hosts set up before 4.5.0 stay on both until older apps are gone.

### Agent message (host → phone, after `welcome`, only when a Worker URL is configured)
```json
{"t":"remote","url":"wss://pcr-rendezvous.example.workers.dev","dev":"<deviceId>","ticket":"<base64url>"}
```
The phone stores it with the paired PC.

## Worker endpoints
| Endpoint | Who | Auth |
|---|---|---|
| `GET /v1/host?pc=<id>&ts=<ts>&sig=<hex>[&register=<base64url relayKey>]` (WebSocket) | host | `sig = HMAC(relayKey, "host:" + pc + ":" + ts)` |
| `GET /v1/phone?pc=<id>&dev=<deviceId>&ts=<ts>&sig=<hex>` (WebSocket) | phone | `sig = HMAC(ticket, "phone:" + pc + ":" + dev + ":" + ts)` |
| `POST /v1/turn?pc=…&dev=…&ts=…&sig=…` | phone | same as `/v1/phone` |
| `POST /v1/turn?role=host&pc=…&ts=…&sig=…` | host | same as `/v1/host` |

- **Unknown PC on `/v1/host`:** with `register`, the Worker stores the key and accepts the connection, after checking the `sig` made with that key. Without `register`, it answers 401.
- **Bad or stale auth:** 401.
- **Revoked device:** 403.
- **`/v1/phone` while the host isn't connected:** the Worker accepts the socket, then closes it at once with code `4404` (reason `pc_offline`).
- **`/v1/turn`:**
  - success returns `{"iceServers":[{"urls":[…],"username":"…","credential":"…"}]}`, generated with a 6 h TTL from the Worker secrets `TURN_KEY_ID`/`TURN_KEY_TOKEN`;
  - 503 if those secrets aren't set.

## Framing
- **Phone ↔ Worker:** plain agent frames, exactly as on the PC's `/v1` socket (text JSON, binary). The phone's agent client doesn't change; only its socket comes from the Worker.
- **Host ↔ Worker:**
  - text: JSON envelopes;
  - binary: `cid` (u32 big-endian) ‖ the phone's binary frame.

| Envelope | Direction | Meaning |
|---|---|---|
| `{"c":7,"o":"open"}` | W→H | phone connection 7 opened |
| `{"c":7,"o":"close"}` | both | connection 7 closed (from the host: disconnect that phone) |
| `{"c":7,"m":"<agent text frame>"}` | both | one text frame |
| `{"o":"revoke","dev":"<id>"}` | H→W | refuse this device from now on |

- **Liveness:**
  - The host sends the text frame `ping` every 60 s, and the Worker auto-answers `pong` (hibernation auto-response, no wake-up).
  - The host reconnects with backoff (1, 2, 5, 10, 30 s) whenever its socket drops.
  - A new host socket replaces the old one, and the Worker closes every phone connection of the old one.
- **Trust:** the agent's own `hello`/token auth runs inside the relay as usual. Up to 4.4.4 the Worker can read the agent messages. From 4.5.0 they are sealed between the two devices ("Sealed connections").

## Sealed connections (cap `seal`)
Whoever passes a connection along (the Worker, or a computer that introduces) sees only sealed bytes. That includes the stream key in `stream.ready`.

- The device starts TLS with the PC's own certificate inside the passed-along WebSocket. Its first message is `{"t":"guest","grant":"","seal":"<base64url, no padding>"}` with the first TLS bytes. The host answers `{"t":"welcome","seal":"<base64url>"}` with its first TLS bytes. After that both send TLS bytes in binary messages of at most 64 KB.
- Inside TLS are WebSocket frames (RFC 6455) without the HTTP part. The device masks. The agent protocol runs there unchanged.
- The device accepts only the certificate fingerprint it has from the account or from pairing.
- A host from before sealed connections answers with an error. The device then connects once more without a seal, and remembers that. Once a certificate has taken a sealed connection, or listed `seal`, it never gets an open one again. So the first contact with an older host is readable for the Worker.
- Cost: one more round trip through the Worker.

## Ways (cap `intro`)
The host listens on TCP 48997 for connections from outside (`direct_connections`, on by default). Nothing that arrives there counts as the local network. At most 24 connections that have not said who they are stay open, for 10 s each.

- It asks the router for a port (UPnP, then NAT-PMP) every 30 minutes. The outer port is between 20000 and 48000 and always the same for one PC. Public IPv6 addresses are used as they are.
- Device → host `{"t":"ways.sub"}`. Host → device `{"t":"ways","at":["203.0.113.5:31234"],"pass":"..."}`, now and whenever they change. An empty list means the host can't tell right now, and the device keeps the old one.

## Introductions (cap `intro`)
Computer A can connect a device to computer B when both are paired with that device.

- Device → A `{"t":"intro.room","pc":"<B>"}`. A answers with `{"t":"intro.room","pc":"<B>","dev":"...","key":"<base64url>"}`. The key is derived from the device's own ticket on A.
- Device → B `{"t":"intro.wait","pc":"<A>","at":[...],"fp":"<A's certificate>","dev":"...","key":"..."}`. B then waits at A: `/v1/host?pc&dev&ts&sig` on A's agent port, pinned to A's certificate.
- The device later asks for B at A: `/v1/phone?pc=<B>&dev&ts&sig`. A passes messages along. B takes only sealed connections there.
- Removing the device on A ends its rooms.
- The computers of two friends never hear of each other. At least one of A and B is the device owner's own.

An introduction needs one computer that can be reached from outside. When no router lets connections in, the Worker is still needed.

## Friends while the accounts are down
Only for answers of 500 and above, or none at all.

- The host keeps its last friend list and uses it for up to 7 days. Running sessions stay. It asks the accounts again all the time, and their next answer counts at once.
- A friend's device gets a pass with `ways`. It is valid for 30 days and renewed on every connection. It sends the pass in `{"t":"guest","grant":"","pass":"..."}`, and the host takes it only while it can't reach the accounts itself.
- A friend set to "ask" makes the host ask its owner. The device gets `nearby.waiting` and waits up to 125 s.
- There are no TURN credentials then, so two strict routers get no video.

## Stream candidates (additions to `docs/stream-protocol.md`)
- **`stream.start`** gains `"cands":["ip:port",…]`: the phone's own PRS socket addresses (local, plus STUN-reflexive).
- **`stream.ready`** gains `"cands":["ip:port",…]`: the host's PRS socket addresses, in this order:
  - LAN addresses;
  - the UPnP public address with port 47998, when mapped;
  - the STUN-reflexive address.
- **`stream.cand`** (phone → host over the agent) adds one candidate later: `{"t":"stream.cand","c":"ip:port"}`. Its main use is the phone's TURN relayed address.
- **Public addresses later:** a host lists the capability `latecand`, and a client answers with `"lateCands":true` in `stream.start`. Then neither side waits for its STUN answer: `stream.start` and `stream.ready` carry what is known by then, and the public address follows as soon as it arrives.
  - Client: `{"t":"stream.cand","c":"ip:port","public":true}`. The host punches to it and permits it on its relay. It does not open a relay for it, which a `stream.cand` without `public` does.
  - Host: `{"t":"stream.cand","c":"ip:port","public":true,"session":N}`. It can arrive before the `stream.ready` it belongs to, so the client keeps it by `session`. A stream that runs through a relay tries the address at once.
  - Without both, each side waits for its public address as before, 2 s at most.
- **IPv6, when IPv4 finds no direct way:** the host lists `ipv6`. A client reached from outside its
  network that has no direct path 0.4 s after `stream.ready` (nothing answers, or a relay does) opens an
  IPv6 socket and sends `{"t":"stream.cand","c":"[ip]:port","public":true}`. The host opens one too,
  answers with its own address in the same message (without `session`), and sends five PROBEs in a
  second, which lets the client's in through its router. From there it is a direct path like any other:
  it is tested beside the relay and used when it is as good. Streams with a direct IPv4 path never do
  this. Only a public address is sent, the one the system uses for outgoing connections (the temporary
  one where it has one), and never one made from the network card's number. Relays stay on IPv4. The logs
  of both ends say whether they had an address (`asks_ipv6`, `no_ipv6_here`, `host_ipv6`).
- **Host punching:** until the first authenticated PROBE arrives, the host sends a PROBE to every phone candidate every 100 ms for 10 s. A new `stream.cand` restarts that window.
- **Phone:**
  - sends PROBE to every host candidate, and to the agent's host address with the `port` from `stream.ready`, every 100 ms;
  - accepts authenticated packets from any of those addresses;
  - after the first one, sends only to that address (later PROBEs still follow address changes, as in the stream protocol).

## STUN (both sides)
- **Server:** `stun.cloudflare.com:3478`. The request is sent from the PRS socket itself.
- **Request:** an RFC 5389 Binding request (type `0x0001`), magic cookie `0x2112A442`, random 96-bit transaction id.
- **Response:** read `XOR-MAPPED-ADDRESS` (`0x0020`, IPv4 only), falling back to `MAPPED-ADDRESS` (`0x0001`).
- **Retries:** at 0, 250 and 750 ms; give up after 1.5 s.
- **Telling packets apart on the same socket:**

  | First byte | Packet |
  |---|---|
  | `0x00`–`0x03` | STUN/TURN |
  | `0x40`–`0x7F` | TURN ChannelData |
  | `0x1?` | PRS (version 1) |

## TURN (both ends)
Carrier NATs can give the same PC (or phone) a different public IP for different destinations. A TURN permission is per exact IP, so the relay must talk relay-to-relay. Cloudflare routes that internally.
- **Phone:** without an authenticated packet for as long as above, the phone allocates (below) and sends `stream.cand` with its relayed address. If a direct path was found meanwhile, the allocation stays open unannounced, to time the relay. Reached through the Worker, the phone fetches its credentials before it asks for the stream, and keeps them for an hour per computer.
- **Back to direct:** while the stream is relayed (through either side's relay) and the host lists `pathprobe`, the phone sends a path-test PROBE to each of the host's own candidates every second, every 5 s once ten rounds went unanswered. An address that answers three rounds in a row, with a median at most 30 % or 15 ms over the relay's, takes over.
- **The shorter relayed way:** each end picks its relay by its own half of the way, and the first path to
  answer gets the stream. On hosts that list `relaypaths` (they answer a path test the way it came), a
  relayed client also tests the other relayed ways, every second at first and then every five: the
  host's relay straight, and the host's own addresses through its own relay. One that is 15 ms or more
  shorter by the middle of five round trips takes over. With its relay's `stream.cand` the host sends
  `relays`: `[ip:port, ms]` for the community relays near it. When a community relay promises a whole
  way 15 ms shorter than the stream has, the client opens it beside its own, tests it for 20 s, and moves
  if it holds. A community relay may be at most 5 ms slower than Secpar's to be picked at the start (25
  before 4.4.4).
- **Leaving a direct path that loses packets:** while a direct path outside the local network loses 1% or
  more, the client sends the same path-test PROBE over it and over its relay five times a second. After a
  minute with at least 2% loss, pictures that resends could not save, and a relay that is clearly cleaner
  and not much slower, the stream moves to the relay (streams above 20 Mbps stay: a relay carries less).
  It returns once the direct path has been clean for a minute, and stays on the relay twice as long after
  each return, up to 16 minutes. No change on the host. `Lossy` in the client crate and in the Android app.
- **Host:** on the first `stream.cand` while it has no relay, the host fetches credentials (`/v1/turn?role=host`) and allocates on its stream socket. It then:
  1. permits every phone candidate;
  2. sends `{"t":"stream.cand","c":"<host relayed ip:port>"}` to the phone over the agent;
  3. punches through its relay to the phone's relayed address.
- **Phone, on the host's `stream.cand`:** adds the address as a target and permits it on its relay.
- **Peer addresses:** each side treats packets that arrive through its relay (ChannelData or Data indication) as coming from the peer address inside them, and sends back the same way: ChannelData when a channel is bound, otherwise a Send indication.

### TURN client details
- **Server:** RFC 8656 over UDP to the first `turn:` URL with `transport=udp` from `/v1/turn` (normally `turn.cloudflare.com:3478`). Clients also try the `turns:` URL (port 443 preferred) over TLS, 300 ms behind, for networks that block UDP, and use whichever allocates first. STUN messages and ChannelData are then framed by their own lengths, ChannelData padded to four bytes (RFC 8656 section 3.1); the relay still reaches the other side over UDP. Authentication uses long-term credentials:
  1. a 401 reply brings `REALM` and `NONCE`;
  2. `MESSAGE-INTEGRITY` uses key = `MD5(username ":" realm ":" password)`.
- **Steps:**
  1. Allocate (`REQUESTED-TRANSPORT` = UDP) and read `XOR-RELAYED-ADDRESS`.
  2. CreatePermission for every host candidate IP.
  3. ChannelBind `0x4000` to the chosen host candidate.
  4. Send PRS packets as ChannelData (`0x4000`, len u16, data, padded to 4 bytes).
  5. Refresh the allocation every 5 minutes, and the permission and channel every 4 minutes.
- **Announcing the relay:** the phone sends `stream.cand` with the relayed address. The host punches to it like any other candidate, and the relay forwards that to the phone.

## Secpar remote pairing bootstrap

An updated host appends `pc` (the PC ID) and `r` (a percent-encoded signed
`wss://.../v1/phone` URL) to a fresh pairing link once its relay key is registered.
The ordinary LAN addresses, certificate fingerprint, and one-time token remain.
Older clients ignore the new fields. Older hosts still support direct pairing.

The bootstrap uses a random `pair_` device identifier. The host signs one fixed
URL using the existing ticket derivation, but does **not** include that ticket or
the relay master key. Its timestamp is host Unix time minus 480 seconds: with
the existing relay's +/-600-second acceptance window, it expires about 120
seconds after issuance. Clock differences can shorten or extend relay admission;
the host's independent monotonic 120-second OTP expiry and single-use check are
the final authorization gate. Reissuing a code invalidates the previous OTP.
A bootstrap URL can be replayed during its window but cannot authorize a second
pairing or renew itself. This requires no change to the existing relay Worker.

Secpar tries that signed relay address first, then the direct addresses. The
normal `pair` exchange issues a new device token. Secpar waits for the subsequent
`remote` message and stores the new device's permanent relay ticket before
closing the bootstrap connection, so the first normal connection works remotely.
The QR PC ID must match the paired response. Neither credential nor full pairing
URL should be logged. Share the QR/link only with the intended device.

Direct connections still pin the host certificate. Relay pairing uses the same
TLS-to-Worker trust model as existing relay control: up to 4.4.4 the Worker
terminates TLS and can read agent messages. The QR fingerprint does not provide end-to-end
certificate pinning across that relay. Use a relay operator you trust.

Deployment: install the updated Android client and updated Windows companion;
then request a **fresh** pairing code on the PC through the existing remote
session. A QR produced by the unmodified companion has no relay bootstrap and
cannot be made remotely reachable by an Android-only update. Restarting the
Windows companion/service can interrupt the existing connection.

### Running your own relay

Deploy `cloud/rendezvous` into your own Cloudflare account using Wrangler. The
included migration uses SQLite Durable Objects and can use the Workers Free
plan within its limits. Set the `TURN_KEY_ID` and `TURN_KEY_TOKEN` Worker secrets
from your own Cloudflare Realtime TURN key if you need relayed video fallback.
Build the Windows companion with `PCR_RENDEZVOUS_URL=wss://YOUR-WORKER-HOST`;
the host currently selects this address at build time. Android learns the URL
from the new QR and subsequent `remote` credentials. No Android rebuild is
required just to change the relay address. A `workers.dev` hostname is enough;
a custom domain is optional. Existing paired clients need to receive updated
relay credentials over a working connection after a backend change.

Cloudflare usage limits and prices apply independently to Workers/Durable
Objects and TURN. See the provider's current pricing before enabling billing.

## Secpar Host side-by-side installation (preview 3+)

Secpar Host is a separate application (`com.secpar.host`, `secpar-host.exe`),
installed in its own directory. It uses Windows service `Secpar`, named pipe
`\\.\pipe\secpar`, `%ProgramData%\Secpar`, TCP 48999 and UDP 48998.
Its own newly generated PC ID, relay key and TLS identity prevent it from
replacing PC Remote's existing relay connection. Legacy settings/identity
migration is disabled. It does not stop or kill PC Remote or alter its firewall,
registry entries, power settings, network adapters, shared drivers or the reference host.
The gamepad feature reuses an existing ViGEmBus installation, if available.

Install into the default Secpar Host directory, never the PC Remote directory.
Keep PC Remote installed and use its existing connection while testing Secpar.
Use a fresh code from the Secpar Host window; this is a separate pairing, not
an import of the old PC Remote device. The preview-2 replacement installer is
superseded; use the side-by-side installer from preview 3 or newer.

## Preview 4 pairing and presentation

New host QR codes use `secpar://pair` so external camera apps can route them to
Secpar instead of PC Remote. Android still accepts older `pcremote://pair` links.
The host shows a larger, crisp black/white code with the standard quiet border;
Android requests a higher-resolution analysis stream and supports camera pixel
stride and missing final-row padding. Setup downloads point to Secpar releases.
If the camera still cannot read a screen, use Copy pairing link on Secpar Host
and Paste a pairing link in Android. These are the same one-time credentials.

The host UI now uses flat opaque surfaces, plain tabs and controls, a static QR,
and a text expiry timer. Ambient backgrounds, glass blur, Mica transparency,
QR-ring animation, glow, spring motion and redundant descriptions were removed.
Side-by-side service and installer isolation from preview 3 is retained.

## Preview 5 built-in Android scanner

Android uses the bundled ML Kit camera-image detector with rotation metadata,
a ZXing fallback for dense codes, automatic zoom suggestions, tap-to-focus and
manual zoom. ImageProxy frames stay open until both decoders finish. Camera
binding failures, decoder errors, absent frames and persistent non-detection
are shown in the scanner. A Paste link action is available inside the scanner.
No host upgrade or re-pairing is required for existing paired devices.

Regression fixtures were generated with the Rust host QR renderer using dummy
credentials, then rasterized from its SVG rectangle paths. The Android device
test exercises the production scanner combination against this image at full
size and 90-degree rotation. At 320px it reproduces the detection failure and
verifies that repeated misses request camera zoom, then supplies a detailed
frame representing a closer camera capture. This tests on-device image
decoding, not physical Galaxy S23 camera capture or Android 17 compatibility.
The bundled native scanner increases APK size and needs no first-use model
download. Debug builds remain unoptimized.

## Preview 6 desktop input release

The first-run touch tips overlay has been removed. Touch defaults to trackpad
mode as a fallback; connecting a physical keyboard does not require opening
an on-screen keyboard.

Ctrl+F12 toggles physical mouse/keyboard forwarding between the PC and Android.
Ctrl+Alt+Shift+Z remains a fallback toggle. Settings > Controls > Mouse capture
shortcut offers Ctrl+F12, Ctrl+Shift+F12, or the the reference client chord. The shorter
choices avoid the combinations in Samsung's published DeX system shortcut
list, but user mappings and OEM versions can differ. These shortcuts are local
to an active Secpar stream; other desktop shortcuts are not remapped.

Releasing input disables Activity-level mouse/keyboard interception as well as
native pointer capture, releases held PC keys/buttons, and shows system bars.
Focus changes and pointer movement do not override an explicit release. Opening
Secpar's controls releases input too. Press the toggle again or click the
Android controls chip to recapture. Window focus loss releases input.

Android routing tests check that uncaptured pointer events bypass the remote
handler, can click a real Android Button, and that holding the capture shortcut
does not toggle repeatedly. Physical S23/DeX pointer travel outside the app must
still be verified on the device.

Preview 6 also applies the Secpar parody branding to both apps. See assets/branding/README.md for the official outline source, exact letterform match, modified symbol, and six-letter logo-font scope. The Windows update is cosmetic; the capture-routing fix is entirely Android-side.
