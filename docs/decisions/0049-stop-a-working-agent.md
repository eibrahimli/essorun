# 0049: A working agent can be stopped

**Status:** accepted, 25 December 2026

## Decision

The user can stop an agent while it works, on the Mac and on the phone. While the agent works, Stop takes the place of Send in the message box.

Changed on 28 December 2026: on the Mac, the button next to the agent's work scrolled out of view in a long answer. The phone does the same as the Mac.

## Why

An agent can misunderstand the task. Without a way to stop it, the user would have to watch it do the wrong work.

## Other options

- Only write a new message: the agent may read it late, and works on until then.

## What follows

- The daemon has to support this for every agent.
- Stopping deletes nothing. The conversation and the workspace stay, as in [decision 0017](0017-keep-until-deleted.md), and the user can continue with a new message.
