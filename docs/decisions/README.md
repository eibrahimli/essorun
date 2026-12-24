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

## Adding a decision

1. Copy [the template](template.md) and give it the next number.
2. Add a row to the table above.
3. Open a pull request, as described in [CONTRIBUTING.md](../../CONTRIBUTING.md).

An accepted decision is not rewritten. When a choice changes, write a new decision and set the status of the old one to "replaced by" with a link.
