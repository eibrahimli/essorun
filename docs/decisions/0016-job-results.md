# 0016: What happens with a job's result

**Status:** accepted, 24 December 2026

## Decision

When a job is finished, its changes are committed on the job's own branch. The user can choose a pull request instead when they create the job.

A final check, such as `npm test`, is optional.

## Why

The work is saved and easy to review, and it never changes the main branch by itself. People who want to run the tests later can do so.

## Other options

- Commit to the main branch: unreviewed changes would reach everyone.
- Always require a check: not every project has one.

## What follows

- A job without a check is shown as "finished, not checked".
- When nothing changed, there is no commit.
- A pull request needs a login for the Git host on the machine that runs the job.
