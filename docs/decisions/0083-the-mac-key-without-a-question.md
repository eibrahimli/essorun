# 0083: Essorun reads its key on the Mac without asking each time

**Status:** accepted, 28 December 2026

## Decision

On a Mac, the command-line tool reads the key of its settings from the Keychain without asking the user each time.

Only the sentence above was decided. The builder suggests the rest:

## Why

The tool is used many times a day. A question before every command would only teach the user to click it away.

When the Keychain is unlocked, [any program running as you outside the agent sandbox](../security.md#the-mac-keychain) can read the key through `/usr/bin/security`.

## Other options

- Ask for the password or Touch ID every time: safer when somebody uses the unlocked Mac, but in the way at every command.

## What follows

- When the Mac is unlocked, whoever uses it can also use Essorun. A lost computer has to be [removed](../security.md) with another one.
- macOS may still ask when the Keychain is locked.
