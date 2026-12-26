# 0056: A new session is a chat or a terminal

**Status:** accepted, 26 December 2026

## Decision

In the Mac app, a new session has a switch: **Chat** or **Terminal**. Chat is chosen first and works [as before](0042-one-message-box.md).

With Terminal, the user chooses what runs in it:

- **One of the five agents, in its own terminal.** It works in [its own workspace](0011-one-workspace-per-session.md), like a chat. The user also chooses the model, the reasoning and the [permission mode](0051-choose-the-permission-mode.md), and the agent starts with them.
- **No agent.** This is a plain terminal for the user's own commands. It opens in the project's own folder.

In a chat, the button **Terminal** offers two things:

- **Open a copy**, for example in Codex. The agent's own terminal opens in a new tab with a copy of the conversation. The chat stays as it is, and what the user writes in the copy does not appear in it.
- **Plain terminal.** It opens below the chat, in the same workspace.

A terminal is a tab like any other, so the window can be [split](0055-split-the-window-freely.md) with it.

## Why

Some features of an agent exist only in its own terminal. A plain terminal lets the user test what the agent changed without leaving the app.

Chat comes first, because only there Essorun gets clear messages from the agent. They make the buttons for permissions possible, also on the phone.

A copy keeps two programs from writing into one conversation.

## Other options

- Only the chat: less to build, but the user needs another app for commands.
- The agent's terminal takes the place of the chat, and a button leads back: everything stays in one conversation, but both programs would have to take turns with it.

## What follows

- The daemon has to run terminals. This is built together with the apps ([plan](../plans/server-and-daemon.md#not-in-this-plan)).
- A terminal shows a terminal icon instead of the [three bands](0038-bands-show-the-status.md), because Essorun does not know for sure what happens in it.
- A copy works in the same workspace as its chat. If both change files at the same time, they can get in each other's way.
- Essorun shows only the choices that the agent accepts when its terminal starts. The [open questions](../open-questions.md#apps) list what is known about each agent.
- After the start, the user can change everything in the agent itself. Essorun does not see this, so it does not show the mode next to a terminal.
- The rules of Essorun do not hold in a terminal. The [security page](../security.md#terminals) says what this means.
