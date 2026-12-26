# 0062: What stays when a job is removed

**Status:** accepted, 26 December 2026

## Decision

When the user removes a job, Essorun keeps everything the runs left behind by default. It offers two separate choices, both off unless the user chooses them.

- Delete the job's sessions, workspaces and branches on this machine.
- Delete the job's branches on GitHub. Essorun can delete only branches it pushed itself and that nobody has changed since.

Essorun warns first if work is not merged yet or if an open pull request would close.

## Why

The user can remove a job and keep its work. The two choices let the user decide what to delete.

## Other options

- Always keep everything. Removing a job would offer no choice to delete its work.

## What follows

- Both choices are built.
- [Decision 0066](0066-removing-a-job-stops-its-run.md) says what happens to a run that is still working.
