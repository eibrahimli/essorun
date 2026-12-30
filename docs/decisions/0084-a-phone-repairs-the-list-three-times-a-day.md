# 0084: A phone can repair the device list three times a day

**Status:** accepted, 28 December 2026

## Decision

A phone can refresh the list of devices at most three times in 24 hours. A computer has no such limit.

## Why

The list keeps its whole history and can become full. Without a limit, a stolen phone could fill it. A normal phone needs this repair very rarely.

## Other options

- No limit: a stolen phone could fill the list, and then only a new start helps.
- Never: a phone alone could not repair shared recovery data.

## What follows

- The server counts, not the app of the phone. See [the server](../server.md).
