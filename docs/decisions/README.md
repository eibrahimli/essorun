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
| [0008](0008-private-server.md) | Your own server, on a private network | Replaced by [0082](0082-a-server-on-the-internet.md) |
| [0009](0009-daemon-runs-jobs.md) | The daemon keeps the schedule | Jobs start even when the server is off |
| [0010](0010-sqlite.md) | SQLite for storage | One file, no extra program |
| [0011](0011-one-workspace-per-session.md) | Each session has its own workspace | Replaced by [0057](0057-new-worktree-checkbox.md) |
| [0012](0012-workspace-permissions.md) | Free inside the workspace, ask outside | Replaced by [0052](0052-permission-modes-for-jobs.md) |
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
| [0029](0029-normal-sessions-follow-the-job-rule.md) | Normal sessions follow the same rule as jobs | Replaced by [0051](0051-choose-the-permission-mode.md) |
| [0030](0030-daemon-runs-as-the-user.md) | The daemon runs as the user, and its keys are hidden from agents | The server has a system user of its own, and agents cannot read the keys |
| [0031](0031-where-the-main-key-is.md) | Where the main key is kept | Keychain on the Mac, a private file on Linux, never on a VPS |
| [0032](0032-encryption-library.md) | Encryption libraries | `crypto_box`, `chacha20poly1305` and `ed25519-dalek` |
| [0033](0033-passwords-in-output.md) | Passwords in an agent's output are not hidden for now | The text is locked anyway |
| [0060](0060-only-continue-goes-on.md) | Only `essorun continue` lets a stopped run go on | A message to the agent is only a conversation |
| [0061](0061-pull-requests-start-from-the-remote.md) | Runs with a pull request start from the remote | They always use the remote's main branch |
| [0062](0062-what-stays-when-a-job-is-removed.md) | What stays when a job is removed | Keep everything by default, with separate choices to delete local work or GitHub branches |
| [0063](0063-new-words-after-getting-back-in.md) | New words after getting back in | You get new 24 words when you get back in with the old ones |
| [0064](0064-the-vps-alone-cannot-remove-a-phone.md) | The VPS alone cannot remove a phone | Use another device to remove a lost phone completely |
| [0066](0066-removing-a-job-stops-its-run.md) | Removing a job stops its run | Stop the active run when the user removes its job |
| [0072](0072-a-phone-cannot-remove-devices.md) | A phone cannot remove other devices | Somebody with an unlocked phone cannot lock the user out |
| [0074](0074-yolo-on-a-computer.md) | YOLO on a computer starts only from a computer | A phone cannot get the keys of a computer that way |
| [0075](0075-a-new-start-needs-the-password.md) | A new start needs the administrator's password | An agent on the machine of the server cannot allow one |
| [0078](0078-a-question-waits-after-the-turn.md) | A question waits for the user, also after the agent has finished | A Yes that comes hours later still counts, and a hanging command still ends |
| [0082](0082-a-server-on-the-internet.md) | Your own server can be reached from the internet | No other network program on any device. Not built yet |
| [0083](0083-the-mac-key-without-a-question.md) | Essorun reads its key on the Mac without asking each time | A question at every command would be clicked away |
| [0084](0084-a-phone-repairs-the-list-three-times-a-day.md) | A phone can repair the device list three times a day | The server limits repairs per phone key |
| [0087](0087-opencode-own-sign-in.md) | OpenCode gets its own sign-in in Essorun | Its one database holds the login and all old conversations |
| [0088](0088-internet-in-ask-for-approval.md) | Commands of Antigravity CLI and Gemini CLI may use the internet | The same as without Essorun |
| [0089](0089-phone-and-full-access.md) | A phone cannot write to an agent with Full access on a computer | On a VPS it can |

## The apps

