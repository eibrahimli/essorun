# 0007: Native phone apps with a shared core

**Status:** accepted, 24 December 2026

## Decision

The Android and iPhone apps have their own native screens and share one Rust core for encryption, connection and data. Android comes first.

## Why

This fits the priority on speed and low memory use, and keeps the encryption code in one place.

## Other options

- One cross-platform app in React Native: each screen is written once, but it adds a JavaScript runtime.

## What follows

- Each screen is built twice, in Kotlin and later in Swift.
- The core needs a bridge to both languages, for example with [UniFFI](https://github.com/mozilla/uniffi-rs).
- Android notifications go through Firebase Cloud Messaging, which needs a Firebase project.
