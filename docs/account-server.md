# The account server in the app

Settings › Host › Accounts › Account server runs an account server on a Windows or Linux computer.
People sign in to it from any Secpar app, Mac and Android included. Secpar's own accounts stay the
default. To run one on a NAS or a VPS with Docker instead, see [self-hosting.md](self-hosting.md).

## Use it

1. Turn on Account server, type a name and press Start. The first start downloads about 40 MB.
2. On the sign-in screen of each device, press Other server, type the name and press Use.
3. Create accounts there with a username and a password. There is no email.

Turn off New accounts once everybody has one. A forgotten password: the person presses Forgot
password, and a six digit code shows up in the owner's Settings to pass on. It works for 10 minutes.

Save puts the accounts, the name and the server's keys in one file. Whoever has that file can be the
server, so keep it private. Restore on another computer moves the server there, and the old one turns
itself off. What was there before stays beside the new data as `data.before`.

Names are 3 to 30 lowercase letters, digits and single dashes. Turning off a server that nobody has
an account on frees its name. Otherwise the name stays with its keys.

The server only runs while its computer is on. Devices that are signed in keep connecting to
computers they know while it is off ("Friends while the accounts are down" in
[remote-protocol.md](remote-protocol.md)).

## How a name is found

`riverside` stands for `https://riverside.home.secpar.win`. That is never a real address: nothing
answers in DNS. Apps and hosts send the request to a port on their own device
(`crates/secpar-home`, `HomeServer.kt`), and each connection there continues inside TLS that ends at
the server.

- **First time.** The app asks Secpar's meeting point (`/v1/join?name=` on relay.secpar.win), which
  passes the encrypted bytes on to the server. The app remembers the server's certificate. From then
  on a server with another certificate is refused, whoever claims the name.
- **After that.** The app also remembers where the server can be reached (`GET /.secpar/ways`, asked
  again every 10 minutes at most). It tries those addresses first and the meeting point a second
  later, so sign-in works while Secpar's servers are down.
- **Typing the name again** forgets the certificate. Do that after the owner starts over.

The first connection trusts the meeting point to lead to the right server, as with any name typed
for the first time. The meeting point sees the name, the addresses and how much is sent, but no
passwords, accounts or messages.

The server takes direct connections on the ports the host already uses, its LAN port and TCP 48997,
told apart by the name in the TLS handshake. It proves to the meeting point that a name is its own
with a key made at the first start; the first to take a name keeps it.

## What runs

The account service is the code in `cloud/accounts`, bundled by `cloud/app-server` and run by
[workerd](https://github.com/cloudflare/workerd) (Apache-2.0). The app downloads one pinned version
from workerd's GitHub releases and checks its SHA-256 before every start. It listens on the computer
itself only, and requests that the owner alone may make need a key that is new at each start.

After changing `cloud/accounts` or `cloud/app-server`, run `node cloud/app-server/build.mjs` and
commit `cloud/app-server/dist`. CI fails when it is out of date.

Streams between people on such a server meet through Secpar's relay, like everybody else's. Friends
on other servers and relaying for others are not available on it.
