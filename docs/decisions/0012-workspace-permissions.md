# 0012: Free inside the workspace, ask outside

**Status:** replaced by [0052](0052-permission-modes-for-jobs.md), 25 December 2026

## Decision

During a scheduled job, the agent may change files and run tests inside its own workspace without asking. Anything riskier, such as pushing code or changing files elsewhere, waits for the user.

## Why

Scheduled work can continue at night, and nothing important happens without permission.

## Other options

- Ask for everything: jobs would stop all the time.
- Allow everything: one mistake could damage other projects or the machine.

## What follows

- A waiting job waits without a time limit.
- When the user chose a pull request for a job, pushing that branch and opening that pull request is already allowed.
- Each agent has to be tested on each system. If it cannot be limited, its jobs ask before they run commands.
