# 0055: The Mac window can be split freely

**Status:** accepted, 26 December 2026

## Decision

The Mac window works with tabs, and the user can split it into as many parts as fit. Each part has its own tabs.

The user drags a tab, or a session from the list on the left. While it is dragged, an outline shows where it will land:

- Near an edge of a part, that side is split.
- In the middle of a part, it becomes a tab there.
- On a row of tabs, it goes between two tabs.

Esc stops the dragging, and nothing moves. The line between two parts can be dragged to change their size, and a double click makes both sides equal. The menu of a tab has **Split right**, **Split down** and **Close**.

This is only on the Mac. The phone always shows one thing at a time.

The list on the left stays as it was. From top to bottom it holds: "Needs you", Jobs, the projects with their sessions, and machines and settings.

This replaces [decision 0037](0037-tabs-on-the-mac.md), which allowed at most two agents side by side.

## Why

The user decides how much to see at once. On a large screen, more than two agents fit easily. The outline shows the result before anything moves, so dragging is safe to try.

## Other options

- At most two parts: the simplest to build, but the user cannot watch a third agent.
- At most four parts, in two columns: no part becomes narrow, but it is a limit that a large screen does not need.

## What follows

- A part has a smallest size, so that its text can still be read. When there is no room for two, the outline for a split does not appear.
- When the last tab of a part is closed, the part next to it takes the space.
- Changed files open in a part of their own, next to the conversation.
- The outline is white on dark and black on light, because colour [only shows a status](0038-bands-show-the-status.md).
- Only the Mac app knows how the window is split. The daemon and the server do not need to change for this.
