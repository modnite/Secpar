-- Logs a signed-in app sent with "Send logs", for diagnosing streams. `read` is set once the
-- developer has fetched them; rows go after 30 days.
CREATE TABLE diagnostics(id TEXT PRIMARY KEY, account TEXT NOT NULL REFERENCES accounts(id), device TEXT NOT NULL, platform TEXT NOT NULL, version TEXT NOT NULL, created INTEGER NOT NULL, read INTEGER NOT NULL DEFAULT 0, files TEXT NOT NULL);
CREATE INDEX diagnostics_unread ON diagnostics(read, created);
