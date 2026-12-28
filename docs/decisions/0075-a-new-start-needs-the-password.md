# 0075: A new start needs the administrator's password

**Status:** accepted, 27 December 2026

## Decision

A new start on the server always needs the password of the administrator (`sudo`).

## Why

A new start replaces the list of devices. Without a password, an agent on the machine of the server could allow one, also when somebody ordered it from a stolen phone. Then the user would be locked out.

## Other options

- Everybody who is logged in on that machine can allow a new start.

## What follows

Only the sentence above was decided. The builder suggests the rest:

- The server runs as a system user of its own. Its folder belongs to that user, so the user's agents cannot reach it, and `essorun-server new-start` works only with `sudo`.
- `first-start` and `restore` need the password in the same way.
- Some machines let a user run `sudo` without a password. There, this does not protect anything. The [server page](../server.md#the-administrators-password) says how to look.
