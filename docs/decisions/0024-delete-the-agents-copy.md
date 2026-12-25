# 0024: Delete also removes the agent's copy

**Status:** accepted, 24 December 2026

## Decision

When the user deletes a session, Essorun also asks the agent to delete its own copy of the conversation. When the agent cannot do that, Essorun tells the user that the copy stays.

## Why

"Delete" should mean that the conversation is gone.

## Other options

- Remove the agent's files ourselves: they belong to the agent and can change at any time.

## What follows

- Deleting can need a short start of the agent.
