# 0069: The Mac app opens with the parts and tabs of last time

**Status:** accepted, 26 December 2026

## Decision

When the Mac app opens, it shows the same parts and tabs as when it was closed.

## Why

The user goes on where they stopped. After an update or a restart of the Mac, nobody has to arrange the window again.

## Other options

- Always start with one empty part: calm, but the user has to open everything again.
- Only the last session: simple, but a split window is lost.

## What follows

- The app remembers this itself, on this Mac. The daemon and the server do not know it.
- A tab whose session was deleted in the meantime does not come back.
