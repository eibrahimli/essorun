# 0009: The daemon keeps the schedule

**Status:** accepted, 24 December 2026

## Decision

The daemon on each machine keeps that machine's schedule and starts its jobs. Essorun has its own small job runner, written in Rust.

## Why

Scheduled work must not depend on the server. The steps of a job are few and fixed, so a small runner is enough.

## Other options

- The server starts the jobs: nothing would run while the server is off.
- A ready-made workflow library: more than a short, fixed list of steps needs, and often another runtime.

## What follows

- Essorun saves each step before it starts, and handles retries, waiting and crashes itself.
- A job that may have reached the agent is never simply started again.
- Several agents working together as a team are not supported for now.
