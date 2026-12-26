# Product

Essorun runs coding agents on machines you own and lets you control them from anywhere. A coding agent is a program that writes and changes code when you describe what you want.

It is for people whose agents should keep working when their own computer is closed: overnight, on a schedule, or while they are away.

## What it must do

| Need | What it means |
| --- | --- |
| Choose where work runs | You pick the machine, project, agent, model, reasoning and [permission mode](ui.md#permission-modes) for each session. Your own computer and a server can both run agents |
| Continue anywhere | You see running and earlier sessions on every device. You can continue, archive or delete them |
| Keep work apart | Each session has its own copy of the project, and your original folder stays as it is. On the Mac, you can [turn this off](decisions/0057-new-worktree-checkbox.md) for a session |
| Run on a schedule | Work starts by itself at the times you choose, and you can see its history, result and changes |
| Ask at the right moment | You are told when work is finished, has failed, or needs an answer or permission |
| Show real choices | The models and settings come from the installed agent, not from a fixed list |
| Keep logins local | Agent logins stay on the machine that runs the agent |
| Stay private | The server that connects your devices cannot read your text or code |
| Stay light | Essorun is fast and uses little memory, also on a small server |

## First version

| Where | What |
| --- | --- |
| Linux VPS | Server and daemon |
| Mac | Daemon, command-line tool and desktop app |
| Android | Phone app |

The agents are listed in the [README](../README.md#supported-agents). The order of work is in [decision 0059](decisions/0059-start-the-mac-app-now.md).

**Later:** an iPhone app, moving a running session to another machine, and notifications that show the real text.

**Perhaps one day:** a web app, and a hosted service for people without their own server.

## Words we use

| Word | Meaning |
| --- | --- |
| Machine | A computer that runs agents, such as your Mac or a VPS |
| VPS | A rented computer in a data centre that is always on |
| Daemon | The Essorun program that runs in the background on each machine and starts the agents |
| Server | The Essorun program that passes locked messages between your devices and machines. It runs on your VPS, but it is not the VPS itself |
| Project | The code you want to work on, for example `my-app` |
| Workspace | A separate working copy of a project on one machine |
| Agent | The coding agent that does the work |
| Model | The AI model that the agent uses |
| Session | One conversation with an agent, usually in its own workspace |
| Job | Work that starts by itself at the times you choose |
| Run | One time that a job was carried out, with its own history and result |
