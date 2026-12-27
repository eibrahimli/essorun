# 0070: A denial with a reason stops the agent

**Status:** accepted, 26 December 2026

## Decision

When the user chooses **Deny and say why**, the agent stops, and it reads the reason at once.

**Deny** alone does not stop the agent. It goes on without what was denied.

## Why

Somebody who writes a reason wants the agent to do something else. If it went on first, it could follow the wrong way for a while.

## Other options

- The agent finishes its work and reads the reason afterwards: nothing is left half done, but the reason can come too late.

## What follows

- Essorun denies the question, stops the agent, and sends the reason as the next message, in this order.
- When one of these steps fails, the conversation says so, and the reason stays with the user as [something that was not sent](0048-show-what-was-not-sent.md).
