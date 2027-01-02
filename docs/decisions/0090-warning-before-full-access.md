# 0090: A session with Full access only shows a warning

**Status:** accepted, 2 January 2027

## Decision

When a session starts with **Full access**, a warning is enough. Essorun does not ask again.

Only the sentence above was decided. The builder suggests the rest:

## Why

The user has just chosen the mode by name.

## Other options

- Ask for a Yes each time: it would soon be clicked away.

## What follows

- A job with Full access still [asks before it is saved](0052-permission-modes-for-jobs.md), because it runs again and again while nobody is watching.
