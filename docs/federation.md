# Friends on other Secpar servers

People on different Secpar servers can be friends. Someone on another server is
`name@server`: `river@secpar.example.com`, or `river@accounts.secpar.win` for an account
on Secpar's own server. Add them by that name in Friends, the same as anyone else.

## What happens

- Each server signs what it sends with its own key, the same key it signs access grants
  with. The other server checks the signature against `https://<server>/.well-known/jwks.json`.
- A friend request, an accept and a removal go from your server to theirs.
- A friend's computers are listed by their server and passed through yours.
- When you ask to use a friend's computer, the request goes to the friend's server, which
  asks the owner as usual. The computer only ever trusts its own server, and that server
  issues the grant.
- Video and input go between the devices as they do for any friend: direct first, then the
  relay of the computer's server.

Your server keeps a small record for each person you know from elsewhere: their name,
server and id there. Passwords, email addresses and devices never leave their own server.

## Settings

| Setting | What it does |
|---|---|
| `FEDERATION=off` | No friends on other servers. Requests from them are refused. |
| `FEDERATION_BLOCK` | Servers to refuse, comma separated. |

A server must use HTTPS to be friends with other servers. Two servers on the same local
network may both use plain HTTP.
