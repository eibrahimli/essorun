# Decisions

One file for each important choice: what was chosen, why, what else was possible, and what follows from it. All of these are accepted.

| Number | Decision | In short |
| --- | --- | --- |
| [0001](0001-mit-licence.md) | MIT licence | The code is open source and free for anyone to use |
| [0002](0002-first-platforms.md) | Linux VPS, Mac and Android first | No web app in the first version, iPhone later |
| [0003](0003-server-and-daemon-first.md) | Server and daemon before the apps | The apps and their design come after |
| [0004](0004-agents-through-acp.md) | One common way to talk to agents | The Agent Client Protocol, with ready-made connectors |
| [0005](0005-rust-server-and-daemon.md) | Rust for the server and daemon | Fast, with low memory use |
| [0006](0006-gpui-desktop-app.md) | GPUI for the desktop app | Rust on the Mac, drawn by the graphics card |
| [0007](0007-native-phone-apps.md) | Native phone apps with a shared core | Android first, iPhone later |
| [0008](0008-private-server.md) | Your own server, on a private network | No public address and no hosted service |
| [0009](0009-daemon-runs-jobs.md) | The daemon keeps the schedule | Jobs start even when the server is off |
| [0010](0010-sqlite.md) | SQLite for storage | One file, no extra program |
| [0011](0011-one-workspace-per-session.md) | Each session has its own workspace | Agents never touch the original folder |
| [0012](0012-workspace-permissions.md) | Free inside the workspace, ask outside | Riskier actions wait for the user |
| [0013](0013-end-to-end-encryption.md) | End-to-end encryption from the start | The server cannot read anything |
| [0014](0014-notifications-without-private-text.md) | Notifications without private text | A short message, and the app shows the rest |
| [0015](0015-schedule-rules.md) | Rules for scheduled jobs | When jobs repeat, and what happens when one is missed |
| [0016](0016-job-results.md) | What happens with a job's result | A commit on its own branch, or a pull request |
| [0017](0017-keep-until-deleted.md) | Sessions stay until you delete them | Archive hides, delete removes for good |
| [0018](0018-project-settings-on-the-machine.md) | Project settings stay on the machine | Commands and copied files are set by the user, never by a file in the project |
| [0019](0019-commands-in-a-sandbox.md) | Setup and check commands run in a sandbox | Code that an agent wrote cannot leave the workspace through a check |
| [0020](0020-projects-need-git.md) | Projects need Git | A folder without Git is refused, with a clear message |
| [0021](0021-newest-main-branch.md) | Fetch before a workspace is made | Start from the newest code, or from the local branch when the network fails |
| [0022](0022-one-branch-per-run.md) | Each run has its own branch | `essorun/<job>/<date-time>` |
| [0023](0023-first-vps-offered.md) | The VPS that was paired first is offered first | Simple, and the user can choose another one |
| [0024](0024-delete-the-agents-copy.md) | Delete also removes the agent's copy | Delete means deleted, or the user is told |
| [0025](0025-clock-changes.md) | Jobs when the clocks change | A daily job runs exactly once on every day |
| [0026](0026-ten-minutes-late.md) | A job may start up to 10 minutes late | Later than that, and the job is skipped |
| [0027](0027-waiting-is-not-working.md) | Waiting for the user is not working | Waiting costs no time and no place, but open agents have a limit too |
| [0028](0028-no-spending-limit-yet.md) | No spending limit for now | Only the longest time limits a job |
| [0029](0029-normal-sessions-follow-the-job-rule.md) | Normal sessions follow the same rule as jobs | Free inside the workspace, ask outside |
| [0030](0030-daemon-runs-as-the-user.md) | The daemon runs as the user, and its keys are hidden from agents | The server has a system user of its own, and agents cannot read the keys |
| [0031](0031-where-the-main-key-is.md) | Where the main key is kept | Keychain on the Mac, a private file on Linux, never on a VPS |
| [0032](0032-encryption-library.md) | Encryption libraries | `crypto_box`, `chacha20poly1305` and `ed25519-dalek` |
| [0033](0033-passwords-in-output.md) | Passwords in an agent's output are not hidden for now | The text is locked anyway |

## Adding a decision

1. Copy [the template](template.md) and give it the next number.
2. Add a row to the table above.
3. Open a pull request, as described in [CONTRIBUTING.md](../../CONTRIBUTING.md).

An accepted decision is not rewritten. When a choice changes, write a new decision and set the status of the old one to "replaced by" with a link.
