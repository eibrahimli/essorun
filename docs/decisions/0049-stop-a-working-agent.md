# 0049: A working agent can be stopped

**Status:** accepted, 25 December 2026

## Decision

The user can stop an agent while it works, on the Mac and on the phone. The button is in the conversation, next to what the agent is doing.

## Why

An agent can misunderstand the task. Without a way to stop it, the user would have to watch it do the wrong work.

## Other options

- Only write a new message: the agent may read it late, and works on until then.

## What follows

- The daemon has to support this for every agent.
- Stopping deletes nothing. The conversation and the workspace stay, as in [decision 0017](0017-keep-until-deleted.md), and the user can continue with a new message.
