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

Today devices reach the server through a private network. The [relay plan](plans/open-relay.md) describes how they will reach it over the internet. Session text and commands stay locked as they pass through the server. See [Security](security.md).

## Parts

| Part | Runs on | What it does |
| --- | --- | --- |
| **Daemon** | VPS and Mac | Starts agents, creates workspaces, keeps the schedule, and saves everything that happens on its machine |
| **Server** | VPS | Passes locked messages between devices and daemons, and keeps locked copies of sessions |
| **Command-line tool** | Mac and VPS | Starts, shows and schedules work. It is the only way to use Essorun until the apps exist |
| **Desktop app** | Mac | The same, with windows |
| **Phone app** | Android | The same, on your phone, with notifications |
| **Shared core** | Inside all of the above | Encryption, signatures and the message format, written once |

The server and the daemon are two separate programs under two separate system users. The daemon runs as the user who is signed in to the agents, and the server has a system user of its own ([decision 0030](decisions/0030-daemon-runs-as-the-user.md)). If the server stops, agents and jobs continue.

## Where data is kept

The daemon keeps the main copy of its session history on its own machine, in a private folder that agents cannot read, except with [Full access](security.md#full-access) and in [terminals](security.md#terminals). The server keeps a locked copy, so you can still read a session when that machine is off. Both use SQLite. The daemon keeps [attached files](command-line.md#where-everything-is) in a separate folder so the agent can read them.

One project can have a folder on several machines. Each session gets its own workspace, which is a separate Git worktree, unless the user [turns this off](decisions/0057-new-worktree-checkbox.md):

```
Project my-app
├── on the Mac:  original folder, workspace A
└── on the VPS:  original folder, workspace B, workspace C
```

## Watching a machine

A device opens a private socket connection with `Watch`. The first status, project, session and job rows form the snapshot. The daemon sends `snapshot-done` at the end of those rows. Each row has its own line, so the snapshot can be longer than the 16 MB limit for one line. The daemon keeps marks of committed changes from before it reads the snapshot. It reads marked rows again for the device and sends a deletion when a row is gone. A device opens a new connection and reads a new snapshot when its stream ends.

The daemon groups row changes at most four times a second. Changes to the number of working or open agents and new daemon warnings wake the stream right away. While devices watch, one check for all of them looks at the disk, clock and agents every minute. A recent successful agent check can be reused for another minute. Counts of changed files use a separate index inside the workspace fence. The daemon counts one workspace at a time and only while a device watches.

## Starting a session

```
essorun start --project my-app --agent codex "Fix the login bug"
```

1. On this machine the tool uses the daemon's private socket. A device using the server signs and locks the command and says how long it counts, up to 10 minutes.
2. The daemon checks a remote command and saves its ID before doing the work. For a new worktree it creates a workspace from the newest version of the main branch ([decision 0021](decisions/0021-newest-main-branch.md)).
3. In a new worktree it copies the ignored files that the project needs, such as `.env`, and runs the project's setup command, such as `npm install`, [in a sandbox](decisions/0019-commands-in-a-sandbox.md). The user sets both [on the machine](decisions/0018-project-settings-on-the-machine.md), not in the project. When it works in the project's folder, the daemon skips these steps.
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

The commit holds what the agent changed and what you changed by hand while the agent worked or after the run stopped. Files that the setup or the check made stay in the workspace. So a check can pass because of a file that is not in the commit.

## When something goes wrong

| Situation | What Essorun does |
| --- | --- |
| The server stops | Agents and jobs continue. Your devices see the news when it is back |
| The daemon or its machine restarts | A job that may have reached the agent continues the same conversation. If that is impossible, it is marked "interrupted" and waits for you. A job that never reached the agent starts again if it is only a few minutes late, and is skipped otherwise |
| The same happens in a normal session | An ordinary message that was waiting to be sent goes on as before. If a message may already have reached the agent, the session is marked "interrupted" and that message is never sent again by itself. A queue with waiting messages pauses until Continue. The history and workspace stay |
| Essorun ends during a job's check | The check runs again. Before that, Essorun puts the agent's work back, as far as it can, and moves what is different to a folder outside of the workspace ([decision 0086](decisions/0086-put-the-work-back-after-a-cut-off-check.md)) |
| The machine was off at the job's time | The job is skipped until its next time, and you are told. A job that runs only once stays visible, so you can run it now |
| The check fails | The agent gets the error and tries again. After the last try the job is marked failed, and its work stays on its branch |
| The connection drops | The daemon continues the work it accepted. After reconnecting it also looks at commands that had just arrived, if they still count, and sends the answers and the missing history entries in order. If a device got no answer, it may need to check the session or job to see what happened |
| The agent needs permission | The job waits for you without a time limit. Later runs of the same job are skipped, and you are told |
| The disk is almost full | You are warned, and no new jobs start |

The most important rule: when it is not certain that an agent already started, Essorun checks first and never simply starts it again.

## Limits

You can change these. The time in which an agent waits for you does not count ([decision 0027](decisions/0027-waiting-is-not-working.md)).

| Limit | Starting value |
| --- | --- |
| Agents working at the same time on one machine | 3, the others wait |
| Open agents on one machine, also those that wait for you | 6, from the [measured memory](results/step-1-proof.md#memory) |
| Longest time for one job | 3 hours, then it is stopped and its work is kept |
| Tries when a check fails | 3 |
