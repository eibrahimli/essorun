# 0008: Your own server, on a private network

**Status:** accepted, 24 December 2026

## Decision

The server runs on the user's own VPS and can be reached only through a private network, such as Tailscale or WireGuard. The first version has no public address and no hosted service.

## Why

Your data stays with you, there is nothing extra to pay for, and strangers on the internet cannot reach the server.

## Other options

- A public address: easier on a phone, but anyone could try to attack it.
- A hosted service for everyone: may come later.

## What follows

- Each device joins the private network first.
- The server refuses to start on a public address.
- The server and the daemon run under separate system users. See [Security](../security.md#protecting-the-server).
