# 0014: Notifications without private text

**Status:** accepted, 24 December 2026

## Decision

A notification shows only a general message, such as "Codex needs your answer".

## Why

Notifications pass through other companies' servers, which must not see private text.

## Other options

- Let the phone unlock the real text: possible later, but more work on each platform.
- Send readable text: breaks the end-to-end encryption.

## What follows

- There is no "Allow" button on a notification, because the user cannot see what they would allow.
- Every event also stays in the app, because notifications can get lost.
