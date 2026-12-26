# 0053: A message can contain pictures and files

**Status:** accepted, 26 December 2026

## Decision

The user can add pictures and files to a message, on the Mac and on the phone. This works in a conversation and when a new session starts.

The **+** button chooses them. On the Mac, the user can also drag them into the message box or paste them with Cmd+V. They appear above the text, and a cross removes one before the message is sent.

The limits follow the agents, so that one message works with all five:

| | Limit |
| --- | --- |
| One message | 10 pictures and files, 20 MB together |
| A picture | PNG, JPEG, WebP or GIF. The app makes a large one smaller by itself: at most 2000 pixels on the longer side and 3.5 MB, and 14 MB for all pictures of the message |
| A file | Any kind |

## Why

A screenshot shows what looks wrong faster than words can describe it, and a file does not have to be copied to the machine first.

The strictest agent decides each limit. This is what they said on 26 December 2026:

| Agent | Its limits |
| --- | --- |
| Claude Code | A picture has [at most 2000 × 2000 pixels](https://code.claude.com/docs/en/errors) and [10 MB](https://platform.claude.com/docs/en/build-with-claude/vision). Everything that is sent at once, with the earlier pictures, has at most 32 MB |
| Codex | Its own pages name no limit. OpenAI allows [512 MB and 1,500 pictures](https://developers.openai.com/api/docs/guides/images-vision) at once |
| OpenCode | [20 MB for each picture or file](https://opencode.ai/docs/attachments/). Pictures are made smaller, to 2000 × 2000 pixels and 5 MB |
| Gemini CLI | It reads files up to 20 MB. For what is sent at once, Google names [20 MB](https://ai.google.dev/gemini-api/docs/image-understanding) on one page and [100 MB](https://ai.google.dev/gemini-api/docs/file-input-methods) on another |
| Antigravity CLI | Its own pages name no limit. The Antigravity app allows [20 MB for each file and 2000 pixels](https://antigravity.google/docs/changelog) |

- A picture becomes about a third larger on its way to the agent. So 3.5 MB stays below 5 MB, and 14 MB stays below 20 MB.
- No agent asks for the number 10. It keeps a message easy to read, and Claude has [stricter rules](https://platform.claude.com/docs/en/build-with-claude/vision) from 21 pictures on.

## Other options

- Only text: nothing to build, but the user has to describe every visual mistake.
- The limits of each agent on its own: more room with some agents, but the same message would fail with another one.

## What follows

- The daemon sends only text to an agent today. It learns this before the server is built ([plan](../plans/server-and-daemon.md#steps)).
- The agent gets a picture directly. For a file it gets the place on the machine and reads the file itself, so the kind of file does not matter. Whether it understands the content depends on the agent.
- The daemon puts files where the agent can read them, but never into the commits of the project.
- When something is too large, the app says so before the message is sent.
- An agent says whether it accepts pictures. When it does not, the app offers only files. On that day, OpenCode, Antigravity CLI and Gemini CLI said yes when they were asked. The connectors of Codex and Claude Code say yes in their source code.
- Pictures and files are locked before they leave the device, like [everything else](../security.md) that is sent to an agent.
- Nothing was sent to a real agent yet. The limits have to be tested with all five.
