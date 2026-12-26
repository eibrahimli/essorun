# 0065: Removing a job stops its run

**Status:** accepted, 26 December 2026

## Decision

When the user removes a job, Essorun stops its run if it is still working.

## Why

The user can end the work and its schedule with one command.

## Other options

- Let the run finish after the job is removed.

## What follows

- Nothing is committed or published after removal finishes.
- The work stays unless the user chooses to delete it. See [decision 0062](0062-what-stays-when-a-job-is-removed.md).
- With its session kept, a stopped run can go on with `essorun continue`. See [decision 0060](0060-only-continue-goes-on.md) for a run stopped during its commit or push.
