-- Federation (docs/federation.md): people from other Secpar servers, kept here as stand-in
-- accounts that can never sign in; friends' computers and access requests that live there; and
-- the ids of signed server calls already seen, so none can be replayed.
CREATE TABLE remote_accounts (
  id TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
  origin TEXT NOT NULL,
  remote_id TEXT NOT NULL,
  UNIQUE (origin, remote_id)
);
CREATE TABLE remote_computers (
  id TEXT PRIMARY KEY,
  origin TEXT NOT NULL,
  owner TEXT NOT NULL,
  seen INTEGER NOT NULL
);
CREATE TABLE remote_requests (
  id TEXT PRIMARY KEY,
  origin TEXT NOT NULL,
  guest TEXT NOT NULL,
  computer TEXT NOT NULL,
  expires INTEGER NOT NULL
);
CREATE TABLE federation_seen (
  jti TEXT PRIMARY KEY,
  expires INTEGER NOT NULL
);
