# 0010: SQLite for storage

**Status:** accepted, 24 December 2026

## Decision

The daemon and the server store their data in SQLite.

## Why

Essorun has one user on their own VPS. SQLite is a single file with no extra program to run, so it uses little memory and needs little care.

## Other options

- PostgreSQL: made for many people who write at the same time, but it is another program to run and look after.

## What follows

- All database code stays in one place, so another database can be added if a hosted service comes later.
