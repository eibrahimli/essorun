# 0029: Normal sessions follow the same rule as jobs

**Status:** replaced by [0051](0051-choose-the-permission-mode.md), 25 December 2026

## Decision

In a normal session, an agent may do the same as in a job: work freely inside its workspace, and ask for everything else. See [decision 0012](0012-workspace-permissions.md).

## Why

One rule is easy to remember and easy to test.

## Other options

- Ask for more in a normal session: safer on paper, but people stop reading many small questions.

## What follows

- The user can answer at once, so a normal session waits less often.
