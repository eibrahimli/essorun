-- What the agent may do without asking. NULL is a session from before there was
-- a choice: it keeps the usual mode of its agent.
ALTER TABLE sessions ADD COLUMN permission TEXT;
-- 1: A phone chose it. On one of the user's computers, full access then does not
-- start, also when the machine became one only later.
ALTER TABLE sessions ADD COLUMN permission_by_phone INTEGER NOT NULL DEFAULT 0;
-- The mode of a job is in its settings.
ALTER TABLE jobs ADD COLUMN permission_by_phone INTEGER NOT NULL DEFAULT 0;

-- The state of every session now says its mode. One number must never mean two
-- different texts on the server, so each one gets a new number.
UPDATE sessions SET copy_number = copy_number + 1;
