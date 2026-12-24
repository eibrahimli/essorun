# Architecture

```mermaid
flowchart TB
    phone["Android app"] --> server
    mac["Mac app or command-line tool"] --> server
    server["Server on your VPS"]
    server --> vpsDaemon
    server --> macDaemon
    subgraph vps["Your VPS"]
        vpsDaemon["Daemon"] --> vpsAgents["Agents"]
    end
    subgraph computer["Your Mac"]
        macDaemon["Daemon"] --> macAgents["Agents"]
    end
```

On the Mac, the app and the command-line tool can also talk to the Mac's own daemon directly, without the server.

Devices reach the server only through a private network. Everything that passes through the server is locked, so the server cannot read it. See [Security](security.md).

## Parts

| Part | Runs on | What it does |
| --- | --- | --- |
| **Daemon** | VPS and Mac | Starts agents, creates workspaces, keeps the schedule, and saves everything that happens on its machine |
| **Server** | VPS | Passes locked messages between devices and daemons, and keeps locked copies of sessions |
| **Command-line tool** | Mac and VPS | Starts, shows and schedules work. It is the only way to use Essorun until the apps exist |
| **Desktop app** | Mac | The same, with windows |
| **Phone app** | Android | The same, on your phone, with notifications |
| **Shared core** | Inside all of the above | Encryption, signatures and the message format, written once |

The server and the daemon are two separate programs under two separate system users. If the server stops, agents and jobs continue.

## Where data is kept

The daemon keeps the main copy of its sessions on its own machine. The server keeps a locked copy, so you can still read a session when that machine is off. Both use SQLite.

One project can have a folder on several machines. Each session gets its own workspace, which is a separate Git worktree:

```
Project my-app
├── on the Mac:  original folder, workspace A
└── on the VPS:  original folder, workspace B, workspace C
```

## Starting a session

```
essorun start --project my-app --agent codex "Fix the login bug"
```

1. The tool signs and locks the command. The server passes it on.
2. The daemon checks the signature and creates a workspace from the newest version of the main branch.
3. It copies the ignored files that the project needs, such as `.env`, and runs the project's setup command, such as `npm install`.
4. It starts the agent, saves every step, and sends locked copies to the server.
5. When the agent asks something, the session shows "needs you" until you answer.

## Running a job

```
essorun schedule --project my-app --agent codex --days mon-fri --time 07:15 "Run the tests and fix errors"
```

```
planned → preparing workspace → agent working → check (optional) → commit → finished
```

Each step is saved before it starts. A job can also end as failed, skipped or interrupted, or wait for you. The rules for times and missed jobs are in [decision 0015](decisions/0015-schedule-rules.md), and what happens with the result is in [decision 0016](decisions/0016-job-results.md).

## When something goes wrong

| Situation | What Essorun does |
| --- | --- |
| The server stops | Agents and jobs continue. Your devices see the news when it is back |
| The daemon or its machine restarts | A job that may have reached the agent continues the same conversation. If that is impossible, it is marked "interrupted" and waits for you. A job that never reached the agent starts again if it is only a few minutes late, and is skipped otherwise |
| The machine was off at the job's time | The job is skipped until its next time, and you are told. A job that runs only once stays visible, so you can run it now |
| The check fails | The agent gets the error and tries again. After the last try the job is marked failed, and its work stays on its branch |
| The connection drops | Every message has a number. Missing messages are sent again, and repeated ones are ignored |
| The agent needs permission | The job waits for you without a time limit. Later runs of the same job are skipped, and you are told |
| The disk is almost full | You are warned, and no new jobs start |

The most important rule: when it is not certain that an agent already started, Essorun checks first and never simply starts it again.

## Limits

You can change these.

| Limit | Starting value |
| --- | --- |
| Agents working at the same time on one machine | 3, the others wait |
| Longest time for one job | 3 hours, then it is stopped and its work is kept |
| Tries when a check fails | 3 |
