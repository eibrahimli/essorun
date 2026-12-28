# The command-line tool

Until the apps exist, `essorun` is the way to use Essorun. This page shows the normal way through it. `essorun help` and `essorun <command> --help` list everything.

## Set it up

You need Git, [Rust](https://rustup.rs) 1.99 or newer, Node.js 22 or newer, and Codex or Claude Code, already signed in. On Linux you also need `bubblewrap` and `socat`.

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

`essorun status` says what is missing, for example an agent that is not signed in.

**Ubuntu 24.04:** the system blocks sandboxes until bubblewrap gets a profile. Then `essorun status` says "this system does not let it work". The fix is on the [Claude Code page](https://code.claude.com/docs/en/sandbox-troubleshooting) and works for both agents.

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

Give one or more options. The command prints the saved settings. The project keeps its name, folder, sessions and jobs.

- Use `--copy FILE` once for each file in the new list. It replaces the whole list. Use `--no-copy` to clear it.
- Use `--setup COMMAND` or `--check COMMAND` to set a command. Use `--no-setup` or `--no-check` to remove it. New runs of a job that asks for a check finish without a check if the command is gone.
- Use `--main-branch BRANCH` to choose the branch or `--no-main-branch` to find it again, as with `project add`. Both options need the saved project folder and a branch that Git knows. You can edit the copy list, setup or check while the folder is unavailable.

Each session or job run keeps the settings that were saved when it started. That includes a session still waiting for its workspace or running setup. A ready workspace keeps its files and branch. The next session or run uses the new settings.

A run keeps its saved check command across attempts and daemon restarts. [`job retry`](#plan-a-job) saves the project's current check command for that run. A run that publishes uses its saved remote and pull request base. Essorun checks the remote's current Git settings for that run before pushing or opening a pull request. On upgrade, existing sessions and runs take the project settings saved at that time and keep any publishing destination they already saved.

The warning before deletion counts commits that no other local or remote-tracking branch contains. It also counts changed files in the workspace. For a pushed branch, job removal checks the saved destination against the project's current Git settings. If it cannot verify that the branch is safe to remove, it leaves it on the remote.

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

| You want to | Command |
| --- | --- |
| Send another message | `essorun say 4f7a "Add a test too"` |
| Answer question 12 with choice 1 | `essorun answer 4f7a 12 1` |
| Stop what the agent does now | `essorun cancel 4f7a` |
| Send the messages that still wait | `essorun continue 4f7a` |
| Rename a session | `essorun rename 4f7a "Repair login"` |
| Take a session out of the list | `essorun archive 4f7a` |
| Remove a session for good | `essorun delete 4f7a` |

- `open` shows the number of each question, so that you never answer one that you did not read.
- While the agent works, it takes no new message. Wait for its answer, or stop it with `cancel`.
- Sometimes a message could not be sent, for example because the agent did not start. Then it waits, and the conversation says so. It goes to the agent before your next message. `continue` sends it at once, and `cancel` drops it.
- `rename` changes the name shown in Essorun. The Git branch and folder keep their names.
- `delete` removes the conversation and tries to remove the agent's copy. In a separate worktree it also removes the folder and branch, after checking for unmerged work. Use `--anyway` to confirm that loss. For a session in the project's folder, the folder, branch and changes stay in place. [Codex can keep old text](open-questions.md) in unused parts of its database files for a while.

### Answer after the agent has finished

If the agent finishes its turn with a question open, the session still shows **Needs you**. You can answer hours later, even after Essorun restarts. The agent's program closes while you wait.

- If you allow it, Essorun asks the agent to try the work again if it still needs to. If the agent asks for the same permission during that reply, Essorun gives your answer once. The history shows the message and the automatic answer. If Essorun restarts after saving the retry message, any questions in that reply go to you.
- If you refuse it, Essorun saves the answer without starting the agent. When several questions wait, you can answer them in any order. Essorun sends one message after the last answer if you allowed anything.
- A new message closes the questions as unanswered and goes to the agent. `cancel` also closes them. `continue` leaves them open and asks you to answer. Archiving hides the session and keeps its questions. Deleting the session removes them with the history.

### Attach pictures and files

```
essorun start --project my-app --agent codex --file screenshot.png "Fix the login bug"
essorun say 4f7a --file notes.txt --file example.json "Use these examples"
```

Use `--file` once for each attachment. From an open conversation, run `essorun say` in another terminal. Jobs take text only.

A message can carry up to 10 files and 20 MB in total. PNG, JPEG, WebP and GIF pictures can have up to 3.5 MB each, 14 MB together and 2000 pixels on the longer side. The command-line tool checks every file before uploading and leaves resizing to you. If you use `--repeat`, give the same files in the same order.

The history shows each attachment's name, kind and size. Essorun keeps the files until you delete the session. An agent that accepts pictures gets them directly. For other attachments, the agent gets a link to a read-only file outside the workspace.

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
- The agent can ask you something, as in every session. Then the run waits for your answer.
- A run with a late question waits before it checks, commits or opens a pull request. After a late Yes, the agent goes on in the same run. If all the late answers are No, the run takes its next step. A new message or `cancel` stops the run until you use `continue`.

| You want to | Command |
| --- | --- |
| Start a run now | `essorun job run nightly` |
| Start no new runs for a while | `essorun job pause nightly` |
| Go on with it | `essorun job resume nightly` |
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

`essorun daemon uninstall` stops the daemon and keeps all of this.
