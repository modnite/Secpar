-- Optional two-step sign-in with an authenticator app (TOTP) and one-use backup codes.
-- The authenticator secret is stored encrypted. `enabled` stays 0 until the owner proves the
-- app works by entering a code; `last_step` refuses a code that was already used.
CREATE TABLE two_step(
  user_id TEXT PRIMARY KEY REFERENCES accounts(id),
  secret TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0,1)),
  last_step INTEGER NOT NULL DEFAULT 0,
  created INTEGER NOT NULL
);
CREATE TABLE backup_codes(hash TEXT PRIMARY KEY, user_id TEXT NOT NULL REFERENCES accounts(id));
CREATE INDEX backup_codes_user ON backup_codes(user_id);
-- A password that was right, waiting for the second step. Five wrong codes end it.
CREATE TABLE sign_in_tickets(
  hash TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES accounts(id),
  password_hash TEXT NOT NULL,
  device TEXT NOT NULL,
  tries INTEGER NOT NULL DEFAULT 0,
  expires INTEGER NOT NULL
);
CREATE INDEX sign_in_tickets_expiry ON sign_in_tickets(expires);
-- Raised by a password reset and by "Sign out everywhere". Computers forget the devices that were
-- paired through the account before the current value.
ALTER TABLE accounts ADD COLUMN trust_epoch INTEGER NOT NULL DEFAULT 0;
-- An emailed code stops working after five wrong tries.
ALTER TABLE email_tokens ADD COLUMN tries INTEGER NOT NULL DEFAULT 0;
