# 0026: A job may start up to 10 minutes late

**Status:** accepted, 24 December 2026

## Decision

"Only a few minutes late" in [decision 0015](0015-schedule-rules.md) means 10 minutes. A job that is later than that is skipped until its next time.

## Why

A restart of the machine or the daemon takes less than 10 minutes.

## Other options

- A shorter time: a slow restart would cancel jobs.
- A longer time: work could start when nobody expects it any more.

## What follows

- The limit counts from the planned time of the job.
