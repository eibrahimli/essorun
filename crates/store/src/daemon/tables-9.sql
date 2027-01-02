-- 1: The user has seen how the run ended. A new end is unseen again.
ALTER TABLE runs ADD COLUMN seen INTEGER NOT NULL DEFAULT 0;
-- Nobody must look through the runs that ended before Essorun remembered this.
UPDATE runs SET seen = 1 WHERE ended IS NOT NULL;
-- The runs in JobInfo::unseen, in their order. TO_SEE in runs.rs says the same.
CREATE INDEX runs_to_see ON runs (job, state = 'interrupted')
    WHERE state = 'interrupted'
        OR (seen = 0 AND state IN ('failed', 'finished', 'finished-not-checked'));
