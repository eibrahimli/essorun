# 0092: A finished or failed job leaves "Needs you" when its run is opened

**Status:** accepted, 2 January 2027

## Decision

A finished or failed job leaves "Needs you" when the user opens its run, on any device.

A run that changed nothing, or that was skipped, is not shown under "Needs you".

## Why

The user has seen the result then. Somebody who looked at it on the phone does not want to see it again on the Mac.

## Other options

- A button for each row: one more click for something that the user has just read.
- Each device remembers it for itself: the same result would come back on every device.

## What follows

Only the two sentences of the decision were decided. The builder suggests the rest:

- The daemon remembers which end of a run was seen. When a run ends again, for example after a retry, it is new again.
- Opening means the details of the run or its conversation. Choosing only the job does not count.
- A run that waits for an answer, or that was interrupted, stays until it is answered or goes on.
