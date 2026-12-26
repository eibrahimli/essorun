# 0053: A message can contain pictures

**Status:** accepted, 26 December 2026

## Decision

The user can add pictures to a message, on the Mac and on the phone. This works in a conversation and when a new session starts.

The **+** button chooses them. On the Mac, the user can also drag a picture into the message box or paste it with Cmd+V. Small pictures appear above the text, and a cross removes one before the message is sent.

## Why

A screenshot shows what looks wrong faster than words can describe it.

## Other options

- Only text: nothing to build, but the user has to describe every visual mistake.

## What follows

- The daemon sends only text to an agent today, so it has to learn to send pictures too.
- In the Agent Client Protocol, an agent says whether it accepts pictures. The **+** button is there only when it does. On 26 December 2026, OpenCode, Antigravity CLI and Gemini CLI said yes when they were asked. The connectors of Codex and Claude Code say yes in their source code. No picture was sent to a real agent yet.
- A picture is locked before it leaves the device, like [everything else](../security.md) that is sent to an agent.
- Pictures are much larger than text. How large and how many they may be is an [open question](../open-questions.md#apps).
