# 0050: A job can be paused or deleted

**Status:** accepted, 25 December 2026

## Decision

The user can pause a job or delete it.

- **Pause:** no new runs start until the user starts the job again. The list of jobs shows "Paused" instead of the next time.
- **Delete:** the job is removed and never runs again.

## Why

A job is not always needed, for example during a holiday. Pausing keeps its settings, so nobody has to write them again.

## Other options

- Only delete: simpler, but the user would have to create the job again after a break.

## What follows

- The daemon has to support both, because [it keeps the schedule](0009-daemon-runs-jobs.md).
- [Decision 0055](0055-what-stays-when-a-job-is-removed.md) says what is kept when a job is removed.
