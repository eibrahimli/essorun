# 0051: The user chooses the permission mode

**Status:** accepted, 25 December 2026. Replaces [0029](0029-normal-sessions-follow-the-job-rule.md)

## Decision

A permission mode says what an agent may do without asking. Essorun offers all permission modes of Codex, Claude Code, OpenCode, Antigravity CLI and Gemini CLI. The user chooses one before a session starts, together with the agent, the model and the reasoning.

This includes YOLO, the mode in which the agent never asks and can change everything that the user can.

## Why

The user has these choices when the agent runs in a terminal, and should not lose them in Essorun. A small question needs other limits than a large task.

## Other options

- One fixed rule for every session, as before: easy to remember and to test, but the user cannot give an agent more or less freedom.

## What follows

- The modes are listed on the [UI page](../ui.md#permission-modes).
- The daemon now fixes the mode and stops an agent that reports a wider one, as the [results of step 1](../results/step-1-proof.md#ways-out-that-were-found-and-closed) say. This has to change before the modes can be used.
- In YOLO there is no wall between the agent and the daemon's keys. This is an exception to [decision 0030](0030-daemon-runs-as-the-user.md), and the [security page](../security.md#yolo) explains it.
- Some agents have no YOLO or no asking mode of their own in the Agent Client Protocol. Essorun has to switch it on in another way.
- Scheduled jobs are in [decision 0052](0052-permission-modes-for-jobs.md).
