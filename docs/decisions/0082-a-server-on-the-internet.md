# 0082: Your own server can be reached from the internet

**Status:** accepted, 29 December 2026. Not built yet

## Decision

Everybody still runs their own server on their own VPS. It can be reached from the internet, so that the computer and the phone need nothing but Essorun. The part that is open to the internet is protected as much as possible.

The 24 words open the sessions only while the administrator of the server allows it, with their password.

Later, when Essorun has a domain, there will also be one server for everybody, with sign-up and login.

The maintainer decided the three paragraphs above. The builder suggests the rest:

## Why

Today every device needs a program for a private network, and it has to stay on. When it is off, the computer cannot see the VPS. On a phone this is even harder.

The words alone would open all sessions from anywhere, because the private network is no longer a second wall. If the only SSH key was on the lost Mac, the user cannot log in to the VPS. Then the words cannot open the sessions either.

## Other options

- Keep the [private network](0008-private-server.md) as the only way: safe, but one more program on every device.
- One server for everybody right now: no VPS needed, but it needs accounts, costs money, and makes us responsible for everybody's connection.
- Let the words work at any time: they would also help somebody who finds the paper.

## What follows

- The [plan](../plans/open-relay.md) says how it is built and protected. The maintainer agreed to the original plan.
- See the plan for [when public addresses are allowed](../plans/open-relay.md#pull-requests-in-order).
- A private network stays possible, and stays the default.
- Nobody opens a port of the maintainer's VPS without their clear OK.
- Keep a second way to log in to the VPS in case the Mac is lost.
