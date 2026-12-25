# 0022: Each run has its own branch

**Status:** accepted, 24 December 2026

## Decision

Every run of a job commits on a new branch, named `essorun/<job>/<date-time>`.

## Why

Runs never mix, and each one can be reviewed, merged or thrown away alone.

## Other options

- One branch for each job: fewer branches, but the work of several nights would be mixed.

## What follows

- This makes "the job's own branch" in [decision 0016](0016-job-results.md) more exact.
- Branches stay until the user deletes them.
