# 0031: Where the main key is kept

**Status:** accepted, 24 December 2026

## Decision

On a Mac, the main key is in the Keychain, the Mac's own store for passwords and keys. On a Linux computer that the user uses as a device, it is in a file that only the user can read. A VPS never gets the main key.

## Why

The main key opens all sessions. An agent that runs on the same Mac must not be able to read it from a file.

## Other options

- A file on every system: simpler, but weaker on the Mac.

## What follows

- Until the program is signed, the Mac may ask for permission again after an update.
