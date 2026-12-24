# 0005: Rust for the server and daemon

**Status:** accepted, 24 December 2026

## Decision

The server and the daemon are written in Rust.

## Why

Speed and low memory use matter most, especially on a small VPS. The server, the daemon and the apps can also share code.

## Other options

- TypeScript: easy to share with a web app, but needs a separate runtime and more memory.

## What follows

- The parts live in one Cargo workspace.
- Each part is one program, built for each operating system and processor type.
