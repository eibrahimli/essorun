# 0073: When an agent cannot start, the app offers another one

**Status:** accepted, 27 December 2026

## Decision

When an agent cannot start, the app shows the reason and a button to start with another agent. It changes nothing by itself.

## Why

An agent often cannot start for a reason that the user cannot repair at once, for example a usage limit or a missing login. With one click the work can go on. But the agents differ in price, models and rules, so the user makes the choice.

## Other options

- Only show the reason: simple, but the user has to begin a new session and write the message again.
- Change to another agent without a question: fast, but the user does not expect it, and it can use up another subscription.

## What follows

- This is for step M4 of the [Mac app](../plans/mac-app.md).
- Suggested, not decided: the other agent gets the same message and files, and the button is there only when another agent can work on that machine.
