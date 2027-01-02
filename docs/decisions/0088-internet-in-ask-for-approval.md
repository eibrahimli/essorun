# 0088: Commands of Antigravity CLI and Gemini CLI may use the internet

**Status:** accepted, 2 January 2027

## Decision

Commands of Antigravity CLI and Gemini CLI can use the internet, also in **Ask for approval**.

Only the sentence above was decided. The builder suggests the rest:

## Why

It is the same when these agents run without Essorun. Commands such as `npm install` need it. In this mode the agent asks before a command, except for a few harmless ones that the agent itself allows.

## Other options

- Close the internet for their commands: safer, but it would need a second sandbox inside the first one, and many commands would fail.

## What follows

- A command that the user allows can send away what it can read. The [security page](../security.md#limits-of-permission-modes) lists that.
- Commands of Codex, Claude Code and OpenCode stay as they are.
