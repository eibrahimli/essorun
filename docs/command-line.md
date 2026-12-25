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

`essorun daemon install` starts the daemon in the background, now and after every start of the machine. It does not need `sudo`. On Linux, services of a user end with the last login, unless you allow them to stay once with `sudo loginctl enable-linger "$USER"`.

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

## Work with an agent

```
essorun start --project my-app --agent codex "Fix the login bug"
essorun list
essorun open 4f7a
```

- `start` makes a workspace with a branch of its own, starts the agent and sends your message.
- `open` shows the conversation and follows it. You can type messages, and answer questions with the number of a choice. Closing it or pressing Ctrl+C does not stop the agent.
- A session can be named by the first letters of its id.
- `essorun agents` lists the models and settings. Choose one with `--set`, for example `--set model=haiku`.

| You want to | Command |
| --- | --- |
| Send another message | `essorun say 4f7a "Add a test too"` |
| Answer a question | `essorun answer 4f7a 1` |
| Stop what the agent does now | `essorun cancel 4f7a` |
| Take a session out of the list | `essorun archive 4f7a` |
| Remove a session for good | `essorun delete 4f7a` |

`delete` refuses when the workspace has work that is not merged yet. `--anyway` removes it all the same.

## What the states mean

| State | Meaning |
| --- | --- |
| Preparing | The workspace is being made |
| Waiting | Other agents use all places. It starts by itself |
| Working | The agent works |
| Needs you | The agent asked something |
| Ready | The agent is done. You can send another message |
| Interrupted | The machine or the agent stopped in the middle. Your message is [never sent again by itself](architecture.md#when-something-goes-wrong), so look at what was done first |
| Failed | It did not work. The history says why |

## Get the work

An agent works in a folder of its own, on a branch of its own. Your own folder and branches stay as they are. The agent [cannot commit](results/step-1-proof.md#what-this-costs), so you find its work as changed files in the workspace. It is a normal Git worktree, and you can commit there yourself:

```
cd "$(essorun where 4f7a)"
git diff
git add -A && git commit -m "fix: repair the login"
```

Then merge the branch, or push it. `essorun open` shows its name.

## Where everything is

| Folder | Content |
| --- | --- |
| `~/.local/share/essorun` on Linux, `~/Library/Application Support/Essorun` on the Mac | Everything of Essorun |
| `private` in it | The database and the line to the daemon. Agents cannot read this folder |
| `workspaces` in it | One folder for each session |

`essorun daemon uninstall` stops the daemon and keeps all of this.
