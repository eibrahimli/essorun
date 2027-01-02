# Plan: server and daemon

**Status:** approved on 24 December 2026, and started on the same day. The [last section](#progress) shows how far each step is.

The server and the daemon do the real work of Essorun. The apps come later and show this work on a screen. Until then, a small command-line tool called `essorun` is used to run and test everything.

Read the [architecture](../architecture.md) for how the parts work, and [Security](../security.md) for keys and pairing.

## Finished when

From the command line on the Mac, with the work running on the VPS, a user can:

1. **Connect:** pair the Mac with the VPS through the private network.
2. **Work:** start Codex and Claude Code on the same project, each in its own workspace, and chat with them.
3. **Leave:** close the laptop while they work, open it later, and see everything they did.
4. **Schedule:** a job starts at the chosen time, even when the server program is stopped, and commits on its own branch.
5. **Survive a restart:** the VPS restarts in the middle of a job. Nothing runs twice, and the user can see what happened.
6. **Stay private:** the server's database contains no readable text from the chats.

**It has failed if** a job runs twice, an agent changes files outside the folder it was given unless the user chose [YOLO](../security.md#yolo), finished work is lost, or the server can read the user's text.

## Two risks, checked first

1. **Memory.** The daemon needs no Node.js, but the ready-made connectors for Codex and Claude Code do. Step 1 measures how much memory one session uses. If it is too much, Essorun uses the agent's own built-in interface instead, where there is one. The daemon itself should use less than 50 MB while no agent is running.
2. **Staying inside the workspace.** During a job, an agent works freely, but only inside its own workspace. Step 1 tests whether Codex and Claude Code really stay there. If an agent cannot be limited, its jobs ask before they run commands. If the user chooses [YOLO](../security.md#yolo), the agent can work outside its workspace without asking.

## Steps

Each step ends with something you can try.

| Step | What is built | Try it |
| --- | --- | --- |
| **1. Proof** | A tiny program that talks to Codex and Claude Code, checks both risks, and continues a conversation after a restart | Send a message and get an answer in the terminal |
| **2. Daemon** | Projects, workspaces and saved sessions. Runs in the background. Start, list, open, archive and delete | Start a session, close the terminal, come back and continue |
| **3. Jobs** | The schedule, skipped jobs, commit or pull request, optional check | A job starts at a chosen time and commits on its own branch |
| **4. Shared core** | Keys, locking, signatures and the recovery key | A made-up command is refused |
| **5. Server** | First, the daemon learns to send [pictures and files](../decisions/0053-pictures-and-files-in-a-message.md) to an agent, to [rename a session](../decisions/0054-rename-a-session.md), and to work [without a new worktree](../decisions/0057-new-worktree-checkbox.md). Then pairing over the private network, passing messages, locked copies | Control the VPS from the Mac |
| **6. Trouble test** | Restarts, lost connections and repeated messages | Restart the VPS in the middle of a job |
| **7. More agents and permission modes** | OpenCode, Antigravity CLI and Gemini CLI. The [permission modes](../ui.md#permission-modes) of all five agents, for sessions and jobs | The same commands with each agent, in each of its modes |
| **8. Final check** | The six points above, with a real project | The maintainer decides whether it is finished |

## Not in this plan

The Mac and Android apps, phone notifications, [terminals](../decisions/0056-chat-or-terminal.md), moving a running session between machines, a web app and a hosted service.

## Notes for the builder

- The work is done on the Linux VPS, where Essorun mainly runs. Ubuntu is the first Linux version to test.
- Use one Cargo workspace with the shared core, the daemon, the server and the command-line tool.
- Use the ACP Rust library as the client. The connectors need Node.js 22 or newer. Check again what each agent supports before you build ([support table](https://github.com/agentclientprotocol/registry/blob/main/.protocol-matrix/latest.md)).
- Use the installed `git` for worktrees and commits, and the GitHub command-line tool for pull requests.
- systemd on Linux and launchd on the Mac keep the daemon running.
- Keep all database code in one place. Load only the part of a session that is shown, and write many small changes together, so that long sessions stay fast.
- Left to the builder: package names, the encryption library, the message format, the async runtime and the table layout.

## Progress

Each step has its own pull request, and each one builds on the one before it.

| Step | Status |
| --- | --- |
| 1. Proof | Built, and tested on Ubuntu and on the Mac ([results](../results/step-1-proof.md)) |
| 2. Daemon | Built, reviewed, and tried with real agents on Ubuntu. On the Mac only the automatic tests ran. How to use it is on the [page about the command-line tool](../command-line.md) |
| 3. Jobs | Built, reviewed three times, and tried on Ubuntu with real Codex, Claude Code and GitHub. Not tried yet: real agents on a Mac, and many nights in a row |
| 4. Shared core | Built and reviewed ([what it protects](../security.md)). The server and the daemon use it from step 5 on |
| 5. Server | Built in three pull requests. The last one connects the daemon and a computer with the server. The maintainer used a real Mac, a VPS and the server together: they saw the machine and its sessions, and gave work to Claude Code there. Open: `essorun restore`. The [server on the internet](open-relay.md) has its own plan |
| 6. Trouble test | First part built in pull request 49: the daemon, the server and the connection end in the middle of a job, a message, a setup and a check. No job and no message ran twice. A setup or a check that was cut off runs again. No finished work was lost, but after a cut-off check the agent can be asked to change good work. The second part ends the daemon and Git together while Git writes, and before the answer about a push or a pull request arrives ([results](../results/step-6-trouble-test.md)). It found four faults, and they are repaired. Each of these runs now ends with one commit, one branch and one pull request. Open: a restart of the whole machine, a sudden loss of power, and the question about a check in the [open questions](../open-questions.md#workspaces) |
| 7. More agents and permission modes | Built. Linux trials covered four agents with real models and Gemini CLI with a made-up model. Trials on a Mac and with a real Gemini model are still open. See the [results](../results/step-7-agents-and-modes.md) |
| 8. Final check | Not started |
