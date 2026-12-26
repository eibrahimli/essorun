# 0054: A session can be renamed from its menu

**Status:** accepted, 26 December 2026

## Decision

Every session has a menu with **Rename**, **Archive** and **Delete**. On the Mac, a right click on the session opens it. On the phone, the user holds a finger on the session. No extra icon shows that the menu is there.

On the Mac, the name is changed directly in the list: Enter saves it, and Esc keeps the old one. The phone shows a small window with the name.

Only the name in Essorun changes. The Git branch and the folder of the workspace stay as they are.

## Why

A session gets its name from the first line of the first message. This line is often not a good name, for example when it is a greeting. The list also stays [compact](0039-compact-look.md) without an icon in every row.

## Other options

- An icon with three dots that appears next to the session: easier to find, but it covers the name of the machine.
- Both ways: the most comfortable, but more to draw and to build.

## What follows

- The daemon cannot change the name of a session today. It learns this before the server is built ([plan](../plans/server-and-daemon.md#steps)).
- The new name appears on all devices of the user, and is locked like [the old one](../security.md#what-the-server-can-still-see).
