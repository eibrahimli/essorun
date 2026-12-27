# 0068: A part of the Mac window is never smaller than 280 × 160

**Status:** accepted, 26 December 2026

## Decision

In the [split Mac window](0055-split-the-window-freely.md), a part is at least about 280 points wide and 160 points high.

## Why

In a smaller part, neither the conversation nor the message box can be read.

## Other options

- No smallest size: the most freedom, but a part can become so small that nobody can use it or find it again.

## What follows

- When there is no room for two parts of this size, the outline for a split does not appear, and **Split right** or **Split down** is grey.
- The line between two parts stops when one of them reaches this size.
- The window itself also has a smallest size, so that its parts keep theirs.
