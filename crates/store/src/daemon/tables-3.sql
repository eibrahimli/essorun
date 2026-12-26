ALTER TABLE sessions ADD COLUMN new_worktree INTEGER NOT NULL DEFAULT 1
    CHECK (new_worktree IN (0, 1));
