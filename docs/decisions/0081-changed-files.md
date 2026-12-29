# 0081: The file list moves with the width of the panel

**Status:** accepted, 29 December 2026

## Decision

In **Changed files**, the file list sits above the changes in a narrow panel and to their left in a wide one. The app switches as the panel changes width. The list and the changes scroll separately.

The filters are **All changes**, **This session** and **Last turn**. When the app lacks enough information to tell them apart, it shows only **All changes**.

The **Commit** button can wait.

## Why

After reading a long file, the user can choose the next one without scrolling back to the top. A filter needs enough information to say which files the agent changed.

## Other options

- A list always on the left leaves little room for code beside a conversation.
- A list always above the changes leaves less room for lines in a wide panel.

## What follows

- The user can still [comment on a line](0045-comment-on-a-line.md) in either layout.
- How to commit the work of a normal session remains an [open question](../open-questions.md).
