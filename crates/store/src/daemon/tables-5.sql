CREATE TABLE remote_pairing (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    server TEXT NOT NULL,
    machine TEXT NOT NULL UNIQUE,
    keys BLOB NOT NULL,
    members BLOB NOT NULL,
    blocked TEXT CHECK (blocked IN ('different', 'removed'))
) STRICT;

-- IDs never expire, even when a command was refused.
CREATE TABLE seen_commands (
    id TEXT NOT NULL PRIMARY KEY,
    signer BLOB NOT NULL,
    -- 1: it was not carried out completely yet. 2: an earlier daemon never came
    -- to its end, and the user does not know this yet.
    unfinished INTEGER NOT NULL DEFAULT 1
) STRICT;
CREATE INDEX unfinished_commands ON seen_commands(id) WHERE unfinished;

CREATE TABLE session_keys (
    session INTEGER NOT NULL REFERENCES sessions(key) ON DELETE CASCADE,
    main BLOB NOT NULL,
    secret BLOB NOT NULL,
    PRIMARY KEY (session, main)
) STRICT;

-- A new pairing has its own server copies. The old copies stay as they were.
CREATE TABLE remote_deletions (
    machine TEXT NOT NULL REFERENCES remote_pairing(machine) ON DELETE CASCADE,
    session TEXT NOT NULL,
    PRIMARY KEY (machine, session)
) STRICT;
CREATE TRIGGER queue_remote_deletion AFTER INSERT ON deleted_sessions
BEGIN
    INSERT INTO remote_deletions SELECT machine, NEW.id FROM remote_pairing;
END;

ALTER TABLE sessions ADD COLUMN copy_number INTEGER NOT NULL DEFAULT 1;
-- The highest entry and state that may have left under the current pairing.
ALTER TABLE sessions ADD COLUMN copy_sent_entry INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN copy_sent_state INTEGER NOT NULL DEFAULT 0;
-- The server had more of it than this machine recorded sending.
-- From then on, one number means two different texts. Only a new pairing, which
-- sends everything again, ends this.
ALTER TABLE sessions ADD COLUMN copy_split INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER count_copy_state
AFTER UPDATE OF state, title, archived, settings, branch, newest, changed ON sessions
BEGIN
    UPDATE sessions SET copy_number = copy_number + 1 WHERE key = NEW.key;
END;
