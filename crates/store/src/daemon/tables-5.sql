-- The highest entry and state that may have left under the current pairing.
-- An older database has no such proof, so start at zero even if it has copies.
ALTER TABLE sessions ADD COLUMN copy_sent_entry INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN copy_sent_state INTEGER NOT NULL DEFAULT 0;
