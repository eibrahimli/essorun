# 0018: Project settings stay on the machine

**Status:** accepted, 24 December 2026

## Decision

The user sets the ignored files to copy, the setup command and the check command with `essorun project add`. The daemon keeps them. They are never read from a file in the project.

## Why

An agent can change every file in its workspace. If the settings were in such a file, an agent could choose a command that Essorun runs for the next session.

## Other options

- A settings file in the project: easy to share with other people, but an agent could change it.

## What follows

- The settings are made once for each project on each machine.
