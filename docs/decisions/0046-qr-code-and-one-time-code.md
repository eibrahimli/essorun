# 0046: A QR code and a one-time code when pairing

**Status:** accepted, 24 December 2026

## Decision

Every screen that shows a QR code for pairing also shows a one-time code as text. The user scans the picture or types the text.

## Why

A computer cannot scan a QR code that is on its own screen. This happens when a VPS is added from the Mac app, because the code appears in the terminal on the same Mac.

## Other options

- Only the QR code: a phone would always be needed to add a machine.

## What follows

- The one-time code follows the same rules as the QR code. They are in [Security](../security.md#setting-up).
