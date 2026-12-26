# 0061: Runs with a pull request start from the remote

**Status:** accepted, 26 December 2026

## Decision

A run with a pull request always starts from the main branch of the remote, the project's copy on GitHub. This is an exception to [decision 0021](0021-newest-main-branch.md).

## Why

Commits that exist only on the local main branch stay out of the run's starting point.

## Other options

- Allow the local main branch as a starting point. It may have commits that are only on this machine.

## What follows

- The local main branch is never the starting point for these runs.
- Today, when the remote does not answer, the run starts from the last version of that branch that Git has from there. Essorun says when it does this.
