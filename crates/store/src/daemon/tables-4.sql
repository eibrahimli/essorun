-- A session (also the session of a run) keeps the project settings of its start.
ALTER TABLE sessions ADD COLUMN project_settings TEXT NOT NULL DEFAULT '{}';
UPDATE sessions
    SET project_settings = (SELECT settings FROM projects WHERE name = sessions.project);
