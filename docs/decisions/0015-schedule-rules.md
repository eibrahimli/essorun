# 0015: Rules for scheduled jobs

**Status:** accepted, 24 December 2026

## Decision

| Question | Rule |
| --- | --- |
| How often? | Once, every day, on chosen days, or every few hours |
| Which time zone? | The user's home time zone, also when the VPS is somewhere else. It can be changed for each job |
| On which machine? | The user chooses. The VPS is offered first |
| The machine was off? | The job is skipped until its next time, and the user is told |
| Only a few minutes late? | The job still starts, so a short restart does not cancel it |
| A job that runs once was missed? | It stays visible, so the user can run it now |
| The last run is still busy? | The new run is skipped, and the user is told |

## Why

"Run at 07:15" is not enough to know what to do after a restart, on a trip, or when the last run is still busy.

## Other options

- Run every missed job as soon as the machine is back: several jobs could start at once, long after they were useful.

## What follows

- More complex repeats may come later.
- What happens when the clocks change is in [decision 0025](0025-clock-changes.md).