| Number | Decision | In short |
| --- | --- | --- |
| [0034](0034-design-the-apps-now.md) | Design the apps before the server and daemon are finished | Replaced by [0059](0059-start-the-mac-app-now.md) |
| [0035](0035-phone-for-quick-answers.md) | The phone is made for quick answers | "Needs you" first, and answers on the card |
| [0036](0036-three-places-on-the-phone.md) | Three places at the bottom of the phone | Home, Projects and Jobs |
| [0037](0037-tabs-on-the-mac.md) | Tabs on the Mac | Replaced by [0055](0055-split-the-window-freely.md) |
| [0038](0038-bands-show-the-status.md) | The logo's three bands show the status | One small mark for every session and run |
| [0039](0039-compact-look.md) | A compact, slightly rounded look | IBM Plex, and `#101216` as the dark background |
| [0040](0040-green-and-red-lines.md) | New lines are green, removed lines are red | Colour that is not a status |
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
| [0051](0051-choose-the-permission-mode.md) | The user chooses the permission mode | All modes of the five agents, YOLO too |
| [0052](0052-permission-modes-for-jobs.md) | Jobs offer every permission mode too | A warning when saving, and an open lock for YOLO |
| [0053](0053-pictures-and-files-in-a-message.md) | A message can contain pictures and files | At most 10, and 20 MB together |
| [0054](0054-rename-a-session.md) | A session can be renamed from its menu | A right click on the Mac, holding a finger on the phone |
| [0055](0055-split-the-window-freely.md) | The Mac window can be split freely | Drag a tab or a session, and an outline shows where it lands |
| [0056](0056-chat-or-terminal.md) | A new session is a chat or a terminal | An agent in its own terminal, or a plain one |
| [0057](0057-new-worktree-checkbox.md) | The user can turn off the separate worktree | A checkbox in a new session, on at first |
| [0058](0058-buttons-below-the-message-box.md) | On the Mac, the buttons are below the message box | Only the text, **+** and send stay inside |
| [0059](0059-start-the-mac-app-now.md) | Start the Mac app before the server is finished | Its first three steps need neither the server nor the daemon |
| [0065](0065-gpui-kit-and-alacritty-terminal.md) | GPUI Kit and `alacritty_terminal` for the Mac app | Both worked in the proof, and only the Mac app needs a newer Rust |
| [0067](0067-recent-sessions-in-the-list.md) | The list on the left shows the sessions of the last 24 hours | The page of the project shows all of them |
| [0068](0068-smallest-size-of-a-part.md) | A part of the Mac window is never smaller than 280 × 160 | A smaller part cannot be read |
| [0069](0069-open-with-the-tabs-of-last-time.md) | The Mac app opens with the parts and tabs of last time | The user goes on where they stopped |
| [0070](0070-a-reason-stops-the-agent.md) | A denial with a reason stops the agent | It reads the reason at once |
| [0071](0071-one-row-below-the-box.md) | In a narrow part, the row below the box stays one row | The permission mode shows only its lock |
| [0073](0073-offer-the-other-agent.md) | When an agent cannot start, the app offers another one | The work can go on, and the user makes the choice |
| [0076](0076-the-app-brings-the-daemon.md) | The Mac app brings the daemon and starts it | The user installs nothing separately |
| [0077](0077-a-failed-session-needs-you.md) | A failed session is under "Needs you" | It leaves the list when the user does something with it |
| [0079](0079-user-messages-on-the-right.md) | User messages stand on the right | Agent answers and cards use the whole column |
| [0080](0080-same-names-for-permission-modes.md) | The permission modes have the same names for every agent | Four names, and **Full access** is yellow |
| [0081](0081-changed-files.md) | The file list moves with the width of the panel | Only **All changes** when the other filters lack information |
| [0085](0085-messages-wait-in-a-queue.md) | Messages can wait in a queue | Take a waiting message back to edit or remove it |
| [0090](0090-warning-before-full-access.md) | A session with Full access only shows a warning | A job still asks |
| [0092](0092-when-a-job-leaves-needs-you.md) | A finished or failed job leaves "Needs you" when its run is opened | On any device |
| [0093](0093-buttons-of-a-job.md) | The buttons of a job | **Run again** asks what to repeat. Icon and name on each button |
| [0094](0094-name-of-a-job.md) | A new job has a field for its name | Empty: the first sentence of the task |

## Adding a decision

1. Copy [the template](template.md) and give it the next number.
2. Add a row to one of the tables above. Decisions about the apps go in the second one.
3. Open a pull request, as described in [CONTRIBUTING.md](../../CONTRIBUTING.md).

An accepted decision is not rewritten. When a choice changes, write a new decision and set the status of the old one to "replaced by" with a link.
