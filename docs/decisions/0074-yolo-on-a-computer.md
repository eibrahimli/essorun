# 0074: YOLO on a computer starts only from a computer

**Status:** accepted, 27 December 2026

## Decision

On one of the user's computers, for example the Mac, [YOLO](../security.md#yolo) starts only from a computer, never from a phone.

## Why

In YOLO, an agent can read the keys of the computer it runs on. With them, somebody who steals an unlocked phone could remove the user's other devices, although [a phone cannot do that](0072-a-phone-cannot-remove-devices.md).

## Other options

- A phone can start YOLO everywhere. This was so before.
- A phone can never start YOLO. Then it could not do so on a VPS either, where no keys of a computer are.

## What follows

Only the sentence above was decided. The builder suggests the rest:

- A computer here is a device with the Mac app or the command-line tool, as in decision 0072. The daemon on that computer checks who asks. It does not trust the app of the phone.
- The same counts for a job with YOLO, and for changing a session or a job to YOLO later.
- Essorun has no permission modes yet. The rule is built together with them.
- A command that somebody allows from a phone may still [reach the keys](../security.md#protecting-the-server).
