-- Linked devices, like a messaging app's list: each signed-in app is one session with a name,
-- a platform and when it was last used. The owner can remove one, which signs it out and makes
-- every computer of the account forget the pairings it made.
ALTER TABLE sessions ADD COLUMN id TEXT;
ALTER TABLE sessions ADD COLUMN device TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN platform TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN created INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN last_seen INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET id=lower(hex(randomblob(16))) WHERE id IS NULL;
CREATE UNIQUE INDEX sessions_id ON sessions(id);
-- Every way of starting a session gets an id without having to know about this column.
CREATE TRIGGER sessions_new_id AFTER INSERT ON sessions WHEN NEW.id IS NULL
BEGIN
  UPDATE sessions SET id=lower(hex(randomblob(16))),
    created=CASE WHEN NEW.created=0 THEN CAST(strftime('%s','now') AS INTEGER) ELSE NEW.created END
  WHERE rowid=NEW.rowid;
END;
-- One row per owner pairing a session completed. `removed` is set when the session is removed or
-- signs out; the computer is told at its next heartbeat and forgets the device for good.
CREATE TABLE session_pairings(
  pairing TEXT PRIMARY KEY,
  session TEXT NOT NULL,
  owner TEXT NOT NULL REFERENCES accounts(id),
  computer TEXT NOT NULL,
  created INTEGER NOT NULL,
  removed INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX session_pairings_session ON session_pairings(session);
CREATE INDEX session_pairings_computer ON session_pairings(computer, removed);
-- What happened to the account's devices, newest first in the app: sign-ins, pairings with a
-- computer, removals and sign-outs. Kept for 90 days.
CREATE TABLE device_history(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id TEXT NOT NULL REFERENCES accounts(id),
  session TEXT NOT NULL,
  device TEXT NOT NULL,
  platform TEXT NOT NULL DEFAULT '',
  event TEXT NOT NULL CHECK (event IN ('signed_in','paired','removed','signed_out')),
  computer TEXT NOT NULL DEFAULT '',
  at INTEGER NOT NULL
);
CREATE INDEX device_history_user ON device_history(user_id, at);
