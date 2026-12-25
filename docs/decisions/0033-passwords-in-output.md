# 0033: Passwords in an agent's output are not hidden for now

**Status:** accepted, 24 December 2026

## Decision

Essorun does not search the output of an agent for passwords and keys. They are saved like all other text.

## Why

The text is locked before it leaves the machine, and only the user can open it.

## Other options

- Replace everything that looks like a key: it would miss some keys and damage normal text.

## What follows

- Notifications are not affected, because they never hold text from a session. See [decision 0014](0014-notifications-without-private-text.md).
