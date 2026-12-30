ALTER TABLE sessions ADD COLUMN queue_paused INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN queue_version INTEGER NOT NULL DEFAULT 0;

-- A NULL time denotes a normal waiting message, including all older rows.
ALTER TABLE messages ADD COLUMN queued_at INTEGER;
-- A queued message can go back to waiting if it certainly never left.
-- Its first take already wrote a User entry.
ALTER TABLE messages ADD COLUMN queued_in_history INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN take_id TEXT;
-- When a queued message was taken back or dropped before it reached history.
ALTER TABLE messages ADD COLUMN removed_at INTEGER;
-- Keep the original file list even after its files are reclaimed.
ALTER TABLE messages ADD COLUMN removed_files TEXT;
CREATE UNIQUE INDEX take_back_ids ON messages(take_id) WHERE take_id IS NOT NULL;
CREATE INDEX retained_removed_messages ON messages(removed_at) WHERE removed_files IS NOT NULL;
CREATE INDEX queued_messages ON messages(session, number)
    WHERE queued_at IS NOT NULL AND state = 'waiting';

CREATE TRIGGER count_queued_message AFTER INSERT ON messages
WHEN NEW.queued_at IS NOT NULL
BEGIN
    UPDATE sessions SET queue_version = queue_version + 1 WHERE key = NEW.session;
END;

CREATE TRIGGER count_queue_departure AFTER UPDATE OF state ON messages
WHEN OLD.queued_at IS NOT NULL AND (OLD.state = 'waiting') <> (NEW.state = 'waiting')
BEGIN
    UPDATE sessions SET queue_version = queue_version + 1 WHERE key = NEW.session;
END;

CREATE TRIGGER count_queue_pause AFTER UPDATE OF queue_paused ON sessions
WHEN OLD.queue_paused <> NEW.queue_paused
BEGIN
    UPDATE sessions SET queue_version = queue_version + 1 WHERE key = NEW.key;
END;

CREATE TRIGGER count_queue_copy AFTER UPDATE OF queue_version ON sessions
BEGIN
    UPDATE sessions SET copy_number = copy_number + 1 WHERE key = NEW.key;
END;
