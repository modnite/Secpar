# Community relays

Most Secpar connections go straight between the two devices. When a network blocks that, the
stream goes through a relay. Secpar runs one; people can also lend their own spare upload by
turning on **Relay for others** under Settings › Host on Windows or Linux.

## For people who turn it on

- Off by default.
- The computer runs a small relay on UDP 3478–3486 and asks the router to open those ports
  (UPnP or NAT-PMP). Without that, forward them by hand; Settings shows "Not reachable" until then.
- It takes no one new while the computer is streaming, and stops at the upload limit (5–50 Mbps)
  and monthly limit (50–250 GB, or none) you pick.
- What it forwards is already encrypted (AES-256-GCM, a fresh key per stream that the relay never
  gets). It can't see or change the picture, sound or input.
- It refuses to forward to private, loopback and link-local addresses, so nobody can use it to
  reach machines on your network.
- It does see the public IP addresses of the two ends it connects, as any relay does.

## How devices pick one

1. Direct connections are tried first.
2. When a relay is needed, the account server lists up to six working relays, those in the asker's
   country first, each with credentials that expire in eight hours.
3. The device pings them and Secpar's relay, and uses the closest community relay if it is within
   25 ms of Secpar's. Otherwise, or if none answers, it uses Secpar's. A relay that is paused, full
   or out of its monthly budget doesn't answer. If the chosen one still refuses, Secpar's is next.
4. A relay lost during a stream is replaced: the device or computer opens another and tells the
   other end its address.

With an upload limit, streams share it fairly: each may use what the others leave.

## How the server keeps the list

- A relay registers from the address it runs on (the server takes the address the call comes
  from, never one the relay names), and must be on a public IPv4 address.
- It checks in every minute and says whether it is taking connections. One that hasn't checked in
  for three minutes is left out; after a day it is forgotten.
- Each relay gets its own secret. Credentials are the usual TURN shared-secret kind:
  user `<expiry>:secpar`, password base64(HMAC-SHA1(secret, user)).
- At most three relays per account.
- A self-hosted server can turn community relays off with `COMMUNITY_RELAYS=off`.

## A relay for a self-hosted server

`crates/secpar-relay` is the same relay as a standalone program, for the machine that runs your
own server. `docker compose --profile relay up -d` in `cloud/selfhost` starts it; see
[self-hosting.md](self-hosting.md).
