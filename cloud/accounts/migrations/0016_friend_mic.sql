-- Whether a friend may send their microphone to this owner's computers.
ALTER TABLE friend_settings ADD COLUMN mic INTEGER NOT NULL DEFAULT 0 CHECK (mic IN (0,1));
