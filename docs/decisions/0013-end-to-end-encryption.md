# 0013: End-to-end encryption from the start

**Status:** accepted, 24 December 2026

## Decision

The server cannot read questions, answers, code or results. This is true from the first version.

## Why

A break-in on the server must not expose private work.

## Other options

- Normal encryption, where the server can read the text: easier to build and to search, but a break-in would expose everything.

## What follows

- The server cannot search in sessions.
- Losing every key means losing the history, so there are three ways to get back in.
- Keys, recovery and pairing are described in [Security](../security.md).
