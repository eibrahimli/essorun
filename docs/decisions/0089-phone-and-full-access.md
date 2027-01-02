# 0089: A phone cannot write to an agent with Full access on a computer

**Status:** accepted, 2 January 2027

## Decision

On one of the user's computers, a phone cannot write to an agent with **Full access**, also when a computer started it. On a VPS it can.

Only the sentence above was decided. The builder suggests the rest:

## Why

[Decision 0074](0074-yolo-on-a-computer.md) says that Full access starts there only from a computer. Somebody with a stolen unlocked phone could otherwise tell a running agent to send away the keys of that computer.

## Other options

- Allow it for sessions that a computer started: handy on the way, but it opens the way that decision 0074 closes.

## What follows

- From the phone the user can still read, stop and delete the session, and choose a mode with less freedom.
- A VPS counts as a computer only when the keys of the tool or the app are on it. Whether a Mac without keys counts too is an [open question](../open-questions.md#safety).
