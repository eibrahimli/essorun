# The command-line tool

Until the apps exist, `essorun` is the way to use Essorun. This page shows the normal way through it. `essorun help` and `essorun <command> --help` list everything.

## Set it up

You need Git, [Rust](https://rustup.rs) 1.99 or newer, and at least one of the agents below. You need Node.js 22 or newer to install the connectors. Gemini CLI also needs Node.js. On Linux, install `bubblewrap`, and install `socat` if you use Claude Code.

```
cargo build --release -p essorun-cli -p essorun-daemon
install -m 755 target/release/essorun target/release/essorun-daemon ~/.local/bin/
essorun daemon install
essorun status
```

The first build takes about 20 minutes on a small server. Later ones are much faster.

`essorun daemon install` does two things, and needs no `sudo`:

1. It installs [the connectors](results/step-1-proof.md) for the agents with `npm`, into the folder of Essorun. `essorun connectors install` does only this.
2. It starts the daemon in the background, now and after every start of the machine.

On Linux, services of a user end with the last login, unless the system may keep them. `daemon install` asks for that too. When the system says no, it prints the one `sudo` command that you need.

To update, build again, copy both programs again, and run `essorun daemon install` again. It refuses while an agent is open.

If your saved server address has no keys yet, finish or forget a saved `add`, `remove` or `new-words` before you update to this version: run the same command again, or `essorun forget-pending`. After the update it cannot be finished any more, only forgotten. [What to check before you forget one](#replace-the-words-or-get-back-in).

`essorun status` checks for the programs and their sandboxes. If an agent needs you to sign in, you may see that when a session starts.

**Ubuntu 24.04:** the system blocks sandboxes until bubblewrap gets a profile. Then `essorun status` says "this system does not let it work". See the [Claude Code page](https://code.claude.com/docs/en/sandbox-troubleshooting).

### Install and sign in to an agent

Install the agent's own command-line program on the machine that runs the daemon. Make sure the daemon can find the program on its `PATH`. Sign in as the same user who runs the daemon.

| Agent | Program and minimum version | Sign-in | Guide |
| --- | --- | --- | --- |
| Codex | `codex` 0.179.0. Install the Essorun connector too | Run `codex login`. The connector uses the saved login | [Install](https://learn.chatgpt.com/docs/codex/cli), [sign in](https://learn.chatgpt.com/docs/auth) |
| Claude Code | `claude` 2.1.327. Install the Essorun connector too | Sign in when Claude Code first opens. The connector uses the saved login | [Install and sign in](https://code.claude.com/docs/en/quickstart) |
| OpenCode | `opencode` 2.6.7. Essorun uses its built-in connection | A free model worked without signing in. For all others, [sign in once more for Essorun](#sign-in-to-opencode) | [Install](https://opencode.ai/docs/) |
| Antigravity CLI | `agy` 1.6.4. Essorun uses its built-in connection | Sign in to Antigravity CLI. Essorun needs its two saved login files. A login saved only in the system keyring is unavailable to the daemon | [Install](https://antigravity.google/docs/getting-started/?app=antigravity&tab=cli), [sign in](https://antigravity.google/docs/install/) |
| Gemini CLI | `gemini` 0.74.1. Essorun uses its built-in connection | Essorun looks for saved Google sign-in or Gemini API key settings. These have yet to be checked with a real model | [Install](https://geminicli.com/docs/get-started/installation/), [sign in](https://geminicli.com/docs/get-started/authentication/) |

#### Sign in to OpenCode

OpenCode keeps its logins and all conversations in one database, so Essorun [uses one of its own](decisions/0087-opencode-own-sign-in.md). Run this once on the machine of the daemon, and choose your provider:

```
E="$HOME/.local/share/essorun/private/agents/fenced/opencode"
mkdir -p -m 700 "$E"
XDG_DATA_HOME="$E/data" XDG_CONFIG_HOME="$E/config" XDG_STATE_HOME="$E/state" XDG_CACHE_HOME="$E/cache" opencode auth login --standalone
```

On a Mac, the first line is `E="$HOME/Library/Application Support/Essorun/private/agents/fenced/opencode"`. With `auth list` in the place of `auth login` you see what is signed in. If the first try says "No authentication integrations are available", run the command again: OpenCode first has to load its list of providers.

## Connect this machine to a server

Run `essorun pair` on the machine that runs the daemon. Paste the full line
when asked. Get it with `essorun-server address` on the server.
If the machine uses a different host or port, give it to the address
command. It takes a name such as `relay.example:7443`, an IPv4 address or
a bracketed IPv6 address such as `[fd00::1]:7443`. For a link-local IPv6
address, you can give a numeric interface ID, as in `[fe80::1%2]:7443`.

Paste the address and keys on one line. The prompt clears queued input before
restoring terminal echo. You can also pass `--server '<full server line>'`
to `pair` or `setup`. With that option the line can appear in command history
and process listings.

Enter its one-time code on an already connected device, and choose to add a
machine. Compare the six words before the device adds it. Compare the six
words shown after it is added, then type `yes` on this machine if they match.
Only then does this machine accept commands from the devices on the list. If the
connection breaks after your `yes`, you can say it again. The code counts for 10
minutes.

Your devices show the machine with its host name. To choose another name, add
`--name "Office Mac"`. The name is locked, so the server cannot read it.

`essorun status` shows the server, whether the daemon is connected, and how
many entries, session states and deletions still need to reach it. It also tells
you when the daemon ended in the middle of a remote command. Then look at the
session or the job before you send the command again. After you have seen this
once, the next start of the daemon forgets it.

`essorun unpair` forgets the pairing on this machine only. The machine stays in
the list of your devices until a computer removes it there.

If you run `essorun pair` again, it shows the current server and asks whether
to replace the pairing. The old pairing stays in its device list until a
computer removes it.
Before either command drops deletions that are still waiting to reach the
server, Essorun shows their count and asks you to agree. Those session copies
may stay on the old server. To delete them after removing the machine, run
`essorun forget-copies <machine>` on a connected computer. Essorun shows the
number of copies and asks you to agree before deleting them.

## Use another machine

First [set up the server and your first computer](server.md#first-setup).
The computer keeps its keys in Essorun's private folder. On a Mac, it uses
the Keychain to open that file. macOS may ask you to allow access.

Run `essorun machines` to see the machine names. Choose one with `--machine`.
If two machines have the same name, use the ID shown in the list.

```text
essorun --machine "Build machine" list
essorun --machine "Build machine" open <session>
essorun --machine "Build machine" start --project <name> --agent codex "Check the tests"
```

`list` and `open` read the copies on the server. If the machine is offline,
Essorun shows the last known state and when it changed. Keep `open` running
to see more entries as they reach the server. Essorun reports gaps and
changes to history it has already seen.
If the connection to the server is lost, `open` drops any message or answer you send and tells you it was not sent.
After a machine leaves the device list, its remaining copies appear under
“Former machines with copies” in `essorun machines`. Use the old ID or name
with `list` and `open` to read them, including after getting back in with
recovery words. If a new pairing uses the same name, use the old ID.

Use `--file` on a remote `start` or `say` as you would on this machine.
If the server cannot be reached or its session list does not answer, `say`
can still save a text message when given the full session ID. A shortened ID
or a message with files needs the server's session list.
Essorun keeps the text and files of a saved request in its private folder.
If it gives you a saved ID, use `essorun --machine <name> retry-saved <id>`
to send that same request. Check the session or job first if Essorun says
it is not known whether the request arrived. Essorun never retries a remote
command on its own. After a few seconds without an answer, the command shows
the saved ID if it has one. Press Ctrl+C to stop waiting and see whether the
command may have arrived. Add and remove project folders on the machine that owns them.

Run `essorun --machine <name> retry-saved` to list saved requests, or add
`<id> --forget` to review and forget one. Forgetting removes the saved text
from this computer. The machine may already have acted on the request.
Use `essorun retry-saved --old` for previous pairings and removed machines.
Add `--forget` to review and remove that old text.

### Add a machine or computer

1. On the machine that runs the daemon, run
   `essorun pair`. To add a computer instead, run `essorun setup --join` on
   that computer. Paste the full server line when asked.
2. On a connected computer, run `essorun add machine <code>` or
   `essorun add computer <code>` with the code shown on the other screen.
   This opens the slot for the new machine or computer. Keep both terminals open.
3. Check the name and compare the six words on both screens. If they match,
   type `yes` on the computer that is adding it.
4. Compare the next six words on both screens. If they match, type `yes`
   on the machine or computer you just added. If they differ, remove that
   entry from the list and start again with a new code.

`essorun machines` and `essorun devices` show who is there and who added
them. New entries come first. Online means the server reported a connection
when you asked. The list also shows which members have confirmed its latest
version.

`essorun remove <name>` shows the devices and machines the member helped add.
Review those entries too. Use the ID from the list if two names match. After
removal, the tool shows the machines that still need to confirm the new list.

### Replace the words or get back in

Run `essorun new-words` to replace the recovery words. Save the new words and
answer three checks. Wait for the tool to say the new words are in use.

To get back in with your words, run `sudo essorun-server --folder <path> new-start` on the server and run
`essorun setup --with-words` on your computer. Paste the full server line.
Paste the start code when prompted. Enter the old words, save and check the new words, and compare the six words
before approving at the server. If you have the computer with the latest
saved list, you can use `--new-start` in place of `--with-words`.
After a new start, [pair your other devices and machines again](#add-a-machine-or-computer).

If setup ends while the server is deciding, run the same command again.
It checks the saved proposal. If it still needs to send the proposal, the
tool asks for your agreement and for the start code again.

Run `essorun forget-pending` when a saved setup, pairing or list change
cannot finish. Check the signed list on a connected computer before
repeating the change. If you were changing the recovery words, keep both
sets until you know which ones count. If the server saved a first setup,
keep the words from that setup even if you forget the local proposal.

Run `essorun setup` and paste the new line to change or update a saved
server address. If the server shows your signed
list, confirm the new address to keep the computer's pairing.
For a different server, the computer keeps its old keys until you finish
setup there or pair with `--join`.

## Move to a new server line

Run `essorun move` where the machine is paired. Paste the full line from the
administrator's terminal. You can also give it as `essorun move '<line>'`.
The prompt keeps the line out of shell history. Check the old and new addresses
and type `yes`.

The machine checks the server key and the signed device list before saving
the line. A successful move keeps the pairing, history and waiting copies.
If the list is different or the machine was removed, pair it again.
If the server does not know the machine, there are two causes. After a new
start on that server, pair the machine again. The other cause is a backup from
before the machine was paired.
If the server has an older list or came back from such a backup, run
`sudo essorun-server --folder <path> new-start` on the server and
`essorun setup --new-start` on the computer with the latest list. Then
[pair your other devices and machines again](#add-a-machine-or-computer).
This command also works for an old saved address that had no keys.

If a computer profile is saved in the same Essorun folder, `move` checks and
updates it too. If only one update works, the command says which one. Run
`essorun move` again with the same line to finish the other update.

## Add a project

```
essorun project add ~/code/my-app --copy .env --setup "npm install" --check "npm test"
```

- `--copy` names ignored files that every workspace needs.
- `--setup` prepares a new workspace. It may use the internet, and can write only in the workspace and in a package cache.
- `--check` tests the result of a job. It has no internet.

These settings stay on this machine and are [never read from the project](decisions/0018-project-settings-on-the-machine.md).

Git submodule folders stay empty in a new workspace. The setup command cannot fill them with `git submodule update`.

## Change a project

```
essorun project change my-app --setup "pnpm install"
```

Run this on the machine that owns the project. Give one or more options. The command prints the saved settings. The project keeps its name, folder, sessions and jobs.

- Use `--copy FILE` once for each file in the new list. It replaces the whole list. Use `--no-copy` to clear it.
- Use `--setup COMMAND` or `--check COMMAND` to set a command. Use `--no-setup` or `--no-check` to remove it. New runs of a job that asks for a check finish without a check if the command is gone.
- Use `--main-branch BRANCH` to choose the branch or `--no-main-branch` to find it again, as with `project add`. Both options need the saved project folder and a branch that Git knows. You can edit the copy list, setup or check while the folder is unavailable.

Each session or job run keeps the settings that were saved when it started. That includes a session still waiting for its workspace or running setup. A ready workspace keeps its files and branch. The next session or run uses the new settings.

A run keeps its saved check command across attempts and daemon restarts. [`job retry`](#plan-a-job) saves the project's current check command for that run. A run that publishes uses its saved remote and pull request base. Essorun checks the remote's current Git settings for that run before pushing or opening a pull request. On upgrade, existing sessions and runs take the project settings saved at that time and keep any publishing destination they already saved.

The warning before deletion counts commits that no other local or remote-tracking branch contains. It also counts changed files in the workspace, and says when Essorun [moved files out of it](decisions/0086-put-the-work-back-after-a-cut-off-check.md). For a pushed branch, job removal checks the saved destination against the project's current Git settings. If it cannot verify that the branch is safe to remove, it leaves it on the remote.

## Work with an agent

```
essorun start --project my-app --agent codex "Fix the login bug"
essorun list
essorun open 4f7a
```

- By default, `start` makes a worktree with a branch of its own, starts the agent and sends your message.
- Add `--no-new-worktree` to work in the project's folder on the branch or commit that is open there. Essorun skips the fetch, file copies and setup. The history tells you that the agent works next to your changes and warns if another open session uses the same folder. Jobs always get their own worktree.
- If the agent could write to another project's folder or Git folder inside its workspace, use a new worktree or run `essorun project remove <name>` to forget the other project.
- Claude Code protects the Git folder in its own way. For this it leaves empty folders such as `.git/lfs` and `.git/remotes`, an empty `.git/config.worktree`, and a `.claude` folder in the project. Git works as before.
- `open` shows the conversation and follows it. You can type messages, and answer a question with the number of a choice. Closing it or pressing Ctrl+C does not stop the agent.
- A text with several lines can be pasted into `open`. Press Enter to send it as one message. A few old terminals do not tell programs what is pasted. There it is sent at once, and a slow connection can split it.
- A session can be named by the first letters of its id.
- `essorun agents` lists the models and settings. Choose one with `--set`, for example `--set model=haiku`.
- `--permission` chooses [what the agent may do without asking](#choose-what-an-agent-may-do).

| You want to | Command |
| --- | --- |
| Send another message | `essorun say 4f7a "Add a test too"` |
| Let a message wait while the agent works | `essorun say 4f7a --queue "Add a test too"` |
| See the queue | `essorun queue 4f7a` |
| Take a message back | `essorun queue 4f7a --take-back s3q1tw` |
| Answer question 12 with choice 1 | `essorun answer 4f7a 12 1` |
| Stop what the agent does now | `essorun cancel 4f7a` |
| Send the messages that still wait | `essorun continue 4f7a` |
| Choose what the agent may do | `essorun permission 4f7a ask` |
| Rename a session | `essorun rename 4f7a "Repair login"` |
| Take a session out of the list | `essorun archive 4f7a` |
| Remove a session for good | `essorun delete 4f7a` |

- `open` shows the number of each question, so that you never answer one that you did not read.
- While the agent works, use `say --queue` to save a follow-up. A plain `say` is refused while the agent is busy.
- Sometimes a message could not be sent, for example because the agent did not start. Then it waits, and the conversation says so. It goes to the agent before your next message. `continue` sends it at once, and `cancel` drops it.
- `rename` changes the name shown in Essorun. The Git branch and folder keep their names.
- `delete` removes the conversation and tries to remove the agent's copy. In a separate worktree it also removes the folder and branch, after checking for unmerged work. Use `--anyway` to confirm that loss. For a session in the project's folder, the folder, branch and changes stay in place. [Codex can keep old text](open-questions.md) in unused parts of its database files for a while.

### Choose what an agent may do

Each session and each job has a [permission mode](ui.md#permission-modes). `essorun agents` shows the modes that each agent offers, and the one that counts when you choose none.

| Mode | `--permission` |
| --- | --- |
| Ask for approval | `ask` |
| Accept edits | `accept-edits` |
| Approve for me | `approve-for-me` |
| Full access | `full-access` |

```
essorun start --project my-app --agent codex --permission approve-for-me "Fix the login bug"
essorun permission 4f7a ask
```

- `essorun list` and `essorun open` show the mode of a session.
- A change counts from the next message on. An agent that works now finishes its turn in the old mode. When the agent is at rest, Essorun closes it, and your next message opens it again in the new mode. The conversation goes on.
- **Full access** is what some agents call YOLO. The agent never asks, and nothing keeps it inside its workspace. [Read first what this means](security.md#full-access). An open lock stands next to it in the lists.
- On one of your computers, Full access starts only from a computer and never from a phone.

### Messages that wait in a queue

Essorun refuses a new queued message when 50 are already waiting. The daemon sends one at a time after a good turn. If the agent is already at rest and the queue is open, it sends the message right away. The history shows each queued message when the daemon first takes it for sending. A message that comes back into the queue stays visible in the history.

A stop, failure, or abnormal end pauses the queue. The queue also pauses if a turn ends with a permission request that could not be saved. A restart pauses queues with waiting messages and keeps interrupted runs paused. A plain `say`, a late Yes, or a job retry clears an empty pause when it starts new work, unless the run is interrupted. A queued `say` at rest still waits if the queue is paused.

Use `continue` to unpause a queue with waiting messages. For a stopped job, Continue goes on with the run. Queued messages wait until the entire run finishes, including checks and publishing. After a run fails, Continue sends the queue as a conversation. Use `job retry` to repeat the run.

`cancel` at rest removes the queued messages for good and names their beginnings in the history. A second `cancel` leaves the queue in place while the stop is being saved and for two seconds after it is saved. Use `queue --take-back` to get a single waiting message back before removing the queue.

`queue --take-back` prints the text and the names of its files. Send it again with `say --queue` to place it at the end. Use `--file` to attach the files again. Both forms of `queue` accept `--json`. On another computer, use `--machine`. If a take-back reply is lost, `retry-saved` with its saved ID can recover the text and file list for one day.

### Answer after the agent has finished

If the agent finishes its turn with a question open, the session still shows **Needs you**. You can answer hours later, even after Essorun restarts. The agent's program closes while you wait.

- You can answer on another computer with `--machine`. If the result is uncertain, use the saved ID with `retry-saved`. The session history shows the recorded choice.
- If you allow it, Essorun asks the agent to try the work again if it still needs to. If the agent asks for the same permission during that reply, Essorun gives your answer once. The history shows the message and the automatic answer. If Essorun restarts after saving the retry message, any questions in that reply go to you.
- If you refuse it, Essorun saves the answer. When several questions wait, you can answer them in any order. After the last answer, Essorun sends a retry if you allowed anything, then the open queue can go on.
- A plain `say` closes the questions as unanswered and goes to the agent. A queued message waits. `cancel` also closes them. `continue` leaves them open and asks you to answer. Archiving hides the session and keeps its questions. Deleting the session removes them with the history.

### Attach pictures and files

```
essorun start --project my-app --agent codex --file screenshot.png "Fix the login bug"
essorun say 4f7a --file notes.txt --file example.json "Use these examples"
```

Use `--file` once for each attachment. From an open conversation, run `essorun say` in another terminal. Jobs take text only.

A message can carry up to 10 files and 20 MB in total. PNG, JPEG, WebP and GIF pictures can have up to 3.5 MB each, 14 MB together and 2000 pixels on the longer side. The command-line tool checks every file before uploading and leaves resizing to you. If you use `--repeat`, give the same files in the same order.

The history shows each attachment's name, kind and size. Essorun keeps files sent to the agent until you delete the session. When Cancel drops a queued message that never entered the history, Essorun removes its stored text and any unused files after a day. An agent that accepts pictures gets them directly. For other attachments, the agent gets a link to a read-only file outside the workspace.

## Plan a job

A job is a message that Essorun sends to an agent at the times that you choose. Each run gets a session, a workspace and a branch of its own.

```
essorun schedule --project my-app --agent codex --days mon-fri --time 07:15 --name nightly --check --pull-request "Run the tests and fix errors"
essorun jobs
essorun runs nightly
```

- **When:** `--daily --time 02:30`, `--days mon-fri --time 07:15`, `--once 2026-12-24 --time 07:15` or `--every 6h`. `--zone Europe/Berlin` chooses a time zone. Without it, the one of this machine counts.
- **What happens with the work:** Essorun commits what the agent changed on the branch of the run. Files that the setup or the check made stay in the workspace. With `--pull-request` Essorun also pushes the branch and opens a pull request. [Read first what this can publish](security.md#jobs-that-make-a-pull-request).
- **`--pull-request`** needs [GitHub's program `gh`](https://cli.github.com), signed in on this machine with `gh auth login`. Essorun looks at this when you add the job. The run starts from the main branch of the remote, so commits that only this machine has are never in it. When the remote does not answer, it starts from the last version that Git has from there. It does not work when you fetch from one project and push to another one, such as your own copy, or to several at once. When you change the remote while a run works, nothing is pushed.
- **`--check`** runs the check command of the project when the agent is done. It runs in the workspace, so it can pass because of a file that is not in the commit. When it fails, the agent tries to repair its work. After three failed checks the run has failed, and its work is still committed.
- When the agent changed nothing, there is no check, no commit and no pull request.
- **`--permission`** chooses [what the agent may do without asking](#choose-what-an-agent-may-do). Essorun warns before it saves a job with Full access, because the job runs while nobody is watching. In a terminal it asks you. Scripts and `--json` need `--anyway`. A run keeps the mode that the job had when the run started.
- The agent can ask you something, as in every session. Then the run waits for your answer.
- A run with a late question waits before it checks, commits or opens a pull request. After a late Yes, the agent goes on in the same run. If all the late answers are No, the run takes its next step. A plain `say` or `cancel` stops the run until you use `continue`. A queued message waits for the whole run.

| You want to | Command |
| --- | --- |
| Start a run now | `essorun job run nightly` |
| Start no new runs for a while | `essorun job pause nightly` |
| Go on with it | `essorun job resume nightly` |
| Choose what its next runs may do | `essorun job change nightly --permission ask` |
| Retry the newest run, for example after all checks failed or when `gh` was not signed in | `essorun job retry nightly` |
| Retry another run, also when its job is removed | `essorun job retry 4f7a` |
| Stop a run that works | `essorun cancel 4f7a` |
| Let a stopped or interrupted run go on | `essorun continue 4f7a` |
| Remove the job and stop its active run | `essorun job remove nightly` |
| Also delete its sessions, workspaces and branches here | `essorun job remove nightly --delete-here` |
| Also delete its unchanged branches that Essorun pushed | `essorun job remove nightly --delete-on-github` |

Removal keeps the work by default. In a terminal, Essorun asks about each available deletion choice. Scripts and `--json` use the flags. You can use both flags together. Essorun warns about work that may be lost and pull requests that would close. If a new warning comes up after you confirm, Essorun asks again. Use `--anyway` to skip the questions and use your flags. If removal fails after pausing the job, repeat the same command once the problem is fixed.

Essorun also tries to finish a session deletion that began earlier. Without `--delete-here`, the job is removed even when that fails. The answer then names the session and its folder, and Essorun tries again the next time it starts. With `--delete-here`, the job stays, paused.

Essorun reports branches that may still be on GitHub when it cannot verify them for deletion. It shows the saved pull request address too.

A run and its session have the same id. `essorun runs` and `essorun list` show its first letters.

**After you stop a run, or when it could not go on, it waits for you.** You can talk to the agent in the run's workspace. The agent's changes to files stay there and go into the commit when you let the run go on. Only `continue` lets the run go on to its end. When a message of yours still waits, `continue` sends this message first, and the run goes on when you continue once more. While a run works, such a message waits until the run is over, so the answer to it is never published.

Once `cancel` answers, you can change files by hand. Those edits go into the commit when the run goes on. If the work was already committed, the history says so, and later edits stay in the workspace. You can also commit by hand in the workspace of the run. Finish every merge or rebase there before the run goes on. Do not take commits back or change them (`git reset`, `git commit --amend`) until the run is over, because Essorun can then no longer tell for every file what is work.

`job retry` saves the project's current check command when the retry starts. If all three checks failed and Essorun saved a commit, retry runs one check on that commit. The agent stays closed. If the check fails, the history shows its output and you can retry again. If it passes, the run finishes as checked. If the command was removed, the run finishes without a check. In either finished case, Essorun publishes the saved commit when the job asks for a pull request.

The workspace for a repeated check must be on the run's branch at its saved commit, with a matching index. Ignored files such as `node_modules` can stay. Essorun remembers the files left out by setup, checks and `--copy` when the run ends, including copies the agent changed. You can retry with those files as they were saved. If something differs, retry names what to restore. Save any later work elsewhere first. If retry finds a Git project inside the workspace, move it elsewhere or ignore it in Git.

Leave the workspace alone while the check runs. Files the check writes stay in the workspace. A completed check or one you stop updates the saved record. If the daemon stops during the check, the old record stays and a new retry can ask you to restore files.

A run from an older daemon, or one whose file record could not be saved, needs a workspace that matches the saved commit.

After a failed commit, a job that asks for a check runs the current command before committing. If the command is missing, the work is committed without a check. If the run already failed for another reason, such as the agent running out of time, the retry repeats the commit and keeps that failure. If Essorun finds the commit already saved, it uses the saved check result for that commit.

A retry of a push or pull request uses the saved commit and its check result. When you stopped a run during the push, the branch or the pull request may already be there. `job retry` looks for both and never makes a second one.

Essorun pushes only the commit that it made itself. When you committed something by hand in the workspace of the run, push the branch yourself, and then use `job retry`.

A run is skipped when the one before still works or waits for an answer to a question, when it would start more than 10 minutes late, or when the disk is almost full. A stopped or interrupted run lets later runs start. `essorun runs` says why a run was skipped.

A run never starts twice. When the machine or the daemon stops in the middle, Essorun looks at what is already done before it goes on.

## What the states mean

| State | Meaning |
| --- | --- |
| Preparing | Essorun is getting the session ready |
| Waiting | Other agents use all places. It starts by itself |
| Working | The agent works |
| Needs you | The agent asked something |
| Ready | The agent is done. You can send another message |
| Interrupted | The machine or the agent stopped in the middle. Your message is [never sent again by itself](architecture.md#when-something-goes-wrong), so look at what was done first. The run of a job goes on with `essorun continue` |
| Failed | It did not work. The history says why |

## Get the work

The agent normally leaves its work as changed files. `essorun where` gives you the folder, whether the session uses its own worktree or the project's folder. You can commit there yourself:

```
cd "$(essorun where 4f7a)"
git diff
git add -A && git commit -m "fix: repair the login"
```

For a separate worktree, you can then merge or push its branch. `essorun open` shows the branch name.

To work with a submodule in an Essorun worktree, run `git update-index --no-skip-worktree -- <path>` there. Essorun never commits what you or an agent change inside a submodule.

## Where everything is

| Folder | Content |
| --- | --- |
| `~/.local/share/essorun` on Linux, `~/Library/Application Support/Essorun` on the Mac | Everything of Essorun |
| `private` in it | The database and the line to the daemon. Agents cannot read this folder |
| `workspaces` in it | One folder for each session that uses a separate worktree |
| `attachments` in it | Files sent with messages |
| `set-aside` in it | What Essorun moved out of a workspace [after a cut-off check](decisions/0086-put-the-work-back-after-a-cut-off-check.md). It is deleted together with the session |

`essorun daemon uninstall` stops the daemon and keeps all of this.
