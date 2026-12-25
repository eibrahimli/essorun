# 0019: Setup and check commands run in a sandbox

**Status:** accepted, 24 December 2026

## Decision

The setup command and the check command of a project run in a sandbox made by Essorun. A sandbox is a closed area for a program. The commands can write only in the workspace, and the setup command also in a package cache. Git hooks are off when Essorun commits.

## Why

A command such as `npm test` runs code that the agent may have written. Without a sandbox, that code could change files anywhere.

## Other options

- Run the commands as the user, without limits: simple, but an agent could leave its workspace this way.

## What follows

- The setup command may use the internet, because commands such as `npm install` need it.
- Linux uses bubblewrap. The Mac uses its built-in sandbox.
- Not decided: which package cache is used. The builder suggests one that belongs to Essorun instead of the user's own, so that a bad package cannot reach other projects.
- When the sandbox does not work, the command does not run, and the user is told.
