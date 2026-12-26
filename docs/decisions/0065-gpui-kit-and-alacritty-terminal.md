# 0065: GPUI Kit and alacritty_terminal for the Mac app

**Status:** accepted, 26 December 2026

## Decision

The Mac app uses [GPUI Kit](https://github.com/longbridge/gpui-kit) 1.1, without its ready-made look, and [`alacritty_terminal`](https://crates.io/crates/alacritty_terminal) 0.26.

## Why

The [proof of step M1](../results/mac-app-proof.md) worked with both. The window looks like its drawing, a long conversation moves smoothly, and Codex and Claude Code run in the terminal. Both have the Apache-2.0 licence.

## Other options

- [`libghostty-vt`](https://github.com/uzaaft/libghostty-rs) for the terminal: it needs one more compiler. It was not tried.

## What follows

- GPUI Kit brings GPUI 0.3, which needs Rust 1.100. Only the Mac app and its check on GitHub use Rust 1.100.1. Everything else stays on 1.99.
- Essorun draws the terminal itself. `alacritty_terminal` only understands what a program writes into it.
- Two things from [decision 0055](0055-split-the-window-freely.md) are not possible with GPUI Kit as it is: a smallest size chosen by Essorun, and a double click on the line between two parts. How they are built is [not decided](../results/mac-app-proof.md#what-the-maintainer-decides) yet.
