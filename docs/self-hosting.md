# Running your own Secpar server

Secpar's own account server (accounts.secpar.win) is the default. Windows and Linux computers
can run one from the app's settings, without any of this: see [account-server.md](account-server.md).
This page is for running everything yourself with Docker:
the account service, the relay that carries the apps' control messages, and optionally a video relay.
The apps and hosts only ever talk to the one server they are set to.

## What you need

- A machine that stays on: a NAS, a small VPS, a spare PC. Docker and Docker Compose.
- For use outside your home: a domain name pointing at that machine, and ports 80 and 443 open.
- For the video relay: UDP 3478 and UDP 49160-49260 open.
- On your own network only, none of that: a fixed LAN address is enough.

## Start it

From the repository's `cloud/selfhost` folder:

```sh
cp .env.example .env      # then fill it in
docker compose up -d      # account service, relay and HTTPS
docker compose --profile relay up -d   # also the video relay
```

`.env`:

| Setting | What it is |
|---|---|
| `SECPAR_ORIGIN` | The address the apps use: `https://secpar.example.com`, or `http://192.168.1.20:8787` on a LAN |
| `SECPAR_DOMAIN` | The domain Caddy gets a certificate for (leave Caddy out on a LAN and publish port 8787) |
| `RESEND_API_KEY`, `EMAIL_FROM` | Email for sign-up and reset codes. Without them the codes go to the server log: `docker compose logs secpar \| grep "Secpar code"` |
| `TURN_SECRET`, `TURN_URLS` | The video relay's shared secret and its address, such as `turn:secpar.example.com:3478?transport=udp` |
| `FEDERATION`, `FEDERATION_BLOCK` | Friends on other servers; see [federation.md](federation.md) |

Plain `http://` works only for addresses that can't leave the local network (private and
Tailscale ranges, `.local`, `.lan`, `.home.arpa`). Anything reachable from the internet needs HTTPS.

Everything the server keeps (accounts, the signing key for friends' access, relay state) is in
`cloud/selfhost/data`. Back that folder up.

## Point the apps at it

On the sign-in screen of any Secpar app (Windows, Mac, Linux, Android), tap the server line under
the sign-in button, enter the address and press Use. The app checks that a Secpar server answers there
before it switches. Hosts follow the account they are linked to, so a host linked from an app on
your server reports to your server and is reached through its relay.

## How the pieces fit

- One address serves both services. `/v1/host`, `/v1/phone`, `/v1/guest` and `/v1/turn` go to the
  relay; every other path is the account service.
- Video goes direct between devices first. The video relay is only used when that fails, and it
  only ever sees encrypted packets (AES-256-GCM, a fresh key per stream that the relay never gets).
- The video relay (crates/secpar-relay) refuses to relay into private addresses, so it can't be used to reach
  machines on your network.

## Friends on other servers

People on your server can add people on any other Secpar server as `name@server`. See
[federation.md](federation.md).
