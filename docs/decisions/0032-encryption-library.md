# 0032: Encryption libraries

**Status:** accepted, 24 December 2026

## Decision

Essorun uses `crypto_box` to lock a key for one receiver, `chacha20poly1305` to lock text, and `ed25519-dalek` for signatures. All three are written in Rust.

## Why

They are well known and work on Linux, Mac and Android. `crypto_box` and `chacha20poly1305` were reviewed by outside experts, who reported no significant findings.

## Other options

- libsodium: also well known and reviewed, but written in C and harder to build for every system.

## What follows

- The outside review of `ed25519-dalek` is checked before it is used. The result is written in [Security](../security.md).
- We put these parts together in the usual way and never invent our own encryption.
