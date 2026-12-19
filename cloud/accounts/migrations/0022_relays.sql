-- Community relays: computers whose owners lend their spare upload to forward other people's
-- encrypted streams. docs/community-relays.md.
CREATE TABLE relays (
  id TEXT PRIMARY KEY,
  owner TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  ip TEXT NOT NULL,
  port INTEGER NOT NULL,
  country TEXT NOT NULL DEFAULT '',
  secret TEXT NOT NULL,
  active INTEGER NOT NULL DEFAULT 1,
  created INTEGER NOT NULL,
  seen INTEGER NOT NULL
);
CREATE INDEX relays_owner ON relays(owner);
CREATE INDEX relays_seen ON relays(seen);
