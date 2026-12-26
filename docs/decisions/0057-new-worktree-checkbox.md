# 0057: The user can turn off the separate worktree

**Status:** accepted, 26 December 2026

## Decision

In the Mac app, a new session has a checkbox, **New worktree**.

| Checkbox | Where the session works |
| --- | --- |
| On | In its own workspace, a separate Git worktree on the chosen machine |
| Off | In the project's own folder, on the branch that is open there |

It is on for a chat and for an agent in its own terminal, and off for a plain terminal. Every new session starts with these values again.

Scheduled jobs always get their own workspace. A project can still have workspaces on several machines.

This replaces [decision 0011](0011-one-workspace-per-session.md), in which every session had its own workspace.

## Why

A small fix, or changes that the user already started, do not need a separate copy. The checkbox starts switched on, so an agent does not end up in the user's own folder by accident.

## Other options

- Always a separate workspace: agents and people never get in each other's way, but an agent cannot continue changes that the user already started.
- Remember the last choice: one click less, but the next agent could work in the project's own folder without the user noticing.

## What follows

- When the checkbox is off, a text below it says that the session works next to the user's own changes. It warns when another session already works in that folder.
- Deleting a session that works in the project's own folder deletes only the conversation, never the folder or the changes in it.
- A new worktree has no ignored files or installed packages. Essorun copies or creates them. The project's own folder is left as it is.
- A worktree keeps changes apart, but it is not a security wall.
- The daemon always makes a workspace today. It learns to work without one before the server is built ([plan](../plans/server-and-daemon.md#steps)).
