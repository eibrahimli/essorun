ALTER TABLE sessions ADD COLUMN new_worktree INTEGER NOT NULL DEFAULT 1
    CHECK (new_worktree IN (0, 1));

CREATE TABLE attachments (
    id TEXT NOT NULL PRIMARY KEY,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    received INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL,
    -- When the last piece came.
    touched INTEGER,
    -- 1: It was never used and has to go. The file is removed first.
    discarded INTEGER NOT NULL DEFAULT 0 CHECK (discarded IN (0, 1)),
    -- A kind is set only after the whole file has been saved.
    kind TEXT,
    message TEXT REFERENCES messages (id) ON DELETE CASCADE,
    position INTEGER
) STRICT;
CREATE INDEX attachments_of_message ON attachments (message, position);
CREATE INDEX discarded_uploads ON attachments (id) WHERE discarded;
