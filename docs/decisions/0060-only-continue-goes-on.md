# 0060: Only `essorun continue` lets a stopped run go on

**Status:** accepted, 26 December 2026

## Decision

Only `essorun continue` lets a stopped run go on. A message to the agent is only a conversation.

## Why

The user can talk to the agent while the run stays stopped.

## Other options

- Let a new message also continue the run. Sending a message would then start the next step of the run.

## What follows

- Essorun waits for `essorun continue` before it checks, commits or pushes the run's work.
- When a run is stopped in the middle of its commit, push or pull request, the agent is done already. Today such a run counts as failed, and the user repeats that step with `essorun job retry`.
