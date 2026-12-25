# 0045: Comment on a changed line, but no code editor

**Status:** accepted, 24 December 2026

## Decision

In changed files, the user can choose a line and write a comment. The comment goes to the agent as a normal message, with the file and the line number in it.

The user cannot edit code in Essorun.

## Why

The user can say exactly what they mean in a few words. This also fits the phone, where writing is slow.

## Other options

- Only read: simpler to build, but the user has to describe the place in words.
- Edit the code: that is the task of the user's own editor.

## What follows

- The server and the daemon need nothing new, because a comment is an ordinary message.
- Long lines wrap, so nobody has to scroll sideways.
