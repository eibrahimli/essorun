# 0085: Messages can wait in a queue

**Status:** accepted, 28 December 2026

## Decision

The user can press Cmd+Return while an agent works. The message waits and goes to the agent when the work is done.

The user can edit or remove a waiting message before it is sent. Editing takes it out of the queue and puts it back into the message box. Sending it again adds it at the end of the queue.

On 29 December 2026 the maintainer decided that after a stop, a new message goes to the agent alone. The queue waits until the user presses Continue.

## Why

The user can write a follow-up while the agent is busy and change their mind before it goes to the agent. When the user stops the agent because something went wrong, they can look at what happened before sending what was waiting.

## Other options

- Returning Busy for every new message would leave the user to remember and send the follow-up later.
- The queue could go on by itself after the new message ended well. The user would lose the chance to look at what happened before the messages go out.

## What follows

- The device asks to queue the message. The daemon saves it before it answers. The daemon sends queued messages in order, one per turn, after a good end and without a connected device. The history shows the user message when the daemon takes it for sending.
- A stop, failure or abnormal end pauses the queue. A restart pauses queues with waiting messages and keeps interrupted runs paused. Starting new work clears the pause on an empty queue unless its run is interrupted. Messages already waiting in a paused queue need Continue.
- If the daemon knows a message never left, it goes back to its place and keeps its history entry. After a restart a message that may have left is never sent again.
- Cancel at rest removes the waiting messages for good. For cancelled queued messages that never entered the history, Essorun removes the stored text and unused files after a day. Their message IDs stay used. A second Cancel leaves the queue in place while the stop is being saved and for two seconds after it is saved.
- A queued message waits for open questions. If a late answer needs a retry, Essorun's retry goes first. A job's queue waits for the entire run. Continue can resume an interrupted run and unpause its queue. After the run ends, queued messages are a conversation under [decision 0060](0060-only-continue-goes-on.md). A failed run pauses the queue again.
- A device can see the queue and take a waiting message and its files back, including a message that the daemon put back because it never left. It uses a new message ID to send the edited message. Another device can see that the queue changed.
- [Decision 0048](0048-show-what-was-not-sent.md) covers messages that have yet to reach the machine. Here the user asked the machine to send a saved message later. [Decision 0043](0043-no-work-for-a-sleeping-machine.md) still applies. The machine must be reachable to accept the message.
