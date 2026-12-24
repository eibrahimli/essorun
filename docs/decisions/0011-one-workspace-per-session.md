# 0011: Each session has its own workspace

**Status:** accepted, 24 December 2026

## Decision

Each session works in its own workspace, a separate Git worktree on the chosen machine. A project can have workspaces on several machines.

## Why

Agents can work at the same time without disturbing each other or the user's own files.

## Other options

- Work directly in the opened folder: simpler, but agents and people would get in each other's way.

## What follows

- A new worktree has no ignored files or installed packages. Essorun copies or creates them.
- A worktree keeps changes apart, but it is not a security wall. [Decision 0012](0012-workspace-permissions.md) covers that.
