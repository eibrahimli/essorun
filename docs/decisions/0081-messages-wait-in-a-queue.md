# 0081: Messages can wait in a queue

**Status:** accepted, 28 December 2026

## Decision

The user can press Cmd+Return while an agent works. The message waits and goes to the agent when the work is done.

The user can edit or remove a waiting message before it is sent. Editing takes it out of the queue and puts it back into the message box. Sending it again adds it at the end of the queue.

## Why

The user can write a follow-up while the agent is busy and change their mind before it goes to the agent.

## Other options

Returning Busy for every new message would leave the user to remember and send the follow-up later.

## What follows

- The device asks to queue the message. The daemon saves it before it answers. The daemon sends queued messages in order, one per turn, after a good end and without a connected device. The history shows the user message when the daemon takes it for sending.
- After a stop, failure, abnormal end or restart, the queue waits for Continue. A plain message can start a conversation while the queue stays paused. Cancel at rest drops the messages that wait.
- A queued message waits for open questions. If a late answer needs a retry, Essorun's retry goes first. A job's queue waits for the entire run. The later messages are a conversation under [decision 0060](0060-only-continue-goes-on.md).
- A device can see the queue and take a message and its files back until it starts sending. It uses a new message ID to send the edited message. Another device can see that the queue changed.
- [Decision 0048](0048-show-what-was-not-sent.md) covers messages that have yet to reach the machine. Here the user asked the machine to send a saved message later. [Decision 0043](0043-no-work-for-a-sleeping-machine.md) still applies. The machine must be reachable to accept the message.
