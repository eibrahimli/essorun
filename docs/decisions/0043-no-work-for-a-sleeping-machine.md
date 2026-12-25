# 0043: No new work for a machine that is asleep

**Status:** accepted, 25 December 2026

## Decision

When the chosen machine is asleep or off, a new session cannot be sent to it. The app says so, for example "Mac is asleep", and offers the VPS instead. The text of the user stays in the box.

## Why

Nothing starts later by surprise.

## Other options

- Wait until the machine wakes up: the work could start hours later, and the server or the phone would have to keep the task until then.

## What follows

- This is the same idea as for jobs, which are skipped when their machine is off ([decision 0015](0015-schedule-rules.md)).
