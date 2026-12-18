-- Whether a friend may send their camera to this owner's computers.
ALTER TABLE friend_settings ADD COLUMN cam INTEGER NOT NULL DEFAULT 0 CHECK (cam IN (0,1));
