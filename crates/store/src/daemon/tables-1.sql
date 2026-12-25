CREATE TABLE projects (
    name TEXT NOT NULL PRIMARY KEY,
    settings TEXT NOT NULL -- ProjectSettings as JSON
) STRICT;

CREATE TABLE sessions (
    key INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    project TEXT NOT NULL REFERENCES projects (name),
    agent TEXT NOT NULL,
    title TEXT NOT NULL,
    state TEXT NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0,
    -- 1: The user wants it gone. A new start of the daemon goes on with that.
    -- 2: The user wants this also when work could be lost.
    deleting INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL,
    changed INTEGER NOT NULL,
    -- The number of the newest entry.
    newest INTEGER NOT NULL DEFAULT 0,
    -- Entries up to this number survive a power cut.
    durable INTEGER NOT NULL DEFAULT 0,
    branch TEXT NOT NULL,
    workspace TEXT NOT NULL,
    -- How often the workspace was begun. More than once means that an earlier
    -- try may have left something behind.
    tries INTEGER NOT NULL DEFAULT 0,
    -- The commit from which the branch starts. Empty until the workspace is
    -- completely ready.
    start_commit TEXT,
    -- The agent's own name for the conversation.
    conversation TEXT,
    settings TEXT NOT NULL -- what the user chose, as JSON
) STRICT;

-- A late copy of an old request must not start a deleted session again.
CREATE TABLE deleted_sessions (
    id TEXT NOT NULL PRIMARY KEY
) STRICT;

CREATE TABLE messages (
    -- Messages go to the agent in this order.
    number INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Made by the device. The same id is the same message.
    id TEXT NOT NULL UNIQUE,
    session INTEGER NOT NULL REFERENCES sessions (key) ON DELETE CASCADE,
    text TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'waiting'
        CHECK (state IN ('waiting', 'sending', 'done', 'unknown', 'dropped'))
) STRICT;
CREATE INDEX messages_of_session ON messages (session, state);

CREATE TABLE entries (
    session INTEGER NOT NULL REFERENCES sessions (key) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    at INTEGER NOT NULL,
    item TEXT NOT NULL, -- Item as JSON
    PRIMARY KEY (session, number)
) STRICT;

-- Questions that nobody answered yet.
CREATE TABLE open_questions (
    session INTEGER NOT NULL REFERENCES sessions (key) ON DELETE CASCADE,
    number INTEGER NOT NULL, -- of the entry
    PRIMARY KEY (session, number)
) STRICT;

-- Programs of a session that may still run. They outlive their session on purpose.
CREATE TABLE programs (
    session TEXT NOT NULL,
    -- The start of the machine from which the start time counts.
    boot TEXT NOT NULL,
    pid INTEGER NOT NULL,
    started INTEGER NOT NULL
) STRICT;
CREATE INDEX programs_of_session ON programs (session);
