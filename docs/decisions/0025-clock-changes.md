# 0025: Jobs when the clocks change

**Status:** accepted, 24 December 2026

## Decision

| Case | Rule |
| --- | --- |
| The time does not exist, such as 02:30 in spring | The job runs at the first time after the gap, such as 03:00 |
| The time comes twice, such as 02:30 in autumn | The job runs the first time only |
| Every few hours | Real hours are counted, whatever the clock says |

## Why

A daily job runs exactly once on every day, also on these two days.

## Other options

- Skip the job when its time does not exist: work would be missing without a good reason.

## What follows

- This completes [decision 0015](0015-schedule-rules.md).
