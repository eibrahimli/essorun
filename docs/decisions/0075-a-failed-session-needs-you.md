# 0075: A failed session is under "Needs you"

**Status:** accepted, 28 December 2026

## Decision

A session that failed is also shown under "Needs you". It leaves the list when the user writes to it or tries again, archives it or deletes it. Opening it is not enough.

## Why

Nothing goes on in a failed session until the user does something. In the list of its project it is easy to miss.

## Other options

- Only in the list of its project: a shorter list, but the user may wait for an agent that stopped long ago.

## What follows

- The time next to it says when it failed.
- In the list on the left, it also stays below its project, even after [24 hours](0067-recent-sessions-in-the-list.md).
- A failed run of a job keeps its own row.
