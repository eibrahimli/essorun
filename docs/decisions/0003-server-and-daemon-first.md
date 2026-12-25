# 0003: Server and daemon before the apps

**Status:** replaced by [0034](0034-design-the-apps-now.md), 24 December 2026

## Decision

The server and the daemon are built first. The UI design and the apps come after that.

## Why

Both apps depend on the server and daemon. This order avoids screens for something that does not work yet.

## Other options

- Design and build the apps at the same time.

## What follows

- A small command-line tool is used until the apps exist.
- The [UI](../ui.md) work is paused, and the choices made so far are kept.
- The steps are in the [plan](../plans/server-and-daemon.md).
