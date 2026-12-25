# Decisions

One file for each important choice: what was chosen, why, what else was possible, and what follows from it. All of these are accepted, unless the table says that another one replaced them.

| Number | Decision | In short |
| --- | --- | --- |
| [0001](0001-mit-licence.md) | MIT licence | The code is open source and free for anyone to use |
| [0002](0002-first-platforms.md) | Linux VPS, Mac and Android first | No web app in the first version, iPhone later |
| [0003](0003-server-and-daemon-first.md) | Server and daemon before the apps | Replaced by [0034](0034-design-the-apps-now.md) |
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

## The apps

| Number | Decision | In short |
| --- | --- | --- |
| [0034](0034-design-the-apps-now.md) | Design the apps before the server and daemon are finished | The apps are still built after them |
| [0035](0035-phone-for-quick-answers.md) | The phone is made for quick answers | "Needs you" first, and answers on the card |
| [0036](0036-three-places-on-the-phone.md) | Three places at the bottom of the phone | Home, Projects and Jobs |
| [0037](0037-tabs-on-the-mac.md) | Tabs on the Mac | At most two agents side by side |
| [0038](0038-bands-show-the-status.md) | The logo's three bands show the status | One small mark for every session and run |
| [0039](0039-compact-look.md) | A compact, slightly rounded look | IBM Plex, and `#101216` as the dark background |
| [0040](0040-green-and-red-lines.md) | New lines are green, removed lines are red | The only colour that is not a status |
| [0041](0041-allow-means-once.md) | Allow means only this once | More choices are in the conversation |
| [0042](0042-one-message-box.md) | A new session starts with one message box | Default machine, and the agent and model from last time |
| [0043](0043-no-work-for-a-sleeping-machine.md) | No new work for a machine that is asleep | The app offers the VPS instead |
| [0044](0044-one-row-for-each-job.md) | The Jobs page has one row for each job | The next time and the last runs |
| [0045](0045-comment-on-a-line.md) | Comment on a changed line | It goes to the agent as a message, and there is no code editor |
| [0046](0046-qr-code-and-one-time-code.md) | A QR code and a one-time code when pairing | For computers that cannot scan |
| [0047](0047-type-three-words.md) | Setup asks for three words of the recovery key | Proof that the words are saved |
| [0048](0048-show-what-was-not-sent.md) | Show what was not sent | A few automatic tries, then **Try again** |
| [0049](0049-stop-a-working-agent.md) | A working agent can be stopped | On the Mac and on the phone, and nothing is deleted |
| [0050](0050-pause-or-delete-a-job.md) | A job can be paused or deleted | Pause keeps the job, delete removes it |

## Adding a decision

1. Copy [the template](template.md) and give it the next number.
2. Add a row to one of the tables above. Decisions about the apps go in the second one.
3. Open a pull request, as described in [CONTRIBUTING.md](../../CONTRIBUTING.md).

An accepted decision is not rewritten. When a choice changes, write a new decision and set the status of the old one to "replaced by" with a link.
