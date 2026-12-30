# 0084: A phone can repair the device list three times a day

**Status:** accepted, 28 December 2026

## Decision

A phone can refresh the list of devices at most three times in 24 hours. A computer has no such limit.

Only the sentence above was decided. The builder suggests the rest:

## Why

The limit slows repairs from one phone key. The [history can still fill](../open-questions.md#safety).

## Other options

- Allow unlimited repairs from one phone key. One phone could use up the history faster.
- Never: a phone alone could not repair shared recovery data.

## What follows

- The server counts repairs separately for each phone key. See [the server](../server.md).
