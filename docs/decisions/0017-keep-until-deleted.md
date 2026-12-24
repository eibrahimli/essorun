# 0017: Sessions stay until you delete them

**Status:** accepted, 24 December 2026

## Decision

Essorun never removes a session by itself.

- **Archive:** the session leaves the list. Everything is kept, and it can be opened again.
- **Delete:** the conversation and its workspace are removed for good. Essorun warns first when the workspace has work that is not merged yet.

## Why

Finished work must never disappear without the user knowing.

## Other options

- Remove old sessions after some time: saves space, but work could be lost.

## What follows

- Essorun warns the user before the disk is full.
- Deleting never touches the original project folder.
