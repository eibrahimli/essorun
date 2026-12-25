-- Jobs and their runs.

CREATE TABLE jobs (
    key INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL UNIQUE,
    project TEXT NOT NULL REFERENCES projects (name),
    settings TEXT NOT NULL, -- JobSettings as JSON
    paused INTEGER NOT NULL DEFAULT 0,
    -- The next planned time. Nobody calculates it again from the clock: when
    -- the clock went back, that would find a time that already ran.
    next INTEGER,
    -- The last planned time about which was decided.
    decided INTEGER
) STRICT;

-- A late copy of an old request must not bring a removed job back.
CREATE TABLE removed_jobs (
    id TEXT NOT NULL PRIMARY KEY
) STRICT;

CREATE TABLE runs (
    key INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE, -- its session has the same one
    job TEXT NOT NULL, -- the id. A run can outlive its job
    planned INTEGER, -- empty when the user started it by hand
    created INTEGER NOT NULL,
    ended INTEGER, -- empty while something still happens by itself
    state TEXT NOT NULL,
    reason TEXT,
    session INTEGER UNIQUE REFERENCES sessions (key) ON DELETE SET NULL,
    -- The JobSettings as they were at the start, as JSON. They go away with the
    -- session, because they hold the message.
    settings TEXT,
    -- How the run ends when the steps that still come go well, as JSON.
    outcome TEXT,
    -- The step that is done next when the user wants to go on.
    again TEXT,
    -- 1: It was interrupted, and the user went on with it. So it is never
    -- skipped because it is late.
    wanted INTEGER NOT NULL DEFAULT 0,
    -- 1: The user stopped it, and the agent did not react yet.
    stopping INTEGER NOT NULL DEFAULT 0,
    failed_checks INTEGER NOT NULL DEFAULT 0,
    -- New starts of the daemon since the last step that was completed.
    restarts INTEGER NOT NULL DEFAULT 0,
    -- How long the agent worked, in milliseconds.
    worked INTEGER NOT NULL DEFAULT 0,
    -- Where the branch goes, the main branch there, and the name of the project
    -- for a pull request. All are saved before the agent starts. The address can
    -- hold a password, so it goes away with the session.
    remote TEXT,
    base TEXT,
    repository TEXT,
    -- The entries of the history with the last answer that belongs to the work of
    -- the run: those after the first number, up to the second one. What is said
    -- later is never published.
    answer_after INTEGER,
    answer_through INTEGER,
    -- What the agent was told about the last failed check.
    check_prompt TEXT,
    commit_id TEXT,
    pushed INTEGER NOT NULL DEFAULT 0,
    pull_request TEXT,
    -- The most important rule: no planned time runs twice.
    UNIQUE (job, planned)
) STRICT;

-- 1: Essorun wrote it, and not the user.
ALTER TABLE messages ADD COLUMN own INTEGER NOT NULL DEFAULT 0;
