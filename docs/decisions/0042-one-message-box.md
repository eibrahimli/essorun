# 0042: A new session starts with one message box

**Status:** accepted, 24 December 2026

## Decision

The user writes the task and sends it. The project, machine, agent and model are small buttons below the text and are already filled in. The user taps one only to change it.

The machine is always the [default machine](0023-first-vps-offered.md). The agent and the model are the ones used last time.

## Why

Most new sessions use the same choices as the last one. The machine is different: it decides whether the work continues while the user's computer is closed, so it must not change by surprise.

## Other options

- Ask step by step: every choice is clear, but it takes five steps each time.
- Fill in the machine from last time too: a long task could end up on a laptop that is about to sleep.

## What follows

- It works the same way on the Mac and on the phone.
- The models still come from the agent on the chosen machine.
- The reasoning and the [permission mode](0051-choose-the-permission-mode.md) are buttons in the same place.
