-- Profile photos. accounts.avatar names the current one (a short hash of its bytes), so every
-- list that shows a person can say which photo to show without another query.
ALTER TABLE accounts ADD COLUMN avatar TEXT;
CREATE TABLE avatars(
  account TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
  version TEXT NOT NULL,
  type TEXT NOT NULL CHECK (type IN ('image/png','image/jpeg','image/webp')),
  data TEXT NOT NULL,
  updated INTEGER NOT NULL
);
