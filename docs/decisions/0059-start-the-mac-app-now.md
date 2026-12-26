# 0059: Start the Mac app before the server is finished

**Status:** accepted, 26 December 2026. Replaces [0034](0034-design-the-apps-now.md)

## Decision

The Mac app is built while the server and the daemon are still being built. Steps M1 to M3 of its [plan](../plans/mac-app.md) start now. Each later step starts when the parts of the server and the daemon that it needs are finished.

The Android app still comes after the server and the daemon.

## Why

M1 to M3 need neither the server nor the daemon. They also show early what the app needs from both, before the messages of the server are fixed.

## Other options

- First the server and the daemon, then the apps, as before: only one thing is built at a time, but the app comes later, and missing parts are noticed late.

## What follows

- Two builders work in the repository at the same time. Until M4, the builder of the Mac app changes nothing in the server, the daemon, the shared core and the command-line tool.
- No app code is written before its own plan is approved. The Android app does not have one yet.
- The command-line tool is used until the apps exist.
- The design is described in [UI](../ui.md). A drawing can still change when the server or the daemon turns out to work differently.
- The steps for the server and the daemon stay in their own [plan](../plans/server-and-daemon.md).
