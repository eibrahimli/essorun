# 0034: Design the apps before the server and daemon are finished

**Status:** accepted, 24 December 2026. Replaces [0003](0003-server-and-daemon-first.md)

## Decision

The server and the daemon are still built first, and the apps after them. The design of the apps does not wait: it is made while the server and daemon are being built.

## Why

A drawing does not need a working server. It also shows early what the apps will need from the daemon.

## Other options

- Design the apps after the server and daemon, as before: every screen would fit what already works, but the apps would start later.

## What follows

- No app code is written before its own plan is approved.
- A small command-line tool is used until the apps exist.
- The result is described in [UI](../ui.md). A drawing can still change when the server or daemon turns out to work differently.
- The steps for the server and daemon are in the [plan](../plans/server-and-daemon.md).
