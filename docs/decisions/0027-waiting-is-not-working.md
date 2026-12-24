# 0027: Waiting for the user is not working

**Status:** accepted, 24 December 2026

## Decision

While an agent waits for the user, the time does not count towards the longest time for one job, and the agent does not take one of the places for working agents. There is a second limit for all open agents together, because a waiting agent still uses memory.

## Why

A question at night should not end a job or stop the other jobs.

## Other options

- Count the waiting time: a job could be stopped only because the user slept.
- No second limit: many waiting agents could fill the memory.

## What follows

- The second limit comes from the memory measured in step 1 of the [plan](../plans/server-and-daemon.md). The limits are listed in the [architecture](../architecture.md#limits).
