# 0087: OpenCode gets its own sign-in in Essorun

**Status:** accepted, 2 January 2027

## Decision

The user signs in to OpenCode once more for Essorun, and Essorun does not use the user's own OpenCode database.

Only the sentence above was decided. The builder suggests the rest:

## Why

OpenCode keeps its logins and all conversations in one database. With that database, an agent in Essorun could read every old conversation.

## Other options

- Use the user's own database: no second sign-in, but all old conversations are open to the agent.

## What follows

- The [command-line page](../command-line.md#sign-in-to-opencode) has the command. It works for every provider that OpenCode knows, also for its own plans.
- Free models work without a sign-in.
