# 0076: The Mac app brings the daemon and starts it

**Status:** accepted, 27 December 2026

## Decision

The Mac app contains the daemon and starts it. The user installs nothing separately.

## Why

A user expects an app that works after it is opened. A command in a terminal before the first use is one step too many.

## Other options

- The user installs the daemon with the command-line tool, as today: nothing to build, but it needs a terminal.

## What follows

- This is built with the package in step M10 of the [plan](../plans/mac-app.md).
- Until then, the app shows the command `essorun daemon install` when no daemon answers on the Mac. The text of this page changes in M10.
- The connectors for Codex and Claude Code need Node.js. M10 has to say how they get onto a Mac without it.
- Agents still go on when the app is closed, because the daemon runs on its own.
