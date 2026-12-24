# 0006: GPUI for the desktop app

**Status:** accepted, 24 December 2026

## Decision

The desktop app is written in Rust with [GPUI](https://gpui.rs), a UI library that draws with the graphics card. The Mac comes first.

## Why

Speed and low memory use, and code shared with the daemon.

## Other options

- Tauri: built from web pages, with a ready-made updater, but shown by each system's own web view.

## What follows

- GPUI has not reached version 1.0, so updates can break things. Essorun stays on one exact version and updates on purpose.
- Installers, updates and the tray icon need other libraries.
- GPUI is Apache-2.0, but some code that is often used with it is GPL and must not be copied.
