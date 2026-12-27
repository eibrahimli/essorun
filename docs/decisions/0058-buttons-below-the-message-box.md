# 0058: On the Mac, the buttons are below the message box

**Status:** accepted, 26 December 2026. One point is changed by [0071](0071-one-row-below-the-box.md)

## Decision

In the Mac app, the message box holds only the text, the **+** for pictures and files, and the button that sends. Everything else is in one row below the box, as quiet buttons without borders.

| | Left | Right |
| --- | --- | --- |
| New session | Project, machine, [New worktree](0057-new-worktree-checkbox.md) | Agent, model with its reasoning, permission mode |
| Conversation | Machine, permission mode | Model with its reasoning |

The model and the reasoning are one button with one menu.

With [Terminal](0056-chat-or-terminal.md) there is no text to write. The same row stands in a slim box of its own, with **Open** at the end. Without an agent, the model, the reasoning and the permission mode are not there.

A new session still starts with [one message box](0042-one-message-box.md), and the buttons are still filled in. The phone stays as it is.

## Why

The text comes first, and the box is calm. In a conversation it starts with one line, which leaves more room for the conversation.

## Other options

- All buttons inside the box, as before: everything is in one place, but six buttons stand next to the text.
- Only the project, the machine and the worktree below the box: shorter ways, but the buttons are in two places.

## What follows

- When a part of a [split window](0055-split-the-window-freely.md) is too narrow for one row, the right group moves to a second line.
