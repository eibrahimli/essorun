# 0052: Jobs offer every permission mode too

**Status:** accepted, 25 December 2026. Replaces [0012](0012-workspace-permissions.md)

## Decision

The user chooses the permission mode for each job, from the same modes as in a [session](0051-choose-the-permission-mode.md), YOLO too.

The old rule is filled in at the start: the agent works freely inside its own workspace and waits for the user before anything else. A job with YOLO shows a warning when it is saved, and an open lock on its row in the list of jobs.

## Why

Jobs differ. One only writes a report, and another must not stop in the middle of the night. The warning and the lock make sure that nobody uses YOLO without knowing it.

## Other options

- Keep one fixed rule: simple, but the user cannot change it for a single job.
- Offer every mode except YOLO: a job could never damage other projects, but some agents would still stop and wait at night.

## What follows

- A job with YOLO runs again and again while nobody is watching. One mistake can damage other projects or the machine.
- When an agent has to ask, the job still waits without a time limit.
- When the user chose a pull request for a job, pushing that branch and opening that pull request is still allowed.
- Each agent still has to be tested on each system. If it cannot be limited, its jobs ask before they run commands, unless the user chose a freer mode.
